"""Every Chinese word a person can read on screen has a key behind it.

The shell draws its text from `core::ui`, and `index.html` carries a Chinese
fallback for each node. A fallback is fine when the node names its key
(`data-i18n`, `data-i18n-placeholder`) because the shell replaces it on load. A
fallback with no key is text that stays Chinese in an English window, and the
approval card is where that matters most: it decides whether a write happens, and
a reader who cannot read it can only press the button (#55).

Comments are not text a person reads, so they are skipped.

    check-ui-strings.py            report and exit 1 on a violation
    check-ui-strings.py --list     print every visible string that has a key

Exit 0 when clean.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
PAGES = [
    ROOT / "apps" / "desktop" / "ui" / "dist" / "index.html",
    ROOT / "apps" / "desktop" / "ui" / "dist" / "overlay.html",
]
UI = ROOT / "crates" / "core" / "src" / "ui.rs"
CJK = re.compile(r"[\u4e00-\u9fff]")
ATTR = re.compile(r"data-i18n(?:-placeholder)?=\"([a-z_0-9]+)\"")
KEY_DECL = re.compile(r'^\s*"([a-z_0-9]+)",\s*$', re.M)


def keys() -> set[str]:
    body = re.search(r"pub const KEYS: &\[&str\] = &\[(.*?)\n\];", UI.read_text(encoding="utf-8"), re.S)
    return set(KEY_DECL.findall(body.group(1))) if body else set()


def visible_lines(path: pathlib.Path):
    """(line number, text) for lines that are not inside an HTML comment."""
    inside = False
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        stripped = line.strip()
        if inside:
            if "-->" in stripped:
                inside = False
            continue
        if stripped.startswith("<!--"):
            if "-->" not in stripped:
                inside = True
            continue
        yield number, line


def main() -> int:
    known = keys()
    problems = []
    if "--list" in sys.argv:
        for page in PAGES:
            for number, line in visible_lines(page):
                for key in ATTR.findall(line):
                    print(f"{page.name}:{number} {key}")
        return 0
    for page in PAGES:
        if not page.exists():
            continue
        for number, line in visible_lines(page):
            if not CJK.search(line):
                continue
            if not ATTR.search(line):
                problems.append(
                    f"{page.relative_to(ROOT)}:{number}: Chinese with no key, so it stays "
                    f"Chinese in English: {line.strip()[:80]}"
                )
                continue
            for key in ATTR.findall(line):
                if key not in known:
                    problems.append(
                        f"{page.relative_to(ROOT)}:{number}: key `{key}` is not in core::ui::KEYS"
                    )
    for problem in problems:
        print(problem)
    if problems:
        print(
            f"\n{len(problems)} violation(s): give the node a `data-i18n` key and a label "
            "in core::ui, or delete the sentence (scripts/check-ui-strings.py)"
        )
        return 1
    print("ui strings: every visible Chinese string names a key in core::ui")
    return 0


if __name__ == "__main__":
    sys.exit(main())
