#!/usr/bin/env python3
"""The installed app shows its main window, not only the overlay (#417).

The release smoke steps used to ask whether any visible window existed: a
non-empty Windows `MainWindowTitle`, or a Linux count above zero. Both pass on a
process that shows only the transparent overlay, and the Windows check passed on
whichever window the OS reported first. The title to look for comes from
`apps/desktop/tauri.conf.json` (the window labelled `main`), so the check and the
app cannot disagree about what the main window is called.

    check-main-window.py --config apps/desktop/tauri.conf.json --pid 123 --windows windows.txt
    check-main-window.py --self-test

`--windows` holds one `<pid>\\t<title>` line per visible top-level window, as the
workflow's OS specific enumeration produced it.
"""
import json
import pathlib
import sys


def main_title(config_path):
    config = json.loads(pathlib.Path(config_path).read_text(encoding="utf-8"))
    for window in config["app"]["windows"]:
        if window.get("label") == "main":
            return window["title"]
    raise SystemExit("tauri.conf.json has no window labelled main")


def decide(lines, pid, title):
    """True when one visible window of this pid carries the main window title."""
    seen = []
    for raw in lines:
        parts = raw.rstrip("\r\n").split("\t")
        if len(parts) != 2:
            continue
        window_pid, window_title = parts
        seen.append((window_pid, window_title))
        if window_pid == str(pid) and window_title == title:
            return True, seen
    return False, seen


SELF_TEST = [
    ("no window", [], False),
    ("overlay only", [("4242", "overlay")], False),
    ("main and overlay", [("4242", "overlay"), ("4242", "OpenClicky")], True),
    ("another process has it", [("4242", "overlay"), ("999", "OpenClicky")], False),
]


def self_test():
    failed = 0
    for name, windows, want in SELF_TEST:
        lines = [f"{pid}\t{title}" for pid, title in windows]
        got, _ = decide(lines, 4242, "OpenClicky")
        if got != want:
            print(f"self-test: {name}: got {got}, wanted {want}")
            failed += 1
    if failed:
        return 1
    print(f"self-test: {len(SELF_TEST)} inputs, none is a window the app did not show")
    return 0


def main(argv):
    if "--self-test" in argv:
        return self_test()
    args = {}
    i = 0
    while i < len(argv):
        if argv[i].startswith("--") and i + 1 < len(argv):
            args[argv[i][2:]] = argv[i + 1]
            i += 2
        else:
            i += 1
    for key in ("config", "pid", "windows"):
        if key not in args:
            print(f"usage: check-main-window.py --config FILE --pid N --windows FILE")
            return 2
    title = main_title(args["config"])
    lines = pathlib.Path(args["windows"]).read_text(encoding="utf-8").splitlines()
    ok, seen = decide(lines, args["pid"], title)
    print(f"windows of pid {args['pid']}: {seen}")
    if not ok:
        print(f"VIOLATION: no visible window of pid {args['pid']} is the main window ({title!r})")
        return 1
    print(f"ok: the main window ({title!r}) is visible")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
