"""No rejected transition is turned back into the state it came from.

`transition(from, to)` returns `Result`. A helper on top of it used to read

    fn transitioned(from, to) -> TaskState { transition(from, to).unwrap_or(from) }

and its one caller sat inside a `Result` function, so the fallback was never
needed. The shape is the problem rather than that helper: it turns "this
transition is not in the table" into "nothing happened", which is exactly the
case the state machine exists to make visible (#29). A task stranded in its old
state has no error, no code and no log line.

So a transition call is followed to its closing parenthesis, past any string or
comment, and what comes next decides: `.unwrap_or`, `.unwrap_or_else`, `.ok`,
`.unwrap` or `.expect` on the result is a swallowed rejection. The call is found
by name, so `transitioned(` is refused too, whatever it is given.

Exit 1 with one line per site, exit 0 when clean.
"""
import re
import sys
from pathlib import Path

import rust_scan

ROOT = Path(__file__).resolve().parent.parent
CALL = re.compile(r"\btransition\w*\s*\(")
FALLBACK = re.compile(r"\s*\.\s*(unwrap_or|unwrap_or_else|ok|unwrap|expect)\b")


def self_test() -> int:
    """The scanner reads code, not prose. A guard that fires on a comment is gone."""
    pattern = CALL
    probes = [
        ("// was: transition(a, b).unwrap_or(a)", 0),
        ('let note = "transition(a, b).unwrap_or(a)";', 0),
        ("task.state = transition(a, b).unwrap_or(task.state);", 1),
        # A char literal holding a quote desynchronised the scan: everything after
        # it read as code or as string. `security.rs` has this literal.
        ("""let q = '"'; let n = "text"; task.state = transition(a, b).unwrap_or(task.state);""", 1),
        ("""let q = '"'; let n = "transition(a, b).unwrap_or(a)";""", 0),
    ]
    failures = 0
    for text, want in probes:
        got = len(list(rust_scan.find_calls(pattern, text)))
        if got != want:
            print(f"self-test: {text!r} found {got}, wanted {want}")
            failures += 1
    if failures:
        return 1
    print(f"self-test: {len(probes)} probes, prose is not code")
    return 0


def sources():
    for base in ("crates", "apps"):
        root = ROOT / base
        if not root.is_dir():
            continue
        for path in sorted(root.rglob("*.rs")):
            if "target" not in path.parts:
                yield path


def main() -> int:
    if "--self-test" in sys.argv:
        return self_test()
    problems = []
    for path in sources():
        text = path.read_text(encoding="utf-8")
        for match in rust_scan.find_calls(CALL, text):
            end = rust_scan.balanced_end(text, match.end() - 1)
            fallback = FALLBACK.match(text, end)
            if not fallback:
                continue
            line = text[: match.start()].count("\n") + 1
            site = text.splitlines()[line - 1].strip()
            problems.append(f"{path.relative_to(ROOT)}:{line}: {site}")
    for problem in problems:
        print(problem)
    if problems:
        print(
            f"\n{len(problems)} site(s) keep the old state instead of reporting the "
            "rejection: use `transition(..)?` (scripts/check-transitions.py)"
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
