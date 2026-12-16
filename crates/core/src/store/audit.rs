//! The append-only audit log of tool calls.
//!
//! Moved out of `mod.rs` by subject (#32). Rows are inserted and never rewritten,
//! so the acceptance report can cite what a task actually did.

use super::*;

impl Store {
    pub fn audit(&self, a: &AuditRow) -> Result<()> {
        let conn = self.write_guard()?;
        conn.execute(
            "INSERT INTO audit_log (task_id, tool, risk, args_digest, outcome, created_at) VALUES (?1,?2,?3,?4,?5,?6)",
            params![a.task_id, a.tool, a.risk, a.args_digest, a.outcome, a.created_at.to_rfc3339()],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Audit evidence for one task, oldest first. The write side has to stay
    /// append-only; this is the read side the acceptance report cites.
    pub fn audit_rows(&self, task_id: &str) -> Result<Vec<AuditRow>> {
        let conn = self.conn_guard()?;
        let mut stmt = conn
            .prepare(
                "SELECT task_id, tool, risk, args_digest, outcome, created_at
                 FROM audit_log WHERE task_id=?1 ORDER BY id",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![task_id], |r| {
                Ok(AuditRow {
                    task_id: r.get(0)?,
                    tool: r.get(1)?,
                    risk: r.get(2)?,
                    args_digest: r.get(3)?,
                    outcome: r.get(4)?,
                    created_at: parse_time(r.get::<_, String>(5)?),
                })
            })
            .map_err(map_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(map_err)?);
        }
        Ok(out)
    }
}
