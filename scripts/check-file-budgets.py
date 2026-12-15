#!/usr/bin/env python3
"""A file that was split does not grow back.

The Store split (#32) is nine cuts and the first three took approvals, conversation
and artifacts out of `crates/core/src/store/mod.rs`. The file was 1295 lines when the
issue was written and 1536 lines on main afterwards, 1706 on the routines branch: the
cuts moved code out and the next feature put more back, and nothing noticed. The same
goes for the other files #30 and #33 are cutting.

`scripts/file-budgets` holds, per file, a line ceiling and an optional `pub fn`
ceiling. A number only goes down; raising one is a decision made in this file with a
reason, not something that arrives because a PR added forty lines.

Exit 1 when a file is over its budget, exit 0 otherwise. A file under its budget is
reported as an opportunity to lower the number, not as an error.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BUDGETS = ROOT / "scripts" / "file-budgets"
PUB_FN = re.compile(r"^\s*pub\s+(?:async\s+)?fn\s+[a-z0-9_]+", re.M)


def main():
    over = []
    slack = []
    for raw in BUDGETS.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split()
        if len(parts) != 3:
            print(f"check-file-budgets: bad budget line: {raw!r}")
            return 1
        path, max_lines, max_pub = parts[0], int(parts[1]), int(parts[2])
        target = ROOT / path
        if not target.exists():
            over.append(f"{path}: budgeted file does not exist")
            continue
        text = target.read_text(encoding="utf-8")
        lines = text.count("\n") + (0 if text.endswith("\n") else 1)
        pub = len(PUB_FN.findall(text))
        if lines > max_lines:
            over.append(f"{path}: {lines} lines, budget {max_lines}")
        elif lines < max_lines:
            slack.append(f"{path}: {lines} lines, budget {max_lines}")
        if max_pub and pub > max_pub:
            over.append(f"{path}: {pub} pub fn, budget {max_pub}")
    for line in over:
        print(f"VIOLATION: {line} — lower the file or lower the ceiling on purpose in scripts/file-budgets")
    for line in slack:
        print(f"note: {line} — the ceiling can come down")
    if over:
        return 1
    print("ok: every budgeted file is inside its line and pub fn ceiling")
    return 0


if __name__ == "__main__":
    sys.exit(main())
