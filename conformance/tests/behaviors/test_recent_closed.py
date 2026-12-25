"""Open Recent entries a launch reads from `recent-closed.json`. Each test starts its own instance through the `launch`
fixture, writes the list into its state directory and relaunches it on that list."""

import json
import time
import uuid

import pytest
from agterm_conformance.client import NoResponse
from agterm_conformance.match import (
    assert_error,
    assert_ok,
    assert_subset,
    find_session,
    named_workspaces,
    session_ids,
    workspaces,
)

COMPANION_WITHOUT_PARENT = "parent session is not open or in Recent Closed"
UNREADABLE_PAGE = "the saved page names no file or http(s) URL this version can open"
UNOPENABLE_URL = "ftp://127.0.0.1/saved"
UNREADABLE_IN_BROWSER = "the saved page could not be read"


def _id():
    return str(uuid.uuid4()).upper()


@pytest.mark.since("0.39.1")
@pytest.mark.covers("recent.open", "recent.list")
def test_a_companion_whose_parent_is_nowhere_is_refused_by_name(launch):
    ctl = launch()
    entry = _id()
    snapshot = {"id": _id(), "customName": "logs", "cwd": "/tmp", "parentID": _id()}
    place = {"workspaceID": _id(), "workspaceName": "gone", "workspaceIndex": 0, "sessionIndex": 0}
    item = {"id": entry, "kind": "session", "title": "logs", "closedAt": 0, "session": {**place, "snapshot": snapshot}}
    (ctl.instance.state_dir / "recent-closed.json").write_text(json.dumps({"version": 1, "items": [item]}))
    ctl = launch.relaunch(ctl)
    (listed,) = assert_ok(ctl.request("recent.list"))["recent"]
    assert listed["id"] == entry

    # the companion's parent is neither open nor held by another entry, so nothing can take it in
    assert_error(ctl.request("recent.open", entry), COMPANION_WITHOUT_PARENT)

    assert [item["id"] for item in assert_ok(ctl.request("recent.list"))["recent"]] == [entry]
    assert snapshot["id"] not in session_ids(ctl.tree())


# the saved page in both builds' snapshot formats, as each ignores the other's keys: upstream's one `page` descriptor, the
# Rust build's `content` and `pages` list
SAVED_PAGE = {
    "page": {"url": UNOPENABLE_URL},
    "content": "page",
    "pages": [{"slot": "session", "source": {"kind": "url", "url": UNOPENABLE_URL}}],
}


@pytest.mark.since("0.42.0")
@pytest.mark.covers("recent.open", "field:tree.session.content")
def test_a_page_session_whose_saved_page_this_build_cannot_open_reopens_as_a_page_row(launch):
    ctl = launch()
    entry, row = _id(), _id()
    snapshot = {"id": row, "customName": "docs", "cwd": "/tmp", **SAVED_PAGE}
    place = {"workspaceID": _id(), "workspaceName": "gone", "workspaceIndex": 0, "sessionIndex": 0}
    item = {"id": entry, "kind": "session", "title": "docs", "closedAt": 0, "session": {**place, "snapshot": snapshot}}
    (ctl.instance.state_dir / "recent-closed.json").write_text(json.dumps({"version": 1, "items": [item]}))
    ctl = launch.relaunch(ctl)

    assert_ok(ctl.request("recent.open", entry))
    # a page row, never a terminal, that shows the reason as its failed page
    tree = ctl.wait_tree(lambda tree: find_session(tree, row).get("htmlOverlays"))
    node = find_session(tree, row)
    assert_subset(node, {"name": "docs", "content": "page", "overlay": True, "realized": False})
    (shown,) = node["htmlOverlays"]
    assert_subset(shown, {"state": "failed", "error": UNREADABLE_PAGE})

    # it loads nothing on a reload and fails again with its reason
    for args in ({"current": True}, {}):
        assert assert_ok(ctl.request("session.overlay.reload", row, **args))["id"] == row
        time.sleep(1)
        (shown,) = find_session(ctl.tree(), row)["htmlOverlays"]
        assert_subset(shown, {"state": "failed", "error": UNREADABLE_PAGE})
    # its navigation answers as a page's does, with nothing to hand a browser or a file manager
    assert_error(ctl.request("session.overlay.navigate", row, to="back"), "no page to go back to")
    assert_error(ctl.request("session.overlay.navigate", row, to="browser"), UNREADABLE_IN_BROWSER)
    assert_error(ctl.request("session.overlay.navigate", row, to="finder"), "show in Finder requires a file page")


def _saved(name, **fields):
    return {"id": _id(), "customName": name, "cwd": "/tmp", **fields}


def _workspace_entry(sessions, *, selected=None, member=None, workspace=None):
    snapshot = {"id": workspace or _id(), "name": "project", "sessions": sessions}
    closed = {"snapshot": snapshot, "selectedSessionID": selected, "focusMember": member}
    kept = {key: value for key, value in closed.items() if value is not None}
    return {"id": _id(), "kind": "workspace", "title": "project", "closedAt": 0, "workspace": kept}


def _relaunched_on(launch, ctl, items):
    def write():
        (ctl.instance.state_dir / "recent-closed.json").write_text(json.dumps({"version": 1, "items": items}))

    return launch.relaunch(ctl, between=write)


def _workspace(tree, wid):
    return next((node for node in workspaces(tree) if node["id"] == wid), None)


def _recent_ids(ctl):
    return [item["id"] for item in assert_ok(ctl.request("recent.list"))["recent"]]


@pytest.mark.covers("recent.open", "recent.list", "field:tree.workspace.focused")
def test_a_closed_workspace_reopens_at_the_end_with_its_sessions_selection_and_focus(launch):
    ctl = launch()
    first, second = _saved("first"), _saved("second", flagged=True)
    entry = _workspace_entry([first, second], selected=second["id"], member=True)
    ctl = _relaunched_on(launch, ctl, [entry])
    before = [node["id"] for node in named_workspaces(ctl.tree())]

    assert_ok(ctl.request("recent.open", entry["id"]))

    tree = ctl.tree()
    reopened = entry["workspace"]["snapshot"]["id"]
    assert [node["id"] for node in named_workspaces(tree)] == [*before, reopened]
    node = _workspace(tree, reopened)
    assert (node["name"], node["focused"], node["active"]) == ("project", True, True)
    assert [session["id"] for session in node["sessions"]] == [first["id"], second["id"]]
    assert find_session(tree, second["id"])["active"] is True
    assert tree["tree"]["flaggedOrder"] == [second["id"]]
    assert _recent_ids(ctl) == []


@pytest.mark.covers("recent.open", "recent.list")
def test_a_closed_workspace_merges_what_is_missing_into_the_one_that_is_open(launch):
    ctl = launch()
    (workspace,) = [node["id"] for node in workspaces(ctl.tree()) if node["sessions"]]
    (present,) = session_ids(ctl.tree())
    missing = _saved("missing")
    entry = _workspace_entry([{**_saved("present"), "id": present}, missing], member=True, workspace=workspace)
    ctl = _relaunched_on(launch, ctl, [entry])

    assert_ok(ctl.request("recent.open", entry["id"]))

    tree = ctl.tree()
    node = _workspace(tree, workspace)
    assert [session["id"] for session in node["sessions"]] == [present, missing["id"]]
    assert node["focused"] is True
    # the entry names no selection, so the workspace's first session takes it
    assert find_session(tree, present)["active"] is True
    assert _recent_ids(ctl) == []


@pytest.mark.covers("recent.open", "recent.list")
def test_a_closed_workspace_whose_sessions_live_elsewhere_selects_one_and_rebuilds_the_rest(launch):
    ctl = launch()
    (present,) = session_ids(ctl.tree())
    moved = {**_saved("moved"), "id": present}
    missing = _saved("missing")
    placed, partly = _workspace_entry([moved]), _workspace_entry([moved, missing])
    ctl = _relaunched_on(launch, ctl, [placed, partly])
    other = assert_ok(ctl.request("session.new"))["id"]
    assert find_session(ctl.tree(), other)["active"] is True
    count = len(workspaces(ctl.tree()))

    # every session of it is in the tree: one is selected, and no workspace comes back
    assert_ok(ctl.request("recent.open", placed["id"]))
    tree = ctl.tree()
    assert find_session(tree, present)["active"] is True
    assert len(workspaces(tree)) == count

    # only what is missing is rebuilt, in the workspace's own place
    assert_ok(ctl.request("recent.open", partly["id"]))
    tree = ctl.tree()
    node = _workspace(tree, partly["workspace"]["snapshot"]["id"])
    assert [session["id"] for session in node["sessions"]] == [missing["id"]]
    assert session_ids(tree).count(present) == 1
    assert _recent_ids(ctl) == []


def _session_entry(session):
    place = {"workspaceID": _id(), "workspaceName": "gone", "workspaceIndex": 0, "sessionIndex": 0}
    closed = {**place, "snapshot": session}
    return {"id": _id(), "kind": "session", "title": session["customName"], "closedAt": 0, "session": closed}


@pytest.mark.since("0.42.0")
@pytest.mark.covers("recent.open", "recent.list", "field:tree.session.parent")
def test_a_closed_companion_reopens_the_entry_that_holds_its_parent_first(launch):
    """One companion's parent is in a closed workspace. The other's parent was itself a companion when it closed, so the
    reopen walks to the entry of that parent's parent."""
    ctl = launch()
    parent = _saved("parent")
    child = _saved("child", parentID=parent["id"])
    root = _saved("root")
    middle = _saved("middle", parentID=root["id"])
    leaf = _saved("leaf", parentID=middle["id"])
    workspace, *entries = _workspace_entry([parent]), *map(_session_entry, (child, leaf, middle, root))
    ctl = _relaunched_on(launch, ctl, [*entries, workspace])

    assert_ok(ctl.request("recent.open", entries[0]["id"]))
    tree = ctl.tree()
    assert find_session(tree, child["id"])["parent"] == parent["id"]
    assert "parent" not in find_session(tree, parent["id"])

    assert_ok(ctl.request("recent.open", entries[1]["id"]))
    tree = ctl.tree()
    for row in (leaf, middle):
        assert find_session(tree, row["id"])["parent"] == root["id"]
    assert "parent" not in find_session(tree, root["id"])
    assert _recent_ids(ctl) == []


@pytest.mark.since("0.42.0")
@pytest.mark.upstream_bug(
    "reopen-of-a-parent-loop-ends-the-app",
    reason="reopenRecentClosedUnrecorded (WindowLibrary+RecentClosed.swift) reopens the entry of a companion's parent "
    "first and marks no entry as visited, so two entries that name each other recurse until the app's stack ends",
)
@pytest.mark.covers("recent.open", "recent.list")
def test_two_closed_companions_that_name_each_other_as_parent_are_refused_by_name(launch):
    ctl = launch()
    one, other = _saved("one"), _saved("other")
    one["parentID"], other["parentID"] = other["id"], one["id"]
    loop = [_session_entry(one), _session_entry(other)]
    ctl = _relaunched_on(launch, ctl, loop)

    try:
        refused = ctl.request("recent.open", loop[0]["id"])
    except NoResponse as ended:
        raise AssertionError(f"the app gave no answer: {ended}") from ended
    assert_error(refused, COMPANION_WITHOUT_PARENT)
    assert _recent_ids(ctl) == [entry["id"] for entry in loop]


@pytest.mark.since("0.47.0")
@pytest.mark.covers("recent.open", "field:tree.session.parent")
@pytest.mark.parametrize("target", ["new-workspace", "open-workspace", "session"])
def test_a_close_of_a_reopened_row_leaves_the_companion_of_another_row_open(launch, target):
    """An entry holds a companion after a row that is not its parent, and the parent is open: the companion joins its
    parent, so a close of the row that came back with it does not end it (#1214)."""
    ctl = launch()
    parent = assert_ok(ctl.request("session.new", name="parent"))["id"]
    home = next(node["id"] for node in workspaces(ctl.tree()) if parent in [row["id"] for row in node["sessions"]])
    row = _saved("row")
    companion = _saved("companion", parentID=parent)
    if target == "session":
        entry = _session_entry(row)
        entry["session"]["companions"] = [companion]
    else:
        entry = _workspace_entry([row, companion], workspace=home if target == "open-workspace" else None)
    ctl = _relaunched_on(launch, ctl, [entry])

    assert_ok(ctl.request("recent.open", entry["id"]))
    tree = ctl.tree()
    rows = [session["id"] for session in _workspace(tree, home)["sessions"]]
    assert rows[rows.index(parent) + 1] == companion["id"]
    assert find_session(tree, companion["id"])["parent"] == parent

    assert_ok(ctl.request("session.close", row["id"]))
    left = session_ids(ctl.tree())
    assert row["id"] not in left
    assert companion["id"] in left


@pytest.mark.since("0.47.0")
@pytest.mark.covers("recent.open", "field:tree.session.parent")
def test_a_reopened_workspace_without_a_selection_selects_its_own_session(launch):
    ctl = launch()
    parent = assert_ok(ctl.request("session.new", name="parent"))["id"]
    companion, orphan = _saved("companion", parentID=parent), _saved("orphan", parentID=_id())
    entry = _workspace_entry([companion, orphan])
    ctl = _relaunched_on(launch, ctl, [entry])

    assert_ok(ctl.request("recent.open", entry["id"]))

    tree = ctl.tree()
    assert find_session(tree, companion["id"])["parent"] == parent
    # its parent is not in the window, so it stands alone in the workspace and takes the selection
    assert "parent" not in find_session(tree, orphan["id"])
    assert find_session(tree, orphan["id"])["active"] is True
