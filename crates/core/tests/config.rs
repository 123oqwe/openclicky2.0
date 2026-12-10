//! A config file outlives the build that wrote it.
//!
//! `#133` removed two keys that nothing read: `provider.tts_model` and
//! `provider.region_hint`. A file on disk still carries them, so the thing worth
//! pinning is that removing them did not make an existing file unreadable.

use openclicky_core::config::Config;

const AN_OLD_FILE: &str = r#"
config_version = 1

[provider]
kind = "openai"
base_url = "https://api.openai.com/v1"
chat_model = "gpt-4o"
tts_model = "gpt-4o-mini-tts"
region_hint = "us-east"

[voice]
captions = true
max_answer_tokens = 900
"#;

#[test]
fn a_file_that_still_names_the_retired_keys_parses() {
    let cfg = Config::from_toml(AN_OLD_FILE).expect("a retired key must not be a parse error");
    assert_eq!(cfg.provider.chat_model, "gpt-4o");
    assert_eq!(cfg.provider.base_url, "https://api.openai.com/v1");
    assert_eq!(
        cfg.voice.max_answer_tokens, 900,
        "everything around the retired keys still arrives"
    );
}

#[test]
fn the_retired_keys_do_not_survive_a_save() {
    let cfg = Config::from_toml(AN_OLD_FILE).unwrap();
    let written = cfg.to_toml();
    assert!(
        !written.contains("tts_model"),
        "nothing reads it, so it must not be written back: {written}"
    );
    assert!(
        !written.contains("region_hint"),
        "nothing reads it, so it must not be written back: {written}"
    );
}

/// A banner line has to name the field it is about, and it has to speak the
/// reader's language. `validate` used to return finished Chinese sentences, so the
/// shell could only match them with `includes(..)` and an English reader got
/// Chinese anyway (#49).
#[test]
fn a_config_issue_names_its_field_in_both_languages() {
    use openclicky_core::config::Config;
    use openclicky_core::error::Lang;

    let mut config = Config::default();
    config.provider.base_url = "localhost:8080".into();
    config.voice.speech_speed = 3.0;

    let issues = config.issues();
    let fields: Vec<&str> = issues.iter().map(|i| i.field).collect();
    assert!(fields.contains(&"provider.base_url"), "{fields:?}");
    assert!(fields.contains(&"voice.speech_speed"), "{fields:?}");

    let english: String = issues
        .iter()
        .map(|i| i.text_in(Lang::En))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !english
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
        "English still carries Chinese: {english}"
    );

    let chinese: String = issues
        .iter()
        .map(|i| i.text_in(Lang::Zh))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        chinese
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
        "Chinese lost its Chinese: {chinese}"
    );

    // The check reads the value the client will use, not a trimmed copy of it.
    let mut padded = Config::default();
    padded.provider.base_url = " https://example.com".into();
    assert!(
        padded
            .issues()
            .iter()
            .any(|i| i.field == "provider.base_url"),
        "a leading space is still a broken URL at request time"
    );

    // Each budget field names itself, so the banner says which one to change.
    let mut spent = Config::default();
    spent.budget.daily_units = -5.0;
    let fields: Vec<&str> = spent.issues().iter().map(|i| i.field).collect();
    assert!(fields.contains(&"budget.daily_units"), "{fields:?}");
    assert!(!fields.contains(&"budget.monthly_units"), "{fields:?}");

    // The parser's reason survives: the reader is told which key is wrong.
    let mut bound = Config::default();
    bound.shortcuts.talk = "hyper+a".into();
    let english: String = bound
        .issues()
        .iter()
        .filter(|i| i.field == "shortcuts.talk")
        .map(|i| i.text_in(Lang::En))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        english.contains("unknown modifier"),
        "the cause is missing from {english:?}"
    );
}
