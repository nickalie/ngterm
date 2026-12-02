"""The GUI's Convert to Companion and split actions on a row attached from another machine run on that machine, as a
user drives them (upstream's `AppActions.forwardAttached`, #999): the row moves under the parent the origin made, and a
refusal from the origin shows over the row. The origin is another instance of the build behind the harness's own sshd
(`remote_origin`); each test opens its own viewer and ends the origin sessions it made."""

import pytest
from agterm_conformance.match import assert_ok, find_session, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-any-shell", reason="the origin's sessions must be Live in any login shell"),
    pytest.mark.parametrize("remote_origin", ["instance"], indirect=True),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0


def _origin_session(origin, name, split=False):
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    if split:
        assert_ok(origin.request("session.split", sid, mode="on"))
        origin.wait_mounted(sid, "right")
    _listed(origin, sid)
    return sid


def _listed(origin, sid):
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )


def _attached(launch, remote_origin, sid, *panes):
    viewer = launch(path_prefix=remote_origin.viewer_path)
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_mounted(local, *(panes or ("left",)), timeout=OVER_SSH)
    assert_ok(viewer.request("session.select", local))
    return viewer, local


def _menu_on_row(ui, name, item):
    row = wait_until(lambda: next((r for r in ui.all("session-row") if ui.text(r) == name), None), timeout=ui.timeout)
    ui.mouse_click(row, button="right")
    ui.click(ui.menu_item(item))


def _palette(ui, title):
    # the chord, not Navigate > Command Palette: right after a split mounts, atspi can miss the submenu's items
    ui.press("ctrl+shift+p")
    ui.find("command-palette", role="text-field")
    ui.type_text(title)
    ui.press("return")
    ui.absent("command-palette")


def _panel(viewer, local, wanted):
    """Until the panel over `local` says `wanted`."""
    viewer.wait_tree(
        lambda tree: (find_session(tree, local).get("hud") or {}).get("message") == wanted, timeout=OVER_SSH
    )


def _by_origin(tree):
    return {node["remoteSessionID"]: node["id"] for node in sessions(tree) if node.get("remoteSessionID")}


@pytest.mark.covers("ui:session-row", "session.companion.convert", "behavior:sidebar.row-context-menu")
def test_the_row_menus_convert_runs_on_the_origin_and_nests_the_row_under_the_origins_parent(
    launch, remote_origin, ui_for
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "ui-convert-attached")
    parent = None
    try:
        viewer, local = _attached(launch, remote_origin, sid)
        _menu_on_row(ui_for(viewer), "ui-convert-attached", "Convert to Companion")
        origin.wait_tree(lambda tree: find_session(tree, sid).get("parent"), timeout=OVER_SSH)
        parent = find_session(origin.tree(), sid)["parent"]
        tree = viewer.wait_tree(lambda tree: find_session(tree, local).get("parent"), timeout=OVER_SSH)
        assert _by_origin(tree).get(parent) == find_session(tree, local)["parent"], tree
    finally:
        origin.request("session.close", sid)
        if parent is not None:
            origin.request("session.close", parent)


@pytest.mark.covers("ui:session-row", "session.companion.convert", "behavior:sidebar.row-context-menu")
def test_a_convert_the_origin_refuses_shows_its_reason_over_the_row(launch, remote_origin, ui_for):
    """The origin session is a companion already, so the origin refuses, and the row stays where it is."""
    origin = Ctl(remote_origin.instance)
    parent = _origin_session(origin, "ui-refuse-parent")
    try:
        member = assert_ok(origin.request("session.companion.new", parent, name="ui-refuse-member", noSelect=True))["id"]
        origin.wait_mounted(member, "left")
        _listed(origin, member)
        viewer, local = _attached(launch, remote_origin, member)
        _menu_on_row(ui_for(viewer), "ui-refuse-member", "Convert to Companion")
        _panel(viewer, local, "Convert to Companion: already a companion")
        assert "parent" not in find_session(viewer.tree(), local)
    finally:
        origin.request("session.close", parent)


@pytest.mark.covers("session.split", "session.split.close", "field:tree.session.hasSplit")
def test_the_view_menus_split_and_the_palettes_close_split_run_on_the_origin(launch, remote_origin, ui_for):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "ui-split-attached")
    try:
        viewer, local = _attached(launch, remote_origin, sid)
        ui = ui_for(viewer)
        ui.menu("View", "Toggle Horizontal Split")
        origin.wait_tree(lambda tree: find_session(tree, sid).get("splitAxis") == "horizontal", timeout=OVER_SSH)
        viewer.wait_mounted(local, "right", timeout=OVER_SSH)
        assert find_session(viewer.tree(), local).get("splitAxis") == "horizontal"
        _palette(ui, "Close Split")
        origin.wait_tree(lambda tree: not find_session(tree, sid).get("hasSplit"), timeout=OVER_SSH)
        viewer.wait_tree(lambda tree: not find_session(tree, local).get("hasSplit"), timeout=OVER_SSH)
    finally:
        origin.request("session.close", sid)


@pytest.mark.covers("session.split.close")
def test_close_split_on_a_row_whose_origin_session_is_gone_shows_the_origins_error(launch, remote_origin, ui_for):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "ui-split-gone", split=True)
    viewer, local = _attached(launch, remote_origin, sid, "left", "right")
    assert_ok(origin.request("session.close", sid))
    _palette(ui_for(viewer), "Close Split")
    _panel(viewer, local, f"Close Split: no such session: {sid}")
    assert find_session(viewer.tree(), local).get("hasSplit") is True, "the origin closed nothing"
