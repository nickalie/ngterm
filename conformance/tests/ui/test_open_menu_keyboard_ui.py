"""Who has the keyboard when a menu closes after something changed under it: the sidebar's row menu, its add-session
menu and the app's main menu.

An open menu has the keyboard until it closes. Then the text goes to the pane that the model names, or to the find bar
of a session that came up under the menu. A click that closes the menu wins over the model: what the user clicked gets
the text. A dialog takes the keyboard from the menu and closes it. The panes run `cat`, which echoes what reaches it.
Live panes run a `RecordingProgram`: their login shell can be PowerShell, where `cat` is Get-Content.

An extension of ngterm's own: nobody ran these cases on the reference, so it skips them."""

import contextlib
import re
import uuid

import pytest
from agterm_conformance.command_line import login_shell_print
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import active_session_id, assert_ok, find_session, workspace_ids
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until

# Window points low in each pane of a side-by-side split, clear of every menu.
PANES = {"left": (0.45, 0.8), "right": (0.85, 0.8)}
BESIDE_THE_RIGHT_POINT = (0.84, 0.78)


@pytest.fixture(autouse=True)
def _ngterm_only(adapter):
    if adapter.name != "rust":
        pytest.skip("nobody ran these cases on the reference")


def _word():
    return f"t{uuid.uuid4().hex[:7]}-"


def _text(ctl, sid, pane="left"):
    return assert_ok(ctl.request("session.text", sid, all=True, pane=pane))["text"]


def _cat(ctl, **args):
    sid = assert_ok(ctl.request("session.new", command="cat", **args))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.type", sid, pane="left", text="cat-reads\n"))
        ctl.wait_text(sid, r"cat-reads[\s\S]*cat-reads", all=True, pane="left")
    except BaseException:
        ctl.request("session.close", sid)
        raise
    return sid


@pytest.fixture
def cat(ctl, ui):
    """A session named `menu-row` whose left pane runs `cat`."""
    if ui.name == "atspi":
        # a window manager gives a new window the keyboard, and Xvfb has none
        ui._activate(ui.window())
    sid = _cat(ctl, name="menu-row")
    try:
        yield sid
    finally:
        ctl.request("session.close", sid)


def _focus(ctl, sid, pane):
    assert_ok(ctl.request("session.focus", sid, pane=pane))
    _model_names(ctl, sid, pane)


def _model_names(ctl, sid, pane):
    ctl.wait_tree(lambda tree: (find_session(tree, sid).get("splitFocused") is True) == (pane == "right"))


def _split(ctl, sid):
    """`cat` in both panes of a split, and the left one has the focus."""
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    marker = f"up-{uuid.uuid4().hex[:8]}"
    line = login_shell_print(marker, powershell=False).rstrip("\n") + "; cat\n"
    assert_ok(ctl.request("session.type", sid, pane="right", text=line))
    ctl.wait_text(sid, marker, all=True, pane="right")
    _focus(ctl, sid, "left")


@pytest.fixture
def split_cat(ctl, cat):
    _split(ctl, cat)
    return cat


def _pane_gets_the_text(ctl, ui, sid, pane="left"):
    word = _word()
    ui.type_text(word)
    ctl.wait_text(sid, re.escape(word), all=True, pane=pane)
    return word


def _click_pane(ui, pane):
    ui.mouse_click(ui.window(), offset=PANES[pane])


def _field_gets_the_text(ui, ui_id):
    word = _word()
    ui.type_text(word)
    wait_until(lambda: ui.text(ui.find(ui_id, role="text-field")) == word)
    return word


def _row(ui):
    return wait_until(lambda: next((row for row in ui.all("session-row") if ui.text(row) == "menu-row"), None))


def _row_menu(ui):
    ui.mouse_click(_row(ui), button="right")
    return ui.menu_item("Flag")


def _add_session_menu(ui):
    ui.mouse_click("add-session")
    return ui.menu_item("New Session")


def _main_menu(ui):
    if ui.name == "ax":
        pytest.skip("macOS has its own menu bar")
    ui.mouse_click(
        wait_until(lambda: next((shown for shown in ui._all_elements() if shown.ui_id == "app-menu-button"), None))
    )
    return ui.menu_item("File")


def _menu_gone(ui, item):
    wait_until(lambda: ui._menu_closed(item))


@pytest.mark.parametrize("menu", [_row_menu, _add_session_menu, _main_menu], ids=["row", "add-session", "main"])
@pytest.mark.covers(
    "behavior:pane.typing", "behavior:sidebar.row-context-menu", "ui:add-session", "session.focus",
    "field:tree.session.splitFocused",
)  # fmt: skip
def test_a_click_on_the_pane_that_had_the_keyboard_wins_over_a_focus_change_under_the_menu(ctl, ui, split_cat, menu):
    item = menu(ui)
    _focus(ctl, split_cat, "right")
    _click_pane(ui, "left")
    _menu_gone(ui, item)
    _model_names(ctl, split_cat, "left")
    word = _pane_gets_the_text(ctl, ui, split_cat, "left")
    assert word not in _text(ctl, split_cat, "right")


def _live_split(ctl, ui):
    """A Live session with a program in each pane that reads the keyboard, and the left pane has the focus."""
    left, right = RecordingProgram(ctl, ui), RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new", name="menu-row", command=left.command))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    assert_ok(ctl.request("session.restart", sid, pane="right", command=right.command))
    for pane, program in (("left", left), ("right", right)):
        program.write("program-reads\r\n")
        ctl.wait_text(sid, "program-reads", all=True, pane=pane)
    _focus(ctl, sid, "left")
    return sid, left, right


@contextlib.contextmanager
def _another_client_leads(ctl, sid, pane):
    vocabulary = ctl.vocabulary
    endpoint = assert_ok(ctl.request(vocabulary.command("live.tree")))["remote"]["endpoint"]
    rows = assert_ok(ctl.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
    (daemon,) = [row["daemon"] for row in rows if row.get("sessionID") == sid and row.get("pane") == pane]
    with vocabulary.leading_client(ctl.instance, endpoint, daemon):
        yield


@pytest.mark.requires("live-any-shell", reason="the panes must be Live in any login shell")
@pytest.mark.covers("behavior:pane.typing", "ui:pane-lead-cover-{pane}", "field:tree.session.splitFocused")
def test_a_click_on_the_cover_of_a_led_pane_closes_the_menu_and_gives_that_pane_the_keyboard(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live"})
    ui = ui_for(ctl)
    sid, left, right = _live_split(ctl, ui)
    ctl.wait_own_lead(sid, "right")
    cover = ui.ui_ids.expand("pane-lead-cover-{pane}", pane="right")
    with _another_client_leads(ctl, sid, "right"):
        ui.find(cover)
        item = _main_menu(ui)
        _click_pane(ui, "right")
        _menu_gone(ui, item)
        _model_names(ctl, sid, "right")
        # the click takes the lead too, and the pane takes no text until it has it
        ui.absent(cover)
        ctl.wait_own_lead(sid, "right")
        word = _word()
        ui.type_text(word)
        right.wait_received(re.escape(word.encode()))
        right.write(word)
        ctl.wait_text(sid, re.escape(word), all=True, pane="right")
        assert word.encode() not in left.received()
        assert word not in _text(ctl, sid)


@pytest.mark.covers("behavior:pane.typing", "behavior:sidebar.row-context-menu", "config.reload")
def test_focus_follows_mouse_leaves_the_keyboard_with_an_open_row_menu(ctl, ui, split_cat):
    with configured(ctl, "focus-follows-mouse = true\n"):
        item = _row_menu(ui)
        window = ui.window()
        ui.move(window, offset=PANES["right"])
        ui.move(window, offset=BESIDE_THE_RIGHT_POINT)
        # only the menu closes on Escape: a pane with the keyboard would take the key
        ui.dismiss(item)
        ui.move(window, offset=PANES["right"])
        _model_names(ctl, split_cat, "right")
        _pane_gets_the_text(ctl, ui, split_cat, "right")
        assert "^[" not in _text(ctl, split_cat, "right") + _text(ctl, split_cat, "left")


@pytest.mark.covers("ui:add-session", "ui:search-field", "session.select")
def test_the_find_bar_of_a_session_that_came_up_under_the_menu_gets_the_text(ctl, ui, cat):
    ui.menu("View", "Find…")
    ui.find("search-field", role="text-field")
    other = _cat(ctl)
    try:
        ui.absent("search-field")
        item = _add_session_menu(ui)
        assert_ok(ctl.request("session.select", cat))
        ctl.wait_tree(lambda tree: active_session_id(tree) == cat)
        ui.find("search-field", role="text-field")
        ui.dismiss(item)
        wait_until(lambda: ui.focused_id() == "search-field")
        word = _field_gets_the_text(ui, "search-field")
        assert word not in _text(ctl, cat) + _text(ctl, other)
    finally:
        ctl.request("session.close", other)


@pytest.mark.covers("behavior:pane.typing", "ui:add-session", "ask.open", "ask.result", "ui:ask-input")
def test_a_dialog_closes_an_open_menu_and_its_answer_gives_the_pane_the_keyboard(ctl, ui, cat):
    item = _add_session_menu(ui)
    ask = assert_ok(ctl.request("ask.open", cat, title="Name?", input="line", style="gui"))["id"]
    try:
        ui.find("ask-input")
        _menu_gone(ui, item)
        word = _field_gets_the_text(ui, "ask-input")
        ui.press("return")
        assert wait_until(lambda: assert_ok(ctl.request("ask.result", ask))["ask"].get("text")) == word
        ui.absent("ask-dialog")
        _pane_gets_the_text(ctl, ui, cat)
        assert word not in _text(ctl, cat)
    finally:
        ctl.request("ask.cancel", ask)


@pytest.mark.covers(
    "behavior:pane.typing", "behavior:sidebar.row-context-menu", "ui:session-row", "session.new", "session.flag"
)
def test_a_row_menu_stays_with_its_row_when_a_session_comes_up_above_it(ctl, ui):
    above = workspace_ids(ctl.tree())[0]
    wid = assert_ok(ctl.request("workspace.new", name="menu-ws"))["id"]
    added = None
    try:
        sid = _cat(ctl, name="menu-row", workspace=wid)
        item = _row_menu(ui)
        place = ui.frame(_row(ui))
        added = assert_ok(ctl.request("session.new", workspace=above, noSelect=True))["id"]
        wait_until(lambda: ui.frame(_row(ui)) != place)
        ui.mouse_click(item)
        ctl.wait_tree(lambda tree: find_session(tree, sid).get("flagged") is True)
        _pane_gets_the_text(ctl, ui, sid)
    finally:
        ctl.request("session.flag", mode="clear")
        if added:
            ctl.request("session.close", added)
        ctl.request("workspace.delete", wid)
