"""`session.close.checked` on a row attached from another machine or in a remote window: the command closes local
sessions only and never goes to the origin."""

import pytest
from agterm_conformance.match import assert_error, assert_ok, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import BOTH_ORIGINS, ORIGIN_HOST, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.47.0"),
    pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin session must be Live"),
    BOTH_ORIGINS,
]

# The window's first snapshot comes after an ssh `version` probe and an ssh catalog stream.
CONNECT = 60.0


def _windows(viewer):
    return assert_ok(viewer.request("window.list"))["windows"]


def _state(viewer, window):
    (node,) = [node for node in _windows(viewer) if node["id"] == window]
    return (node.get("remote") or {}).get("state")


def _rows(viewer, window):
    return session_ids(assert_ok(viewer.request("tree", window=window)))


@pytest.mark.covers("session.close.checked", "live.attach")
def test_a_checked_close_refuses_an_attached_row_and_its_origin_keeps_it(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name="checked-close"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
        )
        local = assert_ok(ssh_bound_request(remote_viewer, "live.attach", sid, host=remote_origin.host))["id"]
        # a closed remote window stays in the list
        (window,) = [node["id"] for node in _windows(remote_viewer) if not node.get("remote")]
        refused = remote_viewer.request("session.close.checked", local, window=window, expectCompanions=[])
        assert_error(refused, "session.close.checked requires a local session and local companions")
        assert local in session_ids(remote_viewer.tree())
        assert sid in session_ids(origin.tree())
    finally:
        if local is not None:
            assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("session.close.checked", "window.remote.open")
def test_a_checked_close_refuses_a_row_of_a_remote_window_and_its_origin_keeps_it(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name="checked-close-window"))["id"]
    window = None
    try:
        origin.wait_mounted(sid, "left")
        window = assert_ok(ssh_bound_request(remote_viewer, "window.remote.open", host=ORIGIN_HOST))["id"]
        wait_until(lambda: _state(remote_viewer, window) == "connected", timeout=CONNECT)
        wait_until(lambda: sid in _rows(remote_viewer, window), timeout=CONNECT)
        refused = remote_viewer.request("session.close.checked", sid, window=window, expectCompanions=[])
        assert_error(refused, "session.close.checked requires a local session and local companions")
        assert sid in _rows(remote_viewer, window)
        assert sid in session_ids(origin.tree())
    finally:
        try:
            if window is not None:
                assert_ok(remote_viewer.request("window.close", window))
        finally:
            assert_ok(origin.request("session.close", sid))
