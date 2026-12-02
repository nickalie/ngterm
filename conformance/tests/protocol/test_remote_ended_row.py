"""A row attached from another machine whose session ends there: the origin finishes the row's presentation stream
with a final `ended`, the row closes with no notice and no key, and the viewer starts no more ssh to the origin for
it. The test counts the stream's launches in the private ssh client's call log (`SshClient.calls`)."""

import time

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

# Longer than the first four retries of the stream's backoff (1 + 2 + 4 + 8 seconds), so a stream that still retried
# would launch again in it.
QUIET = 20.0

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
    pytest.mark.requires("posix-shell", reason="the test types `exit` into the origin pane's shell"),
]


def _presents(remote_origin, sid):
    """The viewer's ssh launches of the presentation stream of origin session `sid`."""
    return [
        argv
        for argv in remote_origin.client.invocations()
        if any("live present" in word and sid in word for word in argv)
    ]


def _state(tree, local):
    return find_session(tree, local).get("presentation", {}).get("state")


@pytest.mark.covers("live.attach", "session.type", "field:tree.session.presentation")
def test_a_row_whose_session_ended_on_its_origin_closes_and_stops_its_stream(remote_origin, remote_viewer):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid = assert_ok(origin.request("session.new", name="ended-row"))["id"]
    ended = False
    local = None
    try:
        origin.wait_mounted(sid, "left")
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
        )
        local = assert_ok(
            ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host)
        )["id"]
        viewer.wait_mounted(local, "left")
        viewer.wait_tree(lambda tree: _state(tree, local) == "connected")
        assert _presents(remote_origin, sid), remote_origin.client.invocations()

        assert_ok(origin.request("session.type", sid, text="exit\n"))
        ended = True
        origin.wait_tree(lambda tree: sid not in session_ids(tree))
        viewer.wait_tree(lambda tree: local not in session_ids(tree))
        local = None

        launches = len(_presents(remote_origin, sid))
        time.sleep(QUIET)
        assert len(_presents(remote_origin, sid)) == launches, _presents(remote_origin, sid)
    finally:
        if local is not None:
            viewer.request("session.close", local)
        if not ended:
            origin.request("session.close", sid)
        wait_until(lambda: sid not in session_ids(origin.tree()))
