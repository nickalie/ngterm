"""The bytes that a program reads for the keys a person presses: Ghostty's key encoder at the libghostty-vt pin
(`input/key_encode.zig`, `function_keys.zig` and `kitty.zig`).

On Windows the pseudoconsole stands between the terminal and the program. It knows no Kitty keyboard protocol, so those
tests do not run there (`test_pane_keys`).

A test sets each mode with `show`, which waits until the window draws what comes after it: a key goes to the terminal
on a path of its own, and can come before a mode that the program only wrote."""

import sys
import time

import pytest
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until
from agterm_conformance.x11_keyboard import dead_acute, held_down

WINDOWS = sys.platform == "win32"
X11 = pytest.mark.skipif(not sys.platform.startswith("linux"), reason="the keys of the instance's own X display")
KITTY = pytest.mark.skipif(WINDOWS, reason="the pseudoconsole drops the Kitty keyboard protocol")


@pytest.fixture(autouse=True)
def _platform():
    if sys.platform == "darwin":
        pytest.skip("the chords are those that Linux and Windows leave to the program")


@pytest.fixture
def program(ctl, ui):
    recording = RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new", command=recording.command))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        yield recording
    finally:
        ctl.request("session.close", sid)


# Chords that neither ngterm nor Ghostty binds by default.
LEGACY = {
    "functions": {
        "f1": b"\x1bOP", "f2": b"\x1bOQ", "f3": b"\x1bOR", "f4": b"\x1bOS", "f5": b"\x1b[15~", "f6": b"\x1b[17~",
        "f7": b"\x1b[18~", "f8": b"\x1b[19~", "f9": b"\x1b[20~", "f10": b"\x1b[21~", "f12": b"\x1b[24~",
    },
    "modified-functions": {
        "shift+f1": b"\x1b[1;2P", "ctrl+f2": b"\x1b[1;5Q", "alt+f5": b"\x1b[15;3~", "ctrl+shift+f6": b"\x1b[17;6~",
        "ctrl+alt+shift+f12": b"\x1b[24;8~",
    },
    "cursor": {
        "up": b"\x1b[A", "down": b"\x1b[B", "right": b"\x1b[C", "left": b"\x1b[D", "home": b"\x1b[H",
        "end": b"\x1b[F", "page-up": b"\x1b[5~", "page-down": b"\x1b[6~", "forward-delete": b"\x1b[3~",
    },
    "modified-cursor": {
        "ctrl+up": b"\x1b[1;5A", "alt+left": b"\x1b[1;3D", "ctrl+right": b"\x1b[1;5C", "ctrl+home": b"\x1b[1;5H",
        "alt+page-down": b"\x1b[6;3~", "ctrl+forward-delete": b"\x1b[3;5~", "alt+shift+home": b"\x1b[1;4H",
    },
    "control": {
        "ctrl+a": b"\x01", "ctrl+z": b"\x1a", "ctrl+space": b"\x00", "ctrl+\\": b"\x1c", "alt+b": b"\x1bb",
        "alt+shift+b": b"\x1bB", "ctrl+alt+b": b"\x1b\x02", "return": b"\r", "tab": b"\t", "shift+tab": b"\x1b[Z",
        "escape": b"\x1b", "delete": b"\x7f", "ctrl+delete": b"\x08", "alt+delete": b"\x1b\x7f",
    },
}  # fmt: skip


@pytest.mark.covers("session.new", "behavior:pane.typing")
@pytest.mark.parametrize("group", LEGACY)
def test_a_program_reads_the_legacy_bytes_of_a_key(program, group):
    program.write("ready")
    assert program.keys_read(LEGACY[group]) == LEGACY[group]


@pytest.mark.covers("session.new", "behavior:pane.typing")
def test_application_cursor_keys_change_the_plain_keys_only(program):
    expected = {"up": b"\x1bOA", "left": b"\x1bOD", "home": b"\x1bOH", "end": b"\x1bOF", "ctrl+up": b"\x1b[1;5A"}
    program.show("\x1b[?1h")
    assert program.keys_read(expected) == expected
    program.show("\x1b[?1l")
    assert program.keys_read(["up", "home"]) == {"up": b"\x1b[A", "home": b"\x1b[H"}


# The flags of the Kitty protocol: 1 disambiguates, 2 reports releases, 4 the shifted key, 8 each key, 16 its text.
KITTY_KEYS = {
    1: {
        "escape": b"\x1b[27u", "ctrl+a": b"\x1b[97;5u", "alt+b": b"\x1b[98;3u", "ctrl+alt+shift+b": b"\x1b[98;8u",
        "shift+tab": b"\x1b[9;2u", "alt+return": b"\x1b[13;3u", "return": b"\r", "tab": b"\t", "delete": b"\x7f",
        "a": b"a", "shift+a": b"A", "up": b"\x1b[A", "ctrl+up": b"\x1b[1;5A", "f1": b"\x1b[P", "f3": b"\x1b[13~",
        "shift+f5": b"\x1b[15;2~", "page-up": b"\x1b[5~",
    },
    5: {"ctrl+shift+b": b"\x1b[98:66;6u", "ctrl+a": b"\x1b[97;5u"},
}  # fmt: skip


@KITTY
@pytest.mark.covers("session.new", "behavior:pane.typing")
@pytest.mark.parametrize("flags", KITTY_KEYS)
def test_a_program_reads_the_kitty_bytes_of_a_key(program, flags):
    program.show(f"\x1b[>{flags}u")
    assert program.keys_read(KITTY_KEYS[flags]) == KITTY_KEYS[flags]


# With these flags each key is more than its own byte: the bytes of all the presses together.
EVENTS = {
    "releases": (3, ("a", "up", "return"), b"a\x1b[97;1:3u\x1b[1;1:1A\x1b[1;1:3A\r"),
    # the key and its modifier go up together
    "releases-of-chords": (3, ("ctrl+b", "shift+b"), b"\x1b[98;5u\x1b[98;5:3uB\x1b[98;2:3u"),
    "every-key": (9, ("a", "return", "tab"), b"\x1b[97u\x1b[13u\x1b[9u"),
    "every-key-with-text": (25, ("a", "return"), b"\x1b[97;;97u\x1b[13u"),
}


@KITTY
@pytest.mark.covers("session.new", "behavior:pane.typing")
@pytest.mark.parametrize("case", EVENTS)
def test_a_program_reads_the_kitty_events_that_it_asked_for(program, case):
    flags, chords, expected = EVENTS[case]
    program.show(f"\x1b[>{flags}u")
    # Escape ends the keys, and has this start with each of these flags
    program.ui.press(*chords, "escape")
    program.wait_received(rb"\x1b\[27u")
    assert program.received().partition(b"\x1b[27u")[0] == expected


def _open_ask(ctl):
    buttons = [{"id": "yes", "label": "Yes"}, {"id": "no", "label": "No"}]
    return assert_ok(ctl.request("ask.open", title="Ship it?", buttons=buttons, style="gui"))["id"]


def _open_app_menu(ui):
    ui.mouse_click(ui._elements("app-menu-button")[0])
    ui.menu_item("File")


def _open_viewer_page(ctl, ui):
    path = ctl.instance.root / "held.md"
    path.write_text("# Held\n", encoding="utf-8")
    assert_ok(ctl.request("session.overlay.open", markdownFile=str(path)))

    def loaded(tree):
        pages = [page for sid in session_ids(tree) for page in find_session(tree, sid).get("htmlOverlays") or []]
        assert [page["state"] for page in pages] == ["loaded"], pages
        return True

    ctl.wait_tree(loaded)
    # a click on the page puts the keyboard on it
    ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))


# What Escape closes: how it opens, and an element of it. The items of the app menu have no id.
CLOSED_BY_ESCAPE = {
    "settings": (lambda ctl, ui: ui.menu("ngterm", "Settings…"), "settings-right-click-paste"),
    "rename": (lambda ctl, ui: ui.menu("File", "Rename Session"), "edit-field"),
    "ask": (lambda ctl, ui: _open_ask(ctl), "ask-dialog"),
    "app-menu": (lambda ctl, ui: _open_app_menu(ui), None),
    "viewer-page": (_open_viewer_page, "htmlOverlay.page"),
}
# The time that a key stays down after it closed one of them: its repeats start after about half a second.
REPEATS = 1.5


@pytest.mark.covers(
    "session.new", "ask.open", "session.overlay.open", "behavior:pane.typing", "ui:settings-right-click-paste",
    "ui:edit-field", "ui:ask-dialog", "ui:htmlOverlay.page",
)
@pytest.mark.parametrize("closed", CLOSED_BY_ESCAPE)
def test_an_escape_that_closes_a_popup_and_stays_down_does_not_reach_the_program(ctl, program, closed):
    """Not its repeats, and not its release. The next press of the same key does."""
    ui = program.ui
    if ui.name != "atspi":
        pytest.skip("a key held down on the instance's own X server")
    opens, shown = CLOSED_BY_ESCAPE[closed]
    program.show("\x1b[>11u")
    opens(ctl, ui)
    if shown:
        ui.find(shown)
    before = len(program.received())
    with held_down(ui, "Escape"):
        if shown:
            ui.absent(shown)
        time.sleep(REPEATS)
    ui.press("escape")
    program.wait_received(rb"\x1b\[27u\x1b\[27;1:3u")
    assert program.received()[before:] == b"\x1b[27u\x1b[27;1:3u"


@pytest.mark.covers("session.new", "ask.open", "ask.cancel", "behavior:pane.typing", "ui:ask-dialog")
def test_a_key_held_in_a_terminal_goes_up_once_for_its_program_when_an_ask_opens(ctl, program):
    """When the ask takes the keyboard, as in Ghostty, and not again when the key goes up there."""
    ui = program.ui
    if ui.name != "atspi":
        pytest.skip("a key held down on the instance's own X server")
    program.show("\x1b[>11u")
    with held_down(ui, "x"):
        program.wait_received(rb"\x1b\[120u")
        ask = _open_ask(ctl)
        ui.find("ask-dialog")
        program.wait_received(rb"\x1b\[120;1:3u")
    assert_ok(ctl.request("ask.cancel", ask))
    ui.absent("ask-dialog")
    ui.press("escape")
    program.wait_received(rb"\x1b\[27;1:3u")
    after_press = program.received().partition(b"\x1b[120;1:3u")[2]
    assert after_press == b"\x1b[27u\x1b[27;1:3u"


@pytest.mark.covers("session.new", "ask.open", "ask.result", "behavior:pane.typing", "ui:ask-dialog")
def test_a_return_held_in_a_terminal_does_not_answer_the_ask_that_opens(ctl, program):
    """The next press answers it."""
    ui = program.ui
    if ui.name != "atspi":
        pytest.skip("a key held down on the instance's own X server")
    program.show("ready")
    with held_down(ui, "Return"):
        program.wait_received(rb"\r{3}")
        ask = _open_ask(ctl)
        ui.find("ask-dialog")
        time.sleep(REPEATS)
        assert assert_ok(ctl.request("ask.result", ask))["ask"]["result"] == "pending"
    ui.press("return")
    wait_until(lambda: assert_ok(ctl.request("ask.result", ask))["ask"].get("id") == "yes")


@KITTY
@pytest.mark.covers("session.new", "behavior:pane.typing")
def test_a_program_that_pops_the_kitty_flags_reads_the_legacy_bytes_again(program):
    program.show("\x1b[>1u")
    assert program.keys_read(["escape", "ctrl+a"]) == {"escape": b"\x1b[27u", "ctrl+a": b"\x1b[97;5u"}
    program.show("\x1b[<u")
    assert program.keys_read(["escape", "ctrl+a"]) == {"escape": b"\x1b", "ctrl+a": b"\x01"}


@KITTY
@pytest.mark.covers("session.new", "behavior:pane.typing")
def test_modify_other_keys_reports_the_modifiers_of_a_letter(program):
    expected = {"ctrl+a": b"\x1b[27;5;97~", "alt+b": b"\x1b[27;3;98~", "a": b"a"}
    program.show("\x1b[>4;2m")
    assert program.keys_read(expected) == expected


@pytest.mark.covers("config.reload", "behavior:pane.binding-actions", "behavior:pane.typing")
def test_a_sequence_of_two_keys_reaches_the_program_whole_or_not_at_all(ctl, program):
    program.write("ready")
    with configured(ctl, "keybind = ctrl+b>c=scroll_to_bottom\n"):
        program.ui.press("ctrl+b", "c")
        assert program.received_before_key("x") == b""
        program.ui.press("ctrl+b", "1")
        assert program.received_before_key("y") == b"x\x021"


@X11
@pytest.mark.covers("behavior:pane.typing")
def test_a_key_that_stays_down_repeats_until_it_goes_up(program):
    program.write("ready")
    with held_down(program.ui, "a"):
        program.wait_received(b"aaaa")
    typed = program.received_before_key("x")
    assert set(typed) == set(b"a")
    assert program.received_before_key("y") == typed + b"x"


@X11
@pytest.mark.covers("behavior:pane.typing")
def test_a_dead_key_puts_its_accent_on_the_next_letter_only(program):
    program.write("ready")
    with dead_acute(program.ui) as dead:
        for _ in range(2):
            with held_down(program.ui, dead):
                pass
            program.ui.press("e", "e")
        # the app reads the keymap late: F9 stays the dead key until the program has the text
        assert program.received_before_key("x") == "éeée".encode()
