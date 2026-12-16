"""The panes of a row in a remote window, which follow the server's: a split made there, its axis, a primary pane that
ends and a session that lost its live sessions. The window is open on a real `ngterm-headless`, as in
test_remote_window_mirror.py."""

import os
import signal

import pytest
from agterm_conformance.impls import base
from agterm_conformance.match import assert_ok, assert_subset, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ORIGIN_HOST, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.42.0"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]

# The window's first snapshot comes after an ssh `version` probe and an ssh catalog stream.
CONNECT = 60.0


@pytest.fixture(scope="module")
def window(remote_origin, remote_viewer):
    wid = assert_ok(ssh_bound_request(remote_viewer, "window.remote.open", host=ORIGIN_HOST))["id"]

    def connected():
        nodes = assert_ok(remote_viewer.request("window.list"))["windows"]
        return next(node for node in nodes if node["id"] == wid)["remote"]["state"] == "connected"

    wait_until(connected, timeout=CONNECT)
    return wid


def _row(viewer, window, sid, **fields):
    """The window's row of `sid` once it holds `fields`; None means omitted."""

    def settled():
        tree = assert_ok(viewer.request("tree", window=window))
        assert sid in session_ids(tree), "no row yet"
        row = find_session(tree, sid)
        assert {name: row.get(name) for name in fields} == fields
        return row

    settled.__qualname__ = f"the row of {sid} reading {fields}"
    return wait_until(settled, timeout=CONNECT)


def _panes(row):
    return {surface["kind"]: surface["paneID"] for surface in row["surfaces"] if surface["kind"] in ("left", "right")}


@pytest.mark.covers("session.split", "field:tree.session.hasSplit", "field:tree.session.splitAxis")
def test_a_row_follows_the_servers_split_and_the_pane_that_outlives_the_primary(remote_origin, remote_viewer, window):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid = assert_ok(origin.request("session.new", name="followed"))["id"]
    try:
        _row(viewer, window, sid, hasSplit=None)
        assert_ok(origin.request("session.split", sid, mode="on", axis="horizontal"))
        row = _row(viewer, window, sid, hasSplit=True, splitAxis="horizontal")
        served = _panes(find_session(origin.tree(), sid))
        assert _panes(row) == served

        # the primary pane's shell ends on the server, and the window's row keeps the other pane as its primary
        assert_ok(origin.request("session.type", sid, pane="left", text="exit\n"))
        row = _row(viewer, window, sid, hasSplit=None)
        assert _panes(row) == {"left": served["right"]}
        assert _panes(find_session(origin.tree(), sid)) == {"left": served["right"]}
    finally:
        assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("window.remote.open", "field:tree.session.ended")
def test_a_session_that_lost_its_live_sessions_shows_ended_in_the_window(remote_origin, remote_viewer, window):
    """The server's session process is killed, so each session stays there, ended, and its row in the window reads
    ended. A close on the server takes the row away."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sids = [assert_ok(origin.request("session.new", name=name))["id"] for name in ("plain", "divided")]
    assert_ok(origin.request("session.split", sids[1], mode="on"))
    for sid, split in zip(sids, (None, True), strict=True):
        _row(viewer, window, sid, hasSplit=split, ended=None)
    vocabulary = origin.vocabulary

    def running():
        rows = assert_ok(origin.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
        return sum(row.get("sessionID") in sids and row["observation"] == "running" for row in rows) == 3

    wait_until(running, timeout=CONNECT)
    for pid in base.session_servers(remote_origin.instance.live_dir, vocabulary):
        # Windows has no SIGKILL: os.kill there ends the process with TerminateProcess
        os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))

    for sid in sids:
        _row(viewer, window, sid, ended=True)
        assert_subset(find_session(origin.tree(), sid), {"ended": True})
        assert_ok(origin.request("session.close", sid))
    wait_until(
        lambda: not {*sids} & {*session_ids(assert_ok(viewer.request("tree", window=window)))}, timeout=CONNECT
    )
