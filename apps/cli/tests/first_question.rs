//! A fresh Linux profile has no system keychain. Stop before any network or capture.
#![cfg(target_os = "linux")]

use openclicky_core::agent::runner::{from_row, to_row};
use openclicky_core::agent::{Checkpoint, PendingCall, Task, TaskState};
use openclicky_core::store::Store;
use openclicky_platform::paths::Paths;
use std::process::Command;

#[test]
fn a_first_typed_question_explains_how_to_add_the_key() {
    let root = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_openclicky"))
            .arg("--data-dir")
            .arg(root.path())
            .args(args)
            .output()
            .unwrap()
    };
    let selected = run(&[
        "model",
        "use",
        "vision",
        "--base-url",
        "https://example.invalid/v1",
    ]);
    assert!(selected.status.success(), "{selected:?}");

    let answer = run(&["ask", "--text", "Which button?"]);
    assert!(!answer.status.success());
    let error = String::from_utf8_lossy(&answer.stderr);
    assert!(error.contains("openclicky set-key"), "{error}");
}

#[test]
fn remember_refuses_unsafe_lines_and_forget_can_remove_a_hidden_one() {
    use std::fs;

    let root = tempfile::tempdir().unwrap();
    let profile = Paths::resolve(Some(root.path()))
        .memory_dir()
        .join("profile.md");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_openclicky"))
            .arg("--data-dir")
            .arg(root.path())
            .args(args)
            .output()
            .unwrap()
    };
    let assert_hidden = |out: &std::process::Output, hidden: &str| {
        for stream in [&out.stdout, &out.stderr] {
            assert!(!String::from_utf8_lossy(stream).contains(hidden));
        }
    };
    let path = r"C:\notes\drafts";
    assert!(run(&["remember", path]).status.success());
    assert_eq!(fs::read_to_string(&profile).unwrap(), path);
    let too_long = "长".repeat(201);
    for (line, hidden) in [
        ("token=fixture-marker", "fixture-marker"),
        ("line-fixture\nline-fixture", "line-fixture"),
        (too_long.as_str(), "长长"),
    ] {
        let out = run(&["remember", line]);
        assert!(!out.status.success(), "remember accepted {line:?}");
        assert_hidden(&out, hidden);
        assert_eq!(fs::read_to_string(&profile).unwrap(), path);
    }

    let legacy = format!("{path}\nold token=fixture-marker");
    fs::write(&profile, &legacy).unwrap();
    let listed = run(&["memory"]);
    assert!(listed.status.success());
    assert_hidden(&listed, "fixture-marker");
    assert!(String::from_utf8_lossy(&listed.stdout).contains(path));
    assert_eq!(fs::read_to_string(&profile).unwrap(), legacy);
    let forgotten = run(&["forget", "token=fixture-marker"]);
    assert!(forgotten.status.success());
    assert_hidden(&forgotten, "fixture-marker");
    assert_eq!(fs::read_to_string(&profile).unwrap(), path);
}

#[test]
fn concurrent_provider_writes_are_refused_while_doctor_still_works() {
    use openclicky_platform::singleton::Singleton;
    use std::fs;

    let root = tempfile::tempdir().unwrap();
    let paths = Paths::resolve(Some(root.path()));
    paths.ensure().unwrap();
    let run = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_openclicky"));
        cmd.current_dir(root.path())
            .env("OPENCLICKY_LANG", "en")
            .arg("--data-dir")
            .arg(root.path())
            .args(args);
        cmd
    };
    let _save = Singleton::acquire(&paths.data_dir.join("provider.lock")).unwrap();
    let model = run(&["model", "use", "vision"]).output().unwrap();
    let input = root.path().join("input");
    fs::write(&input, b"fixture").unwrap();
    let key = run(&["set-key", "--no-check", "--remember-file"])
        .stdin(fs::File::open(input).unwrap())
        .output()
        .unwrap();

    assert!(
        !paths.config_file().exists(),
        "model use wrote during a save"
    );
    assert!(!paths.data_dir.join("secrets.enc").exists());
    let wipe = run(&["delete", "--yes"]).output().unwrap();
    for out in [key, model, wipe] {
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("provider"));
    }
    assert!(run(&["doctor"]).output().unwrap().status.success());
    for args in [
        &["ask", "--text", "Which button?"][..],
        &["voice"],
        &["dictate"],
        &["doctor", "--online"],
        &["task", "run this"],
        &["daemon", "--once"],
    ] {
        let out = run(args).output().unwrap();
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && message.contains("Another operation is changing"),
            "{args:?} read the profile during a save: {message}"
        );
    }
    let store = Store::open(&paths.db_file()).unwrap();
    assert!(store.list_tasks(None).unwrap().is_empty());
    let dry = run(&["task", "plan only", "--dry-run"]).output().unwrap();
    assert!(dry.status.success(), "{dry:?}");
    let tasks = store.list_tasks(None).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].goal, "plan only");
    assert_eq!(tasks[0].state, "queued");
}

struct TaskCli {
    _save: openclicky_platform::singleton::Singleton,
    store: Store,
    root: tempfile::TempDir,
}

impl TaskCli {
    fn waiting(state: TaskState, routine: Option<&str>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::resolve(Some(root.path()));
        let store = Store::open(&paths.db_file()).unwrap();
        let save = paths.lock_provider().unwrap();
        let now = chrono::Utc::now();
        let mut checkpoint = Checkpoint {
            step: 1,
            routine_id: routine.map(str::to_owned),
            ..Checkpoint::default()
        };
        match state {
            TaskState::WaitingApproval => {
                checkpoint.pending_call = Some(PendingCall {
                    name: "fs_write".into(),
                    args: serde_json::json!({"path": "notes.txt", "content": "hello"}),
                });
            }
            TaskState::WaitingUser => checkpoint.pending_question = Some("Where?".into()),
            _ => unreachable!(),
        }
        let task = Task {
            id: "one".into(),
            name: "notes".into(),
            goal: "save notes".into(),
            state,
            checkpoint,
            created_at: now,
            updated_at: now,
            epoch: 1,
            units: 0.0,
            steps_done: 1,
            result: None,
            error_code: None,
            owner: "desktop".into(),
            retries: 0,
        };
        store.upsert_task(&to_row(&task).unwrap()).unwrap();
        Self {
            _save: save,
            store,
            root,
        }
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_openclicky"))
            .env("OPENCLICKY_LANG", "en")
            .arg("--data-dir")
            .arg(self.root.path())
            .args(args)
            .output()
            .unwrap()
    }

    fn decide(&self, args: &[&str]) -> Task {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        from_row(self.store.task("one").unwrap().unwrap()).unwrap()
    }

    fn displayed_step(&self) -> String {
        let out = self.run(&["tasks"]);
        assert!(out.status.success(), "{out:?}");
        let listing = String::from_utf8(out.stdout).unwrap();
        let mut words = listing.split_whitespace();
        assert!(words.any(|word| word == "--step"), "{listing}");
        words.next().unwrap().to_owned()
    }

    fn review_with(&self, edit: impl FnOnce(&mut Checkpoint)) -> String {
        let mut task = from_row(self.store.task("one").unwrap().unwrap()).unwrap();
        edit(&mut task.checkpoint);
        self.store.upsert_task(&to_row(&task).unwrap()).unwrap();
        let out = self.run(&["tasks", "--review", "one"]);
        assert!(out.status.success(), "{out:?}");
        let review = String::from_utf8(out.stdout).unwrap();
        assert!(review.contains("--step 1"));
        review
    }
}

#[test]
fn local_task_decisions_work_during_a_provider_save() {
    let approved = TaskCli::waiting(TaskState::WaitingApproval, None)
        .decide(&["approve", "one", "--step", "1"]);
    assert_eq!(approved.state, TaskState::Running);
    assert_eq!(approved.checkpoint.actions.len(), 1);
    assert_ne!(approved.owner, "routine-reply");
    let denied =
        TaskCli::waiting(TaskState::WaitingApproval, None).decide(&["deny", "one", "--step", "1"]);
    assert_eq!(denied.state, TaskState::Paused);
    assert!(denied.checkpoint.pending_call.is_none());

    let answered = TaskCli::waiting(TaskState::WaitingUser, None).decide(&[
        "answer",
        "one",
        "notes.txt",
        "--step",
        "1",
    ]);
    assert_eq!(answered.state, TaskState::Running);
    assert_ne!(answered.owner, "routine-reply");
    assert!(answered.checkpoint.pending_question.is_none());
    assert!(answered
        .checkpoint
        .facts
        .iter()
        .any(|s| s.contains("notes.txt")));
}

#[test]
fn a_cli_approval_hands_the_linked_routine_to_the_scheduler() {
    let task = TaskCli::waiting(TaskState::WaitingApproval, Some("daily"))
        .decide(&["approve", "one", "--step", "1"]);
    assert_eq!(task.state, TaskState::Running);
    assert_eq!(task.owner, "routine-reply");
    assert_eq!(task.checkpoint.routine_id.as_deref(), Some("daily"));
    assert_eq!(task.checkpoint.actions.len(), 1);
    assert!(task.checkpoint.actions[0].starts_with("grant:fs_write:"));
}

#[test]
fn a_cli_answer_hands_the_linked_routine_to_the_scheduler() {
    let task = TaskCli::waiting(TaskState::WaitingUser, Some("daily")).decide(&[
        "answer",
        "one",
        "notes.txt",
        "--step",
        "1",
    ]);
    assert_eq!(task.state, TaskState::Running);
    assert_eq!(task.owner, "routine-reply");
    assert_eq!(task.checkpoint.routine_id.as_deref(), Some("daily"));
    assert!(task.checkpoint.pending_question.is_none());
    assert_eq!(task.checkpoint.facts.len(), 1);
    assert!(task.checkpoint.facts[0].contains("notes.txt"));
}

#[test]
fn tasks_shows_the_step_for_each_waiting_decision() {
    for state in [TaskState::WaitingApproval, TaskState::WaitingUser] {
        assert_eq!(TaskCli::waiting(state, None).displayed_step(), "1");
    }
}

#[test]
fn an_explicit_review_pairs_the_request_with_its_step() {
    for (state, detail) in [
        (TaskState::WaitingApproval, "notes.txt"),
        (TaskState::WaitingUser, "Where?"),
    ] {
        let cli = TaskCli::waiting(state, Some("daily"));
        let list = cli.run(&["tasks"]);
        assert!(list.status.success());
        assert!(!String::from_utf8_lossy(&list.stdout).contains(detail));
        let before = cli.store.task("one").unwrap().unwrap();
        let out = cli.run(&["tasks", "--review", "one"]);
        assert!(out.status.success(), "{out:?}");
        let review = String::from_utf8(out.stdout).unwrap();
        assert!(review.contains(detail), "{review}");
        assert!(review.contains("--step 1"), "{review}");
        if state == TaskState::WaitingApproval {
            assert!(review.contains("fs_write"), "{review}");
        }
        assert_eq!(cli.store.task("one").unwrap().unwrap(), before);
    }
}

#[test]
fn an_unreadable_request_does_not_offer_a_review_step() {
    let cli = TaskCli::waiting(TaskState::WaitingUser, None);
    let mut row = cli.store.task("one").unwrap().unwrap();
    row.checkpoint_json = "unreadable-fixture".into();
    cli.store.upsert_task(&row).unwrap();
    let out = cli.run(&["tasks", "--review", "one"]);
    assert!(!out.status.success());
    for stream in [&out.stdout, &out.stderr] {
        let message = String::from_utf8_lossy(stream);
        assert!(!message.contains("unreadable-fixture"), "{message}");
        assert!(!message.contains("--step"), "{message}");
    }
}

fn assert_step_required(state: TaskState, args: &[&str]) {
    let cli = TaskCli::waiting(state, Some("daily"));
    let step = cli.displayed_step();
    assert_eq!(step, "1");
    let mut next = from_row(cli.store.task("one").unwrap().unwrap()).unwrap();
    next.steps_done = 2;
    next.checkpoint.step = 2;
    if let Some(call) = &mut next.checkpoint.pending_call {
        call.args["path"] = "other.txt".into();
    } else {
        next.checkpoint.pending_question = Some("Which folder?".into());
    }
    cli.store.upsert_task(&to_row(&next).unwrap()).unwrap();
    let before = cli.store.task("one").unwrap().unwrap();
    let mut stale = args.to_vec();
    stale.extend(["--step", step.as_str()]);
    for attempt in [args, stale.as_slice()] {
        let out = cli.run(attempt);
        assert!(!out.status.success(), "{attempt:?}: {out:?}");
        assert_eq!(cli.store.task("one").unwrap().unwrap(), before);
    }
}

#[test]
fn approving_requires_the_displayed_step() {
    assert_step_required(TaskState::WaitingApproval, &["approve", "one"]);
}

#[test]
fn denying_requires_the_displayed_step() {
    assert_step_required(TaskState::WaitingApproval, &["deny", "one"]);
}

#[test]
fn answering_requires_the_displayed_step() {
    assert_step_required(TaskState::WaitingUser, &["answer", "one", "notes.txt"]);
}

#[test]
fn a_cli_review_shows_the_path_and_warns_about_omitted_content() {
    let cli = TaskCli::waiting(TaskState::WaitingApproval, None);
    let mut task = from_row(cli.store.task("one").unwrap().unwrap()).unwrap();
    let call = task.checkpoint.pending_call.as_mut().unwrap();
    call.args = serde_json::json!({
        "path": "notes.txt",
        "content": "long filler ".repeat(22),
        "mode": "overwrite\u{1b}",
    });
    cli.store.upsert_task(&to_row(&task).unwrap()).unwrap();
    let out = cli.run(&["tasks", "--review", "one"]);
    assert!(out.status.success(), "{out:?}");
    let review = String::from_utf8(out.stdout).unwrap();
    assert!(review.contains("notes.txt"), "{review}");
    assert!(review.contains("characters not shown"), "{review}");
    assert!(!review.contains("long filler"));
    assert!(!review.contains('\u{1b}'));
}

#[test]
fn a_cli_review_renders_approval_fields_exactly_once() {
    let cli = TaskCli::waiting(TaskState::WaitingApproval, None);
    let args = serde_json::json!({
        "path": "folder\\draft\tnote",
        "mode": "overwrite",
        "extra\u{1b}": format!("visible [sk-{}]", "a".repeat(20)),
    });
    let (fields, hidden) = openclicky_core::security::approval_fields(&args, 200);
    let review = cli.review_with(|cp| cp.pending_call.as_mut().unwrap().args = args);
    assert_eq!(hidden, 0);
    assert_eq!(fields.lines().count(), 3);
    assert!(review.contains("visible ***"));
    assert!(!review.contains(&"a".repeat(20)));
    assert_eq!(review.matches(fields.as_str()).count(), 1);
    assert!(review.contains(r"path: folder\\draft\tnote"));
    assert!(!review.contains('\u{1b}'));
}

#[test]
fn a_cli_review_masks_a_token_after_a_control_in_a_question() {
    let cli = TaskCli::waiting(TaskState::WaitingUser, None);
    let marker = format!("sk-{}", "a".repeat(40));
    let review = cli.review_with(|cp| {
        cp.pending_question = Some(format!("Where? echo\u{8}{marker}"));
    });
    assert!(!review.contains(&marker));
    assert!(!review.contains('\u{8}'));
    assert!(review.contains("***"));
    assert!(review.contains("Where?"));
    let escaped = openclicky_core::security::render_review_text("a\tb");
    assert_eq!(escaped, r"a\tb");
}

#[test]
fn a_whitespace_only_question_still_has_a_review_step() {
    let cli = TaskCli::waiting(TaskState::WaitingUser, None);
    let review = cli.review_with(|cp| cp.pending_question = Some("   ".into()));
    assert!(review.contains("question"));
}

#[test]
fn a_cli_review_shows_non_object_arguments_with_the_tool() {
    let cli = TaskCli::waiting(TaskState::WaitingApproval, None);
    let args = serde_json::json!(["visible-fixture", "true", true]);
    let review = cli.review_with(|cp| cp.pending_call.as_mut().unwrap().args = args);
    assert!(review.contains("fs_write"));
    assert!(review.contains(r#"["visible-fixture", "true", true]"#));
}
