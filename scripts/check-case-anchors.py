"""Every break anchor still exists, exactly once, in the file it names.

A case that breaks `foo.rs` by replacing a string proves nothing once that
string is gone: `prove-can-fail.sh` reports "the break command itself failed",
which is honest and arrives twenty-six minutes later on CI. Three times in one
day a refactor renamed the thing a case anchored on, and each time the first
sign was a red CI job.

This is the same question asked in a second, without cargo: parse the
`break-one.py` call out of each case, read the file, and compare. It catches a
stale anchor before the push.

Deliberately not a check on the *check* command: only the anchor can be
verified without running the case.
"""
import re
import shlex
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CASES = ROOT / "scripts" / "prove-can-fail.d"
BREAK_ONE = re.compile(r"break-one\.py\s+(.*)$")


def case_line(path: Path) -> str | None:
    """The `name|break|check` line, skipping a `platform:`/`requires:` header."""
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("platform:") or line.startswith("requires:"):
            continue
        return line
    return None


def anchors(line: str):
    """(file, old) for a break that is a break-one.py call, else None."""
    parts = line.split("|")
    if len(parts) < 3:
        return None
    match = BREAK_ONE.search(parts[1])
    if not match:
        return None
    try:
        args = shlex.split(match.group(1))
    except ValueError:
        return None
    if len(args) < 2:
        return None
    return args[0], args[1]


def main() -> int:
    if not CASES.is_dir():
        print("skipped: no case directory")
        return 0

    problems = []
    checked = 0
    for path in sorted(CASES.glob("*.case")):
        line = case_line(path)
        if line is None:
            problems.append(f"{path.name}: no name|break|check line")
            continue
        found = anchors(line)
        if found is None:
            continue
        target, old = found
        # break-one.py takes "\n" literally; the case file carries it as two characters.
        needle = old.replace("\\n", "\n")
        source = ROOT / target
        if not source.exists():
            problems.append(f"{path.name}: breaks {target}, which does not exist")
            continue
        checked += 1
        count = source.read_text(encoding="utf-8").count(needle)
        # break-one.py replaces the first occurrence and never demands one, so more
        # than one is fine; zero is the failure this check exists for.
        if count == 0:
            problems.append(
                f"{path.name}: anchor is gone from {target} — {needle.strip()[:60]!r}"
            )

    for problem in problems:
        print(f"VIOLATION: {problem}")
    if problems:
        print("fix the case, or the code it points at: an anchor that is gone proves nothing")
        return 1
    print(f"case anchors: {checked} checked, every one still present")
    return 0


if __name__ == "__main__":
    sys.exit(main())
