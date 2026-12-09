"""`open` rules of `keymap.conf` on a clicked file (upstream's #1051, `LinkOpener.carryOut` and
`CustomCommandRunner.runOpener`): a Ctrl-click on a path the terminal detected, to a regular file ngterm would show
as a page, runs the rule that takes the file instead of the page, from HOME with `$AGT_PATH` and the clicked pane's
`$AGT_*`, and reports `opener.run`. Clicks are XTest input on the private Xvfb."""

import os
import sys
from io import BytesIO

import pytest
from agterm_conformance.command_line import CommandLines, read_written
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.wait import events_baseline, wait_event, wait_until

pytestmark = [
    pytest.mark.since("0.44.0"),
    pytest.mark.requires("posix-command-line", reason="the pane runs a POSIX sh script"),
]

CTRL = 0xFFE3
LINES = 80
# a click this far right of the pane's edge lands inside the path, which starts at the row's first cell
INTO_LINK = 120
ROW_HALF = 16


# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _xtest_host():
    if sys.platform != "linux":
        pytest.skip("the clicks are XTest input on the private Xvfb")


@pytest.fixture
def keymap(ctl):
    """Write the instance's `keymap.conf`; the file is removed and reloaded afterwards."""
    path = ctl.instance.state_dir / "config" / "keymap.conf"
    path.parent.mkdir(parents=True, exist_ok=True)
    yield path
    path.unlink(missing_ok=True)
    assert_ok(ctl.request("keymap.reload"))


def _fill(ctl, ui, sid, line):
    """Fills the new, blank pane of `sid` with `line` on every row and waits until the window draws it: the click
    finds its link in the drawn frame, which comes after the text."""
    wait_until(lambda: not _row_shows_text(ui))
    stem = f"fill-{os.urandom(4).hex()}"
    script = ctl.instance.root / f"{stem}.sh"
    script.write_text(
        f"clear\ni=0\nwhile [ $i -lt {LINES} ]; do printf '%s\\n' '{line}'; i=$((i+1)); done\n"
        f"printf 'filled-%s\\n' {stem}\n"
    )
    assert_ok(ctl.request("session.type", sid, text=f"sh {script}\n"))
    ctl.wait_text(sid, f"filled-{stem}")
    wait_until(lambda: _row_shows_text(ui))


def _post(ui, *events):
    from Xlib import X
    from Xlib.ext import xtest

    connection = ui.connection
    for event in events:
        if event in ("down", "up"):
            xtest.fake_input(connection, X.ButtonPress if event == "down" else X.ButtonRelease, 1)
        else:
            kind = X.KeyPress if event > 0 else X.KeyRelease
            xtest.fake_input(connection, kind, connection.keysym_to_keycode(abs(event)))
        connection.sync()


def _click_point(ui):
    """Where a click lands, on the screen: inside the path of the row a third of the way down the pane."""
    _, wy, _, wh = ui.frame(ui.window())
    right = max(x + w for x, _, w, _ in (ui.frame(row) for row in ui.all("session-row")))
    return right + 8 + INTO_LINK, wy + wh / 3


def _row_shows_text(ui):
    from PIL import Image

    x, y = _click_point(ui)
    image = Image.open(BytesIO(ui.screenshot())).convert("RGB")
    row = image.crop((int(x - INTO_LINK / 2), int(y - ROW_HALF), int(x + INTO_LINK), int(y + ROW_HALF)))
    return row.getcolors(1) is None


def _ctrl_click(ui):
    """A Ctrl-click inside the path; the pointer comes from elsewhere, as a user's does."""
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    x, y = _click_point(ui)
    ui.move(window, offset=(0.9, 0.05))
    ui.move(window, offset=((x - wx) / ww, (y - wy) / wh))
    try:
        _post(ui, CTRL, "down", "up")
    finally:
        _post(ui, -CTRL)


@pytest.mark.covers("keymap.reload", "session.new", "session.type", "event:opener.run")
def test_ctrl_click_on_a_detected_file_runs_its_open_rule(ctl, ui, keymap, adapter):
    lines = CommandLines.of(adapter, "the open rule")
    notes = ctl.instance.root / f"notes-{os.urandom(3).hex()}.md"
    notes.write_text("# Notes\n")
    marker = ctl.instance.root / f"opener-{os.urandom(3).hex()}.txt"
    shell = lines.write(marker, lines.var("AGT_PATH"), lines.var("AGT_PANE"), lines.var("PWD"))
    keymap.write_text(f"open *.md,*.markdown {shell}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = assert_ok(ctl.request("keymap.list"))["keymap"]
    assert listing["openers"] == [{"selectors": ["*.md", "*.markdown"], "command": shell, "line": 1}]
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, ui, sid, os.fspath(notes))
        cursor = events_baseline(ctl)
        _ctrl_click(ui)
        event = wait_event(ctl, cursor, "opener.run", {"session": sid})
        assert event["payload"]["path"] == os.fspath(notes)
        assert event["payload"]["selector"] == "*.md,*.markdown"
        assert event["payload"]["pane"] == "left"
        written = wait_until(lambda: marker.exists() and read_written(marker))
        path, pane, cwd = written.split("|")
        assert (path, pane) == (os.fspath(notes), "left")
        assert os.path.realpath(cwd) == os.path.realpath(ctl.instance.home)
        assert find_session(ctl.tree(), sid)["overlay"] is False, "the rule ran in place of the page"
    finally:
        ctl.request("session.close", sid)
