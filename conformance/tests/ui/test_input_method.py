"""Text composed in an input source and committed to the focused terminal, on X11 through an input method of the test's
own (`x11_input_method`)."""

import sys

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.recording_program import RecordingProgram


@pytest.fixture(autouse=True)
def _platform():
    if not sys.platform.startswith("linux"):
        pytest.skip("an X input method")


@pytest.fixture
def composing(launch, ui_for):
    """A terminal program of an app that started under the input source: `(program, input_method)`."""
    from agterm_conformance.x11_input_method import XMODIFIERS, InputMethod

    ctl = launch()
    # the app connects to its input source at its start, and the launch makes the display
    with InputMethod(ctl.instance.ui.display) as source:
        ctl.instance.env["XMODIFIERS"] = XMODIFIERS
        ctl = launch.relaunch(ctl)
        program = RecordingProgram(ctl, ui_for(ctl))
        sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
        ctl.wait_mounted(sid, "left")
        program.write("ready")
        source.wait_connected()
        yield program, source


@pytest.mark.covers("session.new", "behavior:pane.typing")
def test_a_committed_composition_reaches_the_program_as_its_characters_alone(composing):
    """The program gets no letter of the composition, and gets the keys after it as before."""
    program, source = composing
    program.ui.press("n", "i")
    source.wait_composition("ni")
    program.ui.press("space")
    source.wait_composition("")
    program.ui.press("h", "a", "o", "space", "return")
    program.wait_received(rb"\r")
    assert program.received() == "你好\r".encode()
    assert program.received_before_key("1") == "你好\r".encode()


@pytest.mark.covers("session.new", "behavior:pane.typing")
def test_a_composition_shows_at_the_cursor_and_escape_drops_it(composing):
    """The letters are on the window at the cursor while the program knows nothing of them; after Escape the cells are
    empty and the program still got nothing."""
    program, source = composing
    program.show("")
    program.write("\x1b[6;4H")
    cells = [(3 + col, 5) for col in range(5)]
    assert program.inked(cells) == [False] * 5
    program.ui.press(*"nihao")
    source.wait_composition("nihao")
    program.wait_inked(cells, [True] * 5)
    program.ui.press("escape")
    source.wait_composition("")
    program.wait_inked(cells, [False] * 5)
    assert program.received_before_key("1") == b""


@pytest.mark.covers("session.new", "behavior:pane.typing")
def test_a_shortcut_passes_through_the_input_source(composing):
    program, _ = composing
    assert program.keys_read(["ctrl+a", "up", "alt+b"], mark="1") == {
        "ctrl+a": b"\x01", "up": b"\x1b[A", "alt+b": b"\x1bb"
    }  # fmt: skip
