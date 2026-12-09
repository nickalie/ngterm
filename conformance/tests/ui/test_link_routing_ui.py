"""Where a clicked plain http link opens with the links set to the session overlay (upstream's `loadsPlainHTTP`,
`1c7e7f3d`): the overlay takes a loopback, private or link-local IP literal, and any other literal (public, a
Tailscale 100.x peer, a public IPv6 address) opens in the browser. And the hovered link's target (#1001): holding the
link modifier over a link shows where it goes at the pane's bottom-left, a session link by the session it selects.

Every link names port 25, which web engines refuse before they connect, so an overlay case reaches no network; the
browser is the harness's no-op handler. Clicks and the held modifier are XTest input on the private Xvfb."""

import os
import re
import sys
import time
from io import BytesIO
from pathlib import Path
from urllib.parse import urlsplit

import pytest
from agterm_conformance.drivers.base import ReadFailed
from agterm_conformance.ghostty_config import configured
from agterm_conformance.impls.base import NOOP_DESKTOP_ID
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.wait import WaitTimeout, wait_until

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
# a second click this soon at the same point counts as a double click
CLICK_GAP = 1.0
# how long a hovered link that shows no target is watched for one
NO_LABEL_WAIT = 2
# how far above and below the pane's middle the HUD's line is looked for, in pixels
HUD_REACH = 60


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


def _fill(ctl, ui, sid, url, osc8=True):
    """Fills the pane of `sid` with a link to `url` at the start of every row, an OSC 8 one or the URL as plain text,
    and waits until the window draws it: the click finds its link in the drawn frame, which comes after the text."""
    stem = f"fill-{os.urandom(4).hex()}"
    script = ctl.instance.root / f"{stem}.sh"
    line = f"\\033]8;;{url}\\033\\\\{TEXT}\\033]8;;\\033\\\\" if osc8 else f"{url} {TEXT}"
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


def _hold_ctrl(ui, target):
    """Presses Ctrl once `target`'s window has the keyboard, as a user's hand does: the window hears the press and
    the release."""
    ui.move(target, offset=(0.97, 0.03))
    _post(ui, CTRL)


def _hover(ui, label):
    """Holds Ctrl over the link until its target shows as `label`: the drawn link is the one the fill printed, not a
    frame before it. The caller releases Ctrl."""
    _hold_ctrl(ui, ui.window())
    _over_link(ui)
    ui.find("link-hover", name=label)


_last_click = [0.0]


def _ctrl_click(ui, url):
    try:
        _hover(ui, url)
        time.sleep(max(0.0, _last_click[0] + CLICK_GAP - time.monotonic()))
        _post(ui, "down", "up")
        _last_click[0] = time.monotonic()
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
def browser(ctl):
    """The URLs the desktop hands the browser, one per line: the harness's no-op handler, made to write them down."""
    received = ctl.instance.root / f"browser-{os.urandom(4).hex()}.txt"
    handler = received.with_suffix(".sh")
    handler.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{received}'\n")
    handler.chmod(0o755)
    entry = Path(ctl.instance.env["XDG_DATA_HOME"]) / "applications" / NOOP_DESKTOP_ID
    original = entry.read_text()
    entry.write_text(re.sub(r"^Exec=.*$", f"Exec={handler} %u", original, flags=re.M))
    try:
        yield lambda: received.read_text().splitlines() if received.exists() else []
    finally:
        entry.write_text(original)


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
def test_plain_http_to_any_other_literal_opens_in_the_browser(ctl, ui, overlay_links, browser, pane, host):
    url = f"http://{host}:25/page"
    _fill(ctl, ui, pane, url)
    _ctrl_click(ui, url)
    wait_until(lambda: browser() == [url])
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


@pytest.mark.parametrize(
    ("host", "overlay"),
    [("localhost", True), ("devbox", True), ("printer.local", True), ("docs.example", False)],
    ids=["localhost", "single-label", "dot-local", "dotted-name"],
)
@pytest.mark.covers("browser.links", "field:tree.session.htmlOverlays")
def test_plain_http_to_a_name_opens_as_before(ctl, ui, overlay_links, browser, pane, host, overlay):
    url = f"http://{host}:25/page"
    _fill(ctl, ui, pane, url)
    _ctrl_click(ui, url)
    if overlay:
        assert _opened(ctl, pane) == (host, 25)
        _close_page(ctl, pane)
        assert browser() == []
    else:
        wait_until(lambda: browser() == [url])
        assert _pages(ctl, pane) == []


def _shows(ui, label):
    try:
        return [element.name for element in ui.all("link-hover")] == [label]
    except ReadFailed:
        # the label can go between the listing and the read of its name
        return False


def _hover_until(ui, target, offset, label):
    """Holds Ctrl and moves onto `offset` of `target` from a point off the link until its target shows as `label`: the
    text may still be on its way to the screen. The caller releases Ctrl."""
    _hold_ctrl(ui, target)

    def shown():
        ui.move(target, offset=(0.97, 0.03))
        ui.move(target, offset=offset)
        return _shows(ui, label)

    wait_until(shown)


@pytest.mark.covers("session.type")
def test_the_target_goes_when_the_pointer_moves_off_the_link_or_leaves_the_window(ctl, ui, pane):
    url = "https://target.test/leave"
    _fill(ctl, ui, pane, url)
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    x, y = _link_point(ui)
    try:
        _hover(ui, url)
        # the rows' text ends well short of the pane's right edge
        ui.move(window, offset=(0.97, (y - wy) / wh))
        ui.absent("link-hover")
        ui.move(window, offset=((x - wx) / ww, (y - wy) / wh))
        ui.find("link-hover", name=url)
        _post_motion(ui, wx + ww + 40, y)
        ui.absent("link-hover")
    finally:
        _post(ui, -CTRL)


def _post_motion(ui, x, y):
    """Moves the pointer to a screen point, outside every window of the app too."""
    from Xlib import X
    from Xlib.ext import xtest

    xtest.fake_input(ui.connection, X.MotionNotify, x=round(x), y=round(y))
    ui.connection.sync()


@pytest.mark.parametrize(("previews", "shown"), [("false", []), ("osc8", ["osc8"])])
@pytest.mark.covers("config.reload")
def test_link_previews_decides_which_links_show_their_target(ctl, ui, pane, previews, shown):
    with configured(ctl, f"link-previews = {previews}\n"):
        for kind in ("plain", "osc8"):
            url = f"https://{kind}.test/page"
            _fill(ctl, ui, pane, url, osc8=kind == "osc8")
            try:
                _hold_ctrl(ui, ui.window())
                _over_link(ui)
                if kind in shown:
                    ui.find("link-hover", name=url)
                else:
                    with pytest.raises(WaitTimeout):
                        ui.find("link-hover", timeout=NO_LABEL_WAIT)
            finally:
                _post(ui, -CTRL)


@pytest.mark.covers("session.hud.open", "session.hud.close")
def test_a_hud_link_shows_its_target_in_place_of_the_panes(ctl, ui, pane):
    hud = "https://hud.test/page"
    _fill(ctl, ui, pane, "https://under.test/page")
    assert_ok(ctl.request("session.hud.open", pane, message=hud, position="center", sizePercent=80, sticky=True))
    try:
        window = ui.window()
        wx, wy, ww, wh = ui.frame(window)
        left, _ = _link_point(ui)
        left -= INTO_LINK
        # the centered panel's one line is the link, across the middle of the pane
        x = ((left + wx + ww) / 2 - wx) / ww

        def over_hud():
            for step in range(-HUD_REACH, HUD_REACH + 1, 4):
                ui.move(window, offset=(x, 0.5 + step / wh))
                if _shows(ui, hud):
                    return True
            return False

        _hold_ctrl(ui, window)
        wait_until(over_hud)
        ui.count("link-hover", 1)
        ui.move(window, offset=(0.97, 0.03))
        ui.absent("link-hover")
    finally:
        _post(ui, -CTRL)
        ctl.request("session.hud.close", pane)


def _row_script(ctl, urls, then=""):
    """A script that prints rows, each an OSC 8 link to one of `urls` in turn, then a marker, then runs `then`."""
    stem = f"rows-{os.urandom(4).hex()}"
    rows = "".join(f"printf '\\033]8;;{url}\\033\\\\{TEXT}\\033]8;;\\033\\\\\\n'; " for url in urls)
    script = ctl.instance.root / f"{stem}.sh"
    script.write_text(f"clear\ni=0\nwhile [ $i -lt {LINES // len(urls)} ]; do {rows}i=$((i+1)); done\n"
                      f"printf 'rows-%s\\n' {stem[5:]}\n{then}")
    return script, f"rows-{stem[5:]}"


@pytest.mark.covers("quick", "quick.type", "quick.text", "ui:quick-terminal")
def test_the_quick_terminal_shows_a_links_target_inside_itself(ctl, ui, pane):
    target = assert_ok(ctl.request("session.new", noSelect=True))["id"]
    assert_ok(ctl.request("quick", mode="show"))
    try:
        ctl.wait_tree(lambda tree: tree["tree"]["quickVisible"] is True)
        for url in ["https://quick.test/page", f"ngterm://session/{target}"]:
            script, marker = _row_script(ctl, [url])
            assert_ok(ctl.request("quick.type", text=f"sh {script}\n"))
            ctl.wait_response("quick.text", None, lambda response, marker=marker: marker in response.result["text"])
            x, y, w, h = ui.frame("quick-terminal")
            try:
                # a quick terminal belongs to no session: a session link shows as itself
                _hover_until(ui, "quick-terminal", (INTO_LINK / w, 1 / 3), url)
                lx, ly, _, lh = ui.frame("link-hover")
                assert x <= lx and ly + lh <= y + h
            finally:
                _post(ui, -CTRL)
            ui.absent("link-hover")
    finally:
        ctl.request("quick", mode="hide")
        ctl.request("session.close", target)


@pytest.mark.covers("session.overlay.open", "session.overlay.text", "session.overlay.close")
def test_a_program_overlay_shows_a_links_target_with_no_session_name(ctl, ui, pane):
    target = assert_ok(ctl.request("session.new", noSelect=True))["id"]
    assert_ok(ctl.request("session.rename", target, name="build"))
    url = f"ngterm://session/{target}"
    script, marker = _row_script(ctl, [url], then="sleep 600\n")
    assert_ok(ctl.request("session.overlay.open", pane, command=f"sh {script}"))
    try:
        ctl.wait_response("session.overlay.text", pane,
                          lambda response: response.ok and marker in response.result["text"])
        window = ui.window()
        wx, wy, ww, wh = ui.frame(window)
        x, y = _link_point(ui)
        try:
            _hover_until(ui, window, ((x - wx) / ww, (y - wy) / wh), url)
        finally:
            _post(ui, -CTRL)
        ui.absent("link-hover")
    finally:
        ctl.request("session.overlay.close", pane)
        ctl.request("session.close", target)
