#!/usr/bin/env python3
"""Fail when workspace line coverage is below scripts/coverage-floor.

Comparing the number here instead of trusting `--fail-under-lines` is deliberate: that
flag was measured to exit 0 on 70.88% with a floor of 70.89, so it proved nothing. This
script reads the same summary and does the comparison where it can be watched failing.

A floor that can be lowered is not a floor, so it is compared against the one on
origin/main before the coverage number is even read.
"""
import argparse
import re
import subprocess
import sys

TOTAL = re.compile(r"^TOTAL\s+.*?([0-9]+\.[0-9]+)%", re.MULTILINE)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("summary", nargs="?", help="file with the summary; stdin if omitted")
    parser.add_argument("--floor", default="scripts/coverage-floor")
    args = parser.parse_args()

    text = open(args.summary, encoding="utf-8").read() if args.summary else sys.stdin.read()
    match = TOTAL.search(text)
    if match is None:
        raise SystemExit("VIOLATION: no TOTAL line in the coverage summary")
    actual = float(match.group(1))
    floor = float(open(args.floor, encoding="utf-8").read().strip())
    previous = subprocess.run(
        ["git", "show", f"origin/main:{args.floor}"],
        capture_output=True, text=True, encoding="utf-8",
    )
    if previous.returncode == 0 and previous.stdout.strip():
        was = float(previous.stdout.strip())
        if floor < was:
            print(f"VIOLATION: the coverage floor was lowered from {was} to {floor}")
            return 1
    else:
        # "The baseline is not there yet" and "I could not read the baseline" are
        # different facts. The first is allowed once, when this file is introduced. The
        # second means the comparison silently stopped happening, which is how a floor
        # gets lowered without anyone noticing.
        err = previous.stderr or ""
        missing = "does not exist" in err or "exists on disk, but not in" in err
        if not missing:
            print("VIOLATION: cannot read the baseline scripts/coverage-floor from origin/main")
            return 1
    print(f"coverage: {actual}% lines, floor {floor}%")
    if actual < floor:
        print(f"VIOLATION: line coverage fell to {actual}%, below the floor of {floor}%")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
