"""The pane mailbox across machines (upstream v0.43.0, #996 and #1001), against an origin behind the harness's own
sshd (`remote_origin`): a headless origin serves `msg.*` between its own panes and lists their unacked counts in its
tree and its catalog; a viewer that attached one of the origin's sessions gets a `message` event on the row for each
message queued there and reads the origin's counts back on the row's panes; and a local pane cannot message a remote
row."""

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_absent, assert_ok, find_session
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

# The window's first snapshot comes after an ssh `version` probe and an ssh catalog stream.
CONNECT = 60.0

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires(
        "posix-command-line",
        reason="the remote origin's sshd is POSIX only, and a Windows viewer runs a remote pane through viewer-run",
    ),
    pytest.mark.requires("live-any-shell", reason="the origin's session must be Live in any login shell"),
]


def _origin_session(origin):
    sid = assert_ok(origin.request("session.new"))["id"]
    tree = origin.wait_mounted(sid, "left")
    (left,) = [surface for surface in find_session(tree, sid)["surfaces"] if surface["kind"] == "left"]
    return sid, left["paneID"]


def _left(node):
    (left,) = [surface for surface in node["surfaces"] if surface["kind"] == "left"]
    return left


def _catalog_entry(origin, sid):
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1}})
        deadline = clock.monotonic() + 30
        while (remaining := deadline - clock.monotonic()) > 0:
            frame = stream.read(remaining)
            if frame.get("kind") == "snapshot":
                for workspace in frame["snapshot"]["workspaces"]:
                    for session in workspace["sessions"]:
                        if session["id"] == sid:
                            return session
                pytest.fail(f"{sid} is not in the catalog")
            if frame.get("kind") == "ping":
                stream.send({"kind": "ack"})
    pytest.fail("no catalog snapshot within 30s")


def _send(origin, address):
    receipt = assert_ok(origin.request("msg.send", body="mail", recipients=[address]))
    assert receipt["delivered"] == [address], receipt
    return receipt["messageID"]


@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
@pytest.mark.covers(
    "msg.send", "msg.read", "session.scratch", "catalog.subscribe",
    "field:tree.session.scratchPaneID", "field:tree.session.scratchPendingMessages", streams=("catalog.subscribe",),
)
def test_a_headless_origin_serves_the_mailbox_and_counts_it_in_its_tree_and_catalog(remote_origin):
    """Upstream's `ServerActionsMessagesTests`: panes of one headless origin message each other; its tree and its
    catalog carry each pane's unacked count, omitted at none, and its scratch's on the session, whose surfaces list no
    scratch address of its own."""
    origin = Ctl(remote_origin.instance)
    sid, pid = _origin_session(origin)
    address = f"{sid}:{pid}"
    try:
        _send(origin, address)
        assert _left(find_session(origin.tree(), sid))["pendingMessages"] == 1
        assert _catalog_entry(origin, sid)["panes"][0]["pendingMessages"] == 1

        batch = assert_ok(origin.request("msg.read", identity=address, ack=True))
        assert len(batch["messages"]) == 1, batch
        assert_absent(_left(find_session(origin.tree(), sid)), "pendingMessages")
        assert_absent(_catalog_entry(origin, sid)["panes"][0], "pendingMessages")

        assert_ok(origin.request("session.scratch", sid, mode="on"))
        scratch = origin.wait_tree(lambda tree: find_session(tree, sid).get("scratchPaneID"))
        scratch = find_session(scratch, sid)["scratchPaneID"]
        assert_absent(find_session(origin.tree(), sid), "scratchPendingMessages")
        _send(origin, f"{sid}:{scratch}")
        assert find_session(origin.tree(), sid)["scratchPendingMessages"] == 1
        assert _catalog_entry(origin, sid)["scratch"]["pane"]["pendingMessages"] == 1
    finally:
        assert_ok(origin.request("session.close", sid))


@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
@pytest.mark.covers("msg.send", "msg.read")
def test_a_headless_origin_keeps_the_mail_of_a_read_whose_client_hung_up(remote_origin):
    origin = Ctl(remote_origin.instance)
    sid, pid = _origin_session(origin)
    address = f"{sid}:{pid}"
    try:
        _send(origin, address)
        take = {"cmd": "msg.read", "args": {"identity": address, "ack": True}}
        # several, so that the origin has read one of them before the next request
        origin.instance.client().send_and_hang_up_each([take] * 20)
        assert len(assert_ok(origin.request("msg.read", identity=address, ack=True))["messages"]) == 1
    finally:
        assert_ok(origin.request("session.close", sid))


def _attach(viewer, host, sid):
    """`live attach HOST ID` on the viewer: the local row's id, once its pane reads back and its stream is up."""
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=host))["id"]
    viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"))

    def connected(tree):
        state = (find_session(tree, local).get("presentation") or {}).get("state")
        assert state == "connected", state
        return True

    # a message is a live event: one queued before the row's stream subscribed never reaches it
    viewer.wait_tree(connected)
    return local


@pytest.mark.parametrize("remote_origin", ["instance", "headless"], indirect=True)
@pytest.mark.covers("msg.send", "msg.read", "live.attach", "field:result.rejected", "cli:msg send")
def test_an_attached_row_gets_the_origins_message_events_and_counts(adapter, remote_origin, remote_viewer):
    """Upstream's `testAQueuedMessageEmitsHereAndReachesEveryViewerOfTheRecipientsSession`,
    `testAnAttachedRowsTreeReadsTheOriginsMailCounts` and `testARemoteRowIsRejectedByNameAndRefusedAsAnIdentity`: each
    message queued on the origin is a `message` event on the viewer's row, naming the origin's pane, the row's pane
    reads the origin's count back until it is acked there, and a viewer's pane cannot message the row."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid, pid = _origin_session(origin)
    address = f"{sid}:{pid}"
    try:
        local = _attach(viewer, remote_origin.host, sid)
        cursor = viewer.events_baseline()
        message = _send(origin, address)
        event = viewer.wait_event(cursor, "message", {"session": local, "payload": {"paneID": pid}})
        assert event["payload"]["messageID"] == message, event
        assert_absent(event["payload"], "body")

        def counted(count):
            def reads(tree):
                left = _left(find_session(tree, local))
                assert left.get("pendingMessages") == count, left
                return True

            reads.__qualname__ = f"the row's left pane reading {count} pending"
            return reads

        viewer.wait_tree(counted(1))
        assert_ok(origin.request("msg.read", identity=address, ack=True))
        viewer.wait_tree(counted(None))

        row = f"{local}:left"
        receipt = assert_ok(viewer.request("msg.send", body="mail", recipients=[row]))
        assert receipt["delivered"] == [], receipt
        assert receipt["rejected"] == [{"address": row, "reason": "unknown pane", "detail": "remote session"}]

        cli = Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)
        sent = cli("msg", "send", "mail", "--to", row)
        assert (sent.returncode, sent.stderr) == (1, f"rejected {row}: remote session\n"), sent
        sent = cli("msg", "send", "mail", "--to", row, "--json")
        assert sent.returncode == 1, sent
        assert sent.json()["result"]["rejected"] == receipt["rejected"], sent.stdout
    finally:
        assert_ok(origin.request("session.close", sid))


def _window_row(viewer, window, sid):
    return find_session(assert_ok(viewer.request("tree", window=window)), sid)


@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
@pytest.mark.covers("msg.send", "msg.read", "window.remote.open", "window.close")
def test_a_remote_window_row_gets_the_origins_message_events_and_counts(remote_origin, remote_viewer):
    """The remote window's half of upstream's `testAQueuedMessageEmitsHereAndReachesEveryViewerOfTheRecipientsSession`
    and `aRowReadsBackItsServersMailCountsWithNoReattachAndDropsThemAtZero`: a row of a remote window that mirrors the headless origin
    gets a `message` event for each message queued on the origin, and its pane reads the origin's count back until the
    message is acked there."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid, pid = _origin_session(origin)
    address = f"{sid}:{pid}"
    window = None
    try:
        window = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=remote_origin.host))["id"]

        def connected():
            state = (_window_row(viewer, window, sid).get("presentation") or {}).get("state")
            assert state == "connected", state
            return True

        # a message is a live event: one queued before the row's stream subscribed never reaches it
        wait_until(connected, timeout=CONNECT)
        cursor = viewer.events_baseline()
        message = _send(origin, address)
        event = viewer.wait_event(cursor, "message", {"session": sid, "payload": {"paneID": pid}})
        assert event["window"] == window and event["payload"]["messageID"] == message, event
        assert_absent(event["payload"], "body")
        wait_until(lambda: _left(_window_row(viewer, window, sid)).get("pendingMessages") == 1)

        assert_ok(origin.request("msg.read", identity=address, ack=True))
        wait_until(lambda: "pendingMessages" not in _left(_window_row(viewer, window, sid)))
    finally:
        try:
            if window is not None:
                assert_ok(viewer.request("window.close", window))
        finally:
            assert_ok(origin.request("session.close", sid))
