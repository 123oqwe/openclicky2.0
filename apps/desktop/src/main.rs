//! Desktop shell: windows, global hotkey and commands. No business rules here.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use openclicky_core::agent::runner::{AgentDeps, CancelToken, TaskInput};
use openclicky_core::agent::{Checkpoint, TaskRunner};
use openclicky_core::config::Config;
use openclicky_core::deps::Deps;
use openclicky_core::dictation::DictationEngine;
use openclicky_core::geom::PointerPlan;
use openclicky_core::hotkey::{Binding, Gesture, Modifier};
use openclicky_core::memory::Memory;
use openclicky_core::ports::*;
use openclicky_core::providers;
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
mod app_state;
mod lifecycle;
mod memory;
mod overlay_cmds;
mod permissions;
mod routines;
mod settings;
mod tasks;
mod view;
mod voice_cmds;

use tauri::{Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use view::*;

struct ReloadableProvider {
    paths: Paths,
    http: Arc<dyn HttpTransport>,
    secrets: Arc<dyn Secrets>,
    config: Arc<RwLock<Config>>,
}

impl ReloadableProvider {
    fn chat(&self, cfg: &Config) -> openclicky_core::Result<Arc<dyn ChatProvider>> {
        let _read = self.paths.read_provider(&cfg.provider)?;
        providers::build(cfg, self.http.clone(), self.secrets.clone())
    }
}

impl ChatProvider for ReloadableProvider {
    fn complete(&self, req: &ChatRequest) -> openclicky_core::Result<ChatResponse> {
        let cfg = self.config.read().unwrap().clone();
        // Non-streaming calls belong to the task runner. It may have started before
        // onboarding. Resolve the endpoint and deep model from this same snapshot.
        let model = cfg.effective_model(openclicky_core::router::Tier::Deep);
        if model.trim().is_empty() {
            return Err(openclicky_core::error::Error::NoModel);
        }
        let chat = self.chat(&cfg)?;
        if model == req.model {
            return chat.complete(req);
        }
        let mut current = req.clone();
        current.model = model;
        chat.complete(&current)
    }
    fn complete_stream(
        &self,
        req: &ChatRequest,
        on_delta: &mut dyn FnMut(&str),
        stop: &dyn Fn() -> bool,
    ) -> openclicky_core::Result<ChatResponse> {
        let cfg = self.config.read().unwrap().clone();
        self.chat(&cfg)?.complete_stream(req, on_delta, stop)
    }
    fn list_models(&self) -> openclicky_core::Result<Vec<String>> {
        let cfg = self.config.read().unwrap().clone();
        self.chat(&cfg)?.list_models()
    }
}

impl Transcriber for ReloadableProvider {
    fn transcribe(
        &self,
        clip: &AudioClip,
        prompt: Option<&str>,
    ) -> openclicky_core::Result<Transcript> {
        let cfg = self.config.read().unwrap().clone();
        let stt = {
            let _read = self.paths.read_provider(&cfg.provider)?;
            providers::transcriber(&cfg, self.secrets.as_ref(), self.http.clone())?
        };
        stt.transcribe(clip, prompt)
    }
}

pub(crate) struct AppState {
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
    dictation_shortcut: Arc<Mutex<Rebinder>>,
    talk_shortcut: Arc<Mutex<Rebinder>>,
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
    /// Parse and validation warnings from startup or the last refresh. The next
    /// refresh replaces these lines and keeps notices the app raised itself.
    config_issues: Arc<Mutex<Vec<String>>>,
}

#[derive(serde::Serialize)]
struct TaskView {
    id: String,
    name: String,
    state: String,
    result: Option<String>,
    error_code: Option<String>,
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
    step: i64,
    tool: Option<String>,
    risk: Option<&'static str>,
    summary: Option<String>,
    undoable: bool,
    question: Option<String>,
}

pub(crate) fn task_view(row: &TaskRow, tools: &Registry) -> TaskView {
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
            step: row.steps_done,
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
        step: row.steps_done,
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
        error_code: row.error_code.clone(),
        waiting_since: row.waiting_since.map(|t| t.to_rfc3339()),
        // A canceled task keeps its checkpoint. Only a waiting task can act on it.
        pending: match row.state.as_str() {
            "waiting_approval" => approval,
            "waiting_user" => question,
            _ => None,
        },
        checkpoint_error,
    }
}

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

pub(crate) fn spawn_run(state: &AppState, id: String, input: TaskInput) {
    let token = Arc::new(CancelToken::new());
    state
        .cancels
        .lock()
        .unwrap()
        .insert(id.clone(), token.clone());
    let runner = state.runner.clone();
    let cancels = state.cancels.clone();
    std::thread::spawn(move || {
        let _ = runner.run_with_input(&id, &token, input);
        let mut active = cancels.lock().unwrap();
        if active
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, &token))
        {
            active.remove(&id);
        }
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

fn startup_config_and_issues(path: &std::path::Path) -> (Config, Vec<String>, Vec<String>) {
    let (loaded, mut from_config) = load_config_at_startup(path);
    let config = loaded.unwrap_or_default();
    // Reported, not enforced: a config with a missing model still starts, and the
    // banner is how the user finds out why nothing works.
    from_config.extend(config_issues(path, &config));
    (config, from_config.clone(), from_config)
}

fn build_state(
    app: &tauri::AppHandle,
    paths: Paths,
) -> Result<AppState, Box<dyn std::error::Error>> {
    paths.ensure()?;
    let (config, mut issues, from_config) = startup_config_and_issues(&paths.config_file());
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

    let provider = Arc::new(ReloadableProvider {
        paths: paths.clone(),
        http: http.clone(),
        secrets: secrets.clone(),
        config: config.clone(),
    });
    let deps = Deps::new(
        Arc::new(openclicky_core::clock::SystemClock),
        Arc::from(XcapScreen),
        Arc::from(CpalAudio::default()),
        provider.clone(),
        provider.clone(),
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
        chat: provider,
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
        dictation_shortcut: Arc::default(),
        talk_shortcut: Arc::default(),
        issues,
        config_issues: Arc::from(Mutex::from(from_config)),
    })
}

/// The payload `app_state` and `reload_config` both answer with. Pure, so the
/// banner's contract is testable without a window: every problem, in the order
/// `validate` found them, and an empty list when the config is usable.
pub(crate) fn app_state_view(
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
        "default_base_url": config.provider.kind.default_base_url(),
        "issues": issues,
        "budget": { "daily": config.budget.daily_units, "monthly": config.budget.monthly_units },
        "config_path": paths.config_file().to_string_lossy(),
        "data_dir": paths.data_dir.to_string_lossy(),
    })
}

pub(crate) fn has_key(state: &AppState) -> bool {
    matches!(state.secrets.get(providers::KEY_NAME), Ok(Some(_)))
}

/// The overlay cannot read its own window origin, so every pointer it draws lands
/// wherever the window happens to be instead of on the plan's screen point. It has
/// no surface of its own to say so, and a `console.warn` inside a webview is a
/// message nobody reads. Silence was the whole bug: the pointer drew 33 points low
/// and nothing said a word. So the line goes into the banner the main window
/// already polls.
pub(crate) fn note_overlay_origin_problem(issues: &mut Vec<String>, reason: &str) -> bool {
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

pub(crate) fn reregister_dictation(state: &AppState, _saved_model: &str) {
    let requested = state.config.read().unwrap().shortcuts.dictation.clone();
    ShortcutKind::Dictation.request(state, requested);
}

pub(crate) fn permission_snapshot() -> serde_json::Value {
    let probe = platform_permissions::probe();
    serde_json::json!({
        "screen_recording": probe.screen_recording,
        "accessibility": probe.accessibility,
        "microphone": probe.microphone.as_str(),
        "guidance": platform_permissions::missing_guidance(probe),
    })
}

fn begin_wipe(paths: &Paths, wiping: &Arc<AtomicBool>) -> Result<(Singleton, WipingGuard), String> {
    if wiping
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("a wipe is already running".into());
    }
    let guard = WipingGuard(wiping.clone());
    let write = paths.lock_provider().map_err(|e| e.user_message())?;
    Ok((write, guard))
}

/// Clears the flag even when the command returns early, so a failed wipe does not
/// leave the app unable to start a task until it restarts.
struct WipingGuard(Arc<std::sync::atomic::AtomicBool>);

impl Drop for WipingGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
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
    let binding = app.state::<AppState>().talk_shortcut.clone();
    app.global_shortcut()
        .on_shortcut(shortcut, move |app, key, event| {
            let Some(press) = binding.lock().unwrap().event(*key, event.state()) else {
                return;
            };
            match event.state() {
                ShortcutState::Pressed => {
                    let start_recording = || {
                        engine.on_hotkey_down()?;
                        let _ = app.emit("recording", true);
                        Ok(())
                    };
                    let start_sampler = |press: Arc<KeyPress>| {
                        let app_handle = app.clone();
                        std::thread::spawn(move || {
                            while press.held.load(Ordering::SeqCst) {
                                if let Ok(p) = app_handle.cursor_position() {
                                    let scale = app_handle
                                        .primary_monitor()
                                        .ok()
                                        .flatten()
                                        .map(|m| m.scale_factor())
                                        .unwrap_or(1.0);
                                    let point = openclicky_core::geom::Point {
                                        x: p.x / scale,
                                        y: p.y / scale,
                                    };
                                    press.trail.lock().unwrap().push(point);
                                }
                                std::thread::sleep(std::time::Duration::from_millis(30));
                            }
                        });
                    };
                    if let Err(e) = press.start_talk(start_sampler, start_recording) {
                        ShortcutKind::Talk.finish_press(app, &press);
                        let _ = app.emit("recording", false);
                        let _ = app.emit("error", e.user_message());
                    }
                }
                ShortcutState::Released => {
                    let handle = app.clone();
                    let sampled = press.trail.lock().unwrap().clone();
                    let release = engine.prepare_hotkey_release(sampled);
                    ShortcutKind::Talk.finish_press(app, &press);
                    let _ = app.emit("recording", false);
                    std::thread::spawn(move || {
                        let outcome = release();
                        match outcome {
                            // 「说一句就办」: an imperative becomes a task and the
                            // answer bubble stays empty, because a sentence like
                            // that has no answer to show.
                            Ok(o) if matches!(o.task_input, TaskInput::Spoken(_)) => {
                                let state = handle.state::<AppState>();
                                match state.runner.create(&o.transcript) {
                                    Ok(task) => spawn_run(&state, task.id, o.task_input),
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

#[derive(Default)]
struct KeyPress {
    held: AtomicBool,
    trail: Mutex<openclicky_core::geom::Trail>,
}

impl KeyPress {
    fn start_talk(
        self: &Arc<Self>,
        start_sampler: impl FnOnce(Arc<Self>),
        start_recording: impl FnOnce() -> openclicky_core::Result<()>,
    ) -> openclicky_core::Result<()> {
        start_sampler(self.clone());
        start_recording()
    }
}

#[derive(Default)]
enum BindingPhase {
    #[default]
    Idle,
    Held(Arc<KeyPress>),
    Replacing,
}

/// A press and a save compete for the same binding. The winner reserves it
/// before dropping the lock to open the microphone or call the native plugin.
#[derive(Default)]
struct Rebinder {
    bound: Option<Shortcut>,
    phase: BindingPhase,
    pending: Option<String>,
}

impl Rebinder {
    fn event(&mut self, shortcut: Shortcut, edge: ShortcutState) -> Option<Arc<KeyPress>> {
        if self.bound != Some(shortcut) {
            return None;
        }
        match edge {
            ShortcutState::Pressed => self.press(),
            ShortcutState::Released => {
                // Stop sampling now. Keep the binding until the engine takes the release.
                let BindingPhase::Held(press) = &self.phase else {
                    return None;
                };
                press
                    .held
                    .swap(false, Ordering::SeqCst)
                    .then(|| press.clone())
            }
        }
    }

    fn press(&mut self) -> Option<Arc<KeyPress>> {
        if !matches!(self.phase, BindingPhase::Idle) {
            return None;
        }
        let press = Arc::new(KeyPress {
            held: AtomicBool::new(true),
            ..Default::default()
        });
        self.phase = BindingPhase::Held(press.clone());
        Some(press)
    }

    fn key_up(&mut self) -> Option<Arc<KeyPress>> {
        let BindingPhase::Held(press) = &self.phase else {
            return None;
        };
        let press = press.clone();
        press.held.store(false, Ordering::SeqCst);
        self.phase = BindingPhase::Idle;
        Some(press)
    }

    fn finish_press(&mut self, press: &Arc<KeyPress>) -> Option<String> {
        if !matches!(&self.phase, BindingPhase::Held(current) if Arc::ptr_eq(current, press)) {
            return None;
        }
        self.key_up()?;
        self.release()
    }

    fn request(&mut self, spec: String) -> Option<String> {
        // A save back to A must survive a replacement of A by B already in flight.
        if !matches!(self.phase, BindingPhase::Replacing) && already_bound(self.bound, &spec) {
            self.forget();
            return None;
        }
        self.pending = Some(spec);
        self.release()
    }

    fn release(&mut self) -> Option<String> {
        let busy = !matches!(self.phase, BindingPhase::Idle);
        if busy {
            return None;
        }
        let spec = self.pending.take()?;
        self.phase = BindingPhase::Replacing;
        Some(spec)
    }

    fn applied(&mut self, bound: Option<Shortcut>) -> Option<String> {
        self.bound = bound;
        self.phase = BindingPhase::Idle;
        self.release()
    }

    fn forget(&mut self) {
        self.pending = None;
    }
}

#[derive(Clone, Copy)]
enum ShortcutKind {
    Talk,
    Dictation,
}

impl ShortcutKind {
    fn binding(self, state: &AppState) -> &Mutex<Rebinder> {
        match self {
            Self::Talk => &state.talk_shortcut,
            Self::Dictation => &state.dictation_shortcut,
        }
    }

    fn request(self, state: &AppState, requested: String) {
        let pending = self.binding(state).lock().unwrap().request(requested);
        if let Some(spec) = pending {
            self.apply(state, spec);
        }
    }

    fn finish_press(self, app: &tauri::AppHandle, press: &Arc<KeyPress>) {
        let state = app.state::<AppState>();
        let pending = self.binding(&state).lock().unwrap().finish_press(press);
        if let Some(spec) = pending {
            // X11 needs the event pump that called us to process unregistration.
            let app = app.clone();
            std::thread::spawn(move || self.apply(&app.state::<AppState>(), spec));
        }
    }

    fn apply(self, state: &AppState, mut spec: String) {
        let binding = self.binding(state);
        loop {
            let previous = binding.lock().unwrap().bound;
            let bound = self.replace(state, previous, &spec);
            let pending = binding.lock().unwrap().applied(bound);
            let Some(next) = pending else { return };
            spec = next;
        }
    }

    fn rebind_decision(self, previous: Option<Shortcut>, spec: &str) -> (Option<Shortcut>, bool) {
        let (next, fell_back) = match self {
            Self::Talk => talk_shortcut(spec),
            Self::Dictation => dictation_shortcut(spec),
        };
        let change = next.filter(|key| previous.as_ref() != Some(key));
        (change, fell_back && change.is_some())
    }

    fn replace(self, state: &AppState, previous: Option<Shortcut>, spec: &str) -> Option<Shortcut> {
        let (change, notify_fallback) = self.rebind_decision(previous, spec);
        let (label, fallback) = match self {
            Self::Talk => ("提问键", TALK_FALLBACK),
            Self::Dictation => ("听写键", DICTATION_FALLBACK),
        };
        let app = &state.app;
        if let Some(next) = change {
            let installed = match self {
                Self::Talk => install_talk_shortcut(app, next, state.engine.clone()),
                Self::Dictation => install_dictation_shortcut(app, next, state.dictation.clone()),
            };
            if let Err(e) = installed {
                let _ = app.emit("error", format!("{label}改成 {spec} 失败：{e}"));
                return previous;
            }
            if let Some(old) = previous {
                if let Err(e) = app.global_shortcut().unregister(old) {
                    let _ = app.global_shortcut().unregister(next);
                    let _ = app.emit("error", format!("{label}改成 {spec} 失败：{e}"));
                    return previous;
                }
            }
        }
        if notify_fallback {
            let _ = app.emit(
                "error",
                format!("{label} {spec} 系统不认，已改用 {fallback}。"),
            );
        }
        change.or(previous)
    }
}

pub(crate) fn reregister_talk(state: &AppState) {
    let requested = state.config.read().unwrap().shortcuts.talk.clone();
    ShortcutKind::Talk.request(state, requested);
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
    let binding = app.state::<AppState>().dictation_shortcut.clone();
    app.global_shortcut()
        .on_shortcut(shortcut, move |app, key, event| {
            let Some(press) = binding.lock().unwrap().event(*key, event.state()) else {
                return;
            };
            match event.state() {
                ShortcutState::Pressed => {
                    if let Err(e) = dictation.start() {
                        ShortcutKind::Dictation.finish_press(app, &press);
                        let _ = app.emit("error", e.user_message());
                        return;
                    }
                    let ticker = dictation.clone();
                    let handle = app.clone();
                    std::thread::spawn(move || {
                        while press.held.load(Ordering::SeqCst) {
                            std::thread::sleep(std::time::Duration::from_millis(700));
                            if !press.held.load(Ordering::SeqCst) {
                                break;
                            }
                            if let Err(e) = ticker.tick() {
                                let _ = handle.emit("error", e.user_message());
                                break;
                            }
                        }
                    });
                }
                ShortcutState::Released => {
                    let outcome = dictation.finish();
                    ShortcutKind::Dictation.finish_press(app, &press);
                    match outcome {
                        // A tap too short to contain a word is not an error worth
                        // showing; anything else is.
                        Err(openclicky_core::Error::TooShort) | Ok(_) => {}
                        Err(e) => {
                            let _ = app.emit("error", e.user_message());
                        }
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
            app_state::app_state,
            settings::reload_config,
            settings::list_models,
            settings::save_provider,
            voice_cmds::ask_text,
            app_state::usage,
            tasks::tasks,
            tasks::task_detail,
            app_state::suggestions,
            routines::routines,
            routines::add_routine,
            routines::set_routine_enabled,
            routines::delete_routine,
            tasks::answer_question,
            permissions::permissions,
            lifecycle::health,
            memory::memory_report,
            memory::remember,
            memory::forget,
            permissions::request_permission,
            lifecycle::allow_file_store,
            lifecycle::wipe_all_data,
            tasks::create_task,
            tasks::approve_task,
            app_state::ui_strings,
            tasks::deny_task,
            tasks::cancel_task,
            voice_cmds::cancel_voice,
            voice_cmds::dictate,
            lifecycle::selftest,
            overlay_cmds::overlay_origin_unavailable,
            overlay_cmds::overlay_target_elsewhere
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
                            spawn_run(&state, task.id.clone(), TaskInput::NoScreen);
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
                        registered_dictation.lock().unwrap().bound = Some(shortcut);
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
            talk_slot.lock().unwrap().bound = Some(shortcut);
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
#[cfg(test)]
mod banner_refresh_tests {
    use super::*;

    /// A save replaces the config the banner was computed from, so the banner has to be
    /// recomputed. It was not: `save_provider` wrote the config and left `state.issues`
    /// alone, so the window kept saying "no model is chosen yet" for a model that was
    /// chosen until it was reloaded.
    #[test]
    fn a_save_clears_the_banner_about_the_config_it_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut config = Config::default();
        Config::default().save(&path).unwrap();
        let mut issues = config_issues(&path, &config);
        // What the last refresh contributed: the banner the window is showing right now.
        let mut previous = issues.clone();
        assert!(
            issues.iter().any(|i| i.contains("provider.chat_model")),
            "a saved config with no model is what the banner starts with: {issues:?}"
        );

        config.provider.chat_model = "gpt-5".into();
        refresh_issues(&mut issues, &mut previous, &path, &config);
        assert!(
            issues.is_empty(),
            "the banner still describes the old config: {issues:?}"
        );
    }

    /// The banner is not only the config. A save used to replace the whole list, and the
    /// Wayland notice, an `E_INJECT_*` line and an overlay-origin warning are not things a
    /// provider save fixes: they vanished from the banner until whatever raised them ran
    /// again, and the accessibility repair button went with the injection line.
    #[test]
    fn a_save_keeps_the_notices_the_config_did_not_raise() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut config = Config::default();
        Config::default().save(&path).unwrap();

        let mut previous = config_issues(&path, &config);
        let mut issues = previous.clone();
        let overlay = "叠加层：目标在另一块屏幕上，这块屏上没有画".to_string();
        issues.push(overlay.clone());

        config.provider.chat_model = "gpt-5".into();
        refresh_issues(&mut issues, &mut previous, &path, &config);
        assert!(
            issues.iter().any(|i| i == &overlay),
            "a notice the config did not raise has to survive the save: {issues:?}"
        );
        assert!(
            !issues.iter().any(|i| i.contains("provider.chat_model")),
            "the config line it replaced is gone: {issues:?}"
        );
    }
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
    #[derive(Default)]
    struct RecordingHttp {
        urls: std::sync::Mutex<Vec<String>>,
        models: std::sync::Mutex<Vec<serde_json::Value>>,
    }

    impl openclicky_core::ports::HttpTransport for RecordingHttp {
        fn get(
            &self,
            url: &str,
            _h: &[(String, String)],
            _t: std::time::Duration,
        ) -> openclicky_core::Result<openclicky_core::ports::HttpResponse> {
            self.urls.lock().unwrap().push(url.to_string());
            Ok(HttpResponse {
                body: br#"{"data":[{"id":"test-model"}]}"#.to_vec(),
                ..reply()
            })
        }
        fn post_json(
            &self,
            url: &str,
            _h: &[(String, String)],
            body: &serde_json::Value,
            _t: std::time::Duration,
        ) -> openclicky_core::Result<openclicky_core::ports::HttpResponse> {
            self.models.lock().unwrap().push(body["model"].clone());
            self.urls.lock().unwrap().push(url.to_string());
            Ok(reply())
        }
        fn post_multipart(
            &self,
            url: &str,
            _h: &[(String, String)],
            _f: &openclicky_core::ports::MultipartForm,
            _t: std::time::Duration,
        ) -> openclicky_core::Result<openclicky_core::ports::HttpResponse> {
            self.urls.lock().unwrap().push(url.to_string());
            Ok(HttpResponse {
                body: br#"{"text":"hello"}"#.to_vec(),
                ..reply()
            })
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

    #[derive(Default)]
    struct AnyKey(Mutex<HashMap<String, SecretString>>);

    impl Secrets for AnyKey {
        fn get(&self, key: &str) -> openclicky_core::Result<Option<SecretString>> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn set(&self, key: &str, value: &SecretString) -> openclicky_core::Result<()> {
            self.0.lock().unwrap().insert(key.into(), value.clone());
            Ok(())
        }
        fn delete(&self, key: &str) -> openclicky_core::Result<()> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    fn first_run_stt(paths: &Paths) -> (ReloadableProvider, Arc<RecordingHttp>, AudioClip) {
        let http = Arc::new(RecordingHttp::default());
        let stt = ReloadableProvider {
            paths: paths.clone(),
            http: http.clone(),
            secrets: Arc::new(AnyKey::default()),
            config: Arc::new(RwLock::new(Config::load(&paths.config_file()).unwrap())),
        };
        let clip = AudioClip {
            pcm: vec![0; 8000],
            sample_rate: 16000,
            channels: 1,
            truncated: false,
        };
        (stt, http, clip)
    }

    #[test]
    fn a_hotkey_during_first_save_keeps_audio_off_the_default_provider() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::resolve(Some(dir.path()));
        let path = paths.config_file();
        let (stt, http, clip) = first_run_stt(&paths);
        let writer = paths.lock_provider().unwrap();
        let (mut next, candidate) = provider_draft(
            &path,
            &stt.config.read().unwrap().provider,
            Some("https://chosen.test/v1"),
            Some(&std::process::id().to_string()),
        )
        .unwrap();
        providers::save_provider(
            &mut next,
            &path,
            http.clone(),
            stt.secrets.as_ref(),
            candidate.as_ref(),
            "test-model",
        )
        .unwrap();

        let during_save = stt.transcribe(&clip, None);
        *stt.config.write().unwrap() = next;
        drop(writer);
        assert_eq!(stt.transcribe(&clip, None).unwrap().text, "hello");
        assert_eq!(
            http.urls.lock().unwrap().as_slice(),
            [
                "https://chosen.test/v1/models",
                "https://chosen.test/v1/audio/transcriptions",
            ]
        );
        assert!(during_save.is_err());
    }

    #[test]
    fn a_hotkey_after_terminal_setup_keeps_audio_off_the_default_provider() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::resolve(Some(dir.path()));
        let path = paths.config_file();
        let (stt, http, clip) = first_run_stt(&paths);
        {
            let _writer = paths.lock_provider().unwrap();
            let mut next = Config::load(&path).unwrap();
            next.provider.base_url = "https://chosen.test/v1".into();
            next.provider.chat_model = "test-model".into();
            next.save(&path).unwrap();
        }
        {
            let _writer = paths.lock_provider().unwrap();
            let marker = SecretString::new(std::process::id().to_string());
            stt.secrets.set(providers::KEY_NAME, &marker).unwrap();
        }

        let before_reload = stt.transcribe(&clip, None);
        *stt.config.write().unwrap() = Config::load(&path).unwrap();
        assert_eq!(stt.transcribe(&clip, None).unwrap().text, "hello");
        assert_eq!(
            http.urls.lock().unwrap().as_slice(),
            ["https://chosen.test/v1/audio/transcriptions"]
        );
        assert!(before_reload.is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_save_preserves_the_previous_key_and_a_retry_preserves_a_damaged_file() {
        use openclicky_core::error::Error;
        use openclicky_platform::open_secrets;

        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        std::fs::create_dir(&config).unwrap();
        let store = open_secrets(dir.path());
        store.allow_file_store().unwrap();
        let id = std::process::id();
        let previous = SecretString::new(format!("previous-{id}"));
        let replacement = SecretString::new(format!("replacement-{id}"));
        store.set(providers::KEY_NAME, &previous).unwrap();
        let save = |secrets: &dyn Secrets| {
            providers::save_provider(
                &mut Config::default(),
                &config,
                Arc::new(RecordingHttp::default()),
                secrets,
                Some(&replacement),
                "test-model",
            )
        };
        assert!(matches!(save(store.as_ref()), Err(Error::Io(_))));
        assert!(config.with_extension("toml.tmp").is_file());
        drop(store);

        let reopened = open_secrets(dir.path());
        assert!(reopened.get(providers::KEY_NAME).unwrap() == Some(previous));
        std::fs::remove_dir(&config).unwrap();
        let file = dir.path().join("secrets.enc");
        let damaged = b"damaged file";
        std::fs::write(&file, damaged).unwrap();
        let retry = save(reopened.as_ref());
        assert!(
            std::fs::read(file).unwrap().as_slice() == damaged,
            "retry overwrote an unreadable file"
        );
        assert!(matches!(retry, Err(Error::Store(_))));
        assert!(!config.exists());
    }

    #[test]
    fn a_saved_setting_reaches_the_next_call_without_a_restart() {
        // The wrapper exists so a config change does not need a relaunch. If it ever
        // builds its provider once and keeps it, the second call still goes to the old
        // address and this test is the only thing that says so.
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::resolve(Some(dir.path()));
        let path = paths.config_file();
        let http = Arc::new(RecordingHttp::default());
        let mut first = usable();
        first.provider.base_url = "http://one.test".into();
        first.save(&path).unwrap();
        let config = Arc::new(RwLock::new(first));
        let secrets = Arc::new(AnyKey::default());
        let marker = SecretString::new(std::process::id().to_string());
        secrets.set(providers::KEY_NAME, &marker).unwrap();
        let chat = ReloadableProvider {
            paths: paths.clone(),
            http: http.clone(),
            secrets,
            config: config.clone(),
        };

        // A task runner built before onboarding still has the empty startup model.
        let req = openclicky_core::ports::ChatRequest::simple("", "s", "u");
        chat.complete(&req).unwrap();
        {
            let _writer = paths.lock_provider().unwrap();
            assert!(chat.complete(&req).is_err());
            let mut next = config.read().unwrap().clone();
            next.provider.base_url = "http://two.test".into();
            next.provider.deep_model = "chosen-deep".into();
            next.save(&path).unwrap();
            *config.write().unwrap() = next;
        }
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
        assert_eq!(
            *http.models.lock().unwrap(),
            vec![
                serde_json::json!("gpt-4o-mini"),
                serde_json::json!("chosen-deep"),
            ]
        );
        let empty = Config::default();
        empty.save(&path).unwrap();
        *config.write().unwrap() = empty;
        assert!(matches!(
            chat.complete(&req),
            Err(openclicky_core::error::Error::NoModel)
        ));
        assert_eq!(http.urls.lock().unwrap().len(), 2);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("openclicky-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("config.toml")
    }

    fn cleanup(path: &std::path::Path) {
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
    fn repairing_the_config_clears_the_startup_warning_and_keeps_the_session_notice() {
        use openclicky_platform::session::{notice, Session};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "provider = [oops\n").unwrap();
        let (mut config, mut issues, mut previous) = startup_config_and_issues(&path);
        assert!(issues.iter().any(|line| line.contains("配置读不了")));

        let session = notice(Session::Wayland).unwrap();
        issues.push(session.to_string());
        usable().save(&path).unwrap();
        assert!(reload_from_disk(&path, &mut config).is_empty());
        refresh_issues(&mut issues, &mut previous, &path, &config);
        assert_eq!(issues, [session]);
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
    fn the_talk_trail_starts_before_the_microphone_opens() {
        use openclicky_core::geom::Point;

        let press = Rebinder::default().press().unwrap();
        let mut trail_at_start = None;
        press
            .start_talk(
                |sampling| {
                    let mut trail = sampling.trail.lock().unwrap();
                    trail.push(Point::new(10.0, 20.0));
                    trail.push(Point::new(30.0, 20.0));
                    trail.push(Point::new(30.0, 40.0));
                },
                || {
                    trail_at_start = Some(press.trail.lock().unwrap().clone());
                    Ok(())
                },
            )
            .unwrap();
        assert!(trail_at_start.unwrap().is_meaningful());
    }

    #[test]
    fn a_pending_rebind_accepts_release_of_the_original_key() {
        let original: Shortcut = "ctrl+alt+d".parse().unwrap();
        let mut binding = Rebinder {
            bound: Some(original),
            ..Default::default()
        };
        let press = binding.event(original, ShortcutState::Pressed).unwrap();
        assert!(binding.request("ctrl+alt+j".into()).is_none());
        let released = binding.event(original, ShortcutState::Released).unwrap();
        assert!(Arc::ptr_eq(&press, &released));
        let pending = binding.finish_press(&released);
        assert_eq!(pending.as_deref(), Some("ctrl+alt+j"));
    }

    #[test]
    fn a_repeat_cannot_replace_the_held_press() {
        let mut key = Rebinder::default();
        let press = key.press().unwrap();
        assert!(key.press().is_none());
        assert_eq!(key.request("ctrl+alt+n".into()), None);
        assert_eq!(key.release(), None);
        assert!(Arc::ptr_eq(&key.key_up().unwrap(), &press));
        assert!(!press.held.load(Ordering::SeqCst));
        assert!(key.key_up().is_none());
        assert_eq!(key.release().as_deref(), Some("ctrl+alt+n"));
    }

    #[test]
    fn a_press_cannot_start_between_a_rebind_decision_and_unregister() {
        let mut key = Rebinder::default();
        assert_eq!(key.request("next".into()).as_deref(), Some("next"));
        assert!(key.press().is_none());
    }

    #[test]
    fn the_next_press_cannot_restart_the_old_sampler() {
        let mut key = Rebinder::default();
        let first = key.press().unwrap();
        key.key_up().unwrap();
        let next = key.press().unwrap();

        assert!(!first.held.load(Ordering::SeqCst));
        assert!(next.held.load(Ordering::SeqCst));
        assert!(Arc::ptr_eq(&key.key_up().unwrap(), &next));
    }

    #[test]
    fn only_the_matching_release_can_finish_a_press() {
        let key: Shortcut = "ctrl+alt+d".parse().unwrap();
        let other: Shortcut = "ctrl+alt+j".parse().unwrap();
        let mut binding = Rebinder {
            bound: Some(key),
            ..Default::default()
        };

        let first = binding.event(key, ShortcutState::Pressed).unwrap();
        assert!(binding.event(other, ShortcutState::Released).is_none());
        assert!(first.held.load(Ordering::SeqCst));
        let released = binding.event(key, ShortcutState::Released).unwrap();
        assert!(Arc::ptr_eq(&released, &first));
        assert!(!first.held.load(Ordering::SeqCst));
        assert!(binding.event(key, ShortcutState::Released).is_none());
        assert!(binding.event(key, ShortcutState::Pressed).is_none());
        assert!(binding.finish_press(&released).is_none());

        let second = binding.event(key, ShortcutState::Pressed).unwrap();
        assert!(binding.request("ctrl+alt+j".into()).is_none());
        assert!(binding.finish_press(&first).is_none());
        assert!(second.held.load(Ordering::SeqCst));
        let released = binding.event(key, ShortcutState::Released).unwrap();
        assert!(Arc::ptr_eq(&released, &second));
        let pending = binding.finish_press(&released);
        assert_eq!(pending.as_deref(), Some("ctrl+alt+j"));
        assert!(binding.applied(Some(other)).is_none());
        assert!(binding.event(key, ShortcutState::Pressed).is_none());
        assert!(binding.event(other, ShortcutState::Pressed).is_some());
    }

    #[test]
    fn a_save_during_replacement_keeps_the_last_requested_key() {
        let old: Shortcut = "ctrl+alt+d".parse().unwrap();
        let new: Shortcut = "ctrl+alt+j".parse().unwrap();
        let mut binding = Rebinder {
            bound: Some(old),
            ..Default::default()
        };

        let requested = binding.request("ctrl+alt+j".into());
        assert_eq!(requested.as_deref(), Some("ctrl+alt+j"));
        assert!(binding.request("ctrl+alt+t".into()).is_none());
        assert!(binding.request("ctrl+alt+d".into()).is_none());
        let pending = binding.applied(Some(new));
        assert_eq!(pending.as_deref(), Some("ctrl+alt+d"));
        assert!(binding.applied(Some(old)).is_none());
        assert!(binding.event(old, ShortcutState::Pressed).is_some());
    }

    #[test]
    fn a_key_change_while_speaking_waits_for_the_turn_to_end() {
        // Unregistering a held key drops the handler that receives `Released`, so the
        // microphone never stops. The change waits instead, and the end of the turn
        // applies it -- the deferral is the whole point, so it is what gets tested.
        let mut rebinder = Rebinder::default();
        rebinder.press().unwrap();
        assert_eq!(
            rebinder.request("ctrl+alt+y".into()),
            None,
            "a busy engine must not be re-bound under the user's finger"
        );
        assert_eq!(rebinder.release(), None, "the key is still held");
        rebinder.key_up().unwrap();
        assert_eq!(
            rebinder.release(),
            Some("ctrl+alt+y".into()),
            "the pending change applies once the turn is over"
        );
        assert_eq!(rebinder.release(), None, "and only once");
    }

    #[test]
    fn a_later_save_replaces_the_earlier_pending_one() {
        let mut rebinder = Rebinder::default();
        rebinder.press().unwrap();
        assert!(rebinder.request("ctrl+alt+y".into()).is_none());
        assert!(rebinder.request("ctrl+alt+u".into()).is_none());
        rebinder.key_up().unwrap();
        assert_eq!(rebinder.release(), Some("ctrl+alt+u".into()));
    }

    #[test]
    fn a_save_that_ends_at_the_bound_key_drops_the_queued_one() {
        // A→B→A during one turn: B was queued, then the user went back to A, which is
        // already installed. Applying B would undo the user's last decision.
        let mut rebinder = Rebinder {
            bound: Some("ctrl+alt+d".parse().unwrap()),
            ..Default::default()
        };
        rebinder.press().unwrap();
        assert!(rebinder.request("ctrl+alt+y".into()).is_none());
        assert!(rebinder.request("ctrl+alt+d".into()).is_none());
        rebinder.key_up().unwrap();
        assert_eq!(rebinder.release(), None);
    }

    #[test]
    fn an_idle_engine_takes_the_change_immediately() {
        let mut rebinder = Rebinder::default();
        assert_eq!(
            rebinder.request("ctrl+alt+y".into()),
            Some("ctrl+alt+y".into())
        );
        assert_eq!(rebinder.release(), None, "nothing was deferred");
    }

    fn card_row(state: &str, checkpoint_json: String) -> TaskRow {
        TaskRow {
            id: "t1".into(),
            name: "name".into(),
            goal: "goal".into(),
            state: state.into(),
            checkpoint_json,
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
        }
    }

    #[test]
    fn a_task_whose_checkpoint_is_unreadable_says_so() {
        // `unwrap_or_default()` turned a corrupt checkpoint into an empty card, which reads
        // exactly like a task with nothing waiting.
        let row = card_row("running", "not json".into());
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
    fn only_a_waiting_card_offers_a_decision() {
        let checkpoint = Checkpoint {
            pending_call: Some(openclicky_core::agent::PendingCall {
                name: "fs_write".into(),
                args: serde_json::json!({"path": "notes.txt"}),
            }),
            ..Default::default()
        };
        let tools = Registry::default_set();
        let mut row = card_row(
            "waiting_approval",
            serde_json::to_string(&checkpoint).unwrap(),
        );
        assert_eq!(task_view(&row, &tools).pending.unwrap().kind, "approval");
        row.state = "canceled".into();
        assert!(task_view(&row, &tools).pending.is_none());
        row.state = "failed".into();
        row.error_code = Some("E_AUTH".into());
        let failure = serde_json::json!(task_view(&row, &tools));
        assert_eq!(failure["error_code"], "E_AUTH");
        assert!(failure["pending"].is_null());
    }

    #[test]
    fn saving_an_unchanged_fallback_does_not_repeat_the_notice() {
        let config = Config::default();
        let custom: Shortcut = "ctrl+alt+j".parse().unwrap();
        for (kind, spec, fallback) in [
            (
                ShortcutKind::Dictation,
                &config.shortcuts.dictation,
                DICTATION_FALLBACK,
            ),
            (ShortcutKind::Talk, &config.shortcuts.talk, TALK_FALLBACK),
        ] {
            let fallback: Shortcut = fallback.parse().unwrap();
            assert_eq!(
                kind.rebind_decision(Some(custom), spec),
                (Some(fallback), true)
            );
            assert_eq!(
                kind.rebind_decision(Some(fallback), "ctrl+alt+j"),
                (Some(custom), false)
            );
            assert_eq!(
                kind.rebind_decision(Some(fallback), spec),
                (None, false),
                "{spec} already uses the installed fallback"
            );
        }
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
    fn a_cli_provider_change_invalidates_the_open_settings_form() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        stale().save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        let mut changed = loaded.clone();
        changed.provider.base_url = "https://next.example/v1".into();
        changed.provider.chat_model = "next".into();
        changed.save(&path).unwrap();

        for key in [None, Some("fixture")] {
            let draft = provider_draft(
                &path,
                &loaded.provider,
                Some(&loaded.provider.base_url),
                key,
            );
            assert!(draft.is_err(), "accepted a stale destination");
        }
        let current = Config::load(&path).unwrap();
        assert_eq!(current, changed);
        assert!(provider_draft(&path, &current.provider, None, None).is_ok());
    }

    #[test]
    fn a_provider_edit_preserves_unrelated_config_changes_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let loaded = Config::load(&path).unwrap();
        let mut edited = loaded.clone();
        edited.voice.speech_speed = 1.25;
        edited.save(&path).unwrap();

        let (draft, _) = provider_draft(
            &path,
            &loaded.provider,
            Some("https://next.example/v1"),
            Some("fixture"),
        )
        .unwrap();
        assert_eq!(draft.voice, edited.voice);
        assert_eq!(draft.provider.base_url, "https://next.example/v1");
    }

    #[test]
    fn a_missing_config_allows_setup_but_a_broken_one_blocks_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let loaded = Config::default();
        assert!(provider_draft(&path, &loaded.provider, None, None).is_ok());
        std::fs::write(&path, "[provider").unwrap();
        let error = Config::load(&path).unwrap_err().user_message();
        assert_eq!(
            provider_draft(&path, &loaded.provider, None, None).err(),
            Some(error)
        );
    }

    #[test]
    fn only_a_blank_setup_address_selects_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let loaded = Config::default().provider;
        let draft = |url| provider_draft(&path, &loaded, Some(url), Some("fixture"));

        for address in ["/", " /// "] {
            if let Ok((config, _)) = draft(address) {
                panic!(
                    "unexpected destination for {address:?}: {}",
                    config.provider.base_url
                );
            }
        }
        let (blank, _) = draft("   ").unwrap();
        assert_eq!(blank.provider.base_url, loaded.kind.default_base_url());
        let (custom, _) = draft(" https://gateway.example/v1/// ").unwrap();
        assert_eq!(custom.provider.base_url, "https://gateway.example/v1");
    }

    #[test]
    fn changing_the_destination_requires_an_explicit_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let loaded = stale();
        loaded.save(&path).unwrap();
        let here = "http://127.0.0.1:8787/v1/";
        let there = "https://gateway.example/v1";
        let prompt =
            openclicky_core::ui::label("key_for_address", openclicky_core::error::Lang::from_env());
        for target in [there, ""] {
            let result = provider_draft(&path, &loaded.provider, Some(target), Some("  "));
            assert_eq!(result.err().as_deref(), Some(prompt));
        }
        let (_, key) = provider_draft(&path, &loaded.provider, Some(here), None).unwrap();
        assert!(key.is_none());
        let (cfg, key) =
            provider_draft(&path, &loaded.provider, Some(there), Some(" fixture ")).unwrap();
        assert_eq!(cfg.provider.base_url, there);
        assert_eq!(key.unwrap().expose(), "fixture");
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

    #[test]
    fn the_card_shows_the_stored_preferences_and_project_facts() {
        let dir = tempfile::tempdir().unwrap();
        let memory = openclicky_core::memory::Memory::load(&dir.path().join("memory")).unwrap();
        memory.add_preference("说话短一点").unwrap();
        memory.add_project_fact("播客第三期在剪").unwrap();

        let view = memory_view(&memory);
        assert_eq!(view["preferences"], memory.profile_text().trim());
        assert_eq!(view["projects"], memory.projects_text().trim());
        assert_eq!(
            view["preferences"].as_str().unwrap().trim(),
            "说话短一点",
            "the card must show the saved preference"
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
    }

    #[test]
    fn a_nonempty_transcript_is_trimmed() {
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
    fn a_second_wipe_reports_the_wipe_and_a_busy_provider_releases_the_flag() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::resolve(Some(dir.path()));
        let wiping = Arc::new(AtomicBool::new(false));
        let (_write, guard) = begin_wipe(&paths, &wiping).unwrap();
        assert_eq!(
            begin_wipe(&paths, &wiping).err().as_deref(),
            Some("a wipe is already running")
        );
        drop(guard);
        assert!(begin_wipe(&paths, &wiping).is_err());
        assert!(!wiping.load(Ordering::SeqCst));
    }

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
