#!/usr/bin/env bash
# Appends code nothing calls, so the coverage floor has something to notice.
#
# Anchoring this on a string inside the source is what broke the guard twice: first
# the anchor sat in a `//!` doc comment, where the appended text was still a comment,
# and then it was a `}` that was not unique, which produced a syntax error instead of
# uncovered lines. Appending to the end of the file cannot be misread either way.
#
# The amount is sized for the denominator rather than for one machine: Linux comes out
# at 73.12% against a 70.80 floor, so a block of 157 lines does not move it enough to
# trip, while the same block trips on macOS. Padding the appended total to PAD_LINES
# makes the drop a property of the tree's size (~2000 lines of a ~7000 line workspace
# is 28 points) instead of a number that happens to work on one platform.
#
# Each copy gets its own function name so `break-one` still finds a unique anchor in
# the case that flips one of them back to `pub`.
set -eu
PAD_LINES="${PAD_LINES:-2000}"
FIXTURE=scripts/fixtures/uncovered-padding.rs
TARGET=crates/core/src/usage.rs
per_copy=$(wc -l <"$FIXTURE" | tr -d ' ')
[ "$per_copy" -gt 0 ] || { echo "the padding fixture is empty"; exit 1; }

copies=$(( (PAD_LINES + per_copy - 1) / per_copy ))
i=1
while [ "$i" -le "$copies" ]; do
    sed "s/uncovered_padding/uncovered_padding_$i/" "$FIXTURE" >>"$TARGET"
    i=$((i + 1))
done
printf 'appended %s copies of %s lines to %s\n' "$copies" "$per_copy" "$TARGET"
