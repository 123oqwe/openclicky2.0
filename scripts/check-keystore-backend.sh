#!/usr/bin/env bash
# A key store that compiles to nothing stores nothing.
#
# `keyring` 3 gates every backend behind a feature. With no feature the crate is
# still a dependency and the code still compiles, so the only evidence that the
# system keychain is reachable is the backend crate appearing in the resolved
# feature tree. `#86`: the key was saved to memory and lost on restart, on both
# macOS and Windows, and nothing said so.
set -eu

case "$(uname -s)" in
Linux)
    echo "skipped: Linux has no keychain branch; the encrypted file is its store"
    exit 0
    ;;
Darwin) feature=apple-native ;;
MINGW* | MSYS* | CYGWIN*) feature=windows-native ;;
*)
    echo "skipped: no keychain backend is expected on $(uname -s)"
    exit 0
    ;;
esac

tree="$(cargo tree -p openclicky-platform -e features 2>/dev/null)"
if ! printf '%s\n' "$tree" | grep -q "keyring feature \"$feature\""; then
    printf 'VIOLATION: the keyring %s backend is not enabled, so the key store falls back to memory\n' "$feature"
    exit 1
fi
printf 'ok: the keyring %s backend is compiled in\n' "$feature"
