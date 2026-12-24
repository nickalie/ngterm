"""Files dropped and pasted on a page opened with `--accept-files` (#1144): the page's script gets their paths in one
`ngterm:files` event (agterm's name is `agterm:files`), a drop with its point in the page, and no other page gets a
path. A page shown for another machine gets the paths of that machine's copies, which go there before the event.

The page writes each event into its title, which the tree shows. The clipboard and the drag come from
agterm_conformance/x11_transfer.py on the instance's own X display (Linux ui layer)."""

import base64
import json
import time
from pathlib import Path

import pytest
from agterm_conformance import kitty_clipboard
from agterm_conformance.match import assert_ok, assert_subset, find_session, sessions
from agterm_conformance.notification_server import NotificationServer
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import BOTH_ORIGINS, ssh_bound_request
from agterm_conformance.x11_transfer import PNG, TEXT, URI_LIST, ClipboardOwner, drop_files, uri_list

# Not a skip in a fixture: `--must-pass` excuses only a skip for a capability that the build lacks.
pytestmark = pytest.mark.requires(
    "private-clipboard", reason="the clipboard owner and the drag source are X11 clients on the private Xvfb"
)

OVER_SSH = 60.0
HEADLESS = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)
PAGE = """<!doctype html><title>waiting</title><body style="margin:0;height:100vh"><script type="module">
for (const name of ["ngterm:files", "agterm:files"]) {
  addEventListener(name, (event) => { document.title = JSON.stringify(event.detail); });
}
document.title = "ready";
</script>"""


def _title(ctl, sid, wanted, timeout=20.0):
    """The title of `sid`'s page once `wanted(title)` holds."""
    def reached(tree):
        (page,) = find_session(tree, sid)["htmlOverlays"]
        assert page["state"] == "loaded" and wanted(page.get("title") or ""), page
        return page["title"]

    return reached(ctl.wait_tree(reached, timeout=timeout))


def _event(ctl, sid, kind, timeout=20.0):
    title = _title(ctl, sid, lambda title: f'"kind":"{kind}"' in title, timeout)
    return json.loads(title)


def _open(ctl, tmp_path, html=PAGE, **args):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.select", sid))
    page = tmp_path / "accept.html"
    page.write_text(html, encoding="utf-8")
    assert_ok(ctl.request("session.overlay.open", sid, html=str(page), javascript=True, **args))
    _title(ctl, sid, lambda title: title not in ("", "waiting"))
    return sid


def _file(tmp_path, name="a b.txt"):
    path = tmp_path / name
    path.write_text("hello")
    return path


def _drop(ui, ctl, *paths, across=0.25, down=0.5):
    """Drops `paths` on the page; the size of the page and the point, from its top left."""
    left, top, width, height = ui.frame("htmlOverlay.page")
    drop_files(ctl.instance.ui.display, int(left + width * across), int(top + height * down), paths)
    return int(width * across), int(height * down)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page")
def test_an_accepting_page_hears_the_paths_of_dropped_and_pasted_files(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    sid = _open(ctl, tmp_path, acceptFiles=True)
    [page] = find_session(ctl.tree(), sid)["htmlOverlays"]
    assert page["acceptFiles"] is True
    dropped = _file(tmp_path)
    x, y = _drop(ui, ctl, dropped)
    event = _event(ctl, sid, "drop")
    assert_subset(event, {"paths": [str(dropped)]})
    assert abs(event["x"] - x) <= 2 and abs(event["y"] - y) <= 2, (event, x, y)
    pasted = _file(tmp_path, "c.txt")
    with ClipboardOwner(ctl.instance.ui.display, {URI_LIST: uri_list([pasted])}, tmp_path):
        ui.press("ctrl+v")
        assert _event(ctl, sid, "paste") == {"paths": [str(pasted)], "kind": "paste"}


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page")
def test_an_ordinary_page_hears_of_no_dropped_file(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    sid = _open(ctl, tmp_path)
    _drop(ui, ctl, _file(tmp_path))
    # a page that accepts files, opened after it, hears its own drop: the time in which the first page stayed silent
    folder = tmp_path / "second"
    folder.mkdir()
    accepting = _open(ctl, folder, acceptFiles=True)
    _drop(ui, ctl, _file(folder))
    _event(ctl, accepting, "drop")
    _title(ctl, sid, lambda title: title == "ready")


FIELD_PAGE = """<!doctype html><title>waiting</title><body style="margin:0;width:3000px;height:3000px">
<textarea id="field" style="position:fixed;left:0;top:0;width:200px;height:80px"></textarea><script type="module">
let count = 0, last = null;
const show = () => {
  const focused = document.activeElement === field;
  document.title = JSON.stringify({count, last, field: field.value, focused, scrolled: Math.round(scrollY)});
};
addEventListener("ngterm:files", (event) => { count += 1; last = event.detail; show(); });
addEventListener("scroll", show);
field.addEventListener("input", show);
field.addEventListener("focus", show);
show();
</script>"""


def _shown(ctl, sid, wanted, timeout=20.0):
    """What the page of `FIELD_PAGE` shows once `wanted` holds."""
    return json.loads(_title(ctl, sid, lambda title: title.startswith("{") and wanted(json.loads(title)), timeout))


def _click_field(ui, ctl, sid):
    """Clicks the field of `FIELD_PAGE` and waits for its focus: on a busy host WebKit gives a page a key before the
    click that came first, and these tests are about the paste, not about that order."""
    _, _, width, height = ui.frame("htmlOverlay.page")
    ui.mouse_click("htmlOverlay.page", offset=(60 / width, 40 / height))
    _shown(ctl, sid, lambda page: page["focused"])


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page")
def test_a_drop_of_files_and_a_folder_gives_one_event_at_its_point_in_a_zoomed_page(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    sid = _open(ctl, tmp_path, FIELD_PAGE, acceptFiles=True)
    dropped = [_file(tmp_path, name) for name in ("it's \"q\".txt", "$HOME `x`.txt", "line\nbreak.txt", "Привет é.txt")]
    folder = tmp_path / "my folder"
    folder.mkdir()
    dropped.append(folder)
    ui.scroll("htmlOverlay.page", 5)
    _shown(ctl, sid, lambda page: page["scrolled"] > 0)
    for _ in range(3):
        assert_ok(ctl.request("font.inc"))
    [page] = find_session(ctl.tree(), sid)["htmlOverlays"]
    zoom = page["zoom"]
    assert zoom > 1, page
    x, y = _drop(ui, ctl, *dropped)
    page = _shown(ctl, sid, lambda page: page["count"] > 0)
    assert page["count"] == 1
    assert_subset(page["last"], {"paths": [str(path) for path in dropped], "kind": "drop"})
    assert abs(page["last"]["x"] - x / zoom) <= 2 and abs(page["last"]["y"] - y / zoom) <= 2, (page, x, y, zoom)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page")
def test_pasted_text_goes_into_the_field_of_an_accepting_page_once(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    sid = _open(ctl, tmp_path, FIELD_PAGE, acceptFiles=True)
    _click_field(ui, ctl, sid)
    with ClipboardOwner(ctl.instance.ui.display, {TEXT[0]: b"plain text"}, tmp_path):
        ui.press("ctrl+v")
        _shown(ctl, sid, lambda page: page["field"])
    # the event of this drop shows that the page took the paste before it
    _drop(ui, ctl, _file(tmp_path))
    page = _shown(ctl, sid, lambda page: page["count"] > 0)
    assert (page["field"], page["count"]) == ("plain text", 1), page


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page")
def test_a_page_that_waited_long_still_hears_the_paths(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    sid = _open(ctl, tmp_path, FIELD_PAGE, acceptFiles=True)
    dropped = _file(tmp_path)
    # a wait of more than 10 s once lost the paths
    time.sleep(15)
    _drop(ui, ctl, dropped)
    page = _shown(ctl, sid, lambda page: page["count"] > 0)
    assert_subset(page["last"], {"paths": [str(dropped)], "kind": "drop"})


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page")
def test_a_page_that_stops_message_events_still_hears_the_paths(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    stops = '<script>addEventListener("message", (event) => event.stopImmediatePropagation(), true);</script>'
    sid = _open(ctl, tmp_path, stops + PAGE, acceptFiles=True)
    dropped = _file(tmp_path)
    _drop(ui, ctl, dropped)
    assert_subset(_event(ctl, sid, "drop"), {"paths": [str(dropped)]})


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page")
def test_text_copied_with_its_picture_goes_into_the_field_of_an_accepting_page(launch, ui_for, tmp_path):
    """A spreadsheet copies its cells as text with a picture of them: the text is what the paste gives."""
    ctl = launch()
    ui = ui_for(ctl)
    sid = _open(ctl, tmp_path, FIELD_PAGE, acceptFiles=True)
    _click_field(ui, ctl, sid)
    copied = {TEXT[0]: b"cells", PNG: base64.b64decode(kitty_clipboard.PNG)}
    with ClipboardOwner(ctl.instance.ui.display, copied, tmp_path):
        ui.press("ctrl+v")
        page = _shown(ctl, sid, lambda page: page["field"] or page["count"])
    assert (page["field"], page["count"]) == ("cells", 0), page


@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page")
def test_a_page_of_another_machine_hears_the_paths_of_its_copies(remote_origin, remote_viewer, ui_for, tmp_path):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    local = assert_ok(ssh_bound_request(remote_viewer, "live.attach", sid, host=remote_origin.host))["id"]
    try:
        remote_viewer.wait_mounted(local, "left", timeout=OVER_SSH)
        remote_viewer.wait_tree(
            lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected",
            timeout=OVER_SSH,
        )
        assert_ok(remote_viewer.request("session.select", local))
        page = origin.instance.root / "accept.html"
        page.write_text(PAGE, encoding="utf-8")
        opened = {"html": str(page), "javascript": True, "acceptFiles": True}
        assert_ok(origin.request("session.overlay.open", sid, **opened))
        _title(remote_viewer, local, lambda title: title == "ready", OVER_SSH)
        dropped = _file(tmp_path)
        _drop(ui_for(remote_viewer), remote_viewer, dropped)
        [copy] = _event(remote_viewer, local, "drop", OVER_SSH)["paths"]
        assert copy != str(dropped) and copy.endswith("/a b.txt"), copy
        with open(copy, encoding="utf-8") as copied:
            assert copied.read() == "hello"
    finally:
        remote_viewer.request("session.close", local)
        origin.request("session.close", sid)


def _attached(origin, viewer, host):
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=host))["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    return sid, local


@BOTH_ORIGINS
@pytest.mark.since("0.46.0")
@pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page")
def test_a_page_companion_of_another_machine_reports_an_unreadable_file_and_takes_the_next(
    remote_origin, remote_viewer, ui_for, tmp_path
):
    """The failure of a copy gives a notification, as the page holds the place of the row's panel, and no event. The
    bad file is gone by the drop, which no user can read, root included."""
    origin = Ctl(remote_origin.instance)
    sid, local = _attached(origin, remote_viewer, remote_origin.host)
    ui = ui_for(remote_viewer)
    try:
        page = origin.instance.root / "companion.html"
        page.write_text(FIELD_PAGE, encoding="utf-8")
        opened = {"html": str(page), "javascript": True, "acceptFiles": True}
        made = assert_ok(origin.request("session.companion.page", sid, **opened))["id"]

        def attached(tree):
            return next((node["id"] for node in sessions(tree) if node.get("remoteSessionID") == made), None)

        row = attached(remote_viewer.wait_tree(attached, timeout=OVER_SSH))
        assert_ok(remote_viewer.request("session.select", row))
        _shown(remote_viewer, row, lambda page: True, OVER_SSH)
        gone, good = tmp_path / "gone.txt", _file(tmp_path)
        with NotificationServer(remote_viewer.instance) as desktop:
            _drop(ui, remote_viewer, good, gone)
            desktop.wait_banner("Paste (gone.txt is not a regular file or folder)")
        _drop(ui, remote_viewer, good)
        page = _shown(remote_viewer, row, lambda page: page["count"] > 0, OVER_SSH)
        assert page["count"] == 1, page
        [copy] = page["last"]["paths"]
        assert copy.startswith(str(origin.instance.state_dir)) and Path(copy).read_text() == "hello", copy
    finally:
        remote_viewer.request("session.close", local)
        origin.request("session.close", sid)


test_an_accepting_page_hears_the_paths_of_dropped_and_pasted_files_below_the_level = ported_ahead(
    test_an_accepting_page_hears_the_paths_of_dropped_and_pasted_files
)
test_an_ordinary_page_hears_of_no_dropped_file_below_the_level = ported_ahead(
    test_an_ordinary_page_hears_of_no_dropped_file
)
test_a_page_of_another_machine_hears_the_paths_of_its_copies_below_the_level = ported_ahead(
    test_a_page_of_another_machine_hears_the_paths_of_its_copies
)
test_a_drop_of_files_and_a_folder_gives_one_event_at_its_point_in_a_zoomed_page_below_the_level = ported_ahead(
    test_a_drop_of_files_and_a_folder_gives_one_event_at_its_point_in_a_zoomed_page
)
test_pasted_text_goes_into_the_field_of_an_accepting_page_once_below_the_level = ported_ahead(
    test_pasted_text_goes_into_the_field_of_an_accepting_page_once
)
test_a_page_companion_of_another_machine_reports_an_unreadable_file_and_takes_the_next_below_the_level = ported_ahead(
    test_a_page_companion_of_another_machine_reports_an_unreadable_file_and_takes_the_next
)
test_a_page_that_waited_long_still_hears_the_paths_below_the_level = ported_ahead(
    test_a_page_that_waited_long_still_hears_the_paths
)
test_a_page_that_stops_message_events_still_hears_the_paths_below_the_level = ported_ahead(
    test_a_page_that_stops_message_events_still_hears_the_paths
)
test_text_copied_with_its_picture_goes_into_the_field_of_an_accepting_page_below_the_level = ported_ahead(
    test_text_copied_with_its_picture_goes_into_the_field_of_an_accepting_page
)
