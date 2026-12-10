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

/// What happened to one step. `Skipped` exists because a resumed run is the same
/// operation finishing: reporting an already-completed step as done again would be
/// a claim that this run removed something it did not touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepResult {
    pub step: &'static str,
    pub outcome: Outcome,
    pub detail: String,
}

impl StepResult {
    pub fn is_ok(&self) -> bool {
        matches!(self.outcome, Outcome::Done | Outcome::Skipped)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub steps: Vec<StepResult>,
    pub out_of_scope: Vec<&'static str>,
    /// The paths a failed run left behind, so "half deleted" is a list rather than
    /// a suspicion.
    pub remaining: Vec<String>,
}

impl Report {
    pub fn all_ok(&self) -> bool {
        self.steps.iter().all(StepResult::is_ok)
    }
    pub fn failures(&self) -> Vec<String> {
        self.steps
            .iter()
            .filter(|s| !s.is_ok())
            .map(|s| format!("{}: {}", s.step, s.detail))
            .collect()
    }
}

/// Record one step and return whether it finished, so the marker can be updated
/// straight after it.
fn record(report: &mut Report, step: &'static str, result: Result<()>) -> bool {
    match result {
        Ok(()) => {
            report.steps.push(StepResult {
                step,
                outcome: Outcome::Done,
                detail: String::new(),
            });
            true
        }
        Err(e) => {
            report.steps.push(StepResult {
                step,
                outcome: Outcome::Failed,
                detail: e.user_message(),
            });
            false
        }
    }
}

/// The steps that finished in an earlier run, by name. A marker that cannot be
/// read is treated as empty: the operation is idempotent, so the worst case of
/// forgetting is repeating work that already succeeds when repeated.
fn already_done(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| {
            v.get("done").and_then(|d| d.as_array()).map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.as_str().map(str::to_string))
                    .collect()
            })
        })
        .unwrap_or_default()
}

fn write_marker(path: &Path, done: &[String]) -> Result<()> {
    let body = serde_json::json!({ "done": done });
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

/// Execute the deletion plan in order. Stops recording only on panic; every step
/// is attempted so the report shows exactly what remains.
pub fn execute(paths: &DeletionPaths, store: &Store, secrets: &dyn Secrets) -> Report {
    let mut report = Report {
        out_of_scope: vec![
            "系统级备份（Time Machine / Windows 备份）",
            "磁盘上已释放块的残留",
        ],
        ..Default::default()
    };
    // The marker is written before the first step: a run that dies between steps
    // still leaves the list of what it was attempting.
    let done_before = already_done(&paths.marker_file);
    if let Err(e) = write_marker(&paths.marker_file, &done_before) {
        report
            .remaining
            .push(paths.marker_file.display().to_string());
        let _ = e;
    }
    let mut done: Vec<String> = done_before.clone();

    let mut step = |report: &mut Report,
                    name: &'static str,
                    remains: &Path,
                    run: &mut dyn FnMut() -> Result<()>| {
        if done.iter().any(|d| d == name) {
            report.steps.push(StepResult {
                step: name,
                outcome: Outcome::Skipped,
                detail: String::new(),
            });
            return;
        }
        let result = run();
        if record(report, name, result) {
            done.push(name.to_string());
            let _ = write_marker(&paths.marker_file, &done);
        } else {
            report.remaining.push(remains.display().to_string());
        }
    };

    step(
        &mut report,
        "1/8 sqlite rows and handle",
        &paths.db_file,
        &mut || {
            store.delete_everything().and_then(|r| match r.all_ok() {
                true => Ok(()),
                false => Err(crate::error::Error::Store(r.failures().join("; "))),
            })?;
            store.close()
        },
    );
    step(
        &mut report,
        "2/8 memory files",
        &paths.memory_dir,
        &mut || remove_dir(&paths.memory_dir),
    );
    step(
        &mut report,
        "3/8 workspace and task artifacts",
        &paths.workspace_dir,
        &mut || remove_dir(&paths.workspace_dir),
    );
    step(&mut report, "4/8 logs", &paths.log_dir, &mut || {
        remove_dir(&paths.log_dir)
    });
    step(
        &mut report,
        "5/8 database file",
        &paths.db_file,
        &mut || remove_file(&paths.db_file),
    );
    step(
        &mut report,
        "6/8 sqlite side files",
        &paths.db_file,
        &mut || {
            remove_file(&paths.db_file.with_extension("db-wal"))
                .and_then(|_| remove_file(&paths.db_file.with_extension("db-shm")))
        },
    );
    step(
        &mut report,
        "7/8 migration backup",
        &paths.db_file,
        &mut || remove_file(&paths.db_file.with_extension("db.bak")),
    );
    step(
        &mut report,
        "8/8 keychain entries",
        &paths.marker_file,
        &mut || {
            let mut secret_result = Ok(());
            for key in ["provider/default", "provider/openai", "provider/anthropic"] {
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
        struct NoSecrets;
        impl Secrets for NoSecrets {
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
            &NoSecrets,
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
        struct NoSecrets;
        impl Secrets for NoSecrets {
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
            &NoSecrets,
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
        let written = std::fs::read_to_string(&markers).unwrap();
        assert!(
            written.contains("1/8") && written.contains("2/8"),
            "the marker keeps the steps that finished: {written}"
        );
        assert!(
            !written.contains("3/8"),
            "the step that failed is not recorded as done: {written}"
        );
        assert!(!memory.exists(), "the steps before the failure still ran");
    }

    /// The second run is the same operation finishing, not a new one: the steps
    /// that already completed are reported as skipped, the marker disappears, and
    /// nothing is attempted twice.
    #[test]
    fn the_second_run_retries_only_what_is_left() {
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
        assert!(markers.exists());

        // A fresh handle: the first run closed the store, which is what a restart
        // looks like.
        std::fs::remove_file(&blocked).unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("half-written.txt"), "leftover").unwrap();
        let store = Store::open(&db).unwrap();
        let second = execute(&paths_with(&workspace), &store, &EmptyVault);

        assert!(second.all_ok(), "failures: {:?}", second.failures());
        let skipped: Vec<&str> = second
            .steps
            .iter()
            .filter(|s| s.outcome == Outcome::Skipped)
            .map(|s| s.step)
            .collect();
        assert!(
            skipped.iter().any(|s| s.starts_with("1/8")),
            "the row wipe already ran, so it is skipped: {:?}",
            second.steps
        );
        assert!(
            skipped.iter().any(|s| s.starts_with("2/8")),
            "the memory directory is gone, so it is skipped: {:?}",
            second.steps
        );
        assert!(!workspace.exists(), "the leftover workspace is removed now");
        assert!(
            !markers.exists(),
            "a finished deletion leaves no marker behind"
        );
    }
}
