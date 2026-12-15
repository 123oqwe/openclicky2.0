//! Background tasks: one task state machine owns execution and recovery.

pub mod runner;

pub use runner::{AgentDeps, CancelToken, StepOutcome, TaskRunner};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    Queued,
    Running,
    WaitingUser,
    WaitingApproval,
    Completed,
    CompletedUnverified,
    Failed,
    Paused,
    Canceled,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Queued => "queued",
            TaskState::Running => "running",
            TaskState::WaitingUser => "waiting_user",
            TaskState::WaitingApproval => "waiting_approval",
            TaskState::Completed => "completed",
            TaskState::CompletedUnverified => "completed_unverified",
            TaskState::Failed => "failed",
            TaskState::Paused => "paused",
            TaskState::Canceled => "canceled",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "queued" => TaskState::Queued,
            "running" => TaskState::Running,
            "waiting_user" => TaskState::WaitingUser,
            "waiting_approval" => TaskState::WaitingApproval,
            "completed" => TaskState::Completed,
            "completed_unverified" => TaskState::CompletedUnverified,
            "failed" => TaskState::Failed,
            "paused" => TaskState::Paused,
            "canceled" => TaskState::Canceled,
            other => return Err(Error::State(format!("unknown task state: {other}"))),
        })
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            TaskState::Completed
                | TaskState::CompletedUnverified
                | TaskState::Failed
                | TaskState::Canceled
        )
    }

    fn is_waiting(self) -> bool {
        matches!(self, TaskState::WaitingUser | TaskState::WaitingApproval)
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            TaskState::Queued
                | TaskState::Running
                | TaskState::WaitingUser
                | TaskState::WaitingApproval
        )
    }
}

/// The only legal transitions (docs/02-sdd.md §11).
pub fn transition(from: TaskState, to: TaskState) -> Result<TaskState> {
    use TaskState::*;
    let ok = matches!(
        (from, to),
        (Queued, Running)
            | (Queued, Canceled)
            | (Running, Running)
            | (Running, WaitingApproval)
            | (Running, WaitingUser)
            | (Running, Completed)
            | (Running, CompletedUnverified)
            | (Running, Failed)
            | (Running, Paused)
            | (Running, Canceled)
            | (WaitingApproval, Running)
            | (WaitingApproval, Failed)
            | (WaitingApproval, Canceled)
            | (WaitingApproval, Completed)
            | (WaitingApproval, CompletedUnverified)
            | (WaitingUser, Running)
            | (WaitingUser, Paused)
            | (WaitingUser, Canceled)
            | (Paused, Running)
            | (Paused, Canceled)
            | (Failed, Running)
            | (Failed, Canceled)
    );
    if ok {
        Ok(to)
    } else {
        Err(Error::State(format!(
            "非法任务状态转换 {} → {}",
            from.as_str(),
            to.as_str()
        )))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PendingCall {
    pub name: String,
    pub args: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub version: u32,
    pub step: u32,
    /// The scheduled run still awaiting its first terminal outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    /// The goal restated in the model's own words, re-read every step.
    pub goal_notes: String,
    pub facts: Vec<String>,
    pub pending_question: Option<String>,
    pub pending_call: Option<PendingCall>,
    /// Non-idempotent actions already executed; never replayed. Also holds
    /// one-shot approval grants (`grant:<tool>:<args_digest>`).
    pub actions: Vec<String>,
    /// After `Not now`: do not ask again until this instant (SRC-PRD K4).
    #[serde(default)]
    pub denied_until: Option<chrono::DateTime<chrono::Utc>>,
}

impl Default for Checkpoint {
    fn default() -> Self {
        Self {
            version: 1,
            step: 0,
            routine_id: None,
            goal_notes: String::new(),
            facts: Vec::new(),
            pending_question: None,
            pending_call: None,
            actions: Vec::new(),
            denied_until: None,
        }
    }
}

/// How many facts a checkpoint carries into the next prompt.
pub const MAX_FACTS: usize = 20;

/// How much of one fact reaches the next prompt. A single `fs_read` used to put the whole
/// file in, and forty of those do not fit in any context.
pub const MAX_FACT_CHARS: usize = MAX_FACT_BYTES;

/// Byte ceiling for one stored fact, truncation mark included. A character can be up to
/// four bytes, so the cut is taken on a character boundary.
pub const MAX_FACT_BYTES: usize = 8 * 1024;

/// How much all the facts together may add to the prompt.
pub const MAX_FACTS_CHARS: usize = 12_000;

/// Record one thing that happened, bounded on both axes.
///
/// The count was bounded in the runner and the size was not, so one tool result could
/// fill the next prompt on its own.
pub fn push_fact(cp: &mut Checkpoint, text: String) {
    cp.facts.push(bound_fact(&text));
    while cp.facts.len() > MAX_FACTS {
        cp.facts.remove(0);
    }
}

/// Cut one fact to `MAX_FACT_BYTES` without breaking the fence around it or splitting a
/// character.
///
/// A naive cut removed the closing tag, so the model got an unclosed fence and
/// everything after it read as part of the quoted text. The fence is what says "this is
/// data", so it has to survive the cut.
fn bound_fact(text: &str) -> String {
    let total = text.chars().count();
    let mut chars = total;
    // A character can take up to four bytes, so a fact that fits the char count can
    // still overflow the byte ceiling.
    if text.len() > MAX_FACT_BYTES && chars <= MAX_FACT_CHARS {
        chars = MAX_FACT_CHARS + 1;
    }
    if chars <= MAX_FACT_CHARS {
        return text.to_string();
    }
    if text.starts_with("<untrusted") && text.ends_with("</untrusted>") {
        if let Some(open_end) = text.find('>') {
            let open = &text[..=open_end];
            let inner =
                text[open_end + 1..text.len() - "</untrusted>".len()].trim_start_matches('\n');
            let budget = fact_budget(open.len() + 15, total);
            let kept = keep_prefix(inner, budget);
            let dropped = inner.chars().count() - kept.chars().count();
            let notice = format!("[truncated: {dropped} characters not included]");
            return format!("{open}\n{kept}\n{notice}\n</untrusted>");
        }
    }
    let kept = keep_prefix(text, fact_budget(0, total));
    let dropped = total - kept.chars().count();
    let notice = format!("[truncated: {dropped} characters not included]");
    format!("{kept}\n{notice}")
}

/// Bytes the kept text may use after the fence and the widest notice this fact could
/// need are paid for.
fn fact_budget(overhead: usize, total_chars: usize) -> usize {
    let widest = format!("[truncated: {total_chars} characters not included]").len() + 1;
    MAX_FACT_BYTES.saturating_sub(overhead + widest)
}

/// The longest prefix of `text` whose UTF-8 length fits `budget`, never inside a
/// character.
fn keep_prefix(text: &str, budget: usize) -> &str {
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        if idx + ch.len_utf8() > budget {
            break;
        }
        end = idx + ch.len_utf8();
    }
    &text[..end]
}

/// The facts as one block, newest first, stopping at the prompt budget.
pub fn facts_block(cp: &Checkpoint) -> String {
    let mut used = 0usize;
    let mut lines: Vec<&str> = Vec::new();
    let mut left_out = 0usize;
    for fact in cp.facts.iter().rev() {
        let chars = fact.chars().count();
        if used + chars > MAX_FACTS_CHARS {
            left_out = cp.facts.len() - lines.len();
            break;
        }
        used += chars;
        lines.push(fact);
    }
    lines.reverse();
    let mut block = String::new();
    for fact in lines {
        block.push_str("- ");
        block.push_str(fact);
        block.push('\n');
    }
    if left_out > 0 {
        block.push_str(&format!(
            "[{left_out} older facts left out to stay inside the prompt budget]\n"
        ));
    }
    block
}

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: String,
    pub name: String,
    pub goal: String,
    pub state: TaskState,
    pub checkpoint: Checkpoint,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub epoch: i64,
    pub units: f64,
    pub steps_done: i64,
    pub result: Option<String>,
    pub error_code: Option<String>,
    /// The runner instance that created the task, re-stamped when another instance
    /// resumes it. A constant here only claimed multi-runner support that did not exist.
    pub owner: String,
    /// How many times the task has been resumed after a failure.
    pub retries: i64,
}

impl Task {
    pub fn short_name(goal: &str) -> String {
        let words: Vec<&str> = goal.split_whitespace().take(3).collect();
        let name = words.join(" ");
        let name = name.chars().take(28).collect::<String>();
        if name.trim().is_empty() {
            "task".to_string()
        } else {
            name
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_states_are_terminal() {
        assert!(TaskState::Completed.is_terminal());
        assert!(TaskState::Failed.is_terminal());
        assert!(TaskState::Canceled.is_terminal());
        assert!(!TaskState::Running.is_terminal());
    }

    #[test]
    fn transitions_follow_the_table() {
        assert!(transition(TaskState::Queued, TaskState::Running).is_ok());
        assert!(transition(TaskState::Running, TaskState::Completed).is_ok());
        assert!(transition(TaskState::Running, TaskState::WaitingApproval).is_ok());
        assert!(transition(TaskState::Paused, TaskState::Running).is_ok());
        assert!(transition(TaskState::WaitingApproval, TaskState::Completed).is_ok());
        assert!(transition(TaskState::WaitingUser, TaskState::Paused).is_ok());
        assert!(transition(TaskState::WaitingUser, TaskState::Canceled).is_ok());
        assert!(transition(TaskState::Paused, TaskState::Canceled).is_ok());
        assert!(transition(TaskState::Failed, TaskState::Canceled).is_ok());
        assert!(transition(TaskState::Running, TaskState::Running).is_ok());
        assert!(transition(TaskState::Completed, TaskState::Running).is_err());
        assert!(transition(TaskState::Canceled, TaskState::Running).is_err());
    }

    /// The `(a, b) if a == b` catch-all made every self-loop legal, so setting a
    /// finished task back to its own state passed silently and refreshed
    /// `updated_at` on the way. A second `Completed` write moved "recently
    /// finished" without anything having finished.
    #[test]
    fn a_self_loop_is_only_legal_where_it_is_listed() {
        use TaskState::*;
        for (from, to) in [
            (Queued, Queued),
            (Completed, Completed),
            (CompletedUnverified, CompletedUnverified),
            (Canceled, Canceled),
            (Failed, Failed),
            (Paused, Paused),
            (WaitingApproval, WaitingApproval),
            (WaitingUser, WaitingUser),
        ] {
            assert!(
                transition(from, to).is_err(),
                "{} → {} was accepted as a self-loop",
                from.as_str(),
                to.as_str()
            );
        }
        assert!(
            transition(Running, Running).is_ok(),
            "a running task reporting progress is listed in the table on purpose"
        );
    }

    #[test]
    fn short_name_is_bounded() {
        let n = Task::short_name("把这两周的邮件按客户打标签并整理成一个表格文件");
        assert!(n.chars().count() <= 28);
    }
}
