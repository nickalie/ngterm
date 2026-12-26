"""Phones on the presentation stream (upstream's #1179, #1186, #1250 and #1251): a hello that names a device gives the
panes that viewer leads a `device`, a viewer that lists `asks.only` takes asks but no overlay and no pick, and the look
of the terminals goes out only to a viewer that lists `appearance`."""

import base64
import json
from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import headless_program, launch_headless, show_another, ssh_bound_request
from agterm_conformance.wait import frames_before_context, wait_frame

pytestmark = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)

PRESENTATION_VERSION = 1
OVER_SSH = 30.0
KINDS = ["status", "context", "layout", "lead.report", "pending.snapshot", "offer.id", "ended"]
PHONE_KINDS = [*KINDS, "asks.only", "appearance"]
PICK_KINDS = ["job.token", "pick.request", "pick.resolve", "pick.rejected", "pick.dismiss"]
# only `asks.only` keeps a pick from this phone
PICKING_PHONE_KINDS = [*PHONE_KINDS, *PICK_KINDS]
YES = [{"id": "yes", "label": "Yes"}]
ITEMS = [{"id": "a", "label": "Alpha"}]
PRESENTER_KINDS = [*KINDS, "lead.device", *PICK_KINDS]


def _instance(adapter, **settings: Any) -> Iterator[Ctl]:
    instance = adapter.launch(settings={"restoreMode": "live", **settings})
    try:
        yield Ctl(instance)
    finally:
        adapter.stop(instance)


@pytest.fixture(scope="module")
def live(adapter):
    yield from _instance(adapter)


@pytest.fixture(scope="module")
def themed(adapter):
    yield from _instance(adapter, phonesUseTheme=True)


def _left(tree: dict[str, Any], sid: str) -> dict[str, Any]:
    return next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "left")


def _daemon(live: Ctl, sid: str) -> str:
    listing = assert_ok(live.request(live.vocabulary.command("live.list")))
    entries = listing[live.vocabulary.result_key]["entries"]
    return next(row["daemon"] for row in entries if row.get("sessionID") == sid and row.get("pane") == "left")


@contextmanager
def _followed_session(live: Ctl) -> Iterator[tuple[str, str]]:
    """A session whose left pane another client leads, and the identity of that pane."""
    sid = assert_ok(live.request("session.new"))["id"]
    live.wait_mounted(sid, "left")
    live.wait_tree(lambda tree: find_session(tree, sid).get(live.vocabulary.backed_key) is True)
    live.wait_own_lead(sid, "left")
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    with live.vocabulary.leading_client(live.instance, endpoint, _daemon(live, sid)):
        live.wait_tree(lambda tree: _left(tree, sid).get("lead") == "follower")
        yield sid, _left(live.tree(), sid)["paneID"]
    assert_ok(live.request("session.close", sid))


def _viewer(live: Ctl, sid: str, kinds: list[str], device: str | None = None):
    """A mirror's stream, the generation of its frames and its snapshot."""
    stream = live.stream(live.vocabulary.command("live.present"), sid)
    assert stream.reply.ok, stream.reply.raw
    hello = {"version": PRESENTATION_VERSION, "kinds": kinds, "mode": "mirror"}
    if device is not None:
        hello["device"] = device
    stream.send({"kind": "hello", "gen": 0, "rev": 0, "hello": hello})
    gen = wait_frame(stream.read, "hello", stream.send)["gen"]
    return stream, gen, wait_frame(stream.read, "snapshot", stream.send)["snapshot"]


def _report(stream, gen: int, leaders: list[str]) -> None:
    stream.send({"kind": "lead.report", "gen": gen, "rev": 1, "lead": {"leaders": leaders}})
    # the origin reads a stream's frames in order: the ack comes after it took the report
    stream.send({"kind": "ping", "gen": gen, "rev": 2})
    wait_frame(stream.read, "ack", stream.send)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("live.present", streams=("live.present",))
def test_a_pane_that_a_phone_leads_names_the_phone(live):
    with _followed_session(live) as (sid, pane):
        watcher, _, snapshot = _viewer(live, sid, PRESENTER_KINDS)
        with watcher:
            assert "leadDevices" not in snapshot, snapshot
            phone, gen, phone_snapshot = _viewer(live, sid, PHONE_KINDS, device="iphone")
            with phone:
                assert "leadDevices" not in phone_snapshot, phone_snapshot
                _report(phone, gen, [pane])
                assert _left(live.tree(), sid)["device"] == "iphone"
                named = wait_frame(watcher.read, "lead.device", watcher.send)["devices"]
                assert named == {"panes": {pane: "iphone"}}, named
                # a viewer that joins later gets the map in its snapshot
                late, _, snapshot = _viewer(live, sid, PRESENTER_KINDS)
                with late:
                    assert snapshot["leadDevices"] == {"panes": {pane: "iphone"}}, snapshot
            gone = wait_frame(watcher.read, "lead.device", watcher.send)["devices"]
            assert gone == {"panes": {}}, gone
            live.wait_tree(lambda tree: "device" not in _left(tree, sid))
            desktop, gen, _ = _viewer(live, sid, KINDS)
            with desktop:
                _report(desktop, gen, [pane])
                assert "device" not in _left(live.tree(), sid)


@pytest.mark.since("0.46.0")
@pytest.mark.parametrize("device", ["toaster", "iPhone", ""])
@pytest.mark.covers("live.present", streams=("live.present",))
def test_a_leader_with_an_unknown_device_name_leads_with_no_name(live, device):
    with _followed_session(live) as (sid, pane):
        watcher, _, _ = _viewer(live, sid, PRESENTER_KINDS)
        phone, gen, _ = _viewer(live, sid, PHONE_KINDS, device=device)
        with watcher, phone:
            _report(phone, gen, [pane])
            assert "device" not in _left(live.tree(), sid)
            ask_id = assert_ok(live.request("ask.open", sid, title="Proceed?", buttons=YES))["id"]
            assert wait_frame(phone.read, "ask.request", phone.send)["ask"]["id"] == ask_id, "the viewer leads"
            assert_ok(live.request("ask.cancel", ask_id))
            assert_ok(live.request("session.context", sid, mode="set", text="after the report"))
            frames = frames_before_context(watcher, "after the report")
            assert "lead.device" not in {frame["kind"] for frame in frames}, frames


@pytest.mark.since("0.46.0")
@pytest.mark.requires("desktop-origin", reason="the phone's stream and the other client reach the origin app itself")
@pytest.mark.requires("posix-command-line", reason="the remote origin's sshd is POSIX only")
@pytest.mark.covers("live.present", streams=("live.present",))
def test_an_attached_row_names_the_phone_that_leads_its_pane_at_the_origin(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    show_another(origin, sid)
    local = assert_ok(ssh_bound_request(remote_viewer, "live.attach", sid, host=remote_origin.host))["id"]
    remote_viewer.wait_tree(lambda tree: _left(tree, local).get("lead") == "leader", timeout=OVER_SSH)
    endpoint = assert_ok(origin.request(origin.vocabulary.command("live.tree")))["remote"]["endpoint"]
    pane = _left(origin.tree(), sid)["paneID"]
    with origin.vocabulary.leading_client(origin.instance, endpoint, _daemon(origin, sid)):
        remote_viewer.wait_tree(lambda tree: _left(tree, local).get("lead") == "follower", timeout=OVER_SSH)
        phone, gen, _ = _viewer(origin, sid, PHONE_KINDS, device="iphone")
        with phone:
            _report(phone, gen, [pane])
            remote_viewer.wait_tree(lambda tree: _left(tree, local).get("device") == "iphone", timeout=OVER_SSH)
        remote_viewer.wait_tree(lambda tree: "device" not in _left(tree, local), timeout=OVER_SSH)
    assert_ok(remote_viewer.request("session.close", local))
    assert_ok(origin.request("session.close", sid))


@pytest.mark.since("0.46.0")
@pytest.mark.requires("desktop-origin", reason="a headless origin has no window to keep an overlay or a pick in")
@pytest.mark.covers("live.present", "ask.open", "pick.open", "session.overlay.open", streams=("live.present",))
def test_a_viewer_that_takes_only_asks_gets_the_ask_and_no_overlay_or_pick(live):
    with _followed_session(live) as (sid, pane):
        phone, gen, _ = _viewer(live, sid, PICKING_PHONE_KINDS, device="iphone")
        with phone:
            _report(phone, gen, [pane])
            assert "remote" not in _left(live.tree(), sid)
            assert_ok(live.request("session.overlay.open", sid, command="sleep 30"))
            assert find_session(live.tree(), sid)["overlay"] is True
            pick_id = assert_ok(live.request("pick.open", sid, items=[{"id": "a", "label": "Alpha"}]))["id"]
            ask_id = assert_ok(
                live.request("ask.open", sid, title="Proceed?", buttons=[{"id": "yes", "label": "Yes"}])
            )["id"]
            assert_ok(live.request("session.context", sid, mode="set", text="after the work"))
            frames = frames_before_context(phone, "after the work")
            assert [frame["ask"]["id"] for frame in frames if frame["kind"] == "ask.request"] == [ask_id], frames
            assert not {"overlay.request", "pick.request"} & {frame["kind"] for frame in frames}, frames
            assert_ok(live.request("ask.cancel", ask_id))
            assert_ok(live.request("pick.cancel", pick_id))
            assert_ok(live.request("session.overlay.close", sid))


def _ask_frames(stream, live: Ctl, sid: str, fence: str) -> list[dict[str, Any]]:
    """The ask frames that `stream` got before a context that the origin sends now."""
    assert_ok(live.request("session.context", sid, mode="set", text=fence))
    return [frame for frame in frames_before_context(stream, fence) if frame["kind"].startswith("ask.")]


@pytest.mark.since("0.46.0")
@pytest.mark.requires("desktop-origin", reason="a headless origin has no window for an ask to come home to")
@pytest.mark.covers("live.present", "ask.open", "ask.result", "pick.open", "field:tree.session.ask",
                    "field:tree.session.pick", streams=("live.present",))
def test_an_open_ask_moves_to_the_phone_and_comes_home_when_its_link_breaks_and_an_open_pick_stays(live):
    with _followed_session(live) as (sid, pane):
        ask_id = assert_ok(live.request("ask.open", sid, title="Proceed?", style="terminal", buttons=YES))["id"]
        pick_id = assert_ok(live.request("pick.open", sid, items=ITEMS))["id"]
        assert "remote" not in find_session(live.tree(), sid)["ask"]
        offers = []
        for turn in range(2):
            phone, gen, _ = _viewer(live, sid, PICKING_PHONE_KINDS, device="iphone")
            with phone:
                phone.send({"kind": "lead.report", "gen": gen, "rev": 1, "lead": {"leaders": [pane]}})
                asked = wait_frame(phone.read, "ask.request", phone.send)["ask"]
                assert asked["id"] == ask_id, asked
                offers.append(asked["offer"])
                assert _ask_frames(phone, live, sid, f"after the ask {turn}") == [], "the phone gets the ask one time"
                session = find_session(live.tree(), sid)
                assert session["ask"].get("remote") is True and session["pick"] == {"id": pick_id}, session
            live.wait_tree(lambda tree: "remote" not in find_session(tree, sid)["ask"])
            assert assert_ok(live.request("ask.result", ask_id))["ask"] == {"result": "pending"}
            assert find_session(live.tree(), sid)["pick"] == {"id": pick_id}
        assert offers[0] != offers[1], offers
        assert_ok(live.request("ask.cancel", ask_id))
        assert_ok(live.request("pick.cancel", pick_id))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("live.present", "ask.open", "ask.result", streams=("live.present",))
def test_an_ask_moves_between_two_phones_and_only_the_one_that_holds_it_answers(live):
    with _followed_session(live) as (sid, pane):
        first, first_gen, _ = _viewer(live, sid, PHONE_KINDS, device="iphone")
        with first:
            _report(first, first_gen, [pane])
            ask_id = assert_ok(live.request("ask.open", sid, title="Proceed?", buttons=YES))["id"]
            handed = wait_frame(first.read, "ask.request", first.send)["ask"]
            second, second_gen, _ = _viewer(live, sid, PHONE_KINDS)
            with second:
                second.send({"kind": "lead.report", "gen": second_gen, "rev": 1, "lead": {"leaders": [pane]}})
                moved = wait_frame(second.read, "ask.request", second.send)["ask"]
                assert moved["id"] == ask_id and moved["offer"] != handed["offer"], (handed, moved)
                wait_frame(first.read, "ask.dismiss", first.send)
                live.wait_tree(lambda tree: "device" not in _left(tree, sid))
                for phone, gen, ask in ((first, first_gen, handed), (second, second_gen, moved)):
                    assert assert_ok(live.request("ask.result", ask_id))["ask"] == {"result": "pending"}
                    answer = {"id": ask_id, "owner": ask["owner"], "offer": ask["offer"], "button": "yes"}
                    phone.send({"kind": "ask.resolve", "gen": gen, "rev": 3, "ask": answer})
                    phone.send({"kind": "ping", "gen": gen, "rev": 4})
                    wait_frame(phone.read, "ack", phone.send)
                live.wait_response("ask.result", ask_id, lambda reply: assert_ok(reply)["ask"]["result"] == "answered")
            live.wait_tree(lambda tree: _left(tree, sid).get("device") == "iphone")


PAGE_KINDS = ["page.request", "page.rejected", "page.close", "page.closed", "page.command", "page.state"]
PAGE_PHONE_KINDS = [*PHONE_KINDS, *PAGE_KINDS]
PAGE_URL = "https://example.com/"


def _open_page(ctl: Ctl, sid: str) -> str:
    return assert_ok(ctl.request("session.overlay.open", sid, url=PAGE_URL))["pageID"]


def _page_outcome(ctl: Ctl, page: str) -> str:
    return assert_ok(ctl.request("session.overlay.result", page=page))["pageOutcome"]["outcome"]


def _page_requests(stream, ctl: Ctl, sid: str, fence: str) -> list[str]:
    """The pages that `stream` was given before a context that the origin sends now."""
    assert_ok(ctl.request("session.context", sid, mode="set", text=fence))
    return [frame["page"]["page"] for frame in frames_before_context(stream, fence) if frame["kind"] == "page.request"]


def _lose_page(phone, gen: int, request: dict[str, Any]) -> None:
    lost = {"page": request["page"], "offer": request["offer"], "reason": "channel-lost"}
    phone.send({"kind": "page.closed", "gen": gen, "rev": 3, "page": lost})


@pytest.mark.since("0.47.0")
@pytest.mark.covers("live.present", "session.overlay.open", "session.overlay.result",
                    "field:tree.session.remoteOverlays", "field:tree.session.htmlOverlays", streams=("live.present",))
def test_an_open_page_moves_to_the_phone_that_takes_the_lead_and_outlives_it(live):
    with _followed_session(live) as (sid, pane):
        page = _open_page(live, sid)
        assert "remoteOverlays" not in find_session(live.tree(), sid)
        phone, gen, _ = _viewer(live, sid, PAGE_PHONE_KINDS, device="iphone")
        with phone:
            _report(phone, gen, [pane])
            live.wait_tree(
                lambda tree: find_session(tree, sid).get("remoteOverlays") == [{"pageID": page, "device": "iphone"}]
            )
            assert _page_outcome(live, page) == "pending"
        live.wait_tree(lambda tree: "device" not in (find_session(tree, sid).get("remoteOverlays") or [{}])[0])
        assert [shown["id"] for shown in find_session(live.tree(), sid)["htmlOverlays"]] == [page]
        assert _page_outcome(live, page) == "pending", "a page that blocks its caller stays open"
        assert_ok(live.request("session.overlay.close", sid))
        live.wait_tree(lambda tree: "htmlOverlays" not in find_session(tree, sid))
        assert _page_outcome(live, page) == "dismissed"


@pytest.mark.since("0.47.0")
@pytest.mark.covers("live.present", "session.overlay.open", "session.overlay.result",
                    "field:tree.session.remoteOverlays", "field:tree.session.htmlOverlays", streams=("live.present",))
def test_a_page_comes_home_from_the_phone_when_this_machine_leads_again(live):
    sid = assert_ok(live.request("session.new"))["id"]
    live.wait_mounted(sid, "left")
    live.wait_tree(lambda tree: find_session(tree, sid).get(live.vocabulary.backed_key) is True)
    live.wait_own_lead(sid, "left")
    pane = _left(live.tree(), sid)["paneID"]
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    phone, gen, _ = _viewer(live, sid, PAGE_PHONE_KINDS, device="iphone")
    with phone:
        with live.vocabulary.leading_client(live.instance, endpoint, _daemon(live, sid)):
            live.wait_tree(lambda tree: _left(tree, sid).get("lead") == "follower")
            _report(phone, gen, [pane])
            page = _open_page(live, sid)
            assert wait_frame(phone.read, "page.request", phone.send)["page"]["page"] == page
        live.wait_own_lead(sid, "left")
        assert wait_frame(phone.read, "page.close", phone.send)["page"]["page"] == page
        live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))
        [shown] = find_session(live.tree(), sid)["htmlOverlays"]
        assert shown["id"] == page and "remote" not in shown, shown
        assert _page_outcome(live, page) == "pending"
    assert_ok(live.request("session.close", sid))


@pytest.mark.since("0.47.0")
@pytest.mark.covers("live.present", "session.overlay.open", "session.overlay.result",
                    "field:tree.session.remoteOverlays", streams=("live.present",))
def test_a_page_that_the_phone_loses_two_times_before_it_loads_ends(live):
    with _followed_session(live) as (sid, pane):
        phone, gen, _ = _viewer(live, sid, PAGE_PHONE_KINDS, device="android")
        with phone:
            _report(phone, gen, [pane])
            page = _open_page(live, sid)
            first = wait_frame(phone.read, "page.request", phone.send)["page"]
            assert first["page"] == page, first
            assert find_session(live.tree(), sid)["remoteOverlays"] == [{"pageID": page, "device": "android"}]
            _lose_page(phone, gen, first)
            again = wait_frame(phone.read, "page.request", phone.send)["page"]
            assert again["page"] == page and again["offer"] != first["offer"], (first, again)
            assert _page_outcome(live, page) == "pending"
            _lose_page(phone, gen, again)
            live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))
            assert _page_outcome(live, page) == "dismissed"


@pytest.mark.since("0.47.0")
@pytest.mark.covers("live.present", "session.overlay.open", "field:tree.session.htmlOverlays",
                    streams=("live.present",))
def test_a_phone_without_the_page_kinds_gets_no_page(live):
    with _followed_session(live) as (sid, pane):
        before = _open_page(live, sid)
        phone, gen, _ = _viewer(live, sid, PHONE_KINDS, device="iphone")
        with phone:
            _report(phone, gen, [pane])
            assert _page_requests(phone, live, sid, "after the lead") == []
            assert_ok(live.request("session.overlay.close", sid))
            after = _open_page(live, sid)
            assert _page_requests(phone, live, sid, "after the page") == []
            session = find_session(live.tree(), sid)
            assert [shown["id"] for shown in session["htmlOverlays"]] == [after] and after != before, session
            assert "remoteOverlays" not in session, session
            assert_ok(live.request("session.overlay.close", sid))


@pytest.fixture(scope="module")
def headless(adapter):
    program = headless_program(adapter)
    if program is None:
        pytest.skip("the stage has no ngterm-headless")
    instance = launch_headless(adapter, program)
    try:
        yield Ctl(instance)
    finally:
        adapter.stop(instance)


@pytest.mark.since("0.46.0")
@pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell")
@pytest.mark.covers("live.present", "ask.open", "pick.open", "session.overlay.open", streams=("live.present",))
def test_a_headless_origin_gives_the_overlay_and_the_pick_to_the_desktop_behind_the_phone(headless):
    sid = assert_ok(headless.request("session.new"))["id"]
    headless.wait_mounted(sid, "left")
    pane = _left(headless.tree(), sid)["paneID"]
    desktop, desktop_gen, _ = _viewer(headless, sid, PRESENTER_KINDS)
    phone, gen, _ = _viewer(headless, sid, PHONE_KINDS, device="iphone")
    with desktop, phone:
        _report(desktop, desktop_gen, [pane])
        _report(phone, gen, [pane])
        assert_ok(headless.request("session.overlay.open", sid, command="sleep 30"))
        pick_id = assert_ok(headless.request("pick.open", sid, items=ITEMS))["id"]
        ask_id = assert_ok(headless.request("ask.open", sid, title="Proceed?", buttons=YES))["id"]
        assert_ok(headless.request("session.context", sid, mode="set", text="after the work"))
        got = [
            {frame["kind"] for frame in frames_before_context(stream, "after the work")}
            & {"overlay.request", "pick.request", "ask.request"}
            for stream in (desktop, phone)
        ]
        assert got == [{"overlay.request", "pick.request"}, {"ask.request"}], got
        phone.close()
        # work already open comes in a pending batch
        batch = base64.b64decode(wait_frame(desktop.read, "pending.chunk", desktop.send)["pending"]["data"])
        assert [(frame["kind"], frame["ask"]["id"]) for frame in json.loads(batch)] == [("ask.request", ask_id)], batch
        assert_ok(headless.request("ask.cancel", ask_id))
        assert_ok(headless.request("pick.cancel", pick_id))
    assert_ok(headless.request("session.close", sid))


@pytest.mark.since("0.47.0")
@pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell")
@pytest.mark.covers("live.present", "session.overlay.open", "session.overlay.result",
                    "field:tree.session.remoteOverlays", streams=("live.present",))
def test_a_headless_origin_moves_a_page_from_the_desktop_to_the_phone_and_holds_it(headless):
    sid = assert_ok(headless.request("session.new"))["id"]
    headless.wait_mounted(sid, "left")
    pane = _left(headless.tree(), sid)["paneID"]
    desktop, desktop_gen, _ = _viewer(headless, sid, [*PRESENTER_KINDS, *PAGE_KINDS])
    phone, gen, _ = _viewer(headless, sid, PAGE_PHONE_KINDS, device="iphone")
    with desktop, phone:
        _report(desktop, desktop_gen, [pane])
        page = _open_page(headless, sid)
        assert wait_frame(desktop.read, "page.request", desktop.send)["page"]["page"] == page
        _report(phone, gen, [pane])
        assert wait_frame(desktop.read, "page.close", desktop.send)["page"]["page"] == page
        assert find_session(headless.tree(), sid)["remoteOverlays"] == [{"pageID": page, "device": "iphone"}]
        desktop.close()
        phone.close()
        headless.wait_tree(
            lambda tree: find_session(tree, sid).get("remoteOverlays") == [{"pageID": page, "parked": True}]
        )
        assert _page_outcome(headless, page) == "pending"
        assert_ok(headless.request("session.overlay.close", sid))
    assert_ok(headless.request("session.close", sid))


@pytest.mark.since("0.47.2")
@pytest.mark.requires("desktop-origin", reason="a headless origin draws no terminal, so it has no look to send")
@pytest.mark.covers("live.present", streams=("live.present",))
def test_the_look_goes_only_to_a_viewer_that_lists_it_and_only_with_the_switch_on(live, themed):
    sid = assert_ok(themed.request("session.new"))["id"]
    phone, _, snapshot = _viewer(themed, sid, PHONE_KINDS, device="iphone")
    with phone:
        look = snapshot["appearance"]
        assert look["background"].startswith("#") and look["foreground"].startswith("#"), look
        assert len(look["palette"]) == 16 and look["cursorStyle"], look
    desktop, _, snapshot = _viewer(themed, sid, KINDS)
    with desktop:
        assert "appearance" not in snapshot, snapshot
    assert_ok(themed.request("session.close", sid))

    sid = assert_ok(live.request("session.new"))["id"]
    phone, _, snapshot = _viewer(live, sid, PHONE_KINDS, device="iphone")
    with phone:
        assert snapshot["appearance"] == {"palette": []}, snapshot
    assert_ok(live.request("session.close", sid))


@pytest.mark.since("0.47.2")
@pytest.mark.requires("desktop-origin", reason="a headless origin draws no terminal, so it has no look to send")
@pytest.mark.covers("live.present", "theme.set", streams=("live.present",))
def test_a_theme_change_sends_the_look_one_time_and_only_to_the_phone(themed):
    sid = assert_ok(themed.request("session.new"))["id"]
    phone, _, _ = _viewer(themed, sid, PHONE_KINDS, device="iphone")
    desktop, _, _ = _viewer(themed, sid, PRESENTER_KINDS)
    with phone, desktop:
        assert_ok(themed.request("theme.set", name="Dracula"))
        first = wait_frame(phone.read, "appearance", phone.send)["appearance"]
        assert_ok(themed.request("theme.set", name="Dracula"))
        assert_ok(themed.request("theme.set", name="Nord"))
        # a second frame for the theme that did not change would come first
        second = wait_frame(phone.read, "appearance", phone.send)["appearance"]
        assert first["background"] != second["background"], (first, second)
        assert_ok(themed.request("session.context", sid, mode="set", text="after the themes"))
        for stream in (phone, desktop):
            frames = frames_before_context(stream, "after the themes")
            assert "appearance" not in {frame["kind"] for frame in frames}, frames
    assert_ok(themed.request("session.close", sid))


test_an_open_page_moves_to_the_phone_that_takes_the_lead_and_outlives_it_below_the_level = ported_ahead(
    test_an_open_page_moves_to_the_phone_that_takes_the_lead_and_outlives_it
)
test_a_page_comes_home_from_the_phone_when_this_machine_leads_again_below_the_level = ported_ahead(
    test_a_page_comes_home_from_the_phone_when_this_machine_leads_again
)
test_a_page_that_the_phone_loses_two_times_before_it_loads_ends_below_the_level = ported_ahead(
    test_a_page_that_the_phone_loses_two_times_before_it_loads_ends
)
test_a_phone_without_the_page_kinds_gets_no_page_below_the_level = ported_ahead(
    test_a_phone_without_the_page_kinds_gets_no_page
)
test_a_headless_origin_moves_a_page_from_the_desktop_to_the_phone_and_holds_it_below_the_level = ported_ahead(
    test_a_headless_origin_moves_a_page_from_the_desktop_to_the_phone_and_holds_it
)
