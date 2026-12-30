"""The long lines of a Live pane after the app restarts: a new width of the window wraps each of them again, those above
the screen too."""

import re

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.recording_program import RecordingProgram

LINES = [f"{number:02}:{'abcdefghij' * 30}" for number in range(40)]


def _whole_lines(response) -> int:
    """How many lines the screen shows, each of them whole: the text joins the rows of a line that wraps, and a break
    of an old width stays in it."""
    rows = [row for row in assert_ok(response)["text"].splitlines() if re.match(r"\d\d:", row)]
    assert rows == [LINES[int(row[:2])] for row in rows]
    return len(rows)


@pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
@pytest.mark.requires("posix-command-line", reason="a pseudoconsole lays the lines out by itself")
@pytest.mark.upstream_bug(
    "reattach-breaks-history-lines",
    reason="zmx's attach snapshot writes each row of the scrollback with a line break, so the lines above the screen "
    "keep the breaks of the old width",
)
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch")
def test_the_lines_above_the_screen_wrap_at_a_new_width_after_a_relaunch(launch):
    ctl = launch(settings={"restoreMode": "live"})
    assert_ok(ctl.request("window.resize", width=800, height=400))
    program = RecordingProgram(ctl, None)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    ctl.wait_mounted(sid, "left")
    backed = ctl.vocabulary.backed_key
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(backed) is True)
    program.write("\r\n".join([*LINES, "end"]))
    ctl.wait_text(sid, r"(?m)^end\s*$")
    on_screen = _whole_lines(ctl.request("session.text", sid))

    ctl = launch.relaunch(ctl, user_quit=True)
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, r"(?m)^end\s*$")
    for width in (1200, 700):
        # a higher window shows lines that were above the screen
        assert_ok(ctl.request("window.resize", width=width, height=1000))
        # without `all` the text is what the window's own terminal shows
        ctl.wait_response("session.text", sid, lambda response: _whole_lines(response) > on_screen + 2)
