"""The cursor of a Live pane after the app restarts, as the window draws it: the shape that the program set, or the one
of the config when it set none."""

import sys

import pytest
from agterm_conformance.drivers.pixels import Picture, hex_color
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.painted_pane import KEYS, PAINT_TIMEOUT
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until

COLOR = KEYS[0]
CONFIG = f"cursor-color = {hex_color(COLOR)}\ncursor-opacity = 1\ncursor-style = underline\ncursor-style-blink = false\n"


@pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
@pytest.mark.skipif(
    sys.platform == "darwin", reason="the cursor is found by its pixels; a macOS runner's screenshot needs a grant"
)
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch")
def test_the_cursor_has_the_shape_of_its_program_after_a_relaunch(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live"})
    config = ctl.instance.state_dir / "config" / "ghostty.conf"
    config.write_text(f"{config.read_text(encoding='utf-8').rstrip()}\n{CONFIG}", encoding="utf-8")
    assert assert_ok(ctl.request("config.reload")) == {"count": 0}
    program = RecordingProgram(ctl, None)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    ctl.wait_mounted(sid, "left")
    backed = ctl.vocabulary.backed_key
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(backed) is True)

    def shape(ui):
        found = Picture.of_window(ui).bounds(COLOR)
        assert found, "no cursor on the screen"
        left, top, right, bottom = found
        width, height = right - left, bottom - top
        # a cell is about twice as high as it is wide
        return "bar" if width * 4 < height else "underline" if height * 2 < width else f"{width}x{height}"

    def drawn(ui, expected):
        found = shape(ui)
        assert found == expected, f"the cursor is a {found}"
        return True

    for sequence, expected in (("\x1b[6 q", "bar"), ("\x1b[0 q", "underline")):
        program.write(f"{sequence}\x1b[H\x1b[2J{expected}\r\n  ")
        ctl = launch.relaunch(ctl, user_quit=True)
        ctl.wait_mounted(sid, "left")
        ctl.wait_text(sid, rf"\A{expected}")
        ui = ui_for(ctl)
        # a window without the keyboard draws a hollow cursor
        ui.move(ui.window())
        wait_until(lambda ui=ui, expected=expected: drawn(ui, expected), PAINT_TIMEOUT)
