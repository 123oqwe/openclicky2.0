//! Account deletion: eight ordered steps, each reported (tech-prd §08.3).
//!
//! The report is the product: "deleted" without a per-step result is a claim,
//! not evidence. System-level backups are explicitly out of scope.

use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::ports::Secrets;
use crate::store::Store;

#[derive(Debug, Clone)]
pub struct DeletionPaths {
    pub memory_dir: PathBuf,
    pub workspace_dir: PathBuf,
    pub log_dir: PathBuf,
    pub db_file: PathBuf,
    /// Written before the first step and removed when the last one succeeds, so a
    /// run that dies halfway can say what it already finished (#48).
    pub marker_file: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepResult {
    pub step: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub steps: Vec<StepResult>,
    pub out_of_scope: Vec<&'static str>,
    /// What a failed run left behind, so "half deleted" is a list rather than a
    /// suspicion. Entries are paths, except the keychain, which names its keys.
    pub remaining: Vec<String>,
}

impl Report {
    pub fn all_ok(&self) -> bool {
        self.steps.iter().all(|s| s.ok)
    }
    pub fn failures(&self) -> Vec<String> {
        self.steps
            .iter()
            .filter(|s| !s.ok)
            .map(|s| format!("{}: {}", s.step, s.detail))
            .collect()
    }
}

/// Record one step and return whether it finished.
fn record(report: &mut Report, step: &'static str, result: Result<()>) -> bool {
    match result {
        Ok(()) => {
            report.steps.push(StepResult {
                step,
                ok: true,
                detail: String::new(),
            });
            true
        }
        Err(e) => {
            report.steps.push(StepResult {
                step,
                ok: false,
                detail: e.user_message(),
            });
            false
        }
    }
}

const KEYCHAIN_KEYS: [&str; 3] = ["provider/default", "provider/openai", "provider/anthropic"];

fn remove_dir(path: &Path) -> Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(crate::error::Error::Io(format!("{}: {e}", path.display()))),
    }
}

fn remove_file(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(crate::error::Error::Io(format!("{}: {e}", path.display()))),
    }
}

/// A marker that cannot be read is treated as no marker. Every step tolerates a
/// target that is already gone, so the cost of forgetting is a repeated attempt.
fn left_last_time(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| {
            v.get("remaining").and_then(|r| r.as_array()).map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.as_str().map(str::to_string))
                    .collect()
            })
        })
        .unwrap_or_default()
}

fn write_marker(path: &Path, remaining: &[String]) -> Result<()> {
    let body = serde_json::json!({ "remaining": remaining });
    std::fs::write(path, body.to_string())
        .map_err(|e| crate::error::Error::Io(format!("{}: {e}", path.display())))
}

fn finish_marker(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(crate::error::Error::Io(format!("{}: {e}", path.display()))),
    }
}

/// Execute the deletion plan in order. Stops recording only on panic; every step
/// is attempted so the report shows exactly what remains.
///
/// A previous interrupted run is recorded but not resumed step by step. Skipping a
/// step because it succeeded once is wrong for this operation: the app recreates
/// the database and the data directories at start-up, so a skipped "close the
/// handle" leaves a live connection holding a file that step 5 then cannot unlink
/// on Windows, forever. Every step here is idempotent, which makes re-running the
/// whole plan the safe form of resuming.
pub fn execute(paths: &DeletionPaths, store: &Store, secrets: &dyn Secrets) -> Report {
    let mut report = Report {
        out_of_scope: vec![
            "系统级备份（Time Machine / Windows 备份）",
            "磁盘上已释放块的残留",
        ],
        ..Default::default()
    };
    // Written before the first step, so a run that dies mid-step still leaves the
    // evidence that a wipe was started and did not finish.
    let interrupted = left_last_time(&paths.marker_file);
    let _ = write_marker(&paths.marker_file, &interrupted);

    let step = |report: &mut Report,
                name: &'static str,
                remains: Vec<String>,
                run: &mut dyn FnMut() -> Result<()>| {
        if !record(report, name, run()) {
            report.remaining.extend(remains);
        }
    };

    step(
        &mut report,
        "1/8 sqlite rows and handle",
        vec![paths.db_file.display().to_string()],
        &mut || {
            // The handle closes whether or not the rows went: leaving it open keeps
            // the file locked on Windows, and step 5 would report a failure that
            // says nothing about what really happened.
            let rows = store.delete_everything().and_then(|r| match r.all_ok() {
                true => Ok(()),
                false => Err(crate::error::Error::Store(r.failures().join("; "))),
            });
            let closed = store.close();
            rows.and(closed)
        },
    );
    step(
        &mut report,
        "2/8 memory files",
        vec![paths.memory_dir.display().to_string()],
        &mut || remove_dir(&paths.memory_dir),
    );
    step(
        &mut report,
        "3/8 workspace and task artifacts",
        vec![paths.workspace_dir.display().to_string()],
        &mut || remove_dir(&paths.workspace_dir),
    );
    step(
        &mut report,
        "4/8 logs",
        vec![paths.log_dir.display().to_string()],
        &mut || remove_dir(&paths.log_dir),
    );
    step(
        &mut report,
        "5/8 database file",
        vec![paths.db_file.display().to_string()],
        &mut || remove_file(&paths.db_file),
    );
    step(
        &mut report,
        "6/8 sqlite side files",
        vec![
            paths.db_file.with_extension("db-wal").display().to_string(),
            paths.db_file.with_extension("db-shm").display().to_string(),
        ],
        &mut || {
            remove_file(&paths.db_file.with_extension("db-wal"))
                .and_then(|_| remove_file(&paths.db_file.with_extension("db-shm")))
        },
    );
    step(
        &mut report,
        "7/8 migration backup",
        vec![paths.db_file.with_extension("db.bak").display().to_string()],
        &mut || remove_file(&paths.db_file.with_extension("db.bak")),
    );
    step(
        &mut report,
        "8/8 keychain entries",
        KEYCHAIN_KEYS
            .iter()
            .map(|k| format!("keychain {k}"))
            .collect(),
        &mut || {
            let mut secret_result = Ok(());
            for key in KEYCHAIN_KEYS {
                if let Err(e) = secrets.delete(key) {
                    secret_result = Err(e);
                }
            }
            secret_result
        },
    );

    if report.all_ok() {
        if let Err(e) = finish_marker(&paths.marker_file) {
            report.remaining.push(e.to_string());
        }
    } else {
        let _ = write_marker(&paths.marker_file, &report.remaining);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::SecretString;
    use std::sync::Mutex;

    struct FakeSecrets {
        keys: Mutex<Vec<String>>,
    }

    impl Secrets for FakeSecrets {
        fn get(&self, _k: &str) -> Result<Option<SecretString>> {
            Ok(None)
        }
        fn set(&self, k: &str, _v: &SecretString) -> Result<()> {
            self.keys.lock().unwrap().push(k.to_string());
            Ok(())
        }
        fn delete(&self, k: &str) -> Result<()> {
            self.keys.lock().unwrap().retain(|x| x != k);
            Ok(())
        }
    }

    #[test]
    fn removes_every_local_artifact_and_reports_it() {
        let dir = tempfile::tempdir().unwrap();
        let memory = dir.path().join("memory");
        let workspace = dir.path().join("workspace");
        let logs = dir.path().join("logs");
        for d in [&memory, &workspace, &logs] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("x.txt"), "data").unwrap();
        }
        let db = dir.path().join("app.db");
        let store = Store::open(&db).unwrap();
        std::fs::write(dir.path().join("app.db-wal"), "wal").unwrap();
        std::fs::write(dir.path().join("app.db.bak"), "bak").unwrap();

        let secrets = FakeSecrets {
            keys: Mutex::new(vec!["provider/default".into()]),
        };
        let report = execute(
            &DeletionPaths {
                memory_dir: memory.clone(),
                workspace_dir: workspace.clone(),
                log_dir: logs.clone(),
                db_file: db.clone(),
                marker_file: dir.path().join("delete-in-progress.json"),
            },
            &store,
            &secrets,
        );

        assert!(report.all_ok(), "failures: {:?}", report.failures());
        assert!(!memory.exists());
        assert!(!workspace.exists());
        assert!(!logs.exists());
        assert!(!db.exists());
        assert!(!dir.path().join("app.db-wal").exists());
        assert!(!dir.path().join("app.db.bak").exists());
        assert!(secrets.keys.lock().unwrap().is_empty());
        assert_eq!(report.steps.len(), 8);
        assert!(report.out_of_scope.iter().any(|s| s.contains("备份")));
    }

    #[test]
    fn missing_paths_are_not_failures() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("app.db")).unwrap();
        let secrets = FakeSecrets {
            keys: Mutex::new(vec![]),
        };
        let report = execute(
            &DeletionPaths {
                memory_dir: dir.path().join("nope"),
                workspace_dir: dir.path().join("nope2"),
                log_dir: dir.path().join("nope3"),
                db_file: dir.path().join("app.db"),
                marker_file: dir.path().join("delete-in-progress.json"),
            },
            &store,
            &secrets,
        );
        assert!(report.all_ok(), "failures: {:?}", report.failures());
    }

    #[test]
    fn deletion_releases_the_database_handle_before_removing_files() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("app.db");
        let store = Store::open(&db).unwrap();
        let report = execute(
            &DeletionPaths {
                memory_dir: dir.path().join("memory"),
                workspace_dir: dir.path().join("workspace"),
                log_dir: dir.path().join("logs"),
                db_file: db.clone(),
                marker_file: dir.path().join("delete-in-progress.json"),
            },
            &store,
            &EmptyVault,
        );

        assert!(report.all_ok(), "failures: {:?}", report.failures());
        assert!(
            store.version().is_err(),
            "the connection must be closed before the file is unlinked; Windows refuses otherwise"
        );
        assert!(store.close().is_ok(), "closing twice stays a no-op");
        assert!(!db.exists());
    }

    #[test]
    fn a_table_that_refuses_to_empty_fails_step_one() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("app.db");
        let store = Store::open(&db).unwrap();
        store.drop_table_for_test("messages").unwrap();
        let report = execute(
            &DeletionPaths {
                memory_dir: dir.path().join("memory"),
                workspace_dir: dir.path().join("workspace"),
                log_dir: dir.path().join("logs"),
                db_file: db.clone(),
                marker_file: dir.path().join("delete-in-progress.json"),
            },
            &store,
            &EmptyVault,
        );

        assert!(
            !report.all_ok(),
            "a failed table must show up in the report"
        );
        let first = &report.failures()[0];
        assert!(first.starts_with("1/8"), "{first}");
        assert!(first.contains("messages"), "{first}");
        assert!(
            !db.exists(),
            "the file still goes, even when the row wipe reports a failure"
        );
    }

    /// A keychain with nothing in it, for the cases below.
    struct EmptyVault;
    impl Secrets for EmptyVault {
        fn get(&self, _k: &str) -> Result<Option<SecretString>> {
            Ok(None)
        }
        fn set(&self, _k: &str, _v: &SecretString) -> Result<()> {
            Ok(())
        }
        fn delete(&self, _k: &str) -> Result<()> {
            Ok(())
        }
    }
    /// A privacy promise that half-finishes leaves the person with no way to know
    /// what survived. Step 3 failed, step 1 already dropped the rows and the file,
    /// and nothing wrote down that the rest never ran (#48).
    #[test]
    fn a_failed_step_leaves_a_marker_that_names_what_remains() {
        let dir = tempfile::tempdir().unwrap();
        let memory = dir.path().join("memory");
        std::fs::create_dir_all(&memory).unwrap();
        // A file where the workspace directory should be: `remove_dir_all` refuses
        // it on every platform, with no chmod and no root surprise.
        let workspace = dir.path().join("workspace");
        std::fs::write(&workspace, "not a directory").unwrap();
        let db = dir.path().join("app.db");
        let store = Store::open(&db).unwrap();
        let markers = dir.path().join("delete-in-progress.json");

        let report = execute(
            &DeletionPaths {
                memory_dir: memory.clone(),
                workspace_dir: workspace.clone(),
                log_dir: dir.path().join("logs"),
                db_file: db.clone(),
                marker_file: markers.clone(),
            },
            &store,
            &EmptyVault,
        );

        assert!(!report.all_ok(), "the workspace step has to fail");
        assert!(
            report.remaining.contains(&workspace.display().to_string()),
            "the report has to name what survived: {:?}",
            report.remaining
        );
        assert!(
            markers.exists(),
            "an unfinished deletion has to be recorded"
        );
        // Parsed, not grepped: a Windows path inside JSON is `C:\\Users\\…`, so a
        // substring test against the raw file looks for a string that is not in it
        // and then passes or fails for the wrong reason.
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&markers).unwrap()).unwrap();
        let recorded: Vec<String> = written["remaining"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert!(
            recorded.contains(&workspace.display().to_string()),
            "the marker keeps what survived, so the next launch can say it: {recorded:?}"
        );
        assert!(
            !recorded.contains(&memory.display().to_string()),
            "a path that is gone is not left on the list: {recorded:?}"
        );
        assert!(!memory.exists(), "the steps before the failure still ran");
    }

    /// The second run is the same operation finishing. It re-runs every step
    /// rather than skipping the ones that succeeded before: the app recreates the
    /// database and the data directories at start-up, so a skipped "close the
    /// handle" would leave a live connection holding a file that step 5 cannot
    /// unlink on Windows.
    #[test]
    fn the_second_run_finishes_the_job_and_clears_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let memory = dir.path().join("memory");
        std::fs::create_dir_all(&memory).unwrap();
        let blocked = dir.path().join("workspace");
        std::fs::write(&blocked, "not a directory").unwrap();
        let db = dir.path().join("app.db");
        let markers = dir.path().join("delete-in-progress.json");
        let paths_with = |workspace: &Path| DeletionPaths {
            memory_dir: memory.clone(),
            workspace_dir: workspace.to_path_buf(),
            log_dir: dir.path().join("logs"),
            db_file: db.clone(),
            marker_file: markers.clone(),
        };

        let store = Store::open(&db).unwrap();
        let first = execute(&paths_with(&blocked), &store, &EmptyVault);
        assert!(!first.all_ok());
        assert!(markers.exists(), "the interrupted run leaves a marker");

        // A restart: the handle from the first run is gone and the workspace exists
        // again, which is what the app does on the next launch.
        std::fs::remove_file(&blocked).unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("half-written.txt"), "leftover").unwrap();
        let store = Store::open(&db).unwrap();
        let second = execute(&paths_with(&workspace), &store, &EmptyVault);

        assert!(second.all_ok(), "failures: {:?}", second.failures());
        assert_eq!(second.steps.len(), 8, "every step is attempted again");
        assert!(second.remaining.is_empty(), "{:?}", second.remaining);
        assert!(!workspace.exists(), "the leftover workspace is removed now");
        assert!(
            !markers.exists(),
            "a finished deletion leaves no marker behind"
        );
    }
}
