"""After a main-menu item that moves no focus, the keys go to the focused pane again (upstream's menu bar never takes
the window's keyboard).

File ▸ Reload Keymap re-reads the keymap and opens nothing. The pane runs `cat`, so the typed text comes back as its
echo with no prompt before it (test_pane_input.py). Each round picks the item, then types a word of its own."""

import re

import pytest
from agterm_conformance.match import assert_ok

ROUNDS = 5


@pytest.mark.covers("behavior:pane.typing")
def test_keys_reach_the_pane_after_a_menu_item_that_moves_no_focus(ctl, ui):
    sid = assert_ok(ctl.request("session.new", command="cat"))["id"]
    ctl.wait_mounted(sid, "left")
    try:
        assert_ok(ctl.request("session.type", sid, text="cat-reads\n"))
        ctl.wait_text(sid, r"cat-reads[\s\S]*cat-reads", all=True)
        typed = ""
        for round_ in range(ROUNDS):
            ui.menu("File", "Reload Keymap")
            word = f"r{round_}-"
            ui.type_text(word)
            typed += word
            ctl.wait_text(sid, re.escape(typed))
    finally:
        ctl.request("session.close", sid)
