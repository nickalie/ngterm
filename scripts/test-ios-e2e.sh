#!/usr/bin/env bash
# The iOS app's end-to-end UI tests (mobile/ios/NgTermUITests, those that take a machine: the *OnAMachineTests) on a
# pinned simulator, through the app's real core, against a real machine: a private ngterm-headless behind a private,
# unprivileged sshd on the Mac's 127.0.0.1, which the simulator reaches as the Mac's own loopback. The iOS sibling of
# scripts/test-android-e2e.sh, and on the Mac only.
#
# It takes the iOS build lock for the whole run, as scripts/build-ios.sh does (one xcodebuild at a time on a Mac), and
# runs build-ios.sh's build under it. It builds ngterm-headless, ngtermctl and ngterm-session, stages them
# (scripts/stage.sh) into a scratch directory (in cargo's target dir, else $TMPDIR or /tmp: see below), starts the
# instance in a private state dir and home there (every NGTERM_* stripped, so nothing it starts can reach an ngterm the
# script was started from), makes a throwaway host key and a client key under a throwaway passphrase, installs the app
# anew on the simulator (the app removed, the simulator's keychain reset: a test signs in as from a fresh install), and
# runs each test with the machine in the test runner's environment (TEST_RUNNER_IOS_E2E_*: host, port, user, the client
# key's file, its passphrase, its fingerprint and the machine's home). The machine's PATH also holds `e2e-claude`, the
# mobile e2e's stand-in Claude Code in its standalone form (crates/ngterm-mobile/tests/support/fake_agent.py
# --standalone), which a test starts in a session's shell as a person starts Claude Code, and `e2e-clip-read`, which
# reads the clipboard once with OSC 52 and prints the answer. Each test runs with the app allowed to read another app's copy in the simulator (its
# pasteboard row in the simulator's TCC.db, put back after the test and on any exit).
#
# With --seed-pages, the instance starts from a saved window that holds a file page session, a web page session and a
# terminal session, as a desktop ngterm saves them: a headless machine cannot open a page itself. A test that makes the
# file hold-catalog in the scratch directory holds the next catalog stream that ssh opens for HOLD_CATALOG_SECONDS
# before it starts, as a slow link does, so the app shows its catalog as connecting; the hold takes the file away.
#
# On exit it stops the instance and sshd by the pids they recorded, ends every session of the private namespace through
# that namespace's own session server, removes the namespace's directory once no server of it runs, and removes the
# launchd jobs that its servers killed with SIGKILL left (the gone test kills one). The scratch directory is removed after a
# pass and kept after a failure (headless.log, sshd/sshd.log). With --evidence DIR, each test's result bundle summary
# and attachments (screenshots, the log text it read), the instance's log and the *.log files that a test's jobs wrote
# beside it are copied into DIR.
#
# Usage: scripts/test-ios-e2e.sh [--profile release|debug] [--device phone|tablet] [--evidence DIR] [--seed-pages]
#                                [TEST...]
#   --profile  the cargo profile of the app's core (build-ios.sh's; default: release)
#   --device   the pinned simulator (default: phone)
#   --seed-pages  the instance starts with page sessions (above); CatalogOnAMachineTests sets it, and runs alone, since
#                 it stops the instance and ends its session server
#   TEST: a class or Class/method of NgTermUITests (default: LogsOnAMachineTests); a class stands for each of its
#   test methods, in source order, and each method runs on its own after a fresh install. MOBILE_E2E_WORK_ROOT overrides where the scratch directory is made (default: cargo's target dir, or
#   $TMPDIR or /tmp when the private control socket under it would be too long); one too long is refused at the start.
set -euo pipefail

# shellcheck source=lib/native.sh
source "$(dirname "$0")/lib/native.sh" # sources build/pins.env too

usage() {
  die "usage: scripts/test-ios-e2e.sh [--profile release|debug] [--device phone|tablet] [--evidence DIR]" \
    "[--seed-pages] [TEST...]"
}

ARGS=("$@") # for the re-run under the build lock
PROFILE=release
DEVICE=phone
EVIDENCE=
SEED_PAGES=
HOLD_CATALOG_SECONDS=15
TESTS=()
while (($#)); do
  case "$1" in
    --profile)
      (($# >= 2)) && [[ "$2" == debug || "$2" == release ]] || usage
      PROFILE="$2"
      shift 2
      ;;
    --device)
      (($# >= 2)) && [[ "$2" == phone || "$2" == tablet ]] || usage
      DEVICE="$2"
      shift 2
      ;;
    --evidence)
      (($# >= 2)) || usage
      EVIDENCE="$2"
      shift 2
      ;;
    --seed-pages)
      SEED_PAGES=1
      shift
      ;;
    -h | --help | -*) usage ;;
    *)
      TESTS+=("$1")
      shift
      ;;
  esac
done
((${#TESTS[@]})) || TESTS=(LogsOnAMachineTests)
for test in ${TESTS[@]+"${TESTS[@]}"}; do
  if [[ "$test" == CatalogOnAMachineTests || "$test" == CatalogOnAMachineTests/* ]]; then
    ((${#TESTS[@]} == 1)) || die "scripts/test-ios-e2e.sh: CatalogOnAMachineTests runs alone"
    SEED_PAGES=1
  fi
done
# a class stands for each of its test methods, in source order, so that each starts from a fresh install of its own:
# one xcodebuild for the whole class would run its second method on the state the first left
EXPANDED=()
for test in ${TESTS[@]+"${TESTS[@]}"}; do
  source_file="$NATIVE_ROOT/mobile/ios/NgTermUITests/$test.swift"
  if [[ "$test" == */* || ! -f "$source_file" ]]; then
    EXPANDED+=("$test")
    continue
  fi
  methods=()
  while IFS= read -r method; do
    methods+=("$test/$method")
  done < <(sed -nE 's/^[[:space:]]*(@[A-Za-z]+[[:space:]]+)*((internal|public|open|override|final|nonisolated)[[:space:]]+)*func[[:space:]]+(test[A-Za-z0-9_]*)[[:space:]]*\(.*/\4/p' "$source_file")
  ((${#methods[@]})) || die "scripts/test-ios-e2e.sh: $test has no test method"
  EXPANDED+=(${methods[@]+"${methods[@]}"})
done
TESTS=(${EXPANDED[@]+"${EXPANDED[@]}"})
[[ "$(uname -s)" == Darwin ]] || die "scripts/test-ios-e2e.sh: the iOS e2e test runs on macOS (Xcode)"
# the evidence directory is made and resolved now, before anything starts and before the cd below
if [[ -n "$EVIDENCE" ]]; then
  mkdir -p "$EVIDENCE" 2>/dev/null && [[ -w "$EVIDENCE" ]] || die "cannot write the evidence directory $EVIDENCE"
  EVIDENCE="$(cd "$EVIDENCE" && pwd)"
fi

# before the lock, so that a MOBILE_E2E_WORK_ROOT too long for the socket does not wait for it; physical, as /tmp and
# $TMPDIR are links on macOS and the scratch directory's path is its physical one
TARGET="$(cd "$NATIVE_ROOT" && mkdir -p "${CARGO_TARGET_DIR:-target}" && cd "${CARGO_TARGET_DIR:-target}" && pwd -P)"
ROOT="$(e2e_work_root "ios e2e" /ie2e.XXXXXX/s/ngterm.sock "$TARGET")"

# The build lock, as build-ios.sh takes it (its header says why); build-ios.sh, run below with BUILD_IOS_LOCK_HELD
# set, then runs under this run's hold.
take_ios_build_lock test-ios-e2e.sh "$0" ${ARGS[@]+"${ARGS[@]}"}

echo "→ the tests: ${TESTS[*]-}" >&2
cd "$NATIVE_ROOT"
SSHD=
for candidate in "$(command -v sshd 2>/dev/null || true)" /usr/sbin/sshd; do
  [[ -n "$candidate" && -x "$candidate" ]] && SSHD="$candidate" && break
done
[[ -n "$SSHD" ]] || die "no sshd on this Mac"

scripts/build-ios.sh --profile "$PROFILE" build
eval "$(scripts/setup-ios.sh --check)"
cargo build -p ngterm-headless -p ngterm-ctl -p ngterm-session

WORK="$(mktemp -d "$ROOT/ie2e.XXXXXX")"
WORK="$(cd "$WORK" && pwd -P)"
USER_NAME="$(id -un)"
PRIVATE=(env -i "NGTERM_STATE_DIR=$WORK/s" "HOME=$WORK/home" "PATH=$WORK/bin:$WORK/stage/bin:/usr/bin:/bin"
  SHELL=/bin/bash "USER=$USER_NAME" "LOGNAME=$USER_NAME" LANG=en_US.UTF-8)
PORT=
BUILD_DIR="$NATIVE_ROOT/mobile/ios/build"

# whether pid $1 still runs a command line holding $2
runs() {
  [[ -n "$1" ]] && ps -p "$1" -o command= 2>/dev/null | grep -qF -- "$2"
}

# whether the socket $1 is a stale one: a server killed with SIGKILL, as the gone test does, leaves its socket file,
# which then refuses each connect. A server that runs, even a busy or hung one, has the connect queued.
stale_socket() {
  python3 -I -c '
import errno, socket, sys
s = socket.socket(socket.AF_UNIX)
s.settimeout(5)
try:
    s.connect(sys.argv[1])
except OSError as e:
    sys.exit(0 if e.errno in (errno.ECONNREFUSED, errno.ENOENT) else 1)
sys.exit(1)' "$1"
}

# The launchd jobs of namespace $1's servers that do not run (macOS 27 starts each server as a job, labeled with
# com.nickalie.ngterm.session-server, the FNV-1a 64 of the namespace's path and a nonce, ngterm-session's
# server::spawn::job). A server removes its own job as it ends, but a server killed with SIGKILL cannot.
leftover_jobs() {
  local prefix
  prefix="com.nickalie.ngterm.session-server.$(python3 -I -c '
import sys
h = 14695981039346656037
for b in sys.argv[1].encode():
    h = ((h ^ b) * 1099511628211) % (1 << 64)
print(f"{h:016x}")' "$1")."
  launchctl list 2>/dev/null | awk -v prefix="$prefix" '$1 == "-" && index($3, prefix) == 1 { print $3 }'
}

# The instance and sshd, by the pids they recorded and only while those pids still run this run's binary or config;
# the private namespace's live sessions, ended through its own session server, its directory once no server of it
# runs (an empty one stops after its idle grace and removes its socket; the namespace is this run's alone, hashed from
# its private state dir), and the launchd jobs that its killed servers left.
reap() {
  local session="$WORK/stage/bin/ngterm-session" pid names namespace label i
  if [[ -s "$WORK/headless.pid" ]]; then
    pid="$(<"$WORK/headless.pid")"
    if runs "$pid" "$WORK/stage/bin/ngterm-headless"; then
      # a test that stops the instance (SIGSTOP) may end before it lets it go on
      kill -CONT "$pid" 2>/dev/null || true
      kill -TERM "$pid" 2>/dev/null || true
    fi
  fi
  if [[ -s "$WORK/sshd/sshd.pid" ]]; then
    pid="$(<"$WORK/sshd/sshd.pid")"
    if runs "$pid" "$WORK/sshd/sshd_config"; then
      kill -TERM "$pid" 2>/dev/null || true
    fi
  fi
  if [[ -s "$WORK/live-dir" && -x "$session" ]]; then
    namespace="$(<"$WORK/live-dir")"
    names="$("${PRIVATE[@]}" "NGTERM_LIVE_DIR=$namespace" "$session" list --short 2>/dev/null || true)"
    # shellcheck disable=SC2086 # one session name per word
    [[ -z "$names" ]] || "${PRIVATE[@]}" "NGTERM_LIVE_DIR=$namespace" "$session" kill --force $names \
      >/dev/null 2>&1 || true
    # each client restarts the server's idle grace, so the wait watches the socket file and probes it only before and
    # after; the first probe skips the wait for the stale socket of a killed server
    if [[ -e "$namespace/server.sock" ]] && ! stale_socket "$namespace/server.sock"; then
      for ((i = 0; i < 300; i++)); do
        [[ -e "$namespace/server.sock" ]] || break
        sleep 0.1
      done
    fi
    if [[ -e "$namespace/server.sock" ]] && ! stale_socket "$namespace/server.sock"; then
      echo "→ the session server of $namespace is still running; it and the directory are left behind" >&2
    else
      rm -rf "$namespace"
    fi
    while IFS= read -r label; do
      launchctl bootout "gui/$(id -u)/$label" 2>/dev/null ||
        echo "→ cannot remove the launchd job $label of a killed session server" >&2
    done < <(leftover_jobs "$namespace")
  fi
}
# The simulator gives the app nothing of another app's copy, and asks no question, while the app's
# kTCCServicePasteboard row in the simulator's TCC.db is 3, which iOS writes at the app's first read; 2 lets the read
# through, and simctl privacy has no pasteboard service. Each test runs with the row at 2. The row as it was before
# (none, or iOS's) goes back after the test, and on any exit.
TCC_DB=
TCC_WHERE="service = 'kTCCServicePasteboard' and client = 'com.nickalie.ngterm.ios' and client_type = 0"
TCC_ROW=   # the row as it was, as an INSERT statement; empty when there was none
TCC_HELD=  # set while the row is this run's
TCC_OUT=   # what the last tcc_sql printed
TCC_ERROR= # what the last failed tcc_sql said
# How long tcc_sql tries again while the database is locked: tccd keeps TCC.db open in WAL mode and writes it after a
# boot, and a slow simulator can hold the write lock longer than sqlite3's own 5 s wait.
TCC_SECONDS=60
# sqlite3 "$@" on the database, its output in TCC_OUT. A locked database is tried again until TCC_SECONDS; any other
# error ends the tries at once. TCC_ERROR keeps sqlite3's words for the caller's message. Not for $(...): a subshell
# keeps both globals from the caller.
tcc_sql() {
  local deadline=$((SECONDS + TCC_SECONDS))
  TCC_OUT=
  TCC_ERROR=
  while :; do
    if TCC_OUT="$(sqlite3 -bail -cmd '.timeout 5000' "$@" 2>"$WORK/tcc.err")"; then
      return 0
    fi
    TCC_ERROR="$(tr '\n' ' ' <"$WORK/tcc.err")"
    [[ "$TCC_ERROR" == *"database is locked"* ]] || return 1
    ((SECONDS < deadline)) || {
      TCC_ERROR="still locked after ${TCC_SECONDS} s: $TCC_ERROR"
      return 1
    }
    sleep 1
  done
}
pasteboard_allow() {
  [[ -f "$TCC_DB" && -w "$TCC_DB" ]] || die "cannot write the simulator's TCC.db ($TCC_DB)"
  tcc_sql -cmd '.mode insert access' "$TCC_DB" "select * from access where $TCC_WHERE" ||
    die "cannot read the app's pasteboard row in $TCC_DB: $TCC_ERROR"
  TCC_ROW="$TCC_OUT"
  TCC_HELD=1
  tcc_sql "$TCC_DB" "begin immediate; delete from access where $TCC_WHERE;
    insert into access (service, client, client_type, auth_value, auth_reason, auth_version, flags)
    values ('kTCCServicePasteboard', 'com.nickalie.ngterm.ios', 0, 2, 4, 2, 0); commit;" ||
    die "cannot set the app's pasteboard row to 2 in $TCC_DB: $TCC_ERROR"
  tcc_sql "$TCC_DB" "select auth_value from access where $TCC_WHERE" ||
    die "cannot read back the app's pasteboard row in $TCC_DB: $TCC_ERROR"
  [[ "$TCC_OUT" == 2 ]] || die "the app's pasteboard row in $TCC_DB reads '${TCC_OUT}' after the write, not 2"
}
pasteboard_restore() {
  [[ -n "$TCC_HELD" ]] || return 0
  if tcc_sql "$TCC_DB" "begin immediate; delete from access where $TCC_WHERE; $TCC_ROW commit;"; then
    TCC_HELD=
  else
    echo "→ cannot put the app's pasteboard row back in $TCC_DB ($TCC_ERROR); it was: ${TCC_ROW:-none}" >&2
    return 1
  fi
}

on_exit() {
  local status=$?
  pasteboard_restore || true
  reap
  [[ -z "$EVIDENCE" ]] || cp "$WORK"/*.log "$EVIDENCE/" 2>/dev/null || true
  if ((status == 0)); then
    rm -rf "$WORK"
  else
    echo "→ ios e2e failed; its scratch directory is kept: $WORK" >&2
  fi
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

SOCKET="$WORK/s/ngterm.sock"
scripts/stage.sh "$WORK/stage" --profile debug
mkdir -p "$WORK/s" "$WORK/home" "$WORK/sshd" "$WORK/bin" "$WORK/client"
printf '#!/bin/sh\nexec %q -I %q --standalone "$@"\n' "$(command -v python3)" \
  "$NATIVE_ROOT/crates/ngterm-mobile/tests/support/fake_agent.py" >"$WORK/bin/e2e-claude"
chmod 755 "$WORK/bin/e2e-claude"
# a prompt that never wraps: after a resize, readline redraws a wrapped one over the line above it, which a test reads
# (a CI Mac's host name alone is wider than the phone)
echo "export PS1='e2e\$ '" >"$WORK/home/.bash_profile"
# `e2e-clip-read <label>`: one OSC 52 read of the clipboard on the session's terminal, its answer printed as
# R:<label>:<length>:<text> (R:<label>:none:<bytes> when no answer came)
cat >"$WORK/clip-read.py" <<'EOF'
import base64, os, select, sys, termios, time, tty
label = sys.argv[1] if len(sys.argv) > 1 else "r"
fd = os.open("/dev/tty", os.O_RDWR)
old = termios.tcgetattr(fd)
tty.setraw(fd)
buf = b""
try:
    os.write(fd, b"\x1b]52;c;?\x07")
    end = time.monotonic() + 150
    while not buf.endswith((b"\x07", b"\x1b\\")):
        ready, _, _ = select.select([fd], [], [], max(0.0, end - time.monotonic()))
        if not ready:
            break
        buf += os.read(fd, 65536)
finally:
    termios.tcsetattr(fd, termios.TCSADRAIN, old)
reply = buf.decode(errors="replace")
if "\x1b]52;" not in reply:
    print(f"R:{label}:none:{len(buf)}")
else:
    body = reply.split("\x1b]52;", 1)[1].removesuffix("\x07").removesuffix("\x1b\\")
    data = body.split(";", 1)[1] if ";" in body else ""
    text = base64.b64decode(data).decode(errors="replace") if data else ""
    print(f"R:{label}:{len(text)}:{text}")
EOF
printf '#!/bin/sh\nexec %q -I %q "$@"\n' "$(command -v python3)" "$WORK/clip-read.py" >"$WORK/bin/e2e-clip-read"
chmod 755 "$WORK/bin/e2e-clip-read"

# the saved window of --seed-pages (crates/ngterm-mobile/tests/support/catalog.rs seed_pages)
if [[ -n "$SEED_PAGES" ]]; then
  python3 -I - "$WORK/s" "$WORK/home" <<'EOF'
import json, os, sys
state, home = sys.argv[1], sys.argv[2]
window = "11111111-1111-4111-8111-111111111111"
page = os.path.join(state, "page.html")
with open(page, "w") as out:
    out.write("<p>e2e page</p>\n")
def page_session(id, source):
    return {"id": id, "content": "page", "cwd": home, "flagged": False,
            "pages": [{"slot": "session", "source": source}]}
saved = {"version": 1, "workspaces": [
    {"id": "22222222-2222-4222-8222-222222222222", "name": "pages", "sessions": [
        page_session("33333333-3333-4333-8333-333333333333", {"kind": "file", "path": page}),
        page_session("44444444-4444-4444-8444-444444444444", {"kind": "url", "url": "https://example.com/"})]},
    {"id": "55555555-5555-4555-8555-555555555555", "name": "work", "sessions": [
        {"id": "66666666-6666-4666-8666-666666666666", "cwd": home, "flagged": False, "isSplit": False,
         "paneIdentity": "77777777-7777-4777-8777-777777777777"}]}]}
os.makedirs(os.path.join(state, "windows"), exist_ok=True)
with open(os.path.join(state, "windows.json"), "w") as out:
    json.dump({"frontmost": window, "version": 1, "windows": [{"id": window, "isOpen": True, "name": "window 1"}]}, out)
with open(os.path.join(state, "windows", window + ".json"), "w") as out:
    json.dump(saved, out)
EOF
fi

# the instance's live namespace: /tmp/ngterm-live-<FNV-1a 64 of the resolved state dir> (ngterm_core::live)
python3 -I - "$WORK/s" >"$WORK/live-dir" <<'EOF'
import os, sys
h = 14695981039346656037
for b in os.fsencode(os.path.realpath(sys.argv[1])):
    h = ((h ^ b) * 1099511628211) % (1 << 64)
print(f"/tmp/ngterm-live-{h:016x}", end="")
EOF

"${PRIVATE[@]}" "$WORK/stage/bin/ngterm-headless" --skip-agent-setup </dev/null >"$WORK/headless.log" 2>&1 &
echo $! >"$WORK/headless.pid"
for ((i = 0; i < 300; i++)); do
  "${PRIVATE[@]}" "$WORK/stage/bin/ngtermctl" live tree --json --socket "$SOCKET" >/dev/null 2>&1 && break
  ((i < 299)) || die "the private ngterm-headless never answered: $WORK/headless.log"
  sleep 0.1
done

# the client key under a passphrase the test types and then looks for in the log; the key's file is read by the test
# runner, which runs as this user on this Mac
PASSPHRASE="qa-pass-$(python3 -I -c 'import secrets; print(secrets.token_hex(4))')"
ssh-keygen -q -t ed25519 -N '' -C ngterm-e2e-host -f "$WORK/sshd/host_ed25519"
ssh-keygen -q -t ed25519 -N "$PASSPHRASE" -C ngterm-e2e-client -f "$WORK/client/id_ed25519"
FINGERPRINT="$(ssh-keygen -lf "$WORK/client/id_ed25519.pub" | awk '{ print $2 }')"
FINGERPRINT="${FINGERPRINT#SHA256:}"
cp "$WORK/client/id_ed25519.pub" "$WORK/sshd/authorized_keys"
cat >"$WORK/force-command.sh" <<EOF
#!/bin/sh
export NGTERM_STATE_DIR='$WORK/s'
export HOME='$WORK/home'
export PATH='$WORK/bin:$WORK/stage/bin:/usr/bin:/bin'
case "\$SSH_ORIGINAL_COMMAND" in
  *catalog*subscribe*)
    if rm '$WORK/hold-catalog' 2>/dev/null; then
      sleep $HOLD_CATALOG_SECONDS
    fi
    ;;
esac
exec /bin/sh -c "\$SSH_ORIGINAL_COMMAND"
EOF
chmod 755 "$WORK/force-command.sh"

# a free port is taken back from the kernel before sshd binds it, so another process may win it: three tries
for ((try = 0; try < 3; try++)); do
  PORT="$(python3 -I -c '
import socket
one = socket.socket()
one.bind(("127.0.0.1", 0))
print(one.getsockname()[1])')"
  # the account's login shell runs the forced command, reading its startup files from HOME: this machine's
  cat >"$WORK/sshd/sshd_config" <<EOF
ListenAddress 127.0.0.1
Port $PORT
HostKey "$WORK/sshd/host_ed25519"
PidFile "$WORK/sshd/sshd.pid"
AuthorizedKeysFile "${WORK//%/%%}/sshd/authorized_keys"
AuthenticationMethods publickey
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
AllowUsers $USER_NAME
StrictModes no
PermitUserRC no
PermitUserEnvironment no
PermitTTY yes
AllowTcpForwarding no
AllowAgentForwarding no
X11Forwarding no
PrintMotd no
UsePAM no
SetEnv "HOME=$WORK/home"
ForceCommand '$WORK/force-command.sh'
LogLevel VERBOSE
EOF
  env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin "$SSHD" -D -f "$WORK/sshd/sshd_config" -E "$WORK/sshd/sshd.log" \
    </dev/null >/dev/null 2>&1 &
  for ((i = 0; i < 150; i++)); do
    banner="$(python3 -I -c '
import socket, sys
try:
    print(socket.create_connection(("127.0.0.1", int(sys.argv[1])), timeout=2).recv(4).decode(errors="replace"))
except OSError:
    pass' "$PORT")"
    [[ "$banner" == SSH- ]] && break 2
    sleep 0.1
  done
  [[ -s "$WORK/sshd/sshd.pid" ]] && kill -TERM "$(<"$WORK/sshd/sshd.pid")" 2>/dev/null || true
  PORT=
done
[[ -n "$PORT" ]] || die "sshd never answered: $WORK/sshd/sshd.log"

case "$DEVICE" in
  phone) NAME="$IOS_SIM_PHONE_NAME" ;;
  tablet) NAME="$IOS_SIM_TABLET_NAME" ;;
esac

# The environment xcodebuild gets: the caller's, without NGTERM_* and what would forward it into a simulator
# (build-ios.sh's), and with the machine for the test runner.
UNSET_NGTERM=()
while IFS= read -r name; do
  UNSET_NGTERM+=(-u "$name")
done < <(env | sed -nE 's/^((SIMCTL_CHILD_|TEST_RUNNER_)?NGTERM_[A-Za-z0-9_]*)=.*/\1/p')
MACHINE=(TEST_RUNNER_IOS_E2E_HOST=127.0.0.1 "TEST_RUNNER_IOS_E2E_PORT=$PORT" "TEST_RUNNER_IOS_E2E_USER=$USER_NAME"
  "TEST_RUNNER_IOS_E2E_KEY=$WORK/client/id_ed25519" "TEST_RUNNER_IOS_E2E_PASSPHRASE=$PASSPHRASE"
  "TEST_RUNNER_IOS_E2E_FINGERPRINT=$FINGERPRINT" "TEST_RUNNER_IOS_E2E_HOME=$WORK/home")

status=0
# the keyboard as on a new simulator before its first boot here (lib/native.sh): nothing kept of a hardware keyboard.
# Once is enough: the e2e tests type no hardware key, so the simulator stays booted from one test to the next.
ios_sim_forget_hardware_keyboard "$NAME" || die "couldn't clear simulator $NAME's hardware keyboard state"
for test in ${TESTS[@]+"${TESTS[@]}"}; do
  echo "→ $test on $NAME" >&2
  # a fresh install: booted first, so the removal and the keychain reset reach the device; the keyboard's
  # slide-to-type introduction marked as shown (it would cover the keys a test taps)
  UDID="$("$NATIVE_ROOT/scripts/setup-ios.sh" --simulator "$NAME")" ||
    die "the $NAME simulator on iOS $IOS_SIMULATOR_RUNTIME is not ready (see above)"
  TCC_DB="$(simctl_bounded "$SIMCTL_SECONDS" list devices -j | python3 -I -c '
import json, sys
for device in (d for ds in json.load(sys.stdin)["devices"].values() for d in ds):
    if device["udid"] == sys.argv[1]:
        print(device["dataPath"] + "/Library/TCC/TCC.db")' "$UDID")"
  [[ -n "$TCC_DB" ]] || die "simctl names no data directory for $NAME ($UDID)"
  ios_sim_quiet_keyboard_introduction "$UDID"
  simctl_bounded "$SIMCTL_SECONDS" uninstall "$UDID" com.nickalie.ngterm.ios 2>/dev/null || true
  simctl_bounded "$SIMCTL_SECONDS" keychain "$UDID" reset
  pasteboard_allow
  bundle="$BUILD_DIR/e2e-${test//\//-}-$DEVICE.xcresult"
  rm -rf "$bundle"
  # this build goes into the products that build-ios.sh's test plans share: its record of their last build is void
  rm -f "${BUILD_DIR:?}/built-tree"
  env ${UNSET_NGTERM[@]+"${UNSET_NGTERM[@]}"} "${MACHINE[@]}" caffeinate -is xcodebuild test \
    -project mobile/ios/NgTerm.xcodeproj -derivedDataPath "$BUILD_DIR/DerivedData" \
    -onlyUsePackageVersionsFromResolvedFile -scheme NgTerm -configuration Debug -testPlan UI \
    -destination "id=$UDID" -parallel-testing-enabled NO -resultBundlePath "$bundle" \
    "-only-testing:NgTermUITests/$test" -quiet || status=1
  pasteboard_restore || status=1
  # a test that found no machine skips itself: here that is a failure, as is a run that passed nothing
  xcrun xcresulttool get test-results summary --path "$bundle" 2>/dev/null | python3 -I -c '
import json, sys
summary = json.load(sys.stdin)
passed, skipped = summary.get("passedTests", 0), summary.get("skippedTests", 0)
failed = summary.get("failedTests", 0)
print(f"→ {passed} passed, {failed} failed, {skipped} skipped", file=sys.stderr)
sys.exit(0 if passed > 0 and skipped == 0 else 1)' || status=1
  if [[ -n "$EVIDENCE" ]]; then
    out="$EVIDENCE/${test//\//-}-$DEVICE"
    mkdir -p "$out"
    xcrun xcresulttool get test-results tests --path "$bundle" >"$out/tests.json" 2>/dev/null || true
    xcrun xcresulttool export attachments --path "$bundle" --output-path "$out" >/dev/null 2>&1 || true
  fi
done
((status == 0)) || die "→ ios e2e failed"
echo "→ ios e2e passed" >&2
