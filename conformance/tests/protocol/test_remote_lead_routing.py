"""The origin's read-back of remote work routed to the viewer leading each pane (upstream's #1012): `presenters.viewers`
counts every attached presentation stream, and `surfaces[].remote` marks a pane whose next ask, overlay or page goes
to a viewer; a viewer's `lead.report` naming a pane takes that pane's new work."""

from typing import Any

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.wait import wait_frame

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires(
        "live-sessions",
        "live-any-shell",
        any=True,
        reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
    ),
]

PRESENTATION_VERSION = 1
KINDS = ["status", "hud", "notify", "context", "layout", "lead.report"]


@pytest.fixture(scope="module")
def live(adapter):
    instance = adapter.launch(settings={"restoreMode": "live"})
    try:
        ctl = Ctl(instance)
        assert assert_ok(ctl.request("restore.mode"))["restore"]["active"] == "live"
        yield ctl
    finally:
        adapter.stop(instance)


def _live_session(live: Ctl) -> str:
    sid = assert_ok(live.request("session.new"))["id"]
    live.wait_mounted(sid, "left")

    def backed(tree):
        key = live.vocabulary.backed_key
        assert find_session(tree, sid).get(key) is True
        return True

    live.wait_tree(backed)
    return sid


def _left(tree: dict[str, Any], sid: str) -> dict[str, Any]:
    return next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "left")


def _daemon(live: Ctl, sid: str) -> str:
    listing = assert_ok(live.request(live.vocabulary.command("live.list")))
    entries = listing[live.vocabulary.result_key]["entries"]
    return next(row["daemon"] for row in entries if row.get("sessionID") == sid and row.get("pane") == "left")


def _subscribed(live: Ctl, sid: str, mode: str):
    stream = live.stream(live.vocabulary.command("live.present"), sid)
    assert stream.reply.ok, stream.reply.raw
    stream.send(
        {
            "kind": "hello",
            "gen": 0,
            "rev": 0,
            "hello": {"version": PRESENTATION_VERSION, "kinds": KINDS, "mode": mode},
        }
    )
    hello = wait_frame(stream.read, "hello", stream.send)
    wait_frame(stream.read, "snapshot", stream.send)
    return stream, hello["gen"]


def _viewers(live: Ctl, sid: str, count: int | None) -> None:
    def counted(tree):
        presenters = find_session(tree, sid).get("presenters")
        read = None if presenters is None else presenters.get("viewers")
        assert read == count, presenters
        return True

    counted.__qualname__ = f"viewers of {sid} reading {count}"
    live.wait_tree(counted)


@pytest.mark.covers("live.present", "field:tree.session.presenters", streams=("live.present",))
def test_presenters_count_every_viewer(live):
    sid = _live_session(live)
    mirror, _ = _subscribed(live, sid, "mirror")
    with mirror:
        _viewers(live, sid, 1)
        presenter, gen = _subscribed(live, sid, "presenter")
        with presenter:
            presenter.send({"kind": "presenter.acquire", "gen": gen, "rev": 1})
            wait_frame(presenter.read, "presenter.granted", presenter.send)
            _viewers(live, sid, 2)
        _viewers(live, sid, 1)
    _viewers(live, sid, None)
    assert_ok(live.request("session.close", sid))


@pytest.mark.covers(
    "live.present", "field:tree.session.surfaces", "field:tree.session.presenters", streams=("live.present",)
)
def test_a_followed_pane_reads_remote_while_a_viewer_takes_its_work(live):
    sid = _live_session(live)
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    with live.vocabulary.leading_client(live.instance, endpoint, _daemon(live, sid)):

        def follows(tree):
            assert _left(tree, sid).get("lead") == "follower", _left(tree, sid)
            return True

        live.wait_tree(follows)
        assert "remote" not in _left(live.tree(), sid), "no viewer takes the pane's work yet"
        presenter, gen = _subscribed(live, sid, "presenter")
        with presenter:
            presenter.send({"kind": "presenter.acquire", "gen": gen, "rev": 1})
            wait_frame(presenter.read, "presenter.granted", presenter.send)
            live.wait_tree(lambda tree: _left(tree, sid).get("remote") is True)
        live.wait_tree(lambda tree: "remote" not in _left(tree, sid))
    assert_ok(live.request("session.close", sid))


@pytest.mark.covers("live.present", "session.overlay.open", streams=("live.present",))
def test_a_viewer_reporting_the_lead_of_a_pane_takes_its_new_overlay(live):
    sid = _live_session(live)
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    with live.vocabulary.leading_client(live.instance, endpoint, _daemon(live, sid)):
        live.wait_tree(lambda tree: _left(tree, sid).get("lead") == "follower")
        pane = _left(live.tree(), sid)["paneID"]
        presenter, presenter_gen = _subscribed(live, sid, "presenter")
        with presenter:
            presenter.send({"kind": "presenter.acquire", "gen": presenter_gen, "rev": 1})
            wait_frame(presenter.read, "presenter.granted", presenter.send)
            leader, leader_gen = _subscribed(live, sid, "mirror")
            with leader:
                leader.send({"kind": "lead.report", "gen": leader_gen, "rev": 1, "lead": {"leaders": [pane]}})
                # the origin reads a stream's frames in order: the refusal comes after it took the report
                leader.send({"kind": "presenter.acquire", "gen": leader_gen, "rev": 2})
                wait_frame(leader.read, "presenter.refused", leader.send)
                assert_ok(live.request("session.overlay.open", sid, command="sleep 30"))
                request = wait_frame(leader.read, "overlay.request", leader.send)
                assert "pane" not in request["overlay"], "a session-wide overlay follows the primary pane's lead"
                live.wait_tree(lambda tree: find_session(tree, sid).get("remoteOverlays") == [{}])
                assert_ok(live.request("session.overlay.close", sid))
    assert_ok(live.request("session.close", sid))
