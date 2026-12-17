"""A remote window of a host that runs a desktop app in Live sessions mode (`remote_origin` of kind `instance`, behind
the harness's own sshd on loopback), upstream's #1018: the open asks the host for its windows, opens its one open
window under the host's and the window's names, and mirrors that window's rows; a window it does not have is refused
before any window is made.

The case needs a Live origin in any login shell, which only the Rust build claims (`live-any-shell`), so the reference
skips it."""

import pytest
from agterm_conformance.match import assert_error, assert_ok, find_session, session_ids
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


def _open(viewer, **args):
    """The remote window of the origin's window `originWindow`, or of its one open window, once connected."""
    window = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=ORIGIN_HOST, **args))["id"]
    wait_until(lambda: _node(viewer, window).get("remote", {}).get("state") == "connected", timeout=SETTLE)
    return window


def _second_window(origin, name):
    """A second open window of the origin's own; `_gone` deletes it."""
    return assert_ok(origin.request("window.new", name=name))["id"]


def _gone(origin, window):
    assert_ok(origin.request("window.close", window))
    assert_ok(origin.request("window.delete", window))


def _leads(viewer, window, sid):
    """The lead of each pane of row `sid` in `window`."""
    tree = assert_ok(viewer.request("tree", window=window))
    for workspace in tree["tree"]["workspaces"]:
        for session in workspace["sessions"]:
            if session["id"] == sid:
                return [surface.get("lead") for surface in session.get("surfaces", [])]
    return []


def _titles(entries):
    return {entry["title"] for entry in entries}


@pytest.mark.covers("window.remote.open")
def test_a_desktop_host_with_several_windows_is_refused_by_name_and_opens_the_one_named(remote_origin, remote_viewer):
    """Upstream's #1018: an open that names no window of a host with several is refused before any window is made, and
    the refusal names each window by its short id and its name; `originWindow` then opens the one it names."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    shown = _shown(origin)
    other = _second_window(origin, "notes")
    window = None
    try:
        before = len(assert_ok(viewer.request("window.list"))["windows"])
        refused = ssh_bound_request(viewer, "window.remote.open", host=ORIGIN_HOST)
        assert_error(
            refused,
            f"{ORIGIN_HOST} has 2 open windows; name one with --origin-window: "
            f"{shown['id'][:8].lower()} {shown['name']}, {other[:8].lower()} notes",
        )
        assert len(assert_ok(viewer.request("window.list"))["windows"]) == before
        window = _open(viewer, originWindow=other[:8].lower())
        node = _node(viewer, window)
        assert node["name"] == f"{ORIGIN_HOST} · notes", node
        assert node["remote"]["originWindow"] == other, node
    finally:
        if window:
            assert_ok(viewer.request("window.close", window))
        _gone(origin, other)


@pytest.mark.covers("window.remote.open", "session.new", "session.split", "field:tree.session.surfaces")
def test_panes_made_or_split_in_a_desktop_window_take_the_lead(remote_origin, remote_viewer):
    """Upstream's #1018 lead claims: a row the user makes in the remote window, and the pane a split adds, lead from
    this machine, so the origin's own panes of that row follow."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    window = _open(viewer)
    sid = None
    try:
        sid = assert_ok(ssh_bound_request(viewer, "session.new", window=window, name="made-here"))["id"]
        wait_until(lambda: _leads(viewer, window, sid) == ["leader"], timeout=SETTLE)
        assert_ok(ssh_bound_request(viewer, "session.split", sid, mode="on"))
        wait_until(lambda: _leads(viewer, window, sid) == ["leader", "leader"], timeout=SETTLE)
        wait_until(
            lambda: [surface.get("lead") for surface in find_session(origin.tree(), sid)["surfaces"]]
            == ["follower", "follower"],
            timeout=SETTLE,
        )
    finally:
        assert_ok(viewer.request("window.close", window))
        if sid:
            assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("window.remote.open", "session.close", "recent.list", "recent.clear")
def test_recent_and_its_clear_in_a_desktop_window_are_that_windows_own(remote_origin, remote_viewer):
    """Upstream's #1018: a desktop window's Open Recent lists the rows closed in that window of the origin only, and its
    Clear Menu clears those alone, leaving the origin's other windows and this machine's own entries."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    shown = _shown(origin)
    other = _second_window(origin, "elsewhere")
    window = None
    try:
        closed_there = assert_ok(origin.request("session.new", name="closed-elsewhere", window=other))["id"]
        origin.wait_mounted(closed_there, "left")
        assert_ok(origin.request("session.close", closed_there))
        home = next(n["id"] for n in assert_ok(viewer.request("window.list"))["windows"] if not n.get("remote"))
        local = assert_ok(viewer.request("session.new", name="closed-here", window=home))["id"]
        wait_until(lambda: local in session_ids(assert_ok(viewer.request("tree", window=home))))
        assert_ok(viewer.request("session.close", local))
        window = _open(viewer, originWindow=shown["id"])
        sid = assert_ok(ssh_bound_request(viewer, "session.new", window=window, name="closed-in-window"))["id"]
        wait_until(lambda: sid in session_ids(assert_ok(viewer.request("tree", window=window))), timeout=SETTLE)
        assert_ok(ssh_bound_request(viewer, "session.close", sid, window=window))

        listed = wait_until(
            lambda: (titles := _titles(assert_ok(ssh_bound_request(viewer, "recent.list", window=window))["recent"]))
            and "closed-in-window" in titles and titles,
            timeout=SETTLE,
        )
        assert not {"closed-elsewhere", "closed-here"} & listed, listed
        assert "closed-in-window" not in _titles(assert_ok(viewer.request("recent.list"))["recent"])

        assert_ok(ssh_bound_request(viewer, "recent.clear", window=window))
        wait_until(
            lambda: "closed-in-window" not in _titles(assert_ok(origin.request("recent.list"))["recent"]),
            timeout=SETTLE,
        )
        assert "closed-elsewhere" in _titles(assert_ok(origin.request("recent.list"))["recent"])
        assert "closed-here" in _titles(assert_ok(viewer.request("recent.list"))["recent"])
        wait_until(
            lambda: not _titles(assert_ok(ssh_bound_request(viewer, "recent.list", window=window))["recent"]),
            timeout=SETTLE,
        )
    finally:
        if window:
            assert_ok(viewer.request("window.close", window))
        _gone(origin, other)
        assert_ok(origin.request("recent.clear"))
        assert_ok(viewer.request("recent.clear"))


@pytest.mark.covers("recent.open", "recent.list", "workspace.delete")
def test_an_entry_whose_workspace_went_to_another_window_is_not_reopened_from_its_own(remote_origin, remote_viewer):
    """The row was closed in the window shown here. Its workspace was then deleted and reopened in the origin's other
    window, where a reopen would put the row."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    shown = _shown(origin)
    other = _second_window(origin, "reopened-into")
    window = None
    try:
        workspace = assert_ok(origin.request("workspace.new", name="travels", window=shown["id"]))["id"]
        closed, kept = (
            assert_ok(origin.request("session.new", name=name, workspace=workspace, window=shown["id"]))["id"]
            for name in ("closed-first", "kept")
        )
        entry = assert_ok(origin.request("session.close", closed))["recentID"]
        assert_ok(origin.request("workspace.delete", workspace, window=shown["id"]))
        (deleted,) = [
            item["id"] for item in assert_ok(origin.request("recent.list"))["recent"] if item["title"] == "travels"
        ]
        assert_ok(origin.request("recent.open", deleted, window=other))
        assert kept in session_ids(assert_ok(origin.request("tree", window=other)))

        window = _open(viewer, originWindow=shown["id"])
        assert_error(
            ssh_bound_request(viewer, "recent.open", entry, window=window),
            "the entry's workspace or parent session is in another window; reopen it from that window",
        )
        assert any(item["id"] == entry for item in assert_ok(origin.request("recent.list"))["recent"])
        assert closed not in session_ids(assert_ok(origin.request("tree", window=shown["id"])))
        assert closed not in session_ids(assert_ok(origin.request("tree", window=other)))
    finally:
        if window:
            assert_ok(viewer.request("window.close", window))
        _gone(origin, other)
        assert_ok(origin.request("recent.clear"))
