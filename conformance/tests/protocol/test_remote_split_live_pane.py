"""A split made on the viewer or on the origin of an attached row is one live pane on both machines: text typed on one
machine shows on the other. A split that a Live origin restores after a relaunch shows on the next attach, with its old
output. These cases are an end-to-end check that a split works on both machines. They catch the race of the two
attaches of a new split only when a cycle loses it: the core tests in `commands/tests/origin_split_attach.rs` guard
that race deterministically. The module needs `live-any-shell`, so it does not run on the reference."""

import uuid

import pytest
from agterm_conformance.match import assert_ok, find_session, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-any-shell", reason="the origin's session must be Live in any login shell"),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0
CYCLES = 3


def _listed(origin, sid):
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )


def _attach(viewer, remote_origin, sid, *panes):
    _listed(Ctl(remote_origin.instance), sid)
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_mounted(local, *(panes or ("left",)), timeout=OVER_SSH)
    return local


def _ids(tree):
    return {node["id"] for node in sessions(tree)}


def _close_if_open(ctl, *ids):
    for sid in ids:
        if sid in _ids(ctl.tree()):
            assert_ok(ctl.request("session.close", sid))


def _type(ctl, sid, pane, marker):
    # typed in two halves, so only the output matches
    half = len(marker) // 2
    assert_ok(ctl.request("session.type", sid, text=f"printf '%s%s\\n' {marker[:half]} {marker[half:]}\r", pane=pane))


def _marker(tag):
    return f"{tag}{uuid.uuid4().hex[:10]}"


def _lead(tree, sid, pane):
    surfaces = find_session(tree, sid)["surfaces"]
    return next((surface.get("lead") for surface in surfaces if surface["kind"] == pane), None)


def _lead_here(ctl, sid, pane):
    """Until `pane`'s attach on `ctl`'s machine reports a role, then takes the pane's lead there, as a person does to
    drive a pane in use on the other machine."""
    ctl.wait_tree(lambda tree: _lead(tree, sid, pane) in ("leader", "follower"), timeout=OVER_SSH)
    if _lead(ctl.tree(), sid, pane) != "leader":
        assert_ok(ctl.request("session.lead", sid, pane=pane))
        ctl.wait_tree(lambda tree: _lead(tree, sid, pane) == "leader", timeout=OVER_SSH)


def _lead_moves_to(ctl, sid, other, other_sid):
    """`ctl`'s machine leads the right pane, and the other machine knows it."""
    _lead_here(ctl, sid, "right")
    # the report of the new leader comes to the other machine later: until then its tree still says `leader`
    other.wait_tree(lambda tree: _lead(tree, other_sid, "right") == "follower", timeout=OVER_SSH)


def _one_live_pane(viewer, local, origin, sid):
    """Text typed in the right pane on each machine shows in the right pane of the other."""
    _lead_moves_to(viewer, local, origin, sid)
    here = _marker("QAVIEWER")
    _type(viewer, local, "right", here)
    origin.wait_text(sid, here, pane="right", timeout=OVER_SSH)
    _lead_moves_to(origin, sid, viewer, local)
    there = _marker("QAORIGIN")
    _type(origin, sid, "right", there)
    origin.wait_text(sid, there, pane="right", timeout=OVER_SSH)
    _lead_moves_to(viewer, local, origin, sid)
    viewer.wait_text(local, there, pane="right", timeout=OVER_SSH)


def _split_gone(viewer, local, origin, sid):
    origin.wait_tree(lambda tree: not find_session(tree, sid).get("hasSplit"), timeout=OVER_SSH)
    viewer.wait_tree(lambda tree: not find_session(tree, local).get("hasSplit"), timeout=OVER_SSH)


@pytest.mark.parametrize("remote_origin", ["instance", "headless"], indirect=True)
@pytest.mark.covers("live.attach", "session.split", "session.split.close", "session.type", "session.lead")
def test_a_split_made_on_the_viewer_is_one_live_pane_on_both_machines(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name="split-live-viewer"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        local = _attach(remote_viewer, remote_origin, sid)
        for cycle in range(CYCLES):
            assert_ok(remote_viewer.request("session.split", local, mode="on"))
            origin.wait_mounted(sid, "right", timeout=OVER_SSH)
            remote_viewer.wait_mounted(local, "right", timeout=OVER_SSH)
            _one_live_pane(remote_viewer, local, origin, sid)
            closer, target = (remote_viewer, local) if cycle % 2 == 0 else (origin, sid)
            assert_ok(closer.request("session.split.close", target))
            _split_gone(remote_viewer, local, origin, sid)
    finally:
        if local is not None:
            _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@pytest.mark.parametrize("remote_origin", ["instance", "headless"], indirect=True)
@pytest.mark.covers("live.attach", "session.split", "session.split.close", "session.type", "session.lead")
def test_a_split_made_on_the_origin_is_one_live_pane_on_both_machines(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name="split-live-origin"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        local = _attach(remote_viewer, remote_origin, sid)
        for cycle in range(CYCLES):
            assert_ok(origin.request("session.split", sid, mode="on"))
            origin.wait_mounted(sid, "right", timeout=OVER_SSH)
            remote_viewer.wait_mounted(local, "right", timeout=OVER_SSH)
            _one_live_pane(remote_viewer, local, origin, sid)
            closer, target = (origin, sid) if cycle % 2 == 0 else (remote_viewer, local)
            assert_ok(closer.request("session.split.close", target))
            _split_gone(remote_viewer, local, origin, sid)
    finally:
        if local is not None:
            _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


def _wait_running(ctl, sid, *panes):
    vocabulary = ctl.vocabulary

    def running(response):
        rows = assert_ok(response)[vocabulary.result_key]["entries"]
        observed = {row["pane"]: row["observation"] for row in rows if row.get("sessionID") == sid}
        return all(observed.get(pane) == "running" for pane in panes)

    ctl.wait_response(vocabulary.command("live.list"), None, running)


@pytest.mark.parametrize("remote_origin", ["instance"], indirect=True)
@pytest.mark.covers(
    "live.attach", "session.split", "session.lead", "behavior:restore.live-session-survives-relaunch"
)
def test_a_split_the_origin_restores_after_a_relaunch_shows_on_the_next_attach(remote_origin, remote_viewer):
    """The origin restores the split with its live session, which ran before the relaunch: the viewer attaches it at
    once and shows its old output."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name="split-live-relaunch"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        assert_ok(origin.request("session.split", sid, mode="on"))
        origin.wait_mounted(sid, "right")
        before = _marker("QABEFORE")
        _type(origin, sid, "right", before)
        origin.wait_text(sid, before, pane="right")
        _wait_running(origin, sid, "left", "right")
        remote_origin.instance = remote_origin.adapter.relaunch(remote_origin.instance)
        origin = Ctl(remote_origin.instance)
        origin.wait_mounted(sid, "left", "right", timeout=OVER_SSH)
        local = _attach(remote_viewer, remote_origin, sid, "left", "right")
        _lead_here(remote_viewer, local, "right")
        remote_viewer.wait_text(local, before, pane="right", timeout=OVER_SSH)
        _one_live_pane(remote_viewer, local, origin, sid)
    finally:
        if local is not None:
            _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)
