//! Routine storage and the task transitions that affect a routine.

use super::*;
use crate::agent::TaskState;
use crate::routines::{outcome_of, RunOutcome};

// A pause is neutral. Keep its link until a later slot actually starts.
const UNFINISHED_TASKS: &str = "
    SELECT id, epoch, state, CASE WHEN json_valid(checkpoint_json)
                      THEN json_extract(checkpoint_json, '$.routine_id') END AS routine_id
      FROM tasks WHERE state IN ('queued','running','paused','waiting_user','waiting_approval')";

fn exec_claim(
    conn: &Connection,
    id: &str,
    expected_next_run_at: Option<DateTime<Utc>>,
    next_run_at: DateTime<Utc>,
    run_count: i64,
) -> Result<bool> {
    let n = conn
        .execute(
            "UPDATE routines SET next_run_at = ?1, run_count = ?2
               WHERE id = ?3 AND next_run_at IS ?4 AND enabled = 1 AND failures < 3",
            params![
                next_run_at.to_rfc3339(),
                run_count,
                id,
                expected_next_run_at.map(|t| t.to_rfc3339())
            ],
        )
        .map_err(map_err)?;
    Ok(n == 1)
}

pub(super) fn exec_outcome(
    conn: &Connection,
    id: &str,
    outcome: RunOutcome,
    why: &str,
) -> Result<()> {
    match outcome {
        RunOutcome::Succeeded => {
            conn.execute("UPDATE routines SET failures = 0 WHERE id = ?1", [id])
                .map_err(map_err)?;
        }
        RunOutcome::Failed => {
            conn.execute(
                "UPDATE routines SET failures = failures + 1, last_result = ?2 WHERE id = ?1",
                [id, why],
            )
            .map_err(map_err)?;
        }
        RunOutcome::Neutral => {}
    }
    Ok(())
}

/// Read the stored link before the terminal checkpoint clears it. A replay of
/// the same epoch can no longer find an unfinished task to count.
pub(super) fn pending_outcome(
    conn: &Connection,
    update: &TaskStateUpdate,
) -> Result<Option<(String, RunOutcome)>> {
    let outcome = outcome_of(TaskState::parse(&update.state)?);
    if outcome == RunOutcome::Neutral {
        return Ok(None);
    }
    let id: Option<String> = conn
        .query_row(
            &format!(
                "SELECT routine_id FROM ({UNFINISHED_TASKS})
                  WHERE id = ?1 AND epoch = ?2 AND typeof(routine_id) = 'text'"
            ),
            params![update.task_id, update.expected_epoch],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_err)?;
    Ok(id.map(|id| (id, outcome)))
}

// Only fixed provider messages can be copied into `routine list`. A protocol
// or I/O failure can contain a response body or a private file path.
pub(super) fn failure_reason(update: &TaskStateUpdate) -> &str {
    let code = update.error_code.as_deref().unwrap_or(&update.state);
    match code {
        "E_AUTH" | "E_NO_KEY" | "E_MODEL" | "E_REGION" | "E_RATE" | "E_TIMEOUT" | "E_OUTAGE" => {
            update.result.as_deref().unwrap_or(code)
        }
        _ => code,
    }
}

impl Store {
    pub fn upsert_routine(&self, r: &RoutineRow) -> Result<()> {
        let conn = self.write_guard()?;
        conn.execute(
            "INSERT INTO routines (id, name, schedule, enabled, next_run_at, run_count, failures, last_result, task_template)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, schedule=excluded.schedule,
               enabled=excluded.enabled, next_run_at=excluded.next_run_at, run_count=excluded.run_count,
               failures=excluded.failures, last_result=excluded.last_result, task_template=excluded.task_template",
            params![
                r.id, r.name, r.schedule, r.enabled as i64,
                r.next_run_at.map(|t| t.to_rfc3339()), r.run_count, r.failures, r.last_result, r.task_template
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Give back a slot this caller claimed and could not use.
    ///
    /// Only if nobody moved the row since: `next_run_at` has to still read what the claim
    /// wrote, or the previous holder has already been overtaken and the slot belongs to
    /// someone else. Returns whether the row went back.
    pub fn release_claim(
        &self,
        id: &str,
        written_next_run_at: DateTime<Utc>,
        restore_next_run_at: Option<DateTime<Utc>>,
        restore_run_count: i64,
    ) -> Result<bool> {
        let conn = self.write_guard()?;
        // Parameter numbers differ from `claim_routine` on purpose: the two statements
        // are otherwise textually identical, and the mutation case that guards the claim
        // anchors on that fragment, so it would land in whichever came first.
        let n = conn
            .execute(
                "UPDATE routines SET next_run_at = ?3, run_count = ?4
                   WHERE id = ?1 AND next_run_at IS ?2",
                params![
                    id,
                    written_next_run_at.to_rfc3339(),
                    restore_next_run_at.map(|t| t.to_rfc3339()),
                    restore_run_count
                ],
            )
            .map_err(map_err)?;
        Ok(n == 1)
    }

    pub fn claim_routine(
        &self,
        id: &str,
        expected_next_run_at: Option<DateTime<Utc>>,
        next_run_at: DateTime<Utc>,
        run_count: i64,
    ) -> Result<bool> {
        let conn = self.write_guard()?;
        exec_claim(&conn, id, expected_next_run_at, next_run_at, run_count)
    }

    /// Claim the slot and persist its prepared task together. Only a new task
    /// needs dispatch. An unfinished run takes precedence over a full queue.
    pub(crate) fn claim_and_queue(
        &self,
        routine: &RoutineRow,
        next: DateTime<Utc>,
        task: Result<TaskRow>,
    ) -> Result<Option<String>> {
        let mut conn = self.write_guard()?;
        let tx = conn.transaction().map_err(map_err)?;
        if !exec_claim(
            &tx,
            &routine.id,
            routine.next_run_at,
            next,
            routine.run_count + 1,
        )? {
            return Ok(None);
        }
        let skipped = tx
            .execute(
                &format!(
                    "UPDATE routines SET last_result = 'skipped', run_count = ?2
                      WHERE id = ?1 AND EXISTS (
                          SELECT 1 FROM ({UNFINISHED_TASKS})
                           WHERE routine_id = ?1 AND state <> 'paused'
                      )"
                ),
                params![routine.id, routine.run_count],
            )
            .map_err(map_err)?;
        if skipped == 1 {
            tx.commit().map_err(map_err)?;
            return Ok(None);
        }
        let queued = match task {
            Ok(row) if exec_enqueue(&tx, &row)? => {
                // A later manual restart of the paused task must not settle this new run.
                tx.execute(
                    &format!(
                        "UPDATE tasks SET checkpoint_json=json_remove(checkpoint_json, '$.routine_id')
                          WHERE id IN (SELECT id FROM ({UNFINISHED_TASKS})
                                        WHERE routine_id=?1 AND state='paused')"
                    ),
                    [&routine.id],
                )
                .map_err(map_err)?;
                Some(row.id)
            }
            Ok(_) => None,
            Err(e) => {
                tx.execute(
                    "UPDATE routines SET next_run_at = ?2, run_count = ?3 WHERE id = ?1",
                    params![
                        routine.id,
                        routine.next_run_at.map(|t| t.to_rfc3339()),
                        routine.run_count
                    ],
                )
                .map_err(map_err)?;
                let why = security::redact(&e.user_message());
                exec_outcome(&tx, &routine.id, RunOutcome::Failed, &why)?;
                None
            }
        };
        tx.commit().map_err(map_err)?;
        Ok(queued)
    }

    pub(crate) fn apply_routine_outcome(
        &self,
        id: &str,
        outcome: RunOutcome,
        why: &str,
    ) -> Result<()> {
        if outcome == RunOutcome::Neutral {
            return Ok(());
        }
        let conn = self.write_guard()?;
        exec_outcome(&conn, id, outcome, why)
    }

    pub fn advance_routine(
        &self,
        id: &str,
        next_run_at: DateTime<Utc>,
        run_count: i64,
    ) -> Result<()> {
        let conn = self.write_guard()?;
        conn.execute(
            "UPDATE routines SET next_run_at = ?1, run_count = ?2 WHERE id = ?3",
            params![next_run_at.to_rfc3339(), run_count, id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Bring a routine back in one statement: on, streak cleared, due now.
    ///
    /// Three separate writes let a tick claim the row between the second and the third,
    /// and the third would then put back the timestamp the tick had just moved — which
    /// is a second enqueue for one slot.
    pub fn resume_routine(&self, id: &str) -> Result<bool> {
        let conn = self.write_guard()?;
        let n = conn
            .execute(
                "UPDATE routines SET enabled = 1, failures = 0, last_result = ?1,
                        next_run_at = ?2
                   WHERE id = ?3",
                params!["resumed by hand", chrono::Utc::now().to_rfc3339(), id],
            )
            .map_err(map_err)?;
        Ok(n == 1)
    }

    /// Turn a routine on or off without touching its schedule.
    pub fn set_routine_enabled(&self, id: &str, enabled: bool) -> Result<bool> {
        let conn = self.write_guard()?;
        let n = conn
            .execute(
                "UPDATE routines SET enabled = ?1 WHERE id = ?2",
                params![if enabled { 1 } else { 0 }, id],
            )
            .map_err(map_err)?;
        Ok(n == 1)
    }

    /// Record a run's outcome without touching its schedule.
    pub fn set_routine_failures(
        &self,
        id: &str,
        failures: i64,
        last_result: Option<&str>,
    ) -> Result<()> {
        let conn = self.write_guard()?;
        conn.execute(
            "UPDATE routines SET failures = ?1, last_result = ?2 WHERE id = ?3",
            params![failures, last_result, id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Remove a routine. Reporting whether a row went is the caller's only way to
    /// tell "removed" from "there was never such an id", and `DELETE` alone says 0
    /// either way.
    pub fn delete_routine(&self, id: &str) -> Result<bool> {
        let conn = self.write_guard()?;
        let n = conn
            .execute("DELETE FROM routines WHERE id = ?1", rusqlite::params![id])
            .map_err(map_err)?;
        Ok(n > 0)
    }

    pub fn routines(&self) -> Result<Vec<RoutineRow>> {
        let conn = self.conn_guard()?;
        let mut stmt = conn
            .prepare("SELECT id, name, schedule, enabled, next_run_at, run_count, failures, last_result, task_template FROM routines ORDER BY name")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(RoutineRow {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    schedule: r.get(2)?,
                    enabled: r.get::<_, i64>(3)? != 0,
                    next_run_at: r.get::<_, Option<String>>(4)?.map(parse_time),
                    run_count: r.get(5)?,
                    failures: r.get(6)?,
                    last_result: r.get(7)?,
                    task_template: r.get(8)?,
                })
            })
            .map_err(map_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(map_err)?);
        }
        Ok(out)
    }
}
