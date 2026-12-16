"""What `live.prune` and `live.kill` take and refuse: a daemon that no pane owns, a window file the index does not list or
that cannot be read, and a session that waits out its undo. Each test has an instance of its own."""

import json
import sys
import uuid

import pytest
from agterm_conformance import live_client
from agterm_conformance.match import assert_error, assert_ok, assert_subset, session_ids

pytestmark = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
PROGRAM = ("ping", "-n", "600", "127.0.0.1") if sys.platform == "win32" else ("sleep", "600")
INCOMPLETE = "the pane inventory is incomplete or has conflicting owners, so no daemon can be safely pruned"


def _inventory(ctl):
    return assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]


def _daemon(ctl, sid):
    """The daemon of the session's left pane, once it runs."""

    def running(response):
        rows = assert_ok(response)[ctl.vocabulary.result_key]["entries"]
        (row,) = [row for row in rows if row.get("sessionID") == sid]
        assert row["observation"] == "running", row
        return row

    ctl.wait_mounted(sid, "left")
    response = ctl.wait_response(ctl.vocabulary.command("live.list"), None, running)
    return running(response)["daemon"]


def _row(ctl, daemon):
    return next((row for row in _inventory(ctl)["entries"] if row["daemon"] == daemon), None)


def _window_files(ctl):
    return list((ctl.instance.state_dir / "windows").glob("*.json"))


@pytest.mark.requires("live-any-shell", reason="starts the orphan with the Rust build's own session program")
@pytest.mark.covers("live.prune", "live.list", "field:result.affected", "field:result.text")
def test_prune_kills_only_the_detached_daemon_no_pane_owns(launch):
    ctl = launch(settings={"restoreMode": "live"})
    (kept,) = session_ids(ctl.tree())
    kept_daemon = _daemon(ctl, kept)
    prune, listing = (ctl.vocabulary.command(name) for name in ("live.prune", "live.list"))
    endpoint = assert_ok(ctl.request(ctl.vocabulary.command("live.tree")))["remote"]["endpoint"]
    orphan = f"{ctl.vocabulary.daemon_prefix}{uuid.uuid4().hex}"

    def observed(clients):
        def reads(response):
            rows = assert_ok(response)[ctl.vocabulary.result_key]["entries"]
            row = next((row for row in rows if row["daemon"] == orphan), {})
            assert_subset(row, {"state": "orphan", "observation": "running", "clients": clients})
            return True

        ctl.wait_response(listing, None, reads)

    with live_client.leading_client(ctl.instance, endpoint, orphan, program=PROGRAM):
        observed(1)
        # somebody looks at it, so it is not for the prune
        assert assert_ok(ctl.request(prune)) == {"text": "no orphan daemons", "affected": 0}
    observed(0)
    assert assert_ok(ctl.request(prune)) == {"text": f"killed {orphan}", "affected": 1}

    def gone(response):
        rows = assert_ok(response)[ctl.vocabulary.result_key]["entries"]
        return all(row["daemon"] != orphan for row in rows)

    ctl.wait_response(listing, None, gone)
    assert _row(ctl, kept_daemon)["observation"] == "running"


@pytest.mark.covers("live.prune", "live.kill", "live.list", "field:result.live")
def test_a_window_file_the_index_does_not_list_owns_its_panes_and_an_unreadable_one_stops_the_prune(launch):
    ctl = launch(settings={"restoreMode": "live"})
    (shown,) = session_ids(ctl.tree())
    _daemon(ctl, shown)
    windows = ctl.instance.state_dir / "windows"
    stray, pane = str(uuid.uuid4()).upper(), str(uuid.uuid4()).upper()
    session = {"id": str(uuid.uuid4()).upper(), "customName": "unlisted", "cwd": "/tmp", "paneIdentity": pane}
    workspace = {"id": str(uuid.uuid4()).upper(), "name": "old", "sessions": [session]}
    path = windows / f"{stray}.json"
    path.write_text(json.dumps({"version": 1, "workspaces": [workspace]}), encoding="utf-8")

    (row,) = [row for row in _inventory(ctl)["entries"] if row.get("sessionID") == session["id"]]
    assert_subset(
        row,
        {"state": "claimed", "observation": "absent", "windowState": "unindexed", "windowID": stray, "pane": "left"},
    )
    assert _inventory(ctl)["inventoryComplete"] is True

    path.write_text("not json", encoding="utf-8")
    assert _inventory(ctl)["inventoryComplete"] is False
    assert_error(ctl.request(ctl.vocabulary.command("live.prune")), INCOMPLETE)
    path.unlink()
    assert _inventory(ctl)["inventoryComplete"] is True


@pytest.mark.covers("live.kill", "session.close", "field:result.undoable")
def test_kill_refuses_a_session_that_waits_out_its_undo(launch):
    ctl = launch(settings={"restoreMode": "live"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    daemon = _daemon(ctl, sid)
    assert assert_ok(ctl.request("session.close", sid, undoable=True))["undoable"] is True
    row = _row(ctl, daemon)
    assert_subset(row, {"state": "pendingClose", "sessionID": sid})
    response = ctl.request(ctl.vocabulary.command("live.kill"), sid, pane="left", force=True)
    assert_error(response, f"{daemon} belongs to a session waiting out its undo window")
    assert _row(ctl, daemon)["observation"] == "running"
    assert sid not in session_ids(ctl.tree())
