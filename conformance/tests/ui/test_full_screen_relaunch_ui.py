"""A full-screen program (vim, less, htop) that runs in a Live pane while the app restarts: the new window shows the
program, and after its end the lines and the command line from before it."""

import os
import re
import shlex
import sys

import pytest
from agterm_conformance.drivers.pixels import Picture
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.painted_pane import KEYS, PAINT_TIMEOUT, ground
from agterm_conformance.plugin import Ctl
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until

PROGRAM = r"""
import os

os.write(1, b"\x1b[?1049h\x1b[2J\x1b[Hfull-screen")
os.read(0, 1)
os.write(1, b"\x1b[?1049l")
"""


def _visible(ctl: Ctl, sid: str) -> str:
    # without `all` the text is what the window's own terminal shows; with it the session server answers
    return assert_ok(ctl.request("session.text", sid))["text"]


@pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
@pytest.mark.requires("posix-command-line", reason="the typed lines are POSIX ones")
@pytest.mark.upstream_bug(
    "reattach-during-alternate-screen-loses-primary-screen",
    reason="zmx's attach snapshot holds the active screen alone, so after a relaunch the end of a full-screen program "
    "shows an empty screen (upstream's docs/backlog item of this name)",
)
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch")
def test_the_end_of_a_full_screen_program_after_a_relaunch_shows_the_lines_before_it(launch, ui_for, tmp_path):
    program = tmp_path / "full_screen.py"
    program.write_text(PROGRAM, encoding="utf-8")
    ctl = launch(settings={"restoreMode": "live"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    backed = ctl.vocabulary.backed_key
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(backed) is True)
    assert_ok(ctl.request("session.type", sid, text="printf '%s-%s\\n' line before\n"))
    ctl.wait_text(sid, r"(?m)^line-before\s*$")
    command = shlex.join([sys.executable, "-I", os.fspath(program)])
    assert_ok(ctl.request("session.type", sid, text=f"{command}\n"))
    ctl.wait_text(sid, r"\Afull-screen")

    ctl = launch.relaunch(ctl, user_quit=True)
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, r"\Afull-screen")
    assert "line-before" not in _visible(ctl, sid)

    ui_for(ctl).press("return")
    # a long path wraps, so the command line is found by its first word
    ctl.wait_text(sid, rf"(?m)^line-before\s*$[\s\S]*{re.escape(sys.executable[:12])}")
    assert "full-screen" not in _visible(ctl, sid)
    assert_ok(ctl.request("session.type", sid, text="printf '%s-%s\\n' line after\n"))
    ctl.wait_text(sid, r"(?m)^line-before\s*$[\s\S]*^line-after\s*$")


@pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
@pytest.mark.skipif(
    sys.platform == "darwin", reason="the colors are found by their pixels; a macOS runner's screenshot needs a grant"
)
@pytest.mark.requires("posix-command-line", reason="a pseudoconsole draws the alternate screen of a program again")
@pytest.mark.upstream_bug(
    "reattach-during-alternate-screen-loses-primary-screen",
    reason="zmx's attach snapshot holds the active screen alone, so after a relaunch the end of a full-screen program "
    "shows an empty screen (upstream's docs/backlog item of this name)",
)
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch")
@pytest.mark.parametrize(
    ("enter", "leave"),
    [("\x1b7\x1b[?47h", "\x1b[2J\x1b[?47l\x1b8"), ("\x1b[?1048h\x1b[?1047h", "\x1b[?1047l\x1b[?1048l")],
    ids=["mode-47", "mode-1047"],
)
def test_the_colors_and_the_pen_from_before_an_older_full_screen_program_stay_after_two_relaunches(
    launch, ui_for, enter, leave
):
    before, full_screen, pen = KEYS
    ctl = launch(settings={"restoreMode": "live"})
    program = RecordingProgram(ctl, None)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    ctl.wait_mounted(sid, "left")
    backed = ctl.vocabulary.backed_key
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(backed) is True)
    lines = "".join(f"line-{n}\r\n" for n in range(60))
    program.write(f"{lines}{ground(before)}{' ' * 20}\x1b[0m\r\n{ground(pen)}")
    program.write(f"{enter}\x1b[0m\x1b[H\x1b[2Jfull-screen\r\n{ground(full_screen)}{' ' * 20}\x1b[0m")
    ctl.wait_text(sid, r"\Afull-screen")

    for _ in range(2):
        ctl = launch.relaunch(ctl, user_quit=True)
        ctl.wait_mounted(sid, "left")
        ctl.wait_text(sid, r"\Afull-screen")
    ui = ui_for(ctl)

    def painted(*expected):
        picture = Picture.of_window(ui)
        shown = [color for color in KEYS if picture.solid(color)]
        assert shown == list(expected), f"the window shows {shown}"
        return True

    wait_until(lambda: painted(full_screen), PAINT_TIMEOUT)
    assert "line-" not in _visible(ctl, sid)
    program.write(f"{leave}{' ' * 20}\x1b[0mafter")
    ctl.wait_text(sid, r"(?m)^line-59\s*$[\s\S]*after")
    wait_until(lambda: painted(before, pen), PAINT_TIMEOUT)
    assert "full-screen" not in _visible(ctl, sid)
