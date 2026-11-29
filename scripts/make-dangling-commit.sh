#!/usr/bin/env bash
# A commit id that is not an ancestor of HEAD, for the case that proves the
# surface check does not require one. Built from HEAD's own tree, so the diff it
# produces is empty and the commit is garbage the moment it is made.
set -eu
tree="$(git rev-parse 'HEAD^{tree}')"
git commit-tree "$tree" -m "chore: dangling baseline fixture"
