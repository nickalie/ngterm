"""A companion moved under another top-level session from the sidebar, as a user does it (upstream's #1014 and #1081):
a drag into another group, the companion row menu's Move Under, and the reveal of a selected companion moved under a
folded parent; and a session that becomes a companion and back (#1073): a top-level row dropped on the center of
another nests, a companion dropped on a workspace row or before a top-level row, or picked in Move to, is promoted. The gestures are upstream's `SidebarDropTests` and `WorkspaceSidebarCompanionsTests` cases, read back
through the tree. A companion row is labelled `companion` (test_sidebar_rows.py), so a test finds it by its place
under its parent's row. Every test deletes the workspaces it made."""

import sys
from collections import Counter

import pytest
from agterm_conformance.drivers.base import ElementNotFound
from agterm_conformance.match import assert_ok, find_session, sessions
from agterm_conformance.wait import wait_until

pytestmark = [pytest.mark.since("0.43.0")]

# Upstream's row drags (`ReorderUITests.dragRow`), as test_pointer.py gives them.
ROW_DRAG = {"press_for": 0.7, "duration": 0.4, "hold_for": 0.25, "steps": 12}
LOWER_HALF = (0.5, 0.75)
# A row's top sliver, the gap above it (`ReorderUITests.dragRow(named:toTopOf:)`): the reference's row element is the
# row's text field, whose upper half still lies over the row's own drop target.
TOP_EDGE = (0.5, 0.05)
COMPANION = "companion"


def _workspace(ctl, name):
    return assert_ok(ctl.request("workspace.new", name=name))["id"]


def _top_level(ctl, wid, name):
    sid = assert_ok(ctl.request("session.new", workspace=wid, noSelect=True))["id"]
    assert_ok(ctl.request("session.rename", sid, name=name))
    return sid


def _companion(ctl, parent, name):
    return assert_ok(ctl.request("session.companion.new", parent, name=name, noSelect=True))["id"]


def _companions(tree, parent):
    return [node["id"] for node in sessions(tree) if node.get("parent") == parent]


def _group(ui, parent):
    """The companion rows the sidebar shows under the top-level row `parent`, in order; `None` before that row shows."""
    rows = ui.all("session-row")
    start = next((index for index, row in enumerate(rows) if ui.text(row) == parent), None)
    if start is None:
        return None
    group = []
    for row in rows[start + 1:]:
        if row.name != COMPANION:
            break
        group.append(row)
    return group


def _row(ui, parent):
    return wait_until(lambda: next((row for row in ui.all("session-row") if ui.text(row) == parent), None),
                      timeout=ui.timeout)


def _companion_row(ui, parent, index=0):
    """The `index`th companion row under top-level row `parent`."""
    def shown():
        group = _group(ui, parent)
        return group[index] if group is not None and len(group) > index else None

    return wait_until(shown, timeout=ui.timeout)


def _shown(ui, parent, count):
    wait_until(lambda: (group := _group(ui, parent)) is not None and len(group) == count, timeout=ui.timeout)


def _opened(before, after):
    """The elements of the dump `after` that the dump `before` did not hold, in order."""
    budget = Counter(before.splitlines())
    shown = []
    for line in after.splitlines():
        if budget[line]:
            budget[line] -= 1
        else:
            shown.append(line)
    return shown


def _last(lines, name):
    """The reference's dump also holds Move to's closed submenu, which names the workspaces before Move Under does."""
    return max(index for index, line in enumerate(lines) if f"name={name!r}" in line)


def _select(ctl, ui, row, sid):
    ui.mouse_click(row)
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("active") is True)


@pytest.mark.covers("ui:session-row", "session.companion.move", "behavior:sidebar.drag-reorder")
def test_a_companion_dragged_onto_the_lower_half_of_another_top_level_row_becomes_its_first_companion(ctl, ui):
    """`WorkspaceSidebarCompanionsTests.testACompanionDroppedOnAnotherTopLevelRowBecomesItsFirstCompanion`, in another workspace."""
    one, two = _workspace(ctl, "ui-reparent-one"), _workspace(ctl, "ui-reparent-two")
    try:
        parent = _top_level(ctl, one, "ui-rp-parent")
        mover = _companion(ctl, parent, "ui-rp-mover")
        other = _top_level(ctl, two, "ui-rp-other")
        resident = _companion(ctl, other, "ui-rp-resident")
        _shown(ui, "ui-rp-other", 1)
        _select(ctl, ui, _companion_row(ui, "ui-rp-parent"), mover)
        ui.drag(_companion_row(ui, "ui-rp-parent"), _row(ui, "ui-rp-other"), dst_offset=LOWER_HALF, **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: find_session(tree, mover).get("parent") == other)
        assert _companions(tree, other) == [mover, resident]
        assert _companions(tree, parent) == []
    finally:
        ctl.request("workspace.delete", one)
        ctl.request("workspace.delete", two)


@pytest.mark.covers("ui:session-row", "session.companion.move", "behavior:sidebar.drag-reorder")
@pytest.mark.parametrize(
    ("offset", "order"),
    [
        pytest.param(TOP_EDGE, ["first", "mover", "last"], id="gap-before-a-companion"),
        pytest.param(LOWER_HALF, ["first", "last", "mover"], id="on-a-companion-row"),
    ],
)
def test_a_companion_dragged_into_another_group_lands_where_the_indicator_shows(ctl, ui, offset, order):
    """`WorkspaceSidebarCompanionsTests.testACompanionDroppedInAGapOrOnARowOfAnotherGroupLandsWhereTheIndicatorShows`: the gap
    before a nested companion row takes that slot, the lower half of one the slot after it."""
    wid = _workspace(ctl, "ui-reparent-gap")
    try:
        parent = _top_level(ctl, wid, "ui-gap-parent")
        mover = _companion(ctl, parent, "ui-gap-mover")
        other = _top_level(ctl, wid, "ui-gap-other")
        ids = {"first": _companion(ctl, other, "ui-gap-first"), "last": _companion(ctl, other, "ui-gap-last")}
        ids["mover"] = mover
        _shown(ui, "ui-gap-other", 2)
        _select(ctl, ui, _companion_row(ui, "ui-gap-parent"), mover)
        ui.drag(_companion_row(ui, "ui-gap-parent"), _companion_row(ui, "ui-gap-other", 1), dst_offset=offset,
                **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: find_session(tree, mover).get("parent") == other)
        assert _companions(tree, other) == [ids[name] for name in order]
        assert _companions(tree, parent) == []
    finally:
        ctl.request("workspace.delete", wid)


@pytest.mark.since("0.44.1")
@pytest.mark.covers("ui:session-row", "session.companion.move", "behavior:sidebar.row-context-menu")
def test_move_under_lists_the_other_parents_under_their_workspaces_and_moves_the_companion_last(ctl, ui):
    """`WorkspaceSidebarCompanionsTests`: the companion row menu's Move Under lists each other top-level session under
    its workspace's header, never the current parent or a companion, and the pick appends the companion to that
    group."""
    one, two = _workspace(ctl, "ui-under-one"), _workspace(ctl, "ui-under-two")
    try:
        parent = _top_level(ctl, one, "ui-mu-parent")
        mover = _companion(ctl, parent, "ui-mu-mover")
        sibling = _companion(ctl, parent, "ui-mu-sibling")
        _top_level(ctl, one, "ui-mu-near")
        far = _top_level(ctl, two, "ui-mu-far")
        resident = _companion(ctl, far, "ui-mu-resident")
        _shown(ui, "ui-mu-far", 1)
        closed = ui.tree_dump()
        ui.mouse_click(_companion_row(ui, "ui-mu-parent"), button="right")
        ui.hover(ui.menu_item("Move Under"))
        ui.menu_item("ui-mu-near")
        menu = _opened(closed, ui.tree_dump())
        order = [_last(menu, name) for name in ("ui-under-one", "ui-mu-near", "ui-under-two", "ui-mu-far")]
        assert order == sorted(order), menu
        for absent in ("ui-mu-parent", "ui-mu-sibling", "ui-mu-resident"):
            with pytest.raises(ElementNotFound):
                ui.menu_item(absent, timeout=0.5)
        ui.choose("ui-mu-far")
        tree = ctl.wait_tree(lambda tree: find_session(tree, mover).get("parent") == far)
        assert _companions(tree, far) == [resident, mover]
        assert _companions(tree, parent) == [sibling]
    finally:
        ctl.request("workspace.delete", one)
        ctl.request("workspace.delete", two)


@pytest.mark.since("0.44.1")
@pytest.mark.covers("ui:session-row", "behavior:sidebar.row-context-menu")
def test_a_parent_rows_menu_has_no_move_under(ctl, ui):
    wid = _workspace(ctl, "ui-under-none")
    try:
        parent = _top_level(ctl, wid, "ui-mn-parent")
        _companion(ctl, parent, "ui-mn-child")
        _top_level(ctl, wid, "ui-mn-other")
        ui.mouse_click(_row(ui, "ui-mn-parent"), button="right")
        ui.menu_item("Rename")
        with pytest.raises(ElementNotFound):
            ui.menu_item("Move Under", timeout=1.0)
        ui.press("escape")
    finally:
        ctl.request("workspace.delete", wid)


@pytest.mark.covers("ui:session-row", "session.companion.move", "field:tree.session.collapsed")
def test_a_selected_companion_moved_under_a_folded_parent_is_revealed_there(ctl, ui):
    """Upstream's reveal on a parent change: the folded parent opens in the sidebar to show the selected companion,
    and stays folded in the model (a reveal is a view action)."""
    wid = _workspace(ctl, "ui-reveal")
    try:
        parent = _top_level(ctl, wid, "ui-rv-parent")
        mover = _companion(ctl, parent, "ui-rv-mover")
        folded = _top_level(ctl, wid, "ui-rv-folded")
        _companion(ctl, folded, "ui-rv-hidden")
        assert_ok(ctl.request("session.collapse", folded))
        _shown(ui, "ui-rv-folded", 0)
        _select(ctl, ui, _companion_row(ui, "ui-rv-parent"), mover)
        assert_ok(ctl.request("session.companion.move", mover, parent=folded))
        _shown(ui, "ui-rv-folded", 2)
        _shown(ui, "ui-rv-parent", 0)
        tree = ctl.tree()
        assert find_session(tree, mover)["parent"] == folded
        assert find_session(tree, folded).get("collapsed") is True
    finally:
        ctl.request("workspace.delete", wid)


CENTER = (0.5, 0.5)


def _workspace_row(ui, name):
    return wait_until(lambda: next((row for row in ui.all("workspace-row") if ui.text(row) == name), None),
                      timeout=ui.timeout)


def _order(tree, wid):
    return [node["id"] for node in sessions(tree, wid)]


@pytest.mark.since("0.44.0")
@pytest.mark.covers("ui:session-row", "ui:workspace-row", "session.companion.promote", "behavior:sidebar.drag-reorder")
def test_a_companion_dragged_onto_a_workspace_row_becomes_a_top_level_session_there(ctl, ui):
    """`WorkspaceSidebarCompanionsTests.testACompanionDroppedInATopLevelGapOrOnAWorkspaceRowBecomesTopLevelThere`, its
    workspace row: the companion is appended to that workspace's top-level sessions."""
    one, two = _workspace(ctl, "ui-promote-one"), _workspace(ctl, "ui-promote-two")
    try:
        parent = _top_level(ctl, one, "ui-pr-parent")
        mover = _companion(ctl, parent, "ui-pr-mover")
        resident = _top_level(ctl, two, "ui-pr-resident")
        _row(ui, "ui-pr-resident")
        _select(ctl, ui, _companion_row(ui, "ui-pr-parent"), mover)
        ui.drag(_companion_row(ui, "ui-pr-parent"), _workspace_row(ui, "ui-promote-two"), dst_offset=CENTER,
                **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: "parent" not in find_session(tree, mover))
        assert _order(tree, two) == [resident, mover]
        assert _companions(tree, parent) == []
    finally:
        ctl.request("workspace.delete", one)
        ctl.request("workspace.delete", two)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("ui:session-row", "session.companion.promote", "behavior:sidebar.drag-reorder")
def test_a_companion_dragged_into_the_gap_before_a_top_level_row_becomes_top_level_before_it(ctl, ui):
    """`WorkspaceSidebarCompanionsTests.testACompanionDroppedInATopLevelGapOrOnAWorkspaceRowBecomesTopLevelThere`, its
    gap: the top edge of a top-level row takes the slot before it. A plain top-level row sits above that gap: below
    a parent's last companion the reference's outline reads the pointer's indent to pick the companion level or the
    top level, and ngterm reads only the height there (docs/backlog/a-companion-drop-below-a-parents-last-companion-
    ignores-the-pointers-indent.md)."""
    wid = _workspace(ctl, "ui-promote-gap")
    try:
        parent = _top_level(ctl, wid, "ui-pg-parent")
        mover = _companion(ctl, parent, "ui-pg-mover")
        sibling = _companion(ctl, parent, "ui-pg-sibling")
        before = _top_level(ctl, wid, "ui-pg-before")
        after = _top_level(ctl, wid, "ui-pg-after")
        _shown(ui, "ui-pg-parent", 2)
        _row(ui, "ui-pg-after")
        _select(ctl, ui, _companion_row(ui, "ui-pg-parent"), mover)
        ui.drag(_companion_row(ui, "ui-pg-parent"), _row(ui, "ui-pg-after"), dst_offset=TOP_EDGE, **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: "parent" not in find_session(tree, mover))
        assert _order(tree, wid) == [parent, sibling, before, mover, after]
    finally:
        ctl.request("workspace.delete", wid)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("ui:session-row", "session.companion.move", "behavior:sidebar.drag-reorder")
def test_a_top_level_session_dragged_onto_the_center_of_another_becomes_its_first_companion_with_its_group(ctl, ui):
    """`WorkspaceSidebarCompanionsTests.testATopLevelSessionDroppedOnAnotherTopLevelRowBecomesItsFirstCompanionWithItsGroup`."""
    wid = _workspace(ctl, "ui-nest")
    try:
        mover = _top_level(ctl, wid, "ui-nest-mover")
        follower = _companion(ctl, mover, "ui-nest-follower")
        target = _top_level(ctl, wid, "ui-nest-target")
        resident = _companion(ctl, target, "ui-nest-resident")
        _shown(ui, "ui-nest-target", 1)
        _select(ctl, ui, _row(ui, "ui-nest-mover"), mover)
        ui.drag(_row(ui, "ui-nest-mover"), _row(ui, "ui-nest-target"), dst_offset=CENTER, **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: find_session(tree, mover).get("parent") == target)
        assert _companions(tree, target) == [mover, follower, resident]
        assert _order(tree, wid) == [target, mover, follower, resident]
    finally:
        ctl.request("workspace.delete", wid)


def _select_two(ctl, ui, first, second, first_id):
    """After a drop, `_select` another row first: the dropped rows stay selected, and a click with the modifier takes a
    selected row out."""
    _select(ctl, ui, first, first_id)
    with ui.holding("cmd" if sys.platform == "darwin" else "ctrl"):
        ui.mouse_click(second)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:session-row", "ui:workspace-row", "session.companion.move", "session.companion.promote",
                    "behavior:sidebar.drag-reorder")
def test_two_selected_sessions_dragged_onto_another_nest_in_order_and_leave_it_together(ctl, ui):
    """`WorkspaceSidebarCompanionsTests.testSessionsDragNestAndUnnestInBatchesAndAMixedSelectionIsRefused`: two
    top-level sessions become the target's first companions, each with its own companions, and two companions dropped
    on a workspace row become top-level there, both in sidebar order."""
    one, two = _workspace(ctl, "ui-batch-one"), _workspace(ctl, "ui-batch-two")
    try:
        first = _top_level(ctl, one, "ui-bt-first")
        follower = _companion(ctl, first, "ui-bt-follower")
        second = _top_level(ctl, one, "ui-bt-second")
        target = _top_level(ctl, one, "ui-bt-target")
        resident = _companion(ctl, target, "ui-bt-resident")
        _shown(ui, "ui-bt-target", 1)
        _select_two(ctl, ui, _row(ui, "ui-bt-first"), _row(ui, "ui-bt-second"), first)
        ui.drag(_row(ui, "ui-bt-second"), _row(ui, "ui-bt-target"), dst_offset=CENTER, **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: find_session(tree, second).get("parent") == target)
        assert _order(tree, one) == [target, first, follower, second, resident]
        assert _companions(tree, target) == [first, follower, second, resident]

        _shown(ui, "ui-bt-target", 4)
        _select(ctl, ui, _row(ui, "ui-bt-target"), target)
        _select_two(ctl, ui, _companion_row(ui, "ui-bt-target"), _companion_row(ui, "ui-bt-target", 2), first)
        ui.drag(_companion_row(ui, "ui-bt-target", 2), _workspace_row(ui, "ui-batch-two"), dst_offset=CENTER,
                **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: "parent" not in find_session(tree, second))
        assert _order(tree, two) == [first, second]
        assert _companions(tree, target) == [follower, resident]
    finally:
        ctl.request("workspace.delete", one)
        ctl.request("workspace.delete", two)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:session-row", "session.companion.move", "session.companion.promote",
                    "behavior:sidebar.drag-reorder")
def test_companions_of_two_parents_dragged_together_nest_under_a_third_and_leave_it_in_order(ctl, ui):
    """`resolveNestDrop` and `resolveCompanionPromotion` with companions of different parents: the lower half of a
    top-level row makes them its first companions, the gap before a top-level row makes them top-level there."""
    wid = _workspace(ctl, "ui-two-parents")
    try:
        one, two = _top_level(ctl, wid, "ui-tp-one"), _top_level(ctl, wid, "ui-tp-two")
        first, second = _companion(ctl, one, "ui-tp-first"), _companion(ctl, two, "ui-tp-second")
        target = _top_level(ctl, wid, "ui-tp-target")
        resident = _companion(ctl, target, "ui-tp-resident")
        before, after = _top_level(ctl, wid, "ui-tp-before"), _top_level(ctl, wid, "ui-tp-after")
        _shown(ui, "ui-tp-target", 1)
        _row(ui, "ui-tp-after")
        _select_two(ctl, ui, _companion_row(ui, "ui-tp-one"), _companion_row(ui, "ui-tp-two"), first)
        ui.drag(_companion_row(ui, "ui-tp-two"), _row(ui, "ui-tp-target"), dst_offset=LOWER_HALF, **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: find_session(tree, second).get("parent") == target)
        assert _order(tree, wid) == [one, two, target, first, second, resident, before, after]
        assert _companions(tree, target) == [first, second, resident]

        _shown(ui, "ui-tp-target", 3)
        _select(ctl, ui, _row(ui, "ui-tp-one"), one)
        _select_two(ctl, ui, _companion_row(ui, "ui-tp-target"), _companion_row(ui, "ui-tp-target", 1), first)
        ui.drag(_companion_row(ui, "ui-tp-target", 1), _row(ui, "ui-tp-after"), dst_offset=TOP_EDGE, **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: "parent" not in find_session(tree, second))
        assert _order(tree, wid) == [one, two, target, resident, before, first, second, after]
        assert _companions(tree, target) == [resident]
    finally:
        ctl.request("workspace.delete", wid)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:session-row", "behavior:sidebar.drag-reorder")
def test_a_selection_of_a_session_and_a_companion_dropped_on_another_session_moves_nothing(ctl, ui):
    """The same upstream test's mixed selection: the drop is refused, not read as a reorder. A drag of one row after it
    shows that the drop was over."""
    wid = _workspace(ctl, "ui-mixed")
    try:
        parent = _top_level(ctl, wid, "ui-mx-parent")
        child = _companion(ctl, parent, "ui-mx-child")
        target = _top_level(ctl, wid, "ui-mx-target")
        single = _top_level(ctl, wid, "ui-mx-single")
        _shown(ui, "ui-mx-parent", 1)
        _row(ui, "ui-mx-single")
        _select_two(ctl, ui, _row(ui, "ui-mx-parent"), _companion_row(ui, "ui-mx-parent"), parent)
        ui.drag(_row(ui, "ui-mx-parent"), _row(ui, "ui-mx-target"), dst_offset=CENTER, **ROW_DRAG)
        _select(ctl, ui, _row(ui, "ui-mx-single"), single)
        ui.drag(_row(ui, "ui-mx-single"), _row(ui, "ui-mx-target"), dst_offset=CENTER, **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: find_session(tree, single).get("parent") == target)
        assert _order(tree, wid) == [parent, child, target, single]
        assert _companions(tree, parent) == [child]
    finally:
        ctl.request("workspace.delete", wid)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("ui:session-row", "session.companion.promote", "behavior:sidebar.row-context-menu")
def test_move_to_on_a_companion_lists_the_workspaces_and_makes_it_top_level_there(ctl, ui):
    """`WorkspaceSidebarCompanionsTests.testMoveToOnACompanionListsEveryWorkspaceAndMakesItTopLevelThere`: beside Move
    Under, Move to lists every workspace, its own too, and the pick appends the companion there."""
    one, two = _workspace(ctl, "ui-mt-one"), _workspace(ctl, "ui-mt-two")
    try:
        parent = _top_level(ctl, one, "ui-mt-parent")
        mover = _companion(ctl, parent, "ui-mt-mover")
        _top_level(ctl, one, "ui-mt-near")
        _row(ui, "ui-mt-near")
        _workspace_row(ui, "ui-mt-two")
        ui.mouse_click(_companion_row(ui, "ui-mt-parent"), button="right")
        ui.menu_item("Move Under")
        ui.hover(ui.menu_item("Move to"))
        ui.menu_item("ui-mt-one")
        ui.choose("ui-mt-two")
        tree = ctl.wait_tree(lambda tree: "parent" not in find_session(tree, mover))
        assert _order(tree, two) == [mover]
        assert _companions(tree, parent) == []
    finally:
        ctl.request("workspace.delete", one)
        ctl.request("workspace.delete", two)
