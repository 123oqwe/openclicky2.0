"""A capability whose file says it is unwired cannot be recorded as implemented.

`scripts/check-wiring.py` asks whether production code names a module. This asks
whether the traceability matrix agrees with that answer. They disagreed for nine
rows: `walkthrough` and `suggest` both carry `// UNWIRED:` on their first lines, and
TC-WALK-001..005 and TC-SUG-001..004 still said 已实现, each citing a real unit test
inside the unwired file.

A unit test inside a module nothing calls proves the module behaves, not that the
capability exists. That is the whole pattern #42, #46, #47, #51 describe: green
tests, a matrix that says implemented, and no call site on any path a user walks.

So: a row may cite an unwired file, and its test may pass, but its status cannot be
已实现. Use 部分 and say what is missing.
"""
import importlib.util
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

# The file is `tds-evidence.py`, which is not an importable name.
_spec = importlib.util.spec_from_file_location(
    "tds_evidence", ROOT / "scripts" / "tds-evidence.py"
)
tds_evidence = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(tds_evidence)
HEAD_LINES = 10


def unwired_files():
    declared = set()
    for path in (ROOT / "crates" / "core" / "src").rglob("*.rs"):
        head = path.read_text(encoding="utf-8").splitlines()[:HEAD_LINES]
        if any("UNWIRED:" in line for line in head):
            declared.add(path.relative_to(ROOT).as_posix())
    return declared


def main() -> int:
    unwired = unwired_files()
    problems = []
    checked = 0
    # The matrix's own list, not a regex over its source. A pattern shaped like
    # `TC-[A-Z]+-\d+` skipped `TC-I18N-001` and `TC-E2E-ASK-001`, so ten of
    # ninety-seven rows were never looked at.
    for code, _requirement, _cases, status, evidence, _note in tds_evidence.ROWS:
        checked += 1
        path = evidence.split("::")[0]
        if status == "已实现" and path in unwired:
            problems.append(
                f"{code}: 已实现, but {path} declares UNWIRED, so nothing reaches it"
            )
    for problem in problems:
        print(problem)
    if problems:
        print(
            f"\n{len(problems)} of {checked} rows claim a capability that no caller "
            "reaches: mark them 部分 and say what is missing "
            "(scripts/check-unwired-claims.py)"
        )
        return 1
    print(f"unwired claims: {checked} rows, none claims an unwired module")
    return 0


if __name__ == "__main__":
    sys.exit(main())
