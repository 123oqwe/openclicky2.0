# Contributing

The rules that are easy to get wrong, in the order they bite.

## Before anything else

```bash
git clone https://github.com/123oqwe/openclicky2.0.git && cd openclicky2.0
bash scripts/linux-deps.sh build      # Linux only; macOS needs xcode-select --install
cargo build --release
cargo test --workspace
```

If `cargo test --workspace` is not green before you change anything, stop and say so in the
issue. A failure you did not cause is the cheapest thing to report and the most expensive
thing to debug later.

## The four commands

Every pull request is judged by these, and by them running on macOS, Linux and Windows:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUN_INVARIANT_MUTATIONS=1 bash scripts/check-invariants.sh
```

The fourth is the one worth reading, and it needs a **clean tree**: `prove-can-fail.sh`
refuses with exit 2 when anything is staged or unstaged, because it edits files to break them
and cannot tell its own edits from yours. Commit first, then run it. `scripts/check-invariants.sh` runs the structural checks
and then, for every case in `scripts/prove-can-fail.d/`, it breaks the fix that case exists
for and requires the check to go red. A guard that stays green when its fix is removed is not
a guard, and the harness says so with one of three sentences:

```
the mutation broke the build instead of the test; that proves nothing
the break command itself failed
still green after the break, so the check does not test this
```

All three mean the same thing: go and change the case, not the threshold.

## Adding a case

A file in `scripts/prove-can-fail.d/`, one physical line, three fields separated by `|`:

```
name|break command|check command
```

- `break` must produce code that **compiles** and changes behaviour. Renaming a function into
  a syntax error proves the build works, not the guard.
- `break` must target the code under test, not the test's own inputs. A case that edits a
  string the test asserts on has broken nothing.
- Use single-word arguments where you can. The format splits on `|`, and the corpus mostly
  quotes its arguments because most Rust targets contain spaces.
- If the case only makes sense on one platform, put `platform: linux` (or `darwin`,
  `windows`, `any`) on the line above.

The case count is taken from `origin/main`, so adding one needs no edit anywhere else.
Deleting one is caught, because the count falls below main's.

## Adding a public function

`scripts/check-new-tests.py` compares against `docs/.surface-baseline` and demands a row in
`docs/04-test-design.md` for two things:

- every new `pub fn`, and
- every new method inside an `impl` or `trait`, whether or not it is `pub` — as far as the
  matcher recognises the declaration. It reads a leading list of modifiers, so `async fn`
  and `const fn` are seen; `unsafe fn` and `pub(crate) fn` are not, and a method declared
  that way slips past the check.

A row maps the function to a test file. The check then asks two different things depending on
the shape of that path:

```
path::test_name    the file exists and contains `fn test_name`
                    — it does not verify that the test calls the function
a file that calls  any file already cited by the matrix calls the function
                    — this is the escape hatch, and it is why a row is not always needed
```

This is enforced, not advisory. A public symbol without coverage reddens three unrelated
guards, because they use a public symbol as their break.

## Generated files

Two files are rendered from the documents and committed:

```
docs/reviews/audit-output.md            python3 scripts/doc-audit.py
docs/reviews/standards/coverage.md      python3 scripts/criteria-coverage.py
```

`python3 scripts/doc-audit.py --check-generated` answers whether they are current without
writing anything. Run it after editing any document; a stale record is a different failure
from an uncommitted one, and both are checked.

## Tests, when to write one

If a change is a fix, the test comes first and has to fail without the fix. Say in the pull
request how you watched it fail; "it passes now" is not the same statement.

If a change is a claim about a platform you cannot run, split the decision into a pure
function of its inputs and assert that. Three that exist for this reason:

```
store_arms(keychain, file)      which arms a secret store asks, in what order; the file is
                                the whole answer on a Linux with no keychain
unix_backend(spd_say, espeak)   which program speaks, and None when neither is installed
session::classify(...)          Wayland or X11, from the variables a session exports
```

`abi_for(arch)` in `apps/cli/src/desktop_libs.rs` is the fourth, and it is the one that covers
arm64: it maps an architecture name (`x86_64`, `x86`, `aarch64`) to the tag `ldconfig`
prints, because a lowercase `aarch64`
never matches the capital `AArch64` that appears in the cache.

## Commit messages

Conventional commits, one concern per commit, and the body says what was wrong before rather
than restating the diff. `fix(platform): the key store is a chain, so a key survives a
restart` names the change; the body explains that a Linux key used to die with the process.

## What will get a pull request sent back

- A test that passes without the fix.
- A guard whose break makes the build fail.
- A comment that narrates the code instead of explaining a decision the code cannot show.
- A document claiming a behaviour the code does not have. `scripts/doc-audit.py` and the
  test matrix exist to make that mechanical rather than a matter of trust.
