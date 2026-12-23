"""A remote window's connection strip over its terminals (upstream's `RemoteConnectionStrip`): before its server
answers the strip says `Connecting to <host>…`; while the server cannot be reached it says `Disconnected: <reason>.
Retrying.`, a desktop window closed on its host with that reason; and while actions have an outcome the window could
not learn it counts them, with a Dismiss that forgets them.

The unreachable server is a host no ssh can reach: the viewer's PATH starts with an `ssh` that fails at once, and a
build that runs another `ssh` gets a host name that never resolves (`.invalid`). The server that has not answered yet
is an `ssh` on PATH whose connection check never answers, until the viewer gives it up. The closed window needs a desktop
app behind the harness's sshd (`remote_origin` of kind `instance`), and the lost reply a real server
(`remote_origin`'s `ngterm-headless`) stopped with SIGSTOP after it took the action; so those cases need a POSIX host
and a Live origin in any login shell, which only the Rust build claims."""

import os
import signal
import stat
import threading

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ORIGIN_HOST
from agterm_conformance.wait import WaitTimeout, wait_remotes, wait_until

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the stand-in ssh is a POSIX shell script"),
    pytest.mark.since("0.42.0"),
]

UNREACHABLE = "ngterm-ui-unreachable.invalid"
FAILING_SSH = "#!/bin/sh\necho 'ssh: Could not resolve hostname: Name or service not known' >&2\nexit 255\n"
SILENT = "ngterm-ui-silent.invalid"
# the master check and the master start never answer, so the window connects until both 15 s deadlines end; the
# sleep outlasts each and ends soon after a viewer that stopped first. `ssh -G` prints its config at once and the rest
# fail at once, as ssh's own do, so no ssh is left running behind a shell the viewer ended
SILENT_SSH = (
    '#!/bin/sh\ncase " $* " in *" -G "*) exit 0 ;; *" -O check "*|*" -M "*) exec sleep 40 ;; esac\nexit 255\n'
)
# the longest the open's answer may take while the window connects, with room for a loaded host
OPENED = 120.0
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


def _open(viewer, host):
    """`window.remote.open` answers once the window settles, up to 20 s later: past the client's default wait."""
    reply = viewer.instance.client().send({"cmd": "window.remote.open", "args": {"host": host}}, timeout=OPENED)
    return assert_ok(reply)["id"]


def _window_of(viewer, host):
    nodes = assert_ok(viewer.request("window.list"))["windows"]
    return next((node["id"] for node in nodes if (node.get("remote") or {}).get("host") == host), None)


def _ssh_on_path(tmp_path, body):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    ssh = bin_dir / "ssh"
    ssh.write_text(body)
    ssh.chmod(ssh.stat().st_mode | stat.S_IXUSR)
    return bin_dir


def _strip_text(ui, ui_id, prefix=""):
    """The strip's notice starting with `prefix`, among the words the strip shows ([`Driver.texts`]): macOS keeps the
    id on the strip and the notice on an unnamed child."""

    def read():
        texts = [text for element in ui.all(ui_id) for text in ui.texts(element)]
        return next((text for text in texts if text.startswith(prefix)), None)

    try:
        return wait_until(read, timeout=ui.timeout)
    except WaitTimeout:
        pytest.fail(f"no {ui_id} text starting with {prefix!r}:\n{ui.tree_dump()}")


@pytest.mark.covers("window.remote.open", "field:window.remote", "ui:remote-connection")
def test_a_server_no_ssh_reaches_shows_disconnected_with_its_reason(launch, ui_for, tmp_path):
    viewer = launch(path_prefix=[_ssh_on_path(tmp_path, FAILING_SSH)])
    ui = ui_for(viewer)
    ui.absent("remote-connection")

    window = _open(viewer, UNREACHABLE)

    remote = wait_until(
        lambda: (node := _remote(viewer, window)).get("state") == "disconnected" and node, timeout=CONNECT
    )
    assert remote["reason"], remote
    notice = _strip_text(ui, "remote-connection", "Disconnected: ")
    assert notice.endswith(". Retrying."), notice
    assert not ui.all("remote-unknown")


@pytest.mark.covers("window.remote.open", "field:window.remote", "ui:remote-connection")
def test_a_server_that_has_not_answered_shows_connecting(launch, ui_for, tmp_path):
    """`window.remote.open` answers once the window stops connecting or its own wait ends, so the open waits on a
    thread while the strip is read."""
    viewer = launch(path_prefix=[_ssh_on_path(tmp_path, SILENT_SSH)])
    ui = ui_for(viewer)
    replies = []
    payload = {"cmd": "window.remote.open", "args": {"host": SILENT}}
    opening = threading.Thread(target=lambda: replies.append(viewer.instance.client().send(payload, timeout=OPENED)))
    opening.start()
    try:
        window = wait_until(lambda: _window_of(viewer, SILENT))
        assert _remote(viewer, window) == {"host": SILENT, "state": "connecting"}

        notice = _strip_text(ui, "remote-connection", "Connecting to ")

        assert notice == f"Connecting to {SILENT}…", notice
        assert not ui.all("remote-unknown")
    finally:
        assert clock.join(opening, OPENED + 10), "window.remote.open got no answer"
    assert replies[0].ok, replies[0].raw


@pytest.mark.since("0.43.0")
@pytest.mark.requires("live-any-shell", reason="the origin's sessions must be Live in any login shell")
@pytest.mark.parametrize("remote_origin", ["instance"], indirect=True)
@pytest.mark.covers("window.remote.open", "window.close", "field:window.remote", "ui:remote-connection")
def test_a_desktop_window_closed_on_its_host_shows_why(remote_origin, remote_viewer, ui_for):
    """Upstream's #1018: a desktop window that closes on its host ends its stream with a refusal the viewer retries,
    and the strip shows that reason, the whole of it, so the user reads why the window went still."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    ui = ui_for(viewer)
    shown = assert_ok(origin.request("window.new", name="closing-here"))["id"]
    reply = viewer.instance.client().send(
        {"cmd": "window.remote.open", "args": {"host": ORIGIN_HOST, "originWindow": shown}}, timeout=OPENED
    )
    window = assert_ok(reply)["id"]
    try:
        wait_until(lambda: _remote(viewer, window).get("state") == "connected", timeout=CONNECTED)
        assert_ok(origin.request("window.close", shown))

        remote = wait_until(
            lambda: (node := _remote(viewer, window)).get("state") == "disconnected" and node, timeout=CONNECTED
        )
        assert remote["reason"].startswith("window closing-here is closed on "), remote
        notice = _strip_text(ui, "remote-connection", "Disconnected: ")
        assert notice == f"Disconnected: {remote['reason']}. Retrying.", notice
        assert not ui.all("remote-unknown")
    finally:
        assert_ok(viewer.request("window.close", window))
        assert_ok(origin.request("window.delete", shown))


def _titles(ctl, **args):
    return {entry["title"] for entry in assert_ok(ctl.request("recent.list", **args))["recent"]}


def _closed(ctl, name, **args):
    """A row made and closed by `ctl`, so its entry is in Open Recent."""
    sid = assert_ok(ctl.request("session.new", name=name, **args))["id"]
    wait_until(lambda: sid in session_ids(assert_ok(ctl.request("tree", **args))))
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.43.0")
@pytest.mark.requires("live-any-shell", reason="the origin's sessions must be Live in any login shell")
@pytest.mark.parametrize("remote_origin", ["instance"], indirect=True)
@pytest.mark.covers(
    "window.remote.open", "recent.clear", "field:window.remote", "ui:pick-palette", "ui:palette-item-{item}",
    "ui:session-row",
)
def test_the_menu_asks_which_desktop_window_and_its_clear_menu_clears_that_window_alone(
    remote_origin, remote_viewer, ui_for
):
    """Upstream's #1018: File > Open Remote Window... asks in the window's picker which of a desktop host's windows to
    open, and opens it as "HOST · NAME". That window's Open Recent > Clear Menu clears the entries of its own window on
    the host, not those of the host's other windows or this machine's."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    ui = ui_for(viewer)
    conf = viewer.instance.state_dir / "config" / "remotes.conf"
    # until the app has checked the first host, the menu keeps the empty list, as upstream's does
    wait_remotes(viewer, conf, f"{ORIGIN_HOST} Origin\n", [{"destination": ORIGIN_HOST, "label": "Origin"}])
    nodes = assert_ok(origin.request("window.list"))["windows"]
    (shown,) = [node for node in nodes if node["open"] and not node.get("remote")]
    other = assert_ok(origin.request("window.new", name="notes"))["id"]
    home = next(node["id"] for node in assert_ok(viewer.request("window.list"))["windows"] if not node.get("remote"))
    row = assert_ok(origin.request("session.new", name="shown-row", window=shown["id"]))["id"]
    window = None
    try:
        _closed(origin, "closed-elsewhere", window=other)
        _closed(origin, "closed-in-shown", window=shown["id"])
        _closed(viewer, "closed-here", window=home)
        before = {node["id"] for node in assert_ok(viewer.request("window.list"))["windows"]}

        ui.menu("File", "Open Remote Window…")
        ui.find("pick-palette", timeout=CONNECTED)
        ui.find(ui.ui_ids.expand("palette-item-{item}", item=other), timeout=CONNECTED)
        ui.click(ui.ui_ids.expand("palette-item-{item}", item=shown["id"]))

        def opened():
            return [n["id"] for n in assert_ok(viewer.request("window.list"))["windows"] if n["id"] not in before]

        (window,) = wait_until(opened, timeout=OPENED)
        wait_until(lambda: _remote(viewer, window).get("state") == "connected", timeout=CONNECTED)
        assert _remote(viewer, window)["originWindow"] == shown["id"]
        names = {n["id"]: n["name"] for n in assert_ok(viewer.request("window.list"))["windows"]}
        assert names[window] == f"{ORIGIN_HOST} · {shown['name']}", names

        ui.mouse_click(wait_until(
            lambda: next((r for r in ui.all("session-row") if ui.text(r) == "shown-row"), None), timeout=CONNECTED
        ))
        ui.menu("File", "Open Recent", "Clear Menu")

        wait_until(lambda: "closed-in-shown" not in _titles(origin), timeout=CONNECTED)
        assert "closed-elsewhere" in _titles(origin)
        assert "closed-here" in _titles(viewer, window=home)
    finally:
        if window:
            assert_ok(viewer.request("window.close", window))
        assert_ok(origin.request("session.close", row))
        assert_ok(origin.request("window.close", other))
        assert_ok(origin.request("window.delete", other))
        assert_ok(origin.request("recent.clear"))
        assert_ok(viewer.request("recent.clear", window=home))


@pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell")
@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
@pytest.mark.covers(
    "window.remote.open",
    "session.rename",
    "field:window.remote",
    "field:tree.session.pending",
    "ui:remote-unknown",
    "ui:remote-connection",
)
def test_a_lost_reply_is_counted_until_its_dismiss(remote_origin, remote_viewer, ui_for):
    """The server stopped after the window took a rename: once its reply is given up the strip counts one action with
    an unknown outcome, and its Dismiss clears the mark and the strip."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    ui = ui_for(viewer)
    sid = assert_ok(origin.request("session.new", name="lost-reply"))["id"]
    pid = remote_origin.instance.process.pid
    try:
        window = _open(viewer, ORIGIN_HOST)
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
        ui.absent("remote-connection")
    finally:
        assert_ok(origin.request("session.close", sid))
        wait_until(lambda: sid not in session_ids(origin.tree()))
