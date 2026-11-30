#!/usr/bin/env bash
# Appends code nothing calls, so the coverage floor has something to notice.
#
# Anchoring this on a string inside the source is what broke the guard twice: first
# the anchor sat in a `//!` doc comment, where the appended text was still a comment,
# and then it was a `}` that was not unique, which produced a syntax error instead of
# uncovered lines. Appending to the end of the file cannot be misread either way.
set -eu
cat scripts/fixtures/uncovered-padding.rs >> crates/core/src/usage.rs
