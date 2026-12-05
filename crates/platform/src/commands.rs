use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use openclicky_core::error::{Error, Result};
use openclicky_core::ports::{CommandLimits, CommandOutput, CommandRunner};

pub struct SystemCommands;

impl CommandRunner for SystemCommands {
    fn run(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
        limits: CommandLimits<'_>,
    ) -> Result<CommandOutput> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Its own process group, so `sh -c "a; b"` can be stopped whole: killing the
        // shell alone leaves its children running, and their side effects land after the
        // user asked for them not to.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::Io(format!("{program}: {e}")))?;
        let pid = child.id();

        let deadline = Instant::now() + limits.timeout;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {}
                Err(e) => {
                    kill_tree(pid, &mut child);
                    return Err(Error::Io(format!("{program}: {e}")));
                }
            }
            if limits.cancel.is_some_and(|c| c.is_cancelled()) {
                kill_tree(pid, &mut child);
                return Err(Error::Cancelled);
            }
            if Instant::now() >= deadline {
                kill_tree(pid, &mut child);
                return Err(Error::Timeout);
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        let out = child
            .wait_with_output()
            .map_err(|e| Error::Io(format!("{program}: {e}")))?;
        Ok(CommandOutput {
            status: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        })
    }
}

/// Stop the whole group, not just the shell that started it.
fn kill_tree(pid: u32, child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(format!("-{pid}"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn limits(timeout_ms: u64) -> CommandLimits<'static> {
        CommandLimits {
            timeout: Duration::from_millis(timeout_ms),
            cancel: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_runs_too_long_is_stopped() {
        // Real child, real clock: a command with no ceiling is a hang the user cannot see.
        let began = Instant::now();
        let err = SystemCommands
            .run(
                "sh",
                &["-c".to_string(), "sleep 5".to_string()],
                Path::new("."),
                limits(150),
            )
            .unwrap_err();
        assert_eq!(err.code(), "E_TIMEOUT", "got {err:?}");
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "took {:?}, so the deadline was not the thing that stopped it",
            began.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_cancelled_command_stops_without_waiting_for_it() {
        let token = Arc::new(openclicky_core::agent::CancelToken::new());
        let cancel = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            cancel.cancel();
        });
        let began = Instant::now();
        let err = SystemCommands
            .run(
                "sh",
                &["-c".to_string(), "sleep 5".to_string()],
                Path::new("."),
                CommandLimits {
                    timeout: Duration::from_secs(30),
                    cancel: Some(&token),
                },
            )
            .unwrap_err();
        assert_eq!(err.code(), "E_CANCELLED", "got {err:?}");
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "took {:?}, so cancelling did not reach the child",
            began.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_commands_own_children_die_with_it() {
        // `sh -c "sleep 1; touch marker"` forks. Killing only the shell leaves the marker
        // to appear a second later, which is the side effect landing after the cancel.
        let dir = std::env::temp_dir().join(format!("occ-cmd-tree-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("marker");
        let _ = std::fs::remove_file(&marker);
        let command = format!("sleep 1; touch {}", marker.display());
        let _ = SystemCommands.run("sh", &["-c".to_string(), command], &dir, limits(150));
        std::thread::sleep(Duration::from_millis(1500));
        assert!(
            !marker.exists(),
            "a grandchild outlived the command that was stopped"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_finishes_reports_its_output() {
        let out = SystemCommands
            .run(
                "sh",
                &["-c".to_string(), "echo hi".to_string()],
                Path::new("."),
                limits(5_000),
            )
            .unwrap();
        assert_eq!(out.status, 0);
        assert_eq!(out.stdout.trim(), "hi");
    }
}
