"""The text of a pane as a screen reader reads it (Ghostty's `src/a11y/text.zig` at the libghostty-vt pin): one line for
each row, with no blanks after the last character, the caret at the character under the cursor, and the selected text.

A reader gets only what the window shows: no row above the viewport, no other screen of the program, no other session,
and no key that the program does not print.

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


@pytest.fixture
def program(ctl, ui):
    """A selected session that runs the recording program."""
    recording = RecordingProgram(ctl, ui)
    recording.sid = assert_ok(ctl.request("session.new", command=recording.command))["id"]
    try:
        ctl.wait_mounted(recording.sid, "left")
        yield recording
    finally:
        ctl.request("session.close", recording.sid)


def _show_with_cursor(program, content):
    program.show(content)
    # ConPTY passes on no move of a hidden cursor
    program.write("\x1b[?25h")


def _wait_read(ui, what, check):
    """Until `check` holds for the text that a reader gets."""

    def read():
        text = ui.terminal_text()
        assert check(text), f"{what}: {text}"
        return text

    return wait_until(read, ui.timeout)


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
        _show_with_cursor(program, f"{at(COL, ROW)}{LINE}{at(COL, ROW + 1)}{NEXT_LINE}")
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


@pytest.mark.covers("behavior:pane.mouse-selection")
def test_a_screen_reader_hears_the_end_of_the_selection_that_moves(ui, program):
    """One drag that goes to the right, then back over the point where it started, with the button down."""
    words = "alpha beta-gamma delta"
    start, first = COL + words.index("gamma"), COL + words.index("beta")
    program.show(f"{at(COL, ROW)}{words}")

    def reads(selected, moved):
        # UI Automation does not say which end of a selection moves
        caret = None if sys.platform == "win32" else (ROW, moved)
        return _wait_read(ui, f"{selected!r}, moved at {moved}",
                          lambda text: text.selected == selected and caret in (None, text.caret))

    def back_over_the_start():
        reads("gamma", start + 5)
        ui.move(ui.window(), offset=program.offset(first, ROW, 0.1))
        reads("beta-", first)

    ui.drag_by(ui.window(), 4.8 * program.cell_size[0], 0, offset=program.offset(start, ROW, 0.1), steps=8,
               duration=0.3, hold_until=back_over_the_start)
    program.write(f"{at(0, ROW + 2)}more output")
    text = _wait_read(ui, "new output", lambda text: text.lines[ROW + 2] == "more output")
    assert text.selected == "beta-"
    reads("beta-", first)


@pytest.mark.covers("session.new", "behavior:pane.wheel-scroll")
def test_a_screen_reader_reads_the_rows_on_the_screen_alone(ui, program):
    _show_with_cursor(program, "")
    count = 200
    rows = [f"row-{index:03}" for index in range(count)]
    program.write("\x1b[H\x1b[2J\x1b[3J" + "\r\n".join(rows))
    bottom = _wait_read(ui, "the last rows", lambda text: text.lines[-1] == rows[-1])
    height = len(bottom.lines)
    assert bottom.lines == rows[-height:]
    assert bottom.caret == (height - 1, len(rows[-1]))

    # one notch: with more, a read can come between two of them
    ui.scroll(ui.window(), -1)
    above = _wait_read(ui, "rows of the history", lambda text: text.lines[-1] != rows[-1]).lines
    top = rows.index(above[0])
    assert above == rows[top : top + height], "the viewport is a run of the rows"

    program.write(f"\x1b[?1049h\x1b[2J{at(0, 1)}the other screen{at(3, 1)}")
    text = _wait_read(ui, "the other screen", lambda text: text.lines[1] == "the other screen")
    assert not any(line for index, line in enumerate(text.lines) if index != 1), "a row of the first screen"
    assert text.caret == (1, 3)
    program.write("\x1b[?1049l")
    _wait_read(ui, "the first screen again", lambda text: text.lines == above)
    ui.scroll(ui.window(), 60)
    _wait_read(ui, "the last rows again", lambda text: (text.lines, text.caret) == (bottom.lines, bottom.caret))


@pytest.mark.covers("session.new", "session.select")
def test_a_screen_reader_gets_no_text_of_a_session_that_is_not_shown(ctl, ui, program):
    program.show(f"{at(COL, ROW)}of the first session")
    _wait_read(ui, "the first session", lambda text: text.lines[ROW].strip() == "of the first session")
    second = RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new", command=second.command))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        second.show(f"{at(COL, ROW + 2)}of the second session")
        text = _wait_read(ui, "the second session", lambda text: text.lines[ROW + 2].strip() == "of the second session")
        assert "first" not in "\n".join(text.lines)
        program.write(f"{at(COL, ROW + 1)}more of the first session")
        ctl.wait_text(program.sid, "more of the first session")
        second.write(f"{at(COL, ROW + 3)}and more")
        text = _wait_read(ui, "new output", lambda text: text.lines[ROW + 3].strip() == "and more")
        assert "first" not in "\n".join(text.lines)
        assert_ok(ctl.request("session.select", program.sid))
        text = _wait_read(ui, "the first session again",
                          lambda text: text.lines[ROW + 1].strip() == "more of the first session")
        assert "second" not in "\n".join(text.lines)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("behavior:pane.typing")
def test_a_screen_reader_gets_no_key_that_the_program_does_not_print(ui, program):
    prompt = "Password:"
    _show_with_cursor(program, f"{at(COL, ROW)}{prompt}")
    program.write(at(COL + len(prompt), ROW))
    before = _wait_read(ui, "the prompt", lambda text: text.caret == (ROW, COL + len(prompt)))
    ui.press(*"hunter")
    program.wait_received(b"hunter")
    program.write(f"{at(COL, ROW + 1)}checked{at(COL + len(prompt), ROW)}")
    after = _wait_read(ui, "the answer", lambda text: text.lines[ROW + 1].strip() == "checked")
    assert after.lines[: ROW + 1] == before.lines[: ROW + 1]
    assert "hunter" not in "\n".join(after.lines)


@pytest.mark.covers("session.new")
def test_a_screen_reader_gets_a_gap_for_concealed_text(ui, program):
    _show_with_cursor(program, f"{at(COL, ROW)}shown \x1b[8mhidden 日本\x1b[0m end\x1b[8mtail\x1b[0m")
    line = " " * COL + "shown" + " " * len(" hidden ____ ") + "end"
    end = line.index("end")
    program.write(at(end, ROW))
    text = _wait_read(ui, "the caret after the gap", lambda text: text.caret == (ROW, end))
    assert text.lines[ROW] == line
