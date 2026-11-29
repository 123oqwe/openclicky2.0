#!/usr/bin/env bash
# A baseline file holding a commit id that is not an ancestor of HEAD, for the case
# that proves the surface check does not require one. The commit is built from HEAD's
# own tree, so the diff it produces is empty and it is garbage the moment it is made.
# Prints the path of the file it wrote, for SURFACE_BASELINE.
#
# The identity is exported, not passed as `-c`: a CI runner has no committer, and
# `commit-tree` then dies with "empty ident name". Its failure used to be swallowed by
# the command substitution, which quietly turned the whole case into one that could
# not go red. Environment variables beat both config and `-c`, so this works on a
# machine with no git identity at all.
set -eu
export GIT_AUTHOR_NAME=openclicky-fixture GIT_AUTHOR_EMAIL=fixture@openclicky.invalid
export GIT_COMMITTER_NAME=openclicky-fixture GIT_COMMITTER_EMAIL=fixture@openclicky.invalid
out="${TMPDIR:-/tmp}/openclicky-surface-baseline.$$"
git commit-tree "$(git rev-parse 'HEAD^{tree}')" -m "chore: dangling baseline fixture" >"$out"
printf '%s\n' "$out"
