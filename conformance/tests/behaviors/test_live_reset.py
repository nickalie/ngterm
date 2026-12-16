"""Reset Live Sessions (`live.reset --force`) to its end: the app quits, starts again by itself, and shows its sessions
with new shells. A reset takes the sessions that are older than the session server's build
(`agterm_conformance.live_reset`).

The reference starts itself again through `open -n`, outside the harness (the catalog exempts it)."""

import sys

import pytest
from agterm_conformance import adopted_process
from agterm_conformance.live_reset import relaunch_with_older_sessions
from agterm_conformance.match import assert_error, assert_ok, find_session, session_ids
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires(
        "live-any-shell", reason="the reference starts itself again through `open -n`, outside the harness"
    ),
    pytest.mark.skipif(sys.platform == "darwin", reason="the harness adopts no process on macOS"),
]


def _daemons(ctl):
    """The running live session of each pane, by session and pane."""
    rows = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]["entries"]
    return {
        (row["sessionID"], row["pane"]): row
        for row in rows
        if row.get("sessionID") and row["observation"] == "running" and row.get("leaderPID")
    }


def _wait_daemons(ctl, *panes):
    return wait_until(lambda: (rows := _daemons(ctl)) and set(panes) <= set(rows) and rows)


def _show(ctl, sid, *panes):
    assert_ok(ctl.request("session.select", sid))
    ctl.wait_mounted(sid, *panes)


@pytest.fixture
def two_sessions(launch):
    """An app with Live on and two sessions, the second one split, all of them older than the server's build."""
    ctl = launch(settings={"restoreMode": "live"})
    (first,) = session_ids(ctl.tree())
    ctl.wait_mounted(first, "left")
    second = assert_ok(ctl.request("session.new", name="second"))["id"]
    ctl.wait_mounted(second, "left")
    assert_ok(ctl.request("session.split", second))
    ctl.wait_mounted(second, "left", "right")
    panes = [(first, "left"), (second, "left"), (second, "right")]
    _wait_daemons(ctl, *panes)
    ctl = relaunch_with_older_sessions(launch, ctl)
    _show(ctl, second, "left", "right")
    return ctl, first, second, panes


@pytest.mark.covers("live.reset", "field:result.liveReset", "field:tree.liveReset")
def test_a_confirmed_reset_starts_the_app_again_with_new_shells_in_the_same_sessions(launch, two_sessions):
    ctl, first, second, panes = two_sessions
    before = _wait_daemons(ctl, *panes)
    old = ctl.instance

    reply = assert_ok(ctl.request("live.reset", force=True))
    assert reply["liveReset"] == {"sessions": 2, "panes": 3, "pending": True, "outdated": 2}, reply

    ctl = launch.adopt(ctl)
    assert ctl.instance.pid != old.pid and ctl.instance.socket == old.socket
    tree = ctl.tree()
    assert session_ids(tree) == [first, second] and find_session(tree, second)["name"] == "second"
    for pane, row in before.items():
        assert not adopted_process.alive(row["leaderPID"]), f"the old shell of {pane} still runs"
    _show(ctl, first, "left")
    _show(ctl, second, "left", "right")
    after = _wait_daemons(ctl, *panes)
    assert {pane: after[pane]["daemon"] for pane in panes} == {pane: before[pane]["daemon"] for pane in panes}
    assert not {after[pane]["leaderPID"] for pane in panes} & {row["leaderPID"] for row in before.values()}

    outcome = tree["tree"]["liveReset"]["last"]
    assert outcome["panes"] == {"confirmed": 3, "killed": 3, "gone": 0, "skipped": 0}, outcome
    assert outcome["sessions"] == {"affected": 2, "reset": 2, "partial": 0, "unconfirmed": 0}, outcome

    assert_error(ctl.request("live.reset", force=True), "live.reset found no live session to reset")
    assert ctl.instance.process.poll() is None


@pytest.mark.covers("cli:live reset")
def test_the_cli_tells_what_it_resets_and_the_app_starts_again(launch, cli):
    ctl = launch(settings={"restoreMode": "live"})
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    _wait_daemons(ctl, (sid, "left"))
    ctl = relaunch_with_older_sessions(launch, ctl)
    ctl.wait_mounted(sid, "left")
    shell = _wait_daemons(ctl, (sid, "left"))[sid, "left"]["leaderPID"]

    answer = cli.on(ctl.instance)(*ctl.vocabulary.cli("live", "reset", "--force"))
    assert answer.returncode == 0, answer.stderr
    assert answer.stdout.startswith("1 live session will be reset. It predates the last Live sessions update"), answer

    ctl = launch.adopt(ctl)
    assert session_ids(ctl.tree()) == [sid]
    ctl.wait_mounted(sid, "left")
    assert _wait_daemons(ctl, (sid, "left"))[sid, "left"]["leaderPID"] != shell
    assert not adopted_process.alive(shell)
