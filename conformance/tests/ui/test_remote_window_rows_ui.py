"""The row menus of a remote window, as a user drives them (upstream's `AppActions+RemoteCatalog.swift`): New Companion,
Flag and a workspace's New Session run on the server and show in the window, and Close Session asks first. Detach takes
the row out of the window and leaves it on the server, File > Detached Sessions... brings it back, and Terminate ends it
there. Several rows dragged together nest and unnest on the server in their order. The server is the staged
`ngterm-headless` behind the harness's own sshd (`remote_origin`)."""

import sys

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.42.0"),
    pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]

# An action that goes to the server over ssh and comes back in the window's catalog, with room for a loaded host.
OVER_SSH = 60.0
QUESTION = "Terminate"
# Upstream's row drags (`ReorderUITests.dragRow`), as test_companion_move_ui.py gives them.
ROW_DRAG = {"press_for": 0.7, "duration": 0.4, "hold_for": 0.25, "steps": 12}


def _tree(viewer, window):
    return assert_ok(viewer.request("tree", window=window))


def _remote(viewer, window):
    (node,) = [node for node in assert_ok(viewer.request("window.list"))["windows"] if node["id"] == window]
    return node.get("remote") or {}


@pytest.fixture
def served(remote_origin, remote_viewer):
    """A workspace `served` with session `served-row` on the server, selected in the viewer's remote window."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    workspace = assert_ok(origin.request("workspace.new", name="served"))["id"]
    sid = assert_ok(origin.request("session.new", name="served-row", workspace=workspace))["id"]
    window = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=remote_origin.host))["id"]
    try:
        wait_until(lambda: _remote(viewer, window).get("state") == "connected", timeout=OVER_SSH)
        wait_until(lambda: sid in session_ids(_tree(viewer, window)), timeout=OVER_SSH)
        assert_ok(viewer.request("session.select", sid, window=window))
        yield origin, viewer, window, workspace, sid
    finally:
        assert_ok(viewer.request("window.close", window))
        assert_ok(origin.request("workspace.delete", workspace))


def _menu_on(ui, kind, name, item):
    row = wait_until(lambda: next((r for r in ui.all(kind) if ui.text(r) == name), None), timeout=OVER_SSH)
    ui.mouse_click(row, button="right")
    ui.choose(item)


def _shown_and_selected(viewer, window, sid):
    wait_until(
        lambda: sid in session_ids(tree := _tree(viewer, window)) and find_session(tree, sid)["active"],
        timeout=OVER_SSH,
    )


@pytest.mark.covers("ui:session-row", "ui:workspace-row", "behavior:sidebar.row-context-menu", "window.remote.open")
def test_the_row_menus_make_and_flag_rows_on_the_server_and_select_the_new_ones(served, ui_for):
    origin, viewer, window, workspace, sid = served
    ui = ui_for(viewer)
    _menu_on(ui, "session-row", "served-row", "Flag")
    origin.wait_tree(lambda tree: find_session(tree, sid).get("flagged") is True, timeout=OVER_SSH)
    wait_until(lambda: find_session(_tree(viewer, window), sid).get("flagged") is True, timeout=OVER_SSH)

    _menu_on(ui, "session-row", "served-row", "New Companion")
    tree = origin.wait_tree(
        lambda tree: [node for node in sessions(tree) if node.get("parent") == sid], timeout=OVER_SSH
    )
    (companion,) = [node["id"] for node in sessions(tree) if node.get("parent") == sid]
    _shown_and_selected(viewer, window, companion)
    assert find_session(_tree(viewer, window), companion).get("parent") == sid

    before = set(session_ids(origin.tree()))
    _menu_on(ui, "workspace-row", "served", "New Session")
    tree = origin.wait_tree(lambda tree: set(session_ids(tree)) - before, timeout=OVER_SSH)
    (created,) = set(session_ids(tree)) - before
    assert created in session_ids(tree, workspace)
    _shown_and_selected(viewer, window, created)


@pytest.mark.covers(
    "ui:session-row", "ui:pick-palette", "ui:palette-item-{item}", "session.detach", "session.reattach",
    "field:window.remote", "behavior:sidebar.row-context-menu",
)
def test_close_session_detaches_a_row_the_menu_brings_back_and_terminate_ends_it_on_the_server(served, ui_for):
    origin, viewer, window, _, sid = served
    ui = ui_for(viewer)

    def asked():
        _menu_on(ui, "session-row", "served-row", "Close Session")
        wait_until(lambda: QUESTION in ui.tree_dump(), timeout=ui.timeout)

    asked()
    ui.press("return")
    wait_until(lambda: sid not in session_ids(_tree(viewer, window)), timeout=OVER_SSH)
    assert _remote(viewer, window)["detachedSessions"] == [sid]
    assert sid in session_ids(origin.tree()), "Detach left the session on the server"

    ui.menu("File", "Detached Sessions…")
    ui.find("pick-palette")
    # the row is selected from the start, and Windows' accessibility press does nothing on a selected row
    ui.mouse_click(ui.ui_ids.expand("palette-item-{item}", item=sid))
    wait_until(lambda: sid in session_ids(_tree(viewer, window)), timeout=OVER_SSH)
    assert "detachedSessions" not in _remote(viewer, window)

    asked()
    # the ring starts on Detach, the default, and Terminate is next
    ui.press("tab", "return")
    origin.wait_tree(lambda tree: sid not in session_ids(tree), timeout=OVER_SSH)
    wait_until(lambda: sid not in session_ids(_tree(viewer, window)), timeout=OVER_SSH)
    assert "detachedSessions" not in _remote(viewer, window)


def _drag_two(viewer, window, ui, first, second, onto, first_id):
    """Selects the rows `first` and `second` find and drags the second onto the row `onto` finds."""
    ui.mouse_click(wait_until(first, timeout=OVER_SSH))
    wait_until(lambda: find_session(_tree(viewer, window), first_id).get("active") is True, timeout=OVER_SSH)
    with ui.holding("cmd" if sys.platform == "darwin" else "ctrl"):
        ui.mouse_click(wait_until(second, timeout=OVER_SSH))
    ui.drag(wait_until(second, timeout=OVER_SSH), wait_until(onto, timeout=OVER_SSH), **ROW_DRAG)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:session-row", "ui:workspace-row", "session.companion.move", "session.companion.promote",
                    "window.remote.open", "behavior:sidebar.drag-reorder")
def test_two_rows_dragged_together_nest_and_unnest_on_the_server_in_order(served, ui_for):
    """Upstream's `performRemoteInOrder`: the server moves the rows of one drop one after another."""
    origin, viewer, window, workspace, target = served
    ui = ui_for(viewer)

    def made(command, name, *target, **args):
        return assert_ok(origin.request(command, *target, name=name, noSelect=True, **args))["id"]

    resident = made("session.companion.new", "drag-resident", target)
    first = made("session.new", "drag-first", workspace=workspace)
    follower = made("session.companion.new", "drag-follower", first)
    second = made("session.new", "drag-second", workspace=workspace)

    def moved_to(order, parents):
        def there(tree):
            rows = sessions(tree, workspace)
            return [row["id"] for row in rows] == order and [row.get("parent") for row in rows] == parents

        origin.wait_tree(there, timeout=OVER_SSH)
        wait_until(lambda: there(_tree(viewer, window)), timeout=OVER_SSH)

    def row(name):
        return lambda: next((r for r in ui.all("session-row") if ui.text(r) == name), None)

    def companion(index):
        def shown():
            rows = [r for r in ui.all("session-row") if r.name == "companion"]
            return rows[index] if len(rows) == 4 else None

        return shown

    moved_to([target, resident, first, follower, second], [None, target, None, first, None])
    _drag_two(viewer, window, ui, row("drag-first"), row("drag-second"), row("served-row"), first)
    moved_to([target, first, follower, second, resident], [None, target, target, target, target])

    def workspace_row():
        return next((r for r in ui.all("workspace-row") if ui.text(r) == "served"), None)

    _drag_two(viewer, window, ui, companion(0), companion(2), workspace_row, first)
    moved_to([target, follower, resident, first, second], [None, target, target, None, None])
