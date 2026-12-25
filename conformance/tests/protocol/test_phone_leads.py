"""Phones on the presentation stream (upstream's #1179, #1186, #1250 and #1251): a hello that names a device gives the
panes that viewer leads a `device`, a viewer that lists `asks.only` takes asks but no overlay and no pick, and the look
of the terminals goes out only to a viewer that lists `appearance`."""

from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import show_another, ssh_bound_request
from agterm_conformance.wait import frames_before_context, wait_frame

pytestmark = [
    pytest.mark.since("0.46.0"),
    pytest.mark.requires(
        "live-sessions",
        "live-any-shell",
        any=True,
        reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
    ),
]

PRESENTATION_VERSION = 1
OVER_SSH = 30.0
KINDS = ["status", "context", "layout", "lead.report", "pending.snapshot", "offer.id", "ended"]
PHONE_KINDS = [*KINDS, "asks.only", "appearance"]
PRESENTER_KINDS = [*KINDS, "lead.device", "job.token", "pick.request", "pick.resolve", "pick.rejected", "pick.dismiss"]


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


@pytest.mark.requires("desktop-origin", reason="a headless origin has no window to keep an overlay or a pick in")
@pytest.mark.covers("live.present", "ask.open", "pick.open", "session.overlay.open", streams=("live.present",))
def test_a_viewer_that_takes_only_asks_gets_the_ask_and_no_overlay_or_pick(live):
    with _followed_session(live) as (sid, pane):
        phone, gen, _ = _viewer(live, sid, PHONE_KINDS, device="iphone")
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
