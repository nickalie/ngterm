"""A companion moved under another top-level session from the sidebar, as a user does it (upstream's #1014 and #1081):
a drag into another group, the companion row menu's Move Under, and the reveal of a selected companion moved under a
folded parent. The gestures are upstream's `SidebarDropTests` and `WorkspaceSidebarCompanionsTests` cases, read back
through the tree. A companion row is labelled `companion` (test_sidebar_rows.py), so a test finds it by its place
under its parent's row. Every test deletes the workspaces it made."""

from collections import Counter

import pytest
from agterm_conformance.drivers.base import ElementNotFound
from agterm_conformance.match import assert_ok, find_session, sessions
from agterm_conformance.wait import wait_until

pytestmark = [pytest.mark.since("0.43.0")]

# Upstream's row drags (`ReorderUITests.dragRow`), as test_pointer.py gives them.
ROW_DRAG = {"press_for": 0.7, "duration": 0.4, "hold_for": 0.25, "steps": 12}
LOWER_HALF = (0.5, 0.75)
UPPER_HALF = (0.5, 0.25)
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


def _first(lines, name):
    return next(index for index, line in enumerate(lines) if f"name={name!r}" in line)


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
        pytest.param(UPPER_HALF, ["first", "mover", "last"], id="gap-before-a-companion"),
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
        order = [_first(menu, name) for name in ("ui-under-one", "ui-mu-near", "ui-under-two", "ui-mu-far")]
        assert order == sorted(order), menu
        for absent in ("ui-mu-parent", "ui-mu-sibling", "ui-mu-resident"):
            with pytest.raises(ElementNotFound):
                ui.menu_item(absent, timeout=0.5)
        ui.click(ui.menu_item("ui-mu-far"))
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
