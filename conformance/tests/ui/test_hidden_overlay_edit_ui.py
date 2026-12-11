"""File ▸ Edit Keymap…, Edit Hooks… and Edit ghostty.conf… over a session whose overlay the user hid: the edit is
refused, the hidden session overlay comes back and takes the keys, and no editor opens (upstream's
`answerHiddenOverlayRefusal`). Hidden pane overlays stay hidden, and a shown pane overlay opened over the hidden one
keeps it hidden. The alert sound itself has no trace a test can read on every platform."""

import uuid

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.wait import DEFAULT_TIMEOUT, wait_until

pytestmark = pytest.mark.since("0.45.0")

# How long one typed line waits for the overlay's `cat` before the line is typed again.
KEYS_ATTEMPT = 1.0

def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _hidden(ctl, sid):
    return find_session(ctl.tree(), sid).get("hiddenOverlays", [])


def _overlay_text(ctl, sid, marker, timeout=DEFAULT_TIMEOUT, **args):
    def shown():
        text = assert_ok(ctl.request("session.overlay.text", sid, **args))["text"]
        return marker in text and text

    return wait_until(shown, timeout)


def _typed_line_reaches_the_overlay(ctl, ui, sid):
    """Types a line until the session overlay's `cat` reads it back, and returns the overlay's text.

    The store shows the overlay again before its terminal takes the keyboard (upstream retries `makeFirstResponder`
    on the run loop), so keys typed at once can go to the responder that had the keyboard."""

    def read_back():
        typed = f"TYPED-{uuid.uuid4().hex[:8].upper()}"
        ui.press("ctrl+u")
        ui.type_text(typed)
        ui.press("return")
        return _overlay_text(ctl, sid, f"{typed}\n{typed}", timeout=KEYS_ATTEMPT)

    return wait_until(read_back)


def _cat_overlay(ctl, sid, **args):
    """A session-wide (or `pane=`) overlay that prints a marker, then echoes what it reads with `cat`."""
    marker = f"OVL-{uuid.uuid4().hex[:8].upper()}"
    assert_ok(ctl.request("session.overlay.open", sid, command=f"echo {marker}; exec cat", **args))
    _overlay_text(ctl, sid, marker, **args)
    return marker


def _toggle_overlay_chord(ctl):
    listing = assert_ok(ctl.request("keymap.list"))["keymap"]
    (chord,) = [action["chord"] for action in listing["actions"] if action["action"] == "toggle_overlay"]
    return chord


def _close_all(ctl, sid):
    ctl.request("session.overlay.close", sid, pane="left")
    ctl.request("session.overlay.close", sid)
    ctl.request("session.close", sid)


@pytest.mark.parametrize(
    ("item", "hide"),
    [("Edit Keymap…", "chord"), ("Edit Keymap…", "menu"), ("Edit Hooks…", "menu"), ("Edit ghostty.conf…", "chord")],
)
@pytest.mark.covers("session.overlay.text", "field:tree.session.hiddenOverlays", "field:tree.session.overlay")
def test_an_edit_item_shows_the_hidden_session_overlay_and_gives_it_the_keys(ctl, ui, item, hide):
    sid = _new(ctl)
    try:
        marker = _cat_overlay(ctl, sid)
        if hide == "chord":
            ui.press(_toggle_overlay_chord(ctl))
        else:
            ui.menu("View", "Hide Overlays")
        wait_until(lambda: _hidden(ctl, sid) == ["session"])
        ui.menu("File", item)
        wait_until(lambda: _hidden(ctl, sid) == [])
        # the same `cat` reads the keys: no editor took the slot
        assert marker in _typed_line_reaches_the_overlay(ctl, ui, sid)
        assert find_session(ctl.tree(), sid)["overlay"] is True
    finally:
        _close_all(ctl, sid)


@pytest.mark.covers("session.overlay.hide", "field:tree.session.hiddenOverlays", "field:tree.session.paneOverlays")
def test_an_edit_item_leaves_hidden_pane_overlays_hidden(ctl, ui):
    sid = _new(ctl)
    try:
        # the pane overlay first: one opened over the session's program would draw above it
        _cat_overlay(ctl, sid, pane="left")
        marker = _cat_overlay(ctl, sid)
        assert assert_ok(ctl.request("session.overlay.hide", sid))["text"] == "hidden"
        wait_until(lambda: _hidden(ctl, sid) == ["session", "left"])
        ui.menu("File", "Edit Keymap…")
        wait_until(lambda: _hidden(ctl, sid) == ["left"])
        assert marker in _typed_line_reaches_the_overlay(ctl, ui, sid)
        assert _hidden(ctl, sid) == ["left"]
    finally:
        _close_all(ctl, sid)


# Only Edit Hooks… writes its starter on each run in both builds, so only it gives a sign that it ran; the reveal
# test above covers Edit Keymap… and Edit ghostty.conf….
@pytest.mark.covers("session.overlay.open", "field:tree.session.hiddenOverlays", "field:tree.session.paneOverlays")
def test_a_shown_pane_overlay_over_the_hidden_one_keeps_it_hidden(ctl, ui):
    sid = _new(ctl)
    starter = ctl.instance.state_dir / "config" / "hooks.conf"
    starter.unlink(missing_ok=True)
    try:
        marker = _cat_overlay(ctl, sid)
        assert assert_ok(ctl.request("session.overlay.hide", sid))["text"] == "hidden"
        pane_marker = _cat_overlay(ctl, sid, pane="left")
        wait_until(lambda: _hidden(ctl, sid) == ["session"])
        ui.menu("File", "Edit Hooks…")
        # the item ran: it writes its starter file before it tries the slot
        wait_until(starter.exists)
        # nothing changes: the session overlay stays out of sight and both programs are the ones the test opened
        node = find_session(ctl.tree(), sid)
        assert node.get("hiddenOverlays") == ["session"]
        assert node["overlay"] is True and node["paneOverlays"] == ["left"]
        assert marker in assert_ok(ctl.request("session.overlay.text", sid))["text"]
        assert pane_marker in assert_ok(ctl.request("session.overlay.text", sid, pane="left"))["text"]
    finally:
        _close_all(ctl, sid)
