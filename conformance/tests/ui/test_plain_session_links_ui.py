"""Plain-text session links in a pane's output, as a user Ctrl-clicks them (upstream's
`0004-agterm-session-link-scheme.patch`, #1041): an agent such as Codex prints a session link's Markdown as plain
`label (url).` text, and the link is found with its `)` and `.` left out, so the click selects that session. A session
link of the agterm peer's scheme in a local pane selects nothing. Clicks are XTest input on the private Xvfb."""

import os
import sys
from io import BytesIO

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.45.0"),
    pytest.mark.requires("posix-command-line", reason="the pane runs a POSIX sh script"),
]

CTRL = 0xFFE3
LINES = 80
# a click this far right of the pane's edge lands inside the link, after the label's `api (`
INTO_LINK = 120
ROW_HALF = 16


# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _xtest_host():
    if sys.platform != "linux":
        pytest.skip("the clicks are XTest input on the private Xvfb")


def _fill(ctl, ui, sid, line):
    """Fills the new, blank pane of `sid` with `line` on every row, as plain text, and waits until the window draws
    it: the click finds its link in the drawn frame, which comes after the text. The blank row first proves the
    window shows this pane, and no frame between the two can show text in that row but the fill's own."""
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
    """Where a click lands, on the screen: inside the link of the row a third of the way down the pane."""
    wx, wy, _, wh = ui.frame(ui.window())
    right = max(x + w for x, _, w, _ in (ui.frame(row) for row in ui.all("session-row")))
    return right + 8 + INTO_LINK, wy + wh / 3


def _row_shows_text(ui):
    """Whether the row a click lands on, around the click and clear of the sidebar's divider, has more than its
    background color. The crop is taller than a cell, so a row of text always has glyph pixels in it."""
    from PIL import Image

    x, y = _click_point(ui)
    image = Image.open(BytesIO(ui.screenshot())).convert("RGB")
    row = image.crop((int(x - INTO_LINK / 2), int(y - ROW_HALF), int(x + INTO_LINK), int(y + ROW_HALF)))
    return row.getcolors(1) is None


def _ctrl_click(ui):
    """A Ctrl-click inside the link of the rows a third of the way down the pane. The pointer comes from elsewhere,
    as a user's does: a link that appears under a pointer that stays still is not found until it moves."""
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    x, y = _click_point(ui)
    ui.move(window, offset=(0.9, 0.05))
    ui.move(window, offset=((x - wx) / ww, (y - wy) / wh))
    try:
        _post(ui, CTRL, "down", "up")
    finally:
        _post(ui, -CTRL)


def _shot(ui, name):
    """A screenshot of the step into the folder `QA_SHOTS` names, when it names one."""
    folder = os.environ.get("QA_SHOTS")
    if folder:
        with open(os.path.join(folder, f"{name}.png"), "wb") as out:
            out.write(ui.screenshot())


def _active(ctl, sid):
    return find_session(ctl.tree(), sid).get("active") is True


@pytest.mark.parametrize("tail", [").", "),", ")"])
@pytest.mark.covers("session.new", "session.text", "session.type", "tree")
def test_ctrl_click_on_a_plain_text_session_link_selects_its_session(ctl, ui, tail):
    target = assert_ok(ctl.request("session.new", noSelect=True))["id"]
    source = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(source, "left")
        _fill(ctl, ui, source, f"api (ngterm://session/{target.upper()}{tail}")
        assert not _active(ctl, target)
        _ctrl_click(ui)
        ctl.wait_tree(lambda tree: find_session(tree, target).get("active") is True)
        _shot(ui, f"plain-link-selected{tail}")
    finally:
        ctl.request("session.close", source)
        ctl.request("session.close", target)


@pytest.mark.covers("session.new", "session.text", "session.type", "tree")
def test_ctrl_click_on_an_agterm_session_link_in_a_local_pane_selects_nothing(ctl, ui):
    target = assert_ok(ctl.request("session.new", noSelect=True))["id"]
    witness = assert_ok(ctl.request("session.new", noSelect=True))["id"]
    source = assert_ok(ctl.request("session.new"))["id"]
    sessions = [source, target, witness]
    try:
        ctl.wait_mounted(source, "left")
        _fill(ctl, ui, source, f"api (agterm://session/{target}).")
        _ctrl_click(ui)
        _shot(ui, "agterm-link-local")
        # a click on the build's own link, handled after the first one, proves the first one arrived and was dropped
        second = assert_ok(ctl.request("session.new"))["id"]
        sessions.append(second)
        ctl.wait_mounted(second, "left")
        _fill(ctl, ui, second, f"api (ngterm://session/{witness}).")
        _ctrl_click(ui)
        ctl.wait_tree(lambda tree: find_session(tree, witness).get("active") is True)
        assert not _active(ctl, target)
    finally:
        for sid in sessions:
            ctl.request("session.close", sid)
