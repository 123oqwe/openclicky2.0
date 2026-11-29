#!/usr/bin/env bash
# A baseline file holding a commit id that is not an ancestor of HEAD, for the case
# that proves the surface check does not require one. The commit is built from HEAD's
# own tree, so the diff it produces is empty and it is garbage the moment it is made.
# Prints the path of the file it wrote, for SURFACE_BASELINE.
set -eu
out="${TMPDIR:-/tmp}/openclicky-surface-baseline.$$"
git commit-tree "$(git rev-parse 'HEAD^{tree}')" -m "chore: dangling baseline fixture" >"$out"
printf '%s\n' "$out"
