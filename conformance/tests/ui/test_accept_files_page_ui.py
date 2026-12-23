"""Files dropped and pasted on a page opened with `--accept-files` (#1144): the page's script gets their paths in one
`ngterm:files` event (agterm's name is `agterm:files`), a drop with its point in the page, and no other page gets a
path. A page shown for another machine gets the paths of that machine's copies, which go there before the event.

The page writes each event into its title, which the tree shows. The clipboard and the drag come from
agterm_conformance/x11_transfer.py on the instance's own X display (Linux ui layer)."""

import json
import sys

import pytest
from agterm_conformance.match import assert_ok, assert_subset, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.x11_transfer import URI_LIST, ClipboardOwner, drop_files, uri_list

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


# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _x11_host():
    if sys.platform != "linux":
        pytest.skip("the clipboard owner and the drag source are X11 clients on the private Xvfb")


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


def _open(ctl, tmp_path, **args):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.select", sid))
    page = tmp_path / "accept.html"
    page.write_text(PAGE, encoding="utf-8")
    assert_ok(ctl.request("session.overlay.open", sid, html=str(page), javascript=True, **args))
    _title(ctl, sid, lambda title: title == "ready")
    return sid


def _file(tmp_path, name="a b.txt"):
    path = tmp_path / name
    path.write_text("hello")
    return path


def _drop(ui, ctl, path, across=0.25, down=0.5):
    """Drops `path` on the page; the size of the page and the point, from its top left."""
    left, top, width, height = ui.frame("htmlOverlay.page")
    drop_files(ctl.instance.ui.display, int(left + width * across), int(top + height * down), [path])
    return int(width * across), int(height * down)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page")
@pytest.mark.requires(
    "private-clipboard",
    reason="the test's clipboard owner would replace the clipboard the desktop shares with the user's session",
)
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


test_an_accepting_page_hears_the_paths_of_dropped_and_pasted_files_below_the_level = ported_ahead(
    test_an_accepting_page_hears_the_paths_of_dropped_and_pasted_files
)
test_an_ordinary_page_hears_of_no_dropped_file_below_the_level = ported_ahead(
    test_an_ordinary_page_hears_of_no_dropped_file
)
test_a_page_of_another_machine_hears_the_paths_of_its_copies_below_the_level = ported_ahead(
    test_a_page_of_another_machine_hears_the_paths_of_its_copies
)
