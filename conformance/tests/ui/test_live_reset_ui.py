"""The app menu's Reset Live Sessions…, as a user meets it: the alert, its Cancel, its Reset, and the alert that tells
why there is nothing to reset. Reset quits the app, which starts again by itself with its sessions."""

import sys

import pytest
from agterm_conformance.adopted_process import AdoptedProcess
from agterm_conformance.live_reset import relaunch_with_older_sessions
from agterm_conformance.match import assert_ok, session_ids
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires(
        "live-any-shell", reason="the reference starts itself again through `open -n`, outside the harness"
    ),
    pytest.mark.skipif(sys.platform == "darwin", reason="the harness adopts no process on macOS"),
]

ITEM = "Reset Live Sessions…"
QUESTION = "Reset Live Sessions?"
BODY = "1 live session will be reset. It predates the last Live sessions update"
NOTHING = "No live sessions could be selected for reset."


def _leader(ctl, sid):
    rows = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]["entries"]
    return next(
        (row.get("leaderPID") for row in rows if row.get("sessionID") == sid and row["observation"] == "running"), None
    )


def _shown(ui, text):
    return wait_until(lambda: text in (tree := ui.tree_dump()) and tree, timeout=ui.timeout)


def _gone(ui, text):
    wait_until(lambda: text not in ui.tree_dump(), timeout=ui.timeout)


@pytest.mark.covers("live.reset", "behavior:restore.live-session-survives-relaunch")
def test_the_menu_asks_and_cancel_keeps_the_shell_and_reset_starts_the_app_again_with_a_new_one(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live"})
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    leader = wait_until(lambda: _leader(ctl, sid))
    ctl = relaunch_with_older_sessions(launch, ctl)
    ctl.wait_mounted(sid, "left")
    assert wait_until(lambda: _leader(ctl, sid)) == leader, "the relaunch did not keep the shell"
    old, shell = ctl.instance, AdoptedProcess(leader, "shell")

    ui = ui_for(ctl)
    ui.menu("ngterm", ITEM)
    tree = _shown(ui, QUESTION)
    assert BODY in tree, tree
    # Cancel has the focus: Return must not reset
    ui.press("return")
    _gone(ui, QUESTION)
    assert old.process.poll() is None and _leader(ctl, sid) == leader

    ui.menu("ngterm", ITEM)
    _shown(ui, QUESTION)
    ui.press("tab", "return")
    ctl = launch.adopt(ctl)
    assert ctl.instance.pid != old.pid
    assert session_ids(ctl.tree()) == [sid]
    ctl.wait_mounted(sid, "left")
    wait_until(lambda: _leader(ctl, sid))
    assert shell.poll() is not None, "the old shell still runs"

    ui = ui_for(ctl)
    ui.menu("ngterm", ITEM)
    _shown(ui, NOTHING)
    ui.press("escape")
    _gone(ui, NOTHING)
    assert ctl.instance.process.poll() is None
