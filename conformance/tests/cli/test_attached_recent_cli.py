"""`ngtermctl recent list` and `recent open` on the entry of a row attached from another machine (upstream's #999,
`ControlServer+AttachedRecent`): the list prints it as kind `remote` with its host, and the open shows the session
here again in its old workspace and position, also after a terminate, once the origin reopened it."""

from typing import Any

import pytest
from agterm_conformance.match import assert_ok, session_ids, sessions, workspaces
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0
HEADLESS = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)
TERMINATED = pytest.param(
    True,
    id="terminated",
    marks=pytest.mark.upstream_bug(
        "attached-terminate-loses-to-ended",
        reason="the origin's `ended` frame comes before the ssh reply of `session close` (`runTerminate`, "
        "ControlServer+AttachedForward.swift); `remoteSessionEnded` (AppStore+RemoteLayout.swift) marks the row "
        "origin-ended, so `recordRemoteClosed` (AppStore+RecentClosed.swift) writes no remote Recent Closed entry; "
        "upstream's ControlServerAttachedForwardTests expect the entry",
    ),
)


def _cli(adapter: Any, viewer: Ctl) -> Cli:
    return Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)


def _origin_session(origin, name):
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    return sid


def _place(viewer, local):
    """The workspace id and the index in it of row `local`."""
    for workspace in workspaces(viewer.tree()):
        ids = [session["id"] for session in workspace["sessions"]]
        if local in ids:
            return workspace["id"], ids.index(local)
    raise AssertionError(f"no row {local}")


def _attached_between(viewer, remote_origin, sid, name):
    """Attaches `sid` into a new workspace of the viewer between two local sessions; the row and its place."""
    workspace = assert_ok(viewer.request("workspace.new", name=f"{name}-place"))["id"]
    first = assert_ok(viewer.request("session.new", workspace=workspace, name=f"{name}-before"))["id"]
    viewer.wait_mounted(first, "left")
    attached = ssh_bound_request(viewer, viewer.vocabulary.command("live.attach"), sid, host=remote_origin.host)
    local = assert_ok(attached)["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    assert_ok(viewer.request("session.new", workspace=workspace, name=f"{name}-after"))
    place = _place(viewer, local)
    assert place[0] == workspace, place
    return local, place


def _shown(viewer, sid):
    return [node["id"] for node in sessions(viewer.tree()) if node.get("remoteSessionID") == sid]


def _close_if_open(ctl, *ids):
    for sid in ids:
        if sid in session_ids(ctl.tree()):
            assert_ok(ctl.request("session.close", sid))


@pytest.mark.parametrize("terminated", [pytest.param(False, id="closed"), TERMINATED])
@pytest.mark.parametrize("remote_origin", ["instance", HEADLESS], indirect=True)
@pytest.mark.covers("cli:recent list", "cli:recent open")
def test_recent_list_prints_an_attached_rows_entry_and_recent_open_puts_it_back_in_place(
    adapter, remote_origin, remote_viewer, terminated
):
    origin, viewer, cli = Ctl(remote_origin.instance), remote_viewer, _cli(adapter, remote_viewer)
    name = f"cli-{remote_origin.kind}-{'terminated' if terminated else 'closed'}"
    sid = _origin_session(origin, name)
    local, place = _attached_between(viewer, remote_origin, sid, name)
    shown = []
    try:
        if terminated:
            assert_ok(ssh_bound_request(viewer, "session.terminate", local))
            origin.wait_tree(lambda tree: sid not in session_ids(tree), timeout=OVER_SSH)
        else:
            assert_ok(viewer.request("session.close", local))
        entries = [item for item in assert_ok(viewer.request("recent.list"))["recent"] if item["sessionIDs"] == [sid]]
        assert len(entries) == 1, entries
        (entry,) = entries

        listing = cli("recent", "list")
        assert listing.returncode == 0, listing
        assert f"{entry['id']}  remote  {name} ({remote_origin.host})\n" in listing.stdout, listing.stdout

        opened = cli("recent", "open", entry["id"], timeout=2 * OVER_SSH)
        assert opened.returncode == 0, opened
        assert opened.stdout == f"reopened remote {name}\n", opened.stdout
        origin.wait_tree(lambda tree: sid in session_ids(tree), timeout=OVER_SSH)
        (row,) = wait_until(lambda: _shown(viewer, sid) or None, timeout=OVER_SSH)
        shown = [row]
        viewer.wait_mounted(row, "left", timeout=OVER_SSH)
        assert _place(viewer, row) == place
        assert entry["id"] not in cli("recent", "list").stdout
    finally:
        _close_if_open(viewer, local, *shown)
        _close_if_open(origin, sid)
