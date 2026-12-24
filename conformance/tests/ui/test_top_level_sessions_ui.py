"""Top-level sessions in the sidebar and the menus, as a user meets them (upstream's #1069, v0.44.0): the root's
sessions are unindented rows above the first workspace row, with no row of their own; a drag onto one of them or a
Move to "Top-Level Sessions" moves a session there, a drag onto a workspace's row moves one out; a top-level row
offers "Focus Top-Level Sessions"; File ▸ New Top-Level Session, the palette row of that name and the keyless
`new_root_session` create one. A drop into the top edge of the first workspace row also makes a session top-level, and
a top-level parent's companion is one level in. In a server window, New Top-Level Session and Move to go to the server
(a real `ngterm-headless` behind the harness's sshd, so only the Rust build runs that case). The cases are upstream's
`ControlSidebarStatusUITests`, `ReorderUITests`, `WorkspaceSidebarTests`, `KeymapUITests`, `PaletteCatalogTests`
and `AppActions+RemoteCatalogTests` ones, read back through the tree. Every test on the shared instance closes the
sessions and deletes the workspaces it made."""

from collections import Counter

import pytest
from agterm_conformance.drivers.palette import first_row_reads
from agterm_conformance.match import assert_ok, find_session, named_workspaces, session_ids, workspaces
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import ORIGIN_HOST, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [pytest.mark.since("0.44.0")]

# Upstream's row drags (`ReorderUITests.dragRow`), as test_companion_move_ui.py gives them.
ROW_DRAG = {"press_for": 0.7, "duration": 0.4, "hold_for": 0.25, "steps": 12}
LOWER_HALF = (0.5, 0.75)
# the gap above the first workspace row is that row's top quarter (NSOutlineView's between-row band)
ROOT_GAP = (0.5, 0.1)
COMPANION = "companion"
# a remote window's first snapshot after its ssh probe and catalog stream, with room for a loaded host
CONNECT = 60.0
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


def _first_workspace_row(ui):
    return wait_until(lambda: min(ui.all("workspace-row"), key=lambda row: ui.frame(row)[1], default=None),
                      timeout=ui.timeout)


def _companion_row(ui, parent):
    """The companion row right under top-level row `parent` (a companion row is labelled `companion`)."""

    def shown():
        rows = ui.all("session-row")
        start = next((index for index, row in enumerate(rows) if ui.text(row) == parent), None)
        if start is None or start + 1 >= len(rows) or rows[start + 1].name != COMPANION:
            return None
        return rows[start + 1]

    return wait_until(shown, timeout=ui.timeout)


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


@pytest.mark.covers("ui:session-row", "ui:workspace-row", "field:tree.workspace.root", "session.new")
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


def _topmost(ui, ui_id):
    return wait_until(lambda: min(ui.all(ui_id), key=lambda found: ui.frame(found)[1], default=None),
                      timeout=ui.timeout)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ui:session-icon", "ui:workspace-icon", "ui:workspace-row", "field:tree.workspace.root")
def test_a_top_level_session_lines_up_with_the_first_glyph_a_workspace_row_shows(launch, ui_for):
    """Upstream's `SidebarRowIndentTests` for #1178, by the drawn frames: with the chevrons hidden the icon of a
    top-level session sits over the workspace icon, with the icons hidden too over the workspace name, and with the
    icons alone hidden a full chevron ahead of that name."""
    for hidden, glyph in (
        (["workspaceChevrons"], "workspace-icon"),
        (["workspaceChevrons", "workspaceIcons"], "workspace-row"),
        (["workspaceIcons"], None),
    ):
        ctl = launch(settings={"hiddenInterfaceElements": hidden})
        ui = ui_for(ctl)
        _session(ctl, _root(ctl.tree())["id"], "ui-root-lead")
        _row(ui, "ui-root-lead")
        icon = ui.frame(_topmost(ui, "session-icon"))[0]
        if glyph is None:
            name = ui.frame(_topmost(ui, "workspace-row"))[0]
            assert icon <= name - 12, (hidden, icon, name)
        else:
            first = ui.frame(_topmost(ui, glyph))[0]
            assert abs(icon - first) <= 4, (hidden, icon, first)


test_a_top_level_session_lines_up_with_the_first_glyph_a_workspace_row_shows_below_the_level = ported_ahead(
    test_a_top_level_session_lines_up_with_the_first_glyph_a_workspace_row_shows
)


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
        # the dump before the menu must hold the new rows, or they read as the menu's items
        _row(ui, "ui-rmt-bbb")
        _row(ui, "ui-rmt-aaa")
        wait_until(lambda: "ui-root-move-other" in [ui.text(row) for row in ui.all("workspace-row")],
                   timeout=ui.timeout)
        closed = ui.tree_dump()
        ui.mouse_click(_row(ui, "ui-rmt-bbb"), button="right")
        ui.hover(ui.menu_item("Move to"))
        ui.menu_item("ui-root-move-other")
        menu = _opened(closed, ui.tree_dump())
        assert _first(menu, ROOT_LABEL) < _first(menu, "ui-root-move-other"), menu
        ui.choose(ROOT_LABEL)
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
        ui.choose(f"Focus {ROOT_LABEL}")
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


@pytest.mark.covers("ui:session-row", "ui:workspace-row", "session.companion.new")
def test_a_companion_of_a_top_level_parent_is_one_level_in(ctl, ui):
    """`WorkspaceSidebarTests`: a top-level parent's companion row sits one level in, under its parent."""
    root = _root(ctl.tree())["id"]
    made = []
    try:
        parent = _session(ctl, root, "ui-root-parent")
        made.append(parent)
        assert_ok(ctl.request("session.companion.new", parent, name="ui-root-logs", noSelect=True))
        parent_x, parent_y, _, _ = ui.frame(_row(ui, "ui-root-parent"))
        companion_x, companion_y, _, _ = ui.frame(_companion_row(ui, "ui-root-parent"))
        assert companion_x > parent_x, "the companion is one level in"
        assert parent_y < companion_y < ui.frame(_first_workspace_row(ui))[1], "it stays above the workspaces"
    finally:
        _close_root_sessions(ctl, made)


@pytest.mark.covers("ui:session-row", "ui:workspace-row", "session.move", "behavior:sidebar.drag-reorder")
def test_a_session_dropped_into_the_gap_above_the_first_workspace_row_becomes_the_last_top_level_session(ctl, ui):
    """`WorkspaceSidebarTests.testASessionDroppedInTheGapAboveTheFirstWorkspaceRowLandsLastInTheRoot` /
    `SidebarDrop.isRootGap`: the top edge of the first workspace row is the root's gap."""
    root = _root(ctl.tree())["id"]
    wid = _workspace(ctl, "ui-root-gap")
    made = []
    try:
        _session(ctl, wid, "ui-rg-aaa")
        mover = _session(ctl, wid, "ui-rg-bbb")
        made += [_session(ctl, root, "ui-rg-top"), mover]
        ui.drag(_row(ui, "ui-rg-bbb"), _first_workspace_row(ui), dst_offset=ROOT_GAP, **ROW_DRAG)
        tree = ctl.wait_tree(lambda tree: mover in _root_ids(tree))
        assert _root_ids(tree)[-1] == mover, _root_ids(tree)
    finally:
        _close_root_sessions(ctl, made)
        ctl.request("workspace.delete", wid)


@pytest.mark.covers("ui:command-palette", "session.new")
def test_the_command_palettes_new_top_level_session_row_creates_one(launch, ui_for):
    """`PaletteCatalogTests`: the palette row "New Top-Level Session" makes a selected top-level session."""
    ctl = launch()
    ui = ui_for(ctl)
    assert _root_ids(ctl.tree()) == []
    ui.press("ctrl+shift+p")
    ui.set_text(ui.find("command-palette", role="text-field"), "New Top-Level Session")
    # the blank query lists the row too, below New Session, so only the filtered list puts it first
    wait_until(lambda: first_row_reads(ui, "New Top-Level Session"), timeout=ui.timeout)
    ui.press("return")
    ui.absent("command-palette")
    tree = ctl.wait_tree(lambda tree: len(_root_ids(tree)) == 1)
    assert find_session(tree, _root_ids(tree)[0]).get("active") is True, "the new session is selected"


@pytest.mark.covers("workspace.focus", "session.select")
def test_view_focus_top_level_sessions_while_a_top_level_session_is_selected(ctl, ui):
    """`PaletteCatalogTests`: with the root current, View's Focus Workspace reads "Focus Top-Level Sessions"."""
    root = _root(ctl.tree())["id"]
    made = []
    try:
        top = _session(ctl, root, "ui-root-view-focus")
        made.append(top)
        assert_ok(ctl.request("session.select", top))
        ctl.wait_tree(lambda tree: find_session(tree, top).get("active") is True)
        ui.menu("View", f"Focus {ROOT_LABEL}")
        ctl.wait_tree(lambda tree: _root(tree).get("focused") is True)
        wait_until(lambda: not ui.all("workspace-row"), timeout=ui.timeout)
    finally:
        ctl.request("workspace.focus", "root", mode="off")
        _close_root_sessions(ctl, made)


def _remote_connected(viewer, window):
    nodes = assert_ok(viewer.request("window.list"))["windows"]
    return any(node["id"] == window and (node.get("remote") or {}).get("state") == "connected" for node in nodes)


@pytest.mark.requires("posix-command-line", reason="the remote origin's sshd is POSIX only")
@pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell")
@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
@pytest.mark.covers("window.remote.open", "session.new", "session.move", "ui:session-row")
def test_a_server_window_makes_and_moves_top_level_sessions_on_its_server(remote_origin, remote_viewer, ui_for):
    """`AppActions+RemoteCatalogTests`: a server window's New Top-Level Session and Move to "Top-Level Sessions" go
    to the server."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    ui = ui_for(viewer)
    shown = assert_ok(origin.request("session.new", name="ui-remote-root-shown"))["id"]
    window = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=ORIGIN_HOST))["id"]
    made = []
    try:
        wait_until(lambda: _remote_connected(viewer, window), timeout=CONNECT)
        wait_until(lambda: shown in session_ids(assert_ok(viewer.request("tree", window=window))), timeout=CONNECT)
        before = _root_ids(origin.tree())
        # a click on one of its rows brings the server window to the front, so the menu reaches it
        ui.mouse_click(_row(ui, "ui-remote-root-shown"))
        ui.menu("File", "New Top-Level Session")
        tree = origin.wait_tree(lambda tree: len(_root_ids(tree)) == len(before) + 1, timeout=CONNECT)
        made += [sid for sid in _root_ids(tree) if sid not in before]

        ui.mouse_click(_row(ui, "ui-remote-root-shown"), button="right")
        ui.hover(ui.menu_item("Move to"))
        ui.choose(ROOT_LABEL)
        origin.wait_tree(lambda tree: shown in _root_ids(tree), timeout=CONNECT)
    finally:
        assert_ok(viewer.request("window.close", window))
        for sid in [*made, shown]:
            origin.request("session.close", sid)
