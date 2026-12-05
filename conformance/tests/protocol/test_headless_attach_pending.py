"""A program in a pane the caller attaches next (`--attach-pending`, upstream #1083): `ngterm-headless` holds it before
it runs until a terminal leads the pane, at most 30 s, so its startup queries reach that terminal; a kill while it is
held never runs it, a plain login shell starts at once, and the held pane reports no foreground. A desktop ngterm
ignores the intent."""

import os
import sys
import threading
import time
from pathlib import Path

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.remote_origin import LIVE_SETTINGS, headless_program, launch_headless
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.44.1"),
    pytest.mark.requires("posix-command-line", reason="the probe program reads its terminal through /dev/tty"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
]

# upstream's `ServerPanes.attachHoldSeconds`, with room for a slow runner
BOUND = 30.0
HELD_FOR = 4.0
# 8 bits a channel, as a terminal answers
VIEWER_BACKGROUND = b"rgb:1212/5656/9a9a"
QUERY = b"\x1b]11;?"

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
print("probe-ran", flush=True)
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

    def assert_held(self, count: int = 0, seconds: float = HELD_FOR) -> None:
        # the server's bound counts a stop of this process, the harness clock does not
        deadline, wall = clock.monotonic() + seconds, time.monotonic() + seconds
        while clock.monotonic() < deadline and time.monotonic() < wall:
            assert len(self.starts()) == count, f"the held program ran: {self.starts()}"
            time.sleep(0.2)


@pytest.fixture(scope="module")
def headless(adapter):
    program = headless_program(adapter)
    if program is None:
        pytest.skip(f"no ngterm-headless beside {adapter.bin}")
    instance = launch_headless(adapter, program)
    try:
        yield instance
    finally:
        adapter.stop(instance)


@pytest.fixture
def origin(headless):
    return Ctl(headless)


@pytest.fixture
def ctl_cli(adapter, headless):
    if adapter.ctl_path is None:
        pytest.skip(f"{adapter.name} has no {adapter.ctl_name}")
    return Cli(adapter.ctl_path, headless, adapter.ctl_name)


def _new(cli, *args):
    result = cli("session", "new", "--json", *args)
    assert result.returncode == 0, (result.stdout, result.stderr)
    return result.json()["result"]["id"]


def _rows(origin, sid):
    rows = assert_ok(origin.request(origin.vocabulary.command("live.list")))[origin.vocabulary.result_key]["entries"]
    return {row["pane"]: row for row in rows if row.get("sessionID") == sid}


def _daemon(origin, sid, pane="left"):
    try:
        return wait_until(lambda: _rows(origin, sid).get(pane, {}).get("daemon"))
    except Exception as error:
        raise AssertionError(f"no {pane} row: {_rows(origin, sid)}") from error


def _scratch_daemon(origin, sid):
    """The scratch's live session as the served catalog names it (live.list has no row for a scratch)."""

    def named():
        with origin.stream("catalog.subscribe") as stream:
            assert stream.reply.ok, stream.reply.raw
            stream.send({"kind": "hello", "hello": {"version": 1}})
            deadline = clock.monotonic() + 30
            while (remaining := deadline - clock.monotonic()) > 0:
                frame = stream.read(remaining)
                if frame.get("kind") == "ping":
                    stream.send({"kind": "ack"})
                if frame.get("kind") != "snapshot":
                    continue
                for workspace in frame["snapshot"]["workspaces"]:
                    for session in workspace["sessions"]:
                        if session["id"] == sid:
                            return ((session.get("scratch") or {}).get("pane") or {}).get("daemon")
        return None

    return wait_until(named)


class Viewer:
    """A terminal that leads `daemon` and answers the program's OSC 11 query with its own background."""

    def __init__(self, origin, daemon):
        endpoint = assert_ok(origin.request(origin.vocabulary.command("live.tree")))["remote"]["endpoint"]
        self.client = origin.vocabulary.leading_client(origin.instance, endpoint, daemon)
        self.done = threading.Event()
        self.thread = threading.Thread(target=self._answer, daemon=True)
        self.thread.start()

    def _answer(self):
        answered = 0
        while not self.done.wait(0.05):
            seen = self.client.output().encode(errors="replace").count(QUERY)
            if seen > answered and self.client._master is not None:
                os.write(self.client._master, b"\x1b]11;" + VIEWER_BACKGROUND + b"\x07")
                answered = seen

    def stop(self):
        self.done.set()
        self.thread.join(5)
        self.client.stop()


def _foreground(origin, sid):
    session = find_session(origin.tree(), sid)
    return session.get("foreground"), session.get("foregroundShell")


@pytest.mark.covers("cli:session new")
def test_a_new_session_holds_its_program_until_a_terminal_leads_it(origin, ctl_cli, tmp_path):
    probe = Probe(tmp_path / "probe")
    sid = _new(ctl_cli, "--command", probe.command, "--attach-pending")
    daemon = _daemon(origin, sid)
    probe.assert_held()
    foreground, shell = _foreground(origin, sid)
    assert not foreground and not shell, (foreground, shell)
    viewer = Viewer(origin, daemon)
    try:
        wait_until(lambda: probe.replies(), timeout=20)
        assert len(probe.starts()) == 1
        assert VIEWER_BACKGROUND in probe.replies()[0], probe.replies()
        origin.wait_tree(lambda tree: "python" in " ".join(find_session(tree, sid).get("foreground") or []))
    finally:
        viewer.stop()
    assert_ok(origin.request("session.close", sid))


def test_a_held_program_runs_after_the_bound_with_no_terminal(origin, ctl_cli, tmp_path):
    probe = Probe(tmp_path / "probe")
    began, wall = clock.monotonic(), time.monotonic()
    sid = _new(ctl_cli, "--command", probe.command, "--attach-pending")
    wait_until(probe.starts, timeout=BOUND + 15)
    # the bound counts a stop of this process, so the floor is on the wall clock and the ceiling on the harness clock
    assert time.monotonic() - wall >= BOUND - 5, time.monotonic() - wall
    assert clock.monotonic() - began <= BOUND + 15, clock.monotonic() - began
    assert_ok(origin.request("session.close", sid))


def test_a_program_killed_while_held_never_runs(origin, ctl_cli, tmp_path):
    probe = Probe(tmp_path / "probe")
    sid = _new(ctl_cli, "--command", probe.command, "--attach-pending")
    _daemon(origin, sid)
    probe.assert_held(seconds=2)
    assert_ok(origin.request("session.close", sid))
    origin.wait_tree(lambda tree: sid not in session_ids(tree))
    probe.assert_held(seconds=BOUND + 8)


def test_a_login_shell_starts_at_once(origin, ctl_cli):
    began = clock.monotonic()
    sid = _new(ctl_cli, "--attach-pending")
    assert_ok(origin.request("session.type", sid, text="echo login-shell-4''2\n"))
    origin.wait_text(sid, r"(?m)^login-shell-42$", timeout=15)
    assert clock.monotonic() - began < 15
    assert_ok(origin.request("session.close", sid))


def test_without_the_intent_the_program_runs_at_once(origin, ctl_cli, tmp_path):
    probe = Probe(tmp_path / "probe")
    sid = _new(ctl_cli, "--command", probe.command)
    wait_until(probe.starts, timeout=10)
    assert_ok(origin.request("session.close", sid))


def _companion(origin, cli, probe):
    parent = _new(cli)
    sid = _new(cli, "--parent", parent, "--command", probe.command, "--attach-pending")
    return sid, "left", [parent, sid]


def _duplicate(origin, cli, probe):
    source = _new(cli, "--command", probe.command)
    wait_until(lambda: len(probe.starts()) == 1, timeout=10)
    origin.wait_tree(lambda tree: "python" in " ".join(find_session(tree, source).get("foreground") or []))
    before = set(session_ids(origin.tree()))
    result = cli("session", "duplicate", "--companion", "--target", source, "--attach-pending")
    assert result.returncode == 0, (result.stdout, result.stderr)
    tree = origin.wait_tree(lambda tree: set(session_ids(tree)) - before)
    (sid,) = set(session_ids(tree)) - before
    return sid, "left", [source, sid]


def _scratch(origin, cli, probe):
    sid = _new(cli)
    result = cli("session", "scratch", "on", "--command", probe.command, "--attach-pending", "--target", sid)
    assert result.returncode == 0, (result.stdout, result.stderr)
    return sid, "scratch", [sid]


@pytest.mark.parametrize("make", [_companion, _duplicate, _scratch], ids=["companion", "duplicate", "scratch"])
def test_each_creation_holds_its_program_until_a_terminal_leads_it(origin, ctl_cli, tmp_path, make):
    probe = Probe(tmp_path / "probe")
    sid, pane, sessions = make(origin, ctl_cli, probe)
    ran = len(probe.starts())
    daemon = _scratch_daemon(origin, sid) if pane == "scratch" else _daemon(origin, sid, pane)
    probe.assert_held(count=ran)
    viewer = Viewer(origin, daemon)
    try:
        wait_until(lambda: len(probe.starts()) > ran and len(probe.replies()) == len(probe.starts()), timeout=20)
        assert any(VIEWER_BACKGROUND in reply for reply in probe.replies()), probe.replies()
    finally:
        viewer.stop()
    for each in sessions:
        origin.request("session.close", each)


def test_a_restart_holds_its_program_and_confirms_once_it_runs(origin, ctl_cli, tmp_path):
    probe = Probe(tmp_path / "probe")
    sid = _new(ctl_cli)
    _daemon(origin, sid)
    shell = wait_until(lambda: _rows(origin, sid).get("left", {}).get("leaderPID"))
    result = {}

    def restart():
        result["done"] = ctl_cli(
            "session", "restart", "--command", probe.command, "--attach-pending", "--target", sid, "--pane", "left",
            "--json", timeout=BOUND + 30,
        )
        result["at"] = clock.monotonic()

    thread = threading.Thread(target=restart, daemon=True)
    thread.start()
    probe.assert_held()
    assert "done" not in result, "the restart confirmed before its held program ran"
    wait_until(lambda: _rows(origin, sid).get("left", {}).get("leaderPID") not in (None, shell), timeout=20)
    daemon = _daemon(origin, sid)
    attached = clock.monotonic()
    viewer = Viewer(origin, daemon)
    try:
        wait_until(probe.replies, timeout=20)
        thread.join(BOUND + 30)
        done = result["done"]
        assert done.returncode == 0, (done.stdout, done.stderr)
        assert result["at"] >= attached
        assert VIEWER_BACKGROUND in probe.replies()[0], probe.replies()
    finally:
        viewer.stop()
    assert_ok(origin.request("session.close", sid))


def test_a_desktop_ngterm_ignores_the_intent(adapter, tmp_path):
    instance = adapter.launch(settings=LIVE_SETTINGS)
    try:
        cli = Cli(adapter.ctl_path, instance, adapter.ctl_name)
        probe = Probe(tmp_path / "probe")
        sid = _new(cli, "--command", probe.command, "--attach-pending")
        wait_until(probe.starts, timeout=10)
        assert_ok(Ctl(instance).request("session.close", sid))
    finally:
        adapter.stop(instance)
