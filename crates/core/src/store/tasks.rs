//! Task rows and their steps: what a task is, and the record of what it did.
//!
//! Moved out of `mod.rs` by subject (#32). A step and its charge are written
//! together, so a task's history and its usage cannot drift apart (#38).

use super::*;

impl Store {
    pub(crate) fn queue_task(&self, row: &TaskRow) -> Result<()> {
        let mut conn = self.write_guard()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        if !exec_enqueue(&tx, row)? {
            return Err(Error::QueueFull);
        }
        tx.commit().map_err(map_err)
    }

    pub fn upsert_task(&self, t: &TaskRow) -> Result<()> {
        let conn = self.write_guard()?;
        exec_upsert_task(&conn, t)
    }

    pub fn task(&self, id: &str) -> Result<Option<TaskRow>> {
        let conn = self.conn_guard()?;
        conn.query_row(
            "SELECT id, name, goal, state, checkpoint_json, created_at, updated_at, heartbeat_at,
                    epoch, units, steps_done, result, error_code, owner, retries, prompt_version, tool_schema_version, waiting_since FROM tasks WHERE id=?1",
            params![id],
            row_to_task,
        )
        .optional()
        .map_err(map_err)
    }

    pub fn list_tasks(&self, state: Option<&str>) -> Result<Vec<TaskRow>> {
        let conn = self.conn_guard()?;
        let sql = match state {
            Some(_) => "SELECT id, name, goal, state, checkpoint_json, created_at, updated_at, heartbeat_at, epoch, units, steps_done, result, error_code, owner, retries, prompt_version, tool_schema_version, waiting_since FROM tasks WHERE state=?1 ORDER BY updated_at DESC",
            None => "SELECT id, name, goal, state, checkpoint_json, created_at, updated_at, heartbeat_at, epoch, units, steps_done, result, error_code, owner, retries, prompt_version, tool_schema_version, waiting_since FROM tasks ORDER BY updated_at DESC",
        };
        let mut stmt = conn.prepare(sql).map_err(map_err)?;
        let mut out = Vec::new();
        if let Some(s) = state {
            let rows = stmt.query_map(params![s], row_to_task).map_err(map_err)?;
            for r in rows {
                out.push(r.map_err(map_err)?);
            }
        } else {
            let rows = stmt.query_map([], row_to_task).map_err(map_err)?;
            for r in rows {
                out.push(r.map_err(map_err)?);
            }
        }
        Ok(out)
    }

    pub fn record_step(&self, s: &StepRecord) -> Result<()> {
        let conn = self.write_guard()?;
        exec_step(&conn, s)
    }

    /// A step and the charge for it, in one transaction: the step is what the person
    /// paid for, and INV-D2 is about the gap between them (#38).
    pub fn record_step_with_usage(&self, s: &StepRecord, usage: &UsageRow) -> Result<()> {
        let mut conn = self.write_guard()?;
        let tx = conn.transaction().map_err(map_err)?;
        exec_step(&tx, s)?;
        exec_usage(&tx, usage)?;
        tx.commit().map_err(map_err)?;
        Ok(())
    }

    pub fn steps(&self, task_id: &str) -> Result<Vec<StepRecord>> {
        let conn = self.conn_guard()?;
        let mut stmt = conn
            .prepare("SELECT task_id, step, kind, tool, request_json, result_json, ok, code, created_at FROM task_steps WHERE task_id=?1 ORDER BY id")
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![task_id], |r| {
                Ok(StepRecord {
                    task_id: r.get(0)?,
                    step: r.get(1)?,
                    kind: r.get(2)?,
                    tool: r.get(3)?,
                    request_json: r.get(4)?,
                    result_json: r.get(5)?,
                    ok: r.get::<_, i64>(6)? != 0,
                    code: r.get(7)?,
                    created_at: parse_time(r.get::<_, String>(8)?),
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

/// Digest helper so audit rows never store raw arguments (ADR-0009).
fn exec_step(conn: &rusqlite::Connection, s: &StepRecord) -> Result<()> {
    conn.execute(
        "INSERT INTO task_steps (task_id, step, kind, tool, request_json, result_json, ok, code, created_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![s.task_id, s.step, s.kind, s.tool, s.request_json, s.result_json, s.ok as i64, s.code, s.created_at.to_rfc3339()],
    )
    .map_err(map_err)?;
    Ok(())
}
