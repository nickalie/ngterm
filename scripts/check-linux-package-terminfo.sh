#!/usr/bin/env bash
# Installs the .deb, .rpm and Arch package of DIST in throwaway containers, beside the distros' own terminfo packages,
# and checks that root finds xterm-ghostty with no TERMINFO (root's ncurses ignores it) and that no install fails:
#
#   debian    the .deb beside ncurses-term (it owns g/ghostty) leaves an entry that root put there; with no entry, it
#             copies one, and a removal takes it out again
#   fedora    the .rpm beside ncurses-term (it owns g/ghostty); a removal takes the entry out again
#   opensuse  the .rpm, then openSUSE's terminfo-ghostty over the entry, which stays after the removal
#   arch      the Arch package with no ghostty-terminfo (as on Arch Linux ARM) makes no copy, so ghostty-terminfo installs
#             after it; the package takes the entry from it (x86_64 only: no arm64 image)
#
# Usage: scripts/check-linux-package-terminfo.sh DIST [DISTRO...]
#   CONTAINER_ENGINE: podman (the default) or docker
# shellcheck disable=SC2016  # the checks run inside the container
set -euo pipefail

(($# >= 1)) || { sed -n '2,13p' "$0" >&2; exit 2; }
dist="$(cd "$1" && pwd)"
shift
distros=("$@")
((${#distros[@]})) || distros=(debian fedora opensuse arch)
engine="${CONTAINER_ENGINE:-podman}"
command -v "$engine" >/dev/null || engine=docker

package() {
  local found
  mapfile -t found < <(compgen -G "$dist/$1")
  [[ ${#found[@]} == 1 ]] || { echo "want one $1 in $dist, found: ${found[*]}" >&2; exit 1; }
  basename "${found[0]}"
}

checks='
entry=/usr/share/terminfo/x/xterm-ghostty
finds() { env -u TERMINFO -u TERMINFO_DIRS TERM=xterm-ghostty infocmp -x >/dev/null; }
found() { finds || { echo "as $(id -un), no xterm-ghostty in the system terminfo" >&2; exit 1; }
  echo "as $(id -un), the system terminfo gives xterm-ghostty"; }
gone() { if [ -e "$entry" ]; then echo "$entry stays after the removal" >&2; exit 1; fi
  echo "the removal took $entry out"; }
kept() { [ "$(cat "$entry")" = by-root ] || { echo "$1 changed the entry that root put there" >&2; exit 1; }
  echo "$1 kept the entry that root put there"; }
absent() { if [ -e "$entry" ]; then echo "$1 made a copy of $entry" >&2; exit 1; fi; echo "$1 made no copy"; }
owner() { [ "$2" = "$1" ] || { echo "$entry is from ${2:-no package}, not $1" >&2; exit 1; }
  echo "$entry is from $1"; }
'

run() {
  local distro=$1 image=$2 file=$3 script=$4
  echo "== $distro: $file on $image"
  "$engine" run --rm -v "$dist/$file:/packages/$file:ro" "$image" bash -euo pipefail -c "$checks
$script"
}

for distro in ${distros[@]+"${distros[@]}"}; do
  case "$distro" in
    debian)
      deb="$(package 'ngterm_*.deb')"
      run debian docker.io/library/debian:trixie "$deb" '
        apt-get -qq update
        mkdir -p "${entry%/*}"
        echo by-root >"$entry"
        apt-get -qq -o Acquire::Retries=5 install -y --no-install-recommends ncurses-term "/packages/'"$deb"'" >/dev/null
        kept install
        apt-get -qq remove -y ngterm >/dev/null
        kept removal
        rm "$entry"
        apt-get -qq install -y --no-install-recommends "/packages/'"$deb"'" >/dev/null
        found
        apt-get -qq remove -y ngterm >/dev/null
        gone'
      ;;
    fedora)
      rpm="$(package 'ngterm-*.rpm')"
      run fedora registry.fedoraproject.org/fedora:43 "$rpm" '
        dnf -q -y install --setopt=install_weak_deps=False --nogpgcheck ncurses ncurses-term "/packages/'"$rpm"'" >/dev/null
        found
        dnf -q -y remove ngterm >/dev/null
        gone'
      ;;
    opensuse)
      rpm="$(package 'ngterm-*.rpm')"
      run opensuse registry.opensuse.org/opensuse/tumbleweed:latest "$rpm" '
        zypper -q --non-interactive --no-gpg-checks install --no-recommends --allow-unsigned-rpm \
          ncurses-utils terminfo "/packages/'"$rpm"'" >/dev/null
        found
        zypper -q --non-interactive install --no-recommends terminfo-ghostty >/dev/null
        owner terminfo-ghostty "$(rpm -qf --qf "%{NAME}" "$entry")"
        zypper -q --non-interactive remove ngterm >/dev/null
        found'
      ;;
    arch)
      if [[ "$(uname -m)" != x86_64 ]]; then
        echo "== arch: skipped, the archlinux image is x86_64 only"
        continue
      fi
      pkg="$(package 'ngterm-*.pkg.tar.zst')"
      run arch docker.io/library/archlinux:latest "$pkg" '
        pacman -Syu --noconfirm >/dev/null
        pacman -U --noconfirm -dd "/packages/'"$pkg"'" >/dev/null
        absent "the install with no ghostty-terminfo"
        pacman -S --noconfirm ghostty-terminfo >/dev/null
        pacman -U --noconfirm "/packages/'"$pkg"'" >/dev/null
        found
        owner ghostty-terminfo "$(pacman -Qqo "$entry")"'
      ;;
    *) echo "unknown distro: $distro" >&2; exit 2 ;;
  esac
done
