"""A pane another window still holds stays alive (upstream's #1122): an older build could save one session, pane
identities included, in two windows. Closing that session, its split or its Live scratch in one window, or deleting
that window, leaves the shell, its viewers and its split's mail to the window that still holds it, open or closed; the
last holder's close ends it. Each test seeds the second window's file while no app runs, as that older build left it,
and relaunches on it."""

import copy
import json
import time
import uuid

import pytest
from agterm_conformance.client import NoResponse
from agterm_conformance.match import assert_error, assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import wait_frame, wait_until

LIVE_IN_ANY_SHELL = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
pytestmark = [LIVE_IN_ANY_SHELL]

PRESENTATION_VERSION = 1
# How long a daemon a teardown must not end is watched after it: an end is a kill at that commit.
SETTLE = 3.0
HOLDERS = ["open", "closed"]
# The last holder's close kills the daemons while the window it reopened a moment before still starts its panes: seen
# in reference-macos run 48931959549, where the split's daemon (leader 3423) ended at the close and a new one of the
# same name (leader 3720, no client, `orphan`) ran 50 ms after it until the teardown's prune. Probe 48954807259 showed
# only that a pane client still waiting for the host's reply ends with the close; an ensure it sent before still runs.
REOPENED_PANE_RECREATES_ITS_DAEMON = pytest.mark.upstream_bug(
    "reopened-pane-recreates-its-daemon-after-the-close",
    reason="upstream's finalizePaneIdentities (AppStore+Panes.swift) ends a pane with `zmx kill` and does not stop "
    "or wait for the pane's attach that is still starting; an ensure the pane sent before the kill creates the "
    "daemon again after it, either in Host.handle(ensure:) (SessionHostRuntime/Host.swift), which runs "
    "`zmx attach --detached` (zmx patch 0005) when its list read after the kill has no daemon of that name, or in "
    "the bare `zmx attach NAME` the client runs after an `existing` reply read before the kill (stock zmx creates a "
    "missing session on attach; Client.swift attachArgv), and no pane holds the new daemon",
)
# A closed holder reopens just before its close: its panes may still start, so the reference can keep a daemon.
ENDING_HOLDERS = ["open", pytest.param("closed", marks=REOPENED_PANE_RECREATES_ITS_DAEMON)]


def _rows(ctl: Ctl, sid: str) -> list[dict]:
    listing = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))
    return [row for row in listing[ctl.vocabulary.result_key]["entries"] if row.get("sessionID") == sid]


def _daemons(ctl: Ctl, sid: str, panes: tuple[str, ...]) -> dict[str, str]:
    """The daemon of each of `panes` once each runs claimed."""

    def running(_response):
        rows = {row["pane"]: row for row in _rows(ctl, sid)}
        assert all(rows.get(pane, {}).get("observation") == "running" for pane in panes), rows
        return True

    ctl.wait_response(ctl.vocabulary.command("live.list"), None, running)
    rows = {row["pane"]: row for row in _rows(ctl, sid)}
    return {pane: rows[pane]["daemon"] for pane in panes}


def _running(ctl: Ctl) -> set[str]:
    listing = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))
    return {
        row["daemon"]
        for row in listing[ctl.vocabulary.result_key]["entries"]
        if row.get("observation") == "running"
    }


def _stay(ctl: Ctl, daemons) -> None:
    """Each of `daemons` keeps running through `SETTLE`."""
    deadline = time.monotonic() + SETTLE
    while True:
        missing = set(daemons) - _running(ctl)
        assert not missing, f"ended: {sorted(missing)}"
        if time.monotonic() >= deadline:
            return
        time.sleep(0.25)


def _end(ctl: Ctl, daemons) -> None:
    ctl.wait_response(
        ctl.vocabulary.command("live.list"), None, lambda _response: not set(daemons) & _running(ctl), timeout=30
    )


def _window_tree(ctl: Ctl, window: str) -> dict:
    return assert_ok(ctl.request("tree", window=window))


def _surface(ctl: Ctl, window: str, sid: str, kind: str) -> dict:
    return next(s for s in find_session(_window_tree(ctl, window), sid)["surfaces"] if s["kind"] == kind)


def _same(a: str, b: str) -> bool:
    return uuid.UUID(a) == uuid.UUID(b)


def _copy_into(state_dir, source: str, target: str, sid: str):
    """Writes into `target`'s file a workspace holding a copy of `source`'s session `sid`, pane identities included."""

    def write():
        windows = state_dir / "windows"
        saved = json.loads((windows / f"{source.upper()}.json").read_text())
        session = next(s for w in saved["workspaces"] for s in w["sessions"] if _same(s["id"], sid))
        path = windows / f"{target.upper()}.json"
        held = json.loads(path.read_text())
        held["workspaces"].append(
            {"id": str(uuid.uuid4()).upper(), "name": "held", "sessions": [copy.deepcopy(session)]}
        )
        path.write_text(json.dumps(held))

    return write


class Shared:
    """One live session with a shown split and a Live scratch in window `first`, saved in window `second` too."""

    def __init__(self, launch, scratch: bool = False):
        ctl = launch(settings={"restoreMode": "live"})
        assert assert_ok(ctl.request("restore.mode"))["restore"]["active"] == "live"
        (self.first,) = [w["id"] for w in assert_ok(ctl.request("window.list"))["windows"]]
        self.sid = assert_ok(ctl.request("session.new", window=self.first))["id"]
        ctl.wait_mounted(self.sid, "left")
        assert_ok(ctl.request("session.split", self.sid, mode="on", window=self.first))
        ctl.wait_mounted(self.sid, "right")
        panes = ("left", "right")
        if scratch:
            assert_ok(ctl.request("session.scratch", self.sid, mode="on", window=self.first))
            ctl.wait_mounted(self.sid, "scratch")
            panes = (*panes, "scratch")
        self.daemons = _daemons(ctl, self.sid, panes)
        self.second = assert_ok(ctl.request("window.new", name="second"))["id"]
        self.ctl = launch.relaunch(ctl, between=_copy_into(ctl.instance.state_dir, self.first, self.second, self.sid))
        for window in (self.first, self.second):
            self.ctl.wait_response("tree", None, lambda r: find_session(assert_ok(r), self.sid), window=window)
        # each window's copy brings its terminals up (realized, its split's font read), clients of the same shells
        wait_until(
            lambda: all(
                find_session(_window_tree(self.ctl, window), self.sid).get("splitFontSize")
                for window in (self.first, self.second)
            )
        )
        _stay(self.ctl, self.daemons.values())

    def hold(self, holder: str) -> None:
        if holder == "closed":
            assert_ok(self.ctl.request("window.close", self.second))

    def close_last(self, holder: str) -> None:
        """The last holder closes the session: reopened first when it is closed."""
        if holder == "closed":
            assert_ok(self.ctl.request("window.select", self.second))
        assert_ok(self.ctl.request("session.close", self.sid, window=self.second))


def _subscribed(ctl: Ctl, sid: str):
    stream = ctl.stream(ctl.vocabulary.command("live.present"), sid)
    assert stream.reply.ok, stream.reply.raw
    stream.send(
        {
            "kind": "hello",
            "gen": 0,
            "rev": 0,
            "hello": {"version": PRESENTATION_VERSION, "kinds": ["status"], "mode": "mirror"},
        }
    )
    wait_frame(stream.read, "hello", stream.send)
    wait_frame(stream.read, "snapshot", stream.send)
    return stream


@pytest.mark.since("0.45.0")
@pytest.mark.parametrize("holder", ENDING_HOLDERS)
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "session.close", "window.close")
def test_closing_a_session_leaves_its_shell_to_another_window_that_holds_it(launch, holder):
    shared = Shared(launch, scratch=True)
    shared.hold(holder)

    assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.first))

    _stay(shared.ctl, shared.daemons.values())
    shared.close_last(holder)
    _end(shared.ctl, shared.daemons.values())


def _until_closed(stream) -> None:
    """Reads, acking pings, until the origin closes the stream."""
    while True:
        try:
            frame = stream.read()
        except NoResponse:
            return
        if frame.get("kind") == "ping":
            stream.send({"kind": "ack", "gen": frame["gen"], "rev": 0})


@pytest.mark.since("0.45.0")
@pytest.mark.covers("live.present", "session.close", "session.status", streams=("live.present",))
def test_a_viewer_stays_connected_until_the_last_window_holding_the_session_closes_it(launch):
    shared = Shared(launch)
    stream = _subscribed(shared.ctl, shared.sid)
    with stream:
        assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.first))

        assert_ok(shared.ctl.request("session.status", shared.sid, status="active", window=shared.second))
        assert wait_frame(stream.read, "status", stream.send)["status"]["status"] == "active"
        assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.second))
        _until_closed(stream)
    _end(shared.ctl, shared.daemons.values())


def _deliver(shared: Shared, address: str) -> None:
    receipt = assert_ok(shared.ctl.request("msg.send", body="queued", recipients=[address]))
    assert receipt["delivered"] == [address], receipt


@pytest.mark.since("0.45.0")
@pytest.mark.parametrize("holder", ENDING_HOLDERS)
@pytest.mark.covers("session.split.close", "window.close")
def test_closing_a_split_leaves_its_shell_to_another_window_that_holds_it(launch, holder):
    shared = Shared(launch)
    split = shared.daemons["right"]
    shared.hold(holder)

    assert_ok(shared.ctl.request("session.split.close", shared.sid, window=shared.first))

    _stay(shared.ctl, [split])
    shared.close_last(holder)
    _end(shared.ctl, [split])
    assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.first))
    _end(shared.ctl, shared.daemons.values())


def _pending(shared: Shared, count: int) -> None:
    def read(response):
        node = find_session(assert_ok(response), shared.sid)
        right = next(s for s in node["surfaces"] if s["kind"] == "right")
        assert right.get("pendingMessages") == count, right
        return True

    shared.ctl.wait_response("tree", None, read, window=shared.second)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.split.close", "msg.send", "field:tree.session.surfaces")
def test_closing_a_split_keeps_its_mail_for_another_window_that_holds_it(launch):
    shared = Shared(launch)
    pane = _surface(shared.ctl, shared.second, shared.sid, "right")["paneID"]
    _deliver(shared, f"{shared.sid}:{pane}")
    _pending(shared, 1)

    assert_ok(shared.ctl.request("session.split.close", shared.sid, window=shared.first))
    _stay(shared.ctl, [shared.daemons["right"]])
    _pending(shared, 1)
    assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.first))
    _stay(shared.ctl, shared.daemons.values())
    _pending(shared, 1)

    assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.second))
    _end(shared.ctl, shared.daemons.values())


def _clients(ctl: Ctl, daemons) -> dict[str, int | None]:
    rows = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]["entries"]
    return {row["daemon"]: row.get("clients") for row in rows if row["daemon"] in set(daemons)}


@pytest.mark.since("0.45.0")
@pytest.mark.covers("live.list", "session.text", "field:tree.session.realized")
def test_each_window_that_holds_a_session_shows_the_same_shells(launch):
    shared = Shared(launch)
    shown = [shared.daemons["left"], shared.daemons["right"]]

    for window in (shared.first, shared.second):
        node = find_session(_window_tree(shared.ctl, window), shared.sid)
        assert node.get("realized") and node.get(shared.ctl.vocabulary.backed_key), (window, node)
        for pane in ("left", "right"):
            text = assert_ok(shared.ctl.request("session.text", shared.sid, window=window, pane=pane))["text"]
            assert text.strip(), f"{window} {pane}: the shell's screen"
    # one terminal per window on each of the saved shells
    wait_until(lambda: _clients(shared.ctl, shown) == {daemon: 2 for daemon in shown})

    assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.first))
    one = {daemon: 1 for daemon in shown}
    wait_until(lambda: _clients(shared.ctl, shown) == one)
    # the other window's reseat can pass through one client: it must settle there, not leak or drop the attach
    deadline = time.monotonic() + SETTLE
    while time.monotonic() < deadline:
        assert _clients(shared.ctl, shown) == one
        time.sleep(0.25)
    assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.second))
    _end(shared.ctl, shared.daemons.values())


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.split.close", "session.text")
def test_each_window_reads_its_own_split_after_one_window_closes_it(launch):
    shared = Shared(launch)

    assert_ok(shared.ctl.request("session.split.close", shared.sid, window=shared.first))

    gone = shared.ctl.request("session.text", shared.sid, window=shared.first, pane="right")
    assert_error(gone, "session has no split pane")
    text = assert_ok(shared.ctl.request("session.text", shared.sid, window=shared.second, pane="right"))["text"]
    assert text.strip(), "the other window's split: the shell's screen"
    assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.second))
    assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.first))
    _end(shared.ctl, shared.daemons.values())


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.close", "session.text", "field:tree.session.realized")
def test_the_other_window_shows_the_shell_after_one_window_closes_the_session(launch):
    shared = Shared(launch)

    assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.first))
    assert_ok(shared.ctl.request("session.select", shared.sid, window=shared.second))

    # the window left holding the session attaches its panes again, as the reports of their role went with the other
    def shown() -> bool:
        node = find_session(_window_tree(shared.ctl, shared.second), shared.sid)
        assert node.get("realized") and node.get(shared.ctl.vocabulary.backed_key), node
        for pane in ("left", "right"):
            text = assert_ok(shared.ctl.request("session.text", shared.sid, window=shared.second, pane=pane))["text"]
            assert text.strip(), f"{pane}: the shell's screen"
        return True

    wait_until(shown)
    _stay(shared.ctl, shared.daemons.values())
    assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.second))
    _end(shared.ctl, shared.daemons.values())


@pytest.mark.since("0.45.0")
@pytest.mark.parametrize("holder", HOLDERS)
@pytest.mark.covers("session.scratch", "window.close")
def test_replacing_a_live_scratch_leaves_the_old_one_to_another_window_that_holds_it(launch, holder):
    shared = Shared(launch, scratch=True)
    old = shared.daemons["scratch"]
    shared.hold(holder)

    assert_ok(shared.ctl.request("session.scratch", shared.sid, mode="on", command="sleep 600", window=shared.first))

    _stay(shared.ctl, [old])
    shared.close_last(holder)
    _end(shared.ctl, [old])
    assert_ok(shared.ctl.request("session.close", shared.sid, window=shared.first))
    _end(shared.ctl, shared.daemons.values())


@pytest.mark.since("0.45.0")
@pytest.mark.parametrize("holder", ENDING_HOLDERS)
@pytest.mark.covers("window.delete", "window.close")
def test_deleting_a_window_leaves_its_shells_to_another_window_that_holds_them(launch, holder):
    shared = Shared(launch, scratch=True)
    shared.hold(holder)
    # the app quits with its last open window
    assert_ok(shared.ctl.request("window.new", name="third"))

    assert_ok(shared.ctl.request("window.delete", shared.first))

    _stay(shared.ctl, shared.daemons.values())
    shared.close_last(holder)
    _end(shared.ctl, shared.daemons.values())


test_closing_a_session_leaves_its_shell_to_another_window_that_holds_it_below_the_level = ported_ahead(
    test_closing_a_session_leaves_its_shell_to_another_window_that_holds_it
)
test_a_viewer_stays_connected_until_the_last_window_holding_the_session_closes_it_below_the_level = ported_ahead(
    test_a_viewer_stays_connected_until_the_last_window_holding_the_session_closes_it
)
test_closing_a_split_leaves_its_shell_to_another_window_that_holds_it_below_the_level = ported_ahead(
    test_closing_a_split_leaves_its_shell_to_another_window_that_holds_it
)
test_closing_a_split_keeps_its_mail_for_another_window_that_holds_it_below_the_level = ported_ahead(
    test_closing_a_split_keeps_its_mail_for_another_window_that_holds_it
)
test_each_window_that_holds_a_session_shows_the_same_shells_below_the_level = ported_ahead(
    test_each_window_that_holds_a_session_shows_the_same_shells
)
test_each_window_reads_its_own_split_after_one_window_closes_it_below_the_level = ported_ahead(
    test_each_window_reads_its_own_split_after_one_window_closes_it
)
test_the_other_window_shows_the_shell_after_one_window_closes_the_session_below_the_level = ported_ahead(
    test_the_other_window_shows_the_shell_after_one_window_closes_the_session
)
test_replacing_a_live_scratch_leaves_the_old_one_to_another_window_that_holds_it_below_the_level = ported_ahead(
    test_replacing_a_live_scratch_leaves_the_old_one_to_another_window_that_holds_it
)
test_deleting_a_window_leaves_its_shells_to_another_window_that_holds_them_below_the_level = ported_ahead(
    test_deleting_a_window_leaves_its_shells_to_another_window_that_holds_them
)
