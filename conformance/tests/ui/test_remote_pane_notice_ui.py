"""The panel along the bottom of a pane attached from another machine (upstream's `RemotePaneNotice`), on a POSIX origin
(`remote_origin`, the staged `ngterm-headless`).

- The pane's attach ends while the origin keeps the session: the test ends the origin's attach client, as a client
  the origin dropped. The panel shows, the tree reports `attachEnded`, the pane prints no exit line, and a key
  closes the row while the origin keeps its session.
- The connection is lost and the origin does not answer: the panel shows, the tree reports the failed probes and what
  ssh said, and the reason line comes under the panel. A click on the panel retries at once: it clears the backoff
  (`reconnect.failures` 0), which only a click or a key does. When the origin answers again, the pane attaches again
  and the panel goes.

The panel is one accessible group named by its words (upstream combines its texts into one element), and the reason
line is a text named by its words. A screen reader can press the reconnecting card: the test retries with the
accessible press, as a screen reader does, and with the pointer."""

import os
import re
import signal
from pathlib import Path

import pytest
from agterm_conformance.impls.base import processes
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-any-shell", reason="the origin's session must be Live in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]

ATTACH_WORDS = ("attach", "attach-bridge")
LOST_WORDS = "Reconnecting… · any key or click retries now"
EXIT_LINES = ("Process exited", "remote session is gone")
# A probe of an origin whose sshd does not answer fails at the viewer's ConnectTimeout (10 s); with room for a loaded
# host.
PROBE_TIMEOUT = 60.0


def _left(tree, sid):
    return next(surface for surface in find_session(tree, sid)["surfaces"] if surface["kind"] == "left")


def _attach_clients(home: Path) -> list[int]:
    """The pids of the origin's attach clients: processes of the origin's logins (HOME is the origin's) that run
    `<program> attach|attach-bridge <daemon> ...`."""
    marker = f"HOME={home}"
    return [
        pid for pid, _, _, words in processes() if len(words) > 1 and words[1] in ATTACH_WORDS and marker in words
    ]


def _attach(remote_origin, viewer, name):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
    )
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"))
    viewer.wait_tree(lambda tree: _left(tree, local).get("lead") == "leader")
    return origin, sid, local


def _reconnect(viewer, local):
    return _left(viewer.tree(), local).get("reconnect") or {}


@pytest.mark.covers("live.attach", "tree", "ui:remote-pane-notice-{pane}")
def test_an_attach_that_ends_while_the_origin_keeps_the_session_shows_ended_and_a_key_closes_the_row(
    remote_origin, remote_viewer, ui_for
):
    origin, sid, local = _attach(remote_origin, remote_viewer, "notice-ended")
    try:
        ui = ui_for(remote_viewer)
        notice = ui.ui_ids.expand("remote-pane-notice-{pane}", pane="left")
        ui.absent(notice)
        assert _left(remote_viewer.tree(), local).get("attachEnded") is None

        clients = _attach_clients(remote_origin.machine.home)
        assert clients, "no attach client among the origin's logins"
        for pid in clients:
            os.kill(pid, signal.SIGTERM)

        remote_viewer.wait_tree(lambda tree: _left(tree, local).get("attachEnded") is True)
        ui.find(notice, role="group", name=re.compile(r"^notice-ended on .+ ended, Any key closes$"))
        assert "reconnect" not in _left(remote_viewer.tree(), local)
        text = assert_ok(remote_viewer.request("session.text", local, all=True))["text"]
        assert not any(line in text for line in EXIT_LINES), text
        assert sid in session_ids(origin.tree())

        ui.press("x")
        remote_viewer.wait_tree(lambda tree: local not in session_ids(tree))
        local = None
        assert sid in session_ids(origin.tree())
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
        wait_until(lambda: sid not in session_ids(origin.tree()))


@pytest.mark.covers("live.attach", "tree", "ui:remote-pane-notice-{pane}")
def test_a_lost_connection_shows_the_panel_with_the_ssh_reason_and_a_click_retries(
    remote_origin, remote_viewer, ui_for
):
    origin, sid, local = _attach(remote_origin, remote_viewer, "notice-lost")
    try:
        ui = ui_for(remote_viewer)
        notice = ui.ui_ids.expand("remote-pane-notice-{pane}", pane="left")
        note = ui.ui_ids.expand("remote-reconnect-note-{pane}", pane="left")
        ui.absent(notice)

        with remote_origin.machine.unanswered():
            remote_origin.sever()
            remote_viewer.wait_tree(lambda tree: "reconnect" in _left(tree, local))
            ui.find(notice, role="group", name=re.compile(rf"^Connection to .+ lost, {LOST_WORDS}"))
            assert "attachEnded" not in _left(remote_viewer.tree(), local)

            wait_until(lambda: _reconnect(remote_viewer, local).get("failures", 0) >= 1, timeout=PROBE_TIMEOUT)
            ui.find(note, role="text", name=re.compile(r"ssh: \S"))
            ui.find(notice, role="group", name=re.compile(rf"lost, {LOST_WORDS}, .*ssh: \S"))
            assert _reconnect(remote_viewer, local).get("reason"), _reconnect(remote_viewer, local)

            ui.click(notice)
            wait_until(lambda: _reconnect(remote_viewer, local).get("failures") == 0)

            # The press resets the count but leaves the running probe: wait for it to fail before the pointer click.
            wait_until(lambda: _reconnect(remote_viewer, local).get("failures", 0) >= 1, timeout=PROBE_TIMEOUT)
            ui.mouse_click(notice)
            wait_until(lambda: _reconnect(remote_viewer, local).get("failures") == 0)

        remote_viewer.wait_tree(lambda tree: "reconnect" not in _left(tree, local), timeout=PROBE_TIMEOUT)
        ui.absent(notice)
        assert "attachEnded" not in _left(remote_viewer.tree(), local)
        assert sid in session_ids(origin.tree())
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
        wait_until(lambda: sid not in session_ids(origin.tree()))
