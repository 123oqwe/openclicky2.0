#!/usr/bin/env bash
# The probe is only useful if it names the library. This exercises it against a
# stubbed `ldconfig` so the assertion does not depend on what this machine has
# installed: one soname is withheld, and the probe must name it and the package.
set -eu

out="$(SHIM_MISSING=libgtk-3.so.0 PATH="$PWD/scripts/test-shims:$PATH" bash scripts/check-linux-deps.sh 2>&1 || true)"

printf '%s\n' "$out" | grep -q "libgtk-3.so.0 is missing" || {
    echo "VIOLATION: the probe does not name a missing library"
    printf '%s\n' "$out"
    exit 1
}
printf '%s\n' "$out" | grep -q "apt-get install libgtk-3-0" || {
    echo "VIOLATION: the probe names the soname but not the package that provides it"
    printf '%s\n' "$out"
    exit 1
}
if SHIM_MISSING=libgtk-3.so.0 PATH="$PWD/scripts/test-shims:$PATH" bash scripts/check-linux-deps.sh >/dev/null 2>&1; then
    echo "VIOLATION: the probe exits 0 with a library missing, so an install would look complete"
    exit 1
fi
echo "ok: a missing library is named, and so is the package that provides it"
