//! Whether this binary can load the desktop libraries it was built against.
//!
//! On Linux the CLI and the window are one artifact (`README.md`), so the loader
//! resolves libwebkit2gtk and libsoup before `openclicky --version` prints
//! anything. #188 made the installer refuse a machine that is missing them and
//! name the apt package. This is the half after that: a partial install gets past
//! the installer and then fails at the loader, whose message names a soname and
//! never the package that provides it. `openclicky doctor` says which one.

use std::process::Command;

/// A soname the desktop app links against, and the Debian package that provides it.
pub(crate) type DesktopLib = (&'static str, &'static str);

/// The pairs `scripts/check-linux-deps.sh` installs. That script stays the one
/// list the installer and CI agree on; this is a copy, and the test below fails
/// when the two drift apart.
pub(crate) const DESKTOP_LIBS: &[DesktopLib] = &[
    ("libwebkit2gtk-4.1.so.0", "libwebkit2gtk-4.1-0"),
    (
        "libjavascriptcoregtk-4.1.so.0",
        "libjavascriptcoregtk-4.1-0",
    ),
    ("libgtk-3.so.0", "libgtk-3-0"),
    ("libsoup-3.0.so.0", "libsoup-3.0-0"),
    ("libasound.so.2", "libasound2"),
];

pub(crate) enum Loaded {
    /// Not Linux. The names below are Debian sonames and a Mac or a Windows box
    /// answers "missing" to every one of them, which would red a healthy machine.
    OnlyLinux,
    /// `ldconfig` did not run. That is unknown, not fine, and saying so keeps a
    /// user from reading a blank line as a pass.
    Unknown,
    All,
    Missing(Vec<DesktopLib>),
}

pub(crate) fn probe() -> Loaded {
    if !cfg!(target_os = "linux") {
        return Loaded::OnlyLinux;
    }
    let Some(cache) = ldconfig_cache() else {
        return Loaded::Unknown;
    };
    let missing = missing_in(&cache);
    if missing.is_empty() {
        Loaded::All
    } else {
        Loaded::Missing(missing)
    }
}

/// `ldconfig -p` prints the loader's own cache, which is what the loader reads
/// when the binary starts. The bare name comes first so a test can put a stub
/// earlier on PATH; the two paths are where it lives on a system that keeps
/// `/sbin` off an ordinary user's PATH.
fn ldconfig_cache() -> Option<String> {
    for exe in ["ldconfig", "/sbin/ldconfig", "/usr/sbin/ldconfig"] {
        let Ok(out) = Command::new(exe).arg("-p").output() else {
            continue;
        };
        if out.status.success() {
            return Some(String::from_utf8_lossy(&out.stdout).into_owned());
        }
    }
    None
}

pub(crate) fn missing_in(cache: &str) -> Vec<DesktopLib> {
    DESKTOP_LIBS
        .iter()
        .filter(|(soname, _)| !listed(cache, soname))
        .copied()
        .collect()
}

fn listed(cache: &str, soname: &str) -> bool {
    cache.contains(&format!(" {soname} "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache_without(skip: &[&str]) -> String {
        DESKTOP_LIBS
            .iter()
            .filter(|(soname, _)| !skip.contains(soname))
            .map(|(soname, _)| {
                format!("    {soname} (libc6,x86-64) => /usr/lib/x86_64-linux-gnu/{soname}\n")
            })
            .collect()
    }

    #[test]
    fn a_missing_soname_is_named_with_the_package_that_provides_it() {
        let missing = missing_in(&cache_without(&["libwebkit2gtk-4.1.so.0"]));
        assert_eq!(
            missing,
            vec![("libwebkit2gtk-4.1.so.0", "libwebkit2gtk-4.1-0")],
            "a soname the cache does not list has to come back with its package"
        );
        assert!(
            missing_in(&cache_without(&[])).is_empty(),
            "a cache that lists everything must read as complete, or every Linux user is told to install"
        );
    }

    #[test]
    fn the_probe_and_the_installer_check_the_same_libraries() {
        let script = include_str!("../../../scripts/check-linux-deps.sh");
        let listed: Vec<DesktopLib> = script
            .lines()
            .filter_map(|line| {
                let mut word = line.split_whitespace();
                if word.next() != Some("check") {
                    return None;
                }
                Some((word.next()?, word.next()?))
            })
            .collect();
        assert!(
            listed.len() >= 5,
            "the installer's package list was not found in check-linux-deps.sh, so this compared nothing: {listed:?}"
        );
        assert_eq!(
            listed, DESKTOP_LIBS,
            "check-linux-deps.sh and DESKTOP_LIBS disagree about what the desktop app needs"
        );
    }
}
