"""A click at a shell prompt moves the shell's cursor (`cursor-click-to-move`): what the shell reads, for each way in
which its prompt mark (OSC 133) asks for a click (Ghostty's `Surface.maybePromptClick` at the libghostty-vt pin)."""

import sys

import pytest
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_ok
from agterm_conformance.painted_pane import at
from agterm_conformance.recording_program import RecordingProgram

ON = "cursor-click-to-move = true\n"
# the prompt's second row, clear of the key: `$ ` and the input, (column, row) from 0
START, TEXT = (0, 8), "hello-world"
CLICKED = (START[0] + 2 + 5, START[1])
LEFT = b"\x1b[D"


@pytest.fixture(autouse=True)
def _platform():
    if sys.platform == "darwin":
        pytest.skip("the cells are found by their pixels; a macOS runner's screenshot needs a grant")


@pytest.fixture
def program(ctl, ui):
    recording = RecordingProgram(ctl, ui)
    recording.sid = assert_ok(ctl.request("session.new", command=recording.command))["id"]
    try:
        ctl.wait_mounted(recording.sid, "left")
        yield recording
    finally:
        ctl.request("session.close", recording.sid)


def _prompt(program, options):
    """A prompt of two rows with its input typed, the cursor after the input as a shell leaves it."""
    program.show("")
    col, row = START
    above, line = at(0, row - 1), at(col, row)
    program.write(f"{above}\x1b]133;A;{options}\x1b\\~/work{line}\x1b]133;P;k=c\x1b\\$ \x1b]133;B\x1b\\{TEXT}")
    program.wait_inked([(col + 2 + len(TEXT) - 1, row)], [True])


def _click(ui, program, cell=CLICKED):
    ui.mouse_click(ui.window(), offset=program.offset(*cell))


X, Y = CLICKED[0] + 1, CLICKED[1] + 1
ASKED = {
    "cl=line": LEFT * (len(TEXT) - 5),
    "click_events=1": b"\x1b[<0;%d;%dM" % (X, Y),
    "click_events=2": b"\x1b[<0;%d;2M" % X,
    "aid=1": b"",
}


@pytest.mark.covers("session.new", "behavior:pane.prompt-click")
@pytest.mark.parametrize("options", ASKED)
def test_a_click_at_a_prompt_tells_the_shell_as_the_prompt_asks(ctl, ui, program, options):
    with configured(ctl, ON):
        _prompt(program, options)
        _click(ui, program)
        assert program.received_before_key() == ASKED[options]


@pytest.mark.covers("session.new", "behavior:pane.prompt-click")
def test_a_drag_and_a_click_above_the_prompt_do_not_move_the_cursor(ctl, ui, program):
    with configured(ctl, ON):
        _prompt(program, "cl=line")
        program.drag((START[0] + 2, START[1]), CLICKED)
        _click(ui, program, (CLICKED[0], START[1] - 3))
        assert program.received_before_key() == b""


@pytest.mark.covers("session.new", "behavior:pane.prompt-click")
def test_a_click_at_a_prompt_does_not_move_the_cursor_by_default(ui, program):
    _prompt(program, "cl=line")
    _click(ui, program)
    assert program.received_before_key() == b""
