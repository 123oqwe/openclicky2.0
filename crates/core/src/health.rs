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

/// What the boundary knows: two booleans, the microphone's own state, and what one
/// small request said.
///
/// The microphone is not a boolean. "Not asked yet" is fixed by holding the key,
/// "denied" is fixed in system settings, and merging them told people to open a
/// setting for a prompt they had never seen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MicState {
    Granted,
    #[default]
    NotAsked,
    Denied,
}

/// What the provider said about the configured model.
///
/// `NotChecked` exists because the CLI's `doctor` does not go online unless asked,
/// and a line that reports "works" without asking is a claim. It also keeps the line
/// honest about what was measured: listing is not chatting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Listing {
    #[default]
    NotChecked,
    Accepted,
    Refused(String),
}

#[derive(Debug, Clone, Default)]
pub struct Probe {
    pub screen_recording: bool,
    pub accessibility: bool,
    pub mic: MicState,
    pub has_key: bool,
    pub model: String,
    pub listing: Listing,
}

/// Three answers, not two. A check that was not run is not a pass, and calling it
/// one is how "all green" ends up meaning less than it looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Fail,
    NotChecked,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HealthLine {
    pub check: Check,
    pub verdict: Verdict,
    pub detail: Reason,
}

impl HealthLine {
    pub fn ok(&self) -> bool {
        self.verdict == Verdict::Ok
    }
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
    let line = |check, verdict, detail| HealthLine {
        check,
        verdict,
        detail,
    };
    Check::ALL
        .into_iter()
        .map(|check| match check {
            Check::ScreenRecording if probe.screen_recording => line(
                check,
                Verdict::Ok,
                Reason::new("已允许", "granted"),
            ),
            Check::ScreenRecording => line(
                check,
                Verdict::Fail,
                Reason::new(
                    "没有权限。在系统设置里打开屏幕录制，然后重启应用",
                    "not granted. Turn on Screen Recording in system settings, then restart the app",
                ),
            ),
            Check::Accessibility if probe.accessibility => {
                line(check, Verdict::Ok, Reason::new("已允许", "granted"))
            }
            Check::Accessibility => line(
                check,
                Verdict::Fail,
                Reason::new(
                    "没有权限。听写和工具都靠它，在系统设置里打开辅助功能",
                    "not granted. Dictation and the tools need it; turn on Accessibility in system settings",
                ),
            ),
            Check::Microphone => match probe.mic {
                MicState::Granted => line(
                    check,
                    Verdict::Ok,
                    Reason::new("已允许", "granted"),
                ),
                MicState::NotAsked => line(
                    check,
                    Verdict::Fail,
                    Reason::new(
                        "还没问过。按住说话一次，系统会弹窗；没弹就是被前面拒过",
                        "not asked yet. Hold the key once and the system asks; no prompt means it was refused earlier",
                    ),
                ),
                MicState::Denied => line(
                    check,
                    Verdict::Fail,
                    Reason::new(
                        "被拒绝了。在系统设置里打开麦克风，然后重启应用",
                        "denied. Turn on the microphone in system settings, then restart the app",
                    ),
                ),
            },
            Check::Model if !probe.has_key => line(
                check,
                Verdict::Fail,
                Reason::new("还没有存 API key", "no API key is stored"),
            ),
            Check::Model if probe.model.trim().is_empty() => line(
                check,
                Verdict::Fail,
                Reason::new(
                    "有 key，但还没选模型",
                    "the key is there, but no model is chosen",
                ),
            ),
            Check::Model => match &probe.listing {
                Listing::NotChecked => line(
                    check,
                    Verdict::NotChecked,
                    Reason::new(
                        "没检查（没开 online）",
                        "not checked (it was not run online)",
                    ),
                ),
                Listing::Accepted => line(
                    check,
                    Verdict::Ok,
                    Reason::arg(
                        "{} 在这个 provider 的列表里",
                        "{} is in this provider's list",
                        probe.model.trim(),
                    ),
                ),
                Listing::Refused(why) => line(
                    check,
                    Verdict::Fail,
                    Reason::args(
                        "{} 被这个 provider 拒绝了：{}",
                        "{} was refused by this provider: {}",
                        &[&probe.model.trim(), why],
                    ),
                ),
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
            mic: MicState::Granted,
            has_key: true,
            model: "gpt-5".into(),
            listing: Listing::Accepted,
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
        assert!(lines.iter().all(HealthLine::ok), "{lines:?}");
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
        assert!(!line.ok());
        assert!(
            line.text_in(Lang::En).contains("Screen Recording"),
            "{}",
            line.text_in(Lang::En)
        );
    }

    /// "Not checked" is its own answer. Reporting a pass without asking is how a
    /// green report stops meaning anything.
    #[test]
    fn an_unchecked_model_is_not_a_pass() {
        let lines = report(&Probe {
            listing: Listing::NotChecked,
            ..healthy()
        });
        let line = lines.iter().find(|l| l.check == Check::Model).unwrap();
        assert_eq!(line.verdict, Verdict::NotChecked);
        assert!(!line.ok());
        assert!(
            line.text_in(Lang::En).contains("not checked"),
            "{}",
            line.text_in(Lang::En)
        );
    }

    /// Listing the model is what was measured, so the line says that. Saying "it
    /// answers" was a claim one step beyond the evidence.
    #[test]
    fn a_listed_model_says_listed_not_answered() {
        let lines = report(&healthy());
        let line = lines.iter().find(|l| l.check == Check::Model).unwrap();
        let english = line.text_in(Lang::En);
        assert!(english.contains("in this provider's list"), "{english}");
        assert!(!english.contains("answers"), "{english}");
    }

    #[test]
    fn a_refused_model_carries_the_reason() {
        let lines = report(&Probe {
            listing: Listing::Refused("404".into()),
            ..healthy()
        });
        let line = lines.iter().find(|l| l.check == Check::Model).unwrap();
        assert!(!line.ok());
        let english = line.text_in(Lang::En);
        assert!(
            english.contains("gpt-5") && english.contains("404"),
            "{english}"
        );
    }

    #[test]
    fn a_missing_key_is_not_the_same_as_a_refused_request() {
        let lines = report(&Probe {
            has_key: false,
            ..healthy()
        });
        let line = lines.iter().find(|l| l.check == Check::Model).unwrap();
        assert!(
            line.text_in(Lang::En).contains("API key"),
            "{}",
            line.text_in(Lang::En)
        );
    }

    /// "Not asked" and "denied" are different fixes, so they are different lines.
    #[test]
    fn the_microphone_states_do_not_share_a_sentence() {
        let asked = report(&Probe {
            mic: MicState::NotAsked,
            ..healthy()
        });
        let denied = report(&Probe {
            mic: MicState::Denied,
            ..healthy()
        });
        let pick = |lines: &[HealthLine]| {
            lines
                .iter()
                .find(|l| l.check == Check::Microphone)
                .unwrap()
                .text_in(Lang::En)
        };
        assert_ne!(pick(&asked), pick(&denied));
        assert!(pick(&denied).contains("denied"), "{}", pick(&denied));
    }
}
