//! Approval rows: the ledger behind the consent card.
//!
//! Moved out of `mod.rs` by subject, not changed (#32). An approval is one row per
//! (task, step): asking twice keeps the first, deciding twice returns false, and a
//! grant is consumed once so a replayed step cannot reuse a spent permission.

use super::*;

impl Store {
    pub fn insert_approval(&self, a: &ApprovalRow) -> Result<()> {
        let conn = self.write_guard()?;
        conn.execute(
            "INSERT INTO approvals
             (id, task_id, step, tool, risk, args_digest, prompt_json, decision, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(task_id, step) DO NOTHING",
            params![
                a.id,
                a.task_id,
                a.step,
                a.tool,
                a.risk,
                a.args_digest,
                a.prompt_json,
                a.decision,
                a.created_at.to_rfc3339()
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub fn decide_approval(
        &self,
        task_id: &str,
        step: i64,
        allowed: bool,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let conn = self.write_guard()?;
        exec_approval_decision(&conn, task_id, step, allowed, now)
    }

    pub fn consume_approval(&self, task_id: &str, step: i64, now: DateTime<Utc>) -> Result<bool> {
        let conn = self.write_guard()?;
        let changed = conn
            .execute(
                "UPDATE approvals SET consumed_at=?1
                 WHERE task_id=?2 AND step=?3 AND decision='allowed' AND consumed_at IS NULL",
                params![now.to_rfc3339(), task_id, step],
            )
            .map_err(map_err)?;
        Ok(changed == 1)
    }

    pub fn pending_approvals(&self) -> Result<Vec<ApprovalRow>> {
        let conn = self.conn_guard()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, task_id, step, tool, risk, args_digest, prompt_json, decision,
                        created_at, decided_at, consumed_at
                 FROM approvals WHERE decision='pending' ORDER BY created_at",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ApprovalRow {
                    id: r.get(0)?,
                    task_id: r.get(1)?,
                    step: r.get(2)?,
                    tool: r.get(3)?,
                    risk: r.get(4)?,
                    args_digest: r.get(5)?,
                    prompt_json: r.get(6)?,
                    decision: r.get(7)?,
                    created_at: parse_time(r.get::<_, String>(8)?),
                    decided_at: r.get::<_, Option<String>>(9)?.map(parse_time),
                    consumed_at: r.get::<_, Option<String>>(10)?.map(parse_time),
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
