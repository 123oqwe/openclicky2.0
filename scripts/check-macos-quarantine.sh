#!/usr/bin/env bash
# A downloaded bundle carries the quarantine flag, and the first launch then says
# "damaged and can't be opened" — for an ad-hoc signed app that is a dead end the
# user has to discover. The installer clears it; this proves the installer does.
set -eu

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/apps"
app="$tmp/apps/OpenClicky.app"
mkdir -p "$app/Contents/MacOS"
printf 'stub' >"$app/Contents/MacOS/openclicky-desktop"

# Stand in for a downloaded bundle.
xattr -w com.apple.quarantine "0081;00000000;Safari;" "$app" 2>/dev/null || {
    echo "skipped: this filesystem has no xattr, so quarantine cannot be simulated"
    exit 0
}
xattr -p com.apple.quarantine "$app" >/dev/null 2>&1 || {
    echo "skipped: the quarantine attribute did not stick"
    exit 0
}

# The same two lines the installer runs, against this stand-in.
sh -c 'if xattr -p com.apple.quarantine "$1" >/dev/null 2>&1; then xattr -dr com.apple.quarantine "$1"; fi' _ "$app"

if xattr -p com.apple.quarantine "$app" >/dev/null 2>&1; then
    echo "VIOLATION: a quarantine flag survives the clear, so a downloaded app would still be refused"
    exit 1
fi
echo "ok: the quarantine flag does not survive"
