"""A row attached from another machine (`live attach`) ends, restarts, kills and pins its panes on that machine, not here
(upstream's `AttachedForward` and `ControlServer+AttachedForward`, #999): each request runs once through the origin's
own CLI over ssh, and the viewer shows what the origin did."""

import pytest
from agterm_conformance.match import assert_error, assert_ok, find_session, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-any-shell", reason="the origin's session must be Live in any login shell"),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0
BOTH_ORIGINS = pytest.mark.parametrize("remote_origin", ["instance", "headless"], indirect=True)


def _origin_session(origin, split=False):
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    if split:
        assert_ok(origin.request("session.split", sid, mode="on"))
        origin.wait_mounted(sid, "right")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    return sid


def _attach(viewer, remote_origin, sid, *panes, **args):
    attached = ssh_bound_request(viewer, viewer.vocabulary.command("live.attach"), sid, host=remote_origin.host, **args)
    local = assert_ok(attached)["id"]
    viewer.wait_mounted(local, *(panes or ("left",)), timeout=OVER_SSH)
    return local


def _pane_ids(ctl, sid):
    return {s["kind"]: s["paneID"] for s in find_session(ctl.tree(), sid)["surfaces"] if s["kind"] in ("left", "right")}


def _ids(tree):
    return {node["id"] for node in sessions(tree)}


def _close_if_open(ctl, *ids):
    tree = ctl.tree()
    for sid in ids:
        if sid in _ids(tree):
            assert_ok(ctl.request("session.close", sid))


def _by_origin(tree):
    return {node["remoteSessionID"]: node["id"] for node in sessions(tree) if node.get("remoteSessionID")}


@BOTH_ORIGINS
@pytest.mark.covers("session.terminate", "live.attach.group", "session.companion.new")
def test_terminate_on_an_attached_row_ends_the_origin_session_and_closes_only_what_the_origin_ended(
    remote_origin, remote_viewer
):
    """The origin ends the session; here every row whose origin session ended closes, and a row whose origin session
    the origin kept stays, at top level."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    companion = assert_ok(origin.request("session.companion.new", sid, noSelect=True))["id"]
    origin.wait_mounted(companion, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: companion in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    reply = assert_ok(ssh_bound_request(
        remote_viewer, remote_viewer.vocabulary.command("live.attach.group"), sid, host=remote_origin.host
    ))
    local = reply["id"]
    (member,) = [row["id"] for row in reply["remoteGroup"]["companions"]]
    remote_viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    try:
        closed = assert_ok(ssh_bound_request(remote_viewer, "session.terminate", local))
        origin.wait_tree(lambda tree: sid not in _ids(tree), timeout=OVER_SSH)
        kept = {row for row in (sid, companion) if row in _ids(origin.tree())}
        shown = _by_origin(remote_viewer.tree())
        assert set(shown) & {sid, companion} == kept, (shown, kept)
        assert sorted(closed["closed"]) == sorted(
            {sid: local, companion: member}[row] for row in {sid, companion} - kept
        ), closed
        if companion in kept:
            assert "parent" not in find_session(remote_viewer.tree(), member)
    finally:
        _close_if_open(remote_viewer, local, member)
        _close_if_open(origin, companion, sid)


def _wait_linked(origin, viewer, sid, local):
    """Until the row has the origin's presentation: a status set there shows on the row."""
    assert_ok(origin.request("session.status", sid, status="blocked"))
    viewer.wait_tree(lambda tree: find_session(tree, local).get("status") == "blocked", timeout=OVER_SSH)


@BOTH_ORIGINS
@pytest.mark.covers("session.restart", "field:result.restart")
def test_restart_on_an_attached_row_restarts_the_origin_pane_and_names_the_local_one(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    try:
        _wait_linked(origin, remote_viewer, sid, local)
        pane = _pane_ids(remote_viewer, local)["left"]
        reply = assert_ok(ssh_bound_request(remote_viewer, "session.restart", local, pane="left", command="cat"))
        assert reply["id"] == local and reply["restart"]["paneID"] == pane, reply
        assert reply["restart"]["newPid"] != reply["restart"]["oldPid"], reply
        origin.wait_tree(lambda tree: find_session(tree, sid).get("foreground") == ["cat"], timeout=OVER_SSH)
        assert local in _ids(remote_viewer.tree())
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("live.kill", "live.kill.pane")
def test_kill_on_an_attached_row_kills_the_origin_pane_and_a_stale_token_kills_nothing(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, split=True)
    local = _attach(remote_viewer, remote_origin, sid, "left", "right")
    try:
        panes = _pane_ids(remote_viewer, local)
        stale = ssh_bound_request(
            remote_viewer, remote_viewer.vocabulary.command("live.kill.pane"), local,
            pane="right", force=True, paneID=panes["left"],
        )
        assert_error(stale, f"pane {panes['left']} is no longer the right pane; nothing was killed")
        assert find_session(origin.tree(), sid).get("hasSplit") is True
        killed = ssh_bound_request(
            remote_viewer, remote_viewer.vocabulary.command("live.kill.pane"), local,
            pane="right", force=True, paneID=panes["right"],
        )
        assert assert_ok(killed)["id"] == local
        origin.wait_tree(lambda tree: "hasSplit" not in find_session(tree, sid), timeout=OVER_SSH)
        remote_viewer.wait_tree(lambda tree: "hasSplit" not in find_session(tree, local), timeout=OVER_SSH)
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@pytest.mark.parametrize("remote_origin", ["instance"], indirect=True)
@pytest.mark.covers("session.restore", "field:tree.session.restoreCommand")
def test_restore_set_on_an_attached_row_pins_the_origin_pane(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    line = "printf '%s\\n' pinned-on-origin"
    try:
        assert_ok(ssh_bound_request(remote_viewer, "session.restore", local, mode="set", command=line))
        origin.wait_tree(lambda tree: find_session(tree, sid).get("restoreCommand") == line, timeout=OVER_SSH)
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
@pytest.mark.covers("session.restore")
def test_restore_on_a_row_from_ngterm_headless_is_refused(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    try:
        reply = ssh_bound_request(remote_viewer, "session.restore", local, mode="set", command="true")
        assert_error(reply, "ngterm-headless keeps every pane running")
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)
