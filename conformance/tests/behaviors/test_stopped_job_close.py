"""A stopped job ends with its pane (upstream #1160): each close continues it, so a job that handles the hangup runs
its handler and exits, and no stopped process stays. A job that ignores the hangup survives the close of a pane outside
Live and a prune, which hang up only, and a forced end (a Live close or restart) ends it.

The pane's program is a leader that gives its terminal's foreground to the job, whose parent is gone, as #1160's job
held it after its shell ended. The kernel continues a stopped job only as its group becomes orphaned, which this
group already was when the job stopped, so only the close continues it. On Linux a close outside Live also has the
kernel continue it, as the PTY closes before the leader ends. The job ignores SIGTERM, so only the hangup ends it. A
process is known by its pid and start time, never by its name. Windows has no job-control stop."""

import os
import shlex
import signal
import sys
import uuid
from contextlib import suppress
from pathlib import Path

import pytest
from agterm_conformance import process_tree
from agterm_conformance.match import assert_ok, assert_subset, find_session, session_ids
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.46.0"),
    pytest.mark.requires("posix-command-line", reason="the job stops and hangs up as POSIX job control does"),
]
LIVE_IN_ANY_SHELL = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
PROGRAM = """\
import os, signal, subprocess, sys, time

role, pid_file, marker, mode = sys.argv[1:]


def written(path, text):
    with open(path + ".tmp", "w") as out:
        out.write(text)
    os.rename(path + ".tmp", path)


def hung_up(*_):
    written(marker, f"{os.getpid()} SIGHUP")
    sys.exit(0)


if role == "leader":
    signal.signal(signal.SIGHUP, signal.SIG_DFL)
    argv = [sys.executable, __file__, "job", pid_file, marker, mode]
    parent = subprocess.Popen(["/bin/sh", "-c", '"$0" "$@" &', *argv], process_group=0)
    parent.wait()
    os.tcsetpgrp(0, parent.pid)
    while not os.path.exists(pid_file + ".job"):
        time.sleep(0.02)
    os.rename(pid_file + ".job", pid_file)
else:
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    signal.signal(signal.SIGHUP, signal.SIG_IGN if mode == "ignores" else hung_up)
    written(pid_file + ".job", str(os.getpid()))
for _ in range(600):
    time.sleep(1)
"""
BEHAVIORS = ("catches", "ignores")
CLOSED_PANE_LEAVES_ITS_JOB_STOPPED = pytest.mark.upstream_bug(
    "closed-pane-leaves-its-stopped-job-stopped",
    reason="#1160 continues a stopped job (ProcessSweeper in ProcessTable.swift) only after zmx killed the pane's "
    "shell (ZmxClient.swift): the close of a pane outside Live frees its surface, which hangs the job up and never "
    "continues it",
)
LIVE_CLOSE_LEAVES_THE_JOB = pytest.mark.upstream_bug(
    "live-close-leaves-a-job-that-ignores-the-hangup",
    reason="only a restart ends such a job (ControlServer+Restart.swift programEnded, forceEnd): a Live close hangs "
    "the job up and continues it (ZmxClient.swift, with ProcessSweeper in ProcessTable.swift), so one that ignores the "
    "hangup outlives its pane",
)
# a forced end kills what is left after a grace of a quarter second, which a busy host can let pass before the handler
FORCED_END_TRIES = 3


class Job:
    """The script's job, known by its pid and start time."""

    def __init__(self, directory: Path, mode: str) -> None:
        directory.mkdir()
        self.mode = mode
        self.script = directory / "job.py"
        self.script.write_text(PROGRAM, encoding="utf-8")
        self.pid_file = directory / "job.pid"
        self.marker = directory / "hung-up"
        self.pid = 0
        self.started = ""

    def leader(self) -> list[str]:
        paths = (self.script, "leader", self.pid_file, self.marker)
        return [sys.executable, *map(os.fspath, paths), self.mode]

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

    def stop(self) -> None:
        os.kill(self.pid, signal.SIGSTOP)

        def stopped() -> bool:
            assert self.state().startswith("T"), f"state {self.state()!r}"
            return True

        wait_until(stopped)

    def handled(self) -> bool:
        """It ran its handler: the marker names it."""
        return self.marker.exists() and self.marker.read_text(encoding="utf-8") == f"{self.pid} SIGHUP"

    def wait_handled(self) -> None:
        wait_until(self.handled)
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
        if not self.started:
            with suppress(OSError, ValueError, TypeError):
                self.pid = int(self.pid_file.read_text(encoding="utf-8"))
                self.started = process_tree.identity(self.pid)[0]
        if self.alive():
            os.kill(self.pid, signal.SIGKILL)


@pytest.fixture
def new_job(request: pytest.FixtureRequest, tmp_path: Path):
    """Makes a job that `catches` or `ignores` the hangup, as the test's param says; each one is killed at the end
    if it survived."""
    made: list[Job] = []

    def new() -> Job:
        made.append(Job(tmp_path / f"job{len(made)}", request.param))
        return made[-1]

    try:
        yield new
    finally:
        for job in made:
            job.end()


def _stopped_in(ctl, sid, job: Job) -> None:
    line = "exec " + " ".join(shlex.quote(part) for part in job.leader()) + "\n"
    assert_ok(ctl.request("session.type", sid, text=line))
    job.started_now()
    job.stop()


def _check_after_a_hangup(job: Job) -> None:
    if job.mode == "catches":
        job.wait_handled()
    else:
        job.wait_running()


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


def _forced_end(ctl, new_job, end) -> str:
    """The session whose job a forced end (`end`) left: handled, for a job that catches the hangup, within one of a
    few tries; ended, for one that ignores it."""
    for _ in range(FORCED_END_TRIES):
        job = new_job()
        sid = _live_session(ctl)
        _stopped_in(ctl, sid, job)
        end(sid)
        job.wait_ended()
        if job.mode == "ignores" or job.handled():
            return sid
    pytest.fail(f"the job's hangup handler never ran in {FORCED_END_TRIES} forced ends")


@CLOSED_PANE_LEAVES_ITS_JOB_STOPPED
@pytest.mark.parametrize("new_job", BEHAVIORS, indirect=True)
@pytest.mark.covers("session.close")
def test_closing_a_pane_continues_its_stopped_job(launch, new_job):
    ctl = launch(settings={"restoreMode": "none"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    job = new_job()
    _stopped_in(ctl, sid, job)
    assert_ok(ctl.request("session.close", sid))
    assert sid not in session_ids(ctl.tree())
    _check_after_a_hangup(job)


@LIVE_IN_ANY_SHELL
@pytest.mark.parametrize(
    "new_job", ["catches", pytest.param("ignores", marks=LIVE_CLOSE_LEAVES_THE_JOB)], indirect=True
)
@pytest.mark.covers("session.close")
def test_closing_a_live_pane_lets_its_stopped_job_act_on_the_hangup_before_the_end(launch, new_job):
    ctl = launch(settings={"restoreMode": "live"})
    _forced_end(ctl, new_job, lambda sid: assert_ok(ctl.request("session.close", sid)))


@LIVE_IN_ANY_SHELL
@pytest.mark.parametrize("new_job", BEHAVIORS, indirect=True)
@pytest.mark.covers("session.restart")
def test_a_restart_lets_the_stopped_job_act_on_the_hangup_before_the_end(launch, new_job):
    ctl = launch(settings={"restoreMode": "live"})
    command = "sleep 600"

    def restart(sid: str) -> None:
        result = assert_ok(ctl.request("session.restart", sid, pane="left", command=command))
        assert_subset(result, {"id": sid, "pane": "left"})

    sid = _forced_end(ctl, new_job, restart)
    ctl.wait_tree(lambda tree: (find_session(tree, sid).get("foreground") or [])[:1] == ["sleep"])
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.requires("live-any-shell", reason="starts the orphan with the Rust build's own session program")
@pytest.mark.parametrize("new_job", BEHAVIORS, indirect=True)
@pytest.mark.covers("live.prune")
def test_a_prune_continues_the_stopped_job_of_the_session_it_kills(launch, new_job):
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

    job = new_job()
    with ctl.vocabulary.leading_client(ctl.instance, endpoint, orphan, program=job.leader()):
        observed(1)
        job.started_now()
        job.stop()
    observed(0)
    assert assert_ok(ctl.request(prune)) == {"text": f"killed {orphan}", "affected": 1}
    _check_after_a_hangup(job)
