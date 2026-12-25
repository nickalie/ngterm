"""The title bar's buttons and what they open: split, scratch, quick terminal, sidebar, terminal zoom, the dashboard
grid, search, and the recent-sessions, attention and custom-commands popovers. Each click is read back through the
tree; a test that opens something closes it."""

import re
import sys

import pytest
from agterm_conformance.drivers.base import ElementNotFound
from agterm_conformance.drivers.palette import first_row_reads
from agterm_conformance.match import active_session_id, assert_ok, find_session, session_ids
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import WaitTimeout, wait_until


def _new(ctl, **args):
    sid = assert_ok(ctl.request("session.new", **args))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _top(ctl):
    return ctl.tree()["tree"]


def _valued(adapter, value):
    """The `value=` predicate where the accessibility tree carries a control's string value (`ui-string-values`)."""
    return {"value": value} if adapter.has("ui-string-values") else {}


def _sidebar_visible(ctl):
    (window,) = assert_ok(ctl.request("window.list"))["windows"]
    return window["sidebarVisible"]


@pytest.mark.covers("ui:sidebar-toggle-button")
def test_sidebar_toggle_button_hides_and_shows_the_sidebar(ctl, ui):
    assert _sidebar_visible(ctl) is True
    try:
        ui.click(ui.find("sidebar-toggle-button", role="button"))
        wait_until(lambda: _sidebar_visible(ctl) is False)
        ui.click("sidebar-toggle-button")
        wait_until(lambda: _sidebar_visible(ctl) is True)
    finally:
        ctl.request("sidebar", mode="show")


@pytest.mark.covers("ui:split-toggle")
def test_split_toggle_reads_back_the_split(adapter, ctl, ui):
    sid = _new(ctl)
    ui.find("split-toggle", role="button", **_valued(adapter, "none"))
    ui.click("split-toggle")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("split") is True)
    ctl.wait_mounted(sid, "right")
    ui.find("split-toggle", **_valued(adapter, "both"))
    ui.click("split-toggle")
    tree = ctl.wait_tree(lambda tree: find_session(tree, sid).get("split") is False)
    shown = "right" if find_session(tree, sid)["splitFocused"] else "left"
    ui.find("split-toggle", **_valued(adapter, shown))
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.covers("ui:scratch-toggle")
def test_scratch_toggle_shows_and_hides_the_scratch_terminal(ctl, ui):
    sid = _new(ctl)
    ui.click(ui.find("scratch-toggle", role="button", enabled=True))
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("scratch") is True)
    ctl.wait_mounted(sid, "scratch")
    ui.click("scratch-toggle")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("scratch") is False)
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.covers("ui:quick-terminal-toggle", "ui:quick-terminal")
def test_quick_terminal_toggle_shows_and_hides_the_panel(ctl, ui):
    assert _top(ctl)["quickVisible"] is False
    ui.absent("quick-terminal")
    try:
        ui.click(ui.find("quick-terminal-toggle", role="button", enabled=True))
        ctl.wait_tree(lambda tree: tree["tree"]["quickVisible"] is True)
        ui.find("quick-terminal")
        ui.click("quick-terminal-toggle")
        ctl.wait_tree(lambda tree: tree["tree"]["quickVisible"] is False)
        ui.absent("quick-terminal")
    finally:
        ctl.request("quick", mode="hide")


@pytest.mark.covers("ui:terminal-zoom", "ui:terminal-zoom-exit")
def test_terminal_zoom_exit_button_ends_the_zoom(ctl, ui):
    sid = _new(ctl)
    assert_ok(ctl.request("surface.zoom", "active", mode="show"))
    try:
        assert _top(ctl)["zoomedSurface"] == f"surface:{sid}:left"
        ui.find("terminal-zoom")
        ui.click(ui.find("terminal-zoom-exit", role="button", name="Exit Terminal Zoom"))
        ctl.wait_tree(lambda tree: "zoomedSurface" not in tree["tree"])
        ui.absent("terminal-zoom")
    finally:
        ctl.request("surface.zoom", "active", mode="hide")
        ctl.request("session.close", sid)


@pytest.mark.covers(
    "ui:dashboard-toggle-button", "ui:dashboard", "ui:dashboard-cell", "ui:dashboard-highlighted", "ui:dashboard-exit"
)
def test_dashboard_button_opens_the_grid_and_exit_closes_it(ctl, ui):
    sids = [_new(ctl), _new(ctl)]
    try:
        ui.click(ui.find("dashboard-toggle-button", role="button", enabled=True))
        tree = ctl.wait_tree(lambda tree: tree["tree"].get("dashboardMembers"))
        members = tree["tree"]["dashboardMembers"]
        ui.find("dashboard")
        wait_until(lambda: len(ui.all("dashboard-cell")) == len(members))
        assert len(ui.all("dashboard-highlighted")) == 1
        ui.absent("dashboard-toggle-button")
        ui.click(ui.find("dashboard-exit", role="button", name="Exit Dashboard"))
        ctl.wait_tree(lambda tree: "dashboardMembers" not in tree["tree"])
        ui.absent("dashboard")
    finally:
        ctl.request("dashboard", close=True)
        for sid in sids:
            ctl.request("session.close", sid)


def _terminal_text_areas(ui):
    """The text areas that a dictation tool can type into: a pane's own, not a dashboard cell's."""
    return [line for line in ui.tree_dump().splitlines() if "text-field" in line and "name='Terminal'" in line]


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ui:dashboard-cell", "dashboard")
def test_a_dashboard_cell_exposes_no_terminal_text_area(ctl, ui):
    """#1158: a cell only shows its session, so assistive technology finds no "Terminal" text area while the grid is
    open, also after a member closes behind it. The pane has its text area again when the grid closes."""
    other = _new(ctl)
    sid = _new(ctl)
    try:
        wait_until(lambda: len(_terminal_text_areas(ui)) == 1)
        assert_ok(ctl.request("dashboard", targets=[sid, other]))
        ui.count("dashboard-cell", 2)
        wait_until(lambda: not _terminal_text_areas(ui))
        assert_ok(ctl.request("session.close", other))
        ui.count("dashboard-cell", 1)
        assert not _terminal_text_areas(ui), "the cell is a text area after the grid changed"
        assert_ok(ctl.request("dashboard", close=True))
        ui.absent("dashboard")
        wait_until(lambda: len(_terminal_text_areas(ui)) == 1)
    finally:
        ctl.request("dashboard", close=True)
        for session in (sid, other):
            ctl.request("session.close", session)


test_a_dashboard_cell_exposes_no_terminal_text_area_below_the_level = ported_ahead(
    test_a_dashboard_cell_exposes_no_terminal_text_area
)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:dashboard-toggle-button", "sidebar.mode", "session.flag")
def test_dashboard_button_is_disabled_while_the_flagged_view_is_empty(ctl, ui):
    """#1240: the button follows the check that the grid opens from."""
    sid = _new(ctl)
    try:
        ui.find("dashboard-toggle-button", role="button", enabled=True)
        assert_ok(ctl.request("sidebar.mode", mode="flagged"))
        ui.find("dashboard-toggle-button", role="button", enabled=False)
        assert_ok(ctl.request("session.flag", sid, mode="on"))
        ui.click(ui.find("dashboard-toggle-button", role="button", enabled=True))
        tree = ctl.wait_tree(lambda tree: tree["tree"].get("dashboardMembers"))
        assert tree["tree"]["dashboardMembers"] == [f"{sid}:left"]
    finally:
        ctl.request("dashboard", close=True)
        ctl.request("sidebar.mode", mode="tree")
        ctl.request("session.close", sid)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:dashboard", "ui:command-palette", "sidebar.mode", "session.flag")
def test_an_empty_flagged_view_opens_no_grid_but_the_shortcut_closes_an_open_one(ctl, ui):
    """#1240: the shortcut and the palette row open nothing while no session is flagged. A grid that is open when the
    last flag goes still closes with the shortcut."""
    actions = assert_ok(ctl.request("keymap.list"))["keymap"]["actions"]
    (shortcut,) = [action["chord"] for action in actions if action["action"] == "dashboard"]
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("sidebar.mode", mode="flagged"))
        ui.find("dashboard-toggle-button", role="button", enabled=False)
        ui.press(shortcut)
        # the palette opens after the app handled the shortcut
        ui.menu("Navigate", "Command Palette")
        try:
            ui.find("command-palette", role="text-field")
            assert "dashboardMembers" not in _top(ctl)
            ui.type_text("Dashboard")
            wait_until(lambda: first_row_reads(ui, "Dashboard"), timeout=ui.timeout)
            ui.press("return")
            # a row that runs closes the palette, so only a row that is off lets the field get this key
            ui.type_text("x")
            wait_until(lambda: ui.text(ui.find("command-palette", role="text-field")).endswith("x"), timeout=ui.timeout)
            assert "dashboardMembers" not in _top(ctl)
        finally:
            ui.press("escape")
        ui.absent("command-palette")

        assert_ok(ctl.request("session.flag", sid, mode="on"))
        ui.find("dashboard-toggle-button", role="button", enabled=True)
        ui.press(shortcut)
        tree = ctl.wait_tree(lambda tree: tree["tree"].get("dashboardMembers"))
        assert tree["tree"]["dashboardMembers"] == [f"{sid}:left"]
        ui.find("dashboard")
        assert_ok(ctl.request("session.flag", mode="clear"))
        assert _top(ctl)["dashboardMembers"] == [f"{sid}:left"]
        ui.press(shortcut)
        ctl.wait_tree(lambda tree: "dashboardMembers" not in tree["tree"])
        ui.absent("dashboard")
    finally:
        ctl.request("dashboard", close=True)
        ctl.request("session.flag", mode="clear")
        ctl.request("sidebar.mode", mode="tree")
        ctl.request("session.close", sid)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:dashboard-toggle-button", "pick.open")
def test_a_pending_picker_disables_the_dashboard_button(ctl, ui):
    sid = _new(ctl)
    ui.find("dashboard-toggle-button", role="button", enabled=True)
    pick = assert_ok(ctl.request("pick.open", items=[{"id": "one", "label": "One"}]))["id"]
    try:
        ui.find("dashboard-toggle-button", role="button", enabled=False)
        assert_ok(ctl.request("pick.cancel", pick))
        ui.find("dashboard-toggle-button", role="button", enabled=True)
    finally:
        ctl.request("pick.cancel", pick)
        ctl.request("session.close", sid)


@pytest.mark.covers(
    "ui:dashboard-overlay-cover", "ui:dashboard-overlay-cover-source", "ui:dashboard-overlay-cover-title"
)
def test_dashboard_cell_under_a_page_names_the_page(ctl, ui):
    sid = _new(ctl)
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    page = ctl.instance.root / "cover.html"
    page.write_text("<!doctype html><title>Cover Title</title><body>page</body>")
    try:
        assert_ok(ctl.request("dashboard", targets=[sid]))
        wait_until(lambda: len(ui.all("dashboard-cell")) == 2)
        ui.absent("dashboard-overlay-cover")
        assert_ok(ctl.request("session.overlay.open", sid, html=str(page), pane="right"))
        wait_until(lambda: len(ui.all("dashboard-overlay-cover")) == 1)
        assert ui.text("dashboard-overlay-cover") == "HTML overlay"
        wait_until(lambda: ui.text("dashboard-overlay-cover-source") == "cover.html")
        wait_until(lambda: ui.text("dashboard-overlay-cover-title") == "Cover Title")
        assert_ok(ctl.request("session.overlay.close", sid, pane="right"))
        ui.absent("dashboard-overlay-cover")
    finally:
        ctl.request("dashboard", close=True)
        ctl.request("session.close", sid)


@pytest.mark.covers("ui:recent-sessions-button", "ui:recent-session-row")
def test_recent_sessions_popover_switches_to_the_previous_session(app, ctl, ui):
    (first,) = session_ids(ctl.tree())
    ctl.wait_mounted(first, "left")
    ui.find("recent-sessions-button", role="button", enabled=False)
    second = _new(ctl)
    assert active_session_id(ctl.tree()) == second
    ui.click(ui.find("recent-sessions-button", enabled=True))
    wait_until(lambda: len(ui.all("recent-session-row")) == 1)
    ui.click("recent-session-row")
    ctl.wait_tree(lambda tree: active_session_id(tree) == first)
    ui.absent("recent-session-row")


@pytest.mark.covers("ui:attention-button", "ui:attention-session-row")
def test_attention_button_lists_the_blocked_session(adapter, launch, ui_for):
    ctl = launch(settings={"attentionButtonEnabled": True})
    ui = ui_for(ctl)
    (first,) = session_ids(ctl.tree())
    ctl.wait_mounted(first, "left")
    ui.find("attention-button", role="button", enabled=False, **_valued(adapter, "none"))
    blocked = _new(ctl, noSelect=True)
    assert_ok(ctl.request("session.status", blocked, status="blocked"))
    ui.click(ui.find("attention-button", enabled=True, **_valued(adapter, "blocked")))
    wait_until(lambda: len(ui.all("attention-session-row")) == 1)
    ui.click("attention-session-row")
    ctl.wait_tree(lambda tree: active_session_id(tree) == blocked)
    ui.absent("attention-session-row")


@pytest.mark.covers("ui:overlay-toggle")
def test_overlay_toggle_hides_and_shows_the_session_overlays(adapter, launch, ui_for):
    # Hidden by default; once enabled it stays drawn, disabled with nothing to hide (upstream's
    # testTheTitleBarButtonStaysVisibleAndHidesAndShowsTheSessionOverlays).
    ctl = launch(settings={"shownInterfaceElements": ["overlayToggle"]})
    ui = ui_for(ctl)
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    ui.find("overlay-toggle", role="button", enabled=False)
    assert_ok(ctl.request("session.overlay.open", sid, command="sh -c 'cat'"))
    ui.click(ui.find("overlay-toggle", enabled=True))
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("hiddenOverlays") == ["session"])
    ui.find("overlay-toggle", **_valued(adapter, "hidden"))
    ui.click("overlay-toggle")
    ctl.wait_tree(lambda tree: "hiddenOverlays" not in find_session(tree, sid))
    ui.find("overlay-toggle", **_valued(adapter, "shown"))
    pick = assert_ok(ctl.request("pick.open", items=[{"id": "one", "label": "One"}]))["id"]
    try:
        # An open picker disables it, as it does the menu item.
        ui.find("overlay-toggle", enabled=False)
    finally:
        assert_ok(ctl.request("pick.cancel", pick))
    ui.find("overlay-toggle", enabled=True)
    assert_ok(ctl.request("session.overlay.close", sid))


def _history(ctl, window=None):
    tree = _top(ctl) if window is None else _tree_of(ctl, window)["tree"]
    return tree["canGoBack"], tree["canGoForward"]


def _tree_of(ctl, window):
    return assert_ok(ctl.request("tree", window=window))


def _chord(ctl, name):
    listing = assert_ok(ctl.request("keymap.list"))["keymap"]
    return next(action["chord"] for action in listing["actions"] if action["action"] == name)


@pytest.mark.since("0.46.1")
@pytest.mark.covers("ui:back-button", "ui:forward-button", "session.go", "field:tree.canGoBack",
                    "field:tree.canGoForward")
def test_back_and_forward_step_through_the_visited_sessions(launch, ui_for):
    # Hidden by default; upstream's testBackAndForwardStepThroughVisitedSessionsByKeyMenuButtonAndControl.
    ctl = launch(settings={"shownInterfaceElements": ["backForward"]})
    ui = ui_for(ctl)
    (first,) = session_ids(ctl.tree())
    second, third = _new(ctl), _new(ctl)
    assert_ok(ctl.request("session.select", first))
    ui.find("back-button", role="button", enabled=False)
    ui.find("forward-button", role="button", enabled=False)
    assert _history(ctl) == (False, False), "a control select is no visit"

    def active(sid):
        return lambda: active_session_id(ctl.tree()) == sid

    for sid in (second, third):
        ui.press(_chord(ctl, "next_session"))
        wait_until(active(sid))
    wait_until(lambda: _history(ctl) == (True, False))
    ui.press(_chord(ctl, "session_back"))
    wait_until(active(second))
    ui.click(ui.find("back-button", enabled=True))
    wait_until(active(first))
    ui.find("back-button", enabled=False)
    ui.press(_chord(ctl, "session_forward"))
    wait_until(active(second))
    ui.click(ui.find("forward-button", enabled=True))
    wait_until(active(third))
    ui.find("forward-button", enabled=False)
    assert assert_ok(ctl.request("session.go", to="back"))["id"] == second
    assert _history(ctl) == (True, True)


def _menu_item_enabled(ctl, title):
    items = assert_ok(ctl.request("keymap.list"))["keymap"]["menu"]
    (item,) = [item for item in items if item["title"] == title]
    return item.get("enabled", True)


@pytest.mark.since("0.46.1")
@pytest.mark.covers("field:tree.canGoBack", "field:tree.canGoForward")
def test_the_navigate_menu_steps_back_and_forward(launch, ui_for):
    ctl = launch()
    ui = ui_for(ctl)
    (first,) = session_ids(ctl.tree())
    second = _new(ctl)
    assert_ok(ctl.request("session.select", first))
    for title, reached in (("Next Session", second), ("Back", first), ("Forward", second)):
        # the menu turns an item on after the tree reports the step, and a press of an item that is off does nothing
        wait_until(lambda title=title: _menu_item_enabled(ctl, title))
        ui.menu("Navigate", title)
        wait_until(lambda reached=reached: active_session_id(ctl.tree()) == reached)


@pytest.mark.since("0.46.1")
@pytest.mark.covers("session.go", "session.close", "window.new", "ui:session-row", "field:tree.canGoBack",
                    "field:tree.canGoForward")
def test_back_skips_a_closed_session_and_returns_from_a_reopened_one(launch, ui_for):
    ctl = launch()
    ui = ui_for(ctl)
    (first,) = session_ids(ctl.tree())
    second, third = _new(ctl), _new(ctl)
    assert_ok(ctl.request("session.select", first))

    def step(action, reached):
        ui.press(_chord(ctl, action))
        wait_until(lambda: active_session_id(ctl.tree()) == reached)

    step("next_session", second)
    step("next_session", third)
    assert_ok(ctl.request("session.close", second))
    step("session_back", first)
    assert _history(ctl) == (False, True)
    step("session_forward", third)
    step("reopen_recent", second)
    step("session_back", third)
    assert _history(ctl) == (True, True)
    (window,) = [each["id"] for each in assert_ok(ctl.request("window.list"))["windows"]]
    other = assert_ok(ctl.request("window.new"))["id"]
    (start,) = session_ids(_tree_of(ctl, other))
    visited = assert_ok(ctl.request("session.new", name="visited-row", window=other))["id"]
    assert_ok(ctl.request("session.select", start, window=other))
    assert _history(ctl, other) == (False, False)
    ui.mouse_click(wait_until(
        lambda: next((row for row in ui.all("session-row") if ui.text(row) == "visited-row"), None), timeout=ui.timeout
    ))
    wait_until(lambda: active_session_id(_tree_of(ctl, other)) == visited)
    assert _history(ctl, other) == (True, False)
    assert _history(ctl, window) == (True, True), "a visit in one window leaves the history of the other"


@pytest.mark.since("0.46.1")
@pytest.mark.covers("keymap.reload", "field:tree.session.flagged")
def test_a_keymap_line_on_the_chord_of_back_keeps_it(launch, ui_for):
    ctl = launch()
    ui = ui_for(ctl)
    (first,) = session_ids(ctl.tree())
    second = _new(ctl)
    assert_ok(ctl.request("session.select", first))
    chord = _chord(ctl, "session_back")
    ui.press(_chord(ctl, "next_session"))
    wait_until(lambda: active_session_id(ctl.tree()) == second)
    (ctl.instance.state_dir / "config" / "keymap.conf").write_text(f"map {chord} toggle_flag\n")
    assert_ok(ctl.request("keymap.reload"))
    ui.press(chord)
    ctl.wait_tree(lambda tree: find_session(tree, second).get("flagged") is True)
    assert active_session_id(ctl.tree()) == second
    assert _history(ctl) == (True, False)


def _custom_commands(ctl, count):
    lines = "".join(f'command "ui-cmd-{n}" true\n' for n in range(1, count + 1))
    (ctl.instance.state_dir / "config" / "keymap.conf").write_text(lines)
    assert_ok(ctl.request("keymap.reload"))


@pytest.mark.covers("ui:custom-commands-button", "ui:custom-command-row", "ui:custom-command-top-row")
def test_custom_commands_popover_lists_the_keymap_commands(launch, ui_for):
    # Hidden by default; past five commands the most-run ones lead the list.
    ctl = launch(settings={"shownInterfaceElements": ["customCommands"]})
    ui = ui_for(ctl)
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    ui.find("custom-commands-button", role="button", enabled=False)
    _custom_commands(ctl, 6)
    ui.click(ui.find("custom-commands-button", enabled=True))
    wait_until(lambda: len(ui.all("custom-command-row")) == 6)
    assert ui.all("custom-command-top-row") == []
    ui.click(ui.all("custom-command-row")[-1])
    ui.absent("custom-command-row")
    ui.click("custom-commands-button")
    wait_until(lambda: len(ui.all("custom-command-top-row")) == 1 and len(ui.all("custom-command-row")) == 5)
    ui.click("custom-commands-button")
    ui.absent("custom-command-row")


@pytest.mark.covers("ui:search-field", "ui:search-counter")
def test_find_bar_counts_the_matches(ctl, ui):
    sid = _new(ctl)
    marker = "zqxuisearch"
    assert_ok(ctl.request("session.type", sid, text=f"printf '%s%s\\n%s%s\\n' zqx uisearch zqx uisearch\n"))
    ctl.wait_text(sid, rf"(?m)^{marker}\n{marker}$")
    ui.menu("View", "Find…")
    field = ui.find("search-field", role="text-field")

    def matches():
        """The counter counts what the pane holds: the two lines printed, and the needle itself when a press went to
        the terminal before the field took the focus (it then waits on the prompt line)."""
        found = len(re.findall(marker, assert_ok(ctl.request("session.text", sid, all=True))["text"]))
        assert found >= 2, found
        return any(re.search(rf"\b{found}\b", ui.text(counter)) for counter in ui.all("search-counter"))

    def counted():
        # Typed, as the counter fills only once a typed needle searches; retyped, since a needle typed before the
        # output rendered never counts.
        ui.set_text(field, "")
        ui.focus(field)
        ui.press(*marker)
        try:
            return wait_until(matches, 3)
        except WaitTimeout:
            return None

    try:
        wait_until(counted, 20)
    except WaitTimeout as error:
        pane = assert_ok(ctl.request("session.text", sid))["text"][-300:]
        counters = [ui.text(counter) for counter in ui.all("search-counter")]
        # read afresh: `field` is the snapshot taken before typing
        raise AssertionError(
            f"{error}; field {ui.text('search-field')!r}; counters {counters!r}; pane ends {pane!r}"
        ) from None
    ui.menu("View", "Find…")
    ui.absent("search-field")
    assert_ok(ctl.request("session.close", sid))


# The bar's buttons right of the title: the left one of them bounds the title's free part of the bar.
TRAILING_BUTTONS = (
    "recent-sessions-button", "attention-button", "split-toggle", "scratch-toggle", "quick-terminal-toggle",
    "dashboard-toggle-button", "overlay-toggle", "custom-commands-button",
)  # fmt: skip
WINDOWS_ONLY = pytest.mark.skipif(
    sys.platform != "win32",
    reason="the window manager maximizes and moves the window and shows its menu: the suite's Xvfb runs none, and "
    "macOS has no Rust UI leg",
)


def _window_node(ctl):
    (window,) = assert_ok(ctl.request("window.list"))["windows"]
    return window


def _bar_point(ui):
    """The window and an offset in it on the bar's free part: between the sidebar toggle and the first button right
    of the title, where a press reaches the bar itself."""
    window = ui.window()
    x, y, width, height = ui.frame(window)
    tx, ty, tw, th = ui.frame("sidebar-toggle-button")
    right = min(
        frame[0]
        for frame in (ui.frame(element) for name in TRAILING_BUTTONS for element in ui.all(name))
        if frame[0] > tx + tw and abs(frame[1] + frame[3] / 2 - (ty + th / 2)) < th
    )
    left = tx + tw
    assert right - left > 40, f"no free bar between {left} and {right}"
    return window, ((left + right) / 2 - x) / width, (ty + th / 2 - y) / height


@WINDOWS_ONLY
@pytest.mark.covers("window.zoom", "field:window.zoomed")
def test_a_double_click_on_the_title_bar_toggles_the_window_zoom(ctl, ui):
    assert _window_node(ctl)["zoomed"] is False
    try:
        for zoomed in (True, False):
            window, ox, oy = _bar_point(ui)
            ui.mouse_double_click(window, offset=(ox, oy))

            def reads(zoomed=zoomed):
                assert _window_node(ctl)["zoomed"] is zoomed, f"zoomed is not {zoomed}"
                return True

            reads.__qualname__ = f"the window reading zoomed {zoomed}"
            wait_until(reads, timeout=ui.timeout)
    finally:
        if _window_node(ctl)["zoomed"]:
            ctl.request("window.zoom")


@WINDOWS_ONLY
def test_dragging_the_title_bar_moves_the_window(ctl, ui):
    """The window's frame as UI Automation reads it: the build reads no window position back over the protocol (it
    does not claim `window-geometry`). The system's move anchors where the pointer is when the app handles the press,
    so a loaded runner can lose the drag's first few small steps; the window follows the rest of it. A drag back by
    what it moved puts the window back within the same loss."""
    steps = 60
    lost = 5
    drag = {"steps": steps, "press_for": 0.2, "duration": 1.0, "hold_for": 0.2}

    def band(wanted):
        return sorted((wanted * (steps - lost) / steps, wanted))

    def followed(before, dx, dy):
        def check():
            frame = ui.frame(ui.window())
            moved = (frame[0] - before[0], frame[1] - before[1])
            for wanted, got in zip((dx, dy), moved):
                low, high = band(wanted)
                assert low - 3 <= got <= high + 3, (before, frame, (dx, dy))
            assert frame[2:] == before[2:], (before, frame)
            return moved

        check.__qualname__ = f"the window's frame moved by the drag ({dx}, {dy}) from {before}"
        return wait_until(check, timeout=ui.timeout)

    window, ox, oy = _bar_point(ui)
    before = ui.frame(window)
    ui.drag_by(window, 120, 80, offset=(ox, oy), **drag)
    moved = followed(before, 120, 80)
    assert _window_node(ctl)["zoomed"] is False
    window, ox, oy = _bar_point(ui)
    start = ui.frame(window)
    ui.drag_by(window, *(-delta for delta in moved), offset=(ox, oy), **drag)
    followed(start, *(-delta for delta in moved))


@WINDOWS_ONLY
def test_a_secondary_click_on_the_title_bar_opens_the_window_menu(ctl, ui):
    """The system menu, its items enabled for a restored window as a caption's own menu has them; Escape closes it."""
    window, ox, oy = _bar_point(ui)
    ui.mouse_click(window, button="right", offset=(ox, oy))
    try:
        assert ui.menu_item("Restore").enabled is False
        for item in ("Move", "Size", "Minimize", "Maximize", "Close"):
            assert ui.menu_item(item).enabled is True, item
    finally:
        ui.press("escape")

    def closed():
        try:
            ui.menu_item("Maximize", timeout=0.2)
        except ElementNotFound:
            return True
        return False

    closed.__qualname__ = "the window menu closed"
    wait_until(closed, timeout=ui.timeout)
    window = _window_node(ctl)
    assert (window["open"], window["zoomed"], window["minimized"]) == (True, False, False), window
