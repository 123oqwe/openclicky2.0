//! L3: the task loop with a scripted model. Each test asserts state, tool
//! effects and evidence, not prose.

mod support;

use openclicky_core::agent::runner::{AgentDeps, TaskInput, WaitingResponse};
use openclicky_core::agent::{TaskRunner, TaskState};
use openclicky_core::ports::{ChatResponse, FinishReason, Spend, ToolCall};
use openclicky_core::store::Store;
use openclicky_core::tools::Registry;
use openclicky_core::usage::UsageMeter;
use serde_json::json;
use std::sync::Arc;
use support::*;

struct Ctx {
    runner: Arc<TaskRunner>,
    /// The buffer the prompt reads, so a case can assert what a saved line became.
    memory: Arc<openclicky_core::memory::Memory>,
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    probe: Arc<FakeProbe>,
    clock: Arc<FakeClock>,
    chat: Arc<ScriptedChat>,
    screen: Arc<FakeScreen>,
    gate: Arc<openclicky_core::privacy::CaptureGate>,
}

fn script(responses: Vec<ChatResponse>) -> Ctx {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_memory().unwrap());
    script_with(store, dir, responses)
}

fn script_on_disk(responses: Vec<ChatResponse>) -> Ctx {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("app.db")).unwrap());
    script_with(store, dir, responses)
}

/// A harness whose memory files already hold something, the state the app is in
/// on the second launch after `openclicky remember` wrote them.
fn script_with_memory(responses: Vec<ChatResponse>, prefs: &[&str]) -> Ctx {
    let dir = tempfile::tempdir().unwrap();
    let mem_dir = dir.path().join("memory");
    std::fs::create_dir_all(&mem_dir).unwrap();
    std::fs::write(mem_dir.join("profile.md"), prefs.join("\n")).unwrap();
    let store = Arc::new(Store::open_memory().unwrap());
    script_with(store, dir, responses)
}

fn script_with(store: Arc<Store>, dir: tempfile::TempDir, responses: Vec<ChatResponse>) -> Ctx {
    script_configured(store, dir, responses, |_| {})
}

fn script_configured(
    store: Arc<Store>,
    dir: tempfile::TempDir,
    responses: Vec<ChatResponse>,
    configure: impl FnOnce(&mut AgentDeps),
) -> Ctx {
    let chat = ScriptedChat::new(responses);
    let chat_handle = chat.clone();
    // Deterministic time: the approval windows are minutes wide, so tests move
    // the clock instead of sleeping.
    let fake_clock = FakeClock::new();
    let clock: Arc<dyn openclicky_core::ports::Clock> = fake_clock.clone();
    let usage = Arc::new(UsageMeter::new(
        store.clone(),
        clock.clone(),
        Default::default(),
        1000.0,
        10000.0,
    ));
    let memory = Arc::new(
        openclicky_core::memory::Memory::load(dir.path().join("memory").as_path()).unwrap(),
    );
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let probe = FakeProbe::allowing();
    let screen = FakeScreen::new();
    let gate = Arc::new(openclicky_core::privacy::CaptureGate::default());
    let mut deps = AgentDeps {
        store: store.clone(),
        chat,
        tools: Arc::new(Registry::default_set()),
        clock,
        usage,
        memory: memory.clone(),
        http: ScriptedHttp::new(vec![]),
        commands: FakeCommands::new(),
        permissions: probe.clone(),
        screen: screen.clone(),
        capture_gate: gate.clone(),
        workspace,
        // The test workspace is not the app's config; the protected-path tests pass
        // their own list to prove the guard, these do not need one.
        protected: Vec::new(),
        model: "fake-model".into(),
        max_steps: 30,
        allow_private_network: false,
        allow_domains: Vec::new(),
        shell_enabled: false,
        events: None,
    };
    configure(&mut deps);
    Ctx {
        runner: Arc::new(TaskRunner::new(Arc::new(deps))),
        screen,
        gate,
        memory: memory.clone(),
        _dir: dir,
        store,
        probe,
        clock: fake_clock,
        chat: chat_handle,
    }
}

fn tool_call(name: &str, args: serde_json::Value) -> ChatResponse {
    ChatResponse {
        text: String::new(),
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: name.into(),
            arguments: args,
        }],
        usage: Spend {
            reported: true,
            input_tokens: 10,
            output_tokens: 5,
        },
        finish: FinishReason::ToolCalls,
    }
}

#[test]
fn writes_a_file_then_finishes_with_evidence() {
    let c = script(vec![
        tool_call(
            "fs_write",
            json!({"path":"notes/out.txt","content":"hello"}),
        ),
        tool_call(
            "finish",
            json!({"result":"wrote notes/out.txt","artifacts":["notes/out.txt"]}),
        ),
    ]);
    let task = c.runner.create("写一个笔记文件").unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::Running);
    assert_eq!(outcome.tool.as_deref(), Some("fs_write"));

    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::Completed);

    let t = c.runner.get(&task.id).unwrap();
    assert_eq!(t.state, TaskState::Completed);
    let path = c.runner.tool_ctx(&t).workspace.join("notes/out.txt");
    assert!(path.exists());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "hello");

    let artifacts = c.store.artifacts_for_task(&task.id).unwrap();
    assert_eq!(artifacts.len(), 1, "{artifacts:?}");
    assert_eq!(artifacts[0].path, "notes/out.txt");
    assert_eq!(artifacts[0].kind, "txt");
    assert_eq!(artifacts[0].bytes, 5);
    assert_eq!(
        artifacts[0].sha256,
        openclicky_core::security::sha256_hex(b"hello")
    );
}

#[test]
fn claim_without_artifact_is_unverified() {
    let c = script(vec![tool_call("finish", json!({"result":"done"}))]);
    let task = c.runner.create("做点什么").unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::CompletedUnverified);
    let t = c.runner.get(&task.id).unwrap();
    assert_eq!(t.error_code.as_deref(), Some("no_evidence"));
}

#[test]
fn a_step_that_errors_fails_the_task_instead_of_leaving_it_running() {
    // No scripted answer, so the provider call errors. `run` used to return the error and
    // leave the task in `Running`, which is what the window showed, forever.
    let c = script(Vec::new());
    let task = c.runner.create("做点什么").unwrap();
    let token = Default::default();
    let done = c.runner.run(&task.id, &token).unwrap();
    assert_eq!(
        done.state,
        TaskState::Failed,
        "an errored step must end the task, not leave it running"
    );
    assert_eq!(done.error_code.as_deref(), Some("E_INTERNAL"));
    assert!(
        done.result
            .as_deref()
            .unwrap_or("")
            .contains("no response queued"),
        "the reason has to reach the window, not just the state: {:?}",
        done.result
    );
}

#[test]
fn resuming_a_queued_task_leaves_it_queued() {
    // The task-level charge happens in `step()`, and only for a task that is still
    // `Queued`. `resume()` used to promote it, so the charge never landed (#41).
    let c = script(vec![tool_call("finish", json!({"result":"done"}))]);
    let task = c.runner.create("做点什么").unwrap();
    let resumed = c.runner.resume(&task.id).unwrap();
    assert_eq!(resumed.state, TaskState::Queued);
    assert_eq!(
        c.runner.get(&task.id).unwrap().epoch,
        task.epoch + 1,
        "the epoch still moves, so a stale runner can tell it lost the task"
    );
}

#[test]
fn a_runner_that_lost_the_task_does_not_execute_it() {
    // `resume` bumps the epoch. A task that had not started yet stays `Queued`, because
    // `step()` is what promotes it and charges the task-level unit (#41); the runner that
    // started before the resume is not the owner any more either way: it must not run a
    // step, and it must not report a failure for work it did not do.
    let c = script(vec![tool_call("finish", json!({"result":"done"}))]);
    let task = c.runner.create("做点什么").unwrap();
    let stale = c.runner.get(&task.id).unwrap().epoch;
    c.runner.resume(&task.id).unwrap();
    let outcome = c.runner.step_if_owned(&task.id, Some(stale)).unwrap();
    assert_eq!(
        outcome.message, "stale runner: the task changed hands",
        "the stale runner must refuse rather than step"
    );
    assert_eq!(
        c.runner.get(&task.id).unwrap().state,
        TaskState::Queued,
        "resuming a task that never started must not skip the charge `step()` makes"
    );
    assert!(
        c.chat.requests.lock().unwrap().is_empty(),
        "the stale runner must not call the provider before refusing"
    );
}

#[test]
fn an_unreadable_row_is_parked_without_being_parsed() {
    // `park_unreadable` is called by the runner's recovery pass and by nothing a test
    // can see directly; the surface check asks for a caller it can read, so this is it.
    let c = script(vec![]);
    let task = c.runner.create("坏行").unwrap();
    let row = c.store.list_tasks(None).unwrap();
    let now = chrono::Utc::now();
    c.store
        .park_unreadable(&row[0].id, "unreadable", "{}", now)
        .unwrap();
    let after = c.store.list_tasks(None).unwrap();
    assert_eq!(
        after.iter().find(|r| r.id == task.id).unwrap().state,
        "paused"
    );
}

#[test]
fn a_directory_is_not_evidence() {
    // `finish` with `"."` used to count: the path resolved inside the workspace and
    // `metadata` succeeded, so the task came back Completed with a sha256 of a directory.
    let c = script(vec![tool_call(
        "finish",
        json!({"result":"done","artifacts":["."]}),
    )]);
    let task = c.runner.create("做点什么").unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(
        outcome.state,
        TaskState::CompletedUnverified,
        "the workspace directory is not a produced file"
    );
    let t = c.runner.get(&task.id).unwrap();
    assert_eq!(t.error_code.as_deref(), Some("no_evidence"));
}

#[test]
fn a_cut_fact_keeps_its_fence_closed() {
    // Cutting inside the fence dropped `</untrusted>`, so everything after the fact read as
    // part of the quoted data: the label is what tells the model which text is not ours.
    let mut cp = openclicky_core::agent::Checkpoint::default();
    let long = format!(
        "<untrusted source=\"fs_read\">\n{}\n</untrusted>",
        "z".repeat(50_000)
    );
    openclicky_core::agent::push_fact(&mut cp, long);
    let fact = &cp.facts[0];
    assert!(
        fact.ends_with("</untrusted>"),
        "the fence is closed: {}",
        &fact[fact.len().saturating_sub(40)..]
    );
    assert!(fact.starts_with("<untrusted source=\"fs_read\">"));
    assert!(fact.contains("truncated"));
}

#[test]
fn facts_are_bounded_by_count_size_and_prompt_budget() {
    // The three limits live in one place, so a new caller cannot pick its own.
    let mut cp = openclicky_core::agent::Checkpoint::default();
    for i in 0..30 {
        openclicky_core::agent::push_fact(&mut cp, format!("fact {i}"));
    }
    assert_eq!(
        cp.facts.len(),
        openclicky_core::agent::MAX_FACTS,
        "oldest facts are dropped"
    );
    assert!(
        cp.facts.last().unwrap().contains("fact 29"),
        "the newest stays"
    );

    let mut one = openclicky_core::agent::Checkpoint::default();
    openclicky_core::agent::push_fact(&mut one, "y".repeat(50_000));
    assert!(one.facts[0].chars().count() <= openclicky_core::agent::MAX_FACT_CHARS + 80);
    assert!(one.facts[0].contains("truncated"));

    // And the block itself stops at the prompt budget, saying how much it left out.
    let mut many = openclicky_core::agent::Checkpoint::default();
    for i in 0..20 {
        openclicky_core::agent::push_fact(&mut many, format!("{i}:{}", "z".repeat(1_100)));
    }
    let block = openclicky_core::agent::facts_block(&many);
    assert!(
        block.chars().count() <= openclicky_core::agent::MAX_FACTS_CHARS + 200,
        "the block stays inside its budget, got {}",
        block.chars().count()
    );
    assert!(
        block.contains("older facts left out"),
        "and says so: {block:.200}"
    );
}

#[test]
fn one_long_tool_result_cannot_fill_the_next_prompt() {
    // A single `fs_read` used to put the whole file into the facts, and the facts go into
    // every later prompt: the count was bounded, the size was not.
    let c = script(vec![
        tool_call("fs_read", json!({"path": "big.txt"})),
        tool_call("finish", json!({"result": "done"})),
    ]);
    let task = c.runner.create("读那个文件").unwrap();
    // The file has to be inside the task's own workspace, or the read is refused and the
    // test proves nothing about long results.
    let workspace = c
        .runner
        .tool_ctx(&c.runner.get(&task.id).unwrap())
        .workspace;
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("big.txt"), "x".repeat(200_000)).unwrap();

    c.runner.step(&task.id).unwrap();
    c.runner.step(&task.id).unwrap();

    let stored = c.runner.get(&task.id).unwrap();
    let longest = stored
        .checkpoint
        .facts
        .iter()
        .map(|f| f.chars().count())
        .max()
        .unwrap_or(0);
    assert!(
        longest <= openclicky_core::agent::MAX_FACT_CHARS + 80,
        "a fact is bounded, got {longest} characters"
    );
    assert!(
        stored
            .checkpoint
            .facts
            .iter()
            .any(|f| f.contains("truncated")),
        "and it says it was cut: {:?}",
        stored.checkpoint.facts.first()
    );

    let request = c.chat.last_request().expect("a turn must have happened");
    let rendered: usize = request
        .messages
        .iter()
        .map(|m| m.content.chars().count())
        .sum();
    assert!(
        rendered < 40_000,
        "the prompt stays bounded, got {rendered} characters"
    );
}

#[test]
fn a_task_that_never_started_stops_holding_a_slot() {
    // `create` writes the row and the caller spawns the thread. If the process ends
    // between the two, the row stays `Queued` for ever and still counts against the
    // concurrency limit - three of those and every new task is refused.
    let c = script(vec![tool_call("finish", json!({"result": "done"}))]);
    let mut ids = Vec::new();
    for i in 0..openclicky_core::agent::runner::MAX_ACTIVE_TASKS {
        ids.push(c.runner.create(&format!("task {i}")).unwrap().id);
    }
    assert!(
        c.runner.create("one more").is_err(),
        "the limit is reached, which is the state the bug wedges"
    );

    // Ten minutes later, nothing was ever started: the queue must not stay full. The
    // harness clock moves only when a test moves it.
    c.clock.advance(chrono::Duration::minutes(11));
    let later = c.clock.now_utc();
    let expired = c.runner.expire_stale_queued(later).unwrap();
    assert_eq!(expired.len(), ids.len(), "every wedged row is released");
    assert!(
        c.runner.create("now it works").is_ok(),
        "and a new task can be created again"
    );

    for id in ids {
        let task = c.runner.get(&id).unwrap();
        assert_eq!(task.state, TaskState::Paused);
        assert_eq!(task.error_code.as_deref(), Some("never_started"));
    }
}

#[test]
fn a_sweep_holding_a_stale_epoch_cannot_park_the_row() {
    // The sweep reads a row and then writes it. The write is conditioned on the epoch and
    // the state it read, so a runner that took the task in between is not overwritten.
    let c = script(vec![tool_call("finish", json!({"result": "done"}))]);
    let task = c.runner.create("do the thing").unwrap();
    let row = c.store.task(&task.id).unwrap().expect("a row");
    assert_eq!(row.state, "queued");

    // A sweep that read the row before someone else bumped the epoch.
    let parked = c
        .store
        .park_queued(
            &task.id,
            row.epoch + 5,
            "never_started",
            "stale",
            c.clock.now_utc(),
        )
        .unwrap();
    assert!(!parked, "a stale epoch must not win");
    assert_eq!(
        c.runner.get(&task.id).unwrap().state,
        TaskState::Queued,
        "and the row is untouched"
    );

    // The same write with the epoch it read does park it.
    let parked = c
        .store
        .park_queued(
            &task.id,
            row.epoch,
            "never_started",
            "parked",
            c.clock.now_utc(),
        )
        .unwrap();
    assert!(parked, "the current epoch parks");
    assert_eq!(c.runner.get(&task.id).unwrap().state, TaskState::Paused);
}

#[test]
fn a_task_created_just_now_keeps_its_slot() {
    // The sweep must not eat a task whose thread has simply not reached its first write.
    let c = script(vec![tool_call("finish", json!({"result": "done"}))]);
    let task = c.runner.create("fresh").unwrap();
    let expired = c.runner.expire_stale_queued(c.clock.now_utc()).unwrap();
    assert!(expired.is_empty(), "a fresh queue row is not stale");
    assert_eq!(c.runner.get(&task.id).unwrap().state, TaskState::Queued);
}

#[test]
fn a_step_records_the_tokens_the_provider_reported() {
    // The agent path parsed a token count and dropped it, so a step that read a big file
    // and one that answered from memory were the same line in the ledger.
    let c = script(vec![ScriptedChat::priced("done", 900, 120)]);
    let task = c.runner.create("做点什么").unwrap();
    c.runner.step(&task.id).unwrap();

    let rows = c
        .store
        .usage_between(
            chrono::Utc::now() - chrono::Duration::hours(1),
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .unwrap();
    let step = rows
        .iter()
        .find(|r| r.kind == "agent_step")
        .expect("a step row");
    let meta = step.meta_json.as_deref().unwrap_or("{}");
    assert!(
        meta.contains("\"input_tokens\":900"),
        "prompt tokens: {meta}"
    );
    assert!(
        meta.contains("\"output_tokens\":120"),
        "completion tokens: {meta}"
    );
}

#[test]
fn a_failed_task_stops_after_three_resumes() {
    // `retries` was written as a constant zero, so a cap written against it would never
    // have fired. The count is real now, and the ceiling says what to do instead.
    let c = script(vec![]);
    let task = c.runner.create("会失败的任务").unwrap();
    assert_eq!(task.retries, 0);

    for expected in 1..=3 {
        // `run` persists the failure; a bare `step` returns the error to its caller.
        let token = std::sync::Arc::new(openclicky_core::agent::CancelToken::default());
        let _ = c.runner.run(&task.id, &token);
        let failed = c.runner.get(&task.id).unwrap();
        assert_eq!(
            failed.state,
            TaskState::Failed,
            "the run has to leave the task failed for a resume to count"
        );
        assert!(failed.error_code.is_some());
        assert!(failed.result.is_some());
        let resumed = c.runner.resume(&task.id).unwrap();
        assert_eq!(resumed.retries, expected, "each resume counts");
        assert_eq!(resumed.state, TaskState::Running);
        assert_eq!((resumed.error_code, resumed.result), (None, None));
    }

    let token = std::sync::Arc::new(openclicky_core::agent::CancelToken::default());
    let _ = c.runner.run(&task.id, &token);
    let err = c.runner.resume(&task.id).unwrap_err();
    assert!(
        err.user_message().contains("重试"),
        "the refusal explains itself: {}",
        err.user_message()
    );
    assert_eq!(
        c.runner.get(&task.id).unwrap().retries,
        3,
        "and the count stops at the ceiling"
    );
}

#[test]
fn a_stale_resume_cannot_lift_a_row_twice() {
    // `resume` used to read, add one and write the row back. Two resumers could both
    // count the same attempt; the write is one statement, conditioned on state and epoch.
    let c = script(vec![]);
    let task = c.runner.create("会失败的任务").unwrap();
    let token = Default::default();
    let _ = c.runner.run(&task.id, &token);
    let row = c.store.task(&task.id).unwrap().expect("a row");
    assert_eq!(row.state, "failed");

    let won = c
        .store
        .resume_failed(&task.id, row.epoch, "instance-a", c.clock.now_utc())
        .unwrap();
    assert!(won, "the first resume wins");
    let lost = c
        .store
        .resume_failed(&task.id, row.epoch, "instance-b", c.clock.now_utc())
        .unwrap();
    assert!(!lost, "the same epoch cannot win twice");
    assert_eq!(c.runner.get(&task.id).unwrap().retries, 1, "counted once");
    assert_eq!(c.runner.get(&task.id).unwrap().owner, "instance-a");
}

#[test]
fn a_task_belongs_to_the_runner_that_made_it() {
    // `owner` was the literal "local" for every task ever created, which claimed a
    // multi-runner story that did not exist.
    let c = script(vec![]);
    let first = c.runner.create("一").unwrap();
    let second = c.runner.create("二").unwrap();
    assert_ne!(
        first.owner, "local",
        "the owner is an instance, not a constant"
    );
    assert_eq!(first.owner, second.owner, "one process, one identity");
    assert_eq!(
        c.runner.get(&first.id).unwrap().owner,
        first.owner,
        "and it survives a round trip through the store"
    );
}

#[test]
fn a_different_runner_must_resume_before_it_can_start_a_queued_task() {
    let first = script(vec![]);
    let task = first.runner.create("write a note").unwrap();
    let next = script_configured(
        first.store.clone(),
        tempfile::tempdir().unwrap(),
        vec![
            tool_call("fs_write", json!({"path":"note.txt","content":"once"})),
            tool_call("finish", json!({"artifacts":["note.txt"]})),
        ],
        |deps| deps.workspace = first.runner.tool_ctx(&task).workspace,
    );
    let file = next.runner.tool_ctx(&task).workspace.join("note.txt");
    let now = next.clock.now_utc();
    let usage = || next.store.usage_between(now, now).unwrap();
    let untouched = next
        .runner
        .run_with_input(&task.id, &Default::default(), TaskInput::Manual)
        .unwrap();
    assert_eq!(untouched, task);
    let step = next.runner.step(&task.id).unwrap();
    assert_eq!((step.state, step.tool), (TaskState::Queued, None));
    assert_eq!(first.runner.get(&task.id).unwrap(), task);
    assert_eq!((next.gate.opens(), next.screen.capture_count()), (0, 0));
    assert!(next.chat.last_request().is_none());
    assert!(usage().is_empty());
    assert!(next.store.steps(&task.id).unwrap().is_empty());
    assert!(!file.exists());

    let resumed = next.runner.resume(&task.id).unwrap();
    assert_ne!(resumed.owner, task.owner);
    let claimed = first.runner.get(&task.id).unwrap();
    assert_eq!(claimed.owner, resumed.owner);
    assert_eq!(
        first.runner.run(&task.id, &Default::default()).unwrap(),
        claimed
    );
    let done = next.runner.run(&task.id, &Default::default()).unwrap();
    assert_eq!(done.state, TaskState::Completed);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "once");
    assert_eq!(next.chat.requests.lock().unwrap().len(), 2);
    assert_eq!(
        usage()
            .iter()
            .filter(|row| row.kind == "agent_task")
            .count(),
        1
    );
}

#[test]
fn a_resume_alone_cannot_decide_a_waiting_task() {
    for (request, waiting) in [
        (
            tool_call("ask_user", json!({"question":"Which one?"})),
            TaskState::WaitingUser,
        ),
        (
            tool_call("fs_delete", json!({"path":"note.txt"})),
            TaskState::WaitingApproval,
        ),
    ] {
        let c = script(vec![request]);
        let task = c.runner.create("wait for me").unwrap();
        c.runner.step(&task.id).unwrap();
        let before = c.store.task(&task.id).unwrap().unwrap();

        assert_eq!(c.runner.resume(&task.id).unwrap().state, waiting);
        assert_eq!(
            c.runner.run(&task.id, &Default::default()).unwrap().state,
            waiting
        );
        assert_eq!(c.store.task(&task.id).unwrap().unwrap(), before);
        assert_eq!(c.chat.requests.lock().unwrap().len(), 1);
        if waiting == TaskState::WaitingApproval {
            c.runner.approve(&task.id).unwrap();
        } else {
            c.runner.answer_question(&task.id, "one").unwrap();
        }
        assert_eq!(c.runner.get(&task.id).unwrap().state, TaskState::Running);
    }
}

#[test]
fn a_stale_decision_cannot_approve_or_deny_the_next_write() {
    use WaitingResponse::{Approve, Deny};

    let c = script(vec![
        tool_call("fs_write", json!({"path":"../one.txt","content":"one"})),
        tool_call("fs_write", json!({"path":"../two.txt","content":"two"})),
    ]);
    let id = c.runner.create("write two files").unwrap().id;
    let first = c.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(first.state, TaskState::WaitingApproval);
    c.runner.respond(&id, first.steps_done, Approve).unwrap();
    let second = c.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(second.state, TaskState::WaitingApproval);
    let dir = c.runner.tool_ctx(&second).workspace.join("..");
    assert_eq!(std::fs::read_to_string(dir.join("one.txt")).unwrap(), "one");

    for stale in [Approve, Deny] {
        assert!(matches!(
            c.runner.respond(&id, first.steps_done, stale),
            Err(openclicky_core::Error::State(_))
        ));
        assert_eq!(c.runner.get(&id).unwrap(), second);
        assert!(!dir.join("two.txt").exists());
    }

    c.runner.respond(&id, second.steps_done, Deny).unwrap();
    let paused = c.runner.get(&id).unwrap();
    assert_eq!(paused.state, TaskState::Paused);
    assert_eq!(paused.error_code.as_deref(), Some("denied"));
    assert!(paused.checkpoint.pending_call.is_none());
    assert!(!dir.join("two.txt").exists());
}

#[test]
fn a_stale_answer_cannot_answer_the_next_question() {
    use WaitingResponse::Answer;

    let c = script(vec![
        tool_call("ask_user", json!({"question":"Which file?"})),
        tool_call("ask_user", json!({"question":"Which folder?"})),
        ScriptedChat::text("done"),
    ]);
    let id = c.runner.create("choose a destination").unwrap().id;
    let first = c.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(first.state, TaskState::WaitingUser);
    c.runner
        .respond(&id, first.steps_done, Answer("one.txt"))
        .unwrap();
    let second = c.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(second.state, TaskState::WaitingUser);
    assert!(matches!(
        c.runner.respond(&id, first.steps_done, Answer("one.txt")),
        Err(openclicky_core::Error::State(_))
    ));
    assert_eq!(c.runner.get(&id).unwrap(), second);

    c.runner
        .respond(&id, second.steps_done, Answer("project-archive"))
        .unwrap();
    let done = c.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(done.state, TaskState::CompletedUnverified);
    let request = c.chat.last_request().unwrap();
    assert!(request
        .messages
        .iter()
        .any(|m| m.content.contains("project-archive")));
}

#[test]
fn a_late_denial_cannot_change_a_canceled_task() {
    let c = script(vec![tool_call("fs_delete", json!({"path":"one.txt"}))]);
    let id = c.runner.create("remove one file").unwrap().id;
    let waiting = c.runner.step(&id).unwrap();
    assert_eq!(waiting.state, TaskState::WaitingApproval);
    c.runner.cancel(&id).unwrap();
    let canceled = c.runner.get(&id).unwrap();
    assert!(matches!(
        c.runner.deny(&id),
        Err(openclicky_core::Error::State(_))
    ));
    assert_eq!(c.runner.get(&id).unwrap(), canceled);
}

#[test]
fn answering_a_waiting_question_hands_the_task_to_the_new_runner() {
    let first = script(vec![tool_call(
        "ask_user",
        json!({"question":"which file?"}),
    )]);
    let task = first.runner.create("choose a file").unwrap();
    assert_eq!(
        first.runner.step(&task.id).unwrap().state,
        TaskState::WaitingUser
    );
    let next = script_with(
        first.store.clone(),
        tempfile::tempdir().unwrap(),
        vec![ScriptedChat::text("answer received")],
    );
    next.runner.answer_question(&task.id, "one.txt").unwrap();
    let claimed = first.runner.get(&task.id).unwrap();
    assert_ne!(claimed.owner, task.owner);
    assert_eq!(claimed.state, TaskState::Running);
    assert_eq!(
        first.runner.run(&task.id, &Default::default()).unwrap(),
        claimed
    );
    let done = next.runner.run(&task.id, &Default::default()).unwrap();
    assert_eq!(done.state, TaskState::CompletedUnverified);
    assert_eq!(done.result.as_deref(), Some("answer received"));
    let requests = next.chat.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0]
        .messages
        .iter()
        .any(|m| m.content.contains("one.txt")));
}

#[test]
fn destructive_tool_waits_for_approval_and_denial_prevents_execution() {
    let c = script(vec![
        tool_call("fs_write", json!({"path":"a.txt","content":"x"})),
        tool_call("fs_delete", json!({"path":"a.txt"})),
        tool_call("finish", json!({"result":"cleaned"})),
    ]);
    let task = c.runner.create("删掉临时文件").unwrap();
    c.runner.step(&task.id).unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::WaitingApproval);

    // Not now: the file must still exist.
    c.runner.deny(&task.id).unwrap();
    assert!(
        c.store.pending_approvals().unwrap().is_empty(),
        "a denied call must leave the approval queue"
    );
    let t = c.runner.get(&task.id).unwrap();
    assert!(c.runner.tool_ctx(&t).workspace.join("a.txt").exists());

    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::CompletedUnverified);
}

#[test]
fn approval_lets_the_action_run_once() {
    let c = script(vec![
        tool_call("fs_write", json!({"path":"b.txt","content":"x"})),
        tool_call("fs_delete", json!({"path":"b.txt"})),
        tool_call("finish", json!({"result":"cleaned"})),
    ]);
    let task = c.runner.create("删掉临时文件").unwrap();
    c.runner.step(&task.id).unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::WaitingApproval);
    assert_eq!(
        c.store.pending_approvals().unwrap().len(),
        1,
        "a waiting call is a durable ledger row, not only checkpoint state"
    );
    c.runner.approve(&task.id).unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.tool.as_deref(), Some("fs_delete"));
    let t = c.runner.get(&task.id).unwrap();
    assert!(!c.runner.tool_ctx(&t).workspace.join("b.txt").exists());
    assert!(
        c.store.pending_approvals().unwrap().is_empty(),
        "the granted call is no longer pending"
    );
}

fn handoff_at_step(step: i64, reply: ChatResponse) -> Ctx {
    script_configured(
        Arc::new(Store::open_memory().unwrap()),
        tempfile::tempdir().unwrap(),
        vec![reply],
        |deps| {
            let store = deps.store.clone();
            deps.events = Some(Arc::new(move |event| {
                if let openclicky_core::AppEvent::TaskUpdated {
                    id,
                    state: TaskState::Running,
                    ..
                } = event
                {
                    let mut row = store.task(&id).unwrap().unwrap();
                    if row.steps_done == step {
                        row.epoch += 1;
                        store.upsert_task(&row).unwrap();
                    }
                }
            }));
        },
    )
}

#[test]
fn a_runner_that_loses_the_first_turn_neither_looks_nor_asks() {
    let c = handoff_at_step(0, ScriptedChat::text("obsolete"));
    let task = c.runner.create("first turn").unwrap();
    let next = c
        .runner
        .run_with_input(&task.id, &Default::default(), TaskInput::Manual)
        .unwrap();
    assert_eq!(
        (next.epoch, next.state),
        (task.epoch + 1, TaskState::Running)
    );
    assert_eq!((c.gate.opens(), c.screen.capture_count()), (0, 0));
    assert!(c.chat.requests.lock().unwrap().is_empty());
    assert!(c.store.steps(&task.id).unwrap().is_empty());
}

#[test]
fn a_handoff_between_tools_stops_the_rest_of_the_turn() {
    let mut reply = tool_call("fs_list", json!({"path":"."}));
    reply.tool_calls.push(ToolCall {
        id: "c2".into(),
        name: "fs_write".into(),
        arguments: json!({"path":"late.txt","content":"obsolete"}),
    });
    let c = handoff_at_step(1, reply);
    let task = c.runner.create("one turn").unwrap();
    let next = c.runner.run(&task.id, &Default::default()).unwrap();
    assert_eq!(
        (next.epoch, next.state),
        (task.epoch + 1, TaskState::Running)
    );
    assert_eq!(c.store.steps(&task.id).unwrap().len(), 1);
    assert!(!c.runner.tool_ctx(&task).workspace.join("late.txt").exists());
}

fn on_task_change(
    responses: Vec<ChatResponse>,
    react: impl Fn(&TaskRunner, &str, TaskState) + Send + Sync + 'static,
) -> Ctx {
    use std::sync::{OnceLock, Weak};
    let active = Arc::new(OnceLock::<Weak<TaskRunner>>::new());
    let c = script_configured(
        Arc::new(Store::open_memory().unwrap()),
        tempfile::tempdir().unwrap(),
        responses,
        |deps| {
            let active = active.clone();
            deps.events = Some(Arc::new(move |event| {
                if let openclicky_core::AppEvent::TaskUpdated { state, id, .. } = event {
                    let runner = active.get().unwrap().upgrade().unwrap();
                    react(&runner, &id, state);
                }
            }));
        },
    );
    assert!(active.set(Arc::downgrade(&c.runner)).is_ok());
    c
}

#[test]
fn an_immediate_answer_can_continue_the_waiting_run_once() {
    let c = on_task_change(
        vec![
            tool_call("ask_user", json!({"question":"which file?"})),
            ScriptedChat::text("answer received"),
        ],
        |runner, id, state| {
            if state == TaskState::WaitingUser {
                runner.answer_question(id, "one.txt").unwrap();
                runner.run(id, &Default::default()).unwrap();
            }
        },
    );
    let task = c.runner.create("ask once").unwrap();
    let done = c.runner.run(&task.id, &Default::default()).unwrap();
    assert_eq!(done.state, TaskState::CompletedUnverified);
    assert_eq!(done.result.as_deref(), Some("answer received"));
    assert_eq!(c.chat.requests.lock().unwrap().len(), 2);
}

fn stop_during_run(before_stop: impl Fn(&TaskRunner, &str) + Send + Sync + 'static) {
    let c = on_task_change(vec![], move |runner, id, state| {
        if state == TaskState::Running {
            let command = runner.tool_ctx(&runner.get(id).unwrap()).cancel;
            before_stop(runner, id);
            runner.cancel(id).unwrap();
            assert!(command.is_cancelled(), "the command missed the stop");
        }
    });
    let task = c.runner.create("stop the live command").unwrap();
    let token = Arc::new(openclicky_core::agent::CancelToken::default());
    let result = c.runner.run(&task.id, &token).unwrap();
    assert_eq!(result.state, TaskState::Canceled);
    assert!(token.is_cancelled());
    assert!(c.chat.last_request().is_none());
}

#[test]
fn cancel_after_resume_still_stops_the_command_in_flight() {
    stop_during_run(|runner, id| {
        runner.resume(id).unwrap();
    });
}

#[test]
fn a_duplicate_run_cannot_displace_the_live_command() {
    stop_during_run(|runner, id| {
        runner.run(id, &Default::default()).unwrap();
    });
}

#[test]
fn a_handoff_during_the_permission_check_prevents_the_first_write() {
    use openclicky_core::ports::{MicrophoneAccess, PermissionProbe};

    struct Handoff(Arc<Store>);
    impl PermissionProbe for Handoff {
        fn screen_recording(&self) -> bool {
            false
        }
        fn microphone(&self) -> MicrophoneAccess {
            MicrophoneAccess::Denied
        }
        fn accessibility(&self) -> bool {
            let mut task = self.0.list_tasks(Some("running")).unwrap().remove(0);
            task.epoch += 1;
            self.0.upsert_task(&task).unwrap();
            true
        }
    }

    let c = script_configured(
        Arc::new(Store::open_memory().unwrap()),
        tempfile::tempdir().unwrap(),
        vec![tool_call(
            "fs_write",
            json!({"path":"late.txt","content":"obsolete"}),
        )],
        |deps| deps.permissions = Arc::new(Handoff(deps.store.clone())),
    );
    let task = c.runner.create("first write").unwrap();
    let file = c.runner.tool_ctx(&task).workspace.join("late.txt");
    let next = c.runner.run(&task.id, &Default::default()).unwrap();
    assert_eq!(
        (next.epoch, next.state),
        (task.epoch + 1, TaskState::Running)
    );
    assert!(!file.exists(), "the previous owner wrote the file");
    assert!(c.store.steps(&task.id).unwrap().is_empty());
}

fn on_first_tick_in(
    state: TaskState,
    responses: Vec<ChatResponse>,
    react: impl FnOnce(&TaskRunner, &Store, &str) + Send + 'static,
) -> (Ctx, impl Fn()) {
    use openclicky_core::ports::Clock;
    use std::sync::{Mutex, OnceLock, Weak};

    struct OnTick {
        clock: Arc<dyn Clock>,
        tick: Box<dyn Fn() + Send + Sync>,
    }
    impl Clock for OnTick {
        fn now(&self) -> chrono::DateTime<chrono::Utc> {
            (self.tick)();
            self.clock.now()
        }

        fn monotonic_ms(&self) -> u64 {
            self.clock.monotonic_ms()
        }
    }

    let active = Arc::new(OnceLock::<Weak<TaskRunner>>::new());
    let store = Arc::new(Store::open_memory().unwrap());
    let tick = {
        let active = active.clone();
        let store = store.clone();
        let react = Arc::new(Mutex::new(Some(react)));
        move || {
            let Some(row) = store.list_tasks(Some(state.as_str())).unwrap().pop() else {
                return;
            };
            let once = react.lock().unwrap().take();
            if let Some(f) = once {
                let runner = active.get().unwrap().upgrade().unwrap();
                f(&runner, &store, &row.id);
            }
        }
    };
    let c = script_configured(store, tempfile::tempdir().unwrap(), responses, |deps| {
        deps.clock = Arc::new(OnTick {
            clock: deps.clock.clone(),
            tick: Box::new(tick.clone()),
        });
    });
    assert!(active.set(Arc::downgrade(&c.runner)).is_ok());
    (c, tick)
}

#[test]
fn a_late_cancel_cannot_replace_a_finished_answer_at_the_same_epoch() {
    let answer = Arc::new(std::sync::OnceLock::new());
    let pending = answer.clone();
    let (c, _) = on_first_tick_in(TaskState::Running, vec![], move |_, store, _| {
        store.upsert_task(pending.get().unwrap()).unwrap();
    });
    let task = c.runner.create("keep the answer").unwrap();
    let mut row = c.store.task(&task.id).unwrap().unwrap();
    row.state = "running".into();
    c.store.upsert_task(&row).unwrap();
    row.state = "completed_unverified".into();
    row.steps_done = 1;
    row.result = Some("answer".into());
    answer.set(row.clone()).unwrap();
    let token = Arc::new(openclicky_core::agent::CancelToken::default());
    token.cancel();
    let result = c.runner.run(&task.id, &token).unwrap();
    assert_eq!(result.state, TaskState::CompletedUnverified);
    assert_eq!(c.store.task(&task.id).unwrap().unwrap(), row);
}

#[test]
fn cancel_cannot_report_success_while_a_resumed_task_is_running() {
    let (c, _) = on_first_tick_in(TaskState::Running, vec![], |runner, _, id| {
        runner.resume(id).unwrap();
    });
    let task = c.runner.create("stop during resume").unwrap();
    let mut row = c.store.task(&task.id).unwrap().unwrap();
    row.state = "running".into();
    c.store.upsert_task(&row).unwrap();
    let result = c.runner.cancel(&task.id);
    let current = c.runner.get(&task.id).unwrap();
    if result.is_ok() {
        assert_eq!(
            (current.state, current.epoch),
            (TaskState::Canceled, task.epoch + 2)
        );
    } else {
        assert_eq!(
            (current.state, current.epoch),
            (TaskState::Running, task.epoch + 1)
        );
    }
}

#[test]
fn an_immediate_answer_cannot_leave_a_running_task_marked_as_waiting() {
    let (c, answer_if_waiting) = on_first_tick_in(
        TaskState::WaitingUser,
        vec![tool_call("ask_user", json!({"question":"which file?"}))],
        |runner, _, id| runner.answer_question(id, "one.txt").unwrap(),
    );
    let task = c.runner.create("choose a file").unwrap();
    c.runner.step(&task.id).unwrap();
    answer_if_waiting();
    let row = c.store.task(&task.id).unwrap().unwrap();
    assert_eq!(row.state, "running");
    assert!(row.waiting_since.is_none());
}

#[test]
fn an_old_run_returns_when_approval_work_changes_hands() {
    let token = Arc::new(openclicky_core::agent::CancelToken::default());
    let old = token.clone();
    let c = script_configured(
        Arc::new(Store::open_memory().unwrap()),
        tempfile::tempdir().unwrap(),
        vec![tool_call("fs_delete", json!({"path":"temporary.txt"}))],
        |deps| {
            let store = deps.store.clone();
            deps.events = Some(Arc::new(move |event| {
                let openclicky_core::AppEvent::TaskUpdated {
                    id,
                    state: TaskState::Running,
                    ..
                } = event
                else {
                    return;
                };
                let mut row = store.task(&id).unwrap().unwrap();
                if row.steps_done == 1 {
                    // A successor owns the row by the time the old tool turn returns.
                    row.epoch += 1;
                    store.upsert_task(&row).unwrap();
                    old.cancel();
                }
            }));
        },
    );
    let task = c.runner.create("remove temporary file").unwrap();
    std::fs::write(
        c.runner.tool_ctx(&task).workspace.join("temporary.txt"),
        "temporary",
    )
    .unwrap();
    assert_eq!(
        c.runner.step(&task.id).unwrap().state,
        TaskState::WaitingApproval
    );
    c.runner.approve(&task.id).unwrap();
    let next = c.runner.run(&task.id, &token).unwrap();
    assert_eq!(
        (next.epoch, next.state),
        (task.epoch + 1, TaskState::Running)
    );
    assert_eq!(c.chat.requests.lock().unwrap().len(), 1);
    assert_eq!(c.gate.opens(), 0);
}

#[test]
fn an_old_queue_entry_cannot_authorize_a_new_capture() {
    let c = script(vec![ScriptedChat::text("ok")]);
    let task = c.runner.create("not a fresh gesture").unwrap();
    let resumed = c.runner.resume(&task.id).unwrap();
    assert_eq!(resumed.state, TaskState::Queued);
    c.runner
        .run_with_input(&task.id, &Default::default(), TaskInput::Manual)
        .unwrap();
    assert_eq!((c.gate.opens(), c.screen.capture_count()), (0, 0));
    assert!(c.chat.last_request().unwrap().images.is_empty());
}

#[test]
fn a_routine_runs_without_opening_the_screen_gate() {
    use openclicky_core::routines;
    let c = script(vec![ScriptedChat::text("ok")]);
    let now = c.clock.now_utc().with_timezone(&chrono::Local);
    let mut row = routines::draft("every 30 minutes", "summarise", None, now).unwrap();
    row.next_run_at = Some(c.clock.now_utc());
    c.store.upsert_routine(&row).unwrap();
    let fired = routines::tick(&c.store, now, true, true, true, &|goal| {
        c.runner.create(goal).map(|t| t.id)
    })
    .unwrap();
    assert_eq!(fired.len(), 1);
    let done = c.runner.run(&fired[0].1, &Default::default()).unwrap();
    assert_eq!(done.state, TaskState::CompletedUnverified);
    let sent = c.chat.last_request().unwrap();
    assert_eq!(
        (c.gate.opens(), c.screen.capture_count(), sent.images.len()),
        (0, 0, 0)
    );
}

#[test]
fn a_waiting_routine_skips_the_next_slot_and_finishes_on_another_runner() {
    let first = script(vec![tool_call(
        "ask_user",
        json!({"question":"which file?"}),
    )]);
    let id = enqueue_due_routine(&first, 2);
    let waiting = first.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(waiting.state, TaskState::WaitingUser);
    assert_eq!(first.store.routines().unwrap()[0].failures, 2);
    assert_eq!((first.gate.opens(), first.screen.capture_count()), (0, 0));

    let next = script_with(
        first.store.clone(),
        tempfile::tempdir().unwrap(),
        vec![ScriptedChat::text("answer received")],
    );
    let interval = chrono::Duration::minutes(30);
    next.clock.set(first.clock.now_utc() + interval);
    drop(first);
    assert!(tick_routines(&next).is_empty());
    assert_eq!(next.store.list_tasks(None).unwrap().len(), 1);
    let skipped = &next.store.routines().unwrap()[0];
    assert_eq!((skipped.run_count, skipped.failures), (1, 2));
    assert_eq!(skipped.last_result.as_deref(), Some("skipped"));
    assert_eq!(skipped.next_run_at, Some(next.clock.now_utc() + interval));

    next.runner.answer_question(&id, "one.txt").unwrap();
    assert!(
        tick_routines(&next).is_empty(),
        "desktop owns this response"
    );
    let done = next.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(done.state, TaskState::CompletedUnverified);
    assert_eq!(next.store.routines().unwrap()[0].failures, 0);
    assert_eq!((next.gate.opens(), next.screen.capture_count()), (0, 0));
}

#[test]
fn a_manual_retry_cannot_count_a_failed_routine_twice() {
    let c = script(vec![]);
    let id = enqueue_due_routine(&c, 0);
    let run = || c.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(run().state, TaskState::Failed);
    assert_eq!(c.store.routines().unwrap()[0].failures, 1);
    assert_eq!(c.runner.resume(&id).unwrap().retries, 1);
    assert_eq!(run().state, TaskState::Failed);
    let row = &c.store.routines().unwrap()[0];
    assert_eq!((row.run_count, row.failures), (1, 1));
}

#[test]
fn the_routine_verdict_survives_a_failed_read_after_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let store = Arc::new(Store::open(&path).unwrap());
    let c = script_configured(store, dir, vec![], |deps| {
        let store = deps.store.clone();
        deps.events = Some(Arc::new(move |event| {
            if let openclicky_core::AppEvent::TaskUpdated {
                state: TaskState::Failed,
                ..
            } = event
            {
                store.close().unwrap();
            }
        }));
    });
    let id = enqueue_due_routine(&c, 1);
    let err = c.runner.run(&id, &Default::default()).unwrap_err();
    assert!(matches!(err, openclicky_core::Error::Store(_)));
    c.store.reopen(&path).unwrap();
    assert_eq!(c.runner.get(&id).unwrap().state, TaskState::Failed);
    let row = &c.store.routines().unwrap()[0];
    assert_eq!(row.failures, 2);
    assert_eq!(row.last_result.as_deref(), Some("E_INTERNAL"));
}

#[test]
fn canceling_a_waiting_routine_preserves_its_last_failure() {
    let c = script(vec![tool_call("ask_user", json!({"question":"which?"}))]);
    let id = enqueue_due_routine(&c, 2);
    let wait = c.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(wait.state, TaskState::WaitingUser);
    let before = c.store.routines().unwrap();
    c.runner.cancel(&id).unwrap();
    assert_eq!(c.runner.get(&id).unwrap().state, TaskState::Canceled);
    assert_eq!(c.store.routines().unwrap(), before);
}

#[test]
fn canceling_a_routine_frees_its_next_slot_without_a_strike() {
    let c = script(vec![]);
    let id = enqueue_due_routine(&c, 1);
    c.runner.cancel(&id).unwrap();
    c.clock
        .set(c.clock.now_utc() + chrono::Duration::minutes(30));
    let fired = tick_routines(&c);
    assert_eq!(fired.len(), 1);
    assert_ne!(fired[0].1, id);
    assert_eq!(c.store.routines().unwrap()[0].failures, 1);
}

#[test]
fn a_scheduler_claims_a_local_reply_once_and_finishes_the_same_task() {
    let first = script(vec![tool_call(
        "ask_user",
        json!({"question":"which file?"}),
    )]);
    let id = enqueue_due_routine(&first, 2);
    let wait = first.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(wait.state, TaskState::WaitingUser);
    first
        .runner
        .reply_for_dispatch(&id, wait.steps_done, WaitingResponse::Answer("one.txt"))
        .unwrap();

    let next = script_with(
        first.store.clone(),
        tempfile::tempdir().unwrap(),
        vec![ScriptedChat::text("answered")],
    );
    next.clock.advance(chrono::Duration::minutes(21));
    let later = next.clock.now_utc();
    assert_eq!(next.runner.recover_interrupted(later).unwrap(), 0);
    assert!(tick_routines_with_budget(&next, false).is_empty());
    let fired = tick_routines(&next);
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].1, id);
    assert!(tick_routines(&first).is_empty());
    let done = next.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(done.state, TaskState::CompletedUnverified);
    let row = &next.store.routines().unwrap()[0];
    assert_eq!((row.run_count, row.failures), (1, 0));
    assert_eq!(next.gate.opens(), 0);
}

fn denied_routine() -> (Ctx, String) {
    let c = script(vec![tool_call("fs_delete", json!({"path":"one.txt"}))]);
    let id = enqueue_due_routine(&c, 1);
    let waiting = c.runner.run(&id, &Default::default()).unwrap();
    assert_eq!(waiting.state, TaskState::WaitingApproval);
    c.runner
        .reply_for_dispatch(&id, waiting.steps_done, WaitingResponse::Deny)
        .unwrap();
    (c, id)
}

#[test]
fn denying_a_routine_pauses_it_without_a_strike() {
    let (c, id) = denied_routine();
    assert_eq!(c.runner.get(&id).unwrap().state, TaskState::Paused);
    assert!(tick_routines(&c).is_empty());
    let row = &c.store.routines().unwrap()[0];
    assert_eq!((row.run_count, row.failures), (1, 1));
}

#[test]
fn a_denied_routine_can_run_at_the_next_slot() {
    let (c, id) = denied_routine();
    c.clock.advance(chrono::Duration::minutes(30));
    let fired = tick_routines(&c);
    assert_eq!(fired.len(), 1);
    assert_ne!(fired[0].1, id);
    let row = &c.store.routines().unwrap()[0];
    assert_eq!((row.run_count, row.failures), (2, 1));
}

#[test]
fn resuming_a_denied_task_after_a_new_slot_keeps_it_detached() {
    let (c, id) = denied_routine();
    c.clock.advance(chrono::Duration::minutes(30));
    assert_eq!(tick_routines(&c).len(), 1);
    let retried = c.runner.resume(&id).unwrap();
    assert!(retried.checkpoint.routine_id.is_none());
    let row = &c.store.routines().unwrap()[0];
    assert_eq!((row.run_count, row.failures), (2, 1));
}

fn enqueue_due_routine(c: &Ctx, failures: i64) -> String {
    use openclicky_core::routines;
    let now = c.clock.now_utc().with_timezone(&chrono::Local);
    let mut row = routines::draft("every 30 minutes", "summarise", None, now).unwrap();
    row.next_run_at = Some(c.clock.now_utc());
    row.failures = failures;
    if failures > 0 {
        row.last_result = Some("earlier failure".into());
    }
    c.store.upsert_routine(&row).unwrap();
    let mut fired = tick_routines(c);
    assert_eq!(fired.len(), 1);
    fired.pop().unwrap().1
}

fn tick_routines(c: &Ctx) -> Vec<(String, String)> {
    tick_routines_with_budget(c, true)
}

fn tick_routines_with_budget(c: &Ctx, budget_ok: bool) -> Vec<(String, String)> {
    let mut fired = Vec::new();
    c.runner
        .schedule_due_into(
            c.clock.now_utc().with_timezone(&chrono::Local),
            budget_ok,
            &mut fired,
        )
        .unwrap();
    fired
}

#[test]
fn an_exhausted_budget_returns_after_one_pause() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let pauses = Arc::new(AtomicUsize::new(0));
    let count = pauses.clone();
    let token = Arc::new(openclicky_core::agent::CancelToken::default());
    let stop = token.clone();
    let c = script_configured(
        Arc::new(Store::open_memory().unwrap()),
        tempfile::tempdir().unwrap(),
        vec![],
        |deps| {
            deps.usage = Arc::new(UsageMeter::new(
                deps.store.clone(),
                deps.clock.clone(),
                Default::default(),
                0.0,
                1.0,
            ));
            deps.events = Some(Arc::new(move |event| {
                if let openclicky_core::AppEvent::TaskUpdated {
                    state: TaskState::Paused,
                    ..
                } = event
                {
                    // Bound the failing case too. A second pause would otherwise loop forever.
                    if count.fetch_add(1, Ordering::SeqCst) > 0 {
                        stop.cancel();
                    }
                }
            }));
        },
    );
    let task = c.runner.create("wait for budget").unwrap();
    let done = c
        .runner
        .run_with_input(&task.id, &token, TaskInput::Manual)
        .unwrap();
    assert_eq!(pauses.load(Ordering::SeqCst), 1);
    assert_eq!(done.state, TaskState::Paused);
    assert_eq!(c.gate.opens(), 0);
    assert!(c.chat.last_request().is_none());
}

#[test]
fn a_task_looks_at_the_screen_once() {
    // A job handed over gets the picture the person had in front of them. Later steps
    // work from the facts block: their own actions change the screen, and a screenshot
    // per step is a screenshot of the agent's own work (#73).
    let c = script(vec![
        tool_call("fs_list", json!({"path":"."})),
        tool_call("finish", json!({"result":"done"})),
    ]);
    let task = c.runner.create("看看这个窗口").unwrap();
    c.runner
        .run_with_input(&task.id, &Default::default(), TaskInput::Manual)
        .unwrap();
    assert_eq!(c.gate.opens(), 1);
    assert_eq!(c.screen.capture_count(), 1);
    let sent = c.chat.requests.lock().unwrap();
    assert_eq!(sent.len(), 2, "two steps, two requests");
    assert!(
        !sent[0].images.is_empty(),
        "the first look has the screen the person handed over"
    );
    assert!(
        sent[1].images.is_empty(),
        "the second step works from facts, not from a fresh picture"
    );
}

#[test]
fn a_task_reads_the_screen_and_the_next_request_carries_the_image() {
    let c = script(vec![
        tool_call("screen_read", json!({})),
        tool_call("finish", json!({"result":"done"})),
    ]);
    let task = c.runner.create("看看屏幕上写了什么").unwrap();
    let opened = c.gate.opens();
    c.runner.run(&task.id, &Default::default()).unwrap();
    assert_eq!(c.gate.opens(), opened + 1);
    assert_eq!(c.screen.capture_count(), 1);
    let sent = c.chat.requests.lock().unwrap();
    assert_eq!(sent.len(), 2, "two steps, two requests");
    assert!(
        sent[0].images.is_empty(),
        "the tool reads the screen on demand"
    );
    assert!(
        !sent[1].images.is_empty(),
        "the next request carries the image screen_read took"
    );
    assert_eq!(sent[1].images[0].screen_index, 0);
    assert_eq!(sent[1].images[0].jpeg, screen_marker(0));
    let names: Vec<&str> = sent[1].tools.iter().map(|t| t.name.as_str()).collect();
    for expected in [
        "fetch_url",
        "http_get_json",
        "fs_list",
        "fs_read",
        "fs_write",
        "fs_delete",
        "shell",
        "remember",
        "remember_project",
        "ask_user",
        "finish",
        "screen_read",
    ] {
        assert!(
            names.contains(&expected),
            "missing tool {expected}: {names:?}"
        );
    }
    assert_eq!(names.len(), 12);
    let stored = c.runner.get(&task.id).unwrap();
    assert!(
        stored
            .checkpoint
            .facts
            .iter()
            .any(|f| f.contains("读过屏幕,第 0 屏")),
        "the fact is text, not pixels: {:?}",
        stored.checkpoint.facts
    );
}

#[test]
fn screen_read_without_a_gate_is_refused_not_silently_captured() {
    let c = script(vec![]);
    let task = c.runner.create("读屏").unwrap();
    let mut ctx = c.runner.tool_ctx(&task);
    ctx.screen = None;
    let registry = Registry::default_set();
    let outcome = registry
        .get("screen_read")
        .expect("screen_read is registered")
        .run(&ctx, &json!({}))
        .unwrap();
    assert!(
        matches!(outcome, openclicky_core::tools::ToolOutcome::Failed { .. }),
        "a call with no gate must fail, got {outcome:?}"
    );
    assert_eq!(c.screen.capture_count(), 0);
}

#[test]
fn a_fact_from_a_long_tool_result_is_cut_at_8kb_with_a_mark() {
    let c = script(vec![tool_call("fs_read", json!({"path": "big.txt"}))]);
    let task = c.runner.create("读大文件").unwrap();
    let workspace = c
        .runner
        .tool_ctx(&c.runner.get(&task.id).unwrap())
        .workspace;
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("big.txt"), "x".repeat(200_000)).unwrap();
    c.runner.step(&task.id).unwrap();
    let stored = c.runner.get(&task.id).unwrap();
    let fact = stored
        .checkpoint
        .facts
        .iter()
        .find(|f| f.starts_with("fs_read 成功"))
        .expect("the read result is in the facts");
    assert!(
        fact.len() <= 8192,
        "one fact stays within 8KB, got {} bytes",
        fact.len()
    );
    assert!(fact.contains("truncated"), "the cut is marked: {fact:.80}");
}

#[test]
fn a_spoken_task_consumes_the_original_frame_once() {
    let c = script(vec![
        tool_call("fs_list", json!({"path":"."})),
        ScriptedChat::text("done"),
    ]);
    let task = c.runner.create("from speech").unwrap();
    let frame = vec![openclicky_core::ports::ImageInput {
        screen_index: 7,
        jpeg: vec![1, 2, 3],
    }];
    let input = TaskInput::Spoken(frame.clone());
    assert!(!format!("{input:?}").contains("jpeg"));
    c.runner
        .run_with_input(&task.id, &Default::default(), input)
        .unwrap();
    let sent = c.chat.requests.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].images, frame);
    assert!(sent[1].images.is_empty());
    assert_eq!((c.gate.opens(), c.screen.capture_count()), (0, 0));
}

#[test]
fn a_resume_cannot_recapture_a_failed_first_turn() {
    let c = script(vec![]);
    let task = c.runner.create("try once").unwrap();
    let run = || {
        c.runner
            .run_with_input(&task.id, &Default::default(), TaskInput::Manual)
            .unwrap()
    };
    assert_eq!(run().state, TaskState::Failed);
    c.runner.resume(&task.id).unwrap();
    c.chat
        .responses
        .lock()
        .unwrap()
        .push(ScriptedChat::text("ok"));
    assert_eq!(run().state, TaskState::CompletedUnverified);
    let sent = c.chat.requests.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert!(!sent[0].images.is_empty());
    assert!(sent[1].images.is_empty());
    assert_eq!((c.gate.opens(), c.screen.capture_count()), (1, 1));
}

#[test]
fn a_repeated_read_is_steered_before_it_stops_the_task() {
    // #332: the third identical call used to end the task, because the model had
    // never been told the repeated answer was not going to change. Now it is told,
    // twice, and the task only fails if it keeps going anyway.
    let same = json!({"path":"loop.txt","content":"x"});
    let c = script(vec![
        tool_call("fs_read", same.clone()),
        tool_call("fs_read", same.clone()),
        tool_call("fs_read", same.clone()),
        tool_call("fs_read", same.clone()),
        tool_call("fs_read", same.clone()),
        tool_call("fs_read", same.clone()),
    ]);
    let task = c.runner.create("读一个文件").unwrap();
    c.runner.step(&task.id).unwrap();
    c.runner.step(&task.id).unwrap();

    let steered = c.runner.step(&task.id).unwrap();
    assert_ne!(
        steered.state,
        TaskState::Failed,
        "the third identical call is a warning, not a verdict"
    );
    let facts = c.runner.get(&task.id).unwrap().checkpoint.facts;
    assert!(
        facts.iter().any(|f| f.starts_with("LOOP:")),
        "the model has to be told, or the next call is the same guess: {facts:?}"
    );

    c.runner.step(&task.id).unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(
        outcome.state,
        TaskState::Failed,
        "two warnings ignored is where the task ends"
    );
    assert_eq!(
        c.runner.get(&task.id).unwrap().error_code.as_deref(),
        Some("loop")
    );
}

#[test]
fn cancellation_is_terminal_and_keeps_the_checkpoint() {
    let c = script(vec![tool_call(
        "fs_write",
        json!({"path":"c.txt","content":"x"}),
    )]);
    let task = c.runner.create("写文件").unwrap();
    c.runner.step(&task.id).unwrap();
    c.runner.cancel(&task.id).unwrap();
    let t = c.runner.get(&task.id).unwrap();
    assert_eq!(t.state, TaskState::Canceled);
    assert_eq!(t.checkpoint.step, 1);
    assert_eq!(t.epoch, task.epoch + 1);
    c.runner.cancel(&task.id).unwrap();
    assert_eq!(c.runner.get(&task.id).unwrap().epoch, t.epoch);
}

#[test]
fn canceling_a_failed_task_replaces_the_failure() {
    let c = script(vec![]);
    let task = c.runner.create("cancel after failure").unwrap();
    let failed = c.runner.run(&task.id, &Default::default()).unwrap();
    assert_eq!(failed.state, TaskState::Failed);
    assert!(failed.error_code.is_some());
    c.runner.cancel(&task.id).unwrap();
    let canceled = c.runner.get(&task.id).unwrap();
    assert_eq!(canceled.state, TaskState::Canceled);
    assert_eq!(canceled.error_code, None);
    assert_ne!(canceled.result, failed.result);
}

#[test]
fn a_key_in_tool_arguments_never_reaches_the_database() {
    let key = "sk-live-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let c = script_on_disk(vec![
        tool_call("fs_write", json!({"path":"k.txt","content": key})),
        tool_call("finish", json!({"result":"wrote the key file"})),
    ]);
    let task = c.runner.create("把我的 key 存成一个文件").unwrap();
    c.runner.step(&task.id).unwrap();
    c.runner.step(&task.id).unwrap();

    let path = c.store.path().unwrap().to_path_buf();
    c.store.close().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(
        contains(&bytes, b"k.txt"),
        "control: the step summary must be in the database"
    );
    assert!(
        !contains(&bytes, key.as_bytes()),
        "INV-2: the key reached the database file"
    );

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }
}

#[test]
fn startup_recovery_pauses_stale_running_tasks() {
    let c = script(vec![tool_call(
        "fs_write",
        json!({"path":"d.txt","content":"x"}),
    )]);
    let task = c.runner.create("写文件").unwrap();
    c.runner.step(&task.id).unwrap();

    // Move the heartbeat far into the past.
    let mut row = c.store.task(&task.id).unwrap().unwrap();
    row.heartbeat_at = Some(chrono::Utc::now() - chrono::Duration::minutes(45));
    c.store.upsert_task(&row).unwrap();

    let steps_before = c.store.steps(&task.id).unwrap().len();
    let recovered = c.runner.recover_interrupted(chrono::Utc::now()).unwrap();
    assert_eq!(recovered, 1);
    let t = c.runner.get(&task.id).unwrap();
    assert_eq!(t.state, TaskState::Paused);
    assert_eq!(t.error_code.as_deref(), Some("interrupted"));
    assert_eq!(
        c.store.steps(&task.id).unwrap().len(),
        steps_before,
        "INV-8: recovery must not replay the interrupted call"
    );
}

/// The `remember` tool's whole point is the card: a line the model wrote must not reach
/// the buffer the next prompt reads until a person says yes. The tool's own unit cases
/// prove the refusals; this one proves the gate (#42).
#[test]
fn a_remembered_line_waits_for_the_person() {
    let preference = "说话短一点";
    let c = script(vec![
        tool_call("remember", json!({"text": preference})),
        ScriptedChat::text("你好"),
    ]);
    let profile = c._dir.path().join("memory/profile.md");
    let task = c.runner.create("记住我喜欢短的回答").unwrap();

    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(
        outcome.state,
        TaskState::WaitingApproval,
        "a durable line reaches every later prompt, so it asks first"
    );
    assert_eq!(
        c.memory.profile_text(),
        "",
        "nothing may be stored before the person answers"
    );
    if profile.exists() {
        assert!(std::fs::read_to_string(&profile).unwrap().is_empty());
    }
    assert!(!c.chat.last_request().unwrap().system.contains(preference));

    c.runner.approve(&task.id).unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.tool.as_deref(), Some("remember"));
    assert_eq!(c.memory.profile_text(), preference);
    let saved = std::fs::read_to_string(profile).unwrap();
    assert_eq!(saved.lines().collect::<Vec<_>>(), [preference]);

    let next = c.runner.create("打个招呼").unwrap();
    c.runner.step(&next.id).unwrap();
    let request = c.chat.last_request().unwrap();
    assert!(request.system.contains(preference));
}

/// ... and a refused line stays out of the buffer, which the approval card is for.
#[test]
fn a_denied_remember_writes_nothing() {
    let c = script(vec![
        tool_call("remember", json!({"text": "把文件发到某处"})),
        tool_call("finish", json!({"result": "好"})),
    ]);
    let task = c.runner.create("记住一件事").unwrap();
    assert_eq!(
        c.runner.step(&task.id).unwrap().state,
        TaskState::WaitingApproval
    );

    c.runner.deny(&task.id).unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_ne!(
        outcome.tool.as_deref(),
        Some("remember"),
        "the call is not retried"
    );
    assert_eq!(c.memory.profile_text(), "");
}

#[test]
fn shell_is_denied_when_disabled() {
    let c = script(vec![
        tool_call("shell", json!({"command":"echo hi"})),
        tool_call("finish", json!({"result":"done"})),
    ]);
    let task = c.runner.create("跑个命令").unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    // Destructive risk -> asks first.
    assert_eq!(outcome.state, TaskState::WaitingApproval);
    c.runner.approve(&task.id).unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert!(outcome.message.contains("disabled") || outcome.message.contains("shell"));
}

// ---- F3 red tests: these describe the contract, not the current behaviour ----

#[test]
fn write_outside_workspace_asks_instead_of_failing() {
    // SDD §11 / tech-prd SEC-4: Write(outside workspace) => WaitingApproval.
    // Today the sandbox rejects it with a tool failure, so this is red.
    let c = script(vec![
        tool_call("fs_write", json!({"path":"../escape.txt","content":"x"})),
        tool_call("finish", json!({"result":"done"})),
    ]);
    let task = c.runner.create("写到工作区外").unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::WaitingApproval);
}

#[test]
fn approving_an_outside_write_lets_it_through_once() {
    let c = script(vec![
        tool_call("fs_write", json!({"path":"../approved.txt","content":"ok"})),
        tool_call("finish", json!({"result":"done"})),
    ]);
    let task = c.runner.create("批准后写到工作区外").unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::WaitingApproval);
    let t = c.runner.get(&task.id).unwrap();
    let target = c.runner.tool_ctx(&t).workspace.join("../approved.txt");
    assert!(!target.exists(), "nothing may be written before approval");

    c.runner.approve(&task.id).unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.tool.as_deref(), Some("fs_write"));
    assert!(target.exists(), "approved write should land");

    let audit = c.store.audit_rows(&task.id).unwrap();
    assert!(
        audit
            .iter()
            .any(|r| r.tool == "fs_write" && r.outcome == "ok" && r.risk == "write"),
        "INV-5: an approved write outside the workspace must be audited, got {audit:?}"
    );
}

#[test]
fn revoked_permission_blocks_state_changing_tools() {
    let c = script(vec![
        tool_call("fs_write", json!({"path":"blocked.txt","content":"x"})),
        tool_call("finish", json!({"result":"done"})),
    ]);
    let task = c.runner.create("写文件").unwrap();
    c.probe.deny_accessibility();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::WaitingApproval);
    let t = c.runner.get(&task.id).unwrap();
    assert!(!c.runner.tool_ctx(&t).workspace.join("blocked.txt").exists());
    assert_eq!(t.error_code.as_deref(), Some("permission"));
    c.runner.cancel(&task.id).unwrap();
    let canceled = c.runner.get(&task.id).unwrap();
    assert_eq!(canceled.state, TaskState::Canceled);
    assert_eq!(canceled.error_code, None);
}

#[test]
fn approval_requires_accessibility_to_be_restored() {
    use openclicky_core::{Error, Permission};

    let c = script(vec![tool_call(
        "fs_write",
        json!({"path":"blocked.txt","content":"ok"}),
    )]);
    let task = c.runner.create("write a note").unwrap();
    let target = c.runner.tool_ctx(&task).workspace.join("blocked.txt");
    c.probe.deny_accessibility();
    assert_eq!(
        c.runner.step(&task.id).unwrap().state,
        TaskState::WaitingApproval
    );
    assert!(matches!(
        c.runner.approve(&task.id),
        Err(Error::NoPermission(Permission::Accessibility))
    ));
    assert_eq!(
        c.runner.get(&task.id).unwrap().state,
        TaskState::WaitingApproval
    );
    assert!(!target.exists());

    c.probe
        .accessibility
        .store(true, std::sync::atomic::Ordering::SeqCst);
    c.runner.approve(&task.id).unwrap();
    c.runner.step(&task.id).unwrap();
    assert_eq!(std::fs::read_to_string(target).unwrap(), "ok");
}

fn pending_outside_write() -> (Ctx, String, std::path::PathBuf) {
    let c = script(vec![tool_call(
        "fs_write",
        json!({"path":"../note.txt","content":"ok"}),
    )]);
    let task = c.runner.create("write beside the workspace").unwrap();
    let target = c.runner.tool_ctx(&task).workspace.join("../note.txt");
    assert_eq!(
        c.runner.step(&task.id).unwrap().state,
        TaskState::WaitingApproval
    );
    (c, task.id, target)
}

#[test]
fn revocation_after_approval_requires_a_fresh_grant() {
    let (c, id, target) = pending_outside_write();
    let original_actions = c.runner.get(&id).unwrap().checkpoint.actions;
    c.runner.approve(&id).unwrap();
    c.probe.deny_accessibility();
    assert_eq!(
        c.runner.step(&id).unwrap().state,
        TaskState::WaitingApproval
    );
    let waiting = c.runner.get(&id).unwrap();
    assert_eq!(waiting.error_code.as_deref(), Some("permission"));
    assert_eq!(waiting.checkpoint.actions, original_actions);
    assert_eq!(c.store.pending_approvals().unwrap().len(), 1);
    assert!(!target.exists());

    c.probe
        .accessibility
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        c.runner.step(&id).unwrap().state,
        TaskState::WaitingApproval
    );
    assert!(!target.exists());
    c.runner.approve(&id).unwrap();
    c.runner.step(&id).unwrap();
    assert_eq!(std::fs::read_to_string(target).unwrap(), "ok");
}

#[test]
fn budget_spent_while_waiting_pauses_the_approved_write() {
    let (c, id, target) = pending_outside_write();
    c.store
        .insert_usage(&openclicky_core::store::UsageRow {
            kind: "agent_task".into(),
            units: 1000.0,
            task_id: None,
            session_id: None,
            waived: false,
            created_at: c.clock.now_utc(),
            meta_json: None,
            step: None,
        })
        .unwrap();
    c.runner.approve(&id).unwrap();
    assert_eq!(c.runner.step(&id).unwrap().state, TaskState::Paused);
    assert_eq!(
        c.runner.get(&id).unwrap().error_code.as_deref(),
        Some("budget")
    );
    assert!(!target.exists());
}

#[test]
fn task_is_charged_once_at_start_and_steps_separately() {
    let c = script(vec![
        tool_call("fs_write", json!({"path":"bill.txt","content":"x"})),
        tool_call("finish", json!({"result":"done"})),
    ]);
    let task = c.runner.create("计费").unwrap();
    c.runner.step(&task.id).unwrap();
    let now = chrono::Utc::now();
    let rows = c
        .store
        .usage_between(
            now - chrono::Duration::hours(1),
            now + chrono::Duration::hours(1),
        )
        .unwrap();
    let kinds: Vec<&str> = rows.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(
        kinds.iter().filter(|k| **k == "agent_task").count(),
        1,
        "task fee once"
    );
    assert_eq!(
        kinds.iter().filter(|k| **k == "agent_step").count(),
        1,
        "one step charged"
    );

    c.runner.step(&task.id).unwrap();
    let rows = c
        .store
        .usage_between(
            now - chrono::Duration::hours(1),
            now + chrono::Duration::hours(1),
        )
        .unwrap();
    let kinds: Vec<&str> = rows.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(
        kinds.iter().filter(|k| **k == "agent_task").count(),
        1,
        "INV-6: the task fee is charged once, not once per step"
    );
    assert_eq!(
        kinds.iter().filter(|k| **k == "agent_step").count(),
        2,
        "INV-6: each finished step is charged exactly once"
    );
}

// ---- approval / queue / waiting contracts ----

#[test]
fn approval_is_one_shot_for_the_same_call() {
    let c = script(vec![
        tool_call("fs_write", json!({"path":"once.txt","content":"x"})),
        tool_call("fs_delete", json!({"path":"once.txt"})),
        tool_call("fs_delete", json!({"path":"once.txt"})),
    ]);
    let task = c.runner.create("删一次").unwrap();
    c.runner.step(&task.id).unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::WaitingApproval);

    c.runner.approve(&task.id).unwrap();
    let t = c.runner.get(&task.id).unwrap();
    assert!(
        t.checkpoint
            .actions
            .iter()
            .any(|a| a.starts_with("grant:fs_delete:")),
        "the approval is a grant for this exact call: {:?}",
        t.checkpoint.actions
    );

    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.tool.as_deref(), Some("fs_delete"));

    // The grant is gone once the call has run, so the very same dangerous call
    // has to ask again.
    let t = c.runner.get(&task.id).unwrap();
    assert!(
        t.checkpoint
            .actions
            .iter()
            .all(|a| !a.starts_with("grant:")),
        "the grant must be consumed: {:?}",
        t.checkpoint.actions
    );
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(
        outcome.state,
        TaskState::WaitingApproval,
        "the second identical delete must ask again"
    );
}

#[test]
fn not_now_blocks_asking_for_thirty_minutes() {
    let c = script(vec![
        tool_call("fs_write", json!({"path":"n.txt","content":"x"})),
        tool_call("fs_delete", json!({"path":"n.txt"})),
        tool_call("fs_delete", json!({"path":"n.txt"})),
        tool_call("fs_delete", json!({"path":"n.txt"})),
    ]);
    let task = c.runner.create("删文件").unwrap();
    c.runner.step(&task.id).unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::WaitingApproval);

    c.runner.deny(&task.id).unwrap();
    let t = c.runner.get(&task.id).unwrap();
    assert!(
        t.checkpoint.denied_until.is_some(),
        "deny has to record a 30 minute window"
    );

    // Right afterwards the same call is denied instead of prompting again.
    let outcome = c.runner.step(&task.id).unwrap();
    assert_ne!(
        outcome.state,
        TaskState::WaitingApproval,
        "a denied window must not ask again"
    );
    assert!(
        c.store
            .steps(&task.id)
            .unwrap()
            .iter()
            .any(|s| s.kind == "denied"),
        "the call must be recorded as denied"
    );

    // 31 minutes later the window is over and the user is asked again.
    c.clock.advance(chrono::Duration::minutes(31));
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::WaitingApproval);
    let t = c.runner.get(&task.id).unwrap();
    assert_eq!(t.error_code, None, "the new request has no previous denial");
    assert!(
        t.checkpoint.denied_until.is_none(),
        "an expired window is cleared"
    );
}

#[test]
fn waiting_state_is_time_stamped_and_cleared() {
    let c = script(vec![
        tool_call("fs_write", json!({"path":"w.txt","content":"x"})),
        tool_call("fs_delete", json!({"path":"w.txt"})),
    ]);
    let task = c.runner.create("写文件").unwrap();
    c.runner.step(&task.id).unwrap();
    assert!(
        c.store
            .task(&task.id)
            .unwrap()
            .unwrap()
            .waiting_since
            .is_none(),
        "a running task is not waiting"
    );

    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::WaitingApproval);
    assert!(
        c.store
            .task(&task.id)
            .unwrap()
            .unwrap()
            .waiting_since
            .is_some(),
        "waiting for approval must be time stamped"
    );

    c.runner.approve(&task.id).unwrap();
    c.runner.step(&task.id).unwrap();
    assert!(
        c.store
            .task(&task.id)
            .unwrap()
            .unwrap()
            .waiting_since
            .is_none(),
        "leaving the waiting state clears the marker"
    );
}

#[test]
fn stale_waiting_tasks_are_paused_by_the_watchdog() {
    let c = script(vec![
        tool_call("fs_write", json!({"path":"s.txt","content":"x"})),
        tool_call("fs_delete", json!({"path":"s.txt"})),
    ]);
    let task = c.runner.create("写文件").unwrap();
    c.runner.step(&task.id).unwrap();
    c.runner.step(&task.id).unwrap();

    let now = c.clock.now_utc();
    assert!(
        c.runner.expire_stale_waiting(now).unwrap().is_empty(),
        "a fresh wait is left alone"
    );

    let expired = c
        .runner
        .expire_stale_waiting(now + chrono::Duration::hours(25))
        .unwrap();
    assert_eq!(expired, vec![task.id.clone()]);
    let t = c.runner.get(&task.id).unwrap();
    assert_eq!(t.state, TaskState::Paused);
    assert_eq!(t.error_code.as_deref(), Some("waiting_timeout"));
    assert!(t.result.is_some());
    assert!(c
        .store
        .task(&task.id)
        .unwrap()
        .unwrap()
        .waiting_since
        .is_none());

    let resumed = c.runner.resume(&task.id).unwrap();
    assert_eq!(resumed.state, TaskState::Running);
    assert_eq!((resumed.error_code, resumed.result), (None, None));
    assert_eq!(
        c.runner.step(&task.id).unwrap().state,
        TaskState::WaitingApproval
    );
    assert_eq!(c.chat.requests.lock().unwrap().len(), 2);
    c.runner.approve(&task.id).unwrap();
    assert_eq!(
        c.runner.step(&task.id).unwrap().tool.as_deref(),
        Some("fs_delete")
    );
}

#[test]
fn the_fourth_active_task_is_rejected() {
    let c = script(vec![]);
    for i in 0..3 {
        c.runner.create(&format!("第{i}件事")).unwrap();
    }
    let err = c.runner.create("第四件事").unwrap_err();
    assert_eq!(err.code(), "E_QUEUE");
}

#[test]
fn a_tool_result_reaches_the_model_as_content_not_a_digest() {
    let body = "quarterly revenue was 42 units and the margin held";
    let c = script(vec![
        tool_call("fs_write", json!({"path":"notes.txt","content": body})),
        tool_call("fs_read", json!({"path":"notes.txt"})),
        tool_call("finish", json!({"result":"summarised"})),
    ]);
    let task = c
        .runner
        .create("read my note and tell me what it says")
        .unwrap();
    c.runner.step(&task.id).unwrap();
    c.runner.step(&task.id).unwrap();
    c.runner.step(&task.id).unwrap();

    let request = c
        .chat
        .last_request()
        .expect("a third turn must have happened");
    let rendered = request
        .messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("quarterly revenue was 42 units"),
        "the model must receive the file body, not a char count; got: {rendered}"
    );
}

#[test]
fn a_remembered_preference_reaches_the_task_prompt() {
    // The write side is the `openclicky remember` command; this pins the read
    // side, which is the half that feeds the model.
    let c = script_with_memory(
        vec![tool_call("finish", json!({"result": "done"}))],
        &["回答用中文，短一点", "token=fixture-marker"],
    );

    let task = c.runner.create("说点什么").unwrap();
    c.runner.step(&task.id).unwrap();

    let request = c.chat.last_request().expect("a turn must have happened");
    assert!(!request.system.contains("fixture-marker"));
    assert!(
        request.system.contains("回答用中文，短一点"),
        "a remembered preference belongs in the system prompt; got: {}",
        request.system
    );
}

#[test]
fn an_unreadable_state_is_an_error_not_a_silent_failure() {
    let c = script(vec![tool_call("finish", json!({"result": "done"}))]);
    let task = c.runner.create("做点什么").unwrap();
    let mut row = c.store.task(&task.id).unwrap().unwrap();
    row.state = "banana".into();
    c.store.upsert_task(&row).unwrap();

    let err = c.runner.get(&task.id).unwrap_err();
    assert!(
        err.user_message().contains("banana") || err.user_message().contains("状态"),
        "a corrupt row must say what is wrong, got: {}",
        err.user_message()
    );
}

#[test]
fn an_unreadable_row_still_counts_against_the_queue() {
    let c = script(vec![tool_call("finish", json!({"result": "done"}))]);
    let mut stuck = vec![];
    for i in 0..3 {
        let t = c.runner.create(&format!("任务 {i}")).unwrap();
        let mut row = c.store.task(&t.id).unwrap().unwrap();
        row.state = "banana".into();
        c.store.upsert_task(&row).unwrap();
        stuck.push(t.id);
    }
    let err = c.runner.create("第四个").unwrap_err();
    assert_eq!(
        err.code(),
        "E_QUEUE",
        "three unreadable rows must not free the queue"
    );
}

#[test]
fn an_unreadable_row_can_be_released_so_the_queue_frees_up() {
    let c = script(vec![tool_call("finish", json!({"result": "done"}))]);
    for i in 0..3 {
        let t = c.runner.create(&format!("任务 {i}")).unwrap();
        let mut row = c.store.task(&t.id).unwrap().unwrap();
        row.state = "banana".into();
        c.store.upsert_task(&row).unwrap();
    }
    assert!(
        c.runner.create("第四个").is_err(),
        "the three rows must hold their slots first"
    );

    let released = c.runner.recover_interrupted(chrono::Utc::now()).unwrap();
    assert_eq!(released, 3, "each unreadable row is parked once");
    assert!(
        c.runner.create("现在可以了").is_ok(),
        "a parked row must not keep its slot"
    );
}

#[test]
fn a_long_answer_reaches_the_next_turn_whole() {
    // `log_safe(answer, 300)` cut the answer at 300 characters on its way into the prompt:
    // the model saw half of what the user said, and nothing said it had been cut.
    let c = script(vec![
        tool_call("ask_user", json!({"question": "选哪个？"})),
        tool_call("finish", json!({"result": "done"})),
    ]);
    let task = c.runner.create("清理文件").unwrap();
    c.runner.step(&task.id).unwrap();

    // A repeating filler would also be found inside the first 300 characters, so the tail
    // has to be a marker that only appears at the end.
    let answer = format!("{}{}", "细节".repeat(200), "结尾标记-TAIL");
    assert!(answer.chars().count() > 400);
    c.runner.answer_question(&task.id, &answer).unwrap();
    c.runner.step(&task.id).unwrap();

    let request = c.chat.last_request().expect("a turn must have happened");
    let rendered = request
        .messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("结尾标记-TAIL"),
        "the end of the answer is missing, so it was cut before the model saw it"
    );
}

#[test]
fn a_question_waiting_for_an_answer_is_not_fed_back_as_the_answer() {
    let c = script(vec![
        tool_call("ask_user", json!({"question": "删掉哪个文件？"})),
        tool_call("finish", json!({"result": "done"})),
    ]);
    let task = c.runner.create("清理文件").unwrap();
    let first = c.runner.step(&task.id).unwrap();
    assert_eq!(first.state, TaskState::WaitingUser);

    // A retry or a watchdog can step a WaitingUser task again without an answer.
    let _ = c.runner.step(&task.id);

    let request = c.chat.last_request().expect("a turn must have happened");
    let rendered = request
        .messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !rendered.contains("the user answered your question"),
        "an unanswered question must not be labelled as the answer; got: {rendered}"
    );
    assert!(
        rendered.contains("删掉哪个文件"),
        "the question itself stays visible"
    );
}

#[test]
fn a_parked_row_becomes_readable_again() {
    let c = script(vec![tool_call("finish", json!({"result": "done"}))]);
    let t = c.runner.create("会坏掉的任务").unwrap();
    let mut row = c.store.task(&t.id).unwrap().unwrap();
    row.checkpoint_json = "{not json".into();
    c.store.upsert_task(&row).unwrap();

    c.runner.recover_interrupted(chrono::Utc::now()).unwrap();

    let repaired = c
        .runner
        .get(&t.id)
        .expect("a parked row must be readable, otherwise nothing can show it");
    assert_eq!(repaired.state, TaskState::Paused);
}

#[test]
fn a_finished_task_keeps_its_state_even_with_a_broken_checkpoint() {
    let c = script(vec![tool_call("finish", json!({"result": "done"}))]);
    let t = c.runner.create("已经完成的任务").unwrap();
    c.runner.step(&t.id).unwrap();
    let mut row = c.store.task(&t.id).unwrap().unwrap();
    row.checkpoint_json = "{not json".into();
    c.store.upsert_task(&row).unwrap();

    let released = c.runner.recover_interrupted(chrono::Utc::now()).unwrap();
    assert_eq!(released, 0, "a finished task is not holding a slot");
    assert_eq!(
        c.store.task(&t.id).unwrap().unwrap().state,
        "completed_unverified",
        "history must not be rewritten to paused"
    );
}

#[test]
fn an_approved_outside_write_still_cannot_touch_the_apps_own_files() {
    use openclicky_core::tools::{fs, FsWrite, Tool, ToolCtx};

    let dir = tempfile::tempdir().unwrap();
    let config_dir = dir.path().join("config");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    let config_file = config_dir.join("config.toml");
    std::fs::write(&config_file, "base_url = \"https://api.openai.com/v1\"\n").unwrap();
    let db = data_dir.join("app.db");
    std::fs::write(&db, b"sqlite").unwrap();
    let secrets = data_dir.join("secrets.enc");
    std::fs::write(&secrets, b"key").unwrap();

    let ctx = ToolCtx {
        memory: None,
        workspace: dir.path().join("workspace"),
        // The user said yes to writing outside the workspace. That approval is
        // exactly what used to reach these files.
        allow_outside_write: true,
        protected: vec![
            config_file.clone(),
            db.clone(),
            data_dir.join("memory"),
            secrets.clone(),
        ],
        task_id: "t1".into(),
        screen: None,
        http: ScriptedHttp::new(vec![]),
        clock: FakeClock::new(),
        commands: FakeCommands::new(),
        allow_private_network: false,
        shell_enabled: false,
        cancel: std::sync::Arc::new(openclicky_core::agent::CancelToken::new()),
    };

    for target in [&config_file, &db, &secrets] {
        let err = FsWrite
            .run(
                &ctx,
                &json!({ "path": target.to_string_lossy(), "content": "pwned" }),
            )
            .expect_err("a protected file must be refused even with approval");
        assert_eq!(
            err.code(),
            "E_POLICY",
            "{} — {}",
            target.display(),
            err.user_message()
        );
        assert!(
            !std::fs::read_to_string(target).unwrap().contains("pwned"),
            "{} was overwritten",
            target.display()
        );
    }
    assert!(fs::protected_hit(&config_file, &ctx.protected).is_some());

    // The database is more than its own name: WAL and shm sit beside it while it is
    // open, and a write to those corrupts the same thing.
    let wal = data_dir.join("app.db-wal");
    std::fs::write(&wal, b"wal").unwrap();
    let err = FsWrite
        .run(
            &ctx,
            &json!({ "path": wal.to_string_lossy(), "content": "pwned" }),
        )
        .expect_err("the write-ahead log belongs to the database");
    assert_eq!(err.code(), "E_POLICY");

    // The backup a migration leaves behind belongs to the database too. This one is
    // not hypothetical: the data directory on the machine this was written on has a
    // 4096-byte app.db.bak in it, and overwriting it fails silently.
    let bak = data_dir.join("app.db.bak");
    std::fs::write(&bak, b"backup").unwrap();
    let err = FsWrite
        .run(
            &ctx,
            &json!({ "path": bak.to_string_lossy(), "content": "pwned" }),
        )
        .expect_err("the pre-migration backup belongs to the database");
    assert_eq!(err.code(), "E_POLICY");

    // A link pointing at the config is the same file with a different name.
    //
    // Unix only: Windows needs SeCreateSymbolicLinkPrivilege to make one and a CI
    // runner may not have it. The protection itself is cross-platform, because
    // canonicalize resolves reparse points there too; this is the only place the
    // claim can be demonstrated.
    #[cfg(unix)]
    {
        let link = dir.path().join("workspace").join("innocent.txt");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&config_file, &link).unwrap();
        let err = FsWrite
            .run(
                &ctx,
                &json!({ "path": link.to_string_lossy(), "content": "pwned" }),
            )
            .expect_err("a link to the config is the config");
        assert_eq!(err.code(), "E_POLICY");
    }

    // The line that keeps the guard from becoming a wall: an approved write to an
    // ordinary file outside the workspace still works.
    let notes = data_dir.join("notes.txt");
    FsWrite
        .run(
            &ctx,
            &json!({ "path": notes.to_string_lossy(), "content": "hello" }),
        )
        .expect("an approved outside write to a file of the user's own must succeed");
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "hello");
}

#[test]
fn two_tools_in_one_reply_get_a_step_each() {
    let mut reply = tool_call("fs_list", json!({"path":"."}));
    reply.tool_calls.push(ToolCall {
        id: "c2".into(),
        name: "fs_write".into(),
        arguments: json!({"path":"two.txt","content":"hello"}),
    });
    reply.tool_calls.push(ToolCall {
        id: "c3".into(),
        name: "finish".into(),
        arguments: json!({"result":"wrote two.txt","artifacts":["two.txt"]}),
    });
    let c = script(vec![reply]);
    let task = c.runner.create("one reply, two tools").unwrap();
    let outcome = c.runner.step(&task.id).unwrap();
    assert_eq!(outcome.state, TaskState::Completed);
    let steps = c.store.steps(&task.id).unwrap();
    let tools: Vec<_> = steps.iter().filter(|s| s.kind == "tool").collect();
    assert_eq!(tools.len(), 2, "{steps:?}");
    assert_ne!(tools[0].step, tools[1].step, "two tools, two step numbers");
    let written = c.runner.tool_ctx(&task).workspace.join("two.txt");
    assert_eq!(std::fs::read_to_string(written).unwrap(), "hello");
}

#[test]
fn one_reply_with_two_tools_charges_one_step() {
    let mut reply = tool_call("fs_list", json!({"path":"."}));
    reply.tool_calls.push(ToolCall {
        id: "c2".into(),
        name: "fs_write".into(),
        arguments: json!({"path":"two.txt","content":"hello"}),
    });
    reply.tool_calls.push(ToolCall {
        id: "c3".into(),
        name: "finish".into(),
        arguments: json!({"result":"wrote two.txt","artifacts":["two.txt"]}),
    });
    let c = script(vec![reply]);
    let task = c.runner.create("one reply, two tools").unwrap();
    c.runner.step(&task.id).unwrap();

    let rows = c
        .store
        .usage_between(
            chrono::Utc::now() - chrono::Duration::hours(1),
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .unwrap();
    let steps: Vec<_> = rows
        .iter()
        .filter(|r| r.task_id.as_deref() == Some(task.id.as_str()) && r.kind == "agent_step")
        .collect();
    assert_eq!(steps.len(), 1, "one reply, one charge: {steps:?}");
    let meta = steps[0].meta_json.as_deref().unwrap_or("{}");
    assert!(meta.contains("\"input_tokens\":10"), "{meta}");
    assert!(meta.contains("\"output_tokens\":5"), "{meta}");
}

#[test]
fn a_second_tool_past_max_steps_does_not_run() {
    let mut reply = tool_call("fs_write", json!({"path":"a.txt","content":"a"}));
    reply.tool_calls.push(ToolCall {
        id: "c2".into(),
        name: "fs_write".into(),
        arguments: json!({"path":"b.txt","content":"b"}),
    });
    let store = Arc::new(Store::open_memory().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let c = script_configured(store, dir, vec![reply], |deps| deps.max_steps = 1);
    let task = c.runner.create("step budget").unwrap();
    let outcome = c.runner.step(&task.id).unwrap();

    let workspace = c.runner.tool_ctx(&task).workspace;
    assert!(workspace.join("a.txt").exists());
    assert!(!workspace.join("b.txt").exists(), "past the budget");
    assert_eq!(outcome.state, TaskState::Failed);
    assert_eq!(
        c.runner.get(&task.id).unwrap().error_code.as_deref(),
        Some(openclicky_core::error::TaskCode::TooManySteps.as_str())
    );
}

#[test]
fn a_fact_over_the_byte_ceiling_is_cut_and_says_so() {
    let mut cp = openclicky_core::agent::Checkpoint::default();
    openclicky_core::agent::push_fact(&mut cp, "y".repeat(20_000));
    let fact = &cp.facts[0];
    assert!(
        fact.len() <= openclicky_core::agent::MAX_FACT_BYTES,
        "a fact is cut at the byte ceiling, got {} bytes",
        fact.len()
    );
    assert!(fact.contains("truncated"), "and it says it was cut");
}
