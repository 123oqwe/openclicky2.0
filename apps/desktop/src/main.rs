//! Desktop shell: windows, global hotkey and commands. No business rules here.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use openclicky_core::agent::runner::{self, AgentDeps, CancelToken};
use openclicky_core::agent::{Checkpoint, TaskRunner};
use openclicky_core::config::Config;
use openclicky_core::deps::Deps;
use openclicky_core::dictation::DictationEngine;
use openclicky_core::geom::PointerPlan;
use openclicky_core::hotkey::{Binding, Gesture, Modifier};
use openclicky_core::memory::Memory;
use openclicky_core::ports::*;
use openclicky_core::privacy::CaptureReason;
use openclicky_core::providers;
use openclicky_core::router;
use openclicky_core::store::{Store, TaskRow};
use openclicky_core::tools::{Registry, Risk};
use openclicky_core::usage::UsageMeter;
use openclicky_core::voice::VoiceEngine;
use openclicky_core::AppEvent;
use openclicky_platform::audio::CpalAudio;
use openclicky_platform::capture::XcapScreen;
use openclicky_platform::commands::SystemCommands;
use openclicky_platform::http::UreqTransport;
use openclicky_platform::input::PlatformInjector;
use openclicky_platform::paths::Paths;
use openclicky_platform::permissions as platform_permissions;
use openclicky_platform::singleton::Singleton;
use openclicky_platform::speech::SystemSpeech;
use tauri::{Emitter, Manager, State as TauriState};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

struct ReloadableChat {
    http: Arc<dyn HttpTransport>,
    secrets: Arc<dyn Secrets>,
    config: Arc<RwLock<Config>>,
}

impl ChatProvider for ReloadableChat {
    fn complete(&self, req: &ChatRequest) -> openclicky_core::Result<ChatResponse> {
        let cfg = self.config.read().unwrap().clone();
        providers::build(&cfg, self.http.clone(), self.secrets.clone())?.complete(req)
    }
    fn complete_stream(
        &self,
        req: &ChatRequest,
        on_delta: &mut dyn FnMut(&str),
        stop: &dyn Fn() -> bool,
    ) -> openclicky_core::Result<ChatResponse> {
        let cfg = self.config.read().unwrap().clone();
        providers::build(&cfg, self.http.clone(), self.secrets.clone())?
            .complete_stream(req, on_delta, stop)
    }
    fn list_models(&self) -> openclicky_core::Result<Vec<String>> {
        let cfg = self.config.read().unwrap().clone();
        providers::build(&cfg, self.http.clone(), self.secrets.clone())?.list_models()
    }
}

struct ReloadableStt {
    http: Arc<dyn HttpTransport>,
    secrets: Arc<dyn Secrets>,
    config: Arc<RwLock<Config>>,
}

impl Transcriber for ReloadableStt {
    fn transcribe(
        &self,
        clip: &AudioClip,
        prompt: Option<&str>,
    ) -> openclicky_core::Result<Transcript> {
        let cfg = self.config.read().unwrap().clone();
        // One door, shared with the CLI: an Anthropic key without `stt_base_url`
        // has no endpoint, and finding that out by speaking is finding out too late.
        providers::transcriber(&cfg, self.secrets.as_ref(), self.http.clone())?
            .transcribe(clip, prompt)
    }
}

struct AppState {
    engine: Arc<VoiceEngine>,
    runner: Arc<TaskRunner>,
    store: Arc<Store>,
    /// The same buffer the prompt reads. The settings card shows and edits it, so
    /// what a person sees there is what the model was told.
    memory: Arc<Memory>,
    config: Arc<RwLock<Config>>,
    secrets: Arc<dyn Secrets>,
    http: Arc<dyn HttpTransport>,
    paths: Paths,
    /// Same registry the runner drives, kept here so the approval card can name
    /// the risk of the call that is waiting.
    tools: Arc<Registry>,
    /// One cancel flag per live task run. Without this `cancel_task` has nothing
    /// to signal, because every run used to build its own token.
    cancels: Arc<Mutex<HashMap<String, Arc<CancelToken>>>>,
    dictation: Arc<DictationEngine>,
    /// Needed to replace a global shortcut when the config changes; a command
    /// only holds its own state.
    app: tauri::AppHandle,
    /// The dictation shortcut that is registered right now, so a save can take
    /// it back before installing the new one.
    dictation_shortcut: Arc<Mutex<Option<Shortcut>>>,
    /// The talk shortcut that is registered right now, for the same reason.
    talk_shortcut: Arc<Mutex<Option<Shortcut>>>,
    /// A key change that arrived mid-utterance, waiting for the turn to end.
    rebind: Arc<Mutex<Rebinder>>,
    /// Serialises routine writes against a wipe: the flag alone says "a wipe started",
    /// not "no write is in flight".
    wipe_lock: Arc<Mutex<()>>,
    /// Set while a wipe is running. New work is refused instead of being allowed to
    /// write a file into a directory the report is about to call deleted.
    wiping: Arc<std::sync::atomic::AtomicBool>,
    /// Every problem `Config::validate` reports, recomputed on start-up and on a
    /// reload. Held here rather than derived per request because a file that no
    /// longer parses has to be able to say so, and that failure has no config to
    /// derive it from.
    issues: Arc<RwLock<Vec<String>>>,
}

#[derive(serde::Serialize)]
struct TaskView {
    id: String,
    name: String,
    state: String,
    result: Option<String>,
    waiting_since: Option<String>,
    pending: Option<PendingView>,
    /// Set when the checkpoint on disk cannot be read. The card must say so: an empty
    /// approval panel reads as "nothing to approve", which is a different fact.
    checkpoint_error: Option<String>,
}

/// What a task is blocked on. One object instead of two parallel `Option`s so
/// the UI branches on exactly one field.
#[derive(serde::Serialize)]
struct PendingView {
    kind: &'static str,
    tool: Option<String>,
    risk: Option<&'static str>,
    summary: Option<String>,
    undoable: bool,
    question: Option<String>,
}

fn task_view(row: &TaskRow, tools: &Registry) -> TaskView {
    let (checkpoint, checkpoint_error) =
        match serde_json::from_str::<Checkpoint>(&row.checkpoint_json) {
            Ok(c) => (c, None),
            Err(e) => (
                Checkpoint::default(),
                Some(format!("任务状态无法读取：{e}")),
            ),
        };
    let approval = checkpoint.pending_call.as_ref().map(|call| {
        let risk = tools.risk_of(&call.name, &call.args);
        PendingView {
            kind: "approval",
            tool: Some(call.name.clone()),
            risk: Some(risk.as_str()),
            summary: Some({
                let (fields, hidden) = openclicky_core::security::approval_fields(&call.args, 200);
                // Say what is not shown. A silent cut is how the path disappears from the
                // card somebody is approving.
                if hidden > 0 {
                    let lang = openclicky_core::error::Lang::from_env();
                    let notice = openclicky_core::ui::label("approval_hidden", lang);
                    format!("{fields}\n{}", notice.replace("{n}", &hidden.to_string()))
                } else {
                    fields
                }
            }),
            undoable: !matches!(risk, Risk::Destructive | Risk::External),
            question: None,
        }
    });
    let question = checkpoint.pending_question.as_ref().map(|q| PendingView {
        kind: "question",
        tool: None,
        risk: None,
        summary: None,
        undoable: false,
        question: Some(q.clone()),
    });
    TaskView {
        id: row.id.clone(),
        name: row.name.clone(),
        state: row.state.clone(),
        result: row.result.clone(),
        waiting_since: row.waiting_since.map(|t| t.to_rfc3339()),
        pending: approval.or(question),
        checkpoint_error,
    }
}

/// Run a task on its own thread with a token the UI can reach later.
/// Count a routine's run by how its task ended.
///
/// `create` only queues and `spawn_run` discards the result, so counting the enqueue as a
/// success left `failures` at zero and made the three-strike pause unreachable. A task
/// waiting for approval is not a failure, so only `failed` counts.
fn watch_routine_run(
    store: Arc<Store>,
    task_id: String,
    routine: openclicky_core::store::RoutineRow,
) {
    std::thread::spawn(move || {
        for _ in 0..360 {
            std::thread::sleep(std::time::Duration::from_secs(10));
            let Ok(Some(row)) = store.task(&task_id) else {
                continue;
            };
            match row.state.as_str() {
                "failed" => {
                    let _ = openclicky_core::routines::mark_failed(&store, &routine, "任务失败");
                    return;
                }
                "done" => {
                    let _ = openclicky_core::routines::mark_succeeded(&store, &routine);
                    return;
                }
                "cancelled" => return,
                // `waiting` is an approval wait and `paused` is a resumable one; both
                // keep the routine's record untouched.
                _ => {}
            }
        }
    });
}

/// The labels the window shows, in the language this process is running in.
///
/// The window used to carry its own Chinese text, so `OPENCLICKY_LANG` changed the error
/// messages and nothing else. One command, one table, and the view asks for it at boot.
#[tauri::command]
fn ui_strings() -> std::collections::BTreeMap<&'static str, &'static str> {
    openclicky_core::ui::table(openclicky_core::error::Lang::from_env())
        .into_iter()
        .collect()
}

fn spawn_run(state: &AppState, id: String) {
    let token = Arc::new(CancelToken::new());
    state
        .cancels
        .lock()
        .unwrap()
        .insert(id.clone(), token.clone());
    let runner = state.runner.clone();
    let cancels = state.cancels.clone();
    std::thread::spawn(move || {
        let _ = runner.run(&id, &token);
        cancels.lock().unwrap().remove(&id);
    });
}

struct WindowOverlay {
    app: tauri::AppHandle,
    /// Which plan is on screen. A clear scheduled for one plan must not erase a
    /// newer one, so the plan that is current when the timer fires decides.
    current: Arc<Mutex<u64>>,
}

impl WindowOverlay {
    fn emit_clear(&self) {
        let _ = self.app.emit("pointer-clear", ());
    }
}

impl PointerOverlay for WindowOverlay {
    fn show(&self, plan: &PointerPlan) -> openclicky_core::Result<()> {
        *self.current.lock().unwrap() += 1;
        let payload = serde_json::to_value(plan).unwrap_or(serde_json::Value::Null);
        let _ = self.app.emit("pointer-plan", payload);
        Ok(())
    }
    fn clear(&self) -> openclicky_core::Result<()> {
        *self.current.lock().unwrap() += 1;
        self.emit_clear();
        Ok(())
    }
    /// The sleep runs on this thread rather than blocking the ask, which has
    /// already returned by the time it starts.
    fn clear_after(&self, ms: u64) -> openclicky_core::Result<()> {
        let mine = *self.current.lock().unwrap();
        let current = self.current.clone();
        let app = self.app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            if *current.lock().unwrap() == mine {
                let _ = app.emit("pointer-clear", ());
            }
        });
        Ok(())
    }
}

fn build_state(
    app: &tauri::AppHandle,
    paths: Paths,
) -> Result<AppState, Box<dyn std::error::Error>> {
    paths.ensure()?;
    let (loaded, mut issues) = load_config_at_startup(&paths.config_file());
    let config = loaded.unwrap_or_default();
    // Reported, not enforced: a config with a missing model still starts, and the
    // banner is how the user finds out why nothing works.
    issues.extend(config_issues(&paths.config_file(), &config));
    // A Wayland session cannot inject or draw a pointer, and the key press that does
    // nothing is otherwise indistinguishable from a bug in the app.
    let session = openclicky_platform::session::classify(
        std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
    );
    if let Some(line) = openclicky_platform::session::notice(session) {
        issues.push(line.to_string());
    }
    let secrets = openclicky_platform::open_secrets(&paths.data_dir);
    let store = Arc::from(Store::open(&paths.db_file())?);
    let http: Arc<dyn HttpTransport> = Arc::from(UreqTransport::default());
    let memory = Arc::from(Memory::load(&paths.memory_dir())?);
    let config = Arc::from(RwLock::from(config));
    let tools: Arc<Registry> = Arc::from(Registry::default_set());

    // The banner is the one surface that says what the app cannot do, and the
    // engine has no way to reach it. A notice that needs the user to act is
    // therefore copied here as well as emitted to the front end.
    let issues: Arc<RwLock<Vec<String>>> = Arc::from(RwLock::from(issues));
    let banner = issues.clone();
    let handle = app.clone();
    let events = Arc::from(move |event: AppEvent| {
        if let AppEvent::Notice { code, message } = &event {
            if code.starts_with("E_INJECT_") {
                let mut lines = banner.write().unwrap();
                let line = format!("{message} ({code})");
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
        }
        let _ = handle.emit(
            "app-event",
            serde_json::to_value(&event).unwrap_or_default(),
        );
    });

    let deps = Deps::new(
        Arc::new(openclicky_core::clock::SystemClock),
        Arc::from(XcapScreen),
        Arc::from(CpalAudio::default()),
        Arc::from(ReloadableStt {
            http: http.clone(),
            secrets: secrets.clone(),
            config: config.clone(),
        }),
        Arc::from(ReloadableChat {
            http: http.clone(),
            secrets: secrets.clone(),
            config: config.clone(),
        }),
        Arc::from(SystemSpeech),
        Arc::from(WindowOverlay {
            app: app.clone(),
            current: Arc::from(Mutex::new(0)),
        }),
        Arc::from(PlatformInjector),
        Arc::from(platform_permissions::SystemProbe),
        store.clone(),
        memory.clone(),
        config.clone(),
        events.clone(),
    );
    // The engine and the window must read the same lock, so take it from deps
    // before deps is handed to the dictation engine.
    let config = deps.config.clone();
    let engine = Arc::from(VoiceEngine::new(deps.clone()));
    let dictation = Arc::from(DictationEngine::new(deps));

    let clock: Arc<dyn Clock> = Arc::from(openclicky_core::clock::SystemClock);
    let cfg = config.read().unwrap().clone();
    let usage = Arc::from(UsageMeter::new(
        store.clone(),
        clock.clone(),
        cfg.budget.weights.clone(),
        cfg.budget.daily_units,
        cfg.budget.monthly_units,
    ));
    let runner = Arc::from(TaskRunner::new(Arc::from(AgentDeps {
        store: store.clone(),
        chat: Arc::from(ReloadableChat {
            http: http.clone(),
            secrets: secrets.clone(),
            config: config.clone(),
        }),
        tools: tools.clone(),
        clock,
        usage,
        memory: memory.clone(),
        http: http.clone(),
        commands: Arc::from(SystemCommands),
        permissions: Arc::from(platform_permissions::SystemProbe),
        screen: Arc::from(XcapScreen),
        capture_gate: Arc::from(openclicky_core::privacy::CaptureGate::default()),
        workspace: paths.workspace_dir(),
        // What a tool may never write, whatever the user approved. Filled from
        // the same Paths the rest of the app uses, so it cannot drift.
        protected: vec![
            paths.config_file(),
            paths.db_file(),
            paths.memory_dir(),
            paths.data_dir.join("secrets.enc"),
        ],
        model: if cfg.provider.deep_model.is_empty() {
            cfg.provider.chat_model.clone()
        } else {
            cfg.provider.deep_model.clone()
        },
        max_steps: cfg.tools.max_steps,
        allow_private_network: cfg.tools.allow_private_network,
        allow_domains: cfg.tools.allow_domains.clone(),
        shell_enabled: cfg.tools.shell,
        events: Some(events),
    })));

    Ok(AppState {
        engine,
        runner,
        store,
        memory: memory.clone(),
        config,
        secrets,
        http,
        paths,
        tools,
        cancels: Arc::from(Mutex::new(HashMap::new())),
        wiping: Arc::from(std::sync::atomic::AtomicBool::new(false)),
        wipe_lock: Arc::from(Mutex::new(())),
        dictation,
        app: app.clone(),
        dictation_shortcut: Arc::from(Mutex::new(None)),
        talk_shortcut: Arc::from(Mutex::new(None)),
        rebind: Arc::from(Mutex::new(Rebinder::default())),
        issues,
    })
}

/// The payload `app_state` and `reload_config` both answer with. Pure, so the
/// banner's contract is testable without a window: every problem, in the order
/// `validate` found them, and an empty list when the config is usable.
fn app_state_view(
    state_name: &str,
    config: &Config,
    issues: &[String],
    has_key: bool,
    paths: &Paths,
) -> serde_json::Value {
    serde_json::json!({
        "state": state_name,
        "has_key": has_key,
        "ready": has_key && !config.provider.chat_model.is_empty(),
        "model": config.provider.chat_model,
        "kind": config.provider.kind.as_str(),
        "base_url": config.provider.base_url,
        "issues": issues,
        "budget": { "daily": config.budget.daily_units, "monthly": config.budget.monthly_units },
        "config_path": paths.config_file().to_string_lossy(),
        "data_dir": paths.data_dir.to_string_lossy(),
    })
}

fn has_key(state: &AppState) -> bool {
    matches!(state.secrets.get(providers::KEY_NAME), Ok(Some(_)))
}

/// The overlay cannot read its own window origin, so every pointer it draws lands
/// wherever the window happens to be instead of on the plan's screen point. It has
/// no surface of its own to say so, and a `console.warn` inside a webview is a
/// message nobody reads. Silence was the whole bug: the pointer drew 33 points low
/// and nothing said a word. So the line goes into the banner the main window
/// already polls.
fn note_overlay_origin_problem(issues: &mut Vec<String>, reason: &str) -> bool {
    let line = format!("覆盖层读不到窗口位置，指针可能不在目标上：{reason}");
    if issues.contains(&line) {
        return false;
    }
    issues.push(line);
    true
}

/// Put the overlay above the menu bar, where macOS stops moving it.
///
/// A normal-level window cannot cover the menu bar, so `set_position` to the
/// monitor origin comes back 33 points lower and the canvas — which subtracts the
/// origin it reads — draws every pointer that far off. Compensating for the clamp
/// means hard-coding 33, which differs per macOS version, per display with a
/// notch, and per which edge the Dock is on.
///
/// `NSScreenSaverWindowLevel` (1000) is above the menu bar's own level, so the
/// request sticks. `CanJoinAllSpaces | FullScreenAuxiliary` keeps the overlay on
/// whatever Space the person is in, which is the other half of being a decoration.
#[cfg(target_os = "macos")]
fn raise_overlay_above_the_menu_bar(window: &tauri::WebviewWindow) -> Result<(), String> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;

    #[allow(dead_code)]
    const NS_SCREEN_SAVER_WINDOW_LEVEL: isize = 1000;
    // NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorFullScreenAuxiliary
    #[allow(dead_code)]
    const CAN_JOIN_ALL_SPACES: usize = 1 << 0;
    #[allow(dead_code)]
    const FULL_SCREEN_AUXILIARY: usize = 1 << 8;

    let handle = window.ns_window().map_err(|e| e.to_string())?;
    if handle.is_null() {
        return Err("the window has no NSWindow yet".into());
    }
    let ns_window = handle as *mut AnyObject;
    // SAFETY: `ns_window` is the NSWindow Tauri just handed over for this live
    // webview window. Both calls are AppKit setters that take a scalar, and neither
    // retains or frees the receiver.
    unsafe {
        let _: () = msg_send![ns_window, setLevel: NS_SCREEN_SAVER_WINDOW_LEVEL];
        let behavior: usize = CAN_JOIN_ALL_SPACES | FULL_SCREEN_AUXILIARY;
        let _: () = msg_send![ns_window, setCollectionBehavior: behavior];
    }
    Ok(())
}

/// The window landed somewhere other than where it was put.
///
/// Returned as the sentence the banner shows, or `None` when they agree. A pure
/// function so the comparison can be tested without a window: the numbers are the
/// whole bug, and a window is not needed to know what they mean.
fn origin_disagreement(actual: (i32, i32), wanted: (i32, i32)) -> Option<String> {
    if actual == wanted {
        return None;
    }
    Some(format!(
        "窗口在 ({},{}), 请求的是 ({},{})",
        actual.0, actual.1, wanted.0, wanted.1
    ))
}

/// A stroke in the plan belongs to a display this overlay does not cover.
///
/// Nothing is drawn for it, which without a word looks like the app ignored the
/// question. The overlay has no surface of its own, so the line goes to the banner
/// the main window polls.
#[tauri::command]
fn overlay_target_elsewhere(state: TauriState<'_, AppState>) -> bool {
    note_overlay_origin_problem(
        &mut state.issues.write().unwrap(),
        "目标在另一块屏幕上，这块屏上没有画",
    )
}

/// `resize` fires on every window change, so this has to stay idempotent or the
/// banner grows a copy per event.
#[tauri::command]
fn overlay_origin_unavailable(state: TauriState<'_, AppState>, reason: String) -> bool {
    let mut issues = state.issues.write().unwrap();
    note_overlay_origin_problem(&mut issues, &reason)
}

#[tauri::command]
fn app_state(state: TauriState<'_, AppState>) -> serde_json::Value {
    let config = state.config.read().unwrap();
    let issues = state.issues.read().unwrap();
    app_state_view(
        state.engine.state().as_str(),
        &config,
        &issues,
        has_key(&state),
        &state.paths,
    )
}

/// Read the config at start-up, and refuse to let a bad file kill the app.
///
/// `build_state` used to do `Config::load(...)?`. One unparsable character returned
/// `Err` out of the setup closure, `Builder::build` panicked on it, and
/// `#![windows_subsystem = "windows"]` meant a release Windows build printed nothing
/// at all: the app simply disappeared. The file is kept beside itself and the app
/// starts on defaults with the reason on the banner the user already reads.
fn load_config_at_startup(path: &Path) -> (Option<Config>, Vec<String>) {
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
fn reload_from_disk(path: &Path, config: &mut Config) -> Vec<String> {
    match Config::load(path) {
        Ok(next) => {
            *config = next;
            config_issues(path, config)
        }
        Err(e) => vec![format!("配置读不了：{}", e.user_message())],
    }
}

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
fn config_issues(path: &Path, config: &Config) -> Vec<String> {
    if path.exists() {
        config.issues().iter().map(|i| i.text()).collect()
    } else {
        Vec::new()
    }
}

#[tauri::command]
fn reload_config(state: TauriState<'_, AppState>) {
    let mut next = state.config.read().unwrap().clone();
    let issues = reload_from_disk(&state.paths.config_file(), &mut next);
    *state.config.write().unwrap() = next;
    *state.issues.write().unwrap() = issues;
    // The file is the source of truth for shortcuts whichever way it changed: an edit
    // picked up by a reload has to reach the keyboard just like a save does.
    reregister_dictation(&state, "");
    reregister_talk(&state);
}

/// Where a save or a model list goes.
///
/// The settings field is prefilled with the live address, so an empty field is a
/// deliberate reset to the kind's own default rather than "leave it alone".
/// `None` means the caller offered no field at all, and the config keeps what it
/// has. `#143` was the opposite of this: the model changed and the address did
/// not, so a leftover test endpoint kept answering.
fn apply_provider_target(config: &mut Config, typed: Option<&str>) {
    let Some(typed) = typed else { return };
    let trimmed = typed.trim().trim_end_matches('/');
    config.provider.base_url = if trimmed.is_empty() {
        config.provider.kind.default_base_url().to_string()
    } else {
        trimmed.to_string()
    };
}

#[tauri::command]
fn list_models(
    state: TauriState<'_, AppState>,
    key: Option<String>,
    base_url: Option<String>,
) -> Result<Vec<String>, String> {
    let mut cfg = state.config.read().unwrap().clone();
    apply_provider_target(&mut cfg, base_url.as_deref());
    let target = providers::describe_target(&cfg);
    // Trying a key is not the same as keeping it. Storing it here meant a key the
    // keychain accepts on write but cannot read back left `has_key` true, the
    // onboarding card gone, and the save path that checks durability never
    // reached. `build_with_key` exercises the key without writing anything.
    let provider = match key.filter(|k| !k.trim().is_empty()) {
        Some(k) => providers::build_with_key(&cfg, state.http.clone(), &k.as_str().into()),
        None => providers::build(&cfg, state.http.clone(), state.secrets.clone()),
    };
    provider
        .and_then(|p| p.list_models())
        .map_err(|e| format!("{} ({}) — {}", e.user_message(), e.code(), target))
}

#[tauri::command]
fn save_provider(
    state: TauriState<'_, AppState>,
    key: Option<String>,
    model: String,
    base_url: Option<String>,
) -> Result<(), String> {
    let candidate = key
        .filter(|k| !k.trim().is_empty())
        .map(|k| k.as_str().into());
    let mut cfg = state.config.read().unwrap().clone();
    apply_provider_target(&mut cfg, base_url.as_deref());
    // After the address has been applied: a refusal has to name the endpoint that
    // refused, not the one that was in the file before.
    let target = providers::describe_target(&cfg);
    providers::save_provider(
        &mut cfg,
        &state.paths.config_file(),
        state.http.clone(),
        state.secrets.as_ref(),
        candidate.as_ref(),
        &model,
    )
    .map_err(|e| format!("{} ({}) — {}", e.user_message(), e.code(), target))?;
    *state.config.write().unwrap() = cfg;
    reregister_dictation(&state, &model);
    reregister_talk(&state);
    Ok(())
}

/// The config file is the source of truth for shortcuts, so a save has to take
/// effect without a restart. Re-registering is best effort: a binding the
/// system refuses leaves the previous one unbound rather than failing the save,
/// which has already happened by the time this runs.
fn reregister_dictation(state: &AppState, _saved_model: &str) {
    let requested = state.config.read().unwrap().shortcuts.dictation.clone();
    let previous = *state.dictation_shortcut.lock().unwrap();
    let Some(shortcut) = previous else { return };
    if shortcut.to_string().eq_ignore_ascii_case(&requested) {
        return;
    }
    let (maybe_next, fell_back) = dictation_shortcut(&requested);
    let Some(next) = maybe_next else { return };
    if next == shortcut {
        return;
    }
    let _ = state.app.global_shortcut().unregister(shortcut);
    match install_dictation_shortcut(&state.app, next, state.dictation.clone()) {
        Ok(()) => {
            *state.dictation_shortcut.lock().unwrap() = Some(next);
            if fell_back {
                let _ = state.app.emit(
                    "error",
                    format!("听写键 {requested} 系统不认，已改用 {DICTATION_FALLBACK}。"),
                );
            }
        }
        Err(e) => {
            let _ = state
                .app
                .emit("error", format!("听写键改成 {requested} 失败：{e}"));
        }
    }
}

#[tauri::command]
fn ask_text(state: TauriState<'_, AppState>, text: String) -> Result<String, String> {
    state
        .engine
        .ask_typed(&text)
        .map(|o| o.answer_text)
        .map_err(|e| format!("{} ({})", e.user_message(), e.code()))
}

#[tauri::command]
fn usage(state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    // One reading of the clock: two would straddle local midnight and put yesterday budget
    // beside today tokens.
    let now = chrono::Utc::now();
    let s = state
        .engine
        .usage_meter()
        .state(now)
        .map_err(|e| e.user_message())?;
    let remaining = (s.daily_limit - s.daily_used).max(0.0);
    let (from, to) = openclicky_core::usage::day_bounds(now);
    let (input_tokens, output_tokens) = state
        .store
        .usage_between(from, to)
        .map(|rows| openclicky_core::usage::token_totals(&rows))
        // The count is a courtesy: a ledger that cannot be read must not break the panel.
        .unwrap_or((0, 0));
    Ok(serde_json::json!({
        "daily_used": s.daily_used, "daily_limit": s.daily_limit,
        "percent": s.percent, "blocked": s.blocked,
        "about_questions": remaining.floor(),
        "input_tokens": input_tokens, "output_tokens": output_tokens
    }))
}

/// Scheduled tasks, in the shell. The scheduler already runs while the window is open
/// (see the minute thread in `build_state`); what was missing was a way to make one
/// without a terminal (#57).
fn routine_view(rows: &[openclicky_core::store::RoutineRow]) -> serde_json::Value {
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

#[tauri::command]
fn routines(state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    let rows = state.store.routines().map_err(|e| e.user_message())?;
    Ok(routine_view(&rows))
}

#[tauri::command]
fn add_routine(
    state: TauriState<'_, AppState>,
    spec: String,
    goal: String,
    name: Option<String>,
) -> Result<serde_json::Value, String> {
    // The lock, not the flag: a flag checked here can go up while the row is being
    // written, and the upsert would then land in the database the wipe had just
    // emptied and reopened.
    {
        let _gate = state
            .wipe_lock
            .lock()
            .map_err(|_| "the wipe gate is poisoned".to_string())?;
        if state.wiping.load(Ordering::SeqCst) {
            return Err("正在删除本机数据，等它结束再加".into());
        }
        // The same door the CLI uses, so an empty goal or an unparseable schedule is
        // refused identically on both surfaces.
        let row =
            openclicky_core::routines::draft(&spec, &goal, name.as_deref(), chrono::Local::now())
                .map_err(|e| e.user_message())?;
        state
            .store
            .upsert_routine(&row)
            .map_err(|e| e.user_message())?;
    }
    routines(state)
}

#[tauri::command]
fn set_routine_enabled(
    state: TauriState<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<serde_json::Value, String> {
    {
        let _gate = state
            .wipe_lock
            .lock()
            .map_err(|_| "the wipe gate is poisoned".to_string())?;
        // One write, and not `resume`. Three failures pause a routine without
        // turning it off, so the switch is what clears that streak — but resume
        // also stamps `next_run_at` to now, and a daily routine switched on in
        // the evening would then run within a minute. A tick between the two
        // writes can enqueue the slot and then have that timestamp put back.
        state
            .store
            .set_routine_enabled(&id, enabled)
            .map_err(|e| e.user_message())?;
    }
    routines(state)
}

#[tauri::command]
fn delete_routine(
    state: TauriState<'_, AppState>,
    id: String,
) -> Result<serde_json::Value, String> {
    state
        .store
        .delete_routine(&id)
        .map_err(|e| e.user_message())?;
    routines(state)
}

/// The chips under the task box: things this person already asked for, newest first.
///
/// The budget in `core::suggest` had no producer, which is why that module read as
/// unwired (#46). The source is the task history the shell already owns: a completed
/// task is a request that worked, and repeating it is one click rather than retyping.
fn suggestion_view(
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

#[tauri::command]
fn suggestions(state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    let rows = state.store.list_tasks(None).map_err(|e| e.user_message())?;
    let refs: Vec<&openclicky_core::store::TaskRow> = rows.iter().collect();
    Ok(suggestion_view(
        &openclicky_core::suggest::SuggestBudget::default(),
        chrono::Utc::now(),
        &refs,
    ))
}

#[tauri::command]
fn tasks(state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    let rows = state.store.list_tasks(None).map_err(|e| e.user_message())?;
    Ok(serde_json::json!(rows
        .iter()
        .map(|row| task_view(row, &state.tools))
        .collect::<Vec<_>>()))
}

#[tauri::command]
fn task_detail(state: TauriState<'_, AppState>, id: String) -> Result<serde_json::Value, String> {
    let task = state.runner.get(&id).map_err(|e| e.user_message())?;
    let row = runner::to_row(&task).map_err(|e| e.user_message())?;
    Ok(serde_json::json!(task_view(&row, &state.tools)))
}

#[tauri::command]
fn create_task(state: TauriState<'_, AppState>, goal: String) -> Result<String, String> {
    // A task started mid-wipe writes into a directory the report is about to call
    // deleted, so it is refused rather than queued.
    if state.wiping.load(Ordering::SeqCst) {
        return Err("正在删除本机数据，等它结束再交办".into());
    }
    let task = state.runner.create(&goal).map_err(|e| e.user_message())?;
    spawn_run(&state, task.id.clone());
    Ok(task.id)
}

#[tauri::command]
fn approve_task(state: TauriState<'_, AppState>, id: String) -> Result<(), String> {
    state.runner.approve(&id).map_err(|e| e.user_message())?;
    spawn_run(&state, id);
    Ok(())
}

#[tauri::command]
fn deny_task(state: TauriState<'_, AppState>, id: String) -> Result<(), String> {
    state.runner.deny(&id).map_err(|e| e.user_message())
}

#[tauri::command]
fn answer_question(
    state: TauriState<'_, AppState>,
    id: String,
    answer: String,
) -> Result<(), String> {
    state
        .runner
        .answer_question(&id, &answer)
        .map_err(|e| e.user_message())?;
    spawn_run(&state, id);
    Ok(())
}

#[tauri::command]
fn cancel_task(state: TauriState<'_, AppState>, id: String) -> Result<(), String> {
    // Signal the loop first, then forget the token: `run` exits on the flag and
    // must not be able to miss it between these two steps.
    let mut cancels = state.cancels.lock().unwrap();
    if let Some(token) = cancels.get(&id) {
        token.cancel();
    }
    cancels.remove(&id);
    drop(cancels);
    state.runner.cancel(&id).map_err(|e| e.user_message())
}

#[tauri::command]
fn cancel_voice(state: TauriState<'_, AppState>) -> Result<(), String> {
    state.engine.cancel().map_err(|e| e.user_message())
}

/// Speech input from the window, the way the CLI's `dictate` does it (#57).
///
/// The transcript goes into the goal box instead of the focused app: the person is
/// looking at this window, and typing a task by voice is the one place the shell had no
/// input at all.
fn dictate_seconds(seconds: u64) -> Result<u64, String> {
    if !(1..=30).contains(&seconds) {
        return Err("dictation runs from 1 to 30 seconds".into());
    }
    Ok(seconds)
}

/// A dictation that produced nothing is not a goal.
fn dictate_text(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("nothing was heard".into());
    }
    Ok(text.to_string())
}

/// Recording blocks, so the whole call runs off the window thread. The engine is the
/// same one the hotkey drives, so a second start while one is live is refused there
/// rather than opening the microphone twice.
#[tauri::command]
async fn dictate(
    state: TauriState<'_, AppState>,
    seconds: u64,
) -> Result<serde_json::Value, String> {
    let seconds = dictate_seconds(seconds)?;
    if state.wiping.load(Ordering::SeqCst) {
        return Err("正在删除本机数据，等它结束再听写".into());
    }
    let dictation = state.dictation.clone();
    let text = tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        dictation.start().map_err(|e| e.user_message())?;
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        // `Caller`, not `finish()`: the transcript belongs in the goal box, and the
        // hotkey path would also type it into whatever has focus.
        let out = dictation
            .finish_with(openclicky_core::dictation::FinishTarget::Caller)
            .map_err(|e| e.user_message())?;
        dictate_text(&out.final_text)
    })
    .await
    .map_err(|e| format!("the dictation did not finish: {e}"))??;
    Ok(serde_json::json!({ "text": text }))
}

fn permission_snapshot() -> serde_json::Value {
    let probe = platform_permissions::probe();
    serde_json::json!({
        "screen_recording": probe.screen_recording,
        "accessibility": probe.accessibility,
        "microphone": probe.microphone.as_str(),
        "guidance": platform_permissions::missing_guidance(probe),
    })
}

/// What the app has been told to remember, in the same words the prompt reads.
///
/// Memory could be written only from the CLI until now: `openclicky remember` had a
/// caller and the window did not (#42, #57). Reads were always wired — the prompt has
/// been getting `profile_text` and `projects_text` all along — so the gap was that
/// nothing in the app could put anything in them.
fn memory_view(memory: &Memory) -> serde_json::Value {
    serde_json::json!({
        "preferences": memory.profile_text().trim().to_string(),
        "projects": memory.projects_text().trim().to_string(),
        "over_budget": memory.profile_over_budget(),
    })
}

/// A remembered line becomes context on every later turn, so an empty one is noise
/// the model reads forever.
fn remember_guard(line: &str) -> Result<String, String> {
    let line = line.trim();
    if line.is_empty() {
        return Err("there is nothing to remember".into());
    }
    Ok(line.to_string())
}

#[tauri::command]
fn memory_report(state: TauriState<'_, AppState>) -> serde_json::Value {
    memory_view(state.memory.as_ref())
}

#[tauri::command]
fn remember(state: TauriState<'_, AppState>, text: String) -> Result<serde_json::Value, String> {
    if state.wiping.load(Ordering::SeqCst) {
        return Err("正在删除本机数据，等它结束再记".into());
    }
    let line = remember_guard(&text)?;
    state
        .memory
        .add_preference(&line)
        .map_err(|e| e.user_message())?;
    Ok(memory_view(state.memory.as_ref()))
}

#[tauri::command]
fn forget(state: TauriState<'_, AppState>, needle: String) -> Result<serde_json::Value, String> {
    if state.wiping.load(Ordering::SeqCst) {
        return Err("正在删除本机数据，等它结束再改".into());
    }
    let needle = remember_guard(&needle)?;
    state.memory.forget(&needle).map_err(|e| e.user_message())?;
    Ok(memory_view(state.memory.as_ref()))
}

/// The four checks, from the app. Same rule as the CLI's `doctor`, same lines
/// (#56): a permission that needs a restart, a missing key and a refused request
/// all look like "the app does nothing" from the outside.
///
/// One request is made to prove the model answers, so this is `async`: a
/// synchronous command would hold the window thread for the round trip.
#[tauri::command]
async fn health(state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    let permissions = platform_permissions::probe();
    let key = state
        .secrets
        .get(providers::KEY_NAME)
        .map_err(|e| e.user_message())?;
    let config = state
        .config
        .read()
        .map_err(|_| "配置被污染".to_string())?
        .clone();
    let model = config.provider.chat_model.clone();
    let probe = (key.clone(), model.clone(), state.http.clone(), config);
    let listing = tauri::async_runtime::spawn_blocking(move || {
        let (key, model, http, config) = probe;
        match key {
            Some(secret) if !model.trim().is_empty() => {
                match providers::check_save(&config, http, Some(&secret), &model) {
                    Ok(_) => openclicky_core::health::Listing::Accepted,
                    Err(e) => openclicky_core::health::Listing::Refused(e.user_message()),
                }
            }
            _ => openclicky_core::health::Listing::NotChecked,
        }
    })
    .await
    .map_err(|e| format!("the check did not finish: {e}"))?;

    let report = openclicky_core::health::report(&openclicky_core::health::Probe {
        screen_recording: permissions.screen_recording,
        accessibility: permissions.accessibility,
        mic: match permissions.microphone {
            platform_permissions::MicrophoneAccess::Granted => {
                openclicky_core::health::MicState::Granted
            }
            platform_permissions::MicrophoneAccess::NotDetermined => {
                openclicky_core::health::MicState::NotAsked
            }
            platform_permissions::MicrophoneAccess::Denied => {
                openclicky_core::health::MicState::Denied
            }
        },
        has_key: key.is_some(),
        model,
        listing,
    });
    Ok(health_view(&report))
}

fn health_view(report: &[openclicky_core::health::HealthLine]) -> serde_json::Value {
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

#[tauri::command]
fn permissions() -> serde_json::Value {
    permission_snapshot()
}

/// Asking can block for a few hundred milliseconds while an input stream opens,
/// and a synchronous command runs on the window thread, so this one is async.
/// What it returns is an outcome, not a state: a system prompt is answered
/// later, and a probe taken while it is still on screen reports the old answer.
#[tauri::command]
async fn request_permission(kind: String) -> Result<serde_json::Value, String> {
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        platform_permissions::request(&kind, &CpalAudio::new())
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "outcome": outcome.as_str(),
        "permissions": permission_snapshot(),
    }))
}

#[tauri::command]
fn selftest(_state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    let gate = openclicky_core::privacy::CaptureGate::default();
    let guard = gate.authorize(CaptureReason::Calibration);
    let shots = XcapScreen
        .capture_all(&guard)
        .map_err(|e| e.user_message())?;
    Ok(serde_json::json!(shots
        .iter()
        .map(|s| serde_json::json!({
            "screen": s.display.index, "width": s.width_px, "height": s.height_px,
            "scale": s.display.scale, "bytes": s.png.len()
        }))
        .collect::<Vec<_>>()))
}

/// The recovery path when the system keychain refuses the write. Explicit,
/// because it puts the key on disk.
/// The wipe asks twice, and the second answer is a different value on purpose.
/// A checkbox the frontend remembers is a single decision; two calls are two.
fn wipe_guard(confirmed: bool) -> Result<(), String> {
    if confirmed {
        Ok(())
    } else {
        Err("deleting everything needs the confirmation step".into())
    }
}

fn wipe_report_view(report: &openclicky_core::deletion::Report) -> serde_json::Value {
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

/// Delete every local artifact, from the app rather than only the CLI (#48).
///
/// Three things have to be true before the files go, and each of them was a review
/// finding on the first version of this command.
///
/// 1. Nothing is running. A live task can write a file after the report said the
///    workspace was gone, so every in-flight run is cancelled and the registry is
///    waited on, and new work is refused while the flag is up.
/// 2. The deletion does not run on the window thread. Removing a workspace is
///    recursive and the keychain can block.
/// 3. The store comes back afterwards. `execute` closes it and deletes the file; the
///    shell holds the same `Arc`, so without `reopen` every later `usage` and
///    `tasks` call answers "database closed" until the app restarts.
#[tauri::command]
async fn wipe_all_data(
    state: TauriState<'_, AppState>,
    confirmed: bool,
) -> Result<serde_json::Value, String> {
    wipe_guard(confirmed)?;
    if state
        .wiping
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("a wipe is already running".into());
    }
    let _guard = WipingGuard(state.wiping.clone());

    let tokens: Vec<Arc<CancelToken>> = state
        .cancels
        .lock()
        .map_err(|_| "the task registry is poisoned".to_string())?
        .values()
        .cloned()
        .collect();
    for token in &tokens {
        token.cancel();
    }
    // Bounded: a tool that ignores its token must not turn the wipe into a hang.
    // The report says what remained either way, so waiting forever buys nothing.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let live = state
            .cancels
            .lock()
            .map_err(|_| "the task registry is poisoned".to_string())?
            .len();
        if live == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    let paths = openclicky_core::deletion::DeletionPaths {
        memory_dir: state.paths.memory_dir(),
        workspace_dir: state.paths.workspace_dir(),
        log_dir: state.paths.data_dir.join("logs"),
        db_file: state.paths.db_file(),
        marker_file: state.paths.data_dir.join("delete-in-progress.json"),
    };
    let store = state.store.clone();
    let secrets = state.secrets.clone();
    let db_file = state.paths.db_file();
    // The gate lives inside the blocking closure: a `MutexGuard` held across `.await`
    // makes the command's future non-`Send`, and the point is that nothing writes a
    // routine between the flag going up and the database being removed.
    let wipe_lock = state.wipe_lock.clone();
    let mut report = tauri::async_runtime::spawn_blocking(move || {
        let _wipe = wipe_lock.lock();
        openclicky_core::deletion::execute(&paths, &store, secrets.as_ref())
    })
    .await
    .map_err(|e| format!("the wipe did not finish: {e}"))?;

    if let Err(e) = state.store.reopen(&db_file) {
        report
            .remaining
            .push(format!("database: {}", e.user_message()));
    }
    // The shell kept the same buffer the prompt reads, and the wipe just deleted the
    // directory under it. Without this the card showed lines the prompt could never
    // load again, and the next remember failed to persist.
    if let Err(e) = state.memory.clear() {
        report
            .remaining
            .push(format!("memory: {}", e.user_message()));
    }
    Ok(wipe_report_view(&report))
}

/// Clears the flag even when the command returns early, so a failed wipe does not
/// leave the app unable to start a task until it restarts.
struct WipingGuard(Arc<std::sync::atomic::AtomicBool>);

impl Drop for WipingGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[tauri::command]
fn allow_file_store(state: TauriState<'_, AppState>) -> Result<(), String> {
    state
        .secrets
        .allow_file_store()
        .map_err(|e| e.user_message())
}

/// Tauri's own parser cannot express everything core can, and the default
/// dictation binding `fn+control` is the first example: `fn` is not a modifier
/// Tauri knows. Translate the parsed binding into a string Tauri accepts, and
/// answer `None` when the shape cannot be expressed, so the caller can degrade
/// instead of failing to start.
fn tauri_binding(binding: &Binding) -> Option<String> {
    if binding.gesture == Gesture::DoubleTap || binding.key.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for modifier in &binding.modifiers {
        parts.push(match modifier {
            Modifier::Control => "ctrl",
            Modifier::Alt => "alt",
            Modifier::Shift => "shift",
            Modifier::Meta => "super",
            Modifier::Fn => return None,
        });
    }
    parts.push(binding.key.as_str());
    Some(parts.join("+"))
}

const TALK_FALLBACK: &str = "ctrl+alt+space";

/// The shortcut to register for asking, and whether it is the fallback.
///
/// `config.shortcuts.talk` existed and was only ever validated: the registration site
/// had `"ctrl+alt+space"` hardcoded, so editing the config changed nothing and a
/// person switching from a product that holds Control+Option had no way to move the
/// key closer to the mouse.
/// What the config asks for. The registration site calls this, so a test can prove the
/// answer follows the file rather than a constant someone typed at the call site.
fn configured_talk_shortcut(config: &Config) -> (Option<Shortcut>, bool) {
    talk_shortcut(&config.shortcuts.talk)
}

/// Bind the talk key. Extracted from the builder so a save can take the old binding
/// back and install the new one: the config file is the source of truth for
/// shortcuts, and a change that only takes effect after a restart breaks that.
fn install_talk_shortcut(
    app: &tauri::AppHandle,
    shortcut: Shortcut,
    engine: Arc<VoiceEngine>,
) -> Result<(), String> {
    let release_engine = engine.clone();
    let handle = app.clone();
    let recording = Arc::from(AtomicBool::default());
    let trail = Arc::from(Mutex::from(openclicky_core::geom::Trail::default()));
    app.global_shortcut()
        .on_shortcut(shortcut, move |app, _s, event| match event.state() {
            ShortcutState::Pressed => {
                trail.lock().unwrap().points.clear();
                recording.store(true, Ordering::SeqCst);
                let flag = recording.clone();
                let points = trail.clone();
                let app_handle = app.clone();
                std::thread::spawn(move || {
                    while flag.load(Ordering::SeqCst) {
                        if let Ok(p) = app_handle.cursor_position() {
                            let scale = app_handle
                                .primary_monitor()
                                .ok()
                                .flatten()
                                .map(|m| m.scale_factor())
                                .unwrap_or(1.0);
                            points.lock().unwrap().push(openclicky_core::geom::Point {
                                x: p.x / scale,
                                y: p.y / scale,
                            });
                        }
                        std::thread::sleep(std::time::Duration::from_millis(30));
                    }
                });
                match release_engine.on_hotkey_down() {
                    Ok(()) => {
                        let _ = app.emit("recording", true);
                    }
                    Err(e) => {
                        recording.store(false, Ordering::SeqCst);
                        let _ = app.emit("recording", false);
                        let _ = app.emit("error", e.user_message());
                    }
                }
            }
            ShortcutState::Released => {
                recording.store(false, Ordering::SeqCst);
                let _ = app.emit("recording", false);
                let engine = release_engine.clone();
                let handle = handle.clone();
                let sampled = trail.lock().unwrap().clone();
                std::thread::spawn(move || {
                    let outcome = engine.on_hotkey_up_with_trail(Some(sampled), false);
                    // The turn is over, so a key change that waited for it applies now.
                    apply_pending_talk(&handle.state::<AppState>());
                    match outcome {
                        // 「说一句就办」: an imperative becomes a task and the
                        // answer bubble stays empty, because a sentence like
                        // that has no answer to show.
                        Ok(o) if router::looks_like_task(&o.transcript) => {
                            let state = handle.state::<AppState>();
                            match state.runner.create(&o.transcript) {
                                Ok(task) => spawn_run(&state, task.id.clone()),
                                Err(e) => {
                                    let _ = handle.emit("error", e.user_message());
                                }
                            }
                        }
                        Ok(o) => {
                            let _ = handle.emit("answer", o.answer_text);
                        }
                        Err(e) => {
                            let _ = handle.emit("error", e.user_message());
                        }
                    }
                });
            }
        })
        .map_err(|e| format!("registering {shortcut:?} failed: {e}"))
}

/// Whether the key in the config is the one already bound. Compared after parsing
/// both sides, so `Ctrl+Alt+T` and `ctrl+alt+t` are the same binding rather than a
/// change that tears down a working key and reinstalls it.
fn already_bound(previous: Option<Shortcut>, requested: &str) -> bool {
    match (previous, requested.parse::<Shortcut>()) {
        (Some(prev), Ok(next)) => prev == next,
        // A spec the system cannot parse is not what is bound, whatever the string says.
        _ => false,
    }
}

/// The same contract as `reregister_dictation`, for the talk key.
/// What to do with a key change that arrives while the engine is mid-utterance.
///
/// Unregistering a shortcut the user is holding drops the handler that would receive
/// `Released`: `on_hotkey_up` never runs, the trail sampler keeps running and the
/// microphone stays open. So the request waits, and the end of the turn applies it.
#[derive(Default)]
struct Rebinder {
    pending: Option<String>,
}

impl Rebinder {
    /// Returns the spec to apply now, or `None` when the request has to wait.
    fn request(&mut self, spec: String, busy: bool) -> Option<String> {
        if busy {
            self.pending = Some(spec);
            return None;
        }
        self.pending = None;
        Some(spec)
    }

    /// The spec a finished turn should apply, if a save asked for one while it ran.
    fn release(&mut self, busy: bool) -> Option<String> {
        if busy {
            return None;
        }
        self.pending.take()
    }

    /// Drop a request that is no longer what the user wants: a save that ends up at the
    /// key already bound supersedes whatever an earlier save queued.
    fn forget(&mut self) {
        self.pending = None;
    }
}

fn apply_talk_spec(state: &AppState, requested: String) {
    let previous = *state.talk_shortcut.lock().unwrap();
    let (maybe_next, fell_back) = talk_shortcut(&requested);
    let Some(next) = maybe_next else { return };
    if previous == Some(next) {
        if fell_back {
            let _ = state.app.emit(
                "error",
                format!("提问键 {requested} 系统不认，已改用 {TALK_FALLBACK}。"),
            );
        }
        return;
    }
    // Install first, take the old one back second: a refused key must not leave the user
    // with no binding at all.
    match install_talk_shortcut(&state.app, next, state.engine.clone()) {
        Ok(()) => {
            if let Some(old) = previous {
                let _ = state.app.global_shortcut().unregister(old);
            }
            *state.talk_shortcut.lock().unwrap() = Some(next);
            if fell_back {
                let _ = state.app.emit(
                    "error",
                    format!("提问键 {requested} 系统不认，已改用 {TALK_FALLBACK}。"),
                );
            }
        }
        Err(e) => {
            let _ = state
                .app
                .emit("error", format!("提问键改成 {requested} 失败：{e}"));
        }
    }
}

/// A turn just ended: apply the key change a save asked for while it was running.
fn apply_pending_talk(state: &AppState) {
    // The utterance is over: a turn that ended in an error leaves the engine in a state
    // other than Idle, and waiting for Idle would keep the request forever.
    let pending = state.rebind.lock().unwrap().release(false);
    if let Some(spec) = pending {
        apply_talk_spec(state, spec);
    }
}

fn reregister_talk(state: &AppState) {
    let requested = state.config.read().unwrap().shortcuts.talk.clone();
    if already_bound(*state.talk_shortcut.lock().unwrap(), &requested) {
        // A→B→A during one turn: the newest save wins, so the queued B is dropped.
        state.rebind.lock().unwrap().forget();
        return;
    }
    let busy = !matches!(state.engine.state(), openclicky_core::voice::State::Idle);
    if let Some(spec) = state.rebind.lock().unwrap().request(requested, busy) {
        apply_talk_spec(state, spec);
    }
}

fn talk_shortcut(spec: &str) -> (Option<Shortcut>, bool) {
    if let Some(text) = Binding::parse(spec).ok().as_ref().and_then(tauri_binding) {
        if let Ok(shortcut) = text.parse::<Shortcut>() {
            return (Some(shortcut), false);
        }
    }
    (TALK_FALLBACK.parse::<Shortcut>().ok(), true)
}

const DICTATION_FALLBACK: &str = "ctrl+alt+d";

/// The shortcut to register and whether it is the fallback. Never fails: an
/// unparseable config must not stop the app from starting.
fn dictation_shortcut(spec: &str) -> (Option<Shortcut>, bool) {
    if let Some(text) = Binding::parse(spec).ok().as_ref().and_then(tauri_binding) {
        if let Ok(shortcut) = text.parse::<Shortcut>() {
            return (Some(shortcut), false);
        }
    }
    (DICTATION_FALLBACK.parse::<Shortcut>().ok(), true)
}

/// Press and hold to dictate. The ticker stops on release, and also when the
/// budget runs out, because a blocked engine would otherwise keep transcribing.
fn install_dictation_shortcut(
    app: &tauri::AppHandle,
    shortcut: Shortcut,
    dictation: Arc<DictationEngine>,
) -> Result<(), String> {
    let held = Arc::from(AtomicBool::new(false));
    let release_held = held.clone();
    let release_dictation = dictation.clone();
    app.global_shortcut()
        .on_shortcut(shortcut, move |app, _s, event| match event.state() {
            ShortcutState::Pressed => {
                if let Err(e) = dictation.start() {
                    let _ = app.emit("error", e.user_message());
                    return;
                }
                held.store(true, Ordering::SeqCst);
                let flag = held.clone();
                let ticker = dictation.clone();
                let handle = app.clone();
                std::thread::spawn(move || {
                    while flag.load(Ordering::SeqCst) {
                        std::thread::sleep(std::time::Duration::from_millis(700));
                        if !flag.load(Ordering::SeqCst) {
                            break;
                        }
                        if let Err(e) = ticker.tick() {
                            flag.store(false, Ordering::SeqCst);
                            let _ = handle.emit("error", e.user_message());
                        }
                    }
                });
            }
            ShortcutState::Released => {
                release_held.store(false, Ordering::SeqCst);
                match release_dictation.finish() {
                    // A tap too short to contain a word is not an error worth
                    // showing; anything else is.
                    Err(openclicky_core::Error::TooShort) | Ok(_) => {}
                    Err(e) => {
                        let _ = app.emit("error", e.user_message());
                    }
                }
            }
        })
        .map_err(|e| e.to_string())
}

fn reveal_main(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// The tray is the discoverable recall path; the global hotkey is the one that
/// always works, even where a tray cannot be shown.
fn build_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::TrayIconBuilder;

    let show = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("OpenClicky")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => reveal_main(app),
            "quit" => {
                // `app.exit` skips destructors, so the handle that would kill `say` never
                // runs its `Drop`. Stop the audio first, then leave.
                if let Some(state) = app.try_state::<AppState>() {
                    let _ = state.engine.cancel();
                }
                app.exit(0)
            }
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// Where this run keeps its config and data.
///
/// `OPENCLICKY_DATA_DIR` exists so a test run can point at a scratch directory
/// instead of the one holding the user's real key. `Paths::resolve` has taken an
/// override since it was written; the desktop shell just never passed one, which
/// left "verify a first-run key" requiring the real data directory to be moved
/// aside by hand.
fn data_root(env_value: Option<&str>) -> Option<std::path::PathBuf> {
    let raw = env_value?.trim();
    if raw.is_empty() {
        return None;
    }
    Some(std::path::PathBuf::from(raw))
}

fn main() {
    // A second instance would fight over the database, the tray and the global
    // hotkey. Exit silently instead of forking the state.
    let root = data_root(std::env::var("OPENCLICKY_DATA_DIR").ok().as_deref());
    let paths = Paths::resolve(root.as_deref());
    let _instance = match Singleton::acquire(&paths.lock_file()) {
        Ok(lock) => lock,
        Err(_) => return,
    };
    // `withGlobalTauri` stays on in tauri.conf.json: ui/dist is a prebuilt bundle
    // that reaches Tauri through the injected `window.__TAURI__` global, not the
    // npm `@tauri-apps/api` import, so turning it off blanks both windows until
    // the frontend is rebuilt against the package.
    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::default().build())
        .invoke_handler(tauri::generate_handler![
            app_state,
            reload_config,
            list_models,
            save_provider,
            ask_text,
            usage,
            tasks,
            task_detail,
            suggestions,
            routines,
            add_routine,
            set_routine_enabled,
            delete_routine,
            answer_question,
            permissions,
            health,
            memory_report,
            remember,
            forget,
            request_permission,
            allow_file_store,
            wipe_all_data,
            create_task,
            approve_task,
            ui_strings,
            deny_task,
            cancel_task,
            cancel_voice,
            dictate,
            selftest,
            overlay_origin_unavailable,
            overlay_target_elsewhere
        ])
        .setup(move |app| {
            if let Some(overlay) = app.get_webview_window("overlay") {
                let _ = overlay.set_ignore_cursor_events(true);
                let _ = overlay.set_always_on_top(true);
                // `fullscreen: true` ran a native fullscreen transition during
                // start-up and left the window out of the window list entirely:
                // bounds and alpha were right, `onscreen` was false, and the
                // canvas never reached the display. Covering the monitor by hand
                // gets the same geometry without the transition.
                // Before the position, not after: macOS refuses to put a normal
                // window under the menu bar, so the request comes back 33 points
                // lower and the canvas — which subtracts the origin it reads —
                // draws every pointer that far off. A level above the menu bar is
                // what makes the request stick instead of compensating for it.
                #[cfg(target_os = "macos")]
                let raised = raise_overlay_above_the_menu_bar(&overlay);
                if let Ok(Some(monitor)) = overlay.primary_monitor() {
                    let size = monitor.size();
                    let origin = monitor.position();
                    let _ = overlay.set_position(tauri::PhysicalPosition::new(origin.x, origin.y));
                    let _ = overlay.set_size(tauri::PhysicalSize::new(size.width, size.height));
                }
                // Nothing manages AppState yet at setup, so this line cannot reach
                // the banner the way the origin check does. It goes to stderr and
                // the resize handler reports what it can observe instead.
                #[cfg(target_os = "macos")]
                if let Err(why) = raised {
                    eprintln!("overlay: could not raise above the menu bar: {why}");
                }
                // Measured with a CGWindowList sampler: the level goes 0, then 5
                // when it is set here, then back to 0 about 20ms after this
                // window's first resize burst at start-up, and nothing touches it
                // again for the rest of the session. Pinning it after that burst
                // is the whole fix.
                let pinned = overlay.clone();
                overlay.on_window_event(move |event| {
                    if let tauri::WindowEvent::Resized(_) = event {
                        let _ = pinned.set_always_on_top(true);
                        // Where the window really ended up. macOS keeps a normal
                        // window below the menu bar, so a request for the monitor
                        // origin comes back lower — and the canvas subtracts the
                        // origin it reads, so every pointer lands that far off.
                        // Checked after the resize burst rather than right after
                        // set_position, because that is when the window manager is
                        // done with it.
                        let actual = pinned.outer_position().ok();
                        let wanted = pinned.current_monitor().ok().flatten();
                        let state = pinned.app_handle().try_state::<AppState>();
                        if let (Some(pos), Some(monitor), Some(state)) = (actual, wanted, state) {
                            let want = monitor.position();
                            if let Some(line) = origin_disagreement((pos.x, pos.y), (want.x, want.y))
                            {
                                let mut issues = state.issues.write().unwrap();
                                note_overlay_origin_problem(&mut issues, &line);
                            }
                        }
                    }
                });
            }
            let state = build_state(&app.handle().clone(), paths.clone())
                .map_err(|e| format!("startup: {e}"))?;
            let engine = state.engine.clone();
            let tasks = state.runner.clone();
            let dictation = state.dictation.clone();
            let registered_dictation = state.dictation_shortcut.clone();
            let state_talk_slot = state.talk_shortcut.clone();
            let config = state.config.clone();
            app.manage(state);

            // A task left `running` by a crash has no live heartbeat; a task that has
            // waited on a human for a day should release its queue slot; and a task that
            // never started must not hold one for ever. `recover_interrupted` covers the
            // first and the third.
            let now = chrono::Utc::now();
            let _ = tasks.recover_interrupted(now);
            let _ = tasks.expire_stale_waiting(now);
            let watchdog = tasks.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(600));
                let now = chrono::Utc::now();
                let _ = watchdog.expire_stale_waiting(now);
                // A thread that died between `create` and its first write leaves a row
                // that only this sweep can free while the window is open.
                let _ = watchdog.expire_stale_queued(now);
            });

            // The scheduler `routines.rs` was written for. Nothing called `decide()`
            // before this, so a routine stored in the table never ran: "every Monday at
            // 9" was a row, not a behaviour. Checks once a minute, which is the finest
            // granularity the schedule syntax offers.
            let routine_handle = app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
                let state = routine_handle.state::<AppState>();
                let now = chrono::Local::now();
                // The scheduler cannot know whether the network is up before asking;
                // a run that fails counts towards the three-strike pause instead.
                // The budget is a real gate: passing `true` created a task with no budget
                // left, the runner paused it, and the slot was consumed all the same.
                let budget_ok = state
                    .engine
                    .usage_meter()
                    .can_start(chrono::Utc::now())
                    .unwrap_or(false);
                let due = openclicky_core::routines::due_now(&state.store, now, true, true, budget_ok)
                    .unwrap_or_default();
                for routine in due {
                    match state.runner.create(&routine.task_template) {
                        Ok(task) => {
                            // Advance the slot now so the next tick does not enqueue the
                            // same run; the outcome is counted when the task reaches a
                            // terminal state, because `create` only queues.
                            let _ = openclicky_core::routines::mark_ran(&state.store, &routine, now);
                            spawn_run(&state, task.id.clone());
                            watch_routine_run(state.store.clone(), task.id, routine);
                        }
                        Err(e) if e.code() == "E_QUEUE" => {
                            // A full queue is a wait, not a failed run: three ticks with
                            // three tasks running used to pause the routine.
                        }
                        Err(e) => {
                            let _ = openclicky_core::routines::mark_failed(
                                &state.store,
                                &routine,
                                &e.user_message(),
                            );
                        }
                    }
                }
            });

            // Dictation is registered before the tray for the same reason the
            // tray is optional: a shortcut that cannot be bound is a degraded
            // feature, not a failed start. No `?` on this path.
            let requested = config
                .read()
                .unwrap()
                .shortcuts
                .dictation
                .clone();
            let (maybe_shortcut, fell_back) = dictation_shortcut(&requested);
            if let Some(shortcut) = maybe_shortcut {
                match install_dictation_shortcut(app.handle(), shortcut, dictation.clone()) {
                    Ok(()) => {
                        *registered_dictation.lock().unwrap() = Some(shortcut);
                        if fell_back {
                            let _ = app.emit(
                                "error",
                                format!(
                                    "听写键 {requested} 系统不认，已改用 {DICTATION_FALLBACK}。可在配置里改成别的组合。"
                                ),
                            );
                        }
                    }
                    Err(e) => {
                        let _ = app.emit("error", format!("听写键注册失败：{e}"));
                    }
                }
            }

            // A missing tray cannot be fatal: the recall hotkey below works on
            // every platform and is the contract, the tray is the discoverable path.
            let _ = build_tray(app.handle());

            // Without a dock or tray the window must still be recallable.
            let recall: Shortcut = "ctrl+alt+o".parse()?;
            app.global_shortcut()
                .on_shortcut(recall, move |app, _s, event| match event.state() {
                    ShortcutState::Pressed => reveal_main(app),
                    ShortcutState::Released => {}
                })?;

            let talk_slot = state_talk_slot.clone();
            let (maybe_talk, talk_fell_back) = configured_talk_shortcut(&config.read().unwrap());
            let talk_spec = config.read().unwrap().shortcuts.talk.clone();
            let shortcut: Shortcut = maybe_talk
                .ok_or_else(|| format!("no shortcut could be registered for {talk_spec}"))?;
            if talk_fell_back {
                let _ = app.emit(
                    "error",
                    format!("提问键 {talk_spec} 系统不认，已改用 {TALK_FALLBACK}。"),
                );
            }
            install_talk_shortcut(app.handle(), shortcut, engine.clone())?;
            // Recorded so a later save can take it back before installing the new one.
            *talk_slot.lock().unwrap() = Some(shortcut);
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the main window hides it; the process keeps running so the
            // hotkey and tasks survive (F1: "关窗可召回").
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("failed to build openclicky desktop")
        .run(|app, event| {
            // Reopen only exists on macOS; other platforms use the hotkey.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                reveal_main(app);
            }
            let _ = (app, event);
        });
}

#[cfg(test)]
mod config_issue_tests {
    use super::*;
    use std::path::PathBuf;

    /// `Config::default()` has no chat model, so it is not usable yet. This is
    /// the smallest config that reports nothing.
    fn usable() -> Config {
        let mut cfg = Config::default();
        cfg.provider.chat_model = "gpt-4o-mini".into();
        cfg
    }

    /// Records the url each call went to, so a test can tell whether the wrapper
    /// rebuilt its provider or kept the one it made first.
    struct RecordingHttp {
        urls: std::sync::Mutex<Vec<String>>,
    }

    impl openclicky_core::ports::HttpTransport for RecordingHttp {
        fn get(
            &self,
            url: &str,
            _h: &[(String, String)],
            _t: std::time::Duration,
        ) -> openclicky_core::Result<openclicky_core::ports::HttpResponse> {
            self.urls.lock().unwrap().push(url.to_string());
            Ok(reply())
        }
        fn post_json(
            &self,
            url: &str,
            _h: &[(String, String)],
            _b: &serde_json::Value,
            _t: std::time::Duration,
        ) -> openclicky_core::Result<openclicky_core::ports::HttpResponse> {
            self.urls.lock().unwrap().push(url.to_string());
            Ok(reply())
        }
        fn post_multipart(
            &self,
            _url: &str,
            _h: &[(String, String)],
            _f: &openclicky_core::ports::MultipartForm,
            _t: std::time::Duration,
        ) -> openclicky_core::Result<openclicky_core::ports::HttpResponse> {
            Ok(reply())
        }
        fn post_json_stream(
            &self,
            _url: &str,
            _h: &[(String, String)],
            _b: &serde_json::Value,
            _t: std::time::Duration,
        ) -> openclicky_core::Result<Box<dyn openclicky_core::ports::LineStream>> {
            Ok(Box::new(NoLines))
        }
    }

    fn reply() -> openclicky_core::ports::HttpResponse {
        openclicky_core::ports::HttpResponse {
            status: 200,
            headers: vec![],
            body: br#"{"choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#.to_vec(),
        }
    }

    /// An empty stream: these tests never exercise streaming.
    struct NoLines;

    impl openclicky_core::ports::LineStream for NoLines {
        fn next_line(&mut self) -> openclicky_core::Result<Option<String>> {
            Ok(None)
        }
    }

    struct AnyKey;

    impl openclicky_core::ports::Secrets for AnyKey {
        fn get(
            &self,
            _k: &str,
        ) -> openclicky_core::Result<Option<openclicky_core::ports::SecretString>> {
            Ok(Some(openclicky_core::ports::SecretString::from("k")))
        }
        fn set(
            &self,
            _k: &str,
            _v: &openclicky_core::ports::SecretString,
        ) -> openclicky_core::Result<()> {
            Ok(())
        }
        fn delete(&self, _k: &str) -> openclicky_core::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_saved_setting_reaches_the_next_call_without_a_restart() {
        // The wrapper exists so a config change does not need a relaunch. If it ever
        // builds its provider once and keeps it, the second call still goes to the old
        // address and this test is the only thing that says so.
        let http = std::sync::Arc::new(RecordingHttp {
            urls: std::sync::Mutex::new(Vec::new()),
        });
        let mut first = usable();
        first.provider.base_url = "http://one.test".into();
        let config = std::sync::Arc::new(std::sync::RwLock::new(first));
        let chat = ReloadableChat {
            http: http.clone(),
            secrets: std::sync::Arc::new(AnyKey),
            config: config.clone(),
        };

        let req = openclicky_core::ports::ChatRequest::simple("m", "s", "u");
        chat.complete(&req).unwrap();
        config.write().unwrap().provider.base_url = "http://two.test".into();
        chat.complete(&req).unwrap();

        let urls = http.urls.lock().unwrap().clone();
        assert_eq!(
            urls.len(),
            2,
            "both calls should have reached the transport"
        );
        assert!(
            urls[0].starts_with("http://one.test"),
            "first call: {}",
            urls[0]
        );
        assert!(
            urls[1].starts_with("http://two.test"),
            "the second call must use the saved address, got: {}",
            urls[1]
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("openclicky-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("config.toml")
    }

    fn cleanup(path: &Path) {
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_config_file_that_does_not_parse_starts_on_defaults_and_says_so() {
        let path = scratch("config-broken");
        std::fs::write(&path, "provider = [oops\n").unwrap();
        let (loaded, issues) = load_config_at_startup(&path);
        assert!(
            loaded.is_none(),
            "a file that does not parse must not be half-applied"
        );
        assert_eq!(issues.len(), 1, "one problem, one line: {issues:?}");
        assert!(
            issues[0].contains("配置读不了"),
            "the banner has to say what happened: {}",
            issues[0]
        );
        assert!(
            path.with_extension("toml.broken").exists(),
            "the unreadable file has to survive so it can be repaired"
        );
        cleanup(&path);
    }

    #[test]
    fn a_config_file_that_parses_is_used_and_reports_nothing_extra() {
        let path = scratch("config-good");
        let cfg = usable();
        cfg.save(&path).unwrap();
        let (loaded, issues) = load_config_at_startup(&path);
        let loaded = loaded.expect("a good file has to produce a config");
        assert_eq!(loaded.provider.chat_model, "gpt-4o-mini");
        assert!(
            issues.is_empty(),
            "a good file is not a problem: {issues:?}"
        );
        cleanup(&path);
    }

    #[test]
    fn every_problem_is_reported_not_only_the_first() {
        let mut cfg = usable();
        cfg.provider.base_url = String::new();
        cfg.voice.speech_speed = 3.0;
        let issues: Vec<String> = cfg.issues().iter().map(|i| i.text()).collect();
        assert!(
            issues.len() >= 2,
            "a banner that shows one line hides the other problems: {issues:?}"
        );
        assert!(issues.iter().any(|i| i.contains("base_url")), "{issues:?}");
        assert!(
            issues.iter().any(|i| i.contains("speech_speed")),
            "{issues:?}"
        );
    }

    #[test]
    fn fixing_the_file_clears_the_issues_without_a_restart() {
        let path = scratch("reload");
        let mut broken = usable();
        broken.provider.base_url = String::new();
        broken.save(&path).unwrap();

        let mut running = usable();
        let issues = reload_from_disk(&path, &mut running);
        assert!(
            issues.iter().any(|i| i.contains("base_url")),
            "an empty base_url has to be reported: {issues:?}"
        );
        assert!(running.provider.base_url.is_empty());

        usable().save(&path).unwrap();
        let issues = reload_from_disk(&path, &mut running);
        assert!(issues.is_empty(), "the banner must go away: {issues:?}");
        assert!(
            running.provider.base_url.starts_with("http"),
            "reloading has to hand back what is on disk, not what was in memory"
        );
        cleanup(&path);
    }

    #[test]
    fn a_first_run_with_no_config_file_shows_no_banner() {
        let path = scratch("first-run");
        let mut running = Config::default();

        let issues = reload_from_disk(&path, &mut running);
        assert!(
            issues.is_empty(),
            "nothing is configured yet, and the first-run card already says so: {issues:?}"
        );

        Config::default().save(&path).unwrap();
        let issues = reload_from_disk(&path, &mut running);
        // The field name, not the prose: the line is rendered in the reader's
        // language, and a Chinese assertion fails on an English run.
        assert!(
            issues.iter().any(|i| i.contains("provider.chat_model")),
            "once the file is there, the missing model is the file's problem: {issues:?}"
        );
        cleanup(&path);
    }

    #[test]
    fn a_file_that_no_longer_parses_is_the_issue_and_the_old_config_survives() {
        let path = scratch("unparsable");
        std::fs::write(&path, "this is not toml {{{").unwrap();
        let mut running = usable();
        let issues = reload_from_disk(&path, &mut running);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(issues[0].contains("配置读不了"), "{issues:?}");
        assert_eq!(
            running.provider.chat_model, "gpt-4o-mini",
            "a typo must not wipe the settings the app is running on"
        );
        cleanup(&path);
    }

    #[test]
    fn app_state_carries_every_issue() {
        let mut cfg = usable();
        cfg.provider.base_url = String::new();
        cfg.voice.speech_speed = 3.0;
        let issues: Vec<String> = cfg.issues().iter().map(|i| i.text()).collect();
        let paths = Paths::resolve(Some(&std::env::temp_dir()));

        let view = app_state_view("idle", &cfg, &issues, true, &paths);
        assert_eq!(
            view["issues"].as_array().map(|a| a.len()),
            Some(issues.len()),
            "the banner reads this array: {view}"
        );
        assert!(
            view["issues"].to_string().contains("base_url"),
            "the line the user needs is the one naming the field: {view}"
        );

        let clean = app_state_view("idle", &usable(), &[], true, &paths);
        assert_eq!(clean["issues"].as_array().map(|a| a.len()), Some(0));
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;

    #[test]
    fn a_key_change_while_speaking_waits_for_the_turn_to_end() {
        // Unregistering a held key drops the handler that receives `Released`, so the
        // microphone never stops. The change waits instead, and the end of the turn
        // applies it -- the deferral is the whole point, so it is what gets tested.
        let mut rebinder = Rebinder::default();
        assert_eq!(
            rebinder.request("ctrl+alt+y".into(), true),
            None,
            "a busy engine must not be re-bound under the user's finger"
        );
        assert_eq!(
            rebinder.release(false),
            Some("ctrl+alt+y".into()),
            "the pending change applies once the turn is over"
        );
        assert_eq!(rebinder.release(false), None, "and only once");
    }

    #[test]
    fn a_later_save_replaces_the_earlier_pending_one() {
        let mut rebinder = Rebinder::default();
        rebinder.request("ctrl+alt+y".into(), true);
        rebinder.request("ctrl+alt+u".into(), true);
        assert_eq!(rebinder.release(false), Some("ctrl+alt+u".into()));
    }

    #[test]
    fn a_save_that_ends_at_the_bound_key_drops_the_queued_one() {
        // A→B→A during one turn: B was queued, then the user went back to A, which is
        // already installed. Applying B would undo the user's last decision.
        let mut rebinder = Rebinder::default();
        rebinder.request("ctrl+alt+y".into(), true);
        rebinder.forget();
        assert_eq!(rebinder.release(false), None);
    }

    #[test]
    fn an_idle_engine_takes_the_change_immediately() {
        let mut rebinder = Rebinder::default();
        assert_eq!(
            rebinder.request("ctrl+alt+y".into(), false),
            Some("ctrl+alt+y".into())
        );
        assert_eq!(rebinder.release(false), None, "nothing was deferred");
    }

    #[test]
    fn a_task_whose_checkpoint_is_unreadable_says_so() {
        // `unwrap_or_default()` turned a corrupt checkpoint into an empty card, which reads
        // exactly like a task with nothing waiting.
        let row = openclicky_core::store::TaskRow {
            id: "t1".into(),
            name: "name".into(),
            goal: "goal".into(),
            state: "running".into(),
            checkpoint_json: "not json".into(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            heartbeat_at: None,
            epoch: 1,
            units: 0.0,
            steps_done: 0,
            result: None,
            error_code: None,
            owner: "local".into(),
            retries: 0,
            prompt_version: None,
            tool_schema_version: None,
            waiting_since: None,
        };
        let view = task_view(&row, &openclicky_core::tools::Registry::default_set());
        assert!(
            view.checkpoint_error
                .as_deref()
                .unwrap_or("")
                .contains("无法读取"),
            "the card has to say the state is unknown: {:?}",
            view.checkpoint_error
        );
        assert!(view.pending.is_none(), "and show nothing it cannot know");
    }

    #[test]
    fn the_same_key_written_differently_is_not_a_change() {
        // A save used to compare the canonical `Shortcut` with the raw config string, so
        // `Ctrl+Alt+T` looked like a new binding: the working key was unregistered and
        // installed again under a new name. Parsing both sides makes the comparison mean
        // what it says, and this is the reason `reregister_talk` can run on every save.
        let bound: Shortcut = "ctrl+alt+t".parse().unwrap();
        assert!(already_bound(Some(bound), "Ctrl+Alt+T"));
        assert!(already_bound(Some(bound), " ctrl+alt+t "));
        assert!(
            !already_bound(Some(bound), "ctrl+alt+y"),
            "a different key is a change"
        );
        assert!(
            !already_bound(Some(bound), "not a shortcut"),
            "a spec the system cannot parse is not what is bound"
        );
        assert!(
            !already_bound(None, "ctrl+alt+t"),
            "nothing bound is a change"
        );
    }

    #[test]
    fn the_talk_binding_comes_from_the_config_file() {
        let mut config = Config::default();
        config.shortcuts.talk = "ctrl+alt+t".into();
        let (shortcut, fell_back) = configured_talk_shortcut(&config);
        assert!(!fell_back);
        assert_eq!(
            shortcut,
            "ctrl+alt+t".parse::<Shortcut>().ok(),
            "the registered key must be the one in the config, not a constant"
        );
    }

    #[test]
    fn an_expressible_talk_binding_is_registered_as_written() {
        let (shortcut, fell_back) = talk_shortcut("ctrl+alt+t");
        assert!(!fell_back, "a binding Tauri can express must not fall back");
        assert!(shortcut.is_some());
    }

    #[test]
    fn a_binding_tauri_cannot_express_falls_back_and_is_reported() {
        // `fn` is not a modifier Tauri knows, and a keyless gesture cannot be expressed
        // as a Shortcut at all. Both must leave the app running on the fallback and tell
        // the person, not silently ignore the config.
        for spec in ["fn+control", "control"] {
            let (shortcut, fell_back) = talk_shortcut(spec);
            assert!(fell_back, "{spec} should have fallen back");
            assert!(shortcut.is_some(), "{spec} must still register something");
        }
    }

    #[test]
    fn junk_falls_back_rather_than_stopping_the_app() {
        let (shortcut, fell_back) = talk_shortcut("not a shortcut at all");
        assert!(fell_back);
        assert!(shortcut.is_some());
    }

    #[test]
    fn the_default_dictation_binding_falls_back_because_tauri_has_no_fn() {
        let (shortcut, fell_back) = dictation_shortcut("fn+control");
        assert!(fell_back, "fn cannot be expressed, so this must degrade");
        assert_eq!(shortcut, DICTATION_FALLBACK.parse::<Shortcut>().ok());
    }

    #[test]
    fn a_binding_tauri_can_express_is_used_as_written() {
        let (shortcut, fell_back) = dictation_shortcut("ctrl+alt+d");
        assert!(!fell_back);
        assert!(shortcut.is_some());
    }

    #[test]
    fn a_double_tap_gesture_is_not_a_global_shortcut() {
        let binding = Binding::parse("double:ctrl+k").unwrap();
        assert_eq!(tauri_binding(&binding), None);
    }

    #[test]
    fn modifiers_are_translated_to_the_names_tauri_parses() {
        let binding = Binding::parse("cmd+shift+k").unwrap();
        assert_eq!(tauri_binding(&binding).as_deref(), Some("super+shift+k"));
    }
}

#[cfg(test)]
mod overlay_origin_tests {
    use super::*;

    #[test]
    fn a_missing_origin_reaches_the_banner_once() {
        let mut issues: Vec<String> = Vec::new();
        assert!(note_overlay_origin_problem(&mut issues, "no capability"));
        assert_eq!(issues.len(), 1);
        assert!(
            issues[0].contains("no capability"),
            "the banner has to name what the window said: {}",
            issues[0]
        );
    }

    #[test]
    fn a_second_resize_does_not_add_a_second_banner_line() {
        let mut issues: Vec<String> = Vec::new();
        note_overlay_origin_problem(&mut issues, "no capability");
        let added = note_overlay_origin_problem(&mut issues, "no capability");
        assert!(!added, "resize fires repeatedly; duplicates are not news");
        assert_eq!(issues.len(), 1);
    }

    #[test]
    fn a_new_reason_is_worth_a_new_line() {
        let mut issues: Vec<String> = Vec::new();
        note_overlay_origin_problem(&mut issues, "no capability");
        note_overlay_origin_problem(&mut issues, "the window is gone");
        assert_eq!(issues.len(), 2);
    }
}

#[cfg(test)]
mod provider_target_tests {
    use super::*;
    use openclicky_core::config::ProviderKind;

    fn stale() -> Config {
        let mut cfg = Config::default();
        cfg.provider.base_url = "http://127.0.0.1:8787/v1".into();
        cfg.provider.chat_model = "gpt-4o".into();
        cfg
    }

    #[test]
    fn a_typed_address_replaces_the_stale_one() {
        let mut cfg = stale();
        apply_provider_target(&mut cfg, Some(" https://gateway.example/v1/ "));
        assert_eq!(cfg.provider.base_url, "https://gateway.example/v1");
        assert_eq!(
            providers::describe_target(&cfg),
            "openai @ https://gateway.example/v1",
            "the settings page has to be able to name where requests go"
        );
    }

    #[test]
    fn an_empty_address_is_a_deliberate_reset_to_the_kind_default() {
        let mut cfg = stale();
        apply_provider_target(&mut cfg, Some("   "));
        assert_eq!(
            cfg.provider.base_url,
            ProviderKind::Openai.default_base_url(),
            "an empty field is not 'keep the old one'; the field arrives prefilled"
        );
    }

    #[test]
    fn no_field_at_all_keeps_what_the_config_has() {
        let mut cfg = stale();
        apply_provider_target(&mut cfg, None);
        assert_eq!(cfg.provider.base_url, "http://127.0.0.1:8787/v1");
    }

    #[test]
    fn a_custom_kind_resets_to_its_own_default_not_openais() {
        let mut cfg = stale();
        cfg.provider.kind = ProviderKind::OpenaiCompatible;
        apply_provider_target(&mut cfg, Some(""));
        assert_eq!(cfg.provider.base_url, "http://localhost:1234/v1");
    }
}

#[cfg(test)]
mod data_root_tests {
    use super::*;

    #[test]
    fn the_environment_variable_moves_both_directories() {
        let root = data_root(Some("/tmp/openclicky-scratch")).expect("a value means a root");
        let paths = Paths::resolve(Some(&root));
        assert_eq!(
            paths.config_file(),
            std::path::Path::new("/tmp/openclicky-scratch/config/config.toml")
        );
        assert_eq!(
            paths.data_dir,
            std::path::Path::new("/tmp/openclicky-scratch/data")
        );
    }

    #[test]
    fn with_no_variable_the_paths_are_the_usual_ones() {
        assert_eq!(data_root(None), None);
        let paths = Paths::resolve(None);
        assert!(
            paths.data_dir.ends_with("openclicky"),
            "the default still ends where it always did: {}",
            paths.data_dir.display()
        );
    }

    #[test]
    fn an_empty_variable_is_not_a_root() {
        // `OPENCLICKY_DATA_DIR=` in a shell profile must not silently relocate
        // everything to the current directory.
        assert_eq!(data_root(Some("")), None);
        assert_eq!(data_root(Some("   ")), None);
    }
}

/// The wipe is the one command that cannot be undone, so it takes two decisions:
/// the button, then the confirmation. A single boolean keeps the refusal in one
/// place instead of relying on the frontend to ask twice (#48).
#[cfg(test)]
mod memory_tests {
    use super::*;

    /// What the settings card renders: two lists and whether the first one is over
    /// its budget. The text is the same text the prompt gets, so a person can see
    /// exactly what the model was told.
    #[test]
    fn the_report_shows_the_text_the_prompt_gets() {
        let dir = tempfile::tempdir().unwrap();
        let memory = openclicky_core::memory::Memory::load(&dir.path().join("memory")).unwrap();
        memory.add_preference("说话短一点").unwrap();
        memory.add_project_fact("播客第三期在剪").unwrap();

        let view = memory_view(&memory);
        assert_eq!(
            view["preferences"].as_str().unwrap().trim(),
            "说话短一点",
            "the card and the prompt must not be two different strings"
        );
        // Project facts carry the day they were learned, so the assertion is on the
        // fact rather than on the whole line.
        assert!(
            view["projects"]
                .as_str()
                .unwrap()
                .contains("播客第三期在剪"),
            "{}",
            view["projects"]
        );
        assert_eq!(view["over_budget"], serde_json::json!(false));
    }

    /// A remembered line is the model's context, so an empty one is noise it will
    /// read on every turn.
    #[test]
    fn an_empty_line_is_not_remembered() {
        assert!(remember_guard("   ").is_err());
        assert!(remember_guard("说短一点").is_ok());
    }
}

#[cfg(test)]
#[cfg(test)]
#[cfg(test)]
#[cfg(test)]
mod routine_tests {
    use super::*;
    use openclicky_core::store::RoutineRow;

    fn row(name: &str, enabled: bool, failures: i64) -> RoutineRow {
        RoutineRow {
            id: name.into(),
            name: name.into(),
            schedule: "daily at 09:00".into(),
            enabled,
            next_run_at: Some(chrono::Utc::now()),
            run_count: 3,
            failures,
            last_result: None,
            task_template: "看今天的邮件".into(),
        }
    }

    /// The card has to show the schedule and the next run, because "every Monday" is a
    /// promise about the future and a row that does not say when is a row you cannot
    /// check.
    #[test]
    fn the_card_shows_what_the_scheduler_will_do() {
        let view = routine_view(&[row("早间邮件", true, 0)]);
        let first = &view.as_array().unwrap()[0];
        assert_eq!(first["schedule"], serde_json::json!("daily at 09:00"));
        assert_eq!(first["enabled"], serde_json::json!(true));
        assert_eq!(first["goal"], serde_json::json!("看今天的邮件"));
        assert!(
            first["next_run"].as_str().unwrap_or_default().len() > 10,
            "a routine with no visible next run cannot be trusted: {first}"
        );
    }

    /// Three failures pause a routine, so the count is the reason a chip looks idle.
    #[test]
    fn a_paused_routine_says_why() {
        let view = routine_view(&[row("坏了", false, 3)]);
        assert_eq!(view[0]["paused"], serde_json::json!(true));
        assert_eq!(view[0]["failures"], serde_json::json!(3));
    }
}

#[cfg(test)]
mod dictate_tests {
    use super::*;

    /// A button that starts a recording nobody can stop for a minute is a trap: the
    /// microphone stays open and the hotkey path is blocked behind it.
    #[test]
    fn the_seconds_are_bounded() {
        assert!(dictate_seconds(0).is_err());
        assert!(dictate_seconds(31).is_err());
        assert_eq!(dictate_seconds(1).unwrap(), 1);
        assert_eq!(dictate_seconds(30).unwrap(), 30);
    }

    /// The text a dictation produced goes into the goal box, so an empty one has to be
    /// a sentence rather than a silent no-op.
    #[test]
    fn an_empty_transcript_says_so() {
        assert!(dictate_text("   ").is_err());
        assert_eq!(
            dictate_text(" 把截图整理成清单 ").unwrap(),
            "把截图整理成清单"
        );
    }
}

#[cfg(test)]
mod suggestion_tests {
    use openclicky_core::store::TaskRow;

    fn row(name: &str, goal: &str, state: &str) -> TaskRow {
        TaskRow {
            id: name.into(),
            name: name.into(),
            goal: goal.into(),
            state: state.into(),
            checkpoint_json: "{}".into(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            heartbeat_at: None,
            epoch: 1,
            units: 0.0,
            steps_done: 1,
            result: None,
            error_code: None,
            owner: "test".into(),
            retries: 0,
            prompt_version: None,
            tool_schema_version: None,
            waiting_since: None,
        }
    }

    #[test]
    fn only_completed_tasks_become_chips() {
        let a = row("整理截图", "把截图整理成清单", "completed");
        let b = row("失败的", "不要出现", "failed");
        let c = row("等待中", "也不要出现", "waiting_approval");
        let rows = vec![&a, &b, &c];
        let view = super::suggestion_view(
            &openclicky_core::suggest::SuggestBudget::default(),
            chrono::Utc::now(),
            &rows,
        );
        let goals: Vec<&str> = view
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["goal"].as_str().unwrap())
            .collect();
        assert_eq!(goals, vec!["把截图整理成清单"]);
    }
}

#[cfg(test)]
mod health_tests {
    use super::*;

    #[test]
    fn the_shell_gets_one_line_per_check_in_order() {
        let report = openclicky_core::health::report(&openclicky_core::health::Probe::default());
        let view = health_view(&report);
        let checks: Vec<&str> = view["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["check"].as_str().unwrap())
            .collect();
        assert_eq!(
            checks,
            vec!["screen_recording", "accessibility", "microphone", "model"],
            "the shell renders this array and cannot drop a line"
        );
        assert_eq!(view["ok"], serde_json::json!(false));
        assert!(
            view["lines"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("screen_recording: "),
            "{}",
            view["lines"][0]
        );
    }
}

#[cfg(test)]
mod wipe_tests {
    use super::*;

    #[test]
    fn a_wipe_without_a_second_decision_is_refused() {
        assert!(wipe_guard(false).is_err(), "one click must not wipe");
        assert!(wipe_guard(true).is_ok());
    }

    /// A step can succeed and the marker still fail to go, which leaves `remaining`
    /// non-empty. Reporting "Deleted" then would be a claim the report itself
    /// contradicts.
    #[test]
    fn a_leftover_path_is_not_a_success() {
        let report = openclicky_core::deletion::Report {
            steps: vec![openclicky_core::deletion::StepResult {
                step: "1/8 sqlite rows and handle",
                ok: true,
                detail: String::new(),
            }],
            out_of_scope: Vec::new(),
            remaining: vec!["database: the marker would not go".into()],
        };
        assert!(report.all_ok(), "every step did finish");
        assert_eq!(
            wipe_report_view(&report)["all_ok"],
            serde_json::json!(false),
            "a leftover path makes the wipe incomplete whatever the steps said"
        );
    }

    #[test]
    fn the_report_the_app_shows_names_what_survived() {
        let report = openclicky_core::deletion::Report {
            steps: vec![
                openclicky_core::deletion::StepResult {
                    step: "1/8 sqlite rows and handle",
                    ok: true,
                    detail: String::new(),
                },
                openclicky_core::deletion::StepResult {
                    step: "3/8 workspace and task artifacts",
                    ok: false,
                    detail: "busy".into(),
                },
            ],
            out_of_scope: vec!["系统级备份"],
            remaining: vec!["/tmp/workspace".into()],
        };

        let view = wipe_report_view(&report);
        assert_eq!(view["all_ok"], serde_json::json!(false));
        assert_eq!(view["remaining"], serde_json::json!(["/tmp/workspace"]));
        assert_eq!(view["steps"].as_array().map(|a| a.len()), Some(2));
        assert_eq!(view["steps"][1]["ok"], serde_json::json!(false));
        assert_eq!(
            view["steps"][1]["step"],
            serde_json::json!("3/8 workspace and task artifacts")
        );
    }
}
