use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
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

        // Drain both pipes while the child runs. Reading only after it exits deadlocks on
        // a command whose output fills the pipe buffer, and a background descendant can
        // hold a pipe open after the shell is gone.
        let (tx, rx) = mpsc::channel::<(bool, Vec<u8>)>();
        for (is_stdout, pipe) in [
            (true, child.stdout.take().map(Pipe::Out)),
            (false, child.stderr.take().map(Pipe::Err)),
        ] {
            if let Some(pipe) = pipe {
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    match pipe {
                        Pipe::Out(mut p) => {
                            let _ = p.read_to_end(&mut buf);
                        }
                        Pipe::Err(mut p) => {
                            let _ = p.read_to_end(&mut buf);
                        }
                    }
                    let _ = tx.send((is_stdout, buf));
                });
            }
        }
        drop(tx);

        let deadline = Instant::now() + limits.timeout;
        let mut status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(e) => {
                    stop(pid, &mut child);
                    return Err(Error::Io(format!("{program}: {e}")));
                }
            }
            if limits.cancel.is_some_and(|c| c.is_cancelled()) {
                stop(pid, &mut child);
                return Err(Error::Cancelled);
            }
            if Instant::now() >= deadline {
                stop(pid, &mut child);
                return Err(Error::Timeout);
            }
            std::thread::sleep(Duration::from_millis(20));
        };

        // The shell is gone, but a descendant may still hold the pipes. The limits have
        // to keep applying until both are closed, or a stray `sleep &` hangs the tool
        // past its deadline.
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut read = 0usize;
        while read < 2 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining.max(Duration::from_millis(1))) {
                Ok((true, buf)) => {
                    stdout = buf;
                    read += 1;
                }
                Ok((false, buf)) => {
                    stderr = buf;
                    read += 1;
                }
                Err(_) => {
                    let cancelled = limits.cancel.is_some_and(|c| c.is_cancelled());
                    stop(pid, &mut child);
                    let _ = &mut status;
                    return Err(if cancelled {
                        Error::Cancelled
                    } else {
                        Error::Timeout
                    });
                }
            }
        }

        Ok(CommandOutput {
            status: status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&stdout).to_string(),
            stderr: String::from_utf8_lossy(&stderr).to_string(),
        })
    }
}

enum Pipe {
    Out(std::process::ChildStdout),
    Err(std::process::ChildStderr),
}

/// Stop the whole group: a shell that traps `TERM` is a row that will not die on it.
fn stop(pid: u32, child: &mut std::process::Child) {
    signal(pid, "-TERM");
    let grace = Instant::now() + Duration::from_millis(300);
    while Instant::now() < grace {
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    signal(pid, "-KILL");
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
fn signal(pid: u32, sig: &str) {
    let _ = Command::new("kill")
        .arg(sig)
        .arg(format!("-{pid}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(unix))]
fn signal(_pid: u32, _sig: &str) {}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;

    #[cfg(unix)]
    fn limits(timeout_ms: u64) -> CommandLimits<'static> {
        CommandLimits {
            timeout: Duration::from_millis(timeout_ms),
            cancel: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_runs_too_long_is_stopped() {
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
        let token = std::sync::Arc::new(openclicky_core::agent::CancelToken::new());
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
        let dir = std::env::temp_dir().join("occ-cmd-tree");
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join(format!("marker-{}", std::process::id()));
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
    fn a_command_whose_output_fills_the_pipe_still_finishes() {
        let out = SystemCommands
            .run(
                "sh",
                &["-c".to_string(), "head -c 200000 /dev/zero".to_string()],
                Path::new("."),
                limits(10_000),
            )
            .unwrap();
        assert_eq!(out.stdout.len(), 200_000);
    }

    #[cfg(unix)]
    #[test]
    fn a_child_that_ignores_term_is_killed_anyway() {
        let began = Instant::now();
        let err = SystemCommands
            .run(
                "sh",
                &["-c".to_string(), "trap '' TERM; sleep 5".to_string()],
                Path::new("."),
                limits(150),
            )
            .unwrap_err();
        assert_eq!(err.code(), "E_TIMEOUT", "got {err:?}");
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "took {:?}: the group was not escalated to KILL",
            began.elapsed()
        );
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
