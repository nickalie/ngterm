"""Two agents in one split session, as the user stops them (upstream #1016): an Esc or a Ctrl-C in the pane the row
does not show ends that pane's work, so it does not come back when the shown pane finishes; Clear Status ends the work
of every pane."""

import pytest
from agterm_conformance.match import assert_ok, assert_subset, find_session
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import wait_until


def _split(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    return sid


def _row(ctl, sid):
    return find_session(ctl.tree(), sid)


def _focus(ctl, ui, sid, pane):
    assert_ok(ctl.request("session.focus", sid, pane=pane))
    wait_until(lambda: bool(_row(ctl, sid).get("splitFocused")) == (pane == "right"))
    ui.type_text(f"true # {pane}-ready")
    ctl.wait_text(sid, f"{pane}-ready", pane=pane)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.status", "session.split", "session.focus", "field:tree.session.activePanes")
@pytest.mark.parametrize("key", ["escape", "ctrl+c"])
def test_an_interrupt_in_the_pane_the_row_does_not_show_ends_its_work(ctl, ui, key):
    sid = _split(ctl)
    try:
        _focus(ctl, ui, sid, "left")
        assert_ok(ctl.request("session.status", sid, status="active", pane="left"))
        assert_ok(ctl.request("session.status", sid, status="active", pane="right"))
        assert_subset(_row(ctl, sid), {"status": "active", "statusPane": "right", "activePanes": ["left", "right"]})
        ui.press(key)
        wait_until(lambda: _row(ctl, sid)["activePanes"] == ["right"])
        assert_subset(_row(ctl, sid), {"status": "active", "statusPane": "right"})
        assert_ok(ctl.request("session.status", sid, status="completed", pane="right"))
        assert_subset(_row(ctl, sid), {"status": "completed", "statusPane": "right", "activePanes": []})
    finally:
        assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.status", "session.split", "field:tree.session.activePanes")
def test_clear_status_ends_the_work_of_every_pane(ctl, ui):
    sid = _split(ctl)
    try:
        assert_ok(ctl.request("session.select", sid))
        assert_ok(ctl.request("session.status", sid, status="active", pane="left"))
        assert_ok(ctl.request("session.status", sid, status="active", pane="right"))
        ui.menu("File", "Clear Status")
        wait_until(lambda: "status" not in _row(ctl, sid))
        assert _row(ctl, sid)["activePanes"] == []
        assert_ok(ctl.request("session.status", sid, status="completed", pane="right"))
        assert_subset(_row(ctl, sid), {"status": "completed", "statusPane": "right", "activePanes": []})
    finally:
        assert_ok(ctl.request("session.close", sid))


test_an_interrupt_in_the_pane_the_row_does_not_show_ends_its_work_below_the_level = ported_ahead(
    test_an_interrupt_in_the_pane_the_row_does_not_show_ends_its_work
)
test_clear_status_ends_the_work_of_every_pane_below_the_level = ported_ahead(test_clear_status_ends_the_work_of_every_pane)
