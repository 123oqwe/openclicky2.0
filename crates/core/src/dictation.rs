//! Dictation: incremental transcription, conservative cleanup, dictionary
//! learning and terminal safety (ADR-0013, ADR-0004).

use std::sync::{Arc, Mutex};

use chrono::Utc;

use crate::deps::Deps;
use crate::error::{Error, Result};
use crate::lock_or_recover;
use crate::ports::{InjectOutcome, TargetInfo, TargetKind};
use crate::text::{cleanup, terminal_safe};
use crate::AppEvent;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictEntry {
    pub heard: String,
    pub corrected: String,
}

/// Longest common prefix, then the new suffix. Never returns a negative suffix.
pub fn merge_partial(prev: &str, next: &str) -> (String, String) {
    let p: Vec<char> = prev.chars().collect();
    let n: Vec<char> = next.chars().collect();
    let mut k = 0;
    while k < p.len() && k < n.len() && p[k] == n[k] {
        k += 1;
    }
    let common: String = n.iter().take(k).collect();
    let suffix: String = n.iter().skip(k).collect();
    (common, suffix)
}

/// Replace words the user has corrected before.
pub fn apply_dictionary(text: &str, dict: &[(String, String)]) -> String {
    if dict.is_empty() {
        return text.to_string();
    }
    // Longest key first so "open clicky" wins over "clicky" at the same position.
    let mut entries: Vec<&(String, String)> = dict.iter().filter(|(h, _)| !h.is_empty()).collect();
    entries.sort_by_key(|(heard, _)| std::cmp::Reverse(heard.chars().count()));

    // One pass over the original text, never over the output. Chaining
    // `str::replace` meant B→C could rewrite a B that A→B had just produced, and
    // that a key could match inside a longer word ("cat" inside "concatenate").
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    'scan: while i < chars.len() {
        for (heard, corrected) in &entries {
            let key: Vec<char> = heard.chars().collect();
            let end = i + key.len();
            if end > chars.len() || chars[i..end] != key[..] {
                continue;
            }
            if !boundary_ok(&chars, i, end, &key) {
                continue;
            }
            out.push_str(corrected);
            i = end;
            continue 'scan;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// A match must not be glued to another word. Latin keys use the ASCII
/// alphanumeric set; keys without ASCII letters are treated as CJK, where the
/// separator is any other CJK character.
fn boundary_ok(chars: &[char], start: usize, end: usize, key: &[char]) -> bool {
    let latin = key.iter().any(|c| c.is_ascii_alphanumeric());
    let joins = |c: char| {
        if latin {
            c.is_ascii_alphanumeric()
        } else {
            is_cjk(c)
        }
    };
    let left_ok = start == 0 || !joins(chars[start - 1]);
    let right_ok = end >= chars.len() || !joins(chars[end]);
    left_ok && right_ok
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3040..=0x30FF)
}

/// Words that mean the sentence is about a credential, whatever the digits.
const SECRET_WORDS: [&str; 8] = [
    "密码",
    "验证码",
    "卡号",
    "cvv",
    "password",
    "one-time",
    "otp",
    "card number",
];

pub fn looks_secret(text: &str) -> bool {
    let lower = text.to_lowercase();
    SECRET_WORDS.iter().any(|w| lower.contains(w)) || has_card_number(&lower) || has_otp(&lower)
}

/// Why the text was refused, so the notice can name the reason instead of
/// repeating "looks like a password or a code" to a user who just dictated an
/// order number.
pub fn secret_reason(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    if SECRET_WORDS.iter().any(|w| lower.contains(w)) {
        return Some("这段话里出现了密码、验证码或卡号这类词");
    }
    if has_card_number(&lower) {
        return Some("这段数字通过了银行卡校验");
    }
    if has_otp(&lower) {
        return Some("这段数字像一次性验证码");
    }
    None
}

/// Luhn check over any 13-19 digit run, so a dictation of a card number is
/// stopped even when nobody says the word "card".
fn has_card_number(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_digit() || c == ' ' || c == '-'))
        .map(|chunk| {
            chunk
                .chars()
                .filter(char::is_ascii_digit)
                .collect::<String>()
        })
        .any(|digits| (13..=19).contains(&digits.len()) && luhn(&digits))
}

fn luhn(digits: &str) -> bool {
    let mut sum = 0u32;
    let mut double = false;
    for c in digits.chars().rev() {
        let Some(d) = c.to_digit(10) else {
            return false;
        };
        let mut d = d;
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum.is_multiple_of(10)
}

/// Words that make a six-to-eight digit run a code rather than a number someone
/// wanted written down. "code" is safe here only because a cue alone is not
/// enough: the text must also contain a six-to-eight digit run, so "把这段 code
/// 记一下" passes while "the code is 123456" does not.
const OTP_CUES: [&str; 10] = [
    "验证码",
    "动态码",
    "安全码",
    "一次性密码",
    "otp",
    "one-time",
    "one time",
    "2fa",
    "two-factor",
    "code",
];

/// A code is a number *in a context*, not a number with six digits. The old rule
/// blocked every six-to-eight digit token, so "把订单号 20261125 记一下" was
/// refused and the user had no way past it. Missing a code costs one retype;
/// blocking a number someone meant to dictate costs the whole feature.
fn has_otp(text: &str) -> bool {
    let lower = text.to_lowercase();
    if !OTP_CUES.iter().any(|cue| lower.contains(cue)) {
        return false;
    }
    lower.split_whitespace().any(|tok| {
        let t = tok.trim_matches(|c: char| !c.is_ascii_digit());
        (6..=8).contains(&t.len()) && t.chars().all(|c| c.is_ascii_digit())
    })
}

/// CJK text must not gain a space after it.
pub fn join_without_space(language: &str) -> bool {
    matches!(language, "zh" | "ja" | "th" | "ko")
}

pub struct DictationEngine {
    deps: Arc<Deps>,
    started: Mutex<Option<std::time::Instant>>,
    injected: Mutex<String>,
    learned: Mutex<Vec<DictEntry>>,
}

pub struct DictationResult {
    pub final_text: String,
    pub injected_text: String,
    pub outcome: Option<InjectOutcome>,
    pub charged_units: f64,
}

/// Who the finished transcript is for.
///
/// The hotkey path types into the frontmost app. The window asks for the text so it can
/// put it in its own box, and typing it as well would send the same sentence somewhere
/// the person is not looking (#57).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishTarget {
    FocusedApp,
    Caller,
}

impl DictationEngine {
    pub fn new(deps: Arc<Deps>) -> Self {
        let learned = deps
            .store
            .dict()
            .unwrap_or_default()
            .into_iter()
            .map(|(h, c)| DictEntry {
                heard: h,
                corrected: c,
            })
            .collect();
        Self {
            deps,
            started: Mutex::new(None),
            injected: Mutex::new(String::new()),
            learned: Mutex::new(learned),
        }
    }

    pub fn start(&self) -> Result<()> {
        let mut started = lock_or_recover(&self.started);
        if started.is_some() {
            return Err(Error::State("已经在录音了".into()));
        }
        self.deps.audio.start()?;
        *started = Some(std::time::Instant::now());
        lock_or_recover(&self.injected).clear();
        drop(started);
        self.deps
            .emit(AppEvent::State(crate::voice::State::Dictating));
        Ok(())
    }

    /// Called by the shell every ~700ms. Returns the newly typed suffix.
    pub fn tick(&self) -> Result<Option<String>> {
        let (session, clip) = {
            let started = lock_or_recover(&self.started);
            let Some(session) = *started else {
                return Ok(None);
            };
            (session, self.deps.audio.snapshot()?)
        };
        if clip.duration_ms() < 300 {
            return Ok(None);
        }
        let dict = lock_or_recover(&self.learned).clone();
        let pairs: Vec<(String, String)> = dict
            .iter()
            .map(|d| (d.heard.clone(), d.corrected.clone()))
            .collect();
        let hint = if pairs.is_empty() {
            None
        } else {
            Some(
                pairs
                    .iter()
                    .map(|(h, _)| h.clone())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        };
        if !self.deps.usage.can_start(self.deps.clock.now())? {
            self.deps.emit(AppEvent::Notice {
                code: "E_BUDGET".into(),
                message: "今天的额度用完了，听写已暂停。".into(),
            });
            return Ok(None);
        }
        let transcript = self.deps.stt.transcribe(&clip, hint.as_deref())?;
        let text = apply_dictionary(&transcript.text, &pairs);
        // A release can finish this dictation while transcription is in flight.
        let mut injected = {
            let started = lock_or_recover(&self.started);
            if *started != Some(session) {
                return Ok(None);
            }
            lock_or_recover(&self.injected)
        };
        let (_common, suffix) = merge_partial(&injected, &text);
        if suffix.trim().is_empty() {
            return Ok(None);
        }
        if looks_secret(&text) {
            drop(injected);
            self.deps.emit(AppEvent::Notice {
                code: "E_SECRET".into(),
                message: format!(
                    "{}，我不会代填。",
                    secret_reason(&text).unwrap_or("这段话不能代填")
                ),
            });
            return Ok(None);
        }
        let target = self.deps.injector.focused();
        let kind = target
            .as_ref()
            .map(|t| t.kind)
            .unwrap_or(TargetKind::Unknown);
        let payload = if kind == TargetKind::Terminal {
            terminal_safe(&suffix)
        } else {
            suffix.clone()
        };
        if let Some(t) = &target {
            let _ = self.deps.injector.inject(&payload, t);
        }
        injected.push_str(&suffix);
        drop(injected);
        if target.is_some() {
            self.deps.emit(AppEvent::Dictation {
                text: payload.clone(),
                partial: true,
            });
        }
        Ok(Some(payload))
    }

    pub fn finish(&self) -> Result<DictationResult> {
        self.finish_with(FinishTarget::FocusedApp)
    }

    pub fn finish_with(&self, target_kind: FinishTarget) -> Result<DictationResult> {
        let (clip, injected) = {
            let mut started = lock_or_recover(&self.started);
            if started.take().is_none() {
                return Err(Error::State("尚未开始录音".into()));
            }
            let clip = self.deps.audio.stop()?;
            let injected = std::mem::take(&mut *lock_or_recover(&self.injected));
            (clip, injected)
        };
        if clip.duration_ms() < 200 {
            self.deps.emit(AppEvent::State(crate::voice::State::Idle));
            return Err(Error::TooShort);
        }
        let dict = lock_or_recover(&self.learned).clone();
        let pairs: Vec<(String, String)> = dict
            .iter()
            .map(|d| (d.heard.clone(), d.corrected.clone()))
            .collect();
        if !self.deps.usage.can_start(self.deps.clock.now())? {
            self.deps.emit(AppEvent::State(crate::voice::State::Idle));
            return Err(Error::BudgetExhausted);
        }
        let transcript = self.deps.stt.transcribe(&clip, None)?;
        let raw = if transcript.text.trim().is_empty() {
            injected.clone()
        } else {
            transcript.text
        };

        // Tail correction: only when the edit is small, to avoid flicker.
        let mut final_text = apply_dictionary(&raw, &pairs);
        if !injected.is_empty() {
            let tail: String = injected
                .chars()
                .rev()
                .take(40)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let candidate = &final_text;
            if edit_distance(&tail, candidate) > (candidate.chars().count() / 4).max(4) {
                final_text = injected.clone();
            }
        }

        if target_kind == FinishTarget::Caller {
            let units = self.deps.usage.meter(&crate::usage::MeterInput {
                kind: crate::usage::UsageKind::Dictation,
                task_id: None,
                session_id: None,
                step: None,
                started_at: Utc::now(),
                now: Utc::now(),
                outcome: crate::usage::UsageOutcome::Completed,
                task_already_charged: false,
                tokens: None,
            })?;
            self.deps.emit(AppEvent::State(crate::voice::State::Idle));
            return Ok(DictationResult {
                final_text,
                injected_text: injected,
                outcome: None,
                charged_units: units,
            });
        }

        let target = self.deps.injector.focused().unwrap_or(TargetInfo {
            app: "unknown".into(),
            kind: TargetKind::Unknown,
        });
        if looks_secret(&final_text) {
            self.deps.emit(AppEvent::Notice {
                code: "E_SECRET".into(),
                message: format!(
                    "{}，我不代填。请自己输入。",
                    secret_reason(&final_text).unwrap_or("这段话不能代填")
                ),
            });
            self.deps.emit(AppEvent::State(crate::voice::State::Idle));
            return Ok(DictationResult {
                final_text,
                injected_text: injected,
                outcome: None,
                charged_units: 0.0,
            });
        }

        // tick() has already typed every suffix it announced. Typing `final_text`
        // here put the whole utterance on screen a second time, and the only test
        // that reached this code had no focused target, so tick() never injected
        // and the duplicate looked correct. `#101`.
        let (_, remaining) = merge_partial(&injected, &final_text);
        let mut injected_text = injected.clone();
        injected_text.push_str(&remaining);
        let payload = if target.kind == TargetKind::Terminal {
            terminal_safe(&remaining)
        } else {
            cleanup(&remaining)
        };
        // Nothing left to type is a normal ending: tick() already put every suffix
        // on screen. The dictation still happened, so it is still metered; only the
        // injection is skipped.
        if payload.trim().is_empty() {
            self.deps.emit(AppEvent::State(crate::voice::State::Idle));
            let units = self.deps.usage.meter(&crate::usage::MeterInput {
                kind: crate::usage::UsageKind::Dictation,
                task_id: None,
                session_id: None,
                step: None,
                started_at: Utc::now(),
                now: Utc::now(),
                outcome: crate::usage::UsageOutcome::Completed,
                task_already_charged: false,
                tokens: None,
            })?;
            return Ok(DictationResult {
                final_text,
                injected_text,
                outcome: None,
                charged_units: units,
            });
        }
        // Asking to type without Accessibility is what raises the system's
        // "would like to control this computer" dialog, which offers System
        // Settings and Deny and no Allow. The dialog is not a request this app
        // can turn into a permission, so the answer is to not raise it, and to
        // say on the banner what is missing instead. `#144`.
        if !self.deps.permissions.accessibility() {
            self.deps.emit(AppEvent::Notice {
                code: "E_INJECT_ACCESSIBILITY".into(),
                message: "听写需要辅助功能权限，这次没有替你输入。系统设置 → 隐私与安全性 → 辅助功能，给 OpenClicky 打勾后再试。".into(),
            });
            self.deps.emit(AppEvent::State(crate::voice::State::Idle));
            return Ok(DictationResult {
                final_text: payload,
                injected_text: injected,
                outcome: None,
                charged_units: 0.0,
            });
        }
        let outcome = self.deps.injector.inject(&payload, &target).ok();
        self.deps.emit(AppEvent::Dictation {
            text: payload.clone(),
            partial: false,
        });
        self.deps.emit(AppEvent::State(crate::voice::State::Idle));

        let units = self.deps.usage.meter(&crate::usage::MeterInput {
            kind: crate::usage::UsageKind::Dictation,
            task_id: None,
            session_id: None,
            step: None,
            started_at: Utc::now(),
            now: Utc::now(),
            outcome: crate::usage::UsageOutcome::Completed,
            task_already_charged: false,
            tokens: None,
        })?;

        Ok(DictationResult {
            final_text,
            injected_text,
            outcome,
            charged_units: units,
        })
    }

    /// Learn a correction the user made within the learning window.
    pub fn learn(&self, heard: &str, corrected: &str) -> Result<bool> {
        let Some(started) = *lock_or_recover(&self.started) else {
            return Ok(false);
        };
        if started.elapsed().as_secs() > 20 {
            return Ok(false);
        }
        let heard = heard.trim();
        let corrected = corrected.trim();
        if heard.is_empty() || corrected.is_empty() || heard == corrected {
            return Ok(false);
        }
        self.deps.store.upsert_dict(heard, corrected, Utc::now())?;
        lock_or_recover(&self.learned).push(DictEntry {
            heard: heard.into(),
            corrected: corrected.into(),
        });
        Ok(true)
    }

    pub fn cancel(&self) -> Result<()> {
        let mut started = lock_or_recover(&self.started);
        if started.take().is_none() {
            return Ok(());
        }
        let _ = self.deps.audio.stop();
        lock_or_recover(&self.injected).clear();
        drop(started);
        self.deps.emit(AppEvent::State(crate::voice::State::Idle));
        Ok(())
    }
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_grows_the_suffix() {
        let (common, suffix) = merge_partial("hello wor", "hello world");
        assert_eq!(common, "hello wor");
        assert_eq!(suffix, "ld");
    }

    #[test]
    fn merge_is_stable_when_nothing_new() {
        let (_, suffix) = merge_partial("same", "same");
        assert_eq!(suffix, "");
    }

    #[test]
    fn merge_handles_rewrite() {
        let (common, suffix) = merge_partial("I scream", "I screen");
        assert_eq!(common, "I scre");
        assert_eq!(suffix, "en");
    }

    #[test]
    fn terminal_safety_flattens_newlines() {
        assert_eq!(terminal_safe("rm -rf /\n echo hi"), "rm -rf / echo hi");
    }

    #[test]
    fn cleanup_removes_dashes_and_capitalises() {
        assert_eq!(cleanup("hello — world"), "Hello world");
    }

    #[test]
    fn dictionary_prefers_longest_key() {
        let dict = vec![
            ("clicky".to_string(), "Clicky".to_string()),
            ("hey clicky".to_string(), "OpenClicky".to_string()),
        ];
        assert_eq!(
            apply_dictionary("hey clicky is here", &dict),
            "OpenClicky is here"
        );
    }

    #[test]
    fn secrets_are_detected() {
        assert!(looks_secret("my password is hunter2"));
        assert!(looks_secret("验证码是 123456"));
        assert!(!looks_secret("write a short reply"));
    }

    #[test]
    fn card_numbers_are_detected_by_luhn_even_without_the_word() {
        assert!(looks_secret("4111 1111 1111 1111"));
        assert!(looks_secret("4111111111111111"));
        assert!(!looks_secret("4111 1111 1111 1112"));
    }

    #[test]
    fn one_time_codes_are_detected_but_years_are_not() {
        assert!(looks_secret("the code is 123456"));
        assert!(!looks_secret("we ship in 2026"));
        assert!(!looks_secret("it costs 1234"));
    }

    #[test]
    fn a_bare_long_number_is_no_longer_a_code() {
        // This used to be true, on the shape of the number alone. #110 is that
        // behaviour: it refused "把订单号 20261125 记一下" with no way past it.
        assert!(!looks_secret("use 90817263 now"));
        assert!(!looks_secret("把订单号 20261125 记一下"));
    }

    #[test]
    fn edit_distance_basic() {
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
    }
}

#[cfg(test)]
mod number_and_word_boundary_tests {
    use super::*;

    fn dict() -> Vec<(String, String)> {
        vec![("cat".to_string(), "dog".to_string())]
    }

    #[test]
    fn a_dictionary_key_does_not_reach_inside_a_longer_word() {
        assert_eq!(apply_dictionary("concatenate", &dict()), "concatenate");
        assert_eq!(apply_dictionary("the cat sat", &dict()), "the dog sat");
    }

    #[test]
    fn a_dictionary_rewrite_does_not_feed_the_next_entry() {
        let chain = vec![
            ("cat".to_string(), "dog".to_string()),
            ("dog".to_string(), "bird".to_string()),
        ];
        assert_eq!(
            apply_dictionary("cat", &chain),
            "dog",
            "the second entry must see the original text, not the first result"
        );
    }

    #[test]
    fn a_cjk_key_replaces_only_where_it_is_not_glued_to_more_cjk() {
        let d = vec![("点钟".to_string(), "点整".to_string())];
        assert_eq!(apply_dictionary("三点钟了", &d), "三点钟了");
        assert_eq!(apply_dictionary("三点钟", &d), "三点钟");
        assert_eq!(apply_dictionary("现在 点钟 了", &d), "现在 点整 了");
    }

    #[test]
    fn an_order_number_is_not_a_verification_code() {
        assert!(!looks_secret("把订单号 20261125 记一下"));
        assert!(!looks_secret("这个数是 1234567"));
        assert!(!looks_secret("123456"));
    }

    #[test]
    fn a_code_someone_names_is_still_a_code() {
        assert!(looks_secret("验证码是 483920"));
        assert!(looks_secret("the OTP is 483920"));
        assert!(looks_secret("the code is 123456"));
    }

    #[test]
    fn a_card_number_is_still_refused() {
        assert!(looks_secret("卡号 4111 1111 1111 1111"));
    }
}

#[cfg(test)]
mod refusal_reason_tests {
    use super::*;

    #[test]
    fn the_notice_can_name_which_rule_fired() {
        assert!(secret_reason("4111 1111 1111 1111")
            .unwrap()
            .contains("银行卡"));
        assert!(secret_reason("卡号 4111 1111 1111 1111")
            .unwrap()
            .contains("卡号"));
        assert!(secret_reason("验证码是 483920").unwrap().contains("验证码"));
        assert!(secret_reason("use 90817263 now").is_none());
    }
}
