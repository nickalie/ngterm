#!/bin/sh
# Usage: system-terminfo.sh install | remove
# The package scripts' copy of the app's xterm-ghostty in the system terminfo: root's ncurses ignores TERMINFO. Ghostty
# installs it to $prefix/share/terminfo (src/build/GhosttyResources.zig), and distros package that: Arch's
# ghostty-terminfo and openSUSE's terminfo-ghostty own x/xterm-ghostty, Debian's and Fedora's ncurses-term own
# g/ghostty. A packaged file would conflict with them, so the copy goes in only where no package has the entry, and a
# package that comes later replaces it.
set -eu

system=/usr/share/terminfo/x/xterm-ghostty
ours="$(dirname "$0")/../terminfo/x/xterm-ghostty"

owned() {
  { command -v dpkg-query >/dev/null 2>&1 && dpkg-query -S "$system" >/dev/null 2>&1; } \
    || { command -v rpm >/dev/null 2>&1 && rpm -qf "$system" >/dev/null 2>&1; } \
    || { command -v pacman >/dev/null 2>&1 && pacman -Qqo "$system" >/dev/null 2>&1; }
}

same() {
  [ "$(cksum <"$ours")" = "$(cksum <"$system")" ]
}

case "${1:-}" in
  install)
    if [ ! -e "$system" ] || { ! same && ! owned; }; then
      mkdir -p "$(dirname "$system")"
      cp "$ours" "$system.ngterm-new"
      chmod 644 "$system.ngterm-new"
      mv -f "$system.ngterm-new" "$system"
    fi
    ;;
  remove)
    if [ -e "$system" ] && same && ! owned; then
      rm -f "$system"
    fi
    ;;
  *)
    echo "usage: $0 install | remove" >&2
    exit 2
    ;;
esac
