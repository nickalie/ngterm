"""scripts/test-android-e2e.sh: where it makes its scratch directory, which holds the private control socket, and how it
starts and stops its sshd. Each case runs the real script over a copy of it, its library and the pins, with stand-in
uname, setup-android.sh, adb, sshd, cargo and a stage.sh that fails, so the run stops right after the scratch directory
is made and names it; nothing is built and no device is used. The sshd cases stage stand-in binaries instead, and their
stand-in sshd answers from a given try on, so the run goes through its sshd tries and a stand-in pairing desk to a
stand-in build-android.sh."""

import contextlib
import os
import re
import signal
import shutil
import subprocess
import tempfile
import time
from collections.abc import Iterator
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
SCRIPT = "scripts/test-android-e2e.sh"
COPIED = (SCRIPT, "scripts/lib/native.sh", "build/pins.env", "conformance/agterm_conformance/fake_agterm.py")
KEPT = re.compile(r"its scratch directory is kept: (.+)\n")

TOOLS = {
    "uname": "echo Linux",
    "adb": 'echo "adb $*" >>"$TOOL_LOG"\n'
    '[[ "$1" != devices ]] || printf "List of devices attached\\nstand-in-1\\tdevice\\n"',
    "sshd": "exit 0",
    "cargo": 'echo "cargo $*" >>"$TOOL_LOG"',
}


class Checkout:
    """The script and its library as a repository of their own, with stand-in tools first on PATH."""

    def __init__(self, root: Path, short: Path) -> None:
        self.root = root
        self.short = short
        for name in COPIED:
            destination = root / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(REPO / name, destination)
        self.log = root / "calls.log"
        self.script("scripts/setup-android.sh", f"echo ANDROID_HOME={root / 'no-sdk'}")
        self.script("scripts/stage.sh", 'echo "stage $1" >>"$TOOL_LOG"; exit 3')
        bin_dir = root / "bin"
        for name, body in TOOLS.items():
            self.script(f"bin/{name}", body)
        self.env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith(("NGTERM_", "AGTERM_", "ANDROID_"))
            and key not in ("CARGO_TARGET_DIR", "MOBILE_E2E_WORK_ROOT")
        }
        self.env.update(PATH=f"{bin_dir}{os.pathsep}{os.environ['PATH']}", TOOL_LOG=str(self.log), TMPDIR=str(short))

    def script(self, name: str, body: str) -> None:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"#!/usr/bin/env bash\n{body}\n")
        path.chmod(0o755)

    def run(self, **env: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", str(self.root / SCRIPT)],
            env={**self.env, **env},
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )

    def calls(self) -> list[str]:
        return self.log.read_text().splitlines() if self.log.exists() else []

    @staticmethod
    def work(result: subprocess.CompletedProcess[str]) -> Path:
        match = KEPT.search(result.stderr)
        assert match, result.stderr
        return Path(match.group(1))


@pytest.fixture
def checkout(tmp_path: Path) -> Iterator[Checkout]:
    # pytest's tmp_path is too long for the control socket: TMPDIR is a short one, removed with what runs left in it
    short = Path(tempfile.mkdtemp(prefix="ae2e-st", dir="/tmp")).resolve()
    try:
        yield Checkout(tmp_path / "repo", short)
    finally:
        # a run that failed to stop its stand-in sshds must not leave them to the next test
        record = tmp_path / "repo" / "sshd.record"
        for pid in tries(record) if record.exists() else []:
            if stand_in(pid, tmp_path / "repo" / "sshd.py"):
                with contextlib.suppress(ProcessLookupError):
                    os.kill(pid, signal.SIGKILL)
        shutil.rmtree(short)


# ROOT/ae2e.XXXXXX/s/ngterm.sock must fit in 103 bytes: a root of 77 bytes fits, one of 78 does not
def padded(base: Path, length: int) -> Path:
    path = base / ("p" * (length - len(str(base)) - 1))
    assert len(str(path)) == length
    return path


def test_the_scratch_directory_is_made_in_a_target_dir_that_leaves_room_for_the_socket(checkout: Checkout) -> None:
    target = padded(checkout.short, 77)
    result = checkout.run(CARGO_TARGET_DIR=str(target))
    work = checkout.work(result)
    assert work.parent == target and work.name.startswith("ae2e.")
    assert checkout.calls() == [
        "adb devices",
        "cargo build -p ngterm-headless -p ngterm-ctl -p ngterm-session",
        f"stage {work}/stage",
    ]


def test_a_target_dir_too_long_for_the_socket_moves_the_scratch_directory_to_tmpdir(checkout: Checkout) -> None:
    result = checkout.run(CARGO_TARGET_DIR=str(padded(checkout.short, 78)))
    assert checkout.work(result).parent == checkout.short


def test_with_a_long_tmpdir_as_well_the_scratch_directory_goes_to_tmp(checkout: Checkout) -> None:
    long = padded(checkout.short, 78)
    long.mkdir()
    result = checkout.run(CARGO_TARGET_DIR=str(long / "target"), TMPDIR=str(long))
    work = checkout.work(result)
    try:
        assert work.parent == Path("/tmp").resolve()
    finally:
        shutil.rmtree(work)


def test_the_work_root_override_wins_over_a_short_target_dir(checkout: Checkout) -> None:
    root = checkout.short / "root"
    result = checkout.run(CARGO_TARGET_DIR=str(checkout.short / "t"), MOBILE_E2E_WORK_ROOT=str(root))
    assert checkout.work(result).parent == root


def test_a_work_root_override_too_long_for_the_socket_is_refused_before_the_device_and_cargo(
    checkout: Checkout,
) -> None:
    root = padded(checkout.short, 78)
    result = checkout.run(MOBILE_E2E_WORK_ROOT=str(root))
    assert result.returncode == 1
    assert result.stderr == (
        f"android e2e: MOBILE_E2E_WORK_ROOT is too long for the control socket ({root}/ae2e.XXXXXX/s/ngterm.sock): "
        "give a shorter path\n"
    )
    assert checkout.calls() == []


def test_a_work_root_override_that_cannot_be_made_is_refused_before_the_device_and_cargo(checkout: Checkout) -> None:
    blocker = checkout.short / "file"
    blocker.write_text("")
    root = blocker / "root"
    result = checkout.run(MOBILE_E2E_WORK_ROOT=str(root))
    assert result.returncode == 1
    assert result.stderr.endswith(f"android e2e: cannot make MOBILE_E2E_WORK_ROOT ({root})\n")
    assert checkout.calls() == []


@pytest.mark.skipif(os.geteuid() == 0, reason="root enters a directory without the search permission")
def test_a_tmpdir_that_cannot_be_entered_is_passed_over_for_tmp(checkout: Checkout) -> None:
    closed = checkout.short / "closed"
    closed.mkdir(mode=0o600)
    try:
        result = checkout.run(CARGO_TARGET_DIR=str(padded(checkout.short, 78)), TMPDIR=str(closed))
        work = checkout.work(result)
        try:
            assert work.parent == Path("/tmp").resolve()
        finally:
            shutil.rmtree(work)
    finally:
        closed.chmod(0o700)


# a stand-in sshd: -G accepts PerSourcePenalties when $1 says so; a daemon records its try, pid and config in $2. From
# try $3 on it answers on its ports with an SSH banner and writes its pid file (before that it does neither)
STAND_IN_SSHD = """
import os, signal, socket, sys, threading
accepts, record, first_answering = sys.argv[1], sys.argv[2], int(sys.argv[3])
args = sys.argv[4:]
if "-G" in args:
    sys.exit(0 if accepts == "yes" or not any("PerSourcePenalties" in one for one in args) else 1)
config = args[args.index("-f") + 1]
text = open(config).read()
with open(record, "a+") as log:
    log.seek(0)
    attempt = sum(1 for _ in log) + 1
    log.write(f"{attempt} {os.getpid()}\\n")
with open(f"{record}.{attempt}", "w") as copy:
    copy.write(text)
if attempt < first_answering:
    signal.pause()
def serve(listener):
    while True:
        connection, _ = listener.accept()
        connection.sendall(b"SSH-2.0-stand-in\\r\\n")
        connection.close()
for line in text.splitlines():
    if line.startswith("Port "):
        listener = socket.create_server(("127.0.0.1", int(line.split()[1])))
        threading.Thread(target=serve, args=(listener,), daemon=True).start()
pid_file = next(line.split('"')[1] for line in text.splitlines() if line.startswith("PidFile "))
with open(pid_file, "w") as file:
    file.write(f"{os.getpid()}\\n")
signal.pause()
"""

# a stand-in pairing desk: it gives its three ports, and starts no sshd, whose tries the record counts
STAND_IN_DESK = """
import os, signal, sys
with open(os.path.join(sys.argv[1], "ports"), "w") as ports:
    ports.write("1 2 3\\n")
signal.pause()
"""


def sshd_checkout(checkout: Checkout, penalties: str, first_answering: int) -> Path:
    record = checkout.root / "sshd.record"
    (checkout.root / "sshd.py").write_text(STAND_IN_SSHD)
    checkout.script(
        "bin/sshd",
        f'exec /usr/bin/env python3 -I {checkout.root / "sshd.py"} {penalties} {record} {first_answering} "$@"',
    )
    # `ngtermctl tree` lists no session: the script ends the ones that a test left
    # the probes' pauses: a try that never answers ends at once, not after 15 seconds
    checkout.script("bin/sleep", "exit 0")
    checkout.script(
        "scripts/stage.sh",
        'echo "stage $1" >>"$TOOL_LOG"\nmkdir -p "$1/bin"\n'
        'for b in ngterm-headless ngtermctl; do\n'
        '  printf "#!/bin/sh\\necho {}\\n" >"$1/bin/$b"\n'
        '  chmod 755 "$1/bin/$b"\n'
        'done',
    )
    checkout.script("scripts/build-android.sh", 'echo "build-android $3" >>"$TOOL_LOG"')
    desk = checkout.root / "scripts/lib/pairing_desk.py"
    desk.write_text(STAND_IN_DESK)
    return record


def tries(record: Path) -> list[int]:
    return [int(line.split()[1]) for line in record.read_text().splitlines()]


# a recorded pid that is free again can belong to another process of the user: kill only this checkout's stand-in
def stand_in(pid: int, program: Path) -> bool:
    try:
        return str(program).encode() in Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")
    except (FileNotFoundError, ProcessLookupError):
        return False


def stopped(pid: int) -> bool:
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        try:
            state = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
        except FileNotFoundError:
            return True
        if state == "Z":
            return True
        time.sleep(0.05)
    return False


@pytest.mark.parametrize("accepts", [True, False])
def test_the_sshd_config_turns_off_per_source_penalties_only_where_sshd_knows_them(
    checkout: Checkout, accepts: bool
) -> None:
    record = sshd_checkout(checkout, "yes" if accepts else "no", 1)
    result = checkout.run(MOBILE_E2E_WORK_ROOT=str(checkout.short / "root"))
    assert result.returncode == 0, result.stderr
    lines = Path(f"{record}.1").read_text().splitlines()
    assert ("PerSourcePenalties no" in lines) == accepts
    assert all(stopped(pid) for pid in tries(record))


def test_each_sshd_try_that_never_answers_is_stopped_and_the_answering_one_at_exit(checkout: Checkout) -> None:
    record = sshd_checkout(checkout, "yes", 3)
    result = checkout.run(MOBILE_E2E_WORK_ROOT=str(checkout.short / "root"))
    assert result.returncode == 0, result.stderr
    pids = tries(record)
    assert len(pids) == 3
    assert [pid for pid in pids if not stopped(pid)] == []
    assert "build-android :app:connectedGithubDebugAndroidTest" in checkout.calls()
