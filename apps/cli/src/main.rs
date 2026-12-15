//! `openclicky` — headless entry point and diagnostics. No business rules here.

use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Context};
use clap::{Parser, Subcommand};

use openclicky_core::agent::runner::{
    from_row, AgentDeps, CancelToken, TaskInput, WaitingResponse,
};
use openclicky_core::agent::{TaskRunner, TaskState};
use openclicky_core::config::Config;
use openclicky_core::deps::Deps;
use openclicky_core::dictation::DictationEngine;
use openclicky_core::memory::Memory;
use openclicky_core::ports::*;
use openclicky_core::providers;
use openclicky_core::security;
use openclicky_core::store::Store;
use openclicky_core::tools::Registry;
use openclicky_core::usage::UsageMeter;
use openclicky_core::voice::VoiceEngine;
use openclicky_core::AppEvent;

use openclicky_platform::audio::CpalAudio;
use openclicky_platform::capture::XcapScreen;
use openclicky_platform::commands::SystemCommands;
use openclicky_platform::http::UreqTransport;
use openclicky_platform::input::PlatformInjector;
use openclicky_platform::paths::Paths;
use openclicky_platform::permissions;
use openclicky_platform::secrets::{PlatformSecrets, SecretArm};
use openclicky_platform::singleton::Singleton;
use openclicky_platform::speech::SystemSpeech;

mod desktop_libs;

/// A smoke report has to name the build it ran against. The commit and the
/// build stamp come from `build.rs`, which reads git and falls back to
/// "unknown" in a source tarball.
const LONG_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (commit ",
    env!("OPENCLICKY_COMMIT"),
    ", built at unix ",
    env!("OPENCLICKY_BUILT_AT"),
    ")"
);

#[derive(Parser)]
#[command(
    name = "openclicky",
    version,
    long_version = LONG_VERSION,
    about = "an ai buddy that lives on your computer"
)]
struct Cli {
    /// Root to keep `config/` and `data/` under, instead of the platform default.
    ///
    /// Not the data directory itself: `--data-dir /tmp/x` reads `/tmp/x/config/config.toml`
    /// and writes `/tmp/x/data/`. Pointing it at `~/Library/Application Support/openclicky`
    /// therefore finds nothing, because that directory already holds `config.toml` at the
    /// top. Useful for an isolated run; not a way to inspect the real installation.
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum ModelAction {
    /// Fetch the list and mark the one in use.
    List,
    /// Write this model into config.toml as the chat model.
    Use {
        name: String,
        /// Set the provider address before storing your first key. To change
        /// providers with a saved key, enter the address and key together in the desktop app's Settings.
        #[arg(long)]
        base_url: Option<String>,
    },
}

#[derive(Subcommand)]
enum RoutineAction {
    /// Store a routine. The desktop shell runs it while its window is open.
    Add {
        /// When it runs. Accepted: "every N minutes", "every N hours",
        /// "daily at HH:MM", "every mon,fri at HH:MM".
        spec: String,
        /// What it asks the agent to do when it fires.
        goal: String,
        /// Name shown in `routine list`. Defaults to the goal's first words.
        #[arg(long)]
        name: Option<String>,
    },
    List,
    Remove {
        id: String,
    },
    /// Bring back a routine that paused after three failures, and make it due now.
    Resume {
        id: String,
    },
    /// Stop firing without deleting the row.
    Pause {
        id: String,
    },
}

#[derive(Subcommand)]
enum Command {
    Doctor {
        #[arg(long)]
        online: bool,
    },
    Ask {
        #[arg(long)]
        text: String,
    },
    Voice {
        #[arg(long, default_value_t = 5)]
        seconds: u64,
    },
    Task {
        goal: String,
        #[arg(long, default_value_t = false)]
        dry_run: bool,
    },
    /// Approve a pending call. For routines, the next desktop or daemon tick continues it.
    Approve {
        id: String,
        /// Step shown by `openclicky tasks` for this pending call.
        #[arg(long)]
        step: i64,
    },
    /// Say Not now: the task pauses instead of asking again for 30 minutes.
    Deny {
        id: String,
        /// Step shown by `openclicky tasks` for this pending call.
        #[arg(long)]
        step: i64,
    },
    /// Record an answer. For routines, the next desktop or daemon tick continues the task.
    Answer {
        id: String,
        text: String,
        /// Step shown by `openclicky tasks` for this question.
        #[arg(long)]
        step: i64,
    },
    /// List tasks newest first. Waiting tasks include the --step needed to reply.
    Tasks {
        /// Only the ones in this state, e.g. waiting_approval.
        #[arg(long)]
        state: Option<String>,
        /// Show the pending question or tool call and the step needed to reply.
        #[arg(long, value_name = "TASK_ID", conflicts_with = "state")]
        review: Option<String>,
    },
    Selftest {
        #[arg(long)]
        out: Option<PathBuf>,
    },
    Dictate {
        #[arg(long, default_value_t = 5)]
        seconds: u64,
    },
    SetKey {
        #[arg(long, default_value = "provider/default")]
        name: String,
        /// Store the key in this data directory's encrypted file instead of the
        /// system keychain. Needed where the keychain refuses the write, which
        /// otherwise leaves the key alive only until the process exits.
        #[arg(long)]
        remember_file: bool,
        /// Skip the live check. A key that cannot be verified is a key that will
        /// fail later, so this exists for offline setup and nothing else.
        #[arg(long)]
        no_check: bool,
    },
    Usage,
    /// Show what OpenClicky remembers about you.
    Memory,
    /// Remember a preference, verbatim.
    Remember {
        text: String,
    },
    /// Forget every remembered line containing this text.
    Forget {
        needle: String,
    },
    /// What the provider offers, and which one this machine is set to use.
    Model {
        #[command(subcommand)]
        action: Option<ModelAction>,
    },
    /// Run the scheduler: fires the routines that are due, once a minute.
    Daemon {
        #[arg(long, default_value_t = 60)]
        interval_secs: u64,
        /// Run one pass and exit. What a test or a timer-driven setup wants.
        #[arg(long)]
        once: bool,
    },
    /// Scheduled tasks: what "every Monday at 9" is stored as.
    Routine {
        #[command(subcommand)]
        action: RoutineAction,
    },
    /// Permanently delete all local OpenClicky data (8 ordered steps).
    Delete {
        #[arg(long)]
        yes: bool,
    },
    /// Start the desktop shell.
    App {
        /// Keep the shell in the foreground so its output stays visible.
        #[arg(long)]
        wait: bool,
    },
}

struct PrintOverlay;

impl PointerOverlay for PrintOverlay {
    fn show(&self, plan: &openclicky_core::geom::PointerPlan) -> openclicky_core::Result<()> {
        for item in &plan.items {
            if let Some(t) = item.target {
                println!(
                    "point screen{} at ({:.0}, {:.0}) {}",
                    item.screen,
                    t.x,
                    t.y,
                    item.label.clone().unwrap_or_default()
                );
            }
            for s in &item.strokes {
                println!("draw {:?} with {} points", s.kind, s.points.len());
            }
        }
        Ok(())
    }
    fn clear_after(&self, ms: u64) -> openclicky_core::Result<()> {
        println!("pointer clears in {ms}ms");
        Ok(())
    }
    fn clear(&self) -> openclicky_core::Result<()> {
        Ok(())
    }
}

struct App {
    paths: Paths,
    config: Config,
    secrets: Arc<PlatformSecrets>,
    store: Arc<Store>,
    http: Arc<dyn HttpTransport>,
}

fn load(paths: Paths) -> anyhow::Result<App> {
    let config = Config::load(&paths.config_file())?;
    let secrets = Arc::new(PlatformSecrets::new(&paths.data_dir));
    let store = Arc::new(Store::open(&paths.db_file())?);
    let http: Arc<dyn HttpTransport> = Arc::new(UreqTransport::new());
    Ok(App {
        paths,
        config,
        secrets,
        store,
        http,
    })
}

// Deps also serves the audio paths, but a typed question has no audio to transcribe.
struct TypedOnly;

impl Transcriber for TypedOnly {
    fn transcribe(
        &self,
        _clip: &AudioClip,
        _prompt: Option<&str>,
    ) -> openclicky_core::Result<Transcript> {
        Err(openclicky_core::Error::State(
            "typed questions have no audio".into(),
        ))
    }
}

fn command_transcriber(
    command: &Command,
    build: impl FnOnce() -> anyhow::Result<Arc<dyn Transcriber>>,
) -> anyhow::Result<Arc<dyn Transcriber>> {
    if matches!(command, Command::Ask { .. }) {
        Ok(Arc::new(TypedOnly))
    } else {
        build()
    }
}

const API_KEY_HINT: &str =
    "Check the provider address, then add your API key in the desktop app's Settings or run `openclicky set-key`.";

impl App {
    fn read_provider(&self) -> anyhow::Result<Singleton> {
        self.paths
            .read_provider(&self.config.provider)
            .map_err(|e| anyhow!(e.user_message()))
    }

    fn provider(&self) -> anyhow::Result<Arc<dyn ChatProvider>> {
        let _read = self.read_provider()?;
        self.provider_locked()
    }

    fn provider_locked(&self) -> anyhow::Result<Arc<dyn ChatProvider>> {
        Ok(providers::build(
            &self.config,
            self.http.clone(),
            self.secrets.clone(),
        )?)
    }

    fn stt_locked(&self) -> anyhow::Result<Arc<dyn Transcriber>> {
        // One door, shared with the shell. `user_message` rather than `?`: the
        // error's Display is the log line ("bad request"), and what a person needs is
        // the sentence naming `stt_base_url`.
        providers::transcriber(&self.config, self.secrets.as_ref(), self.http.clone()).map_err(
            |e| match e {
                openclicky_core::Error::NoApiKey => anyhow!(e).context(API_KEY_HINT),
                other => anyhow!("{}", other.user_message()),
            },
        )
    }

    fn deps(
        &self,
        command: &Command,
    ) -> anyhow::Result<(Arc<Deps>, Arc<VoiceEngine>, Arc<Memory>)> {
        let memory = Arc::new(Memory::load(&self.paths.memory_dir())?);
        let read = self.read_provider()?;
        let stt = command_transcriber(command, || self.stt_locked())?;
        let chat = self.provider_locked().map_err(|e| match e.downcast_ref() {
            Some(openclicky_core::Error::NoApiKey) => e.context(API_KEY_HINT),
            _ => e,
        })?;
        drop(read);
        let events = Arc::new(|e: AppEvent| match e {
            AppEvent::Notice { code, message } => eprintln!("[{code}] {message}"),
            AppEvent::TaskUpdated { state, message, .. } => eprintln!("[{state:?}] {message}"),
            _ => {}
        });
        let deps = Deps::new(
            Arc::new(openclicky_core::clock::SystemClock),
            Arc::new(XcapScreen::new()),
            Arc::new(CpalAudio::new()),
            stt,
            chat,
            Arc::new(SystemSpeech),
            Arc::new(PrintOverlay),
            Arc::new(PlatformInjector::new()),
            Arc::new(permissions::SystemProbe),
            self.store.clone(),
            memory.clone(),
            Arc::new(std::sync::RwLock::new(self.config.clone())),
            events,
        );
        let engine = Arc::new(VoiceEngine::new(deps.clone()));
        Ok((deps, engine, memory))
    }
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let paths = Paths::resolve(cli.data_dir.as_deref());
    paths.ensure().context("creating data directory")?;
    let _write = match &cli.command {
        Command::SetKey { .. }
        | Command::Model {
            action: Some(ModelAction::Use { .. }),
        }
        | Command::Delete { yes: true } => Some(
            paths
                .lock_provider()
                .map_err(|e| anyhow!(e.user_message()))?,
        ),
        _ => None,
    };
    let app = load(paths)?;
    match cli.command {
        Command::Doctor { online } => doctor(&app, online),
        Command::Ask { ref text } => {
            let (_deps, engine, _mem) = app.deps(&cli.command)?;
            let outcome = engine.ask_typed(text)?;
            println!("{}", outcome.answer_text);
            println!(
                "---\nmodel: {}   units: {:.1}",
                outcome.model, outcome.charged_units
            );
            Ok(())
        }
        Command::Voice { seconds } => {
            let (_deps, engine, _mem) = app.deps(&cli.command)?;
            println!("recording {seconds}s ...");
            engine.on_hotkey_down()?;
            std::thread::sleep(std::time::Duration::from_secs(seconds));
            let outcome = engine.on_hotkey_up_with_trail(None, true)?;
            println!("you: {}", outcome.transcript);
            println!("{}", outcome.answer_text);
            Ok(())
        }
        Command::Task { goal, dry_run } => task(&app, &goal, dry_run),
        Command::Approve { id, step } => verdict(&app, &id, step, true),
        Command::Deny { id, step } => verdict(&app, &id, step, false),
        Command::Tasks { state, review } => {
            if let Some(id) = review {
                return review_task(&app, &id);
            }
            let rows = app.store.list_tasks(state.as_deref())?;
            if rows.is_empty() {
                println!("no tasks");
                return Ok(());
            }
            for t in rows {
                let goal = security::render_review_text(&t.goal);
                let goal: String = goal.chars().take(60).collect();
                let step = reply_step(&t.state, t.steps_done);
                let id = t.id.escape_debug();
                let state = t.state.escape_debug();
                println!("{id}\t{state}\t{goal}{step}");
            }
            Ok(())
        }
        Command::Answer { id, text, step } => {
            let runner = runner_for(&app, app.paths.workspace_dir(), Arc::new(NoChat))?;
            runner.reply_for_dispatch(&id, step, WaitingResponse::Answer(&text))?;
            println!("answered: {id}");
            Ok(())
        }
        Command::Memory => {
            let memory = Memory::load(&app.paths.memory_dir())?;
            let profile = memory.profile_text();
            let projects = memory.projects_text();
            println!("preferences:");
            println!(
                "{}",
                if profile.trim().is_empty() {
                    "  (nothing yet)"
                } else {
                    profile.trim()
                }
            );
            println!("ongoing:");
            println!(
                "{}",
                if projects.trim().is_empty() {
                    "  (nothing yet)"
                } else {
                    projects.trim()
                }
            );
            if memory.profile_over_budget() {
                println!("note: preferences are over budget and will be compacted");
            }
            Ok(())
        }
        Command::Remember { text } => {
            if text.trim().is_empty() {
                return Err(anyhow!("nothing to remember"));
            }
            let memory = Memory::load(&app.paths.memory_dir())?;
            memory.add_preference(text.trim())?;
            println!("remembered: {}", text.trim());
            Ok(())
        }
        Command::Forget { needle } => {
            let memory = Memory::load(&app.paths.memory_dir())?;
            let removed = memory.forget(&needle)?;
            println!("forgot {removed} line(s)");
            Ok(())
        }
        Command::Dictate { seconds } => {
            let (deps, _engine, _mem) = app.deps(&cli.command)?;
            let dict = DictationEngine::new(deps);
            dict.start()?;
            std::thread::sleep(std::time::Duration::from_secs(seconds));
            let out = dict.finish()?;
            println!("{}", out.final_text);
            Ok(())
        }
        Command::Selftest { out } => selftest(&app, out),
        Command::SetKey {
            name,
            remember_file,
            no_check,
        } => {
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            let key = buf.trim();
            if key.is_empty() {
                return Err(anyhow!("empty key on stdin"));
            }
            if remember_file {
                app.secrets.allow_file_store()?;
            }
            let target = providers::describe_target(&app.config);
            if !no_check {
                let wanted = app.config.provider.chat_model.clone();
                match providers::check_save(
                    &app.config,
                    app.http.clone(),
                    Some(&key.into()),
                    &wanted,
                ) {
                    Ok(_) if wanted.trim().is_empty() => {
                        println!("key accepted by {target} (还没有配置模型)")
                    }
                    Ok(_) => println!("key accepted by {target}"),
                    Err(e) => {
                        return Err(anyhow!("{} ({}) — {}", e.user_message(), e.code(), target))
                    }
                }
            }
            app.secrets.set(&name, &key.into())?;
            if !app.secrets.is_durable() {
                // The reason, not just the outcome: "refused" was the same
                // sentence for a locked keychain, a refused ACL, and a missing
                // backend, and none of them are fixed the same way.
                let why = app
                    .secrets
                    .degraded_reason()
                    .unwrap_or_else(|| "no reason reported".to_string());
                return Err(anyhow!(
                    "the key was not stored ({why}). It would vanish when this process exits. Re-run with --remember-file to keep it in an encrypted file in the data directory."
                ));
            }
            println!("saved {name}");
            Ok(())
        }
        Command::App { wait } => open_app(wait),
        Command::Model { action } => {
            match action.unwrap_or(ModelAction::List) {
                ModelAction::List => {
                    let shown = |v: &str| {
                        if v.trim().is_empty() {
                            "(not set)".to_string()
                        } else {
                            v.to_string()
                        }
                    };
                    println!("chat model: {}", shown(&app.config.provider.chat_model));
                    println!("fast model: {}", shown(&app.config.provider.fast_model));
                    println!("deep model: {}", shown(&app.config.provider.deep_model));
                    match app.provider() {
                        Ok(p) => match p.list_models() {
                            Ok(models) => {
                                println!("available ({}):", models.len());
                                for name in models {
                                    let mark = if name == app.config.provider.chat_model {
                                        "  <- in use"
                                    } else {
                                        ""
                                    };
                                    println!("  {name}{mark}");
                                }
                            }
                            Err(e) => println!(
                                "could not list models: {} ({})",
                                e.user_message(),
                                e.code()
                            ),
                        },
                        Err(e) => println!("could not reach the provider: {e}"),
                    }
                }
                ModelAction::Use { name, base_url } => {
                    let config = model_candidate(&app.config, &name, base_url, || {
                        let provider = app.provider_locked();
                        // A failed keychain or file read can also yield NoApiKey.
                        if provider.is_err() {
                            if let Some(why) = app.secrets.file_problem() {
                                return Err(anyhow!("Cannot read saved credentials ({why})."));
                            }
                            if app.secrets.degraded_reason().is_some() {
                                return Err(anyhow!("The system keychain could not be read"));
                            }
                        }
                        provider
                    })?;
                    config.save(&app.paths.config_file())?;
                    println!("chat model: {}", config.provider.chat_model);
                }
            }
            Ok(())
        }
        Command::Daemon {
            interval_secs,
            once,
        } => {
            daemon(&app, interval_secs, once)?;
            Ok(())
        }
        Command::Routine { action } => {
            let store = openclicky_core::store::Store::open(&app.paths.db_file())?;
            match action {
                RoutineAction::Add { spec, goal, name } => {
                    // `user_message`, not `?`: BadRequest's Display is "bad request", and
                    // the reason this file gives a person is the sentence about the goal.
                    let row = openclicky_core::routines::draft(
                        &spec,
                        &goal,
                        name.as_deref(),
                        chrono::Local::now(),
                    )
                    .map_err(|e| anyhow::anyhow!("{}", e.user_message()))?;
                    store.upsert_routine(&row)?;
                    println!("routine {} ({})", row.id, row.name);
                    println!("  schedule: {spec}");
                    println!(
                        "  next run: {}",
                        row.next_run_at.map(|t| t.to_string()).unwrap_or_default()
                    );
                    // The scheduler lives in the desktop shell today; saying so is the
                    // difference between "stored and waiting" and "it will happen".
                    println!(
                        "  runs while the desktop shell is open; without it, nothing fires yet"
                    );
                }
                RoutineAction::List => {
                    let rows = store.routines()?;
                    if rows.is_empty() {
                        println!("no routines");
                        return Ok(());
                    }
                    for r in rows {
                        println!(
                            "{}\t{}\t{}\tenabled={}\truns={}\tfailures={}",
                            r.id, r.name, r.schedule, r.enabled, r.run_count, r.failures
                        );
                        // The first question about a schedule is when it goes next,
                        // and the answer was in the row without being printed.
                        match r.next_run_at {
                            Some(t) => println!(
                                "\tnext: {}",
                                t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M")
                            ),
                            None => println!("\tnext: never scheduled"),
                        }
                        // A routine that stopped has one reason and it is already
                        // stored; a person reading the list is the one who needs it.
                        if let Some(last) = &r.last_result {
                            println!("\tlast: {last}");
                        }
                        if r.failures >= 3 {
                            println!("\tpaused: three failures in a row, so it will not run again until resumed");
                        }
                    }
                }
                RoutineAction::Resume { id } => {
                    let routine = openclicky_core::routines::resume(&store, &id)?;
                    println!("resumed {} ({})", routine.id, routine.name);
                    println!("  failures cleared, due on the next tick");
                }
                RoutineAction::Pause { id } => {
                    if store.set_routine_enabled(&id, false)? {
                        println!("paused {id}");
                    } else {
                        println!("no routine with id {id}");
                        return Err(anyhow::anyhow!("no routine with id {id}"));
                    }
                }
                RoutineAction::Remove { id } => {
                    if store.delete_routine(&id)? {
                        println!("removed {id}");
                    } else {
                        println!("no routine with id {id}");
                        return Err(anyhow::anyhow!("no routine with id {id}"));
                    }
                }
            }
            Ok(())
        }
        Command::Delete { yes } => {
            if !yes {
                println!("this removes all local data; re-run with --yes");
                return Ok(());
            }
            let paths = openclicky_core::deletion::DeletionPaths {
                memory_dir: app.paths.memory_dir(),
                workspace_dir: app.paths.workspace_dir(),
                log_dir: app.paths.data_dir.join("logs"),
                db_file: app.paths.db_file(),
                marker_file: app.paths.data_dir.join("delete-in-progress.json"),
            };
            let report =
                openclicky_core::deletion::execute(&paths, &app.store, app.secrets.as_ref());
            for step in &report.steps {
                println!(
                    "{} {} {}",
                    if step.ok { "ok  " } else { "FAIL" },
                    step.step,
                    step.detail
                );
            }
            for path in &report.remaining {
                println!("remains: {path}");
            }
            for scope in &report.out_of_scope {
                println!("out of scope: {scope}");
            }
            if !report.all_ok() {
                return Err(anyhow!("some steps failed: {:?}", report.failures()));
            }
            Ok(())
        }
        Command::Usage => {
            let meter = UsageMeter::new(
                app.store.clone(),
                Arc::new(openclicky_core::clock::SystemClock),
                app.config.budget.weights.clone(),
                app.config.budget.daily_units,
                app.config.budget.monthly_units,
            );
            let now = chrono::Utc::now();
            let s = meter.state(now)?;
            println!(
                "today {:.1}/{:.1} ({:.0}%)  month {:.1}/{:.1}",
                s.daily_used, s.daily_limit, s.percent, s.monthly_used, s.monthly_limit
            );
            let (from, to) = openclicky_core::usage::day_bounds(now);
            let rows = app.store.usage_between(from, to)?;
            match openclicky_core::usage::token_report(&rows) {
                Some((input, output)) => println!("tokens today: {input} in, {output} out"),
                None => println!("tokens today: not reported"),
            }
            Ok(())
        }
    }
}

/// The chain in the order it is asked. Naming one arm was wrong whenever the other
/// answered: a keychain-first install with a file on disk read as "encrypted file"
/// while the keychain held the key.
fn store_line(arms: &[SecretArm]) -> String {
    arms.iter()
        .map(|arm| match arm {
            SecretArm::Keychain => "system keychain",
            SecretArm::File => "encrypted file",
        })
        .collect::<Vec<_>>()
        .join(", then ")
}

fn doctor(app: &App, online: bool) -> anyhow::Result<()> {
    println!(
        "openclicky {} ({}) commit {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        env!("OPENCLICKY_COMMIT")
    );
    match desktop_libs::probe() {
        desktop_libs::Loaded::OnlyLinux => {
            println!("desktop libs: skipped, this check reads the Linux loader's cache")
        }
        desktop_libs::Loaded::Unknown => {
            println!("desktop libs: unknown, ldconfig did not run, so this cannot be checked")
        }
        desktop_libs::Loaded::All => {
            println!("desktop libs: ok, the window has every library it needs")
        }
        desktop_libs::Loaded::Missing(libs) => {
            println!(
                "desktop libs: {} of {} the desktop window needs are missing, so `openclicky app` cannot open one",
                libs.len(),
                desktop_libs::DESKTOP_LIBS.len()
            );
            for (soname, package) in libs {
                println!("  {soname} is not installed: sudo apt-get install {package}");
            }
        }
    }
    println!("{}", openclicky_platform::tts::report());
    println!("config: {}", app.paths.config_file().display());
    println!("data:   {}", app.paths.data_dir.display());
    let issues = app.config.issues();
    if issues.is_empty() {
        println!("config: ok");
    } else {
        for i in &issues {
            println!("config: {}", i.text());
        }
    }
    // The same four lines the app's self-check renders, from the same rule
    // (#56). `--online` is what decides whether the model line is measured at all:
    // asking a provider when the person did not ask for the network turned a
    // diagnostic into a timeout.
    let permissions = openclicky_platform::permissions::probe();
    let read = online.then(|| app.read_provider()).transpose()?;
    let key = app.secrets.get(providers::KEY_NAME)?;
    let provider = online.then(|| match &key {
        Some(key) => {
            providers::build_with_key(&app.config, app.http.clone(), key).map_err(Into::into)
        }
        None => app.provider_locked(),
    });
    drop(read);
    let listing = match (&key, online) {
        (Some(secret), true) if !app.config.provider.chat_model.trim().is_empty() => {
            match providers::check_save(
                &app.config,
                app.http.clone(),
                Some(secret),
                &app.config.provider.chat_model,
            ) {
                Ok(_) => openclicky_core::health::Listing::Accepted,
                Err(e) => openclicky_core::health::Listing::Refused(e.user_message()),
            }
        }
        _ => openclicky_core::health::Listing::NotChecked,
    };
    let report = openclicky_core::health::report(&openclicky_core::health::Probe {
        screen_recording: permissions.screen_recording,
        accessibility: permissions.accessibility,
        mic: match permissions.microphone {
            openclicky_platform::permissions::MicrophoneAccess::Granted => {
                openclicky_core::health::MicState::Granted
            }
            openclicky_platform::permissions::MicrophoneAccess::NotDetermined => {
                openclicky_core::health::MicState::NotAsked
            }
            openclicky_platform::permissions::MicrophoneAccess::Denied => {
                openclicky_core::health::MicState::Denied
            }
        },
        has_key: key.is_some(),
        model: app.config.provider.chat_model.clone(),
        listing,
    });
    for line in &report {
        println!(
            "health: {} {}",
            match line.verdict {
                openclicky_core::health::Verdict::Ok => "ok  ",
                openclicky_core::health::Verdict::NotChecked => "skip",
                openclicky_core::health::Verdict::Fail => "FAIL",
            },
            line.text()
        );
    }
    println!(
        "api key: {}",
        if key.is_some() { "present" } else { "missing" }
    );
    let arms = app.secrets.arms();
    if arms.is_empty() {
        match app.secrets.degraded_reason() {
            Some(why) => println!("key store: memory only — {why}"),
            None => println!("key store: memory only — nothing this build can ask"),
        }
        println!("           the key is gone when the process exits, so set it again next launch");
        println!("           to keep it on disk: openclicky set-key --remember-file");
    } else {
        println!("key store: {}", store_line(&arms));
        if arms.contains(&SecretArm::File) {
            // The mode is claimed only where it is set. write_private restates 0600 on
            // unix and writes the file plainly on Windows, so a Windows run that said
            // 0600 would be reporting a permission nothing ever applied.
            let mode = if cfg!(unix) { " (0600)" } else { "" };
            println!(
                "           the encrypted file{mode} — the file key comes from a salt stored beside it"
            );
            println!("           this keeps the key off the command line, not off the disk");
        }
    }
    // A lookup can fail before the file arm is enabled. Other entries may still work.
    if let Some(why) = app.secrets.file_problem() {
        println!("           credential file problem ({why})");
        println!("           back up the file before repairing it, then restart the app");
    }
    let perms = permissions::probe();
    println!(
        "screen recording: {}",
        if perms.screen_recording {
            "ok"
        } else {
            "missing"
        }
    );
    println!(
        "accessibility:    {}",
        if perms.accessibility { "ok" } else { "missing" }
    );
    println!("microphone:       {}", perms.microphone.as_str());
    for hint in permissions::missing_guidance(perms) {
        println!("  -> {hint}");
    }
    match XcapScreen::new().displays() {
        Ok(ds) => {
            println!("displays: {}", ds.len());
            for d in &ds {
                println!(
                    "  screen{} {}x{} @ {:.2} origin ({:.0},{:.0}){}",
                    d.index,
                    d.width_px(),
                    d.height_px(),
                    d.scale,
                    d.origin_x,
                    d.origin_y,
                    if d.is_primary { " primary" } else { "" }
                );
            }
            // The one line a person on two screens can send back. The containment
            // test is only as good as the agreement between where the platform says
            // the displays are and where it says the cursor is, and those come from
            // two different libraries.
            if let Some((x, y)) = openclicky_platform::capture::cursor_position() {
                let hit = screen_hit(&ds, x, y);
                println!(
                    "cursor: ({x:.0},{y:.0}) -> {}",
                    match hit {
                        Some(i) => format!("screen{i}"),
                        None => "no screen contains it".to_string(),
                    }
                );
            } else {
                println!("cursor: unreadable, so the primary screen is the fallback");
            }
        }
        Err(e) => println!("displays: {}", e.user_message()),
    }
    if let Some(provider) = provider {
        match &provider {
            Ok(p) => match p.list_models() {
                Ok(models) => {
                    println!("models: {} available", models.len());
                    for m in models.iter().take(8) {
                        println!("  {m}");
                    }
                    let configured = &app.config.provider.chat_model;
                    if !models.iter().any(|m| same_model(m, configured)) {
                        println!(
                            "warning: configured model {} not in the list",
                            app.config.provider.chat_model
                        );
                    }
                }
                Err(e) => println!("models: {} ({})", e.user_message(), e.code()),
            },
            Err(e) => println!("provider: {e}"),
        }
        // Outside the listing: an endpoint that answers chat but not /models is
        // exactly the kind that quietly drops image parts, and it must still be asked.
        if let Ok(p) = provider {
            println!(
                "vision: {}",
                vision_probe(p.as_ref(), &app.config.provider.chat_model)
            );
        }
    }
    Ok(())
}

/// The colour the probe image is filled with, and the words that count as naming it.
/// Not a proof — a model that ignores the image and guesses "blue" would pass — but
/// an answer that does not land near it is the signal worth acting on, and a bare
/// "did it reply at all" check has no signal in it.
const PROBE_COLOUR_WORDS: &[&str] = &["blue", "藍", "蓝", "青"];

/// Whether the name a person typed means the model the provider listed.
///
/// Gemini's compatible endpoint lists `models/gemini-3.5-flash-lite` and refuses
/// `gemini-3.5-flash-lite` by name in a doc, then 404s when it is called. Comparing
/// the tails makes a listed model usable under either spelling, which is what a
/// person copying the name from a page has.
fn same_model(listed: &str, typed: &str) -> bool {
    // One rule, in core, so the health check and the save path cannot disagree.
    openclicky_core::providers::same_model(listed, typed)
}

/// Which listed display contains a point, by the same rule the capture path uses.
fn screen_hit(ds: &[openclicky_core::ports::DisplayInfo], x: f64, y: f64) -> Option<usize> {
    ds.iter()
        .find(|d| {
            x >= d.origin_x
                && x < d.origin_x + d.width
                && y >= d.origin_y
                && y < d.origin_y + d.height
        })
        .map(|d| d.index)
}

/// Test image input with a generated colour patch. No display pixels enter the request.
fn vision_request(model: &str) -> openclicky_core::Result<ChatRequest> {
    use openclicky_core::ports::ImageInput;
    let mut req = ChatRequest::simple(
        model,
        "You are asked about an image. Answer with one word.",
        "What is the colour of this image? One word.",
    );
    req.images.push(ImageInput {
        screen_index: 0,
        jpeg: openclicky_platform::capture::vision_probe_jpeg()?,
    });
    Ok(req)
}

fn vision_probe(provider: &dyn ChatProvider, model: &str) -> String {
    match vision_request(model).and_then(|req| provider.complete(&req)) {
        Ok(r) => {
            let answer = r.text.trim();
            if answer.is_empty() {
                return "the model accepted an image and answered with nothing".to_string();
            }
            let lower = answer.to_lowercase();
            if PROBE_COLOUR_WORDS.iter().any(|w| lower.contains(w)) {
                format!("ok, it read the image and answered \"{answer}\"")
            } else {
                format!(
                    "it answered \"{answer}\" to a solid blue image, which suggests the image did not arrive"
                )
            }
        }
        // A refused key and a provider outage are different problems, and calling
        // both "refused" sends the person to the wrong one.
        Err(e) if e.code() == "E_AUTH" => format!("the key was refused: {}", e.user_message()),
        Err(e) if e.code() == "E_RATE" => {
            "rate limited; this says nothing about the model".to_string()
        }
        Err(e) => format!("could not test: {} ({})", e.user_message(), e.code()),
    }
}

fn model_candidate(
    current: &Config,
    name: &str,
    base_url: Option<String>,
    current_provider: impl FnOnce() -> anyhow::Result<Arc<dyn ChatProvider>>,
) -> anyhow::Result<Config> {
    let name = name.trim();
    let mut config = current.clone();
    config.provider.chat_model = name.to_string();
    if let Some(url) = base_url {
        config.provider.base_url = url;
    }
    let issues = config.issues();
    if !issues.is_empty() {
        for issue in &issues {
            eprintln!("refused: {}", issue.text());
        }
        return Err(anyhow!("the model was not saved"));
    }

    let provider = match current_provider() {
        Ok(provider) => provider,
        Err(e) if matches!(e.downcast_ref(), Some(openclicky_core::Error::NoApiKey)) => {
            return Ok(config);
        }
        Err(e) => {
            return Err(e.context("Check the key store before changing the model or address."))
        }
    };
    if config.provider.base_url.trim_end_matches('/')
        != current.provider.base_url.trim_end_matches('/')
    {
        return Err(anyhow!(
            "The current provider has a saved key. Set the new address and key together in the desktop app's Settings."
        ));
    }

    // Catch typos when the current provider answers. Offline changes still work.
    if let Ok(models) = provider.list_models() {
        if !models.iter().any(|m| same_model(m, name)) {
            eprintln!("refused: {name} is not in the provider's list");
            for m in models.iter().take(8) {
                eprintln!("  {m}");
            }
            if models.len() > 8 {
                eprintln!("  … {} more", models.len() - 8);
            }
            return Err(anyhow!("the model was not saved"));
        }
    }
    Ok(config)
}

struct NoChat;

impl ChatProvider for NoChat {
    fn complete(&self, _: &ChatRequest) -> openclicky_core::Result<ChatResponse> {
        Err(openclicky_core::Error::State(
            "local task commands cannot call a model".into(),
        ))
    }

    fn complete_stream(
        &self,
        req: &ChatRequest,
        _: &mut dyn FnMut(&str),
        _: &dyn Fn() -> bool,
    ) -> openclicky_core::Result<ChatResponse> {
        self.complete(req)
    }

    fn list_models(&self) -> openclicky_core::Result<Vec<String>> {
        Err(openclicky_core::Error::State(
            "local task commands cannot list models".into(),
        ))
    }
}

/// The runner, with the workspace the agent may see.
///
/// `task` is a command the person runs in a directory and asks a question about;
/// answering "list the files here" from an empty app folder is not a narrower
/// answer, it is a wrong one. The daemon keeps the app folder, because it has no
/// directory of its own to inherit.
fn runner_for(
    app: &App,
    workspace: PathBuf,
    chat: Arc<dyn ChatProvider>,
) -> anyhow::Result<TaskRunner> {
    // The task path never transcribes, so building the speech stack here would
    // demand an STT key a local-only or dry-run user does not have.
    let memory = Arc::new(Memory::load(&app.paths.memory_dir())?);
    let clock: Arc<dyn Clock> = Arc::new(openclicky_core::clock::SystemClock);
    let usage = Arc::new(UsageMeter::new(
        app.store.clone(),
        clock.clone(),
        app.config.budget.weights.clone(),
        app.config.budget.daily_units,
        app.config.budget.monthly_units,
    ));
    let agent_deps = Arc::new(AgentDeps {
        store: app.store.clone(),
        chat,
        tools: Arc::new(Registry::default_set()),
        clock,
        usage,
        memory,
        http: app.http.clone(),
        commands: Arc::new(SystemCommands),
        permissions: Arc::new(permissions::SystemProbe),
        screen: Arc::new(XcapScreen::new()),
        capture_gate: Arc::new(openclicky_core::privacy::CaptureGate::default()),
        workspace,
        protected: vec![
            app.paths.config_file(),
            app.paths.db_file(),
            app.paths.memory_dir(),
            app.paths.data_dir.join("secrets.enc"),
        ],
        model: if app.config.provider.deep_model.is_empty() {
            app.config.provider.chat_model.clone()
        } else {
            app.config.provider.deep_model.clone()
        },
        max_steps: app.config.tools.max_steps,
        allow_private_network: app.config.tools.allow_private_network,
        allow_domains: app.config.tools.allow_domains.clone(),
        shell_enabled: app.config.tools.shell,
        events: Some(Arc::new(|e: AppEvent| {
            if let AppEvent::TaskUpdated { state, message, .. } = e {
                eprintln!("[{state:?}] {message}");
            }
        })),
    });
    Ok(TaskRunner::new(agent_deps))
}

fn review_task(app: &App, id: &str) -> anyhow::Result<()> {
    let row = app
        .store
        .task(id)
        .map_err(|_| anyhow!("could not read task"))?
        .context("task not found")?;
    let task = from_row(row).map_err(|_| anyhow!("could not read task state or checkpoint"))?;
    let pending = match (
        task.state,
        task.checkpoint.pending_question,
        task.checkpoint.pending_call,
    ) {
        (TaskState::WaitingUser, Some(question), _) => {
            let question = if question.trim().is_empty() {
                "(blank question)".to_string()
            } else {
                security::render_review_text(&question)
            };
            format!("question: {question}")
        }
        (TaskState::WaitingApproval, _, Some(call)) => {
            let (fields, hidden) = security::approval_fields(&call.args, 200);
            let tool = security::render_review_text(&call.name);
            let mut summary = format!("tool: {tool}\narguments: {fields}");
            if hidden > 0 {
                let lang = openclicky_core::error::Lang::from_env();
                let notice = openclicky_core::ui::label("approval_hidden", lang);
                summary.push('\n');
                summary.push_str(&notice.replace("{n}", &hidden.to_string()));
            }
            summary
        }
        _ => return Err(anyhow!("task has no matching pending question or call")),
    };
    let id = task.id.escape_debug();
    let state = task.state.as_str();
    let step = reply_step(state, task.steps_done);
    println!("{id}\t{state}{step}\n{pending}");
    Ok(())
}

fn reply_step(state: &str, step: i64) -> String {
    match state {
        "waiting_approval" | "waiting_user" => format!("\t--step {step}"),
        _ => String::new(),
    }
}

fn verdict(app: &App, id: &str, step: i64, approve: bool) -> anyhow::Result<()> {
    let runner = runner_for(app, app.paths.workspace_dir(), Arc::new(NoChat))?;
    if approve {
        runner.reply_for_dispatch(id, step, WaitingResponse::Approve)?;
        println!("approved: {id}");
    } else {
        runner.reply_for_dispatch(id, step, WaitingResponse::Deny)?;
        println!("denied: {id}");
    }
    Ok(())
}

fn task(app: &App, goal: &str, dry_run: bool) -> anyhow::Result<()> {
    // Where the person ran the command. `current_dir` can fail on a deleted cwd,
    // and the app folder is the fallback then: a task that runs somewhere is
    // better than a task that refuses.
    let workspace = std::env::current_dir().unwrap_or_else(|_| app.paths.workspace_dir());
    let chat: Arc<dyn ChatProvider> = if dry_run {
        Arc::new(NoChat)
    } else {
        app.provider()?
    };
    let runner = runner_for(app, workspace, chat)?;
    let t = runner.create(goal)?;
    println!("task {} ({})", t.id, t.name);
    if dry_run {
        println!("dry run: created only");
        return Ok(());
    }
    let cancel = std::sync::Arc::new(CancelToken::new());
    let done = runner.run_with_input(&t.id, &cancel, TaskInput::Manual)?;
    let step = reply_step(done.state.as_str(), done.steps_done);
    println!("state: {:?}{step}", done.state);
    if let Some(r) = done.result {
        println!("result: {r}");
    }
    if let Some(e) = done.error_code {
        println!("code: {e}");
    }
    Ok(())
}

/// Run queued routine tasks inline before checking which routines are due again.
fn daemon(app: &App, interval_secs: u64, once: bool) -> anyhow::Result<()> {
    let runner = runner_for(app, app.paths.workspace_dir(), app.provider()?)?;
    let cancel = std::sync::Arc::new(CancelToken::new());
    let interval = std::time::Duration::from_secs(interval_secs.max(1));
    // Recover interrupted work before scheduling. A CLI reply can wait for
    // the next tick even if the daemon was stopped for over twenty minutes.
    match runner.recover_interrupted(chrono::Utc::now()) {
        Ok(0) => {}
        Ok(n) => println!("recovered {n} interrupted task(s)"),
        Err(e) => eprintln!("could not recover interrupted tasks: {}", e.user_message()),
    }
    // The clamped value, not the argument: `--interval-secs 0` sleeps one second, and
    // a status line that says 0s describes something that is not running.
    println!(
        "daemon: every {}s, {}",
        interval.as_secs(),
        if once { "one pass" } else { "until stopped" }
    );
    loop {
        let now = chrono::Local::now();
        // The budget is a real gate: passing `true` created a task with no budget left,
        // the runner paused it, and the slot was consumed all the same.
        let meter = UsageMeter::new(
            app.store.clone(),
            Arc::new(openclicky_core::clock::SystemClock),
            app.config.budget.weights.clone(),
            app.config.budget.daily_units,
            app.config.budget.monthly_units,
        );
        let budget_ok = meter.can_start(chrono::Utc::now()).unwrap_or(false);
        let mut fired = Vec::new();
        let tick_result = runner.schedule_due_into(now, budget_ok, &mut fired);
        for (name, task_id) in fired {
            println!("routine {name} fired as task {task_id}");
            match runner.run(&task_id, &cancel) {
                Ok(done) => {
                    let outcome = done
                        .error_code
                        .or(done.result)
                        .unwrap_or_else(|| format!("{:?}", done.state));
                    println!("  {outcome}");
                }
                Err(e) => {
                    eprintln!("could not run the routine task ({})", e.code());
                }
            }
        }
        tick_result?;
        if once {
            return Ok(());
        }
        std::thread::sleep(interval);
    }
}

/// Where the desktop shell lands once installed, per platform.
fn find_desktop() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);

    #[cfg(target_os = "macos")]
    {
        let bundle = home
            .as_ref()?
            .join("Applications")
            .join("OpenClicky.app")
            .join("Contents")
            .join("MacOS")
            .join("openclicky-desktop");
        if bundle.exists() {
            return Some(bundle);
        }
    }

    #[cfg(target_os = "windows")]
    {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        let exe = local.join("OpenClicky").join("openclicky-desktop.exe");
        if exe.exists() {
            return Some(exe);
        }
    }

    let candidate = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("openclicky-desktop")));
    if let Some(p) = candidate {
        if p.exists() {
            return Some(p);
        }
    }
    if let Some(p) = home
        .as_ref()
        .map(|h| h.join(".local/bin/openclicky-desktop"))
    {
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn open_app(wait: bool) -> anyhow::Result<()> {
    let Some(shell) = find_desktop() else {
        let hint = if cfg!(target_os = "windows") {
            "irm https://raw.githubusercontent.com/123oqwe/openclicky2.0/main/scripts/install.ps1 | iex"
        } else {
            "curl -fsSL https://raw.githubusercontent.com/123oqwe/openclicky2.0/main/scripts/install.sh | sh"
        };
        anyhow::bail!(
            "the desktop shell is not installed yet. Run this, then try again:\n  {hint}"
        );
    };
    println!("starting {}", shell.display());
    let mut cmd = std::process::Command::new(&shell);
    if wait {
        let status = cmd.status()?;
        anyhow::ensure!(status.success(), "the desktop shell exited with {status}");
    } else {
        // Detached means the caller's stdout is not held open by a child that
        // outlives it: an inherited pipe makes `openclicky app | cat` hang until
        // the window is closed.
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        cmd.spawn()?;
    }
    Ok(())
}

fn selftest(app: &App, out: Option<PathBuf>) -> anyhow::Result<()> {
    let screen = XcapScreen::new();
    let gate = openclicky_core::privacy::CaptureGate::new();
    let guard = gate.authorize(openclicky_core::privacy::CaptureReason::Calibration);
    let shots = screen.capture_all(&guard)?;
    println!("captured {} display(s)", shots.len());
    for s in &shots {
        println!(
            "  screen{} {}x{} logical {:.0}x{:.0} scale {:.2} -> {} bytes",
            s.display.index,
            s.width_px,
            s.height_px,
            s.display.width,
            s.display.height,
            s.display.scale,
            s.png.len()
        );
    }
    if let Some(path) = out {
        let shot = shots.first().ok_or_else(|| {
            anyhow!("captured no display, so there is nothing to write (headless, or screen recording was refused)")
        })?;
        std::fs::write(&path, &shot.png)?;
        println!("wrote {}", path.display());
    }
    let _lock = Singleton::acquire(&app.paths.lock_file())?;
    println!("singleton: ok");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::same_model;

    use super::screen_hit;
    use openclicky_core::ports::DisplayInfo;

    fn screen(index: usize, x: f64, y: f64, w: f64, h: f64) -> DisplayInfo {
        DisplayInfo {
            index,
            id: index as u32,
            name: format!("screen{index}"),
            origin_x: x,
            origin_y: y,
            width: w,
            height: h,
            scale: 1.0,
            is_primary: index == 0,
            is_cursor_display: index == 0,
        }
    }

    #[test]
    fn the_cursor_is_placed_on_the_screen_that_holds_it() {
        let ds = vec![
            screen(0, 0.0, 0.0, 1440.0, 900.0),
            screen(1, 1440.0, 0.0, 2560.0, 1440.0),
        ];
        assert_eq!(screen_hit(&ds, 700.0, 400.0), Some(0));
        assert_eq!(screen_hit(&ds, 2000.0, 400.0), Some(1));
    }

    #[test]
    fn a_cursor_left_of_the_primary_screen_lands_on_the_negative_one() {
        // An external display placed to the left reports a negative origin, and that
        // is the case a single-screen machine can never exercise.
        let ds = vec![
            screen(0, 0.0, 0.0, 1440.0, 900.0),
            screen(1, -1920.0, 0.0, 1920.0, 1080.0),
        ];
        assert_eq!(screen_hit(&ds, -100.0, 500.0), Some(1));
        assert_eq!(screen_hit(&ds, 100.0, 500.0), Some(0));
    }

    #[test]
    fn a_cursor_outside_every_screen_is_reported_as_such() {
        let ds = vec![screen(0, 0.0, 0.0, 1440.0, 900.0)];
        assert_eq!(screen_hit(&ds, -1.0, 10.0), None);
        assert_eq!(screen_hit(&ds, 5000.0, 10.0), None);
    }

    #[test]
    fn a_saved_provider_cannot_authorize_a_new_address_even_for_a_shared_model() {
        let candidate = model_candidate(
            &Config::default(),
            "shared",
            Some("https://new.example/v1".into()),
            || Ok(Arc::new(Models(|| Ok(vec!["shared".into()])))),
        );
        assert!(
            candidate.is_err(),
            "the saved key would be reused at a new address"
        );
    }

    #[test]
    fn changing_the_address_or_entering_an_empty_model_never_queries_the_provider() {
        let current = Config::default();
        let provider = || -> anyhow::Result<Arc<dyn ChatProvider>> {
            Ok(Arc::new(Models(|| panic!("unexpected model list request"))))
        };
        let url = "https://new.example/v1";
        assert!(model_candidate(&current, "custom", Some(url.into()), provider).is_err());
        assert!(model_candidate(&current, " ", None, provider).is_err());
    }

    #[test]
    fn an_unreadable_store_cannot_confirm_a_fresh_setup() {
        for address in [None, Some("https://new.example/v1".into())] {
            let result = model_candidate(&Config::default(), "custom", address, || {
                Err(openclicky_core::Error::Store("unavailable".into()).into())
            });
            let error = result.unwrap_err();
            assert!(format!("{error:#}").contains("unavailable"));
        }
    }

    #[test]
    fn a_new_address_can_be_set_before_the_first_key() {
        let url = "https://new.example/v1";
        let config = model_candidate(&Config::default(), " custom ", Some(url.into()), || {
            Err(openclicky_core::Error::NoApiKey.into())
        })
        .unwrap();
        assert_eq!(config.provider.base_url, url);
        assert_eq!(config.provider.chat_model, "custom");
    }

    #[test]
    fn a_trailing_slash_still_checks_the_model_for_typos() {
        let current = Config::default();
        let url = format!("{}/", current.provider.base_url);
        let select = |name| {
            model_candidate(&current, name, Some(url.clone()), || {
                Ok(Arc::new(Models(|| Ok(vec!["available".into()]))))
            })
        };
        assert!(select("available").is_ok());
        assert!(select("typo").is_err());
    }

    #[test]
    fn the_current_provider_allows_a_model_change_offline() {
        let current = Config::default();
        let config = model_candidate(&current, "custom", None, || {
            Ok(Arc::new(Models(|| Err(openclicky_core::Error::Timeout))))
        })
        .unwrap();
        assert_eq!(config.provider.base_url, current.provider.base_url);
        assert_eq!(config.provider.chat_model, "custom");
    }

    struct Models(fn() -> openclicky_core::Result<Vec<String>>);

    impl ChatProvider for Models {
        fn list_models(&self) -> openclicky_core::Result<Vec<String>> {
            (self.0)()
        }

        fn complete(&self, _: &ChatRequest) -> openclicky_core::Result<ChatResponse> {
            unreachable!()
        }

        fn complete_stream(
            &self,
            _: &ChatRequest,
            _: &mut dyn FnMut(&str),
            _: &dyn Fn() -> bool,
        ) -> openclicky_core::Result<ChatResponse> {
            unreachable!()
        }
    }

    #[test]
    fn a_model_is_the_same_with_or_without_its_prefix() {
        assert!(same_model(
            "models/gemini-3.5-flash-lite",
            "gemini-3.5-flash-lite"
        ));
        assert!(same_model(
            "gemini-3.5-flash-lite",
            "models/gemini-3.5-flash-lite"
        ));
        assert!(same_model("gpt-4o-mini", "gpt-4o-mini"));
    }

    #[test]
    fn a_different_model_is_still_refused() {
        assert!(!same_model(
            "models/gemini-3.5-flash-lite",
            "gemini-2.5-flash"
        ));
        assert!(!same_model("gpt-4o-mini", "gpt-4o"));
    }

    use super::*;

    #[test]
    fn a_typed_command_never_builds_the_transcriber() {
        let cli = Cli::try_parse_from(["openclicky", "ask", "--text", "which button?"]).unwrap();
        let result = command_transcriber(&cli.command, || panic!("unexpected transcription setup"));
        assert!(
            result.is_ok(),
            "a chat-only configuration must be enough to ask"
        );
    }

    #[test]
    fn voice_and_dictation_still_report_a_missing_transcription_endpoint() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::resolve(Some(root.path()));
        paths.ensure().unwrap();
        let mut app = load(paths).unwrap();
        app.config.provider.kind = openclicky_core::config::ProviderKind::Anthropic;
        app.config.provider.stt_base_url.clear();
        app.config.save(&app.paths.config_file()).unwrap();
        for name in ["voice", "dictate"] {
            let cli = Cli::try_parse_from(["openclicky", name]).unwrap();
            let err = app
                .deps(&cli.command)
                .err()
                .expect("audio commands must check speech support before recording");
            assert!(err.to_string().contains("stt_base_url"), "{name}: {err}");
        }
    }

    #[test]
    fn the_online_probe_supplies_the_jpeg_advertised_by_both_providers() {
        let request = vision_request("chosen").unwrap();
        assert_eq!(request.model, "chosen");
        assert_eq!(request.images.len(), 1);
        assert_eq!(request.images[0].jpeg[..3], [0xff, 0xd8, 0xff]);
    }

    #[test]
    fn the_version_line_names_the_build() {
        assert!(
            LONG_VERSION.starts_with(env!("CARGO_PKG_VERSION")),
            "{LONG_VERSION}"
        );
        assert!(LONG_VERSION.contains("commit "), "{LONG_VERSION}");
        assert!(
            !LONG_VERSION.contains("OPENCLICKY"),
            "an unexpanded env var leaked into the version: {LONG_VERSION}"
        );
    }
}
