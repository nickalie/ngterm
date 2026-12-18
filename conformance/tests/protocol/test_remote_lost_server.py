"""Two windows on one origin whose session server dies: every row reads ended in both windows and on the origin, also
when a viewer's guard attach comes before the origin's own pane attaches again. That attach prints the guard's line
and exits 1. The ngterm-session test `cli.rs` checks that it creates no session: a guard session ends too fast for a
sample here to see it. A program that exits with code 1 is an exit: its row closes and does not read ended. The
origin is a real `ngterm-headless`, as in test_remote_window_panes.py."""

import os
import signal
import time
from contextlib import ExitStack

import pytest
from agterm_conformance.impls import base
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ORIGIN_HOST, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.42.0"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.requires("posix-shell", reason="the test types `exit 1` into the origin pane's shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]

# The window's first snapshot comes after an ssh `version` probe and an ssh catalog stream.
CONNECT = 60.0
# What a viewer's gone guard prints (`ngterm_core::remote::ssh::SESSION_GONE`).
GONE = "ngterm: remote session is gone"
# Longer than the origin pane's reattach window, so a pane that took a guard's exit for its own would close its row.
SETTLE = 10.0


def _window(viewer):
    wid = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=ORIGIN_HOST))["id"]

    def connected():
        nodes = assert_ok(viewer.request("window.list"))["windows"]
        return next(node for node in nodes if node["id"] == wid)["remote"]["state"] == "connected"

    wait_until(connected, timeout=CONNECT)
    return wid


def _rows(viewer, window, sids, **fields):
    """Waits until the window's row of each of `sids` holds `fields`; None means omitted."""

    def settled():
        tree = assert_ok(viewer.request("tree", window=window))
        for sid in sids:
            assert sid in session_ids(tree), f"no row of {sid}"
            row = find_session(tree, sid)
            assert {name: row.get(name) for name in fields} == fields, (sid, row)
        return True

    settled.__qualname__ = f"the rows of {sids} reading {fields}"
    wait_until(settled, timeout=CONNECT)


def _live(origin):
    vocabulary = origin.vocabulary
    return assert_ok(origin.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]


def _guard_attaches(origin, endpoint, daemons):
    """A viewer's attach of each of `daemons` with the gone guard, all at once, in the origin pane's reattach window:
    each prints the guard's line and exits 1."""
    with ExitStack() as stack:
        start = origin.vocabulary.leading_client
        clients = [stack.enter_context(start(origin.instance, endpoint, daemon)) for daemon in daemons]
        for client in clients:
            wait_until(lambda client=client: client.process.poll() is not None, timeout=CONNECT)
            wait_until(lambda client=client: GONE in client.output(), timeout=CONNECT)
            assert client.process.returncode == 1, (client.process.args, client.output())


@pytest.mark.covers("window.remote.open", "live.list", "live.tree", "field:tree.session.ended")
def test_a_dead_session_server_ends_every_row_in_two_windows_also_after_a_guard_attach(
    remote_origin, remote_viewer, launch
):
    origin, first = Ctl(remote_origin.instance), remote_viewer
    second = launch(path_prefix=remote_origin.viewer_path)
    windows = [(second, _window(second)), (first, _window(first))]
    sids = [assert_ok(origin.request("session.new", name=name))["id"] for name in ("north", "middle", "south")]
    try:
        assert_ok(origin.request("session.split", sids[1], mode="on"))
        for viewer, window in windows:
            _rows(viewer, window, sids, ended=None)

        def running():
            entries = [entry for entry in _live(origin) if entry.get("sessionID") in sids]
            return sum(entry["observation"] == "running" for entry in entries) == 4 and entries

        lost = {entry["daemon"] for entry in wait_until(running, timeout=CONNECT)}
        endpoint = assert_ok(origin.request(origin.vocabulary.command("live.tree")))["remote"]["endpoint"]
        servers = base.session_servers(remote_origin.instance.live_dir, origin.vocabulary)
        for pid in servers:
            # Windows has no SIGKILL: os.kill there ends the process with TerminateProcess
            os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))
        wait_until(
            lambda: not {*servers} & {*base.session_servers(remote_origin.instance.live_dir, origin.vocabulary)},
            timeout=CONNECT,
        )
        _guard_attaches(origin, endpoint, lost)
        for viewer, window in windows:
            _rows(viewer, window, sids, ended=True)
        deadline = time.monotonic() + SETTLE
        while time.monotonic() < deadline:
            for sid in sids:
                assert find_session(origin.tree(), sid).get("ended") is True, sid
            time.sleep(0.5)
        for viewer, window in windows:
            _rows(viewer, window, sids, ended=True)
    finally:
        for sid in sids:
            origin.request("session.close", sid)
    for viewer, window in windows:
        wait_until(
            lambda: not {*sids} & {*session_ids(assert_ok(viewer.request("tree", window=window)))}, timeout=CONNECT
        )


@pytest.mark.covers("window.remote.open", "session.type", "field:tree.session.ended")
def test_a_shell_that_exits_with_code_1_closes_its_row_in_the_window_and_never_reads_ended(
    remote_origin, remote_viewer
):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    window = _window(viewer)
    sid = assert_ok(origin.request("session.new", name="failing"))["id"]
    closed = False
    try:
        _rows(viewer, window, [sid], ended=None)
        origin.wait_mounted(sid, "left")
        assert_ok(origin.request("session.type", sid, text="exit 1\n"))

        def gone_or_ended():
            tree = assert_ok(viewer.request("tree", window=window))
            row = find_session(tree, sid) if sid in session_ids(tree) else None
            assert row is None or row.get("ended") is True, "the row still runs"
            return ("row", row)

        _, row = wait_until(gone_or_ended, timeout=CONNECT)
        assert row is None, f"the exit read as ended: {row}"
        wait_until(lambda: sid not in session_ids(origin.tree()), timeout=CONNECT)
        closed = True
    finally:
        if not closed:
            origin.request("session.close", sid)
