#!/usr/bin/env bash
# Tests scripts/ci-crash-reports.sh on directories of stand-in reports, on any host: it counts the recent reports by
# process, most first, leaves out old ones and other files, and keeps only the newest KEEP.
#
# Usage: scripts/test-ci-crash-reports.sh
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/ci-crash-reports.sh"
work="$(mktemp -d)"
trap 'rm -rf "${work:?}"' EXIT
host="$work/DiagnosticReports"
device="$work/Devices/A/data/Library/Logs/CrashReporter"
mkdir -p "$host" "$device/sub"

report() { printf 'report\n' >"$1" && touch -d "$2" "$1"; }
report "$host/maild-2026-12-18-212233.ips" "-10 minutes"
report "$device/maild-2026-12-18-212301.ips" "-9 minutes"
report "$device/sub/maild_2026-12-18_212402.crash" "-8 minutes"
report "$host/Siri AI-2026-12-18-212500.ips" "-7 minutes"
report "$device/rapportd-2026-12-18-212600.ips" "-1 minutes"
report "$host/oldd-2026-12-17-100000.ips" "-600 minutes"
report "$host/notes.txt" "-1 minutes"

failures=0
check() {
  local what="$1"
  shift
  if "$@"; then printf 'ok   %s\n' "$what"; else
    printf 'FAIL %s\n' "$what" >&2
    failures=$((failures + 1))
  fi
}

out="$(CRASH_REPORT_ROOTS="$host $device $work/missing" KEEP=2 "$script" "$work/out" 60)"
expected=$'crash reports of the last 60 min: 5\n  maild: 3\n  Siri AI: 1\n  rapportd: 1'
check "the reports are counted by process, most first, without old reports or other files" \
  test "$out" = "$expected"
check "the summary is kept in the output directory" test "$(cat "$work/out/crash-summary.txt")" = "$expected"
check "only the newest KEEP reports are copied" \
  test "$(cd "$work/out/crash-reports" && ls | LC_ALL=C sort | tr '\n' ' ')" = \
  "Siri AI-2026-12-18-212500.ips rapportd-2026-12-18-212600.ips "
out="$(CRASH_REPORT_ROOTS="$work/missing" "$script" "$work/none")"
check "no report is no failure" test "$out" = "crash reports of the last 240 min: 0"

((failures == 0)) || exit 1
