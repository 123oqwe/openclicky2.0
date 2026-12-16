//! What was heard and what it meant: the dictionary entries the user taught.
//!
//! Moved out of `mod.rs` by subject (#32). One row per heard phrase, the latest
//! correction winning.

use super::*;

impl Store {
    pub fn upsert_dict(&self, heard: &str, corrected: &str, now: DateTime<Utc>) -> Result<()> {
        let conn = self.write_guard()?;
        conn.execute(
            "INSERT INTO dict_entries (heard, corrected, learned_at) VALUES (?1,?2,?3)
             ON CONFLICT(heard) DO UPDATE SET corrected=excluded.corrected, learned_at=excluded.learned_at",
            params![heard, corrected, now.to_rfc3339()],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub fn dict(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn_guard()?;
        let mut stmt = conn
            .prepare("SELECT heard, corrected FROM dict_entries ORDER BY learned_at DESC")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(map_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(map_err)?);
        }
        Ok(out)
    }
}
