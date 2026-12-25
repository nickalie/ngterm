"""The GUI's Convert to Companion and split actions on a row attached from another machine run on that machine, as a
user drives them (upstream's `AppActions.forwardAttached`, #999): the row moves under the parent the origin made, and a
refusal from the origin shows over the row. The sidebar's Rename names the session on that machine
(`AppActions.renameSession`, #1196). The origin is another instance of the build behind the harness's own sshd
(`remote_origin`); each test opens its own viewer and ends the origin sessions it made."""

import contextlib
import os
import re
import shlex
import signal

import pytest
from agterm_conformance.drivers.palette import first_row_reads
from agterm_conformance.match import active_session_id, assert_ok, find_session, session_ids, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's sessions must be Live"),
    pytest.mark.parametrize("remote_origin", ["instance"], indirect=True),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0


def _origin_session(origin, name):
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    _listed(origin, sid)
    return sid


def _listed(origin, sid):
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )


def _attached(launch, remote_origin, sid):
    viewer = launch(path_prefix=remote_origin.viewer_path)
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    assert_ok(viewer.request("session.select", local))
    return viewer, local


def _menu_on_row(ui, name, item):
    row = wait_until(lambda: next((r for r in ui.all("session-row") if ui.text(r) == name), None), timeout=ui.timeout)
    ui.mouse_click(row, button="right")
    ui.choose(item)


def _palette(ui, title):
    # the chord, not Navigate > Command Palette: right after a split mounts, atspi can miss the submenu's items
    ui.press("ctrl+shift+p")
    ui.set_text(ui.find("command-palette", role="text-field"), title)
    # Return runs the first row, so the filtered list must show the title first
    wait_until(lambda: first_row_reads(ui, title), timeout=ui.timeout)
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



# -- a rename of the attached row in the sidebar (#1196)

# `RenameError`
NOT_CONNECTED = "the origin of this session is not connected"
# The app's log line for a banner it posts (ngterm-gpui `notifications::deliver`), with the identity of a failed rename.
FAILED_BANNER = "notify: posting app banner identity=command-failure:Rename Session"
COLOR = re.compile(r"\x1b\[[0-9;]*m")


def _rename_row(ui, name, new):
    _menu_on_row(ui, name, "Rename")
    ui.find("edit-field", role="text-field")
    ui.press("cmd+a", "delete")
    if new:
        ui.type_text(new)
    ui.press("return")
    ui.absent("edit-field")


def _wait_presenter(viewer, local):
    """The origin takes a rename only from its presenter, and it grants the role after the viewer is connected."""

    def presents(tree):
        presentation = find_session(tree, local).get("presentation") or {}
        return (presentation.get("state"), presentation.get("mode")) == ("connected", "presenter")

    viewer.wait_tree(presents, timeout=OVER_SSH)


def _named(ctl, sid, name):
    ctl.wait_tree(lambda tree: find_session(tree, sid)["name"] == name, timeout=OVER_SSH)


@contextlib.contextmanager
def _stopped(instance):
    """The app runs no code inside the block, so it answers nothing on a connection that stays open."""
    os.kill(instance.process.pid, signal.SIGSTOP)
    try:
        yield
    finally:
        os.kill(instance.process.pid, signal.SIGCONT)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:session-row", "ui:edit-field", "session.rename", "field:tree.session.name")
def test_the_sidebars_rename_names_the_session_on_its_origin_and_a_blank_name_follows_the_origins_folder(
    launch, remote_origin, ui_for
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "ui-rename-attached")
    try:
        viewer, local = _attached(launch, remote_origin, sid)
        _wait_presenter(viewer, local)
        ui = ui_for(viewer)
        _rename_row(ui, "ui-rename-attached", "ui-renamed-here")
        _named(origin, sid, "ui-renamed-here")
        _named(viewer, local, "ui-renamed-here")

        _rename_row(ui, "ui-renamed-here", "")
        origin.wait_tree(lambda tree: find_session(tree, sid)["name"] != "ui-renamed-here", timeout=OVER_SSH)
        # a rerun finds the folder of the attempt before it
        folder = remote_origin.instance.home / "ui-renamed-folder"
        folder.mkdir(exist_ok=True)
        # the viewer leads the pane, and a live session drops what a pane that follows types
        # the shell reports its folder by OSC 7, as a shell integration does
        report = "printf '\\033]7;file://localhost%s\\033\\\\' \"$PWD\""
        # the whole path: on macOS login(1) makes `~` the home of the account, not of the instance
        assert_ok(viewer.request("session.type", local, text=f"cd {shlex.quote(str(folder))} && {report}\n"))
        _named(origin, sid, "ui-renamed-folder")
        _named(viewer, local, "ui-renamed-folder")
    finally:
        origin.request("session.close", sid)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:session-row", "ui:edit-field", "session.rename", "field:tree.session.hud")
def test_a_sidebar_rename_with_the_origin_not_connected_shows_the_reason_over_the_row_and_keeps_the_name(
    launch, remote_origin, ui_for
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "ui-rename-refused")
    try:
        viewer, local = _attached(launch, remote_origin, sid)
        _wait_presenter(viewer, local)
        with remote_origin.machine.unanswered():
            remote_origin.sever()
            viewer.wait_tree(
                lambda tree: find_session(tree, local)["presentation"]["state"] != "connected", timeout=OVER_SSH
            )
            _rename_row(ui_for(viewer), "ui-rename-refused", "lost")
            _panel(viewer, local, f"Rename Session: {NOT_CONNECTED}")
            assert find_session(viewer.tree(), local)["name"] == "ui-rename-refused"
        assert find_session(origin.tree(), sid)["name"] == "ui-rename-refused"
    finally:
        origin.request("session.close", sid)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:session-row", "ui:edit-field", "session.rename", "session.select")
def test_a_sidebar_rename_the_origin_does_not_answer_posts_command_failed_once_another_row_is_selected(
    adapter, launch, remote_origin, ui_for
):
    """The reference skips: it posts the banner through `UNUserNotificationCenter` only, without a log line."""
    if adapter.name != "rust":
        pytest.skip("upstream posts the banner without a log line; ngterm's app log is the only sign of the refusal")
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "ui-rename-unanswered")
    try:
        viewer, local = _attached(launch, remote_origin, sid)
        _wait_presenter(viewer, local)
        other = next(found for found in session_ids(viewer.tree()) if found != local)

        def posted():
            return FAILED_BANNER in COLOR.sub("", viewer.instance.log.read_text(errors="replace"))

        # The driver asks each app on the accessibility bus for its name, and a stopped origin holds that call.
        ui = ui_for(viewer)
        with _stopped(remote_origin.instance):
            _rename_row(ui, "ui-rename-unanswered", "unanswered")
            assert_ok(viewer.request("session.select", other))
            assert not posted(), "the rename still waits for the origin"
            wait_until(posted, timeout=OVER_SSH)
            node = find_session(viewer.tree(), local)
            assert node["name"] == "ui-rename-unanswered" and "hud" not in node
            assert active_session_id(viewer.tree()) == other
    finally:
        origin.request("session.close", sid)


test_the_sidebars_rename_names_the_session_on_its_origin_below_the_level = ported_ahead(
    test_the_sidebars_rename_names_the_session_on_its_origin_and_a_blank_name_follows_the_origins_folder
)
test_a_sidebar_rename_with_the_origin_not_connected_shows_the_reason_below_the_level = ported_ahead(
    test_a_sidebar_rename_with_the_origin_not_connected_shows_the_reason_over_the_row_and_keeps_the_name
)
test_a_sidebar_rename_the_origin_does_not_answer_posts_command_failed_below_the_level = ported_ahead(
    test_a_sidebar_rename_the_origin_does_not_answer_posts_command_failed_once_another_row_is_selected
)
