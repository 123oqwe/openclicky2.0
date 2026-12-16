#!/usr/bin/env python3
"""Non-test code must not unwrap a lock.

A panic in one thread poisons a Mutex or RwLock. Every later `.lock().unwrap()`
turns that single failure into a cascade of panics, so the whole app stops
instead of degrading. `lock_or_recover`, `read_or_recover` and `write_or_recover`
in `crates/core/src/lib.rs` take the guarded value anyway.

Test code is excluded: a test may poison a lock on purpose. `tests/` directories
and every `#[cfg(test)] mod` block are skipped.

    check-lock-unwrap.py          exit 1 on an unwrapped lock outside tests
"""
import re
import sys
from pathlib import Path

import rust_scan

ROOT = Path(__file__).resolve().parent.parent
UNWRAP = re.compile(
    r"\.\s*(?:lock|read|write)\s*\(\s*\)\s*\.\s*(?:unwrap|expect)\s*\("
)
CFG_TEST = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
MOD_HEAD = re.compile(r"\bmod\s+[A-Za-z_][A-Za-z0-9_]*\s*\{")


def brace_end(text, open_at):
    depth = 0
    i = open_at
    while i < len(text):
        char = text[i]
        if char == "'":
            past = rust_scan.char_end(text, i)
            if past is not None:
                i = past
                continue
        if char == '"' or (char == "r" and text[i + 1 : i + 2] in ('"', "#")):
            i = rust_scan.string_end(text, i)
            continue
        if text.startswith("//", i) or text.startswith("/*", i):
            i = rust_scan.comment_end(text, i)
            continue
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return len(text)


def test_spans(text):
    spans = []
    for match in rust_scan.find_calls(CFG_TEST, text):
        i = match.end()
        while i < len(text):
            while i < len(text) and text[i].isspace():
                i += 1
            if text.startswith("#[", i):
                close = text.find("]", i)
                if close < 0:
                    break
                i = close + 1
                continue
            break
        module = MOD_HEAD.match(text, i)
        if not module:
            continue
        spans.append((match.start(), brace_end(text, module.end() - 1)))
    return spans


def sources():
    for base in ("crates", "apps"):
        root = ROOT / base
        if not root.is_dir():
            continue
        for path in sorted(root.rglob("*.rs")):
            if "target" in path.parts or "tests" in path.parts:
                continue
            yield path


def main() -> int:
    problems = []
    checked = 0
    for path in sources():
        checked += 1
        text = path.read_text(encoding="utf-8")
        spans = test_spans(text)
        for hit in rust_scan.find_calls(UNWRAP, text):
            offset = hit.start()
            if any(start <= offset < end for start, end in spans):
                continue
            line = text[:offset].count("\n") + 1
            problems.append(
                f"{path.relative_to(ROOT)}:{line}: a lock is unwrapped outside tests; "
                f"use lock_or_recover"
            )
    for problem in problems:
        print(problem)
    if problems:
        print(
            f"\n{len(problems)} unwrapped lock(s) in {checked} file(s): a poisoned lock "
            "cascades into a panic (scripts/check-lock-unwrap.py)"
        )
        return 1
    print(f"locks: {checked} file(s), no unwrapped lock outside tests")
    return 0


if __name__ == "__main__":
    sys.exit(main())
