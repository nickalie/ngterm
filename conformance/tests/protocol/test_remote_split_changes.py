"""A split that a viewer opens, closes or hides on a row attached from another machine is a pane of the origin, so
the change runs there (upstream's `AttachedForward`, #999) and the next attach shows it. A swap made only on the
viewer goes to the origin before a close, so the pane the viewer shows on the left stays (upstream closes the origin's
right pane). The module needs `live-any-shell`, so it does not run on the reference."""

import re

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-any-shell", reason="the origin's session must be Live in any login shell"),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0


def _listed(origin, sid):
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )


def _attach(viewer, remote_origin, sid):
    _listed(Ctl(remote_origin.instance), sid)
    attached = ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host)
    local = assert_ok(attached)["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    return local


def _detach(viewer, local):
    assert_ok(viewer.request("session.close", local))
    viewer.wait_tree(lambda tree: local not in {node["id"] for node in sessions(tree)})


def _split_on_the_viewer(viewer, local, origin, sid):
    assert_ok(viewer.request("session.split", local, mode="on"))
    origin.wait_tree(lambda tree: find_session(tree, sid).get("split") is True, timeout=OVER_SSH)
    origin.wait_mounted(sid, "right", timeout=OVER_SSH)
    viewer.wait_mounted(local, "right", timeout=OVER_SSH)


def _mark(origin, sid, pane, marker):
    # typed in two halves, so only the output matches; unanchored, as zsh wraps the line in a narrow pane
    half = len(marker) // 2
    assert_ok(origin.request("session.type", sid, text=f"printf '%s%s\\n' {marker[:half]} {marker[half:]}\r", pane=pane))
    origin.wait_text(sid, re.escape(marker), pane=pane)


@pytest.mark.parametrize("remote_origin", ["instance", "headless"], indirect=True)
@pytest.mark.covers("live.attach", "session.split", "session.split.close", "field:tree.session.hasSplit")
def test_a_split_closed_on_the_viewer_is_gone_on_the_origin_and_on_the_next_attach(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name="split-close"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        local = _attach(remote_viewer, remote_origin, sid)
        _split_on_the_viewer(remote_viewer, local, origin, sid)
        assert_ok(remote_viewer.request("session.split.close", local))
        origin.wait_tree(lambda tree: not find_session(tree, sid).get("hasSplit"), timeout=OVER_SSH)
        _detach(remote_viewer, local)
        local = None
        local = _attach(remote_viewer, remote_origin, sid)
        node = find_session(remote_viewer.tree(), local)
        assert (node["split"], node.get("hasSplit"), [s["kind"] for s in node["surfaces"]]) == (
            False, None, ["left"]
        ), node
    finally:
        if local is not None:
            assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))


@pytest.mark.parametrize("remote_origin", ["instance", "headless"], indirect=True)
@pytest.mark.covers("live.attach", "session.split", "field:tree.session.split", "field:tree.session.hasSplit")
def test_a_split_hidden_on_the_viewer_stays_hidden_on_the_origin_and_on_the_next_attach(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name="split-hide"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        local = _attach(remote_viewer, remote_origin, sid)
        _split_on_the_viewer(remote_viewer, local, origin, sid)
        assert_ok(remote_viewer.request("session.split", local, mode="off"))
        origin.wait_tree(lambda tree: find_session(tree, sid)["split"] is False, timeout=OVER_SSH)
        assert find_session(origin.tree(), sid).get("hasSplit") is True, "hidden, not closed"
        _detach(remote_viewer, local)
        local = None
        local = _attach(remote_viewer, remote_origin, sid)
        remote_viewer.wait_tree(
            lambda tree: (find_session(tree, local)["split"], find_session(tree, local).get("hasSplit")) == (False, True),
            timeout=OVER_SSH,
        )
    finally:
        if local is not None:
            assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))


@pytest.mark.parametrize("remote_origin", ["instance", "headless"], indirect=True)
@pytest.mark.covers("session.swap", "session.split.close")
@pytest.mark.upstream_bug(
    "close-split-after-viewer-swap",
    reason="upstream forwards a close as `.closeSplit(session:)` (ControlServer+AttachedForward.swift) with no "
    "swap, so after a swap made only on the viewer it closes the origin's right pane, which the viewer shows on the "
    "left",
)
def test_closing_a_split_swapped_on_the_viewer_keeps_the_pane_shown_on_the_left(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name="split-swap"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        local = _attach(remote_viewer, remote_origin, sid)
        _split_on_the_viewer(remote_viewer, local, origin, sid)
        _mark(origin, sid, "left", "QA-FIRST-PANE")
        _mark(origin, sid, "right", "QA-SECOND-PANE")
        assert_ok(remote_viewer.request("session.swap", local))
        assert_ok(remote_viewer.request("session.split.close", local))
        origin.wait_tree(lambda tree: not find_session(tree, sid).get("hasSplit"), timeout=OVER_SSH)
        text = assert_ok(origin.request("session.text", sid, all=True))["text"]
        assert "QA-SECOND-PANE" in text and "QA-FIRST-PANE" not in text, text
    finally:
        if local is not None:
            assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))


@pytest.mark.parametrize("remote_origin", ["instance", "headless"], indirect=True)
@pytest.mark.covers("session.split.close")
def test_a_split_row_whose_origin_session_is_gone_closes_with_both_panes(remote_origin, remote_viewer):
    """The origin's `ended` closes both replicas, so the row leaves the viewer and a split close finds no session."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name="split-gone"))["id"]
    closed = False
    local = None
    try:
        origin.wait_mounted(sid, "left")
        local = _attach(remote_viewer, remote_origin, sid)
        _split_on_the_viewer(remote_viewer, local, origin, sid)
        assert_ok(origin.request("session.close", sid))
        closed = True
        remote_viewer.wait_tree(lambda tree: local not in session_ids(tree), timeout=OVER_SSH)
        response = remote_viewer.request("session.split.close", local)
        assert not response.ok and "no such session" in response.error, response
        local = None
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)
        if not closed:
            assert_ok(origin.request("session.close", sid))
