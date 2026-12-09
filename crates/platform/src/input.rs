//! Text injection: type directly when possible, otherwise paste and restore the
//! clipboard (ADR-0004).

use std::process::Command;

use enigo::{Enigo, Keyboard, Settings};
use openclicky_core::error::{Error, Result};
use openclicky_core::ports::{InjectOutcome, TargetInfo, TargetKind, TextInjector};

const TERMINALS: &[&str] = &[
    "terminal",
    "iterm",
    "warp",
    "alacritty",
    "kitty",
    "wezterm",
    "powershell",
    "cmd",
    "windowsterminal",
    "konsole",
    "gnome-terminal",
    "xterm",
    "hyper",
    "tabby",
];
const EDITORS: &[&str] = &[
    "code", "cursor", "xcode", "sublime", "vim", "nvim", "emacs", "zed",
];

pub fn classify(app: &str) -> TargetKind {
    let a = app.to_lowercase();
    if TERMINALS.iter().any(|t| a.contains(t)) {
        TargetKind::Terminal
    } else if EDITORS.iter().any(|t| a.contains(t)) {
        TargetKind::Editor
    } else if a.contains("chrome")
        || a.contains("safari")
        || a.contains("firefox")
        || a.contains("edge")
        || a.contains("arc")
    {
        TargetKind::Browser
    } else if a.trim().is_empty() {
        TargetKind::Unknown
    } else {
        TargetKind::Other
    }
}

pub struct PlatformInjector;

impl PlatformInjector {
    pub fn new() -> Self {
        Self
    }

    fn frontmost_app(&self) -> Option<String> {
        #[cfg(target_os = "macos")]
        {
            let out = Command::new("osascript")
                .args(["-e", "tell application \"System Events\" to get name of first application process whose frontmost is true"])
                .output()
                .ok()?;
            let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
            (!name.is_empty()).then_some(name)
        }
        #[cfg(target_os = "windows")]
        {
            let script = "Add-Type -Namespace W -Name U -MemberDefinition '[DllImport(\"user32.dll\")] public static extern System.IntPtr GetForegroundWindow(); [DllImport(\"user32.dll\")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint p);'; $h=[W.U]::GetForegroundWindow(); $p=0; [void][W.U]::GetWindowThreadProcessId($h,[ref]$p); (Get-Process -Id $p).ProcessName";
            let out = Command::new("powershell")
                .args(["-NoProfile", "-Command", script])
                .output()
                .ok()?;
            let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
            (!name.is_empty()).then_some(name)
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let out = Command::new("xdotool")
                .arg("getactivewindow")
                .arg("getwindowclassname")
                .output()
                .ok()?;
            let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
            (!name.is_empty()).then_some(name)
        }
    }

    fn paste(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            Command::new("osascript")
                .args([
                    "-e",
                    "tell application \"System Events\" to keystroke \"v\" using command down",
                ])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
        #[cfg(target_os = "windows")]
        {
            Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    "$wshell = New-Object -ComObject wscript.shell; $wshell.SendKeys('^v')",
                ])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            Command::new("xdotool")
                .args(["key", "--clearmodifiers", "ctrl+v"])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
    }
}

impl Default for PlatformInjector {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a plan puts keystrokes into another application.
///
/// `CopyOnly` does not: it writes the clipboard, which anyone may do. The other two
/// need the accessibility grant, and asking for it is what raises a dialog with no
/// Allow button.
fn needs_accessibility(plan: &openclicky_core::text::Injection) -> bool {
    !matches!(plan, openclicky_core::text::Injection::CopyOnly(_))
}

/// The refusal, on its own so the decision can be tested without a permission.
fn may_type(accessibility: bool) -> Result<()> {
    if accessibility {
        return Ok(());
    }
    Err(openclicky_core::error::Error::NoPermission(
        openclicky_core::error::Permission::Accessibility,
    ))
}

impl TextInjector for PlatformInjector {
    fn focused(&self) -> Option<TargetInfo> {
        let app = self.frontmost_app()?;
        let kind = classify(&app);
        Some(TargetInfo { app, kind })
    }

    fn inject(&self, text: &str, target: &TargetInfo) -> Result<InjectOutcome> {
        if text.is_empty() {
            return Ok(InjectOutcome::Typed);
        }
        let plan = openclicky_core::text::plan_injection(text, target.kind, true);
        // The guard belongs here, not only in the caller that happens to remember
        // it. macOS does not refuse the keystrokes: it shows a consent dialog with
        // no Allow button, and it arrives after the person has already spoken.
        // Dictation asks first and says so on the banner (#144, #148); this is the
        // second lock, so a caller added later cannot raise that dialog by
        // forgetting.
        //
        // Copy is exempt, which is why the check sits here rather than above the
        // match: the clipboard needs no such grant, and someone with the setting
        // off should still get their words.
        if needs_accessibility(&plan) {
            may_type(crate::permissions::probe().accessibility)?;
        }
        match plan {
            openclicky_core::text::Injection::Type(payload) => {
                if let Ok(mut enigo) = Enigo::new(&Settings::default()) {
                    if enigo.text(&payload).is_ok() {
                        return Ok(InjectOutcome::Typed);
                    }
                }
                self.paste_text(&payload)
            }
            // A terminal never gets keystrokes, even as a fallback: the paste
            // keystroke does not submit a line, a typed newline does.
            openclicky_core::text::Injection::Paste(payload) => self.paste_text(&payload),
            openclicky_core::text::Injection::CopyOnly(payload) => self.copy_only(&payload),
        }
    }

    fn copy(&self, text: &str) -> Result<InjectOutcome> {
        self.copy_only(&openclicky_core::text::terminal_safe(text))
    }
}

impl PlatformInjector {
    fn copy_only(&self, text: &str) -> Result<InjectOutcome> {
        let mut clipboard =
            arboard::Clipboard::new().map_err(|e| Error::Internal(e.to_string()))?;
        // A copy that succeeds tells the caller nothing about what it destroyed. `get_text`
        // fails both for an image and for an empty clipboard, so ask for an image before
        // claiming anything was replaced: an empty clipboard replaced nothing, and a
        // notice about it would be noise on the most common first run.
        let replaced = clipboard.get_text().is_err() && clipboard.get_image().is_ok();
        clipboard
            .set_text(text.to_string())
            .map_err(|e| Error::Internal(e.to_string()))?;
        Ok(InjectOutcome::CopiedOnly { replaced })
    }

    fn paste_text(&self, text: &str) -> Result<InjectOutcome> {
        let mut clipboard =
            arboard::Clipboard::new().map_err(|e| Error::Internal(e.to_string()))?;
        let previous = clipboard.get_text().ok();
        clipboard
            .set_text(text.to_string())
            .map_err(|e| Error::Internal(e.to_string()))?;
        let pasted = self.paste();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let restored = match previous {
            Some(prev) => clipboard.set_text(prev).is_ok(),
            // Nothing textual to put back. Clearing would also throw away whatever
            // non-text content the paste already displaced, so leave our text there.
            None => true,
        };
        if pasted {
            Ok(InjectOutcome::Pasted {
                clipboard_restored: restored,
            })
        } else {
            // The paste path restores what it took, so nothing was left replaced.
            Ok(InjectOutcome::CopiedOnly { replaced: false })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openclicky_core::text::Injection;

    #[test]
    fn a_keystroke_plan_needs_the_grant() {
        assert!(needs_accessibility(&Injection::Type("hi".into())));
        assert!(needs_accessibility(&Injection::Paste("hi".into())));
    }

    #[test]
    fn copying_does_not_need_the_grant() {
        // Someone with accessibility switched off should still get their words,
        // and this is the shape that lets them.
        assert!(!needs_accessibility(&Injection::CopyOnly("hi".into())));
    }

    #[test]
    fn the_refusal_names_the_permission() {
        let err = may_type(false).expect_err("no grant, no typing");
        assert_eq!(
            err.code(),
            "E_PERM",
            "the caller needs to tell this apart from a failure to type"
        );
        assert!(may_type(true).is_ok());
    }

    #[test]
    fn classifies_terminals_and_editors() {
        assert_eq!(classify("iTerm2"), TargetKind::Terminal);
        assert_eq!(classify("Visual Studio Code"), TargetKind::Editor);
        assert_eq!(classify("Safari"), TargetKind::Browser);
        assert_eq!(classify("Final Cut Pro"), TargetKind::Other);
        assert_eq!(classify(""), TargetKind::Unknown);
    }
}
