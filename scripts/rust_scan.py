"""Read Rust source without being fooled by what is inside a literal.

Two guards needed the same three primitives and each had its own version. A `)`
inside a string closed a call early, so the text after it was never inspected:
`Error::BadRequest("bad ) 中文".into())` passed a guard that was looking for
Chinese. A comment could smuggle `Reason::` into an argument for the same reason.

`string_end` and `comment_end` return the index just past the construct, so a
caller balancing parentheses can step over them instead of counting the tokens
inside.
"""
import sys


def string_end(text: str, at: int) -> int:
    """Index just past the string literal that starts at `at`.

    Handles `"…"` with escapes and raw strings `r"…"`, `r#"…"#`. A single quote is
    not treated as a character literal: `'a'` and a lifetime both start that way,
    and guessing wrong on a lifetime would swallow the rest of the file.
    """
    hashes = ""
    start = at
    if text[at] == "r":
        at += 1
        while at < len(text) and text[at] == "#":
            hashes += "#"
            at += 1
        if at >= len(text) or text[at] != '"':
            return start + 1
        closing = '"' + hashes
    else:
        closing = '"'
    at += 1
    while at < len(text):
        if text[at] == "\\" and not hashes:
            at += 2
            continue
        if text.startswith(closing, at):
            return at + len(closing)
        at += 1
    return at


def comment_end(text: str, at: int) -> int:
    """Index just past the `//` comment that starts at `at`."""
    end = text.find("\n", at)
    return len(text) if end < 0 else end


def balanced_end(text: str, at: int) -> int:
    """Index just past the `)` matching the `(` at `at`."""
    depth = 0
    i = at
    while i < len(text):
        char = text[i]
        if char == '"' or (char == "r" and text[i + 1 : i + 2] in ('"', "#")):
            i = string_end(text, i)
            continue
        if text.startswith("//", i):
            i = comment_end(text, i)
            continue
        if char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return i


if __name__ == "__main__":
    sys.exit("rust_scan: import this module, do not run it")
