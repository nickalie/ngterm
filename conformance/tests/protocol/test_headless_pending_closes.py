"""The pending-close journal of a headless origin (upstream's `PendingCloseJournal`, #999): a server killed inside an
undoable close's grace finishes that close at its next start, before any pane attaches. Each test starts its own
`ngterm-headless`, since it kills it."""

import os
import signal

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_error, assert_ok, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import headless_program, launch_headless, relaunch_headless
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the test kills the server with SIGKILL, which only POSIX has"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
]


def _daemon(origin, sid):
    """The live session of `sid`'s first pane, from the catalog's snapshot."""
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1}})
        deadline = clock.monotonic() + 30
        while (remaining := deadline - clock.monotonic()) > 0:
            frame = stream.read(remaining)
            if frame.get("kind") == "ping":
                stream.send({"kind": "ack"})
            if frame.get("kind") == "snapshot":
                for workspace in frame["snapshot"]["workspaces"]:
                    for session in workspace["sessions"]:
                        if session["id"] == sid:
                            return session["panes"][0]["daemon"]
                pytest.fail(f"{sid} is not in the catalog")
    pytest.fail("no catalog snapshot within 30s")


def _live_daemons(origin):
    """Each live session's leader pid, by its daemon."""
    vocabulary = origin.vocabulary
    rows = assert_ok(origin.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
    return {row["daemon"]: row.get("leaderPID") for row in rows}


@pytest.mark.covers("session.close", "session.undo", "live.list", "recent.list", "field:result.undoID",
                    "field:result.recentID")
def test_a_close_pending_when_the_server_is_killed_is_finished_by_the_next_start(adapter):
    """The session is gone after the restart, its live session is ended, the other session keeps its live session,
    Recent Closed has the close's one entry, and the undo id no longer undoes."""
    program = headless_program(adapter)
    if program is None:
        pytest.skip("the stage has no ngterm-headless")
    instance = launch_headless(adapter, program)
    try:
        origin = Ctl(instance)
        kept = assert_ok(origin.request("session.new", name="kept"))["id"]
        sid = assert_ok(origin.request("session.new", name="closed-in-grace"))["id"]
        daemons = {session: _daemon(origin, session) for session in (kept, sid)}
        wait_until(lambda: set(daemons.values()) <= _live_daemons(origin).keys(), timeout=30)
        kept_leader = _live_daemons(origin)[daemons[kept]]
        assert kept_leader, "the kept session's live session has no leader pid"
        receipt = assert_ok(origin.request("session.close", sid, undoable=True))
        assert receipt["undoable"] is True and receipt["undoID"], receipt

        os.kill(instance.process.pid, signal.SIGKILL)
        instance.process.wait(10)
        instance = relaunch_headless(adapter, instance, program)
        origin = Ctl(instance)

        tree = origin.tree()
        assert sid not in session_ids(tree) and kept in session_ids(tree), tree
        live = _live_daemons(origin)
        assert daemons[sid] not in live and live.get(daemons[kept]) == kept_leader, live
        recent = assert_ok(origin.request("recent.list"))["recent"]
        assert [item["id"] for item in recent if item["sessionIDs"] == [sid]] == [receipt["recentID"]], recent
        assert_error(origin.request("session.undo", receipt["undoID"]), "the close is no longer undoable")
    finally:
        adapter.stop(instance)
