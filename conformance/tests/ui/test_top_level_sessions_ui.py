"""Top-level sessions in the sidebar and the menus, as a user meets them (upstream's #1069, v0.44.0): the root's
sessions are unindented rows above the first workspace row, with no row of their own; a drag onto one of them or a
Move to "Top-Level Sessions" moves a session there, a drag onto a workspace's row moves one out; a top-level row
offers "Focus Top-Level Sessions"; File ▸ New Top-Level Session and the keyless `new_root_session` create one. The
cases are upstream's `ControlSidebarStatusUITests`, `ReorderUITests` and `KeymapUITests` ones, read back through the
tree. Every test on the shared instance closes the sessions and deletes the workspaces it made."""

from collections import Counter

import pytest
from agterm_conformance.match import assert_ok, find_session, named_workspaces, session_ids, workspaces
from agterm_conformance.wait import wait_until

pytestmark = [pytest.mark.since("0.44.0")]

# Upstream's row drags (`ReorderUITests.dragRow`), as test_companion_move_ui.py gives them.
ROW_DRAG = {"press_for": 0.7, "duration": 0.4, "hold_for": 0.25, "steps": 12}
LOWER_HALF = (0.5, 0.75)
ROOT_LABEL = "Top-Level Sessions"


def _root(tree):
    return next(node for node in workspaces(tree) if node.get("root"))


def _root_ids(tree):
    return [node["id"] for node in _root(tree)["sessions"]]


def _workspace(ctl, name):
    return assert_ok(ctl.request("workspace.new", name=name))["id"]


def _session(ctl, workspace, name):
    sid = assert_ok(ctl.request("session.new", workspace=workspace, noSelect=True))["id"]
    assert_ok(ctl.request("session.rename", sid, name=name))
    return sid


def _row(ui, name):
    return wait_until(lambda: next((row for row in ui.all("session-row") if ui.text(row) == name), None),
                      timeout=ui.timeout)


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


def _close_root_sessions(ctl, made):
    for sid in made:
        ctl.request("session.close", sid)


@pytest.mark.covers("ui:session-row", "ui:workspace-row", "tree.workspace.root", "session.new")
def test_a_top_level_session_shows_unindented_above_the_first_workspace_row(ctl, ui):
    """`ControlSidebarStatusUITests.testARootSessionPlacedByIDShowsUnindentedAboveTheFirstWorkspaceRow`."""
    root = _root(ctl.tree())["id"]
    wid = _workspace(ctl, "ui-root-ws")
    made = []
    try:
        _session(ctl, wid, "ui-root-named")
        made.append(_session(ctl, root, "ui-root-top"))
        top, seeded = _row(ui, "ui-root-top"), _row(ui, "ui-root-named")
        header = wait_until(lambda: next(iter(ui.all("workspace-row")), None), timeout=ui.timeout)
        top_x, top_y, _, _ = ui.frame(top)
        header_y = ui.frame(header)[1]
        seeded_x = ui.frame(seeded)[0]
        assert top_y < header_y, "the top-level rows sit above the first workspace row"
        assert top_x < seeded_x, "a top-level row is not indented under a workspace"
        assert ROOT_LABEL not in [ui.text(row) for row in ui.all("workspace-row")], "the root has no row of its own"
    finally:
        _close_root_sessions(ctl, made)
        ctl.request("workspace.delete", wid)


@pytest.mark.covers("ui:session-row", "session.move", "behavior:sidebar.drag-reorder")
def test_a_session_dropped_into_the_top_level_gap_joins_the_top_level_sessions(ctl, ui):
    """`ReorderUITests.testDraggingASessionIntoTheRootGapMovesItIntoTheRoot`."""
    root = _root(ctl.tree())["id"]
    wid = _workspace(ctl, "ui-root-drag-in")
    made = []
    try:
        _session(ctl, wid, "ui-rdi-aaa")
        mover = _session(ctl, wid, "ui-rdi-bbb")
        top = _session(ctl, root, "ui-rdi-top")
        made += [top, mover]
        ui.drag(_row(ui, "ui-rdi-bbb"), _row(ui, "ui-rdi-top"), dst_offset=LOWER_HALF, **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: mover in _root_ids(tree))
        ids = _root_ids(tree)
        assert ids.index(mover) == ids.index(top) + 1, ids
    finally:
        _close_root_sessions(ctl, made)
        ctl.request("workspace.delete", wid)


@pytest.mark.covers("ui:session-row", "session.move", "behavior:sidebar.drag-reorder")
def test_a_top_level_session_dropped_into_a_workspaces_gap_leaves_the_top_level_sessions(ctl, ui):
    """`ReorderUITests.testDraggingARootSessionIntoAWorkspaceGapMovesItOut`."""
    root = _root(ctl.tree())["id"]
    wid = _workspace(ctl, "ui-root-drag-out")
    made = []
    try:
        aaa = _session(ctl, wid, "ui-rdo-aaa")
        bbb = _session(ctl, wid, "ui-rdo-bbb")
        top = _session(ctl, root, "ui-rdo-top")
        made.append(top)
        ui.drag(_row(ui, "ui-rdo-top"), _row(ui, "ui-rdo-aaa"), dst_offset=LOWER_HALF, **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: top in session_ids(tree, wid))
        assert session_ids(tree, wid) == [aaa, top, bbb]
        assert top not in _root_ids(tree)
    finally:
        _close_root_sessions(ctl, made)
        ctl.request("workspace.delete", wid)


@pytest.mark.covers("ui:session-row", "session.move", "behavior:sidebar.row-context-menu")
def test_move_to_top_level_sessions_from_the_row_menu(ctl, ui):
    """`ReorderUITests.testMoveToTopLevelSessionsFromTheRowMenu`: the submenu lists the top-level sessions first."""
    wid = _workspace(ctl, "ui-root-move-to")
    other = _workspace(ctl, "ui-root-move-other")
    made = []
    try:
        mover = _session(ctl, wid, "ui-rmt-bbb")
        _session(ctl, wid, "ui-rmt-aaa")
        made.append(mover)
        closed = ui.tree_dump()
        ui.mouse_click(_row(ui, "ui-rmt-bbb"), button="right")
        ui.hover(ui.menu_item("Move to"))
        ui.menu_item("ui-root-move-other")
        menu = _opened(closed, ui.tree_dump())
        assert _first(menu, ROOT_LABEL) < _first(menu, "ui-root-move-other"), menu
        ui.click(ui.menu_item(ROOT_LABEL))
        ctl.wait_tree(lambda tree: mover in _root_ids(tree))
    finally:
        _close_root_sessions(ctl, made)
        ctl.request("workspace.delete", wid)
        ctl.request("workspace.delete", other)


@pytest.mark.covers("ui:session-row", "workspace.focus", "behavior:sidebar.row-context-menu")
def test_focus_top_level_sessions_from_a_top_level_row_hides_the_workspace_rows(ctl, ui):
    """`ReorderUITests.testFocusTopLevelSessionsFromARootRowHidesTheWorkspaceRows`."""
    root = _root(ctl.tree())["id"]
    wid = _workspace(ctl, "ui-root-focus-ws")
    made = []
    try:
        _session(ctl, wid, "ui-rf-aaa")
        made.append(_session(ctl, root, "ui-rf-top"))
        ui.mouse_click(_row(ui, "ui-rf-top"), button="right")
        ui.click(ui.menu_item(f"Focus {ROOT_LABEL}"))
        ctl.wait_tree(lambda tree: _root(tree).get("focused") is True and tree["tree"]["workspaceFilter"] is True)
        wait_until(lambda: not ui.all("workspace-row"), timeout=ui.timeout)
        assert _row(ui, "ui-rf-top")
    finally:
        ctl.request("workspace.focus", "root", mode="off")
        _close_root_sessions(ctl, made)
        ctl.request("workspace.delete", wid)


@pytest.mark.covers("keymap.reload", "keymap.list")
def test_new_top_level_session_runs_from_the_file_menu_and_its_mapped_chord(launch, ui_for):
    """`KeymapUITests.testNewTopLevelSessionRunsFromTheFileMenuAndItsMappedChord`: the built-in ships keyless."""
    ctl = launch()
    ui = ui_for(ctl)
    listing = assert_ok(ctl.request("keymap.list"))["keymap"]
    names = [action["action"] for action in listing["actions"]]
    assert names[names.index("new_session") + 1] == "new_root_session"
    assert next(action for action in listing["actions"] if action["action"] == "new_root_session") == {
        "action": "new_root_session"
    }, "keyless"
    keymap = ctl.instance.state_dir / "config" / "keymap.conf"
    keymap.write_text("map ctrl+alt+shift+t new_root_session\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    assert len(named_workspaces(ctl.tree())) == 1

    ui.menu("File", "New Top-Level Session")
    tree = ctl.wait_tree(lambda tree: len(_root_ids(tree)) == 1)
    assert find_session(tree, _root_ids(tree)[0]).get("active") is True, "the new session is selected"
    ui.press("ctrl+alt+shift+t")
    ctl.wait_tree(lambda tree: len(_root_ids(tree)) == 2)
