#!/usr/bin/env bash
set -euo pipefail

source_root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work:?}"' EXIT

sed -n '/^ui_test_classes() {/,/^action_coverage() {/p' "$source_root/scripts/build-ios.sh" |
  sed '$d' >"$work/functions.sh"
cat >"$work/run.sh" <<'EOF'
set -euo pipefail
source "$1"
IOS_DIR="$2"
BUILD_DIR="$3"
DEVICE=phone
UI_SHARD=""
ONLY=()
die() { echo "$*" >&2; exit 1; }
run_test_plan() { printf '%s\n' "$*"; }
report_retried_tests() { return 0; }
coverage_summarize() { return 0; }
case "$4" in
  expected) printf ' -only-testing:NgTermUITests/%s' "${UI_SMOKE_TESTS[@]}" ;;
  ui) action_smoke; action_ui ;;
  test) action_smoke; action_test ;;
  filter)
    ONLY=(-only-testing:NgTermUITests/SettingsTests)
    action_smoke
    action_ui
    ;;
  idle)
    # a run whose test runner logs two idle waits that timed out, and goes on until the watcher has read them
    run_test_plan() {
      local log="$BUILD_DIR/UI-ngterm-tablet.xcresult/Staging/1_Test/Diagnostics/A/B" tries=0
      mkdir -p "$log"
      {
        echo "Test Case '-[NgTermUITests.ChatTests testA]' started (Iteration 1 of 2)."
        echo "    t =    84.13s App animations complete notification not received, will attempt to continue."
        echo "    t =   145.34s App animations complete notification not received, will attempt to continue."
      } >"$log/StandardOutputAndStandardError.txt"
      until [[ -s "$BUILD_DIR/ui-idle/summary.txt" ]] || ((tries++ >= 150)); do sleep 0.1; done
      pgrep -af "ios-ui-idle-watch.py --bundles $BUILD_DIR/" >"$BUILD_DIR/watcher-args" || true
    }
    action_ui
    ;;
  idle-die)
    # a run that dies on the way, once the watcher is up
    run_test_plan() {
      sleep 0.5
      die "build-ios.sh: the simulator is not ready"
    }
    action_ui
    ;;
  stop)
    # a process that lives on after the first TERM, as the watcher does when that TERM comes before its exec
    python3 -c 'import signal, sys, time
signal.signal(signal.SIGTERM, lambda *_: signal.signal(signal.SIGTERM, signal.SIG_DFL))
open(sys.argv[1], "w").close()
time.sleep(60)' "$BUILD_DIR/ready" &
    until [[ -e "$BUILD_DIR/ready" ]]; do sleep 0.1; done
    start=$SECONDS
    stop_background $!
    echo "$((SECONDS - start))"
    ;;
  wrong-class)
    UI_SMOKE_TESTS=(FirstRunTests/testLaunchesOnTheFakeCore)
    action_smoke
    ;;
  missing-class)
    UI_SMOKE_TESTS=(MissingTests/testLaunchesOnTheFakeCore)
    action_smoke
    ;;
  missing-method)
    UI_SMOKE_TESTS=(LaunchTests/testMissing)
    action_smoke
    ;;
esac
EOF

run() {
  bash "$work/run.sh" "$work/functions.sh" "$source_root/mobile/ios" "$work/build" "$1"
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
full="UI -retry-tests-on-failure -test-iterations 2"
smoke="$full$(run expected)"
status=0
out="$(run ui)" || status=$?
check "smoke ui succeeds" test "$status" -eq 0
check "smoke ui runs the configured set, then the full UI plan" \
  test "$out" = "$smoke"$'\n'"$full"
status=0
out="$(run test)" || status=$?
check "smoke test succeeds" test "$status" -eq 0
check "smoke test runs the configured set, then the Unit and full UI plans" \
  test "$out" = "$smoke"$'\nUnit\n'"$full"
status=0
out="$(run filter)" || status=$?
check "smoke preserves an existing UI filter and succeeds" test "$status" -eq 0
check "smoke preserves an existing UI filter" \
  test "$out" = "$smoke"$'\n'"$full -only-testing:NgTermUITests/SettingsTests"
status=0
(cd "$source_root" && run idle) >"$work/out" 2>"$work/err" || status=$?
check "idle waits that timed out do not fail the UI plan" test "$status" -eq 0
check "idle waits that timed out are counted per test" \
  grep -q 'timed out 2 times.*testA\]: 2' <(tr '\n' ' ' <"$work/err")
# run_test_plan writes the booted simulator's UDID into the file that the watcher reads it from
check "the watcher reads the file that names the simulator under test" \
  grep -q -- "--simulator-file $work/build/booted-simulator\( \|$\)" "$work/build/watcher-args"
# shellcheck disable=SC2016
check "the booted simulator is written into that file" \
  grep -q 'echo "$udid" >"$BUILD_DIR/booted-simulator"$' "$source_root/scripts/build-ios.sh"
check "the watcher's findings are named" grep -q "what the app held at the first of them is in $work/build/ui-idle/" \
  "$work/err"
status=0
(cd "$source_root" && GITHUB_ACTIONS=true run idle) >"$work/out" 2>"$work/err" || status=$?
check "on CI they are one warning" \
  grep -q '^::warning title=UI tests waited for an app that never went idle::.*timed out 2 times.*%0A.*testA\]: 2$' \
  "$work/out"
status=0
(cd "$source_root" && run ui) >"$work/out" 2>"$work/err" || status=$?
check "a run with no such wait says nothing of them" test ! -s "$work/err"
watcher_gone() {
  local tries=0
  while pgrep -f "ios-ui-idle-watch.py --bundles $work/build/" >/dev/null; do
    ((tries++ < 10)) || return 1
    sleep 0.1
  done
}
status=0
(cd "$source_root" && run idle-die) >"$work/out" 2>"$work/err" || status=$?
check "a run that dies fails" test "$status" -ne 0
check "a run that dies ends the watcher with it" watcher_gone
mkdir -p "$work/build"
check "a process that a TERM missed is stopped" test "$(run stop)" -lt 10
for invalid in wrong-class missing-class missing-method; do
  status=0
  run "$invalid" >"$work/out" 2>"$work/err" || status=$?
  check "$invalid returns a failure" test "$status" -ne 0
  check "$invalid stops before the UI plan" test ! -s "$work/out"
  check "$invalid reports the invalid smoke test" \
    grep -q 'the smoke test .* is not in mobile/ios/NgTermUITests' "$work/err"
done
if ((failures)); then
  echo "$failures check(s) failed" >&2
  exit 1
fi
echo "all checks passed"
