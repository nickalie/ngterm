"""The first keys after the keyboard moves to another pane: typed at once, with no pause, all of them reach the pane that
got the keyboard, in order, and none reaches the pane that had it. A new session gets them too, although its program
starts later than the first key comes.

An extension of ngterm's own: nobody ran these cases on the reference, so it skips them."""

import re
import sys
import uuid

import pytest
from agterm_conformance.command_line import login_shell_print
from agterm_conformance.match import active_session_id, assert_ok, find_session, sessions
from agterm_conformance.wait import wait_until
from agterm_conformance.x11_keyboard import chord_click_chord

MACOS = sys.platform == "darwin"
SPLIT, SCRATCH, FIND = ("cmd+d", "cmd+j", "cmd+f") if MACOS else ("ctrl+shift+d", "ctrl+shift+j", "ctrl+shift+f")
FOCUS_LEFT, FOCUS_RIGHT = ("cmd+alt+left", "cmd+alt+right") if MACOS else ("ctrl+shift+left", "ctrl+shift+right")


@pytest.fixture(autouse=True)
def _ngterm_only(adapter):
    if adapter.name != "rust":
        pytest.skip("nobody ran these cases on the reference")


def _word():
    return f"w{uuid.uuid4().hex[:11]}"


def _text(ctl, sid, pane="left"):
    return assert_ok(ctl.request("session.text", sid, all=True, pane=pane))["text"]


@pytest.fixture
def cat(ctl, ui):
    """A session whose left pane runs `cat`, which echoes what reaches it."""
    if ui.name == "atspi":
        # a window manager gives a new window the keyboard, and Xvfb has none
        ui._activate(ui.window())
    sid = assert_ok(ctl.request("session.new", command="cat"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.type", sid, pane="left", text="cat-reads\n"))
        ctl.wait_text(sid, r"cat-reads[\s\S]*cat-reads", all=True, pane="left")
        yield sid
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("behavior:pane.typing", "ui:add-session")
def test_the_first_word_after_new_session_reaches_the_new_session(ctl, ui, cat):
    known = {session["id"] for session in sessions(ctl.tree())}
    word = _word()
    ui.mouse_click("add-session")
    ui.mouse_click(ui.menu_item("New Session"))
    ui.type_text(word)
    new = wait_until(lambda: next((s["id"] for s in sessions(ctl.tree()) if s["id"] not in known), None))
    try:
        ctl.wait_mounted(new, "left")
        ctl.wait_text(new, re.escape(word), all=True, pane="left")
        assert word[0] not in _text(ctl, cat).replace("cat-reads", ""), "the old session got a part of the word"
    finally:
        ctl.request("session.close", new)


@pytest.mark.covers("behavior:pane.typing", "session.focus", "field:tree.session.splitFocused")
def test_the_first_word_after_a_split_focus_key_reaches_the_other_pane(ctl, ui, cat):
    assert_ok(ctl.request("session.split", cat, mode="on"))
    ctl.wait_mounted(cat, "right")
    marker = f"up-{uuid.uuid4().hex[:8]}"
    line = login_shell_print(marker, powershell=False).rstrip("\n") + "; cat\n"
    assert_ok(ctl.request("session.type", cat, pane="right", text=line))
    ctl.wait_text(cat, marker, all=True, pane="right")
    ctl.wait_tree(lambda tree: find_session(tree, cat).get("splitFocused") is True)
    for chord, pane, other in ((FOCUS_LEFT, "left", "right"), (FOCUS_RIGHT, "right", "left")):
        word = _word()
        before = _text(ctl, cat, other)
        ui.press(chord)
        ui.type_text(word)
        ctl.wait_text(cat, re.escape(word), all=True, pane=pane)
        assert _text(ctl, cat, other) == before, f"the {other} pane got a part of the word"


def _second_session(ctl, **more):
    """A session that runs `cat` too, and shows now."""
    sid = assert_ok(ctl.request("session.new", command="cat", **more))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.type", sid, pane="left", text="cat-reads\n"))
    ctl.wait_text(sid, r"cat-reads[\s\S]*cat-reads", all=True, pane="left")
    ctl.wait_tree(lambda tree: active_session_id(tree) == sid)
    return sid


def _click_row_and_type(ui, name, word):
    row = wait_until(lambda: next((row for row in ui.all("session-row") if ui.text(row) == name), None))
    if ui.name == "atspi":
        # `ui.mouse_click` waits after the press, and the first key must not
        x, y, width, height = ui.frame(row)
        chord_click_chord(ui, "x", (x + width / 2, y + height / 2), word[0])
        ui.type_text(word[1:])
    else:
        ui.mouse_click(row)
        ui.type_text(word)


def _wait_moved(ctl, new, old, word):
    """`word` is in the pane `new`, and the pane `old` got no part of it."""
    ctl.wait_text(new[0], re.escape(word), all=True, pane=new[1])
    assert word[0] not in _text(ctl, *old).replace("cat-reads", ""), "the old pane got a part of the word"


@pytest.mark.covers("behavior:pane.typing", "session.split", "session.scratch")
@pytest.mark.parametrize(("chord", "pane"), [(SPLIT, "right"), (SCRATCH, "scratch")], ids=["split", "scratch"])
def test_the_first_word_after_a_key_that_opens_a_pane_reaches_that_pane(ctl, ui, cat, chord, pane):
    word = _word()
    ui.press(chord)
    ui.type_text(word)
    ctl.wait_mounted(cat, pane)
    _wait_moved(ctl, (cat, pane), (cat, "left"), word)


@pytest.mark.covers("behavior:pane.typing", "session.scratch")
def test_the_first_word_after_the_scratch_closes_reaches_the_pane_below(ctl, ui, cat):
    assert_ok(ctl.request("session.scratch", cat, mode="on"))
    ctl.wait_mounted(cat, "scratch")
    wait_until(lambda: _text(ctl, cat, "scratch").strip())
    word = _word()
    ui.press(SCRATCH)
    ui.type_text(word)
    ctl.wait_text(cat, re.escape(word), all=True, pane="left")


@pytest.mark.covers("behavior:pane.typing", "session.select", "ui:session-row")
@pytest.mark.parametrize("way", ["row", "switcher"])
def test_the_first_word_after_another_session_shows_reaches_that_session(ctl, ui, cat, way):
    name = f"to-{uuid.uuid4().hex[:8]}"
    new = _second_session(ctl, name=name)
    try:
        assert_ok(ctl.request("session.select", cat))
        ctl.wait_tree(lambda tree: active_session_id(tree) == cat)
        word = _word()
        if way == "row":
            _click_row_and_type(ui, name, word)
        else:
            ui.press("ctrl+tab")
            ui.type_text(word)
        _wait_moved(ctl, (new, "left"), (cat, "left"), word)
    finally:
        ctl.request("session.close", new)


@pytest.mark.covers("behavior:pane.typing", "ui:search-field")
def test_the_first_word_after_the_search_ends_reaches_the_pane(ctl, ui, cat):
    ui.press(FIND)
    ui.find("search-field", role="text-field")
    wait_until(lambda: ui.focused_id() == "search-field")
    word = _word()
    ui.press("escape")
    ui.type_text(word)
    ctl.wait_text(cat, re.escape(word), all=True, pane="left")


@pytest.mark.covers("behavior:pane.typing", "ui:session-row")
def test_the_first_word_after_a_click_on_a_restored_session_reaches_its_new_program(launch, ui_for):
    ctl = launch()
    shown = active_session_id(ctl.tree())
    sid = assert_ok(ctl.request("session.new", name="restored"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.select", shown))
    ctl.wait_tree(lambda tree: active_session_id(tree) == shown)
    ctl = launch.relaunch(ctl, user_quit=True)
    ui = ui_for(ctl)
    if ui.name == "atspi":
        ui._activate(ui.window())
    ctl.wait_mounted(shown, "left")
    assert find_session(ctl.tree(), sid).get("realized") is False, "the program of the session already runs"
    word = _word()
    _click_row_and_type(ui, "restored", word)
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, re.escape(word), all=True, pane="left")
    assert word[0] not in _text(ctl, shown), "the old session got a part of the word"
