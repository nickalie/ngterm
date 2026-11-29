"""Page rows in a remote window (#978), against a real `ngterm-headless` behind the harness's own sshd on loopback
(`remote_origin`): a page session the server holds shows in the window's row through a view the row claims from the
server, a page row made from the window is made on the server and keeps its outcome there, and closing that row's page
closes the row on the server. The server refuses a page row of its own loopback, which no viewer would reach.

The remote window is upstream's v0.42.0 feature; these cases need a Live origin in any login shell, which only the Rust
build claims (`live-any-shell`), so the reference skips them, as test_remote_window_mirror.py's. The page's view rides
the window's ssh to the server, which the harness's sshd gives only on a POSIX host.
"""

import pytest
from agterm_conformance.match import assert_error, assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ORIGIN_HOST
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.requires(
        "posix-command-line", reason="the page's view rides the window's ssh, which the harness gives on POSIX only"
    ),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]

# The window's first snapshot comes after an ssh `version` probe and an ssh catalog stream.
CONNECT = 60.0
# A page row's view: the claim's ssh, then the page channel's, then the page's load.
VIEW = 60.0
SERVER_LOOPBACK = "a page on ngterm-headless's loopback cannot be a page session: no Mac would reach it"


def _tree(viewer, window):
    return assert_ok(viewer.request("tree", window=window))


def _remote_state(viewer, window):
    for node in assert_ok(viewer.request("window.list"))["windows"]:
        if node["id"] == window:
            return (node.get("remote") or {}).get("state")
    return None


def _page_file(origin, name):
    """A static page titled `name` in a folder of its own under the origin's root."""
    folder = origin.instance.root / f"window-page-{name}"
    folder.mkdir()
    path = folder / f"{name}.html"
    path.write_text(f"<!doctype html><title>{name}</title><body><p>{name}</p></body>")
    return path


def _loaded(viewer, window, row, title):
    """Whether the window's row `row` shows its page `title` loaded."""
    tree = _tree(viewer, window)
    if row not in session_ids(tree):
        return False
    pages = find_session(tree, row).get("htmlOverlays") or []
    return any(page.get("state") == "loaded" and page.get("title") == title for page in pages)


@pytest.fixture(scope="module")
def window(remote_origin, remote_viewer):
    """The viewer's remote window of the origin, connected, and a terminal session of the origin's it shows."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    anchor = assert_ok(origin.request("session.new", name="anchor"))["id"]
    opened = assert_ok(viewer.request("window.remote.open", host=ORIGIN_HOST))["id"]
    wait_until(lambda: _remote_state(viewer, opened) == "connected", timeout=CONNECT)
    wait_until(lambda: anchor in session_ids(_tree(viewer, opened)), timeout=CONNECT)
    return opened, anchor


@pytest.mark.covers("session.page", "session.companion.page", "window.remote.open")
def test_the_servers_page_session_shows_in_the_windows_row(remote_origin, remote_viewer, window):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    row = assert_ok(origin.request("session.page", anchor, html=str(_page_file(origin, "server-board"))))["id"]
    try:
        wait_until(lambda: _loaded(viewer, opened, row, "server-board"), timeout=VIEW)
        node = find_session(_tree(viewer, opened), row)
        assert node.get("content") == "page", node
        assert "parent" not in node, node
        assert find_session(origin.tree(), row).get("content") == "page"
    finally:
        assert_ok(origin.request("session.close", row))
    wait_until(lambda: row not in session_ids(_tree(viewer, opened)), timeout=CONNECT)


@pytest.mark.covers("session.page", "session.companion.page")
def test_the_server_refuses_a_page_row_of_its_own_loopback(remote_origin, window):
    origin = Ctl(remote_origin.instance)
    _, anchor = window
    before = session_ids(origin.tree())
    assert_error(origin.request("session.page", anchor, url="http://127.0.0.1:9/"), SERVER_LOOPBACK)
    assert_error(origin.request("session.companion.page", anchor, url="http://localhost:9/"), SERVER_LOOPBACK)
    assert session_ids(origin.tree()) == before


@pytest.mark.covers("session.page", "session.overlay.result", "session.overlay.close", "field:result.pageOutcome")
def test_a_page_row_made_from_the_window_lives_on_the_server(remote_origin, remote_viewer, window):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    page = _page_file(origin, "window-board")
    made = assert_ok(viewer.request("session.page", anchor, html=str(page), window=opened))
    row, page_id = made["id"], made["pageID"]
    try:
        assert find_session(origin.tree(), row).get("content") == "page"
        wait_until(lambda: _loaded(viewer, opened, row, "window-board"), timeout=VIEW)
        # the server holds the page's outcome; the window shows only a view of it
        outcome = assert_ok(viewer.request("session.overlay.result", page=page_id))["pageOutcome"]
        assert outcome == {"pageID": page_id, "outcome": "pending"}, outcome
        assert_ok(viewer.request("session.overlay.close", row, window=opened))
        wait_until(lambda: row not in session_ids(origin.tree()), timeout=CONNECT)
        wait_until(lambda: row not in session_ids(_tree(viewer, opened)), timeout=CONNECT)
        row = None
    finally:
        if row is not None and row in session_ids(origin.tree()):
            assert_ok(origin.request("session.close", row))
