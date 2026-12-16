//! Waiting tasks, their park and their resume.
//!
//! Moved out of `mod.rs` by subject (#32): the same transitions, unchanged. A
//! task's waiting marker expires, a stale sweep parks only the row it read, and
//! a failed task lifts back to running once.

use super::*;

impl Store {
    /// Record when a task entered `waiting_approval`/`waiting_user` so the
    /// watchdog can expire it instead of parking forever.
    pub fn mark_waiting(&self, id: &str, epoch: i64, since: DateTime<Utc>) -> Result<()> {
        let conn = self.write_guard()?;
        let changed = conn
            .execute(
                "UPDATE tasks SET waiting_since=?3, updated_at=?3 WHERE id=?1 AND epoch=?2",
                params![id, epoch, since.to_rfc3339()],
            )
            .map_err(map_err)?;
        if changed == 0 {
            return Err(Error::State("任务所有权已失效（epoch 过期）".into()));
        }
        Ok(())
    }

    /// Clear the waiting marker whenever the task leaves a waiting state.
    pub fn clear_waiting(&self, id: &str) -> Result<()> {
        let conn = self.write_guard()?;
        conn.execute(
            "UPDATE tasks SET waiting_since=NULL WHERE id=?1",
            params![id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Tasks that have been waiting longer than the cutoff. Used by the
    /// watchdog to move them to `Paused(waiting_timeout)`.
    pub fn stale_waiting(&self, cutoff: DateTime<Utc>) -> Result<Vec<TaskRow>> {
        let conn = self.conn_guard()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, name, goal, state, checkpoint_json, created_at, updated_at, heartbeat_at,
                        epoch, units, steps_done, result, error_code, owner, retries, prompt_version,
                        tool_schema_version, waiting_since
                 FROM tasks WHERE waiting_since IS NOT NULL AND waiting_since < ?1",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![cutoff.to_rfc3339()], row_to_task)
            .map_err(map_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(map_err)?);
        }
        Ok(out)
    }

    /// Park a row that cannot be parsed, without parsing it. A row that holds a
    /// queue slot and refuses to be read would otherwise lock task creation
    /// forever, because every other release path goes through `from_row`.
    pub fn park_unreadable(
        &self,
        task_id: &str,
        code: &str,
        repaired_checkpoint: &str,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let conn = self.write_guard()?;
        conn.execute(
            "UPDATE tasks SET state='paused', error_code=?1, checkpoint_json=?2, updated_at=?3
             WHERE id=?4",
            params![code, repaired_checkpoint, now.to_rfc3339(), task_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub(crate) fn claim_task(
        &self,
        task: &TaskRow,
        next: &str,
        owner: &str,
        epoch: i64,
        error_code: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let mut conn = self.write_guard()?;
        let tx = conn.transaction().map_err(map_err)?;
        let changed = tx
            .execute(
                "UPDATE tasks
                    SET state=?1, owner=?2, epoch=?3,
                        checkpoint_json=CASE WHEN state IN ('waiting_approval','waiting_user')
                                             THEN ?4 ELSE checkpoint_json END,
                        error_code=?5, result=NULL,
                        updated_at=?6, heartbeat_at=?6, waiting_since=NULL
                  WHERE id=?7 AND state=?8 AND owner=?9 AND epoch=?10 AND steps_done=?11",
                params![
                    next,
                    owner,
                    epoch,
                    task.checkpoint_json,
                    error_code,
                    now.to_rfc3339(),
                    task.id,
                    task.state,
                    task.owner,
                    task.epoch,
                    task.steps_done
                ],
            )
            .map_err(map_err)?;
        if changed == 1 && error_code == Some(crate::error::TaskCode::Denied.as_str()) {
            exec_approval_decision(&tx, &task.id, task.steps_done, false, now)?;
        }
        tx.commit().map_err(map_err)?;
        Ok(changed > 0)
    }

    pub(crate) fn cancel_if_owned(
        &self,
        task_id: &str,
        epoch: i64,
        allow_failed: bool,
        result: &str,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let conn = self.write_guard()?;
        let changed = conn
            .execute(
                "UPDATE tasks
                    SET state='canceled', result=?1, error_code=NULL, epoch=epoch+1, waiting_since=NULL,
                        heartbeat_at=?2, updated_at=?2
                  WHERE id=?3 AND epoch=?4
                    AND (state IN ('queued','running','waiting_user','waiting_approval','paused')
                         OR (state='failed' AND ?5))",
                params![result, now.to_rfc3339(), task_id, epoch, allow_failed],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// A sweep may have read the task just before another runner finished it.
    /// Never write the old checkpoint back over an answer or a routine outcome.
    pub(crate) fn park_if_unchanged(
        &self,
        row: &TaskRow,
        code: &str,
        result: &str,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let conn = self.write_guard()?;
        let changed = conn
            .execute(
                "UPDATE tasks SET state='paused', epoch=epoch+1, error_code=?1, result=?2,
                        heartbeat_at=?3, updated_at=?3, waiting_since=NULL
                  WHERE id=?4 AND epoch=?5 AND state=?6 AND updated_at=?7
                    AND heartbeat_at IS ?8 AND waiting_since IS ?9
                    AND state IN ('running','waiting_user','waiting_approval')",
                params![
                    code,
                    result,
                    now.to_rfc3339(),
                    row.id,
                    row.epoch,
                    row.state,
                    row.updated_at.to_rfc3339(),
                    row.heartbeat_at.map(|t| t.to_rfc3339()),
                    row.waiting_since.map(|t| t.to_rfc3339())
                ],
            )
            .map_err(map_err)?;
        Ok(changed == 1)
    }

    /// Park a queue row, but only if it is still the row we looked at.
    ///
    /// Reading and writing separately let a worker that had just moved the task to
    /// `Running` be overwritten back to `Paused`: the sweep would kill a live task.
    /// Returns whether a row changed, so the caller counts only what it parked.
    pub fn park_queued(
        &self,
        task_id: &str,
        epoch: i64,
        code: &str,
        result: &str,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let conn = self.write_guard()?;
        let changed = conn
            .execute(
                "UPDATE tasks\n                    SET state='paused', error_code=?1, result=?2, epoch=epoch+1, updated_at=?3\n                  WHERE id=?4 AND state='queued' AND epoch=?5",
                params![code, result, now.to_rfc3339(), task_id, epoch],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Lift a failed task back to running, once.
    ///
    /// `resume` used to read the row, add one to `retries` and write the whole row back, so
    /// two resumers could both count the same attempt or resurrect a task the other had
    /// already moved on. Conditioned on state and epoch, this either wins or reports that
    /// it lost.
    pub fn resume_failed(
        &self,
        task_id: &str,
        epoch: i64,
        owner: &str,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let conn = self.write_guard()?;
        let changed = conn
            .execute(
                "UPDATE tasks
                    SET state='running', retries=retries+1, epoch=epoch+1, owner=?1,
                        error_code=NULL, result=NULL, updated_at=?2
                  WHERE id=?3 AND state='failed' AND epoch=?4",
                params![owner, now.to_rfc3339(), task_id, epoch],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Lift a failed task back to running, once.
    ///
    /// `resume` used to read the row, add one to `retries` and write the whole row back, so
    /// two resumers could both count the same attempt or resurrect a task the other had
    /// already moved on. Conditioned on state and epoch, this either wins or reports that
    /// it lost.
    pub fn set_pause_reason(&self, task_id: &str, reason: Option<&str>) -> Result<()> {
        let conn = self.write_guard()?;
        conn.execute(
            "UPDATE tasks SET pause_reason=?1 WHERE id=?2",
            params![reason, task_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub fn pause_reason(&self, task_id: &str) -> Result<Option<String>> {
        let conn = self.conn_guard()?;
        let row: Option<Option<String>> = conn
            .query_row(
                "SELECT pause_reason FROM tasks WHERE id=?1",
                params![task_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_err)?;
        Ok(row.flatten())
    }
}
