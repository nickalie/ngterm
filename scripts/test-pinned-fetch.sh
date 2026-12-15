#!/usr/bin/env bash
# Tests scripts/lib/pinned-fetch.sh with a stand-in for curl: a warm cache needs no host, and no content but the pinned
# one is accepted.
#
# Usage: scripts/test-pinned-fetch.sh
set -euo pipefail

# shellcheck source=lib/native.sh
source "$(dirname "$0")/lib/native.sh"
# shellcheck source=lib/pinned-fetch.sh
source "$(dirname "$0")/lib/pinned-fetch.sh"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/scratch"
url=https://host.invalid/dir/input.gir
sha="$(printf pinned | sha256_of)"

fail() {
  echo "test-pinned-fetch: $*" >&2
  cat "$work/err" >&2
  exit 1
}
sleep() { :; }
# one line of $work/answers for each request: "down", or the content that the host gives
curl() {
  local answer out=""
  while (($# > 0)); do
    [[ "$1" != -o ]] || out="$2"
    shift
  done
  echo request >>"$work/requests"
  answer="$(head -n1 "$work/answers")"
  sed -i 1d "$work/answers"
  [[ -n "$answer" && "$answer" != down ]] || return 22
  printf %s "$answer" >"$out"
}
# get DIR COPY ANSWER...: pinned_file's path in $file, its status in $status, the number of requests in $requests
get() {
  local dir="$1" copy="$2"
  shift 2
  printf '%s\n' "$@" >"$work/answers"
  : >"$work/requests"
  status=0
  file="$(pinned_file "$dir" "$work/scratch" "$url" "$sha" "$copy" 2>"$work/err")" || status=$?
  requests="$(wc -l <"$work/requests")"
}
pinned() { ((status == 0)) && [[ "$(<"$file")" == pinned ]]; }

get "$work/cache" "" down "an error page" pinned
{ pinned && ((requests == 3)); } || fail "an outage of two attempts failed the download"

get "$work/cache" "" down
{ pinned && ((requests == 0)); } || fail "a warm cache asked the host"

printf changed >"$file"
get "$work/cache" "" down down down down pinned
((status != 0 && requests == 4)) || fail "a changed cache file was accepted, or the attempts have no limit"
get "$work/cache" "" pinned
{ pinned && ((requests == 1)); } || fail "a changed cache file was not downloaded again"

get "$work/cold" "" forged forged forged forged
{ ((status != 0)) && grep -q "sha256 mismatch" "$work/err"; } || fail "content with another sha256 was accepted"
[[ ! -e "$work/cold" ]] || fail "a failed download wrote outside the scratch directory"

printf pinned >"$work/copy"
get "$work/cold" "$work/copy" down
{ pinned && ((requests == 0)); } || fail "a local copy with the pinned sha256 was not used"
printf other >"$work/copy"
get "$work/cold" "$work/copy" pinned
{ pinned && ((requests == 1)); } || fail "a local copy with another sha256 was used"

echo "pinned-fetch.sh: ok"
