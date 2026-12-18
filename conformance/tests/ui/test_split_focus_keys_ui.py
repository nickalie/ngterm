"""The split focus keys as a user presses them: Focus Left Pane and Focus Right Pane of the keymap, and Ghostty's
`goto_split` keybinds. An extension of ngterm's own: upstream performs no `goto_split`, so the reference skips these
cases.

Both panes run `cat`, which echoes what reaches it: a word typed after the key shows which pane has the keyboard, and
a key that moved the focus leaves no bytes in either pane. With no pane in a direction, Linux and Windows wrap around
to the other pane, and macOS does nothing."""

import contextlib
import re
import sys
import uuid

import pytest
from agterm_conformance.command_line import CommandLines, login_shell_print
from agterm_conformance.ghostty_config import configured
from agterm_conformance.link_clicks import shot
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.wait import wait_until

MACOS = sys.platform == "darwin"
FOCUS_LEFT, FOCUS_RIGHT = ("cmd+alt+left", "cmd+alt+right") if MACOS else ("ctrl+shift+left", "ctrl+shift+right")
GOTO_LEFT, GOTO_RIGHT, GOTO_UP, GOTO_DOWN = (f"ctrl+alt+{arrow}" for arrow in ("left", "right", "up", "down"))
ECHOED_GOTO_LEFT = r"\^\[\[1;7D"
CTRL, SUPER = 0xFFE3, 0xFFEB


@pytest.fixture(autouse=True)
def _ngterm_only(adapter):
    if adapter.name != "rust":
        pytest.skip("goto_split is ngterm's own extension; upstream does not perform it")


def _text(ctl, sid, pane):
    return assert_ok(ctl.request("session.text", sid, all=True, pane=pane))["text"]


def _marker():
    return f"up-{uuid.uuid4().hex[:8]}"


def _cat_line(marker):
    """A line for a pane's shell: its marker shows when the shell runs the line, with the echo of the terminal on."""
    return login_shell_print(marker, powershell=False).rstrip("\n") + "; cat\n"


@pytest.fixture
def cat(ctl):
    sid = assert_ok(ctl.request("session.new", command="cat"))["id"]
    ctl.wait_mounted(sid, "left")
    try:
        assert_ok(ctl.request("session.type", sid, pane="left", text="cat-reads\n"))
        ctl.wait_text(sid, r"cat-reads[\s\S]*cat-reads", all=True, pane="left")
        yield sid
    finally:
        ctl.request("session.close", sid)


def _split(ctl, sid, axis="vertical"):
    """Splits the session; the new right or bottom pane runs `cat` too and has the focus."""
    assert_ok(ctl.request("session.split", sid, mode="on", axis=axis))
    ctl.wait_mounted(sid, "right")
    marker = _marker()
    assert_ok(ctl.request("session.type", sid, pane="right", text=_cat_line(marker)))
    ctl.wait_text(sid, marker, all=True, pane="right")


class _Keyboard:
    """Types a new word at each step and finds the pane that got it."""

    def __init__(self, ctl, ui, sid):
        self.ctl, self.ui, self.sid, self.words = ctl, ui, sid, 0

    def is_in(self, pane, after):
        def focused():
            node = find_session(self.ctl.tree(), self.sid)
            assert node["splitFocused"] is (pane == "right"), f"{after}: the focus is not in the {pane} pane"
            return True

        wait_until(focused)
        self.words += 1
        word = f"word{self.words}-"
        self.ui.type_text(word)
        self.ctl.wait_text(self.sid, re.escape(word), pane=pane, all=True)
        other = "left" if pane == "right" else "right"
        assert word not in _text(self.ctl, self.sid, other), after

    def moves(self, steps):
        for key, pane in steps:
            self.ui.press(key)
            self.is_in(pane, key)

    def leaked_nothing(self):
        for pane in ("left", "right"):
            text = _text(self.ctl, self.sid, pane)
            assert "^" not in text, f"a focus key reached the program of the {pane} pane: {text!r}"


@pytest.mark.covers("behavior:pane.binding-actions", "field:tree.session.splitFocused")
@pytest.mark.parametrize("axis", ["vertical", "horizontal"])
def test_the_focus_pane_keys_move_the_keyboard_between_the_panes(ctl, ui, cat, axis):
    _split(ctl, cat, axis)
    keyboard = _Keyboard(ctl, ui, cat)
    keyboard.is_in("right", "a new split")
    keyboard.moves([(FOCUS_LEFT, "left"), (FOCUS_LEFT, "left"), (FOCUS_RIGHT, "right"), (FOCUS_RIGHT, "right")])
    keyboard.leaked_nothing()
    shot(ui, f"focus-pane-keys-{axis}")


@pytest.mark.skipif(MACOS, reason="macOS does not wrap around, and its keymap takes Ctrl+Option+Up and Down first")
@pytest.mark.covers("behavior:pane.binding-actions", "field:tree.session.splitFocused")
@pytest.mark.parametrize("axis", ["vertical", "horizontal"])
def test_ghosttys_default_goto_split_keys_move_the_keyboard_and_wrap_around(ctl, ui, cat, axis):
    _split(ctl, cat, axis)
    keyboard = _Keyboard(ctl, ui, cat)
    keyboard.is_in("right", "a new split")
    back, forth = (GOTO_LEFT, GOTO_RIGHT) if axis == "vertical" else (GOTO_UP, GOTO_DOWN)
    keyboard.moves([(back, "left"), (forth, "right")])
    shot(ui, f"goto-split-{axis}")
    keyboard.moves([(forth, "left"), (back, "right")])
    # across the axis too: with two panes, every direction wraps around to the other one
    across = (GOTO_UP, GOTO_DOWN) if axis == "vertical" else (GOTO_LEFT, GOTO_RIGHT)
    keyboard.moves([(across[0], "left"), (across[1], "right")])
    keyboard.leaked_nothing()


def _press_ctrl_super(ui, key):
    """Super is Command on macOS. The `atspi` driver's chords have no Super key: XTest posts it."""
    if MACOS:
        ui.press(f"ctrl+cmd+{key}")
        return
    from Xlib import X
    from Xlib.ext import xtest

    codes = [ui.connection.keysym_to_keycode(symbol) for symbol in (CTRL, SUPER, ord(key))]
    for kind, order in ((X.KeyPress, codes), (X.KeyRelease, reversed(codes))):
        for code in order:
            xtest.fake_input(ui.connection, kind, code)
            ui.connection.sync()


@pytest.mark.skipif(sys.platform == "win32", reason="the uia driver's chords have no Super key")
@pytest.mark.covers("behavior:pane.binding-actions", "field:tree.session.splitFocused")
def test_ctrl_super_brackets_move_the_keyboard_to_the_previous_and_next_pane(ctl, ui, cat):
    _split(ctl, cat)
    keyboard = _Keyboard(ctl, ui, cat)
    keyboard.is_in("right", "a new split")
    for key, pane in (("[", "left"), ("[", "right"), ("]", "left"), ("]", "right")):
        _press_ctrl_super(ui, key)
        keyboard.is_in(pane, f"ctrl+super+{key}")
    keyboard.leaked_nothing()


@pytest.mark.covers("behavior:pane.binding-actions", "session.split", "field:tree.session.splitFocused")
def test_goto_split_switches_which_pane_of_a_hidden_split_shows(ctl, ui, cat):
    _split(ctl, cat)
    assert_ok(ctl.request("session.split", cat, mode="off"))
    keyboard = _Keyboard(ctl, ui, cat)
    # hiding the split picks the pane that shows: start from the left one
    assert_ok(ctl.request("session.focus", cat, pane="left"))
    keyboard.is_in("left", "a hidden split")
    keyboard.moves([(GOTO_RIGHT, "right"), (GOTO_LEFT, "left")])
    assert find_session(ctl.tree(), cat)["split"] is False
    keyboard.leaked_nothing()
    shot(ui, "hidden-split")


@pytest.mark.requires("posix-command-line", reason="the terminal line echoes a key's bytes as ^[, a console does not")
@pytest.mark.covers("behavior:pane.binding-actions")
def test_with_no_split_the_program_gets_the_default_goto_split_key(ctl, ui, cat):
    ui.press(GOTO_LEFT)
    ctl.wait_text(cat, ECHOED_GOTO_LEFT, all=True)
    shot(ui, "no-split-program-gets-key")
    # a closed split gives the key back to the program
    _split(ctl, cat)
    ui.press(GOTO_LEFT)
    _Keyboard(ctl, ui, cat).is_in("left", GOTO_LEFT)
    assert_ok(ctl.request("session.split.close", cat))
    ui.press(GOTO_LEFT)
    ctl.wait_text(cat, rf"{ECHOED_GOTO_LEFT}[\s\S]*{ECHOED_GOTO_LEFT}", all=True)


BINDS = {
    "ctrl+h": "left", "ctrl+l": "right", "ctrl+k": "up", "ctrl+j": "down", "ctrl+b": "previous", "ctrl+n": "next",
}  # fmt: skip


@pytest.mark.covers("behavior:pane.binding-actions", "config.reload", "field:tree.session.splitFocused")
def test_goto_split_keybinds_of_the_config_move_the_keyboard(ctl, ui, cat):
    with configured(ctl, "".join(f"keybind = {key}=goto_split:{focus}\n" for key, focus in BINDS.items())):
        _split(ctl, cat)
        keyboard = _Keyboard(ctl, ui, cat)
        keyboard.is_in("right", "a new split")
        keyboard.moves([("ctrl+h", "left"), ("ctrl+l", "right"), ("ctrl+b", "left"), ("ctrl+b", "right")])
        keyboard.moves([("ctrl+n", "left"), ("ctrl+n", "right")])
        assert_ok(ctl.request("session.split", cat, mode="on", axis="horizontal"))
        keyboard.moves([("ctrl+k", "left"), ("ctrl+j", "right")])
        keyboard.leaked_nothing()


@pytest.mark.requires("posix-command-line", reason="the terminal line echoes a key's bytes as ^[, a console does not")
@pytest.mark.covers("behavior:pane.binding-actions", "config.reload", "field:tree.session.splitFocused")
def test_an_unbound_default_goto_split_key_goes_to_the_program(ctl, ui, cat):
    with configured(ctl, f"keybind = {GOTO_LEFT}=unbind\n"):
        _split(ctl, cat)
        keyboard = _Keyboard(ctl, ui, cat)
        ui.press(GOTO_LEFT)
        ctl.wait_text(cat, ECHOED_GOTO_LEFT, pane="right", all=True)
        keyboard.is_in("right", f"{GOTO_LEFT} unbound")


@contextlib.contextmanager
def _scratch(ctl, ui, sid, lines):
    marker = _marker()
    command = lines.then(f"echo {marker}", lines.hold())
    assert_ok(ctl.request("session.scratch", sid, mode="on", command=command))
    try:
        ctl.wait_mounted(sid, "scratch")
        ctl.wait_text(sid, marker, pane="scratch", all=True)
        yield lambda pattern: ctl.wait_text(sid, pattern, pane="scratch", all=True)
    finally:
        ctl.request("session.scratch", sid, mode="off")


@contextlib.contextmanager
def _overlay(ctl, ui, sid, lines):
    def shows(pattern):
        ctl.wait_response(
            "session.overlay.text", sid, lambda response: response.ok and re.search(pattern, response.result["text"])
        )

    marker = _marker()
    command = lines.then(f"echo {marker}", lines.hold())
    assert_ok(ctl.request("session.overlay.open", sid, command=command))
    try:
        shows(marker)
        yield shows
    finally:
        ctl.request("session.overlay.close", sid)


@contextlib.contextmanager
def _quick_terminal(ctl, ui, sid, lines):
    def shows(pattern):
        ctl.wait_response(
            "quick.text", None, lambda response: response.ok and re.search(pattern, response.result["text"]), all=True
        )

    assert_ok(ctl.request("quick", mode="show"))
    try:
        panel = ui.find("quick-terminal")
        if ui.name == "atspi":
            # a window manager gives a new window the keyboard, and Xvfb has none
            ui._activate(panel)
        # a terminal that has not started takes no key
        shows(r"\S")
        marker = _marker()
        assert_ok(ctl.request("quick.type", text=_cat_line(marker)))
        shows(marker)
        yield shows
    finally:
        # the shell outlives the panel: end its `cat`
        ctl.request("quick.type", text="\x03")
        ctl.request("quick", mode="hide")


@contextlib.contextmanager
def _zoom(ctl, ui, sid, lines):
    assert_ok(ctl.request("surface.zoom", "active", mode="show"))
    try:
        ui.find("terminal-zoom")
        yield lambda pattern: ctl.wait_text(sid, pattern, pane="right", all=True)
    finally:
        ctl.request("surface.zoom", "active", mode="hide")


@pytest.mark.covers(
    "behavior:pane.binding-actions", "session.scratch", "session.overlay.open", "session.overlay.text", "surface.zoom",
    "quick", "quick.type", "quick.text", "ui:quick-terminal", "ui:terminal-zoom", "field:tree.session.splitFocused",
)  # fmt: skip
@pytest.mark.parametrize(
    "cover", [_scratch, _overlay, _quick_terminal, _zoom], ids=["scratch", "overlay", "quick-terminal", "zoom"]
)
def test_goto_split_moves_nothing_from_a_terminal_over_the_split(ctl, ui, cat, adapter, cover):
    """The program of the covering terminal gets the key, and the words typed before and after it."""
    _split(ctl, cat)
    with cover(ctl, ui, cat, CommandLines.of(adapter, "scratch commands and overlay programs")) as shows:
        ui.type_text("over-one")
        shows("over-one")
        ui.press(GOTO_LEFT)
        # a Windows console does not echo a key's bytes as ^[
        if adapter.has("posix-command-line"):
            shows(ECHOED_GOTO_LEFT)
        ui.type_text("over-two")
        shows("over-two")
        assert find_session(ctl.tree(), cat)["splitFocused"] is True
        shot(ui, f"over-{cover.__name__.strip('_')}")
    _Keyboard(ctl, ui, cat).is_in("right", "the cover closed")


@contextlib.contextmanager
def _dashboard(ctl, ui, sid):
    assert_ok(ctl.request("dashboard", targets=[sid]))
    try:
        ui.find("dashboard")
        yield "dashboard"
    finally:
        ctl.request("dashboard", close=True)


@contextlib.contextmanager
def _command_palette(ctl, ui, sid):
    ui.press("ctrl+shift+p")
    try:
        ui.find("command-palette", role="text-field")
        yield "command-palette"
    finally:
        # with the palette closed, Escape goes to the program of the pane
        if ui.all("command-palette"):
            ui.press("escape")
            ui.absent("command-palette")


@pytest.mark.covers(
    "behavior:pane.binding-actions", "dashboard", "ui:dashboard", "ui:command-palette",
    "field:tree.session.splitFocused",
)  # fmt: skip
@pytest.mark.parametrize("cover", [_dashboard, _command_palette], ids=["dashboard", "command-palette"])
def test_goto_split_moves_nothing_under_the_dashboard_or_a_picker(ctl, ui, cat, cover):
    _split(ctl, cat)
    with cover(ctl, ui, cat) as ui_id:
        ui.press(GOTO_LEFT)
        shot(ui, f"under-{ui_id}")
        # Escape follows the key in the same input queue: a closed cover is past both
        ui.press("escape")
        ui.absent(ui_id)
    _Keyboard(ctl, ui, cat).is_in("right", f"{GOTO_LEFT} under the {ui_id}")
