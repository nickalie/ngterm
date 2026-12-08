"""An image page (`session.overlay.open --image`) shows its picture, a large one too, here and on a viewer of another
instance (upstream's #1074: the picture comes through the page scheme, not as a data URI in the page). A reload after
the file stopped being a picture fails and says why, also when the reload overtakes the first load. The pictures are
read off the screen, so the cases are ui tests."""

import os
import uuid
from io import BytesIO

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import WaitTimeout, wait_until

RED = (255, 0, 0)
# A picture's share of the screen that no window chrome or theme color reaches alone.
PICTURE_PIXELS = 20_000
NOT_A_PICTURE = "not a png, jpg, gif or webp image"
# How long a failed page has to change its state before the case holds that it did not.
SETTLE_WINDOW = 3.0
# How long a picture of some 38 MB may take to decode and draw on a slow software renderer.
DRAWN_WITHIN = 30.0


def _picture(path, color=RED):
    from PIL import Image

    Image.new("RGB", (640, 480), color).save(path, format="PNG")


def _large_picture(path):
    """A 4096x4096 PNG, its top three quarters noise that does not compress (some 38 MB) and the rest red."""
    from PIL import Image

    side, noisy = 4096, 3072
    picture = Image.new("RGB", (side, side), RED)
    picture.paste(Image.frombytes("RGB", (side, noisy), os.urandom(side * noisy * 3)), (0, 0))
    picture.save(path, format="PNG", compress_level=1)


def _pixels(ui, color):
    """How many pixels of the screen have `color`, near enough for the renderer's rounding."""
    from PIL import Image

    image = Image.open(BytesIO(ui.screenshot())).convert("RGB")
    return sum(
        count
        for count, pixel in image.getcolors(image.width * image.height)
        if all(abs(channel - wanted) <= 24 for channel, wanted in zip(pixel, color))
    )


def _shows_picture(ui, color=RED):
    def shown():
        count = _pixels(ui, color)
        assert count >= PICTURE_PIXELS, f"{count} pixels of {color}"
        return count

    return wait_until(shown, DRAWN_WITHIN)


def _page(ctl, sid, state, **expected):
    """The session's one page once it reached `state` and reads back `expected`."""

    def reached(tree):
        pages = find_session(tree, sid).get("htmlOverlays") or []
        assert len(pages) == 1, pages
        (page,) = pages
        assert page["state"] == state and all(page.get(key) == value for key, value in expected.items()), page
        return True

    (page,) = find_session(ctl.wait_tree(reached), sid)["htmlOverlays"]
    return page


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _stays_failed(ctl, sid, error):
    def changed(tree):
        (page,) = find_session(tree, sid)["htmlOverlays"]
        return page["state"] != "failed" or page.get("error") != error

    with pytest.raises(WaitTimeout):
        ctl.wait_tree(changed, timeout=SETTLE_WINDOW)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("make", [_picture, _large_picture], ids=["small", "large"])
def test_an_image_page_shows_its_picture(ctl, ui, make):
    path = ctl.instance.root / f"shown-{uuid.uuid4().hex}.png"
    make(path)
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, image=str(path)))
        page = _page(ctl, sid, "loaded", image=str(path))
        assert page.get("error") is None, page
        _shows_picture(ui)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.45.0")
@pytest.mark.covers(
    "session.overlay.open", "session.overlay.reload", "ui:htmlOverlay.error", "field:tree.session.htmlOverlays"
)
def test_a_reload_after_the_file_stopped_being_a_picture_fails_and_says_why(ctl, ui):
    path = ctl.instance.root / f"spoiled-{uuid.uuid4().hex}.png"
    _picture(path)
    error = f"{NOT_A_PICTURE}: {path}"
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, image=str(path)))
        _page(ctl, sid, "loaded")
        _shows_picture(ui)
        path.write_text("not a picture any more\n", encoding="utf-8")
        assert_ok(ctl.request("session.overlay.reload", sid))
        _page(ctl, sid, "failed", error=error)
        ui.find("htmlOverlay.error")
        _stays_failed(ctl, sid, error)
        assert _pixels(ui, RED) < PICTURE_PIXELS
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.overlay.open", "session.overlay.reload", "field:tree.session.htmlOverlays")
def test_a_reload_that_overtakes_the_first_load_stays_failed(ctl, ui):
    # upstream's testAFailedReloadStaysFailedWhenTheEarlierLoadReportsLate, as a user gets it: the file goes bad and
    # the page reloads while its first, large picture may still load
    path = ctl.instance.root / f"overtaken-{uuid.uuid4().hex}.png"
    _large_picture(path)
    error = f"{NOT_A_PICTURE}: {path}"
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, image=str(path)))
        path.write_text("not a picture any more\n", encoding="utf-8")
        assert_ok(ctl.request("session.overlay.reload", sid))
        _page(ctl, sid, "failed", error=error)
        _stays_failed(ctl, sid, error)
        assert _pixels(ui, RED) < PICTURE_PIXELS
    finally:
        ctl.request("session.close", sid)


# -- an image page an origin shows, on the viewer that presents its session


def _follows(tree, sid):
    (left,) = [surface for surface in find_session(tree, sid)["surfaces"] if surface["kind"] == "left"]
    assert left.get("lead") == "follower", left
    return True


@pytest.mark.since("0.45.0")
@pytest.mark.requires(
    "posix-command-line",
    reason="the remote origin's sshd is POSIX only, and a Windows viewer runs a remote pane through viewer-run",
)
@pytest.mark.requires("live-any-shell", reason="the origin's session must be Live in any login shell")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page", "field:tree.session.htmlOverlays")
def test_an_image_page_the_origin_shows_shows_its_picture_on_the_viewer(remote_origin, remote_viewer, ui_for):
    path = remote_origin.instance.root / f"remote-{uuid.uuid4().hex}.png"
    _picture(path)
    origin = Ctl(remote_origin.instance)
    before = set(session_ids(origin.tree()))
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    local = None
    try:
        # the origin hands a page over only while its pane follows the viewer's lead
        assert_ok(origin.request("session.select", sorted(before)[0]))
        local = assert_ok(ssh_bound_request(remote_viewer, "live.attach", sid, host=remote_origin.host))["id"]
        remote_viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"))
        origin.wait_tree(lambda tree: _follows(tree, sid))
        assert_ok(origin.request("session.overlay.open", sid, image=str(path)))
        page = _page(remote_viewer, local, "loaded", replica=True)
        assert page.get("error") is None, page
        _shows_picture(ui_for(remote_viewer))
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)


# -- ported ahead of the level: the page-scheme pictures below 0.45.0 (ported_ahead)

test_an_image_page_shows_its_picture_below_the_level = ported_ahead(test_an_image_page_shows_its_picture)
test_a_reload_after_the_file_stopped_being_a_picture_fails_and_says_why_below_the_level = ported_ahead(
    test_a_reload_after_the_file_stopped_being_a_picture_fails_and_says_why
)
test_a_reload_that_overtakes_the_first_load_stays_failed_below_the_level = ported_ahead(
    test_a_reload_that_overtakes_the_first_load_stays_failed
)
test_an_image_page_the_origin_shows_shows_its_picture_on_the_viewer_below_the_level = ported_ahead(
    test_an_image_page_the_origin_shows_shows_its_picture_on_the_viewer
)
