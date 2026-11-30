#!/bin/sh
# Usage: system-terminfo.sh install | remove
# The package scripts' copy of the app's xterm-ghostty in the system terminfo: root's ncurses ignores TERMINFO. Ghostty
# installs it to $prefix/share/terminfo (src/build/GhosttyResources.zig), and distros package that: Arch's
# ghostty-terminfo and openSUSE's terminfo-ghostty own x/xterm-ghostty, Debian's and Fedora's ncurses-term own
# g/ghostty. A packaged file would conflict with them, so the copy goes in only where the entry is missing. dpkg and rpm
# let a package that comes later replace the copy. pacman refuses a file that no package owns, so the Arch package makes
# no copy. The record keeps the checksum of the copy, so a file that root or a package put there stays.
set -eu

system=/usr/share/terminfo/x/xterm-ghostty
ours="$(dirname "$0")/../terminfo/x/xterm-ghostty"
record=/var/lib/ngterm/system-terminfo.cksum

owned() {
  { command -v dpkg-query >/dev/null 2>&1 && dpkg-query -S "$system" >/dev/null 2>&1; } \
    || { command -v rpm >/dev/null 2>&1 && rpm -qf "$system" >/dev/null 2>&1; } \
    || { command -v pacman >/dev/null 2>&1 && pacman -Qqo "$system" >/dev/null 2>&1; }
}

from_pacman() {
  command -v pacman >/dev/null 2>&1 && pacman -Qqo "$0" >/dev/null 2>&1
}

our_copy() {
  [ -e "$system" ] && [ -f "$record" ] && [ "$(cksum <"$system")" = "$(cat "$record")" ] && ! owned
}

case "${1:-}" in
  install)
    if ! from_pacman && { [ ! -e "$system" ] || our_copy; }; then
      mkdir -p "$(dirname "$system")" "$(dirname "$record")"
      cp "$ours" "$system.ngterm-new"
      chmod 644 "$system.ngterm-new"
      mv -f "$system.ngterm-new" "$system"
      cksum <"$system" >"$record"
    fi
    ;;
  remove)
    if our_copy; then
      rm -f "$system"
    fi
    rm -f "$record"
    rmdir "$(dirname "$record")" 2>/dev/null || true
    ;;
  *)
    echo "usage: $0 install | remove" >&2
    exit 2
    ;;
esac
