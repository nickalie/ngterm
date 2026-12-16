"""New Companion in the menu of a row attached from another machine, as a user drives it (upstream's
`AppActions.createRemoteCompanion`): the origin makes the companion and it attaches under the row here, and a failure
shows in a panel over the row. The origin is another instance of the build behind the harness's own sshd
(`remote_origin`)."""

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import BOTH_ORIGINS, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's sessions must be Live"),
    BOTH_ORIGINS,
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0


def _attached(launch, remote_origin, name):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    viewer = launch(path_prefix=remote_origin.viewer_path)
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    assert_ok(viewer.request("session.select", local))
    return origin, sid, viewer, local


def _menu_on_row(ui, name, item):
    row = wait_until(lambda: next((r for r in ui.all("session-row") if ui.text(r) == name), None), timeout=ui.timeout)
    ui.mouse_click(row, button="right")
    ui.choose(item)


def _members(tree, parent):
    return [node for node in sessions(tree) if node.get("parent") == parent]


@pytest.mark.covers("ui:session-row", "behavior:companion.remote-create", "behavior:sidebar.row-context-menu")
def test_the_row_menus_new_companion_is_made_on_the_origin_and_attaches_selected_under_the_row(
    launch, remote_origin, ui_for
):
    origin, sid, viewer, local = _attached(launch, remote_origin, "ui-remote-companion")
    try:
        _menu_on_row(ui_for(viewer), "ui-remote-companion", "New Companion")
        (made,) = _members(origin.wait_tree(lambda tree: _members(tree, sid), timeout=OVER_SSH), sid)
        (row,) = _members(viewer.wait_tree(lambda tree: _members(tree, local), timeout=OVER_SSH), local)
        assert row["remoteSessionID"] == made["id"], row
        viewer.wait_mounted(row["id"], "left", timeout=OVER_SSH)
        tree = viewer.wait_tree(lambda tree: "hud" not in find_session(tree, local), timeout=OVER_SSH)
        assert find_session(tree, row["id"])["active"] is True
    finally:
        assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("ui:session-row", "behavior:companion.remote-create", "field:tree.session.hud")
def test_a_new_companion_the_origin_cannot_make_shows_the_reason_over_the_row(launch, remote_origin, ui_for):
    origin, sid, viewer, local = _attached(launch, remote_origin, "ui-remote-refused")
    try:
        before = session_ids(viewer.tree())
        with remote_origin.machine.unanswered():
            _menu_on_row(ui_for(viewer), "ui-remote-refused", "New Companion")

            def failed(tree):
                hud = find_session(tree, local).get("hud") or {}
                message = hud.get("message", "")
                return message.startswith("New Companion: ") and "creating a companion" not in message

            viewer.wait_tree(failed, timeout=OVER_SSH)
        assert session_ids(viewer.tree()) == before
        assert _members(origin.tree(), sid) == []
    finally:
        assert_ok(origin.request("session.close", sid))
