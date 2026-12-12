"""Recent Closed and Undo Close for a row attached from another machine, as the user gives them (upstream's #999,
`ControlServer+AttachedRecent`): File > Open Recent lists the closed row as "name - host" and reopens it in its old
place, Reopen Last Closed Item reopens a terminated row after its origin reopens it, Undo Close in the row's window
undoes an undoable terminate on the origin, and a refused menu reopen posts the "Command failed" banner.
`tests/protocol/test_attached_recent.py` has the same entries through the control socket."""

import re
import sys

import pytest
from agterm_conformance.match import assert_ok, sessions, session_ids, workspaces
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0
UNDO_CLOSE = "cmd+z" if sys.platform == "darwin" else "ctrl+shift+z"
HEADLESS = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)
BOTH_ORIGINS = pytest.mark.parametrize("remote_origin", ["instance", HEADLESS], indirect=True)
TERMINATE_LOSES_TO_ENDED = pytest.mark.upstream_bug(
    "attached-terminate-loses-to-ended",
    reason="the origin's `ended` frame comes before the ssh reply of `session close` (`runTerminate`, "
    "ControlServer+AttachedForward.swift); `remoteSessionEnded` (AppStore+RemoteLayout.swift) marks the row "
    "origin-ended, so `recordRemoteClosed` (AppStore+RecentClosed.swift) writes no remote Recent Closed entry, and "
    "`closeAttachedRows` leaves out a row whose pane exit closed it first; upstream's ControlServerAttachedForwardTests "
    "expect the entry and every row in `closed`",
)
UNDO_CHORD_NEEDS_LOCAL_CLOSE = pytest.mark.upstream_bug(
    "undo-close-chord-needs-a-local-pending-close",
    reason="`UndoCloseShortcut.handleKeyDown` (Views/UndoCloseShortcut.swift) acts only while the window's store has "
    "a pending local close, but an attached terminate closes the row here at once, so ⌘Z never reaches "
    "`undoOriginCloseIfNewer` (AppActions+AttachedRecent.swift); Reopen Closed Item and the palette's `hasPendingClose` "
    "(AppActions+Palette.swift) count `attachedUndos`",
)
# The app's log line for a banner it posts (ngterm-gpui `notifications::deliver`), with the identity a refused menu
# reopen gives its "Command failed" banner (ngterm-core `action_failed`).
REFUSED_BANNER = "notify: posting app banner identity=command-failure:Reopen Last Closed Item"
COLOR = re.compile(r"\x1b\[[0-9;]*m")


def _origin_session(origin, name):
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    return sid


def _place(viewer, local):
    """The workspace id and the index in it of row `local`."""
    for workspace in workspaces(viewer.tree()):
        ids = [session["id"] for session in workspace["sessions"]]
        if local in ids:
            return workspace["id"], ids.index(local)
    raise AssertionError(f"no row {local}")


def _attached_between(viewer, remote_origin, sid, name):
    """Attaches `sid` into a new workspace of the viewer between two local sessions; the row and its place."""
    workspace = assert_ok(viewer.request("workspace.new", name=f"{name}-place"))["id"]
    first = assert_ok(viewer.request("session.new", workspace=workspace, name=f"{name}-before"))["id"]
    viewer.wait_mounted(first, "left")
    attached = ssh_bound_request(viewer, viewer.vocabulary.command("live.attach"), sid, host=remote_origin.host)
    local = assert_ok(attached)["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    assert_ok(viewer.request("session.new", workspace=workspace, name=f"{name}-after"))
    place = _place(viewer, local)
    assert place[0] == workspace, place
    return local, place


def _shown(viewer, sid):
    return [node["id"] for node in sessions(viewer.tree()) if node.get("remoteSessionID") == sid]


def _reattached(viewer, sid, place):
    """Waits until the viewer shows origin session `sid` again, at `place`; its row."""
    (row,) = wait_until(lambda: _shown(viewer, sid) or None, timeout=OVER_SSH)
    viewer.wait_mounted(row, "left", timeout=OVER_SSH)
    assert _place(viewer, row) == place
    return row


def _remote_entry(viewer, sid, host):
    entries = [
        item for item in assert_ok(viewer.request("recent.list"))["recent"]
        if item["kind"] == "remote" and item["sessionIDs"] == [sid]
    ]
    assert len(entries) == 1, entries
    (entry,) = entries
    assert entry["host"] == host, entry
    return entry


def _front(ui, name):
    """Brings the viewer's window to the front with a click on its row `name`, so the menu and keys reach it."""
    target = wait_until(
        lambda: next((element for element in ui.all("session-row") if ui.text(element) == name), None),
        timeout=ui.timeout,
    )
    ui.mouse_click(target)


def _close_if_open(ctl, *ids):
    for sid in ids:
        if sid in session_ids(ctl.tree()):
            assert_ok(ctl.request("session.close", sid))


@BOTH_ORIGINS
@pytest.mark.covers("recent.list", "session.close", "ui:session-row")
def test_open_recent_lists_a_closed_attached_row_and_reopens_it_in_its_old_place(remote_origin, remote_viewer, ui_for):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    ui = ui_for(viewer)
    name = f"recent-{remote_origin.kind}"
    sid = _origin_session(origin, name)
    local, place = _attached_between(viewer, remote_origin, sid, name)
    shown = []
    try:
        assert_ok(viewer.request("session.close", local))
        entry = _remote_entry(viewer, sid, remote_origin.host)
        assert sid in session_ids(origin.tree())

        _front(ui, f"{name}-before")
        ui.menu("File", "Open Recent", f"{entry['title']} - {remote_origin.host}")

        shown = [_reattached(viewer, sid, place)]
        listed = assert_ok(viewer.request("recent.list"))["recent"]
        assert entry["id"] not in {item["id"] for item in listed}
    finally:
        _close_if_open(viewer, local, *shown)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("session.terminate", "ui:session-row")
@TERMINATE_LOSES_TO_ENDED
def test_reopen_last_closed_item_reopens_a_terminated_attached_row_on_its_origin_first(
    remote_origin, remote_viewer, ui_for
):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    ui = ui_for(viewer)
    name = f"terminated-{remote_origin.kind}"
    sid = _origin_session(origin, name)
    local, place = _attached_between(viewer, remote_origin, sid, name)
    shown = []
    try:
        reply = assert_ok(ssh_bound_request(viewer, "session.terminate", local))
        assert reply["closed"] == [local], reply
        origin.wait_tree(lambda tree: sid not in session_ids(tree), timeout=OVER_SSH)
        _remote_entry(viewer, sid, remote_origin.host)

        _front(ui, f"{name}-before")
        ui.menu("File", "Reopen Last Closed Item")

        origin.wait_tree(lambda tree: sid in session_ids(tree), timeout=OVER_SSH)
        shown = [_reattached(viewer, sid, place)]
    finally:
        _close_if_open(viewer, local, *shown)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("session.terminate", "ui:session-row")
@TERMINATE_LOSES_TO_ENDED
@UNDO_CHORD_NEEDS_LOCAL_CLOSE
def test_undo_close_undoes_an_undoable_terminate_of_an_attached_row_on_its_origin(remote_origin, remote_viewer, ui_for):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    ui = ui_for(viewer)
    name = f"undone-{remote_origin.kind}"
    sid = _origin_session(origin, name)
    local, place = _attached_between(viewer, remote_origin, sid, name)
    shown = []
    try:
        _front(ui, f"{name}-before")
        # the window keeps the origin's undo id from the terminate's reply, for the origin's grace: the chord follows
        reply = assert_ok(ssh_bound_request(viewer, "session.terminate", local, undoable=True))
        assert reply["closed"] == [local] and reply["undoable"] is True, reply
        assert sid not in session_ids(origin.tree())
        ui.press(UNDO_CLOSE)

        origin.wait_tree(lambda tree: sid in session_ids(tree), timeout=OVER_SSH)
        shown = [_reattached(viewer, sid, place)]
    finally:
        _close_if_open(viewer, local, *shown)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("session.terminate", "recent.clear", "ui:session-row")
def test_a_refused_menu_reopen_posts_command_failed(adapter, remote_origin, remote_viewer, ui_for):
    """The origin forgot the terminated session (its Recent Closed cleared), so the reopen has nothing to reopen
    there: the menu's reopen posts "Command failed", shows nothing here and keeps the entry. The reference skips:
    it posts the banner through `UNUserNotificationCenter` only, so no log line tells when the reopen is done."""
    if adapter.name != "rust":
        pytest.skip("upstream posts the banner without a log line; ngterm's app log is the only sign of the refusal")
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    ui = ui_for(viewer)
    name = f"refused-{remote_origin.kind}"
    sid = _origin_session(origin, name)
    local, _ = _attached_between(viewer, remote_origin, sid, name)
    try:
        assert_ok(ssh_bound_request(viewer, "session.terminate", local))
        origin.wait_tree(lambda tree: sid not in session_ids(tree), timeout=OVER_SSH)
        assert_ok(origin.request("recent.clear"))
        entry = _remote_entry(viewer, sid, remote_origin.host)
        logged = viewer.instance.log.stat().st_size

        _front(ui, f"{name}-before")
        ui.menu("File", "Open Recent", f"{entry['title']} - {remote_origin.host}")

        def posted():
            with viewer.instance.log.open("rb") as log:
                log.seek(logged)
                return REFUSED_BANNER in COLOR.sub("", log.read().decode(errors="replace"))

        wait_until(posted, timeout=OVER_SSH)
        assert not _shown(viewer, sid)
        assert _remote_entry(viewer, sid, remote_origin.host)["id"] == entry["id"]
    finally:
        _close_if_open(viewer, local)
        _close_if_open(origin, sid)
