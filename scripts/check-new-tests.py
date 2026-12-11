#!/usr/bin/env python3
"""A new public function must be named in the test matrix.

The matrix in `docs/04-test-design.md` is what tells a reader which case proves
which promise. It went stale on b6dd818: the billing waiver changed and no row
appeared, so every gate stayed green while the matrix described the old code.

Scoped by a ratchet. `docs/.surface-baseline` records the commit the surface was
last reconciled at; only functions added after it are demanded. Without a
baseline the whole tree would be "new", which is true for the initial import and
useless as a rule.

    check-new-tests.py            compare HEAD against the baseline
    check-new-tests.py --rebase   record HEAD as the new baseline
"""
import os
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Overridable so the guard can hand it a baseline that is not an ancestor of HEAD
# without touching a tracked file. A check whose fixture rewrites the tree under
# test is a check that fails when something else runs first.
BASELINE = pathlib.Path(os.environ.get("SURFACE_BASELINE") or (ROOT / "docs" / ".surface-baseline"))
MATRIX = ROOT / "docs" / "04-test-design.md"


def git(*args):
    """stdout, or None when the command failed.

    Returning "" on failure made a shallow clone look like an empty diff, and the
    rule passed while checking nothing. A rule that cannot run is red.
    """
    out = subprocess.run(
        ["git", *args], cwd=ROOT, capture_output=True, text=True, encoding="utf-8"
    )
    return out.stdout if out.returncode == 0 else None


def head():
    return (git("rev-parse", "HEAD") or "").strip()


def new_public_fns(base):
    # Test helpers are not public surface. A reader of the matrix is told which
    # case proves which promise; a `pub fn` on a fake exists to serve the tests,
    # and demanding a row for one asks the wrong person the wrong question. The
    # first version of this rule counted them, and blocked a PR whose only
    # "new public function" was a getter on a test double.
    diff = git(
        "diff",
        base,
        "-U0",
        "--",
        "crates",
        "apps",
        ":(exclude)*/tests/*",
    )
    if diff is None:
        raise SystemExit(
            f"cannot compare against {base[:7]}: this clone has no merge base "
            "(shallow?). Fetch full history, then re-run."
        )
    added = {m.group(1) for m in re.finditer(r"^\+\s*pub fn (\w+)", diff, re.M)}
    removed = {m.group(1) for m in re.finditer(r"^-\s*pub fn (\w+)", diff, re.M)}
    return sorted(added - removed | set(trait_methods(diff)))


HEADER = re.compile(
    r"^\s*(?:(?:pub|unsafe|default|const|async|extern)\s+)*(trait|impl|mod|fn)\b"
)

SELF_TEST = """impl Thing {
    fn method(&self) {}
    pub fn contract(&self) {}
}

trait Contract {
    fn promised(&self) {}
}

mod tests {
    fn a_test_helper() {}
}

pub fn free() {}
"""


def no_noise(line):
    """The line with comments and string bodies removed.

    A `{` inside a format string or a comment is not a block opening, and counting
    it shifts every depth after it.
    """
    line = re.sub(r'"(?:[^"\\]|\\.)*"', '""', line)
    return line.split("//", 1)[0]


def walk(source):
    """Line number to the innermost block header kind that encloses it."""
    stack, pending, found = [], None, {}
    for number, raw in enumerate(source, start=1):
        line = no_noise(raw)
        found[number] = stack[-1] if stack else None
        header = HEADER.match(line)
        if header:
            pending = header.group(1)
        for _ in range(line.count("{")):
            stack.append(pending or "other")
            pending = None
        for _ in range(line.count("}")):
            if stack:
                stack.pop()
        if line.rstrip().endswith(";"):
            pending = None
    return found


def enclosing_block(path, line):
    """The kind of the innermost block around `line`: trait, impl, mod, fn, or None.

    Walking upwards for the nearest `trait` or `impl` counted a function inside
    `mod config_issue_tests` as a method of whichever `impl` appeared earlier in the
    file. Only a brace-scoped answer can tell a trait method from a free function
    that happens to sit below one.
    """
    source = (ROOT / path).read_text(encoding="utf-8").splitlines()
    return walk(source).get(line)


def self_test():
    """A mod-scoped function is not a method, however many impls sit above it."""
    lines = SELF_TEST.splitlines()
    kinds = {
        lines[number - 1].strip(): kind
        for number, kind in walk(lines).items()
        if "fn " in lines[number - 1]
    }
    problem = []
    if kinds.get("fn method(&self) {}") != "impl":
        problem.append(f"a method should read impl, got {kinds.get('fn method(&self) {}')}")
    if kinds.get("fn a_test_helper() {}") != "mod":
        problem.append(f"a fn in a mod should read mod, got {kinds.get('fn a_test_helper() {}')}")
    if not is_surface(TRAIT, False):
        problem.append("a trait signature is surface whether or not it is pub")
    if is_surface(IMPL, False):
        problem.append("a private helper in an inherent impl is not surface")
    if not is_surface(IMPL, True):
        problem.append("a pub method in an inherent impl is surface")
    if kinds.get("fn promised(&self) {}") != "trait":
        problem.append(
            f"a trait signature should read trait, got {kinds.get('fn promised(&self) {}')}"
        )
    if kinds.get("pub fn free() {}") is not None:
        problem.append(f"a free fn should read None, got {kinds.get('pub fn free() {}')}")
    # A double inside `#[cfg(test)] mod` is not contract surface. Checked through a
    # real file because that is how the walker sees it.
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        probe = pathlib.Path(tmp) / "probe.rs"
        probe.write_text(
            "fn free() {}\n\n#[cfg(test)]\nmod tests {\n    struct Fake;\n"
            "    impl Fake {\n        fn helper(&self) {}\n    }\n}\n",
            encoding="utf-8",
        )
        if not in_cfg_test(str(probe), 7):
            problem.append("a fn inside a #[cfg(test)] mod should be recognised as test code")
        if in_cfg_test(str(probe), 1):
            problem.append("a free fn outside the mod should not be test code")
    if problem:
        print("VIOLATION: the block walk cannot tell a method from a free function")
        for line in problem:
            print(f"  {line}")
        return 1
    print("block walk: a method reads impl, a fn in a mod reads mod, a free fn reads None")
    return 0


def in_cfg_test(path, line):
    """True when `line` sits inside a `#[cfg(test)] mod`.

    The exclusion above only covers paths under `*/tests/*`. A double declared in a
    `#[cfg(test)] mod` inside a normal source file was still counted as contract
    surface, so a fake's `get` demanded a matrix row and the matrix would have had to
    promise something that only the tests use. This is the same question the docstring
    already asks, applied to the other place test code lives.
    """
    source = (ROOT / path).read_text(encoding="utf-8").splitlines()
    pending_test = False
    stack = []
    for number, raw in enumerate(source, start=1):
        text = raw.split("//", 1)[0]
        if text.strip().startswith("#[cfg(test)]"):
            pending_test = True
        if number == line:
            return any(stack)
        header = re.search(r"\b(mod|fn)\b[^{]*\{", text)
        for _ in range(text.count("{")):
            stack.append(pending_test if header else (stack[-1] if stack else False))
            if header:
                pending_test = False
            header = None
        for _ in range(text.count("}")):
            if stack:
                stack.pop()
    return False


TRAIT = "trait"
IMPL = "impl"


def is_surface(block, is_pub):
    """Whether a signature added inside `block` is contract surface.

    In a trait, any signature is: an implementor can be written against it. In an
    inherent impl only `pub` is, because nobody outside can call a private helper and
    no case can prove one.
    """
    if block == TRAIT:
        return True
    return block == IMPL and is_pub


def trait_methods(diff):
    """Functions added inside a trait or an impl block.

    A new method on `Clock` is new contract surface exactly like a new `pub fn`: an
    implementor can be written against it and no case in the matrix proves it. Only
    `pub fn` was matched, so `fn zzq_trait_probe` inside `pub trait Clock` was
    invisible to this rule.
    """
    found, path, new_line = set(), None, 0
    for line in diff.splitlines():
        if line.startswith("+++ b/"):
            path, new_line = line[6:].strip(), 0
            continue
        header = re.match(r"@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@", line)
        if header:
            new_line = int(header.group(1))
            continue
        if path is None:
            continue
        if line.startswith("+"):
            name = re.match(r"\+\s*(?P<vis>pub\s+)?(?:async\s+)?fn (\w+)", line)
            if name and not in_cfg_test(path, new_line) and is_surface(
                enclosing_block(path, new_line), bool(name.group("vis"))
            ):
                found.add(name.group(2))
            new_line += 1
        elif not line.startswith("-"):
            new_line += 1
    return found


def main(argv):
    if "--self-test" in argv:
        return self_test()
    if "--rebase" in argv:
        BASELINE.write_text(head() + "\n", encoding="utf-8")
        print(f"surface baseline recorded at {head()[:7]}")
        return 0

    if not BASELINE.exists():
        BASELINE.write_text(head() + "\n", encoding="utf-8")
        print(f"surface baseline created at {head()[:7]}; nothing to compare yet")
        return 0

    base = BASELINE.read_text(encoding="utf-8").strip()
    if git("rev-parse", "--verify", "--quiet", base) is None:
        print(f"surface baseline {base[:7]} is not in this clone; run --rebase")
        return 1
    # The baseline is a commit id, and a commit id can stop being an ancestor of
    # HEAD without anything in the code changing: a squash merge rewrites the branch
    # it came from, and a shallow clone cannot answer the question at all. Failing
    # on that turned a main build red while every file was fine — the same shape as
    # a non-forced fetch of `main`, where a bookkeeping ref decides whether a job is
    # green. Compare against the merge base when there is one, because that is the
    # narrowest honest diff, and against the baseline tree otherwise.
    compare = (git("merge-base", base, "HEAD") or base).strip()
    if base != head() and compare != base:
        print(
            f"note: baseline {base[:7]} is not an ancestor of HEAD, so the diff starts at "
            f"the merge base {compare[:7]}. Run --rebase to record a fresh baseline."
        )

    matrix = MATRIX.read_text(encoding="utf-8")
    # Backticked spans, matched whole. A substring test let `pub fn the` pass because
    # the matrix contains the word "the" somewhere, and a row naming a test that does
    # not exist satisfied nothing at all.
    named = [span.strip() for span in re.findall(r"`([^`]+)`", matrix)]
    # Only spans whose left side is a file path point at a callable source of truth.
    # `MicrophoneAccess::as_str` names a type, and demanding a file called
    # MicrophoneAccess reported two rows as broken that were fine.
    tests = {
        path.split("::")[-1]: path.split("::")[0]
        for path in named
        if "::" in path and (".rs" in path.split("::")[0] or "/" in path.split("::")[0])
    }

    # A cited test file that calls the function counts as a case for it. The strict form
    # demanded a test *named* after the function, which pushes people toward renaming
    # tests to please a checker instead of describing what they prove.
    called = [
        (ROOT / path).read_text(encoding="utf-8")
        for path in set(tests.values())
        if (ROOT / path).exists()
    ]

    missing, ghosts = [], []
    for name in new_public_fns(compare):
        if name not in tests:
            # `(?<!fn )` so the definition does not count as its own caller: inserting
            # `pub fn thething()` into a cited file satisfied the first version of this.
            call = re.compile(rf"(?<!fn )\b{re.escape(name)}\(")
            if any(call.search(text) for text in called):
                continue
            missing.append(name)
            continue
        source = ROOT / tests[name]
        if not source.exists():
            ghosts.append(f"{name} -> {tests[name]} does not exist")
        elif not re.search(rf"\bfn {re.escape(name)}\b", source.read_text(encoding="utf-8")):
            ghosts.append(f"{name} -> {tests[name]} has no `fn {name}`")

    if missing or ghosts:
        for name in missing:
            print(f"VIOLATION: new public function `{name}` has no test-matrix row")
        for line in ghosts:
            print(f"VIOLATION: matrix row names a case that is not there: {line}")
        print("Add the case to docs/04-test-design.md, or drop the function.")
        return 1
    print("new public surface is reflected in the test matrix")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
