//! System text-to-speech. Always available, never needs a key.

use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use openclicky_core::error::{Error, Result};
use openclicky_core::ports::SpeechHandle;

/// Which program speaks on a platform that has no built-in voice. Linux has no
/// standard one, so the answer is "whichever of these two is installed", and
/// "neither" is a real answer the caller reports rather than discovers as an io
/// error at the first sentence.
///
/// Split from the environment so the table can be asserted on any machine.
pub fn unix_backend(spd_say: bool, espeak_ng: bool) -> Option<&'static str> {
    if spd_say {
        Some("spd-say")
    } else if espeak_ng {
        Some("espeak-ng")
    } else {
        None
    }
}

/// One line for `doctor`, naming the backend or the package that would provide one.
pub fn report() -> String {
    #[cfg(target_os = "macos")]
    {
        "speech: say (built in)".to_string()
    }
    #[cfg(target_os = "windows")]
    {
        "speech: System.Speech (built in)".to_string()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        match unix_backend(which("spd-say"), which("espeak-ng")) {
            Some(program) => format!("speech: {program}"),
            None => "speech: none, so nothing is read aloud -- sudo apt-get install espeak-ng"
                .to_string(),
        }
    }
}

pub struct OsSpeech {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    speed: f32,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    voice: String,
}

impl OsSpeech {
    pub fn new(speed: f32, voice: String) -> Self {
        Self { speed, voice }
    }

    pub fn spawn(&self, text: &str) -> Result<Child> {
        #[cfg(target_os = "macos")]
        {
            let rate = (220.0 * self.speed.clamp(0.5, 1.5)) as u32;
            let mut cmd = Command::new("say");
            cmd.arg("-r").arg(rate.to_string());
            if self.voice_usable() {
                cmd.arg("-v").arg(&self.voice);
            }
            cmd.arg("--").arg(text);
            cmd.stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| Error::Internal(e.to_string()))
        }
        #[cfg(target_os = "windows")]
        {
            let script = format!(
                "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.Rate = {}; $s.Speak([Console]::In.ReadToEnd())",
                (((self.speed - 1.0) * 5.0) as i32).clamp(-5, 5)
            );
            let mut child = Command::new("powershell")
                .args(["-NoProfile", "-Command", &script])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| Error::Internal(e.to_string()))?;
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(text.as_bytes());
                // Drop the pipe so the reader sees EOF. PowerShell's `ReadToEnd` waits for
                // it forever, and while `wait` kept the child in its slot the pipe stayed
                // open: speech never started on Windows.
                drop(stdin);
            }
            Ok(child)
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let Some(program) = unix_backend(which("spd-say"), which("espeak-ng")) else {
                return Err(Error::Internal(
                    "nothing is installed to read this aloud: sudo apt-get install espeak-ng"
                        .to_string(),
                ));
            };
            Command::new(program)
                .arg(text)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| Error::Internal(e.to_string()))
        }
    }

    #[cfg(target_os = "macos")]
    fn voice_usable(&self) -> bool {
        let v = self.voice.trim();
        !v.is_empty() && !v.contains("alloy") && !v.contains("nova") && !v.contains("shimmer")
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn which(bin: &str) -> bool {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {bin} >/dev/null 2>&1"))
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub struct ChildHandle {
    child: Mutex<Option<Child>>,
}

impl ChildHandle {
    pub fn new(child: Child) -> Self {
        Self {
            child: Mutex::new(Some(child)),
        }
    }
}

impl SpeechHandle for ChildHandle {
    fn cancel(&self) {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    /// Blocks without taking the child out of its slot, and re-checks: taking it out
    /// first left `cancel` with nothing to kill, so "press again to stop speaking" only
    /// worked for the fake.
    fn wait(&self) {
        loop {
            {
                let mut slot = self.child.lock().unwrap();
                let Some(child) = slot.as_mut() else {
                    return;
                };
                match child.try_wait() {
                    Ok(Some(_)) => {
                        // Reaped: the slot is finished either way.
                        *slot = None;
                        return;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        *slot = None;
                        return;
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speech_report_matches_what_this_platform_has() {
        let line = report();
        assert!(
            line.starts_with("speech: "),
            "doctor prints this verbatim: {line}"
        );
        // Naming *some* backend is not enough: an implementation that always said
        // "spd-say" would pass a looser check on a Mac, where nothing of the sort is
        // installed. The line has to agree with what the platform actually offers.
        #[cfg(target_os = "macos")]
        assert_eq!(line, "speech: say (built in)");
        #[cfg(target_os = "windows")]
        assert_eq!(line, "speech: System.Speech (built in)");
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            match unix_backend(which("spd-say"), which("espeak-ng")) {
                Some(program) => assert_eq!(line, format!("speech: {program}")),
                None => assert!(
                    line.contains("espeak-ng"),
                    "with no backend installed the line has to name the package to install: {line}"
                ),
            }
        }
    }

    #[test]
    fn the_unix_backend_is_chosen_from_what_is_installed() {
        assert_eq!(
            unix_backend(true, true),
            Some("spd-say"),
            "spd-say wins when both exist"
        );
        assert_eq!(unix_backend(true, false), Some("spd-say"));
        assert_eq!(unix_backend(false, true), Some("espeak-ng"));
        assert_eq!(
            unix_backend(false, false),
            None,
            "neither installed means no backend, and the caller has to say so rather than spawn a missing program"
        );
    }
}
