"""Open work follows the pane lead (upstream's #1023): an ask or a pick already handed to the viewer leading its pane
moves to the viewer that takes that lead next, under a fresh `offer`, and comes back home when this machine takes the
lead. The previous holder takes its copy down, and only the copy of the latest offer answers."""

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.wait import DEFAULT_TIMEOUT, wait_frame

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



def _frames(viewer, *kinds: str, timeout: float = DEFAULT_TIMEOUT) -> dict:
    """The next frame of each of `kinds`, in any order; pings are acked on the way, other frames skipped."""
    deadline = clock.monotonic() + timeout
    got: dict = {}
    while missing := set(kinds) - got.keys():
        remaining = deadline - clock.monotonic()
        assert remaining > 0, f"no {sorted(missing)} frames within {timeout}s"
        frame = viewer.read(remaining)
        if frame.get("kind") == "ping":
            viewer.send({"kind": "ack", "gen": frame["gen"], "rev": 0})
        elif frame.get("kind") in missing:
            got[frame["kind"]] = frame
    return got


def _live_session(live: Ctl) -> str:
    sid = assert_ok(live.request("session.new"))["id"]
    live.wait_mounted(sid, "left")

    def backed(tree):
        assert find_session(tree, sid).get(live.vocabulary.backed_key) is True
        return True

    live.wait_tree(backed)

    def own_client_leads(tree):
        """The pane's own client has attached: a claim made before that attach loses the lead to it."""
        left = next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "left")
        assert left.get("lead") == "leader", f"lead {left.get('lead')!r}"
        return True

    live.wait_tree(own_client_leads)
    return sid


def _left(live: Ctl, sid: str) -> dict:
    return next(s for s in find_session(live.tree(), sid)["surfaces"] if s["kind"] == "left")


def _daemon(live: Ctl, sid: str) -> str:
    listing = assert_ok(live.request(live.vocabulary.command("live.list")))
    entries = listing[live.vocabulary.result_key]["entries"]
    return next(row["daemon"] for row in entries if row.get("sessionID") == sid and row.get("pane") == "left")


def _leading_viewer(live: Ctl, sid: str, pane: str, fenced: bool = True, kinds: list[str] = KINDS):
    stream = live.stream(live.vocabulary.command("live.present"), sid)
    assert stream.reply.ok, stream.reply.raw
    stream.send(
        {"kind": "hello", "gen": 0, "rev": 0, "hello": {"version": PRESENTATION_VERSION, "kinds": kinds, "mode": "mirror"}}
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
                assert dismissed == {"id": ask_id, "owner": handed["owner"]}, dismissed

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


PICK_KINDS = [*KINDS, "pick.request", "pick.resolve", "pick.rejected", "pick.dismiss"]
ITEMS = [{"id": "a", "label": "Alpha"}, {"id": "b", "label": "Beta"}]


def _pick_answer(stream, gen: int, pick: dict) -> None:
    body = {"id": pick["id"], "owner": pick["owner"], "offer": pick["offer"], "item": "b"}
    stream.send({"kind": "pick.resolve", "gen": gen, "rev": 3, "pick": body})


@pytest.mark.covers("live.present", "pick.open", "pick.result", streams=("live.present",))
def test_an_open_pick_moves_to_the_viewer_that_takes_its_panes_lead(live):
    sid = _live_session(live)
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    with live.vocabulary.leading_client(live.instance, endpoint, _daemon(live, sid)):
        live.wait_tree(lambda tree: _left(live, sid).get("lead") == "follower")
        pane = _left(live, sid)["paneID"]
        first, first_gen = _leading_viewer(live, sid, pane, kinds=PICK_KINDS)
        with first:
            pick_id = assert_ok(live.request("pick.open", sid, items=ITEMS))["id"]
            handed = wait_frame(first.read, "pick.request", first.send)["pick"]
            assert handed["id"] == pick_id and "offer" in handed, handed

            second, second_gen = _leading_viewer(live, sid, pane, fenced=False, kinds=PICK_KINDS)
            with second:
                moved = wait_frame(second.read, "pick.request", second.send)["pick"]
                assert moved["id"] == pick_id and moved["offer"] != handed["offer"], (handed, moved)
                dismissed = wait_frame(first.read, "pick.dismiss", first.send)["pick"]
                assert dismissed == {"id": pick_id, "owner": handed["owner"]}, dismissed

                _pick_answer(first, first_gen, handed)
                first.send({"kind": "ping", "gen": first_gen, "rev": 4})
                wait_frame(first.read, "ack", first.send)
                assert assert_ok(live.request("pick.result", pick_id))["pick"] == {"result": "pending"}
                _pick_answer(second, second_gen, moved)

                def picked(_tree):
                    assert assert_ok(live.request("pick.result", pick_id))["pick"].get("id") == "b"
                    return True

                live.wait_tree(picked)
    assert_ok(live.request("session.close", sid))


@pytest.mark.covers("live.present", "session.lead", "ask.open", "ask.cancel", "pick.open", "pick.cancel",
                    "field:tree.session.ask", "field:tree.session.pick", streams=("live.present",))
def test_open_work_comes_home_when_this_machine_takes_its_panes_lead(live):
    """A terminal ask and a pick handed to the viewer leading their pane come back into this machine's window when it
    takes the lead: the viewer takes its copies down, and its late answers settle nothing."""
    sid = _live_session(live)
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    with live.vocabulary.leading_client(live.instance, endpoint, _daemon(live, sid)):
        live.wait_tree(lambda tree: _left(live, sid).get("lead") == "follower")
        pane = _left(live, sid)["paneID"]
        viewer, gen = _leading_viewer(live, sid, pane, kinds=PICK_KINDS)
        with viewer:
            buttons = [{"id": "yes", "label": "Yes"}]
            ask_id = assert_ok(live.request("ask.open", sid, title="Proceed?", style="terminal", buttons=buttons))["id"]
            ask = wait_frame(viewer.read, "ask.request", viewer.send)["ask"]
            pick_id = assert_ok(live.request("pick.open", sid, items=ITEMS))["id"]
            pick = wait_frame(viewer.read, "pick.request", viewer.send)["pick"]
            assert find_session(live.tree(), sid)["ask"].get("remote") is True
            assert find_session(live.tree(), sid)["pick"] == {"id": pick_id, "remote": True}

            assert_ok(live.request("session.lead", sid))
            live.wait_tree(lambda tree: _left(live, sid).get("lead") == "leader")
            dismissed = _frames(viewer, "ask.dismiss", "pick.dismiss")
            assert (dismissed["ask.dismiss"]["ask"]["id"], dismissed["pick.dismiss"]["pick"]["id"]) == (ask_id, pick_id)

            def home(tree):
                node = find_session(tree, sid)
                assert node.get("ask", {}).get("id") == ask_id and "remote" not in node["ask"], node.get("ask")
                assert node.get("pick") == {"id": pick_id}, node.get("pick")
                return True

            live.wait_tree(home)
            assert live.tree()["tree"]["pickPending"] == pick_id

            _answer(viewer, gen, ask)
            _pick_answer(viewer, gen, pick)
            viewer.send({"kind": "ping", "gen": gen, "rev": 4})
            wait_frame(viewer.read, "ack", viewer.send)
            assert assert_ok(live.request("ask.result", ask_id))["ask"] == {"result": "pending"}
            assert assert_ok(live.request("pick.result", pick_id))["pick"] == {"result": "pending"}
            assert_ok(live.request("ask.cancel", ask_id))
            assert_ok(live.request("pick.cancel", pick_id))
    assert_ok(live.request("session.close", sid))
