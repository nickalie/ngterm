#!/usr/bin/env bash
# Gathers a CI Mac's recent crash reports, so that a job whose Mac stood still names what crashed: on image
# 20261216.0451 two ReportCrashService processes grew to 300 MB each as the stall began (ios run 50380948072), and
# nothing else said which process crashed. ios.yml runs it at the end of each job that boots a simulator.
#
# It reads the reports (.ips, .crash) changed in the last MINUTES minutes (default 240) under the host's
# DiagnosticReports, CoreSimulator's logs and each simulator's CrashReporter directory (CRASH_REPORT_ROOTS, space
# separated, sets other directories), prints how many each process left, most first, into <out>/crash-summary.txt and
# to stdout, and copies the newest KEEP (default 50) reports into <out>/crash-reports/.
#
# Usage: scripts/ci-crash-reports.sh <out> [minutes]
set -uo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
  echo "usage: scripts/ci-crash-reports.sh <out> [minutes]" >&2
  exit 2
fi
OUT="$1"
MINUTES="${2:-240}"
KEEP="${KEEP:-50}"
if [[ -z "${CRASH_REPORT_ROOTS+set}" ]]; then
  CRASH_REPORT_ROOTS="$HOME/Library/Logs/DiagnosticReports /Library/Logs/DiagnosticReports"
  CRASH_REPORT_ROOTS+=" $HOME/Library/Logs/CoreSimulator"
  for dir in "$HOME"/Library/Developer/CoreSimulator/Devices/*/data/Library/Logs/CrashReporter; do
    [[ -d "$dir" ]] && CRASH_REPORT_ROOTS+=" $dir"
  done
fi
mkdir -p "$OUT/crash-reports"

# The reports, newest first, one path per line.
reports() {
  local root
  for root in $CRASH_REPORT_ROOTS; do
    [[ -d "$root" ]] || continue
    find "$root" -type f \( -name '*.ips' -o -name '*.crash' \) -mmin "-$MINUTES" 2>/dev/null
  done | while IFS= read -r path; do
    printf '%s\t%s\n' "$(stat -c %Y "$path" 2>/dev/null || stat -f %m "$path")" "$path"
  done | sort -rn | cut -f2-
}

# The process a report is of: its file name up to the date (maild-2026-12-18-212233.ips is maild's).
process_of() {
  basename "$1" | sed -E 's/\.(ips|crash)$//; s/[-_][0-9]{4}-[0-9]{2}-[0-9]{2}[-_].*$//'
}

list="$(reports)"
{
  echo "crash reports of the last $MINUTES min: $(grep -c . <<<"$list")"
  while IFS= read -r path; do
    [[ -n "$path" ]] && process_of "$path"
  done <<<"$list" | LC_ALL=C sort | uniq -c | LC_ALL=C sort -k1,1nr -k2 |
    awk '{ count = $1; $1 = ""; printf "  %s: %d\n", substr($0, 2), count }'
} | tee "$OUT/crash-summary.txt"
head -n "$KEEP" <<<"$list" | while IFS= read -r path; do
  [[ -n "$path" ]] && cp "$path" "$OUT/crash-reports/" 2>/dev/null
done
exit 0
