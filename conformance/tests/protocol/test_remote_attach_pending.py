"""A viewer that asks an `ngterm-headless` origin for a pane it attaches and that starts a program asks the origin to hold
that program (`--attach-pending`, upstream #1083), so the program's startup queries reach the viewer's terminal: New
Remote Session with a command, New Companion with a command on an attached row, Duplicate as Companion, a shown
scratch with a command and a restart of a pane the viewer shows, and in a remote window onto the origin New Session,
New Companion and Show Scratch with a command. A restart of a pane that a collapsed split hides asks no hold, so its
program starts at once. The origin runs behind the harness's own sshd (`remote_origin`)."""

import sys
from pathlib import Path

import pytest
from agterm_conformance import clock
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.remote_origin import ORIGIN_HOST, SSH_BOUND_REPLY, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.45.0"),
    pytest.mark.requires("posix-command-line", reason="the remote origin's sshd and the probe's /dev/tty are POSIX"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]

# the viewer's background, which only the viewer's terminal gives as its OSC 11 answer
VIEWER_BACKGROUND = "#123456"
VIEWER_ANSWER = b"rgb:1212/3434/5656"
# upstream's `ServerPanes.attachHoldSeconds` is 30 s: a program held with no terminal starts only after it
UNHELD_START = 15.0
REPLY_WAIT = 60.0
# A remote window's first snapshot comes after an ssh `version` probe and an ssh catalog stream.
CONNECT = 60.0

PROBE = r"""
import os, select, sys, termios, time, tty

out = sys.argv[1]
mark = os.path.join(out, "started.%d" % os.getpid())
open(mark + ".tmp", "w").write(repr(time.time()))
os.rename(mark + ".tmp", mark)
fd = os.open("/dev/tty", os.O_RDWR)
saved = termios.tcgetattr(fd)
tty.setraw(fd)
os.write(fd, b"\x1b]11;?\x07")
reply, deadline = b"", time.time() + 5
while time.time() < deadline and not (reply.endswith(b"\x07") or reply.endswith(b"\x1b\\")):
    if select.select([fd], [], [], 0.2)[0]:
        reply += os.read(fd, 256)
termios.tcsetattr(fd, termios.TCSADRAIN, saved)
answer = os.path.join(out, "reply.%d" % os.getpid())
open(answer + ".tmp", "wb").write(reply)
os.rename(answer + ".tmp", answer)
print("probe-ran", reply[2:].decode(errors="replace").strip("\x07\x1b\\"), flush=True)
time.sleep(600)
"""


class Probe:
    """A program that marks its start and records the answer its terminal gives to an OSC 11 query."""

    def __init__(self, root: Path) -> None:
        root.mkdir(parents=True, exist_ok=True)
        self.root = root
        script = root / "probe.py"
        script.write_text(PROBE)
        self.command = f"{sys.executable} {script} {root}"

    def starts(self) -> list[Path]:
        return sorted(p for p in self.root.glob("started.*") if not p.name.endswith(".tmp"))

    def replies(self) -> list[bytes]:
        return [p.read_bytes() for p in sorted(self.root.glob("reply.*")) if not p.name.endswith(".tmp")]

    def answered(self, count: int = 1) -> list[bytes]:
        """The replies once `count` programs answered, each to a query its terminal saw."""
        wait_until(lambda: len(self.replies()) >= count, timeout=REPLY_WAIT)
        return self.replies()


@pytest.fixture(scope="module")
def viewer(remote_viewer):
    with configured(remote_viewer, f"background = {VIEWER_BACKGROUND}\n"):
        yield remote_viewer


@pytest.fixture
def cli(adapter, viewer):
    return Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)


@pytest.fixture
def rows(remote_origin, viewer):
    """The viewer's rows a test made, closed here and on the origin after it."""
    made: list[str] = []
    yield made
    origin = Ctl(remote_origin.instance)
    tree = viewer.tree()
    for row in reversed(made):
        try:
            sid = find_session(tree, row).get("remoteSessionID")
        except (AssertionError, KeyError, StopIteration):
            continue
        viewer.request("session.close", row)
        if sid:
            origin.request("session.close", sid)


def _remote_session(cli, rows, host, *argv):
    result = cli("session", "new", "--remote", host, *argv, timeout=SSH_BOUND_REPLY)
    assert (result.returncode, result.stderr) == (0, ""), (result.argv, result.returncode, result.stderr)
    row = result.stdout.strip()
    rows.append(row)
    return row


def _mounted(viewer, row, pane="left"):
    """The row's pane attached, and its stream connected: a forward to the origin needs the layout it brings."""
    viewer.wait_tree(lambda tree: find_session(tree, row).get("realized"), timeout=SSH_BOUND_REPLY)
    viewer.wait_mounted(row, pane, timeout=SSH_BOUND_REPLY)
    viewer.wait_tree(
        lambda tree: (find_session(tree, row).get("presentation") or {}).get("state") == "connected",
        timeout=SSH_BOUND_REPLY,
    )


def _the_viewers(replies):
    assert replies and all(VIEWER_ANSWER in reply for reply in replies), replies


@pytest.mark.covers("cli:session new", "session.remote.new")
def test_new_remote_session_with_a_command_holds_it_for_the_viewers_terminal(
    remote_origin, viewer, cli, rows, tmp_path
):
    probe = Probe(tmp_path / "probe")
    row = _remote_session(cli, rows, remote_origin.host, "--command", probe.command)
    _the_viewers(probe.answered())
    viewer.wait_text(row, r"probe-ran 11;rgb:1212/3434/5656")


@pytest.mark.covers("session.companion.new", "behavior:companion.remote-create")
def test_a_new_companion_with_a_command_on_an_attached_row_holds_it_for_the_viewers_terminal(
    remote_origin, viewer, cli, rows, tmp_path
):
    probe = Probe(tmp_path / "probe")
    parent = _remote_session(cli, rows, remote_origin.host)
    _mounted(viewer, parent)
    created = assert_ok(ssh_bound_request(viewer, "session.companion.new", parent, command=probe.command, noSelect=True))
    rows.append(created["id"])
    _the_viewers(probe.answered())
    viewer.wait_text(created["id"], r"probe-ran 11;rgb:1212/3434/5656")


@pytest.mark.covers("session.companion.duplicate")
def test_duplicate_as_companion_holds_the_copys_program_for_the_viewers_terminal(
    remote_origin, viewer, cli, rows, tmp_path
):
    probe = Probe(tmp_path / "probe")
    source = _remote_session(cli, rows, remote_origin.host, "--command", probe.command)
    _the_viewers(probe.answered())
    origin = Ctl(remote_origin.instance)
    sid = find_session(viewer.tree(), source)["remoteSessionID"]
    origin.wait_tree(lambda tree: "python" in " ".join(find_session(tree, sid).get("foreground") or []))
    created = assert_ok(ssh_bound_request(viewer, "session.companion.duplicate", source, noSelect=True))
    rows.append(created["id"])
    _the_viewers(probe.answered(2))
    viewer.wait_text(created["id"], r"probe-ran 11;rgb:1212/3434/5656")


@pytest.mark.covers("session.scratch")
def test_a_shown_scratch_with_a_command_holds_it_for_the_viewers_terminal(remote_origin, viewer, cli, rows, tmp_path):
    probe = Probe(tmp_path / "probe")
    row = _remote_session(cli, rows, remote_origin.host)
    _mounted(viewer, row)
    assert_ok(ssh_bound_request(viewer, "session.scratch", row, mode="on", command=probe.command))
    _the_viewers(probe.answered())


def _left_lead(tree, row):
    return next(s.get("lead") for s in find_session(tree, row)["surfaces"] if s["kind"] == "left")


@pytest.mark.covers("session.restart")
def test_a_restart_of_a_shown_pane_holds_its_program_for_the_viewers_terminal(
    remote_origin, viewer, cli, rows, tmp_path
):
    probe = Probe(tmp_path / "probe")
    row = _remote_session(cli, rows, remote_origin.host)
    _mounted(viewer, row)
    assert_ok(ssh_bound_request(viewer, "session.restart", row, pane="left", command=probe.command))
    _the_viewers(probe.answered())
    # the reply starts a fresh attach, whose terminal answers once it reports the lead
    viewer.wait_tree(lambda tree: _left_lead(tree, row) == "leader")
    viewer.wait_text(row, r"probe-ran 11;rgb:1212/3434/5656")


@pytest.mark.covers("session.restart")
def test_a_restart_of_a_pane_a_collapsed_split_hides_asks_no_hold(remote_origin, viewer, cli, rows, tmp_path):
    probe = Probe(tmp_path / "probe")
    origin = Ctl(remote_origin.instance)
    row = _remote_session(cli, rows, remote_origin.host)
    _mounted(viewer, row)
    sid = find_session(viewer.tree(), row)["remoteSessionID"]
    assert_ok(origin.request("session.split", sid, mode="on"))
    _mounted(viewer, row, "right")
    assert_ok(origin.request("session.focus", sid, pane="left"))
    assert_ok(origin.request("session.split", sid, mode="off"))
    viewer.wait_tree(lambda tree: find_session(tree, row).get("split") is False)
    began = clock.monotonic()
    assert_ok(ssh_bound_request(viewer, "session.restart", row, pane="right", command=probe.command))
    wait_until(probe.starts, timeout=UNHELD_START)
    assert clock.monotonic() - began < UNHELD_START
    replies = probe.answered()
    assert VIEWER_ANSWER not in replies[0], replies


@pytest.fixture(scope="module")
def window(viewer):
    """The viewer's remote window onto the origin, connected."""
    opened = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=ORIGIN_HOST))["id"]

    def connected():
        for node in assert_ok(viewer.request("window.list"))["windows"]:
            if node["id"] == opened:
                return (node.get("remote") or {}).get("state") == "connected"
        return False

    wait_until(connected, timeout=CONNECT)
    return opened


@pytest.fixture
def made(remote_origin):
    """The origin's sessions a remote window case made, closed on the origin after it."""
    sessions: list[str] = []
    yield sessions
    origin = Ctl(remote_origin.instance)
    for sid in reversed(sessions):
        origin.request("session.close", sid)


def _in_window(viewer, window, made, *, command=None):
    """A session made in the remote window, its row shown there."""
    args = {"command": command} if command else {}
    sid = assert_ok(ssh_bound_request(viewer, "session.new", window=window, **args))["id"]
    made.append(sid)
    wait_until(lambda: sid in session_ids(assert_ok(viewer.request("tree", window=window))), timeout=CONNECT)
    return sid


@pytest.mark.covers("session.new", "window.remote.open")
def test_a_remote_windows_new_session_with_a_command_holds_it_for_the_viewers_terminal(
    viewer, window, made, tmp_path
):
    probe = Probe(tmp_path / "probe")
    _in_window(viewer, window, made, command=probe.command)
    _the_viewers(probe.answered())


@pytest.mark.covers("session.companion.new", "window.remote.open")
def test_a_remote_windows_new_companion_with_a_command_holds_it_for_the_viewers_terminal(
    viewer, window, made, tmp_path
):
    probe = Probe(tmp_path / "probe")
    parent = _in_window(viewer, window, made)
    created = assert_ok(
        ssh_bound_request(viewer, "session.companion.new", parent, window=window, command=probe.command)
    )
    made.append(created["id"])
    _the_viewers(probe.answered())


@pytest.mark.covers("session.scratch", "window.remote.open")
def test_a_remote_windows_scratch_shown_with_a_command_holds_it_for_the_viewers_terminal(
    viewer, window, made, tmp_path
):
    probe = Probe(tmp_path / "probe")
    sid = _in_window(viewer, window, made)
    assert_ok(ssh_bound_request(viewer, "session.scratch", sid, window=window, mode="on", command=probe.command))
    _the_viewers(probe.answered())
