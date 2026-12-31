"""The Settings window, tab by tab: every control's id and role, the state seeded settings put it in, and a toggle
that live-applies. One instance for the module, relaunched once so the seed can name directories in its own root."""

import json
import time

import pytest
from agterm_conformance.command_line import read_written
from agterm_conformance.drivers.base import ElementNotFound
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl, launch_options
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import DEFAULT_TIMEOUT, wait_until

STATUSES = ("active", "blocked", "completed")
INTERFACE_ELEMENTS = (
    "sidebarToggle", "workspaceName", "sessionName", "windowName", "remoteHost", "sessionContext", "recentSessions",
    "scratch", "split", "dashboard", "quickTerminal", "customCommands", "newWorkspace", "newSession", "flaggedView",
    "focusFilter", "workspaceAddSession", "workspaceChevrons", "backForward",
)  # fmt: skip


@pytest.fixture(scope="module")
def seeded(adapter, request):
    instance = adapter.launch(**launch_options(request))
    relaunching = False
    try:
        config = instance.state_dir / "config"
        settings = {
            # Shows the custom-directory row and the Use Default button.
            "newSessionDirectory": "custom",
            "newSessionCustomDirectory": str(instance.root),
            "configDirectory": str(config),
            # Shows the second theme picker.
            "followSystemAppearance": True,
            "theme": "Alabaster",
            "darkTheme": "Dracula",
            "notificationsEnabled": False,
            "attentionButtonEnabled": True,
        }
        (instance.state_dir / "settings.json").write_text(json.dumps(settings))
        relaunching = True
        instance = adapter.relaunch(instance)
        relaunching = False
        ctl = Ctl(instance)
        (sid,) = session_ids(ctl.tree())
        ctl.wait_mounted(sid, "left")
        yield ctl
    finally:
        # A failed relaunch has stopped what it started and keeps the root for its log.
        if not relaunching:
            adapter.stop(instance)


def _open_settings(ui):
    if ui.name in ("atspi", "uia"):
        # Linux and Windows have no Settings chord (the GTK build's menu, which ngterm's follows): the app menu's item
        # opens it.
        ui.menu("ngterm", "Settings…")
    else:
        ui.press("cmd+,")


def _open(ui, tab):
    try:
        found = ui.tab(tab, timeout=1)
    except ElementNotFound:
        _open_settings(ui)
        found = ui.tab(tab)
    ui.click(found)


# How long a pressed popup gets to show its menu before the press counts as missed: the driver's own wait, so a menu
# that is merely slow to show (or to reach the accessibility tree) is not taken for a missed press.
MENU_SHOWN = DEFAULT_TIMEOUT


def _choose(ui, tab, picker, item):
    """Pick `item` from the menu of the popup `picker` on Settings' `tab`, and wait until that menu is closed: until
    the app draws a frame without it, the closed menu stays in the accessibility tree, and the next press on a picker
    can find that menu's item and press a node the app has removed."""
    ui.choose(_menu_with(ui, tab, picker, item))


def _menu_with(ui, tab, picker, item):
    """Open the menu of the popup `picker` on Settings' `tab` and return its `item`. Right after a tab switch the
    reference's press can land on the popup the previous tab showed in that place and open that one's menu
    (reference-macos: the Interface tab's session-info menu over Appearance's density picker), so the test goes on once
    the open menu is the picker's own: a menu without `item` is dismissed and the picker pressed again. Where Settings
    is a popup in the main window (the Rust build), that Escape closes Settings itself when no menu was open, so a
    picker gone from the tree has Settings opened on `tab` again first."""

    def opened():
        if not ui.all(picker):
            _open(ui, tab)
        ui.click(ui.find(picker, role="popup"))
        try:
            return ui.menu_item(item, timeout=MENU_SHOWN)
        except ElementNotFound as error:
            ui.press("escape")
            raise AssertionError(f"the open menu has no {item!r}: {error}") from None

    opened.__qualname__ = f"{picker}'s menu listing {item!r}"
    return wait_until(opened, timeout=3 * MENU_SHOWN)


def _check(ui, expected):
    """`expected` maps an id to its role, or to None where the role is the platform's own (a stepper, a color well)."""
    for ui_id, role in expected.items():
        ui.find(ui_id, **({} if role is None else {"role": role}))


@pytest.mark.covers(
    "ui:settings-scroll-speed",
    "ui:settings-right-click-paste",
    "ui:settings-link-open-mode",
    "ui:settings-workspace-row-click-expands",
    "ui:settings-new-session-directory",
    "ui:settings-new-session-custom-dir",
    "ui:settings-new-session-choose",
    "ui:settings-new-session-placement",
    "ui:settings-restore-mode",
    "ui:settings-restore-restart-hint",
    "ui:settings-confirm-close-session",
    "ui:settings-close-grace-undo",
    "ui:settings-flagged-view-layout",
    "ui:settings-quick-terminal-size",
    "ui:settings-inherit-global-ghostty",
)
def test_general_tab(seeded, ui_for):
    ui = ui_for(seeded)
    _open(ui, "General")
    _check(
        ui,
        {
            "settings-scroll-speed": "slider",
            "settings-right-click-paste": "checkbox",
            "settings-link-open-mode": "popup",
            "settings-workspace-row-click-expands": "checkbox",
            "settings-new-session-directory": "popup",
            "settings-new-session-choose": "button",
            "settings-new-session-placement": "popup",
            "settings-restore-mode": "popup",
            "settings-restore-restart-hint": "text",
            "settings-confirm-close-session": "checkbox",
            "settings-close-grace-undo": "checkbox",
            "settings-flagged-view-layout": "popup",
            "settings-quick-terminal-size": "popup",
            "settings-inherit-global-ghostty": "checkbox",
        },
    )
    assert ui.text(ui.find("settings-new-session-custom-dir", role="text")) == str(seeded.instance.root)


@pytest.mark.covers(
    "ui:settings-font-family",
    "ui:settings-font-size",
    "ui:settings-cursor-style",
    "ui:settings-cursor-blink",
    "ui:settings-theme",
    "ui:settings-follow-appearance",
    "ui:settings-theme-dark",
    "ui:settings-toolbar-mode",
    "ui:settings-bg-opacity",
    "ui:settings-bg-blur",
    "ui:settings-ignore-reduce-transparency",
    "ui:settings-sidebar-shift",
    "ui:settings-sidebar-font-size",
    "ui:settings-interface-font-size",
    "ui:settings-inactive-pane-mute",
)
def test_appearance_tab(seeded, ui_for):
    ui = ui_for(seeded)
    _open(ui, "Appearance")
    _check(
        ui,
        {
            "settings-font-family": "popup",
            "settings-font-size": None,
            "settings-cursor-style": "popup",
            "settings-cursor-blink": "popup",
            "settings-theme": "popup",
            "settings-theme-dark": "popup",
            "settings-toolbar-mode": "popup",
            "settings-bg-opacity": "slider",
            "settings-ignore-reduce-transparency": "checkbox",
            "settings-sidebar-shift": "slider",
            "settings-sidebar-font-size": None,
            "settings-sidebar-density": "popup",
            "settings-interface-font-size": None,
            "settings-inactive-pane-mute": "slider",
        },
    )
    ui.find("settings-follow-appearance", role="checkbox", value=1)
    # Blur needs opacity below 100%, which the seed leaves at its default.
    ui.find("settings-bg-blur", role="slider", enabled=False)


def _settings(ctl):
    return json.loads(read_written(ctl.instance.state_dir / "settings.json"))


@pytest.mark.since("0.39.1")
@pytest.mark.covers("ui:settings-ignore-reduce-transparency")
def test_ignore_reduce_transparency_toggle_persists(seeded, ui_for):
    ui = ui_for(seeded)
    _open(ui, "Appearance")
    toggle = "settings-ignore-reduce-transparency"
    ui.click(ui.find(toggle, role="checkbox", value=0))
    try:
        wait_until(lambda: _settings(seeded).get("ignoreReduceTransparency") is True)
    finally:
        # The module's instance outlives a failed attempt: the toggle goes back off whatever was stored.
        ui.click(ui.find(toggle, role="checkbox", value=1))
    # Off removes the key rather than storing false.
    wait_until(lambda: "ignoreReduceTransparency" not in _settings(seeded))


@pytest.mark.covers("ui:settings-interface-{element}", "ui:settings-auto-hide-inactive-sidebars")
def test_interface_tab_toggles_title_bar_buttons(seeded, ui_for):
    ui = ui_for(seeded)
    _open(ui, "Interface")
    for element in INTERFACE_ELEMENTS:
        ui.find(ui.ui_ids.expand("settings-interface-{element}", element=element), role="checkbox")
    ui.find("settings-auto-hide-inactive-sidebars", role="checkbox", value=0)
    split = ui.ui_ids.expand("settings-interface-{element}", element="split")
    ui.find("split-toggle")
    ui.click(ui.find(split, value=1))
    try:
        ui.absent("split-toggle")
    finally:
        # The module's instance outlives a failed attempt, and a rerun needs the button back.
        ui.click(ui.find(split, value=0))
    ui.find("split-toggle")


@pytest.mark.since("0.46.1")
@pytest.mark.covers("ui:settings-interface-{element}", "ui:back-button", "ui:forward-button")
def test_the_back_and_forward_toggle_shows_and_hides_the_two_buttons(seeded, ui_for):
    ui = ui_for(seeded)
    _open(ui, "Interface")
    pair = ui.ui_ids.expand("settings-interface-{element}", element="backForward")
    ui.absent("back-button")
    ui.click(ui.find(pair, value=0))
    try:
        ui.find("back-button", enabled=False)
        ui.find("forward-button", enabled=False)
    finally:
        ui.click(ui.find(pair, value=1))
    ui.absent("back-button")
    ui.absent("forward-button")


@pytest.mark.covers(
    "ui:settings-notifications",
    "ui:settings-notification-badges",
    "ui:settings-dock-bounce",
    "ui:settings-notification-sound",
    "ui:settings-attention-button",
)
def test_notifications_tab_reads_the_seeded_toggles(seeded, ui_for):
    ui = ui_for(seeded)
    _open(ui, "Notifications")
    ui.find("settings-notifications", role="checkbox", value=0)
    ui.find("settings-notification-badges", role="checkbox", value=1)
    ui.find("settings-attention-button", role="checkbox", value=1)
    _check(ui, {"settings-dock-bounce": "popup", "settings-notification-sound": "popup"})


@pytest.mark.covers(
    "ui:settings-status-{status}",
    "ui:settings-status-shape-{status}",
    "ui:settings-status-blocked-sound",
    "ui:settings-status-clear",
    "ui:settings-attention-includes-active",
    "ui:settings-attention-across-windows",
    "ui:settings-auto-follow",
    "ui:settings-auto-follow-stay-active",
    "ui:settings-status-reset",
)
def test_agent_status_tab(seeded, ui_for):
    ui = ui_for(seeded)
    _open(ui, "Agent Status")
    for status in STATUSES:
        ui.find(ui.ui_ids.expand("settings-status-{status}", status=status))
        ui.find(ui.ui_ids.expand("settings-status-shape-{status}", status=status), role="popup")
    _check(
        ui,
        {
            "settings-status-blocked-sound": "popup",
            "settings-status-clear": "popup",
            "settings-auto-follow": "popup",
            "settings-status-reset": "button",
        },
    )
    # Off unless settings.json turns it on.
    ui.find("settings-attention-includes-active", role="checkbox", value=0)
    ui.find("settings-attention-across-windows", role="checkbox", value=0)
    # Only applies while auto-follow is on, which it is not by default.
    ui.find("settings-auto-follow-stay-active", role="checkbox", enabled=False)


@pytest.mark.covers(
    "ui:settings-terminal-input-source",
    "ui:settings-keymap-directory",
    "ui:settings-keymap-choose",
    "ui:settings-keymap-default",
    "ui:settings-keymap-diagnostics",
    "ui:settings-keymap-reload",
    "ui:settings-hooks-diagnostics",
    "ui:settings-hooks-reload",
)
def test_key_mapping_tab_reports_a_keymap_error_after_reload(seeded, ui_for):
    ui = ui_for(seeded)
    _open(ui, "Key Mapping")
    assert ui.text(ui.find("settings-keymap-directory", role="text")) == str(seeded.instance.state_dir / "config")
    _check(
        ui,
        {
            # Off by default: the keyboard layout lock's picker, listing the layouts the system can select.
            "settings-terminal-input-source": "popup",
            "settings-keymap-choose": "button",
            "settings-keymap-default": "button",
            "settings-hooks-diagnostics": None,
            "settings-hooks-reload": "button",
        },
    )
    ui.find("settings-keymap-diagnostics", value="No issues.")
    keymap = seeded.instance.state_dir / "config" / "keymap.conf"
    keymap.write_text("not a keymap line\n")
    try:
        ui.click(ui.find("settings-keymap-reload", role="button"))
        wait_until(lambda: "line 1" in ui.text("settings-keymap-diagnostics"))
    finally:
        keymap.write_text("")
        assert_ok(seeded.request("keymap.reload"))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ui:settings-input-source-mode")
def test_the_keyboard_layout_mode_persists_once_a_layout_is_chosen(launch, ui_for, adapter):
    """Upstream's testInputSourceModePickerPersistsAndTheKeyMappingTabFits (#1161). The chosen layout is one no system
    has, so the test never switches the layout of its host."""
    mode = "settings-input-source-mode"
    ctl = launch()
    ui = ui_for(ctl)
    _open(ui, "Key Mapping")
    ui.find(mode, role="popup", enabled=False)

    ctl = launch(settings={"terminalInputSource": "conformance.layout.unavailable"})
    ui = ui_for(ctl)
    _open(ui, "Key Mapping")

    # AT-SPI exposes no string value on popup controls; read the state through persistence there.
    def value(text):
        return {"value": text} if adapter.has("ui-string-values") else {}

    ui.find(mode, role="popup", enabled=True, **value("Lock"))
    _choose(ui, "Key Mapping", mode, "Switch on focus")
    wait_until(lambda: _settings(ctl).get("inputSourceMode") == "switchOnFocus")
    ui.find(mode, role="popup", **value("Switch on focus"))
    _choose(ui, "Key Mapping", mode, "Lock")
    wait_until(lambda: "inputSourceMode" not in _settings(ctl))
    assert _settings(ctl)["terminalInputSource"] == "conformance.layout.unavailable"


test_the_keyboard_layout_mode_persists_once_a_layout_is_chosen_below_the_level = ported_ahead(
    test_the_keyboard_layout_mode_persists_once_a_layout_is_chosen
)


@pytest.mark.since("0.47.0")
@pytest.mark.covers(
    "ui:settings-restore-mode",
    "ui:settings-bg-blur",
    "ui:settings-interface-{element}",
    "ui:settings-notification-badges",
    "ui:settings-status-clear",
    "ui:settings-input-source-mode",
)
def test_a_setting_of_each_tab_explains_itself(seeded, ui_for, adapter):
    """The hover help of a label is also the description of its control, for a disabled control too. A build can leave
    it on the label alone (`settings-help-on-label`)."""
    ui = ui_for(seeded)
    toggle = ui.ui_ids.expand("settings-interface-{element}", element="sidebarToggle")
    for tab, setting, words in (
        ("General", "settings-restore-mode", "What each pane comes back with at launch"),
        ("Appearance", "settings-bg-blur", "Needs opacity below 100%"),
        ("Interface", toggle, "shows and hides the sidebar"),
        ("Notifications", "settings-notification-badges", "The unseen-notification count"),
        ("Agent Status", "settings-status-clear", "Which keystroke clears a blocked or completed glyph"),
        ("Key Mapping", "settings-input-source-mode", "Lock undoes a layout switch"),
    ):
        _open(ui, tab)
        control = ui.find(setting)
        explained = control.description or ""
        if words not in explained and adapter.has("settings-help-on-label"):
            explained = ui.tree_dump()
        assert words in explained, (tab, control)


test_a_setting_of_each_tab_explains_itself_below_the_level = ported_ahead(test_a_setting_of_each_tab_explains_itself)


@pytest.mark.since("0.40.0")
@pytest.mark.covers("ui:settings-session-info-display")
def test_session_info_display_picker_persists(seeded, ui_for, adapter):
    ui = ui_for(seeded)
    _open(ui, "Interface")
    for element in ("overlayToggle", "workspaceIcons", "sessionIcons"):
        ui.find(ui.ui_ids.expand("settings-interface-{element}", element=element), role="checkbox")
    # AT-SPI exposes no string value on popup controls; read the state through persistence there.
    def value(text):
        return {"value": text} if adapter.has("ui-string-values") else {}

    assert "sessionInfoDisplay" not in _settings(seeded)
    ui.find("settings-session-info-display", role="popup", **value("Always"))
    _choose(ui, "Interface", "settings-session-info-display", "Flagged")
    try:
        wait_until(lambda: _settings(seeded).get("sessionInfoDisplay") == "flagged")
        ui.find("settings-session-info-display", role="popup", **value("Flagged"))
        _choose(ui, "Interface", "settings-session-info-display", "Off")
        wait_until(lambda: _settings(seeded).get("sessionInfoDisplay") == "off")
        ui.find("settings-session-info-display", role="popup", **value("Off"))
    finally:
        _choose(ui, "Interface", "settings-session-info-display", "Always")
    wait_until(lambda: "sessionInfoDisplay" not in _settings(seeded))


@pytest.mark.since("0.40.0")
@pytest.mark.covers("ui:settings-interface-{element}", "ui:session-icon", "ui:workspace-icon")
def test_row_icons_hide_independently(seeded, ui_for):
    """Each row-icon control hides its own image and leaves the other rows and their names visible."""
    ui = ui_for(seeded)
    _open(ui, "Interface")
    for element, icon, other in (
        ("sessionIcons", "session-icon", "workspace-icon"),
        ("workspaceIcons", "workspace-icon", "session-icon"),
    ):
        toggle = ui.ui_ids.expand("settings-interface-{element}", element=element)
        assert ui.all(icon) and ui.all(other)
        ui.click(ui.find(toggle, role="checkbox", value=1))
        try:
            wait_until(lambda: element in _settings(seeded).get("hiddenInterfaceElements", []))
            ui.absent(icon)
            assert ui.all(other)
            assert ui.all("session-row") and ui.all("workspace-row")
        finally:
            ui.click(ui.find(toggle, role="checkbox", value=0))
        wait_until(lambda: element not in _settings(seeded).get("hiddenInterfaceElements", []))
        ui.find(icon)
        ui.find(other)


@pytest.mark.since("0.41.0")
@pytest.mark.covers("ui:settings-interface-{element}", "ui:workspace-row", "ui:session-row")
def test_hidden_workspace_chevrons_persist(seeded, ui_for):
    """The Workspace chevrons toggle hides the workspace disclosure and persists as `workspaceChevrons` in
    `hiddenInterfaceElements`; the rows stay (#909)."""
    ui = ui_for(seeded)
    _open(ui, "Interface")
    toggle = ui.ui_ids.expand("settings-interface-{element}", element="workspaceChevrons")
    assert "workspaceChevrons" not in _settings(seeded).get("hiddenInterfaceElements", [])
    ui.click(ui.find(toggle, role="checkbox", value=1))
    try:
        wait_until(lambda: "workspaceChevrons" in _settings(seeded).get("hiddenInterfaceElements", []))
        ui.find(toggle, role="checkbox", value=0)
        assert ui.all("workspace-row") and ui.all("session-row")
    finally:
        ui.click(ui.find(toggle, role="checkbox", value=0))
    wait_until(lambda: "workspaceChevrons" not in _settings(seeded).get("hiddenInterfaceElements", []))
    ui.find(toggle, role="checkbox", value=1)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ui:settings-interface-{element}", "ui:session-progress")
def test_a_hidden_progress_bar_leaves_the_report_in_the_tree(seeded, ui_for):
    ui = ui_for(seeded)
    sid = assert_ok(seeded.request("session.new"))["id"]
    seeded.wait_mounted(sid, "left")
    try:
        program = RecordingProgram(seeded, ui)
        assert_ok(seeded.request("session.type", sid, text=program.shell_line))
        program.repeat("\x1b]9;4;3\x07")
        ui.find("session-progress")
        _open(ui, "Interface")
        toggle = ui.ui_ids.expand("settings-interface-{element}", element="sessionProgress")
        ui.click(ui.find(toggle, role="checkbox", value=1))
        try:
            wait_until(lambda: "sessionProgress" in _settings(seeded).get("hiddenInterfaceElements", []))
            ui.absent("session-progress")
            # a report ends 15 s after the last one, and Settings can take longer to open
            program.write("\x1b]9;4;3\x07")
            reported = [{"pane": "left", "state": "indeterminate"}]
            seeded.wait_tree(lambda tree: find_session(tree, sid).get("progress") == reported)
            ui.absent("session-progress")
        finally:
            ui.click(ui.find(toggle, role="checkbox", value=0))
        wait_until(lambda: "sessionProgress" not in _settings(seeded).get("hiddenInterfaceElements", []))
        program.write("\x1b]9;4;3\x07")
        ui.find("session-progress")
    finally:
        assert_ok(seeded.request("session.close", sid))


@pytest.mark.since("0.41.0")
@pytest.mark.covers("ui:settings-sidebar-density")
def test_sidebar_density_picker_persists(seeded, ui_for, adapter):
    def value(text):
        return {"value": text} if adapter.has("ui-string-values") else {}

    ui = ui_for(seeded)
    _open(ui, "Appearance")
    ui.find("settings-sidebar-density", role="popup", **value("Default"))
    _choose(ui, "Appearance", "settings-sidebar-density", "Compact")
    try:
        wait_until(lambda: _settings(seeded).get("sidebarDensity") == "compact")
        ui.find("settings-sidebar-density", role="popup", **value("Compact"))
        assert seeded.tree()["tree"]["sidebarDensity"] == "compact"
    finally:
        _choose(ui, "Appearance", "settings-sidebar-density", "Default")
    # the default density is stored as no key at all
    wait_until(lambda: "sidebarDensity" not in _settings(seeded))


@pytest.mark.since("0.47.1")
@pytest.mark.covers("ui:settings-sidebar-workspace-weight")
def test_workspace_weight_picker_persists(seeded, ui_for, adapter):
    def value(text):
        return {"value": text} if adapter.has("ui-string-values") else {}

    picker = "settings-sidebar-workspace-weight"
    ui = ui_for(seeded)
    _open(ui, "Appearance")
    ui.find(picker, role="popup", **value("Medium (default)"))
    _choose(ui, "Appearance", picker, "Bold")
    try:
        wait_until(lambda: _settings(seeded).get("sidebarWorkspaceWeight") == "bold")
        ui.find(picker, role="popup", **value("Bold"))
        assert seeded.tree()["tree"]["sidebarWorkspaceWeight"] == "bold"
    finally:
        _choose(ui, "Appearance", picker, "Medium (default)")
    # medium is stored as no key at all
    wait_until(lambda: "sidebarWorkspaceWeight" not in _settings(seeded))


test_workspace_weight_picker_persists_below_the_level = ported_ahead(test_workspace_weight_picker_persists)


@pytest.mark.since("0.47.1")
@pytest.mark.covers("ui:settings-sidebar-workspace-weight", "sidebar.workspace-weight")
def test_the_workspace_weight_command_moves_the_open_picker_and_survives_a_restart(launch, ui_for, adapter):
    """The picker of an open Settings tab follows the command, and a restarted app still has the weight. AT-SPI gives
    no value for a popup: there, the picker is as wide as its label, and "Bold" is shorter than "Medium (default)"."""
    picker = "settings-sidebar-workspace-weight"

    def value(text):
        return {"value": text} if adapter.has("ui-string-values") else {}

    def width(ui):
        return ui.frame(ui.find(picker, role="popup"))[2]

    ctl = launch()
    ui = ui_for(ctl)
    _open(ui, "Appearance")
    ui.find(picker, role="popup", **value("Medium (default)"))
    medium = width(ui)
    assert_ok(ctl.request("sidebar.workspace-weight", mode="bold"))
    ui.find(picker, role="popup", **value("Bold"))
    if not adapter.has("ui-string-values"):
        wait_until(lambda: width(ui) < medium)
    bold = width(ui)

    ctl = launch.relaunch(ctl)
    assert ctl.tree()["tree"]["sidebarWorkspaceWeight"] == "bold"
    ui = ui_for(ctl)
    _open(ui, "Appearance")
    ui.find(picker, role="popup", **value("Bold"))
    wait_until(lambda: width(ui) == bold)
    assert_ok(ctl.request("sidebar.workspace-weight", mode="medium"))
    ui.find(picker, role="popup", **value("Medium (default)"))
    wait_until(lambda: width(ui) == medium)
    wait_until(lambda: "sidebarWorkspaceWeight" not in _settings(ctl))


test_the_workspace_weight_command_moves_the_open_picker_and_survives_a_restart_below_the_level = ported_ahead(
    test_the_workspace_weight_command_moves_the_open_picker_and_survives_a_restart
)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("ui:settings-badge-reset")
def test_badge_reset_picker_persists(seeded, ui_for, adapter):
    """Which keystroke clears a session's unseen badge: the first key (the default), Enter, or none."""

    def value(text):
        return {"value": text} if adapter.has("ui-string-values") else {}

    ui = ui_for(seeded)
    _open(ui, "Notifications")
    picker = "settings-badge-reset"
    ui.find(picker, role="popup", **value("On first key"))
    try:
        for item, stored in [("On Enter", "enter"), ("Disabled", "never")]:
            _choose(ui, "Notifications", picker, item)
            wait_until(lambda stored=stored: _settings(seeded).get("badgeReset") == stored)
            ui.find(picker, role="popup", **value(item))
    finally:
        _choose(ui, "Notifications", picker, "On first key")
    # the default is stored as no key at all
    wait_until(lambda: "badgeReset" not in _settings(seeded))


SHAPE_LABELS = ("Circle", "Square", "Triangle", "Down Triangle", "Play", "Diamond", "Capsule", "Seal", "Star", "Bolt",
                "Bell", "Checkmark")  # fmt: skip


@pytest.mark.since("0.42.0")
@pytest.mark.covers("ui:settings-status-shape-{status}")
def test_status_shape_picker_offers_the_checkmark(seeded, ui_for, adapter):
    """A status's shape picker offers every shape, the checkmark too (#947), and a picked checkmark persists."""

    def value(text):
        return {"value": text} if adapter.has("ui-string-values") else {}

    ui = ui_for(seeded)
    _open(ui, "Agent Status")
    picker = "settings-status-shape-completed"
    checkmark = _menu_with(ui, "Agent Status", picker, "Checkmark")
    for label in SHAPE_LABELS:
        ui.menu_item(label, timeout=MENU_SHOWN)
    try:
        ui.choose(checkmark)
        wait_until(lambda: _settings(seeded).get("completedStatusShape") == "checkmark")
        ui.find(picker, role="popup", **value("Checkmark"))
    finally:
        _choose(ui, "Agent Status", picker, "Circle")
    # the default shape is stored as no key at all
    wait_until(lambda: "completedStatusShape" not in _settings(seeded))


LOW_WINDOW = 300


@pytest.mark.covers("ui:settings-status-reset", "ui:settings-status-shape-{status}")
def test_a_press_acts_on_a_button_out_of_view(launch, ui_for, adapter):
    """The accessibility press acts on the button itself, not on what is at its place, and Settings stays open. A tab
    that fits its window (`settings-tabs-fit`) has no button out of view."""
    ctl = launch(settings={"completedStatusShape": "diamond"})
    ui = ui_for(ctl)
    assert_ok(ctl.request("window.resize", width=900, height=LOW_WINDOW))
    _open(ui, "Agent Status")
    reset = "settings-status-reset"
    ui.find(reset, role="button")
    if not adapter.has("settings-tabs-fit"):
        tab = ui.tab("Agent Status")
        wait_until(lambda: ui.frame(reset)[1] > ui.frame(tab)[1] + LOW_WINDOW)
    ui.click(reset)
    wait_until(lambda: "completedStatusShape" not in _settings(ctl))
    ui.find(reset, role="button")


# How long a wheel turn gets to move the tab before it counts as dropped.
WHEEL_MOVES = 1.0
TURNS_THAT_MOVE_NOTHING = 4


def _turn_until(ui, ticks, moved, turns=None):
    """Turn the wheel where the pointer rests until `moved` holds, again after each turn that moved nothing in
    WHEEL_MOVES: an app can drop ticks sent right after a tab switch (seen in reference-macos 48772914879: five ticks
    0.45 s after the Appearance click left the tab still for 10 s). Each turn sent is appended to `turns`."""

    def turned():
        ui.wheel(ticks)
        if turns is not None:
            turns.append(ticks)
        return wait_until(moved, timeout=WHEEL_MOVES)

    turned.__qualname__ = f"{ticks} wheel ticks moving the tab"
    wait_until(turned, timeout=ui.timeout)


@pytest.mark.covers("ui:settings-font-family", "ui:settings-inactive-pane-mute")
def test_the_wheel_scrolls_a_settings_tab(seeded, ui_for, adapter):
    """Wheel ticks over the Appearance tab's rows move them up, and ticks back move them to where they were. A tab that
    fits its window (`settings-tabs-fit`) keeps them in place."""
    ui = ui_for(seeded)
    _open(ui, "Appearance")
    first = ui.find("settings-font-family", role="popup")
    ui.find("settings-inactive-pane-mute", role="slider")
    top = ui.frame(first)[1]
    ui.move(first)
    if adapter.has("settings-tabs-fit"):
        # more than one turn: an app can drop the ticks that come right after the tab switch (`_turn_until`)
        for _ in range(TURNS_THAT_MOVE_NOTHING):
            ui.wheel(5)
            time.sleep(WHEEL_MOVES)
            assert abs(ui.frame("settings-font-family")[1] - top) <= 1
        return
    # The ticks back go where the first ones went: the tab's lower rows can be below the screen.
    down = []
    try:
        _turn_until(ui, 5, lambda: ui.frame("settings-font-family")[1] < top - 1, down)
    finally:
        # 30 back for each turn down, in case the app held the dropped ones: the tab stops at its top.
        ui.wheel(-30 * max(1, len(down)))
    _turn_until(ui, -30, lambda: abs(ui.frame("settings-font-family")[1] - top) <= 1)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("ui:settings-interface-{element}")
def test_the_update_element_toggle_is_on_by_default_and_persists(seeded, ui_for):
    """The title bar's update element (#1029): its toggle in the Title bar grid is on by default, and off lists
    `updates` among the hidden elements."""
    ui = ui_for(seeded)
    _open(ui, "Interface")
    toggle = ui.ui_ids.expand("settings-interface-{element}", element="updates")

    def hidden():
        return "updates" in (_settings(seeded).get("hiddenInterfaceElements") or [])

    ui.click(ui.find(toggle, role="checkbox", value=1))
    try:
        wait_until(hidden)
        ui.find(toggle, role="checkbox", value=0)
    finally:
        # The module's instance outlives a failed attempt: the toggle goes back on whatever was stored.
        ui.click(ui.find(toggle, role="checkbox", value=0))
    wait_until(lambda: not hidden())


@pytest.mark.since("0.43.0")
@pytest.mark.requires(
    "own-updater", reason="upstream has no update-error record: its title bar shows only an available update"
)
@pytest.mark.covers("ui:settings-interface-{element}", "ui:update-status")
def test_the_update_element_off_hides_the_titlebar_update_button_across_a_restart(launch, ui_for):
    """The toggle hides the title bar's update button at once, and the hidden button stays hidden after a restart.
    The suite's build has no update feed, so the button shows the "Update needs attention" state that an earlier
    failed update leaves in the state directory (`update-error`)."""
    ctl = launch()
    failure = ctl.instance.state_dir / "update-error"
    ctl = launch.relaunch(ctl, between=lambda: failure.write_text("could not start the installer", encoding="utf-8"))
    ui = ui_for(ctl)
    ui.find("update-status", role="button")
    _open(ui, "Interface")
    toggle = ui.ui_ids.expand("settings-interface-{element}", element="updates")

    def hidden():
        # A launch with no seeded settings has no settings.json until the first change.
        path = ctl.instance.state_dir / "settings.json"
        return path.exists() and "updates" in (_settings(ctl).get("hiddenInterfaceElements") or [])

    ui.click(ui.find(toggle, role="checkbox", value=1))
    wait_until(hidden)
    ui.absent("update-status")

    ctl = launch.relaunch(ctl)
    ui = ui_for(ctl)
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    _open(ui, "Interface")
    ui.find(toggle, role="checkbox", value=0)
    assert not ui.all("update-status"), ui.tree_dump()
    ui.click(ui.find(toggle, role="checkbox", value=0))
    ui.find("update-status", role="button")
    wait_until(lambda: not hidden())


@pytest.mark.since("0.45.0")
@pytest.mark.covers("ui:settings-confirm-quit")
def test_confirm_quit_toggle_persists(seeded, ui_for):
    """On by default with no key stored; off stores false, as the quit alert's "Don't ask again" does."""
    ui = ui_for(seeded)
    _open(ui, "General")
    toggle = "settings-confirm-quit"
    ui.find(toggle, role="checkbox", value=1, name="Confirm before quitting")
    assert ui.frame(toggle)[1] > ui.frame("settings-confirm-close-session")[1], "it sits under the close confirmation"
    ui.click(ui.find(toggle, role="checkbox", value=1))
    try:
        wait_until(lambda: _settings(seeded).get("confirmQuit") is False)
        ui.find(toggle, role="checkbox", value=0)
    finally:
        # The module's instance outlives a failed attempt: the toggle goes back on whatever was stored.
        ui.click(ui.find(toggle, role="checkbox", value=0))
    wait_until(lambda: "confirmQuit" not in _settings(seeded))


def _tab_to(ui, ui_id, chord="tab"):
    """Press `chord` until `ui_id` has the keyboard."""
    before = wait_until(ui.focused_id)
    for _ in range(60):
        ui.press(chord)
        # a second press goes only after the first one arrived, so none is in flight at the end
        before = wait_until(lambda before=before: (now := ui.focused_id()) != before and now)
        if before == ui_id:
            return
    raise AssertionError(f"{chord} never gives {ui_id} the keyboard")


@pytest.mark.requires(
    "tab-reaches-every-control", reason="macOS lets Tab reach the text fields alone until keyboard navigation is on"
)
@pytest.mark.covers("ui:settings-right-click-paste", "ui:settings-link-open-mode", "ui:settings-follow-appearance")
def test_the_keyboard_alone_changes_settings(launch, ui_for):
    ctl = launch(settings={"theme": "Alabaster"})
    ui = ui_for(ctl)
    # the last use of the pointer
    _open(ui, "General")
    wait_until(lambda: ui.focused_id() == "settings-tab-general")

    _tab_to(ui, "settings-right-click-paste")
    ui.press("space")
    wait_until(lambda: _settings(ctl).get("rightClickPaste") is False)
    ui.find("settings-right-click-paste", role="checkbox", value=0)

    _tab_to(ui, "settings-link-open-mode")
    ui.press("space")
    ui.menu_item("Session overlay")
    ui.press("down", "down", "return")
    wait_until(lambda: _settings(ctl).get("linkOpenMode") == "overlay")
    wait_until(lambda: ui.focused_id() == "settings-link-open-mode")

    # back to the row of tabs, past the first control
    _tab_to(ui, "settings-scroll-speed", "shift+tab")
    _tab_to(ui, "settings-tab-general", "shift+tab")
    ui.press("right")
    ui.find("settings-follow-appearance", role="checkbox", value=0)
    ui.absent("settings-link-open-mode")
    _tab_to(ui, "settings-follow-appearance")
    ui.press("space")
    wait_until(lambda: _settings(ctl).get("followSystemAppearance") is True)

    ui.press("escape")
    ui.absent("settings-follow-appearance")
