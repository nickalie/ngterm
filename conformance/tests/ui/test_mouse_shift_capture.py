"""Who gets the mouse while a person holds Shift over a program that tracks it (Ghostty's `mouseShiftCapture` at the
libghostty-vt pin): the config's `mouse-shift-capture` decides, and for `false` and `true` the program's own request
(XTSHIFTESCAPE, `CSI > 1 s` asks, `CSI > 0 s` refuses) comes first. A Live session gives the request to each terminal
that attaches after it: the app's own after a relaunch, and a viewer's on another machine.

The press decides who has the button until it goes up, which is ngterm's own rule: in Ghostty each event decides."""

import contextlib
import re
import sys

import pytest
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_error, assert_ok, find_session
from agterm_conformance.painted_pane import at
from agterm_conformance.plugin import Ctl
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.shell_profiles import SHELL_START

LIVE = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
HEADLESS = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)
OVER_SSH = 30.0
# sh, bash, zsh, fish and PowerShell, as a user and as root
PROMPT = r"[$#%>❯]\s*\Z"

TRACK = "\x1b[?1002h\x1b[?1006h"
NOTHING, ASKS, REFUSES = "", "\x1b[>1s", "\x1b[>0s"
COL, ROW, LINE, WORD = 4, 6, "alpha beta-gamma delta", "beta-gamma"
FIRST = COL + LINE.index(WORD)
LAST = FIRST + len(WORD) - 1
SCREEN = f"{at(COL, ROW)}{LINE}"
# with Shift (4), the left button and its motion (32)
SHIFT_DRAG = rb"\x1b\[<4;%d;%dM(?:\x1b\[<36;\d+;%dM)+\x1b\[<4;%d;%dm" % (FIRST + 1, ROW + 1, ROW + 1, LAST + 1, ROW + 1)


@pytest.fixture(autouse=True)
def _platform():
    if sys.platform == "darwin":
        pytest.skip("the cells are found by their pixels; a macOS runner's screenshot needs a grant")


def _start_in_shell(ctl, sid, program, pane="left"):
    # a line typed before the shell reads keys can be lost
    ctl.wait_text(sid, PROMPT, timeout=SHELL_START, pane=pane)
    assert_ok(ctl.request("session.type", sid, text=program.shell_line, pane=pane))


def _shift_drag(program):
    with program.ui.holding("shift"):
        program.drag((FIRST, ROW), (LAST, ROW))


def _wait_selected(ctl, sid, text, program):
    def selected(response):
        assert assert_ok(response) == {"text": text}, program.received()
        return True

    ctl.wait_response("session.copy", sid, selected)


def _assert_shift_drag_goes_to(receiver, ctl, sid, program):
    """A drag with Shift over `WORD`: the program reads it and nothing is selected, or it selects and the program reads
    nothing."""
    before = len(program.received())
    _shift_drag(program)
    if receiver == "program":
        program.wait_received(rb"^.{%d}%s$" % (before, SHIFT_DRAG))
        assert_error(ctl.request("session.copy", sid), "no selection")
        return

    _wait_selected(ctl, sid, WORD, program)
    assert program.received_before_key()[before:] == b"", "the program got the drag too"


@pytest.mark.covers("session.new", "behavior:pane.mouse-reports", "behavior:pane.mouse-selection")
@pytest.mark.parametrize(
    ("value", "receivers"),
    [
        ("false", ("selection", "program", "selection")),
        ("true", ("program", "program", "selection")),
        ("never", ("selection", "selection", "selection")),
        ("always", ("program", "program", "program")),
    ],
    ids=["false", "true", "never", "always"],
)
def test_a_shift_drag_goes_where_the_config_and_the_programs_request_say(ctl, ui, value, receivers):
    program = RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        with configured(ctl, f"mouse-shift-capture = {value}\n"):
            for request, receiver in zip((NOTHING, ASKS, REFUSES), receivers, strict=True):
                # a full reset (RIS) takes the request before it back
                program.show(f"\x1bc\x1b[?25l{TRACK}{request}{SCREEN}")
                _assert_shift_drag_goes_to(receiver, ctl, sid, program)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("session.new", "behavior:pane.mouse-reports")
def test_a_program_that_refuses_shift_during_a_shift_drag_still_gets_the_release(ctl, ui):
    program = RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        program.show(f"{TRACK}{ASKS}{SCREEN}")

        def refuse():
            program.wait_received(rb"\x1b\[<36;")
            program.write(f"{REFUSES}{at(COL, ROW + 2)}refused")
            # the terminal reads in order, so the text on the screen says that the refusal applies
            ctl.wait_text(sid, "refused")

        width, _ = program.cell_size
        with ui.holding("shift"):
            start = program.offset(FIRST, ROW)
            ui.drag_by(ui.window(), width * (LAST - FIRST), 0, offset=start, duration=0.3, hold_until=refuse)
        reports = re.findall(rb"\x1b\[<(\d+);\d+;\d+([Mm])", program.received_before_key())
        assert [report for report in reports if report[0] != b"36"] == [(b"4", b"M"), (b"4", b"m")], reports
        _assert_shift_drag_goes_to("selection", ctl, sid, program)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("session.new", "behavior:pane.mouse-reports", "behavior:pane.mouse-selection")
@pytest.mark.parametrize(("change", "next_receiver"), [("asks", "program"), ("shift-goes-up", "selection")],
                         ids=["asks", "shift-goes-up"])
def test_a_shift_drag_stays_a_selection_until_the_button_goes_up(ctl, ui, change, next_receiver):
    program = RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    part = WORD[:4]
    try:
        ctl.wait_mounted(sid, "left")
        program.show(f"{TRACK}{SCREEN}")
        with contextlib.ExitStack() as keys:

            def change_and_go_on():
                _wait_selected(ctl, sid, part, program)
                if change == "asks":
                    program.write(f"{ASKS}{at(COL, ROW + 2)}asked")
                    ctl.wait_text(sid, "asked")
                else:
                    keys.close()
                ui.move(ui.window(), offset=program.offset(LAST, ROW, 0.9))
                _wait_selected(ctl, sid, WORD, program)

            width, _ = program.cell_size
            start = program.offset(FIRST, ROW, 0.1)
            keys.enter_context(ui.holding("shift"))
            ui.drag_by(ui.window(), width * (len(part) - 0.2), 0, offset=start, duration=0.3,
                       hold_until=change_and_go_on)
        _wait_selected(ctl, sid, WORD, program)
        assert program.received_before_key() == b"", "the program got a part of the drag"
        # the key above took the selection away, so this one is new
        _assert_shift_drag_goes_to(next_receiver, ctl, sid, program)
    finally:
        ctl.request("session.close", sid)


@LIVE
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "behavior:pane.mouse-reports", "session.split")
@pytest.mark.parametrize(
    ("value", "request_", "receiver", "pane"),
    [("false", ASKS, "program", "left"), ("false", ASKS, "program", "right"), ("true", REFUSES, "selection", "left")],
    ids=["asks", "asks-in-a-split", "refuses"],
)
def test_a_live_programs_request_for_shift_outlives_a_relaunch(launch, ui_for, value, request_, receiver, pane):
    ctl = launch(settings={"restoreMode": "live"})
    config = ctl.instance.state_dir / "config" / "ghostty.conf"
    lines = config.read_text(encoding="utf-8").rstrip("\n")
    config.write_text(f"{lines}\nmouse-shift-capture = {value}\n", encoding="utf-8")
    assert assert_ok(ctl.request("config.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    if pane == "right":
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
    program = RecordingProgram(ctl, ui_for(ctl))
    _start_in_shell(ctl, sid, program, pane)
    program.show(f"{TRACK}{request_}{SCREEN}")

    ctl = launch.relaunch(ctl)
    program.ui = ui_for(ctl)
    ctl.wait_mounted(sid, pane)
    # it draws again, and does not ask again
    program.show(SCREEN)
    _assert_shift_drag_goes_to(receiver, ctl, sid, program)
    program.end()
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.43.0")
@pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell")
@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
@pytest.mark.covers("live.attach", "behavior:pane.mouse-reports")
def test_a_viewer_that_attaches_later_gives_shift_to_the_program_that_asked(remote_origin, remote_viewer, ui_for):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    program = RecordingProgram(origin, ui_for(viewer))
    sid = assert_ok(origin.request("session.new"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        _start_in_shell(origin, sid, program)
        program.write(f"{TRACK}{ASKS}")
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
        )
        local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
        viewer.wait_mounted(local, "left", timeout=OVER_SSH)
        viewer.wait_tree(
            lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected",
            timeout=OVER_SSH,
        )
        assert_ok(viewer.request("session.select", local))
        program.show(SCREEN)
        _assert_shift_drag_goes_to("program", viewer, local, program)
        program.end()
    finally:
        if local:
            viewer.request("session.close", local)
        origin.request("session.close", sid)
