"""A key that stays down on X11 while the keyboard goes to another window, and while another program grabs it.

The X server repeats a held key as presses into the window that has the focus, with no mark that they are repeats, and
gives the release to a client with a keyboard grab. Upstream's AppKit marks each repeat (`NSEvent.isARepeat`), so a
chord of the app fires once for each press."""

import contextlib
import sys
import time

import pytest
from agterm_conformance.match import active_session_id, assert_ok, find_session, session_ids
from agterm_conformance.other_app import OtherApp
from agterm_conformance.wait import wait_until
from agterm_conformance.x11_keyboard import held_down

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
