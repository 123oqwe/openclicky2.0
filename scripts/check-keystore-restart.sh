#!/usr/bin/env bash
# A key that only survives a process is not a key store. Every other test of the
# file store in crates/platform/src/secrets.rs opens its second `PlatformSecrets`
# in the same process, where the in-memory map answers and the file is never
# asked. This runs the one test whose reader is a separate process, and says in
# one line what it found. No display, no keychain, no network.
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

test_name=a_key_written_by_one_process_is_read_by_the_next

out="$(cargo test -q -p openclicky-platform "$test_name" 2>&1)"
rc=$?

if printf '%s\n' "$out" | grep -qE '^error(\[E|: could not compile)'; then
    printf '%s\n' "$out" | tail -30
    echo "keystore: nothing was measured, the workspace did not build"
    exit 1
fi

# `1 passed`, not just a zero exit: a filter that matched no test also exits 0, and
# a check that ran nothing must not report that the key survived.
if [ "$rc" -eq 0 ] && printf '%s\n' "$out" | grep -qE '^test result: ok\. 1 passed'; then
    echo "keystore: the key survived a restart"
    exit 0
fi

printf '%s\n' "$out" | tail -30
echo "keystore: the key did not survive a restart"
echo "  the second process could not read the key the first one wrote, so the write"
echo "  stayed in memory or the file it wrote is not the file the next process opens"
exit 1
