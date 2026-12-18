//! L2 protocol contracts with fixed samples; no network.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use openclicky_core::config::{Config, ProviderKind};
use openclicky_core::ports::*;
use openclicky_core::providers::{anthropic, build, openai};

struct FakeHttp {
    response: Mutex<Option<HttpResponse>>,
    lines: Mutex<Vec<String>>,
    last_body: Mutex<Option<serde_json::Value>>,
    last_url: Mutex<Option<String>>,
}

impl FakeHttp {
    fn json(status: u16, body: &str) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            response: Mutex::new(Some(HttpResponse {
                status,
                headers: vec![],
                body: body.as_bytes().to_vec(),
            })),
            lines: Mutex::new(vec![]),
            last_body: Mutex::new(None),
            last_url: Mutex::new(None),
        })
    }
    fn sse(lines: Vec<&str>) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            response: Mutex::new(None),
            lines: Mutex::new(lines.into_iter().map(str::to_string).collect()),
            last_body: Mutex::new(None),
            last_url: Mutex::new(None),
        })
    }
    fn body(&self) -> Option<serde_json::Value> {
        self.last_body.lock().unwrap().clone()
    }
    fn url(&self) -> Option<String> {
        self.last_url.lock().unwrap().clone()
    }
}

struct Lines(Vec<String>, usize);
impl LineStream for Lines {
    fn next_line(&mut self) -> openclicky_core::Result<Option<String>> {
        if self.1 >= self.0.len() {
            return Ok(None);
        }
        let line = self.0[self.1].clone();
        self.1 += 1;
        Ok(Some(line))
    }
}

impl HttpTransport for FakeHttp {
    fn get(
        &self,
        u: &str,
        _h: &[(String, String)],
        _t: Duration,
    ) -> openclicky_core::Result<HttpResponse> {
        *self.last_url.lock().unwrap() = Some(u.to_string());
        Ok(self
            .response
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(HttpResponse {
                status: 200,
                headers: vec![],
                body: b"{\"data\":[]}".to_vec(),
            }))
    }
    fn post_json(
        &self,
        _u: &str,
        _h: &[(String, String)],
        b: &serde_json::Value,
        _t: Duration,
    ) -> openclicky_core::Result<HttpResponse> {
        *self.last_body.lock().unwrap() = Some(b.clone());
        Ok(self.response.lock().unwrap().clone().unwrap())
    }
    fn post_multipart(
        &self,
        u: &str,
        _h: &[(String, String)],
        _f: &MultipartForm,
        _t: Duration,
    ) -> openclicky_core::Result<HttpResponse> {
        *self.last_url.lock().unwrap() = Some(u.to_string());
        Ok(self.response.lock().unwrap().clone().unwrap())
    }
    fn post_json_stream(
        &self,
        _u: &str,
        _h: &[(String, String)],
        b: &serde_json::Value,
        _t: Duration,
    ) -> openclicky_core::Result<Box<dyn LineStream>> {
        *self.last_body.lock().unwrap() = Some(b.clone());
        Ok(Box::new(Lines(self.lines.lock().unwrap().clone(), 0)))
    }
}

fn cfg(kind: ProviderKind) -> Config {
    let mut c = Config::load(Path::new("/nonexistent/openclicky.toml")).unwrap();
    c.provider.kind = kind;
    c.provider.chat_model = "test-model".to_string();
    c
}

fn key() -> SecretString {
    SecretString::new(["test", "-key"].concat())
}

#[test]
fn openai_parses_text_tools_and_usage() {
    let body = r#"{"choices":[{"message":{"content":"hello","tool_calls":[{"id":"c1","function":{"name":"fs_read","arguments":"{\"path\":\"a.txt\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":12,"completion_tokens":3}}"#;
    let p = openai::OpenAi::new(FakeHttp::json(200, body), cfg(ProviderKind::Openai), key());
    let resp = p.complete(&ChatRequest::simple("m", "s", "u")).unwrap();
    assert_eq!(resp.text, "hello");
    assert_eq!(resp.tool_calls[0].name, "fs_read");
    assert_eq!(resp.tool_calls[0].arguments["path"], "a.txt");
    assert_eq!(resp.usage.output_tokens, 3);
    assert_eq!(resp.finish, FinishReason::ToolCalls);
}

#[test]
fn a_stream_that_delivers_no_events_is_not_an_answer() {
    // A redirect or an HTML error page arrives as lines that are not SSE and not JSON.
    // The loop skipped every one of them, so the turn ended with an empty answer and no
    // error at all.
    let p = openai::OpenAi::new(
        FakeHttp::sse(vec![
            "<html><head><title>302 Found</title></head>",
            "<body>moved</body></html>",
        ]),
        cfg(ProviderKind::Openai),
        key(),
    );
    let err = p
        .complete_stream(
            &ChatRequest::simple("gpt-5", "s", "hi"),
            &mut |_| {},
            &|| false,
        )
        .expect_err("a stream with no events is not an answer");
    assert_eq!(err.code(), "E_PROTOCOL", "{}", err.user_message());
}

#[test]
fn a_redirect_is_not_an_answer() {
    // A 3xx used to fall through every `if status >= 400` guard: the body is a redirect
    // page, the parse finds no text, and the person gets neither an answer nor an error.
    let p = openai::OpenAi::new(
        // A valid-looking body behind a redirect status: parsing it would "succeed" and
        // the person would read whatever the redirect target put there.
        FakeHttp::json(
            302,
            r#"{"choices":[{"message":{"content":"from the redirect target"},"finish_reason":"stop"}]}"#,
        ),
        cfg(ProviderKind::Openai),
        key(),
    );
    let err = p
        .complete(&ChatRequest::simple("gpt-5", "s", "hi"))
        .expect_err("a redirect must not be treated as a successful answer");
    assert_eq!(
        err.code(),
        "E_PROTOCOL",
        "a redirect is a protocol surprise: {} {}",
        err.code(),
        err.user_message()
    );
}

#[test]
fn openai_stream_accumulates_deltas() {
    let http = FakeHttp::sse(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"he\"}}]}",
        "",
        "data: {\"choices\":[{\"delta\":{\"content\":\"llo\"}}]}",
        "data: [DONE]",
    ]);
    let p = openai::OpenAi::new(http, cfg(ProviderKind::Openai), key());
    let mut got = String::new();
    let resp = p
        .complete_stream(
            &ChatRequest::simple("m", "s", "u"),
            &mut |d| got.push_str(d),
            &|| false,
        )
        .unwrap();
    assert_eq!(got, "hello");
    assert_eq!(resp.text, "hello");
}

#[test]
fn openai_stream_asks_the_server_for_usage() {
    let http = FakeHttp::sse(vec!["data: [DONE]"]);
    let p = openai::OpenAi::new(http.clone(), cfg(ProviderKind::Openai), key());
    p.complete_stream(&ChatRequest::simple("m", "s", "u"), &mut |_| {}, &|| false)
        .unwrap();
    let body = http.last_body.lock().unwrap().clone().unwrap();
    assert_eq!(
        body["stream_options"]["include_usage"], true,
        "a stream without include_usage comes back with no usage at all, so every spoken reply reports zero tokens"
    );
}

#[test]
fn openai_stream_records_the_usage_frame() {
    let http = FakeHttp::sse(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":2}}",
        "data: [DONE]",
    ]);
    let p = openai::OpenAi::new(http, cfg(ProviderKind::Openai), key());
    let resp = p
        .complete_stream(&ChatRequest::simple("m", "s", "u"), &mut |_| {}, &|| false)
        .unwrap();
    assert_eq!(resp.usage.input_tokens, 7);
    assert_eq!(resp.usage.output_tokens, 2);
}

#[test]
fn anthropic_stream_records_usage_from_the_two_events_that_carry_it() {
    let http = FakeHttp::sse(vec![
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":11,\"output_tokens\":1}}}",
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"hi\"}}",
        "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4}}",
        "data: {\"type\":\"message_stop\"}",
    ]);
    let p = anthropic::Anthropic::new(http, cfg(ProviderKind::Anthropic), key());
    let resp = p
        .complete_stream(&ChatRequest::simple("m", "s", "u"), &mut |_| {}, &|| false)
        .unwrap();
    assert_eq!(resp.usage.input_tokens, 11);
    assert_eq!(resp.usage.output_tokens, 4);
}

#[test]
fn openai_request_carries_images_and_tools() {
    let http = FakeHttp::json(200, r#"{"choices":[{"message":{"content":"ok"}}]}"#);
    let p = openai::OpenAi::new(http.clone(), cfg(ProviderKind::Openai), key());
    let mut req = ChatRequest::simple("m", "sys", "what is this");
    req.images.push(ImageInput {
        screen_index: 0,
        jpeg: vec![1, 2, 3],
    });
    req.tools.push(ToolSpec {
        name: "finish".into(),
        description: "d".into(),
        schema: serde_json::json!({"type":"object"}),
    });
    p.complete(&req).unwrap();
    let text = http.body().unwrap().to_string();
    assert!(text.contains("data:image/jpeg;base64,"));
    assert!(text.contains("\"tools\""));
}

#[test]
fn a_reasoning_model_with_tools_asks_for_no_reasoning() {
    let http = FakeHttp::json(200, r#"{"choices":[{"message":{"content":"ok"}}]}"#);
    let p = openai::OpenAi::new(http.clone(), cfg(ProviderKind::Openai), key());
    let mut req = ChatRequest::simple("gpt-6-luna", "s", "u");
    req.tools.push(ToolSpec {
        name: "finish".into(),
        description: "d".into(),
        schema: serde_json::json!({"type":"object"}),
    });
    p.complete(&req).unwrap();
    let sent = http.body().unwrap();
    assert_eq!(sent["reasoning_effort"].as_str(), Some("none"),
        "chat/completions refuses function tools on a reasoning model unless reasoning is off (#452)");
    assert!(sent.get("tools").is_some());

    let plain = FakeHttp::json(200, r#"{"choices":[{"message":{"content":"ok"}}]}"#);
    let p2 = openai::OpenAi::new(plain.clone(), cfg(ProviderKind::Openai), key());
    p2.complete(&ChatRequest::simple("gpt-6-luna", "s", "u"))
        .unwrap();
    assert!(
        plain.body().unwrap().get("reasoning_effort").is_none(),
        "no tools, no reasoning override"
    );
}

#[test]
fn a_reasoning_model_gets_max_completion_tokens_and_no_temperature() {
    for model in [
        "o1",
        "o1-preview",
        "o3-mini",
        "gpt-5",
        "gpt-5.1",
        "openrouter/o4-mini",
    ] {
        let http = FakeHttp::json(200, r#"{"choices":[{"message":{"content":"ok"}}]}"#);
        let p = openai::OpenAi::new(http.clone(), cfg(ProviderKind::Openai), key());
        p.complete(&ChatRequest::simple(model, "s", "u")).unwrap();
        let sent = http.body().unwrap();
        assert!(
            sent.get("temperature").is_none(),
            "{model} refuses temperature, so it must not be sent"
        );
        assert!(
            sent.get("max_tokens").is_none(),
            "{model} takes max_completion_tokens, not max_tokens"
        );
        assert_eq!(
            sent["max_completion_tokens"].as_u64(),
            Some(1024),
            "{model} carries the requested budget"
        );
        assert_eq!(
            sent["model"].as_str(),
            Some(model),
            "{model} is sent under the id the user picked"
        );
    }
}

#[test]
fn a_reasoning_model_is_streamed_with_the_same_fields() {
    let http = FakeHttp::sse(vec!["data: [DONE]"]);
    let p = openai::OpenAi::new(http.clone(), cfg(ProviderKind::Openai), key());
    p.complete_stream(
        &ChatRequest::simple("o3-mini", "s", "u"),
        &mut |_| {},
        &|| false,
    )
    .unwrap();
    let sent = http.body().unwrap();
    assert!(
        sent.get("temperature").is_none(),
        "a streamed o3-mini refuses temperature too"
    );
    assert!(
        sent.get("max_tokens").is_none(),
        "a streamed o3-mini takes max_completion_tokens"
    );
    assert_eq!(
        sent["max_completion_tokens"].as_u64(),
        Some(1024),
        "a streamed o3-mini carries the requested budget"
    );
}

#[test]
fn an_ordinary_model_keeps_temperature_and_max_tokens() {
    for model in ["gpt-4o", "gpt-4.1-mini", "gpt-50", "mock-chat"] {
        let http = FakeHttp::json(200, r#"{"choices":[{"message":{"content":"ok"}}]}"#);
        let p = openai::OpenAi::new(http.clone(), cfg(ProviderKind::Openai), key());
        p.complete(&ChatRequest::simple(model, "s", "u")).unwrap();
        let sent = http.body().unwrap();
        assert_eq!(
            sent["temperature"].as_f64(),
            Some(f64::from(0.3f32)),
            "{model} still takes a temperature"
        );
        assert_eq!(
            sent["max_tokens"].as_u64(),
            Some(1024),
            "{model} still takes max_tokens"
        );
        assert!(
            sent.get("max_completion_tokens").is_none(),
            "{model} must not be sent a field it may reject"
        );
    }
}

#[test]
fn anthropic_parses_tool_use() {
    let body = r#"{"content":[{"type":"text","text":"ok"},{"type":"tool_use","id":"t1","name":"fs_write","input":{"path":"x"}}],"usage":{"input_tokens":5,"output_tokens":2}}"#;
    let p = anthropic::Anthropic::new(
        FakeHttp::json(200, body),
        cfg(ProviderKind::Anthropic),
        key(),
    );
    let resp = p.complete(&ChatRequest::simple("m", "s", "u")).unwrap();
    assert_eq!(resp.text, "ok");
    assert_eq!(resp.tool_calls[0].name, "fs_write");
    assert_eq!(resp.usage.input_tokens, 5);
}

#[test]
fn anthropic_stream_reads_deltas() {
    let http = FakeHttp::sse(vec![
        "event: content_block_delta",
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"你好\"}}",
        "data: {\"type\":\"message_stop\"}",
    ]);
    let p = anthropic::Anthropic::new(http, cfg(ProviderKind::Anthropic), key());
    let mut got = String::new();
    p.complete_stream(
        &ChatRequest::simple("m", "s", "u"),
        &mut |d| got.push_str(d),
        &|| false,
    )
    .unwrap();
    assert_eq!(got, "你好");
}

#[test]
fn gpt_6_speaks_the_reasoning_dialect() {
    // The family table drives the request shape: reasoning models take
    // `max_completion_tokens` and refuse `temperature`. A model missing from the
    // table silently sends the older dialect instead, which the provider rejects.
    let http = FakeHttp::json(200, "{}");
    let p = openai::OpenAi::new(http.clone(), cfg(ProviderKind::Openai), key());
    let mut req = ChatRequest::simple("gpt-6", "s", "u");
    req.max_tokens = 42;
    p.complete(&req).unwrap();

    let body = http.body().expect("the request body was recorded");
    assert_eq!(
        body["max_completion_tokens"], 42,
        "gpt-6 must be sent the reasoning dialect"
    );
    assert!(
        body.get("temperature").is_none(),
        "reasoning models reject temperature"
    );
    assert!(body.get("max_tokens").is_none());
}

#[test]
fn a_model_that_only_starts_with_the_family_is_not_reasoning() {
    // The boundary rule: gpt-60 is not gpt-6.
    let http = FakeHttp::json(200, "{}");
    let p = openai::OpenAi::new(http.clone(), cfg(ProviderKind::Openai), key());
    p.complete(&ChatRequest::simple("gpt-60", "s", "u"))
        .unwrap();
    let body = http.body().expect("the request body was recorded");
    assert_eq!(
        body["max_tokens"], 1024,
        "the older dialect keeps max_tokens"
    );
    assert!(body.get("temperature").is_some());
}

#[test]
fn a_stream_that_ends_before_its_usage_chunk_reports_nothing() {
    // OpenAI sends `usage: null` on every chunk until the last one. An interrupted stream
    // therefore ends holding a null, and counting that as "reported zero" would write a row
    // claiming the call was measured and free.
    let http = FakeHttp::sse(vec![
        r#"data: {"choices":[{"delta":{"content":"half"}}],"usage":null}"#,
        "data: [DONE]",
    ]);
    let p = openai::OpenAi::new(http, cfg(ProviderKind::Openai), key());
    let resp = p
        .complete_stream(&ChatRequest::simple("m", "s", "u"), &mut |_| {}, &|| false)
        .unwrap();
    assert!(!resp.usage.reported, "a null usage is not a report");
}

#[test]
fn a_stream_that_is_stopped_returns_cancelled_and_reads_no_further() {
    // Without this, `stop` is a parameter nobody proves anything about: the voice
    // test cannot see the transport, and the loop would keep reading to [DONE].
    let http = FakeHttp::sse(vec![
        r#"data: {"choices":[{"delta":{"content":"a"}}]}"#,
        r#"data: {"choices":[{"delta":{"content":"b"}}]}"#,
        "data: [DONE]",
    ]);
    let p = openai::OpenAi::new(http, cfg(ProviderKind::Openai), key());
    let mut seen = 0usize;
    let err = p
        .complete_stream(
            &ChatRequest::simple("m", "s", "u"),
            &mut |_| seen += 1,
            &|| true,
        )
        .unwrap_err();
    assert_eq!(err.code(), "E_CANCELLED");
    assert_eq!(seen, 0, "the first line must not be delivered after a stop");
}

#[test]
fn error_statuses_map_to_stable_codes() {
    for (status, body, code) in [
        (401u16, "{\"error\":\"bad key\"}", "E_AUTH"),
        (403, "{\"error\":\"unsupported region\"}", "E_REGION"),
        (429, "{\"error\":\"slow down\"}", "E_RATE"),
        (500, "{\"error\":\"boom\"}", "E_OUTAGE"),
        (400, "{\"error\":\"bad\"}", "E_BAD_REQ"),
    ] {
        let p = openai::OpenAi::new(
            FakeHttp::json(status, body),
            cfg(ProviderKind::Openai),
            key(),
        );
        let err = p.complete(&ChatRequest::simple("m", "s", "u")).unwrap_err();
        assert_eq!(err.code(), code, "status {status}");
    }
}

#[test]
fn build_requires_a_key() {
    struct NoSecrets;
    impl Secrets for NoSecrets {
        fn get(&self, _k: &str) -> openclicky_core::Result<Option<SecretString>> {
            Ok(None)
        }
        fn set(&self, _k: &str, _v: &SecretString) -> openclicky_core::Result<()> {
            Ok(())
        }
        fn delete(&self, _k: &str) -> openclicky_core::Result<()> {
            Ok(())
        }
    }
    let http = FakeHttp::json(200, "{}");
    let config = Config::load(Path::new("/nonexistent/openclicky.toml")).unwrap();
    match build(&config, http, std::sync::Arc::new(NoSecrets)) {
        Ok(_) => panic!("must fail without a key"),
        Err(e) => assert_eq!(e.code(), "E_NO_KEY"),
    }
}

#[test]
fn wav_header_is_well_formed() {
    let clip = AudioClip {
        pcm: vec![0i16; 160],
        sample_rate: 16_000,
        channels: 1,
        truncated: false,
    };
    let wav = openai::encode_wav(&clip);
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(wav.len(), 44 + 320);
}

#[test]
fn an_unchosen_model_still_checks_the_key() {
    let config = Config::load(Path::new("/nonexistent/openclicky.toml")).unwrap();
    let key = SecretString::from("sk-good");
    let models = openclicky_core::providers::check_save(
        &config,
        FakeHttp::json(200, r#"{"data":[{"id":"gpt-real"}]}"#),
        Some(&key),
        "",
    )
    .expect("an empty model does not skip the check");
    assert_eq!(models, vec!["gpt-real".to_string()]);

    let refused = openclicky_core::providers::check_save(
        &config,
        FakeHttp::json(401, r#"{"error":{"message":"nope"}}"#),
        Some(&key),
        "",
    );
    assert_eq!(
        refused.unwrap_err().code(),
        "E_AUTH",
        "a dead key must fail even with no model chosen"
    );
}

#[test]
fn a_refused_key_fails_the_save_check() {
    let config = Config::load(Path::new("/nonexistent/openclicky.toml")).unwrap();
    let key = SecretString::from("sk-wrong");
    let denied = openclicky_core::providers::check_save(
        &config,
        FakeHttp::json(401, r#"{"error":{"message":"invalid api key"}}"#),
        Some(&key),
        "gpt-test",
    );
    assert_eq!(denied.unwrap_err().code(), "E_AUTH");
}

#[test]
fn a_model_outside_the_list_is_refused_before_it_is_saved() {
    let config = Config::load(Path::new("/nonexistent/openclicky.toml")).unwrap();
    let key = SecretString::from("sk-good");
    let err = openclicky_core::providers::check_save(
        &config,
        FakeHttp::json(200, r#"{"data":[{"id":"gpt-real"}]}"#),
        Some(&key),
        "gpt-imaginary",
    )
    .unwrap_err();
    assert!(
        err.user_message().contains("gpt-imaginary"),
        "the message must name the model that is missing: {}",
        err.user_message()
    );

    let ok = openclicky_core::providers::check_save(
        &config,
        FakeHttp::json(200, r#"{"data":[{"id":"gpt-real"}]}"#),
        Some(&key),
        "gpt-real",
    )
    .expect("a model in the list passes");
    assert_eq!(ok, vec!["gpt-real".to_string()]);
}

#[test]
fn the_target_is_named_so_a_refusal_points_at_one_endpoint() {
    let mut config = Config::load(Path::new("/nonexistent/openclicky.toml")).unwrap();
    config.provider.base_url = "https://example.test/v1".into();
    let target = openclicky_core::providers::describe_target(&config);
    assert!(target.contains("openai"), "provider missing from {target}");
    assert!(
        target.contains("https://example.test/v1"),
        "base_url missing from {target}"
    );
}

struct RememberingSecrets {
    stored: Mutex<Vec<String>>,
}

impl Secrets for RememberingSecrets {
    fn get(&self, _k: &str) -> openclicky_core::Result<Option<SecretString>> {
        Ok(None)
    }
    fn set(&self, _k: &str, v: &SecretString) -> openclicky_core::Result<()> {
        self.stored.lock().unwrap().push(v.expose().to_string());
        Ok(())
    }
    fn delete(&self, _k: &str) -> openclicky_core::Result<()> {
        Ok(())
    }
}

#[test]
fn a_refused_save_leaves_the_working_config_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut working = Config::default();
    working.provider.base_url = "https://api.openai.com/v1".into();
    working.provider.chat_model = "gpt-real".into();
    working.save(&path).unwrap();
    let before = std::fs::read(&path).unwrap();

    let secrets = RememberingSecrets {
        stored: Mutex::new(Vec::new()),
    };
    let mut attempted = working.clone();
    let err = openclicky_core::providers::save_provider(
        &mut attempted,
        &path,
        FakeHttp::json(401, r#"{"error":{"message":"invalid api key"}}"#),
        &secrets,
        Some(&SecretString::from("sk-wrong")),
        "gpt-real",
    )
    .unwrap_err();

    assert_eq!(err.code(), "E_AUTH");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "a refused save must not rewrite the file that still works"
    );
    assert!(
        secrets.stored.lock().unwrap().is_empty(),
        "a refused key must not reach the key store either"
    );
}

#[test]
fn an_accepted_save_writes_the_model_and_stores_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let secrets = RememberingSecrets {
        stored: Mutex::new(Vec::new()),
    };
    let mut cfg = Config::default();
    cfg.provider.base_url = "https://api.openai.com/v1".into();

    openclicky_core::providers::save_provider(
        &mut cfg,
        &path,
        FakeHttp::json(200, r#"{"data":[{"id":"gpt-real"}]}"#),
        &secrets,
        Some(&SecretString::from("sk-good")),
        "gpt-real",
    )
    .unwrap();

    let written = Config::load(&path).unwrap();
    assert_eq!(written.provider.chat_model, "gpt-real");
    assert_eq!(secrets.stored.lock().unwrap().len(), 1);
}

/// A transport that replays a script: each call takes the next entry, and the
/// last one repeats. Counts calls so a test can tell a retry from a single try.
struct ScriptedHttp {
    script: Mutex<Vec<openclicky_core::Result<HttpResponse>>>,
    calls: std::sync::atomic::AtomicUsize,
}

impl ScriptedHttp {
    fn new(script: Vec<openclicky_core::Result<HttpResponse>>) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            script: Mutex::new(script),
            calls: std::sync::atomic::AtomicUsize::new(0),
        })
    }
    fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn next(&self) -> openclicky_core::Result<HttpResponse> {
        let index = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut script = self.script.lock().unwrap();
        if index + 1 < script.len() {
            script.remove(0)
        } else {
            script[0].clone()
        }
    }
}

impl HttpTransport for ScriptedHttp {
    fn get(
        &self,
        _u: &str,
        _h: &[(String, String)],
        _t: Duration,
    ) -> openclicky_core::Result<HttpResponse> {
        self.next()
    }
    fn post_json(
        &self,
        _u: &str,
        _h: &[(String, String)],
        _b: &serde_json::Value,
        _t: Duration,
    ) -> openclicky_core::Result<HttpResponse> {
        self.next()
    }
    fn post_multipart(
        &self,
        _u: &str,
        _h: &[(String, String)],
        _f: &MultipartForm,
        _t: Duration,
    ) -> openclicky_core::Result<HttpResponse> {
        self.next()
    }
    fn post_json_stream(
        &self,
        _u: &str,
        _h: &[(String, String)],
        _b: &serde_json::Value,
        _t: Duration,
    ) -> openclicky_core::Result<Box<dyn LineStream>> {
        Ok(Box::new(Lines(Vec::new(), 0)))
    }
}

fn chat_ok() -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![],
        body: br#"{"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}]}"#.to_vec(),
    }
}

#[test]
fn a_transient_timeout_is_retried_and_then_succeeds() {
    let http = ScriptedHttp::new(vec![Err(openclicky_core::Error::Timeout), Ok(chat_ok())]);
    let provider = openai::OpenAi::new(http.clone(), cfg(ProviderKind::Openai), key());
    let reply = provider
        .complete(&ChatRequest::simple("m", "s", "u"))
        .unwrap();
    assert_eq!(reply.text, "ok");
    assert_eq!(http.calls(), 2, "one timeout, one retry");
}

#[test]
fn a_bad_key_is_not_retried() {
    let http = ScriptedHttp::new(vec![Ok(HttpResponse {
        status: 401,
        headers: vec![],
        body: br#"{"error":{"message":"invalid api key"}}"#.to_vec(),
    })]);
    let provider = openai::OpenAi::new(http.clone(), cfg(ProviderKind::Openai), key());
    let error = provider
        .complete(&ChatRequest::simple("m", "s", "u"))
        .unwrap_err();
    assert_eq!(error.code(), "E_AUTH");
    assert_eq!(http.calls(), 1, "a rejected key stays rejected");
}

#[test]
fn retries_stop_after_two_so_a_dead_provider_fails_in_seconds() {
    let http = ScriptedHttp::new(vec![Err(openclicky_core::Error::Outage)]);
    let provider = openai::OpenAi::new(http.clone(), cfg(ProviderKind::Openai), key());
    let error = provider
        .complete(&ChatRequest::simple("m", "s", "u"))
        .unwrap_err();
    assert_eq!(error.code(), "E_OUTAGE");
    assert_eq!(http.calls(), 3, "the first attempt plus two retries");
}

#[test]
fn dictation_goes_to_the_configured_stt_base() {
    let mut c = cfg(ProviderKind::Openai);
    c.provider.base_url = "http://127.0.0.1:1/v1".to_string();
    c.provider.stt_base_url = "http://127.0.0.1:8795/v1".to_string();
    let http = FakeHttp::json(200, r#"{"text":"hello"}"#);
    let clip = AudioClip {
        pcm: vec![0i16; 160],
        sample_rate: 16_000,
        channels: 1,
        truncated: false,
    };
    let t = openai::OpenAiStt::new(http.clone(), c, key())
        .transcribe(&clip, None)
        .unwrap();
    assert_eq!(t.text, "hello");
    assert_eq!(
        http.url().as_deref(),
        Some("http://127.0.0.1:8795/v1/audio/transcriptions")
    );
}

#[test]
fn an_empty_stt_base_falls_back_to_the_chat_base() {
    let mut c = cfg(ProviderKind::Openai);
    c.provider.base_url = "http://127.0.0.1:8795/v1/".to_string();
    c.provider.stt_base_url = String::new();
    let http = FakeHttp::json(200, r#"{"text":"hello"}"#);
    let clip = AudioClip {
        pcm: vec![0i16; 160],
        sample_rate: 16_000,
        channels: 1,
        truncated: false,
    };
    let t = openai::OpenAiStt::new(http.clone(), c, key())
        .transcribe(&clip, None)
        .unwrap();
    assert_eq!(t.text, "hello");
    assert_eq!(
        http.url().as_deref(),
        Some("http://127.0.0.1:8795/v1/audio/transcriptions")
    );
}

#[test]
fn the_model_list_is_asked_of_the_address_in_the_config() {
    let mut config = Config::load(Path::new("/nonexistent/openclicky.toml")).unwrap();
    config.provider.base_url = "http://127.0.0.1:8787/v1/".to_string();
    let http = FakeHttp::json(200, r#"{"data":[{"id":"gpt-4o"}]}"#);
    let models = openclicky_core::providers::check_save(
        &config,
        http.clone(),
        Some(&SecretString::from("sk-good")),
        "gpt-4o",
    )
    .expect("a healthy gateway answers");
    assert_eq!(models, vec!["gpt-4o".to_string()]);
    assert_eq!(
        http.url().as_deref(),
        Some("http://127.0.0.1:8787/v1/models"),
        "the address in the config is the address asked, #143"
    );
}

/// A key store that takes a write, says it is not durable, and can still answer
/// a read. That is `PlatformSecrets` after the login key store accepts a write and
/// loses it: the value lives in its memory map until the process ends.
struct SelfForgettingStore {
    stored: Mutex<Vec<(String, String)>>,
    deleted: Mutex<bool>,
    durable: bool,
    reason: Mutex<Option<String>>,
    fallback_on: Option<SecretString>,
    fail_file_write: bool,
    unreadable: Option<SecretString>,
}

impl SelfForgettingStore {
    fn durable() -> Self {
        Self {
            stored: Mutex::new(Vec::new()),
            deleted: Mutex::new(false),
            durable: true,
            reason: Mutex::new(None),
            fallback_on: None,
            fail_file_write: false,
            unreadable: None,
        }
    }

    fn memory_only() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            durable: false,
            reason: Mutex::new(Some("written, then not found when read back".to_string())),
            ..Self::durable()
        })
    }
    fn writes(&self) -> usize {
        self.stored.lock().unwrap().len()
    }
}

impl Secrets for SelfForgettingStore {
    fn get(&self, k: &str) -> openclicky_core::Result<Option<SecretString>> {
        let current = self
            .stored
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(name, _)| name == k)
            .map(|(_, v)| SecretString::from(v.clone()));
        if current.is_some() && current == self.unreadable {
            return Err(openclicky_core::Error::Io("read failed".into()));
        }
        Ok(current)
    }
    fn set(&self, k: &str, v: &SecretString) -> openclicky_core::Result<()> {
        if self.fallback_on.as_ref() == Some(v) {
            *self.reason.lock().unwrap() = Some("keychain write refused".into());
        }
        self.stored
            .lock()
            .unwrap()
            .push((k.to_string(), v.expose().to_string()));
        if self.fail_file_write {
            *self.reason.lock().unwrap() = Some("written but unreadable".into());
            return Err(openclicky_core::Error::Io("fallback write failed".into()));
        }
        Ok(())
    }
    fn delete(&self, k: &str) -> openclicky_core::Result<()> {
        *self.deleted.lock().unwrap() = true;
        self.stored.lock().unwrap().retain(|(name, _)| name != k);
        Ok(())
    }
    fn is_durable(&self) -> bool {
        self.durable
    }
    fn degraded_reason(&self) -> Option<String> {
        self.reason.lock().unwrap().clone()
    }
}

#[test]
fn a_failed_config_write_keeps_the_previous_settings() {
    use openclicky_core::providers::{save_provider, KEY_NAME};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut config = Config::default();
    config.provider.chat_model = "previous".into();
    config.save(&path).unwrap();
    let before = std::fs::read(&path).unwrap();
    let store = SelfForgettingStore::durable();
    store
        .set(KEY_NAME, &SecretString::from("original"))
        .unwrap();

    // Block the staged file even if the test runs as an administrator.
    std::fs::create_dir(path.with_extension("toml.tmp")).unwrap();
    config.provider.base_url = "https://new.example/v1".into();
    let err = save_provider(
        &mut config,
        &path,
        FakeHttp::json(200, r#"{"data":[{"id":"new"}]}"#),
        &store,
        Some(&SecretString::from("replacement")),
        "new",
    )
    .unwrap_err();

    assert_eq!(err.code(), "E_IO");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(store.get(KEY_NAME).unwrap().unwrap().expose() == "original");
}

fn failed_config_rename(store: &SelfForgettingStore) -> openclicky_core::Error {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    // Writing the sibling file succeeds. Replacing a directory with it fails.
    std::fs::create_dir(&path).unwrap();
    failed_provider_save(store, &path)
}

fn failed_provider_save(store: &SelfForgettingStore, path: &Path) -> openclicky_core::Error {
    openclicky_core::providers::save_provider(
        &mut Config::default(),
        path,
        FakeHttp::json(200, r#"{"data":[{"id":"new"}]}"#),
        store,
        Some(&SecretString::from("replacement")),
        "new",
    )
    .unwrap_err()
}

#[test]
fn a_failed_first_config_rename_leaves_no_saved_credential() {
    use openclicky_core::providers::KEY_NAME;

    let store = SelfForgettingStore::durable();
    let err = failed_config_rename(&store);

    assert_eq!(err.code(), "E_IO");
    assert!(store.get(KEY_NAME).unwrap().is_none());
}

fn assert_key_recovery_warning(err: &openclicky_core::Error) {
    use openclicky_core::error::Lang;

    let zh = err.user_message_in(Lang::Zh);
    let en = err.user_message_in(Lang::En);
    assert!(zh.contains("请在设置中核对服务商和密钥"));
    assert!(!zh.contains("Could not confirm the previous key"));
    assert!(!zh.contains("Check the provider and key"));
    assert!(en.contains("Check the provider and key in Settings"));
    assert!(!en.contains("请在设置中核对"));
    for message in [zh, en] {
        assert!(!message.contains("original"));
        assert!(!message.contains("replacement"));
    }
}

#[test]
fn a_failed_file_fallback_warns_when_the_keychain_write_cannot_be_verified() {
    use openclicky_core::error::Lang;
    use openclicky_core::providers::KEY_NAME;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut store = SelfForgettingStore::durable();
    store.fail_file_write = true;
    store.unreadable = Some(SecretString::from("replacement"));

    let err = failed_provider_save(&store, &path);

    assert!(!path.exists());
    assert!(!*store.deleted.lock().unwrap());
    assert!(matches!(
        store.stored.lock().unwrap().as_slice(),
        [(name, value)] if name == KEY_NAME && value == "replacement"
    ));
    assert_eq!(err.code(), "E_IO");
    assert_key_recovery_warning(&err);
    let cause = openclicky_core::Error::Io("fallback write failed".into());
    for lang in [Lang::Zh, Lang::En] {
        assert!(err
            .user_message_in(lang)
            .contains(&cause.user_message_in(lang)));
    }
    assert_eq!(
        std::error::Error::source(&err).unwrap().to_string(),
        cause.to_string()
    );
}

#[test]
fn a_failed_recovery_read_leaves_the_unverified_key_alone() {
    use openclicky_core::providers::KEY_NAME;

    let mut store = SelfForgettingStore::durable();
    store
        .set(KEY_NAME, &SecretString::from("original"))
        .unwrap();
    store.unreadable = Some(SecretString::from("replacement"));

    let err = failed_config_rename(&store);

    assert_eq!(store.writes(), 2, "only the original and the candidate");
    assert!(!*store.deleted.lock().unwrap());
    assert_eq!(err.code(), "E_IO");
    assert_key_recovery_warning(&err);
}

#[test]
fn a_failed_save_with_an_uncertain_lookup_reports_that_recovery_needs_checking() {
    let store = SelfForgettingStore::durable();
    *store.reason.lock().unwrap() = Some("lookup failed".into());
    let err = failed_config_rename(&store);

    assert_eq!(err.code(), "E_IO");
    assert!(
        !*store.deleted.lock().unwrap(),
        "an older entry could be lost"
    );
    assert_key_recovery_warning(&err);
}

#[test]
fn a_failed_save_warns_when_only_the_fallback_restores_the_previous_key() {
    use openclicky_core::providers::KEY_NAME;

    let mut store = SelfForgettingStore::durable();
    let previous = SecretString::from("original");
    store.set(KEY_NAME, &previous).unwrap();
    store.fallback_on = Some(previous.clone());

    let err = failed_config_rename(&store);

    assert_eq!(err.code(), "E_IO");
    assert!(store.is_durable());
    assert!(store.degraded_reason().is_some());
    assert_eq!(store.get(KEY_NAME).unwrap(), Some(previous));
    assert_key_recovery_warning(&err);
}

#[test]
fn a_candidate_key_is_used_without_being_stored() {
    let store = SelfForgettingStore::memory_only();
    let config = Config::load(Path::new("/nonexistent/openclicky.toml")).unwrap();
    let http = FakeHttp::json(200, r#"{"data":[{"id":"gpt-real"}]}"#);
    let key = SecretString::from("sk-typed-by-the-user");

    let models = openclicky_core::providers::check_save(&config, http, Some(&key), "gpt-real")
        .expect("the list comes back");
    assert_eq!(models, vec!["gpt-real".to_string()]);
    assert_eq!(
        store.writes(),
        0,
        "trying a key is not keeping it; the save path is the one that writes"
    );
}

#[test]
fn a_store_that_forgets_the_key_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let store = SelfForgettingStore::memory_only();
    let mut cfg = Config::load(Path::new("/nonexistent/openclicky.toml")).unwrap();
    cfg.provider.base_url = "https://gateway.example/v1".into();

    let err = openclicky_core::providers::save_provider(
        &mut cfg,
        &path,
        FakeHttp::json(200, r#"{"data":[{"id":"gpt-real"}]}"#),
        store.as_ref(),
        Some(&SecretString::from("sk-typed-by-the-user")),
        "gpt-real",
    )
    .unwrap_err();

    // The marker lives in the message, not in a dedicated variant: `save_provider`
    // returns `BadRequest`, so the code is E_BAD_REQ and E_KEY_NOT_STORED is the
    // name the user is given.
    assert_eq!(err.code(), "E_BAD_REQ");
    assert!(
        err.user_message().contains("E_KEY_NOT_STORED"),
        "the marker the UI names: {}",
        err.user_message()
    );
    assert!(
        err.user_message()
            .contains("written, then not found when read back"),
        "the reason has to reach the user: {}",
        err.user_message()
    );
    assert!(
        store
            .get(openclicky_core::providers::KEY_NAME)
            .unwrap()
            .is_none(),
        "a key that will not survive the process must not stay behind, or the \
         settings card disappears and the user thinks it was saved"
    );
}
