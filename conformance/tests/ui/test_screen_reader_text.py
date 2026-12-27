"""The text of a pane as a screen reader reads it (Ghostty's `src/a11y/text.zig` at the libghostty-vt pin): one line for
each row, with no blanks after the last character, the caret at the character under the cursor, and the selected text.

The read goes through the platform's accessibility API: AT-SPI's Text interface on Linux, UI Automation's text pattern
on Windows."""

import sys

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.painted_pane import at
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until

COL, ROW = 4, 6
LINE = "one 日本 two"
NEXT_LINE = "$ ls"
# 日 covers the columns 4 and 5 of the line, 本 the columns 6 and 7
WIDE, TWO = COL + 4, COL + 9


@pytest.fixture(autouse=True)
def _platform():
    if sys.platform == "darwin":
        pytest.skip("the ax driver reads no caret; upstream's Ghostty has a different text on macOS")


@pytest.mark.covers("session.new", "behavior:pane.mouse-selection")
def test_a_screen_reader_reads_the_rows_the_caret_and_the_selection_of_a_pane(ctl, ui):
    program = RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]

    def wait_read(check, what):
        def read():
            text = ui.terminal_text()
            assert check(text), f"{what}: {text}"
            return text

        return wait_until(read, ui.timeout)

    try:
        ctl.wait_mounted(sid, "left")
        program.show(f"{at(COL, ROW)}{LINE}{at(COL, ROW + 1)}{NEXT_LINE}")
        shown = [" " * COL + LINE, " " * COL + NEXT_LINE]
        text = wait_read(lambda text: text.lines[ROW : ROW + 2] == shown, "the printed rows")
        assert (text.lines[0], text.lines[3:ROW]) == ("", [""] * (ROW - 3)), "a blank row is a line"
        assert len(text.lines) > ROW + 2 and not any(text.lines[ROW + 2 :])
        assert text.selected == ""

        program.write(at(COL + len(NEXT_LINE), ROW + 1))
        wait_read(lambda text: text.caret == (ROW + 1, COL + len(NEXT_LINE)), "the caret after the command")
        program.write(at(WIDE + 2, ROW))
        wait_read(lambda text: text.caret == (ROW, COL + LINE.index("本")), "the caret on a wide character")
        program.write(at(70, ROW))
        wait_read(lambda text: text.caret == (ROW, COL + len(LINE)), "the caret past the text")

        program.drag((WIDE, ROW), (TWO, ROW))
        wait_read(lambda text: text.selected == "日本 t", "the selected cells")

        program.write(f"{at(COL + len(NEXT_LINE), ROW + 1)} -la")
        wait_read(lambda text: text.lines[ROW + 1] == f"{shown[1]} -la", "new output")
    finally:
        ctl.request("session.close", sid)
