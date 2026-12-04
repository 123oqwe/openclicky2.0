#!/usr/bin/env bash
# The one list of Linux packages. ci.yml and release.yml call it, so the three
# build jobs cannot drift: they did, and the release build failed on
# libwayland/libpipewire while CI passed on the same commit.
#
#   linux-deps.sh build   what compiling the workspace needs
#   linux-deps.sh smoke   what running the installed bundle needs
set -euo pipefail

SUDO=""
[ "$(id -u)" -eq 0 ] || SUDO="sudo"

mode="${1:-build}"

# A mirror answering 404 for a package is not a transport error, so apt's own
# Acquire::Retries does nothing for it: the install aborts and the job reddens for a
# reason that has nothing to do with the code. Refreshing the indexes and trying the
# whole sequence again is what a human does, and it is the only thing that clears a
# stale index.
apt_install() {
    attempt=1
    while [ "$attempt" -le 3 ]; do
        if ${SUDO:+$SUDO }apt-get update && ${SUDO:+$SUDO }apt-get install -y "$@"; then
            return 0
        fi
        echo "attempt $attempt failed; refreshing the index and trying again" >&2
        attempt=$((attempt + 1))
        sleep 5
    done
    return 1
}

case "$mode" in
  build)
    # A bare Debian 12 image has no compiler and no cc for rustc to link with.
    apt_install \
      build-essential \
      espeak-ng libasound2-dev libxcb1-dev libxrandr-dev libdbus-1-dev pkg-config \
      libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf \
      libsoup-3.0-dev libssl-dev libxkbcommon-dev libxkbcommon-x11-dev \
      libpipewire-0.3-dev libspa-0.2-dev libclang-dev libgbm-dev libdrm-dev libegl1-mesa-dev libwayland-dev
    ;;
  smoke)
    # A virtual display plus a session bus, because a WebKit GTK window exits
    # immediately without one.
    apt_install xvfb dbus-x11 libgl1-mesa-dri xdotool espeak-ng
    ;;
  *)
    echo "usage: $0 [build|smoke]" >&2
    exit 2
    ;;
esac
