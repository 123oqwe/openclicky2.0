"""No rejected transition is turned back into the state it came from.

`transition(from, to)` returns `Result`. A helper on top of it used to read

    fn transitioned(from, to) -> TaskState { transition(from, to).unwrap_or(from) }

and its one caller sat inside a `Result` function, so the fallback was never
needed. The shape is the problem rather than that helper: it turns "this
transition is not in the table" into "nothing happened", which is exactly the
case the state machine exists to make visible (#29). A task stranded in its old
state has no error, no code and no log line.

Both shapes are refused, by name and by pattern, because the next person will not
re-use the name. The pattern needs the arguments to be paren-free; a call carrying a
nested call escapes it, which is why the name is matched too:

    task.state = transitioned(a, b);
    task.state = transition(a, b).unwrap_or(task.state);

Exit 1 with one line per site, exit 0 when clean.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SWALLOWED = re.compile(r"transitioned\(|transition\([^()]*\)\s*\.unwrap_or")


def sources():
    for base in ("crates", "apps"):
        root = ROOT / base
        if not root.is_dir():
            continue
        for path in sorted(root.rglob("*.rs")):
            if "target" not in path.parts:
                yield path


def main() -> int:
    problems = []
    for path in sources():
        text = path.read_text(encoding="utf-8")
        for match in SWALLOWED.finditer(text):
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
