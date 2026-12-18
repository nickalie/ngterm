"""`session.close.checked` on a row attached from another machine: the command closes local sessions only and never
goes to the origin."""

import pytest
from agterm_conformance.match import assert_error, assert_ok, session_ids, window_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import BOTH_ORIGINS, ssh_bound_request

pytestmark = [
    pytest.mark.since("0.47.0"),
    pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin session must be Live"),
    BOTH_ORIGINS,
]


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
        (window,) = window_ids(remote_viewer.request("window.list"))
        refused = remote_viewer.request("session.close.checked", local, window=window, expectCompanions=[])
        assert_error(refused, "session.close.checked requires a local session and local companions")
        assert local in session_ids(remote_viewer.tree())
        assert sid in session_ids(origin.tree())
    finally:
        if local is not None:
            assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))
