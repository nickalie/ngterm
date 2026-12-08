"""A split session attached from another machine whose two panes run agents (upstream #1016): the viewer's row shows
the origin's work with the panes still working, mapped to its own panes, and a report from a pane of the viewer that
the origin's status does not stand for does not hide the origin's work."""

import pytest
from agterm_conformance.match import assert_ok, assert_subset, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import ssh_bound_request

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
    pytest.mark.parametrize(
        "remote_origin",
        [
            "instance",
            pytest.param(
                "headless",
                marks=pytest.mark.requires(
                    "live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"
                ),
            ),
        ],
        indirect=True,
    ),
]


def _attached_split(remote_origin, viewer, name):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    assert_ok(origin.request("session.split", sid, mode="on"))
    origin.wait_mounted(sid, "right")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    attach = viewer.vocabulary.command("live.attach")
    local = assert_ok(ssh_bound_request(viewer, attach, sid, host=remote_origin.host))["id"]
    viewer.wait_tree(lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected")
    viewer.wait_tree(lambda tree: find_session(tree, local).get("split") is True)
    return origin, sid, local


def _shows(viewer, local, expected):
    def shown(tree):
        row = find_session(tree, local)
        assert_subset(row, expected)
        return True

    shown.__qualname__ = f"the row of {local} showing {expected}"
    viewer.wait_tree(shown)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("live.attach", "session.status", "field:tree.session.activePanes")
def test_the_viewer_shows_the_origin_pane_still_working_when_the_other_completes(remote_origin, remote_viewer):
    origin, sid, local = _attached_split(remote_origin, remote_viewer, "split-work-at-origin")
    try:
        assert_ok(origin.request("session.status", sid, status="active", pane="left"))
        assert_ok(origin.request("session.status", sid, status="active", pane="right"))
        _shows(remote_viewer, local, {"status": "active", "statusPane": "right", "activePanes": ["left", "right"]})
        assert_ok(origin.request("session.status", sid, status="completed", pane="right"))
        _shows(remote_viewer, local, {"status": "active", "statusPane": "left", "activePanes": ["left"]})
        assert_ok(origin.request("session.status", sid, status="completed", pane="left"))
        _shows(remote_viewer, local, {"status": "completed", "statusPane": "left", "activePanes": []})
    finally:
        assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))


@pytest.mark.since("0.43.0")
@pytest.mark.covers("live.attach", "session.status", "field:tree.session.activePanes")
def test_a_viewer_pane_completing_does_not_hide_the_origins_work(remote_origin, remote_viewer):
    origin, sid, local = _attached_split(remote_origin, remote_viewer, "split-local-end")
    try:
        assert_ok(origin.request("session.status", sid, status="active", pane="left"))
        _shows(remote_viewer, local, {"status": "active", "statusPane": "left", "activePanes": ["left"]})
        assert_ok(remote_viewer.request("session.status", local, status="completed", pane="right"))
        assert_subset(find_session(remote_viewer.tree(), local), {"status": "active", "statusPane": "left"})
        assert find_session(remote_viewer.tree(), local)["activePanes"] == ["left"]
        assert_subset(find_session(origin.tree(), sid), {"status": "active", "statusPane": "left"})
    finally:
        assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))


test_the_viewer_shows_the_origin_pane_still_working_when_the_other_completes_below_the_level = ported_ahead(
    test_the_viewer_shows_the_origin_pane_still_working_when_the_other_completes
)
test_a_viewer_pane_completing_does_not_hide_the_origins_work_below_the_level = ported_ahead(
    test_a_viewer_pane_completing_does_not_hide_the_origins_work
)
