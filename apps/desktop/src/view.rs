//! The shell's pure logic: a value in, a value out.
//!
//! These were mixed into `main.rs` between the `#[tauri::command]` functions, which
//! is the one place a reader cannot tell "this needs the app" from "this is a rule".
//! Nothing here touches Tauri state or the app handle, so every one of them is a
//! candidate for a unit test, and most of them have one in `main.rs` where the tests
//! already lived.
//!
//! The split is mechanical: no behaviour changed with the move, and the compiler is
//! what checked that.

use std::path::Path;

use openclicky_core::config::{Config, ProviderConfig};
use openclicky_core::error::{Lang, Reason};
use openclicky_core::memory::Memory;
use openclicky_core::ports::SecretString;

/// What is wrong with the file at `path`, given the config it produced.
///
/// A machine that has never been configured has no file, and `Config::load`
/// answers with the default, whose empty `chat_model` fails validation. Reporting
/// that would put a banner above the first-run card saying the same thing, on a
/// first launch that has done nothing wrong. The banner is for a file that exists
/// and is wrong.
///
/// Decided from the file's existence rather than from whether the first-run card
/// is showing: two states that depend on each other are two states that can
/// disagree.
pub(crate) fn config_issues(path: &Path, config: &Config) -> Vec<String> {
    if path.exists() {
        config.issues().iter().map(|i| i.text()).collect()
    } else {
        Vec::new()
    }
}

/// Replace the config-derived part of the banner, and leave everything else.
///
/// The banner holds two kinds of line: what the config file is wrong about, and notices a
/// running app raised (the Wayland input line, `E_INJECT_ACCESSIBILITY`, an overlay origin
/// warning). A save fixes the first and says nothing about the second, so replacing the whole
/// list made a provider save hide a standing notice until whatever raised it ran again — and
/// the accessibility repair button went with the injection line.
///
/// `previous` is what the last call contributed, so the entries to drop are known exactly
/// instead of guessed from their wording.
pub(crate) fn refresh_issues(
    issues: &mut Vec<String>,
    previous: &mut Vec<String>,
    path: &Path,
    config: &Config,
) {
    issues.retain(|line| !previous.contains(line));
    let next = config_issues(path, config);
    issues.extend(next.iter().cloned());
    *previous = next;
}

/// Read the config at start-up, and refuse to let a bad file kill the app.
///
/// `build_state` used to do `Config::load(...)?`. One unparsable character returned
/// `Err` out of the setup closure, `Builder::build` panicked on it, and
/// `#![windows_subsystem = "windows"]` meant a release Windows build printed nothing
/// at all: the app simply disappeared. The file is kept beside itself and the app
/// starts on defaults with the reason on the banner the user already reads.
pub(crate) fn load_config_at_startup(path: &Path) -> (Option<Config>, Vec<String>) {
    match Config::load(path) {
        Ok(config) => (Some(config), Vec::new()),
        Err(e) => {
            let backup = path.with_extension("toml.broken");
            let kept = std::fs::copy(path, &backup).is_ok();
            let kept_note = if kept {
                format!("，原文件已备份到 {}", backup.display())
            } else {
                String::new()
            };
            let issue = format!(
                "配置读不了（{}）{kept_note}，已按默认值启动，修好文件后点「重新读取配置」",
                e.user_message()
            );
            (None, vec![issue])
        }
    }
}

/// Read the file from disk again.
///
/// #65 cannot be closed by a restart, so the reload has to be reachable from the
/// banner that reports the problem. A file that no longer parses must not replace
/// the config the app is running on: the parse error becomes the issue and the
/// previous values survive until the file is valid again.
pub(crate) fn reload_from_disk(path: &Path, config: &mut Config) -> Vec<String> {
    match Config::load(path) {
        Ok(next) => {
            *config = next;
            config_issues(path, config)
        }
        Err(e) => vec![format!("配置读不了：{}", e.user_message())],
    }
}

/// Where a save or a model list goes.
///
/// The settings field is prefilled with the live address, so an empty field is a
/// deliberate reset to the kind's own default rather than "leave it alone".
/// `None` means the caller offered no field at all, and the config keeps what it
/// has. `#143` was the opposite of this: the model changed and the address did
/// not, so a leftover test endpoint kept answering.
pub(crate) fn apply_provider_target(config: &mut Config, typed: Option<&str>) {
    let Some(typed) = typed else { return };
    let trimmed = typed.trim().trim_end_matches('/');
    config.provider.base_url = if trimmed.is_empty() {
        config.provider.kind.default_base_url().to_string()
    } else {
        trimmed.to_string()
    };
}

/// Listing and saving must agree on both the address and which key to use.
/// A blank key can reuse the stored one only at the existing destination.
/// The caller holds the provider lock while reading the file and the key.
pub(crate) fn provider_draft(
    path: &Path,
    loaded: &ProviderConfig,
    address: Option<&str>,
    key: Option<&str>,
) -> Result<(Config, Option<SecretString>), String> {
    let mut config = Config::load(path).map_err(|e| e.user_message())?;
    if &config.provider != loaded {
        let reason = Reason::new(
            "服务商设置已更改。请在系统托盘菜单中选择「退出」，重新打开 OpenClicky，核对服务地址和模型。",
            "Provider settings changed. Choose Quit (退出) in the tray menu, reopen OpenClicky and verify the service address and model.",
        );
        return Err(reason.in_lang(Lang::from_env()).into());
    }
    apply_provider_target(&mut config, address);
    let key = key.map(str::trim).filter(|k| !k.is_empty());
    let changed =
        config.provider.base_url.trim_end_matches('/') != loaded.base_url.trim_end_matches('/');
    if key.is_none() && changed {
        return Err(openclicky_core::ui::label("key_for_address", Lang::from_env()).into());
    }
    Ok((config, key.map(SecretString::from)))
}

/// What the app has been told to remember, in the same words the prompt reads.
///
/// Memory could be written only from the CLI until now: `openclicky remember` had a
/// caller and the window did not (#42, #57). Reads were always wired — the prompt has
/// been getting `profile_text` and `projects_text` all along — so the gap was that
/// nothing in the app could put anything in them.
pub(crate) fn memory_view(memory: &Memory) -> serde_json::Value {
    serde_json::json!({
        "preferences": memory.profile_text().trim().to_string(),
        "projects": memory.projects_text().trim().to_string(),
        "over_budget": memory.profile_over_budget(),
    })
}

/// A remembered line becomes context on every later turn, so an empty one is noise
/// the model reads forever.
pub(crate) fn remember_guard(line: &str) -> Result<String, String> {
    let line = line.trim();
    if line.is_empty() {
        return Err("there is nothing to remember".into());
    }
    Ok(line.to_string())
}

pub(crate) fn health_view(report: &[openclicky_core::health::HealthLine]) -> serde_json::Value {
    let lang = openclicky_core::error::Lang::from_env();
    let lines: Vec<serde_json::Value> = report
        .iter()
        .map(|line| {
            serde_json::json!({
                "check": line.check.as_str(),
                "ok": line.ok(),
                "verdict": match line.verdict {
                    openclicky_core::health::Verdict::Ok => "ok",
                    openclicky_core::health::Verdict::NotChecked => "not_checked",
                    openclicky_core::health::Verdict::Fail => "fail",
                },
                "text": line.text_in(lang),
            })
        })
        .collect();
    serde_json::json!({ "ok": report.iter().all(|l| l.ok()), "lines": lines })
}

/// The wipe asks twice, and the second answer is a different value on purpose.
/// A checkbox the frontend remembers is a single decision; two calls are two.
pub(crate) fn wipe_guard(confirmed: bool) -> Result<(), String> {
    if confirmed {
        Ok(())
    } else {
        Err("deleting everything needs the confirmation step".into())
    }
}

pub(crate) fn wipe_report_view(report: &openclicky_core::deletion::Report) -> serde_json::Value {
    let steps: Vec<serde_json::Value> = report
        .steps
        .iter()
        .map(|s| {
            serde_json::json!({
                "step": s.step,
                "ok": s.ok,
                "detail": s.detail,
            })
        })
        .collect();
    serde_json::json!({
        "all_ok": report.all_ok() && report.remaining.is_empty(),
        "steps": steps,
        "remaining": report.remaining,
        "out_of_scope": report.out_of_scope,
    })
}

/// Scheduled tasks, in the shell. The scheduler already runs while the window is open
/// (see the minute thread in `build_state`); what was missing was a way to make one
/// without a terminal (#57).
pub(crate) fn routine_view(rows: &[openclicky_core::store::RoutineRow]) -> serde_json::Value {
    serde_json::json!(rows
        .iter()
        .map(|row| {
            serde_json::json!({
                "id": row.id,
                "name": row.name,
                "schedule": row.schedule,
                "goal": row.task_template,
                "enabled": row.enabled,
                "run_count": row.run_count,
                "failures": row.failures,
                // Three failures pause it in the scheduler, so the card can say why a
                // routine looks idle instead of leaving the person to guess.
                "paused": row.failures >= 3,
                // The row stores an instant in UTC; the schedule it came from is local,
                // so the card shows a local time. Slicing the RFC3339 string showed the
                // UTC clock with the offset cut off.
                "next_run": row
                    .next_run_at
                    .map(|t| {
                        t.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string()
                    })
                    .unwrap_or_default(),
                "last_result": row.last_result,
            })
        })
        .collect::<Vec<_>>())
}

/// The chips under the task box: things this person already asked for, newest first.
///
/// The budget in `core::suggest` had no producer, which is why that module read as
/// unwired (#46). The source is the task history the shell already owns: a completed
/// task is a request that worked, and repeating it is one click rather than retyping.
pub(crate) fn suggestion_view(
    budget: &openclicky_core::suggest::SuggestBudget,
    now: chrono::DateTime<chrono::Utc>,
    rows: &[&openclicky_core::store::TaskRow],
) -> serde_json::Value {
    let candidates: Vec<openclicky_core::suggest::Candidate> = rows
        .iter()
        // `completed_unverified` is a finish too: a direct answer, or a finish without
        // artifacts. Leaving it out hid the goals this app produces most often.
        .filter(|row| row.state == "completed" || row.state == "completed_unverified")
        .map(|row| openclicky_core::suggest::Candidate {
            name: row.name.clone(),
            goal: row.goal.clone(),
        })
        .collect();
    let chips = openclicky_core::suggest::chips(budget, now, &candidates, 3);
    serde_json::json!(chips
        .iter()
        .map(|c| serde_json::json!({ "name": c.name, "goal": c.goal }))
        .collect::<Vec<_>>())
}

/// Speech input from the window, the way the CLI's `dictate` does it (#57).
///
/// The transcript goes into the goal box instead of the focused app: the person is
/// looking at this window, and typing a task by voice is the one place the shell had no
/// input at all.
pub(crate) fn dictate_seconds(seconds: u64) -> Result<u64, String> {
    if !(1..=30).contains(&seconds) {
        return Err("dictation runs from 1 to 30 seconds".into());
    }
    Ok(seconds)
}

/// A dictation that produced nothing is not a goal.
pub(crate) fn dictate_text(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("nothing was heard".into());
    }
    Ok(text.to_string())
}
