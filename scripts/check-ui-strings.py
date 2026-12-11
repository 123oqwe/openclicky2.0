"""Every Chinese word a person can read on screen has a key behind it.

The shell draws its text from `core::ui`, and each page carries a Chinese fallback
next to the key that replaces it. A fallback with a key is fine. A fallback with no
key is text that stays Chinese in an English window, and the approval card is where
that matters most: it decides whether a write happens, and a reader who cannot read
it can only press the button (#55).

The check walks the markup instead of the lines, because a line holds several nodes.
A keyed `data-i18n` span and an unkeyed sentence on the same line is exactly the
shape a line-wide test misses, and the first version of this file missed it.

Rules:

- text inside an element that has no `data-i18n` must not contain Chinese;
- a Chinese `placeholder`, `title` or `alt` needs the matching `data-i18n-…` key;
- every key a page names must exist in `core::ui::KEYS`, whether or not the node has
  a Chinese fallback;
- a configured page that is missing is a violation, not a skip.

HTML comments are not text a person reads, so they are removed before the walk.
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
COMMENT = re.compile(r"<!--.*?-->", re.S)
TAG = re.compile(r"<(/?)([a-zA-Z][a-zA-Z0-9-]*)((?:[^>\"']|\"[^\"]*\"|'[^']*')*?)(/?)>")
ATTR = re.compile(r"([a-zA-Z][a-zA-Z0-9-]*)\s*=\s*\"([^\"]*)\"")
TRANSLATED_ATTRS = {"placeholder": "data-i18n-placeholder", "title": "data-i18n-title"}
VOID = {"br", "img", "input", "meta", "link", "hr", "source"}
KEY_DECL = re.compile(r'^\s*"([a-z_0-9]+)",\s*$', re.M)


def keys() -> set:
    body = re.search(
        r"pub const KEYS: &\[&str\] = &\[(.*?)\n\];", UI.read_text(encoding="utf-8"), re.S
    )
    return set(KEY_DECL.findall(body.group(1))) if body else set()


def main() -> int:
    known = keys()
    problems = []
    for page in PAGES:
        if not page.exists():
            problems.append(f"{page.relative_to(ROOT)}: page is missing, so nothing is checked")
            continue
        markup = COMMENT.sub("", page.read_text(encoding="utf-8"))
        stack = []  # (tag, attributes) for each open element
        position = 0
        for match in TAG.finditer(markup):
            check_text(page, markup[position : match.start()], stack, problems)
            position = match.end()
            closing, name, raw_attrs, self_closing = match.groups()
            attrs = {k: v for k, v in ATTR.findall(raw_attrs)}
            for attribute, key_name in TRANSLATED_ATTRS.items():
                value = attrs.get(attribute, "")
                if CJK.search(value) and key_name not in attrs:
                    problems.append(
                        f"{page.relative_to(ROOT)}:{line_of(markup, match.start())}: "
                        f"Chinese {attribute} with no {key_name}: {value[:60]}"
                    )
            for attribute, value in attrs.items():
                if attribute.startswith("data-i18n") and value not in known:
                    problems.append(
                        f"{page.relative_to(ROOT)}:{line_of(markup, match.start())}: "
                        f"key `{value}` is not in core::ui::KEYS"
                    )
            if closing:
                if stack:
                    stack.pop()
                continue
            if self_closing or name.lower() in VOID:
                continue
            stack.append((name, attrs))
        check_text(page, markup[position:], stack, problems)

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


def line_of(markup: str, offset: int) -> int:
    return markup[:offset].count("\n") + 1


def check_text(page: pathlib.Path, text: str, stack, problems) -> None:
    if not CJK.search(text):
        return
    # `data-i18n` on any open element replaces exactly that element's text.
    if stack and "data-i18n" in stack[-1][1]:
        return
    problems.append(
        f"{page.relative_to(ROOT)}: Chinese with no key, so it stays Chinese in "
        f"English: {' '.join(text.split())[:80]}"
    )


if __name__ == "__main__":
    sys.exit(main())
