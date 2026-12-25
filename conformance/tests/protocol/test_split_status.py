"""Two agents in one split session, as their hooks report them (upstream #1016): the row shows the pane still working
when the other ends, a selection ends only the work the row shows, and an idle from a pane under the other pane's block
ends only its own work. The module shares one instance; every test builds the sessions it needs."""

import time

import pytest
from agterm_conformance.match import assert_ok, assert_subset, find_session, session_ids

# Ghostty's abnormal-command-exit-runtime: on macOS the pane of a shell that ends sooner stays open with an error text.
SHORTEST_SHELL = 0.25


def _split(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.split", sid, mode="on"))
    return sid


def _close(ctl, sid):
    if sid in session_ids(ctl.tree()):
        assert_ok(ctl.request("session.close", sid))


def _row(ctl, sid):
    return find_session(ctl.tree(), sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.select", "session.status", "field:tree.session.activePanes")
def test_selecting_the_selected_row_ends_only_the_auto_reset_work_it_shows(ctl):
    """The selected session's row shows the right pane's auto-reset block; the left pane still works. A click on the
    row, which selects the selected session again, ends the block and shows the left pane's work."""
    sid = _split(ctl)
    try:
        assert_ok(ctl.request("session.select", sid))
        assert_ok(ctl.request("session.status", sid, status="active", pane="left"))
        assert_ok(ctl.request("session.status", sid, status="blocked", pane="right", autoReset=True))
        assert_subset(_row(ctl, sid), {"status": "blocked", "statusPane": "right", "activePanes": ["left"]})
        assert_ok(ctl.request("session.select", sid))
        assert_subset(_row(ctl, sid), {"status": "active", "statusPane": "left", "activePanes": ["left"]})
    finally:
        _close(ctl, sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.select", "session.status", "field:tree.session.activePanes")
def test_selecting_a_row_ends_its_auto_reset_status_and_keeps_the_other_panes_work(ctl):
    sid = _split(ctl)
    other = assert_ok(ctl.request("session.new", name="elsewhere"))["id"]
    try:
        assert_ok(ctl.request("session.select", other))
        assert_ok(ctl.request("session.status", sid, status="active", pane="right"))
        assert_ok(ctl.request("session.status", sid, status="completed", pane="left", autoReset=True))
        assert_subset(_row(ctl, sid), {"status": "active", "statusPane": "right", "activePanes": ["right"]})
        assert_ok(ctl.request("session.status", sid, status="blocked", pane="left", autoReset=True))
        assert_ok(ctl.request("session.select", sid))
        assert_subset(_row(ctl, sid), {"status": "active", "statusPane": "right", "activePanes": ["right"]})
        assert_ok(ctl.request("session.status", sid, status="completed", pane="right"))
        assert_subset(_row(ctl, sid), {"status": "completed", "statusPane": "right", "activePanes": []})
    finally:
        _close(ctl, sid)
        _close(ctl, other)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.status", "field:tree.session.activePanes")
def test_an_idle_from_the_pane_under_the_other_panes_block_ends_only_its_own_work(ctl):
    """The shape of Codex's session-start hook and the shell integration's post-command hook: each sends `idle` from
    its own pane, which must not clear the other pane's block (upstream's PaneAwareStatusUITests)."""
    sid = _split(ctl)
    try:
        assert_ok(ctl.request("session.status", sid, status="blocked", pane="right"))
        assert_ok(ctl.request("session.status", sid, status="active", pane="left", sound="Tink"))
        assert_subset(_row(ctl, sid), {"status": "blocked", "statusPane": "right", "activePanes": ["left"]})
        assert_ok(ctl.request("session.status", sid, status="idle", pane="left"))
        assert_subset(_row(ctl, sid), {"status": "blocked", "statusPane": "right", "activePanes": []})
        assert_ok(ctl.request("session.status", sid, status="active", pane="right"))
        assert_subset(_row(ctl, sid), {"status": "active", "statusPane": "right", "activePanes": ["right"]})
    finally:
        _close(ctl, sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.status", "field:tree.session.activePanes")
def test_an_idle_from_the_pane_the_row_shows_falls_back_to_the_other_panes_work(ctl):
    sid = _split(ctl)
    try:
        assert_ok(ctl.request("session.status", sid, status="active", pane="left"))
        assert_ok(ctl.request("session.status", sid, status="active", pane="right"))
        assert_subset(_row(ctl, sid), {"status": "active", "statusPane": "right", "activePanes": ["left", "right"]})
        assert_ok(ctl.request("session.status", sid, status="idle", pane="right"))
        assert_subset(_row(ctl, sid), {"status": "active", "statusPane": "left", "activePanes": ["left"]})
    finally:
        _close(ctl, sid)


def _promoted(ctl, sid):
    """Ends the left pane's shell, and waits until the right pane took its place."""
    survivor = next(s["paneID"] for s in _row(ctl, sid)["surfaces"] if s["kind"] == "right")
    # `#` for root, as in CI's container
    ctl.wait_text(sid, r"[$#]", pane="left")
    time.sleep(2 * SHORTEST_SHELL)
    assert_ok(ctl.request("session.type", sid, text="exit\n", pane="left"))

    def alone(tree):
        surfaces = find_session(tree, sid)["surfaces"]
        assert [(s["kind"], s["paneID"]) for s in surfaces] == [("left", survivor)], surfaces
        return True

    ctl.wait_tree(alone)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.status", "field:tree.session.statusPane", "field:tree.session.activePanes")
def test_the_pane_that_takes_the_place_of_an_ended_one_brings_its_status_along(ctl):
    sid = _split(ctl)
    try:
        ctl.wait_mounted(sid, "right")
        assert_ok(ctl.request("session.status", sid, status="active", pane="left"))
        assert_ok(ctl.request("session.status", sid, status="blocked", pane="right", color="#ff8800"))
        _promoted(ctl, sid)
        row = _row(ctl, sid)
        assert_subset(row, {"status": "blocked", "statusPane": "left", "statusColor": "#ff8800"})
        assert not row.get("activePanes"), row
    finally:
        _close(ctl, sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.status", "field:tree.session.statusPane", "field:tree.session.activePanes")
def test_an_ended_panes_block_ends_with_it_and_shows_the_other_panes_work(ctl):
    sid = _split(ctl)
    try:
        ctl.wait_mounted(sid, "right")
        assert_ok(ctl.request("session.status", sid, status="active", pane="right"))
        assert_ok(ctl.request("session.status", sid, status="blocked", pane="left"))
        _promoted(ctl, sid)
        assert_subset(_row(ctl, sid), {"status": "active", "statusPane": "left", "activePanes": ["left"]})
    finally:
        _close(ctl, sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.swap", "session.status", "field:tree.session.statusPane")
def test_a_swap_moves_each_panes_status_with_it(ctl):
    sid = _split(ctl)
    try:
        ctl.wait_mounted(sid, "right")
        assert_ok(ctl.request("session.status", sid, status="active", pane="right"))
        assert_ok(ctl.request("session.status", sid, status="blocked", pane="left"))
        assert_ok(ctl.request("session.swap", sid))
        assert_subset(_row(ctl, sid), {"status": "blocked", "statusPane": "right", "activePanes": ["left"]})
        assert_ok(ctl.request("session.swap", sid))
        assert_subset(_row(ctl, sid), {"status": "blocked", "statusPane": "left", "activePanes": ["right"]})
    finally:
        _close(ctl, sid)
