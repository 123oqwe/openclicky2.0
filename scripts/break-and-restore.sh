#!/usr/bin/env bash
# Break one line, run the check, and put the file back — without ever touching work
# that is not committed.
#
# `git checkout -- <file>` restores the file from the index, so anything uncommitted
# in it is gone. Seven times in one session that was the author's own edit, discovered
# only because the build stopped making sense afterwards. The fix is not discipline,
# it is refusing to start when there is something to lose.
set -euo pipefail

usage() {
    echo "usage: break-and-restore.sh <path> <old> <new> -- <check command...>" >&2
    exit 2
}

[ "$#" -ge 5 ] || usage
file="$1"; old="$2"; new="$3"; shift 3
[ "$1" = "--" ] || usage
shift

cd "$(dirname "$0")/.." || exit 2

if [ -n "$(git status --porcelain -- "$file")" ]; then
    echo "refused: $file has uncommitted changes, and this would throw them away" >&2
    echo "         commit them first, or run the check against a clean tree" >&2
    exit 3
fi

restore() { git checkout -- "$file"; }
trap restore EXIT INT TERM

python3 scripts/break-one.py "$file" "$old" "$new" >/dev/null
echo "broke $file"
"$@"
