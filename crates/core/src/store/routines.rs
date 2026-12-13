//! Routine storage.
//!
//! These seven methods share a table and a subject; nothing here reads or writes
//! anything the rest of the store does not. Split out so `mod.rs` stops being the
//! file every change has to open, not because the SQL changed.

use super::*;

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

    /// Move a routine's slot without touching its failure streak.
    ///
    /// Targeted updates, not `upsert_routine` with a stale snapshot: a row read before
    /// the run still carries the slot that run consumed, and writing it back made the
    /// routine due again on the next tick.
    /// Move a routine's clock forward only if it still reads what the caller saw.
    ///
    /// Two schedulers — the desktop shell and `openclicky daemon` — can read the same
    /// due row before either advances it, and each would then create a task for one
    /// slot. The `AND` is what makes one of them lose: SQLite reports how many rows
    /// the statement touched, and only a 1 means this caller now owns that slot.
    ///
    /// A plain `advance_routine` cannot do this, and is kept for the paths that are
    /// not competing for a row (a completion, a pause).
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
        let n = conn
            .execute(
                // `enabled = 1` is part of the claim, not just of the due-list read:
                // `routine pause` can land between a tick reading the row and claiming
                // it, and a claim that ignored the flag would enqueue a routine the user
                // had just switched off.
                "UPDATE routines SET next_run_at = ?1, run_count = ?2
                   WHERE id = ?3 AND next_run_at IS ?4 AND enabled = 1",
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
    ///
    /// On also clears the failure streak, in the same statement. Three failures
    /// pause a routine while leaving it enabled, and the window's switch is how
    /// that count is forgiven. A second write — `resume_routine`, which also
    /// sets `next_run_at` to now — lets a tick claim the row and then have the
    /// timestamp it just moved put back, which enqueues the slot again. Off
    /// leaves the streak: turning it back on is the moment it is cleared.
    pub fn set_routine_enabled(&self, id: &str, enabled: bool) -> Result<bool> {
        let conn = self.write_guard()?;
        let sql = if enabled {
            "UPDATE routines SET enabled = 1, failures = 0 WHERE id = ?1"
        } else {
            "UPDATE routines SET enabled = 0 WHERE id = ?1"
        };
        let n = conn.execute(sql, params![id]).map_err(map_err)?;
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
