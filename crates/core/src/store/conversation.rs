//! Sessions and their messages: what a follow-up question is a follow-up to.
//!
//! Moved out of `mod.rs` by subject (#32). `commit_turn` is the one write that puts
//! messages, the usage row and a task state change in a single transaction, so an
//! answer and its charge live or die together.

use super::*;

impl Store {
    pub fn insert_session(&self, kind: &str, now: DateTime<Utc>) -> Result<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let conn = self.write_guard()?;
        conn.execute(
            "INSERT INTO sessions (id, created_at, kind) VALUES (?1, ?2, ?3)",
            params![id, now.to_rfc3339(), kind],
        )
        .map_err(map_err)?;
        Ok(id)
    }

    pub fn append_message(&self, m: &MessageRow) -> Result<()> {
        let conn = self.write_guard()?;
        exec_message(&conn, m)
    }

    /// Single transaction: messages + usage + task state. Prevents "reply saved
    /// but usage not recorded" (INV-D2).
    pub fn commit_turn(&self, turn: &Turn) -> Result<()> {
        let mut conn = self.write_guard()?;
        // Reserve the write before reading a task's current routine link.
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        for m in &turn.messages {
            exec_message(&tx, m)?;
        }
        if let Some(u) = &turn.usage {
            exec_usage(&tx, u)?;
        }
        if let Some(t) = &turn.task_update {
            let pending = routines::pending_outcome(&tx, t)?;
            let changed = tx
                .execute(
                    "UPDATE tasks SET state=?2, checkpoint_json=?3, heartbeat_at=?4,
                        units=COALESCE(?5, units), steps_done=COALESCE(?6, steps_done),
                        result=?7, error_code=?8, updated_at=?9,
                        waiting_since=CASE WHEN ?2 IN ('waiting_user','waiting_approval')
                                           THEN COALESCE(?4, ?9) END
                     WHERE id=?1 AND epoch=?10 AND state=?11 AND owner=?12
                       AND state NOT IN ('completed','completed_unverified','failed','canceled')",
                    params![
                        t.task_id,
                        t.state,
                        t.checkpoint_json,
                        t.heartbeat_at.map(|h| h.to_rfc3339()),
                        t.units,
                        t.steps_done,
                        t.result,
                        t.error_code,
                        Utc::now().to_rfc3339(),
                        t.expected_epoch,
                        t.expected_state,
                        t.expected_owner
                    ],
                )
                .map_err(map_err)?;
            if changed == 0 {
                return Err(Error::State("任务所有权已失效（epoch 过期）".into()));
            }
            if let Some((id, outcome)) = pending {
                routines::exec_outcome(&tx, &id, outcome, routines::failure_reason(t))?;
            }
        }
        tx.commit().map_err(map_err)
    }

    pub fn recent_messages(&self, session_id: &str, limit: usize) -> Result<Vec<MessageRow>> {
        let conn = self.conn_guard()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, session_id, role, content, model, created_at, meta_json
                 FROM messages WHERE session_id=?1 ORDER BY created_at DESC, rowid DESC LIMIT ?2",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![session_id, limit as i64], |r| {
                Ok(MessageRow {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    role: r.get(2)?,
                    content: r.get(3)?,
                    model: r.get(4)?,
                    created_at: parse_time(r.get::<_, String>(5)?),
                    meta_json: r.get(6)?,
                })
            })
            .map_err(map_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(map_err)?);
        }
        out.reverse();
        Ok(out)
    }

    /// Full-text search over message bodies. The index carries no copy of the
    /// text, so the row is read back from `messages`.
    pub fn search_messages(&self, query: &str, limit: usize) -> Result<Vec<MessageRow>> {
        let conn = self.conn_guard()?;
        let mut stmt = conn
            .prepare(
                "SELECT m.id, m.session_id, m.role, m.content, m.model, m.created_at, m.meta_json
                 FROM messages_fts f JOIN messages m ON m.rowid = f.rowid
                 WHERE messages_fts MATCH ?1 ORDER BY rank LIMIT ?2",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![query, limit as i64], |r| {
                Ok(MessageRow {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    role: r.get(2)?,
                    content: r.get(3)?,
                    model: r.get(4)?,
                    created_at: parse_time(r.get::<_, String>(5)?),
                    meta_json: r.get(6)?,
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
