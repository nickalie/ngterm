"""After a main-menu item that moves no focus, the keys go to the focused pane again (upstream's menu bar never takes
the window's keyboard).

File ▸ Reload Keymap re-reads the keymap and opens nothing. The pane runs `cat`, so the typed text comes back as its
echo with no prompt before it (test_pane_input.py). Each round picks the item, then types a word of its own. A split
pane's shell echoes a typed word on its command line; the other pane must not get it. An item that opens a popup
keeps the keyboard in that popup until it closes."""

import re

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.wait import wait_until

ROUNDS = 5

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
