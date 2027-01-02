"""The first keys after the keyboard moves to another pane: typed at once, with no pause, all of them reach the pane that
got the keyboard, in order, and none reaches the pane that had it. A new session gets them too, although its program
starts later than the first key comes.

An extension of ngterm's own: nobody ran these cases on the reference, so it skips them."""

import re
import sys
import uuid

import pytest
from agterm_conformance.command_line import login_shell_print
from agterm_conformance.match import assert_ok, find_session, sessions
from agterm_conformance.wait import wait_until

MACOS = sys.platform == "darwin"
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
