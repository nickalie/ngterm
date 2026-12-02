"""The pane lifecycle on a headless origin (upstream's "pane lifecycle on agterm-server", #999; `ngterm-headless`
here): a kill hangs up the pane's foreground job and runs the pane's exit transition, a restart ends a job that
outlives its hangup before the new shell starts, `session restart --command` runs the line and returns to the login
shell, and each of them answers an operation receipt."""

import os

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the remote origin's sshd is POSIX only"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]


def _epoch(origin):
    """The served catalog's epoch, read from its stream's hello."""
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1}})
        deadline = clock.monotonic() + 30
        while (remaining := deadline - clock.monotonic()) > 0:
            frame = stream.read(remaining)
            if frame.get("kind") == "hello":
                return frame["hello"]["epoch"]
            if frame.get("kind") == "ping":
                stream.send({"kind": "ack"})
    pytest.fail("no catalog hello")


def _session(origin):
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    return sid


def _alive(pid):
    """Whether `pid` still runs; a zombie its new parent has not reaped yet has ended."""
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    if not os.path.exists("/proc/self/stat"):
        return True
    try:
        with open(f"/proc/{pid}/stat") as stat:
            return stat.read().rsplit(")", 1)[1].split()[0] != "Z"
    except FileNotFoundError:
        return False


def _job(origin, sid, pidfile, ignores=""):
    """Starts a foreground job in `sid` that ignores the signals `ignores` names, and returns its pid."""
    trap = f"trap '' {ignores}; " if ignores else ""
    origin.request("session.type", sid, text=f"sh -c '{trap}echo $$ > {pidfile}; while :; do sleep 1; done'\n")
    pid = wait_until(lambda: pidfile.exists() and pidfile.read_text().strip())
    return int(pid)


@pytest.mark.covers("live.kill", "field:result.receipt")
def test_a_kill_hangs_up_the_foreground_job_and_closes_the_pane(remote_origin, tmp_path):
    """Upstream's `aConfirmedKillHangsUpTheJobAndClosesAStandaloneSession`, sent with an operation id."""
    origin = Ctl(remote_origin.instance)
    sid = _session(origin)
    job = _job(origin, sid, tmp_path / "job.pid")
    killed = assert_ok(
        origin.request(
            origin.vocabulary.command("live.kill"), sid, pane="left", force=True, opID="op-kill", epoch=_epoch(origin)
        )
    )
    assert killed["id"] == sid and killed["pane"] == "left", killed
    assert killed["receipt"]["outcome"] == "applied", killed
    origin.wait_tree(lambda tree: sid not in session_ids(tree))
    wait_until(lambda: not _alive(job))


@pytest.mark.covers("session.restart", "field:result.restart", "field:result.receipt")
def test_a_restart_ends_a_job_that_outlives_its_hangup_then_returns_to_the_login_shell(remote_origin, tmp_path):
    """Upstream's `aCommandReplacesTheShellAfterTheOldJobIsHungUp` and the review fix "session restart --command on
    agterm-server now runs the line and returns to the login shell": a job that ignores the hangup is killed before
    the new shell starts, and the line runs in the login shell, which stays."""
    origin = Ctl(remote_origin.instance)
    sid = _session(origin)
    job = _job(origin, sid, tmp_path / "stubborn.pid", ignores="HUP TERM")
    restarted = assert_ok(
        origin.request(
            "session.restart", sid, pane="left", command="echo restart-line-ran", opID="op-restart",
            epoch=_epoch(origin),
        )
    )
    assert restarted["restart"]["oldPid"] != restarted["restart"]["newPid"], restarted
    assert restarted["receipt"]["opID"] == "op-restart", restarted
    assert not _alive(job), "the job that ignored its hangup outlived the restart"
    origin.wait_text(sid, r"(?m)^restart-line-ran$")
    assert_ok(origin.request("session.type", sid, text="echo back-at-the-login-shell\n"))
    origin.wait_text(sid, r"(?m)^back-at-the-login-shell$")
    origin.wait_tree(lambda tree: find_session(tree, sid).get("foregroundShell"))
    assert_ok(origin.request("session.close", sid))
