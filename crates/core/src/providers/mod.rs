//! Model providers: OpenAI-compatible and Anthropic. Thin by design: no SDK,
//! no async runtime, and the transport is injected so tests never touch the net.

pub mod anthropic;
pub mod openai;

use std::sync::Arc;

use crate::config::{Config, ProviderKind};
use crate::error::{Error, Reason, Result};
use crate::ports::{ChatProvider, HttpTransport, SecretString, Secrets};

/// Whether this configuration can transcribe speech at all.
///
/// Transcription is an OpenAI-shaped endpoint. An Anthropic key has none, so
/// choosing that provider used to leave the hotkey working and the voice dead: the
/// first thing a person says POSTs to `api.anthropic.com/v1/audio/transcriptions`
/// and comes back 404, in the one flow the product is built around.
///
/// Refusing up front turns a 404 into a sentence that names the setting. `stt_base_url`
/// is the way out: any OpenAI-compatible transcriber works, whatever the chat provider.
pub fn stt_supported(kind: crate::config::ProviderKind, stt_base_url: &str) -> bool {
    !matches!(kind, crate::config::ProviderKind::Anthropic) || !stt_base_url.trim().is_empty()
}

/// One door for speech-to-text, so both shells refuse the same combinations.
///
/// `build` already picks the chat provider by `kind`; STT had no equivalent, so the
/// shell constructed `OpenAiStt` unconditionally and an Anthropic key POSTed to
/// `api.anthropic.com/v1/audio/transcriptions` on the first press.
///
/// The endpoint is checked before the keychain is touched, so a locked keychain
/// cannot hide the sentence that names `stt_base_url` (#91).
pub fn transcriber(
    config: &Config,
    secrets: &dyn Secrets,
    http: Arc<dyn HttpTransport>,
) -> Result<Arc<dyn crate::ports::Transcriber>> {
    if !stt_supported(config.provider.kind, &config.provider.stt_base_url) {
        return Err(Error::BadRequest(Reason::new(
            "这个 provider 没有转写端点，语音用不了。设置 stt_base_url 指向一个 OpenAI 兼容的转写服务，或者换一个 OpenAI 兼容的 provider。",
            "this provider has no transcription endpoint, so speech cannot work. Point stt_base_url at an OpenAI-compatible transcriber that accepts this same key, or switch to an OpenAI-compatible provider.",
        )));
    }
    let key = secrets.get(KEY_NAME)?.or_else(|| {
        secrets
            .get(&format!("provider/{}", config.provider.kind.as_str()))
            .ok()
            .flatten()
    });
    let key = key.ok_or(Error::NoApiKey)?;
    Ok(Arc::new(openai::OpenAiStt::new(http, config.clone(), key)))
}

pub const KEY_NAME: &str = "provider/default";

/// Build the provider described by the configuration.
pub fn build(
    config: &Config,
    http: Arc<dyn HttpTransport>,
    secrets: Arc<dyn Secrets>,
) -> Result<Arc<dyn ChatProvider>> {
    let key = secrets.get(KEY_NAME)?.or_else(|| {
        secrets
            .get(&format!("provider/{}", config.provider.kind.as_str()))
            .ok()
            .flatten()
    });
    let key = key.ok_or(Error::NoApiKey)?;
    Ok(with_key(config, http, key))
}

/// Build a provider around a key the caller has not stored. The settings screen
/// needs to try a key before deciding whether to keep it, and writing a wrong key
/// into the keychain first is how a broken setting becomes the saved one.
pub fn build_with_key(
    config: &Config,
    http: Arc<dyn HttpTransport>,
    key: &SecretString,
) -> Result<Arc<dyn ChatProvider>> {
    Ok(with_key(config, http, key.clone()))
}

fn with_key(
    config: &Config,
    http: Arc<dyn HttpTransport>,
    key: SecretString,
) -> Arc<dyn ChatProvider> {
    match config.provider.kind {
        ProviderKind::Anthropic => Arc::new(anthropic::Anthropic::new(http, config.clone(), key)),
        _ => Arc::new(openai::OpenAi::new(http, config.clone(), key)),
    }
}

/// What a save has to prove before anything is written. Listing the models is
/// the only cheap way to tell a working key from a typo, and comparing the
/// chosen model against that list is the only way to tell a real model from a
/// stale one. Nothing is persisted here, so the rule is testable without a
/// keychain or a config file.
/// Is `typed` the model `listed` names?
///
/// Gemini's compatible endpoint lists `models/gemini-3.5-flash-lite` and refuses
/// `gemini-3.5-flash-lite` by name in a doc, then 404s when it is called. Comparing
/// the tails makes a listed model usable under either spelling, which is what a
/// person copying the name from a page has. The CLI had this rule privately, so the
/// save path and the health check disagreed about a prefixed name (#56).
pub fn same_model(listed: &str, typed: &str) -> bool {
    fn tail(name: &str) -> &str {
        name.rsplit('/').next().unwrap_or(name)
    }
    listed == typed || tail(listed) == tail(typed.trim())
}

pub fn check_save(
    config: &Config,
    http: Arc<dyn HttpTransport>,
    candidate: Option<&SecretString>,
    model: &str,
) -> Result<Vec<String>> {
    let key = candidate.ok_or(Error::NoApiKey)?;
    let models = build_with_key(config, http, key)?.list_models()?;
    let wanted = model.trim();
    // No model chosen yet is not a reason to skip the check. Listing the models
    // is what proves the key, and that has already happened above.
    if wanted.is_empty() {
        return Ok(models);
    }
    if !models.iter().any(|m| same_model(m, wanted)) {
        return Err(Error::BadRequest(Reason::arg(
            "模型 {} 不在这个 provider 的列表里",
            "the model {} is not in this provider's list",
            wanted,
        )));
    }
    Ok(models)
}

/// Names what a request was aimed at. A refusal from one endpoint says nothing
/// about another, and a message that omits both leaves the user guessing which
/// setting to change.
/// The one save sequence. Two callers had their own copy of "check, then store
/// the key, then write the file", and only the order separates a refused save
/// from a clobbered working configuration. Keeping it here means a test can call
/// the whole thing and observe both the error and the untouched file.
pub fn save_provider(
    config: &mut Config,
    path: &std::path::Path,
    http: Arc<dyn HttpTransport>,
    secrets: &dyn Secrets,
    candidate: Option<&SecretString>,
    model: &str,
) -> Result<()> {
    config.provider.chat_model = model.trim().to_string();

    let key = match candidate {
        Some(k) => k.clone(),
        None => secrets.get(KEY_NAME)?.ok_or(Error::NoApiKey)?,
    };
    check_save(config, http, Some(&key), model)?;

    if candidate.is_none() {
        return config.save(path);
    }

    let previous = secrets.get(KEY_NAME)?;
    store_checked_key(secrets, &key)?;
    match config.save(path) {
        Ok(()) => Ok(()),
        Err(err) if restore_key(secrets, &key, previous.as_ref()) => Err(err),
        Err(err) => Err(Error::Io(format!(
            "{err}. Could not confirm the previous key. Check the provider and key in Settings before retrying."
        ))),
    }
}

// Only undo our own write. A failed lookup cannot establish that there was
// nothing to restore, and deleting an account can also clear older entries.
fn restore_key(
    secrets: &dyn Secrets,
    written: &SecretString,
    previous: Option<&SecretString>,
) -> bool {
    if !matches!(secrets.get(KEY_NAME), Ok(Some(current)) if &current == written) {
        return false;
    }
    let restored = match previous {
        Some(key) => secrets.set(KEY_NAME, key),
        None if secrets.degraded_reason().is_none() => secrets.delete(KEY_NAME),
        None => return false,
    };
    restored.is_ok()
        && matches!(secrets.get(KEY_NAME), Ok(current) if current.as_ref() == previous)
        && secrets.is_durable()
        && (previous.is_some() || secrets.degraded_reason().is_none())
}

fn store_checked_key(secrets: &dyn Secrets, key: &SecretString) -> Result<()> {
    secrets.set(KEY_NAME, key)?;
    if !secrets.is_durable() {
        // Roll it back before refusing. A store that accepted the write and
        // lost it still answers a read from memory, so leaving the key there
        // makes `has_key` true, `ready` true, and the settings card hide, for
        // a key that dies with the process.
        let why = secrets.degraded_reason();
        secrets.delete(KEY_NAME)?;
        // `why` comes from the platform and is already in whatever language it
        // is in, so the sentence around it carries the translation instead of the
        // value: the fallback is a translated clause, not a Chinese one copied
        // into both.
        let reason = match why {
            Some(why) => Reason::arg(
                "这个系统没有接受写入钥匙串,key 会在这个进程结束时消失。请改成存到本目录的加密文件。原因：{} (E_KEY_NOT_STORED)",
                "this system did not accept the keychain write, so the key would vanish when this process exits. Switch to storing it in an encrypted file here instead. Reason: {} (E_KEY_NOT_STORED)",
                why,
            ),
            None => Reason::new(
                "这个系统没有接受写入钥匙串,key 会在这个进程结束时消失。请改成存到本目录的加密文件。(E_KEY_NOT_STORED)",
                "this system did not accept the keychain write, so the key would vanish when this process exits. Switch to storing it in an encrypted file here instead. (E_KEY_NOT_STORED)",
            ),
        };
        return Err(Error::BadRequest(reason));
    }
    Ok(())
}

pub fn describe_target(config: &Config) -> String {
    format!(
        "{} @ {}",
        config.provider.kind.as_str(),
        config.provider.base_url
    )
}

/// Two attempts after the first, at half a second and two seconds. The first
/// retry catches a dropped connection, the second a brief provider hiccup. A
/// third would mostly buy latency: the errors worth retrying here are ones the
/// provider itself reports as temporary, and it recovers in seconds or not at
/// all. Streaming is never retried, because a stream that already emitted text
/// cannot be replayed without duplicating it.
fn retry_delays() -> [std::time::Duration; 2] {
    [
        std::time::Duration::from_millis(500),
        std::time::Duration::from_secs(2),
    ]
}

pub(crate) fn with_retries<T>(mut op: impl FnMut() -> Result<T>) -> Result<T> {
    let mut attempt = 0usize;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(error) => {
                match delay_for(&error, attempt) {
                    Some(delay) => std::thread::sleep(delay),
                    None => return Err(error),
                }
                attempt += 1;
            }
        }
    }
}

/// How long to wait before the next attempt, or `None` when the error is final.
///
/// A provider that answers 429 with `Retry-After` is telling us how long it needs.
/// That number used to be parsed into `RateLimited { retry_after }` and then ignored,
/// so a provider asking for thirty seconds got two quick retries that failed the same
/// way and cost the person a third request.
pub(crate) fn delay_for(error: &Error, attempt: usize) -> Option<std::time::Duration> {
    // The attempt count is the budget for every retryable error, the stated-delay arm
    // included. Honouring `Retry-After` without it turned a provider that keeps asking
    // for thirty seconds into an endless loop of thirty-second waits.
    if attempt >= retry_delays().len() {
        return None;
    }
    match error {
        Error::RateLimited {
            retry_after: Some(secs),
        } if *secs > 0.0 => Some(std::time::Duration::from_secs_f64(secs.min(30.0))),
        other if other.retryable() => retry_delays().get(attempt).copied(),
        _ => None,
    }
}

pub(crate) fn region_blocked(status: u16, body: &str) -> bool {
    let b = body.to_lowercase();
    status == 403
        && (b.contains("region") || b.contains("country") || b.contains("unsupported_location"))
}

/// A 2xx is the only success. `status >= 400` let 3xx through, and a redirect that
/// carries a JSON body parsed as a real answer.
pub(crate) fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

pub(crate) fn classify_status(status: u16, body: &str, retry_after: Option<f64>) -> Error {
    match status {
        403 if region_blocked(status, body) => Error::RegionBlocked,
        401 | 403 => Error::AuthFailed,
        429 => Error::RateLimited { retry_after },
        500..=599 => Error::Outage,
        400..=499 => Error::BadRequest(format!("HTTP {status}: {}", truncate(body, 200)).into()),
        _ => Error::Protocol(format!(
            "unexpected status {status}: {}",
            truncate(body, 200)
        )),
    }
}

pub(crate) fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub(crate) fn retry_after(headers: &[(String, String)]) -> Option<f64> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
        .and_then(|(_, v)| v.trim().parse::<f64>().ok())
}

#[cfg(test)]
mod same_model_tests {
    use super::same_model;

    /// The listing says `models/gemini-3.5-flash-lite` and the config says
    /// `gemini-3.5-flash-lite`. A person copying the name from a page must not be
    /// told their model does not exist.
    #[test]
    fn a_model_is_the_same_with_or_without_its_prefix() {
        assert!(same_model(
            "models/gemini-3.5-flash-lite",
            "gemini-3.5-flash-lite"
        ));
        assert!(same_model("gpt-5", " gpt-5 "));
        assert!(!same_model("gpt-5", "gpt-5-mini"));
        assert!(!same_model("openai/gpt-5", "azure/gpt-5-mini"));
    }
}

#[cfg(test)]
mod retry_tests {
    use super::delay_for;
    use crate::error::Error;
    use std::time::Duration;

    #[test]
    fn the_servers_retry_after_is_what_we_wait() {
        let err = Error::RateLimited {
            retry_after: Some(7.0),
        };
        assert_eq!(delay_for(&err, 0), Some(Duration::from_secs(7)));
        assert_eq!(
            delay_for(&err, 1),
            Some(Duration::from_secs(7)),
            "a stated delay does not shrink with attempts"
        );
        assert_eq!(
            delay_for(&err, 2),
            None,
            "the attempt budget applies to a stated delay too, or a provider that keeps saying 30s loops forever"
        );
    }

    #[test]
    fn a_rate_limit_without_a_delay_falls_back_to_the_backoff() {
        let err = Error::RateLimited { retry_after: None };
        assert_eq!(delay_for(&err, 0), Some(Duration::from_millis(500)));
        assert_eq!(delay_for(&err, 1), Some(Duration::from_secs(2)));
        assert_eq!(delay_for(&err, 2), None, "two retries, then give up");
    }

    #[test]
    fn an_absurd_delay_is_capped_and_a_final_error_is_final() {
        let huge = Error::RateLimited {
            retry_after: Some(600.0),
        };
        assert_eq!(delay_for(&huge, 0), Some(Duration::from_secs(30)));
        assert_eq!(delay_for(&Error::AuthFailed, 0), None);
        assert_eq!(delay_for(&Error::NoApiKey, 0), None);
    }
}

#[cfg(test)]
mod stt_tests {
    use super::stt_supported;
    use crate::config::ProviderKind;

    #[test]
    fn an_anthropic_key_cannot_transcribe() {
        // The whole point of the refusal: this combination has no endpoint, and
        // finding out by speaking is finding out too late.
        assert!(!stt_supported(ProviderKind::Anthropic, ""));
    }

    #[test]
    fn an_anthropic_key_with_a_transcription_endpoint_can() {
        assert!(stt_supported(
            ProviderKind::Anthropic,
            "https://api.openai.com/v1"
        ));
    }

    #[test]
    fn the_openai_shaped_providers_keep_their_endpoint() {
        assert!(stt_supported(ProviderKind::Openai, ""));
        assert!(stt_supported(ProviderKind::OpenaiCompatible, ""));
    }
}

#[cfg(test)]
mod transcriber_tests {
    use super::*;
    use crate::error::Lang;

    /// A key that cannot transcribe has to fail before a person speaks, with a
    /// sentence naming the setting, not with a 404 after they spoke (#91). The CLI
    /// checked this and the shell did not, so the app's first press still POSTed to
    /// `api.anthropic.com/v1/audio/transcriptions`.
    #[test]
    fn an_anthropic_key_without_an_stt_endpoint_is_refused_by_name() {
        let mut config = Config::default();
        config.provider.kind = ProviderKind::Anthropic;
        config.provider.stt_base_url = String::new();

        let err = match transcriber(&config, &NoVault, Arc::new(NoHttp)) {
            Ok(_) => panic!("there is no endpoint to call"),
            Err(e) => e,
        };
        let english = err.user_message_in(Lang::En);
        assert!(
            english.contains("stt_base_url"),
            "the sentence has to name the setting that fixes it: {english}"
        );
        assert!(
            !english.contains("404"),
            "a 404 is the symptom, not the answer"
        );
    }

    /// The way out is an OpenAI-compatible transcriber, whatever the chat provider
    /// is. Reaching `NoApiKey` means the endpoint check let it through, which is the
    /// part this rule owns.
    #[test]
    fn an_anthropic_key_with_its_own_stt_endpoint_and_a_key_builds() {
        let mut config = Config::default();
        config.provider.kind = ProviderKind::Anthropic;
        config.provider.stt_base_url = "https://transcribe.example/v1".into();
        assert!(
            transcriber(&config, &OneKey, Arc::new(NoHttp)).is_ok(),
            "the endpoint is there and the key is too"
        );
    }

    /// Nothing in these cases should reach the network.
    struct NoHttp;

    /// Nothing in these cases should reach the keychain either: the endpoint check
    /// comes first, so a keychain that refuses cannot hide the refusal.
    struct NoVault;
    impl Secrets for NoVault {
        fn get(&self, _k: &str) -> Result<Option<SecretString>> {
            panic!("the endpoint check must come before the keychain")
        }
        fn set(&self, _k: &str, _v: &SecretString) -> Result<()> {
            panic!("the endpoint check must come before the keychain")
        }
        fn delete(&self, _k: &str) -> Result<()> {
            panic!("the endpoint check must come before the keychain")
        }
    }

    /// A vault with a key in it, for the case that gets past the endpoint check.
    struct OneKey;
    impl Secrets for OneKey {
        fn get(&self, key: &str) -> Result<Option<SecretString>> {
            Ok((key == super::KEY_NAME).then(|| SecretString::from("sk-test")))
        }
        fn set(&self, _k: &str, _v: &SecretString) -> Result<()> {
            Ok(())
        }
        fn delete(&self, _k: &str) -> Result<()> {
            Ok(())
        }
    }
    impl HttpTransport for NoHttp {
        fn get(
            &self,
            _url: &str,
            _headers: &[(String, String)],
            _timeout: std::time::Duration,
        ) -> Result<crate::ports::HttpResponse> {
            unreachable!("the endpoint check is what is under test")
        }
        fn post_json(
            &self,
            _url: &str,
            _headers: &[(String, String)],
            _body: &serde_json::Value,
            _timeout: std::time::Duration,
        ) -> Result<crate::ports::HttpResponse> {
            unreachable!("the endpoint check is what is under test")
        }
        fn post_multipart(
            &self,
            _url: &str,
            _headers: &[(String, String)],
            _form: &crate::ports::MultipartForm,
            _timeout: std::time::Duration,
        ) -> Result<crate::ports::HttpResponse> {
            unreachable!("the endpoint check is what is under test")
        }
        fn post_json_stream(
            &self,
            _url: &str,
            _headers: &[(String, String)],
            _body: &serde_json::Value,
            _timeout: std::time::Duration,
        ) -> Result<Box<dyn crate::ports::LineStream>> {
            unreachable!("the endpoint check is what is under test")
        }
    }
}
