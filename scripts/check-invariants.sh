#!/usr/bin/env bash
# Structural invariants that must hold regardless of who wrote the code.
# Runs on every PR and locally before "done". Exit non-zero on any violation.
set -uo pipefail

fail=0
note() { printf '%s\n' "$*"; }
bad()  { printf 'VIOLATION: %s\n' "$*"; fail=1; }

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

has_code=0
[ -f Cargo.toml ] && has_code=1

# ---------------------------------------------------------------- history
# A squash merge copies the whole commit body into main. A "Closes #63" trailer
# therefore closes the issue without anyone deciding to, which happened on
# 498e39a: the pull request said Refs and the commit body closed it anyway.
# Closing intent belongs in the pull request, where it can be reviewed.
note "== history: no auto-close keyword in a commit body =="

scan_body() {
  # Sets `hits` to one line per commit whose message would auto-close an issue.
  local c line
  hits=""
  for c in "$@"; do
    line=$(git log -1 --format=%B "$c" | grep -inE '^[[:space:]]*(closes|fixes|resolves)[[:space:]]+#' || true)
    [ -z "$line" ] || hits="$hits
  $(printf '%s' "$c" | cut -c1-7) ($(git log -1 --format=%s "$c")) :: $line"
  done
}

note "   diag: shallow=$(git rev-parse --is-shallow-repository 2>/dev/null) pr_commits=${PR_COMMITS:-none} head=$(git rev-parse --short HEAD)"
if [ -n "${PR_COMMITS:-}" ] && [ "${PR_COMMITS:-0}" -gt 0 ] 2>/dev/null; then
  # A shallow checkout grafts the base parentless, so `base..HEAD` cannot exclude the
  # history this branch inherited: main's own #77/#78/#80 came back as violations of a
  # branch that never touched them. The pull request's own commit count is exact at any
  # clone depth, so that is what the rule uses when the event provides it.
  scan_body $(git log -n "$PR_COMMITS" --no-merges --format=%H "${HEAD_REV:-HEAD}" 2>/dev/null)
  [ -z "$hits" ] || bad "a commit body carries an auto-close keyword a squash merge will act on:$hits"
else
  main_ref=$(git rev-parse --verify --quiet origin/main || true)
  if [ -z "$main_ref" ]; then
    note "   skipped: this clone has no origin/main to compare against"
  else
    if [ "$(git rev-list --parents -n1 HEAD | wc -w | tr -d ' ')" = "3" ]; then
      base=$(git merge-base HEAD^1 HEAD^2 2>/dev/null || git rev-parse HEAD^1)
    else
      base=$(git merge-base "$main_ref" HEAD 2>/dev/null || printf '%s' "$main_ref")
    fi
    note "   diag: base=$(printf '%s' "$base" | cut -c1-7) commits=$(git rev-list --no-merges --count "$base"..HEAD 2>/dev/null)"
    scan_body $(git rev-list --no-merges "$base"..HEAD 2>/dev/null)
    [ -z "$hits" ] || bad "a commit body carries an auto-close keyword a squash merge will act on:$hits"
  fi
fi

# ---------------------------------------------------------------- docs
# Every file path referenced by an ADR or by the baseline must exist, so that
# "see 06-acceptance.md" never points at nothing.
note "== cases: every break anchor still exists =="
# A refactor that renames what a case anchors on turns that case into a no-op, and the
# only signal used to be a red CI job twenty-six minutes later. This asks the same
# question without cargo.
python3 scripts/check-case-anchors.py \
  || bad "a case anchors on text that is no longer in the file it breaks (scripts/check-case-anchors.py)"

note "== docs: referenced deliverables exist =="
for f in docs/00-baseline.md docs/01-tech-prd.md docs/02-sdd.md docs/03-agent-playbook.md docs/04-test-design.md; do
  [ -f "$f" ] || bad "missing required document $f"
done
for p in docs/05-deployment.md docs/06-acceptance.md; do
  [ -f "$p" ] || bad "missing referenced deliverable $p"
done

note "== docs: numbering and coverage =="
# --check, not the plain run. The plain run rewrites the record, so a stale one
# would pass here and be corrected by whoever inspected it next: evidence that
# repairs itself on inspection is not evidence.
# One owner for both audits. check-doc-debt.py runs doc-audit.py and
# criteria-coverage.py itself and merges their findings, so running either of them
# again here would report the recorded debt a second time with nothing to compare it to.
python3 scripts/check-encoding.py \
  || bad "a script opens a file without naming its encoding; Windows reads cp1252 (scripts/check-encoding.py)"
python3 scripts/check-new-tests.py \
  || bad "a new public function has no test-matrix row, or a row names a case that is not there (scripts/check-new-tests.py)"
python3 scripts/check-test-counts.py \
  || bad "the test count in docs/06-acceptance.md section 6 is not what the tree has (scripts/check-test-counts.py)"
python3 scripts/check-tc-ids.py \
  || bad "a test case named in docs has no row in the matrix (scripts/check-tc-ids.py)"
python3 scripts/check-ui-strings.py >/dev/null \
  || bad "a visible string in the shell has no i18n key, so it stays Chinese in English (scripts/check-ui-strings.py)"
python3 scripts/check-unwired-claims.py >/dev/null \
  || bad "the matrix calls a capability implemented while its file says nothing reaches it (scripts/check-unwired-claims.py)"
python3 scripts/check-error-reasons.py \
  || bad "a refusal reason is Chinese at the call site, so the English UI shows Chinese (scripts/check-error-reasons.py)"
# #402: the watcher compared a state with `done` and `cancelled`; neither is a name the
# database writes, so a finished run never cleared the streak. The closed set is read
# from TaskState::as_str, and every state literal has to be one of them.
python3 scripts/check-state-strings.py \
  || bad "a state is compared with a name the database never writes (scripts/check-state-strings.py)"
# The generator existed and the check existed; nothing ran it on a clean tree, so the
# capability table could go stale without a red job. Eight commands moved file this
# month. One line here, seconds to run.
python3 scripts/command-surface.py --check >/dev/null \
  || bad "apps/desktop/COMMANDS.md is out of date; run scripts/command-surface.py"
# #32/#30: the files being split grew back after their first cuts. A ceiling per file
# in scripts/file-budgets, lowered by hand, raised on purpose.
python3 scripts/check-file-budgets.py \
  || bad "a file is over its line or pub fn ceiling (scripts/check-file-budgets.py)"
python3 scripts/check-doc-debt.py \
  || bad "documentation debt changed: new debt appeared, a recorded entry went stale, or the record grew (scripts/check-doc-debt.py)"
python3 scripts/ref-check.py >/dev/null || bad "broken cross-reference (section, ADR id or path)"
# Freshness, not dirtiness. `git diff --quiet` only caught a record somebody had just
# regenerated and not committed; a record that fell behind because a document was fixed
# without a regenerate was clean, and it passed. Both modes below render in memory and
# write nothing, so the gate cannot dirty the tree it is judging.
if ! python3 scripts/doc-audit.py --check-generated; then
  bad "docs/reviews/audit-output.md is not what the docs render to; run python3 scripts/doc-audit.py and commit it (scripts/doc-audit.py)"
fi
if ! python3 scripts/criteria-coverage.py --check-generated; then
  bad "docs/reviews/standards/coverage.md is not what the docs render to; run python3 scripts/criteria-coverage.py and commit it (scripts/criteria-coverage.py)"
fi
# Freshness compares the render against the working tree, so a record that was
# regenerated and left unstaged matches and passes. These two questions are
# different and neither answers the other: a stale record is not dirty, and an
# uncommitted one is not stale.
if ! git diff --quiet -- docs/reviews/audit-output.md docs/reviews/standards/coverage.md; then
  bad "a generated docs record has uncommitted changes; regenerate and commit it"
fi

note "== tds: matrix must match the real tests =="
if ! python3 scripts/tds-evidence.py >/dev/null; then
  bad "tds-evidence failed (a cited test does not exist)"
fi
if ! git diff --quiet -- docs/04-test-design.md; then
  bad "docs/04-test-design.md matrix is stale; run scripts/tds-evidence.py and commit"
fi

# ---------------------------------------------------------------- secrets
note "== secrets: no key-shaped literals in the repo =="
# A real key is >= 20 chars of printable non-space after a known prefix.
if command -v rg >/dev/null 2>&1; then
  hits=$(rg -n --hidden -g '!*.json' -g '!docs/**' -g '!.git/**' -g '!target/**' -g '!node_modules/**' \
        '(sk-[A-Za-z0-9]{20,}|xox[bap]-[A-Za-z0-9-]{10,}|ghp_[A-Za-z0-9]{20,})' . || true)
else
  hits=$(grep -rnE '(sk-[A-Za-z0-9]{20,}|xox[bap]-[A-Za-z0-9-]{10,}|ghp_[A-Za-z0-9]{20,})' \
        --exclude-dir=.git --exclude-dir=docs --exclude-dir=target --exclude-dir=node_modules \
        --exclude='*.json' . || true)
fi
[ -z "$hits" ] || bad "possible credential literal: $hits"

# ---------------------------------------------------------------- code
if [ "$has_code" -eq 1 ]; then
  note "== core: no GUI / HTTP / process dependencies =="
  core_manifest="crates/core/Cargo.toml"
  if [ -f "$core_manifest" ]; then
    for banned in tauri reqwest ureq tokio hyper; do
      if grep -qE "^${banned}[[:space:]]*=" "$core_manifest"; then
        bad "crates/core depends on $banned (must stay pure)"
      fi
    done
  fi

  note "== core: no direct std::process usage (comments ignored) =="
  proc_hits=$(grep -rn --include='*.rs' 'std::process' crates/core/src 2>/dev/null \
              | grep -vE ':[0-9]+: *//' || true)
  [ -z "$proc_hits" ] || bad "crates/core uses std::process: $proc_hits"

  note "== state: a transition is never turned into a silent fallback =="
  python3 scripts/check-transitions.py \
    || bad "a rejected transition is swallowed into the old state instead of reported (scripts/check-transitions.py)"
  python3 scripts/check-callbacks.py \
    || bad "a lock is unwrapped inside an audio callback, so a poisoned lock panics the audio thread (scripts/check-callbacks.py)"
  python3 scripts/check-lock-unwrap.py \
    || bad "non-test code unwraps a lock, so a poisoned lock cascades into a panic (scripts/check-lock-unwrap.py)"
python3 scripts/check-transitions.py --self-test >/dev/null \
    || bad "the transition guard fires on prose, not on code (scripts/check-transitions.py --self-test)"

  note "== core: every module is wired, or declares UNWIRED =="
  python3 scripts/check-wiring.py --quiet \
    || bad "an unwired core module has no UNWIRED marker (scripts/check-wiring.py)"

  note "== capture: every call site passes a guard; only voice or an explicit user action =="
  # Ignore comments; a real call looks like `x.capture_all(&guard)`.
  calls=$(grep -rn --include='*.rs' 'capture_all(' crates/core/src crates/platform/src apps 2>/dev/null \
          | grep -vE ':[0-9]+: *//' | grep -v 'fn capture_all' || true)
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    case "$line" in
      *'crates/core/src/voice.rs'*) ;;                                   # the orchestrator
      # A task looks once, at the step the person handed over, and says so in the
      # audit trail with its own reason (#73). One call site, guarded, not per step.
      *'crates/core/src/agent/runner.rs'*) ;;
      *'crates/core/src/tools/screen.rs'*) ;;                          # the task tool's single guarded read (#73)
      *'apps/cli/src/main.rs'*|*'apps/desktop/src/main.rs'*) ;;          # selftest: user-initiated Calibration
      *'apps/desktop/src/lifecycle.rs'*) ;;                             # the same selftest, moved in #33
      *) echo "VIOLATION: capture outside the allowed call sites: $line"; fail=1 ;;
    esac
  done <<< "$calls"
  if echo "$calls" | grep -v 'capture_all(&' >/dev/null 2>&1; then
    bad "capture_all called without a &guard argument"
  fi

  note "== desktop: window interactions and overlay coordinates =="
  # Rust checks cannot catch a window refresh discarding a provider draft or task controls.
  # The overlay must also account for the menu bar and secondary display origins (#140).
  if command -v node >/dev/null 2>&1; then
    if ! ui_out=$(node --test apps/desktop/ui/app.test.js apps/desktop/ui/overlay-coords.test.js 2>&1); then
      echo "$ui_out"
      bad "desktop window or overlay tests failed"
    fi
  else
    note "   skipped: no node on this machine"
  fi

  note "== linux deps come from one script =="
  # Installing the built artifact itself is fine; declaring a second package
  # list is what drifted. A path argument marks the former.
  inline_deps=$(grep -n 'apt-get install' .github/workflows/*.yml 2>/dev/null \
                | grep -vE '\./|/dist/' || true)
  [ -z "$inline_deps" ] || bad "a workflow installs packages inline; call scripts/linux-deps.sh ($inline_deps)"

  note "== the system key store is actually compiled in =="
  bash scripts/check-keystore-backend.sh \
    || bad "the keyring backend is not enabled, so a saved key dies with the process"

  note "== platform code sits behind a platform gate =="
  # Twice now a change compiled on macOS and Linux and failed on Windows: a set of
  # types in a struct literal, then std::os::unix in a test body. `clippy --all-targets`
  # on macOS cannot see either, because the code never compiles there.
  python3 scripts/check-platform-gates.py >/dev/null \
    || bad "a platform-only path has no cfg gate (scripts/check-platform-gates.py)"

  note "== the block walk can tell a method from a free function =="
  python3 scripts/check-new-tests.py --self-test \
    || bad "the surface check counts functions in a mod as trait methods"

  note "== new public surface has a line in the test matrix =="
  python3 scripts/check-new-tests.py \
    || bad "a new public function has no case in docs/04-test-design.md"

  note "== a module nobody calls says so =="
  python3 scripts/check-wiring.py \
    || bad "a core module has no production caller and no UNWIRED note (#51)"

  note "== a break cannot eat uncommitted work =="
  bash scripts/check-break-and-restore.sh \
    || bad "the break wrapper touches uncommitted work, so it can throw away an edit"

  note "== invariant cases can fail =="
  if [ "${RUN_INVARIANT_MUTATIONS:-0}" = "1" ]; then
    mutation_out=$(bash scripts/prove-can-fail.sh --all 2>&1) || {
      echo "$mutation_out"
      bad "an invariant case cannot fail, so it proves nothing"
    }
    self_out=$(bash scripts/prove-can-fail.sh --self-check 2>&1) || {
      echo "$self_out"
      bad "the harness accepts a break that does nothing, so it proves nothing"
    }
    echo "$mutation_out"
    # A switch that is on but proves nothing is the failure this whole rule
    # exists to prevent: an empty harness would otherwise report success.
    # Any count, not [5-9][0-9]*: the harness grew past ten cases and the old pattern
    # would have called "10 guards" a failure. How many must exist is the floor file's
    # business, and the harness reads that.
    if ! echo "$mutation_out" | grep -qE '^prove-can-fail: [0-9]+ guards, every one went red'; then
      bad "the mutation harness reported no cases, so it checked nothing"
    fi
  else
    note "   skipped here (needs cargo); the linux rust job runs it with RUN_INVARIANT_MUTATIONS=1"
  fi

  # The scope gate used to sit here (`scripts/check-scope.py` + `docs/.scope-allow`)
  # and was deleted. The file it read held three top-level directories, which permits
  # every file in the repository, while `check-scope.py`'s own docstring required full
  # paths; and because the list was committed, every branch had to rewrite the same
  # file, so two people working at once could not both pass. A rule that either
  # permits everything or blocks everyone is not a rule. `git diff --stat` answers the
  # same question for the person reviewing the branch.
  note "== permissions: probe before tool execution =="
  if ! grep -rn --include='*.rs' 'permission_probe\|PermissionProbe' crates/core/src >/dev/null 2>&1; then
    bad "no PermissionProbe port wired in core"
  fi

  note "== release: the crate and the bundle carry the same version =="
  bash scripts/check-release-versions.sh \
    || bad "Cargo.toml and tauri.conf.json disagree about the version"

  note "== macos: the bundle declares audio input, or TCC refuses to prompt =="
  # A probing code path is not enough. Without the entitlement, macOS answers
  # every microphone request by refusing, and no amount of UI can fix that.
  entitlements_ref=$(python3 -c 'import json;print(json.load(open("apps/desktop/tauri.conf.json")).get("bundle",{}).get("macOS",{}).get("entitlements",""))' 2>/dev/null || true)
  if [ -z "$entitlements_ref" ]; then
    bad "apps/desktop/tauri.conf.json declares no bundle.macOS.entitlements"
  else
    entitlements_path="apps/desktop/$entitlements_ref"
    if [ ! -f "$entitlements_path" ]; then
      bad "bundle.macOS.entitlements points at $entitlements_path, which does not exist"
    elif ! grep -q 'com.apple.security.device.audio-input' "$entitlements_path"; then
      bad "$entitlements_path does not grant com.apple.security.device.audio-input"
    fi
  fi

  note "== install: the command the README prints runs an install under sh =="
  bash scripts/check-install-under-sh.sh || bad "the README's | sh line does not install under dash"

  if [ "$(uname -s)" = "Darwin" ]; then
  note "== install: a downloaded bundle does not stay quarantined =="
  bash scripts/check-macos-quarantine.sh \
    || bad "a quarantine flag survives the clear, so a downloaded app is refused on first launch"
fi

note "== install: a binary that will not run is not an install =="
  bash scripts/check-install-runs.sh || bad "install.sh reported success for a binary it never ran"

  note "== overlay: no native fullscreen transition on a transparent window =="
  # `fullscreen: true` maps to Fullscreen::Borderless(None). tao runs
  # set_fullscreen before orderFront (window_delegate.rs:548-561): the transition
  # opens a new Space and takes the window with it. bounds and alpha stay correct,
  # onscreen goes false, and the canvas is never composited, so the symptom is
  # "the pointer does not draw" five layers away from the cause. #124.
  overlay_fs=$(python3 -c '
import json
w = json.load(open("apps/desktop/tauri.conf.json")).get("app",{}).get("windows",[])
print(next((str(x.get("fullscreen","")).lower() for x in w if x.get("label")=="overlay"), ""))
' 2>/dev/null || true)
  if [ "$overlay_fs" = "true" ]; then
    bad "the overlay window sets fullscreen: true, which parks it in another Space (#124)"
  fi
else
  note "== code invariants skipped: no Cargo.toml in this tree =="
fi

# Printed so the harness's floor and this file's rule count can be compared by a
# reader in one glance, and so neither number has to be repeated in prose.
echo "rules: $(grep -c '^  *bad "' "$0")"

if [ "$fail" -ne 0 ]; then
  echo "invariants: FAILED"
  exit 1
fi
echo "invariants: OK"
