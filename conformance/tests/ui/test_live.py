"""A Live pane another client of its session leads (the vocabulary's leading client): its own window covers it until it
takes the lead back. An image that a program sizes by the pixels of its PTY, as `kitten icat` does, shows in a Live
pane, and one on the screen shows again after a relaunch."""

import base64
import os
import sys

import pytest
from agterm_conformance.drivers.base import ElementNotFound
from agterm_conformance.drivers.pixels import Picture
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.painted_pane import KEYS
from agterm_conformance.plugin import Ctl, launch_options
from agterm_conformance.wait import wait_until

# no case types a line of a particular shell: they hold in any login shell Live wraps (`live-any-shell`)
LIVE = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)


@pytest.fixture(scope="module")
def live(adapter, request):
    instance = adapter.launch(settings={"restoreMode": "live"}, **launch_options(request))
    try:
        ctl = Ctl(instance)
        assert assert_ok(ctl.request("restore.mode"))["restore"]["active"] == "live"
        yield ctl
    finally:
        adapter.stop(instance)


def _lead(tree, sid):
    return next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "left").get("lead")


@LIVE
@pytest.mark.covers("ui:pane-lead-cover-{pane}")
def test_a_pane_another_client_leads_is_covered(live, ui_for):
    ui = ui_for(live)
    cover = ui.ui_ids.expand("pane-lead-cover-{pane}", pane="left")
    sid = assert_ok(live.request("session.new"))["id"]
    live.wait_mounted(sid, "left")
    vocabulary = live.vocabulary
    live.wait_tree(
        lambda tree: find_session(tree, sid).get(vocabulary.backed_key) is True and _lead(tree, sid) == "leader"
    )
    ui.absent(cover)
    endpoint = assert_ok(live.request(vocabulary.command("live.tree")))["remote"]["endpoint"]
    rows = assert_ok(live.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
    (daemon,) = [row["daemon"] for row in rows if row.get("sessionID") == sid and row["pane"] == "left"]
    with vocabulary.leading_client(live.instance, endpoint, daemon) as viewer:
        live.wait_tree(lambda tree: _lead(tree, sid) == "follower", timeout=15)
        try:
            ui.find(cover)
        except ElementNotFound as error:
            pytest.fail(f"{error}\nleading client output: {viewer.output()[-300:]!r}")
        assert_ok(live.request("session.lead", sid))
        live.wait_tree(lambda tree: _lead(tree, sid) == "leader")
        ui.absent(cover)
    assert_ok(live.request("session.close", sid))


@LIVE
@pytest.mark.since("0.45.0")
@pytest.mark.covers("ui:pane-lead-cover-{pane}")
def test_a_click_on_the_cover_takes_the_lead_back(live, ui_for):
    ui = ui_for(live)
    cover = ui.ui_ids.expand("pane-lead-cover-{pane}", pane="left")
    sid = assert_ok(live.request("session.new"))["id"]
    live.wait_mounted(sid, "left")
    vocabulary = live.vocabulary
    live.wait_tree(
        lambda tree: find_session(tree, sid).get(vocabulary.backed_key) is True and _lead(tree, sid) == "leader"
    )
    endpoint = assert_ok(live.request(vocabulary.command("live.tree")))["remote"]["endpoint"]
    rows = assert_ok(live.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
    (daemon,) = [row["daemon"] for row in rows if row.get("sessionID") == sid and row["pane"] == "left"]
    with vocabulary.leading_client(live.instance, endpoint, daemon) as viewer:
        live.wait_tree(lambda tree: _lead(tree, sid) == "follower", timeout=15)
        try:
            words = " ".join(ui.texts(ui.find(cover)))
        except ElementNotFound as error:
            pytest.fail(f"{error}\nleading client output: {viewer.output()[-300:]!r}")
        assert "Press any key or click to use it here" in words, words
        ui.mouse_click(ui.find(cover))
        live.wait_tree(lambda tree: _lead(tree, sid) == "leader", timeout=15)
        ui.absent(cover)
    assert_ok(live.request("session.close", sid))


# An image as wide as half of the PTY's pixels and four rows high, or a refusal when the PTY has none (`kitten icat`'s).
HALF_WIDTH_IMAGE = f"""
import base64, fcntl, os, struct, sys, termios
rows, columns, width, height = struct.unpack("4H", fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))
if not width or not height:
    sys.exit("no screen size in pixels")
wide, high = width // 2, height // rows * 4
data = base64.b64encode(bytes({KEYS[0]!r}) * (wide * high))
parts = [data[at:at + 4096] for at in range(0, len(data), 4096)]
for index, part in enumerate(parts):
    head = f"a=T,f=24,s={{wide}},v={{high}},q=2," if index == 0 else ""
    more = int(index < len(parts) - 1)
    os.write(1, b"\\x1b_G" + f"{{head}}m={{more}};".encode() + part + b"\\x1b\\\\")
print(f"\\r\\nimage {{wide}}x{{high}}")
sys.stdin.read()
"""


@LIVE
@pytest.mark.requires("posix-command-line", reason="Windows' pseudoconsole has no pixels")
@pytest.mark.upstream_bug(
    "live-pty-without-pixels",
    reason="PTYProcess.swift sets ws_xpixel and ws_ypixel of a live session's PTY to 0, where Ghostty sets its pixels",
)
@pytest.mark.covers("behavior:live.pty-pixels")
def test_an_image_sized_by_the_pixels_of_the_pty_shows_in_a_live_pane(live, ui_for, tmp_path):
    if sys.platform == "darwin":
        pytest.skip("the pixels are read on Linux; a macOS runner's screenshot needs a grant")
    script = tmp_path / "image.py"
    script.write_text(HALF_WIDTH_IMAGE, encoding="utf-8")
    words = [sys.executable, "-I", os.fspath(script)]
    sid = assert_ok(live.request("session.new", command=" ".join(words), wait=True))["id"]
    live.wait_mounted(sid, "left")
    printed = live.wait_text(sid, r"image (\d+)x(\d+)|no screen size in pixels")
    assert printed.group(1), printed.group(0)
    size = tuple(map(int, printed.groups()))
    ui = ui_for(live)

    def shown():
        bounds = Picture.of_window(ui).solid(KEYS[0])
        return bounds and (bounds[2] - bounds[0], bounds[3] - bounds[1]) == size

    wait_until(shown, timeout=30)
    assert_ok(live.request("session.close", sid))


@pytest.mark.requires("live-any-shell", reason="an attach of agterm's replays the text of a session, not its images")
@pytest.mark.requires("posix-command-line", reason="Windows' pseudoconsole drops a program's Kitty graphics escapes")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch")
def test_an_image_of_a_live_session_shows_again_after_a_relaunch(launch, ui_for, tmp_path):
    if sys.platform == "darwin":
        pytest.skip("the pixels are read on Linux; a macOS runner's screenshot needs a grant")
    side = 120
    pixels = base64.b64encode(bytes(KEYS[0]) * side * side).decode()
    picture = tmp_path / "picture"
    picture.write_text(f"\x1b_Ga=T,q=2,i=7,f=24,s={side},v={side};{pixels}\x1b\\\r\ndrawn\r\n", encoding="ascii")
    ctl = launch(settings={"restoreMode": "live"})
    sid = assert_ok(ctl.request("session.new", command=f"/bin/sh -c 'cat {picture}; exec sleep 600'"))["id"]
    ctl.wait_mounted(sid, "left")
    backed = ctl.vocabulary.backed_key
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(backed) is True)
    ctl.wait_text(sid, r"drawn")

    def shown(ui):
        bounds = Picture.of_window(ui).solid(KEYS[0])
        return bounds and (bounds[2] - bounds[0], bounds[3] - bounds[1]) == (side, side)

    ui = ui_for(ctl)
    wait_until(lambda: shown(ui), timeout=30)
    ctl = launch.relaunch(ctl, user_quit=True)
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, r"drawn")
    ui = ui_for(ctl)
    wait_until(lambda: shown(ui), timeout=30)
