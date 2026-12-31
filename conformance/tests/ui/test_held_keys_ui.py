"""A key that stays down on X11 while the keyboard goes to another window, and while another program grabs it.

The X server repeats a held key as presses into the window that has the focus, with no mark that they are repeats, and
gives the release to a client with a keyboard grab. Upstream's AppKit marks each repeat (`NSEvent.isARepeat`), so a
chord of the app fires once for each press. A program that asked for the Kitty protocol's events reads one press and one
release for each key that goes down."""

import contextlib
import sys
import time

import pytest
from agterm_conformance.match import active_session_id, assert_ok, find_session, session_ids
from agterm_conformance.other_app import OtherApp
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until
from agterm_conformance.x11_keyboard import held_down, second_layout

pytestmark = pytest.mark.skipif(
    not sys.platform.startswith("linux"), reason="the keys of the instance's own X display"
)
# the keyboard repeats after 660 ms, each 40 ms
HOLD = 1.5


@pytest.fixture
def app(launch, ui_for):
    ctl = launch()
    ui = ui_for(ctl)
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    return ctl, ui


def _x_windows(ui):
    root, pid = ui.connection.screen().root, ui.connection.intern_atom("_NET_WM_PID")
    shown = [window for window in root.query_tree().children if window.get_attributes().map_state == ui.X.IsViewable]
    owners = [(window, window.get_full_property(pid, ui.Xatom.CARDINAL)) for window in shown]
    return [window for window, owner in owners if owner is not None and owner.value[0] == ui.pid]


def _windows(ctl):
    return [window for window in assert_ok(ctl.request("window.list"))["windows"] if window["open"]]


def _flagged(ctl):
    tree = ctl.tree()
    return find_session(tree, active_session_id(tree)).get("flagged") is True


@pytest.mark.covers("window.list")
def test_a_held_new_window_chord_opens_one_window(app):
    ctl, ui = app
    (first,) = _x_windows(ui)
    with ui.holding("ctrl"), ui.holding("shift"), held_down(ui, "n"):
        # a window manager gives a new window the keyboard, and Xvfb has none
        second = wait_until(lambda: next((window for window in _x_windows(ui) if window.id != first.id), None))
        second.set_input_focus(ui.X.RevertToParent, ui.X.CurrentTime)
        ui.connection.sync()
        time.sleep(HOLD)
        assert len(_windows(ctl)) == 2
    ui.press_in_front("ctrl+shift+n")
    wait_until(lambda: len(_windows(ctl)) == 3)


@pytest.mark.covers("field:tree.session.flagged")
def test_a_chord_whose_key_goes_up_under_the_grab_of_another_program_fires_at_its_next_press(app):
    ctl, ui = app
    with OtherApp(ui) as other, contextlib.ExitStack() as grab:
        with ui.holding("ctrl"), ui.holding("shift"), held_down(ui, "g"):
            wait_until(lambda: _flagged(ctl))
            grab.enter_context(other.grabbing_keyboard())
        grab.close()
        ui.press_in_front("ctrl+shift+g")
        wait_until(lambda: not _flagged(ctl))


@pytest.mark.covers("field:tree.session.flagged")
def test_a_pointer_that_comes_into_the_window_does_not_fire_a_held_chord_again(app):
    """The X server sends the keys that are down with the pointer's entry too, not only with the focus."""
    ctl, ui = app
    (window,) = _x_windows(ui)
    window.configure(x=0, y=0, width=700, height=500)
    ui.connection.sync()
    ui._pointer_move(900, 600)
    with ui.holding("ctrl"), ui.holding("shift"), held_down(ui, "g"):
        wait_until(lambda: _flagged(ctl))
        # the keyboard repeats after 660 ms, each 40 ms
        time.sleep(0.8)
        for _ in range(3):
            ui._pointer_move(350, 250)
            time.sleep(0.1)
            assert _flagged(ctl)
            ui._pointer_move(900, 600)
            time.sleep(0.1)
            assert _flagged(ctl)


# longer than the app waits for its next window to get the keyboard, 150 ms
AWAY = 0.6


@pytest.fixture
def program(app):
    ctl, ui = app
    recording = RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new", command=recording.command))["id"]
    ctl.wait_mounted(sid, "left")
    recording.show("\x1b[>11u")
    return recording


@pytest.mark.covers("field:tree.session.flagged", "behavior:pane.typing")
@pytest.mark.parametrize("modifiers", ["stay-down", "go-up-away"])
def test_a_chord_held_while_another_program_had_the_keyboard_types_nothing(app, program, modifiers):
    ctl, ui = app
    with OtherApp(ui) as other, contextlib.ExitStack() as held:
        ui._activate()
        held.enter_context(ui.holding_in_front("ctrl"))
        held.enter_context(ui.holding_in_front("shift"))
        with held_down(ui, "g"):
            wait_until(lambda: _flagged(ctl))
            other.take_keyboard()
            if modifiers == "go-up-away":
                held.close()
            time.sleep(AWAY)
            ui._activate()
            time.sleep(HOLD)
            assert _flagged(ctl)
    ui.press_in_front("y")
    program.wait_received(rb"\x1b\[121;1:3u")
    assert program.received() == b"\x1b[121u\x1b[121;1:3u"
    ui.press_in_front("ctrl+shift+g")
    wait_until(lambda: not _flagged(ctl))


@pytest.mark.covers("session.new", "behavior:pane.typing")
def test_a_letter_held_while_another_program_had_the_keyboard_waits_for_its_next_press(app, program):
    _, ui = app
    with OtherApp(ui) as other, held_down(ui, "x"):
        program.wait_received(rb"\x1b\[120;1:2u")
        other.take_keyboard()
        program.wait_received(rb"\x1b\[120;1:3u")
        time.sleep(AWAY)
        ui._activate()
        time.sleep(HOLD)
    ui.press_in_front("x")
    program.wait_received(rb"\x1b\[120;1:3u\x1b\[120u\x1b\[120;1:3u")
    assert program.received().partition(b"\x1b[120;1:3u")[2] == b"\x1b[120u\x1b[120;1:3u"


@pytest.mark.covers("session.new", "behavior:pane.typing")
def test_a_letter_held_over_a_layout_change_goes_up_as_the_key_that_went_down(app, program):
    _, ui = app
    with second_layout(ui) as select:
        with held_down(ui, "x"):
            program.wait_received(rb"\x1b\[120;1:2u")
            select(1)
            time.sleep(HOLD)
        program.wait_received(rb"\x1b\[120;1:3u")
        # the same key, which types a Russian letter now
        with held_down(ui, "x"):
            pass
        program.wait_received(rb"\x1b\[1095;1:3u")
    events = program.received().replace(b"\x1b[120;1:2u", b"")
    assert events == b"\x1b[120u\x1b[120;1:3u\x1b[1095u\x1b[1095;1:3u"
