"""File ▸ New Remote Session… driven as a user does (upstream's `newRemoteSession()`, #1034): with one machine in
`remotes.conf` it asks nothing; with several the picker "New session on which host?" asks first; a desktop origin with
several open windows is asked about with "New session in which window of HOST?". The new session attaches selected
into the workspace that was current when the action started, even when the user switches workspace meanwhile; the
origin creates it in a workspace of that name and keeps its own selection. Progress and failures show in a panel headed
"New Remote Session". The origin is the staged `ngterm-headless` or a desktop instance behind the harness's own sshd
(`remote_origin`)."""

import pytest
from agterm_conformance.match import assert_ok, find_session, sessions, workspaces
from agterm_conformance.plugin import Ctl
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires(
        "posix-command-line",
        reason="the remote origin's sshd is POSIX only, and a Windows viewer runs a remote pane through viewer-run",
    ),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's sessions must be Live"),
    pytest.mark.since("0.43.0"),
]

ITEM = "New Remote Session…"
HEADING = "New Remote Session: "
UNREACHABLE = "ngterm-ui-unreachable.invalid"
# the origin's probe, its `session new` and the listing until the session is attachable, with room for a loaded host
ATTACHED = 60.0
HEADLESS_ORIGIN = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)
HEADLESS = pytest.mark.parametrize("remote_origin", [HEADLESS_ORIGIN], indirect=True)
DESKTOP = pytest.mark.parametrize("remote_origin", ["instance"], indirect=True)


def _viewer(launch, remote_origin, *hosts):
    """A viewer with `hosts` in `remotes.conf` from its start: after an edit that adds the first host, the menu item is
    off until the app has checked which hosts are this machine, up to 5 s with a slow name lookup."""
    viewer = launch(path_prefix=remote_origin.viewer_path)
    remotes = viewer.instance.state_dir / "config" / "remotes.conf"

    def write():
        remotes.parent.mkdir(exist_ok=True)
        remotes.write_text("".join(f"{host}\n" for host in hosts))

    return launch.relaunch(viewer, between=write)


def _item(ui, item):
    return ui.ui_ids.expand("palette-item-{item}", item=item)


def _current_workspace(ctl):
    return next(ws for ws in workspaces(ctl.tree()) if ws["active"])


def _own_workspace(ctl, name):
    """A new current workspace whose name the origin does not have, so that the origin must get it from the viewer."""
    workspace = assert_ok(ctl.request("workspace.new", name=name))["id"]
    assert_ok(ctl.request("workspace.select", workspace))
    return next(ws for ws in workspaces(ctl.tree()) if ws["id"] == workspace)


def _select_window(ctl, window):
    """Makes `window` frontmost, so that a request without a window does not go to the window under test."""
    assert_ok(ctl.request("window.select", window))

    def active(response):
        return any(w["id"] == window and w.get("active") is True for w in assert_ok(response)["windows"])

    active.__qualname__ = f"window {window} active"
    ctl.wait_response("window.list", None, active)


def _remote_rows(ctl):
    return [s for s in sessions(ctl.tree()) if s.get("remoteHost") is not None]


def _attached(viewer, count, panels):
    """The viewer's remote rows once there are `count`; every panel message seen meanwhile goes into `panels`."""

    def enough():
        for session in sessions(viewer.tree()):
            if (message := (session.get("hud") or {}).get("message")) and message not in panels:
                panels.append(message)
        rows = _remote_rows(viewer)
        return rows if len(rows) >= count else None

    return wait_until(enough, timeout=ATTACHED)


def _workspace_of(tree, session_id):
    return next(ws for ws in workspaces(tree) if any(s["id"] == session_id for s in ws.get("sessions", [])))


def _assert_landed(viewer, origin, row, workspace):
    """`row` is selected in viewer workspace `workspace`; the origin made it in a workspace of that name, unselected."""
    tree = viewer.tree()
    assert find_session(tree, row["id"])["active"] is True
    assert _workspace_of(tree, row["id"])["id"] == workspace["id"]
    sid = row["remoteSessionID"]
    origin.wait_tree(lambda tree: any(s["id"] == sid for s in sessions(tree)))
    origin_tree = origin.tree()
    assert _workspace_of(origin_tree, sid)["name"] == workspace["name"]
    assert find_session(origin_tree, sid)["active"] is False


@HEADLESS
@pytest.mark.covers("field:tree.session.hud")
def test_one_machine_asks_nothing_and_the_session_attaches_selected(launch, remote_origin, ui_for):
    origin = Ctl(remote_origin.instance)
    viewer = _viewer(launch, remote_origin, remote_origin.host)
    ui = ui_for(viewer)
    workspace = _own_workspace(viewer, "ui-remote-current")
    panels = []

    ui.menu("File", ITEM)

    (row,) = _attached(viewer, 1, panels)
    assert not ui.all("pick-palette"), ui.tree_dump()
    assert panels and all(message.startswith(HEADING) for message in panels), panels
    _assert_landed(viewer, origin, row, workspace)


@HEADLESS
@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}")
def test_several_machines_ask_which_host_and_keep_the_workspace_current_at_the_start(launch, remote_origin, ui_for):
    origin = Ctl(remote_origin.instance)
    viewer = _viewer(launch, remote_origin, remote_origin.host, UNREACHABLE)
    ui = ui_for(viewer)
    first = _current_workspace(viewer)
    workspace = _own_workspace(viewer, "ui-remote-start")

    ui.menu("File", ITEM)
    ui.find("pick-palette")
    ui.find(_item(ui, UNREACHABLE))
    host = ui.find(_item(ui, remote_origin.host))
    assert ui.text(host) == remote_origin.host
    assert_ok(viewer.request("workspace.select", first["id"]))
    ui.click(host)
    ui.absent("pick-palette")

    (row,) = _attached(viewer, 1, [])
    _assert_landed(viewer, origin, row, workspace)


@HEADLESS
@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}", "field:tree.session.hud")
def test_a_failure_shows_in_the_new_remote_session_panel(launch, remote_origin, ui_for):
    viewer = _viewer(launch, remote_origin, remote_origin.host, UNREACHABLE)
    ui = ui_for(viewer)
    before = len(sessions(viewer.tree()))

    ui.menu("File", ITEM)
    ui.click(ui.find(_item(ui, UNREACHABLE)))
    ui.absent("pick-palette")

    failure = f"{HEADING}{UNREACHABLE} did not answer; nothing was created"
    wait_until(
        lambda: failure in [(s.get("hud") or {}).get("message") for s in sessions(viewer.tree())], timeout=ATTACHED
    )
    assert len(sessions(viewer.tree())) == before


@DESKTOP
@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}")
def test_a_desktop_with_several_windows_asks_which_window(launch, remote_origin, ui_for):
    origin = Ctl(remote_origin.instance)
    first = assert_ok(origin.request("window.list"))["windows"][0]["id"]
    second = assert_ok(origin.request("window.new", name="origin-second"))["id"]
    try:
        _select_window(origin, first)
        viewer = _viewer(launch, remote_origin, remote_origin.host)
        ui = ui_for(viewer)
        workspace = _own_workspace(viewer, "ui-remote-desktop")

        ui.menu("File", ITEM)
        ui.find("pick-palette")
        names = {
            w["id"]: w["name"] for w in assert_ok(origin.request("window.list"))["windows"] if w["open"]
        }
        assert len(names) == 2, names
        for window, name in names.items():
            assert ui.text(ui.find(_item(ui, window))) == name
        # upstream's row takes a tap, not an accessibility press
        ui.mouse_click(ui.find(_item(ui, second)))
        ui.absent("pick-palette")

        (row,) = _attached(viewer, 1, [])
        sid = row["remoteSessionID"]
        tree = viewer.tree()
        assert find_session(tree, row["id"])["active"] is True
        assert _workspace_of(tree, row["id"])["id"] == workspace["id"]
        second_tree = assert_ok(origin.request("tree", window=second))
        assert _workspace_of(second_tree, sid)["name"] == workspace["name"]
        assert find_session(second_tree, sid)["active"] is False
        assert all(s["id"] != sid for s in sessions(assert_ok(origin.request("tree", window=first))))
    finally:
        assert_ok(origin.request("window.close", second))
