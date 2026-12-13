"""No Chinese reason is hard-coded at a `BadRequest` / `PolicyDenied` call site.

`Error::BadRequest` and `Error::PolicyDenied` carry a `Reason`, which holds both
languages and picks one when the message is rendered. A payload built as a bare
string falls back to "the same text in both languages", so a Chinese literal
written at a call site reaches the English UI intact:

    This needs your approval: 不允许绝对路径

which is the bug that table exists to stop. The type change alone does not stop
it: a bare `"…".into()` still compiles, and that is the shortest thing to write
when adding the next refusal.

So: any CJK character inside the argument of one of those two constructors, at a
site that does not name `Reason::`, is a violation.

Command-style: exit 1 with one line per violation, exit 0 when clean.
"""
import re
import sys
from pathlib import Path

import rust_scan

ROOT = Path(__file__).resolve().parent.parent
CALL = re.compile(r"Error::(?:BadRequest|PolicyDenied)\s*\(")
CJK = re.compile(r"[\u3000-\u303f\u4e00-\u9fff\uff00-\uffef]")
# A fully qualified path is the same constructor: `crate::error::Reason::new(..)` is what
# a file without a `use` writes, and it has to count as being in the table.
TABLE = re.compile(r"(?:[A-Za-z_][A-Za-z0-9_]*::)*Reason::")


def sources():
    for base in ("crates", "apps"):
        root = ROOT / base
        if not root.is_dir():
            continue
        for path in sorted(root.rglob("*.rs")):
            if "target" in path.parts:
                continue
            # The table itself lives here and is the one place both languages belong.
            if path.as_posix().endswith("core/src/error.rs"):
                continue
            yield path


def argument(text, open_paren):
    """The balanced text between `open_paren` and its closing paren.

    Strings and comments are skipped on the way: a `)` inside a literal closed the
    argument early, and the Chinese after it was never inspected, so
    `Error::BadRequest("bad ) 中文".into())` passed the guard.
    """
    return text[open_paren : rust_scan.balanced_end(text, open_paren - 1) - 1]


def main() -> int:
    problems = []
    checked = 0
    for path in sources():
        text = path.read_text(encoding="utf-8")
        for match in rust_scan.find_calls(CALL, text):
            checked += 1
            reason = argument(text, match.end())
            # The constructors themselves live in the table, so a reason built by
            # one is already translated. Leading whitespace only: `TABLE in reason`
            # let `"… Reason:: …"` through as an exemption.
            if not CJK.search(reason) or TABLE.match(reason.lstrip()):
                continue
            line = text[: match.start()].count("\n") + 1
            site = " ".join(reason.split())[:90]
            problems.append(
                f"{path.relative_to(ROOT)}:{line}: the reason is Chinese and not in the "
                f"table, so English shows Chinese: {site}"
            )
    for problem in problems:
        print(problem)
    if problems:
        print(
            f"\n{len(problems)} call site(s) of {checked}: write the reason as "
            'Reason::new("中文", "english") or Reason::arg/args (scripts/check-error-reasons.py)'
        )
        return 1
    print(f"error reasons: {checked} call site(s) checked, all through the table")
    return 0


if __name__ == "__main__":
    sys.exit(main())
