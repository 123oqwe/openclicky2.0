"""A real-time audio callback must not unwrap a lock.

The capture callbacks in `platform/src/audio.rs` run on the audio thread. A `Mutex`
that was poisoned by an earlier panic makes `.lock().unwrap()` panic there, and a
panic on that thread takes the stream down with it: no more audio, and the turn that
was recording sees an empty clip. `#359` changed them to `lock_or_recover`, which
reads the data a poisoned lock still holds.

This makes that a rule instead of a habit: inside the arguments of a cpal stream
builder — which is where the callback lives — `.lock().unwrap()` and
`.lock().expect(` are refused. The call is found by name and its arguments are
balanced with the shared scanner, so a callback written across twenty lines is
still the thing that gets checked.

    check-callbacks.py             exit 1 on a violation
"""
import re
import sys
from pathlib import Path

import rust_scan

ROOT = Path(__file__).resolve().parent.parent
CALL = re.compile(r"\bbuild_(?:input|output)_stream\s*\(")
# `lock()` on a `Mutex`, `read()` and `write()` on an `RwLock`: a poisoned one panics
# the same way, so all three count.
UNWRAP = re.compile(
    r"\.\s*(?:lock|read|write)\s*\(\s*\)\s*\.\s*(?:unwrap|expect)\s*\("
)
# A callback written as `let on_data = |..| {..};` and passed by name is not inside the
# builder's argument list, so the name is looked up and its initialiser scanned too.
BINDING = re.compile(r"\blet\s+(?:mut\s+)?([a-z_][a-z0-9_]*)\s*=")
IDENT = re.compile(r"\b([a-z_][a-z0-9_]*)\b")


def sources():
    for base in ("crates", "apps"):
        root = ROOT / base
        if not root.is_dir():
            continue
        for path in sorted(root.rglob("*.rs")):
            if "target" in path.parts:
                continue
            yield path


def main() -> int:
    problems = []
    checked = 0
    for path in sources():
        text = path.read_text(encoding="utf-8")
        for match in rust_scan.find_calls(CALL, text):
            end = rust_scan.balanced_end(text, match.end() - 1)
            checked += 1
            # The argument list, then the initialiser of every name passed in it.
            spans = [(match.end(), end)]
            arguments = text[match.end() : end]
            for name in set(IDENT.findall(arguments)):
                for binding in BINDING.finditer(text):
                    if binding.group(1) != name or binding.start() > match.start():
                        continue
                    start = binding.end()
                    stop = text.find(";", start)
                    if stop <= start:
                        continue
                    # Only a closure: `let handle = ch.lock().unwrap()` is not a callback,
                    # and scanning it reported the test that poisons a lock on purpose.
                    if not text[start:stop].lstrip().startswith(("|", "move |")):
                        continue
                    spans.append((start, stop))
            for start, stop in spans:
                body = text[start:stop]
                for hit in rust_scan.find_calls(UNWRAP, body):
                    offset = start + hit.start()
                    line = text[:offset].count("\n") + 1
                    problems.append(
                        f"{path.relative_to(ROOT)}:{line}: a lock is unwrapped inside an "
                        f"audio callback; use lock_or_recover"
                    )
    for problem in problems:
        print(problem)
    if problems:
        print(
            f"\n{len(problems)} of {checked} stream builder(s): an unwrapped lock on the "
            "audio thread panics the callback (scripts/check-callbacks.py)"
        )
        return 1
    print(f"callbacks: {checked} stream builder(s), no unwrapped lock inside one")
    return 0


if __name__ == "__main__":
    sys.exit(main())
