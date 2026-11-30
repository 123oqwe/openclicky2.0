#!/usr/bin/env bash
# A desktop binary that cannot load is not an install.
#
# The AppImage carried its own libraries, so a missing libwebkitgtk never surfaced
# until the app was launched. A tarball does not, and the failure a user sees is a
# loader message on stderr that names a soname, not the package that provides it.
# This prints the package.
set -eu

case "$(uname -s)" in
Linux) ;;
*)
    # The list is a Debian package list. On another OS every entry reads as missing,
    # which would red a build for the crime of being macOS.
    echo "skipped: the desktop library list is Linux only"
    exit 0
    ;;
esac

missing=0
check() {
    soname="$1"
    package="$2"
    if ldconfig -p 2>/dev/null | grep -q " $soname "; then
        return 0
    fi
    printf 'VIOLATION: %s is missing, so the desktop app cannot start\n' "$soname"
    printf '  install it with: sudo apt-get install %s\n' "$package"
    missing=1
}

check libwebkit2gtk-4.1.so.0 libwebkit2gtk-4.1-0
check libjavascriptcoregtk-4.1.so.0 libjavascriptcoregtk-4.1-0
check libgtk-3.so.0 libgtk-3-0
check libsoup-3.0.so.0 libsoup-3.0-0
check libasound.so.2 libasound2

if [ "$missing" -ne 0 ]; then
    exit 1
fi
printf 'ok: every shared object the desktop app links against is present\n'
