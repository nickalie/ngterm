"""An app with windows in Live sessions mode serves each window as a remote window: a viewer's stream names the window
in its hello and gets that window's catalog, `window.list` and `tree` count the viewers, and an operation id runs the
command in the window it names and answers with a receipt that `catalog.op` reads back. The viewer's side needs ssh,
which the suite excludes, so the stream is driven here over the socket as a viewer's ssh would carry it."""

import re

import pytest
from agterm_conformance import clock
from agterm_conformance.client import NoResponse
from agterm_conformance.match import active_session_id, assert_ok, find_session, session_ids, window_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires(
        "live-sessions",
        "live-any-shell",
        any=True,
        reason="a window is served only in Live sessions mode",
    ),
]


@pytest.fixture(scope="module")
def live(adapter):
    instance = adapter.launch(settings={"restoreMode": "live"})
    try:
        ctl = Ctl(instance)
        assert assert_ok(ctl.request("restore.mode"))["restore"]["active"] == "live"
        yield ctl
    finally:
        adapter.stop(instance)


def _window(live):
    return window_ids(live.request("window.list"))[0]


def _hello(stream, window=None):
    hello = {"version": 1}
    if window is not None:
        hello["window"] = window
    stream.send({"kind": "hello", "hello": hello})
    return stream.read()


def _refusal(live, window):
    with live.stream("catalog.subscribe") as stream:
        assert_ok(stream.reply)
        frame = _hello(stream, window)
        assert frame["kind"] == "refused", frame
        with pytest.raises(NoResponse):
            stream.read()
        return frame


def _snapshot(live, window):
    with live.stream("catalog.subscribe") as stream:
        assert_ok(stream.reply)
        epoch = _hello(stream, window)["hello"]["epoch"]
        return epoch, stream.read()["snapshot"]


def _listed(live, window, sid):
    """The catalog's epoch once the window's snapshot lists `sid`, else None."""
    epoch, snapshot = _snapshot(live, window)
    rows = [row["id"].upper() for workspace in snapshot["workspaces"] for row in workspace["sessions"]]
    return epoch if sid.upper() in rows else None


def _viewers(live, window):
    listed = next(node for node in assert_ok(live.request("window.list"))["windows"] if node["id"] == window)
    tree = assert_ok(live.request("tree", window=window))["tree"]
    return listed.get("catalogViewers"), tree.get("catalogViewers")


@pytest.mark.covers("version", "field:result.macCatalog")
def test_version_says_live_sessions_run(live):
    served = assert_ok(live.request("version"))["macCatalog"]
    assert served["live"] is True, served


@pytest.mark.covers("catalog.subscribe", "window.list", "tree", "field:window.catalogViewers", "field:tree.catalogViewers")
def test_a_hello_naming_a_window_gets_its_catalog_and_counts_as_its_viewer(live):
    window = _window(live)
    assert _viewers(live, window) == (None, None)
    with live.stream("catalog.subscribe") as stream:
        assert_ok(stream.reply)
        hello = _hello(stream, window)
        assert hello["kind"] == "hello", hello
        assert hello["hello"]["versions"]["live"] is True, hello
        snapshot = stream.read()
        assert snapshot["kind"] == "snapshot", snapshot
        assert snapshot["snapshot"]["catalogID"].upper() == window.upper(), snapshot
        assert snapshot["snapshot"]["epoch"] == hello["hello"]["epoch"], snapshot
        assert _viewers(live, window) == (1, 1)
    live.wait_response("window.list", None, lambda response: _viewers(live, window) == (None, None))


@pytest.mark.covers("catalog.subscribe")
def test_a_hello_naming_no_window_or_an_unknown_one_is_refused_for_good(live):
    unnamed = _refusal(live, None)
    assert unnamed["final"] is True, unnamed
    assert re.fullmatch(r"the request names no window on .+", unnamed["reason"]), unnamed
    unknown = "00000000-0000-4000-8000-000000000000"
    refused = _refusal(live, unknown)
    assert refused["final"] is True, refused
    assert re.fullmatch(rf".+ has no window {unknown}", refused["reason"]), refused


@pytest.mark.covers("catalog.op", "session.rename", "workspace.new", "field:result.receipt")
def test_an_operation_runs_in_its_window_and_catalog_op_reads_its_receipt(live):
    window = _window(live)
    sid = assert_ok(live.request("session.new", window=window))["id"]
    live.wait_mounted(sid, "left")
    # the catalog lists a row once its pane runs: a rename before that changes nothing a viewer sees
    epoch = wait_until(lambda: _listed(live, window, sid))
    selected = active_session_id(live.request("tree", window=window))
    try:
        renamed = assert_ok(live.request("session.rename", sid, name="renamed", opID="t13-rename", epoch=epoch,
                                         window=window))
        receipt = renamed["receipt"]
        assert (receipt["opID"], receipt["outcome"]) == ("t13-rename", "applied"), receipt
        assert find_session(live.tree(), sid)["name"] == "renamed"
        looked_up = assert_ok(live.request("catalog.op", "t13-rename", window=window))
        assert looked_up["receipt"] == receipt, looked_up

        made = assert_ok(live.request("workspace.new", name="t13", opID="t13-workspace", epoch=epoch, window=window))
        assert made["receipt"]["outcome"] == "applied", made
        tree = live.request("tree", window=window)
        assert active_session_id(tree) == selected, "a viewer's workspace.new moved the selection"
    finally:
        assert_ok(live.request("session.close", sid))


@pytest.fixture
def second(live):
    """A second window of the app; deleted when the test ends."""
    window = assert_ok(live.request("window.new", name="second"))["id"]
    yield window
    if window in window_ids(live.request("window.list")):
        assert_ok(live.request("window.delete", window))


def _frontmost(live):
    (window,) = [node["id"] for node in assert_ok(live.request("window.list"))["windows"] if node.get("active")]
    return window


def _closed_in(live, window):
    """A session made in `window`, then closed there once its catalog lists it; its Recent Closed title."""
    name = f"gone-{window[:8]}"
    sid = assert_ok(live.request("session.new", name=name, window=window))["id"]
    wait_until(lambda: _listed(live, window, sid))
    assert_ok(live.request("session.close", sid, window=window))
    return name


@pytest.mark.covers("catalog.subscribe", "catalog.op", "window.close")
def test_a_closed_window_is_refused_but_not_for_good(live, second):
    assert_ok(live.request("window.close", second))
    refused = _refusal(live, second)
    assert refused["final"] is False, refused
    assert re.fullmatch(r"window second is closed on .+", refused["reason"]), refused
    looked_up = live.request("catalog.op", "t13-closed", window=second)
    assert not looked_up.ok and looked_up.error == refused["reason"], looked_up


@pytest.mark.covers("catalog.subscribe", "recent.clear", "field:result.receipt")
def test_each_windows_catalog_lists_its_own_recent_closed_and_a_viewer_clears_only_that(live, second):
    first = next(window for window in window_ids(live.request("window.list")) if window != second)
    assert_ok(live.request("recent.clear"))
    try:
        mine, theirs = _closed_in(live, first), _closed_in(live, second)
        epoch, snapshot = _snapshot(live, first)
        assert [item["title"] for item in snapshot["recent"]] == [mine], snapshot["recent"]
        assert [item["title"] for item in _snapshot(live, second)[1]["recent"]] == [theirs]

        cleared = assert_ok(live.request("recent.clear", opID="t13-clear", epoch=epoch, window=first))
        assert cleared["receipt"]["outcome"] == "applied", cleared
        assert _snapshot(live, first)[1]["recent"] == []
        assert [item["title"] for item in _snapshot(live, second)[1]["recent"]] == [theirs]
        assert [item["title"] for item in assert_ok(live.request("recent.list"))["recent"]] == [theirs]
    finally:
        assert_ok(live.request("recent.clear"))


@pytest.mark.covers("catalog.op", "session.new")
def test_an_operation_in_another_window_keeps_the_frontmost_window_and_both_selections(live, second):
    first = next(window for window in window_ids(live.request("window.list")) if window != second)
    assert_ok(live.request("window.select", first))
    live.wait_response("window.list", None, lambda response: _frontmost(live) == first)
    selected = {window: active_session_id(live.request("tree", window=window)) for window in (first, second)}
    epoch, _ = _snapshot(live, second)

    made = assert_ok(live.request("session.new", opID="t13-other-window", epoch=epoch, window=second))
    assert made["receipt"]["outcome"] in ("applied", "noop"), made

    assert made["id"] in session_ids(live.request("tree", window=second)), made
    assert _frontmost(live) == first
    assert {window: active_session_id(live.request("tree", window=window)) for window in (first, second)} == selected


@pytest.mark.covers("catalog.op", "session.rename", "field:result.receipt")
def test_a_receipt_outlives_an_app_restart(launch):
    app = launch(settings={"restoreMode": "live"})
    window = _window(app)
    sid = assert_ok(app.request("session.new", window=window))["id"]
    epoch = wait_until(lambda: _listed(app, window, sid))
    renamed = assert_ok(app.request("session.rename", sid, name="kept", opID="t13-kept", epoch=epoch, window=window))
    assert renamed["receipt"]["outcome"] == "applied", renamed

    app = launch.relaunch(app)

    looked_up = assert_ok(app.request("catalog.op", "t13-kept", window=window))["receipt"]
    assert (looked_up["opID"], looked_up["outcome"]) == ("t13-kept", "applied"), looked_up


def _all_windows(stream):
    """Opens `stream` for every window; the answer's versions and the window list."""
    stream.send({"kind": "hello", "hello": {"version": 1, "windows": True}})
    hello = stream.read()
    assert hello["kind"] == "hello", hello
    listed = _next(stream, lambda frame: frame["kind"] == "catalog.windows")
    return hello["hello"], _names(listed)


def _next(stream, wanted, timeout=30):
    """The next frame `wanted` accepts; the pings are acked on the way, each where it came from."""
    deadline = clock.monotonic() + timeout
    seen = []
    while (remaining := deadline - clock.monotonic()) > 0:
        frame = stream.read(remaining)
        if wanted(frame):
            return frame
        if frame["kind"] == "ping":
            stream.send({"kind": "ack"})
        elif frame["kind"] == "catalog.window" and frame["frame"]["kind"] == "ping":
            stream.send({**frame, "frame": {"kind": "ack"}})
        seen.append(frame)
    pytest.fail(f"no such frame within {timeout}s; skipped {seen}")


def _names(listed):
    return {entry["id"].upper(): entry["name"] for entry in listed["windows"]}


def _send_ask(stream, window):
    hello = {"kind": "hello", "hello": {"version": 1, "pageRows": True, "activity": True}}
    stream.send({"kind": "catalog.window", "window": window, "frame": hello})


def _ask(stream, window):
    """Asks an all-windows stream for `window` with its activity; the window's first frame."""
    _send_ask(stream, window)
    return _from(stream, window)


def _from(stream, window, *kinds):
    """The next frame of `window` on an all-windows stream, of one of `kinds` when given."""
    def wanted(frame):
        if frame["kind"] != "catalog.window" or frame["window"].upper() != window.upper():
            return False
        return frame["frame"]["kind"] in kinds if kinds else frame["frame"]["kind"] != "ping"
    return _next(stream, wanted)["frame"]


@pytest.mark.since("0.46.0")
@pytest.mark.covers("catalog.subscribe", "window.new", "window.rename", "window.close", streams=("catalog.subscribe",))
def test_one_stream_lists_every_window_again_when_one_opens_is_renamed_or_closes(live):
    first = _window(live)
    with live.stream("catalog.subscribe") as stream:
        assert_ok(stream.reply)
        hello, listed = _all_windows(stream)
        assert hello["versions"]["windows"] is True and hello["versions"]["statusSince"] is True, hello
        assert first.upper() in listed, listed

        made = assert_ok(live.request("window.new", name="phone"))["id"]
        try:
            _next(stream, lambda f: f["kind"] == "catalog.windows" and _names(f).get(made.upper()) == "phone")
            assert_ok(live.request("window.rename", made, name="renamed"))
            _next(stream, lambda f: f["kind"] == "catalog.windows" and _names(f).get(made.upper()) == "renamed")
            assert_ok(live.request("window.close", made))
            left = _next(stream, lambda f: f["kind"] == "catalog.windows" and made.upper() not in _names(f))
            assert first.upper() in _names(left), left
        finally:
            assert_ok(live.request("window.delete", made))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("catalog.subscribe", streams=("catalog.subscribe",))
def test_each_window_asked_for_comes_in_its_wrapper_and_a_refused_one_leaves_the_stream(live, second):
    first = next(window for window in window_ids(live.request("window.list")) if window != second)
    unknown = "00000000-0000-4000-8000-000000000000"
    with live.stream("catalog.subscribe") as stream:
        assert_ok(stream.reply)
        _all_windows(stream)
        refused = _ask(stream, unknown)
        assert refused["kind"] == "refused" and refused["final"] is True, refused
        assert re.fullmatch(rf".+ has no window {unknown}", refused["reason"]), refused
        for window in (first, second):
            hello = _ask(stream, window)
            assert hello["kind"] == "hello", hello
            snapshot = _from(stream, window, "snapshot")["snapshot"]
            assert snapshot["catalogID"].upper() == window.upper(), snapshot
            assert snapshot["epoch"] == hello["hello"]["epoch"], snapshot


@pytest.mark.since("0.46.0")
@pytest.mark.covers("catalog.subscribe", "window.close", streams=("catalog.subscribe",))
def test_each_ask_for_a_window_gets_one_answer_also_when_the_window_closes(live, second):
    """A viewer counts its asks and drops the frames of the window until each ask has its answer."""
    def answers(until):
        """The answers to the asks for `second` before the frame that `until` accepts."""
        kinds = []

        def wanted(frame):
            if frame["kind"] == "catalog.window" and frame["window"].upper() == second.upper():
                kinds.extend({frame["frame"]["kind"]} & {"hello", "refused"})
            return until(frame, kinds)

        _next(stream, wanted)
        return kinds

    def lists(name):
        return lambda frame, _: frame["kind"] == "catalog.windows" and _names(frame).get(second.upper()) == name

    def refuses(window):
        return lambda frame, _: (frame["kind"] == "catalog.window" and frame["window"].upper() == window.upper()
                                 and frame["frame"]["kind"] == "refused")

    unknown = "00000000-0000-4000-8000-000000000000"
    with live.stream("catalog.subscribe") as stream:
        assert_ok(stream.reply)
        _all_windows(stream)
        for _ in range(3):
            _send_ask(stream, second)
        assert answers(lambda _, kinds: len(kinds) == 3) == ["hello"] * 3
        assert_ok(live.request("window.rename", second, name="asked"))
        assert answers(lists("asked")) == []

        for _ in range(2):
            _send_ask(stream, second)
        assert_ok(live.request("window.close", second))
        assert len(answers(lambda _, kinds: len(kinds) == 2)) == 2
        # an old snapshot can still come first, thus the refusal of the unknown window ends the read
        _send_ask(stream, second)
        _send_ask(stream, unknown)
        assert answers(refuses(unknown)) == ["refused"]


@pytest.mark.since("0.47.0")
@pytest.mark.covers("catalog.subscribe", "session.status", streams=("catalog.subscribe",))
def test_a_row_carries_its_activity_and_the_status_look_the_host_shows(launch):
    app = launch(settings={"restoreMode": "live", "blockedStatusColorHex": "#102030", "blockedStatusShape": "diamond"})
    window = _window(app)
    sid = assert_ok(app.request("session.new", window=window))["id"]
    wait_until(lambda: _listed(app, window, sid))
    with app.stream("catalog.subscribe") as stream:
        assert_ok(stream.reply)
        _all_windows(stream)
        assert _ask(stream, window)["kind"] == "hello"
        _from(stream, window, "snapshot")

        def row(status):
            while True:
                fields = _from(stream, window, "session.changed")["session"]
                if fields["id"].upper() == sid.upper() and fields.get("status", {}).get("state") == status:
                    return fields

        assert_ok(app.request("session.status", sid, status="blocked", blink=True))
        blocked = row("blocked")
        look = {key: blocked["status"].get(key) for key in ("color", "shape", "blink")}
        assert look == {"color": "#102030", "shape": "diamond", "blink": True}, blocked
        assert_ok(app.request("session.status", sid, status="active", color="#aabbcc", shape="square"))
        active = row("active")
        look = {key: active["status"].get(key) for key in ("color", "shape", "blink")}
        assert look == {"color": "#aabbcc", "shape": "square", "blink": None}, active
        assert active["statusSince"] >= blocked["statusSince"], (blocked, active)
