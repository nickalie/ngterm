#!/usr/bin/env bash
# Tests scripts/apt-install.sh on stand-ins for dpkg-query, apt-get, sudo and sleep. The apt-get stand-in fails as the
# real one does when a source list names a repository that is down. Like the real one, it hides an update that failed
# for a time, unless Error-Mode is any.
#
# Usage: scripts/test-apt-install.sh
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/apt-install.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/root/etc/apt/sources.list.d"

stub() {
  { echo '#!/usr/bin/env bash' && cat; } >"$work/bin/$1"
  chmod +x "$work/bin/$1"
}
fail() {
  echo "test-apt-install: $*" >&2
  cat "$work/out" >&2
  exit 1
}

stub sudo <<<'exec "$@"'
stub sleep <<<':'
stub dpkg-query <<'STUB'
case "${!#}" in
  present) echo installed ;;
  removed) echo config-files ;;
  *) exit 1 ;;
esac
STUB
stub apt-get <<'STUB'
root="$NGTERM_APT_ROOT/etc/apt"
list="$root/sources.list" parts="$root/sources.list.d"
args=() error_mode=""
while (($# > 0)); do
  case "$1" in
    -o)
      case "$2" in
        Dir::Etc::sourcelist=*) list="${2#*=}" ;;
        Dir::Etc::sourceparts=-) parts="" ;;
        APT::Update::Error-Mode=*) error_mode="${2#*=}" ;;
      esac
      shift
      ;;
    -*) ;;
    *) args+=("$1") ;;
  esac
  shift
done
echo "${args[*]}" >>"$WORK/calls"
if grep -rqs packages.microsoft.com "$list" ${parts:+"$parts"}; then
  echo "E: Failed to fetch https://packages.microsoft.com 403 Forbidden" >&2
  exit 100
fi
if [[ "${args[0]}" == update && -s "$WORK/outages" ]]; then
  sed -i 1d "$WORK/outages"
  [[ "$error_mode" != any ]] || exit 100
fi
if [[ "${args[0]}" == install && " ${args[*]} " == *" unknown "* ]]; then
  echo "E: Unable to locate package unknown" >&2
  exit 100
fi
STUB

echo "URIs: http://archive.ubuntu.com/ubuntu" >"$work/root/etc/apt/sources.list.d/ubuntu.sources"
echo "deb https://packages.microsoft.com/ubuntu/26.04/prod resolute main" \
  >"$work/root/etc/apt/sources.list.d/microsoft-prod.list"

# run OUTAGES PACKAGE...: the script, with the first OUTAGES updates failing; its status in $status
run() {
  local outages="$1"
  shift
  : >"$work/calls"
  : >"$work/outages"
  for ((; outages > 0; outages--)); do echo down >>"$work/outages"; done
  status=0
  env PATH="$work/bin:$PATH" WORK="$work" NGTERM_APT_ROOT="$work/root" "$script" "$@" >"$work/out" 2>&1 || status=$?
}

run 0 present
{ ((status == 0)) && [[ ! -s "$work/calls" ]]; } || fail "a package on the image used apt"

run 0 present absent removed
((status == 0)) || fail "a Microsoft outage failed the install"
[[ "$(<"$work/calls")" == $'update\ninstall absent removed' ]] || fail "wrong apt calls: $(<"$work/calls")"

run 2 absent
((status == 0)) || fail "two failed updates failed the install"

run 9 absent
{ ((status == 1)) && grep -q '^::error::.*absent' "$work/out"; } || fail "an outage of Ubuntu's repositories is not an error"
! grep -q install "$work/calls" || fail "installed from lists that did not update"

run 0 unknown
{ ((status == 1)) && grep -q '^::error::.*unknown' "$work/out"; } || fail "a failed install is not an error"
(($(grep -c '^install unknown$' "$work/calls") == 4)) || fail "a failed install did not have four attempts"

rm "$work/root/etc/apt/sources.list.d/ubuntu.sources"
run 0 absent
{ ((status == 1)) && [[ ! -s "$work/calls" ]]; } || fail "ran apt with no list of Ubuntu's repositories"

echo "apt-install.sh: ok"
