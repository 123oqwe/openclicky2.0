#!/usr/bin/env bash
# Proves the wrapper refuses to touch uncommitted work, in a throwaway repository.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

mkdir -p "$tmp/scripts"
cp "$ROOT/scripts/break-and-restore.sh" "$ROOT/scripts/break-one.py" "$tmp/scripts/"
printf 'line one\n' >"$tmp/target.txt"
git -C "$tmp" init -q
git -C "$tmp" add -A
git -C "$tmp" -c user.email=a@b -c user.name=c commit -qm init

printf 'dirty\n' >>"$tmp/target.txt"
if (cd "$tmp" && bash scripts/break-and-restore.sh target.txt "line one" "line two" -- true) 2>/dev/null; then
    echo "VIOLATION: it broke a file with uncommitted changes, so it can eat work"
    exit 1
fi
if ! grep -q dirty "$tmp/target.txt"; then
    echo "VIOLATION: the refused run still changed the file"
    exit 1
fi

git -C "$tmp" checkout -- target.txt
(cd "$tmp" && bash scripts/break-and-restore.sh target.txt "line one" "line two" -- true) >/dev/null
if ! grep -q "line one" "$tmp/target.txt"; then
    echo "VIOLATION: a clean run did not put the file back"
    exit 1
fi
echo "ok: a dirty tree is refused, a clean one is restored"
