"""The quick terminal from the keyboard on Linux and Windows: the keymap's `global-hotkey`, pressed while another
program has the keyboard, and the chord inside the app. The panel hides when it loses the keyboard, and its shell stays
(upstream's `QuickTerminalController`). `test_quick_panel` has the macOS panel."""

import os
import re
import signal
import sys
import time

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.other_app import OtherApp
from agterm_conformance.wait import wait_until
from agterm_conformance.x11_keyboard import held_down, second_layout


@pytest.fixture(autouse=True)
def _platform():
    if sys.platform == "darwin":
        pytest.skip("the ax driver presses keys in the app only")


@pytest.fixture
def other(ui):
    with OtherApp(ui) as window:
        yield window


@pytest.fixture
def hotkey(ctl):
    """`hotkey(chord)` gives the keymap that global hotkey, or none."""
    path = ctl.instance.state_dir / "config" / "keymap.conf"

    def bind(chord):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"global-hotkey {chord}\n" if chord else "", encoding="utf-8")
        assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}

    yield bind
    ctl.request("quick", mode="hide")
    path.unlink(missing_ok=True)
    ctl.request("keymap.reload")


def _take_panel(ctl, ui):
    """The panel is up and has the keyboard."""
    _shown(ctl, True)
    panel = ui.find("quick-terminal")
    if ui.name == "atspi":
        # a window manager gives a new window the keyboard, and Xvfb has none
        ui._activate(panel)
    else:
        wait_until(lambda: (ui.user32.GetForegroundWindow() or 0) == panel.handle.hwnd)
    # a terminal that has not started takes no key
    ctl.wait_response("quick.text", None, lambda response: response.ok and response.result["text"].strip())


def _shown(ctl, visible):
    ctl.wait_tree(lambda tree: tree["tree"]["quickVisible"] is visible)


def _press_elsewhere(ui, other, chord):
    other.take_keyboard()
    wait_until(other.has_keyboard)
    ui.press_in_front(chord)


def _press_until(ctl, ui, other, chord, visible):
    """The hotkey's thread takes the chord a moment after the reload answers: presses it until the panel follows."""

    def followed():
        if ctl.tree()["tree"]["quickVisible"] is not visible:
            _press_elsewhere(ui, other, chord)
            _shown(ctl, visible)
        return True

    followed.__qualname__ = f"{chord} toggled the quick terminal"
    wait_until(followed, timeout=30.0)


def _run(ctl, ui, marker):
    """A line typed key by key runs in the quick terminal, which has the keyboard."""
    ui.press_in_front(*("space" if char == " " else char for char in f"echo {marker}"), "return")
    _ran(ctl, marker)


def _ran(ctl, marker):
    ctl.wait_response(
        "quick.text", None, lambda response: re.search(rf"(?m)^{marker}\s*$", response.result["text"]), all=True
    )


@pytest.mark.covers("quick.text", "keymap.reload", "field:tree.quickVisible")
def test_the_global_hotkey_toggles_the_quick_terminal_while_another_program_has_the_keyboard(ctl, ui, other, hotkey):
    hotkey("ctrl+alt+u")
    _press_until(ctl, ui, other, "ctrl+alt+u", True)
    _take_panel(ctl, ui)
    _run(ctl, ui, "from-hotkey")
    ui.press_in_front("ctrl+alt+u")
    _shown(ctl, False)
    ui.absent("quick-terminal")


@pytest.mark.covers("keymap.reload", "field:tree.quickVisible")
def test_a_reload_moves_the_global_hotkey(ctl, ui, other, hotkey):
    hotkey("ctrl+alt+u")
    _press_until(ctl, ui, other, "ctrl+alt+u", True)
    ui.press_in_front("ctrl+alt+u")
    _shown(ctl, False)
    hotkey("f8")
    _press_until(ctl, ui, other, "f8", True)
    ui.press_in_front("f8")
    _shown(ctl, False)
    # the old chord is free: the next press of the new one finds the panel hidden, and shows it
    _press_elsewhere(ui, other, "ctrl+alt+u")
    ui.press_in_front("f8")
    _shown(ctl, True)
    # a show and a hide of the old chord and the new one would end hidden: a panel that runs a line is past both
    _take_panel(ctl, ui)
    _run(ctl, ui, "after-the-reload")
    _shown(ctl, True)


@pytest.mark.covers("keymap.reload", "field:tree.quickVisible")
def test_a_second_tap_with_the_modifiers_still_held_hides_the_quick_terminal(ctl, ui, other, hotkey):
    hotkey("ctrl+alt+u")
    _press_until(ctl, ui, other, "ctrl+alt+u", True)
    ui.press_in_front("ctrl+alt+u")
    _shown(ctl, False)
    other.take_keyboard()
    wait_until(other.has_keyboard)
    with ui.holding_in_front("ctrl"), ui.holding_in_front("alt"):
        ui.press_in_front("u")
        _take_panel(ctl, ui)
        # the panel took the keyboard with no Alt of its own, which would end the held one
        ui.press_in_front("u")
        _shown(ctl, False)


@pytest.mark.covers("ui:quick-terminal", "quick.text", "field:tree.quickVisible")
def test_the_quick_terminal_hides_when_it_loses_the_keyboard_and_keeps_its_shell(ctl, ui, other):
    try:
        ui.press("ctrl+`")
        _take_panel(ctl, ui)
        _run(ctl, ui, "kept-shell")
        other.take_keyboard()
        _shown(ctl, False)
        ui.absent("quick-terminal")
        assert_ok(ctl.request("quick", mode="show"))
        _shown(ctl, True)
        _ran(ctl, "kept-shell")
    finally:
        ctl.request("quick", mode="hide")


@pytest.mark.covers("ui:quick-terminal", "field:tree.quickVisible")
def test_the_quick_terminal_stays_while_another_program_grabs_the_keyboard(ctl, ui, other):
    """The press of a hotkey is such a grab: a panel that hid on it would show again on the toggle."""
    if ui.name != "atspi":
        pytest.skip("a keyboard grab of X11")
    try:
        ui.press("ctrl+`")
        _take_panel(ctl, ui)
        with other.grabbing_keyboard():
            pass
        # a panel that hid reads no line
        _run(ctl, ui, "after-the-grab")
        _shown(ctl, True)
    finally:
        ctl.request("quick", mode="hide")


@pytest.mark.covers("ui:quick-terminal", "field:tree.quickVisible")
def test_the_chord_in_the_quick_terminal_hides_it(ctl, ui):
    try:
        ui.press("ctrl+`")
        _take_panel(ctl, ui)
        _run(ctl, ui, "has-the-keys")
        ui.press_in_front("ctrl+`")
        _shown(ctl, False)
        ui.absent("quick-terminal")
    finally:
        ctl.request("quick", mode="hide")


@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="the keys of the instance's own X display")
@pytest.mark.covers("ui:quick-terminal", "field:tree.quickVisible")
def test_a_held_chord_shows_the_quick_terminal_and_leaves_it_shown(ctl, ui):
    try:
        with ui.holding("ctrl"), held_down(ui, "grave"):
            _take_panel(ctl, ui)
            # the keyboard repeats into the panel after 660 ms, each 40 ms
            end = time.monotonic() + 1.5
            while time.monotonic() < end:
                assert ctl.tree()["tree"]["quickVisible"] is True
        ui.press_in_front("ctrl+`")
        _shown(ctl, False)
    finally:
        ctl.request("quick", mode="hide")


@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="the keys of the instance's own X display")
@pytest.mark.covers("ui:quick-terminal", "quick.text", "field:tree.quickVisible")
def test_a_held_chord_that_goes_up_before_the_app_sees_the_panel_take_the_keyboard_leaves_it_shown(ctl, ui):
    """An app that is busy finds the change of the keyboard, the repeats and the release in its queue at one time."""
    try:
        with ui.holding("ctrl"):
            try:
                with held_down(ui, "grave"):
                    _shown(ctl, True)
                    panel = ui._window(ui.find("quick-terminal"))
                    os.kill(ui.instance.process.pid, signal.SIGSTOP)
                    panel.set_input_focus(ui.X.RevertToParent, ui.X.CurrentTime)
                    ui.connection.sync()
                    # the keyboard repeats into the panel after 660 ms, each 40 ms
                    time.sleep(1.5)
            finally:
                os.kill(ui.instance.process.pid, signal.SIGCONT)
        # the line comes after the held key in the queue
        _run(ctl, ui, "after-the-hold")
        _shown(ctl, True)
    finally:
        ctl.request("quick", mode="hide")


@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="the keys of the instance's own X display")
@pytest.mark.covers("ui:quick-terminal", "quick.text", "field:tree.quickVisible")
def test_a_chord_held_while_the_layout_changes_leaves_the_quick_terminal_shown(ctl, ui):
    try:
        with second_layout(ui) as select_layout:
            with ui.holding("ctrl"), held_down(ui, "grave"):
                _take_panel(ctl, ui)
                select_layout(1)
                # the keyboard repeats after 660 ms, each 40 ms
                time.sleep(1.5)
            select_layout(0)
            _run(ctl, ui, "after-the-hold")
            _shown(ctl, True)
    finally:
        ctl.request("quick", mode="hide")
