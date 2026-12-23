"""Where a clicked plain http link opens with the links set to the session overlay (upstream's `loadsPlainHTTP`,
`1c7e7f3d`): the overlay takes a loopback, private or link-local IP literal, and any other literal (public, a
Tailscale 100.x peer, a public IPv6 address) opens in the browser. And the hovered link's target (#1001): holding the
link modifier over a link shows where it goes at the pane's bottom-left, a session link by the session it selects.

Every link names port 25, which web engines refuse before they connect, so an overlay case reaches no network; the
browser is the harness's no-op handler. Clicks and the held modifier are XTest input on the private Xvfb."""

import os
import sys
import time
from io import BytesIO
from urllib.parse import urlsplit

import pytest
from agterm_conformance.drivers.base import ReadFailed
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.recorded_browser import recorded_browser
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


def _line(url, osc8=True):
    """A row that starts with a link to `url`, an OSC 8 one or the URL as plain text, in `printf`'s escapes."""
    return f"\\033]8;;{url}\\033\\\\{TEXT}\\033]8;;\\033\\\\" if osc8 else f"{url} {TEXT}"


def _row_script(ctl, url, osc8=True, then=""):
    """A script that fills the pane with a link to `url` at the start of every row, an OSC 8 one or the URL as plain
    text, then prints a marker that the typed command line does not hold, then runs `then`."""
    stem = os.urandom(4).hex()
    script = ctl.instance.root / f"rows-{stem}.sh"
    line = _line(url, osc8)
    script.write_text(
        f"clear\ni=0\nwhile [ $i -lt {LINES} ]; do printf '{line}\\n'; i=$((i+1)); done\n"
        f"printf 'printed-%s\\n' {stem}\n{then}"
    )
    return script, f"printed-{stem}"


def _fill(ctl, ui, sid, url, osc8=True):
    """Fills the pane of `sid` with `_row_script`'s rows and waits until the window draws them: the click finds its
    link in the drawn frame, which comes after the text. The pane is blank first, so rows of an earlier fill do not
    pass for the new ones."""
    assert_ok(ctl.request("session.type", sid, text="clear\n"))
    wait_until(lambda: not _row_shows_text(ui))
    script, marker = _row_script(ctl, url, osc8=osc8)
    assert_ok(ctl.request("session.type", sid, text=f"sh {script}\n"))
    ctl.wait_text(sid, marker)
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
    """Moves the pointer onto the link from elsewhere, as a user's does: the reference (Ghostty's Surface) finds a link
    only after a move."""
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


def _click_in_place(ui, *keys):
    """A click where the pointer is, a click-repeat interval after the last: a second click inside it on a redrawn
    screen opens nothing, as Ghostty's does."""
    time.sleep(max(0.0, _last_click[0] + CLICK_GAP - time.monotonic()))
    _post(ui, *keys, "down", "up", *(-key for key in reversed(keys)))
    _last_click[0] = time.monotonic()


def _ctrl_click(ui, url):
    try:
        _hover(ui, url)
        _click_in_place(ui)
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
    with recorded_browser(ctl.instance) as recorded:
        yield recorded.opened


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


@pytest.mark.since("0.47.0")
@pytest.mark.parametrize(
    ("host", "overlay"),
    [("app.localhost", True), ("localhost.example", False)],
    ids=["under-localhost", "localhost-as-a-label"],
)
@pytest.mark.covers("browser.links", "field:tree.session.htmlOverlays")
def test_plain_http_to_a_name_under_localhost_opens_in_the_overlay(ctl, ui, overlay_links, browser, pane, host, overlay):
    test_plain_http_to_a_name_opens_as_before(ctl, ui, overlay_links, browser, pane, host, overlay)


test_plain_http_to_a_name_under_localhost_opens_in_the_overlay_below_the_level = ported_ahead(
    test_plain_http_to_a_name_under_localhost_opens_in_the_overlay
)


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


def _print_over(ctl, sid, line):
    """Prints `line` over every row from the top with no clear between, so the row under the pointer goes from its old
    text to the new one, and waits until the terminal holds it, not until the window draws it."""
    stem = os.urandom(4).hex()
    script = ctl.instance.root / f"over-{stem}.sh"
    script.write_text(
        f"printf '\\033[H'\ni=0\nwhile [ $i -lt {LINES} ]; do printf '{line}\\033[K\\n'; i=$((i+1)); done\n"
        f"printf 'printed-%s\\n' {stem}\n"
    )
    assert_ok(ctl.request("session.type", sid, text=f"sh {script}\n"))
    ctl.wait_text(sid, f"printed-{stem}")


@pytest.mark.covers("session.type")
def test_a_link_printed_under_a_still_pointer_shows_its_target_and_a_ctrl_click_opens_it(ctl, ui, browser, pane):
    # short enough that a row with `TEXT` after the URL does not wrap
    plain, osc8, pressed = "https://a.test/1", "https://a.test/2", "https://a.test/3"
    no_link = "no-link-here-" + "x" * 40
    _fill(ctl, ui, pane, "https://a.test/0")
    _print_over(ctl, pane, no_link)
    _hold_ctrl(ui, ui.window())
    try:
        _over_link(ui)
        ui.absent("link-hover")
        # from here the pointer stays still, Ctrl held before each link appears
        _print_over(ctl, pane, _line(plain, osc8=False))
        ui.find("link-hover", name=plain)
        _click_in_place(ui)
        wait_until(lambda: browser() == [plain])
        _print_over(ctl, pane, _line(osc8))
        ui.find("link-hover", name=osc8)
        _click_in_place(ui)
        wait_until(lambda: browser() == [plain, osc8])
        _print_over(ctl, pane, no_link)
        ui.absent("link-hover")
    finally:
        _post(ui, -CTRL)
    # Ctrl comes with the press, which may come before the window draws the link
    _print_over(ctl, pane, _line(pressed, osc8=False))
    _click_in_place(ui, CTRL)
    wait_until(lambda: browser() == [plain, osc8, pressed])
    assert _pages(ctl, pane) == []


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


@pytest.mark.covers("quick", "quick.type", "quick.text", "ui:quick-terminal")
def test_the_quick_terminal_shows_a_links_target_inside_itself(ctl, ui, pane):
    target = assert_ok(ctl.request("session.new", noSelect=True))["id"]
    assert_ok(ctl.request("quick", mode="show"))
    try:
        ctl.wait_tree(lambda tree: tree["tree"]["quickVisible"] is True)
        for url in ["https://quick.test/page", f"ngterm://session/{target}"]:
            script, marker = _row_script(ctl, url)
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
    script, marker = _row_script(ctl, url, then="sleep 600\n")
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
