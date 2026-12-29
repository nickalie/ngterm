"""The shape of the pointer over a terminal, read from the display: it shows what a drag with the held keys selects
(Ghostty's `modsToMouseShape` at the libghostty-vt pin). The pointer rests in each test, so the keys alone change it."""

import contextlib
import re
import sys

import pytest
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_error, assert_ok, find_session
from agterm_conformance.other_app import OtherApp
from agterm_conformance.painted_pane import at
from agterm_conformance.pointer_shape import HIDDEN, OTHER, PointerShape
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until

BEAM, BLOCK, OWN, HAND = "text", "crosshair", "ew-resize", "pointer"
# cells clear of the key, (column, row) from 0
FROM, TO, REST = (8, 8), (12, 10), (12, 6)
TITLE_BAR = (0.6, 0.02)
LINES = "".join(f"{at(4, row)}r{row:02}-abcdefghijkl" for row in range(5, 13))
MOUSE, OWN_SHAPE = "\x1b[?1002h\x1b[?1006h", f"\x1b]22;{OWN}\x1b\\"


@pytest.fixture(autouse=True)
def _platform():
    if sys.platform == "darwin":
        pytest.skip("the cells are found by their pixels; a macOS runner's screenshot needs a grant")


@contextlib.contextmanager
def _running(ctl, ui):
    recording = RecordingProgram(ctl, ui)
    recording.sid = assert_ok(ctl.request("session.new", command=recording.command))["id"]
    try:
        ctl.wait_mounted(recording.sid, "left")
        yield recording
    finally:
        ctl.request("session.close", recording.sid)


@pytest.fixture
def program(ctl, ui):
    with _running(ctl, ui) as recording:
        yield recording


@pytest.fixture
def pointer(program):
    return PointerShape.of(program, [BEAM, BLOCK, OWN], REST)


@contextlib.contextmanager
def _holding(ui, *keys):
    with contextlib.ExitStack() as held:
        for key in keys:
            held.enter_context(ui.holding(key))
        yield


def _select(ctl, sid):
    assert_ok(ctl.request("session.select", sid))
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("active") is True)


# what the program asks for -> the shape at rest, and with each set of keys
HELD = {
    "text": (LINES, BEAM, {("ctrl", "alt"): BLOCK, ("shift",): BEAM, ("shift", "ctrl", "alt"): BLOCK, ("alt",): BEAM}),
    "own-shape": (LINES + OWN_SHAPE, OWN, {("ctrl", "alt"): BLOCK, ("shift",): BEAM, ("alt",): OWN, ("ctrl",): OWN}),
    "mouse": (
        MOUSE + LINES + OWN_SHAPE, OWN,
        {("ctrl", "alt"): OWN, ("shift",): BEAM, ("shift", "ctrl", "alt"): BLOCK},
    ),
}


@pytest.mark.covers("session.new", "behavior:pane.pointer-shape")
@pytest.mark.parametrize("asked", HELD)
def test_the_held_keys_shape_a_pointer_that_rests(ui, program, pointer, asked):
    content, rest, shapes = HELD[asked]
    program.show(content)
    program.move(*REST)
    pointer.wait(rest)
    for keys, shape in shapes.items():
        with _holding(ui, *keys):
            pointer.wait(shape)
        pointer.wait(rest)
    assert program.received_before_key() == b"", "a key alone reached the program"


@pytest.mark.covers("session.split", "session.focus", "behavior:pane.pointer-shape")
def test_the_pane_without_the_keyboard_follows_the_keys_too(ctl, ui, program, pointer):
    program.show(LINES + OWN_SHAPE)
    assert_ok(ctl.request("session.split", program.sid, mode="on", axis="vertical"))
    ctl.wait_mounted(program.sid, "left", "right")
    ctl.wait_tree(lambda tree: find_session(tree, program.sid)["splitFocused"] is True)
    program.move(*REST)
    pointer.wait(OWN)
    with _holding(ui, "ctrl", "alt"):
        pointer.wait(BLOCK)
    pointer.wait(OWN)


@pytest.mark.covers("session.select", "behavior:pane.pointer-shape")
def test_keys_that_go_up_over_another_session_do_not_stay(ctl, ui, program, pointer):
    program.show(LINES + OWN_SHAPE)
    with _running(ctl, ui) as other:
        _select(ctl, program.sid)
        program.move(*REST)
        pointer.wait(OWN)
        with _holding(ui, "ctrl", "alt"):
            pointer.wait(BLOCK)
            _select(ctl, other.sid)
            pointer.wait(BLOCK)
        pointer.wait(BEAM)
        _select(ctl, program.sid)
        pointer.wait(OWN)


@pytest.mark.covers("session.new", "behavior:pane.pointer-shape")
def test_keys_that_go_up_in_another_program_do_not_stay(ui, program, pointer):
    program.show(LINES + OWN_SHAPE)
    program.move(*REST)
    with OtherApp(ui) as other:
        program.move(*REST)
        with _holding(ui, "ctrl", "alt"):
            pointer.wait(BLOCK)
            other.take_keyboard()
            wait_until(other.has_keyboard)
        program.move(*REST)
        pointer.wait(OWN)


@pytest.mark.covers("config.reload", "behavior:pane.pointer-shape")
def test_a_pointer_that_typing_hid_stays_hidden_when_its_shape_changes(ctl, ui, program, pointer):
    program.show(LINES)
    with configured(ctl, "mouse-hide-while-typing = true"):
        program.move(*REST)
        pointer.wait(BEAM)
        ui.press("x")
        pointer.wait(HIDDEN)
        program.write(OWN_SHAPE)
        with _holding(ui, "ctrl", "alt"):
            ui.press("y")
            program.wait_received(rb"\x1b\x19")
            assert pointer.shown() == HIDDEN
        assert program.received_before_key("z")
        assert pointer.shown() == HIDDEN
        program.move(*FROM)
        pointer.wait(OWN)


def _hide_during_a_drag(ctl, program, other):
    """Presses the left button, drags, shows the other session, releases there, and shows the program again."""
    start, end = program.offset(*FROM), program.offset(*TO)
    window = program.ui.window()
    _, _, width, height = program.ui.frame(window)

    def show_other():
        _select(ctl, other.sid)
        # the other program wrote nothing, so the window shows it when the text is gone
        program.wait_inked([FROM, TO], [False, False])

    program.ui.drag_by(window, (end[0] - start[0]) * width, (end[1] - start[1]) * height, offset=start, steps=8,
                       duration=0.3, hold_until=show_other)
    _select(ctl, program.sid)
    program.wait_inked([FROM, TO], [True, True])


@pytest.mark.covers("session.select", "session.copy", "behavior:pane.mouse-selection")
def test_a_button_that_goes_up_over_another_session_ends_the_drag(ctl, ui, program, pointer):
    program.show(LINES)
    with _running(ctl, ui) as other:
        _select(ctl, program.sid)
        _hide_during_a_drag(ctl, program, other)
        selected = assert_ok(ctl.request("session.copy", program.sid))["text"]
        assert selected.count("\n") == TO[1] - FROM[1], selected
        # the beam comes back only after the move over the program, which a drag still held would select with
        ui.move(ui.window(), offset=TITLE_BAR)
        pointer.wait(OTHER)
        program.move(*REST)
        pointer.wait(BEAM)
        assert assert_ok(ctl.request("session.copy", program.sid)) == {"text": selected}
        ui.mouse_click(ui.window(), offset=program.offset(*REST))
        ctl.wait_response("session.copy", program.sid, lambda response: assert_error(response, "no selection") or True)


@pytest.mark.covers("session.select", "behavior:pane.session-links")
def test_a_link_pressed_before_another_session_shows_does_not_open_at_the_release(ctl, ui, program):
    pointer = PointerShape.of(program, [BEAM, HAND], REST)
    with _running(ctl, ui) as target, _running(ctl, ui) as other:
        _select(ctl, program.sid)
        link = f"\x1b]8;;ngterm://session/{target.sid}\x1b\\{'L' * 12}\x1b]8;;\x1b\\"
        program.show(f"{at(REST[0] - 4, REST[1])}{link}")
        program.move(*REST)

        def show_other():
            _select(ctl, other.sid)
            program.wait_inked([REST], [False])

        with _holding(ui, "ctrl"):
            pointer.wait(HAND)
            ui.drag_by(ui.window(), 0, 0, offset=program.offset(*REST), steps=1, hold_until=show_other)
        ui.press("x")
        wait_until(lambda: other.received() + target.received())
        shown = find_session(ctl.tree(), other.sid)["active"]
        assert shown is True and target.received() == b"", "the link of the hidden session opened"
        _select(ctl, program.sid)
        program.move(*REST)
        with _holding(ui, "ctrl"):
            pointer.wait(HAND)
            ui.mouse_click(ui.window(), offset=program.offset(*REST))
        ctl.wait_tree(lambda tree: find_session(tree, target.sid).get("active") is True)


@pytest.mark.covers("session.select", "behavior:pane.mouse-reports")
def test_a_program_gets_the_release_of_its_button_over_another_session_one_time(ctl, ui, program):
    program.show(MOUSE + LINES)
    with _running(ctl, ui) as other:
        _select(ctl, program.sid)
        _hide_during_a_drag(ctl, program, other)
        release = rb"\x1b\[<0;\d+;\d+m"
        program.wait_received(release)
        program.move(*REST)
        reports = program.received_before_key()
        assert len(re.findall(release, reports)) == 1 and reports.endswith(b"m"), reports
