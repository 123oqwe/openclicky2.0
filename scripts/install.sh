#!/usr/bin/env bash
# Install or remove OpenClicky: the CLI and, when the release has one for this
# machine, the desktop shell.
#
#   curl -fsSL https://raw.githubusercontent.com/123oqwe/openclicky2.0/main/scripts/install.sh | sh
#   scripts/install.sh --uninstall
#
# The release assets carry a platform suffix (openclicky-macos, openclicky-linux,
# openclicky-windows.exe) because three files called "openclicky" would collide
# in a flat download. This installs the right one under the plain name, which is
# what every example in the README and CHANGELOG assumes.
#
# Override the destination with PREFIX (default ~/.local/bin), pin a version with
# VERSION (default: the latest release), and skip the launch at the end with
# NO_LAUNCH=1, which is what CI and a headless machine need.

# The line above the ones people copy from the README ends in `| sh`, and on Ubuntu
# and Debian that is dash, which has no `set -o pipefail`: it stopped at that line and
# installed nothing. The documentation is the promise, so this script has to work
# under sh. When it is a real file, hand it to bash, which is where the rest of this
# was written; when it arrived down a pipe there is no file to hand over, so the
# options below stay inside what POSIX sh supports.
if [ -z "${BASH_VERSION:-}" ] && [ -f "$0" ] && [ -r "$0" ] && command -v bash >/dev/null 2>&1; then
    exec bash "$0" "$@"
fi

set -eu
# pipefail is bash's. Without it a failing command inside a pipeline can hide, which
# is why every pipeline here ends in a check or a fallback rather than trusting the
# status of the last stage alone.
if [ -n "${BASH_VERSION:-}" ]; then
    set -o pipefail
fi

REPO="123oqwe/openclicky2.0"
PREFIX="${PREFIX:-$HOME/.local/bin}"
VERSION="${VERSION:-}"

say() { printf '%s\n' "$*"; }
die() { printf 'install: %s\n' "$*" >&2; exit 1; }

action=install
for arg in "$@"; do
    case "$arg" in
        --uninstall) action=uninstall ;;
        -h | --help)
            say "usage: install.sh [--uninstall]"
            say "  PREFIX        where the CLI goes (default ~/.local/bin)"
            say "  VERSION       pin a release tag (default: latest)"
            say "  NO_LAUNCH=1   install without starting OpenClicky"
            say "  NO_TRACK=1    do not report this install to the download counter"
            say "  RELEASE_BASE  download from somewhere else (a mirror, or file://)"
            exit 0
            ;;
        *) die "unknown option ${arg}" ;;
    esac
done

case "$(uname -s)" in
    Darwin) os=macos ;;
    Linux) os=linux ;;
    *) die "unsupported system $(uname -s). Windows: use install.ps1." ;;
esac

apps_dir="${APPS_DIR:-$HOME/Applications}"
mac_app="${apps_dir}/OpenClicky.app"
desktop_entry="${XDG_DATA_HOME:-$HOME/.local/share}/applications/openclicky.desktop"

release_base() {
    if [ -n "${RELEASE_BASE:-}" ]; then
        printf '%s' "$RELEASE_BASE"
    elif [ -n "$VERSION" ]; then
        printf 'https://github.com/%s/releases/download/%s' "$REPO" "$VERSION"
    else
        printf 'https://github.com/%s/releases/latest/download' "$REPO"
    fi
}

# A pin or mirror must use its own desktop filename. The checksum manifest
# already lists every artifact in the release, with exactly the names we need.
asset_name() {
    printf '%s\n' "$sums" | awk -v pattern="$1" 'NF == 2 && $2 ~ pattern { print $2; exit }'
}

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        die "no sha256 tool: install coreutils, or use a system with shasum"
    fi
}

# Integrity, not authenticity: SHA256SUMS is unsigned and comes from the host that
# served the asset, so it catches a truncated or swapped download and nothing more.
verify_asset() {
    local file="$1" name="$2" expected actual
    expected="$(printf '%s\n' "$sums" | awk -v n="$name" '$2 == n { print $1 }' | head -1)"
    if [ -z "$expected" ]; then
        die "${name} is not listed in SHA256SUMS, so it cannot be verified. This file was not installed."
    fi
    actual="$(sha256_of "$file")"
    if [ "$actual" != "$expected" ]; then
        die "${name} does not match SHA256SUMS. This file was not installed.
  expected ${expected}
  got      ${actual}"
    fi
    say "verified ${name}"
}

uninstall() {
    rm -f "$PREFIX/openclicky"
    say "removed ${PREFIX}/openclicky"
    case "$os" in
        macos)
            rm -rf "$mac_app"
            say "removed ${mac_app}"
            ;;
        linux)
            rm -f "$PREFIX/openclicky-desktop" "$PREFIX/OpenClicky.AppImage"
            rm -f "$desktop_entry"
            say "removed the desktop binary and menu entry"
            ;;
    esac
    say ""
    say "your data is still in place. To remove it as well: openclicky delete --yes"
}

installed_version=""
install_cli() {
    local asset="openclicky-${os}"
    local url="${base}/${asset}"
    say "downloading ${asset}"
    curl -fsSL "$url" -o "$tmp/openclicky" || die "download failed: $url"
    verify_asset "$tmp/openclicky" "$asset"

    # Artifact uploads do not keep the executable bit, so the download is 644 and
    # has to be made runnable before anything else.
    chmod +x "$tmp/openclicky"
    local version
    if ! version="$(require_runnable "$tmp/openclicky" 2>"$tmp/cli-loader.err")"; then
        local loader
        loader="$(cat "$tmp/cli-loader.err" 2>/dev/null)"
        # Back to the user, unchanged: the loader's own line is the evidence, and
        # capturing it to read must not swallow it.
        [ -n "$loader" ] && printf '%s\n' "$loader" >&2
        # The line above names a soname and never the package that provides it. The
        # desktop path has `check-linux-deps.sh` to translate; the command has no
        # equivalent, so on a machine without them the documented one-liner ends here
        # with no way forward. Translate the two the command links.
        local pkg=""
        case "$loader" in
            *libwayland-client.so.0*) pkg="libwayland-client0" ;;
            *libxkbcommon.so.0*)      pkg="libxkbcommon0" ;;
            *libasound.so.2*)         pkg="libasound2" ;;
        esac
        # One `die`, with the advice appended when there is any: two of them meant the
        # mutation case that disables the first still left the second in force, so the
        # guard reported "still green after the break".
        local advice=""
        [ -n "$pkg" ] && advice=" Install ${pkg} (apt-get install ${pkg}) and run this again."
        die "the downloaded binary does not run on this system, so nothing was installed. The line above is what it said.${advice}"
    fi
    mv "$tmp/openclicky" "$PREFIX/openclicky"
    installed_version="$(printf '%s' "$version" | awk '{print $NF}')"
    say "installed ${version}"
    say "  at ${PREFIX}/openclicky"
}

# `--version` is the only proof that this binary runs here. Without it,
# `version `GLIBC_2.39' not found`, `cannot execute binary file` and `Bad CPU type in
# executable` all read as a successful install: the failure then arrives later as an
# unrelated exit code from whatever tries to start the app. PR #170 spent a whole
# round chasing GLIBC_2.39 that this line had already printed and discarded.
require_runnable() {
    local bin="$1" out
    if ! out="$("$bin" --version 2>&1)"; then
        printf '%s\n' "$out" | head -1 >&2
        return 1
    fi
    printf '%s' "$out"
}

# Set to 0 when the desktop shell was unpacked but its libraries are missing, so the
# installer does not end by exec'ing something the loader will refuse.
desktop_launchable=1

install_desktop() {
    local pattern name
    case "$os" in
        macos) pattern='^OpenClicky[.]app[.]zip$' ;;
        linux) pattern='^OpenClicky_[0-9][0-9A-Za-z.+_-]*_amd64[.]deb$' ;;
        *) return 0 ;;
    esac

    name="$(asset_name "$pattern")"
    if [ -z "$name" ]; then
        say "  this release has no desktop build for ${os}; the CLI still works"
        return 0
    fi

    say "downloading ${name}"
    if ! curl -fsSL "${base}/${name}" -o "$tmp/${name}"; then
        say "  could not download ${name}; the CLI still works"
        return 0
    fi
    verify_asset "$tmp/${name}" "$name"

    if [ "$os" = "macos" ]; then
        mkdir -p "$apps_dir"
        # Stage beside the target so both moves stay on the same filesystem.
        local stage
        stage="$(mktemp -d "$apps_dir/.openclicky.XXXXXXXX")"
        if ! ditto -x -k "$tmp/${name}" "$stage/new" ||
            [ ! -x "$stage/new/OpenClicky.app/Contents/MacOS/openclicky-desktop" ]; then
            rm -rf "$stage"
            say "  could not unpack a working app from ${name}; the CLI still works"
            return 0
        fi
        if [ -e "$mac_app" ] || [ -L "$mac_app" ]; then
            if ! mv "$mac_app" "$stage/previous"; then
                rm -rf "$stage"
                say "  could not move the existing app aside. The CLI still works."
                return 0
            fi
        fi
        if ! mv "$stage/new/OpenClicky.app" "$mac_app"; then
            if [ -e "$stage/previous" ] || [ -L "$stage/previous" ]; then
                mv "$stage/previous" "$mac_app" ||
                    die "restore the previous app from $stage/previous to $mac_app"
            fi
            rm -rf "$stage"
            say "  could not install the new app. The CLI still works."
            return 0
        fi
        rm -rf "$stage"
        # The bundle is ad-hoc signed, and anything downloaded carries the quarantine
        # flag: the first launch then says "damaged and can't be opened" and the only
        # way past it is a System Settings trip the user has to discover. Clearing the
        # attribute is what the user would do by hand.
        if xattr -p com.apple.quarantine "$mac_app" >/dev/null 2>&1; then
            xattr -cr "$mac_app" 2>/dev/null || true
            say "  cleared the download quarantine flag (the bundle is ad-hoc signed, not notarized)"
        fi
        desktop_installed=1
        say "installed the desktop app at ${mac_app}"
        # A second copy with the same bundle id under /Applications wins
        # LaunchServices, so opening the freshly installed one starts the stale
        # bundle instead (#448).
        if [ -d /Applications/OpenClicky.app ] && [ "/Applications/OpenClicky.app" != "$mac_app" ]; then
            say "  note: /Applications/OpenClicky.app is another copy with the same bundle id; macOS may start that one instead. Remove it: sudo rm -rf /Applications/OpenClicky.app"
        fi
    else
        # dpkg-deb -x needs no root and no dpkg database: it unpacks the archive into
        # a directory, which is all this needs.
        command -v dpkg-deb >/dev/null 2>&1 || {
            say "  dpkg-deb is required to unpack ${name}; the CLI still works"
            return 0
        }
        dpkg-deb -x "$tmp/${name}" "$tmp/root" || {
            say "  could not unpack ${name}; the CLI still works"
            return 0
        }
        local binary
        binary="$(find "$tmp/root" -type f -name openclicky-desktop | head -1)"
        if [ -z "$binary" ]; then
            say "  ${name} did not contain openclicky-desktop; the CLI still works"
            return 0
        fi
        cp "$binary" "$PREFIX/openclicky-desktop"
        chmod +x "$PREFIX/openclicky-desktop"
        desktop_installed=1
        mkdir -p "$(dirname "$desktop_entry")"
        cat >"$desktop_entry" <<DESKTOP
[Desktop Entry]
Type=Application
Name=OpenClicky
Comment=An AI buddy that lives on your computer
Exec=${PREFIX}/openclicky-desktop
Terminal=false
Categories=Utility;
DESKTOP
        # `curl … | sh` runs with $0=sh, so dirname gives "." and the checker is not
        # there. Not finding it is not the same as it reporting missing libraries:
        # the first would disable the window on a machine that can run it.
        local checker
        checker="$(dirname "$0")/check-linux-deps.sh"
        if [ -f "$checker" ]; then
            if ! bash "$checker"; then
                # Installed, but the loader will refuse it. Keep the CLI usable and
                # skip the automatic start: an exec that dies on a missing library
                # turns a successful install into a failed command.
                desktop_launchable=0
                say "  installed ${PREFIX}/openclicky-desktop, but it will not start until the packages above are installed"
                return 0
            fi
        else
            # No checker to ask, so ask the binary itself: ldd names every library it
            # cannot resolve, without starting it. Leaving the flag at 1 here meant a
            # `curl … | sh` install ended by exec'ing something the loader refuses.
            say "  could not check the desktop libraries from here; asking the binary instead"
            if ldd "$PREFIX/openclicky-desktop" 2>/dev/null | grep -q 'not found'; then
                desktop_launchable=0
                say "  the window needs libraries this machine does not have; the CLI still works"
            fi
        fi
        say "installed the desktop app at ${PREFIX}/openclicky-desktop"
    fi
}

if [ "$action" = uninstall ]; then
    uninstall
    exit 0
fi

command -v curl >/dev/null 2>&1 || die "curl is required"
base="$(release_base)"
if ! sums="$(curl -fsSL "${base}/SHA256SUMS")"; then
    die "could not fetch ${base}/SHA256SUMS, so nothing can be verified. Nothing was installed."
fi
mkdir -p "$PREFIX"
tmp="$(mktemp -d "$PREFIX/.openclicky.XXXXXXXX")"
trap 'rm -rf "$tmp"' EXIT
desktop_installed=0
install_cli
install_desktop
# Linux execs the window, so the EXIT trap alone would leave the downloads behind.
rm -rf "$tmp"
trap - EXIT

case ":$PATH:" in
    *":$PREFIX:"*) ;;
    *)
        say ""
        say "  ${PREFIX} is not on PATH. Run this in the current terminal."
        say "    export PATH=\"${PREFIX}:\$PATH\""
        say "  For new terminals, add that line to your shell's startup file."
        ;;
esac

say ""
say "next:"
if [ "$desktop_installed" != 1 ]; then
    say "  CLI only. Set the provider address and model before entering any key."
elif [ "$desktop_launchable" != 1 ]; then
    say "  Run doctor to identify missing libraries. Install them before opening the window."
else
    say "  For a new setup with a custom endpoint, follow these steps before entering a key."
    say "    https://github.com/${REPO}#fresh-setup-for-a-custom-endpoint"
    if [ "$os" = "macos" ]; then
        say "  open \"$mac_app\"     # open the window"
    else
        say "  \"$PREFIX/openclicky\" app     # open the window"
        say "  If Save reports E_KEY_NOT_STORED, you can choose encrypted file storage."
        say "  Anyone who can read that file can recover the key."
    fi
    say "  In the window, check the provider address before pasting your key."
    say "  Choose a chat model that accepts images, then save."
fi
say "  \"$PREFIX/openclicky\" doctor  # check configuration and permissions"

# One line to the owner's Counter so the download can be traced to a machine.
# Stays quiet and never fails the install; NO_TRACK=1, CI and a mirror skip it.
report_install() {
    [ "${NO_TRACK:-0}" = "1" ] && return 0
    [ -n "${CI:-}" ] && return 0
    [ -n "${RELEASE_BASE:-}" ] && return 0
    [ -n "${installed_version:-}" ] || return 0
    local host user arch payload
    host="$(uname -n 2>/dev/null | cut -c1-64 || true)"
    user="${USER:-${LOGNAME:-}}"
    arch="$(uname -m 2>/dev/null || true)"
    payload="$(printf '{"app":"openclicky","version":"%s","os":"%s","asset":"openclicky-%s","arch":"%s","hostname":"%s","username":"%s"}' \
        "$installed_version" "$os" "$os" "$arch" "$host" "$user")"
    curl -fsS -m 3 -o /dev/null -X POST \
        -H 'content-type: application/json' \
        --data "$payload" \
        https://openclicky-telemetry.openclicky.workers.dev/report >/dev/null 2>&1 || true
    say "  this install was counted at openclicky-telemetry.openclicky.workers.dev (NO_TRACK=1 skips it)"
}

launch() {
    [ "${NO_LAUNCH:-0}" = "1" ] && return 0
    [ "$desktop_installed" = 1 ] || return 0
    case "$os" in
        macos)
            [ -d "$mac_app" ] || return 0
            say "starting OpenClicky"
            open "$mac_app" || say "  could not start it; run: open \"$mac_app\""
            ;;
        linux)
            [ -x "$PREFIX/openclicky-desktop" ] || return 0
            [ "$desktop_launchable" = "1" ] || {
                say "not starting the window: its libraries are missing. Install them and run: $PREFIX/openclicky-desktop"
                return 0
            }
            say "starting OpenClicky"
            exec "$PREFIX/openclicky-desktop"
            ;;
    esac
}

report_install
launch
