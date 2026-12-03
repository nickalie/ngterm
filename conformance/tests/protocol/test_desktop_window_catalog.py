"""An app with windows in Live sessions mode serves each window as a remote window: a viewer's stream names the window
in its hello and gets that window's catalog, `window.list` and `tree` count the viewers, and an operation id runs the
command in the window it names and answers with a receipt that `catalog.op` reads back. The viewer's side needs ssh,
which the suite excludes, so the stream is driven here over the socket as a viewer's ssh would carry it."""

import re

import pytest
from agterm_conformance.client import NoResponse
from agterm_conformance.match import active_session_id, assert_ok, find_session, window_ids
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


def _listed(live, window, sid):
    """The catalog's epoch once the window's snapshot lists `sid`, else None."""
    with live.stream("catalog.subscribe") as stream:
        assert_ok(stream.reply)
        epoch = _hello(stream, window)["hello"]["epoch"]
        snapshot = stream.read()["snapshot"]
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
