"""An HTML page in a session's overlay slot: its web view, the strip that names it, the navigation buttons and the
failure cover. Buttons that leave the app (browser, Finder, copy to the clipboard) are found, never pressed."""

import socket
import time
from http.server import BaseHTTPRequestHandler
from io import BytesIO

import pytest
from agterm_conformance.drivers.base import ElementNotFound
from agterm_conformance.loopback import serve
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import WaitTimeout, wait_until


def _open_settings(ui):
    if ui.name in ("atspi", "uia"):
        # Linux and Windows have no Settings chord (the GTK build's menu, which ngterm's follows): the app menu's item
        # opens it.
        ui.menu("ngterm", "Settings…")
    else:
        ui.press("cmd+,")


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _state(ctl, sid, state, title=None):
    def reached(tree):
        (page,) = find_session(tree, sid)["htmlOverlays"]
        assert page["state"] == state and (title is None or page.get("title") == title), page
        return True

    ctl.wait_tree(reached)


def _closed(ctl, sid):
    ctl.wait_tree(lambda tree: "htmlOverlays" not in find_session(tree, sid))


class _Page(BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"<!doctype html><title>Served UI Page</title><body><p>served</p></body>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


@pytest.mark.covers(
    "ui:htmlOverlay.page",
    "ui:htmlOverlay.identity",
    "ui:htmlOverlay.title",
    "ui:htmlOverlay.back",
    "ui:htmlOverlay.forward",
    "ui:htmlOverlay.reload",
    "ui:htmlOverlay.browser",
    "ui:htmlOverlay.finder",
    "ui:htmlOverlay.close",
)
def test_file_page_strip_names_the_page_and_closes_it(ctl, ui):
    sid = _new(ctl)
    page = ctl.instance.root / "ui-page.html"
    page.write_text("<!doctype html><title>UI Page</title><body><p>page</p></body>")
    assert_ok(ctl.request("session.overlay.open", sid, html=str(page), navigation=True))
    try:
        _state(ctl, sid, "loaded", "UI Page")
        ui.find("htmlOverlay.page")
        assert "ui-page.html" in ui.text("htmlOverlay.identity")
        wait_until(lambda: ui.text("htmlOverlay.title") == "UI Page")
        # A first page has no history either way.
        ui.find("htmlOverlay.back", role="button", enabled=False)
        ui.find("htmlOverlay.forward", role="button", enabled=False)
        ui.find("htmlOverlay.browser", role="button", enabled=True)
        ui.find("htmlOverlay.finder", role="button", enabled=True)
        ui.absent("htmlOverlay.copy")
        ui.click(ui.find("htmlOverlay.reload", role="button", enabled=True))
        _state(ctl, sid, "loaded", "UI Page")
        ui.click(ui.find("htmlOverlay.close", role="button"))
        _closed(ctl, sid)
        ui.absent("htmlOverlay.page")
    finally:
        ctl.request("session.overlay.close", sid)
        ctl.request("session.close", sid)


@pytest.mark.covers("ui:htmlOverlay.hide")
def test_page_strip_hide_hides_its_own_pane(launch, ui_for):
    # The strip's Hide hides its page with the page's scope: a pane page its pane, the session overlay left as it was
    # (upstream's testThePageStripHideButtonHidesItsOwnPane). The strip offers Hide only while the title bar's overlays
    # button is enabled, which the launch seeds.
    ctl = launch(settings={"shownInterfaceElements": ["overlayToggle"]})
    ui = ui_for(ctl)
    sid = _new(ctl)
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    page = ctl.instance.root / "ui-strip.html"
    page.write_text("<!doctype html><title>UI Strip</title><body><p>strip page</p></body>")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, command="sh -c 'cat'"))
        assert_ok(ctl.request("session.overlay.open", sid, html=str(page), pane="right"))
        assert assert_ok(ctl.request("session.overlay.hide", sid))["text"] == "hidden"
        assert assert_ok(ctl.request("session.overlay.show", sid, pane="right"))["text"] == "shown"
        _state(ctl, sid, "loaded", "UI Strip")
        ui.click(ui.find("htmlOverlay.hide", role="button", enabled=True))
        ctl.wait_tree(lambda tree: find_session(tree, sid).get("hiddenOverlays") == ["session", "right"])
        ui.absent("htmlOverlay.hide")
    finally:
        ctl.request("session.overlay.close", sid, pane="right")
        ctl.request("session.overlay.close", sid)
        ctl.request("session.close", sid)


@pytest.mark.since("0.39.1")
@pytest.mark.covers("ui:htmlOverlay.hide", "ui:settings-interface-{element}")
def test_the_page_strip_offers_hide_only_while_the_overlays_button_is_on(launch, ui_for):
    # Without the title bar's overlays button nothing on screen brings a hidden page back, so the strip offers Hide only
    # while Settings ▸ Interface enables that button, live on an open page (upstream's
    # testThePageStripOffersHideOnlyWhileTheOverlaysButtonIsOn).
    ctl = launch()
    ui = ui_for(ctl)
    sid = _new(ctl)
    page = ctl.instance.root / "ui-gated.html"
    page.write_text("<!doctype html><title>UI Gated</title><body><p>gated page</p></body>")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, html=str(page)))
        _state(ctl, sid, "loaded", "UI Gated")
        ui.find("htmlOverlay.close", role="button")
        ui.absent("htmlOverlay.hide")
        toggle = ui.ui_ids.expand("settings-interface-{element}", element="overlayToggle")
        try:
            found = ui.tab("Interface", timeout=1)
        except ElementNotFound:
            _open_settings(ui)
            found = ui.tab("Interface")
        ui.click(found)
        ui.click(ui.find(toggle, role="checkbox", value=0))
        ui.find("htmlOverlay.hide", role="button")
        ui.click(ui.find(toggle, role="checkbox", value=1))
        ui.absent("htmlOverlay.hide")
    finally:
        ctl.request("session.overlay.close", sid)
        ctl.request("session.close", sid)


@pytest.mark.covers("ui:htmlOverlay.copy")
def test_url_page_offers_to_copy_its_link(ctl, ui):
    sid = _new(ctl)
    with serve(_Page) as server:
        url = f"http://127.0.0.1:{server.server_port}/page.html"
        assert_ok(ctl.request("session.overlay.open", sid, url=url, navigation=True))
        try:
            _state(ctl, sid, "loaded", "Served UI Page")
            ui.find("htmlOverlay.copy", role="button", enabled=True)
            ui.absent("htmlOverlay.finder")
        finally:
            ctl.request("session.overlay.close", sid)
            ctl.request("session.close", sid)


def _closed_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


@pytest.mark.covers("ui:htmlOverlay.error")
def test_a_page_that_fails_to_load_is_covered(ctl, ui):
    sid = _new(ctl)
    assert_ok(ctl.request("session.overlay.open", sid, url=f"http://127.0.0.1:{_closed_port()}/gone.html"))
    try:
        _state(ctl, sid, "failed")
        ui.find("htmlOverlay.error")
    finally:
        ctl.request("session.overlay.close", sid)
        ctl.request("session.close", sid)


@pytest.mark.since("0.40.0")
@pytest.mark.covers("ui:htmlOverlay.page", "field:tree.session.htmlOverlays")
def test_a_markdown_file_renders_and_the_tree_names_its_source(ctl, ui):
    sid = _new(ctl)
    doc = ctl.instance.root / "notes.md"
    doc.write_text("# Rendered Heading\n\nsome *text*\n", encoding="utf-8")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, markdownFile=str(doc)))
        _state(ctl, sid, "loaded")
        page, = find_session(ctl.tree(), sid)["htmlOverlays"]
        assert page["markdown"] == str(doc)
        assert "file" not in page and "image" not in page and page["javascript"] is False
        ui.find("htmlOverlay.page")
        assert ui.text("htmlOverlay.identity") == "notes.md"
        ui.click(ui.find("htmlOverlay.close", role="button"))
        _closed(ctl, sid)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.47.1")
@pytest.mark.covers("session.page", "behavior:restore.relaunch-keeps-layout", "ui:htmlOverlay.page")
def test_a_markdown_page_row_follows_only_links_inside_its_folder_after_a_relaunch(launch, ui_for):
    ctl = launch()
    folder = ctl.instance.root / "notes"
    folder.mkdir()
    (folder / "guide.md").write_text("# Guide\n", encoding="utf-8")
    (folder.parent / "outside.md").write_text("# Outside\n", encoding="utf-8")
    anchor = _new(ctl)
    rows = {}
    for name, target in (("inside.md", "guide.md"), ("escape.md", "../outside.md")):
        # one long link fills the page, so a click on the page lands on it
        (folder / name).write_text("[" + "guide " * 4000 + f"]({target})\n", encoding="utf-8")
        opened = ctl.request("session.page", anchor, markdownFile=str(folder / name), navigation=True)
        rows[name] = assert_ok(opened)["id"]
    # a structural change after the creates, so the saved layout is current when SIGTERM ends the run
    assert_ok(ctl.request("workspace.new", name="saved", collapsed=True))

    ctl = launch.relaunch(ctl)
    ui = ui_for(ctl)

    def click_the_link(name):
        assert_ok(ctl.request("session.select", rows[name]))
        _state(ctl, rows[name], "loaded")
        # the page can be loaded before the window draws the selected row
        wait_until(lambda: ui.text("htmlOverlay.identity") == name)
        ui.absent("htmlOverlay.loading")
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.3))

    def shows(name, file):
        def shown(tree):
            (page,) = find_session(tree, rows[name])["htmlOverlays"]
            return page["state"] == "loaded" and page["page"].endswith(file)

        return shown

    click_the_link("inside.md")
    ctl.wait_tree(shows("inside.md", "guide.md"))
    click_the_link("escape.md")
    with pytest.raises(WaitTimeout):
        ctl.wait_tree(shows("escape.md", "outside.md"), 3.0)
    assert shows("escape.md", "escape.md")(ctl.tree())


test_a_markdown_page_row_follows_only_links_inside_its_folder_after_a_relaunch_below_the_level = ported_ahead(
    test_a_markdown_page_row_follows_only_links_inside_its_folder_after_a_relaunch
)


@pytest.mark.since("0.41.0")
@pytest.mark.covers("ui:htmlOverlay.page", "field:tree.session.htmlOverlays")
def test_a_text_file_renders_at_its_line_and_the_tree_names_its_source(ctl, ui):
    sid = _new(ctl)
    source = ctl.instance.root / "main.go"
    source.write_text("package main\n\n// Rendered Text Line\n", encoding="utf-8")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=str(source), line=3))
        _state(ctl, sid, "loaded")
        page, = find_session(ctl.tree(), sid)["htmlOverlays"]
        assert page["text"] == {"file": str(source), "language": "go", "line": 3}, page
        assert "file" not in page and "markdown" not in page and page["javascript"] is False
        ui.find("htmlOverlay.page")
        # a text page is named by its file, never by the generated page's title
        assert ui.text("htmlOverlay.identity") == "main.go"
        ui.click(ui.find("htmlOverlay.close", role="button"))
        _closed(ctl, sid)
    finally:
        ctl.request("session.close", sid)


def _wrapped(ctl, sid, wrapped):
    def reached(tree):
        (page,) = find_session(tree, sid)["htmlOverlays"]
        assert page["text"].get("wrap") is (True if wrapped else None), page
        return True

    ctl.wait_tree(reached)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.wrap", "field:tree.session.htmlOverlays")
def test_w_over_a_text_page_wraps_its_long_lines_and_the_control_reads_it(ctl, ui):
    # `w` reaches the model through the page's bridge, and a control call reaches the page through the model
    sid = _new(ctl)
    source = ctl.instance.root / "long.txt"
    source.write_text("short\n" + "long " * 400 + "\nafter\n", encoding="utf-8")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=str(source), sizePercent=60))
        _state(ctl, sid, "loaded")
        # a click on the text puts the keyboard on the page
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        ui.press("w")
        _wrapped(ctl, sid, True)
        ui.press("w")
        _wrapped(ctl, sid, False)
        assert assert_ok(ctl.request("session.overlay.wrap", sid, mode="on")) == {"id": sid, "text": "wrapped"}
        _wrapped(ctl, sid, True)
        ui.press("w")
        _wrapped(ctl, sid, False)
    finally:
        ctl.request("session.close", sid)


# a page that draws nothing: its title spells the keys that reach it
KEYS_PAGE = """<!doctype html><title>page-ready</title><body><script>
let typed = "";
addEventListener("keydown", (event) => { typed += event.key; document.title = `page-${typed}`; });
</script>"""


@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.open")
def test_keys_typed_over_a_page_nobody_clicked_reach_the_page(ctl, ui):
    # An opened page takes the keyboard (upstream's `HtmlWebViewHost.updateNSView`), so every key typed the moment it
    # loads, the pointer only resting over it, reaches it: WebView2 dropped them while Chromium held a blank page's
    # first paint.
    sid = _new(ctl)
    page = ctl.instance.root / "keys-page.html"
    page.write_text(KEYS_PAGE, encoding="utf-8")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, html=str(page), javascript=True))
        _state(ctl, sid, "loaded", "page-ready")
        ui.move("htmlOverlay.page")
        ui.press(*"typed")
        _state(ctl, sid, "loaded", "page-typed")
    finally:
        ctl.request("session.overlay.close", sid)
        ctl.request("session.close", sid)


def _search_query(ctl, sid, query, timeout=2.0):
    """Waits for the session-wide text page's search to read back `query`."""

    def searched(tree):
        (page,) = find_session(tree, sid)["htmlOverlays"]
        assert page.get("text", {}).get("search", {}).get("query") == query, page
        return True

    ctl.wait_tree(searched, timeout)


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


@pytest.mark.since("0.41.0")
@pytest.mark.covers("ui:search-field", "ui:htmlOverlay.close", "field:tree.session.htmlOverlays")
def test_find_over_a_text_page_searches_the_page(ctl, ui):
    # What is on top owns Find (upstream's testCommandFOverAFloatingTextPageSearchesThePageAndLeavesTheTerminalSearch):
    # over a floating text page it focuses the page's own field, and the terminal search behind stays as it was.
    sid = _new(ctl)
    notes = ctl.instance.root / "notes.txt"
    notes.write_text("alpha\nbeta\n", encoding="utf-8")
    try:
        ui.menu("View", "Find…")
        ui.find("search-field", role="text-field")
        assert_ok(ctl.request("session.overlay.open", sid, textFile=str(notes), sizePercent=60))
        _state(ctl, sid, "loaded")
        ui.menu("View", "Find…")
        wait_until(lambda: _typed_into_the_page(ctl, ui, sid, "b"), 20)
        ui.find("search-field", role="text-field")
        ui.click(ui.find("htmlOverlay.close", role="button"))
        _closed(ctl, sid)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.41.0")
@pytest.mark.covers("ui:search-field")
def test_find_with_a_page_over_the_other_pane_searches_the_terminal(ctl, ui):
    # A page over the other pane of a split covers nothing the user types into, so Find opens the focused terminal's
    # search (upstream's testCommandFWithAPageOverTheOtherPaneSearchesTheFocusedTerminal).
    sid = _new(ctl)
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    notes = ctl.instance.root / "notes.txt"
    notes.write_text("alpha\n", encoding="utf-8")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=str(notes), pane="left"))
        assert_ok(ctl.request("session.focus", sid, pane="right"))
        ui.menu("View", "Find…")
        ui.find("search-field", role="text-field")
    finally:
        ctl.request("session.overlay.close", sid, pane="left")
        ctl.request("session.close", sid)


RED = (255, 0, 0)
# A page's share of the screen that no window chrome or theme color reaches alone.
PAGE_PIXELS = 20_000


def _red_pixels(ui):
    from PIL import Image

    image = Image.open(BytesIO(ui.screenshot())).convert("RGB")
    return sum(
        count
        for count, pixel in image.getcolors(image.width * image.height)
        if all(abs(channel - wanted) <= 24 for channel, wanted in zip(pixel, RED))
    )


def _red_reads(ui, accept, description):
    """The screen's red pixel count once `accept` takes it; a count of 0 is a reading too."""

    def check():
        count = _red_pixels(ui)
        assert accept(count), f"{count} red pixels, wanted {description}"
        return (count,)

    check.__qualname__ = f"red pixels {description}"
    (count,) = wait_until(check)
    return count


@pytest.mark.covers("ui:htmlOverlay.page")
def test_a_page_shows_over_the_window_and_settings_covers_it(adapter, launch, ui_for):
    """The page's web view shows its pixels in the window (WebView2's child window over GPUI's composition; the
    engine's frames as an external surface), and the in-window Settings popup covers them until it closes. The
    instance is the test's own: a failure leaves the screen as it was for the trace."""
    if adapter.name != "rust":
        pytest.skip("Settings is a window of its own upstream, which Escape does not close; the popup is ngterm's")
    ctl = launch()
    ui = ui_for(ctl)
    sid = _new(ctl)
    page = ctl.instance.root / "red.html"
    page.write_text("<!doctype html><title>Red Page</title><body style='margin:0;background:#ff0000'></body>")
    assert_ok(ctl.request("session.overlay.open", sid, html=str(page)))
    _state(ctl, sid, "loaded", "Red Page")
    shown = _red_reads(ui, lambda count: count >= PAGE_PIXELS, f"at least {PAGE_PIXELS}")
    _open_settings(ui)
    ui.tab("General")
    _red_reads(ui, lambda count: count <= shown * 0.8, f"at most {int(shown * 0.8)} of {shown} under Settings")
    ui.press("escape")
    wait_until(lambda: not ui.all("settings-scroll-speed"))
    _red_reads(ui, lambda count: count >= shown * 0.95, f"at least {int(shown * 0.95)} again")


def _diff_section(name, lines, changes):
    """One file of a git patch with `lines` lines, `changes` naming the lines changed."""
    rows = [f"diff --git a/{name} b/{name}", f"--- a/{name}", f"+++ b/{name}", f"@@ -1,{lines} +1,{lines} @@"]
    for i in range(lines):
        rows += [f"-old {i}", f"+new {i}"] if i in changes else [f" line {i}"]
    return rows


def _diff_text(ctl, sid):
    (page,) = find_session(ctl.tree(), sid)["htmlOverlays"]
    return page.get("text", {})


def _in_view(ctl, sid, current, change):
    """Waits until the diff page shows file `current` of 3 and its current change is `change` of 4."""
    paths = {1: "a.go", 2: "b.go", 3: "c.go"}

    def reached(tree):
        (page,) = find_session(tree, sid)["htmlOverlays"]
        text = page.get("text", {})
        assert text.get("files") == {"count": 3, "current": current, "path": paths[current]}, text
        assert text.get("changes") == {"count": 4, "current": change}, text
        return True

    ctl.wait_tree(reached)


def _stepped_by_key(ctl, ui, sid):
    """Presses `]` until the page steps to a change: the keyboard reaches the page a frame after the click, which a key
    sent at once can beat."""
    ui.press("]")
    try:
        wait_until(lambda: _diff_text(ctl, sid).get("changes", {}).get("current"), 2)
        return True
    except WaitTimeout:
        return False


def _list_took_ctrl_p(ui):
    """Opens the file list and presses Ctrl-P: the page tells the app that its list is open a moment after `f`, and a
    Ctrl-P before that opens the session palette, which this closes before the keyboard goes back to the page."""
    ui.press("f")
    time.sleep(0.3)
    ui.press("ctrl+p")
    try:
        wait_until(lambda: ui.all("command-palette"), 1)
    except WaitTimeout:
        return True
    ui.press("escape")
    ui.absent("command-palette")
    ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
    time.sleep(1.5)
    return False


@pytest.mark.since("0.43.0")
@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.files", "field:tree.session.htmlOverlays")
def test_the_file_list_of_a_diff_page_filters_moves_and_jumps_from_the_keyboard(ctl, ui):
    # Upstream's #997: `f` opens the page's file list on the file in view, typing filters it, the arrows, Ctrl-N and
    # Ctrl-P move (wrapping; the app keymap's Ctrl-P waits while the list is open), Enter jumps and makes the file's
    # first change current, and Escape closes it; while it is open, keys go to its filter, not to the page.
    sid = _new(ctl)
    patch = ctl.instance.root / "files.diff"
    rows = _diff_section("a.go", 60, [2]) + _diff_section("b.go", 60, [20, 40]) + _diff_section("c.go", 60, [3])
    patch.write_text("\n".join(rows) + "\n", encoding="utf-8")
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=str(patch), sizePercent=60))
        _state(ctl, sid, "loaded")
        ctl.wait_tree(lambda tree: find_session(tree, sid)["htmlOverlays"][0].get("text", {}).get("files"))
        # a click on the text puts the keyboard on the page
        ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
        clicked = time.monotonic()
        wait_until(lambda: _stepped_by_key(ctl, ui, sid), 20)
        assert assert_ok(ctl.request("session.overlay.files", sid, to="1")) == {"id": sid, "text": "1 of 3: a.go"}
        _in_view(ctl, sid, 1, 1)
        ui.press("f")
        ui.type_text("c.g")
        ui.press("return")
        _in_view(ctl, sid, 3, 4)
        ui.press("f", "up", "return")
        _in_view(ctl, sid, 2, 2)
        ui.press("f", "down", "down", "return")
        _in_view(ctl, sid, 1, 1)
        ui.press("f", "ctrl+n", "return")
        _in_view(ctl, sid, 2, 2)
        # Ctrl-P moves up in the open list, though the app keymap binds it to the session palette.
        # In a build without ngterm's late press guard, a late press of the first click closes the list, so the step
        # starts well after the click.
        time.sleep(max(0.0, clicked + 1.5 - time.monotonic()))
        wait_until(lambda: _list_took_ctrl_p(ui), 30)
        ui.press("return")
        _in_view(ctl, sid, 1, 1)
        ui.press("f", "ctrl+n", "return")
        _in_view(ctl, sid, 2, 2)
        # `]` typed into the open list filters it; Escape closes the list and the page takes `]` again
        ui.press("f", "]", "escape")
        ui.press("]")
        _in_view(ctl, sid, 2, 3)
        # with the list closed again, the page gives Ctrl-P back to the app keymap
        ui.press("ctrl+p")
        ui.find("command-palette")
        ui.press("escape")
        ui.absent("command-palette")
    finally:
        ctl.request("session.close", sid)
