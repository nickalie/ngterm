#!/usr/bin/env bash
set -euo pipefail

source_root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work:?}"' EXIT

sed -n '/^ui_test_classes() {/,/^action_coverage() {/p' "$source_root/scripts/build-ios.sh" |
  sed '$d' >"$work/functions.sh"
sed -n '/^KEYBOARD_SPAWN_SECONDS=/,/^}/p;/^run_test_plan() {/,/^}/p' "$source_root/scripts/build-ios.sh" \
  >"$work/run-test-plan.sh"
cat >"$work/run.sh" <<'EOF'
set -euo pipefail
source "$1"
IOS_DIR="$2"
BUILD_DIR="$3"
DEVICE=phone
CASE="$4"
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
      # both waits: a poll between the writes reads only the first, and the next poll comes 5 s later
      until grep -qs "timed out 2 times" "$BUILD_DIR/ui-idle/summary.txt" || ((tries++ >= 150)); do sleep 0.1; done
      ps -axo args= | grep -F "ios-ui-idle-watch.py --bundles $BUILD_DIR/" >"$BUILD_DIR/watcher-args" || true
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
  stop | stop-ignored)
    # stop: a process that lives on after the first TERM, as the watcher does when that TERM comes before its exec;
    # stop-ignored: one that ignores each TERM, as the watcher does in its cleanup
    rm -f "$BUILD_DIR/ready"
    python3 -c 'import signal, sys, time
if sys.argv[2] == "stop":
    signal.signal(signal.SIGTERM, lambda *_: signal.signal(signal.SIGTERM, signal.SIG_DFL))
else:
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
open(sys.argv[1], "w").close()
time.sleep(60)' "$BUILD_DIR/ready" "$4" &
    until [[ -e "$BUILD_DIR/ready" ]]; do sleep 0.1; done
    pid=$!
    # a stop_background that never ends the process fails the check below, not the whole run
    # off the caller's pipe, or its sleep holds the command substitution open
    (sleep 30 && kill -KILL "$pid") >/dev/null 2>&1 &
    watchdog=$!
    # a slow ps: a stop_background that counts polls, not the clock, then stops far after 10 s
    if [[ "$4" == stop-ignored ]]; then
      ps() {
        sleep 0.4
        command ps "$@"
      }
    fi
    start=$SECONDS
    stop_background "$pid"
    echo "$((SECONDS - start)) $pid"
    pkill -P "$watchdog" 2>/dev/null || true
    kill "$watchdog" 2>/dev/null || true
    ;;
  booted | keyboard-spawn-fails | keyboard-preset-fails)
    # the real run_test_plan, with the Mac's tools replaced: xcodebuild notes the simulator file as it starts
    source "$5"
    NATIVE_ROOT="$BUILD_DIR/native"
    DERIVED_DATA="$BUILD_DIR/DerivedData"
    IOS_SIM_PHONE_NAME=phone
    IOS_SIM_TABLET_NAME=tablet
    SIMCTL_SECONDS=1
    mkdir -p "$NATIVE_ROOT/scripts"
    printf '#!/bin/sh\necho booted-udid\n' >"$NATIVE_ROOT/scripts/setup-ios.sh"
    chmod +x "$NATIVE_ROOT/scripts/setup-ios.sh"
    rm -f "$BUILD_DIR/booted-simulator"
    build_test_plan() { return 0; }
    simctl_bounded() { return 0; }
    ios_sim_forget_hardware_keyboard() { return 0; }
    ios_sim_preset_keyboard_introduction() { [[ "$CASE" != keyboard-preset-fails ]]; }
    bound_wallpaper_cache() { return 0; }
    # each try names its time limit
    ios_sim_quiet_keyboard_introduction() {
      echo "spawn $SIMCTL_SECONDS" >>"$BUILD_DIR/keyboard-tries"
      [[ "$CASE" != keyboard-spawn-fails ]]
    }
    report_test_counts() { return 0; }
    project_xcodebuild() { cat "$BUILD_DIR/booted-simulator" 2>/dev/null || echo "no simulator file"; }
    run_test_plan UI
    ;;
  shard-1 | shard-2 | shard-1-of-3)
    # SlowTests and SlowerTests are listed in the table, NewTests is not; Late, Mid and Small get the table's times too
    IOS_DIR="$BUILD_DIR/shard-ios"
    mkdir -p "$IOS_DIR/NgTermUITests"
    printf 'final class %s: XCTestCase {}\n' SlowerTests SlowTests NewTests LateTests MidTests SmallTests \
      >"$IOS_DIR/NgTermUITests/All.swift"
    UI_CLASS_SECONDS="
SlowerTests 500
SlowTests 400
MidTests 200
LateTests 150
SmallTests 50
"
    UI_CLASS_DEFAULT_SECONDS=60
    # as macOS awk does: a -v value with a newline in it is an error
    awk() {
      local arg previous=""
      for arg; do
        if [[ "$previous" == -v && "$arg" == *$'\n'* ]]; then
          echo "awk: newline in string" >&2
          return 2
        fi
        previous="$arg"
      done
      command awk "$@"
    }
    case "$4" in
      shard-1) UI_SHARD=1/2 ;;
      shard-2) UI_SHARD=2/2 ;;
      shard-1-of-3) UI_SHARD=1/3 ;;
    esac
    ui_shard_options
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
  bash "$work/run.sh" "$work/functions.sh" "$source_root/mobile/ios" "$work/build" "$1" "$work/run-test-plan.sh"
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
# off CI, though the lint workflow runs this on CI
(unset GITHUB_ACTIONS && cd "$source_root" && run idle) >"$work/out" 2>"$work/err" || status=$?
check "idle waits that timed out do not fail the UI plan" test "$status" -eq 0
check "idle waits that timed out are counted per test" \
  grep -q 'timed out 2 times.*testA\]: 2' <(tr '\n' ' ' <"$work/err")
check "the watcher reads the file that names the simulator under test" \
  grep -qE -- "--simulator-file $work/build/booted-simulator( |$)" "$work/build/watcher-args"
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
status=0
out="$(run booted)" || status=$?
check "the booted simulator is in that file when its run starts" test "$status" -eq 0 -a "$out" = booted-udid
mkdir -p "$work/build"
read -r took _ <<<"$(run stop)"
check "a process that a TERM missed is stopped" test "$took" -lt 10
read -r took pid <<<"$(run stop-ignored)"
check "a process that ignores TERM is killed after 10 s" test "$took" -ge 9 -a "$took" -lt 15
process_gone() { ! ps -p "$1" >/dev/null; }
check "a process that ignores TERM is gone after" process_gone "$pid"
# slowest first, each to the share with less time: Slower (500) to 1, Slow (400) to 2, Mid (200) to 2, Late (150)
# to 1, New (60, not listed) to 2, Small (50) to 1: 700 and 660 s. Name order would give 1 Late, Mid, Slower (850)
# and 2 New, Slow, Small (510)
out="$(run shard-1)"
check "a share runs the classes the split by time gives it" test "$out" = \
  $'-only-testing:NgTermUITests/SlowerTests\n-only-testing:NgTermUITests/LateTests\n-only-testing:NgTermUITests/SmallTests'
out="$(run shard-2)"
check "the last share skips the other shares' classes" test "$out" = \
  $'-skip-testing:NgTermUITests/SlowerTests\n-skip-testing:NgTermUITests/LateTests\n-skip-testing:NgTermUITests/SmallTests'
out="$(run shard-1-of-3)"
check "the slowest class runs alone in a share when that is the shortest" test "$out" = \
  $'-only-testing:NgTermUITests/SlowerTests'
rm -rf "$work/build"
status=0
out="$(run keyboard-spawn-fails 2>"$work/err")" || status=$?
check "a keyboard spawn that fails twice only warns, and the run goes on" \
  test "$status" -eq 0 -a "$out" = booted-udid
check "the keyboard spawn is tried twice, each for 60 s" \
  test "$(cat "$work/build/keyboard-tries")" = $'spawn 60\nspawn 60'
check "the keyboard spawn's failure is named" \
  grep -q "simulator booted-udid keeps the keyboard preferences written before its boot" "$work/err"
rm -rf "$work/build"
status=0
out="$(run keyboard-preset-fails 2>"$work/err")" || status=$?
check "a keyboard preference that can't be written before the boot fails the run before the tests" \
  test "$status" -ne 0 -a -z "$out"
check "that failure is named" grep -q "couldn't write simulator phone's keyboard preferences" "$work/err"
rm -rf "$work/build"
status=0
out="$(run booted)" || status=$?
check "a keyboard spawn that works is tried once" test "$(cat "$work/build/keyboard-tries")" = "spawn 60"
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
