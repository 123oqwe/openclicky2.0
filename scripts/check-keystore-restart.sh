#!/usr/bin/env bash
# A key that only survives a process is not a key store.
#
# Every other test of the encrypted file in crates/platform/src/secrets.rs opens a
# second `PlatformSecrets` in the same process, where the in-memory map answers and
# the file is never asked. This runs the two checks whose reader is a separate
# process, and says in one line what it found. No display, no keychain write, no
# network.
#
# The second half drives the shipped binary because `Paths::resolve` decides where
# the file lives and only the binary goes through it. It is skipped where the
# machine has a system keychain, and the reason is the capability, not the platform:
# `set-key` writes `openclicky/provider/default`, which is the same entry a
# developer's own key lives in. The crate test above covers the file arm there.
#
#   scripts/check-keystore-restart.sh [path/to/openclicky]
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 2

test_name=a_key_written_by_one_process_is_read_by_the_next
key=a-value-only-the-file-can-hand-back

bin="${1:-}"
if [ -z "$bin" ]; then
    cargo build -q -p openclicky-cli || {
        echo "keystore: the cli did not build, so nothing was measured"
        exit 1
    }
    bin=target/debug/openclicky
    # Windows appends the suffix, so the bare name is not the file cargo wrote.
    [ -x "$bin.exe" ] && bin="$bin.exe"
fi
if [ ! -x "$bin" ]; then
    echo "keystore: no binary at $bin, so nothing was measured"
    exit 1
fi

status=0

# `1 passed`, not just a zero exit: a filter that matched no test also exits 0, and
# a check that ran nothing must not report that the key survived.
out="$(cargo test -q -p openclicky-platform "$test_name" 2>&1)"
rc=$?
if printf '%s\n' "$out" | grep -qE '^error(\[E|: could not compile)'; then
    printf '%s\n' "$out" | tail -30
    echo "keystore: nothing was measured, the crate did not build"
    exit 1
fi
if [ "$rc" -eq 0 ] && printf '%s\n' "$out" | grep -qE '^test result: ok\. 1 passed'; then
    echo "keystore: a second process read the file the first one wrote"
else
    printf '%s\n' "$out" | tail -30
    echo "keystore: the second process found no key, so the write never reached the file"
    status=1
fi

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

probe="$("$bin" --data-dir "$scratch" doctor 2>&1)"
probe_rc=$?
if [ "$probe_rc" -ne 0 ]; then
    printf '%s\n' "$probe" | tail -20
    echo "keystore: doctor exited $probe_rc on an empty data dir, so the cli was not measured"
    exit 1
fi
store="$(printf '%s\n' "$probe" | sed -n 's/^key store: //p' | head -1)"

case "$store" in
*"system keychain"*)
    echo "keystore: not running the cli half here, this machine reports a system keychain"
    echo "  and set-key would overwrite openclicky/provider/default in the real one"
    ;;
*"memory only"* | *"encrypted file"*)
    wrote="$(printf '%s\n' "$key" | "$bin" --data-dir "$scratch" set-key --remember-file --no-check 2>&1)"
    wrote_rc=$?
    second="$("$bin" --data-dir "$scratch" doctor 2>&1)"
    hit="$(printf '%s\n' "$second" | sed -n 's/^api key: //p' | head -1)"
    arm="$(printf '%s\n' "$second" | sed -n 's/^key store: //p' | head -1)"
    if [ "$wrote_rc" -ne 0 ]; then
        printf '%s\n' "$wrote" | tail -20
        echo "keystore: set-key --remember-file exited $wrote_rc, so nothing was stored"
        status=1
    fi
    if [ ! -f "$scratch/data/secrets.enc" ]; then
        echo "keystore: no secrets.enc in the data dir, so --remember-file wrote nothing"
        status=1
    fi
    if [ "$hit" != present ]; then
        printf '%s\n' "$second" | tail -20
        echo "keystore: the second process says api key: ${hit:-nothing}, so the key did not survive"
        status=1
    fi
    # The file answered, so the report has to say so. A store that keeps the key in
    # its file and tells the user it is memory-only sends them to re-enter a key
    # that was there all along.
    case "$arm" in
    *"memory only"*)
        echo "keystore: the file answered and doctor still says the key store is: $arm"
        status=1
        ;;
    "") ;;
    *) echo "keystore: the cli reads the key from a second process, via $arm" ;;
    esac
    ;;
*)
    echo "keystore: doctor printed no key store line ($store), so writing was not attempted"
    # Fail closed: a store name this script does not recognise is not a pass.
    status=1
    ;;
esac

if [ "$status" -ne 0 ]; then
    echo "keystore: the key did not survive a restart"
else
    echo "keystore: the key survived a restart"
fi

# Linux has no system keychain. A lookup failure in this separate profile
# must reach both commands, and must not be mistaken for an offline model list.
if [ "$(uname -s)" = Linux ]; then
    lookup_status=0
    profile="$scratch/unreadable"
    "$bin" --data-dir "$profile" model use original --base-url https://example.invalid/v1 >/dev/null || {
        echo "keystore: could not select the original model"
        exit 1
    }
    cp "$profile/config/config.toml" "$scratch/before" || {
        echo "keystore: could not copy the original configuration"
        exit 1
    }
    ln -s secrets.enc "$profile/data/secrets.enc" || {
        echo "keystore: could not prepare the unreadable store"
        exit 1
    }
    change="$("$bin" --data-dir "$profile" model use replacement 2>&1)"
    change_rc=$?
    if [ "$change_rc" -eq 0 ] || ! cmp -s "$profile/config/config.toml" "$scratch/before"; then
        echo "keystore: an unreadable store allowed a model change"
        lookup_status=1
    fi
    report="$("$bin" --data-dir "$profile" doctor 2>&1)" || {
        echo "keystore: doctor failed on the unreadable store"
        exit 1
    }
    if [[ "$change" != *"encrypted file"* || "$report" != *"encrypted file"* ]]; then
        echo "keystore: model use or doctor lost the file diagnostic"
        lookup_status=1
    fi
    if [ "$lookup_status" -eq 0 ]; then
        echo "keystore: an unreadable store left the model unchanged and both commands reported why"
    else
        status=1
    fi
fi
exit "$status"
