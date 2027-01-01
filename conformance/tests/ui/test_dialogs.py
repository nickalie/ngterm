"""The answers no protocol command gives: an ask's button, a picked row, and the palettes and switcher a person opens.
Each test closes what it opened, since a pending ask or pick holds its window's modal slot."""

import contextlib
import sys
import time

import pytest
from agterm_conformance.match import active_session_id, assert_ok, session_ids
from agterm_conformance.other_app import OtherApp
from agterm_conformance.wait import wait_until
from agterm_conformance.x11_keyboard import held_down

YES_NO = [{"id": "yes", "label": "Yes"}, {"id": "no", "label": "No"}]
ITEMS = [{"id": "alpha", "label": "Alpha", "subtitle": "first"}, {"id": "beta", "label": "Beta"}]


def _new(ctl, **args):
    sid = assert_ok(ctl.request("session.new", **args))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


@pytest.mark.covers("ui:ask-dialog", "ui:ask-title", "ui:ask-message", "ui:ask-button-{choice}")
def test_ask_button_answers_the_ask(ctl, ui):
    sid = _new(ctl)
    ask = assert_ok(
        ctl.request("ask.open", sid, title="Ship it?", message="all checks passed", buttons=YES_NO, style="gui")
    )["id"]
    try:
        ui.find("ask-dialog")
        assert ui.text("ask-title") == "Ship it?"
        assert ui.text("ask-message") == "all checks passed"
        ui.find(ui.ui_ids.expand("ask-button-{choice}", choice="no"), name="No")
        ui.click(ui.find(ui.ui_ids.expand("ask-button-{choice}", choice="yes"), name="Yes"))
        answer = wait_until(lambda: assert_ok(ctl.request("ask.result", ask))["ask"].get("id"))
        assert answer == "yes"
        ui.absent("ask-dialog")
    finally:
        ctl.request("ask.cancel", ask)
        ctl.request("session.close", sid)


def _message_height(ctl, ui, sid, message):
    ask = assert_ok(ctl.request("ask.open", sid, title="Lines", message=message, buttons=YES_NO, style="gui"))["id"]
    try:
        assert ui.text("ask-message") == message
        return ui.frame("ask-message")[3]
    finally:
        ctl.request("ask.cancel", ask)
        ui.absent("ask-dialog")


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ui:ask-dialog", "ui:ask-message")
def test_an_ask_message_shows_each_of_its_eight_lines(ctl, ui):
    sid = _new(ctl)
    try:
        one_line = _message_height(ctl, ui, sid, "first line")
        eight_lines = _message_height(ctl, ui, sid, "\n".join(f"line {n}" for n in range(1, 9)))
        assert eight_lines > 7.5 * one_line
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("ui:ask-input", "ui:ask-choice-{id}", "ui:ask-other")
def test_ask_form_fields_answer_with_their_input(ctl, ui):
    sid = _new(ctl)
    ask = assert_ok(ctl.request("ask.open", sid, title="Name?", input="line", style="gui"))["id"]
    try:
        # the field takes the keyboard at open, and Return answers with what was typed
        ui.find("ask-input")
        ui.press("h", "i", "return")
        text = wait_until(lambda: assert_ok(ctl.request("ask.result", ask))["ask"].get("text"))
        assert text == "hi"
        ui.absent("ask-dialog")
    finally:
        ctl.request("ask.cancel", ask)
    choices = [{"id": "a", "label": "Alpha"}, {"id": "b", "label": "Beta"}]
    ask = assert_ok(
        ctl.request("ask.open", sid, title="Pick", choices=choices, multiple=True, other="Something else", style="gui")
    )["id"]
    try:
        ui.find(ui.ui_ids.expand("ask-choice-{id}", id="a"))
        ui.find(ui.ui_ids.expand("ask-choice-{id}", id="b"))
        ui.find("ask-other")
        # upstream's ControlAskUITests: Down and Space check the second row, Return answers with it
        ui.press("down", "space", "return")
        selected = wait_until(lambda: assert_ok(ctl.request("ask.result", ask))["ask"].get("selected"))
        assert selected == ["b"]
        ui.absent("ask-dialog")
    finally:
        ctl.request("ask.cancel", ask)
        ctl.request("session.close", sid)


def _texts(ui, ui_id):
    return [ui.text(element) for element in ui.all(ui_id)]


def _row_texts(ui, item):
    return _texts(ui, ui.ui_ids.expand("palette-item-{item}", item=item))


def _rows_shown(ui):
    alpha = _row_texts(ui, "alpha")
    # The reference's row id overrides its texts' ids; an app may expose the subtitle as `palette-subtitle` instead.
    subtitled = "first" in alpha or "first" in _texts(ui, "palette-subtitle")
    return "Alpha" in alpha and subtitled and "Beta" in _row_texts(ui, "beta")


@pytest.mark.covers("ui:pick-palette", "ui:pick-scrim", "ui:palette-item-{item}")
def test_pick_palette_returns_the_chosen_row(ctl, ui):
    pick = assert_ok(ctl.request("pick.open", items=ITEMS))["id"]
    try:
        ui.find("pick-palette")
        ui.find("pick-scrim")
        wait_until(lambda: _rows_shown(ui))
        ui.press("down", "return")
        picked = wait_until(lambda: assert_ok(ctl.request("pick.result", pick))["pick"].get("id"))
        assert picked == "beta"
        ui.absent("pick-palette")
    finally:
        ctl.request("pick.cancel", pick)


@pytest.mark.covers("ui:command-palette", "ui:palette-scrim")
def test_command_palette_opens_from_the_menu_and_escape_closes_it(launch, ui_for):
    ctl = launch()
    ui = ui_for(ctl)
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    ui.menu("Navigate", "Command Palette")
    ui.find("command-palette", role="text-field")
    ui.find("palette-scrim")
    ui.press("escape")
    ui.absent("command-palette")


@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="the keys of the instance's own X display")
@pytest.mark.covers("ui:command-palette")
def test_a_held_palette_chord_opens_the_palette_and_leaves_it_open(launch, ui_for):
    ctl = launch()
    ui = ui_for(ctl)
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    with ui.holding("ctrl"), ui.holding("shift"), held_down(ui, "p"):
        ui.find("command-palette", role="text-field")
        # the keyboard repeats after 660 ms, each 40 ms
        time.sleep(1.5)
        ui.find("command-palette", role="text-field")
    ui.press("ctrl+shift+p")
    ui.absent("command-palette")


@pytest.mark.covers("ui:pick-palette", "ui:pick-scrim", "ui:command-palette", "ui:palette-scrim")
def test_a_press_on_dismiss_closes_the_picker_and_the_palette(ctl, ui):
    """The accessibility press, whose element has its center under the panel."""
    (sid, *_) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    pick = assert_ok(ctl.request("pick.open", items=ITEMS))["id"]
    try:
        ui.find("pick-palette")
        ui.click("pick-scrim")
        wait_until(lambda: assert_ok(ctl.request("pick.result", pick))["pick"]["result"] == "cancelled")
        ui.absent("pick-palette")
    finally:
        ctl.request("pick.cancel", pick)
    ui.menu("Navigate", "Command Palette")
    ui.find("command-palette", role="text-field")
    ui.click("palette-scrim")
    ui.absent("command-palette")


@pytest.mark.since("0.39.1")
@pytest.mark.covers("ui:palette-editor-hint", "ui:command-palette")
def test_the_view_menu_opens_each_membership_editor_with_its_hint(ctl, ui, palette_hint):
    """Only the focus editor's hint states the focus filter, which marking never turns on."""
    (sid, *_) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    ui.menu("View", "Edit Flagged Sessions…")
    ui.find("command-palette", role="text-field")
    hint = palette_hint()
    assert hint.startswith("Return toggles · Esc closes · Changes apply immediately"), hint
    assert "Filter" not in hint, hint
    ui.press("escape")
    ui.absent("command-palette")
    ui.menu("View", "Edit Focused Workspaces…")
    hint = palette_hint()
    assert hint.startswith("Return toggles"), hint
    assert ("Filter on" if ctl.tree()["tree"]["workspaceFilter"] else "Filter off") in hint, hint
    ui.press("escape")
    ui.absent("command-palette")


@contextlib.contextmanager
def _control_held(ui):
    """Control stays down for the block. The macOS driver posts the flags of a chord with no key of their own, so there
    no release ends the walk: yields the chord that walks."""
    if ui.name == "ax":
        yield "ctrl+tab"
        return
    with ui.holding("ctrl"):
        yield "tab"


@pytest.mark.covers("ui:session-switcher")
def test_ctrl_tab_opens_the_session_switcher_and_escape_keeps_the_session(app, ctl, ui):
    if ui.name == "uia":
        pytest.skip("uia: Windows opens the Start menu for Ctrl+Esc")
    (first,) = session_ids(ctl.tree())
    ctl.wait_mounted(first, "left")
    second = _new(ctl)
    with _control_held(ui) as walk:
        ui.press(walk)
        ui.find("session-switcher")
        ui.press("escape")
        ui.absent("session-switcher")
    assert active_session_id(ctl.tree()) == second


@pytest.mark.covers("ui:session-switcher")
def test_a_walk_ends_with_no_choice_when_another_program_takes_the_keyboard(app, ctl, ui):
    if ui.name == "ax":
        pytest.skip("ax: no window of another program")
    (first,) = session_ids(ctl.tree())
    ctl.wait_mounted(first, "left")
    second = _new(ctl)
    with OtherApp(ui) as other, ui.holding("ctrl"):
        ui.press("tab")
        ui.find("session-switcher")
        other.take_keyboard()
        ui.absent("session-switcher")
    assert active_session_id(ctl.tree()) == second


@pytest.mark.covers("ui:session-switcher", "behavior:pane.typing")
def test_ctrl_tab_walks_the_recent_sessions_until_control_goes_up(app, ctl, ui):
    """Each Tab moves one session back in the order of the last visits, and Shift+Tab moves forward. The release of
    Control selects the session, and the keys go to it."""
    if ui.name == "ax":
        pytest.skip("ax: a posted chord has no Control key that can go up")
    (first,) = session_ids(ctl.tree())
    ctl.wait_mounted(first, "left")
    second, third = _new(ctl), _new(ctl)

    def walked(*presses, to):
        before = active_session_id(ctl.tree())
        with ui.holding("ctrl"):
            for press in presses:
                ui.press(press)
                ui.find("session-switcher")
            assert active_session_id(ctl.tree()) == before
        ctl.wait_tree(lambda tree: active_session_id(tree) == to)
        ui.absent("session-switcher")

    walked("tab", "tab", to=first)
    # the order is now first, third, second
    walked("tab", to=third)
    # third, first, second
    walked("tab", "tab", "tab", "shift+tab", to=second)
    # second, third, first
    walked("tab", "tab", "shift+tab", to=third)
    ui.press("e", "c", "h", "o", "space", "w", "a", "l", "k", "e", "d", "return")
    ctl.wait_text(third, r"(?m)^walked\s*$")
