"""The panel along the bottom of a pane attached from another machine (upstream's `RemotePaneNotice`), on a POSIX origin
(`remote_origin`, the staged `ngterm-headless`).

- The pane's attach ends while its program runs on at the origin: the test ends the origin's attach client, as a client
  the origin dropped. The pane attaches again and never shows "ended". It follows then, as after a restart on the
  origin: the next key takes the lead, and the ones after it go to the program. sshd runs
  the attach under the origin's login shell, so this holds on each login shell: the ended attach reaches the viewer as
  a status, not as ssh's lost link (255).
- The pane's attach ends and the origin cannot tell if the pane runs on (its CLI is gone): the reconnecting panel shows,
  the tree reports `reconnect`, the pane prints no exit line, and a key keeps the row and clears the backoff. When the
  origin can tell again, the pane attaches again.
- The pane's attach ends and the origin lists the pane stopped: the ended panel shows, the tree reports `attachEnded`,
  the pane prints no exit line, and a key closes the row while the origin keeps its session. An attach that ends so
  while its pane is hidden shows the same panel when the pane shows again.
- The link drops while the origin still answers (the connection is cut, or the origin's sshd for it ends): the pane
  attaches again and never shows "ended".
- The connection is lost and the origin does not answer: the panel shows, the tree reports the failed probes and what
  ssh said, and the reason line comes under the panel. A click on the panel retries at once: it clears the backoff
  (`reconnect.failures` 0), which only a click or a key does. When the origin answers again, the pane attaches again
  and the panel goes.

The panel is one accessible group named by its words (upstream combines its texts into one element), and the reason
line is a text named by its words. A screen reader can press the reconnecting card: the test retries with the
accessible press, as a screen reader does, and with the pointer."""

import contextlib
import os
import re
import shlex
import signal

import pytest
from agterm_conformance import process_tree
from agterm_conformance.impls.base import processes
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import attach_clients, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-any-shell", reason="the origin's session must be Live in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]

LOST_WORDS = "Reconnecting… · any key or click retries now"
EXIT_LINES = ("Process exited", "remote session is gone")
# A probe of an origin whose sshd does not answer fails at the viewer's ConnectTimeout (10 s); with room for a loaded
# host.
PROBE_TIMEOUT = 60.0
# An attach over ssh realizes its row and reports its lead in a second or two; with room for a loaded host.
OVER_SSH = 30.0


def _left(tree, sid):
    return next(surface for surface in find_session(tree, sid)["surfaces"] if surface["kind"] == "left")


def _end_attaches(remote_origin) -> list[int]:
    """Ends the origin's attach clients, as clients the origin dropped; their pids."""
    clients = attach_clients(remote_origin.machine.home)
    assert clients, "no attach client among the origin's logins"
    for pid in clients:
        os.kill(pid, signal.SIGTERM)
    return clients


@contextlib.contextmanager
def _no_cli(remote_origin):
    """The origin's logins find no CLI meanwhile, so the origin refuses each listing."""
    cli = remote_origin.machine.home / ".local" / "bin" / remote_origin.adapter.ctl_name
    away = cli.with_name("away")
    cli.rename(away)
    try:
        yield
    finally:
        away.rename(cli)


@contextlib.contextmanager
def _panes_listed_stopped(remote_origin):
    """The origin's `live list` shows each pane stopped meanwhile, as before a restart starts the new program."""
    cli = remote_origin.machine.home / ".local" / "bin" / remote_origin.adapter.ctl_name
    with _no_cli(remote_origin):
        real = shlex.quote(os.fspath(cli.with_name("away")))
        stopped = r"""sed -E 's/("observation": ?)"running"/\1"absent"/g'"""
        cli.write_text(
            f"""#!/bin/sh\ncase "$*" in *'live list'*) {real} "$@" | {stopped};; *) exec {real} "$@";; esac\n"""
        )
        cli.chmod(0o755)
        yield


def _login_sshd(pid: int) -> int:
    """The origin's sshd process that serves the login of attach client `pid`."""
    names = {pid: program for pid, program, _, _ in processes()}
    while (pid := process_tree.parent(pid)) > 1:
        if names.get(pid, "").startswith("sshd"):
            return pid
    raise AssertionError("no sshd above the attach client")


def _attach(remote_origin, viewer, name, **launch):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name=name, **launch))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
    )
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"), timeout=OVER_SSH)
    viewer.wait_tree(lambda tree: _left(tree, local).get("lead") == "leader", timeout=OVER_SSH)
    return origin, sid, local


def _reconnect(viewer, local):
    return _left(viewer.tree(), local).get("reconnect") or {}


@pytest.mark.upstream_bug(
    "ended-attach-of-a-running-pane-closes-on-a-key",
    reason="ControlServer+RemoteReconnect.swift attaches a pane again only after ssh's own 255, so the attach of a pane "
    "that runs on shows the ended panel, and the next key closes the row",
)
@pytest.mark.covers("live.attach", "tree", "ui:remote-pane-notice-{pane}")
def test_an_attach_that_ends_while_its_program_runs_on_attaches_again(remote_origin, remote_viewer, ui_for):
    origin, sid, local = _attach(remote_origin, remote_viewer, "notice-running", command="cat")
    try:
        ui = ui_for(remote_viewer)
        notice = ui.ui_ids.expand("remote-pane-notice-{pane}", pane="left")
        before = _end_attaches(remote_origin)

        def attached_again():
            left = _left(remote_viewer.tree(), local)
            if left.get("attachEnded"):
                pytest.fail("the pane showed ended for a program that runs on")
            return set(attach_clients(remote_origin.machine.home)) - set(before) and left.get("lead") is not None

        wait_until(attached_again, timeout=OVER_SSH)
        ui.absent(notice)
        ui.press("x")
        remote_viewer.wait_tree(lambda tree: _left(tree, local).get("lead") == "leader")
        ui.press("y")
        origin.wait_text(sid, r"(?m)^y\s*$")
        assert local in session_ids(remote_viewer.tree())
    finally:
        remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
        wait_until(lambda: sid not in session_ids(origin.tree()))


@pytest.mark.upstream_bug(
    "ended-attach-of-a-running-pane-closes-on-a-key",
    reason="ControlServer+RemoteReconnect.swift attaches a pane again only after ssh's own 255, so the attach of a pane "
    "that runs on shows the ended panel, and the next key closes the row",
)
@pytest.mark.covers("live.attach", "tree", "ui:remote-pane-notice-{pane}")
def test_an_attach_that_ends_while_the_origin_cannot_tell_waits_and_a_key_keeps_the_row(
    remote_origin, remote_viewer, ui_for
):
    origin, sid, local = _attach(remote_origin, remote_viewer, "notice-unknown")
    try:
        ui = ui_for(remote_viewer)
        notice = ui.ui_ids.expand("remote-pane-notice-{pane}", pane="left")
        ui.absent(notice)

        with _no_cli(remote_origin):
            before = _end_attaches(remote_origin)
            remote_viewer.wait_tree(lambda tree: "reconnect" in _left(tree, local), timeout=OVER_SSH)
            ui.find(notice, role="group", name=re.compile(rf"^Connection to .+ lost, {LOST_WORDS}"))
            text = assert_ok(remote_viewer.request("session.text", local, all=True))["text"]
            assert not any(line in text for line in EXIT_LINES), text
            wait_until(lambda: _reconnect(remote_viewer, local).get("failures", 0) >= 3, timeout=OVER_SSH)
            ui.press("x")
            # only a key, a click or a network change lowers the count
            wait_until(lambda: _reconnect(remote_viewer, local).get("failures", 3) < 3)
            assert "attachEnded" not in _left(remote_viewer.tree(), local)

        ui.press("x")
        wait_until(lambda: set(attach_clients(remote_origin.machine.home)) - set(before), timeout=OVER_SSH)
        remote_viewer.wait_tree(lambda tree: _left(tree, local).get("lead") is not None, timeout=OVER_SSH)
        ui.absent(notice)
        assert local in session_ids(remote_viewer.tree())
    finally:
        remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
        wait_until(lambda: sid not in session_ids(origin.tree()))


@pytest.mark.covers("live.attach", "tree", "ui:remote-pane-notice-{pane}")
def test_an_attach_that_ends_with_its_pane_stopped_shows_ended_and_a_key_closes_the_row(
    remote_origin, remote_viewer, ui_for
):
    origin, sid, local = _attach(remote_origin, remote_viewer, "notice-ended")
    try:
        ui = ui_for(remote_viewer)
        notice = ui.ui_ids.expand("remote-pane-notice-{pane}", pane="left")
        ui.absent(notice)
        assert _left(remote_viewer.tree(), local).get("attachEnded") is None

        with _panes_listed_stopped(remote_origin):
            _end_attaches(remote_origin)
            remote_viewer.wait_tree(lambda tree: _left(tree, local).get("attachEnded") is True, timeout=OVER_SSH)
        ui.find(notice, role="group", name=re.compile(r"^notice-ended on .+ ended, Any key closes$"))
        assert "reconnect" not in _left(remote_viewer.tree(), local)
        text = assert_ok(remote_viewer.request("session.text", local, all=True))["text"]
        assert not any(line in text for line in EXIT_LINES), text
        assert sid in session_ids(origin.tree())

        ui.press("x")
        remote_viewer.wait_tree(lambda tree: local not in session_ids(tree))
        local = None
        assert sid in session_ids(origin.tree())
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
        wait_until(lambda: sid not in session_ids(origin.tree()))


@pytest.mark.covers("live.attach", "tree", "ui:remote-pane-notice-{pane}")
def test_a_lost_connection_shows_the_panel_with_the_ssh_reason_and_a_click_retries(
    remote_origin, remote_viewer, ui_for
):
    origin, sid, local = _attach(remote_origin, remote_viewer, "notice-lost")
    try:
        ui = ui_for(remote_viewer)
        notice = ui.ui_ids.expand("remote-pane-notice-{pane}", pane="left")
        note = ui.ui_ids.expand("remote-reconnect-note-{pane}", pane="left")
        ui.absent(notice)

        with remote_origin.machine.unanswered():
            remote_origin.sever()
            remote_viewer.wait_tree(lambda tree: "reconnect" in _left(tree, local))
            ui.find(notice, role="group", name=re.compile(rf"^Connection to .+ lost, {LOST_WORDS}"))
            assert "attachEnded" not in _left(remote_viewer.tree(), local)

            wait_until(lambda: _reconnect(remote_viewer, local).get("failures", 0) >= 1, timeout=PROBE_TIMEOUT)
            ui.find(note, role="text", name=re.compile(r"ssh: \S"))
            ui.find(notice, role="group", name=re.compile(rf"lost, {LOST_WORDS}, .*ssh: \S"))
            assert _reconnect(remote_viewer, local).get("reason"), _reconnect(remote_viewer, local)

            ui.click(notice)
            wait_until(lambda: _reconnect(remote_viewer, local).get("failures") == 0)

            # The press resets the count but leaves the running probe: wait for it to fail before the pointer click.
            wait_until(lambda: _reconnect(remote_viewer, local).get("failures", 0) >= 1, timeout=PROBE_TIMEOUT)
            ui.mouse_click(notice)
            wait_until(lambda: _reconnect(remote_viewer, local).get("failures") == 0)

        remote_viewer.wait_tree(lambda tree: "reconnect" not in _left(tree, local), timeout=PROBE_TIMEOUT)
        ui.absent(notice)
        assert "attachEnded" not in _left(remote_viewer.tree(), local)
        assert sid in session_ids(origin.tree())
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
        wait_until(lambda: sid not in session_ids(origin.tree()))


@pytest.mark.covers("live.attach", "tree", "ui:remote-pane-notice-{pane}")
def test_an_attach_that_ends_while_its_pane_is_hidden_shows_ended_when_the_pane_shows(
    remote_origin, remote_viewer, ui_for
):
    origin, sid, local = _attach(remote_origin, remote_viewer, "notice-hidden")
    other = None
    try:
        ui = ui_for(remote_viewer)
        notice = ui.ui_ids.expand("remote-pane-notice-{pane}", pane="left")
        other = assert_ok(remote_viewer.request("session.new", name="notice-other"))["id"]
        assert_ok(remote_viewer.request("session.select", other))
        remote_viewer.wait_mounted(other, "left")

        with _panes_listed_stopped(remote_origin):
            _end_attaches(remote_origin)
            remote_viewer.wait_tree(lambda tree: _left(tree, local).get("attachEnded") is True, timeout=OVER_SSH)

        assert_ok(remote_viewer.request("session.select", local))
        ui.find(notice, role="group", name=re.compile(r"^notice-hidden on .+ ended, Any key closes$"))
        assert "reconnect" not in _left(remote_viewer.tree(), local)
        assert sid in session_ids(origin.tree())

        ui.press("x")
        remote_viewer.wait_tree(lambda tree: local not in session_ids(tree))
        local = None
        assert sid in session_ids(origin.tree())
        assert other in session_ids(remote_viewer.tree())
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)
        if other is not None:
            remote_viewer.request("session.close", other)
        origin.request("session.close", sid)
        wait_until(lambda: sid not in session_ids(origin.tree()))


@pytest.mark.parametrize("drop", ["connection-cut", "origin-sshd-ended"])
@pytest.mark.covers("live.attach", "tree", "ui:remote-pane-notice-{pane}")
def test_a_link_dropped_while_the_origin_answers_attaches_again_and_never_shows_ended(
    remote_origin, remote_viewer, ui_for, drop
):
    origin, sid, local = _attach(remote_origin, remote_viewer, f"notice-{drop}")
    try:
        ui = ui_for(remote_viewer)
        notice = ui.ui_ids.expand("remote-pane-notice-{pane}", pane="left")
        before = attach_clients(remote_origin.machine.home)
        assert before, "no attach client among the origin's logins"

        if drop == "connection-cut":
            remote_origin.sever()
        else:
            for pid in {_login_sshd(pid) for pid in before}:
                os.kill(pid, signal.SIGKILL)

        def attached_again():
            left = _left(remote_viewer.tree(), local)
            if left.get("attachEnded"):
                pytest.fail("the pane showed ended for a dropped link")
            again = set(attach_clients(remote_origin.machine.home)) - set(before)
            return again and left.get("lead") == "leader" and "reconnect" not in left

        wait_until(attached_again, timeout=PROBE_TIMEOUT)
        ui.absent(notice)
        assert _left(remote_viewer.tree(), local).get("attachEnded") is None
        assert sid in session_ids(origin.tree())
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
        wait_until(lambda: sid not in session_ids(origin.tree()))
