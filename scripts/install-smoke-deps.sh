#!/usr/bin/env bash
# The packages a bare container needs to *download and unpack* the release, and
# deliberately nothing else.
#
# The desktop libraries are left out on purpose: the smoke job asserts that the
# installer names the package a user is missing. Installing libwebkit2gtk here would
# make that assertion pass for the wrong reason.
set -eu
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates tar >/dev/null
