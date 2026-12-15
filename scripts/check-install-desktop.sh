#!/usr/bin/env bash
# Exercise the README pipe against a release whose desktop package is listed
# only in its own checksums. No GitHub connection, real user directories or GUI.
set -euo pipefail
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
export HOME="$root/home" PREFIX="$root/bin" APPS_DIR="$root/Custom Apps"
export XDG_DATA_HOME="$root/share" VERSION=v1.2.3 RELEASE_BASE="file://$root/release"
export RELEASES_API="file://$root/latest.json" NO_LAUNCH=0
mkdir -p "$root/release" "$PREFIX" "$HOME" "$root/shims"
printf '{"name":"OpenClicky_9.9.9_amd64.deb"}\n' >"$root/latest.json"
export PATH="$root/shims:$PATH" MARKER="$root/launch"
case "$(uname -s)" in
  Linux)
    command -v dpkg-deb >/dev/null || { echo 'VIOLATION: dpkg-deb is required to test the desktop install'; exit 1; }
    cli=openclicky-linux
    desktop=OpenClicky_1.2.3_amd64.deb
    mkdir -p "$root/package/DEBIAN" "$root/package/usr/bin"
    cat >"$root/package/DEBIAN/control" <<'EOF'
Package: openclicky
Version: 1.2.3
Architecture: amd64
Maintainer: Installer fixture <fixture@example.org>
Description: Desktop selection test
EOF
    printf '#!/bin/sh\necho "$0" >"$MARKER"\n' >"$root/package/usr/bin/openclicky-desktop"
    dpkg-deb -b "$root/package" "$root/release/$desktop" >/dev/null
    expected="$PREFIX/openclicky-desktop"
    ;;
  Darwin)
    cli=openclicky-macos
    desktop=OpenClicky.app.zip
    mkdir -p "$root/OpenClicky.app/Contents/MacOS"
    echo fixture >"$root/OpenClicky.app/Contents/MacOS/openclicky-desktop"
    chmod +x "$root/OpenClicky.app/Contents/MacOS/openclicky-desktop"
    ditto -c -k --keepParent "$root/OpenClicky.app" "$root/release/$desktop"
    printf '#!/bin/sh\necho "$1" >"$MARKER"\n' >"$root/shims/open"
    chmod +x "$root/shims/open"
    expected="$APPS_DIR/OpenClicky.app"
    ;;
  *) exit 0 ;;
esac
printf '#!/bin/sh\necho "openclicky 1.2.3"\n' >"$root/release/$cli"
(
  cd "$root/release"
  if command -v sha256sum >/dev/null; then
    sha256sum "$cli" "$desktop"
  else
    shasum -a 256 "$cli" "$desktop"
  fi
) >"$root/release/SHA256SUMS"

sh -s <scripts/install.sh | tee "$root/output"
test -x "$PREFIX/openclicky"
if [ "$cli" = openclicky-macos ] && ! grep -Fq "open \"$expected\"" "$root/output"; then
  echo 'VIOLATION: the reopen hint must use the selected applications folder'
  exit 1
fi
if [ ! -e "$expected" ] || [ ! -f "$MARKER" ] || [ "$(cat "$MARKER")" != "$expected" ]; then
  echo "VIOLATION: the release included $desktop but the installer did not launch $expected"
  exit 1
fi
rm -f "$MARKER"
if [ "$cli" = openclicky-macos ]; then
  touch "$expected/previous-build"
  cat >"$root/shims/mv" <<'EOF'
#!/bin/sh
if [ "$2" = "$APPS_DIR/OpenClicky.app" ] && [ ! -f "$1/previous-build" ]; then
  echo "replacement failed" >&2
  exit 1
fi
exec /bin/mv "$@"
EOF
  chmod +x "$root/shims/mv"
  if ! sh -s <scripts/install.sh >"$root/upgrade" 2>&1 ||
     ! grep -q 'replacement failed' "$root/upgrade" ||
     ! grep -Fq 'CLI only.' "$root/upgrade" ||
     [ ! -f "$expected/previous-build" ] || [ -f "$MARKER" ]; then
    cat "$root/upgrade"
    echo 'VIOLATION: a failed upgrade must leave the CLI usable and preserve the previous app without launching it'
    exit 1
  fi
  rm "$root/shims/mv"
  NO_LAUNCH=1 sh -s <scripts/install.sh >"$root/replaced"
  test ! -e "$expected/previous-build"
  test -x "$expected/Contents/MacOS/openclicky-desktop"
  test ! -f "$MARKER"
  echo 'ok: failed replacement restores the old app and a retry installs the new one'
else
  printf '#!/bin/sh\necho "libfixture.so => not found"\n' >"$root/shims/ldd"
  chmod +x "$root/shims/ldd"
  sh -s <scripts/install.sh >"$root/missing"
  rm "$root/shims/ldd"
  if grep -q 'In the window' "$root/missing" || ! grep -q 'doctor' "$root/missing" || [ -f "$MARKER" ]; then
    cat "$root/missing"
    echo 'VIOLATION: missing libraries require a diagnostic instead of window instructions'
    exit 1
  fi
  echo 'ok: missing libraries lead to diagnostics without a launch'
fi
echo damaged >>"$root/release/$desktop"
if sh -s <scripts/install.sh >"$root/retry" 2>&1 || ! grep -q 'does not match SHA256SUMS' "$root/retry"; then
  cat "$root/retry"
  echo 'VIOLATION: installer did not reject a damaged desktop download'
  exit 1
fi
test ! -e "$MARKER"
# A CLI-only release must not bring an older desktop to the foreground.
head -1 "$root/release/SHA256SUMS" >"$root/cli-only"
mv "$root/cli-only" "$root/release/SHA256SUMS"
sh -s <scripts/install.sh
test ! -e "$MARKER"
echo "ok: installed and launched $desktop, refused damaged bytes and skipped stale desktop"
