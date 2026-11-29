#!/usr/bin/env bash
# A binary that will not run is not an install.
#
# install.sh used to print `installed $(("$PREFIX/openclicky" --version 2>/dev/null ||
# echo openclicky))`. The `|| echo` and the discarded stderr turned
# `version `GLIBC_2.39' not found`, `cannot execute binary file` and
# `Bad CPU type in executable` into the word "openclicky", so the person installing was
# told it worked and the failure arrived later as an unrelated exit code.
#
# The machine that cannot run the artifact is the only case that matters here, so this
# builds a fake release whose binary fails the way a loader fails.
#
# An upgrade has a second failure of the same kind. The probe used to run only after
# the download had replaced `$PREFIX/openclicky`, and a failed probe then deleted that
# path. A person who already had a working CLI was left with nothing, and the error
# still said nothing was installed.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 2

fail=0
bad() { printf 'VIOLATION: %s\n' "$*"; fail=1; }

case "$(uname -s)" in
Darwin) asset=openclicky-macos ;;
Linux) asset=openclicky-linux ;;
*)
    echo "   skipped: install.sh refuses this system before it reaches the binary"
    exit 0
    ;;
esac

root="$(mktemp -d)"
keep="$root"
trap 'rm -rf "$keep"' EXIT
mkdir -p "$root/rel" "$root/prefix"

cat >"$root/rel/$asset" <<'STUB'
#!/bin/sh
echo "libc.so.6: version \`GLIBC_2.39' not found" >&2
exit 1
STUB
chmod +x "$root/rel/$asset"

if command -v sha256sum >/dev/null 2>&1; then
    (cd "$root/rel" && sha256sum "$asset" >SHA256SUMS)
else
    (cd "$root/rel" && shasum -a 256 "$asset" | awk -v n="$asset" '{ print $1"  "n }' >SHA256SUMS)
fi
printf '{"assets":[{"name":"%s"}]}\n' "OpenClicky_9.9.9_amd64.AppImage" >"$root/rel/release.json"

out="$(
    PREFIX="$root/prefix" NO_LAUNCH=1 \
        RELEASE_BASE="file://$root/rel" RELEASES_API="file://$root/rel/release.json" \
        sh scripts/install.sh 2>&1
)" && rc=0 || rc=$?

if [ "$rc" -eq 0 ]; then
    bad "install.sh exited 0 for a binary that will not run"
fi
case "$out" in
*GLIBC_2.39*) ;;
*) bad "install.sh never said why the binary will not run; the loader's own line is missing from its output" ;;
esac
if [ -e "$root/prefix/openclicky" ]; then
    bad "install.sh left a binary behind that cannot run on this machine"
fi

# The prefix above is empty, so it cannot show that a working CLI survives. Plant
# one and run the same bad release again.
cat >"$root/prefix/openclicky" <<'GOOD'
#!/bin/sh
echo "openclicky 1.0.0"
GOOD
chmod +x "$root/prefix/openclicky"

up_out="$(
    PREFIX="$root/prefix" NO_LAUNCH=1 \
        RELEASE_BASE="file://$root/rel" RELEASES_API="file://$root/rel/release.json" \
        sh scripts/install.sh 2>&1
)" && up_rc=0 || up_rc=$?

if [ "$up_rc" -eq 0 ]; then
    bad "install.sh exited 0 when upgrading to a binary that will not run"
fi
case "$up_out" in
*GLIBC_2.39*) ;;
*) bad "a failed upgrade never said why the binary will not run" ;;
esac
kept="$("$root/prefix/openclicky" --version 2>/dev/null || true)"
if [ "$kept" != "openclicky 1.0.0" ]; then
    bad "a failed upgrade removed the working CLI (left: ${kept:-nothing})"
fi
extras="$(find "$root/prefix" -mindepth 1 -maxdepth 1 ! -name openclicky -print)"
if [ -n "$extras" ]; then
    bad "a failed upgrade left extra files in PREFIX: $extras"
fi

if [ "$fail" -eq 0 ]; then
    echo "   ok: a binary that will not run is refused and named, and a working CLI stays"
fi
exit "$fail"
