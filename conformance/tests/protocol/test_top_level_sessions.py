"""The top-level sessions (agterm v0.44.0): the window's one root container, stored after the named workspaces. `root`
and the root's id address it where a command places sessions or acts on their group; the workspace-only commands
refuse it. The module shares one instance; every test builds the sessions it needs."""

import pytest
from agterm_conformance.match import (
    assert_absent,
    assert_error,
    assert_ok,
    session_ids,
    window_ids,
    workspace_ids,
    workspaces,
)

pytestmark = pytest.mark.since("0.44.0")

REFUSAL = "top-level sessions are not a workspace"


def _root(ctl):
    *_, root = workspaces(ctl.tree())
    assert root.get("root") is True, root
    return root["id"]


def _new(ctl, **args):
    return assert_ok(ctl.request("session.new", noSelect=True, **args))["id"]


def _root_sessions(ctl):
    return session_ids(ctl.tree(), _root(ctl))


def _shape(tree):
    """What a workspace command could change: each node's identity, name, fold, tint and members, in order."""
    keys = ("id", "name", "root", "collapsed", "tint", "tintOn")
    return [({key: node.get(key) for key in keys}, [s["id"] for s in node["sessions"]]) for node in workspaces(tree)]


def _close(ctl, *sids):
    for sid in sids:
        ctl.request("session.close", sid)


@pytest.mark.covers("session.new", "field:tree.workspace.root")
def test_the_root_target_and_the_roots_id_create_a_top_level_session(ctl):
    by_target = _new(ctl, workspace="root")
    by_id = _new(ctl, workspace=_root(ctl))
    try:
        assert _root_sessions(ctl)[-2:] == [by_target, by_id]
    finally:
        _close(ctl, by_target, by_id)


@pytest.mark.covers("session.move", "field:tree.workspace.root")
def test_session_move_by_the_root_target_takes_one_and_several_sessions(ctl):
    (wid, *_) = workspace_ids(ctl.tree())
    sids = [_new(ctl, workspace=wid) for _ in range(3)]
    try:
        assert assert_ok(ctl.request("session.move", sids[0], workspace="root"))["id"] == sids[0]
        moved = assert_ok(ctl.request("session.move", sids[1], workspace=_root(ctl), targets=sids[1:]))
        assert moved["affected"] == 2, moved
        assert _root_sessions(ctl)[-3:] == sids
        assert not set(sids) & set(session_ids(ctl.tree(), wid))
    finally:
        _close(ctl, *sids)


@pytest.mark.covers("workspace.focus", "workspace.flag", "field:tree.workspace.focused")
def test_workspace_focus_and_flag_take_the_root_by_its_target_and_as_active(ctl):
    top = _new(ctl, workspace="root")
    try:
        assert_ok(ctl.request("session.select", top))
        root = _root(ctl)
        assert assert_ok(ctl.request("workspace.focus", "root", mode="on"))["id"] == root
        tree = ctl.tree()
        assert [node["id"] for node in workspaces(tree) if node.get("focused")] == [root]
        assert tree["tree"]["workspaceFilter"] is True
        assert_ok(ctl.request("workspace.focus", "active", mode="off"))
        assert not [node for node in workspaces(ctl.tree()) if node.get("focused")]

        assert assert_ok(ctl.request("workspace.flag", "active", mode="on"))["id"] == root
        assert all(session["flagged"] for session in workspaces(ctl.tree())[-1]["sessions"])
        assert_ok(ctl.request("workspace.flag", "root", mode="off"))
        assert not any(session["flagged"] for session in workspaces(ctl.tree())[-1]["sessions"])
    finally:
        _close(ctl, top)


@pytest.mark.covers(
    "workspace.select",
    "workspace.rename",
    "workspace.delete",
    "workspace.move",
    "workspace.collapse",
    "workspace.expand",
    "workspace.tint",
    "workspace.detach",
)
@pytest.mark.parametrize("form", ["root", "id", "prefix", "active"])
def test_workspace_only_commands_refuse_the_root(ctl, form):
    top = _new(ctl, workspace="root")
    try:
        assert_ok(ctl.request("session.select", top))
        root = _root(ctl)
        target = {"root": "root", "id": root, "prefix": root[:8], "active": "active"}[form]
        before = ctl.tree()
        for cmd, args in [
            ("workspace.select", {}),
            ("workspace.rename", {"name": "x"}),
            ("workspace.delete", {}),
            ("workspace.move", {"to": "top"}),
            ("workspace.collapse", {}),
            ("workspace.expand", {}),
            ("workspace.tint", {"mode": "set", "tint": "red"}),
            ("workspace.detach", {}),
        ]:
            assert_error(ctl.request(cmd, target, **args), REFUSAL)
        after = ctl.tree()
        assert _shape(after) == _shape(before)
    finally:
        _close(ctl, top)


def _tree(ctl, window):
    return assert_ok(ctl.request("tree", window=window))


def _delete_window(ctl, window):
    if window in window_ids(ctl.request("window.list")):
        assert assert_ok(ctl.request("window.delete", window))["id"] == window


@pytest.mark.covers("recent.list", "recent.open", "field:result.recent")
def test_a_closed_top_level_session_reopens_among_the_top_level_sessions(ctl):
    top = _new(ctl, workspace="root", name="closed-top")
    assert_ok(ctl.request("session.close", top))
    entry = next(item for item in assert_ok(ctl.request("recent.list"))["recent"] if top in item["sessionIDs"])
    assert entry["title"] == "closed-top", entry
    assert_absent(entry, "subtitle")
    try:
        assert_ok(ctl.request("recent.open", entry["id"]))
        assert top in _root_sessions(ctl)
        assert all(top not in session_ids(ctl.tree(), wid) for wid in workspace_ids(ctl.tree()))
    finally:
        _close(ctl, top)


@pytest.mark.covers("window.new", "field:tree.workspace.root")
@pytest.mark.parametrize("at_root", [True, False], ids=["root", "named"])
def test_window_new_starts_where_the_selected_session_lives(ctl, at_root):
    (wid, *_) = workspace_ids(ctl.tree())
    source = _new(ctl, workspace="root" if at_root else wid)
    assert_ok(ctl.request("session.select", source))
    window = assert_ok(ctl.request("window.new"))["id"]
    try:
        tree = assert_ok(ctl.request("tree", window=window))
        *named, root = workspaces(tree)
        assert root.get("root") is True, root
        if at_root:
            assert (named, len(root["sessions"])) == ([], 1), workspaces(tree)
        else:
            assert ([node["name"] for node in named], root["sessions"]) == (["workspace 1"], []), workspaces(tree)
            assert len(named[0]["sessions"]) == 1, named
    finally:
        _delete_window(ctl, window)
        _close(ctl, source)


@pytest.mark.covers("recent.open", "field:tree.workspace.root")
def test_a_top_level_session_of_a_deleted_window_reopens_among_the_top_level_sessions(ctl):
    (home, *_) = window_ids(ctl.request("window.list"))
    window = assert_ok(ctl.request("window.new"))["id"]
    try:
        top = _new(ctl, workspace="root", window=window)
        assert_ok(ctl.request("session.close", top, window=window))
    finally:
        _delete_window(ctl, window)
    entry = next(item for item in assert_ok(ctl.request("recent.list"))["recent"] if top in item["sessionIDs"])
    named_before = workspace_ids(_tree(ctl, home))
    try:
        assert_ok(ctl.request("recent.open", entry["id"], window=home))
        tree = _tree(ctl, home)
        assert top in session_ids(tree, workspaces(tree)[-1]["id"])
        assert workspace_ids(tree) == named_before
    finally:
        _close(ctl, top)
