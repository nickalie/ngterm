"""The catalog a headless origin serves (upstream's agterm-server, `ngterm-headless` here): `catalog.subscribe` keeps
its connection as a stream of the snapshot and then each change, a structural command sent with an operation id runs
once and answers a receipt, and `catalog.op` reads those receipts and fences an id it has not seen. An app with
windows refuses all of it (test_remote_window.py)."""

import os
import signal

import pytest
from agterm_conformance import clock
from agterm_conformance.client import NoResponse
from agterm_conformance.match import assert_error, assert_ok, find_session, session_ids
from agterm_conformance.impls import base
from agterm_conformance.plugin import Ctl
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.42.0"),
    pytest.mark.requires("posix-command-line", reason="the remote origin's sshd is POSIX only"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]


def _frame(stream, kind, timeout=30):
    """The next catalog frame of `kind`; the server's pings are acked on the way."""
    deadline = clock.monotonic() + timeout
    seen = []
    while (remaining := deadline - clock.monotonic()) > 0:
        frame = stream.read(remaining)
        if frame.get("kind") == kind:
            return frame
        if frame.get("kind") == "ping":
            stream.send({"kind": "ack"})
        seen.append(frame.get("kind"))
    pytest.fail(f"no {kind} frame within {timeout}s; skipped {seen}")


def _entry(snapshot, sid):
    for workspace in snapshot["workspaces"]:
        for session in workspace["sessions"]:
            if session["id"] == sid:
                return session
    pytest.fail(f"{sid} is not in the catalog")


def _epoch(origin):
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1}})
        return _frame(stream, "hello")["hello"]["epoch"]


@pytest.mark.covers("catalog.subscribe", "session.new", "session.rename", streams=("catalog.subscribe",))
def test_a_subscriber_gets_the_snapshot_then_each_change(remote_origin):
    """Upstream's `aStreamOverTheSocketGetsTheSnapshotThenADelta`: the hello answers with the epoch and the versions,
    the snapshot carries the catalog's id and every session with its live pane, and each change after it is a delta
    one revision on. A session's `name` is its resolved label and `customName` its manual name, `""` without one
    (#993)."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1}})
        hello = _frame(stream, "hello")["hello"]
        version = assert_ok(origin.request("version"))
        assert hello["version"] == 1 and hello["versions"] == version["versions"], hello
        snapshot = _frame(stream, "snapshot")["snapshot"]
        assert snapshot["epoch"] == hello["epoch"], snapshot
        assert isinstance(snapshot["catalogID"], str) and len(snapshot["catalogID"]) == 36, snapshot
        entry = _entry(snapshot, sid)
        node = find_session(origin.tree(), sid)
        assert entry["customName"] == "" and entry["name"] == node["name"], entry
        assert entry["lifecycle"] == "live" and len(entry["panes"]) == 1, entry
        assert entry["primary"] == entry["panes"][0]["identity"], entry

        assert_ok(origin.request("session.rename", sid, name="build"))
        delta = _frame(stream, "session.changed")
        assert delta["epoch"] == snapshot["epoch"] and delta["rev"] == snapshot["rev"] + 1, delta
        assert delta["session"]["name"] == "build" and delta["session"]["customName"] == "build", delta
    assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("catalog.subscribe", streams=("catalog.subscribe",))
def test_a_stream_that_does_not_open_with_a_hello_is_closed(remote_origin):
    origin = Ctl(remote_origin.instance)
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "ping"})
        # well inside the server's 10 s hello deadline, so only the refused first frame can close it in time
        with pytest.raises(NoResponse):
            stream.read(3)


@pytest.mark.covers("catalog.op", "session.new", "field:result.receipt")
def test_an_operation_runs_once_and_answers_its_receipt(remote_origin):
    """Upstream's `ServerActionsReceiptsTests`: an applied receipt at the revision the change reached, the same receipt
    for a repeat that runs nothing, a refusal for another epoch, and `catalog.op` answering what the table holds."""
    origin = Ctl(remote_origin.instance)
    epoch = _epoch(origin)
    created = assert_ok(origin.request("session.new", opID="op-new", epoch=epoch))
    receipt = created["receipt"]
    assert receipt["opID"] == "op-new" and receipt["epoch"] == epoch, receipt
    assert receipt["outcome"] == "applied" and receipt["rev"] >= 1, receipt
    count = len(origin.tree()["tree"]["workspaces"][0]["sessions"])
    repeated = assert_ok(origin.request("session.new", opID="op-new", epoch=epoch))
    assert repeated == {"receipt": receipt}, repeated
    assert len(origin.tree()["tree"]["workspaces"][0]["sessions"]) == count
    assert assert_ok(origin.request("catalog.op", "op-new")) == {"receipt": receipt}

    stale = origin.request("session.new", opID="op-stale", epoch="an-old-epoch")
    assert_error(stale, f"the catalog is at epoch {epoch}; take its snapshot and send the command again")
    assert stale.result["receipt"]["outcome"] == "refused", stale.raw

    status = origin.request("session.status", created["id"], status="active", opID="op-status", epoch=epoch)
    assert_error(status, "session.status takes no operation id")
    assert_ok(origin.request("session.close", created["id"]))


@pytest.mark.covers("catalog.op", "session.new", "session.split", "field:result.receipt")
def test_a_lookup_fences_an_unseen_id_and_a_changed_target_is_refused(remote_origin):
    """Upstream's `aLookupFencesAnUnseenIdSoItsLateArrivalIsRefused` and
    `aPanePinnedCommandIsRefusedOnceThePanesChanged`."""
    origin = Ctl(remote_origin.instance)
    epoch = _epoch(origin)
    fence = assert_ok(origin.request("catalog.op", "op-late"))
    assert fence == {"receipt": {"opID": "op-late", "epoch": epoch, "outcome": "fenced"}}, fence
    late = origin.request("session.new", opID="op-late", epoch=epoch)
    assert_error(late, "operation op-late was fenced by a lookup and will not run")

    sid = assert_ok(origin.request("session.new"))["id"]
    stale = origin.request(
        "session.split", sid, mode="on", opID="op-pinned", epoch=epoch,
        panes=["00000000-0000-4000-8000-000000000000"],
    )
    assert_error(stale, "the session's panes changed; take the catalog again")
    assert stale.result["receipt"]["outcome"] == "refused", stale.raw
    assert find_session(origin.tree(), sid).get("hasSplit") is not True
    assert_ok(origin.request("session.close", sid))


def _lose_the_live_sessions(instance, origin, sid):
    """Kills the instance's session server once `sid`'s pane runs on it, so the pane cannot start a new one, and waits
    until the session is ended."""
    daemon = _catalog_entry(origin, sid)["panes"][0]["daemon"]
    wait_until(lambda: daemon in _live_daemons(origin), timeout=30)
    servers = wait_until(lambda: base.session_servers(instance.live_dir, instance.vocabulary), timeout=30)
    for pid in servers:
        # Windows has no SIGKILL: os.kill there ends the process with TerminateProcess.
        os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))
    wait_until(lambda: find_session(origin.tree(), sid).get("ended") is True, timeout=30)


@pytest.mark.covers("catalog.subscribe", "session.new", "session.split", "session.companion.new",
                    "field:tree.session.ended", streams=("catalog.subscribe",))
def test_a_session_whose_live_session_is_lost_stays_ended(remote_origin):
    """Upstream's `aLostLastPaneLeavesTheSessionEnded` and `anEndedSessionIsSkippedAndCannotGrowASplit`: a session
    whose last pane's live session is lost, not ended by its shell, stays in the tree and the catalog marked ended with
    no pane, refuses a split, and leaves with its close. It also refuses a companion, as the `!parent.ended` guard in
    upstream's `createCompanion` does. Here the instance's session server dies with its sessions."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    _lose_the_live_sessions(remote_origin.instance, origin, sid)
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1}})
        entry = _entry(_frame(stream, "snapshot")["snapshot"], sid)
        assert entry["lifecycle"] == "ended" and entry["panes"] == [], entry
    assert_error(origin.request("session.split", sid, mode="on"), "session has ended")
    assert_error(origin.request("session.companion.new", sid, noSelect=True), "session has ended")
    assert_ok(origin.request("session.close", sid))


def _live_daemons(origin):
    vocabulary = origin.vocabulary
    rows = assert_ok(origin.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
    return {row["daemon"]: row for row in rows}


def _catalog_entry(origin, sid, page_rows=False):
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1, "pageRows": page_rows}})
        return _entry(_frame(stream, "snapshot")["snapshot"], sid)


def _scratch_of(origin, sid, page_rows=False):
    return _catalog_entry(origin, sid, page_rows).get("scratch")


@pytest.mark.covers("catalog.subscribe", "session.new", "session.scratch", "session.close", "live.list",
                    streams=("catalog.subscribe",))
def test_the_scratch_is_a_live_session_of_its_own_that_a_hide_keeps_and_the_close_ends(remote_origin):
    """Upstream's `onOffOnShowsTheSameDaemon`, `onWithACommandReplacesTheScratch` and
    `closingTheSessionEndsItsScratch`: the server's scratch runs in a live session of its own name shape, which the
    catalog lists as the session's scratch. A hide keeps it, a `--command` replaces it, and the session's close ends
    it."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    assert _scratch_of(origin, sid) is None

    assert_ok(origin.request("session.scratch", sid, mode="on"))
    entry = _catalog_entry(origin, sid)
    scratch = entry.get("scratch")
    assert scratch is not None and scratch["shown"] is True, entry
    daemon = scratch["pane"]["daemon"]
    assert "scratch-" in daemon and daemon not in {pane["daemon"] for pane in entry["panes"]}, entry
    assert wait_until(lambda: _live_daemons(origin).get(daemon), timeout=30)["observation"] == "running"

    assert_ok(origin.request("session.scratch", sid, mode="off"))
    hidden = _scratch_of(origin, sid)
    assert hidden["pane"]["daemon"] == daemon and hidden["shown"] is False, hidden
    assert daemon in _live_daemons(origin)

    assert_ok(origin.request("session.scratch", sid, mode="on", command="exec cat"))
    replaced = _scratch_of(origin, sid)["pane"]["daemon"]
    assert replaced != daemon
    wait_until(lambda: daemon not in (listed := _live_daemons(origin)) and replaced in listed, timeout=30)

    assert_ok(origin.request("session.close", sid))
    wait_until(lambda: replaced not in _live_daemons(origin), timeout=30)


def _added_daemons(frame, sid):
    """The live sessions of the panes a catalog change adds to session `sid`: its panes when it is new, a split's pane,
    a scratch."""
    kind = frame.get("kind")
    if kind == "session.added" and frame["session"]["id"] == sid:
        return {pane["daemon"] for pane in frame["session"]["panes"]}
    if kind == "pane.added" and frame["session"] == sid:
        return {frame["pane"]["daemon"]}
    if kind == "session.changed" and frame["session"].get("id") == sid:
        scratch = frame["session"].get("scratch") or {}
        return {scratch["pane"]["daemon"]} if scratch.get("pane") else set()
    return set()


def _running(origin):
    return {daemon for daemon, row in _live_daemons(origin).items() if row.get("observation") == "running"}


def _added_once_running(origin, stream, request):
    """Sends `request` while `stream` subscribes, takes the running live sessions as soon as it answers, then reads the
    catalog to the change that adds its pane to the session that `request` returns: that pane's live session must have
    run before the answer."""
    sid = request()
    running = _running(origin)
    deadline = clock.monotonic() + 30
    while (remaining := deadline - clock.monotonic()) > 0:
        frame = stream.read(remaining)
        if frame.get("kind") == "ping":
            stream.send({"kind": "ack"})
        if added := _added_daemons(frame, sid):
            assert added <= running, (frame, sorted(running))
            return added
    pytest.fail("no catalog change added a pane within 30s")


@pytest.mark.covers("catalog.subscribe", "session.new", "session.split", "session.scratch", "live.list",
                    streams=("catalog.subscribe",))
def test_while_a_viewer_subscribes_a_new_pane_answers_and_is_listed_once_its_live_session_runs(remote_origin):
    """A viewer attaches each pane the catalog lists, and an attach that finds no live session creates none: it says
    the remote session is gone and ends. So while a viewer subscribes, a command that adds a pane (a session, a split, a
    scratch) answers, and the catalog lists the pane, only once the pane's live session runs."""
    origin = Ctl(remote_origin.instance)
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1}})
        _frame(stream, "snapshot")
        sid = None

        def new():
            nonlocal sid
            sid = assert_ok(origin.request("session.new", noSelect=True))["id"]
            return sid

        def on(command):
            assert_ok(origin.request(command, sid, mode="on"))
            return sid

        _added_once_running(origin, stream, new)
        _added_once_running(origin, stream, lambda: on("session.split"))
        _added_once_running(origin, stream, lambda: on("session.scratch"))
    assert_ok(origin.request("session.close", sid))


def _assert_scratch_daemon_name(origin, daemon, identity):
    """Upstream's `scratchDaemonName`: the vocabulary's prefix, `scratch-`, then the identity's 32 lowercase hex
    digits."""
    digits = identity.replace("-", "").lower()
    assert len(digits) == 32 and daemon == f"{origin.vocabulary.daemon_prefix}scratch-{digits}", daemon


@pytest.mark.covers("catalog.subscribe", "session.new", "session.scratch", "session.companion.page",
                    "field:result.receipt", streams=("catalog.subscribe",))
def test_a_stale_scratch_identity_is_refused_and_a_page_has_no_scratch(remote_origin, tmp_path):
    """Upstream's `aStaleExpectedScratchIsRefusedAndLeavesTheReplacementRunning` and
    `anExpectedScratchThatMatchesIsServedWithAReceipt`: an operation decided against another scratch, or against none
    while one runs, is refused with a receipt and changes nothing; one that names the running scratch is applied. A page
    session has no terminal for a scratch."""
    origin = Ctl(remote_origin.instance)
    epoch = _epoch(origin)
    sid = assert_ok(origin.request("session.new"))["id"]
    assert_ok(origin.request("session.scratch", sid, mode="on"))
    scratch = _scratch_of(origin, sid)
    identity, daemon = scratch["pane"]["identity"], scratch["pane"]["daemon"]
    _assert_scratch_daemon_name(origin, daemon, identity)

    for op, expected in (("op-scratch-other", "00000000-0000-4000-8000-000000000000"), ("op-scratch-none", "none")):
        stale = origin.request("session.scratch", sid, mode="on", command="exec cat", opID=op, epoch=epoch,
                               scratch=expected)
        assert_error(stale, "the session's scratch changed; take the catalog again")
        assert stale.result["receipt"]["outcome"] == "refused", stale.raw
    assert _scratch_of(origin, sid) == scratch

    served = assert_ok(origin.request("session.scratch", sid, mode="off", opID="op-scratch-same", epoch=epoch,
                                      scratch=identity))
    assert served["receipt"]["outcome"] == "applied", served
    hidden = _scratch_of(origin, sid)
    assert hidden["pane"] == scratch["pane"] and hidden["shown"] is False, hidden

    page_file = tmp_path / "page.html"
    page_file.write_text("<!doctype html><title>Page</title><p>page</p>")
    page = assert_ok(origin.request("session.companion.page", sid, html=str(page_file)))["id"]
    assert_error(origin.request("session.scratch", page, mode="on"), "session.scratch: not available on a page session")
    refused = origin.request("session.scratch", page, mode="on", opID="op-scratch-page", epoch=epoch, scratch="none")
    assert_error(refused, "session.scratch: not available on a page session")
    assert refused.result["receipt"]["outcome"] == "refused", refused.raw
    assert _catalog_entry(origin, page, page_rows=True).get("page") and _scratch_of(origin, page, True) is None

    assert_ok(origin.request("session.close", sid))
    wait_until(lambda: daemon not in _live_daemons(origin), timeout=30)


@pytest.mark.covers("catalog.subscribe", "session.new", "session.scratch", "session.close", "live.list",
                    "field:tree.session.ended", streams=("catalog.subscribe",))
def test_an_ended_session_keeps_its_scratch_until_its_close(remote_origin):
    """Upstream's plan for an ended session: its last pane is lost, it stays in the catalog ended, and its scratch
    runs on there in a live session of its own until the session's close. Here the instance's session server dies
    with the session's live sessions, so the scratch starts after the session ended."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    _lose_the_live_sessions(remote_origin.instance, origin, sid)

    assert_ok(origin.request("session.scratch", sid, mode="on"))
    entry = _catalog_entry(origin, sid)
    assert entry["lifecycle"] == "ended" and entry["panes"] == [], entry
    scratch = entry.get("scratch")
    assert scratch is not None and scratch["shown"] is True, entry
    daemon = scratch["pane"]["daemon"]
    _assert_scratch_daemon_name(origin, daemon, scratch["pane"]["identity"])
    assert wait_until(lambda: _live_daemons(origin).get(daemon), timeout=30)["observation"] == "running"

    assert_ok(origin.request("session.scratch", sid, mode="off"))
    entry = _catalog_entry(origin, sid)
    assert entry["lifecycle"] == "ended" and entry["scratch"]["pane"]["daemon"] == daemon, entry
    assert entry["scratch"]["shown"] is False and daemon in _live_daemons(origin), entry

    assert_ok(origin.request("session.close", sid))
    wait_until(lambda: daemon not in _live_daemons(origin), timeout=30)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("catalog.subscribe", "session.flag", "session.tint", "workspace.tint", streams=("catalog.subscribe",))
def test_flag_and_tint_are_catalog_fields_kept_by_the_server(remote_origin):
    """Upstream's `flagAndTintAreCatalogFieldsWithAnExplicitNone` (#999): the server keeps flag and tint, `false` and
    `""` for none, a workspace's tint too, and each change publishes its row."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1}})
        snapshot = _frame(stream, "snapshot")["snapshot"]
        entry = _entry(snapshot, sid)
        assert (entry["flagged"], entry["tint"]) == (False, ""), entry
        assert "tintOn" not in entry, entry
        holder = next(w for w in snapshot["workspaces"] if any(s["id"] == sid for s in w["sessions"]))
        assert holder["tint"] == "" and "tintOn" not in holder, holder

        assert_ok(origin.request("session.flag", sid, mode="on"))
        assert _frame(stream, "session.changed")["session"]["flagged"] is True
        assert_ok(origin.request("session.tint", sid, mode="set", tint="#FF8800", tintOn=["icon", "name"]))
        changed = _frame(stream, "session.changed")["session"]
        assert (changed["tint"], changed["tintOn"]) == ("#ff8800", ["icon", "name"]), changed
        assert_ok(origin.request("workspace.tint", holder["id"], mode="set", tint="green"))
        workspace = _frame(stream, "workspace.changed")
        assert (workspace["id"], workspace["tint"], workspace["tintOn"]) == (holder["id"], "green", ["icon"]), workspace
        assert_ok(origin.request("session.tint", sid, mode="clear"))
        cleared = _frame(stream, "session.changed")["session"]
        assert cleared["tint"] == "" and "tintOn" not in cleared, cleared
        assert_ok(origin.request("workspace.tint", holder["id"], mode="clear"))
    assert_ok(origin.request("session.close", sid))


@pytest.mark.since("0.43.0")
@pytest.mark.covers(
    "catalog.subscribe", "session.close", "session.undo", "recent.list", "recent.clear", "field:result.undoID",
    "field:result.recentID", streams=("catalog.subscribe",),
)
def test_the_server_keeps_its_recent_closed_list_in_the_catalog_and_undoes_its_closes(remote_origin):
    """Upstream's server Recent Closed (#999): an undoable close on the server keeps its grace and is undone by its
    id, a plain close writes an entry the catalog publishes as `recent.changed`, and `recent clear` publishes the
    empty list."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1}})
        assert isinstance(_frame(stream, "snapshot")["snapshot"].get("recent"), list)

        receipt = assert_ok(origin.request("session.close", sid, undoable=True))
        assert receipt["undoable"] is True and receipt["undoID"], receipt
        assert_ok(origin.request("session.undo", receipt["undoID"]))
        wait_until(lambda: sid in session_ids(origin.tree()), timeout=10)

        receipt = assert_ok(origin.request("session.close", sid))
        entry = _recent_entry(stream, receipt["recentID"])
        assert entry["sessionIDs"] == [sid], entry
        assert_ok(origin.request("recent.clear"))
        _recent_list(stream, lambda recent: recent == [])
    assert assert_ok(origin.request("recent.list"))["recent"] == []


def _recent_list(stream, settled, timeout=30):
    """The first `recent.changed` list `settled` accepts: an undo inside the grace publishes its own change first."""
    deadline = clock.monotonic() + timeout
    while (remaining := deadline - clock.monotonic()) > 0:
        recent = _frame(stream, "recent.changed", timeout=remaining)["recent"]
        if settled(recent):
            return recent
    pytest.fail(f"no recent.changed list settled within {timeout}s")


def _recent_entry(stream, entry_id):
    recent = _recent_list(stream, lambda recent: any(item["id"] == entry_id for item in recent))
    return next(item for item in recent if item["id"] == entry_id)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("catalog.subscribe", "session.status", streams=("catalog.subscribe",))
def test_a_status_change_reaches_only_a_viewer_that_asked_for_activity(remote_origin):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    with origin.stream("catalog.subscribe") as plain, origin.stream("catalog.subscribe") as watching:
        plain.send({"kind": "hello", "hello": {"version": 1}})
        watching.send({"kind": "hello", "hello": {"version": 1, "activity": True}})
        before = _frame(plain, "snapshot")["snapshot"]
        activity = _frame(watching, "snapshot")["snapshot"]
        assert before["epoch"] != activity["epoch"], activity
        assert "statusSince" not in _entry(activity, sid), activity

        assert_ok(origin.request("session.status", sid, status="blocked"))
        changed = _frame(watching, "session.changed")["session"]
        assert changed["id"] == sid and changed["status"]["state"] == "blocked", changed
        assert changed["statusSince"] > 0, changed
        # the plain viewer's next change is the rename, one revision on: the status took none
        assert_ok(origin.request("session.rename", sid, name="after"))
        renamed = _frame(plain, "session.changed")
        assert renamed["rev"] == before["rev"] + 1 and renamed["session"]["name"] == "after", renamed
        assert "status" not in renamed["session"], renamed
    assert_ok(origin.request("session.close", sid))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("catalog.subscribe", streams=("catalog.subscribe",))
def test_an_all_windows_hello_is_refused_for_good(remote_origin):
    origin = Ctl(remote_origin.instance)
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1, "windows": True}})
        refused = _frame(stream, "refused")
        assert refused["final"] is True, refused
        assert refused["reason"] == "this host serves one catalog, not windows", refused
