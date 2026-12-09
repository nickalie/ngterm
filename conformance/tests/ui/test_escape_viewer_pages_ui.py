"""Esc on a viewer page (#1110): a picture, Markdown or text page steps back one layer per press, a shown search first,
then the page itself; a web page keeps Esc for its own forms and pop-ups. The keys are real input on the page, so the
cases are ui tests."""

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import WaitTimeout

# How long a page that keeps Esc has to close before the case holds that it did not.
SETTLE_WINDOW = 3.0


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _pages(tree, sid):
    return find_session(tree, sid).get("htmlOverlays") or []


def _loaded(ctl, sid, check=lambda page: True):
    """The session's one page once it loaded and `check` holds for it."""

    def ready(tree):
        pages = _pages(tree, sid)
        assert len(pages) == 1 and pages[0]["state"] == "loaded" and check(pages[0]), pages
        return pages[0]

    return ready(ctl.wait_tree(ready))


def _closed(ctl, sid):
    ctl.wait_tree(lambda tree: not _pages(tree, sid))


def _picture(path):
    from PIL import Image

    Image.new("RGB", (640, 480), (255, 0, 0)).save(path, format="PNG")


def _source(ctl, kind):
    root = ctl.instance.root
    if kind == "image":
        path = root / "esc.png"
        _picture(path)
    elif kind == "markdownFile":
        path = root / "esc.md"
        path.write_text("# Esc\n\nclosed by Esc\n", encoding="utf-8")
    else:
        path = root / "esc.txt"
        path.write_text("".join(f"line {n}\n" for n in range(40)), encoding="utf-8")
    return str(path)


@pytest.mark.since("0.45.0")
@pytest.mark.parametrize("kind", ["image", "markdownFile", "textFile"])
@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.open", "field:tree.session.htmlOverlays")
def test_esc_closes_a_viewer_page(ctl, ui, kind):
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, sizePercent=60, **{kind: _source(ctl, kind)}))
        _loaded(ctl, sid)
        # a click on the page puts the keyboard on it
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        ui.press("escape")
        _closed(ctl, sid)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.search", "field:tree.session.htmlOverlays")
def test_esc_on_a_text_page_clears_its_search_before_it_closes_the_page(ctl, ui):
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=_source(ctl, "textFile"), sizePercent=60))
        _loaded(ctl, sid)
        assert_ok(ctl.request("session.overlay.search", sid, text="line"))
        _loaded(ctl, sid, lambda page: page.get("text", {}).get("search", {}).get("query") == "line")
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        ui.press("escape")
        _loaded(ctl, sid, lambda page: not page.get("text", {}).get("search", {}).get("query"))
        ui.press("escape")
        _closed(ctl, sid)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.open", "field:tree.session.htmlOverlays")
def test_esc_leaves_a_web_page_open(ctl, ui):
    sid = _new(ctl)
    page = ctl.instance.root / "esc.html"
    page.write_text("<title>esc</title><p>a web page keeps Esc</p>", encoding="utf-8")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, html=str(page), sizePercent=60))
        _loaded(ctl, sid)
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        ui.press("escape")
        with pytest.raises(WaitTimeout):
            ctl.wait_tree(lambda tree: not _pages(tree, sid), SETTLE_WINDOW)
        _loaded(ctl, sid)
    finally:
        ctl.request("session.close", sid)


# -- ported ahead of the level: Esc on a viewer page below 0.45.0 (ported_ahead)

test_esc_closes_a_viewer_page_below_the_level = ported_ahead(test_esc_closes_a_viewer_page)
test_esc_on_a_text_page_clears_its_search_before_it_closes_the_page_below_the_level = ported_ahead(
    test_esc_on_a_text_page_clears_its_search_before_it_closes_the_page
)
test_esc_leaves_a_web_page_open_below_the_level = ported_ahead(test_esc_leaves_a_web_page_open)
