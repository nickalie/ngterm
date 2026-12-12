"""JSON Lines pages as a user reads them (#1028): a Ctrl-clicked `.jsonl` or `.ndjson` path opens a text page
highlighted as JSON, `e` over the page lays its records out and back, and a page rebuilt by a theme change or a reload
gives the search field back its focus and its caret. Clicks are XTest input on the private Xvfb."""

import os
import sys
from io import BytesIO

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import WaitTimeout, wait_until

RECORDS = "".join(f'{{"n":{n},"tags":["a","b"],"meta":{{"ok":true}}}}\n' for n in range(1, 31))
# an invalid line and a record far wider than the page among the records
MIXED = RECORDS.replace('{"n":5,', 'not json {"n":5,').replace(
    '{"n":9,', '{"long":"' + "wide " * 400 + '","n":9,'
)

CTRL = 0xFFE3
LINES = 80
# a click this far right of the pane's edge lands inside the path printed from the row's first column
INTO_LINK = 120
ROW_HALF = 16
# the key that puts a text field's caret at its start: Home only scrolls on macOS
LINE_START = "cmd+left" if sys.platform == "darwin" else "home"


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _shot(ui, name):
    """A screenshot of the step into the folder `QA_SHOTS` names, when it names one."""
    folder = os.environ.get("QA_SHOTS")
    if folder:
        with open(os.path.join(folder, f"{name}.png"), "wb") as out:
            out.write(ui.screenshot())


def _text(ctl, sid, check=lambda text: True, timeout=10.0):
    """The session-wide page's `text` node once the page has loaded and `check` holds for it."""

    def ready(tree):
        pages = find_session(tree, sid).get("htmlOverlays", [])
        assert len(pages) == 1 and pages[0]["state"] == "loaded", pages
        text = pages[0].get("text")
        assert text is not None and check(text), text
        return text

    return ready(ctl.wait_tree(ready, timeout))


def _expanded(ctl, sid, expanded, timeout=10.0):
    _text(ctl, sid, lambda text: text.get("expand") is (True if expanded else None), timeout)


def _e_lays_out(ctl, ui, sid, expanded):
    """Presses `e` until the page reads back `expanded`: an expand rebuilds the page, and a key sent while the new page
    loads is lost, as it is for a user who presses it again at once."""

    def pressed():
        ui.press("e")
        try:
            _expanded(ctl, sid, expanded, timeout=3.0)
            return True
        except WaitTimeout:
            return False

    wait_until(pressed, 20)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.expand", "field:tree.session.htmlOverlays")
def test_e_over_a_json_lines_page_lays_its_records_out_and_the_control_reads_it(ctl, ui):
    # `e` reaches the model through the page's bridge, and a control call reaches the page through the model
    sid = _new(ctl)
    source = ctl.instance.root / "events.jsonl"
    source.write_text(MIXED, encoding="utf-8")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=str(source), line=12, sizePercent=60))
        assert _text(ctl, sid)["language"] == "jsonl"
        _shot(ui, "jsonl-collapsed")
        # a click on the text puts the keyboard on the page
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        _e_lays_out(ctl, ui, sid, True)
        _shot(ui, "jsonl-expanded-by-e")
        _e_lays_out(ctl, ui, sid, False)
        assert assert_ok(ctl.request("session.overlay.expand", sid, mode="on")) == {"id": sid, "text": "expanded"}
        _expanded(ctl, sid, True)
        _e_lays_out(ctl, ui, sid, False)
    finally:
        ctl.request("session.close", sid)


def _search_query(ctl, sid, query, timeout=2.0):
    _text(ctl, sid, lambda text: text.get("search", {}).get("query") == query, timeout)


def _typed_into_the_page(ctl, ui, sid, letter):
    """Types `letter`, taken back until it reaches the page's field: the keyboard moves to the page a frame after Find,
    which a key sent at once can beat."""
    ui.press(letter)
    try:
        _search_query(ctl, sid, letter)
        return True
    except WaitTimeout:
        ui.press("delete")
        return False


def _rebuilt(ctl, sid):
    """Waits briefly for the page to start its rebuild, then for it to load again: a rebuild done between two reads
    goes unseen."""
    try:
        ctl.wait_tree(lambda tree: find_session(tree, sid)["htmlOverlays"][0]["state"] != "loaded", 5)
    except WaitTimeout:
        pass
    _text(ctl, sid)


def _restore_theme(ctl, found):
    if found.get("sync"):
        ctl.request("theme.set", light=found["light"], dark=found["dark"])
    elif found.get("theme"):
        ctl.request("theme.set", name=found["theme"], dark="none")
    else:
        ctl.request("theme.set")


@pytest.mark.since("0.43.0")
@pytest.mark.parametrize("log", [False, True], ids=["static", "log"])
@pytest.mark.covers("ui:search-field", "session.overlay.reload", "theme.set", "field:tree.session.htmlOverlays")
def test_a_theme_change_and_a_reload_keep_the_search_fields_focus_and_caret(ctl, ui, log):
    # The rebuilt page gives its search field back the keyboard with the caret where it was: the next key the user
    # types goes into the field at the caret, and never reaches the page as a shortcut.
    sid = _new(ctl)
    source = ctl.instance.root / ("app.jsonl" if log else "notes.jsonl")
    source.write_text(RECORDS, encoding="utf-8")
    found = assert_ok(ctl.request("theme.list"))
    args = {"followFile": True, "tail": 50} if log else {}
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=str(source), sizePercent=60, **args))
        _text(ctl, sid)
        ui.menu("View", "Find…")
        wait_until(lambda: _typed_into_the_page(ctl, ui, sid, "a"), 20)
        ui.press("b", LINE_START, "x")
        # the rebuild reads the caret when it starts, so the caret move must be in before the theme changes
        _search_query(ctl, sid, "xab")

        other = next(name for name in found["themes"] if name != found.get("theme"))
        assert_ok(ctl.request("theme.set", name=other, dark="none"))
        _rebuilt(ctl, sid)
        # `e` is the page's expand shortcut: it reaches the field only while the field has the keyboard
        ui.press("e")
        _search_query(ctl, sid, "xeab", timeout=10)
        _shot(ui, f"search-kept-after-theme-{'log' if log else 'static'}")

        if not log:
            # a log page follows its file and has no reload
            assert_ok(ctl.request("session.overlay.reload", sid))
            _rebuilt(ctl, sid)
            ui.press("y")
            _search_query(ctl, sid, "xeyab", timeout=10)
        assert "expand" not in _text(ctl, sid)
    finally:
        ctl.request("session.close", sid)
        _restore_theme(ctl, found)


# -- a Ctrl-clicked path (the clicks of test_plain_session_links_ui.py)


@pytest.fixture
def _xtest_host():
    if sys.platform != "linux":
        pytest.skip("the clicks are XTest input on the private Xvfb")


def _fill(ctl, ui, sid, line):
    """Fills the new, blank pane of `sid` with `line` on every row and waits until the window draws it."""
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
    wx, wy, _, wh = ui.frame(ui.window())
    right = max(x + w for x, _, w, _ in (ui.frame(row) for row in ui.all("session-row")))
    return right + 8 + INTO_LINK, wy + wh / 3


def _row_shows_text(ui):
    from PIL import Image

    x, y = _click_point(ui)
    image = Image.open(BytesIO(ui.screenshot())).convert("RGB")
    row = image.crop((int(x - INTO_LINK / 2), int(y - ROW_HALF), int(x + INTO_LINK), int(y + ROW_HALF)))
    return row.getcolors(1) is None


def _ctrl_click(ui):
    """A Ctrl-click inside the path of the rows a third of the way down the pane, the pointer coming from elsewhere."""
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    x, y = _click_point(ui)
    ui.move(window, offset=(0.9, 0.05))
    ui.move(window, offset=((x - wx) / ww, (y - wy) / wh))
    try:
        _post(ui, CTRL, "down", "up")
    finally:
        _post(ui, -CTRL)


@pytest.mark.since("0.43.0")
@pytest.mark.usefixtures("_xtest_host")
@pytest.mark.requires("posix-command-line", reason="the pane runs a POSIX sh script")
@pytest.mark.parametrize("name", ["events.jsonl", "trace.NDJSON"])
@pytest.mark.covers("ui:htmlOverlay.page", "ui:htmlOverlay.identity", "field:tree.session.htmlOverlays")
def test_ctrl_click_on_a_json_lines_path_opens_its_text_page(ctl, ui, name):
    sid = _new(ctl)
    source = ctl.instance.root / name
    source.write_text(RECORDS, encoding="utf-8")
    try:
        _fill(ctl, ui, sid, str(source))
        _ctrl_click(ui)
        text = _text(ctl, sid)
        assert text["file"] == str(source) and text["language"] == "jsonl", text
        assert "expand" not in text and "following" not in text, text
        assert ui.text("htmlOverlay.identity") == name
        _shot(ui, f"clicked-{name}")
    finally:
        ctl.request("session.close", sid)


# -- ported ahead of the level: JSON Lines pages below 0.43.0 (ported_ahead)

test_e_over_a_json_lines_page_lays_its_records_out_and_the_control_reads_it_below_the_level = ported_ahead(
    test_e_over_a_json_lines_page_lays_its_records_out_and_the_control_reads_it
)
test_a_theme_change_and_a_reload_keep_the_search_fields_focus_and_caret_below_the_level = ported_ahead(
    test_a_theme_change_and_a_reload_keep_the_search_fields_focus_and_caret
)
test_ctrl_click_on_a_json_lines_path_opens_its_text_page_below_the_level = ported_ahead(
    test_ctrl_click_on_a_json_lines_path_opens_its_text_page
)
