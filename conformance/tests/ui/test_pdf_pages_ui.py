"""A PDF page as its reader uses it (#1155): Esc steps out of the viewer's find bar before it closes the page, and a
clicked web link opens in the browser after a prompt, the page still on its file. The page zoom changes the file, and a
damaged file fails its page. The keys and clicks are XTest input on the private Xvfb, and the find bar is the one of the
PDF.js viewer that only the Linux engine shows."""

import os
import sys
from io import BytesIO

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.recorded_browser import recorded_browser
from agterm_conformance.wait import DEFAULT_TIMEOUT, WaitTimeout, wait_until

pytestmark = pytest.mark.since("0.46.0")

# How long a page that keeps Esc has to close before the case holds that it did not.
SETTLE_WINDOW = 3.0
# The viewer's toolbar, and its second button, which opens the find bar.
TOOLBAR_HEIGHT = 36
FIND_BUTTON = (50, 16)
WEB_LINK = "https://example.invalid/from-a-pdf"


# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _xtest_host():
    if sys.platform != "linux":
        pytest.skip("the keys and clicks are XTest input on the private Xvfb")


def _pdf(path, content="1 0 0 rg 0 0 300 900 re f"):
    """A PDF file of one tall red page, or one with other `content`, all of it a link to `WEB_LINK`."""
    link = f"/Subtype /Link /Rect [0 0 300 900] /A << /S /URI /URI ({WEB_LINK}) >>"
    objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 900] /Contents 4 0 R /Annots [<< /Type /Annot {link} >>] >>",
        f"<< /Length {len(content)} >>\nstream\n{content}\nendstream",
    ]
    data, offsets = "%PDF-1.7\n", []
    for number, body in enumerate(objects, start=1):
        offsets.append(len(data))
        data += f"{number} 0 obj\n{body}\nendobj\n"
    table = len(data)
    data += f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n"
    data += "".join(f"{offset:010d} 00000 n \n" for offset in offsets)
    data += f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n"
    path.write_text(data, encoding="ascii")
    return path


def _sheet(ui):
    """The page's picture below the viewer's toolbar."""
    from PIL import Image

    x, y, width, height = ui.frame("htmlOverlay.page")
    image = Image.open(BytesIO(ui.screenshot())).convert("RGB")
    return image.crop((int(x), int(y + TOOLBAR_HEIGHT), int(x + width), int(y + height)))


def _reds(ui):
    """How many points of the picture are the file's red, or a red under the viewer's tint of a link."""
    return sum(n for n, (r, g, b) in _sheet(ui).getcolors(1 << 24) if r > 200 and g < 90 and b < 90)


def _red_box(ui):
    """The box around the file's red in the picture, `None` with none."""
    from PIL import ImageChops

    red, green, blue = _sheet(ui).split()
    mask = red.point(lambda v: v > 200 and 255)
    for other in (green, blue):
        mask = ImageChops.multiply(mask, other.point(lambda v: v < 90 and 255))
    return mask.getbbox()


def _click(ui, x, y):
    _, _, width, height = ui.frame("htmlOverlay.page")
    ui.mouse_click("htmlOverlay.page", offset=(x / width, y / height))


def _open(ctl, ui, path):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.overlay.open", sid, pdf=os.fspath(path)))
    ctl.wait_tree(lambda tree: [page["state"] for page in _pages(tree, sid)] == ["loaded"])
    wait_until(lambda: _reds(ui) > 10_000, timeout=DEFAULT_TIMEOUT)
    return sid


def _pages(tree, sid):
    return find_session(tree, sid).get("htmlOverlays") or []


def _stays_open(ctl, sid):
    with pytest.raises(WaitTimeout):
        ctl.wait_tree(lambda tree: not _pages(tree, sid), SETTLE_WINDOW)


@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.open", "field:tree.session.htmlOverlays")
def test_esc_closes_the_find_bar_of_a_pdf_page_before_the_page(ctl, ui):
    sid = _open(ctl, ui, _pdf(ctl.instance.root / "find.pdf"))
    try:
        shown = _reds(ui)
        _click(ui, *FIND_BUTTON)
        wait_until(lambda: _reds(ui) < shown - 1_000)
        ui.press("escape")
        _stays_open(ctl, sid)
        assert _reds(ui) == shown, "the find bar is still open"
        ui.press("escape")
        ctl.wait_tree(lambda tree: not _pages(tree, sid))
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("ui:htmlOverlay.page", "font.inc", "font.dec", "font.reset", "field:tree.session.htmlOverlays")
def test_the_page_zoom_grows_and_shrinks_the_file_of_a_pdf_page(ctl, ui):
    # a box of 90 or 60 of the 300 points stays inside the page at each zoom
    path = _pdf(ctl.instance.root / "zoom.pdf", "1 0 0 rg 105 700 90 180 re f")
    sid = _open(ctl, ui, path)

    def width():
        box = _red_box(ui)
        return box[2] - box[0] if box else 0

    def shows(zoom):
        wait_until(lambda: abs(width() - actual * zoom) <= 3)
        [page] = _pages(ctl.tree(), sid)
        assert page["zoom"] == zoom

    def zoom():
        [page] = _pages(ctl.tree(), sid)
        return page["zoom"]

    try:
        actual = width()
        ui.press("ctrl+=")
        ctl.wait_tree(lambda tree: _pages(tree, sid)[0]["zoom"] > 1)
        shows(zoom())
        ui.press("ctrl+-", "ctrl+-")
        ctl.wait_tree(lambda tree: _pages(tree, sid)[0]["zoom"] < 1)
        shows(zoom())
        for _ in range(3):
            assert_ok(ctl.request("font.inc"))
        grown = zoom()
        assert grown > 1
        shows(grown)
        # only the reloaded file has the narrower box
        _pdf(path, "1 0 0 rg 120 700 60 180 re f")
        actual *= 60 / 90
        assert_ok(ctl.request("session.overlay.reload", sid))
        shows(grown)
        ui.press("ctrl+0")
        ctl.wait_tree(lambda tree: _pages(tree, sid)[0]["zoom"] == 1)
        shows(1)
    finally:
        ctl.request("font.reset")
        ctl.request("session.close", sid)


@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
def test_a_damaged_pdf_file_fails_its_page(ctl):
    path = ctl.instance.root / "damaged.pdf"
    path.write_bytes(b"%PDF-1.7\nnothing")
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.overlay.open", sid, pdf=os.fspath(path)))
        ctl.wait_tree(lambda tree: [page["state"] for page in _pages(tree, sid)] == ["failed"])
        assert _pages(ctl.tree(), sid)[0]["error"] == f"unreadable pdf file: {path}"
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("ui:htmlOverlay.page", "ui:alert-heading", "ui:alert-body", "field:tree.session.htmlOverlays")
def test_a_clicked_web_link_of_a_pdf_page_opens_in_the_browser_after_its_prompt(ctl, ui):
    with recorded_browser(ctl.instance) as browser:
        sid = _open(ctl, ui, _pdf(ctl.instance.root / "link.pdf"))
        try:
            page = _pages(ctl.tree(), sid)
            _click(ui, 200, 200)
            ui.find("alert-heading", name="Open https://example.invalid in your browser?")
            assert ui.text("alert-body") == WEB_LINK
            assert browser.opened() == [], "opened before the answer"
            ui.press("tab")
            ui.press("return")
            assert wait_until(browser.opened) == [WEB_LINK]
            assert _pages(ctl.tree(), sid) == page, "the page left its file"
        finally:
            ctl.request("session.close", sid)
