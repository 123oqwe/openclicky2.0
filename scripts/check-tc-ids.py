#!/usr/bin/env python3
"""Every test case named in the docs has a row in the matrix.

The matrix in `docs/04-test-design.md` is the only place that says which case
proves which promise. Docs were allowed to name TC-DICT-009 in prose while the
matrix stopped at 008, so a reader chasing a case found nothing and the promise
looked covered.

Ranges written as TC-DICT-003…TC-DICT-009 or TC-DICT-003…009 expand to every id
between the ends. An id is satisfied by a row whose first cell is that id.

Scoped by the same ratchet as check-new-tests.py: only ids named on lines this
branch added are demanded. The tree already carries 55 names with no row, and
demanding them all today would be a gate that is red on every commit, which is
how a gate gets deleted. New prose has to be true; old prose is not rewritten to
make a number go green.
"""
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
MATRIX = ROOT / "docs" / "04-test-design.md"
SINGLE = re.compile(r"TC-[A-Z]+-\d{3}")
RANGE = re.compile(r"(TC-[A-Z]+-)(\d{3})\s*(?:…|\.\.\.)\s*(?:TC-[A-Z]+-)?(\d{3})")


def rows():
    if not MATRIX.exists():
        return set()
    found = set()
    for line in MATRIX.read_text(encoding="utf-8").splitlines():
        cell = line.split("|")
        if len(cell) > 1:
            for part in cell[1:3]:
                match = SINGLE.fullmatch(part.strip())
                if match:
                    found.add(match.group(0))
                    break
    return found


def expanded(text):
    ids = set()
    for prefix, start, end in RANGE.findall(text):
        for number in range(int(start), int(end) + 1):
            ids.add(f"{prefix}{number:03d}")
    return ids


def baseline():
    path = ROOT / "docs" / ".surface-baseline"
    return path.read_text(encoding="utf-8").strip() if path.exists() else ""


def added_names():
    """Ids named on lines this branch added, per file."""
    base = baseline()
    if not base:
        return {}
    diff = subprocess.run(
        ["git", "diff", f"{base}...HEAD", "-U0", "--", "docs"],
        cwd=ROOT, capture_output=True, text=True, encoding="utf-8",
    )
    if diff.returncode != 0:
        raise SystemExit(f"cannot compare against {base[:7]}: this clone has no merge base")
    named = {}
    for line in diff.stdout.splitlines():
        if not line.startswith("+") or line.startswith("+++"):
            continue
        text = line[1:]
        for case in set(SINGLE.findall(text)) | expanded(text):
            named.setdefault(case, set()).add("changed docs")
    return named


def main():
    have = rows()
    missing = {}
    for case, where in added_names().items():
        if case not in have:
            missing[case] = where

    if missing:
        for case, where in sorted(missing.items()):
            print(f"VIOLATION: {case} is named in {', '.join(sorted(set(where)))} but has no row in docs/04-test-design.md")
        return 1
    print(f"every named test case has a matrix row ({len(have)} ids)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
