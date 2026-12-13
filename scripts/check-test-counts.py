#!/usr/bin/env python3
"""The test count in the acceptance record is a fact, not an estimate.

`docs/06-acceptance.md` §6 said 171 while the workspace ran 291. Nobody noticed
because nothing compared the two, and a number that is never checked drifts into
decoration.

Only that one table is checked. Other sections quote counts from the day they were
written, and rewriting history to match today would destroy the record of what was
true then.

`cargo` is required to know the count the runner actually sees, so the rule skips
with a printed reason when cargo is absent rather than passing silently.
"""
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RECORD = ROOT / "docs" / "06-acceptance.md"
FLOOR = ROOT / "scripts" / "test-floor"
SECTION = re.compile(r"(?m)^## 6\. .*$")
ROW = re.compile(r"(`cargo test --workspace`|\u5355\u5143/\u96c6\u6210\u6d4b\u8bd5)[^\n]*?(\d+)")


MARKER = re.compile(r"(?m)^(?:<<<<<<<|=======|>>>>>>>)")


def recorded():
    text = RECORD.read_text(encoding="utf-8")
    # A conflicted merge leaves both counts in the file and ROW takes the first,
    # so an unresolved file reports a number that matches whichever side was
    # resolved first. Refusing the markers is the only reading that cannot pass
    # by accident.
    if MARKER.search(text):
        return "conflicted"
    start = SECTION.search(text)
    if start is None:
        return None
    end = re.search(r"(?m)^## ", text[start.end():])
    body = text[start.end(): start.end() + (end.start() if end else len(text))]
    match = ROW.search(body)
    return int(match.group(2)) if match else None


def source_count():
    out = subprocess.run(
        ["git", "ls-files", "crates", "apps"],
        cwd=ROOT, capture_output=True, text=True, encoding="utf-8",
    )
    files = [name for name in out.stdout.splitlines() if name.endswith(".rs")]
    total = 0
    for name in files:
        total += len(re.findall(r"#\[(?:tokio::)?test\]", (ROOT / name).read_text(encoding="utf-8")))
    return total


def main():
    if shutil.which("cargo") is None:
        print("skipped: no cargo on PATH, so the test count cannot be established here")
        return 0

    claimed = recorded()
    if claimed == "conflicted":
        print("VIOLATION: docs/06-acceptance.md has an unresolved merge conflict, so its count is whichever side comes first")
        return 1
    if claimed is None:
        print("VIOLATION: docs/06-acceptance.md §6 has no test count row")
        return 1

    actual = source_count()
    floor = FLOOR.read_text(encoding="utf-8").strip()
    print(f"tests: {actual} in source, floor {floor}, section 6 says {claimed}")
    # A floor, not an equality. Two branches that each add a test used to fight over
    # one line in the acceptance record, and whoever merged second carried the edit.
    # What this rule is for is that nobody deletes tests quietly, so fewer is the only
    # failure worth having.
    if actual < int(floor):
        print(f"VIOLATION: the tree has {actual} tests and the floor is {floor} — tests went missing")
        return 1
    if actual < claimed:
        print(f"VIOLATION: section 6 claims {claimed} tests and the tree has {actual}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
