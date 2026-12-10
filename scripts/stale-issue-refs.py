#!/usr/bin/env python3
"""Which open issues point at code that is no longer there.

Six issues in one evening described code that had already been fixed: #86, #144,
#87, #140, #68, #88. Each cost a reader the same twenty minutes of re-diagnosis,
because the issue was accurate when written and nobody re-read it afterwards.

This does not decide whether an issue is fixed. It finds the cheap signal: an
issue citing `path.rs:NNN` where the file is gone, or never had that many lines.

    stale-issue-refs.py [--self-test]
"""
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
REF = re.compile(r"((?:crates|apps|scripts|docs)/[\w./-]+\.(?:rs|py|sh|md|json|toml))(?::(\d+))?")
# A test name in a citation goes stale silently: the file still exists, the line
# number may even still be right, and the name no longer does. `tds-evidence` refuses
# a citation to a test that is gone; issues carry the same kind of citation and
# nothing checked them until #353 hit it.
TEST_REF = re.compile(r"([\w./-]+\.rs)::([a-z0-9_]{6,})")


def refs_in(body):
    for m in REF.finditer(body):
        yield m.group(1), int(m.group(2)) if m.group(2) else None


def tests_in(full):
    try:
        text = full.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return set()
    return set(re.findall(r"fn\s+([a-z0-9_]+)", text))


def why_test_stale(path, name):
    full = ROOT / path
    if not full.exists():
        return "file is gone"
    if name not in tests_in(full):
        return "no test or function by that name"
    return None


def why_stale(path, line, line_count):
    full = ROOT / path
    if not full.exists():
        return "file is gone"
    if line is not None and line > line_count(full):
        return f"file has {line_count(full)} lines"
    return None


def line_count(full):
    try:
        return len(full.read_text(encoding="utf-8", errors="replace").splitlines())
    except OSError:
        return 0


def self_test():
    assert why_test_stale("crates/core/src/ports.rs", "picture_shrink") is None
    assert why_test_stale("crates/core/src/ports.rs", "no_such_test_anywhere"), "gone name"
    assert why_test_stale("crates/core/src/ports.rs", "picture_shrink") is None, "a function counts"
    assert why_test_stale("crates/core/src/gone.rs", "anything"), "missing file"
    body = "see `crates/core/src/ports.rs:1` and `crates/core/src/gone.rs:9` and `apps/x.rs:99999`"
    found = {p: l for p, l in refs_in(body)}
    assert found["crates/core/src/ports.rs"] == 1, found
    assert why_stale("crates/core/src/ports.rs", 1, line_count) is None
    assert why_stale("crates/core/src/ports.rs", 999999, line_count), "past the end"
    assert why_stale("crates/core/src/gone.rs", 9, line_count), "missing file"
    print("ok: refs are found, and both kinds of staleness are seen")
    return 0


def main(argv):
    if "--self-test" in argv:
        return self_test()
    out = subprocess.run(
        ["gh", "issue", "list", "--state", "open", "--limit", "100",
         "--json", "number,title,body"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    if out.returncode != 0:
        print(f"could not list issues: {out.stderr.strip()}", file=sys.stderr)
        return 2
    stale = 0
    for issue in json.loads(out.stdout or "[]"):
        for path, name in TEST_REF.findall(issue["body"] or ""):
            why = why_test_stale(path, name)
            if why:
                stale += 1
                print(f"#{issue['number']}  {path}::{name}  — {why}")
        for path, line in refs_in(issue["body"] or ""):
            why = why_stale(path, line, line_count)
            if why:
                stale += 1
                where = f"{path}:{line}" if line else path
                print(f"#{issue['number']}  {where}  — {why}")
    print(f"{stale} stale reference(s)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
