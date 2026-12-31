"""A session that a Live relaunch brings back, which no window shows yet, still takes mail, typed text and text reads
while its live session runs. Upstream starts every restored pane at launch; this build starts a pane only when its
session is first shown, and its live session answers for the pane until then."""

import concurrent.futures
import os
import signal
import time
import uuid

import pytest
from agterm_conformance import clock, process_tree
from agterm_conformance.match import assert_absent, assert_ok, find_session, sessions
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.40.0"),
    pytest.mark.requires(
        "live-sessions",
        "live-any-shell",
        any=True,
        reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
    ),
]


def _left(tree, sid):
    return next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "left")


def _wait_running(ctl, *sids):
    """Until the main pane's live session of each of `sids` runs."""
    vocabulary = ctl.vocabulary

    def running(response):
        rows = assert_ok(response)[vocabulary.result_key]["entries"]
        observed = {row.get("sessionID"): row["observation"] for row in rows if row["pane"] == "left"}
        return all(observed.get(sid) == "running" for sid in sids)

    ctl.wait_response(vocabulary.command("live.list"), None, running)


def _relaunched_unshown(launch):
    """Two Live sessions; after a relaunch the window shows the first, so the second has no terminal yet. The control
    client, the unshown session and its main pane's id."""
    ctl = launch(settings={"restoreMode": "live"})
    shown = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(shown, "left")
    hidden = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(hidden, "left")
    pane = _left(ctl.tree(), hidden)["paneID"]
    _wait_running(ctl, hidden, shown)
    assert_ok(ctl.request("session.select", shown))

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(shown, "left")
    ctl.wait_tree(lambda tree: find_session(tree, hidden) is not None)
    _wait_running(ctl, hidden)
    return ctl, hidden, pane


def _realized(ctl, sid):
    """Whether `sid`'s main pane has its terminal: never on this build before the session is shown, always on
    upstream."""
    return find_session(ctl.tree(), sid).get("realized")


@pytest.mark.covers("msg.send", "behavior:restore.live-session-survives-relaunch")
def test_an_unshown_session_after_a_relaunch_takes_mail(launch):
    ctl, sid, pane = _relaunched_unshown(launch)
    realized = _realized(ctl, sid)
    address = f"{sid}:{pane}"
    assert assert_ok(ctl.request("msg.send", body="by id", recipients=[address]))["delivered"] == [address]
    by_role = assert_ok(ctl.request("msg.send", body="by role", recipients=[f"{sid}:left"]))
    assert by_role["delivered"] == [address], "a role resolves to the unshown pane"
    assert _left(ctl.tree(), sid)["pendingMessages"] == 2
    assert len(assert_ok(ctl.request("msg.read", identity=address))["messages"]) == 2
    assert _realized(ctl, sid) == realized, "the mail did not show the session"
    assert_ok(ctl.request("session.close", sid))


# upstream has one daemon for each session in place of one session server
@pytest.mark.requires("posix-command-line", reason="the case stops the server with SIGSTOP, a POSIX signal")
@pytest.mark.requires("live-any-shell", reason="only the Rust build has one session server, and lists off its main loop")
@pytest.mark.covers("msg.send", "session.select", "field:result.rejected")
def test_mail_that_waits_for_a_stopped_server_goes_to_the_session_that_was_active(launch):
    ctl, sid, pane = _relaunched_unshown(launch)
    (other,) = (node["id"] for node in sessions(ctl.tree()) if node.get("active"))
    assert_ok(ctl.request("session.split", other, mode="on"))
    ctl.wait_mounted(other, "right")
    address = f"{sid}:{pane}"
    # mail to a pane with no terminal records its live session, which each later mail to the pane checks in a listing
    assert_ok(ctl.request("msg.send", body="before", recipients=[address]))
    assert_ok(ctl.request("session.select", sid))
    ctl.wait_mounted(sid, "left")
    rows = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]["entries"]
    server = process_tree.parent(next(row["leaderPID"] for row in rows if row.get("sessionID") == sid))
    with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
        os.kill(server, signal.SIGSTOP)
        try:
            # only the session that is selected later has a right pane
            sent = pool.submit(ctl.request, "msg.send", body="in the stall", recipients=["active:left", "active:right"])
            time.sleep(0.5)  # the time in which the request reaches the app
            start = clock.monotonic()
            assert_ok(ctl.request("session.select", other))
            took = clock.monotonic() - start
            assert took < 1, f"a select took {took:.2f} s while the mail waited"
            assert not sent.done(), "the mail did not wait for the server"
        finally:
            os.kill(server, signal.SIGCONT)
        receipt = assert_ok(sent.result(timeout=20))
    assert receipt["delivered"] == [address]
    assert receipt["rejected"] == [{"address": "active:right", "reason": "unknown pane"}]
    for surface in find_session(ctl.tree(), other)["surfaces"]:
        assert_absent(surface, "pendingMessages")
    messages = assert_ok(ctl.request("msg.read", identity=address, ack=True))["messages"]
    assert [message["body"] for message in messages] == ["before", "in the stall"]


@pytest.mark.requires("posix-command-line", reason="the case stops the server with SIGSTOP, a POSIX signal")
@pytest.mark.requires("live-any-shell", reason="only the Rust build has one session server, and lists off its main loop")
@pytest.mark.covers("msg.send", "msg.read", "session.type")
def test_mail_and_text_that_wait_for_a_stopped_server_arrive_in_the_order_of_their_requests(launch):
    ctl, sid, pane = _relaunched_unshown(launch)
    address, marker = f"{sid}:{pane}", uuid.uuid4().hex[:12]
    assert_ok(ctl.request("session.type", sid, text=marker))
    rows = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]["entries"]
    server = process_tree.parent(next(row["leaderPID"] for row in rows if row.get("sessionID") == sid))
    waiting = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=10) as pool:
        os.kill(server, signal.SIGSTOP)
        try:
            for n in range(5):
                waiting.append(pool.submit(ctl.request, "msg.send", body=str(n), recipients=[address]))
                time.sleep(0.1)  # each request reaches the app before the next one
                waiting.append(pool.submit(ctl.request, "session.type", sid, text=str(n)))
                time.sleep(0.1)
            assert not any(answer.done() for answer in waiting), "a command did not wait for the server"
        finally:
            os.kill(server, signal.SIGCONT)
        for answer in waiting:
            assert_ok(answer.result(timeout=20))
    messages = assert_ok(ctl.request("msg.read", identity=address, ack=True))["messages"]
    assert [message["body"] for message in messages] == list("01234")
    assert ctl.wait_text(sid, rf"{marker}(\d{{5}})")[1] == "01234"
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.requires("posix-command-line", reason="the case stops the server with SIGSTOP, a POSIX signal")
@pytest.mark.requires("live-any-shell", reason="only the Rust build has one session server, and lists off its main loop")
@pytest.mark.covers("msg.read", "cli:msg read")
def test_a_read_that_times_out_while_the_server_is_stopped_leaves_the_mail(launch, cli):
    ctl, sid, pane = _relaunched_unshown(launch)
    address = f"{sid}:{pane}"
    assert_ok(ctl.request("msg.send", body="mail", recipients=[address]))
    rows = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]["entries"]
    server = process_tree.parent(next(row["leaderPID"] for row in rows if row.get("sessionID") == sid))
    os.kill(server, signal.SIGSTOP)
    try:
        read = cli.on(ctl.instance)("msg", "read", "--as", address, "--ack", "--wait", "--timeout", "0.1")
    finally:
        os.kill(server, signal.SIGCONT)
    assert (read.returncode, read.stdout, read.stderr) == (124, "", "timed out\n")
    messages = assert_ok(ctl.request("msg.read", identity=address, ack=True))["messages"]
    assert [message["body"] for message in messages] == ["mail"]
    assert_ok(ctl.request("session.close", sid))


def _show_document(ctl, sid, path, script, status):
    """Loads a document that runs `script` in the open page of `sid`, and waits until it ran: it sets `status` last."""
    cursor = ctl.events_baseline()
    done = f"{ctl.vocabulary.page_object}.request('session.status', {{args: {{status: '{status}'}}}})"
    path.write_text(f"<!doctype html><script>{script}; {done}</script>", encoding="utf-8")
    assert_ok(ctl.request("session.overlay.reload", sid))
    ctl.wait_event(cursor, "status", {"session": sid, "payload": {"status": status}})


@pytest.mark.requires("posix-command-line", reason="the case stops the server with SIGSTOP, a POSIX signal")
@pytest.mark.requires("live-any-shell", reason="only the Rust build has one session server, and lists off its main loop")
@pytest.mark.covers("msg.read", "session.overlay.reload")
def test_a_page_that_loads_again_while_its_read_waits_for_a_stopped_server_leaves_the_mail(launch):
    ctl, sid, pane = _relaunched_unshown(launch)
    (shown,) = (node["id"] for node in sessions(ctl.tree()) if node.get("active"))
    address = f"{sid}:{pane}"
    page = ctl.instance.root / "mail.html"
    page.write_text("<!doctype html><title>empty</title>", encoding="utf-8")
    assert_ok(ctl.request("session.overlay.open", shown, html=str(page), javascript=True))
    ctl.wait_tree(lambda tree: find_session(tree, shown)["htmlOverlays"][0]["state"] == "loaded")
    for body in ("first", "second"):
        assert_ok(ctl.request("msg.send", body=body, recipients=[address]))
    rows = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]["entries"]
    server = process_tree.parent(next(row["leaderPID"] for row in rows if row.get("sessionID") == sid))
    read = f"{ctl.vocabulary.page_object}.request('msg.read', {{args: {{identity: '{address}', ack: true}}}})"
    os.kill(server, signal.SIGSTOP)
    try:
        _show_document(ctl, shown, page, read, "active")
        _show_document(ctl, shown, page, "", "completed")
    finally:
        os.kill(server, signal.SIGCONT)

    def mail():
        # the mailbox can be empty for a moment, until the read of the old document is undone
        messages = assert_ok(ctl.request("msg.read", identity=address))["messages"]
        assert [message["body"] for message in messages] == ["first", "second"]
        return True

    wait_until(mail)
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.covers(
    "session.type", "session.text", "surface.cursor", "behavior:restore.live-session-survives-relaunch"
)
def test_an_unshown_session_after_a_relaunch_takes_typed_text_and_reads_back(launch):
    ctl, sid, pane = _relaunched_unshown(launch)
    realized = _realized(ctl, sid)
    assert assert_ok(ctl.request("session.text", sid))["pane"] == "left", "a read needs no terminal"
    cursor = assert_ok(ctl.request("surface.cursor", sid, paneID=pane))["cursor"]
    assert cursor["column"] >= 0
    marker = uuid.uuid4().hex[:12]
    typed = assert_ok(ctl.request("session.type", sid, text=f"printf '%s%s\\n' {marker[:6]} {marker[6:]}\n"))
    assert typed["pane"] == "left"
    ctl.wait_text(sid, rf"(?m)^{marker}")
    ctl.wait_text(sid, rf"(?m)^{marker}", paneID=pane)
    ctl.wait_text(sid, rf"(?m)^{marker}", lines=50)
    assert marker in assert_ok(ctl.request("session.text", sid, all=True))["text"]
    assert _realized(ctl, sid) == realized, "typing and reads did not show the session"

    assert_ok(ctl.request("session.select", sid))
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, rf"(?m)^{marker}")
    assert_ok(ctl.request("session.close", sid))
