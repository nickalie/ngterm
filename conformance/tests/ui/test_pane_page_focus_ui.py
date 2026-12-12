"""A click on a pane page gives its pane the split focus, and a `session.focus` sent right after that click keeps the
focus where it put it: the page's own focus-in, which the window reports a frame after the click, takes nothing back
(the late focus-in flake of the Esc pane page case)."""

import time

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import WaitTimeout

# How long the left pane must keep the split focus after the request; the page's late focus-in comes a frame after
# the click, well inside it.
HOLD = 1.5
ROUNDS = 5
# upstream's focusSplitPane retries the requested pane's focus (AppActions+Focus.swift:240-288), which takes back a
# click's: on reference-macos a click up to 0.89 s after the request lost it, one from 1.13 s kept it
FOCUS_RETRY_WINDOW = 2.0


def _split_focused(tree, sid):
    return find_session(tree, sid).get("splitFocused") is True


def _pointer_on_the_left_pane(ui):
    """Rests the pointer on the left pane while the left pane takes the focus: on the reference, a press on a page
    that had the pointer over it through a focus move can get lost (a click from there took 8 of 8)."""
    px, py, pw, ph = ui.frame("htmlOverlay.page")
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    ui.move(window, offset=((px - pw / 4 - wx) / ww, (py + 0.8 * ph - wy) / wh))


def _page(ctl, kind):
    if kind == "html":
        page = ctl.instance.root / "pane-page.html"
        page.write_text("<!doctype html><title>Pane Page</title><body style='height:100vh'><p>pane page</p></body>")
        return {"html": str(page)}
    text = ctl.instance.root / "pane-page.txt"
    text.write_text("\n".join(f"line {n}" for n in range(200)) + "\n", encoding="utf-8")
    return {"textFile": str(text)}


@pytest.mark.since("0.45.0")
@pytest.mark.parametrize("kind", ["textFile", "html"])
@pytest.mark.covers(
    "ui:htmlOverlay.page", "session.focus", "field:tree.session.splitFocused", "field:tree.session.htmlOverlays"
)
def test_a_focus_request_right_after_a_click_on_a_pane_page_keeps_the_focus(ctl, ui, kind):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    try:
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        assert_ok(ctl.request("session.overlay.open", sid, pane="right", **_page(ctl, kind)))
        ctl.wait_tree(lambda tree: [p["state"] for p in find_session(tree, sid).get("htmlOverlays") or []] == ["loaded"])
        for _ in range(ROUNDS):
            _pointer_on_the_left_pane(ui)
            assert_ok(ctl.request("session.focus", sid, pane="left"))
            asked = time.monotonic()
            ctl.wait_tree(lambda tree: not _split_focused(tree, sid))
            time.sleep(max(0.0, asked + FOCUS_RETRY_WINDOW - time.monotonic()))
            ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
            ctl.wait_tree(lambda tree: _split_focused(tree, sid))
            assert_ok(ctl.request("session.focus", sid, pane="left"))
            ctl.wait_tree(lambda tree: not _split_focused(tree, sid))
            with pytest.raises(WaitTimeout):
                ctl.wait_tree(lambda tree: _split_focused(tree, sid), HOLD)
    finally:
        ctl.request("session.close", sid)


# -- ported ahead of the level (ported_ahead)

test_a_focus_request_right_after_a_click_on_a_pane_page_keeps_the_focus_below_the_level = ported_ahead(
    test_a_focus_request_right_after_a_click_on_a_pane_page_keeps_the_focus
)
