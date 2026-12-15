#!/usr/bin/env bash
# Install Ubuntu packages on a CI runner from Ubuntu's own repositories only. The runner images also list repositories
# of Microsoft and others: an outage of one of them must not fail a job that uses nothing from it. A package that the
# image has stays as it is, and when the image has them all, the script uses no network.
#
# Usage: scripts/apt-install.sh PACKAGE...
#   NGTERM_APT_ROOT  a directory to read in place of / for the source lists (tests)
set -euo pipefail

(($# > 0)) || { echo "usage: scripts/apt-install.sh PACKAGE..." >&2; exit 2; }

missing=()
for package in "$@"; do
  grep -qx installed <<<"$(dpkg-query -W -f='${db:Status-Status}\n' "$package" 2>/dev/null || true)" \
    || missing+=("$package")
done
if ((${#missing[@]} == 0)); then
  echo "already installed: $*"
  exit 0
fi

sources=""
for list in /etc/apt/sources.list.d/ubuntu.sources /etc/apt/sources.list; do
  if [[ -s "${NGTERM_APT_ROOT:-}$list" ]]; then
    sources="${NGTERM_APT_ROOT:-}$list"
    break
  fi
done
[[ -n "$sources" ]] || { echo "no list of Ubuntu's repositories in /etc/apt" >&2; exit 1; }

# without Error-Mode=any, an update that failed for a time exits 0 and leaves old lists
apt=(env DEBIAN_FRONTEND=noninteractive apt-get
  -o "Dir::Etc::sourcelist=$sources" -o Dir::Etc::sourceparts=-
  -o APT::Update::Error-Mode=any -o Acquire::Retries=3 -o Acquire::http::Timeout=30 -o Acquire::https::Timeout=30
  -o DPkg::Lock::Timeout=120)
((EUID == 0)) || apt=(sudo "${apt[@]}")

attempts=4
for ((attempt = 1; attempt <= attempts; attempt++)); do
  if "${apt[@]}" update -q && "${apt[@]}" install -yq --no-install-recommends "${missing[@]}"; then
    exit 0
  fi
  if ((attempt < attempts)); then
    echo "::warning::apt failed (attempt $attempt of $attempts), the next one starts in $((attempt * 15))s"
    sleep $((attempt * 15))
  fi
done
echo "::error::apt failed $attempts times: ${missing[*]}"
exit 1
