"""The commands, fields and refusals upstream added from v0.43.0 to v0.45.0, as an app with windows answers them with
no second machine: what each new command checks before it acts, what a local session and the tree carry, and the
close receipts `session.undo` takes. Each feature task of the v0.45.0 sync builds the rest of its command's cases
beside these. The module shares one instance; every test builds the sessions it needs."""

import pytest
from agterm_conformance.match import (
    assert_absent,
    assert_error,
    assert_ok,
    assert_subset,
    find_session,
    session_ids,
    sessions,
    workspaces,
)
from agterm_conformance.ported_ahead import ported_ahead

NEVER_ISSUED = "6F1F3F0E-4A3B-4C58-9D0E-0D6F3C1F2A10"


def _new(ctl, **args):
    sid = assert_ok(ctl.request("session.new", **args))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _companion(ctl, parent):
    return assert_ok(ctl.request("session.companion.new", parent, noSelect=True))["id"]


def _close(ctl, *sids):
    for sid in sids:
        if sid in session_ids(ctl.tree()):
            assert_ok(ctl.request("session.close", sid))


# -- session.terminate


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.terminate", "field:result.closed")
def test_terminate_closes_a_session_that_runs_here(ctl):
    """Only a row attached from another host ends there; any other session closes as `session.close` would."""
    sid = _new(ctl)
    assert_subset(assert_ok(ctl.request("session.terminate", sid)), {"id": sid, "closed": [sid]})
    assert sid not in session_ids(ctl.tree())


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.terminate")
def test_terminate_requires_a_target(ctl):
    assert_error(ctl.request("session.terminate", targets=[]), "session.terminate requires at least one --target")


# -- session.undo and the close receipts


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.close", "session.undo", "field:result.undoID", "field:result.recentID")
def test_an_undoable_close_names_its_undo_which_brings_the_session_back(ctl):
    sid = _new(ctl)
    receipt = assert_ok(ctl.request("session.close", sid, undoable=True))
    assert_subset(receipt, {"id": sid, "undoable": True, "closed": [sid]})
    assert isinstance(receipt["undoID"], str) and receipt["undoID"], receipt
    assert isinstance(receipt["recentID"], str) and receipt["recentID"], receipt
    assert sid not in session_ids(ctl.tree())

    assert assert_ok(ctl.request("session.undo", receipt["undoID"])) == {"id": receipt["undoID"]}
    assert sid in session_ids(ctl.tree())
    # an undo is taken once
    assert_error(ctl.request("session.undo", receipt["undoID"]), "the close is no longer undoable")
    _close(ctl, sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.close", "field:result.recentID", "recent.list")
def test_a_plain_close_names_the_recent_closed_entry_it_wrote(ctl):
    sid = _new(ctl)
    receipt = assert_ok(ctl.request("session.close", sid))
    assert_absent(receipt, "undoID", "undoable")
    (entry,) = [item for item in assert_ok(ctl.request("recent.list"))["recent"] if item["sessionIDs"] == [sid]]
    assert receipt["recentID"] == entry["id"], receipt


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.undo")
@pytest.mark.parametrize(
    ("target", "error"),
    [
        pytest.param(None, "session.undo requires --target with the undo id a close answered", id="no-target"),
        pytest.param("active", "session.undo requires --target with the undo id a close answered", id="active"),
        pytest.param("zzz", "invalid undo id: zzz", id="not-an-id"),
        pytest.param(NEVER_ISSUED, "the close is no longer undoable", id="never-issued"),
    ],
)
def test_undo_refuses_an_id_it_does_not_hold(ctl, target, error):
    before = session_ids(ctl.tree())
    assert_error(ctl.request("session.undo", target), error)
    assert session_ids(ctl.tree()) == before


# -- session.remote.new


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.remote.new")
@pytest.mark.parametrize(
    ("target", "args", "error"),
    [
        pytest.param(None, {}, "session.remote.new requires a host", id="no-host"),
        pytest.param(None, {"host": "  "}, "session.remote.new requires a host", id="blank-host"),
        pytest.param(None, {"host": "-oProxyCommand=x"}, "session.remote.new: not a host ssh can be given",
                     id="option-host"),
        pytest.param(
            "active", {"host": "buildbox"},
            "a remote session takes no target, workspace id or placement: it lands in the window's current workspace",
            id="target",
        ),
        pytest.param(
            None, {"host": "buildbox", "after": "active"},
            "a remote session takes no target, workspace id or placement: it lands in the window's current workspace",
            id="placement",
        ),
        pytest.param(None, {"host": "buildbox", "name": "n"},
                     "a remote session takes no --wait, --name, --no-select or tint", id="name"),
        pytest.param(None, {"host": "buildbox", "workspaceName": "  "}, "workspace name must not be blank",
                     id="blank-workspace-name"),
    ],
)
def test_remote_new_checks_its_arguments_before_any_ssh(ctl, target, args, error):
    before = session_ids(ctl.tree())
    assert_error(ctl.request("session.remote.new", target, **args), error)
    assert session_ids(ctl.tree()) == before


# -- session.companion.move and session.companion.promote


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.companion.move", "field:tree.session.parent")
def test_a_companion_moves_under_another_session(ctl):
    first, second = _new(ctl), _new(ctl)
    companion = _companion(ctl, first)
    try:
        assert_ok(ctl.request("session.companion.move", companion, parent=second))
        assert find_session(ctl.tree(), companion)["parent"] == second
    finally:
        _close(ctl, first, second)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.companion.move")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        pytest.param({}, "session.companion.move needs a parent", id="no-parent"),
        pytest.param({"parent": "  "}, "session.companion.move needs a parent", id="blank-parent"),
        pytest.param({"parent": "PARENT", "to": "up"},
                     "session.companion.move takes no workspace, --to, --after or --before", id="to"),
        pytest.param({"parent": "PARENT", "targets": ["COMPANION"]},
                     "session.companion.move moves one session, named by target", id="batch"),
        pytest.param({"parent": "PARENT", "index": -1}, "index must be 0 or more", id="negative-index"),
    ],
)
def test_a_companion_move_checks_its_arguments_first(ctl, args, error):
    parent = _new(ctl)
    companion = _companion(ctl, parent)
    words = {"PARENT": parent, "COMPANION": companion}
    args = {key: [words.get(item, item) for item in value] if isinstance(value, list) else words.get(value, value)
            for key, value in args.items()}
    try:
        assert_error(ctl.request("session.companion.move", companion, **args), error)
        assert find_session(ctl.tree(), companion)["parent"] == parent
    finally:
        _close(ctl, parent)


def _companions_of(ctl, parent):
    return [node["id"] for node in sessions(ctl.tree()) if node.get("parent") == parent]


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.companion.move", "field:tree.session.parent")
def test_a_companion_moves_under_a_folded_parent_at_its_index_and_answers_with_both(ctl):
    parent, destination = _new(ctl), _new(ctl)
    first, second = _companion(ctl, parent), _companion(ctl, parent)
    resident = _companion(ctl, destination)
    try:
        assert_ok(ctl.request("session.collapse", destination))
        result = assert_ok(ctl.request("session.companion.move", second, parent=destination[:8], index=0))
        assert_subset(result, {"id": second, "parent": destination})
        assert _companions_of(ctl, destination) == [second, resident]
        assert _companions_of(ctl, parent) == [first]
    finally:
        _close(ctl, parent, destination)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.companion.move")
def test_a_companion_moves_under_a_session_of_another_workspace(ctl):
    parent = _new(ctl)
    companion = _companion(ctl, parent)
    other = assert_ok(ctl.request("workspace.new", name="elsewhere"))["id"]
    destination = _new(ctl, workspace=other)
    try:
        assert_ok(ctl.request("session.companion.move", companion, parent=destination))
        assert session_ids(ctl.tree(), other) == [destination, companion]
        assert find_session(ctl.tree(), companion)["parent"] == destination
    finally:
        _close(ctl, parent, destination)
        assert_ok(ctl.request("workspace.delete", other))


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.companion.move")
def test_a_companion_move_refuses_a_companion_parent_and_an_unknown_one(ctl):
    parent = _new(ctl)
    first, second = _companion(ctl, parent), _companion(ctl, parent)
    try:
        assert_error(
            ctl.request("session.companion.move", first, parent=second),
            "the new parent must be a top-level session",
        )
        assert_error(ctl.request("session.companion.move", first, parent=NEVER_ISSUED))
        assert _companions_of(ctl, parent) == [first, second]
    finally:
        _close(ctl, parent)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("session.companion.promote", "field:tree.session.parent")
def test_a_companion_is_promoted_to_a_top_level_session(ctl):
    parent = _new(ctl)
    companion = _companion(ctl, parent)
    try:
        assert_ok(ctl.request("session.companion.promote", companion))
        assert_absent(find_session(ctl.tree(), companion), "parent")
    finally:
        _close(ctl, parent, companion)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("session.companion.promote")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        pytest.param({"parent": "p"}, "session.companion.promote takes no --parent, --index or --to", id="parent"),
        pytest.param({"index": 0}, "session.companion.promote takes no --parent, --index or --to", id="index"),
        pytest.param({"to": "up"}, "session.companion.promote takes no --parent, --index or --to", id="to"),
        pytest.param({"after": "a", "before": "b"},
                     "session.companion.promote takes one of a workspace, --after or --before", id="two-placements"),
    ],
)
def test_a_promotion_checks_its_arguments_first(ctl, args, error):
    parent = _new(ctl)
    companion = _companion(ctl, parent)
    try:
        assert_error(ctl.request("session.companion.promote", companion, **args), error)
        assert find_session(ctl.tree(), companion)["parent"] == parent
    finally:
        _close(ctl, parent)


def _group_workspace(ctl, name):
    """A workspace of its own holding top-level sessions first and second, and companion of first."""
    wid = assert_ok(ctl.request("workspace.new", name=name))["id"]
    first, second = _new(ctl, workspace=wid), _new(ctl, workspace=wid)
    return wid, first, second, _companion(ctl, first)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("session.companion.promote", "field:tree.session.parent")
@pytest.mark.parametrize(
    ("placement", "order"),
    [
        pytest.param({}, ["first", "companion", "second"], id="after-its-group"),
        pytest.param({"after": "second"}, ["first", "second", "companion"], id="after-an-anchor"),
        pytest.param({"before": "first"}, ["companion", "first", "second"], id="before-an-anchor"),
        pytest.param({"workspace": "wid"}, ["first", "second", "companion"], id="in-a-workspace"),
    ],
)
def test_a_promoted_companion_lands_where_its_placement_says(ctl, placement, order):
    """Upstream's `companionPromoteRoutesItsPlacement`: with no placement right after its former group, else beside
    the anchor's whole group or appended to the workspace; the answer is its id."""
    wid, first, second, companion = _group_workspace(ctl, "promote-placement")
    ids = {"wid": wid, "first": first, "second": second, "companion": companion}
    try:
        args = {key: ids[value] for key, value in placement.items()}
        result = assert_ok(ctl.request("session.companion.promote", companion, **args))
        assert result["id"] == companion
        tree = ctl.tree()
        assert_absent(find_session(tree, companion), "parent")
        assert session_ids(tree, wid) == [ids[name] for name in order]
    finally:
        ctl.request("workspace.delete", wid)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("session.companion.promote")
def test_a_promotion_refuses_a_top_level_target_and_its_own_anchor(ctl):
    wid, first, second, companion = _group_workspace(ctl, "promote-refusals")
    try:
        assert_error(ctl.request("session.companion.promote", first), "not a companion")
        assert_error(ctl.request("session.companion.promote", companion, after=companion),
                     "a session cannot be placed beside itself")
        assert_error(ctl.request("session.companion.promote", companion, workspace=NEVER_ISSUED))
        tree = ctl.tree()
        assert session_ids(tree, wid) == [first, companion, second]
        assert find_session(tree, companion)["parent"] == first
    finally:
        ctl.request("workspace.delete", wid)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("session.companion.move", "field:tree.session.parent")
def test_a_top_level_session_moves_under_another_with_its_companions(ctl):
    """Upstream's `testMoveCompanionTakesATopLevelSessionWithItsCompanions`: the session and its companions all join
    the new parent's group, after its own companions."""
    wid, first, second, companion = _group_workspace(ctl, "nest-top-level")
    resident = _companion(ctl, second)
    try:
        result = assert_ok(ctl.request("session.companion.move", first, parent=second))
        assert_subset(result, {"id": first, "parent": second})
        tree = ctl.tree()
        assert session_ids(tree, wid) == [second, resident, first, companion]
        assert _companions_of(ctl, second) == [resident, first, companion]
    finally:
        ctl.request("workspace.delete", wid)


# -- the surface commands


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.paste.text")
@pytest.mark.parametrize("args", [{}, {"text": ""}], ids=["no-text", "empty-text"])
def test_a_text_paste_requires_its_text(ctl, args):
    assert_error(ctl.request("session.paste.text", "active", **args), "session.paste.text requires text")


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.overlay.files")
@pytest.mark.parametrize("args", [{}, {"to": ""}], ids=["no-to", "empty-to"])
def test_a_file_jump_requires_its_file(ctl, args):
    assert_error(ctl.request("session.overlay.files", "active", **args),
                 "session.overlay.files requires to, a file number or path")


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.overlay.expand")
def test_an_expand_refuses_an_unknown_mode(ctl):
    assert_error(ctl.request("session.overlay.expand", "active", mode="maybe"), "invalid overlay expand mode: maybe")


# -- update.check, live.kill.pane and version


@pytest.mark.since("0.43.0")
@pytest.mark.covers("update.check")
@pytest.mark.parametrize(("target", "args"), [("active", {}), (None, {"window": "active"})], ids=["target", "window"])
def test_an_update_check_takes_no_target_or_window(ctl, target, args):
    """App-wide: nothing reaches the update feed."""
    assert_error(ctl.request("update.check", target, **args), "update.check takes no target or --window")


@pytest.mark.since("0.43.0")
@pytest.mark.requires("own-updater", reason="upstream's release bundle carries a Sparkle feed")
@pytest.mark.covers("update.check", "version")
def test_a_build_without_an_update_feed_refuses_the_check_and_reports_no_schedule(ctl):
    """The suite's build updates nothing: the check is refused before any feed is asked, and `version` carries no
    `updates`."""
    assert_error(ctl.request("update.check"), "update checks are off: this build has no update feed")
    result = assert_ok(ctl.request("version"))
    assert "app" in result, result
    assert_absent(result, "updates")


@pytest.mark.since("0.43.0")
@pytest.mark.covers("live.kill.pane")
@pytest.mark.parametrize(
    ("target", "args", "reason"),
    [
        pytest.param(None, {"pane": "left", "force": True, "paneID": "T"}, "requires an explicit --target",
                     id="no-target"),
        pytest.param("SID", {"force": True, "paneID": "T"}, "requires --pane left|right", id="no-pane"),
        pytest.param("SID", {"pane": "left", "paneID": "T"}, "requires --force", id="no-force"),
        pytest.param("SID", {"pane": "left", "force": True}, "requires --pane-id", id="no-pane-id"),
        pytest.param("SID", {"pane": "left", "force": True, "paneID": "  "}, "requires --pane-id", id="blank-pane-id"),
    ],
)
def test_a_pinned_kill_checks_its_arguments_before_any_host(ctl, target, args, reason):
    """`live.kill` pinned to a pane token: its own verb, whose refusals name it."""
    sid = _new(ctl)
    command = ctl.vocabulary.command("live.kill.pane")
    try:
        assert_error(ctl.request(command, sid if target == "SID" else target, **args), f"{command} {reason}")
        assert find_session(ctl.tree(), sid)["realized"] is True
    finally:
        _close(ctl, sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("version", "field:result.macCatalog")
def test_an_app_with_windows_advertises_the_catalog_it_serves_apart_from_versions(ctl):
    """`macCatalog` sits apart from `versions`, so a viewer that predates desktop origins still reads one as an origin
    it cannot open."""
    result = assert_ok(ctl.request("version"))
    assert "versions" not in result, result
    served = result["macCatalog"]
    assert served["server"] == result["app"]["version"], served
    assert isinstance(served["protocol"], int) and isinstance(served["catalog"], int), served


# -- the tree


@pytest.mark.since("0.44.0")
@pytest.mark.covers("tree", "field:tree.workspace.root")
def test_the_top_level_sessions_are_the_last_workspace_node(ctl):
    *named, root = workspaces(ctl.tree())
    assert_subset(root, {"name": "", "root": True})
    for node in named:
        assert_absent(node, "root")


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.status", "field:tree.session.activePanes")
def test_active_panes_name_the_panes_still_reporting_active(ctl):
    sid = _new(ctl)
    try:
        assert find_session(ctl.tree(), sid)["activePanes"] == []
        assert_ok(ctl.request("session.status", sid, status="active", pane="left"))
        assert find_session(ctl.tree(), sid)["activePanes"] == ["left"]
    finally:
        _close(ctl, sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.status", "field:tree.session.activePanes")
def test_a_split_session_stays_active_while_either_pane_works(ctl):
    """One pane's turn end leaves the row on the other pane's work (#1016)."""
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.split", sid, mode="on"))
        assert_ok(ctl.request("session.status", sid, status="active", pane="left"))
        assert_ok(ctl.request("session.status", sid, status="active", pane="right"))
        assert_ok(ctl.request("session.status", sid, status="completed", pane="right"))
        node = find_session(ctl.tree(), sid)
        assert_subset(node, {"status": "active", "statusPane": "left", "activePanes": ["left"]})
        assert_ok(ctl.request("session.status", sid, status="completed", pane="left"))
        node = find_session(ctl.tree(), sid)
        assert_subset(node, {"status": "completed", "statusPane": "left", "activePanes": []})
    finally:
        _close(ctl, sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.status", "field:tree.session.activePanes")
def test_a_write_under_another_panes_block_is_accepted_and_keeps_the_block(ctl):
    """The `blocked status owned by pane` refusal is gone: the other pane's write counts as its work (#1016)."""
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.split", sid, mode="on"))
        assert_ok(ctl.request("session.status", sid, status="blocked", pane="left"))
        changed = find_session(ctl.tree(), sid)["statusChangedAt"]
        assert assert_ok(ctl.request("session.status", sid, status="active", pane="right"))["id"] == sid
        node = find_session(ctl.tree(), sid)
        assert_subset(node, {"status": "blocked", "statusPane": "left", "activePanes": ["right"]})
        assert node["statusChangedAt"] == changed
        assert_ok(ctl.request("session.status", sid, status="idle", pane="left"))
        assert_subset(find_session(ctl.tree(), sid), {"status": "active", "statusPane": "right", "activePanes": ["right"]})
    finally:
        _close(ctl, sid)


@pytest.mark.since("0.44.0")
@pytest.mark.covers(
    "window.list",
    "field:tree.catalogViewers",
    "field:window.catalogViewers",
    "field:tree.session.scratchPaneID",
    "field:tree.session.scratchPendingMessages",
    "field:tree.session.followsCompanions",
)
def test_a_window_no_viewer_mirrors_and_its_own_sessions_carry_no_origin_fields(ctl):
    """A viewer count, a server scratch's mail and an attached row's companion list are each reported only when there
    is one: a window no other machine mirrors, and a session that runs here, omit them. The plan's Tasks 6, 13, 20
    and 31 add the cases where each field is set."""
    sid = _new(ctl)
    try:
        tree = ctl.tree()
        assert_absent(tree["tree"], "catalogViewers")
        assert_absent(find_session(tree, sid), "scratchPaneID", "scratchPendingMessages", "followsCompanions")
        for window in assert_ok(ctl.request("window.list"))["windows"]:
            assert_absent(window, "catalogViewers")
    finally:
        _close(ctl, sid)


# -- ported ahead of the level: the companion moves and promotions, the expand refusal and update.check, each below its
# own level (0.43.0 or 0.44.0)

test_a_companion_moves_under_another_session_below_the_level = ported_ahead(
    test_a_companion_moves_under_another_session
)
test_a_companion_move_checks_its_arguments_first_below_the_level = ported_ahead(
    test_a_companion_move_checks_its_arguments_first
)
test_a_companion_moves_under_a_folded_parent_below_the_level = ported_ahead(
    test_a_companion_moves_under_a_folded_parent_at_its_index_and_answers_with_both
)
test_a_companion_moves_under_a_session_of_another_workspace_below_the_level = ported_ahead(
    test_a_companion_moves_under_a_session_of_another_workspace
)
test_a_companion_move_refuses_a_companion_parent_and_an_unknown_one_below_the_level = ported_ahead(
    test_a_companion_move_refuses_a_companion_parent_and_an_unknown_one
)
test_a_companion_is_promoted_to_a_top_level_session_below_the_level = ported_ahead(
    test_a_companion_is_promoted_to_a_top_level_session
)
test_a_promotion_checks_its_arguments_first_below_the_level = ported_ahead(test_a_promotion_checks_its_arguments_first)
test_a_promoted_companion_lands_where_its_placement_says_below_the_level = ported_ahead(
    test_a_promoted_companion_lands_where_its_placement_says
)
test_a_promotion_refuses_a_top_level_target_and_its_own_anchor_below_the_level = ported_ahead(
    test_a_promotion_refuses_a_top_level_target_and_its_own_anchor
)
test_a_top_level_session_moves_under_another_with_its_companions_below_the_level = ported_ahead(
    test_a_top_level_session_moves_under_another_with_its_companions
)
test_active_panes_name_the_panes_still_reporting_active_below_the_level = ported_ahead(
    test_active_panes_name_the_panes_still_reporting_active
)
test_a_split_session_stays_active_while_either_pane_works_below_the_level = ported_ahead(
    test_a_split_session_stays_active_while_either_pane_works
)
test_a_write_under_another_panes_block_is_accepted_and_keeps_the_block_below_the_level = ported_ahead(
    test_a_write_under_another_panes_block_is_accepted_and_keeps_the_block
)
test_an_expand_refuses_an_unknown_mode_below_the_level = ported_ahead(test_an_expand_refuses_an_unknown_mode)
test_an_update_check_takes_no_target_or_window_below_the_level = ported_ahead(
    test_an_update_check_takes_no_target_or_window
)
test_a_build_without_an_update_feed_refuses_the_check_below_the_level = ported_ahead(
    test_a_build_without_an_update_feed_refuses_the_check_and_reports_no_schedule
)
