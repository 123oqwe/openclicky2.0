#!/usr/bin/env python3
"""Every file this repo reads or writes names its encoding.

Windows runs the invariants under cp1252, so `read_text()` on a UTF-8 document raised
UnicodeDecodeError there and passed everywhere else. That is the second time an
implicit encoding cost a CI round, so it stops being a thing to remember.
"""
import ast
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NAMES = {"open", "read_text", "write_text", "run"}


def offenders(path):
    tree = ast.parse(path.read_text(encoding="utf-8"))
    found = []
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call):
            continue
        name = getattr(node.func, "attr", None) or getattr(node.func, "id", None)
        if name not in NAMES:
            continue
        if any(kw.arg == "encoding" for kw in node.keywords):
            continue
        # subprocess with text=True decodes child output with the locale codec, which is
        # cp1252 on Windows, and a UTF-8 document from a child process then raises there
        # while passing everywhere else.
        if name == "run" and any(kw.arg == "text" for kw in node.keywords):
            found.append(f"{path.relative_to(ROOT)}:{node.lineno}: runs a subprocess with text=True and no encoding")
            continue
        if node.args and isinstance(node.args[0], ast.Constant) and isinstance(node.args[0].value, bytes):
            continue
        found.append(f"{path.relative_to(ROOT)}:{node.lineno}: calls {name}() without an explicit encoding")
    return found


def main():
    bad = []
    for path in sorted((ROOT / "scripts").glob("*.py")):
        bad.extend(offenders(path))
    for line in bad:
        print(f"VIOLATION: {line}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
