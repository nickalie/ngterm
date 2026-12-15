#!/usr/bin/env bash
# Checks build-ios.sh's judge of the UI tests that passed on their retry (RETRIED_TESTS_PY): a retry after XCTest's
# own lifecycle failures alone is a warning, any other is a flaky test that fails the run.
set -euo pipefail

source_root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work:?}"' EXIT

sed -n "/^RETRIED_TESTS_PY='/,/^'\$/p" "$source_root/scripts/build-ios.sh" | sed -e '1d' -e '$d' >"$work/judge.py"

# the results of one test whose first attempt failed with the messages $@ and whose retry passed
results() {
  python3 -c '
import json, sys
failures = [{"nodeType": "Failure Message", "name": text} for text in sys.argv[1:]]
print(json.dumps({"testNodes": [{"nodeType": "Test Suite", "name": "FirstConnectTests", "children": [{
    "nodeType": "Test Case", "name": "testA()", "children": [
        {"nodeType": "Repetition", "result": "Failed", "children": failures},
        {"nodeType": "Repetition", "result": "Passed", "children": []},
    ]}]}]}))' "$@"
}

judge() {
  results "$@" | (unset GITHUB_ACTIONS && RETRIED_TESTS_FILE="$work/retried.txt" python3 "$work/judge.py")
}

failures=0
check() {
  local name="$1"
  shift
  if "$@"; then
    printf 'ok: %s\n' "$name"
  else
    printf 'FAIL: %s\n' "$name" >&2
    failures=$((failures + 1))
  fi
}

check "the extracted judge is the script's" test -s "$work/judge.py"
assertion="Failed to get background assertion for target app with pid 26732: Timed out while acquiring background \
assertion."
for lifecycle in "Failed to terminate com.nickalie.ngterm.ios" \
  "Application com.nickalie.ngterm.ios does not have a process ID" "$assertion" \
  'Failed to tap "machine-row-split" Any: Timed out while evaluating UI query.'; do
  status=0
  out="$(judge "$lifecycle")" || status=$?
  check "a retry after \"${lifecycle:0:40}\" passes" test "$status" -eq 0
  check "a retry after \"${lifecycle:0:40}\" is a lifecycle failure" \
    grep -q 'XCTest lifecycle failure, passed on its retry' <<<"$out"
done
check "a retried test is listed" grep -qx 'FirstConnectTests/testA()' "$work/retried.txt"
status=0
out="$(judge 'XCTAssertTrue failed - the reply')" || status=$?
check "a retry after a failed assertion fails the run" test "$status" -eq 1
check "a retry after a failed assertion is flaky" grep -q 'flaky: passed only on its retry' <<<"$out"
status=0
judge "Failed to get background assertion for target app with pid 1: No failure details provided" >/dev/null ||
  status=$?
check "a background assertion that failed for another reason fails the run" test "$status" -eq 1
status=0
judge "$assertion" 'XCTAssertTrue failed - the reply' >/dev/null || status=$?
check "a lifecycle failure beside a failed assertion fails the run" test "$status" -eq 1
status=0
judge >/dev/null || status=$?
check "a retry with no failure message fails the run" test "$status" -eq 1
if ((failures)); then
  echo "$failures check(s) failed" >&2
  exit 1
fi
echo "all checks passed"
