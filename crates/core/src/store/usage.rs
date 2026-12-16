//! Usage events and daily metric counters: what a turn cost and what was summed.
//!
//! Moved out of `mod.rs` by subject (#32). Every charge is one `usage_events` row,
//! and the metric counters hold the daily totals the acceptance report reads.

use super::*;

impl Store {
    pub fn usage_between(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<UsageRow>> {
        let conn = self.conn_guard()?;
        let mut stmt = conn
            .prepare("SELECT kind, units, task_id, session_id, waived, created_at, meta_json, step FROM usage_events WHERE created_at >= ?1 AND created_at <= ?2")
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![from.to_rfc3339(), to.to_rfc3339()], |r| {
                Ok(UsageRow {
                    kind: r.get(0)?,
                    units: r.get(1)?,
                    task_id: r.get(2)?,
                    session_id: r.get(3)?,
                    waived: r.get::<_, i64>(4)? != 0,
                    created_at: parse_time(r.get::<_, String>(5)?),
                    meta_json: r.get(6)?,
                    step: r.get(7)?,
                })
            })
            .map_err(map_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(map_err)?);
        }
        Ok(out)
    }

    pub fn metric(&self, day: &str, name: &str) -> Result<f64> {
        let conn = self.conn_guard()?;
        let v: Option<f64> = conn
            .query_row(
                "SELECT value FROM metrics_daily WHERE day=?1 AND name=?2",
                params![day, name],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_err)?;
        Ok(v.unwrap_or(0.0))
    }

    pub fn insert_usage(&self, u: &UsageRow) -> Result<()> {
        let conn = self.write_guard()?;
        exec_usage(&conn, u)
    }

    /// Several increments as one unit. Four separate statements could leave a count
    /// with only some of the sums it is supposed to divide.
    pub(crate) fn bump_metrics(&self, day: &str, samples: &[(&str, f64)]) -> Result<()> {
        let mut conn = self.write_guard()?;
        let tx = conn.transaction().map_err(map_err)?;
        for (name, delta) in samples {
            tx.execute(
                "INSERT INTO metrics_daily (day, name, value) VALUES (?1,?2,?3)
                 ON CONFLICT(day, name) DO UPDATE SET value = value + excluded.value",
                params![day, name, delta],
            )
            .map_err(map_err)?;
        }
        tx.commit().map_err(map_err)?;
        Ok(())
    }
}

/// One `usage_events` insert, because there were two and a new column would have to be
/// added in both (#38). `commit_turn` and `insert_usage` differ in their transaction,
/// not in their row.
pub(super) fn exec_usage(conn: &rusqlite::Connection, u: &UsageRow) -> Result<()> {
    conn.execute(
        "INSERT INTO usage_events (kind, units, task_id, session_id, waived, created_at, meta_json, step)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            u.kind,
            u.units,
            u.task_id,
            u.session_id,
            u.waived as i64,
            u.created_at.to_rfc3339(),
            u.meta_json,
            u.step
        ],
    )
    .map_err(map_err)?;
    Ok(())
}
