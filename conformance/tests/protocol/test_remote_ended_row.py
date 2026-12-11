"""A row attached from another machine whose session ends there: the origin finishes the row's presentation stream
with a final `ended`, the row closes with no notice and no key, and the viewer starts no more ssh to the origin for
it. The test counts the stream's launches in the private ssh client's call log (`SshClient.calls`).

An undoable close on the origin ends the session only when its grace runs out, so the row stays live through the
grace, and a reopen in the grace keeps it. A viewer that relaunches drops a saved row whose session its origin closed
meanwhile, with no banner, and attaches the rest again."""

import re
import time
import uuid

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

# The origin's close grace (upstream's 3 s): the row is checked well inside it, with room for a loaded host.
INSIDE_GRACE = 1.5
# Past the grace, so a row the grace's end would close is gone by then.
PAST_GRACE = 6.0
# The app's log line for a banner it posts (ngterm-gpui `notifications::deliver`).
BANNER_LINE = "notify: posting app banner"

# Longer than the first four retries of the stream's backoff (1 + 2 + 4 + 8 seconds), so a stream that still retried
# would launch again in it.
QUIET = 20.0

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
    pytest.mark.requires("posix-shell", reason="the test types `exit` into the origin pane's shell"),
]


HEADLESS = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)


def _presents(remote_origin, sid):
    """The viewer's ssh launches of the presentation stream of origin session `sid`."""
    present = " ".join(remote_origin.adapter.vocabulary.cli("live", "present"))
    return [
        argv
        for argv in remote_origin.client.invocations()
        if any(present in word and sid in word for word in argv)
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


def _attached(remote_origin, viewer, name):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
    )
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_mounted(local, "left")
    viewer.wait_tree(lambda tree: _state(tree, local) == "connected")
    return origin, sid, local


def _row_of(tree, sid):
    """The viewer's row showing origin session `sid`, or None."""
    return next((session["id"] for session in sessions(tree) if session.get("remoteSessionID") == sid), None)


@pytest.mark.since("0.43.0")
@pytest.mark.parametrize("remote_origin", ["instance", HEADLESS], indirect=True)
@pytest.mark.covers("live.attach", "session.close", "field:result.undoable", "field:tree.session.presentation")
def test_an_undoable_close_on_the_origin_keeps_the_row_live_through_the_grace_then_closes_it(
    remote_origin, remote_viewer
):
    origin, sid, local = _attached(remote_origin, remote_viewer, "grace-row")
    try:
        assert assert_ok(origin.request("session.close", sid, undoable=True))["undoable"] is True
        closed_at = time.monotonic()
        while time.monotonic() - closed_at < INSIDE_GRACE:
            tree = remote_viewer.tree()
            assert local in session_ids(tree) and _state(tree, local) == "connected", find_session(tree, local)
            time.sleep(0.2)
        remote_viewer.wait_tree(lambda tree: local not in session_ids(tree))
        local = None
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)


@pytest.mark.since("0.43.0")
@pytest.mark.parametrize("remote_origin", ["instance", HEADLESS], indirect=True)
@pytest.mark.covers("live.attach", "session.close", "recent.list", "recent.open")
def test_a_reopen_in_the_grace_keeps_the_row_attached(remote_origin, remote_viewer):
    origin, sid, local = _attached(remote_origin, remote_viewer, "grace-reopen")
    try:
        assert_ok(origin.request("session.close", sid, undoable=True))
        (entry,) = [item for item in assert_ok(origin.request("recent.list"))["recent"] if item["sessionIDs"] == [sid]]
        assert_ok(origin.request("recent.open", entry["id"]))
        time.sleep(PAST_GRACE)
        tree = remote_viewer.tree()
        assert local in session_ids(tree) and _state(tree, local) == "connected", session_ids(tree)
        marker = uuid.uuid4().hex[:12]
        assert_ok(origin.request("session.type", sid, text=f"printf '%s%s\\n' {marker[:6]} {marker[6:]}\n"))
        remote_viewer.wait_text(local, rf"(?m)^{re.escape(marker)}")
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
        wait_until(lambda: sid not in session_ids(origin.tree()))


@pytest.mark.since("0.43.0")
@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
@pytest.mark.covers("live.attach", "session.close", "field:tree.session.remoteSessionID")
def test_a_relaunch_drops_a_saved_row_whose_session_its_origin_closed_with_no_banner(remote_origin, launch):
    """The origin closes one session while the viewer cannot hear its `ended`; the viewer relaunches and lists the
    origin once it answers again: the other row comes back, the closed one does not, and no banner names it."""
    viewer = launch(path_prefix=remote_origin.viewer_path, settings={"restoreMode": "live"})
    origin, gone, _ = _attached(remote_origin, viewer, "relaunch-gone")
    _, kept, _ = _attached(remote_origin, viewer, "relaunch-kept")
    try:
        with remote_origin.machine.unanswered():
            remote_origin.sever()
            assert_ok(origin.request("session.close", gone))
            logged = viewer.instance.log.stat().st_size
            viewer = launch.relaunch(viewer)
        viewer.wait_tree(lambda tree: _row_of(tree, kept) is not None)
        time.sleep(PAST_GRACE)
        tree = viewer.tree()
        assert _row_of(tree, gone) is None, sessions(tree)
        assert _row_of(tree, kept) is not None, sessions(tree)
        with viewer.instance.log.open("rb") as log:
            log.seek(logged)
            assert BANNER_LINE not in log.read().decode(errors="replace")
    finally:
        origin.request("session.close", kept)
        wait_until(lambda: kept not in session_ids(origin.tree()))
