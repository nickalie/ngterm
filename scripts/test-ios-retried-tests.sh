#!/usr/bin/env bash
# Checks build-ios.sh's judge of the UI tests that passed on their retry (RETRIED_TESTS_PY): a retry after XCTest's
# own lifecycle failures alone, or after a crash that the crash report puts in Apple's AXBinaryMonitor, is a warning.
# Any other is a flaky test that fails the run.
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
  results "$@" | (unset GITHUB_ACTIONS &&
    RETRIED_TESTS_FILE="$work/retried.txt" CRASH_REPORTS_DIR="$work/crashes" python3 "$work/judge.py")
}

# exports a crash report as `xcresulttool export attachments` does: of the test $1's attempt $2, with the crashed
# thread on the queue $3 and its frames $4... as "image path|symbol"
crash_report() {
  rm -rf "${work:?}/crashes"
  mkdir "$work/crashes"
  python3 -c '
import json, os, sys
directory, test, attempt, queue, *frames = sys.argv[1:]
paths, symbols = zip(*(frame.split("|") for frame in frames))
report = {
    "faultingThread": 1,
    "threads": [{"frames": []}, {"queue": queue, "triggered": True, "frames": [
        {"imageIndex": index, "imageOffset": 1, **({"symbol": symbol} if symbol else {})}
        for index, symbol in enumerate(symbols)]}],
    "usedImages": [{"name": os.path.basename(path), "path": path} for path in paths],
}
with open(os.path.join(directory, "C.ips"), "w", encoding="utf-8") as file:
    file.write(json.dumps({"app_name": "NgTerm", "bug_type": "309"}) + "\n" + json.dumps(report, indent=2))
with open(os.path.join(directory, "manifest.json"), "w", encoding="utf-8") as file:
    json.dump([{"testIdentifier": test, "attachments": [
        {"exportedFileName": "screen.png", "repetitionNumber": 1},
        {"exportedFileName": "C.ips", "repetitionNumber": int(attempt)}]}], file)
' "$work/crashes" "$@"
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

# nightly run 51931278405: the app crashed while the test opened its chat, and each later read failed
crashed="com.nickalie.ngterm.ios crashed"
gone=("$crashed" "failed - no the first pane's chat after 0 reads (354 failed) in 180 s"
  "Failed to application com.nickalie.ngterm.ios is not running")
test_a="FirstConnectTests/testA()"
objc="/S/libobjcMsgSend.dylib|objc_msgSendSuper2"
monitor="/S/AXCoreUtilities.framework/AXCoreUtilities|-[AXBinaryMonitor _loadedImagePathsMatchingName:]"
app="/D/NgTerm.app/NgTerm.debug.dylib|static NgTermApp.\$main()"

crash_report "$test_a" 1 AXBinaryMonitorQueue "$objc" "$monitor"
status=0
out="$(judge "${gone[@]}")" || status=$?
check "a retry after a crash of Apple's monitor passes" test "$status" -eq 0
check "a retry after a crash of Apple's monitor names it" grep -q 'AXBinaryMonitor of Apple crashed' <<<"$out"
check "a test retried after a crash of Apple's monitor is listed" grep -qxF "$test_a" "$work/retried.txt"

# judges the messages $2... and checks that the run fails
check_flaky() {
  local name="$1" status=0 out
  shift
  out="$(judge "$@" 2>/dev/null)" || status=$?
  check "$name fails the run" test "$status" -eq 1
  check "$name is flaky" grep -q 'flaky: passed only on its retry' <<<"$out"
}
check_flaky "a failed assertion beside a crash of Apple's monitor" "${gone[@]}" 'XCTAssertTrue failed - the reply'
check_flaky "a wait that read the screen before a crash of Apple's monitor" "$crashed" \
  "failed - no the reply after 40 reads (3 failed) in 20 s"
check_flaky "an app that is gone with no crash" "${gone[@]:1}"
crash_report "$test_a" 1 AXBinaryMonitorQueue "$app" "$monitor"
check_flaky "a crash with a frame of the app" "${gone[@]}"
crash_report "$test_a" 1 com.apple.main-thread "$objc" "$app"
check_flaky "a crash of the app's main thread" "${gone[@]}"
crash_report "$test_a" 2 AXBinaryMonitorQueue "$objc" "$monitor"
check_flaky "a crash report of a different attempt" "${gone[@]}"
crash_report "FirstConnectTests/testB()" 1 AXBinaryMonitorQueue "$objc" "$monitor"
check_flaky "a crash report of a different test" "${gone[@]}"
crash_report "$test_a" 1 AXBinaryMonitorQueue "$objc" "$monitor"
echo "not a report" >"$work/crashes/C.ips"
check_flaky "a crash report that cannot be read" "${gone[@]}"
rm -rf "${work:?}/crashes"
check_flaky "a crash with no report" "${gone[@]}"

# report_retried_tests itself, on an xcrun that gives the results and the attachments of a bundle
sed -n '/^report_retried_tests() {/,/^}/p' "$source_root/scripts/build-ios.sh" >"$work/report.sh"
mkdir "$work/bin" "$work/build" "$work/build/UI.xcresult"
cat >"$work/bin/xcrun" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
case "$1 $2 $3" in
"xcresulttool get test-results") cat "$FAKE_BUNDLE/results.json" ;;
"xcresulttool export attachments")
  touch "$FAKE_BUNDLE/exported"
  [[ "$4 $6" == "--path --output-path" && -d "$FAKE_BUNDLE/crashes" ]] || exit 1
  cp -R "$FAKE_BUNDLE/crashes" "$7"
  ;;
*) exit 2 ;;
esac
EOF
chmod +x "$work/bin/xcrun"
report() {
  rm -f "$work/exported"
  results "$@" >"$work/results.json"
  (
    unset GITHUB_ACTIONS
    export PATH="$work/bin:$PATH" FAKE_BUNDLE="$work"
    export BUILD_DIR="$work/build" RETRIED_TESTS_PY
    RETRIED_TESTS_PY="$(<"$work/judge.py")"
    # shellcheck source=/dev/null
    source "$work/report.sh"
    report_retried_tests "$BUILD_DIR/UI.xcresult" "$work/retried.txt"
  ) 2>/dev/null
}
crash_report "$test_a" 1 AXBinaryMonitorQueue "$objc" "$monitor"
status=0
out="$(report "${gone[@]}")" || status=$?
check "the bundle's crash report reaches the judge" test "$status" -eq 0
check "the bundle's crash report is named" grep -q 'AXBinaryMonitor of Apple crashed' <<<"$out"
rm -rf "${work:?}/crashes"
status=0
report "${gone[@]}" >/dev/null || status=$?
check "an export that fails leaves the crash a flaky test, not an earlier run's report" test "$status" -eq 1
status=0
report "Failed to terminate com.nickalie.ngterm.ios" >/dev/null || status=$?
check "a retry with no crash passes" test "$status" -eq 0
check "a retry with no crash exports nothing" test ! -e "$work/exported"
if ((failures)); then
  echo "$failures check(s) failed" >&2
  exit 1
fi
echo "all checks passed"
