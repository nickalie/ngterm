"""The app of an origin restarts while its live sessions run on, and the attaches from another machine end meanwhile, as
they do when the new app moves the sessions to a server of another protocol. The origin refuses the viewer until it
serves again. The viewer keeps the row, adds no second one, and the pane attaches to the same program again."""

import os
import signal

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import attach_clients, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", reason="the origin session must be Live"),
    pytest.mark.upstream_bug(
        "ended-attach-of-a-running-pane-closes-on-a-key",
        reason="ControlServer+RemoteReconnect.swift attaches a pane again only after ssh's own 255, so the attach of a "
        "pane that runs on stays ended",
    ),
]

# The app's launch, the retry of the stream and the new attach, with room for a loaded host.
BACK = 60.0


def _left(tree, sid):
    return next(surface for surface in find_session(tree, sid)["surfaces"] if surface["kind"] == "left")


@pytest.mark.covers("live.attach", "session.type", "behavior:restore.live-session-survives-relaunch")
def test_an_attached_pane_follows_its_origins_app_through_a_restart(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name="origin-relaunch", command="/bin/sh"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
        )
        assert_ok(origin.request("session.type", sid, text="marker=kept\n"))
        local = assert_ok(ssh_bound_request(remote_viewer, "live.attach", sid, host=remote_origin.host))["id"]
        remote_viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"))
        remote_viewer.wait_tree(lambda tree: _left(tree, local).get("lead") == "leader")
        rows = session_ids(remote_viewer.tree())
        home = remote_origin.machine.home

        def end_the_attaches():
            clients = attach_clients(home)
            assert clients, "no attach client among the origin's logins"
            for pid in clients:
                os.kill(pid, signal.SIGTERM)
            wait_until(lambda: not attach_clients(home))

        remote_origin.instance = remote_origin.adapter.relaunch(remote_origin.instance, between=end_the_attaches)
        origin = Ctl(remote_origin.instance)
        origin.wait_mounted(sid, "left", timeout=BACK)
        wait_until(lambda: attach_clients(home), timeout=BACK)
        remote_viewer.wait_tree(lambda tree: _left(tree, local).get("lead") is not None, timeout=BACK)

        assert session_ids(remote_viewer.tree()) == rows
        assert not _left(remote_viewer.tree(), local).get("attachEnded")
        assert_ok(remote_viewer.request("session.lead", local))
        remote_viewer.wait_tree(lambda tree: _left(tree, local).get("lead") == "leader")
        assert_ok(remote_viewer.request("session.type", local, text='echo "shell-$marker"\n'))
        remote_viewer.wait_text(local, r"(?m)^shell-kept$", timeout=BACK)
    finally:
        if local is not None:
            assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))
