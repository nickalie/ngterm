"""A viewer's attach to a Live pane gives its terminal back (upstream `97ba1655`, zmx patches 0007 and 0012): an
attach whose terminal stopped reading leaves by a deadline once the session ends, and one ended by a termination signal
restores the terminal's own mode. The Rust build also bounds the leave after the detach key; zmx's detach waits for the
terminal. The viewer is the local stand-in for one attached over
ssh (`live_client`); its terminal is a pty, so these need a POSIX build (`posix-command-line`)."""

import re
import shlex
import signal
import time

import pytest
from agterm_conformance import llvm_profiles
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until

# More output than the viewer's terminal and its connection hold at once.
FLOOD_BYTES = 3_000_000
# What the command prints before it waits, which the viewer's snapshot shows once it joined the session.
READY = "VIEWERREADY"
# The command's own exit status, which a viewer that ends with it (`client_exit_status`) ends with once it learned the
# session's exit.
EXIT_CODE = 7
# The attach's close deadline after the session's end (2 s), with room for the `live.list` polls that see the end.
LEAVE_WITHIN = 6.0
# The attach's close deadline after the detach key (2 s), with room for a loaded machine.
DETACH_LEAVE_WITHIN = 5.0
# A signalled attach restores the terminal at once and ends by the signal.
SIGNAL_LEAVE_WITHIN = 2.0

pytestmark = [
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the pane must be Live"),
    pytest.mark.requires(
        "posix-command-line", reason="the command is a POSIX line and the viewer's terminal a pty; Windows has neither"
    ),
]


@pytest.fixture(scope="module")
def live(adapter):
    instance = adapter.launch(settings={"restoreMode": "live"})
    try:
        yield Ctl(instance)
    finally:
        adapter.stop(instance)


def _daemon(live, sid):
    """The daemon of `sid`'s left pane once the pane runs in it: a row listed before the daemon runs is `absent`, and
    an attach then creates a session of that name."""
    wait_until(lambda: find_session(live.tree(), sid).get(live.vocabulary.backed_key) is True)

    def found():
        rows = assert_ok(live.request(live.vocabulary.command("live.list")))[live.vocabulary.result_key]["entries"]
        return next(
            (
                row["daemon"]
                for row in rows
                if row.get("sessionID") == sid and row["pane"] == "left" and row.get("observation") == "running"
            ),
            None,
        )

    return wait_until(found)


def _listed(live, daemon):
    rows = assert_ok(live.request(live.vocabulary.command("live.list")))[live.vocabulary.result_key]["entries"]
    return any(row["daemon"] == daemon for row in rows)


def _ready(body):
    """A `session.new` command that prints [`READY`], in two halves so its echo does not match, then runs `body`."""
    script = f"printf '%s%s\\n' {READY[:6]} {READY[6:]}; {body}"
    return f"sh -c {shlex.quote(script)}"


def _viewer(live, daemon, **lead):
    """A viewer of `daemon` in raw mode, its snapshot showing [`READY`]: it joined the session, not a new one."""
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    viewer = live.vocabulary.leading_client(live.instance, endpoint, daemon, **lead)
    wait_until(lambda: READY in viewer.output() or viewer.process.poll() is not None)
    assert viewer.process.poll() is None, viewer.output()
    assert not viewer.line_mode()
    return viewer


@pytest.mark.since("0.44.0")
@pytest.mark.covers("session.new")
def test_a_viewer_whose_terminal_stops_reading_leaves_by_a_deadline_once_the_live_command_ends(live, tmp_path):
    go = tmp_path / "go"
    wait = f"while [ ! -e {shlex.quote(str(go))} ]; do sleep 0.1; done"
    flood = f"head -c {FLOOD_BYTES} /dev/zero | tr '\\0' x"
    sid = assert_ok(live.request("session.new", command=_ready(f"{wait}; {flood}; exit {EXIT_CODE}")))["id"]
    live.wait_mounted(sid, "left")
    daemon = _daemon(live, sid)
    with _viewer(live, daemon) as viewer:
        viewer.pause()
        go.touch()
        wait_until(lambda: not _listed(live, daemon), timeout=60)
        ended = time.monotonic()
        while viewer.process.poll() is None and time.monotonic() - ended < LEAVE_WITHIN:
            time.sleep(0.05)
        assert viewer.process.poll() is not None, "the viewer stayed on a terminal that stopped reading"
        status = EXIT_CODE if live.vocabulary.client_exit_status else 0
        assert viewer.process.returncode == status, f"the viewer ended with {viewer.process.returncode}"
        assert viewer.line_mode(), "the viewer left its terminal in raw mode"


@pytest.mark.since("0.44.0")
@pytest.mark.upstream_bug(
    "detach-waits-for-the-terminal",
    reason="zmx leaves a detach through leaveTerminal(.detached) in loop.zig: TCSAFLUSH and a blocking reset with no "
    "deadline, which on macOS wait for a terminal that does not read (scripts/zmx-patches/README.md, 0007 and 0012)",
)
@pytest.mark.covers("live.tree")
# `exec yes` never stops writing; the burst fills the terminal and the attach's queue, then the command waits.
@pytest.mark.parametrize("output", ["exec yes", f"head -c {FLOOD_BYTES} /dev/zero | tr '\\0' x; exec sleep 600"],
                         ids=["endless", "burst"])
def test_the_detach_key_ends_a_viewer_whose_terminal_stops_reading_by_a_deadline(live, tmp_path, output):
    go = tmp_path / "go"
    wait = f"while [ ! -e {shlex.quote(str(go))} ]; do sleep 0.1; done"
    sid = assert_ok(live.request("session.new", command=_ready(f"{wait}; {output}")))["id"]
    live.wait_mounted(sid, "left")
    daemon = _daemon(live, sid)
    try:
        with _viewer(live, daemon, detach_key=True) as viewer:
            viewer.pause()
            go.touch()
            time.sleep(1.0)
            assert viewer.process.poll() is None, viewer.output()
            viewer.send(b"\x1c")
            typed = time.monotonic()
            while viewer.process.poll() is None and time.monotonic() - typed < DETACH_LEAVE_WITHIN:
                time.sleep(0.05)
            assert viewer.process.poll() is not None, "the detach key waited behind the output the terminal did not take"
            assert viewer.process.returncode == 0, f"the detached viewer ended with {viewer.process.returncode}"
            assert viewer.line_mode(), "the detached viewer left its terminal in raw mode"
        assert _listed(live, daemon), "the detach ended the live session"
        assert find_session(live.tree(), sid)[live.vocabulary.backed_key] is True
    finally:
        assert_ok(live.request("session.close", sid))


@pytest.mark.since("0.44.0")
@pytest.mark.covers("live.tree")
# By name: Windows' `signal` has no SIGHUP, and the module is collected there too.
@pytest.mark.parametrize("name", ["SIGTERM", "SIGHUP", "SIGINT"], ids=["term", "hup", "int"])
def test_a_signalled_viewer_gives_its_terminal_back_and_leaves_the_live_session(live, name):
    sid = assert_ok(live.request("session.new", command=_ready("exec sleep 600")))["id"]
    live.wait_mounted(sid, "left")
    daemon = _daemon(live, sid)
    try:
        with _viewer(live, daemon) as viewer:
            viewer.process.send_signal(getattr(signal, name))
            viewer.process.wait(timeout=SIGNAL_LEAVE_WITHIN)
            llvm_profiles.record_if_signalled(
                viewer.process.pid, viewer.process.args[0], viewer.process.returncode, "a signalled viewer",
                terminated=True,
            )
            assert viewer.line_mode(), "the signalled viewer left its terminal in raw mode"
        assert _listed(live, daemon)
        assert sid in session_ids(live.tree())
        assert find_session(live.tree(), sid)[live.vocabulary.backed_key] is True
    finally:
        assert_ok(live.request("session.close", sid))


@pytest.mark.requires(
    "live-any-shell",
    reason="the Rust build's session server answers the program itself; upstream's zmx passes the questions to each "
    "attached terminal",
)
@pytest.mark.covers("session.new")
def test_a_question_of_a_watched_program_gets_one_answer_and_stays_off_the_viewers_terminal(live):
    program = RecordingProgram(live, None)
    sid = assert_ok(live.request("session.new", command=program.command))["id"]
    daemon = _daemon(live, sid)
    program.write(READY)
    questions = {"\x1b[?4m": rb"\x1b\[>4;\d+m", "\x1b[?26n": rb"\x1b\[\?27;[\d;]+n", "\x1b[c": rb"\x1b\[\?[\d;]+c"}
    with _viewer(live, daemon) as viewer:
        # the attach asks its own terminal some of these as it starts
        seen = len(viewer.output())
        program.write("".join(questions))
        # the attributes are the last question, so their answer comes after all the others
        program.wait_received(questions["\x1b[c"])
        program.write("asked")
        wait_until(lambda: "asked" in viewer.output())
        answers = program.received()
        assert [len(re.findall(answer, answers)) for answer in questions.values()] == [1, 1, 1], answers
        assert [question for question in questions if question in viewer.output()[seen:]] == []
    assert_ok(live.request("session.close", sid))
