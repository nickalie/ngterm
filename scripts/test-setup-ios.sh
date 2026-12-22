#!/usr/bin/env bash
# Tests of scripts/setup-ios.sh's boot helpers on a fake simctl and a fake top: PosterBoard's wallpaper work turned off
# and the services no test uses disabled in a shut-down simulator before its boot, the wait for an idle Mac after a boot, and which boots get that wait. Runs
# on any host (GNU or BSD tools).
set -euo pipefail

source_root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work:?}"' EXIT

sed -n '/^# Whether this run booted the simulator/,/^XCODE_ADVICE=/p' "$source_root/scripts/setup-ios.sh" |
  sed '$d' >"$work/functions.sh"
markers_moved() {
  echo "FAIL: the markers of setup-ios.sh moved (\"# Whether this run booted the simulator\" .. \"XCODE_ADVICE=\"): $*" >&2
  exit 1
}
for need in '^BOOTED_HERE=0$' '^skip_wallpaper_work()' '^host_cpu_idle()' '^settle_after_boot()' '^ready_simulator()'; do
  grep -q "$need" "$work/functions.sh" || markers_moved "the extracted helpers do not hold $need"
done
! grep -q '^if ((CHECK))' "$work/functions.sh" || markers_moved "the extracted helpers run on into the main part"

failures=0
fail() {
  echo "FAIL: $*" >&2
  failures=$((failures + 1))
}

# runs $1 in a shell with the helpers and the fakes: the fake simctl lists file $LISTING, or fails without one; the
# fake top gives the idle percentages of file $IDLE
run() {
  ROOT="$source_root" bash -c '
    set -euo pipefail
    NATIVE_ROOT="$ROOT"
    source "$1"
    SIMCTL_SECONDS=1
    RUNTIME_ID=com.apple.CoreSimulator.SimRuntime.iOS-27-0
    simctl_bounded() { [[ "$2 $3" == "list -j" && -n "${LISTING:-}" ]] && cat "$LISTING"; }
    # one idle percentage per call, from the file IDLE (its last line again when it runs out)
    top() {
      local idle
      idle="$(sed -n 1p "$IDLE")"
      [[ "$(wc -l <"$IDLE")" -le 1 ]] || { tail -n +2 "$IDLE" >"$IDLE.next" && mv "$IDLE.next" "$IDLE"; }
      sleep "${TOP_SECONDS:-0}"
      printf "Processes: 1 total\nCPU usage: 1.0%% user, 2.0%% sys, 0.00%% idle\n"
      printf "Processes: 1 total\nCPU usage: 10.5%% user, 4.25%% sys, %s%% idle\n" "$idle"
    }
    eval "$2"
  ' run "$work/functions.sh" "$1"
}

# simctl's listing with the simulator $2 in state $1, and another one
listing() {
  mkdir -p "$work/devices/$2/data" "$work/devices/OTHER/data"
  cat <<EOF
{"devicetypes": [
  {"identifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-17", "modelIdentifier": "iPhone18,3"},
  {"identifier": "com.apple.CoreSimulator.SimDeviceType.iPad-A16", "modelIdentifier": "iPad15,7"}],
 "runtimes": [{"identifier": "com.apple.CoreSimulator.SimRuntime.iOS-26-0", "buildversion": "23A1"},
  {"identifier": "com.apple.CoreSimulator.SimRuntime.iOS-27-0", "buildversion": "24A434"}],
 "devices": {"com.apple.CoreSimulator.SimRuntime.iOS-27-0": [
  {"name": "ngterm-tablet", "udid": "OTHER", "state": "Shutdown", "dataPath": "$work/devices/OTHER/data",
   "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-17"},
  {"name": "ngterm-tablet", "udid": "$2", "state": "$1", "dataPath": "$work/devices/$2/data",
   "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPad-A16"}]}}
EOF
}

prefs() { echo "$work/devices/$1/data/Library/Preferences/com.apple.PosterBoard$2.plist"; }
plist() {
  python3 -I -c 'import plistlib, sys
with open(sys.argv[1], "rb") as f: print(sorted(plistlib.load(f).items()))' "$1"
}

# a shut-down simulator gets PosterBoard's switch and the state its migration would stash, and no other one does
listing Shutdown A >"$work/a.json"
out="$(LISTING="$work/a.json" run 'skip_wallpaper_work ngterm-tablet A' 2>&1)"
expected="[('KEYNOTE_MODE', True), ('PBF_RESET_FILE_PROTECTIONS', False), ('SnapshotsBuildVersion', '24A434'),"
expected+=" ('StashedDeviceType', 'iPad15,7')]"
[[ "$(plist "$(prefs A .unprotectedUserDefaults)")" == "$expected" ]] ||
  fail "the switch and the stash are in the unprotected defaults: $(plist "$(prefs A .unprotectedUserDefaults)")"
[[ "$(plist "$(prefs A "")")" == "[('stashedBuildVersionString', '24A434')]" ]] || fail "the build is stashed"
[[ "$out" == "simulator ngterm-tablet (A): no wallpaper work (KEYNOTE_MODE, stashed build 24A434, device type iPad15,7)" ]] ||
  fail "what was set is said: $out"
[[ ! -e "$work/devices/OTHER/data/Library" ]] || fail "another simulator is left as it is"

# a file there keeps its other keys, and one that holds the values already is not written again
python3 -I -c 'import plistlib, sys
with open(sys.argv[1], "wb") as f: plistlib.dump({"Other": 7, "stashedBuildVersionString": "old"}, f)' "$(prefs A "")"
touch -t 202001010000 "$(prefs A .unprotectedUserDefaults)"
LISTING="$work/a.json" run 'skip_wallpaper_work ngterm-tablet A' 2>/dev/null
[[ "$(plist "$(prefs A "")")" == "[('Other', 7), ('stashedBuildVersionString', '24A434')]" ]] ||
  fail "a file keeps its other keys: $(plist "$(prefs A "")")"
year="$(python3 -I -c 'import os, sys, time; print(time.localtime(os.path.getmtime(sys.argv[1])).tm_year)' \
  "$(prefs A .unprotectedUserDefaults)")"
[[ "$year" == 2020 ]] || fail "a file that holds the values is not written"

# a simulator that is up is left as it is, and says nothing
listing Booted B >"$work/b.json"
out="$(LISTING="$work/b.json" run 'skip_wallpaper_work ngterm-tablet B' 2>&1)"
[[ ! -e "$work/devices/B/data/Library" && -z "$out" ]] || fail "a booted simulator is left as it is: $out"

# a listing that fails, or one without the simulator, only warns, and the boot goes on
for case in "" "$work/b.json"; do
  out="$(LISTING="$case" run 'skip_wallpaper_work ngterm-tablet C; echo went-on' 2>&1)"
  [[ "$out" == *"ngterm-tablet (C): couldn't turn off its wallpaper work; it boots with it"*went-on ]] ||
    fail "a failed listing warns (${case:-no listing}): $out"
done

# before a boot, each quiet service is disabled in launchd's overrides, and the other entries stay
overrides="$work/launchd/com.apple.CoreSimulator.SimDevice.A/disabled.plist"
mkdir -p "$(dirname "$overrides")"
python3 -I -c 'import plistlib, sys
with open(sys.argv[1], "wb") as f: plistlib.dump({"com.apple.other": False, "com.apple.newsd": False}, f)' "$overrides"
printf '# a comment\n\ncom.apple.chronod\ncom.apple.newsd\n' >"$work/services"
out="$(SIM_LAUNCHD_ROOT="$work/launchd" QUIET_SERVICES_FILE="$work/services" run \
  'disable_services_before_boot ngterm-tablet A' 2>&1)"
[[ "$(plist "$overrides")" == \
  "[('com.apple.chronod', True), ('com.apple.newsd', True), ('com.apple.other', False)]" ]] ||
  fail "the quiet services are disabled: $(plist "$overrides")"
[[ "$out" == "simulator ngterm-tablet (A): boots without 2 services no test uses" ]] || fail "it says how many: $out"

# overrides that can't be written, or no list of services, only warn, and the boot goes on
printf 'not a plist' >"$overrides"
for services in "$work/services" "$work/missing"; do
  out="$(SIM_LAUNCHD_ROOT="$work/launchd" QUIET_SERVICES_FILE="$services" run \
    'disable_services_before_boot ngterm-tablet A; echo went-on' 2>&1)"
  [[ "$out" == *"(A): couldn't disable its services; it boots with them"*went-on ]] || fail "it warns: $out"
done

# after a boot, only the quiet services that run are stopped
# shellcheck disable=SC2016 # expanded by the inner shell
out="$(QUIET_SERVICES_FILE="$work/services" CALLS="$work/calls" run '
  simctl_bounded() {
    shift 3
    [[ "$*" != "launchctl list" ]] || { printf "PID\tStatus\tLabel\n12\t0\tcom.apple.newsd\n-\t0\tcom.apple.chronod\n9\t0\tcom.apple.x\n"; return; }
    echo "$*" >>"$CALLS"
  }
  quiet_simulator ngterm-tablet A' 2>&1)"
[[ "$(cat "$work/calls")" == "launchctl disable system/com.apple.newsd"$'\n'"launchctl bootout system/com.apple.newsd" ]] ||
  fail "only a quiet service that runs is stopped: $(cat "$work/calls")"
[[ "$out" == *"ran and were stopped: com.apple.newsd" ]] || fail "what was stopped is said: $out"

# the idle percentage is that of top's second sample
printf '84.21\n' >"$work/idle"
[[ "$(IDLE="$work/idle" run 'host_cpu_idle')" == 84 ]] || fail "host_cpu_idle reads the second sample"

# the wait ends once the Mac stays idle, and a busy sample starts the quiet time again
printf '5\n70\n20\n60\n' >"$work/idle"
out="$(IDLE="$work/idle" TOP_SECONDS=1 run \
  'IDLE_PERCENT=50 IDLE_QUIET_SECONDS=2 IDLE_LIMIT_SECONDS=60 settle_after_boot ngterm-tablet A' 2>&1)"
[[ "$out" =~ "the Mac settled in "[0-9]+" s (idle %: 5 70 20 60"( 60)+")"$ ]] || fail "the wait ends after the quiet time: $out"

# a wait that runs out says so, and the run goes on
printf '10\n' >"$work/idle"
out="$(IDLE="$work/idle" TOP_SECONDS=1 run \
  'IDLE_PERCENT=50 IDLE_QUIET_SECONDS=0 IDLE_LIMIT_SECONDS=2 settle_after_boot ngterm-tablet A; echo went-on' 2>&1)"
newline=$'\n'
[[ "$out" =~ "did not settle in 2 s; the run goes on (idle %: 10"( 10)*")$newline"went-on$ ]] ||
  fail "a wait that runs out goes on: $out"

# a top that gives no percentage (Linux's) ends the wait at once, and the run goes on
out="$(IDLE=/nonexistent run \
  'top() { echo garbage; }; IDLE_PERCENT=50 IDLE_QUIET_SECONDS=0 IDLE_LIMIT_SECONDS=60 settle_after_boot x A' 2>&1)"
[[ "$out" == "simulator x (A): can't read the Mac's CPU idle from top; no wait for it" ]] ||
  fail "an unreadable top ends the wait: $out"

# a later unreadable sample counts as busy; a 3 s limit always reads it, as SECONDS counts whole seconds
printf '5\nx\n' >"$work/idle"
out="$(IDLE="$work/idle" TOP_SECONDS=1 run \
  'IDLE_PERCENT=50 IDLE_QUIET_SECONDS=0 IDLE_LIMIT_SECONDS=3 settle_after_boot x A' 2>&1)"
[[ "$out" =~ ^"simulator x (A): the Mac did not settle in 3 s; the run goes on (idle %: 5 0"( 0)*")"$ ]] ||
  fail "a later unreadable sample is busy: $out"

# ready_simulator on fakes of the steps around the boot: the simulator starts in state $1, and the boot call works
# when $2 is 1; `bootstatus -b` boots it in each case. Prints the UDID that it prints, then the steps in their order.
ready() {
  printf '%s\n' "$1" >"$work/state"
  : >"$work/steps"
  # shellcheck disable=SC2016 # expanded by the inner shell
  udid="$(STATE="$work/state" STEPS="$work/steps" BOOT_WORKS="$2" run '
    IOS_SIM_PHONE_NAME=ngterm-phone IOS_SIM_TABLET_NAME=ngterm-tablet IOS_SIM_PHONE=phone IOS_SIM_TABLET=tablet
    BOOT_SECONDS=1 COULD_NOT=()
    step() { echo "$1" >>"$STEPS"; }
    find_xcode() { echo /xcode; }
    wait_for_simulator_service() { :; }
    runtime_installed() { :; }
    ensure_simulator() { :; }
    simulator_udid() { echo "U${2:+ $(cat "$STATE")}"; }
    boot_steps() { cat; }
    skip_wallpaper_work() { step wallpaper; }
    disable_services_before_boot() { step disable; }
    quiet_simulator() { step quiet; }
    settle_after_boot() { step settle; }
    simctl_bounded() {
      case "$2" in
        boot) step boot; ((BOOT_WORKS)) && echo Booted >"$STATE" ;;
        bootstatus) step bootstatus; echo Booted >"$STATE" ;;
      esac
    }
    ready_simulator ngterm-tablet' 2>/dev/null)"
  echo "$udid: $(tr '\n' ' ' <"$work/steps")"
}

# a boot of a shut-down simulator turns off the wallpaper work and the services first, and the Mac settles after it
out="$(ready Shutdown 1)"
[[ "$out" == "U: wallpaper disable boot bootstatus quiet settle " ]] || fail "a boot settles after it: $out"
# a boot call that fails while bootstatus boots the simulator still settles
out="$(ready Shutdown 0)"
[[ "$out" == "U: wallpaper disable boot bootstatus quiet settle " ]] || fail "a boot by bootstatus settles: $out"
# a simulator that is up already does not wait
out="$(ready Booted 0)"
[[ "$out" == "U: wallpaper boot bootstatus quiet " ]] || fail "a simulator that is up does not settle: $out"

if ((failures)); then
  echo "test-setup-ios.sh: $failures failed" >&2
  exit 1
fi
echo "test-setup-ios.sh: all passed"
