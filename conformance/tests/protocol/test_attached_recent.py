"""A row attached from another machine (`live attach`) leaves a `remote` Recent Closed entry when it closes here
(upstream's `ControlServer+AttachedRecent`, #999): `recent list` names its origin, and `recent open` shows the session
here again, attached anew while the origin still lists it, else after the origin reopens its own entry."""

import pytest
from agterm_conformance.match import assert_ok, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0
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


def _origin_session(origin):
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    _wait_listed(origin, sid)
    return sid


def _wait_listed(origin, sid):
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )


def _attach(viewer, remote_origin, sid):
    attached = ssh_bound_request(viewer, viewer.vocabulary.command("live.attach"), sid, host=remote_origin.host)
    local = assert_ok(attached)["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    return local


def _ids(tree):
    return {node["id"] for node in sessions(tree)}


def _shown(viewer, sid):
    return [node["id"] for node in sessions(viewer.tree()) if node.get("remoteSessionID") == sid]


def _remote_entry(viewer, sid, host):
    entries = [
        item for item in assert_ok(viewer.request("recent.list"))["recent"]
        if item["kind"] == "remote" and item["sessionIDs"] == [sid]
    ]
    assert len(entries) == 1, entries
    (entry,) = entries
    assert entry["host"] == host and entry["subtitle"] == host, entry
    return entry


def _close_if_open(ctl, *ids):
    for sid in ids:
        if sid in _ids(ctl.tree()):
            assert_ok(ctl.request("session.close", sid))


@BOTH_ORIGINS
@pytest.mark.covers("recent.open", "recent.list", "session.terminate", "field:result.recentOpen")
@TERMINATE_LOSES_TO_ENDED
def test_a_terminated_attached_row_reopens_on_its_origin_and_attaches_again(remote_origin, remote_viewer):
    """The terminate ends the session on the origin; reopening its entry here has the origin reopen it, then attaches
    it in its old place, and the entry leaves."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    shown = []
    try:
        closed = assert_ok(ssh_bound_request(remote_viewer, "session.terminate", local))
        assert closed["closed"] == [local], closed
        origin.wait_tree(lambda tree: sid not in _ids(tree), timeout=OVER_SSH)
        entry = _remote_entry(remote_viewer, sid, remote_origin.host)

        reply = assert_ok(ssh_bound_request(remote_viewer, "recent.open", entry["id"]))

        assert reply["recentOpen"]["item"]["kind"] == "remote", reply
        assert reply["recentOpen"]["complete"] is True, reply
        origin.wait_tree(lambda tree: sid in _ids(tree), timeout=OVER_SSH)
        shown = _shown(remote_viewer, sid)
        assert shown == [reply["id"]], shown
        remote_viewer.wait_mounted(reply["id"], "left", timeout=OVER_SSH)
        listed = assert_ok(remote_viewer.request("recent.list"))["recent"]
        assert entry["id"] not in {item["id"] for item in listed}
    finally:
        _close_if_open(remote_viewer, local, *shown)
        _close_if_open(origin, sid)


@pytest.mark.parametrize("remote_origin", ["instance"], indirect=True)
@pytest.mark.covers("recent.open", "recent.list")
def test_a_closed_attached_row_whose_session_the_origin_still_lists_attaches_again(remote_origin, remote_viewer):
    """A plain close here ends nothing on the origin, so reopening its entry attaches the same session again."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    shown = []
    try:
        assert_ok(remote_viewer.request("session.close", local))
        entry = _remote_entry(remote_viewer, sid, remote_origin.host)
        assert sid in _ids(origin.tree())

        reply = assert_ok(ssh_bound_request(remote_viewer, "recent.open", entry["id"]))

        shown = _shown(remote_viewer, sid)
        assert shown == [reply["id"]], shown
        remote_viewer.wait_mounted(reply["id"], "left", timeout=OVER_SSH)
        listed = assert_ok(remote_viewer.request("recent.list"))["recent"]
        assert entry["id"] not in {item["id"] for item in listed}
    finally:
        _close_if_open(remote_viewer, local, *shown)
        _close_if_open(origin, sid)
