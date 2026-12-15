#!/usr/bin/env python3
"""A task state is compared by its persisted name, so the name has to exist.

`watch_routine_run` matched the strings `done` and `cancelled`. `TaskState::as_str`
writes `completed`, `completed_unverified` and `canceled`, so neither arm could ever
run: a finished run never cleared the failure streak and a cancelled one was watched
for the full hour (#402). Both names read correctly in prose, which is how the two
arms survived a reader.

The closed set comes from `TaskState::as_str` itself: every string literal compared
with a `.state`, and every arm of a `match … .state.as_str()`, has to be in it.
Comments and string contents are not code; `rust_scan` steps over both.

Exit 1 with one line per site, exit 0 when clean.
"""
import re
import sys
from pathlib import Path

import rust_scan

ROOT = Path(__file__).resolve().parent.parent
AGENT = ROOT / "crates" / "core" / "src" / "agent" / "mod.rs"
ARM = re.compile(r'TaskState::\w+\s*=>\s*"([a-z_]+)"')
COMPARED = re.compile(r'\.state\s*(?:==|!=)\s*"([a-z_]+)"')
MATCH_STATE = re.compile(r'\.state\.as_str\(\)')


def states():
    """The persisted names, read from `TaskState::as_str` and nowhere else."""
    text = AGENT.read_text(encoding="utf-8")
    start = text.find("pub fn as_str(self)")
    if start < 0:
        return None
    end = text.find("pub fn parse", start)
    body = text[start:end if end > 0 else len(text)]
    return {m.group(1) for m in ARM.finditer(body)}


def arms_after(text, at):
    """String literals that begin an arm of the brace block after `at`."""
    open_brace = text.find("{", at)
    if open_brace < 0:
        return []
    found = []
    depth = 0
    i = open_brace
    while i < len(text):
        char = text[i]
        if char == '"' or (char == "r" and text[i + 1 : i + 2] in ('"', "#")):
            end = rust_scan.string_end(text, i)
            literal = text[i + 1 : end - 1]
            if depth == 1 and re.fullmatch(r"[a-z_]+", literal):
                rest = text[end : end + 8].lstrip()
                if rest.startswith("=>") or rest.startswith("|"):
                    found.append((literal, text.count("\n", 0, i) + 1))
            i = end
            continue
        if text.startswith("//", i) or text.startswith("/*", i):
            i = rust_scan.comment_end(text, i)
            continue
        if char == "'":
            past = rust_scan.char_end(text, i)
            if past is not None:
                i = past
                continue
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth == 0:
                break
        i += 1
    return found


def sites(path, text, known):
    relative = path.relative_to(ROOT)
    out = []
    for m in rust_scan.find_calls(COMPARED, text):
        if m.group(1) not in known:
            out.append((relative, text.count("\n", 0, m.start()) + 1, m.group(1)))
    for m in rust_scan.find_calls(MATCH_STATE, text):
        for literal, line in arms_after(text, m.end()):
            if literal not in known:
                out.append((relative, line, literal))
    return out


def main():
    known = states()
    if not known:
        print("check-state-strings: could not read TaskState::as_str from agent/mod.rs")
        return 1
    bad = []
    for base in ("crates", "apps"):
        root = ROOT / base
        if not root.is_dir():
            continue
        for path in sorted(root.rglob("*.rs")):
            bad.extend(sites(path, path.read_text(encoding="utf-8"), known))
    for relative, line, literal in bad:
        print(f"VIOLATION: {relative}:{line} compares a state with \"{literal}\", which is not one of {sorted(known)}")
    if bad:
        print("a state name that the database never writes can never match")
        return 1
    print(f"ok: every state literal is one of the {len(known)} persisted names")
    return 0


if __name__ == "__main__":
    sys.exit(main())
