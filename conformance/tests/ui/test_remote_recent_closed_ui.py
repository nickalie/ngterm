"""A server window's Recent Closed and undo, as the user gives them (upstream's #999, v0.43.0): Terminate in the close
question says Reopen Closed Item brings the session back, and that chord brings it back on the server; File > Open
Recent lists the server's entries, a chosen one reopens there and Clear Menu empties the server's list; Reopen Last
Closed Item reopens the server's newest. `tests/protocol/test_remote_window_mirror.py` has the same history through
the control socket.

The server is a real `ngterm-headless` (`remote_origin`), which needs a Live origin in any login shell: only the Rust
build claims it, so the reference skips these cases."""

import sys

import pytest
from agterm_conformance.match import assert_ok, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ORIGIN_HOST, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]

# the window's first snapshot after its ssh probe and catalog stream
CONNECT = 60.0
SHOWN = "before-open"
UNDO_CLOSE = "cmd+z" if sys.platform == "darwin" else "ctrl+shift+z"


def _tree(viewer, window):
    return assert_ok(viewer.request("tree", window=window))


def _connected(viewer, window):
    nodes = assert_ok(viewer.request("window.list"))["windows"]
    return any(node["id"] == window and (node.get("remote") or {}).get("state") == "connected" for node in nodes)


def _operations(viewer, window):
    """The window's operations still on their way to its server."""
    nodes = assert_ok(viewer.request("window.list"))["windows"]
    remote = next(node.get("remote") or {} for node in nodes if node["id"] == window)
    return remote.get("operations", [])


@pytest.fixture(scope="module")
def mirror(remote_origin, remote_viewer):
    """The viewer's server window of the origin, connected, with one session the origin made before the open."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid = assert_ok(origin.request("session.new", name=SHOWN))["id"]
    window = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=ORIGIN_HOST))["id"]
    wait_until(lambda: _connected(viewer, window), timeout=CONNECT)
    wait_until(lambda: sid in session_ids(_tree(viewer, window)), timeout=CONNECT)
    return window, sid


def _row(ui, name):
    return wait_until(
        lambda: next((row for row in ui.all("session-row") if ui.text(row) == name), None), timeout=ui.timeout
    )


def _front(ui, viewer, window):
    """Brings the server window to the front with a click on one of its rows, so the menu and keys reach it."""
    wait_until(lambda: _connected(viewer, window), timeout=CONNECT)
    ui.mouse_click(_row(ui, SHOWN))


def _made(origin, viewer, window, name):
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    wait_until(lambda: sid in session_ids(_tree(viewer, window)), timeout=CONNECT)
    return sid


def _served(viewer, window):
    return assert_ok(ssh_bound_request(viewer, "recent.list", window=window))["recent"]


def _closed_on_server(origin, viewer, window, sid):
    """Closes `sid` on the server and waits for its entry in the list the window shows; the entry."""
    recent = assert_ok(origin.request("session.close", sid))["recentID"]
    wait_until(lambda: sid not in session_ids(_tree(viewer, window)), timeout=CONNECT)
    return wait_until(lambda: next((item for item in _served(viewer, window) if item["id"] == recent), None))


def _title(item):
    """The entry's title in Open Recent: its subtitle after a dash when it has one."""
    return f"{item['title']} - {item['subtitle']}" if item.get("subtitle") else item["title"]


def _reopened(origin, viewer, window, sid):
    wait_until(lambda: sid in session_ids(origin.tree()))
    wait_until(lambda: sid in session_ids(_tree(viewer, window)), timeout=CONNECT)


def _close_on_origin(origin, sid):
    if sid in session_ids(origin.tree()):
        assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("session.close", "session.undo", "ui:session-row")
def test_terminate_says_reopen_closed_item_brings_it_back_and_the_chord_does(remote_origin, remote_viewer, mirror,
                                                                              ui_for):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    window, _ = mirror
    ui = ui_for(viewer)
    sid = _made(origin, viewer, window, "terminated-ui")
    asked = False
    try:
        _front(ui, viewer, window)
        ui.mouse_click(_row(ui, "terminated-ui"), button="right")
        ui.click(ui.menu_item("Close Session"))
        asked = True
        # the alert's texts and buttons carry no ui id, so the question is read from the tree, its body once drawn
        dump = wait_until(lambda: "Detach hides it" in (text := ui.tree_dump()) and text, timeout=ui.timeout)
        assert f"Close “terminated-ui” on {ORIGIN_HOST}?" in dump, dump
        # upstream names the chord, "Reopen Closed Item (⌘Z)", which this build leaves out as it differs by platform
        assert f"Terminate ends it on {ORIGIN_HOST} for every Mac showing it; Reopen Closed Item" in dump, dump
        assert "brings it back for a few seconds." in dump, dump
        assert "with no undo" not in dump, dump

        # Tab moves from Detach, the default, to Terminate
        ui.press("tab", "return")
        asked = False
        wait_until(lambda: sid not in session_ids(origin.tree()))
        # the window keeps the undo id its server's reply names, for the close's 3 s grace: the chord follows at once
        wait_until(lambda: not _operations(viewer, window), timeout=CONNECT)
        ui.press(UNDO_CLOSE)
        _reopened(origin, viewer, window, sid)
    finally:
        if asked:
            # a question left open holds the window's menus from the cases after this one
            ui.press("escape")
        _close_on_origin(origin, sid)


@pytest.mark.covers("recent.open", "recent.clear", "recent.list", "ui:session-row")
def test_open_recent_lists_the_servers_entries_reopens_the_chosen_one_and_clear_menu_empties_it(
    remote_origin, remote_viewer, mirror, ui_for
):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    window, _ = mirror
    ui = ui_for(viewer)
    sid = _made(origin, viewer, window, "recent-ui")
    try:
        item = _closed_on_server(origin, viewer, window, sid)
        local = assert_ok(viewer.request("recent.list"))["recent"]
        assert all(entry["id"] != item["id"] for entry in local), local

        _front(ui, viewer, window)
        ui.menu("File", "Open Recent", _title(item))
        _reopened(origin, viewer, window, sid)

        _closed_on_server(origin, viewer, window, sid)
        _front(ui, viewer, window)
        ui.menu("File", "Open Recent", "Clear Menu")
        wait_until(lambda: _served(viewer, window) == [])
        assert sid not in session_ids(origin.tree())
    finally:
        _close_on_origin(origin, sid)


@pytest.mark.covers("recent.open", "recent.list", "ui:session-row")
def test_reopen_last_closed_item_reopens_the_servers_newest(remote_origin, remote_viewer, mirror, ui_for):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    window, _ = mirror
    ui = ui_for(viewer)
    older = _made(origin, viewer, window, "older-ui")
    newest = _made(origin, viewer, window, "newest-ui")
    try:
        _closed_on_server(origin, viewer, window, older)
        _closed_on_server(origin, viewer, window, newest)

        _front(ui, viewer, window)
        ui.menu("File", "Reopen Last Closed Item")
        _reopened(origin, viewer, window, newest)
        assert older not in session_ids(origin.tree())
    finally:
        for sid in (older, newest):
            _close_on_origin(origin, sid)
