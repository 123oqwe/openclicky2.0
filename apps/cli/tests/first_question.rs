//! A fresh Linux profile has no system keychain. Stop before any network or capture.
#![cfg(target_os = "linux")]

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

#[test]
fn local_task_decisions_work_during_a_provider_save() {
    use openclicky_core::agent::runner::{from_row, to_row};
    use openclicky_core::agent::{Checkpoint, PendingCall, Task, TaskState};

    let decide = |state, checkpoint, args: &[&str]| {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::resolve(Some(root.path()));
        let store = Store::open(&paths.db_file()).unwrap();
        let _save = paths.lock_provider().unwrap();
        let now = chrono::Utc::now();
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
        let out = Command::new(env!("CARGO_BIN_EXE_openclicky"))
            .env("OPENCLICKY_LANG", "en")
            .arg("--data-dir")
            .arg(root.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        from_row(store.task(&task.id).unwrap().unwrap()).unwrap()
    };

    let call = Checkpoint {
        pending_call: Some(PendingCall {
            name: "fs_write".into(),
            args: serde_json::json!({"path": "notes.txt", "content": "hello"}),
        }),
        ..Checkpoint::default()
    };
    let approved = decide(
        TaskState::WaitingApproval,
        call.clone(),
        &["approve", "one"],
    );
    assert_eq!(approved.state, TaskState::Running);
    assert_eq!(approved.checkpoint.actions.len(), 1);
    let denied = decide(TaskState::WaitingApproval, call, &["deny", "one"]);
    assert_eq!(denied.state, TaskState::Paused);
    assert!(denied.checkpoint.pending_call.is_none());

    let question = Checkpoint {
        pending_question: Some("Where?".into()),
        ..Checkpoint::default()
    };
    let answered = decide(
        TaskState::WaitingUser,
        question,
        &["answer", "one", "notes.txt"],
    );
    assert_eq!(answered.state, TaskState::Running);
    assert!(answered.checkpoint.pending_question.is_none());
    assert!(answered
        .checkpoint
        .facts
        .iter()
        .any(|s| s.contains("notes.txt")));

    let linked = Checkpoint {
        routine_id: Some("daily".into()),
        pending_question: Some("Which note?".into()),
        ..Checkpoint::default()
    };
    let reply = decide(TaskState::WaitingUser, linked, &["answer", "one", "note"]);
    assert_eq!(reply.state, TaskState::Running);
    assert_eq!(reply.owner, "routine-reply");
    let linked = Checkpoint {
        routine_id: Some("daily".into()),
        pending_call: Some(PendingCall {
            name: "fs_write".into(),
            args: serde_json::json!({"path": "notes.txt", "content": "hello"}),
        }),
        ..Checkpoint::default()
    };
    let grant = decide(TaskState::WaitingApproval, linked, &["approve", "one"]);
    assert_eq!(grant.owner, "routine-reply");
    assert_eq!(grant.checkpoint.actions.len(), 1);
}
