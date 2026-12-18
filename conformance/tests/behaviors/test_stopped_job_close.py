"""A program stopped with Ctrl+Z ends with its pane (upstream #1160): each close continues it, so a program that handles
the hangup runs its handler and exits, and no stopped process stays. A program that ignores the hangup survives the
close of a pane outside Live and a prune, which hang up only, and a forced end (a Live close or restart) ends it.

The program is a small script that writes its pid and, on a hangup, a marker file. It ignores SIGTERM, which bash sends
to a stopped job as it exits, so only the hangup ends it. A process is known by its pid and start time, never by its
name. Windows has no job-control stop."""

import os
import shlex
import signal
import sys
import uuid
from pathlib import Path

import pytest
from agterm_conformance import process_tree
from agterm_conformance.match import assert_ok, assert_subset, find_session, session_ids
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.46.0"),
    pytest.mark.skipif(sys.platform == "win32", reason="Windows has no job-control stop"),
]
LIVE_IN_ANY_SHELL = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
PROGRAM = """\
import os, signal, sys, time

pid_file, marker, mode = sys.argv[1:]


def hung_up(*_):
    with open(marker, "w") as out:
        out.write(f"{os.getpid()} SIGHUP")
    sys.exit(0)


signal.signal(signal.SIGTERM, signal.SIG_IGN)
signal.signal(signal.SIGHUP, signal.SIG_IGN if mode == "ignores" else hung_up)
with open(pid_file + ".tmp", "w") as out:
    out.write(str(os.getpid()))
os.rename(pid_file + ".tmp", pid_file)
while True:
    time.sleep(1)
"""
BEHAVIORS = ("catches", "ignores")
CTRL_Z = "\x1a"


class Job:
    """The script's process, known by its pid and start time."""

    def __init__(self, directory: Path, mode: str) -> None:
        self.mode = mode
        self.script = directory / "job.py"
        self.script.write_text(PROGRAM, encoding="utf-8")
        self.pid_file = directory / "job.pid"
        self.marker = directory / "hung-up"
        self.pid = 0
        self.started = ""

    def line(self) -> str:
        argv = (sys.executable, self.script, self.pid_file, self.marker, self.mode)
        return " ".join(shlex.quote(os.fspath(part)) for part in argv) + "\n"

    def started_now(self) -> None:
        self.pid = int(wait_until(lambda: self.pid_file.exists() and self.pid_file.read_text(encoding="utf-8")))
        found = process_tree.identity(self.pid)
        assert found, f"no process {self.pid}"
        self.started = found[0]

    def state(self) -> str:
        """Its `ps` state; empty once it is gone, or its pid names another process."""
        found = process_tree.identity(self.pid) if self.started else None
        return found[1] if found and found[0] == self.started else ""

    def alive(self) -> bool:
        return bool(self.state())

    def wait_stopped(self) -> None:
        def stopped() -> bool:
            assert self.state().startswith("T"), f"state {self.state()!r}"
            return True

        wait_until(stopped)

    def wait_handled(self) -> None:
        """It ran its handler and ended."""
        wait_until(lambda: self.marker.exists())
        assert self.marker.read_text(encoding="utf-8") == f"{self.pid} SIGHUP"
        self.wait_ended()

    def wait_ended(self) -> None:
        def gone() -> bool:
            assert not self.alive(), f"{self.pid} still runs, state {self.state()!r}"
            return True

        wait_until(gone)

    def wait_running(self) -> None:
        """It survived, continued: alive and not stopped."""

        def running() -> bool:
            state = self.state()
            assert state and not state.startswith("T"), f"state {state!r}"
            return True

        wait_until(running)
        assert not self.marker.exists()

    def end(self) -> None:
        if self.alive():
            os.kill(self.pid, signal.SIGKILL)


@pytest.fixture
def job(request: pytest.FixtureRequest, tmp_path: Path):
    """The program, `catches` or `ignores` the hangup as the test's param says; killed at the end if it survived."""
    started = Job(tmp_path, request.param)
    try:
        yield started
    finally:
        started.end()


def _stopped_in(ctl, sid, job: Job) -> None:
    assert_ok(ctl.request("session.type", sid, text=job.line()))
    job.started_now()
    assert_ok(ctl.request("session.type", sid, text=CTRL_Z))
    job.wait_stopped()


def _check_after_a_hangup(job: Job) -> None:
    if job.mode == "catches":
        job.wait_handled()
    else:
        job.wait_running()


def _check_after_a_forced_end(job: Job) -> None:
    if job.mode == "catches":
        job.wait_handled()
    else:
        job.wait_ended()


def _live_session(ctl) -> str:
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")

    def running(response):
        rows = assert_ok(response)[ctl.vocabulary.result_key]["entries"]
        (row,) = [row for row in rows if row.get("sessionID") == sid]
        assert row["observation"] == "running", row
        return True

    ctl.wait_response(ctl.vocabulary.command("live.list"), None, running)
    return sid


@pytest.mark.parametrize("job", BEHAVIORS, indirect=True)
@pytest.mark.covers("session.close")
def test_closing_a_pane_continues_its_stopped_job(launch, job):
    ctl = launch(settings={"restoreMode": "none"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    _stopped_in(ctl, sid, job)
    assert_ok(ctl.request("session.close", sid))
    assert sid not in session_ids(ctl.tree())
    _check_after_a_hangup(job)


@LIVE_IN_ANY_SHELL
@pytest.mark.parametrize("job", BEHAVIORS, indirect=True)
@pytest.mark.covers("session.close")
def test_closing_a_live_pane_lets_its_stopped_job_act_on_the_hangup_before_the_end(launch, job):
    ctl = launch(settings={"restoreMode": "live"})
    sid = _live_session(ctl)
    _stopped_in(ctl, sid, job)
    assert_ok(ctl.request("session.close", sid))
    _check_after_a_forced_end(job)


@LIVE_IN_ANY_SHELL
@pytest.mark.parametrize("job", BEHAVIORS, indirect=True)
@pytest.mark.covers("session.restart")
def test_a_restart_lets_the_stopped_job_act_on_the_hangup_before_the_end(launch, job):
    ctl = launch(settings={"restoreMode": "live"})
    sid = _live_session(ctl)
    _stopped_in(ctl, sid, job)
    command = "sleep 600"
    result = assert_ok(ctl.request("session.restart", sid, pane="left", command=command))
    assert_subset(result, {"id": sid, "pane": "left"})
    _check_after_a_forced_end(job)
    ctl.wait_tree(lambda tree: (find_session(tree, sid).get("foreground") or [])[:1] == ["sleep"])
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.requires("live-any-shell", reason="starts the orphan with the Rust build's own session program")
@pytest.mark.parametrize("job", BEHAVIORS, indirect=True)
@pytest.mark.covers("live.prune")
def test_a_prune_continues_the_stopped_job_of_the_session_it_kills(launch, job):
    ctl = launch(settings={"restoreMode": "live"})
    listing, prune = (ctl.vocabulary.command(name) for name in ("live.list", "live.prune"))
    endpoint = assert_ok(ctl.request(ctl.vocabulary.command("live.tree")))["remote"]["endpoint"]
    orphan = f"{ctl.vocabulary.daemon_prefix}{uuid.uuid4().hex}"

    def observed(clients):
        def reads(response):
            rows = assert_ok(response)[ctl.vocabulary.result_key]["entries"]
            row = next((row for row in rows if row["daemon"] == orphan), {})
            assert_subset(row, {"state": "orphan", "observation": "running", "clients": clients})
            return True

        ctl.wait_response(listing, None, reads)

    shell = ("/bin/bash", "--norc", "--noprofile", "-i")
    with ctl.vocabulary.leading_client(ctl.instance, endpoint, orphan, program=shell) as client:
        observed(1)
        wait_until(lambda: "$" in client.output() or "#" in client.output())
        client.send(job.line().encode())
        job.started_now()
        client.send(CTRL_Z.encode())
        job.wait_stopped()
    observed(0)
    assert assert_ok(ctl.request(prune)) == {"text": f"killed {orphan}", "affected": 1}
    _check_after_a_hangup(job)
