"""Open work follows the pane lead (upstream's #1023): an ask already handed to the viewer leading its pane moves to the
viewer that takes that lead next, under a fresh `offer` the viewer echoes, and the first viewer takes its copy down.
Only the copy of the latest offer answers the ask."""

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
KINDS = ["status", "hud", "notify", "context", "layout", "lead.report", "pending.snapshot", "job.token", "offer.id"]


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
        assert find_session(tree, sid).get(live.vocabulary.backed_key) is True
        return True

    live.wait_tree(backed)
    return sid


def _left(live: Ctl, sid: str) -> dict:
    return next(s for s in find_session(live.tree(), sid)["surfaces"] if s["kind"] == "left")


def _daemon(live: Ctl, sid: str) -> str:
    listing = assert_ok(live.request(live.vocabulary.command("live.list")))
    entries = listing[live.vocabulary.result_key]["entries"]
    return next(row["daemon"] for row in entries if row.get("sessionID") == sid and row.get("pane") == "left")


def _leading_viewer(live: Ctl, sid: str, pane: str, fenced: bool = True):
    stream = live.stream(live.vocabulary.command("live.present"), sid)
    assert stream.reply.ok, stream.reply.raw
    stream.send(
        {"kind": "hello", "gen": 0, "rev": 0, "hello": {"version": PRESENTATION_VERSION, "kinds": KINDS, "mode": "mirror"}}
    )
    gen = wait_frame(stream.read, "hello", stream.send)["gen"]
    wait_frame(stream.read, "snapshot", stream.send)
    stream.send({"kind": "lead.report", "gen": gen, "rev": 1, "lead": {"leaders": [pane]}})
    if fenced:
        # the origin reads a stream's frames in order: the ack comes after it took the report
        stream.send({"kind": "ping", "gen": gen, "rev": 2})
        wait_frame(stream.read, "ack", stream.send)
    return stream, gen


def _answer(stream, gen: int, ask: dict) -> None:
    body = {"id": ask["id"], "owner": ask["owner"], "offer": ask["offer"], "button": "yes"}
    stream.send({"kind": "ask.resolve", "gen": gen, "rev": 3, "ask": body})


@pytest.mark.covers("live.present", "ask.open", "ask.result", streams=("live.present",))
def test_an_open_ask_moves_to_the_viewer_that_takes_its_panes_lead(live):
    sid = _live_session(live)
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    with live.vocabulary.leading_client(live.instance, endpoint, _daemon(live, sid)):
        live.wait_tree(lambda tree: _left(live, sid).get("lead") == "follower")
        pane = _left(live, sid)["paneID"]
        first, first_gen = _leading_viewer(live, sid, pane)
        with first:
            ask_id = assert_ok(
                live.request("ask.open", sid, title="Proceed?", buttons=[{"id": "yes", "label": "Yes"}])
            )["id"]
            handed = wait_frame(first.read, "ask.request", first.send)["ask"]
            assert handed["id"] == ask_id and "offer" in handed, handed

            # the moved ask comes before any fence this stream could send
            second, second_gen = _leading_viewer(live, sid, pane, fenced=False)
            with second:
                moved = wait_frame(second.read, "ask.request", second.send)["ask"]
                assert moved["id"] == ask_id and moved["offer"] != handed["offer"], (handed, moved)
                dismissed = wait_frame(first.read, "ask.dismiss", first.send)["ask"]
                assert dismissed == {"id": ask_id, "owner": handed["owner"], "offer": handed["offer"]}

                _answer(first, first_gen, handed)
                # the origin reads a stream's frames in order: the ack comes after it took the stale answer
                first.send({"kind": "ping", "gen": first_gen, "rev": 4})
                wait_frame(first.read, "ack", first.send)
                assert assert_ok(live.request("ask.result", ask_id))["ask"] == {"result": "pending"}
                _answer(second, second_gen, moved)

                def answered(_tree):
                    assert assert_ok(live.request("ask.result", ask_id))["ask"]["result"] == "answered"
                    return True

                live.wait_tree(answered)
    assert_ok(live.request("session.close", sid))
