"""Where a clicked plain http link opens with the links set to the session overlay (upstream's `loadsPlainHTTP`,
`1c7e7f3d`): the overlay takes a loopback, private or link-local IP literal, and any other literal (public, a
Tailscale 100.x peer, a public IPv6 address) opens in the browser. And the hovered link's target (#1001): holding the
link modifier over a link shows where it goes at the pane's bottom-left, a session link by the session it selects.

Every link names port 25, which web engines refuse before they connect, so an overlay case reaches no network; the
browser is the harness's no-op handler. Clicks and the held modifier are XTest input on the private Xvfb."""

import os
import sys
from io import BytesIO
from urllib.parse import urlsplit

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the pane runs a POSIX sh script"),
]

CTRL = 0xFFE3
LINES = 80
# a click this far right of the pane's edge lands inside the link text every row starts with
INTO_LINK = 120
ROW_HALF = 16
TEXT = "open-this-link-" + "x" * 30
MARKER = "http://127.0.0.1:25/marker"


# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _xtest_host():
    if sys.platform != "linux":
        pytest.skip("the clicks are XTest input on the private Xvfb")


@pytest.fixture
def overlay_links(ctl):
    assert_ok(ctl.request("browser.links", mode="overlay"))
    try:
        yield
    finally:
        ctl.request("browser.links", mode="browser")


def _fill(ctl, ui, sid, url):
    """Fills the pane of `sid` with an OSC 8 link to `url` at the start of every row, and waits until the window draws
    it: the click finds its link in the drawn frame, which comes after the text."""
    stem = f"fill-{os.urandom(4).hex()}"
    script = ctl.instance.root / f"{stem}.sh"
    line = f"\\033]8;;{url}\\033\\\\{TEXT}\\033]8;;\\033\\\\"
    script.write_text(
        f"clear\ni=0\nwhile [ $i -lt {LINES} ]; do printf '{line}\\n'; i=$((i+1)); done\n"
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


def _link_point(ui):
    """Where the pointer goes, on the screen: inside the link of the row a third of the way down the pane."""
    _, wy, _, wh = ui.frame(ui.window())
    right = max(x + w for x, _, w, _ in (ui.frame(row) for row in ui.all("session-row")))
    return right + 8 + INTO_LINK, wy + wh / 3


def _row_shows_text(ui):
    from PIL import Image

    x, y = _link_point(ui)
    image = Image.open(BytesIO(ui.screenshot())).convert("RGB")
    row = image.crop((int(x - INTO_LINK / 2), int(y - ROW_HALF), int(x + INTO_LINK), int(y + ROW_HALF)))
    return row.getcolors(1) is None


def _over_link(ui):
    """Moves the pointer onto the link from elsewhere, as a user's does: a link that appears under a pointer that stays
    still is not found until it moves."""
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    x, y = _link_point(ui)
    ui.move(window, offset=(0.9, 0.05))
    ui.move(window, offset=((x - wx) / ww, (y - wy) / wh))


def _hover(ui, label):
    """Holds Ctrl over the link until its target shows as `label`: the drawn link is the one the fill printed, not a
    frame before it. The caller releases Ctrl."""
    _post(ui, CTRL)
    _over_link(ui)
    ui.find("link-hover", name=label)


def _ctrl_click(ui, url):
    try:
        _hover(ui, url)
        _post(ui, "down", "up")
    finally:
        _post(ui, -CTRL)


def _pages(ctl, sid):
    return find_session(ctl.tree(), sid).get("htmlOverlays") or []


def _opened(ctl, sid):
    """The one page the click opened: its host and port."""
    wait_until(lambda: len(_pages(ctl, sid)) == 1)
    (page,) = _pages(ctl, sid)
    url = urlsplit(page["url"])
    return url.hostname, url.port


def _close_page(ctl, sid):
    assert_ok(ctl.request("session.overlay.close", sid))
    wait_until(lambda: not _pages(ctl, sid))


@pytest.fixture
def pane(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        yield sid
    finally:
        ctl.request("session.close", sid)


@pytest.mark.parametrize(
    "host",
    ["127.0.0.1", "10.0.0.1", "172.16.0.1", "192.168.1.10", "169.254.1.1", "[fd00::1]", "[fe80::1]"],
    ids=["loopback", "private-10", "private-172", "private-192", "link-local", "ipv6-unique-local", "ipv6-link-local"],
)
@pytest.mark.covers("browser.links", "field:tree.session.htmlOverlays")
def test_plain_http_to_a_loopback_private_or_link_local_literal_opens_in_the_overlay(ctl, ui, overlay_links, pane, host):
    url = f"http://{host}:25/page"
    _fill(ctl, ui, pane, url)
    _ctrl_click(ui, url)
    assert _opened(ctl, pane) == (host.strip("[]"), 25)
    _close_page(ctl, pane)


@pytest.mark.parametrize(
    "host",
    ["100.101.102.103", "93.184.216.34", "[2001:db8::1]"],
    ids=["tailscale-100", "public", "ipv6-public"],
)
@pytest.mark.covers("browser.links", "field:tree.session.htmlOverlays")
def test_plain_http_to_any_other_literal_opens_in_the_browser(ctl, ui, overlay_links, pane, host):
    url = f"http://{host}:25/page"
    _fill(ctl, ui, pane, url)
    _ctrl_click(ui, url)
    # a loopback link clicked after it opens in the overlay only once the first click left none: the first went to the
    # browser, which the harness's no-op handler takes
    _fill(ctl, ui, pane, MARKER)
    _ctrl_click(ui, MARKER)
    assert _opened(ctl, pane) == ("127.0.0.1", 25)
    _close_page(ctl, pane)


@pytest.mark.covers("session.new", "session.rename", "session.type")
def test_holding_the_link_modifier_over_a_link_shows_its_target(ctl, ui, pane):
    target = assert_ok(ctl.request("session.new", noSelect=True))["id"]
    try:
        assert_ok(ctl.request("session.rename", target, name="build"))
        for url, label in [("https://target.test/x", "https://target.test/x"),
                           (f"ngterm://session/{target}", "Session: build")]:
            _fill(ctl, ui, pane, url)
            _over_link(ui)
            ui.absent("link-hover")
            try:
                _hover(ui, label)
            finally:
                _post(ui, -CTRL)
            ui.absent("link-hover")
    finally:
        ctl.request("session.close", target)
