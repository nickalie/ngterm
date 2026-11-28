"""A remote window's connection strip over its terminals (upstream's `RemoteConnectionStrip`): while its server
cannot be reached the strip says `Disconnected: <reason>. Retrying.`, and while actions have an outcome the window
could not learn it counts them, with a Dismiss that forgets them.

The unreachable server is a host no ssh can reach: the viewer's PATH starts with an `ssh` that fails at once, and a
build that runs another `ssh` gets a host name that never resolves (`.invalid`). The lost reply needs a real server
(`remote_origin`'s `ngterm-headless`) stopped with SIGSTOP after it took the action, so that case needs a POSIX host and
a Live origin in any login shell, which only the Rust build claims."""

import os
import signal
import stat
import threading

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ORIGIN_HOST
from agterm_conformance.wait import WaitTimeout, wait_until

pytestmark = [
    pytest.mark.since("0.42.0"),
    pytest.mark.requires("posix-command-line", reason="the stand-in ssh is a POSIX shell script"),
]

UNREACHABLE = "ngterm-ui-unreachable.invalid"
FAILING_SSH = "#!/bin/sh\necho 'ssh: Could not resolve hostname: Name or service not known' >&2\nexit 255\n"
# the window's first answer: a `version` probe over ssh, which fails at once here
CONNECT = 60.0
# the window's first snapshot after its probe and catalog stream
CONNECTED = 60.0
# the action's reply deadline, after which its outcome is unknown, with room for a loaded host
LOST_REPLY = 75.0
# after the server runs again: the next retry (at most 30 s away), its probe and its snapshot
RECONNECT = 90.0


def _remote(viewer, window):
    for node in assert_ok(viewer.request("window.list"))["windows"]:
        if node["id"] == window:
            return node.get("remote") or {}
    pytest.fail(f"window {window} is not in window.list")


def _strip_text(ui, ui_id, prefix=""):
    """The strip's notice starting with `prefix`: the text of an element carrying the strip's id, its text element's
    where the platform passes the id down to it, else the strip's own name or value."""

    def read():
        texts = [ui.text(element) for element in ui.all(ui_id)]
        return next((text for text in texts if text and text.startswith(prefix)), None)

    try:
        return wait_until(read, timeout=ui.timeout)
    except WaitTimeout:
        pytest.fail(f"no {ui_id} text starting with {prefix!r}:\n{ui.tree_dump()}")


@pytest.mark.covers("window.remote.open", "field:window.remote", "ui:remote-connection")
def test_a_server_no_ssh_reaches_shows_disconnected_with_its_reason(launch, ui_for, tmp_path):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    ssh = bin_dir / "ssh"
    ssh.write_text(FAILING_SSH)
    ssh.chmod(ssh.stat().st_mode | stat.S_IXUSR)
    viewer = launch(path_prefix=[bin_dir])
    ui = ui_for(viewer)
    ui.absent("remote-connection")

    window = assert_ok(viewer.request("window.remote.open", host=UNREACHABLE))["id"]

    remote = wait_until(
        lambda: (node := _remote(viewer, window)).get("state") == "disconnected" and node, timeout=CONNECT
    )
    assert remote["reason"], remote
    notice = _strip_text(ui, "remote-connection", "Disconnected: ")
    assert notice.endswith(". Retrying."), notice
    assert not ui.all("remote-unknown")


@pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell")
@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
@pytest.mark.covers(
    "window.remote.open", "session.rename", "field:window.remote", "field:tree.session.pending", "ui:remote-unknown"
)
def test_a_lost_reply_is_counted_until_its_dismiss(remote_origin, remote_viewer, ui_for):
    """The server stopped after the window took a rename: once its reply is given up the strip counts one action with
    an unknown outcome, and its Dismiss clears the mark and the strip."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    ui = ui_for(viewer)
    sid = assert_ok(origin.request("session.new", name="lost-reply"))["id"]
    pid = remote_origin.instance.process.pid
    try:
        window = assert_ok(viewer.request("window.remote.open", host=ORIGIN_HOST))["id"]
        wait_until(lambda: _remote(viewer, window).get("state") == "connected", timeout=CONNECTED)
        wait_until(lambda: sid in session_ids(assert_ok(viewer.request("tree", window=window))), timeout=CONNECTED)
        replies = []
        os.kill(pid, signal.SIGSTOP)
        try:
            payload = {"cmd": "session.rename", "target": sid, "args": {"name": "lost-name"}}
            rename = threading.Thread(
                target=lambda: replies.append(viewer.instance.client().send(payload, timeout=LOST_REPLY + 30))
            )
            rename.start()
            assert clock.join(rename, LOST_REPLY + 40), "the rename got no answer"
            assert not replies[0].ok, replies[0].raw
            wait_until(lambda: {op["state"] for op in _remote(viewer, window).get("operations", [])} == {"unknown"})

            notice = _strip_text(ui, "remote-unknown", "1 action")
            assert notice == f"1 action on {ORIGIN_HOST} with an unknown outcome", notice
            ui.click(ui.find("remote-unknown", role="button", name="Dismiss"))

            wait_until(lambda: "operations" not in _remote(viewer, window), timeout=ui.timeout)
            ui.absent("remote-unknown")
            tree = assert_ok(viewer.request("tree", window=window))
            assert "pending" not in find_session(tree, sid), find_session(tree, sid)
        finally:
            os.kill(pid, signal.SIGCONT)
        wait_until(lambda: _remote(viewer, window).get("state") == "connected", timeout=RECONNECT)
    finally:
        assert_ok(origin.request("session.close", sid))
        wait_until(lambda: sid not in session_ids(origin.tree()))
