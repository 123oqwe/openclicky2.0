//! Which display server this session runs on.
//!
//! Injection and pointer display are X11-only: on Wayland the compositor owns both
//! and refuses a client that asks. The app cannot fix that, but it can say so at
//! startup instead of leaving a key press that produces no pointer and no message.
//!
//! Split into a pure function of the three variables a session sets, because the
//! machine this is developed on has neither session to try.

/// What the session can do. `Unknown` is not `X11`: a session that says nothing
/// might be either, and claiming X11 would promise injection that may not work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    X11,
    Wayland,
    Unknown,
}

/// An XWayland session exports both `WAYLAND_DISPLAY` and `DISPLAY` and still
/// cannot inject, so the Wayland variable has to win. Named rather than written
/// inline so the guard can turn it off and watch the rule break.
const WAYLAND_DISPLAY_WINS: bool = true;

/// The rule, from the variables the session exports. `XDG_SESSION_TYPE` is the
/// direct answer when a session sets it; `WAYLAND_DISPLAY` and `DISPLAY` are what
/// the client libraries read, so they are the fallback when it does not.
pub fn classify(
    xdg_session_type: Option<&str>,
    wayland_display: Option<&str>,
    display: Option<&str>,
) -> Session {
    if let Some(kind) = xdg_session_type {
        let kind = kind.trim().to_ascii_lowercase();
        if kind == "wayland" {
            return Session::Wayland;
        }
        if kind == "x11" {
            return Session::X11;
        }
    }
    if WAYLAND_DISPLAY_WINS && wayland_display.is_some_and(|v| !v.trim().is_empty()) {
        return Session::Wayland;
    }
    if display.is_some_and(|v| !v.trim().is_empty()) {
        return Session::X11;
    }
    Session::Unknown
}

/// The sentence the banner shows, when there is one worth showing.
pub fn notice(session: Session) -> Option<&'static str> {
    match session {
        Session::Wayland => Some(
            "这个会话是 Wayland：问答正常，但听写与「指给你看」不可用（合成器不允许注入与指点）。换成 X11 会话可恢复。",
        ),
        Session::X11 | Session::Unknown => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_is_read_from_what_the_session_exports() {
        assert_eq!(classify(Some("wayland"), None, None), Session::Wayland);
        assert_eq!(classify(Some("x11"), None, None), Session::X11);
        assert_eq!(
            classify(None, Some("wayland-0"), Some(":0")),
            Session::Wayland,
            "WAYLAND_DISPLAY wins over DISPLAY: an XWayland session sets both and still cannot inject"
        );
        assert_eq!(classify(None, None, Some(":0")), Session::X11);
        assert_eq!(
            classify(None, None, None),
            Session::Unknown,
            "saying nothing is not the same as saying X11"
        );
        assert_eq!(classify(Some(""), Some(""), Some("")), Session::Unknown);
    }

    #[test]
    fn only_wayland_says_something() {
        assert!(notice(Session::Wayland).is_some_and(|n| n.contains("Wayland")));
        assert_eq!(notice(Session::X11), None);
        assert_eq!(
            notice(Session::Unknown),
            None,
            "an unlabelled session has not earned a warning"
        );
    }
}
