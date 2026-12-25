"""Esc on a viewer page (#1110): a picture, Markdown or text page steps back one layer per press, a shown search first,
then the page itself; a web page keeps Esc for its own forms and pop-ups. The find box and a diff page's file list
take their Esc first, a held Esc steps back one layer only, a page companion stays, and a pane page closes only while
its pane has the focus and no scratch pane covers it. The keys are real input on the page, so the cases are ui tests."""

import os
import sys
import time
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler
from pathlib import Path

import pytest
from agterm_conformance.loopback import serve
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import DEFAULT_TIMEOUT, WaitTimeout, wait_until

# How long a page that keeps Esc has to close before the case holds that it did not.
SETTLE_WINDOW = 3.0
# upstream's focusSplitPane retries the requested pane's focus (AppActions+Focus.swift:240-288), which takes back a
# click's: on reference-macos a click up to 0.89 s after the request lost it, one from 1.13 s kept it
FOCUS_RETRY_WINDOW = 2.0


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _pages(tree, sid):
    return find_session(tree, sid).get("htmlOverlays") or []


def _loaded(ctl, sid, check=lambda page: True, timeout=DEFAULT_TIMEOUT):
    """The session's one page once it loaded and `check` holds for it."""

    def ready(tree):
        pages = _pages(tree, sid)
        assert len(pages) == 1 and pages[0]["state"] == "loaded" and check(pages[0]), pages
        return pages[0]

    return ready(ctl.wait_tree(ready, timeout))


def _closed(ctl, sid):
    ctl.wait_tree(lambda tree: not _pages(tree, sid))


def _stays_open(ctl, sid):
    """The page did not close in the settle window, and it is still the session's one loaded page."""
    with pytest.raises(WaitTimeout):
        ctl.wait_tree(lambda tree: not _pages(tree, sid), SETTLE_WINDOW)
    return _loaded(ctl, sid)


def _query(page):
    return page.get("text", {}).get("search", {}).get("query")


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
        _loaded(ctl, sid, lambda page: _query(page) == "line")
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        ui.press("escape")
        _loaded(ctl, sid, lambda page: not _query(page))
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
        _stays_open(ctl, sid)
    finally:
        ctl.request("session.close", sid)


@contextmanager
def _failed(ctl, ui, option, path, **options):
    """A session whose page of the file `path` failed its reload, with the keyboard on the page."""
    sid = _new(ctl)

    def failed(tree):
        (page,) = _pages(tree, sid)
        assert page["state"] == "failed", page
        return True

    try:
        assert_ok(ctl.request("session.overlay.open", sid, sizePercent=60, **{option: str(path)}, **options))
        _loaded(ctl, sid)
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        path.unlink()
        assert_ok(ctl.request("session.overlay.reload", sid))
        ctl.wait_tree(failed)
        ui.find("htmlOverlay.error")
        yield sid
    finally:
        ctl.request("session.close", sid)


@pytest.fixture
def failed_viewer(ctl, ui):
    path = ctl.instance.root / "gone.txt"
    path.write_text("a line\n", encoding="utf-8")
    with _failed(ctl, ui, "textFile", path) as sid:
        yield sid


@pytest.mark.since("0.46.1")
@pytest.mark.covers("ui:htmlOverlay.error", "session.overlay.reload", "field:tree.session.htmlOverlays")
def test_esc_closes_a_viewer_page_that_failed_and_its_document_gets_no_key(ctl, ui, failed_viewer):
    ui.press("w")
    with pytest.raises(WaitTimeout):
        ctl.wait_tree(lambda tree: _pages(tree, failed_viewer)[0]["text"].get("wrap"), SETTLE_WINDOW)
    ui.press("escape")
    _closed(ctl, failed_viewer)


@pytest.mark.since("0.46.1")
@pytest.mark.parametrize("kind", ["image", "markdownFile"])
@pytest.mark.covers("ui:htmlOverlay.error", "session.overlay.reload", "field:tree.session.htmlOverlays")
def test_the_cancel_chord_closes_a_viewer_page_that_failed(ctl, ui, kind):
    with _failed(ctl, ui, kind, Path(_source(ctl, kind))) as sid:
        ui.press("cmd+." if sys.platform == "darwin" else "ctrl+.")
        _closed(ctl, sid)


@pytest.mark.since("0.46.1")
@pytest.mark.covers("ui:htmlOverlay.error", "session.overlay.reload", "field:tree.session.htmlOverlays")
def test_esc_leaves_a_web_page_that_failed_open(ctl, ui):
    path = ctl.instance.root / "gone.html"
    path.write_text("<title>gone</title><p>a web page keeps Esc</p>", encoding="utf-8")
    with _failed(ctl, ui, "html", path) as sid:
        ui.press("escape")
        with pytest.raises(WaitTimeout):
            ctl.wait_tree(lambda tree: not _pages(tree, sid), SETTLE_WINDOW)


@pytest.mark.since("0.46.1")
@pytest.mark.covers("ui:htmlOverlay.error", "session.overlay.reload", "field:tree.session.htmlOverlays")
def test_a_page_that_loads_again_after_a_failure_takes_the_keys_with_no_click(ctl, ui):
    path = ctl.instance.root / "back.html"
    page = "<title>keys:</title><script>onkeydown = event => { document.title += event.key }</script>"
    path.write_text(page, encoding="utf-8")
    with _failed(ctl, ui, "html", path, javascript=True) as sid:
        ui.press("a")
        path.write_text(page, encoding="utf-8")
        assert_ok(ctl.request("session.overlay.reload", sid))
        _loaded(ctl, sid)
        ui.press("b")

        def typed(tree):
            (shown,) = _pages(tree, sid)
            assert shown["title"] == "keys:b", shown
            return True

        ctl.wait_tree(typed)


@pytest.mark.since("0.46.1")
@pytest.mark.covers("ui:htmlOverlay.error", "keymap.list")
def test_a_menu_chord_operates_over_a_page_that_failed(ctl, ui, failed_viewer):
    actions = assert_ok(ctl.request("keymap.list"))["keymap"]["actions"]
    chord = next(action["chord"] for action in actions if action["action"] == "new_session")
    before = set(session_ids(ctl.tree()))
    ui.press(chord)
    opened = ctl.wait_tree(lambda tree: set(session_ids(tree)) - before)
    for sid in set(session_ids(opened)) - before:
        ctl.request("session.close", sid)


test_esc_closes_a_viewer_page_that_failed_and_its_document_gets_no_key_below_the_level = ported_ahead(
    test_esc_closes_a_viewer_page_that_failed_and_its_document_gets_no_key
)
test_the_cancel_chord_closes_a_viewer_page_that_failed_below_the_level = ported_ahead(
    test_the_cancel_chord_closes_a_viewer_page_that_failed
)
test_esc_leaves_a_web_page_that_failed_open_below_the_level = ported_ahead(
    test_esc_leaves_a_web_page_that_failed_open
)
test_a_page_that_loads_again_after_a_failure_takes_the_keys_with_no_click_below_the_level = ported_ahead(
    test_a_page_that_loads_again_after_a_failure_takes_the_keys_with_no_click
)
test_a_menu_chord_operates_over_a_page_that_failed_below_the_level = ported_ahead(
    test_a_menu_chord_operates_over_a_page_that_failed
)


DIFF_FILES = "".join(
    f"diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -1,3 +1,3 @@\n line\n-old\n+new\n line\n"
    for name in ("a.go", "b.go", "c.go")
)


def _shot(ui, name):
    """A screenshot of the step into the folder `QA_SHOTS` names, when it names one."""
    folder = os.environ.get("QA_SHOTS")
    if folder:
        with open(os.path.join(folder, f"{name}.png"), "wb") as out:
            out.write(ui.screenshot())


def _types_into_the_terminal(ctl, ui, sid, word):
    ui.type_text(f"echo {word}-typed")
    ui.press("return")
    ctl.wait_text(sid, f"{word}-typed")


TEXT_KINDS = {
    "log": ("esc.log", "".join(f"log line {n}\n" for n in range(40)), {"followFile": True}),
    "diff": ("esc.diff", DIFF_FILES, {}),
    "jsonLines": ("esc.jsonl", "".join(f'{{"n":{n}}}\n' for n in range(40)), {}),
}


@pytest.mark.since("0.45.0")
@pytest.mark.parametrize("kind", sorted(TEXT_KINDS))
@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.open", "field:tree.session.htmlOverlays")
def test_esc_closes_a_log_diff_or_json_lines_page_and_the_terminal_takes_the_keys_again(ctl, ui, kind):
    name, body, args = TEXT_KINDS[kind]
    sid = _new(ctl)
    path = ctl.instance.root / name
    path.write_text(body, encoding="utf-8")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=str(path), sizePercent=60, **args))
        _loaded(ctl, sid)
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        _shot(ui, f"{kind}-open")
        ui.press("escape")
        _closed(ctl, sid)
        _types_into_the_terminal(ctl, ui, sid, kind)
        _shot(ui, f"{kind}-closed")
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("ui:htmlOverlay.page", "field:tree.session.htmlOverlays")
def test_esc_in_the_find_box_clears_it_and_the_next_esc_closes_the_page(ctl, ui):
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=_source(ctl, "textFile"), sizePercent=60))
        _loaded(ctl, sid)
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        wait_until(lambda: _find_box_took(ctl, ui, sid, "l"), 20)
        ui.type_text("ine")
        _loaded(ctl, sid, lambda page: _query(page) == "line")
        _shot(ui, "find-box-typed")
        ui.press("escape")
        _loaded(ctl, sid, lambda page: not _query(page))
        _stays_open(ctl, sid)
        _shot(ui, "find-box-cleared")
        ui.press("escape")
        _closed(ctl, sid)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("ui:htmlOverlay.page", "field:tree.session.htmlOverlays")
def test_esc_in_a_diff_pages_file_list_closes_the_list_before_the_page(ctl, ui):
    sid = _new(ctl)
    path = ctl.instance.root / "files.diff"
    path.write_text(DIFF_FILES, encoding="utf-8")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=str(path), sizePercent=60))
        _loaded(ctl, sid, lambda page: page.get("text", {}).get("files"))
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        clicked = time.monotonic()
        wait_until(lambda: _stepped_by_key(ctl, sid, ui), 20)
        # a build without ngterm's late press guard can get the click's press after `f`, and that press closes the list
        time.sleep(max(0.0, clicked + 1.5 - time.monotonic()))
        ui.press("f")
        _shot(ui, "file-list-open")
        ui.press("escape")
        _stays_open(ctl, sid)
        _shot(ui, "file-list-closed")
        ui.press("escape")
        _closed(ctl, sid)
    finally:
        ctl.request("session.close", sid)


def _find_box_took(ctl, ui, sid, letter):
    """Opens the find box and types `letter`, again until the page shows it: the keyboard reaches the page a frame
    after the click, which keys sent at once can beat (they go to the terminal under it). A late round that left the
    letter counts. One that left anything else is cleared first, as Esc in the find box does, so the next round starts
    empty."""
    query = _query(_loaded(ctl, sid))
    if query == letter:
        return True
    if query:
        ui.press("escape")
        _loaded(ctl, sid, lambda page: not _query(page))
        return False
    ui.press("/")
    ui.type_text(letter)
    try:
        _loaded(ctl, sid, lambda page: _query(page) == letter, 2)
    except WaitTimeout:
        return False
    return True


def _stepped_by_key(ctl, sid, ui):
    """Presses `]` until the page steps to a change: the keyboard reaches the page a frame after the click, which a key
    sent at once can beat."""
    ui.press("]")
    try:
        _loaded(ctl, sid, lambda page: page.get("text", {}).get("changes", {}).get("current"), 2)
    except WaitTimeout:
        return False
    return True


def _hold(ui, key, seconds):
    """Holds `key` down for `seconds` as one press, so the X server sends its auto-repeats."""
    from Xlib import X
    from Xlib.ext import xtest

    connection = ui.connection
    code = connection.keysym_to_keycode(key)
    xtest.fake_input(connection, X.KeyPress, code)
    connection.sync()
    try:
        time.sleep(seconds)
    finally:
        xtest.fake_input(connection, X.KeyRelease, code)
        connection.sync()


@pytest.mark.since("0.45.0")
@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="holds the key with XTest on the private Xvfb")
@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.search", "field:tree.session.htmlOverlays")
def test_a_held_esc_clears_the_search_and_leaves_the_page_open(ctl, ui):
    from Xlib import XK

    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=_source(ctl, "textFile"), sizePercent=60))
        _loaded(ctl, sid)
        assert_ok(ctl.request("session.overlay.search", sid, text="line"))
        _loaded(ctl, sid, lambda page: _query(page) == "line")
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        _hold(ui, XK.XK_Escape, 1.5)
        _loaded(ctl, sid, lambda page: not _query(page))
        _stays_open(ctl, sid)
        ui.press("escape")
        _closed(ctl, sid)
    finally:
        ctl.request("session.close", sid)


class _Served(BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"<!doctype html><title>esc url</title><body><p>a served page keeps Esc</p></body>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


@pytest.mark.since("0.45.0")
@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.open", "field:tree.session.htmlOverlays")
def test_esc_leaves_a_url_page_open(ctl, ui):
    sid = _new(ctl)
    try:
        with serve(_Served) as server:
            url = f"http://127.0.0.1:{server.server_port}/esc.html"
            assert_ok(ctl.request("session.overlay.open", sid, url=url, sizePercent=60))
            _loaded(ctl, sid)
            ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
            ui.press("escape")
            _stays_open(ctl, sid)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("ui:htmlOverlay.page", "session.companion.page", "field:tree.session.htmlOverlays")
def test_esc_leaves_a_page_companion_open(ctl, ui):
    parent = _new(ctl)
    page = ctl.instance.root / "companion.html"
    page.write_text("<title>companion</title><p>a page companion keeps Esc</p>", encoding="utf-8")
    try:
        row = assert_ok(ctl.request("session.companion.page", parent, html=str(page)))["id"]
        assert_ok(ctl.request("session.select", row))
        _loaded(ctl, row)
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        ui.press("escape")
        _stays_open(ctl, row)
        assert find_session(ctl.tree(), row)["parent"] == parent
    finally:
        ctl.request("session.close", parent)


def _right_pages(tree, sid):
    return [page for page in _pages(tree, sid) if page.get("pane") == "right"]


def _split_focused(ctl, sid, focused):
    ctl.wait_tree(lambda tree: (find_session(tree, sid).get("splitFocused") is True) == focused)


def _pointer_on_the_left_pane(ui):
    """Rests the pointer on the left pane while the left pane takes the focus: on the reference, a press on a page
    that had the pointer over it through a focus move can get lost (a click from there took 8 of 8)."""
    px, py, pw, ph = ui.frame("htmlOverlay.page")
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    ui.move(window, offset=((px - pw / 4 - wx) / ww, (py + 0.8 * ph - wy) / wh))


def _focus_the_left_pane(ctl, ui, sid):
    """Gives the left pane the focus, and returns when a click on the right pane can take it back."""
    _pointer_on_the_left_pane(ui)
    assert_ok(ctl.request("session.focus", sid, pane="left"))
    asked = time.monotonic()
    _split_focused(ctl, sid, False)
    time.sleep(max(0.0, asked + FOCUS_RETRY_WINDOW - time.monotonic()))


def _click_the_pane_page(ctl, ui, sid):
    """Clicks the right pane's page and waits until the app took the click, which comes over X and can land after a
    later socket request. The left pane takes the focus first, since a new split focuses the right one already."""
    _focus_the_left_pane(ctl, ui, sid)
    ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
    _split_focused(ctl, sid, True)


@pytest.mark.since("0.45.0")
@pytest.mark.covers(
    "ui:htmlOverlay.page", "session.focus", "field:tree.session.splitFocused", "field:tree.session.htmlOverlays"
)
def test_esc_closes_a_pane_page_only_while_its_pane_has_the_focus(ctl, ui):
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        assert_ok(ctl.request("session.overlay.open", sid, textFile=_source(ctl, "textFile"), pane="right"))
        _loaded(ctl, sid)
        _click_the_pane_page(ctl, ui, sid)
        _focus_the_left_pane(ctl, ui, sid)
        ui.press("escape")
        _stays_open(ctl, sid)
        _types_into_the_terminal(ctl, ui, sid, "left")
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        _split_focused(ctl, sid, True)
        ui.press("escape")
        ctl.wait_tree(lambda tree: not _right_pages(tree, sid))
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.46.1")
@pytest.mark.upstream_bug(
    "failed-page-panel-takes-the-press",
    reason="HtmlOverlayView.swift draws its `failure` panel at full size over the web view with no gesture, so a press "
    "never reaches HtmlOverlayWebView.mouseDown, which gives a page the keyboard",
)
@pytest.mark.covers(
    "ui:htmlOverlay.error", "session.overlay.reload", "field:tree.session.splitFocused", "field:tree.session.htmlOverlays"
)
def test_a_click_on_the_empty_area_of_a_failed_pane_page_gives_it_the_keyboard(ctl, ui):
    sid = _new(ctl)
    path = ctl.instance.root / "gone-pane.txt"
    path.write_text("a line\n", encoding="utf-8")
    try:
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        assert_ok(ctl.request("session.overlay.open", sid, textFile=str(path), pane="right"))
        _loaded(ctl, sid)
        path.unlink()
        assert_ok(ctl.request("session.overlay.reload", sid, pane="right"))
        ctl.wait_tree(lambda tree: [page["state"] for page in _right_pages(tree, sid)] == ["failed"])
        ui.find("htmlOverlay.error")
        # clicks at the lower part of the page, clear of the error text and Reload in its middle
        _click_the_pane_page(ctl, ui, sid)
        ui.press("escape")
        ctl.wait_tree(lambda tree: not _right_pages(tree, sid))
    finally:
        ctl.request("session.close", sid)


test_a_click_on_the_empty_area_of_a_failed_pane_page_gives_it_the_keyboard_below_the_level = ported_ahead(
    test_a_click_on_the_empty_area_of_a_failed_pane_page_gives_it_the_keyboard
)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("ui:htmlOverlay.page", "session.scratch", "field:tree.session.htmlOverlays")
def test_esc_on_the_scratch_pane_leaves_the_pane_page_under_it(ctl, ui):
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        assert_ok(ctl.request("session.overlay.open", sid, textFile=_source(ctl, "textFile"), pane="right"))
        _loaded(ctl, sid)
        _click_the_pane_page(ctl, ui, sid)
        assert_ok(ctl.request("session.scratch", sid, mode="on"))
        ctl.wait_mounted(sid, "scratch")
        ui.press("escape")
        _stays_open(ctl, sid)
        assert_ok(ctl.request("session.scratch", sid, mode="off"))
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        ui.press("escape")
        ctl.wait_tree(lambda tree: not _right_pages(tree, sid))
    finally:
        ctl.request("session.close", sid)
