#!/usr/bin/env bash
# The build machine's glibc leaks into the artifact.
#
# A binary linked on `ubuntu-latest` carries that image's symbol versions in
# `.dynsym`. `ubuntu-latest` is 24.04, glibc 2.39, so the release artifact asks the
# loader for `GLIBC_2.39` and refuses to start on Debian 12 (2.36) or Ubuntu 22.04
# (2.35). The loader's line, `version `GLIBC_2.39' not found`, reads as a corrupt
# download. Nothing in release.yml looked at the artifact, so the first report of it
# came from a container (#192).
#
#   check-glibc-floor.sh --binary target/release/openclicky
#   check-glibc-floor.sh objdump-T.txt
#   objdump -T target/release/openclicky | check-glibc-floor.sh
#
# The ceiling is 2.36 because Debian 12 ships glibc 2.36 and it is the oldest
# distribution the artifact claims. GLIBC_FLOOR_MAX=<x.y[.z]> checks a different claim.
set -uo pipefail

ceiling="${GLIBC_FLOOR_MAX:-2.36}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

usage() {
    cat <<'USAGE'
usage: check-glibc-floor.sh [--binary PATH | FILE] [--highest | --self-test]
       check-glibc-floor.sh < objdump-T.txt

  --binary PATH  read PATH's dynamic symbol table with objdump; a missing PATH is
                 a violation, because an artifact nobody read is not a pass
  --highest      print the highest version found instead of checking it
  --self-test    assert that a known 2.39 fixture is refused at this ceiling, with
                 exit 1 and the message that names 2.39
USAGE
}

skip() {
    printf 'skipped: %s\n' "$*"
    exit 0
}

# The one input this script can be sure about. Its own output is the assertion, so the
# failing case can point at it without a second file of shell.
#
# The whole line and the exit code are both fixed, not just the `VIOLATION:` prefix.
# A ceiling that cannot be parsed also exits non-zero with a VIOLATION, so "it failed,
# somehow" was readable as a pass while the guard was refusing the fixture for a reason
# that had nothing to do with 2.39.
self_test() {
    local fixture expect out rc
    fixture="$ROOT/scripts/fixtures/objdump-T-glibc-2.39.txt"
    [ -f "$fixture" ] || {
        printf 'VIOLATION: %s is missing, so nothing proves the ceiling rejects anything\n' "$fixture"
        return 1
    }
    expect="VIOLATION: the artifact needs GLIBC_2.39, above the $ceiling ceiling; it will not load on the oldest supported distribution"
    out="$(bash "$0" "$fixture" 2>&1)"
    rc=$?
    if [ "$rc" -eq 0 ]; then
        printf 'VIOLATION: the %s ceiling accepted the 2.39 fixture, so a 2.39 artifact would ship (it printed: %s)\n' \
            "$ceiling" "$out"
        return 1
    fi
    if [ "$rc" -ne 1 ] || [ "$out" != "$expect" ]; then
        printf 'VIOLATION: the 2.39 fixture at the %s ceiling exited %s and printed "%s"; the refusal has to be exit 1 and "%s"\n' \
            "$ceiling" "$rc" "$out" "$expect"
        return 1
    fi
    printf 'ok: a 2.39 artifact is refused at the %s ceiling, by the line that names 2.39\n' "$ceiling"
    return 0
}

want_binary=0
highest_only=0
wants_self_test=0
path=""
while [ $# -gt 0 ]; do
    case "$1" in
    -b | --binary)
        want_binary=1
        shift
        [ $# -gt 0 ] || {
            printf 'VIOLATION: --binary needs a path, so no artifact was checked\n'
            exit 2
        }
        path="$1"
        ;;
    --highest) highest_only=1 ;;
    --self-test) wants_self_test=1 ;;
    -h | --help)
        usage
        exit 0
        ;;
    -*)
        printf 'VIOLATION: unknown option %s\n' "$1"
        exit 2
        ;;
    *) path="$1" ;;
    esac
    shift
done

if [ "$wants_self_test" -eq 1 ]; then
    self_test
    exit $?
fi

if [ "$want_binary" -eq 1 ]; then
    [ -n "$path" ] || {
        printf 'VIOLATION: --binary needs a path, so no artifact was checked\n'
        exit 2
    }
    # A path that does not resolve is the artifact being absent, not this check being
    # inapplicable. Skipping it here reported "success" for a binary nobody read.
    [ -f "$path" ] || {
        printf 'VIOLATION: %s is not a file, so no artifact was checked\n' "$path"
        exit 1
    }
    # A Mach-O has no glibc to pin, and reporting "ok" for it would be the kind of
    # green that only says the gate ran on the wrong operating system.
    magic="$(head -c 4 "$path" 2>/dev/null | od -An -tx1 | tr -d ' \n')"
    [ "$magic" = "7f454c46" ] || skip "$path is not an ELF object, so it has no GLIBC_ symbol versions"
    command -v objdump >/dev/null 2>&1 || skip "no objdump on PATH, so $path's symbol versions cannot be read"
    # Apple's objdump is llvm-objdump and rejects -T; it is a missing tool for this
    # job, not a violation by the artifact.
    input="$(objdump -T "$path" 2>/dev/null)" || skip "objdump cannot list dynamic symbols in $path (GNU objdump is required)"
elif [ -n "$path" ] && [ "$path" != "-" ]; then
    [ -f "$path" ] || {
        printf 'VIOLATION: %s is not a file\n' "$path"
        exit 1
    }
    input="$(cat "$path")"
else
    input="$(cat)"
fi

# One awk pass, because the comparison is numeric per component and `sort -V` is GNU.
# 2.2.5 versus 2.36 is the case that catches a string compare: nine releases apart.
verdict="$(
    printf '%s\n' "$input" | awk -v ceiling="$ceiling" '
    BEGIN {
        # The whole shape, not the first two components. `2.36.999999junk` used to pass
        # this as the patch level 999999, which put the ceiling above any real version
        # and let GLIBC_2.36.500 through.
        if (ceiling !~ /^[0-9]+\.[0-9]+(\.[0-9]+)?$/) {
            printf "badceiling %s\n", ceiling
            # exit from BEGIN still runs END, which would print its own verdict line and
            # turn the refusal into two lines of output.
            ceiling_bad = 1
            exit 0
        }
        n = split(ceiling, c, ".")
        cmaj = c[1] + 0; cmin = c[2] + 0; cpat = (n > 2 ? c[3] + 0 : 0)
        best = ""; bmaj = -1; bmin = -1; bpat = -1
    }
    {
        rest = $0
        while (match(rest, /GLIBC_[0-9]+\.[0-9]+(\.[0-9]+)?/)) {
            v = substr(rest, RSTART + 6, RLENGTH - 6)
            rest = substr(rest, RSTART + RLENGTH)
            k = split(v, p, ".")
            maj = p[1] + 0; min = p[2] + 0; pat = (k > 2 ? p[3] + 0 : 0)
            if (maj > bmaj || (maj == bmaj && (min > bmin || (min == bmin && pat > bpat)))) {
                bmaj = maj; bmin = min; bpat = pat; best = v
            }
        }
    }
    END {
        if (ceiling_bad) exit 0
        if (best == "") { print "none"; exit 0 }
        over = (bmaj > cmaj || (bmaj == cmaj && (bmin > cmin || (bmin == cmin && bpat > cpat))))
        printf "%s %d %s\n", best, over, ceiling
    }'
)"

case "$verdict" in
none*)
    printf 'ok: no GLIBC_ symbol versions in the input, so nothing pins the loader\n'
    exit 0
    ;;
badceiling*)
    printf 'VIOLATION: GLIBC_FLOOR_MAX is "%s", which is not an x.y or x.y.z version\n' "${verdict#badceiling }"
    exit 2
    ;;
esac

# shellcheck disable=SC2086 # three words, no spaces inside any of them
set -- $verdict
best="$1"
over="$2"
ceiling="$3"

if [ "$highest_only" -eq 1 ]; then
    printf '%s\n' "$best"
    exit 0
fi

if [ "$over" -eq 1 ]; then
    printf 'VIOLATION: the artifact needs GLIBC_%s, above the %s ceiling; it will not load on the oldest supported distribution\n' \
        "$best" "$ceiling"
    exit 1
fi

printf 'ok: highest GLIBC symbol version is %s, within the %s ceiling\n' "$best" "$ceiling"
exit 0
