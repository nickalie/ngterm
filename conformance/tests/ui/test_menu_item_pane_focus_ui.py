"""After a main-menu item that moves no focus, the keys go to the focused pane again (upstream's menu bar never takes
the window's keyboard).

File ▸ Reload Keymap re-reads the keymap and opens nothing. The pane runs `cat`, so the typed text comes back as its
echo with no prompt before it (test_pane_input.py). Each round picks the item, then types a word of its own. A split
pane's shell echoes a typed word on its command line; the other pane must not get it. An item that opens a popup
keeps the keyboard in that popup until it closes. A menu closed with no pick (Escape, a click outside, a menu or a
context menu that replaces it) gives the keys back to the pane that had them."""

import re

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.wait import wait_until

ROUNDS = 5

# Inside the titlebar strip, and below the sizing border on its top edge: Windows keeps a press there to itself.
TITLEBAR_HEIGHT_SHARE = 0.025

# Items that re-read a file or change the font size, and open nothing.
ITEMS_THAT_OPEN_NOTHING = [
    ("File", "Reload Hooks"),
    ("File", "Reload Config"),
    ("View", "Increase Font Size"),
    ("View", "Actual Size"),
]


def _cat(ctl):
    sid = assert_ok(ctl.request("session.new", command="cat"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.type", sid, text="cat-reads\n"))
    ctl.wait_text(sid, r"cat-reads[\s\S]*cat-reads", all=True)
    return sid


def _pane_text(ctl, sid, pane):
    return assert_ok(ctl.request("session.text", sid, all=True, pane=pane))["text"]


@pytest.mark.covers("behavior:pane.typing")
def test_keys_reach_the_pane_after_a_menu_item_that_moves_no_focus(ctl, ui):
    sid = _cat(ctl)
    try:
        typed = ""
        for round_ in range(ROUNDS):
            ui.menu("File", "Reload Keymap")
            word = f"r{round_}-"
            ui.type_text(word)
            typed += word
            ctl.wait_text(sid, re.escape(typed))
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("behavior:pane.typing")
def test_keys_reach_the_pane_after_each_other_item_that_opens_nothing(ctl, ui):
    sid = _cat(ctl)
    try:
        typed = ""
        for index, path in enumerate(ITEMS_THAT_OPEN_NOTHING):
            ui.menu(*path)
            word = f"i{index}-"
            ui.type_text(word)
            typed += word
            ctl.wait_text(sid, re.escape(typed))
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("behavior:pane.typing", "session.split", "session.focus")
def test_keys_reach_the_split_pane_that_had_the_focus(ctl, ui):
    sid = _cat(ctl)
    try:
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        for pane, other, word in (("right", "left", "to-right-"), ("left", "right", "to-left-")):
            assert_ok(ctl.request("session.focus", sid, pane=pane))
            ui.menu("File", "Reload Keymap")
            ui.type_text(word)
            ctl.wait_text(sid, re.escape(word), pane=pane)
            assert word not in _pane_text(ctl, sid, other)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("behavior:pane.typing", "ui:command-palette")
def test_a_palette_from_the_menu_keeps_the_keys_until_it_closes(ctl, ui):
    sid = _cat(ctl)
    try:
        ui.menu("Navigate", "Command Palette")
        ui.find("command-palette", role="text-field")
        ui.type_text("zq")
        wait_until(lambda: ui.text(ui.find("command-palette", role="text-field")) == "zq")
        assert "zq" not in _pane_text(ctl, sid, "left")
        ui.press("escape")
        ui.absent("command-palette")
        ui.type_text("after-palette-")
        ctl.wait_text(sid, re.escape("after-palette-"))
        assert "zq" not in _pane_text(ctl, sid, "left")
    finally:
        ctl.request("session.close", sid)


def _named_cat(ctl, ui, name):
    sid = _cat(ctl)
    assert_ok(ctl.request("session.rename", sid, name=name))
    return sid, wait_until(lambda: next((row for row in ui.all("session-row") if ui.text(row) == name), None))



@pytest.mark.covers("behavior:pane.typing", "ui:add-session")
def test_escape_closes_a_menu_and_the_pane_gets_the_keys(ctl, ui):
    """The sidebar's add-session menu, opened by a pointer press and by assistive technology's press, then closed by
    Escape with no pick: the next keys go to the pane."""
    sid = _cat(ctl)
    try:
        typed = ""
        for round_, open_menu in enumerate((ui.mouse_click, ui.click) * 2):
            open_menu(ui.find("add-session"))
            ui.dismiss("New Session")
            word = f"e{round_}-"
            ui.type_text(word)
            typed += word
            ctl.wait_text(sid, re.escape(typed))
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("behavior:pane.typing", "ui:add-session", "session.split", "session.focus")
def test_a_click_outside_closes_a_menu_and_the_focused_pane_gets_the_keys(ctl, ui):
    """A click on the titlebar strip, above both panes, closes the open menu: the keys go to the pane that had the
    focus, not the other one."""
    sid = _cat(ctl)
    try:
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        for pane, other, word in (("left", "right", "out-left-"), ("right", "left", "out-right-")):
            assert_ok(ctl.request("session.focus", sid, pane=pane))
            ui.mouse_click(ui.find("add-session"))
            ui.menu_item("New Session")
            ui.mouse_click(ui.window(), offset=(0.6, TITLEBAR_HEIGHT_SHARE))
            ui.type_text(word)
            ctl.wait_text(sid, re.escape(word), pane=pane)
            assert word not in _pane_text(ctl, sid, other)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("behavior:pane.typing", "ui:add-session")
def test_a_right_press_on_a_menu_button_leaves_the_keys_with_the_pane(ctl, ui):
    """A secondary press on a menu button opens nothing and does not take the keyboard."""
    sid = _cat(ctl)
    try:
        typed = ""
        for round_ in range(3):
            ui.mouse_click(ui.find("add-session"), button="right")
            word = f"rp{round_}-"
            ui.type_text(word)
            typed += word
            ctl.wait_text(sid, re.escape(typed))
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("behavior:pane.typing", "ui:add-session", "ui:session-row", "behavior:sidebar.row-context-menu")
def test_menus_over_a_context_menu_give_the_keys_back_to_the_pane(ctl, ui, adapter):
    """A row's context menu and a menu button's menu replace each other in turn; once the last one closes, with no pick
    or with an item that opens nothing, the keys go to the pane that had them before the first. Where an open menu takes
    the click beside it (`open-menu-takes-the-click`), each closes before the next opens."""
    sid, row = _named_cat(ctl, ui, "qa-menu-row")
    try:
        typed = ""
        sequences = (
            ("row", "add"),
            ("add", "row"),
            ("add", "row", "add"),
            ("row", "app"),
        )
        for round_, sequence in enumerate(sequences):
            last = None
            for menu in sequence:
                if last is not None and adapter.has("open-menu-takes-the-click"):
                    ui.dismiss(last)
                if menu == "row":
                    ui.mouse_click(row, button="right")
                    last = ui.menu_item("Flag")
                elif menu == "add":
                    ui.mouse_click(ui.find("add-session"))
                    last = ui.menu_item("New Session")
                else:
                    ui.menu("File", "Reload Keymap")
                    last = None
            if last is not None:
                ui.dismiss(last)
            word = f"cm{round_}-"
            ui.type_text(word)
            typed += word
            ctl.wait_text(sid, re.escape(typed))
    finally:
        ctl.request("session.close", sid)


@pytest.mark.parametrize("opens", ["press", "pointer"])
@pytest.mark.covers("behavior:pane.typing", "ui:add-session")
def test_a_menu_button_that_assistive_technology_only_focused_gets_no_keys(ctl, ui, adapter, opens):
    """Assistive technology focuses one menu button, then opens the menu of another one. Escape closes that menu, and
    the next keys go to the pane, not to a button."""
    if adapter.name != "rust" or ui.name == "ax":
        pytest.skip("the window of the app has one menu button")

    def button(name):
        return wait_until(lambda: next((shown for shown in ui._all_elements() if shown.ui_id == name), None))

    # an item of each menu, which shows that it is open
    items = {"add-session": "New Session", "app-menu-button": "File"}
    sid = _cat(ctl)
    try:
        for focused, pressed in (tuple(items), tuple(reversed(items))):
            ui.focus(button(focused))
            wait_until(lambda focused=focused: ui.focused_id() == focused)
            (ui.click if opens == "press" else ui.mouse_click)(button(pressed))
            ui.dismiss(items[pressed])
            word = f"mb{len(focused)}-"
            ui.type_text(word)
            ui.press("k", "j")
            ctl.wait_text(sid, re.escape(f"{word}kj"))
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("behavior:pane.typing", "ui:edit-field")
def test_a_rename_field_from_the_menu_keeps_the_keys_until_it_closes(ctl, ui):
    """File ▸ Rename Session moves the keyboard into the row's field: the keys go there, not to the pane, until
    Escape closes it."""
    sid = _cat(ctl)
    try:
        ui.menu("File", "Rename Session")
        ui.find("edit-field", role="text-field")
        ui.type_text("zr")
        wait_until(lambda: ui.text(ui.find("edit-field", role="text-field")).endswith("zr"))
        assert "zr" not in _pane_text(ctl, sid, "left")
        ui.press("escape")
        ui.absent("edit-field")
        ui.type_text("after-rename-")
        ctl.wait_text(sid, re.escape("after-rename-"))
        assert "zr" not in _pane_text(ctl, sid, "left")
    finally:
        ctl.request("session.close", sid)
