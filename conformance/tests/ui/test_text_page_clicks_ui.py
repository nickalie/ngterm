"""A Ctrl-click on a source or build file's path opens it as a text page (upstream's #1090, `TextPage` extensions):
`.tsx` and `.jsx` highlighted with their grammar, `.dart`, `.zig` and `.tex` (#1210) plain, where the bundled highlighter has none.
Clicks are XTest input on the private Xvfb."""

import os
import sys

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.recorded_browser import recorded_browser
from agterm_conformance.wait import wait_until

CTRL = 0xFFE3
LINES = 80
# where a click lands in the pane: far enough right of its edge to sit on the path each line starts with
INTO_LINE = 24


# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _xtest_host():
    if sys.platform != "linux":
        pytest.skip("the clicks are XTest input on the private Xvfb")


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


def _pane_frame(ui):
    """The session's primary pane: the window right of the sidebar's rows."""
    wx, wy, ww, wh = ui.frame(ui.window())
    right = max(x + w for x, _, w, _ in (ui.frame(row) for row in ui.all("session-row")))
    return right + 8, wy + wh / 4, wx + ww - right - 8, wh / 2


def _ctrl_click(ui, frame):
    """A Ctrl-click near the left edge of `frame`, a third of the way down, the pointer coming from elsewhere: the
    reference (Ghostty's Surface) finds a link only after a move."""
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    x, y, _, h = frame
    ui.move(window, offset=(0.9, 0.05))
    ui.move(window, offset=((x + INTO_LINE - wx) / ww, (y + h / 3 - wy) / wh))
    try:
        _post(ui, CTRL, "down", "up")
    finally:
        _post(ui, -CTRL)


def _fill(ctl, sid, line):
    """Fills the pane with `line` at the start of every row through a script `sh` runs, as the login shell may be
    any, and waits until the pane shows it."""
    stem = f"fill-{os.urandom(4).hex()}"
    script = ctl.instance.root / f"{stem}.sh"
    script.write_text(
        f"clear\ni=0\nwhile [ $i -lt {LINES} ]; do printf '%s\\n' '{line}'; i=$((i+1)); done\n"
        f"printf 'filled-%s\\n' {stem}\n"
    )
    assert_ok(ctl.request("session.type", sid, pane="left", text=f"sh {script}\n"))
    ctl.wait_text(sid, f"filled-{stem}", pane="left")


@pytest.mark.since("0.46.0")
@pytest.mark.covers("field:tree.session.htmlOverlays")
def test_a_clicked_pdf_file_opens_as_a_pdf_page(ctl, ui):
    folder = ctl.instance.root / f"clicked-{os.urandom(4).hex()}"
    folder.mkdir()
    paper = folder / "paper.pdf"
    paper.write_bytes(b"%PDF-1.7\n")
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, sid, os.fspath(paper))
        _ctrl_click(ui, _pane_frame(ui))

        def opened(tree):
            pages = find_session(tree, sid).get("htmlOverlays") or []
            return [(page.get("pdf"), page.get("clicked")) for page in pages] == [(os.fspath(paper), True)]

        ctl.wait_tree(opened)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("field:tree.session.htmlOverlays")
def test_a_clicked_file_that_is_no_pdf_goes_to_the_file_manager(ctl, ui):
    folder = ctl.instance.root / f"clicked-{os.urandom(4).hex()}"
    folder.mkdir()
    fake = folder / "fake.pdf"
    fake.write_bytes(b"<html>")
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, sid, os.fspath(fake))
        with recorded_browser(ctl.instance) as desktop:
            _ctrl_click(ui, _pane_frame(ui))
            assert wait_until(desktop.opened) == [os.fspath(folder)]
        assert not find_session(ctl.tree(), sid).get("htmlOverlays")
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("field:tree.session.htmlOverlays")
@pytest.mark.parametrize("name,language", [
    ("view.tsx", "typescript"), ("view.jsx", "javascript"), ("main.dart", None), ("build.zig", None),
], ids=["tsx", "jsx", "dart", "zig"])
def test_a_clicked_source_file_opens_as_a_text_page(ctl, ui, name, language):
    folder = ctl.instance.root / f"clicked-{os.urandom(4).hex()}"
    folder.mkdir()
    source = folder / name
    source.write_text("const a = 1;\nconst b = 2;\n", encoding="utf-8")
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, sid, os.fspath(source))
        _ctrl_click(ui, _pane_frame(ui))
        shown = {"file": os.fspath(source)} | ({"language": language} if language else {})

        def opened(tree):
            pages = find_session(tree, sid).get("htmlOverlays") or []
            return [(page.get("text"), page["state"]) for page in pages] == [(shown, "loaded")]

        ctl.wait_tree(opened)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("field:tree.session.htmlOverlays")
def test_a_clicked_tex_file_opens_as_a_text_page(ctl, ui):
    test_a_clicked_source_file_opens_as_a_text_page(ctl, ui, "paper.tex", None)


test_a_clicked_tex_file_opens_as_a_text_page_below_the_level = ported_ahead(
    test_a_clicked_tex_file_opens_as_a_text_page
)
