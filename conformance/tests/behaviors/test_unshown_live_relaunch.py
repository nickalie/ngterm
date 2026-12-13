"""A session that a Live relaunch brings back, which no window shows yet, still takes mail, typed text and text reads
while its live session runs. Upstream starts every restored pane at launch; this build starts a pane only when its
session is first shown, and its live session answers for the pane until then."""

import uuid

import pytest
from agterm_conformance.match import assert_ok, find_session

pytestmark = [
    pytest.mark.since("0.40.0"),
    pytest.mark.requires(
        "live-sessions",
        "live-any-shell",
        any=True,
        reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
    ),
]


def _left(tree, sid):
    return next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "left")


def _wait_running(ctl, *sids):
    """Until the main pane's live session of each of `sids` runs."""
    vocabulary = ctl.vocabulary

    def running(response):
        rows = assert_ok(response)[vocabulary.result_key]["entries"]
        observed = {row.get("sessionID"): row["observation"] for row in rows if row["pane"] == "left"}
        return all(observed.get(sid) == "running" for sid in sids)

    ctl.wait_response(vocabulary.command("live.list"), None, running)


def _relaunched_unshown(launch):
    """Two Live sessions; after a relaunch the window shows the first, so the second has no terminal yet. The control
    client, the unshown session and its main pane's id."""
    ctl = launch(settings={"restoreMode": "live"})
    shown = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(shown, "left")
    hidden = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(hidden, "left")
    pane = _left(ctl.tree(), hidden)["paneID"]
    _wait_running(ctl, hidden, shown)
    assert_ok(ctl.request("session.select", shown))

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(shown, "left")
    ctl.wait_tree(lambda tree: find_session(tree, hidden) is not None)
    _wait_running(ctl, hidden)
    return ctl, hidden, pane


def _realized(ctl, sid):
    """Whether `sid`'s main pane has its terminal: never on this build before the session is shown, always on
    upstream."""
    return find_session(ctl.tree(), sid).get("realized")


@pytest.mark.covers("msg.send", "behavior:restore.live-session-survives-relaunch")
def test_an_unshown_session_after_a_relaunch_takes_mail(launch):
    ctl, sid, pane = _relaunched_unshown(launch)
    realized = _realized(ctl, sid)
    address = f"{sid}:{pane}"
    assert assert_ok(ctl.request("msg.send", body="by id", recipients=[address]))["delivered"] == [address]
    by_role = assert_ok(ctl.request("msg.send", body="by role", recipients=[f"{sid}:left"]))
    assert by_role["delivered"] == [address], "a role resolves to the unshown pane"
    assert _left(ctl.tree(), sid)["pendingMessages"] == 2
    assert len(assert_ok(ctl.request("msg.read", identity=address))["messages"]) == 2
    assert _realized(ctl, sid) == realized, "the mail did not show the session"
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.covers(
    "session.type", "session.text", "surface.cursor", "behavior:restore.live-session-survives-relaunch"
)
def test_an_unshown_session_after_a_relaunch_takes_typed_text_and_reads_back(launch):
    ctl, sid, pane = _relaunched_unshown(launch)
    realized = _realized(ctl, sid)
    assert assert_ok(ctl.request("session.text", sid))["pane"] == "left", "a read needs no terminal"
    cursor = assert_ok(ctl.request("surface.cursor", sid, paneID=pane))["cursor"]
    assert cursor["column"] >= 0
    marker = uuid.uuid4().hex[:12]
    typed = assert_ok(ctl.request("session.type", sid, text=f"printf '%s%s\\n' {marker[:6]} {marker[6:]}\n"))
    assert typed["pane"] == "left"
    ctl.wait_text(sid, rf"(?m)^{marker}")
    ctl.wait_text(sid, rf"(?m)^{marker}", paneID=pane)
    ctl.wait_text(sid, rf"(?m)^{marker}", lines=50)
    assert marker in assert_ok(ctl.request("session.text", sid, all=True))["text"]
    assert _realized(ctl, sid) == realized, "typing and reads did not show the session"

    assert_ok(ctl.request("session.select", sid))
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, rf"(?m)^{marker}")
    assert_ok(ctl.request("session.close", sid))
