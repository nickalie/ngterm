"""The sidebar menus' bulk closes, as a user gives them: a workspace row's Close All Sessions, and a session row's Close
Sessions submenu (Close Other Sessions, Close Sessions Above, Close Sessions Below, Close All Sessions). Each acts on the
clicked row's workspace, names what closes and asks first; Cancel closes nothing. An extension of ngterm's own: upstream's
row menus close only the clicked row or the selection, so the reference skips these cases."""

import os
import sys
import time

import pytest
from agterm_conformance import adopted_process
from agterm_conformance.match import active_session_id, assert_ok, find_session, session_ids, sessions, workspace_ids
from agterm_conformance.wait import wait_until

OTHER, ABOVE, BELOW = "Close Other Sessions", "Close Sessions Above", "Close Sessions Below"
ALL = "Close All Sessions"
UNDO_CLOSE = "cmd+z" if sys.platform == "darwin" else "ctrl+shift+z"
COMPANION = "companion"
UNDOABLE = "The sessions will close after a short undo window."
# Many frames: a click that ran its item has closed the menu by then.
CLICK_SETTLE = 1.0


@pytest.fixture(autouse=True)
def _ngterm_only(adapter):
    if adapter.name != "rust":
        pytest.skip("the bulk close items are ngterm's own; upstream's row menus have none")


def _workspace(ctl, name):
    return assert_ok(ctl.request("workspace.new", name=name))["id"]


def _session(ctl, wid, name):
    sid = assert_ok(ctl.request("session.new", workspace=wid, noSelect=True))["id"]
    assert_ok(ctl.request("session.rename", sid, name=name))
    return sid


def _companion(ctl, parent, name):
    return assert_ok(ctl.request("session.companion.new", parent, name=name, noSelect=True))["id"]


def _row(ui, name, kind="session-row"):
    return wait_until(lambda: next((row for row in ui.all(kind) if ui.text(row) == name), None), timeout=ui.timeout)


def _companion_row(ui, parent, index):
    """The `index`th companion row under top-level row `parent`: a companion row carries no name of its own."""
    def shown():
        rows = ui.all("session-row")
        start = next((at for at, row in enumerate(rows) if ui.text(row) == parent), None)
        if start is None or len(rows) <= start + 1 + index:
            return None
        group = rows[start + 1:start + 2 + index]
        return group[-1] if all(row.name == COMPANION for row in group) else None

    return wait_until(shown, timeout=ui.timeout)


def _shot(ui, name):
    """A screenshot of the step into the folder `QA_SHOTS` names, when it names one."""
    folder = os.environ.get("QA_SHOTS")
    if folder:
        with open(os.path.join(folder, f"{name}.png"), "wb") as out:
            out.write(ui.screenshot())


def _open_submenu(ui, row):
    ui.mouse_click(row, button="right")
    ui.hover(ui.menu_item("Close Sessions"))
    ui.menu_item(OTHER)


def _choose(ui, row, item):
    _open_submenu(ui, row)
    ui.choose(item)


def _click_disabled(ui, item):
    """Clicks an item that is off, and checks through CLICK_SETTLE that the menu stays open and asks nothing: an item
    that ran would close it, but the tree from before the click still holds it for a moment. The pointer path refuses
    a disabled target, so the click goes to the item's point in the window."""
    assert ui.menu_item(item).enabled is False, item
    window = ui.window()
    x, y, width, height = ui.frame(window)
    ix, iy, iw, ih = ui.frame(ui.menu_item(item))
    ui.mouse_click(window, offset=((ix + iw / 2 - x) / width, (iy + ih / 2 - y) / height))
    deadline = time.monotonic() + CLICK_SETTLE
    while time.monotonic() < deadline:
        ui.menu_item(item, timeout=0)
        assert not ui.all("alert-heading"), item
        time.sleep(0.1)


def _asked(ui, heading):
    """The body of the question `heading`, once it is up."""
    ui.find("alert-heading", name=heading)
    return ui.text("alert-body")


def _answer(ui, key):
    ui.press(key)
    ui.absent("alert-heading")


@pytest.fixture
def two_workspaces(ctl):
    """`one`: alpha, beta with companions log and build, gamma, delta. `two`: four sessions, the second flagged and the
    first selected. Yields the ids by name."""
    ids = {"one": _workspace(ctl, "ui-bulk-one"), "two": _workspace(ctl, "ui-bulk-two")}
    try:
        for name in ("alpha", "beta", "gamma", "delta"):
            ids[name] = _session(ctl, ids["one"], f"ui-bulk-{name}")
        for name in ("log", "build"):
            ids[name] = _companion(ctl, ids["beta"], f"ui-bulk-{name}")
        for name in ("w", "x", "y", "z"):
            ids[name] = _session(ctl, ids["two"], f"ui-bulk-{name}")
        assert_ok(ctl.request("session.flag", ids["x"], mode="on"))
        assert_ok(ctl.request("session.select", ids["w"]))
        ctl.wait_tree(lambda tree: active_session_id(tree) == ids["w"])
        yield ids
    finally:
        ctl.request("sidebar.mode", mode="tree")
        ctl.request("session.flag", mode="clear")
        for wid in (ids["one"], ids["two"]):
            ctl.request("workspace.delete", wid)


ONE = ["alpha", "beta", "log", "build", "gamma", "delta"]
TWO = ["w", "x", "y", "z"]


def _names(tree, ids, wid):
    by_id = {sid: name for name, sid in ids.items()}
    return [by_id.get(sid, sid) for sid in session_ids(tree, ids[wid])]


def _only_closed(ctl, ids, left):
    """Waits until `one` holds just `left`, and checks that nothing else in the window changed."""
    tree = ctl.wait_tree(lambda tree: _names(tree, ids, "one") == left)
    assert ids["one"] in workspace_ids(tree), "the workspace stays"
    _untouched(tree, ids)


def _untouched(tree, ids):
    assert _names(tree, ids, "two") == TWO
    assert find_session(tree, ids["x"]).get("flagged") is True


def _cancel_then_close(ctl, ui, ids, ask, heading, body, left):
    ask()
    assert _asked(ui, heading) == body
    _answer(ui, "escape")
    tree = ctl.tree()
    assert _names(tree, ids, "one") == ONE, "Cancel closes nothing"
    _untouched(tree, ids)

    ask()
    assert _asked(ui, heading) == body
    _shot(ui, "-".join(("asked-leaves", *left)))
    _answer(ui, "return")
    _only_closed(ctl, ids, left)


BETAS = " Companions close too: ui-bulk-log, ui-bulk-build."


@pytest.mark.covers("ui:session-row", "ui:alert-heading", "ui:alert-body", "behavior:sidebar.row-context-menu")
@pytest.mark.parametrize(
    ("item", "heading", "body", "left"),
    [
        pytest.param(OTHER, "Close 3 Sessions?", UNDOABLE + BETAS, ["gamma"], id="other"),
        pytest.param(ABOVE, "Close 2 Sessions?", UNDOABLE + BETAS, ["gamma", "delta"], id="above"),
        pytest.param(BELOW, "Close “ui-bulk-delta”?", "The session will close after a short undo window.",
                     ["alpha", "beta", "log", "build", "gamma"], id="below"),
        pytest.param(ALL, "Close 4 Sessions?", UNDOABLE + BETAS, [], id="all"),
    ],
)
def test_a_session_rows_items_name_and_close_only_their_part_of_its_workspace(
    ctl, ui, two_workspaces, item, heading, body, left
):
    """With the default settings Close Session asks nothing, but these ask."""
    _companion_row(ui, "ui-bulk-beta", 1)
    _cancel_then_close(ctl, ui, two_workspaces, lambda: _choose(ui, _row(ui, "ui-bulk-gamma"), item), heading, body,
                       left)


@pytest.mark.covers("ui:session-row", "ui:alert-heading", "ui:alert-body", "behavior:sidebar.row-context-menu")
@pytest.mark.parametrize(
    ("item", "heading", "body", "left"),
    [
        pytest.param(OTHER, "Close 4 Sessions?", UNDOABLE, ["beta", "build"], id="other"),
        pytest.param(ABOVE, "Close 2 Sessions?", UNDOABLE, ["beta", "build", "gamma", "delta"], id="above"),
        pytest.param(BELOW, "Close 2 Sessions?", UNDOABLE, ["alpha", "beta", "log", "build"], id="below"),
        pytest.param(ALL, "Close 4 Sessions?", UNDOABLE + BETAS, [], id="all"),
    ],
)
def test_a_companion_rows_items_keep_its_parent_except_for_close_all(
    ctl, ui, two_workspaces, item, heading, body, left
):
    """The clicked row is build, beta's second companion."""
    _cancel_then_close(ctl, ui, two_workspaces, lambda: _choose(ui, _companion_row(ui, "ui-bulk-beta", 1), item),
                       heading, body, left)


@pytest.mark.covers("ui:session-row", "ui:alert-heading", "behavior:sidebar.row-context-menu")
def test_the_items_follow_the_clicked_row_not_a_selection_across_workspaces(ctl, ui, two_workspaces):
    """w of the other workspace and gamma are both selected, and the right click on gamma keeps that selection."""
    ids = two_workspaces
    with ui.holding("cmd" if sys.platform == "darwin" else "ctrl"):
        ui.mouse_click(_row(ui, "ui-bulk-gamma"))
    ui.mouse_click(_row(ui, "ui-bulk-gamma"), button="right")
    ui.menu_item("Close 2 Sessions")
    ui.hover(ui.menu_item("Close Sessions"))
    ui.choose(ABOVE)
    assert _asked(ui, "Close 2 Sessions?") == UNDOABLE + BETAS
    _answer(ui, "return")
    _only_closed(ctl, ids, ["gamma", "delta"])


@pytest.mark.covers("ui:workspace-row", "ui:alert-heading", "ui:alert-body", "behavior:sidebar.row-context-menu",
                    "workspace.collapse")
def test_a_folded_workspaces_close_all_sessions_empties_it_and_keeps_it(ctl, ui, two_workspaces):
    """The item counts the rows that the fold hides. With nothing left in the workspace it is disabled."""
    ids = two_workspaces
    _row(ui, "ui-bulk-alpha")
    assert_ok(ctl.request("workspace.collapse", ids["one"]))
    wait_until(lambda: all(ui.text(row) != "ui-bulk-alpha" for row in ui.all("session-row")), timeout=ui.timeout)

    def ask():
        ui.mouse_click(_row(ui, "ui-bulk-one", "workspace-row"), button="right")
        ui.choose(ALL)

    _cancel_then_close(ctl, ui, ids, ask, "Close 4 Sessions?", UNDOABLE + BETAS, [])
    assert active_session_id(ctl.tree()) == ids["w"], "the selection in the other workspace stays"

    ui.mouse_click(_row(ui, "ui-bulk-one", "workspace-row"), button="right")
    _click_disabled(ui, ALL)
    ui.dismiss(ALL)
    ui.absent("alert-heading")


@pytest.mark.requires("sidebar-search", reason="the rows are hidden by the sidebar's search")
@pytest.mark.covers("ui:sidebar-search", "ui:session-row", "ui:alert-heading", "ui:alert-body")
def test_a_search_that_hides_rows_does_not_narrow_what_the_question_names_and_closes(ctl, ui, two_workspaces):
    actions = assert_ok(ctl.request("keymap.list"))["keymap"]["actions"]
    chord = next(action.get("chord") for action in actions if action["action"] == "focus_sidebar_search")
    if chord is None:
        pytest.skip("this OS ships no chord for Search Sessions…")
    ids = two_workspaces
    _row(ui, "ui-bulk-alpha")
    ui.press(chord)
    ui.type_text("bulk-gamma")
    try:
        wait_until(lambda: [ui.text(row) for row in ui.all("session-row")] == ["ui-bulk-gamma"], timeout=ui.timeout)
        _cancel_then_close(ctl, ui, ids, lambda: _choose(ui, _row(ui, "ui-bulk-gamma"), OTHER), "Close 3 Sessions?",
                           UNDOABLE + BETAS, ["gamma"])
    finally:
        ui.press(chord, "escape")
        ctl.wait_tree(lambda tree: "sidebarSearch" not in tree["tree"])


@pytest.mark.covers("ui:session-row", "sidebar.mode", "sidebar.flagged-layout", "behavior:sidebar.row-context-menu")
def test_above_and_below_are_disabled_in_the_flat_flagged_lists_and_enabled_in_the_flagged_tree(
    ctl, ui, two_workspaces
):
    """The flat lists do not keep the workspace's order. Close Other Sessions still counts the unflagged rows."""
    ids = two_workspaces
    before = ctl.tree()["tree"]["sidebarFlaggedLayout"]
    for name in ("beta", "gamma", "delta"):
        assert_ok(ctl.request("session.flag", ids[name], mode="on"))
    assert_ok(ctl.request("sidebar.mode", mode="flagged"))
    try:
        for layout in ("flat", "plain", "tree"):
            assert_ok(ctl.request("sidebar.flagged-layout", mode=layout))
            ctl.wait_tree(lambda tree, layout=layout: tree["tree"]["sidebarFlaggedLayout"] == layout)

            def shown(layout=layout):
                return next((row for row in ui.all("session-row") if "ui-bulk-gamma" in ui.text(row)), None)

            wait_until(lambda: bool(ui.all("workspace-row")) is (layout == "tree"), timeout=ui.timeout)
            _open_submenu(ui, wait_until(shown, timeout=ui.timeout))
            _shot(ui, f"flagged-{layout}")
            if layout != "tree":
                _click_disabled(ui, ABOVE)
                _click_disabled(ui, BELOW)
            ui.choose(OTHER)
            assert _asked(ui, "Close 3 Sessions?") == UNDOABLE + BETAS
            _answer(ui, "escape")
            if layout == "tree":
                for item, heading in ((ABOVE, "Close 2 Sessions?"), (BELOW, "Close “ui-bulk-delta”?")):
                    _choose(ui, wait_until(shown, timeout=ui.timeout), item)
                    _asked(ui, heading)
                    _answer(ui, "escape")
            assert _names(ctl.tree(), ids, "one") == ONE
    finally:
        ctl.request("sidebar.flagged-layout", mode=before)


@pytest.mark.covers("ui:session-row", "session.undo")
def test_reopen_closed_item_brings_the_whole_bulk_close_back(ctl, ui, two_workspaces):
    """The undo chord takes the close as one step, the companions under their parent again."""
    ids = two_workspaces
    _choose(ui, _row(ui, "ui-bulk-gamma"), ALL)
    _asked(ui, "Close 4 Sessions?")
    _answer(ui, "return")
    _only_closed(ctl, ids, [])
    ui.press(UNDO_CLOSE)
    tree = ctl.wait_tree(lambda tree: _names(tree, ids, "one") == ONE)
    assert [node["id"] for node in sessions(tree) if node.get("parent") == ids["beta"]] == [ids["log"], ids["build"]]
    _untouched(tree, ids)


@pytest.mark.covers("ui:session-row", "recent.open", "recent.list")
def test_open_recent_reopens_one_session_of_a_bulk_close_with_its_companion(launch, ui_for):
    """With the undo window off the question points at Open Recent, which holds each closed top-level session."""
    ctl = launch(settings={"closeGraceUndoEnabled": False})
    ui = ui_for(ctl)
    wid = _workspace(ctl, "ui-bulk-recent")
    _session(ctl, wid, "ui-bulk-first")
    parent = _session(ctl, wid, "ui-bulk-parent")
    _companion(ctl, parent, "ui-bulk-child")
    clicked = _session(ctl, wid, "ui-bulk-clicked")
    _choose(ui, _row(ui, "ui-bulk-clicked"), ABOVE)
    assert _asked(ui, "Close 2 Sessions?") == (
        "The sessions will close immediately and can be reopened from File > Open Recent. "
        "Companions close too: ui-bulk-child."
    )
    _answer(ui, "return")
    ctl.wait_tree(lambda tree: session_ids(tree, wid) == [clicked])

    entry = next(item for item in assert_ok(ctl.request("recent.list"))["recent"] if parent in item["sessionIDs"])
    title = f"{entry['title']} - {entry['subtitle']}" if entry.get("subtitle") else entry["title"]
    ui.menu("File", "Open Recent", title)
    tree = ctl.wait_tree(lambda tree: len(session_ids(tree, wid)) == 3)
    assert {node["name"] for node in sessions(tree, wid)} == {"ui-bulk-clicked", "ui-bulk-parent", "ui-bulk-child"}


def _program(ctl, sid, pane, path):
    """A program that runs in `pane` until its terminal ends; its pid."""
    ctl.wait_mounted(sid, pane)
    assert_ok(ctl.request("session.type", sid, pane=pane, text=f"sh -c 'echo $$ > {path}; exec sleep 600'\n"))
    return int(wait_until(lambda: path.exists() and path.read_text().strip()))


@pytest.mark.requires("live-any-shell", reason="a Live session in any login shell")
@pytest.mark.requires("posix-command-line", reason="the program is started from a POSIX shell")
@pytest.mark.covers("ui:workspace-row", "session.scratch", "field:tree.session.backedByLive")
def test_close_all_sessions_ends_live_sessions_with_their_programs_and_scratch(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live", "closeGraceUndoEnabled": False})
    ui = ui_for(ctl)
    (kept,) = session_ids(ctl.tree())
    wid = _workspace(ctl, "ui-bulk-live")
    busy, scratched = _session(ctl, wid, "ui-bulk-busy"), _session(ctl, wid, "ui-bulk-scratched")
    assert_ok(ctl.request("session.select", busy))
    program = _program(ctl, busy, "left", ctl.instance.root / "busy.pid")
    assert_ok(ctl.request("session.select", scratched))
    assert_ok(ctl.request("session.scratch", scratched, mode="on"))
    in_scratch = _program(ctl, scratched, "scratch", ctl.instance.root / "scratch.pid")
    assert all(find_session(ctl.tree(), sid).get("backedByLive") is True for sid in (busy, scratched))

    ui.mouse_click(_row(ui, "ui-bulk-live", "workspace-row"), button="right")
    ui.choose(ALL)
    assert _asked(ui, "Close 2 Sessions?") == (
        "The sessions will close immediately and can be reopened from File > Open Recent."
    )
    _answer(ui, "escape")
    assert session_ids(ctl.tree(), wid) == [busy, scratched]
    assert adopted_process.alive(program) and adopted_process.alive(in_scratch)

    ui.mouse_click(_row(ui, "ui-bulk-live", "workspace-row"), button="right")
    ui.choose(ALL)
    _asked(ui, "Close 2 Sessions?")
    _answer(ui, "return")
    tree = ctl.wait_tree(lambda tree: session_ids(tree, wid) == [])
    assert wid in workspace_ids(tree)
    assert session_ids(tree) == [kept]
    wait_until(lambda: not adopted_process.alive(program) and not adopted_process.alive(in_scratch))
