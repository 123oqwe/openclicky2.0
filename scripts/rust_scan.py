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
    """Index just past the comment that starts at `at`, line or block.

    A block comment can hold anything, including a `.lock().unwrap()` that a guard would
    otherwise report as code. Nesting is not honoured: a `/*` inside a block comment ends
    it, which is wrong in Rust but never happens in this tree and costs a false positive
    rather than a missed one.
    """
    if text.startswith("/*", at):
        end = text.find("*/", at + 2)
        return len(text) if end < 0 else end + 2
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
        if text.startswith("//", i) or text.startswith("/*", i):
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


def char_end(text: str, at: int):
    """Index just past the character literal starting at `at`, or None for a lifetime.

    A char literal can hold a double quote, and `'"'` in `crates/core/src/security.rs`
    desynchronised the scan: the double quote read as the start of a string, so the
    scanner skipped code or read a string as code. A lifetime (`'a`) has no closing
    quote, which is why the closing quote is looked for instead of predicting it.
    """
    i = at + 1
    if i >= len(text):
        return None
    if text[i] == "\\":
        i += 2
        if i < len(text) and text[i] == "u":
            while i < len(text) and text[i] != "}":
                i += 1
            i += 1
    else:
        i += 1
    if i < len(text) and text[i] == "'":
        return i + 1
    return None


def find_calls(pattern, text):
    """Matches of `pattern` that start in code, not inside a comment or a literal.

    Searching the raw text is what made two guards cry wolf. A comment that said
    `// was: Error::BadRequest("快捷键不能为空")` was reported as a Chinese refusal,
    and a comment mentioning `transition(a, b).unwrap_or(a)` was reported as a
    swallowed transition. A guard that fires on prose about the bug gets deleted by
    the next person, so the scan walks the text and only tries the pattern where a
    token could be.
    """
    i = 0
    end = len(text)
    while i < end:
        char = text[i]
        if char == "'":
            past = char_end(text, i)
            if past is not None:
                i = past
                continue
        if char == '"' or (char == "r" and text[i + 1 : i + 2] in ('"', "#")):
            i = string_end(text, i)
            continue
        if text.startswith("//", i) or text.startswith("/*", i):
            i = comment_end(text, i)
            continue
        match = pattern.match(text, i)
        if match:
            yield match
            i = match.end()
            continue
        i += 1


if __name__ == "__main__":
    sys.exit("rust_scan: import this module, do not run it")
