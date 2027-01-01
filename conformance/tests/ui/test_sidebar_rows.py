"""The sidebar: rows, row glyphs and the footer buttons, found by their ui-ids.yaml ids and checked against the tree.
Every test leaves the shared instance's flags, focus set and sidebar mode as it found them."""

import pytest
from agterm_conformance.match import (
    active_session_id,
    assert_absent,
    assert_error,
    assert_ok,
    find_session,
    session_ids,
    sessions,
    workspace_ids,
    workspaces,
)
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until


def _new(ctl, **args):
    sid = assert_ok(ctl.request("session.new", **args))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _valued(adapter, value):
    """The `value=` predicate where the accessibility tree carries a control's string value (`ui-string-values`)."""
    return {"value": value} if adapter.has("ui-string-values") else {}


def _texts(ui, ui_id):
    return [ui.text(element) for element in ui.all(ui_id)]


@pytest.mark.covers("ui:session-row", "ui:workspace-row", "ui:session-icon", "ui:workspace-icon")
def test_rows_carry_the_names_the_tree_reads(ctl, ui):
    wid = assert_ok(ctl.request("workspace.new", name="ui-rows-ws"))["id"]
    sid = _new(ctl, workspace=wid)
    assert_ok(ctl.request("session.rename", sid, name="ui-rows-session"))
    wait_until(lambda: "ui-rows-session" in _texts(ui, "session-row") and "ui-rows-ws" in _texts(ui, "workspace-row"))
    assert ui.all("session-icon") and ui.all("workspace-icon")
    assert_ok(ctl.request("workspace.delete", wid))
    wait_until(lambda: "ui-rows-session" not in _texts(ui, "session-row"))


@pytest.mark.covers("ui:session-row", "ui:workspace-row", "field:tree.workspace.collapsed")
def test_a_press_on_a_row_selects_a_session_and_folds_a_workspace(adapter, ctl, ui):
    """The accessibility press does what one click does. Where the names take none (`sidebar-names-take-no-press`), the
    pointer clicks them."""
    wid = assert_ok(ctl.request("workspace.new", name="ui-press-ws"))["id"]
    names = {"ui-press-first", "ui-press-second"}
    first, second = (_new(ctl, workspace=wid) for _ in range(2))
    for sid, name in ((first, "ui-press-first"), (second, "ui-press-second")):
        assert_ok(ctl.request("session.rename", sid, name=name))

    def press(ui_id, name):
        row = wait_until(lambda: next((row for row in ui.all(ui_id) if ui.text(row) == name), None))
        (ui.mouse_click if adapter.has("sidebar-names-take-no-press") else ui.click)(row)

    def collapsed(tree):
        return next(node for node in workspaces(tree) if node["id"] == wid).get("collapsed", False)

    try:
        for sid, name in ((first, "ui-press-first"), (second, "ui-press-second")):
            press("session-row", name)
            ctl.wait_tree(lambda tree, sid=sid: active_session_id(tree) == sid)
        for folded in (True, False):
            press("workspace-row", "ui-press-ws")
            ctl.wait_tree(lambda tree, folded=folded: collapsed(tree) is folded)
            # UIA folds or opens by the state that the row shows, and the row shows it after the tree does
            shown = set() if folded else names
            wait_until(lambda shown=shown: names & set(_texts(ui, "session-row")) == shown)
        assert not ui.all("edit-field"), "two presses are no double click"
    finally:
        assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.covers("ui:add-session")
def test_add_session_menu_opens_a_session(ctl, ui):
    before = set(session_ids(ctl.tree()))
    add = ui.find("add-session")
    # The OS picks the role of a SwiftUI Menu: macOS 26 AXMenuButton, macOS 15 AXPopUpButton.
    assert add.role in {"menu-button", "popup"}, add
    ui.click(add)
    ui.choose("New Session")
    tree = ctl.wait_tree(lambda tree: set(session_ids(tree)) - before)
    (created,) = set(session_ids(tree)) - before
    ctl.wait_mounted(created, "left")
    assert_ok(ctl.request("session.close", created))


@pytest.mark.covers("ui:workspace-add-session")
def test_workspace_add_session_opens_a_session_in_its_workspace(app, ctl, ui):
    (wid,) = workspace_ids(ctl.tree())
    (first,) = session_ids(ctl.tree())
    ctl.wait_mounted(first, "left")
    # Drawn only under the pointer.
    ui.hover(ui.find("workspace-row"))
    ui.click(ui.find("workspace-add-session", role="button"))
    tree = ctl.wait_tree(lambda tree: len(session_ids(tree, wid)) == 2)
    (created,) = set(session_ids(tree, wid)) - {first}
    ctl.wait_mounted(created, "left")


@pytest.mark.covers("ui:edit-field")
def test_rename_session_edits_the_row_in_place(ctl, ui):
    sid = _new(ctl)
    ui.menu("File", "Rename Session")
    ui.find("edit-field", role="text-field")
    ui.press("cmd+a", *"uirenamed", "return")
    ctl.wait_tree(lambda tree: find_session(tree, sid)["name"] == "uirenamed")
    ui.absent("edit-field")
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.covers("ui:notify-badge")
def test_notify_badge_counts_a_background_session_notifications(ctl, ui):
    sid = _new(ctl, noSelect=True)
    for body in ("one", "two"):
        assert_ok(ctl.request("notify", sid, body=body))
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("unseen") == 2)
    ui.find("notify-badge", role="text", value="2")
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.covers("ui:agent-status")
def test_agent_status_glyph_reads_the_session_status(ctl, ui):
    sid = _new(ctl)
    assert_ok(ctl.request("session.status", sid, status="blocked"))
    ui.find("agent-status", role="text", value="blocked")
    assert_ok(ctl.request("session.status", sid, status="completed"))
    ui.find("agent-status", role="text", value="completed")
    assert_ok(ctl.request("session.close", sid))
    wait_until(lambda: "completed" not in _texts(ui, "agent-status"))


@pytest.mark.since("0.39.1")
@pytest.mark.requires("ui-string-values", reason="the tint is only the icon's accessibility value")
@pytest.mark.covers("ui:session-icon", "session.tint")
def test_tinted_icon_names_its_tint(ctl, ui):
    sid = _new(ctl, noSelect=True, tint="orange")
    ui.find("session-icon", role="image", value="orange tint")
    assert_ok(ctl.request("session.tint", sid, mode="set", tint="green", tintOn=["icon", "name"]))
    ui.find("session-icon", role="image", value="green tint")
    assert_ok(ctl.request("session.tint", sid, mode="clear"))
    wait_until(lambda: not [icon for icon in ui.all("session-icon") if icon.value == "green tint"])
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.39.1")
@pytest.mark.covers("ui:companion-marker", "ui:session-row")
def test_companion_rows_nest_fold_and_mark_attention(adapter, ctl, ui):
    """A companion's row is labelled `companion` with its name the value; folding its parent hides it, and the
    parent's marker names it with its status."""
    wid = assert_ok(ctl.request("workspace.new", name="ui-companions-ws"))["id"]
    parent = _new(ctl, workspace=wid)
    assert_ok(ctl.request("session.rename", parent, name="ui-parent"))
    child = assert_ok(ctl.request("session.companion.new", parent, name="ui-child", noSelect=True))["id"]
    marker = "companions: ui-child blocked"

    def markers():
        return [element for element in ui.all("companion-marker") if element.name == marker]

    def child_shown():
        if adapter.has("ui-string-values"):
            return "ui-child" in _texts(ui, "session-row")
        # no row value to read: the companion's row by its label alone
        return any(row.name == "companion" for row in ui.all("session-row"))

    try:
        wait_until(child_shown)
        if adapter.has("ui-string-values"):
            assert [row for row in ui.all("session-row") if row.name == "companion" and ui.text(row) == "ui-child"]
        assert_ok(ctl.request("session.status", child, status="blocked"))
        assert not markers(), "an open parent shows its companions"
        assert_ok(ctl.request("session.collapse", parent))
        wait_until(lambda: not child_shown())
        wait_until(markers)
        assert_ok(ctl.request("session.expand", parent))
        wait_until(child_shown)
        wait_until(lambda: not markers())
    finally:
        assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.since("0.43.0")
@pytest.mark.covers("ui:companion-marker", "session.status")
def test_folded_parent_marks_working_companions_most_urgent_first(adapter, ctl, ui):
    """A working companion lights a folded parent's marker too, and the label lists each hidden companion's status,
    the most urgent first (#1031); an unread notification alone marks none."""
    wid = assert_ok(ctl.request("workspace.new", name="ui-marker-ws"))["id"]
    parent = _new(ctl, workspace=wid)
    worker = assert_ok(ctl.request("session.companion.new", parent, name="ui-worker", noSelect=True))["id"]
    blocked = assert_ok(ctl.request("session.companion.new", parent, name="ui-blocked", noSelect=True))["id"]

    def marked(label):
        return lambda: [element for element in ui.all("companion-marker") if element.name == label]

    def companions_shown():
        if adapter.has("ui-string-values"):
            return bool({"ui-worker", "ui-blocked"} & set(_texts(ui, "session-row")))
        return any(row.name == "companion" for row in ui.all("session-row"))

    try:
        wait_until(companions_shown)
        assert_ok(ctl.request("session.collapse", parent))
        wait_until(lambda: not companions_shown())
        assert_ok(ctl.request("notify", worker, body="unread"))
        ctl.wait_tree(lambda tree: find_session(tree, worker).get("unseen") == 1)
        # the exact label times out if the unread companion is marked too
        assert_ok(ctl.request("session.status", blocked, status="blocked"))
        wait_until(marked("companions: ui-blocked blocked"))
        assert_ok(ctl.request("session.status", worker, status="active"))
        wait_until(marked("companions: ui-blocked blocked, ui-worker active"))
        assert_ok(ctl.request("session.status", worker, status="idle"))
        assert_ok(ctl.request("session.status", blocked, status="idle"))
        wait_until(lambda: not [element for element in ui.all("companion-marker") if "ui-worker" in element.name])
    finally:
        assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.covers("ui:flagged-view-toggle")
def test_flagged_view_toggle_switches_the_sidebar_mode(ctl, ui):
    assert ctl.tree()["tree"]["sidebarMode"] == "tree"
    ui.find("flagged-view-toggle", role="button", enabled=False)
    sid = _new(ctl)
    assert_ok(ctl.request("session.flag", sid, mode="on"))
    try:
        ui.click(ui.find("flagged-view-toggle", enabled=True))
        ctl.wait_tree(lambda tree: tree["tree"]["sidebarMode"] == "flagged")
        ui.click("flagged-view-toggle")
        ctl.wait_tree(lambda tree: tree["tree"]["sidebarMode"] == "tree")
    finally:
        ctl.request("sidebar.mode", mode="tree")
        ctl.request("session.flag", mode="clear")
        ctl.request("session.close", sid)


@pytest.mark.since("0.39.1")
@pytest.mark.covers("ui:flagged-empty-add", "ui:palette-item-{item}")
def test_the_empty_flagged_view_link_opens_the_session_editor(ctl, ui, palette_hint):
    """The empty flagged view's Add Sessions… link opens Edit Flagged Sessions, whose Return flags the highlighted
    (first) row and keeps the editor open."""
    sid = _new(ctl)
    ctl.request("session.flag", mode="clear")
    assert_ok(ctl.request("sidebar.mode", mode="flagged"))
    try:
        ui.click(ui.find("flagged-empty-add"))
        palette_hint()
        ui.find(ui.ui_ids.expand("palette-item-{item}", item=sid))
        ui.press("return")
        tree = ctl.wait_tree(lambda tree: [s for s in sessions(tree) if s.get("flagged")])
        assert [s["id"] for s in sessions(tree) if s.get("flagged")] == session_ids(tree)[:1]
        palette_hint()
        ui.press("escape")
        ui.absent("command-palette")
    finally:
        ctl.request("sidebar.mode", mode="tree")
        ctl.request("session.flag", mode="clear")
        ctl.request("session.close", sid)


@pytest.mark.covers("ui:focus-filter-toggle")
def test_focus_filter_toggle_applies_the_focus_set(adapter, ctl, ui):
    for wid in workspace_ids(ctl.tree()):
        ctl.request("workspace.focus", wid, mode="off")
    ui.find("focus-filter-toggle", role="button", enabled=False, **_valued(adapter, "off"))
    wid = workspace_ids(ctl.tree())[0]
    assert_ok(ctl.request("workspace.focus", wid, mode="add"))
    try:
        ui.click(ui.find("focus-filter-toggle", enabled=True, **_valued(adapter, "off")))
        ctl.wait_tree(lambda tree: tree["tree"]["workspaceFilter"] is True)
        ui.find("focus-filter-toggle", **_valued(adapter, "on"))
        ui.click("focus-filter-toggle")
        ctl.wait_tree(lambda tree: tree["tree"]["workspaceFilter"] is False)
    finally:
        ctl.request("workspace.focus", wid, mode="off")


@pytest.mark.covers("field:tree.idleMs")
def test_idle_ms_starts_with_a_gui_keystroke(app, ctl, ui):
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    assert_absent(ctl.tree()["tree"], "idleMs")
    # A letter left on the prompt line, never run.
    ui.press("q")
    tree = ctl.wait_tree(lambda tree: "idleMs" in tree["tree"])
    assert isinstance(tree["tree"]["idleMs"], int) and tree["tree"]["idleMs"] >= 0
    ctl.wait_text(sid, "q")


@pytest.mark.since("0.40.0")
@pytest.mark.covers("ui:session-info")
def test_session_info_renders_visible_text_below_its_row(ctl, ui):
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.rename", sid, name="ui-info-session"))
        assert_ok(ctl.request("session.info", sid, mode="set", text="**3** agents", markdown=True))
        line = ui.find("session-info", role="text", value="3 agents")
        row = next(row for row in ui.all("session-row") if ui.text(row) == "ui-info-session")
        assert ui.frame(line)[1] > ui.frame(row)[1], "info is below its session name"
        assert_ok(ctl.request("session.info", sid, mode="set", text="updated"))
        ui.find("session-info", role="text", value="updated")
        assert_ok(ctl.request("session.info", sid, mode="clear"))
        ui.absent("session-info")
        assert_ok(ctl.request("session.info", sid, mode="set", text="expires", hideAfter=1))
        ui.find("session-info", role="text", value="expires")
        ui.absent("session-info")
        assert "info" not in find_session(ctl.tree(), sid)
    finally:
        assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ui:session-progress", "field:tree.session.progress")
def test_a_programs_progress_draws_a_bar_under_its_name(ctl, ui, adapter):
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.rename", sid, name="ui-progress-session"))
        program = RecordingProgram(ctl, ui)
        assert_ok(ctl.request("session.type", sid, text=program.shell_line))
        ui.absent("session-progress")
        program.write("\x1b]9;4;1;42\x07")
        bar = ui.find("session-progress", **_valued(adapter, "left: 42%"))
        row = next(row for row in ui.all("session-row") if ui.text(row) == "ui-progress-session")
        left, top, width, height = ui.frame(row)
        bar_left, bar_top, bar_width, bar_height = ui.frame(bar)
        # the reference's row element is the name's text alone, with the bar right under it
        below = bar_height if row.role == "text" else 0
        assert top + height / 2 < bar_top and bar_top + bar_height <= top + height + below + 1, (
            ui.frame(row), ui.frame(bar)
        )
        assert left <= bar_left and bar_left + bar_width <= left + width + 1, (ui.frame(row), ui.frame(bar))
        program.repeat("\x1b]9;4;3\x07")
        ui.find("session-progress", **_valued(adapter, "left: in progress"))
        program.write("\x1b]9;4;0\x07")
        ui.absent("session-progress")
    finally:
        assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ui:session-progress", "session.progress", "cli:session progress")
def test_session_progress_draws_and_removes_the_bar_of_a_row_that_is_not_selected(ctl, cli, ui, adapter):
    sid, selected = _new(ctl), _new(ctl)
    try:
        assert_ok(ctl.request("session.rename", sid, name="ui-progress-write"))
        ui.absent("session-progress")
        written = cli("session", "progress", "pause", "42", "--target", sid)
        assert written.returncode == 0, written
        bar = ui.find("session-progress", **_valued(adapter, "left: paused 42%"))
        row = next(row for row in ui.all("session-row") if ui.text(row) == "ui-progress-write")
        _, top, _, height = ui.frame(row)
        assert top < ui.frame(bar)[1] <= top + height, (ui.frame(row), ui.frame(bar))
        cleared = cli("session", "progress", "clear", "--target", sid)
        assert cleared.returncode == 0, cleared
        ui.absent("session-progress")
    finally:
        assert_ok(ctl.request("session.close", sid))
        assert_ok(ctl.request("session.close", selected))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ui:session-progress", "session.focus", "session.scratch", "session.overlay.open")
def test_the_row_shows_the_progress_of_the_terminal_on_top_only(ctl, ui):
    """The left pane reports all the time, so its report never ends by its age. The right pane and the scratch report
    nothing, and the overlay's program only after the first check."""
    sid = _new(ctl)
    try:
        left, overlay = RecordingProgram(ctl, ui), RecordingProgram(ctl, ui)
        assert_ok(ctl.request("session.type", sid, text=left.shell_line))
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "left", "right")
        assert_ok(ctl.request("session.focus", sid, pane="left"))
        left.repeat("\x1b]9;4;1;42\x07")
        ui.find("session-progress")
        assert_ok(ctl.request("session.focus", sid, pane="right"))
        ui.absent("session-progress")
        assert_ok(ctl.request("session.focus", sid, pane="left"))
        ui.find("session-progress")
        assert_ok(ctl.request("session.scratch", sid, mode="on"))
        ui.absent("session-progress")
        assert_ok(ctl.request("session.scratch", sid, mode="off"))
        ui.find("session-progress")
        assert_ok(ctl.request("session.overlay.open", sid, command=overlay.command))
        ui.absent("session-progress")
        overlay.repeat("\x1b]9;4;2\x07")
        ui.find("session-progress")
        assert_ok(ctl.request("session.overlay.hide", sid))
        # the hidden overlay still reports: without the left report the row is empty, so the next bar is the left one
        left.write("\x1b]9;4;0\x07")
        ui.absent("session-progress")
        left.repeat("\x1b]9;4;1;42\x07")
        ui.find("session-progress")
    finally:
        assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.41.0")
@pytest.mark.covers("sidebar.density", "field:tree.sidebarDensity")
def test_density_command_resizes_the_rendered_rows(ctl, ui):
    def pitch():
        # rows sit edge to edge, so a session row's offset under its workspace row is the row height
        workspace, session = ui.frame(ui.find("workspace-row"))[1], ui.frame(ui.find("session-row"))[1]
        assert session > workspace, (workspace, session)
        return session - workspace

    assert ctl.tree()["tree"]["sidebarDensity"] == "default"
    standard = pitch()
    try:
        assert assert_ok(ctl.request("sidebar.density", mode="compact")) == {"text": "compact"}
        wait_until(lambda: pitch() < standard)
        assert ctl.tree()["tree"]["sidebarDensity"] == "compact"
        assert assert_ok(ctl.request("sidebar.density")) == {"text": "default"}
        wait_until(lambda: abs(pitch() - standard) < 0.5)
        assert_error(ctl.request("sidebar.density", mode="dense"), "invalid sidebar density: dense")
    finally:
        ctl.request("sidebar.density", mode="default")
