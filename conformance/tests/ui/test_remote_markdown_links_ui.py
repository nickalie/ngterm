"""A Markdown page that an origin shows with its link grant (`session.overlay.open --markdown --navigation`), followed on
the viewer that presents its session (#931): a click on a link loads the linked file from the origin, with its pictures,
and Back, Forward and Reload work as on a local page. A link the origin cannot serve keeps the shown file, and a page
the origin sends with no grant keeps its links as text. The origin is a second instance of the build or the headless
app, behind the harness's own sshd (`remote_origin`). The origin and the viewer share one filesystem, so the viewer
could also read the page files at their paths: these cases show what the viewer loads, not where it read the bytes. A
link is followed by a click alone, so the cases are ui tests. A refused click leaves no lasting trace on the viewer, so
the refusal and no-grant cases cannot see that their click landed: the navigating cases prove that `_click_link` reaches
the link on the same page."""

import uuid
from contextlib import contextmanager
from io import BytesIO

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import (
    BOTH_ORIGINS,
    HEADLESS_ORIGIN,
    show_another,
    ssh_bound_request,
    wait_hands_over,
)
from agterm_conformance.wait import DEFAULT_TIMEOUT, WaitTimeout, wait_until

pytestmark = [
    pytest.mark.requires("live-any-shell", reason="the origin's session must be Live in any login shell"),
]

RED = (255, 0, 0)
BLUE = (0, 0, 255)
# A picture's share of the screen that no window chrome or theme color reaches alone.
PICTURE_PIXELS = 20_000
# How long a click that the origin refuses has to change the page before the case holds that it did not.
REFUSAL_WINDOW = 3.0
# A remote window's catalog after its open, a row that its server makes, or its page, with room for a loaded host.
OVER_SSH = 60.0


def _shown(viewer, local, name, **expected):
    """The one page of `local` once it loaded the file `name` and reads back `expected`."""

    def shown(tree):
        pages = find_session(tree, local).get("htmlOverlays") or []
        assert len(pages) == 1, pages
        (page,) = pages
        assert page["state"] == "loaded" and str(page.get("page", "")).endswith(name), page
        assert all(page.get(key) == value for key, value in expected.items()), page
        return True

    shown.__qualname__ = f"{name} loaded in {local}"
    (page,) = find_session(viewer.wait_tree(shown), local)["htmlOverlays"]
    return page


def _folder(instance):
    folder = instance.root / f"remote-links-{uuid.uuid4().hex}"
    (folder / "sub").mkdir(parents=True)
    return folder


def _link_page(path, target):
    # one long link fills the page, so a click on the page lands on it
    path.write_text("[" + "guide " * 4000 + f"]({target})\n", encoding="utf-8")


def _click_link(ui):
    """A click on the link page once the window draws it: the model reads `loaded` a frame before the window drops the
    loading cover, which takes a click in that frame."""
    ui.absent("htmlOverlay.loading")
    ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.3))


def _picture(path, color, size=(640, 480)):
    from PIL import Image

    path.parent.mkdir(parents=True, exist_ok=True)
    Image.new("RGB", size, color).save(path, format="PNG")


def _pixels(ui, color):
    """How many pixels of the viewer's screen have `color`, near enough for the renderer's rounding."""
    from PIL import Image

    image = Image.open(BytesIO(ui.screenshot())).convert("RGB")
    return sum(
        count
        for count, pixel in image.getcolors(image.width * image.height)
        if all(abs(channel - wanted) <= 24 for channel, wanted in zip(pixel, color))
    )


def _shows_picture(ui, color, timeout=DEFAULT_TIMEOUT):
    def shown():
        count = _pixels(ui, color)
        assert count >= PICTURE_PIXELS, f"{count} pixels of {color}"
        return count

    return wait_until(shown, timeout)


@contextmanager
def _presented(remote_origin, remote_viewer, page, **options):
    """The viewer's session for an origin session that shows the Markdown file `page` with `options`."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    local = None
    try:
        # the origin hands a page over only while its pane follows the viewer's lead
        show_another(origin, sid)
        local = assert_ok(ssh_bound_request(remote_viewer, "live.attach", sid, host=remote_origin.host))["id"]
        remote_viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"))
        wait_hands_over(origin, sid)
        assert_ok(origin.request("session.overlay.open", sid, markdownFile=str(page), **options))
        yield local
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)


def _stays(viewer, local, name, **expected):
    """`local` still shows `name` with `expected` once a click had its time to load another page."""

    def moved(tree):
        (page,) = find_session(tree, local)["htmlOverlays"]
        # a refused link can be `loading` for an origin round trip before it settles back: only a change counts
        assert not str(page.get("page", "")).endswith(name) or page["state"] == "failed" or page.get("error"), page
        return True

    with pytest.raises(WaitTimeout):
        viewer.wait_tree(moved, timeout=REFUSAL_WINDOW)
    page = _shown(viewer, local, name, **expected)
    assert page.get("error") is None, page
    return page


@pytest.mark.since("0.42.0")
@pytest.mark.covers(
    "session.overlay.open", "session.overlay.navigate", "ui:htmlOverlay.page", "field:tree.session.htmlOverlays"
)
def test_a_markdown_page_shown_for_the_origin_follows_a_link_and_goes_back(remote_origin, remote_viewer, ui_for):
    folder = _folder(remote_origin.instance)
    (folder / "sub" / "guide.md").write_text("# Guide\n", encoding="utf-8")
    readme = folder / "README.md"
    _link_page(readme, "sub/guide.md")
    with _presented(remote_origin, remote_viewer, readme, navigation=True) as local:
        page = _shown(remote_viewer, local, "README.md", canGoBack=False)
        assert page.get("replica") is True and page.get("navigation") is True, page

        ui = ui_for(remote_viewer)
        _click_link(ui)
        _shown(remote_viewer, local, "guide.md", canGoBack=True)
        assert ui.text("htmlOverlay.identity") == "guide.md"

        assert_ok(remote_viewer.request("session.overlay.navigate", local, to="back"))
        _shown(remote_viewer, local, "README.md", canGoBack=False, canGoForward=True)
        assert ui.text("htmlOverlay.identity") == "README.md"


@BOTH_ORIGINS
@pytest.mark.since("0.42.0")
@pytest.mark.covers(
    "session.overlay.open", "session.overlay.navigate", "session.overlay.reload", "ui:htmlOverlay.page",
    "field:tree.session.htmlOverlays",
)
def test_a_followed_link_shows_its_pictures_from_the_origin_and_goes_forward_and_reloads(
    remote_origin, remote_viewer, ui_for
):
    folder = _folder(remote_origin.instance)
    # pictures resolve in the linked file's folder, not the first page's, and never above it (upstream's
    # `remoteImageReferences`)
    _picture(folder / "sub" / "pictures" / "red.png", RED)
    _picture(folder / "sub" / "pictures" / "blue.png", BLUE)
    guide = folder / "sub" / "guide.md"
    guide.write_text("![red](pictures/red.png)\n", encoding="utf-8")
    readme = folder / "README.md"
    _link_page(readme, "sub/guide.md")
    with _presented(remote_origin, remote_viewer, readme, navigation=True) as local:
        _shown(remote_viewer, local, "README.md", canGoBack=False)
        ui = ui_for(remote_viewer)
        _click_link(ui)
        _shown(remote_viewer, local, "guide.md", canGoBack=True, canGoForward=False)
        _shows_picture(ui, RED)

        assert_ok(remote_viewer.request("session.overlay.navigate", local, to="back"))
        _shown(remote_viewer, local, "README.md", canGoBack=False, canGoForward=True)
        assert_ok(remote_viewer.request("session.overlay.navigate", local, to="forward"))
        _shown(remote_viewer, local, "guide.md", canGoBack=True, canGoForward=False)
        assert ui.text("htmlOverlay.identity") == "guide.md"
        _shows_picture(ui, RED)

        # a reload of the shown page shows the changed file: a plain reload loads the original source (upstream's
        # `HtmlOverlayPage.apply`)
        guide.write_text("![blue](pictures/blue.png)\n", encoding="utf-8")
        assert_ok(remote_viewer.request("session.overlay.reload", local, current=True))
        _shown(remote_viewer, local, "guide.md", canGoBack=True)
        _shows_picture(ui, BLUE)
        assert _pixels(ui, RED) < PICTURE_PIXELS


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.reload", "ui:htmlOverlay.page", "field:tree.session.htmlOverlays")
def test_a_reload_at_an_anchor_keeps_the_file_until_the_origin_serves_it_again(remote_origin, remote_viewer, ui_for):
    folder = _folder(remote_origin.instance)
    _picture(folder / "sub" / "red.png", RED)
    _picture(folder / "sub" / "blue.png", BLUE)
    guide = folder / "sub" / "guide.md"
    guide.write_text("# Part\n\n![red](red.png)\n", encoding="utf-8")
    readme = folder / "README.md"
    _link_page(readme, "sub/guide.md#part")
    with _presented(remote_origin, remote_viewer, readme, navigation=True) as local:
        _shown(remote_viewer, local, "README.md", canGoBack=False)
        ui = ui_for(remote_viewer)
        _click_link(ui)
        _shown(remote_viewer, local, "guide.md", canGoBack=True)
        _shows_picture(ui, RED)

        guide.unlink()
        assert_ok(remote_viewer.request("session.overlay.reload", local, current=True))
        _stays(remote_viewer, local, "guide.md", canGoBack=True)
        _shows_picture(ui, RED)

        guide.write_text("# Part\n\n![blue](blue.png)\n", encoding="utf-8")
        assert_ok(remote_viewer.request("session.overlay.reload", local, current=True))
        _shows_picture(ui, BLUE)
        _shown(remote_viewer, local, "guide.md", canGoBack=True, canGoForward=False)


@BOTH_ORIGINS
@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("target", ["sub/missing.md", "../outside.md"], ids=["missing", "outside-the-root"])
def test_a_link_the_origin_cannot_serve_keeps_the_shown_file(remote_origin, remote_viewer, ui_for, target):
    folder = _folder(remote_origin.instance)
    (folder.parent / "outside.md").write_text("# Outside\n", encoding="utf-8")
    readme = folder / "README.md"
    _link_page(readme, target)
    with _presented(remote_origin, remote_viewer, readme, navigation=True) as local:
        _shown(remote_viewer, local, "README.md", canGoBack=False)
        ui = ui_for(remote_viewer)
        _click_link(ui)
        _stays(remote_viewer, local, "README.md", canGoBack=False)
        assert ui.text("htmlOverlay.identity") == "README.md"


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page", "field:tree.session.htmlOverlays")
def test_a_markdown_page_the_origin_shows_with_no_grant_keeps_its_links_as_text(remote_origin, remote_viewer, ui_for):
    folder = _folder(remote_origin.instance)
    (folder / "sub" / "guide.md").write_text("# Guide\n", encoding="utf-8")
    readme = folder / "README.md"
    _link_page(readme, "sub/guide.md")
    with _presented(remote_origin, remote_viewer, readme) as local:
        page = _shown(remote_viewer, local, "README.md", canGoBack=False)
        assert page.get("replica") is True and not page.get("navigation"), page
        ui = ui_for(remote_viewer)
        _click_link(ui)
        _stays(remote_viewer, local, "README.md", canGoBack=False)


@pytest.mark.parametrize("remote_origin", [HEADLESS_ORIGIN], indirect=True)
@pytest.mark.since("0.47.1")
@pytest.mark.covers("session.page", "window.remote.open", "ui:htmlOverlay.page")
def test_a_markdown_row_of_a_remote_window_shows_no_picture_from_outside_its_folder(
    remote_origin, remote_viewer, ui_for
):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    folder = _folder(origin.instance)
    _picture(folder / "inside.png", RED)
    outside = folder.parent / f"{folder.name}.png"
    # small, so that the page shows both pictures without a scroll
    _picture(outside, BLUE, (320, 100))
    # the reference stays in the folder as it is written, so only the origin can refuse the file it leads to
    (folder / "alias.png").symlink_to(outside)
    readme = folder / "README.md"
    readme.write_text("![alias](alias.png)\n\n![inside](inside.png)\n", encoding="utf-8")
    anchor = assert_ok(origin.request("session.new"))["id"]
    window = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=remote_origin.host))["id"]

    def rows():
        return assert_ok(viewer.request("tree", window=window))

    try:
        wait_until(lambda: anchor in session_ids(rows()), timeout=OVER_SSH)
        made = ssh_bound_request(viewer, "session.page", anchor, markdownFile=str(readme), window=window)
        row = assert_ok(made)["id"]
        wait_until(lambda: row in session_ids(rows()), timeout=OVER_SSH)
        assert_ok(viewer.request("session.select", row, window=window))
        # the page embeds its pictures before it shows, so the one inside proves that the other had its turn
        _shows_picture(ui_for(viewer), RED, timeout=OVER_SSH)
        assert _pixels(ui_for(viewer), BLUE) == 0
    finally:
        viewer.request("window.close", window)
        for sid in session_ids(origin.tree()):
            origin.request("session.close", sid)


test_a_markdown_row_of_a_remote_window_shows_no_picture_from_outside_its_folder_below_the_level = ported_ahead(
    test_a_markdown_row_of_a_remote_window_shows_no_picture_from_outside_its_folder
)
