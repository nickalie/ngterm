#!/usr/bin/env bash
# The mobile core's end-to-end test (crates/ngterm-mobile/tests/headless_e2e.rs) against a real ngterm-headless: builds
# ngterm-headless, ngtermctl and ngterm-session, stages them (scripts/stage.sh) into a scratch directory (Usage says where
# it is made), and runs the ignored test with the stage in MOBILE_E2E_STAGE and the scratch directory in
# MOBILE_E2E_WORK. The test starts its own instance in a private state dir there, behind an unprivileged sshd on
# 127.0.0.1, and reaps it when it returns or panics. When it dies without unwinding (Ctrl-C, a timeout's signal), this
# script's exit trap reaps the same private namespace through that namespace's own session server and stops the
# instance and sshd by the pids they recorded. The scratch directory is removed after a pass or a skip and kept after a
# failure (its logs: headless.log, sshd/sshd.log). Its agent chat case runs a fake agent on the system's python3
# (crates/ngterm-mobile/tests/support/fake_agent.py), its files under agent/ there. The same test binary's second test
# types into a session of a Mac running upstream agterm: the conformance suite's stand-in
# (conformance/agterm_conformance/fake_agterm.py, on the system's python3) behind a second sshd, under agterm/ there.
# Its third test has one machine that runs both apps (a second private instance with a stand-in agterm beside it, under
# b/ there, behind a third sshd) and a server that views it (a third private instance with an ssh of its own, under v/):
# the phone lists the sessions of both apps, and the server lists and attaches them with ngtermctl live tree and attach.
# The catalog test's instance restores a seeded saved state from a directory of its own, under c/ there.
#
# The build and stage keep the caller's NGTERM_* build overrides (NGTERM_VENDOR, NGTERM_GHOSTTY_VT_PREFIX); the tests,
# and so the instances and sshd they start, run with every NGTERM_* stripped, so nothing they start can reach an ngterm
# the script was started from. Linux only. Without sshd the test skips with a reason (and the script says "skipped",
# not "passed"), unless CI is set: there it fails.
#
# --coverage DIR: the headless app's e2e line coverage (docs/plans/20261112-e2e-coverage-90.md). The three programs
# are built instrumented (cargo llvm-cov show-env, in cargo-llvm-cov's target dir, llvm-cov-target) and staged from
# there; the tests themselves are built as usual, so only what the staged programs run is measured, never the test
# processes' own code. Every process they start from the build writes its profile, pooled per binary
# (LLVM_PROFILE_FILE, `%4m`), into llvm-cov-target/headless-e2e/, emptied first. Besides the mobile e2e, the headless
# app's other e2e run on the same build: ngterm-headless's integration tests and ngterm-session's e2e test, which take
# the build's programs in place of cargo's own through E2E_BIN_DIR. A process the tests leave behind still writes its
# profile when it ends (a session server ends by itself after its idle grace, past its test's return), and a profile
# read while it is written is corrupt, so the report waits until no process that carries the pool's LLVM_PROFILE_FILE
# runs; one still running after MOBILE_E2E_WRITER_WAIT seconds (default 60) is named and no report is made. Then
# agterm_conformance/code_coverage.py e2e --app headless --platform linux reads the profiles against the build's
# programs, checked to be the stage's byte for byte, into DIR: lcov.info, lcov-measured.info, summary.json and
# summary.md (the total line %, its distance to 90%, the share the e2e-coverage markers exclude, per crate), which
# conformance/tools/check_coverage.py holds against conformance/coverage/e2e-floor-headless-linux.txt. Every test runs even when one fails. Needs cargo-llvm-cov, the
# toolchain's llvm-tools and Python 3.11+ ($PYTHON when set, else the first of python3, python, python3.13,
# python3.12, python3.11 that can import tomllib; checked before the build).
#
# Usage: scripts/test-mobile-e2e.sh [--profile debug|release] [--coverage DIR]   (default: debug)
#   The scratch directory holds the private control sockets, so its path must leave them inside the 103 bytes every
#   Unix takes. It is made in cargo's target dir when that is short enough, else in $TMPDIR when that is, else in
#   /tmp. MOBILE_E2E_WORK_ROOT overrides where it is made; one too long is refused before the build.
# Exit 0: passed (or skipped); 1: a test failed (with --coverage, its report is still written) or bad arguments; 2 with
# --coverage: no report could be made (no profile, a stage that is not the instrumented build, a process of the run
# that would not end) or the instrumented build failed; any other: a plain run's build or stage failed, with that command's status.
set -euo pipefail

# shellcheck source=lib/native.sh
source "$(dirname "$0")/lib/native.sh"

usage() { die "usage: scripts/test-mobile-e2e.sh [--profile debug|release] [--coverage DIR]"; }

PROFILE=debug
COVERAGE=""
while (($#)); do
  case "$1" in
    --profile)
      (($# >= 2)) && [[ "$2" == debug || "$2" == release ]] || usage
      PROFILE="$2"
      shift 2
      ;;
    --coverage)
      (($# >= 2)) && [[ -n "$2" ]] || usage
      COVERAGE="$2"
      shift 2
      ;;
    *) usage ;;
  esac
done
[[ "$(host_os)" == linux ]] || die "the mobile e2e test runs on Linux"

if [[ -n "$COVERAGE" ]]; then
  mkdir -p "$COVERAGE"
  COVERAGE="$(cd "$COVERAGE" && pwd)"
fi
cd "$NATIVE_ROOT"
TARGET="${CARGO_TARGET_DIR:-$NATIVE_ROOT/target}"
mkdir -p "$TARGET"
TARGET="$(cd "$TARGET" && pwd)"
release=()
[[ "$PROFILE" == debug ]] || release=(--release)

# The longest Unix socket path the tests make is the scratch directory (ROOT/me2e.XXXXXX) and the both-apps
# machine's control socket under it; macOS's sun_path holds 104 bytes with the NUL
SOCKET_TAIL="/me2e.XXXXXX/b/s/ngterm.sock"
socket_fits() {
  # sun_path counts bytes, and ${#1} counts characters in a UTF-8 locale
  local LC_ALL=C
  ((${#1} + ${#SOCKET_TAIL} <= 103))
}
if [[ -n "${MOBILE_E2E_WORK_ROOT:-}" ]]; then
  mkdir -p "$MOBILE_E2E_WORK_ROOT"
  ROOT="$(cd "$MOBILE_E2E_WORK_ROOT" && pwd)"
  socket_fits "$ROOT" ||
    die "mobile e2e: MOBILE_E2E_WORK_ROOT is too long for the control socket ($ROOT$SOCKET_TAIL): give a shorter path"
elif socket_fits "$TARGET"; then
  ROOT="$TARGET"
elif [[ -n "${TMPDIR:-}" && -d "$TMPDIR" ]] && socket_fits "$(cd "$TMPDIR" && pwd)"; then
  ROOT="$(cd "$TMPDIR" && pwd)"
else
  ROOT=/tmp
fi

python=""
if [[ -n "$COVERAGE" ]]; then
  if [[ -n "${PYTHON:-}" ]]; then
    "$PYTHON" -c 'import tomllib' >/dev/null 2>&1 || {
      echo "mobile e2e: PYTHON=$PYTHON cannot import tomllib (Python 3.11+ required)" >&2
      exit 2
    }
    python="$PYTHON"
  else
    for candidate in python3 python python3.13 python3.12 python3.11; do
      if "$candidate" -c 'import tomllib' >/dev/null 2>&1; then
        python="$candidate"
        break
      fi
    done
    [[ -n "$python" ]] || {
      echo "mobile e2e: Python 3.11+ with tomllib is required for --coverage (set PYTHON)" >&2
      exit 2
    }
  fi
fi

# --coverage: the instrumented build's own target dir (cargo-llvm-cov's, as run-linux.sh --coverage uses), its programs
# under BUILT, and the pool the processes started from them write their profiles into
COV_TARGET="$TARGET/llvm-cov-target"
BUILT="$TARGET/$PROFILE"
PROFILES=""
# COMMAND... in the instrumented build's environment (cargo llvm-cov show-env: its rustc wrapper adds
# -C instrument-coverage and cfg(coverage); the report finds the toolchain's llvm-tools through it)
instrumented() (
  export CARGO_TARGET_DIR="$COV_TARGET"
  eval "$(cargo llvm-cov show-env --sh)"
  "$@"
)
if [[ -n "$COVERAGE" ]]; then
  BUILT="$COV_TARGET/$PROFILE"
  PROFILES="$COV_TARGET/headless-e2e"
  if ! instrumented cargo build "${release[@]}" -p ngterm-headless -p ngterm-ctl -p ngterm-session; then
    echo "mobile e2e: the instrumented build failed" >&2
    exit 2
  fi
  rm -rf "$PROFILES"
  mkdir -p "$PROFILES"
else
  cargo build "${release[@]}" -p ngterm-headless -p ngterm-ctl -p ngterm-session
fi

WORK="$(mktemp -d "$ROOT/me2e.XXXXXX")"
# the test runs from its crate's directory: hand it absolute paths
WORK="$(cd "$WORK" && pwd)"

# What the tests leave running when they die without unwinding: every session of each instance's private namespace,
# ended through that namespace's own server (which then goes after its idle grace), and the instances and sshds, by
# the pids they recorded and only while those pids still run this run's binary or config.
reap() {
  local user
  user="$(id -un)"
  local session="$WORK/stage/bin/ngterm-session" root pid names
  # the first test's instance, the catalog test's seeded one, the machine that runs both apps and the server that
  # views it
  for root in "$WORK" "$WORK/c" "$WORK/b" "$WORK/v"; do
    local private=(env -i "NGTERM_STATE_DIR=$root/s" "HOME=$root/home" "PATH=$WORK/stage/bin:/usr/bin:/bin"
      "USER=$user" "LOGNAME=$user" LANG=C.UTF-8)
    # an instrumented session client's profile goes to the pool, not to a default.profraw in the checkout
    [[ -z "$PROFILES" ]] || private+=("LLVM_PROFILE_FILE=$PROFILES/headless-%4m.profraw")
    if [[ -s "$root/live-dir" && -x "$session" ]]; then
      private+=("NGTERM_LIVE_DIR=$(<"$root/live-dir")")
      names="$("${private[@]}" "$session" list --short 2>/dev/null || true)"
      # shellcheck disable=SC2086 # one session name per word
      [[ -z "$names" ]] || "${private[@]}" "$session" kill --force $names >/dev/null 2>&1 || true
    fi
    if [[ -s "$root/headless.pid" ]]; then
      pid="$(<"$root/headless.pid")"
      if [[ "$(readlink -f "/proc/$pid/exe" 2>/dev/null)" == "$(readlink -f "$WORK/stage/bin/ngterm-headless")" ]]; then
        kill -TERM "$pid" 2>/dev/null || true
      fi
    fi
  done
  # the machine's sshd, the seeded machine's, the stand-in agterm Mac's and the both-apps machine's
  local sshd
  for sshd in "$WORK/sshd" "$WORK/c/sshd" "$WORK/agterm/sshd" "$WORK/b/sshd"; do
    [[ -s "$sshd/sshd.pid" ]] || continue
    pid="$(<"$sshd/sshd.pid")"
    if tr '\0' ' ' 2>/dev/null <"/proc/$pid/cmdline" | grep -qF "$sshd/sshd_config"; then
      kill -TERM "$pid" 2>/dev/null || true
    fi
  done
}
on_exit() {
  local status=$?
  reap
  if ((status == 0)); then
    rm -rf "${WORK:?}"
  else
    echo "→ mobile e2e failed; its scratch directory is kept: $WORK" >&2
  fi
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

stage_target="$TARGET"
[[ -z "$COVERAGE" ]] || stage_target="$COV_TARGET"
CARGO_TARGET_DIR="$stage_target" scripts/stage.sh "$WORK/stage" --profile "$PROFILE"

# the tests, and everything they start, get no NGTERM_* of the caller's; under --coverage the pooled profile and the
# instrumented build's programs
strip=()
while IFS='=' read -r name _; do
  strip+=(-u "$name")
done < <(env | grep -E '^NGTERM_[A-Za-z0-9_]*=' || true)
measured=()
[[ -z "$COVERAGE" ]] || measured=("LLVM_PROFILE_FILE=$PROFILES/headless-%4m.profraw" "E2E_BIN_DIR=$BUILT")
run_tests() {
  env "${strip[@]}" ${measured[@]+"${measured[@]}"} MOBILE_E2E_STAGE="$WORK/stage" MOBILE_E2E_WORK="$WORK" \
    cargo test "${release[@]}" "$@"
}

if [[ -z "$COVERAGE" ]]; then
  run_tests -p ngterm-mobile --test headless_e2e -- --ignored --nocapture || exit 1
  if [[ -e "$WORK/skipped" ]]; then
    echo "→ mobile e2e skipped: no sshd on this machine" >&2
  else
    echo "→ mobile e2e passed" >&2
  fi
  exit 0
fi

# --coverage: every e2e of the headless app, each run even when another failed, then the report
status=0
if run_tests -p ngterm-mobile --test headless_e2e -- --ignored --nocapture; then
  if [[ -e "$WORK/skipped" ]]; then
    echo "→ mobile e2e skipped: no sshd on this machine" >&2
  else
    echo "→ mobile e2e passed" >&2
  fi
else
  status=1
fi
headless_tests=()
for test in crates/ngterm-headless/tests/*.rs; do
  name="$(basename "$test" .rs)"
  headless_tests+=(--test "$name")
done
run_tests -p ngterm-headless --no-fail-fast "${headless_tests[@]}" || status=1
run_tests -p ngterm-session --test e2e || status=1

# The processes still running that carry the pool's LLVM_PROFILE_FILE, one pid per line
pool_writers() {
  local entry
  for entry in /proc/[0-9]*; do
    grep -qzxF "LLVM_PROFILE_FILE=$PROFILES/headless-%4m.profraw" "$entry/environ" 2>/dev/null && echo "${entry#/proc/}"
  done
  return 0
}
writer_wait="${MOBILE_E2E_WRITER_WAIT:-60}"
deadline=$((SECONDS + writer_wait))
while writers="$(pool_writers)" && [[ -n "$writers" ]]; do
  if ((SECONDS >= deadline)); then
    echo "mobile e2e: processes of the run still run after ${writer_wait}s and would write into the profile pool; no report is read from it:" >&2
    for pid in $writers; do
      echo "  $pid $({ tr '\0' ' ' <"/proc/$pid/cmdline"; } 2>/dev/null)" >&2
    done
    exit 2
  fi
  sleep 0.2
done

if ! PYTHONPATH="$NATIVE_ROOT/conformance" instrumented "$python" -m agterm_conformance.code_coverage e2e \
  --app headless --platform linux --profiles "$PROFILES" --release-dir "$BUILT" --stage-bin "$WORK/stage/bin" \
  --repo "$NATIVE_ROOT" --out "$COVERAGE" >/dev/null; then
  echo "mobile e2e: no coverage report could be made from the run's profiles" >&2
  exit 2
fi
echo "→ headless e2e coverage: $COVERAGE/summary.md" >&2
if ((status != 0)); then
  echo "mobile e2e: a test failed (the coverage report is written)" >&2
  exit "$status"
fi
