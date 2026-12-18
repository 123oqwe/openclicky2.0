//! The task loop: context → model → policy → tool → checkpoint.

/// Marks a loop warning fact, so the count and the wording agree.
const LOOP_FACT_PREFIX: &str = "LOOP:";

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use serde_json::json;

use crate::agent::{transition, Checkpoint, PendingCall, Task, TaskState};
use crate::error::{Error, Reason, Result};
use crate::lock_or_recover;
use crate::memory::Memory;
use crate::ports::{ChatMessage, ChatProvider, ChatRequest, Clock, Role};
use crate::store::{ApprovalRow, ArtifactRow, StepRecord, Store, TaskRow, TaskStateUpdate};
use crate::tools::policy::{Approval, Approvals, Policy, Risk};
use crate::tools::{Registry, ToolCtx, ToolOutcome};
use crate::usage::{MeterInput, UsageKind, UsageMeter, UsageOutcome};

/// Screen context belongs to one invocation and is never part of a checkpoint.
#[derive(Clone)]
pub enum TaskInput {
    NoScreen,
    Manual,
    Spoken(Vec<crate::ports::ImageInput>),
}

pub enum WaitingResponse<'a> {
    Approve,
    Deny,
    Answer(&'a str),
}

// AskOutcome is debuggable. Keep the pixels out of its debug representation.
impl std::fmt::Debug for TaskInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoScreen => "NoScreen",
            Self::Manual => "Manual",
            Self::Spoken(_) => "Spoken",
        })
    }
}

pub struct AgentDeps {
    pub store: Arc<Store>,
    pub chat: Arc<dyn ChatProvider>,
    pub tools: Arc<Registry>,
    pub clock: Arc<dyn Clock>,
    pub usage: Arc<UsageMeter>,
    pub memory: Arc<Memory>,
    pub http: Arc<dyn crate::ports::HttpTransport>,
    pub commands: Arc<dyn crate::ports::CommandRunner>,
    pub permissions: Arc<dyn crate::ports::PermissionProbe>,
    /// The screen a task looks at once, and the gate that decides whether it may.
    pub screen: Arc<dyn crate::ports::ScreenSource>,
    pub capture_gate: Arc<crate::privacy::CaptureGate>,
    pub workspace: std::path::PathBuf,
    /// The application's own config and data files, refused to tools outright.
    pub protected: Vec<std::path::PathBuf>,
    pub model: String,
    pub max_steps: u32,
    pub allow_private_network: bool,
    pub allow_domains: Vec<String>,
    pub shell_enabled: bool,
    pub events: Option<Arc<dyn Fn(crate::AppEvent) + Send + Sync>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepOutcome {
    pub state: TaskState,
    pub tool: Option<String>,
    pub message: String,
}

/// How many tasks may be queued/running/waiting at the same time.
pub const MAX_ACTIVE_TASKS: usize = 3;

/// A waiting task that has sat for this long is parked instead of holding the
/// queue slot forever.
const WAITING_TIMEOUT: Duration = Duration::hours(24);

/// How long a task may sit in `Queued` before it is treated as never started.
///
/// `create` writes the row and the caller spawns the thread; if the process ends between
/// the two, or the thread dies before its first write, the row stays `Queued` for ever and
/// still counts against `MAX_ACTIVE_TASKS`. Three of those lock task creation with no
/// explanation the user can act on.
const QUEUE_TIMEOUT: Duration = Duration::minutes(10);

/// How many resumes a failed task may have before the user needs a different attempt.
const MAX_RETRIES: i64 = 3;

// The CLI records an answer without starting a model. A scheduler can claim
// this owner, which no live runner uses as its instance ID.
const ROUTINE_REPLY: &str = "routine-reply";

fn screen_read_image(outcome: &ToolOutcome) -> Option<(usize, crate::ports::ImageInput)> {
    let ToolOutcome::Ok { data, .. } = outcome else {
        return None;
    };
    let display = data.get("screen_index")?.as_u64()? as usize;
    let jpeg: Vec<u8> = data
        .get("jpeg")?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_u64().and_then(|b| u8::try_from(b).ok()))
        .collect();
    if jpeg.is_empty() {
        return None;
    }
    Some((
        display,
        crate::ports::ImageInput {
            screen_index: display,
            jpeg,
        },
    ))
}

fn awaiting_dispatch(row: &TaskRow) -> bool {
    row.owner == ROUTINE_REPLY
        && serde_json::from_str::<Checkpoint>(&row.checkpoint_json)
            .is_ok_and(|c| c.routine_id.is_some_and(|id| !id.is_empty()))
}

pub struct TaskRunner {
    deps: Arc<AgentDeps>,
    /// This process's identity, written as the task's owner. A constant said nothing about
    /// who is running what.
    instance: String,
    /// One token per running task. A single runner-wide flag meant cancelling one task
    /// cancelled the commands of every other task, and stayed set forever.
    cancels: Mutex<HashMap<String, (i64, Arc<CancelToken>)>>,
    /// The last screen a task read, waiting for its next request. In memory only:
    /// pixels never enter the checkpoint.
    pending_screen: Mutex<HashMap<String, crate::ports::ImageInput>>,
}

pub struct CancelToken {
    flag: AtomicBool,
}

impl CancelToken {
    pub fn new() -> Self {
        Self {
            flag: AtomicBool::new(false),
        }
    }
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskRunner {
    pub fn new(deps: Arc<AgentDeps>) -> Self {
        Self {
            deps,
            instance: format!("instance-{}", &uuid::Uuid::new_v4().to_string()[..8]),
            pending_screen: Mutex::new(HashMap::new()),
            cancels: Mutex::new(HashMap::new()),
        }
    }

    fn emit(&self, e: crate::AppEvent) {
        if let Some(f) = &self.deps.events {
            f(e);
        }
    }

    pub fn create(&self, goal: &str) -> Result<Task> {
        let task = self.prepare_task(goal, None)?;
        self.deps.store.queue_task(&to_row(&task)?)?;
        self.notify_created(&task.id);
        Ok(task)
    }

    /// Claim CLI replies before queuing new runs. Start the tasks already
    /// appended even if a later routine returns an error.
    pub fn schedule_due_into(
        &self,
        now: DateTime<chrono::Local>,
        budget_ok: bool,
        fired: &mut Vec<(String, String)>,
    ) -> Result<()> {
        let store = &self.deps.store;
        if budget_ok {
            for row in store.list_tasks(Some("running"))? {
                if awaiting_dispatch(&row)
                    && store.claim_task(
                        &row,
                        &row.state,
                        &self.instance,
                        row.epoch + 1,
                        None,
                        self.deps.clock.now(),
                    )?
                {
                    fired.push((row.name, row.id));
                }
            }
        }
        let enqueue = |routine: &crate::store::RoutineRow| {
            let next = crate::routines::next_slot(routine, now);
            let row = self
                .prepare_task(&routine.task_template, Some(routine.id.clone()))
                .and_then(|task| to_row(&task));
            let queued = store.claim_and_queue(routine, next, row)?;
            if let Some(id) = &queued {
                self.notify_created(id);
            }
            Ok(queued)
        };
        let collect = |row: crate::store::RoutineRow, id| fired.push((row.name, id));
        crate::routines::tick_into(store, now, true, true, budget_ok, &enqueue, collect)
    }

    fn prepare_task(&self, goal: &str, routine_id: Option<String>) -> Result<Task> {
        let goal = goal.trim();
        if goal.is_empty() {
            return Err(Error::BadRequest(Reason::new(
                "任务目标不能为空",
                "the task goal is empty",
            )));
        }
        let now = self.deps.clock.now();
        Ok(Task {
            id: uuid::Uuid::new_v4().to_string(),
            name: Task::short_name(goal),
            goal: goal.to_string(),
            state: TaskState::Queued,
            checkpoint: Checkpoint {
                routine_id,
                ..Checkpoint::default()
            },
            created_at: now,
            updated_at: now,
            epoch: 1,
            units: 0.0,
            steps_done: 0,
            result: None,
            error_code: None,
            owner: self.instance.clone(),
            retries: 0,
        })
    }

    fn notify_created(&self, id: &str) {
        let ws = self.deps.workspace.join("tasks").join(id);
        std::fs::create_dir_all(&ws).ok();
        self.emit(crate::AppEvent::TaskUpdated {
            id: id.to_string(),
            state: TaskState::Queued,
            message: "已创建".into(),
        });
    }

    pub fn get(&self, id: &str) -> Result<Task> {
        self.deps
            .store
            .task(id)?
            .map(from_row)
            .transpose()?
            .ok_or_else(|| {
                Error::BadRequest(Reason::arg(
                    "任务不存在：{}",
                    "no task with that id: {}",
                    id,
                ))
            })
    }

    pub fn tool_ctx(&self, task: &Task) -> ToolCtx {
        self.tool_ctx_with(task, false)
    }

    fn cancel_token(&self, task: &Task) -> Option<Arc<CancelToken>> {
        lock_or_recover(&self.cancels)
            .get(&task.id)
            .filter(|(epoch, _)| *epoch == task.epoch)
            .map(|(_, token)| token.clone())
    }

    pub fn tool_ctx_with(&self, task: &Task, allow_outside_write: bool) -> ToolCtx {
        ToolCtx {
            // The same buffer the prompt reads, so a line the model saves is a line
            // the next turn sees.
            memory: Some(self.deps.memory.clone()),
            // The workspace itself, not a per-task folder inside it. A task asked
            // "list the files here" was handed a directory that had just been
            // created and could only ever answer "0 entries", which looked like a
            // failure, got retried, and was killed as a loop.
            workspace: self.deps.workspace.clone(),
            allow_outside_write,
            protected: self.deps.protected.clone(),
            task_id: task.id.clone(),
            http: self.deps.http.clone(),
            clock: self.deps.clock.clone(),
            commands: self.deps.commands.clone(),
            allow_private_network: self.deps.allow_private_network,
            shell_enabled: self.deps.shell_enabled,
            // The token this task's run registered, so cancelling the task reaches the
            // command it is waiting on. A task with no run gets a fresh, unset one.
            cancel: self.cancel_token(task).unwrap_or_default(),
            screen: Some(crate::privacy::ScreenAccess {
                gate: self.deps.capture_gate.clone(),
                source: self.deps.screen.clone(),
            }),
        }
    }

    fn persist(
        &self,
        task: &mut Task,
        next: TaskState,
        result: Option<String>,
        code: Option<String>,
    ) -> Result<()> {
        let previous = task.state;
        let next = transition(previous, next)?;
        task.state = next;
        task.updated_at = self.deps.clock.now();
        if result.is_some() {
            task.result = result;
        }
        if code.is_some() {
            task.error_code = code;
        }
        if next.is_terminal() {
            // commit_turn settles the old checkpoint. A manual retry starts unlinked.
            task.checkpoint.routine_id = None;
        }
        let row = to_row(task)?;
        let update = TaskStateUpdate {
            task_id: row.id.clone(),
            state: row.state.clone(),
            checkpoint_json: row.checkpoint_json.clone(),
            heartbeat_at: Some(self.deps.clock.now()),
            units: Some(row.units),
            steps_done: Some(row.steps_done),
            result: row.result.clone(),
            error_code: row.error_code.clone(),
            expected_epoch: row.epoch,
            expected_state: previous.as_str().into(),
            expected_owner: row.owner,
        };
        let waiting = task
            .state
            .is_waiting()
            .then(|| lock_or_recover(&self.cancels));
        self.deps.store.commit_turn(&crate::store::Turn {
            session_id: String::new(),
            messages: Vec::new(),
            usage: None,
            task_update: Some(update),
        })?;
        if let Some(mut cancels) = waiting {
            if cancels
                .get(&task.id)
                .is_some_and(|(epoch, _)| *epoch == task.epoch)
            {
                cancels.remove(&task.id);
            }
        }
        self.emit(crate::AppEvent::TaskUpdated {
            id: task.id.clone(),
            state: task.state,
            message: task.result.clone().unwrap_or_default(),
        });
        Ok(())
    }

    /// Advance exactly one step. Deterministic and directly testable.
    pub fn step(&self, task_id: &str) -> Result<StepOutcome> {
        self.step_if_owned(task_id, None)
    }

    /// Run one step, but only if the caller still owns the task.
    ///
    /// `resume()` bumps the epoch while keeping the task `Running`, so a runner that
    /// started before the resume must not execute or report anything: it is not the owner
    /// any more. The check happens here, before the work, rather than at the point where a
    /// failure is recorded, which is what left a stale error able to fail a live attempt.
    pub fn step_if_owned(&self, task_id: &str, expected_epoch: Option<i64>) -> Result<StepOutcome> {
        match self.step_with_input(task_id, expected_epoch, &mut TaskInput::NoScreen)? {
            Some(outcome) => Ok(outcome),
            None => Ok(StepOutcome {
                state: self.get(task_id)?.state,
                tool: None,
                message: "stale runner: the task changed hands".into(),
            }),
        }
    }

    fn still_owns(&self, task: &Task) -> Result<bool> {
        self.owns_step(task, task.steps_done)
    }

    fn owns_step(&self, task: &Task, persisted_steps: i64) -> Result<bool> {
        let current = self.get(&task.id)?;
        Ok(current.epoch == task.epoch
            && current.owner == task.owner
            && current.state == task.state
            && current.steps_done == persisted_steps)
    }

    fn step_with_input(
        &self,
        task_id: &str,
        expected_epoch: Option<i64>,
        input: &mut TaskInput,
    ) -> Result<Option<StepOutcome>> {
        let mut task = self.get(task_id)?;
        if task.owner != self.instance {
            return Ok(None);
        }
        if let Some(epoch) = expected_epoch {
            if task.epoch != epoch {
                return Ok(None);
            }
        }
        if task.state != TaskState::Queued || task.epoch != 1 || task.steps_done != 0 {
            *input = TaskInput::NoScreen;
        }
        if task.state == TaskState::Queued {
            self.persist(&mut task, TaskState::Running, None, None)?;
            // The task-level charge happens once, at start (SDD §4.8).
            let start_now = self.deps.clock.now();
            let units = self.deps.usage.meter(&MeterInput {
                kind: UsageKind::AgentTask,
                task_id: Some(task.id.clone()),
                session_id: None,
                step: None,
                started_at: task.created_at,
                now: start_now,
                outcome: UsageOutcome::Completed,
                task_already_charged: false,
                tokens: None,
            })?;
            task.units += units;
        } else if task.state == TaskState::Paused {
            // An explicit retry after a denial or a pause resumes the task; the
            // 30 minute denial window still applies to the same call.
            task.error_code = None;
            task.result = None;
            self.persist(&mut task, TaskState::Running, None, None)?;
        } else if task.state == TaskState::WaitingApproval {
            return Ok(Some(StepOutcome {
                state: task.state,
                tool: task.checkpoint.pending_call.map(|pending| pending.name),
                message: "等待批准".into(),
            }));
        } else if !matches!(task.state, TaskState::Running | TaskState::WaitingUser) {
            return Err(Error::State(format!(
                "任务处于 {} 状态，不能执行",
                task.state.as_str()
            )));
        }

        if task.steps_done as u32 >= self.deps.max_steps {
            let msg = format!("步数超过上限 {}", self.deps.max_steps);
            self.persist(
                &mut task,
                TaskState::Failed,
                Some(msg.clone()),
                Some(crate::error::TaskCode::TooManySteps.as_str().into()),
            )?;
            return Ok(Some(StepOutcome {
                state: task.state,
                tool: None,
                message: msg,
            }));
        }

        let now = self.deps.clock.now();
        let budget_ok = self.deps.usage.can_start(now)?;
        if !budget_ok {
            let msg = "预算用完，任务暂停".to_string();
            self.persist(
                &mut task,
                TaskState::Paused,
                Some(msg.clone()),
                Some(crate::error::TaskCode::Budget.as_str().into()),
            )?;
            return Ok(Some(StepOutcome {
                state: task.state,
                tool: None,
                message: msg,
            }));
        }

        if let Some(pending) = task.checkpoint.pending_call.clone() {
            return self.resume_pending(&mut task, pending);
        }
        if !self.still_owns(&task)? {
            return Ok(None);
        }
        let request = self.build_request(&task, input)?;
        if matches!(input, TaskInput::Manual) && !self.still_owns(&task)? {
            return Ok(None);
        }
        let response = self.deps.chat.complete(&request);
        if !self.still_owns(&task)? {
            return Ok(None);
        }
        let response = response?;

        // Charge one agent turn; long-running continuation is waived.
        let elapsed_long = now.signed_duration_since(task.created_at) > Duration::minutes(20);
        let (units, charge) = self.deps.usage.charge_row(&MeterInput {
            kind: UsageKind::AgentStep,
            task_id: Some(task.id.clone()),
            session_id: None,
            // The step this turn is for, which is what makes the charge idempotent:
            // a retry that re-enters here with the same `steps_done` collides with the
            // row already written instead of buying the turn again (#37).
            step: Some(task.steps_done as u32),
            started_at: task.created_at,
            now,
            outcome: UsageOutcome::Completed,
            task_already_charged: elapsed_long && task.units > 0.0,
            tokens: if response.usage.reported {
                Some((response.usage.input_tokens, response.usage.output_tokens))
            } else {
                None
            },
        });
        task.units += units;
        let mut persisted_steps = task.steps_done;

        if response.tool_calls.is_empty() {
            task.steps_done += 1;
            let text = if response.text.trim().is_empty() {
                "模型没有给出结果".to_string()
            } else {
                response.text
            };
            self.deps.store.record_step_with_usage(
                &StepRecord {
                    task_id: task.id.clone(),
                    step: task.steps_done,
                    kind: "answer".into(),
                    tool: None,
                    request_json: None,
                    result_json: Some(json!({ "text": text }).to_string()),
                    ok: true,
                    code: None,
                    created_at: now,
                },
                &charge,
            )?;
            let msg = text.clone();
            self.persist(
                &mut task,
                TaskState::CompletedUnverified,
                Some(text),
                Some(crate::error::TaskCode::NoEvidence.as_str().into()),
            )?;
            return Ok(Some(StepOutcome {
                state: task.state,
                tool: None,
                message: msg,
            }));
        }

        let mut last_tool = None;
        let mut charge = Some(charge);
        for call in response.tool_calls {
            if !self.owns_step(&task, persisted_steps)? {
                return Ok(None);
            }
            if task.steps_done as u32 >= self.deps.max_steps {
                let msg = format!("步数超过上限 {}", self.deps.max_steps);
                self.persist(
                    &mut task,
                    TaskState::Failed,
                    Some(msg.clone()),
                    Some(crate::error::TaskCode::TooManySteps.as_str().into()),
                )?;
                return Ok(Some(StepOutcome {
                    state: task.state,
                    tool: None,
                    message: msg,
                }));
            }
            task.steps_done += 1;
            // One charge per reply: it rides on the first tool that records a step.
            let Some(outcome) =
                self.execute(&mut task, call, charge.take().as_ref(), persisted_steps)?
            else {
                return Ok(None);
            };
            persisted_steps = task.steps_done;
            last_tool = Some(outcome.tool.clone().unwrap_or_default());
            if !matches!(task.state, TaskState::Running) {
                return Ok(Some(outcome));
            }
        }

        self.persist(&mut task, TaskState::Running, None, None)?;
        Ok(Some(StepOutcome {
            state: task.state,
            tool: last_tool,
            message: format!("步 {} 完成", task.steps_done),
        }))
    }

    fn missing_accessibility(&self, risk: Risk) -> bool {
        risk != Risk::Read && !self.deps.permissions.accessibility()
    }

    fn wait_for_permission(
        &self,
        task: &mut Task,
        pending: PendingCall,
    ) -> Result<Option<StepOutcome>> {
        let name = pending.name.clone();
        task.checkpoint.pending_call = Some(pending);
        self.persist(
            task,
            TaskState::WaitingApproval,
            None,
            Some(crate::error::TaskCode::Permission.as_str().into()),
        )?;
        Ok(Some(StepOutcome {
            state: task.state,
            tool: Some(name),
            message: "辅助功能权限已被撤销，等待恢复".into(),
        }))
    }

    fn resume_pending(&self, task: &mut Task, pending: PendingCall) -> Result<Option<StepOutcome>> {
        let risk = self.deps.tools.risk_of(&pending.name, &pending.args);
        let revoked = self.missing_accessibility(risk);
        if !self.still_owns(task)? {
            return Ok(None);
        }
        if revoked {
            consume_grant(task, &pending.name, &pending.args);
            return self.wait_for_permission(task, pending);
        }
        let now = self.deps.clock.now();
        let approvals = self.approvals_from(task, &pending.name, &pending.args);
        let call = self.call_context(task, &pending.name, &pending.args, risk);
        let decision = Policy.decide(call, &approvals, now);
        match decision {
            Approval::Allow => {
                task.checkpoint.pending_call = None;
                let name = pending.name.clone();
                let approved_outside = call.outside_workspace;
                self.note_approval(task, &name, &pending.args, Some(true))?;
                // An approval is one-shot: drop the grant before running so a
                // failure cannot leave the permission lying around.
                consume_grant(task, &pending.name, &pending.args);
                let ctx = self.tool_ctx_with(task, approved_outside);
                let Some(outcome) = self.run_tool(task, &ctx, &pending, task.steps_done)? else {
                    return Ok(None);
                };
                self.after_tool(task, name, outcome).map(Some)
            }
            Approval::Deny => {
                let (name, pending_args) = (pending.name.clone(), pending.args.clone());
                self.note_approval(task, &name, &pending_args, Some(false))?;
                task.checkpoint.pending_call = None;
                self.deps.store.record_step(&StepRecord {
                    task_id: task.id.clone(),
                    step: task.steps_done,
                    kind: "denied".into(),
                    tool: Some(pending.name.clone()),
                    request_json: None,
                    result_json: None,
                    ok: false,
                    code: Some("policy".into()),
                    created_at: now,
                })?;
                self.persist(task, TaskState::Running, None, None)?;
                Ok(Some(StepOutcome {
                    state: task.state,
                    tool: Some(pending.name),
                    message: "用户拒绝，已改道".into(),
                }))
            }
            Approval::Ask => {
                let (name, pending_args) = (pending.name.clone(), pending.args.clone());
                self.note_approval(task, &name, &pending_args, None)?;
                if task.state == TaskState::Running {
                    self.persist(task, TaskState::WaitingApproval, None, None)?;
                }
                Ok(Some(StepOutcome {
                    state: task.state,
                    tool: Some(pending.name),
                    message: "等待批准".into(),
                }))
            }
        }
    }

    fn call_context(
        &self,
        task: &Task,
        name: &str,
        args: &serde_json::Value,
        risk: Risk,
    ) -> crate::tools::policy::CallContext {
        let workspace = self.deps.workspace.join("tasks").join(&task.id);
        let outside = match self.deps.tools.get(name) {
            Some(t) => t.outside_workspace(args, &workspace),
            None => false,
        };
        let host_allowed = args
            .get("url")
            .and_then(|v| v.as_str())
            .is_some_and(|u| crate::tools::net::host_allowed(u, &self.deps.allow_domains));
        crate::tools::policy::CallContext {
            risk,
            outside_workspace: outside,
            host_allowed,
        }
    }

    /// Mirrors every authorization decision into the approvals ledger. The
    /// checkpoint still drives the UI; the table is what survives a restart and
    /// what an audit can read later.
    fn note_approval(
        &self,
        task: &Task,
        name: &str,
        args: &serde_json::Value,
        allowed: Option<bool>,
    ) -> Result<()> {
        let now = self.deps.clock.now();
        let step = task.steps_done;
        if allowed.is_none() {
            self.deps.store.insert_approval(&ApprovalRow {
                id: uuid::Uuid::new_v4().to_string(),
                task_id: task.id.clone(),
                step,
                tool: name.to_string(),
                risk: self.deps.tools.risk_of(name, args).as_str().to_string(),
                args_digest: crate::store::args_digest(args),
                prompt_json: json!({
                    "tool": name,
                    "preview": crate::security::log_safe(&args.to_string(), 200),
                })
                .to_string(),
                decision: "pending".into(),
                created_at: now,
                decided_at: None,
                consumed_at: None,
            })?;
            return Ok(());
        }
        let allowed = allowed.unwrap_or(false);
        self.deps
            .store
            .decide_approval(&task.id, step, allowed, now)?;
        if allowed {
            self.deps.store.consume_approval(&task.id, step, now)?;
        }
        Ok(())
    }

    /// Approval state for exactly one call. A grant only unblocks the tool and
    /// arguments it was given for; an expired `Not now` window is cleaned up
    /// here so the checkpoint cannot grow stale denials forever.
    fn approvals_from(&self, task: &mut Task, name: &str, args: &serde_json::Value) -> Approvals {
        let now = self.deps.clock.now();
        if let Some(until) = task.checkpoint.denied_until {
            if now >= until {
                task.checkpoint.denied_until = None;
            }
        }
        let key = grant_key(name, args);
        Approvals {
            conversation_granted: task.checkpoint.actions.iter().any(|x| x == &key),
            denied_until: task.checkpoint.denied_until,
        }
    }

    fn execute(
        &self,
        task: &mut Task,
        call: crate::ports::ToolCall,
        charge: Option<&crate::store::UsageRow>,
        persisted_steps: i64,
    ) -> Result<Option<StepOutcome>> {
        let name = call.name.clone();
        let args = call.arguments.clone();

        if name == "finish" {
            // No step record on this path, so the charge goes on its own; the pair it
            // would otherwise join does not exist (#38).
            if let Some(charge) = charge {
                self.deps.store.insert_usage(charge)?;
            }
            return self.finish(task, &args).map(Some);
        }
        if name == "ask_user" {
            let q = args
                .get("question")
                .and_then(|v| v.as_str())
                .unwrap_or("需要你的确认")
                .to_string();
            task.checkpoint.pending_question = Some(q.clone());
            self.persist(task, TaskState::WaitingUser, None, None)?;
            return Ok(Some(StepOutcome {
                state: task.state,
                tool: Some(name),
                message: q,
            }));
        }

        if self.deps.tools.get(&name).is_none() {
            return self
                .after_tool(
                    task,
                    name.clone(),
                    ToolOutcome::Failed {
                        code: crate::error::TaskCode::UnknownTool.as_str().into(),
                        message: name,
                    },
                )
                .map(Some);
        }

        let risk = self.deps.tools.risk_of(&name, &args);

        // Re-check the OS permissions before every state-changing call (INV-7).
        if self.missing_accessibility(risk) {
            return self.wait_for_permission(task, PendingCall { name, args });
        }

        let now = self.deps.clock.now();
        let approvals = self.approvals_from(task, &name, &args);
        let call = self.call_context(task, &name, &args, risk);
        let decision = Policy.decide(call, &approvals, now);
        match decision {
            Approval::Allow => {
                // Consume the one-shot grant as soon as it is used.
                consume_grant(task, &name, &args);
            }
            Approval::Deny => {
                // A denied attempt still consumed a turn: number it so the step
                // log stays unique, and skip the call without running it.
                task.checkpoint.step = task.steps_done as u32;
                let reason = "用户之前选择了不要再问（30 分钟内）";
                self.deps.store.record_step(&StepRecord {
                    task_id: task.id.clone(),
                    step: task.steps_done,
                    kind: "denied".into(),
                    tool: Some(name.clone()),
                    request_json: Some(crate::security::log_safe(&args.to_string(), 200)),
                    result_json: None,
                    ok: false,
                    code: Some("policy".into()),
                    created_at: now,
                })?;
                task.checkpoint
                    .facts
                    .push(format!("{name} 被拒绝：{reason}"));
                if task.checkpoint.facts.len() > 20 {
                    let drain = task.checkpoint.facts.len() - 20;
                    task.checkpoint.facts.drain(0..drain);
                }
                self.persist(task, TaskState::Running, None, None)?;
                return Ok(Some(StepOutcome {
                    state: task.state,
                    tool: Some(name),
                    message: reason.to_string(),
                }));
            }
            Approval::Ask => {
                self.note_approval(task, &name, &args, None)?;
                task.checkpoint.pending_call = Some(PendingCall {
                    name: name.clone(),
                    args,
                });
                self.persist(task, TaskState::WaitingApproval, None, None)?;
                self.emit(crate::AppEvent::ApprovalRequest {
                    id: task.id.clone(),
                    tool: name.clone(),
                    risk,
                });
                return Ok(Some(StepOutcome {
                    state: task.state,
                    tool: Some(name),
                    message: "等待批准".into(),
                }));
            }
        }

        if self.is_loop(task, &name, &args)? {
            // A read tool that answers the same thing twice is not progress, but it
            // is not a reason to end the task: the model has not been told anything
            // is wrong. Say so, in the channel the runner already uses to tell the
            // model what happened in this task, and only fail if it ignores that.
            const STEERS_ALLOWED: usize = 2;
            let steered = task
                .checkpoint
                .facts
                .iter()
                .filter(|f| f.starts_with(LOOP_FACT_PREFIX))
                .count();
            if steered < STEERS_ALLOWED {
                task.checkpoint.facts.push(format!(
                    "{LOOP_FACT_PREFIX} {name} 已经用相同参数调用过两次，结果不会变。不要再用相同参数调用它：换一个做法，或者用已经拿到的结果直接回答。"
                ));
                self.persist(task, TaskState::Running, None, None)?;
                return Ok(Some(StepOutcome {
                    state: task.state,
                    tool: Some(name),
                    message: "已提示模型不要重复调用".into(),
                }));
            }
            let msg = "同一个调用重复了太多次，已停止".to_string();
            self.persist(
                task,
                TaskState::Failed,
                Some(msg.clone()),
                Some(crate::error::TaskCode::Loop.as_str().into()),
            )?;
            return Ok(Some(StepOutcome {
                state: task.state,
                tool: Some(name),
                message: msg,
            }));
        }

        let ctx = self.tool_ctx(task);
        let digest = crate::store::args_digest(&args);
        let Some(outcome) = self.run_tool(
            task,
            &ctx,
            &PendingCall {
                name: name.clone(),
                args,
            },
            persisted_steps,
        )?
        else {
            return Ok(None);
        };
        self.after_tool_with(task, name, outcome, Some(digest), charge)
            .map(Some)
    }

    fn run_tool(
        &self,
        task: &Task,
        ctx: &ToolCtx,
        call: &PendingCall,
        persisted_steps: i64,
    ) -> Result<Option<ToolOutcome>> {
        let Some(tool) = self.deps.tools.get(&call.name) else {
            return Ok(Some(ToolOutcome::Failed {
                code: crate::error::TaskCode::UnknownTool.as_str().into(),
                message: call.name.clone(),
            }));
        };
        let risk = tool.risk(&call.args);
        if !self.owns_step(task, persisted_steps)? {
            return Ok(None);
        }
        let outcome = match tool.run(ctx, &call.args) {
            Ok(o) => o,
            Err(e) => ToolOutcome::Failed {
                code: e.code().to_string(),
                message: e.user_message(),
            },
        };
        self.deps.store.audit(&crate::store::AuditRow {
            task_id: Some(task.id.clone()),
            tool: call.name.clone(),
            risk: risk.as_str().to_string(),
            args_digest: crate::store::args_digest(&call.args),
            outcome: match &outcome {
                ToolOutcome::Ok { .. } => "ok".into(),
                ToolOutcome::Denied { .. } => "denied".into(),
                ToolOutcome::Failed { code, .. } => format!("failed:{code}"),
            },
            created_at: self.deps.clock.now(),
        })?;
        Ok(Some(outcome))
    }

    fn after_tool(
        &self,
        task: &mut Task,
        name: String,
        outcome: ToolOutcome,
    ) -> Result<StepOutcome> {
        self.after_tool_with(task, name, outcome, None, None)
    }

    fn after_tool_with(
        &self,
        task: &mut Task,
        name: String,
        outcome: ToolOutcome,
        digest: Option<String>,
        charge: Option<&crate::store::UsageRow>,
    ) -> Result<StepOutcome> {
        let now = self.deps.clock.now();
        let (ok, code, summary) = match &outcome {
            ToolOutcome::Ok { summary, .. } => (true, None, summary.clone()),
            ToolOutcome::Denied { reason } => (
                false,
                Some(crate::error::TaskCode::Denied.as_str().into()),
                reason.clone(),
            ),
            ToolOutcome::Failed { code, message } => (false, Some(code.clone()), message.clone()),
        };
        let record = StepRecord {
            task_id: task.id.clone(),
            step: task.steps_done,
            kind: "tool".into(),
            tool: Some(name.clone()),
            request_json: digest.clone(),
            result_json: Some(crate::security::log_safe(&summary, 400)),
            ok,
            code: code.clone(),
            created_at: now,
        };
        match charge {
            Some(row) => self.deps.store.record_step_with_usage(&record, row)?,
            None => self.deps.store.record_step(&record)?,
        }
        let fenced = crate::prompt::wrap_tool_result(&name, &outcome.model_text());
        if !ok {
            crate::agent::push_fact(&mut task.checkpoint, format!("{name} 失败：{fenced}"));
        } else {
            let mut kept_image = false;
            if name == "screen_read" {
                if let Some((display, image)) = screen_read_image(&outcome) {
                    lock_or_recover(&self.pending_screen).insert(task.id.clone(), image);
                    crate::agent::push_fact(
                        &mut task.checkpoint,
                        format!("读过屏幕,第 {display} 屏"),
                    );
                    kept_image = true;
                }
            }
            if !kept_image {
                crate::agent::push_fact(&mut task.checkpoint, format!("{name} 成功：{fenced}"));
            }
            if name == "fs_delete" || name == "shell" {
                task.checkpoint.actions.push(name.clone());
            }
        }
        task.checkpoint.step = task.steps_done as u32;
        self.persist(task, TaskState::Running, None, None)?;
        Ok(StepOutcome {
            state: task.state,
            tool: Some(name),
            message: summary,
        })
    }

    fn finish(&self, task: &mut Task, args: &serde_json::Value) -> Result<StepOutcome> {
        let result = args
            .get("result")
            .and_then(|v| v.as_str())
            .unwrap_or("完成")
            .to_string();
        let artifacts: Vec<String> = args
            .get("artifacts")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let ctx = self.tool_ctx(task);
        let mut verified = 0;
        for a in &artifacts {
            let Ok(path) = crate::tools::fs::resolve_in_workspace(&ctx.workspace, a) else {
                continue;
            };
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            // A directory is not a produced file, and "." is the whole workspace. Counting
            // it made `finish` report a verified task with a sha256 of a directory.
            if !meta.is_file() {
                continue;
            }
            verified += 1;
            let sha256 = crate::security::sha256_file(&path).unwrap_or_default();
            self.deps.store.record_artifact(&ArtifactRow {
                id: uuid::Uuid::new_v4().to_string(),
                task_id: task.id.clone(),
                path: a.clone(),
                kind: path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_string(),
                bytes: meta.len() as i64,
                sha256,
                created_at: self.deps.clock.now(),
            })?;
        }
        let (state, code) = if !artifacts.is_empty() && verified == artifacts.len() {
            (TaskState::Completed, None)
        } else {
            (
                TaskState::CompletedUnverified,
                Some(crate::error::TaskCode::NoEvidence.as_str().into()),
            )
        };
        let msg = result.clone();
        self.persist(task, state, Some(result), code)?;
        Ok(StepOutcome {
            state: task.state,
            tool: Some("finish".into()),
            message: msg,
        })
    }

    fn is_loop(&self, task: &Task, name: &str, args: &serde_json::Value) -> Result<bool> {
        let digest = crate::store::args_digest(args);
        let steps = self.deps.store.steps(&task.id)?;
        let count = steps
            .iter()
            .filter(|s| {
                s.tool.as_deref() == Some(name)
                    && s.request_json.as_deref() == Some(digest.as_str())
            })
            .count();
        // Two prior identical calls mean this attempt is the third: refuse it.
        Ok(count >= 2)
    }

    /// The screen, once, at the start of the task.
    ///
    /// A task is a job handed over, so the picture is what the person was looking at
    /// when they handed it over. Later steps work from the facts block instead: the
    /// agent's own actions change the screen, and ten screenshots of a window it just
    /// moved cost ten times for a picture of its own work.
    ///
    /// A capture that fails is not a failed task. The agent still has its tools.
    fn first_look(&self) -> Vec<crate::ports::ImageInput> {
        let guard = self
            .deps
            .capture_gate
            .authorize(crate::privacy::CaptureReason::Task);
        let shots = match self.deps.screen.capture_all(&guard) {
            Ok(shots) => shots,
            Err(_) => {
                guard.close();
                return Vec::new();
            }
        };
        guard.close();
        shots
            .into_iter()
            .map(|s| crate::ports::ImageInput {
                screen_index: s.display.index,
                jpeg: s.png,
            })
            .collect()
    }

    fn build_request(&self, task: &Task, input: &mut TaskInput) -> Result<ChatRequest> {
        let system = self.agent_system();
        let mut images = match input {
            TaskInput::NoScreen => Vec::new(),
            TaskInput::Manual => self.first_look(),
            TaskInput::Spoken(images) => std::mem::take(images),
        };
        if let Some(image) = lock_or_recover(&self.pending_screen).remove(&task.id) {
            images.push(image);
        }
        let facts = crate::agent::facts_block(&task.checkpoint);
        let pending = task
            .checkpoint
            .pending_question
            .as_ref()
            // While this is set the answer has not arrived yet: it is cleared by
            // `answer_question`, which also puts the real answer into the facts.
            // Labelling it as the answer fed the model its own question back.
            .map(|q| {
                format!("\nyou asked the user: {q}\nwaiting for their answer; do not treat it as answered.\n")
            })
            .unwrap_or_default();
        let user = format!(
            "goal: {}\n\nwhat already happened:\n{}{}\ncontinue. when you are done, call finish with a short result and any artifacts.",
            task.goal,
            if facts.is_empty() { "- nothing yet\n" } else { &facts },
            pending
        );
        Ok(ChatRequest {
            model: self.deps.model.clone(),
            system,
            messages: vec![ChatMessage {
                role: Role::User,
                content: user,
            }],
            images,
            tools: self.deps.tools.specs(),
            max_tokens: 1500,
            temperature: 0.2,
        })
    }

    fn agent_system(&self) -> String {
        let mut s = String::new();
        s.push_str(
            "you are openclicky running a task for the user on their own computer.\n\
             you act only through the provided tools. never claim something happened unless a tool result proves it.\n\
             if you need a decision, ask exactly one small question.\n\
             keep going until the goal is met, then call finish with artifacts you actually created.\n\
             never reply with only a plan, a promise or a preamble: say nothing about what you will do, call the tool in the same turn (or call finish).\n",
        );
        let profile = self.deps.memory.profile_text();
        if !profile.is_empty() {
            s.push_str("\nuser preferences:\n");
            s.push_str(&profile);
        }
        let projects = self.deps.memory.projects_text();
        if !projects.is_empty() {
            s.push_str("\nongoing context:\n");
            s.push_str(&projects);
        }
        s.push_str("\ntools available: ");
        let names: Vec<String> = self
            .deps
            .tools
            .specs()
            .into_iter()
            .map(|t| t.name)
            .collect();
        s.push_str(&names.join(", "));
        s
    }

    fn task_at_step(&self, task_id: &str, step: i64) -> Result<Task> {
        let task = self.get(task_id)?;
        if task.steps_done != step {
            return Err(Error::State("任务状态已更改，请刷新后重试".into()));
        }
        Ok(task)
    }

    /// Apply a response only to the step the user saw.
    pub fn respond(&self, task_id: &str, step: i64, response: WaitingResponse<'_>) -> Result<()> {
        let task = self.task_at_step(task_id, step)?;
        self.apply_response(task, response, &self.instance)
    }

    /// Record a CLI decision without a provider. Only a scheduled task can
    /// hand its continuation to the next desktop or daemon tick.
    pub fn reply_for_dispatch(
        &self,
        task_id: &str,
        step: i64,
        response: WaitingResponse<'_>,
    ) -> Result<()> {
        let task = self.task_at_step(task_id, step)?;
        let link = task.checkpoint.routine_id.as_deref();
        let owner = if link.is_some_and(|id| !id.is_empty()) {
            ROUTINE_REPLY
        } else {
            self.instance.as_str()
        };
        self.apply_response(task, response, owner)
    }

    pub fn approve(&self, task_id: &str) -> Result<()> {
        let task = self.get(task_id)?;
        self.apply_response(task, WaitingResponse::Approve, &self.instance)
    }

    pub fn deny(&self, task_id: &str) -> Result<()> {
        let task = self.get(task_id)?;
        self.apply_response(task, WaitingResponse::Deny, &self.instance)
    }

    pub fn answer_question(&self, task_id: &str, answer: &str) -> Result<()> {
        let task = self.get(task_id)?;
        self.apply_response(task, WaitingResponse::Answer(answer), &self.instance)
    }

    /// The grant is keyed by tool and argument digest and removed once the call runs.
    fn grant_pending(&self, task: &mut Task) -> Result<()> {
        if let Some(pending) = &task.checkpoint.pending_call {
            let risk = self.deps.tools.risk_of(&pending.name, &pending.args);
            if self.missing_accessibility(risk) {
                return Err(Error::NoPermission(crate::Permission::Accessibility));
            }
            let key = grant_key(&pending.name, &pending.args);
            if !task.checkpoint.actions.iter().any(|x| x == &key) {
                task.checkpoint.actions.push(key);
            }
        }
        task.checkpoint.denied_until = None;
        Ok(())
    }

    fn apply_response(
        &self,
        mut task: Task,
        response: WaitingResponse<'_>,
        owner: &str,
    ) -> Result<()> {
        let denied = matches!(response, WaitingResponse::Deny);
        match (task.state, response) {
            (TaskState::WaitingApproval, WaitingResponse::Approve) => {
                self.grant_pending(&mut task)?
            }
            (TaskState::WaitingApproval, WaitingResponse::Deny) => {
                task.checkpoint.pending_call = None;
                task.checkpoint.denied_until = Some(self.deps.clock.now() + Duration::minutes(30));
                crate::agent::push_fact(
                    &mut task.checkpoint,
                    "用户选择了 Not now（30 分钟内不再询问）".into(),
                );
            }
            (TaskState::WaitingUser, WaitingResponse::Answer(answer)) => {
                // Strip controls that break the fence, but preserve the user's own text.
                let answer: String = answer.chars().filter(|c| !c.is_control()).collect();
                crate::agent::push_fact(
                    &mut task.checkpoint,
                    format!("用户回答：{}", crate::prompt::wrap_user_answer(&answer)),
                );
                task.checkpoint.pending_question = None;
            }
            _ => return Err(Error::State("任务已不再等待此操作".into())),
        }
        let (next, owner, epoch, code) = if denied {
            (
                TaskState::Paused,
                task.owner.as_str(),
                task.epoch,
                Some(crate::error::TaskCode::Denied.as_str()),
            )
        } else {
            let next = transition(task.state, TaskState::Running)?;
            let epoch = task.epoch + i64::from(task.owner != owner);
            (next, owner, epoch, None)
        };
        if !self.deps.store.claim_task(
            &to_row(&task)?,
            next.as_str(),
            owner,
            epoch,
            code,
            self.deps.clock.now(),
        )? {
            return Err(Error::State("任务状态已更改，请刷新后重试".into()));
        }
        Ok(())
    }

    pub fn cancel(&self, task_id: &str) -> Result<()> {
        let task = self.get(task_id)?;
        if !self.cancel_if_owned(task_id, task.epoch, task.state == TaskState::Failed)?
            && !self.get(task_id)?.state.is_terminal()
        {
            return Err(Error::State("任务已重新启动，请再次取消".into()));
        }
        Ok(())
    }

    fn cancel_if_owned(&self, task_id: &str, epoch: i64, allow_failed: bool) -> Result<bool> {
        let message = "已取消";
        let canceled = self.deps.store.cancel_if_owned(
            task_id,
            epoch,
            allow_failed,
            message,
            self.deps.clock.now(),
        )?;
        if canceled {
            if let Some((_, token)) = lock_or_recover(&self.cancels)
                .get(task_id)
                .filter(|(active, _)| *active <= epoch)
            {
                token.cancel();
            }
            self.emit(crate::AppEvent::TaskUpdated {
                id: task_id.to_string(),
                state: TaskState::Canceled,
                message: message.into(),
            });
        }
        Ok(canceled)
    }

    /// Retry/resume: bump epoch so any stale runner loses write ownership.
    pub fn resume(&self, task_id: &str) -> Result<Task> {
        let task = self.get(task_id)?;
        if task.state.is_waiting() || (task.state.is_terminal() && task.state != TaskState::Failed)
        {
            return Ok(task);
        }
        if task.state == TaskState::Failed {
            if task.retries >= MAX_RETRIES {
                return Err(Error::State(format!(
                    "这个任务已经重试 {MAX_RETRIES} 次仍未成功，改一下目标再新建一个任务"
                )));
            }
            // One statement: the count and the state change together, and a resumer that
            // lost the race is told so instead of overwriting the winner.
            let won = self.deps.store.resume_failed(
                &task.id,
                task.epoch,
                &self.instance,
                self.deps.clock.now(),
            )?;
            // A lost race is not an error: the row already says who won, and the caller
            // gets that state rather than a write it did not make.
            let _ = won;
            return self.get(task_id);
        }
        let next = match task.state {
            // `Queued` stays queued. `step()` is what moves it to `Running`, and it
            // charges the task-level unit while doing so; promoting it here skipped
            // that charge for anyone who resumed a task before its first step (#41).
            TaskState::Queued => TaskState::Queued,
            state => transition(state, TaskState::Running)?,
        };
        self.deps.store.claim_task(
            &to_row(&task)?,
            next.as_str(),
            &self.instance,
            task.epoch + 1,
            None,
            self.deps.clock.now(),
        )?;
        self.get(task_id)
    }

    /// Watchdog: a task that has been waiting for a human for too long is
    /// parked instead of holding a queue slot forever.
    pub fn expire_stale_waiting(&self, now: DateTime<Utc>) -> Result<Vec<String>> {
        let cutoff = now - WAITING_TIMEOUT;
        let mut expired = Vec::new();
        for row in self.deps.store.stale_waiting(cutoff)? {
            let message = "等太久了，任务已暂停。需要的话重新开始。";
            if self.deps.store.park_if_unchanged(
                &row,
                crate::error::TaskCode::WaitingTimeout.as_str(),
                message,
                now,
            )? {
                self.emit(crate::AppEvent::TaskUpdated {
                    id: row.id.clone(),
                    state: TaskState::Paused,
                    message: message.into(),
                });
                expired.push(row.id);
            }
        }
        Ok(expired)
    }

    /// Startup recovery: any running task without a recent heartbeat is paused.
    pub fn recover_interrupted(&self, now: DateTime<Utc>) -> Result<usize> {
        let mut recovered = 0;
        // A row that will not parse still holds a queue slot, and every other
        // release path needs `from_row`. Park it here so the queue cannot wedge,
        // but only when it may be holding a slot: a finished task keeps its
        // history even if its checkpoint is unreadable.
        let repaired = serde_json::to_string(&Checkpoint::default())
            .map_err(|e| Error::Internal(e.to_string()))?;
        for row in self.deps.store.list_tasks(None)? {
            if from_row(row.clone()).is_ok() {
                continue;
            }
            let holds_a_slot = match TaskState::parse(&row.state) {
                Ok(state) => state.is_active(),
                Err(_) => true,
            };
            if !holds_a_slot {
                continue;
            }
            self.deps.store.park_unreadable(
                &row.id,
                crate::error::TaskCode::Unreadable.as_str(),
                &repaired,
                now,
            )?;
            recovered += 1;
        }
        // No thread survived the restart, so every queued row is abandoned here,
        // whatever its age: the live sweep's ten-minute rule is for a window that is
        // still open. This runs after the repair above, so a row with a broken
        // checkpoint is parked by the path that also rewrites it into something
        // readable.
        recovered += park_queued_older_than(self, now, None)?.len();
        for row in self.deps.store.list_tasks(Some("running"))? {
            if awaiting_dispatch(&row) {
                continue;
            }
            let stale = match row.heartbeat_at {
                Some(h) => now.signed_duration_since(h) > Duration::minutes(20),
                None => now.signed_duration_since(row.updated_at) > Duration::minutes(20),
            };
            if stale
                && self.deps.store.park_if_unchanged(
                    &row,
                    crate::error::TaskCode::Interrupted.as_str(),
                    "上次运行被中断，可以重试",
                    now,
                )?
            {
                recovered += 1;
            }
        }
        Ok(recovered)
    }

    /// Release queue slots held by tasks that never started.
    ///
    /// The task is parked rather than deleted: its goal and history stay, and the user can
    /// retry it. What it must not do is keep counting against the concurrency limit.
    pub fn expire_stale_queued(&self, now: DateTime<Utc>) -> Result<Vec<String>> {
        park_queued_older_than(self, now, Some(now - QUEUE_TIMEOUT))
    }

    /// Scheduled work and continuations have no new user gesture.
    pub fn run(&self, task_id: &str, cancel: &Arc<CancelToken>) -> Result<Task> {
        self.run_with_input(task_id, cancel, TaskInput::NoScreen)
    }

    /// Only a task just handed to this runner can carry a screen into its first turn.
    pub fn run_with_input(
        &self,
        task_id: &str,
        cancel: &Arc<CancelToken>,
        input: TaskInput,
    ) -> Result<Task> {
        let task = self.get(task_id)?;
        if task.owner != self.instance || task.state.is_waiting() {
            return Ok(task);
        }
        let owned = task.epoch;
        {
            let mut cancels = lock_or_recover(&self.cancels);
            if let Some((epoch, active)) = cancels.get(task_id) {
                if *epoch >= owned {
                    drop(cancels);
                    return self.get(task_id);
                }
                if !Arc::ptr_eq(active, cancel) {
                    active.cancel();
                }
            }
            cancels.insert(task_id.to_string(), (owned, cancel.clone()));
        }
        let result = self.run_registered(task_id, owned, cancel, input);
        let mut cancels = lock_or_recover(&self.cancels);
        if cancels
            .get(task_id)
            .is_some_and(|(epoch, active)| *epoch == owned && Arc::ptr_eq(active, cancel))
        {
            cancels.remove(task_id);
        }
        result
    }

    fn run_registered(
        &self,
        task_id: &str,
        owned: i64,
        cancel: &CancelToken,
        mut input: TaskInput,
    ) -> Result<Task> {
        loop {
            if cancel.is_cancelled() {
                self.cancel_if_owned(task_id, owned, false)?;
                return self.get(task_id);
            }
            // A step that returns an error used to leave the task in whatever state it
            // was in, so the window kept showing it as running with no reason and no end.
            // The failure is recorded here, where the state lives, not left to a caller
            // that only sees a `Result` it has nowhere to put.
            let outcome = match self.step_with_input(task_id, Some(owned), &mut input) {
                Ok(Some(outcome)) => outcome,
                Ok(None) => return self.get(task_id),
                Err(e) => {
                    let mut task = self.get(task_id)?;
                    // A resume bumps the epoch while the task stays Running, so an error
                    // from the step this loop started belongs to an owner that no longer
                    // exists. Re-read the row first: persisting with the new epoch would
                    // pass the fence and fail the attempt someone just resumed.
                    if task.epoch == owned
                        && task.owner == self.instance
                        && task.state == TaskState::Running
                    {
                        self.persist(
                            &mut task,
                            TaskState::Failed,
                            Some(e.user_message()),
                            Some(e.code().to_string()),
                        )?;
                    }
                    return self.get(task_id);
                }
            };
            // A pause waits for an explicit restart. Also stop if a new run claimed
            // the row, even if it happens to be Running too.
            let task = self.get(task_id)?;
            if outcome.state != TaskState::Running
                || task.state != TaskState::Running
                || task.epoch != owned
            {
                return Ok(task);
            }
        }
    }
}

/// One-shot approval key: this tool with exactly these arguments.
fn grant_key(name: &str, args: &serde_json::Value) -> String {
    format!("grant:{name}:{}", crate::store::args_digest(args))
}

fn consume_grant(task: &mut Task, name: &str, args: &serde_json::Value) {
    let key = grant_key(name, args);
    task.checkpoint
        .actions
        .retain(|x| x != "approved" && x != &key);
}

pub fn to_row(t: &Task) -> Result<TaskRow> {
    Ok(TaskRow {
        id: t.id.clone(),
        name: t.name.clone(),
        goal: t.goal.clone(),
        state: t.state.as_str().to_string(),
        // Writing `{}` on failure would restart the task believing no external action
        // was ever taken, and drop the one-shot grants with it.
        checkpoint_json: serde_json::to_string(&t.checkpoint)
            .map_err(|e| Error::State(format!("任务检查点无法写出：{e}")))?,
        created_at: t.created_at,
        updated_at: t.updated_at,
        heartbeat_at: Some(t.updated_at),
        epoch: t.epoch,
        units: t.units,
        steps_done: t.steps_done,
        result: t.result.clone(),
        error_code: t.error_code.clone(),
        owner: t.owner.clone(),
        retries: t.retries,
        prompt_version: Some(crate::prompt::PROMPT_VERSION.to_string()),
        tool_schema_version: Some("tools-1".to_string()),
        waiting_since: None,
    })
}

/// A row that cannot be read is an error, not a guess. Swallowing the parse
/// reported a healthy task as `Failed` and silently emptied the checkpoint,
/// which is where one-time grants live.
pub fn from_row(r: TaskRow) -> Result<Task> {
    Ok(Task {
        id: r.id,
        name: r.name,
        goal: r.goal,
        state: TaskState::parse(&r.state)?,
        checkpoint: serde_json::from_str(&r.checkpoint_json)
            .map_err(|e| Error::State(format!("任务检查点无法解析：{e}")))?,
        created_at: r.created_at,
        updated_at: r.updated_at,
        epoch: r.epoch,
        units: r.units,
        steps_done: r.steps_done,
        result: r.result,
        error_code: r.error_code,
        owner: r.owner,
        retries: r.retries,
    })
}

/// Park every queue row older than `cutoff`, or all of them when it is `None`.
fn park_queued_older_than(
    runner: &TaskRunner,
    now: DateTime<Utc>,
    cutoff: Option<DateTime<Utc>>,
) -> Result<Vec<String>> {
    let mut expired = Vec::new();
    for row in runner.deps.store.list_tasks(Some("queued"))? {
        if cutoff.is_some_and(|c| row.updated_at > c) {
            continue;
        }
        // Conditioned on the row still being queued at the epoch we read: a worker
        // that moved it to `Running` in between must not be parked.
        let parked = runner.deps.store.park_queued(
            &row.id,
            row.epoch,
            crate::error::TaskCode::NeverStarted.as_str(),
            "这个任务从未开始，已释放队列名额，可以重试",
            now,
        )?;
        if parked {
            expired.push(row.id);
        }
    }
    Ok(expired)
}
