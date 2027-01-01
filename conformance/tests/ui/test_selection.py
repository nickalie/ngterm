"""Text that a person selects with the mouse and copies, and text that a person pastes: the clipboard that another
program reads or fills (the `clipboard` fixture), and the bytes that the program in the terminal gets.

The selections are Ghostty's at the libghostty-vt pin: a drag takes the cells it crosses, a double click the word (a
dash is part of it), a triple click the whole row, so its copy keeps the blanks before the text. The copies are the
default chord's."""

import re
import sys

import pytest
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_error, assert_ok
from agterm_conformance.painted_pane import at
from agterm_conformance.recording_program import RecordingProgram

pytestmark = pytest.mark.clipboard

COPY, PASTE = "ctrl+shift+c", "ctrl+shift+v"
COPIED_BEFORE = "copied-before"
COL, ROW = 4, 6
LINE = "alpha beta-gamma delta"
NEXT_LINE = "epsilon zeta"
SCREEN = f"{at(COL, ROW)}{LINE}{at(0, ROW + 1)}{NEXT_LINE}"


@pytest.fixture(autouse=True)
def _platform():
    if sys.platform == "darwin":
        pytest.skip("the cells are found by their pixels; a macOS runner's screenshot needs a grant")


@pytest.fixture
def program(ctl, ui):
    """A selected session that runs the recording program with `SCREEN` on the window."""
    recording = RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new", command=recording.command))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        recording.sid = sid
        recording.show(SCREEN)
        yield recording
    finally:
        ctl.request("session.close", sid)


def _column(text):
    return COL + LINE.index(text)


def _drag_in_a_line(program):
    program.drag((_column("beta"), ROW), (_column("gamma") + len("gamma") - 1, ROW))


def _drag_over_two_lines(program):
    program.drag((_column("delta"), ROW), (len("epsilon") - 1, ROW + 1))


def _double_click(program):
    program.ui.mouse_double_click(program.ui.window(), offset=program.offset(_column("gamma"), ROW))


def _triple_click(program):
    program.ui.mouse_triple_click(program.ui.window(), offset=program.offset(_column("gamma"), ROW))


SELECTIONS = {
    "drag": (_drag_in_a_line, "beta-gamma"),
    "drag-over-lines": (_drag_over_two_lines, "delta\nepsilon"),
    "double-click": (_double_click, "beta-gamma"),
    "triple-click": (_triple_click, " " * COL + LINE),
}


def _wait_selected(ctl, sid, text, command="session.copy", **slot):
    """Until the command reads `text`: a request can overtake the clicks that still wait in the app's input queue."""

    def selected(response):
        assert assert_ok(response) == {"text": text}
        return True

    selected.__qualname__ = f"text {text!r}"
    ctl.wait_response(command, sid, selected, **slot)


@pytest.mark.covers("session.copy", "behavior:pane.mouse-selection")
@pytest.mark.parametrize("selection", SELECTIONS)
def test_a_mouse_selection_goes_to_the_clipboard_when_it_is_copied(ctl, ui, program, clipboard, selection):
    select, text = SELECTIONS[selection]
    copied = clipboard(ctl)
    copied.set_text(COPIED_BEFORE)
    select(program)
    _wait_selected(ctl, program.sid, text)
    assert copied.text() == COPIED_BEFORE, "the selection alone reached the clipboard"
    ui.press(COPY)
    copied.wait_text(text)
    assert program.received_before_key() == b"", "the program got the mouse or the chord"


def _link(target, text):
    return f"\x1b]8;;{target}\x1b\\{text}\x1b]8;;\x1b\\"


@pytest.mark.covers("behavior:pane.mouse-selection")
def test_a_copy_as_html_gives_a_target_to_a_safe_link_alone(ctl, ui, program, clipboard):
    text = "safe unsafe orange é€"
    program.show(f"{at(COL, ROW)}{_link('https://example.com/', 'safe')} {_link('javascript:alert(1)', 'unsafe')} "
                 "\x1b[38;5;208morange é€")
    copied = clipboard(ctl)
    copied.set_text(COPIED_BEFORE)
    with configured(ctl, "copy-on-select = primary\n"):
        program.drag((COL, ROW), (COL + len(text) - 1, ROW))
        _wait_selected(ctl, program.sid, text)
        assert copied.text() == COPIED_BEFORE, "the selection alone reached the clipboard"
        ui.press(COPY)
        copied.wait_text(text)
    html = copied.data("text/html").decode()
    if sys.platform.startswith("linux"):
        utf8, latin1 = text.encode(), text.encode("latin-1", "replace")
        offers = {
            "UTF8_STRING": utf8, "text/plain;charset=utf-8": utf8, "text/plain;charset=UTF-8": utf8, "text/plain": utf8,
            "STRING": latin1, "TEXT": latin1, "text/html": html.encode(),
        }
        for selection in ("CLIPBOARD", "PRIMARY"):
            assert copied.offered(selection) == offers, selection
    links = re.findall(r'<a href="([^"]*)">([^<]*)</a>', html)
    assert links == [("https://example.com/", "safe"), ("#", "unsafe")]
    # a document that takes the paste knows no palette, so the color itself must be there
    assert re.findall(r'color: ([^;]*);[^>]*>orange', html) == ["rgb(255, 135, 0)"], html


@pytest.mark.covers("behavior:pane.mouse-selection")
def test_a_codepoint_map_changes_the_copied_text_alone(ctl, ui, program, clipboard):
    text = "a\u2500b\u2502c"
    program.show(f"{at(COL, ROW)}{text}")
    program.drag((COL, ROW), (COL + len(text) - 1, ROW))
    _wait_selected(ctl, program.sid, text)
    copied = clipboard(ctl)
    with configured(ctl, "clipboard-codepoint-map = U+2500-U+2502=<->\nclipboard-codepoint-map = U+2502=U+007C\n"):
        ui.press(COPY)
        copied.wait_text("a<->b|c")
        assert ">a&lt;-&gt;b|c<" in copied.data("text/html").decode()
        # a control command reads the screen, not what a copy makes of it
        _wait_selected(ctl, program.sid, text)
    ui.press(COPY)
    copied.wait_text(text)


@pytest.mark.covers("session.overlay.open", "session.overlay.copy", "cli:session overlay copy", "session.copy")
@pytest.mark.parametrize("pane", [None, "left"], ids=["session", "pane"])
def test_a_selection_in_an_overlay_is_copied_from_the_overlay(ctl, ui, cli, clipboard, pane):
    recording = RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new"))["id"]
    slot = {} if pane is None else {"pane": pane}
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.overlay.open", sid, command=recording.command, **slot))
        recording.show(SCREEN)
        copied = clipboard(ctl)
        copied.set_text(COPIED_BEFORE)
        assert_error(ctl.request("session.overlay.copy", sid, **slot), "no selection")
        _drag_in_a_line(recording)
        _wait_selected(ctl, sid, "beta-gamma", "session.overlay.copy", **slot)
        flags = [] if pane is None else ["--pane", pane]
        printed = cli("session", "overlay", "copy", "--target", sid, *flags)
        assert (printed.returncode, printed.stdout.rstrip("\n"), printed.stderr) == (0, "beta-gamma", "")
        assert_error(ctl.request("session.copy", sid), "no selection")
        assert copied.text() == COPIED_BEFORE, "the command must not touch the clipboard"
        ui.press(COPY)
        copied.wait_text("beta-gamma")
    finally:
        ctl.request("session.close", sid)


# The paste encoder puts a space in the place of ESC, so that a paste cannot close its own frame.
PASTED = "one ü🙂\ntwo \x1b[201~three"
MODES = {
    "plain": ("", "one ü🙂\rtwo  [201~three"),
    "bracketed": ("\x1b[?2004h", "\x1b[200~one ü🙂\ntwo  [201~three\x1b[201~"),
}


@pytest.mark.covers("session.paste", "cli:session paste", "behavior:pane.paste")
@pytest.mark.parametrize("mode", MODES)
@pytest.mark.parametrize("route", ["command", "chord"])
def test_a_paste_gives_the_program_the_clipboards_text(ctl, ui, cli, program, clipboard, route, mode):
    turn_on, expected = MODES[mode]
    program.show(turn_on + SCREEN)
    clipboard(ctl).set_text(PASTED)
    if route == "chord":
        ui.press(PASTE)
    else:
        pasted = cli("session", "paste", "--target", program.sid)
        assert (pasted.returncode, pasted.stdout, pasted.stderr) == (0, "ok\n", "")
    program.wait_received(rb"three(\x1b\[201~)?")
    assert program.received_before_key().decode() == expected
