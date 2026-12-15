//! Artifact rows: the files a task says it produced.
//!
//! Moved out of `mod.rs` by subject (#32). A directory is not an artifact — finish
//! counts only regular files — so this table holds what a person can open.

use super::*;

impl Store {
    pub fn record_artifact(&self, a: &ArtifactRow) -> Result<()> {
        let conn = self.write_guard()?;
        conn.execute(
            "INSERT INTO artifacts (id, task_id, path, kind, bytes, sha256, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                a.id,
                a.task_id,
                a.path,
                a.kind,
                a.bytes,
                a.sha256,
                a.created_at.to_rfc3339()
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub fn artifacts_for_task(&self, task_id: &str) -> Result<Vec<ArtifactRow>> {
        let conn = self.conn_guard()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, task_id, path, kind, bytes, sha256, created_at
                 FROM artifacts WHERE task_id=?1 ORDER BY created_at",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![task_id], |r| {
                Ok(ArtifactRow {
                    id: r.get(0)?,
                    task_id: r.get(1)?,
                    path: r.get(2)?,
                    kind: r.get(3)?,
                    bytes: r.get(4)?,
                    sha256: r.get(5)?,
                    created_at: parse_time(r.get::<_, String>(6)?),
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
