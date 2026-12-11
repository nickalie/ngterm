"""A split or scratch hidden across a Live relaunch has no terminal until it is shown, though its live session keeps
running (upstream #1091, #1092): it takes mail and lists its pane id, takes the primary's place when the primary's
shell exits, and the commands that need its terminal refuse it as not realized."""

import time
import uuid

import pytest
from agterm_conformance.match import assert_error, assert_ok, find_session, session_ids
from agterm_conformance.wait import MOUNTED_FIELD, wait_until

pytestmark = [
    pytest.mark.since("0.45.0"),
    pytest.mark.requires(
        "live-sessions",
        "live-any-shell",
        any=True,
        reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
    ),
]

# Past Ghostty's default `abnormal-command-exit-runtime`, from a shell that already runs.
ABNORMAL_EXIT = 0.3


def _surface(tree, sid, kind):
    return next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == kind)


def _wait_running(ctl, sid, *panes):
    """Until the live sessions of `sid`'s `panes` run: upstream lists a pane hidden at the relaunch, and takes its mail,
    only while its daemon runs."""
    vocabulary = ctl.vocabulary

    def running(response):
        rows = assert_ok(response)[vocabulary.result_key]["entries"]
        observed = {row["pane"]: row["observation"] for row in rows if row.get("sessionID") == sid}
        return all(observed.get(pane) == "running" for pane in panes)

    ctl.wait_response(vocabulary.command("live.list"), None, running)


def _exit_primary(ctl, sid):
    """Ends the primary's shell once it runs: Ghostty keeps the pane of a shell that ends within its
    `abnormal-command-exit-runtime` (250 ms) as a failed launch, as upstream's relaunched pane did."""
    marker = uuid.uuid4().hex[:12]
    assert_ok(ctl.request("session.type", sid, text=f"printf '%s%s\\n' {marker[:6]} {marker[6:]}\n"))
    ctl.wait_text(sid, rf"(?m)^{marker}")
    time.sleep(ABNORMAL_EXIT)
    assert_ok(ctl.request("session.type", sid, text="exit\n"))


def _relaunched_with_hidden_split(launch):
    """A Live session whose split, hidden behind a focused left pane, comes back from a relaunch with no terminal; the
    control client, the session and the split's pane id."""
    ctl = launch(settings={"restoreMode": "live"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.split", sid, mode="on"))
    split = _surface(ctl.wait_mounted(sid, "right"), sid, "right")["paneID"]
    _wait_running(ctl, sid, "left", "right")
    assert_ok(ctl.request("session.focus", sid, pane="left"))
    assert_ok(ctl.request("session.split", sid, mode="off"))
    ctl.wait_tree(lambda tree: find_session(tree, sid)["split"] is False)

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: _surface(tree, sid, "right").get("paneID") == split)
    assert not find_session(ctl.tree(), sid).get(MOUNTED_FIELD["right"]), "the hidden split has no terminal"
    return ctl, sid, split


@pytest.mark.covers("msg.send", "behavior:restore.live-session-survives-relaunch")
def test_a_split_hidden_across_a_relaunch_takes_mail(launch):
    ctl, sid, split = _relaunched_with_hidden_split(launch)
    address = f"{sid}:{split}"
    assert assert_ok(ctl.request("msg.send", body="by id", recipients=[address]))["delivered"] == [address]
    by_role = assert_ok(ctl.request("msg.send", body="by role", recipients=[f"{sid}:right"]))
    assert by_role["delivered"] == [address], "a role resolves to the hidden split's pane"
    assert _surface(ctl.tree(), sid, "right")["pendingMessages"] == 2
    assert len(assert_ok(ctl.request("msg.read", identity=address))["messages"]) == 2
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.covers("session.text", "session.type", "session.restart", "font.inc", "session.lead")
def test_a_split_hidden_across_a_relaunch_is_not_realized(launch):
    ctl, sid, split = _relaunched_with_hidden_split(launch)
    address = f"{sid}:{split}"
    assert assert_ok(ctl.request("msg.send", body="still here", recipients=[address]))["delivered"] == [address]
    refused = "session not realized"
    assert_error(ctl.request("session.text", sid, paneID=split), refused)
    assert_error(ctl.request("session.text", sid, pane="right"), refused)
    assert_error(ctl.request("session.type", sid, text="x", paneID=split), refused)
    assert_error(ctl.request("session.restart", sid, paneID=split, command="cat"), refused)
    assert_error(ctl.request("font.inc", sid, pane="right"), refused)
    assert_error(ctl.request("session.lead", sid, pane="right"), refused)
    assert not find_session(ctl.tree(), sid).get(MOUNTED_FIELD["right"]), "nothing started the split"
    assert _surface(ctl.tree(), sid, "right")["pendingMessages"] == 1, "the refused restart replaced nothing"
    assert len(assert_ok(ctl.request("msg.read", identity=address))["messages"]) == 1
    plain = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(plain, "left")
    assert_error(ctl.request("session.text", plain, pane="right"), "session has no split pane")
    assert_ok(ctl.request("session.close", sid))
    assert_ok(ctl.request("session.close", plain))


@pytest.mark.covers("session.paste.text")
def test_a_text_paste_to_a_split_hidden_across_a_relaunch_is_not_realized(launch):
    ctl, sid, split = _relaunched_with_hidden_split(launch)
    refused = "session not realized"
    assert_error(ctl.request("session.paste.text", sid, text="x", paneID=split), refused)
    assert_error(ctl.request("session.paste.text", sid, text="x", pane="right"), refused)
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "field:tree.session.hasSplit")
def test_a_split_hidden_across_a_relaunch_takes_the_place_of_an_exited_primary(launch):
    ctl, sid, split = _relaunched_with_hidden_split(launch)
    address = f"{sid}:{split}"
    assert assert_ok(ctl.request("msg.send", body="kept", recipients=[address]))["delivered"] == [address]
    _exit_primary(ctl, sid)

    def promoted(tree):
        node = find_session(tree, sid)
        return node is not None and not node.get("hasSplit") and _surface(tree, sid, "left").get("paneID") == split

    ctl.wait_tree(promoted)
    ctl.wait_mounted(sid, "left")
    assert _surface(ctl.tree(), sid, "left")["pendingMessages"] == 1, "its mail follows it"
    marker = "promoted-split-runs"
    assert_ok(ctl.request("session.type", sid, text=f"echo {marker}\n"))
    ctl.wait_text(sid, marker)
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.covers("field:tree.session.scratchPaneID", "field:tree.session.scratchPendingMessages")
def test_a_scratch_hidden_across_a_relaunch_takes_mail(launch):
    ctl = launch(settings={"restoreMode": "live"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.scratch", sid, mode="on"))
    ctl.wait_mounted(sid, "scratch")
    _wait_running(ctl, sid, "left", "scratch")
    assert_ok(ctl.request("session.scratch", sid, mode="off"))

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    tree = ctl.wait_tree(lambda tree: find_session(tree, sid).get("scratchPaneID"))
    scratch = find_session(tree, sid)["scratchPaneID"]
    assert not find_session(ctl.tree(), sid).get(MOUNTED_FIELD["scratch"])
    receipt = assert_ok(ctl.request("msg.send", body="hidden", recipients=[f"{sid}:scratch"]))
    assert receipt["delivered"] == [f"{sid}:{scratch}"]
    wait_until(lambda: find_session(ctl.tree(), sid).get("scratchPendingMessages") == 1)
    assert len(assert_ok(ctl.request("msg.read", identity=f"{sid}:{scratch}"))["messages"]) == 1
    assert_ok(ctl.request("session.close", sid))


def _closed(ctl, sid):
    ctl.wait_tree(lambda tree: sid not in session_ids(tree))


@pytest.mark.covers("live.kill", "msg.send", "msg.read")
def test_killing_a_split_hidden_across_a_relaunch_drops_its_mail_and_the_primary_exit_closes(launch):
    ctl, sid, split = _relaunched_with_hidden_split(launch)
    address = f"{sid}:{split}"
    assert assert_ok(ctl.request("msg.send", body="dropped", recipients=[address]))["delivered"] == [address]
    assert _surface(ctl.tree(), sid, "right")["pendingMessages"] == 1
    assert_ok(ctl.request(ctl.vocabulary.command("live.kill"), sid, pane="right", force=True))
    wait_until(lambda: not _surface(ctl.tree(), sid, "right").get("pendingMessages"))
    assert_error(ctl.request("msg.read", identity=address), f"pane {split} is not a live pane of session {sid}")
    _exit_primary(ctl, sid)
    _closed(ctl, sid)


@pytest.mark.covers("session.type", "field:tree.session.hasSplit")
def test_outside_live_an_exited_primary_closes_a_session_whose_split_was_hidden_across_a_relaunch(launch):
    ctl = launch(settings={"restoreMode": "none"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    assert_ok(ctl.request("session.focus", sid, pane="left"))
    assert_ok(ctl.request("session.split", sid, mode="off"))
    ctl.wait_tree(lambda tree: find_session(tree, sid)["split"] is False)

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    node = find_session(ctl.tree(), sid)
    assert node.get("hasSplit") and not node.get(MOUNTED_FIELD["right"]), "the split comes back with no terminal"
    _exit_primary(ctl, sid)
    _closed(ctl, sid)
