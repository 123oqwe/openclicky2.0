#!/usr/bin/env python3
"""A module nothing calls is either planned or forgotten, and the difference must be written down.

#42, #46, #47 and #51 are the same failure: a capability with tests, a matrix row
saying 已实现, and no call site on any path a user walks. The traceability matrix
cannot see it — it checks that a test exists, not that the code is reached.

A module is wired when production code outside its own file names it. If it is not,
the file says so on its first non-blank line:

    // UNWIRED: <why, and when it is planned>

    wiring: 19 modules, 2 declared unwired
"""
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SRC = ROOT / "crates" / "core" / "src"
SKIP = {"lib", "main", "ports"}


def references(name):
    out = subprocess.run(
        ["git", "grep", "-l", "--", f"{name}::"],
        cwd=ROOT, capture_output=True, text=True, encoding="utf-8",
    )
    hits = [line.split(":")[0] for line in out.stdout.splitlines() if line.strip()]
    return [h for h in hits if h.endswith(".rs") and not h.startswith("crates/core/tests")]


# The declaration goes at the top of the file, in whatever comment shape the file
# already uses: both modules that need it today say it inside their module doc.
HEAD_LINES = 10


def declared(full):
    head = full.read_text(encoding="utf-8").splitlines()[:HEAD_LINES]
    return any("UNWIRED:" in line for line in head)


def main(argv):
    unwired, wired, bad = [], 0, 0
    for path in sorted(SRC.glob("*.rs")):
        name = path.stem
        if name in SKIP:
            continue
        others = [h for h in references(name) if not h.endswith(f"src/{name}.rs")]
        if others:
            wired += 1
            continue
        if declared(path):
            unwired.append(name)
            continue
        bad += 1
        print(
            f"VIOLATION: {path.relative_to(ROOT)} is never named by another file, "
            f"and does not start with `// UNWIRED: <why>`"
        )
    if len(unwired) + wired == 0:
        print("VIOLATION: no modules were examined, so nothing was checked")
        return 1
    print(f"wiring: {wired} modules, {len(unwired)} declared unwired"
          + (f" ({', '.join(unwired)})" if unwired else ""))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
