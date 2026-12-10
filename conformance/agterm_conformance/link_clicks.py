"""Ctrl-clicks on a session link a pane prints as plain text, as a user makes them: a pane filled with the link on
every row, and XTest input on the private Xvfb into the row a third of the way down the pane."""

import os
from io import BytesIO

from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.wait import wait_until

CTRL = 0xFFE3
LINES = 80
# a click this far right of the pane's edge lands inside the link, after the label's `api (`
INTO_LINK = 120
ROW_HALF = 16


def fill(ctl, ui, sid, line):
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


def ctrl_click(ui):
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


def shot(ui, name):
    """A screenshot of the step into the folder `QA_SHOTS` names, when it names one."""
    folder = os.environ.get("QA_SHOTS")
    if folder:
        with open(os.path.join(folder, f"{name}.png"), "wb") as out:
            out.write(ui.screenshot())


def active(ctl, sid):
    return find_session(ctl.tree(), sid).get("active") is True
