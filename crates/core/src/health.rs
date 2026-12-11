//! The four things that make the app appear broken, checked in one place.
//!
//! A screen-recording grant that needs a restart, a microphone that is not there,
//! a missing key: from the outside these all look like "the app does nothing", and
//! the person has no way to tell them apart. The CLI had `doctor` and the app had
//! nothing (#56).
//!
//! The checks are a closed set and the report always has one line for each, in
//! order. A caller cannot forget one, and a reader can compare two reports line by
//! line. The facts are collected at the boundary (permissions, the keychain, one
//! request) and passed in, so this module stays a rule rather than a batch of
//! platform calls.

use crate::error::{Lang, Reason};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    ScreenRecording,
    Accessibility,
    Microphone,
    Model,
}

impl Check {
    pub const ALL: [Check; 4] = [
        Check::ScreenRecording,
        Check::Accessibility,
        Check::Microphone,
        Check::Model,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Check::ScreenRecording => "screen_recording",
            Check::Accessibility => "accessibility",
            Check::Microphone => "microphone",
            Check::Model => "model",
        }
    }
}

/// What the boundary knows. Three permissions, and the result of one small request.
#[derive(Debug, Clone, Default)]
pub struct Probe {
    pub screen_recording: bool,
    pub accessibility: bool,
    pub microphone: bool,
    pub has_key: bool,
    pub model: String,
    /// `None` means the request worked. `Some` is why it did not.
    pub model_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HealthLine {
    pub check: Check,
    pub ok: bool,
    pub detail: Reason,
}

impl HealthLine {
    pub fn text_in(&self, lang: Lang) -> String {
        format!("{}: {}", self.check.as_str(), self.detail.in_lang(lang))
    }

    pub fn text(&self) -> String {
        self.text_in(Lang::from_env())
    }
}

/// One line per check, always four, in `Check::ALL` order.
pub fn report(probe: &Probe) -> Vec<HealthLine> {
    Check::ALL
        .into_iter()
        .map(|check| match check {
            Check::ScreenRecording if probe.screen_recording => HealthLine {
                check,
                ok: true,
                detail: Reason::new("已允许", "granted"),
            },
            Check::ScreenRecording => HealthLine {
                check,
                ok: false,
                detail: Reason::new(
                    "没有权限。在系统设置里打开屏幕录制，然后重启应用",
                    "not granted. Turn on Screen Recording in system settings, then restart the app",
                ),
            },
            Check::Accessibility if probe.accessibility => HealthLine {
                check,
                ok: true,
                detail: Reason::new("已允许", "granted"),
            },
            Check::Accessibility => HealthLine {
                check,
                ok: false,
                detail: Reason::new(
                    "没有权限。听写和工具都靠它，在系统设置里打开辅助功能",
                    "not granted. Dictation and the tools need it; turn on Accessibility in system settings",
                ),
            },
            Check::Microphone if probe.microphone => HealthLine {
                check,
                ok: true,
                detail: Reason::new("已允许", "granted"),
            },
            Check::Microphone => HealthLine {
                check,
                ok: false,
                detail: Reason::new(
                    "没有权限，或者没有输入设备。按住说话会没有声音",
                    "not granted, or no input device. Holding the key produces silence",
                ),
            },
            Check::Model if !probe.has_key => HealthLine {
                check,
                ok: false,
                detail: Reason::new(
                    "还没有存 API key",
                    "no API key is stored",
                ),
            },
            Check::Model if probe.model.trim().is_empty() => HealthLine {
                check,
                ok: false,
                detail: Reason::new(
                    "有 key，但还没选模型",
                    "the key is there, but no model is chosen",
                ),
            },
            Check::Model => match &probe.model_error {
                None => HealthLine {
                    check,
                    ok: true,
                    detail: Reason::arg("{} 能正常回答", "{} answers", probe.model.trim()),
                },
                Some(why) => HealthLine {
                    check,
                    ok: false,
                    // Model and reason are two facts, so they are two placeholders
                    // rather than one string glued together.
                    detail: Reason::args(
                        "{} 的请求被拒绝：{}",
                        "{} refused the request: {}",
                        &[&probe.model.trim(), why],
                    ),
                },
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy() -> Probe {
        Probe {
            screen_recording: true,
            accessibility: true,
            microphone: true,
            has_key: true,
            model: "gpt-5".into(),
            model_error: None,
        }
    }

    #[test]
    fn every_check_appears_once_in_a_fixed_order() {
        let lines = report(&Probe::default());
        let order: Vec<&str> = lines.iter().map(|l| l.check.as_str()).collect();
        assert_eq!(
            order,
            vec!["screen_recording", "accessibility", "microphone", "model"],
            "the shell renders these in order and cannot drop one"
        );
    }

    #[test]
    fn a_healthy_setup_says_so_in_both_languages() {
        let lines = report(&healthy());
        assert!(lines.iter().all(|l| l.ok), "{lines:?}");
        for line in &lines {
            let english = line.text_in(Lang::En);
            assert!(
                !english
                    .chars()
                    .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "English still carries Chinese: {english}"
            );
            assert!(
                line.text_in(Lang::Zh)
                    .chars()
                    .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "Chinese lost its Chinese: {}",
                line.text_in(Lang::Zh)
            );
        }
    }

    #[test]
    fn a_missing_permission_names_the_setting() {
        let lines = report(&Probe {
            screen_recording: false,
            ..healthy()
        });
        let line = lines
            .iter()
            .find(|l| l.check == Check::ScreenRecording)
            .unwrap();
        assert!(!line.ok);
        assert!(
            line.text_in(Lang::En).contains("Screen Recording"),
            "{}",
            line.text_in(Lang::En)
        );
    }

    #[test]
    fn a_model_failure_carries_the_reason() {
        let lines = report(&Probe {
            model_error: Some("401".into()),
            ..healthy()
        });
        let line = lines.iter().find(|l| l.check == Check::Model).unwrap();
        assert!(!line.ok);
        let english = line.text_in(Lang::En);
        assert!(
            english.contains("gpt-5") && english.contains("401"),
            "{english}"
        );
    }

    #[test]
    fn a_missing_key_is_not_the_same_as_a_failed_request() {
        let no_key = report(&Probe {
            has_key: false,
            ..healthy()
        });
        let line = no_key.iter().find(|l| l.check == Check::Model).unwrap();
        assert!(
            line.text_in(Lang::En).contains("API key"),
            "{}",
            line.text_in(Lang::En)
        );
    }
}
