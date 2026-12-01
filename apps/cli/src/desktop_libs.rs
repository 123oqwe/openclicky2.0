//! What the desktop window needs and the command does not, so `doctor` can name
//! the apt package before `openclicky app` fails at the loader instead.
//!
//! One release carries two artifacts with two different dependency sets.
//! `openclicky` (apps/cli) links the wayland client, `libxkbcommon` and ALSA
//! through `openclicky-platform`, and it does not link WebKit at all. The desktop
//! shell (apps/desktop) adds Tauri, and that is where webkit2gtk comes in.
//!
//! Only the shell's libraries are checked here. A machine missing a library the
//! command links never reaches `main`: the loader exits first, so no code in this
//! process can report it. What the command links is the precondition for this
//! check running, not a thing it can find missing. That gap belongs to the
//! installer, which runs before the binary does: `scripts/check-linux-deps.sh`.
//!
//! `libgtk-3` is not counted on its own. WebKitGTK 4.1 is the GTK3 build and its
//! Debian package depends on `libgtk-3-0`, so it cannot be the one piece absent
//! while webkit2gtk is present.

use std::process::Command;

/// A soname the desktop shell links against, and the Debian package providing it.
pub(crate) type DesktopLib = (&'static str, &'static str);

/// The shell-only half of the installer's list. The test below fails if the
/// installer stops installing one of these, because then `doctor` would tell a
/// user to install a package the install script leaves out.
pub(crate) const DESKTOP_LIBS: &[DesktopLib] = &[
    ("libwebkit2gtk-4.1.so.0", "libwebkit2gtk-4.1-0"),
    (
        "libjavascriptcoregtk-4.1.so.0",
        "libjavascriptcoregtk-4.1-0",
    ),
    ("libsoup-3.0.so.0", "libsoup-3.0-0"),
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

/// The ABI tag `ldconfig` prints for this machine, or `None` on an architecture
/// whose tag I cannot name.
///
/// `ldconfig -p` lists every ABI it has a cache for, so a 64-bit host shows the
/// i386 build of a library next to the native one. Matching the soname alone
/// reads a library this binary cannot load as present, which turns a real failure
/// into `doctor: ok`. Each entry carries the ABI in its tag: `(libc6)` is i386,
/// `(libc6,x86-64)` is amd64 and `(libc6,AArch64)` is arm64, capital A, because
/// ldconfig prints the ELF flag the linker recorded rather than a lowercase arch
/// name. An entry counts only when its tag names this binary's ABI. An
/// architecture I cannot name matches any tag, because a wrong guess here reds a
/// healthy machine.
fn native_abi() -> Option<&'static str> {
    abi_for(std::env::consts::ARCH)
}

/// Split from the environment so the table can be asserted on any machine, which
/// is how a wrong arm64 spelling gets caught on an amd64 runner and the other way
/// round.
fn abi_for(arch: &str) -> Option<&'static str> {
    Some(match arch {
        "x86_64" => "x86-64",
        "x86" => "",
        "aarch64" => "AArch64",
        _ => return None,
    })
}

/// `(libc6,x86-64)` reads as `x86-64`, `(libc6)` as `""`, and anything that is
/// not a `libc6` tag as `None`.
fn abi_of(tag: &str) -> Option<&str> {
    let inner = tag.strip_prefix("(libc6")?.strip_suffix(')')?;
    Some(inner.strip_prefix(',').unwrap_or(""))
}

fn listed(cache: &str, soname: &str) -> bool {
    let native = native_abi();
    cache.lines().any(|line| {
        let mut words = line.split_whitespace();
        if words.next() != Some(soname) {
            return false;
        }
        match native {
            Some(abi) => abi_of(words.next().unwrap_or_default()) == Some(abi),
            None => true,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cache line in the shape `ldconfig -p` prints for this machine, so the
    /// tests say what they mean on every architecture instead of on amd64 only.
    fn native_tag() -> String {
        match native_abi() {
            Some("") => "(libc6)".to_string(),
            Some(abi) => format!("(libc6,{abi})"),
            None => "(libc6,x86-64)".to_string(),
        }
    }

    fn cache_without(skip: &[&str]) -> String {
        DESKTOP_LIBS
            .iter()
            .filter(|(soname, _)| !skip.contains(soname))
            .map(|(soname, _)| {
                format!(
                    "    {soname} {} => /usr/lib/{}/{soname}\n",
                    native_tag(),
                    std::env::consts::ARCH
                )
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
    fn the_abi_tags_are_spelled_the_way_ldconfig_prints_them() {
        assert_eq!(abi_for("x86_64"), Some("x86-64"));
        assert_eq!(abi_for("x86"), Some(""));
        assert_eq!(
            abi_for("aarch64"),
            Some("AArch64"),
            "ldconfig prints (libc6,AArch64) with a capital A, so a lowercase tag never matches and every library reads as missing on arm64"
        );
        assert_eq!(
            abi_for("riscv64"),
            None,
            "an arch we cannot name matches any tag"
        );
    }

    #[test]
    fn an_i386_cache_entry_does_not_count_as_installed() {
        // On a 32-bit x86 host the i386 tag is this machine's own tag, so there is
        // no foreign entry to build and nothing to assert.
        if native_abi() == Some("") {
            return;
        }
        let cache: String = DESKTOP_LIBS
            .iter()
            .map(|(soname, _)| format!("    {soname} (libc6) => /lib/i386-linux-gnu/{soname}\n"))
            .collect();
        assert_eq!(
            missing_in(&cache),
            DESKTOP_LIBS.to_vec(),
            "the cache lists the i386 build of every soname, which a 64-bit loader cannot open"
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
        let omitted: Vec<DesktopLib> = DESKTOP_LIBS
            .iter()
            .filter(|pair| !listed.contains(pair))
            .copied()
            .collect();
        assert!(
            omitted.is_empty(),
            "check-linux-deps.sh does not install what doctor tells the user to install: {omitted:?}"
        );
    }
}
