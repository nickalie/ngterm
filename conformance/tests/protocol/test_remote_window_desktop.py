"""A remote window of a host that runs a desktop app in Live sessions mode (`remote_origin` of kind `instance`, behind
the harness's own sshd on loopback), upstream's #1018: the open asks the host for its windows, opens its one open
window under the host's and the window's names, and mirrors that window's rows; a window it does not have is refused
before any window is made.

The case needs a Live origin in any login shell, which only the Rust build claims (`live-any-shell`), so the reference
skips it."""

import pytest
from agterm_conformance.match import assert_error, assert_ok, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ORIGIN_HOST, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-any-shell", reason="the origin's sessions must be Live in any login shell"),
    pytest.mark.parametrize("remote_origin", ["instance"], indirect=True),
]

SETTLE = 60.0


def _node(viewer, window):
    for node in assert_ok(viewer.request("window.list"))["windows"]:
        if node["id"] == window:
            return node
    pytest.fail(f"window {window} is not in window.list")


def _shown(origin):
    """The origin's one open window of its own."""
    windows = [node for node in assert_ok(origin.request("window.list"))["windows"] if node["open"]]
    windows = [node for node in windows if not node.get("remote")]
    assert len(windows) == 1, windows
    return windows[0]


@pytest.mark.covers("window.remote.open", "window.list", "tree", "field:window.remote", "field:tree.remote")
def test_a_desktop_hosts_one_window_opens_as_a_remote_window(remote_origin, remote_viewer):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    shown = _shown(origin)
    sid = assert_ok(origin.request("session.new", name="on-the-desktop", window=shown["id"]))["id"]
    window = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=ORIGIN_HOST))["id"]
    try:
        assert _node(viewer, window)["name"] == f"{ORIGIN_HOST} · {shown['name']}"
        remote = wait_until(
            lambda: (node := _node(viewer, window).get("remote", {})).get("state") == "connected" and node,
            timeout=SETTLE,
        )
        assert (remote["origin"], remote["originWindow"]) == ("mac", shown["id"]), remote
        wait_until(lambda: sid in session_ids(assert_ok(viewer.request("tree", window=window))), timeout=SETTLE)
        tree = assert_ok(viewer.request("tree", window=window))
        assert tree["tree"]["remote"]["originWindow"] == shown["id"], tree["tree"]
        again = ssh_bound_request(viewer, "window.remote.open", host=ORIGIN_HOST, originWindow=shown["id"][:8])
        assert assert_ok(again)["id"] == window
    finally:
        assert_ok(viewer.request("window.close", window))
        assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("window.remote.open")
def test_a_window_the_desktop_does_not_have_is_refused_before_any_window(remote_origin, remote_viewer):
    viewer = remote_viewer
    before = len(assert_ok(viewer.request("window.list"))["windows"])
    refused = ssh_bound_request(viewer, "window.remote.open", host=ORIGIN_HOST, originWindow="ffff")
    assert_error(refused, f"{ORIGIN_HOST} has no window ffff")
    assert len(assert_ok(viewer.request("window.list"))["windows"]) == before
