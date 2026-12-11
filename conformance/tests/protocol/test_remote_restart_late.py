"""A `session restart` on a remote origin whose new shell starts past the reply's wait (upstream #1057, b374388f): the
origin's live session server stalls (SIGSTOP) as the new shell appears, as an overloaded machine would. The reply
says the replacement could not be verified in time; a shell that shows up within the follow's minute is still
published, so the viewer's pane attaches to it by itself, and one that shows up past it is not."""

import os
import re
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.45.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", reason="the origin session must be Live"),
]

UNVERIFIED = re.compile(
    r"^error: the old shell ended \(pid \d+\) and the replacement was requested but could not be verified in time$"
)
# the follow's 60 s from the launch (about the stop), one 3 s listing still in flight, and a margin
FOLLOW_ENDS = 60 + 3 + 5
LINUX = sys.platform.startswith("linux")
HEADLESS = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)


def _children(pid):
    if not LINUX:
        # macOS has no /proc
        listed = subprocess.run(["ps", "-A", "-o", "pid=,ppid="], capture_output=True, text=True, check=True)
        rows = (line.split() for line in listed.stdout.splitlines())
        return {int(child) for child, parent in rows if int(parent) == pid}
    found = set()
    for task in os.listdir(f"/proc/{pid}/task"):
        try:
            found |= {int(child) for child in Path(f"/proc/{pid}/task/{task}/children").read_text().split()}
        except OSError:
            pass
    return found


def _parent(pid):
    if not LINUX:
        listed = subprocess.run(["ps", "-o", "ppid=", "-p", str(pid)], capture_output=True, text=True, check=True)
        return int(listed.stdout)
    with open(f"/proc/{pid}/stat") as stat:
        return int(stat.read().rsplit(")", 1)[1].split()[1])


class Stall(threading.Thread):
    """Stops `server` as soon as it starts a process it did not run before, and continues it once `release(stopped)`
    holds for the time of the stop, or at once after `cut`."""

    def __init__(self, server, release):
        super().__init__(daemon=True)
        self.server, self.release = server, release
        self.before = _children(server)
        self.stopped = False
        self.cut = threading.Event()

    def run(self):
        deadline = clock.monotonic() + 30
        while not _children(self.server) - self.before:
            if clock.monotonic() > deadline or self.cut.is_set():
                return
            time.sleep(0.001)
        os.kill(self.server, signal.SIGSTOP)
        stopped = clock.monotonic()
        self.stopped = True
        try:
            wait_until(lambda: self.cut.is_set() or self.release(stopped), timeout=120)
        finally:
            os.kill(self.server, signal.SIGCONT)


def _lead(viewer, local):
    surfaces = find_session(viewer.tree(), local)["surfaces"]
    return next(surface.get("lead") for surface in surfaces if surface["kind"] == "left")


def _session(remote_origin, remote_viewer, tmp_path, name):
    """An origin session the viewer attached, and the origin's live session server."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_text(sid, r"\S")
    pidfile = tmp_path / "shell.pid"
    assert_ok(origin.request("session.type", sid, text=f"sh -c 'echo $PPID > {pidfile}'\n"))
    shell = int(wait_until(lambda: pidfile.exists() and pidfile.read_text().strip()))
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
    )
    local = assert_ok(ssh_bound_request(remote_viewer, "live.attach", sid, host=remote_origin.host))["id"]
    remote_viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"))
    remote_viewer.wait_mounted(local, "left")
    wait_until(lambda: _lead(remote_viewer, local) == "leader")
    return origin, sid, _parent(shell), local


def _restart(adapter, remote_origin, sid, server, line, stalled=None):
    """Restarts the origin's left pane with its server stopped from the new shell on: until the reply, or `stalled`
    seconds from the stop. A failed call continues the server at once."""
    replied = threading.Event()
    stall = Stall(
        server, lambda stopped: replied.is_set() and (stalled is None or clock.monotonic() > stopped + stalled)
    )
    stall.start()
    cli = Cli(adapter.ctl_path, remote_origin.instance, adapter.ctl_name)
    try:
        restarted = cli("session", "restart", "--target", sid, "--pane", "left", "--command", line, timeout=60)
        replied.set()
    finally:
        if not replied.is_set():
            stall.cut.set()
        stall.join()
    assert stall.stopped, "the session server started no new shell"
    return restarted


@pytest.mark.parametrize("remote_origin", ["instance", HEADLESS], indirect=True)
@pytest.mark.covers("session.restart", "live.attach", "session.lead", "session.type")
def test_a_shell_that_starts_past_the_reply_is_still_followed(adapter, remote_origin, remote_viewer, tmp_path):
    origin, sid, server, local = _session(remote_origin, remote_viewer, tmp_path, "late-shell")
    restarted = _restart(adapter, remote_origin, sid, server, "printf 'late-%s\\n' shell")
    assert (restarted.returncode, restarted.stdout) == (1, ""), restarted
    assert UNVERIFIED.match(restarted.stderr.strip()), restarted

    wait_until(lambda: _lead(remote_viewer, local) == "follower", timeout=60)
    assert_ok(remote_viewer.request("session.lead", local, pane="left"))
    wait_until(lambda: _lead(remote_viewer, local) == "leader")
    remote_viewer.wait_text(local, r"(?m)^late-shell$")
    assert_ok(remote_viewer.request("session.type", local, text="printf 'typed-%s\\n' after\n", pane="left"))
    origin.wait_text(sid, r"(?m)^typed-after$")
    assert find_session(remote_viewer.tree(), local)["remoteSessionID"] == sid, "the viewer's row was replaced"
    assert_ok(remote_viewer.request("session.close", local))
    assert_ok(origin.request("session.close", sid))


@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
@pytest.mark.covers("session.restart", "live.attach")
def test_a_shell_that_starts_past_the_follow_is_not_published(adapter, remote_origin, remote_viewer, tmp_path):
    origin, sid, server, local = _session(remote_origin, remote_viewer, tmp_path, "never-shell")
    restarted = _restart(adapter, remote_origin, sid, server, "true", stalled=FOLLOW_ENDS)
    assert UNVERIFIED.match(restarted.stderr.strip()), restarted
    leads = []
    deadline = clock.monotonic() + 10
    while clock.monotonic() < deadline:
        leads.append(_lead(remote_viewer, local))
        time.sleep(0.5)
    assert "follower" not in leads and "leader" not in leads, f"the viewer attached again: {leads}"
    assert_ok(remote_viewer.request("session.close", local))
    assert_ok(origin.request("session.close", sid))
