"""Link clicks in a program that runs on another machine resolve on that machine, as a user Ctrl-clicks them (upstream's
`linkClickPane` / `linkClickOrigin`, `LinkOpener.forwarding`, #999): a path in an origin's scratch opens from the
scratch's own directory, also on a mirror that leads that scratch and a pane (#1012), a session link there selects the
row of the origin's session, and a loopback web link in a remote pane or an origin scratch opens through an ssh forward
to that host, which a second click reuses. A forward whose ssh cannot reach the host shows its failure over the row, and
the next click tries again. In a remote pane whose program keeps the mouse, a Ctrl-click goes to the program and a
Ctrl+Shift-click opens the link on the viewer, a loopback one through a forward. A local pane opens a loopback link as
typed. The origin is another instance of the build, or
`ngterm-headless`, behind the harness's own sshd (`remote_origin`); clicks are XTest input on the viewer's private
Xvfb."""

import os
import re
import socket
import sys
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from urllib.parse import urlsplit
from urllib.request import urlopen

import pytest
from agterm_conformance.impls.base import NOOP_DESKTOP_ID
from agterm_conformance.loopback import serve
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's sessions must be Live"),
]

OVER_SSH = 30.0
HEADLESS = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)
ORIGINS = ["instance", HEADLESS]
CTRL = 0xFFE3
LINES = 80
TITLE = "Origin Link"
BODY = f"<!doctype html><title>{TITLE}</title><p>served on the origin</p>".encode()
# where a click lands in a pane: far enough right of its edge to sit on the link each line starts with
INTO_LINE = 24
# where a click lands past the end of a row that starts with `src/main.py:3`
PAST_PATH = 200


# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _xtest_host():
    if sys.platform != "linux":
        pytest.skip("the clicks are XTest input on the private Xvfb")


def _handler(seen):
    class Recorder(BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append(self.path)
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(BODY)))
            self.end_headers()
            self.wfile.write(BODY)

        def log_message(self, *args):
            pass

    return Recorder


@contextmanager
def _server():
    """A web server on the origin's loopback (this machine's), and the paths it was asked for."""
    seen = []
    with serve(_handler(seen)) as server:
        yield server, seen


def _free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def _project(origin):
    """A folder on the origin with `src/main.py`, which a scratch started in it names relatively."""
    folder = origin.instance.root / f"clicked-{os.urandom(4).hex()}"
    (folder / "src").mkdir(parents=True)
    (folder / "src" / "main.py").write_text("import sys\n\nprint('line three')\n")
    return folder


def _listed(origin, sid):
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )


def _origin_session(origin, cwd=None):
    """A session on the origin, which the origin's own window does not show, so the viewer leads it."""
    args = {"cwd": os.fspath(cwd)} if cwd else {}
    args["noSelect"] = True
    sid = assert_ok(origin.request("session.new", **args))["id"]
    origin.wait_mounted(sid, "left")
    _listed(origin, sid)
    return sid


def _attach(viewer, remote_origin, sid):
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    viewer.wait_tree(
        lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected",
        timeout=OVER_SSH,
    )
    return local


def _lead(tree, sid, kind="scratch"):
    surface = next((s for s in find_session(tree, sid)["surfaces"] if s["kind"] == kind), None)
    return (surface or {}).get("lead")


def _take_scratch(ui, viewer, local):
    """Takes over the origin's scratch shown on `local` through its lead cover; returns its frame."""
    viewer.wait_mounted(local, "scratch", timeout=OVER_SSH)
    viewer.wait_tree(lambda tree: _lead(tree, local) == "follower", timeout=OVER_SSH)
    cover = ui.ui_ids.expand("pane-lead-cover-{pane}", pane="scratch")
    frame = ui.frame(ui.find(cover))
    ui.mouse_click(ui.find(cover))
    ui.press("x")
    viewer.wait_tree(lambda tree: _lead(tree, local) == "leader", timeout=OVER_SSH)
    ui.absent(cover)
    return frame


def _scratch_frame(ui, viewer, local):
    """Shows the origin's scratch on `local` and takes it over; returns its frame, which its lead cover had."""
    assert_ok(ssh_bound_request(viewer, "session.scratch", local, mode="on"))
    return _take_scratch(ui, viewer, local)


def _fill(ctl, sid, pane, line, osc8=None, folder=None):
    """Types into `pane` of `sid` a script that fills it with `line` at the start of every row (an OSC 8 link to
    `osc8` when given), and waits until the pane shows it. `sh` runs the script, written in `folder` (the instance's
    root by default), as the login shell may be any. On a row attached from another machine the viewer types: it leads
    the pane, and a key typed on the origin takes the lead back."""
    text = f"\\033]8;;{osc8}\\033\\\\{line}\\033]8;;\\033\\\\" if osc8 else line
    stem = f"fill-{os.urandom(4).hex()}"
    script = (folder or ctl.instance.root) / f"{stem}.sh"
    script.write_text(
        f"clear\ni=0\nwhile [ $i -lt {LINES} ]; do printf '{text}\\n'; i=$((i+1)); done\nprintf 'filled-%s\\n' {stem}\n"
    )
    assert_ok(ctl.request("session.type", sid, pane=pane, text=f"sh {script}\n"))
    ctl.wait_text(sid, f"filled-{stem}", pane=pane, timeout=OVER_SSH)


def _post(ui, *events):
    from Xlib import X
    from Xlib.ext import xtest

    connection = ui.connection
    for event in events:
        if event in ("down", "up"):
            xtest.fake_input(connection, X.ButtonPress if event == "down" else X.ButtonRelease, 1)
        else:
            kind = X.KeyPress if event > 0 else X.KeyRelease
            xtest.fake_input(connection, kind, connection.keysym_to_keycode(abs(event)))
        connection.sync()


def _ctrl_click(ui, frame):
    """A Ctrl-click near the left edge of `frame` (x, y, width, height), a third of the way down. The pointer comes from
    elsewhere, as a user's does: the reference (Ghostty's Surface) finds a link only after a move."""
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    x, y, w, h = frame
    ui.move(window, offset=(0.9, 0.05))
    ui.move(window, offset=((x + INTO_LINE - wx) / ww, (y + h / 3 - wy) / wh))
    try:
        _post(ui, CTRL, "down", "up")
    finally:
        _post(ui, -CTRL)


def _pane_frame(ui):
    """The session's primary pane: the window right of the sidebar's rows."""
    wx, wy, ww, wh = ui.frame(ui.window())
    right = max(x + w for x, _, w, _ in (ui.frame(row) for row in ui.all("session-row")))
    return right + 8, wy + wh / 4, wx + ww - right - 8, wh / 2


def _pages(tree, local):
    return find_session(tree, local).get("htmlOverlays") or []


def _loaded(viewer, local):
    def loaded(tree):
        pages = _pages(tree, local)
        return len(pages) == 1 and pages[0]["state"] == "loaded" and pages[0].get("title") == TITLE

    (page,) = _pages(viewer.wait_tree(loaded, timeout=OVER_SSH), local)
    return page


def _close_page(viewer, local):
    assert_ok(viewer.request("session.overlay.close", local))
    viewer.wait_tree(lambda tree: not _pages(tree, local))


def _shot(ui, name):
    """A screenshot of the step into the folder `QA_SHOTS` names, when it names one."""
    folder = os.environ.get("QA_SHOTS")
    if folder:
        with open(os.path.join(folder, f"{name}.png"), "wb") as out:
            out.write(ui.screenshot())


def _hud(tree, local):
    return (find_session(tree, local).get("hud") or {}).get("message")


@pytest.mark.parametrize("remote_origin", ORIGINS, indirect=True)
@pytest.mark.covers("session.scratch", "live.attach")
def test_a_path_and_a_session_link_in_the_origin_scratch_resolve_on_the_origin(
    remote_origin, remote_viewer, ui_for, request
):
    origin = Ctl(remote_origin.instance)
    project = _project(origin)
    target = _origin_session(origin)
    sid = _origin_session(origin, cwd=project)
    rows = []
    try:
        rows.append(_attach(remote_viewer, remote_origin, target))
        local = _attach(remote_viewer, remote_origin, sid)
        rows.append(local)
        assert_ok(remote_viewer.request("session.select", local))
        ui = ui_for(remote_viewer)
        frame = _scratch_frame(ui, remote_viewer, local)

        _fill(remote_viewer, local, "scratch", "src/main.py:3", folder=origin.instance.root)
        _ctrl_click(ui, frame)
        shown = {"file": os.fspath(project / "src" / "main.py"), "language": "python", "line": 3}
        remote_viewer.wait_tree(
            lambda tree: [(page.get("text"), page["state"]) for page in _pages(tree, local)] == [(shown, "loaded")],
            timeout=OVER_SSH,
        )
        assert find_session(origin.tree(), sid).get("remoteOverlays"), "the origin opened the page for this machine"
        _shot(ui, f"scratch-path-{request.node.callspec.id}")
        _close_page(remote_viewer, local)

        _fill(remote_viewer, local, "scratch", "session-link", osc8=f"ngterm://session/{target}",
              folder=origin.instance.root)
        _ctrl_click(ui, frame)
        remote_viewer.wait_tree(lambda tree: find_session(tree, rows[0]).get("active") is True, timeout=OVER_SSH)
        _shot(ui, f"scratch-session-link-{request.node.callspec.id}")
    finally:
        for row in rows:
            remote_viewer.request("session.close", row)
        origin.request("session.close", sid)
        origin.request("session.close", target)


@pytest.mark.parametrize("remote_origin", ORIGINS, indirect=True)
@pytest.mark.covers("session.scratch", "live.attach")
def test_a_session_link_printed_where_a_path_was_under_a_still_pointer_opens_on_a_ctrl_click(
    remote_origin, remote_viewer, ui_for, request
):
    origin = Ctl(remote_origin.instance)
    project = _project(origin)
    target = _origin_session(origin)
    sid = _origin_session(origin, cwd=project)
    rows = []
    try:
        rows.append(_attach(remote_viewer, remote_origin, target))
        local = _attach(remote_viewer, remote_origin, sid)
        rows.append(local)
        assert_ok(remote_viewer.request("session.select", local))
        ui = ui_for(remote_viewer)
        frame = _scratch_frame(ui, remote_viewer, local)

        _fill(remote_viewer, local, "scratch", "src/main.py:3", folder=origin.instance.root)
        window = ui.window()
        wx, wy, ww, wh = ui.frame(window)
        x, y, _, h = frame
        ui.move(window, offset=(0.9, 0.05))
        # past the path's end on its row, where no link is until the session link's longer label covers it
        ui.move(window, offset=((x + PAST_PATH - wx) / ww, (y + h / 3 - wy) / wh))
        # from here the pointer stays still, Ctrl held before the session link takes the path's place
        _post(ui, CTRL)
        try:
            _fill(remote_viewer, local, "scratch", "session-link-" + "x" * 30, osc8=f"ngterm://session/{target}",
                  folder=origin.instance.root)
            ui.find("link-hover", name=re.compile(r"^Session: "))
            _post(ui, "down", "up")
        finally:
            _post(ui, -CTRL)
        remote_viewer.wait_tree(lambda tree: find_session(tree, rows[0]).get("active") is True, timeout=OVER_SSH)
        assert _pages(remote_viewer.tree(), local) == []
        _shot(ui, f"still-pointer-session-link-{request.node.callspec.id}")
    finally:
        for row in rows:
            remote_viewer.request("session.close", row)
        origin.request("session.close", sid)
        origin.request("session.close", target)


@pytest.mark.since("0.45.0")
@pytest.mark.parametrize("remote_origin", ORIGINS, indirect=True)
@pytest.mark.covers("session.scratch", "live.attach")
def test_a_path_clicked_in_the_origin_scratch_a_mirror_leads_opens_from_the_origin_on_that_mirror(
    remote_origin, remote_viewer, launch, ui_for, request
):
    origin = Ctl(remote_origin.instance)
    project = _project(origin)
    sid = _origin_session(origin, cwd=project)
    presenter = remote_viewer
    mirror = launch(path_prefix=remote_origin.viewer_path)
    rows = []
    try:
        presented = _attach(presenter, remote_origin, sid)
        rows.append((presenter, presented))
        presenter.wait_tree(
            lambda tree: find_session(tree, presented)["presentation"]["mode"] == "presenter", timeout=OVER_SSH
        )
        mirrored = _attach(mirror, remote_origin, sid)
        rows.append((mirror, mirrored))
        assert find_session(mirror.tree(), mirrored)["presentation"]["mode"] == "mirror"
        assert_ok(mirror.request("session.select", mirrored))
        assert_ok(ssh_bound_request(presenter, "session.scratch", presented, mode="on"))
        ui = ui_for(mirror)
        frame = _take_scratch(ui, mirror, mirrored)
        presenter.wait_tree(lambda tree: _lead(tree, presented) == "follower", timeout=OVER_SSH)
        # the origin takes a click only from a viewer that leads a pane, not the scratch alone (docs/backlog)
        mirror.wait_tree(lambda tree: _lead(tree, mirrored, "left") == "leader", timeout=OVER_SSH)

        _fill(mirror, mirrored, "scratch", "src/main.py:3", folder=origin.instance.root)
        _ctrl_click(ui, frame)
        shown = {"file": os.fspath(project / "src" / "main.py"), "language": "python", "line": 3}
        mirror.wait_tree(
            lambda tree: [(page.get("text"), page["state"]) for page in _pages(tree, mirrored)] == [(shown, "loaded")],
            timeout=OVER_SSH,
        )
        assert _hud(mirror.tree(), mirrored) is None
        assert find_session(origin.tree(), sid).get("remoteOverlays"), "the origin opened the page for the mirror"
        assert not _pages(presenter.tree(), presented), "the page opens on the mirror that clicked"
        _shot(ui, f"mirror-scratch-path-{request.node.callspec.id}")
        _close_page(mirror, mirrored)
    finally:
        for viewer, row in reversed(rows):
            viewer.request("session.close", row)
        origin.request("session.close", sid)


def _link(port):
    return f"http://localhost:{port}/path?q#frag"


def _click_frame(ui, viewer, local, pane):
    if pane == "scratch":
        return _scratch_frame(ui, viewer, local)
    return _pane_frame(ui)


@pytest.mark.parametrize("pane", ["left", "scratch"])
@pytest.mark.parametrize("remote_origin", ORIGINS, indirect=True)
@pytest.mark.covers("browser.links", "field:tree.session.htmlOverlays")
def test_a_loopback_link_clicked_on_the_origin_opens_through_a_forward_a_second_click_reuses(
    remote_origin, remote_viewer, ui_for, pane, request
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = None
    try:
        local = _attach(remote_viewer, remote_origin, sid)
        assert_ok(remote_viewer.request("session.select", local))
        assert_ok(remote_viewer.request("browser.links", mode="overlay"))
        ui = ui_for(remote_viewer)
        frame = _click_frame(ui, remote_viewer, local, pane)
        with _server() as (server, seen):
            port = server.server_port
            _fill(remote_viewer, local, pane, _link(port), folder=origin.instance.root)
            started = _forwards(remote_origin)
            _ctrl_click(ui, frame)
            first = urlsplit(_loaded(remote_viewer, local)["url"])
            _shot(ui, f"forward-{pane}-{request.node.callspec.id}")
            assert (first.hostname, first.path, first.query, first.fragment) == ("127.0.0.1", "/path", "q", "frag")
            assert first.port != port, "the origin's port is busy here: the forward takes another"
            assert seen == ["/path?q"], seen
            _close_page(remote_viewer, local)

            _ctrl_click(ui, frame)
            second = urlsplit(_loaded(remote_viewer, local)["url"])
            assert second.port == first.port, "a second click uses the same forward"
            assert seen == ["/path?q", "/path?q"], seen
            assert _forwards(remote_origin) == started + 1, "one ssh forward serves both clicks"
            _close_page(remote_viewer, local)
    finally:
        if local:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)


@contextmanager
def _origin_unreachable(remote_origin):
    """New ssh connections to the origin find nothing listening, as on a lost network; the open ones carry on."""
    client = remote_origin.client
    kept = client.config.read_text()
    port = f"  Port {remote_origin.proxy.port}\n"
    assert port in kept, kept
    client.config.write_text(kept.replace(port, f"  Port {_free_port()}\n"))
    try:
        yield
    finally:
        client.config.write_text(kept)


def _forwards(remote_origin):
    """How many port forwards the viewer's ssh has started."""
    return sum("-L" in argv for argv in remote_origin.client.invocations())


@pytest.mark.parametrize("remote_origin", ORIGINS, indirect=True)
@pytest.mark.covers("browser.links", "field:tree.session.hud")
def test_a_forward_that_fails_shows_over_the_row_and_the_next_click_tries_again(
    remote_origin, remote_viewer, ui_for, request
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = None
    try:
        local = _attach(remote_viewer, remote_origin, sid)
        assert_ok(remote_viewer.request("session.select", local))
        assert_ok(remote_viewer.request("browser.links", mode="overlay"))
        ui = ui_for(remote_viewer)
        frame = _pane_frame(ui)
        with _server() as (server, seen):
            _fill(remote_viewer, local, "left", _link(server.server_port), folder=origin.instance.root)
            with _origin_unreachable(remote_origin):
                _ctrl_click(ui, frame)
                failed = f"the port forward to {remote_origin.host} failed"
                remote_viewer.wait_tree(lambda tree: _hud(tree, local) == failed, timeout=OVER_SSH)
                _shot(ui, f"forward-failed-{request.node.callspec.id}")
            assert not _pages(remote_viewer.tree(), local)
            assert seen == []
            # a page that opens while the panel shows goes to the browser instead, as upstream's overlay rule says
            remote_viewer.wait_tree(lambda tree: _hud(tree, local) is None, timeout=OVER_SSH)

            started = _forwards(remote_origin)
            _ctrl_click(ui, frame)
            page = urlsplit(_loaded(remote_viewer, local)["url"])
            assert (page.path, page.query, page.fragment) == ("/path", "q", "frag"), page
            assert seen == ["/path?q"], seen
            assert _forwards(remote_origin) == started + 1, "the click after the failure starts another forward"
            _close_page(remote_viewer, local)
    finally:
        if local:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)


@pytest.mark.covers("browser.links", "field:tree.session.htmlOverlays")
def test_a_loopback_link_clicked_in_a_local_pane_opens_as_typed(ctl, ui, request):
    with _server() as (server, seen):
        address = _link(server.server_port)
        sid = assert_ok(ctl.request("session.new"))["id"]
        try:
            ctl.wait_mounted(sid, "left")
            assert_ok(ctl.request("browser.links", mode="overlay"))
            _fill(ctl, sid, "left", address)
            _ctrl_click(ui, _pane_frame(ui))
            assert _loaded(ctl, sid)["url"] == address
            _shot(ui, "local-pane")
            assert seen == ["/path?q"], seen
        finally:
            ctl.request("session.close", sid)


SHIFT = 0xFFE1
CAPTURING_PROBE = r"""
import os, sys, tty

tty.setraw(0)
cols, rows = os.get_terminal_size()
link = "\x1b]8;;" + sys.argv[1] + "\x1b\\"
end = "\x1b]8;;\x1b\\"
os.write(1, b"\x1b[?1000h\x1b[?1006h\x1b[2J\x1b[H")
for row in range(rows - 1):
    os.write(1, (link + "L" * (cols - 1) + end + "\r\n").encode())
os.write(1, b"probe-ready")
with open(sys.argv[2], "wb", buffering=0) as output:
    while data := os.read(0, 4096):
        output.write(data)
"""


@contextmanager
def _recorded_browser(instance):
    """The addresses `instance` hands its browser, one per line."""
    received = instance.root / f"browser-{os.urandom(4).hex()}.txt"
    handler = received.with_suffix(".sh")
    handler.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{received}'\n")
    handler.chmod(0o755)
    entry = Path(instance.env["XDG_DATA_HOME"]) / "applications" / NOOP_DESKTOP_ID
    original = entry.read_text()
    entry.write_text(re.sub(r"^Exec=.*$", f"Exec={handler} %u", original, flags=re.M))
    try:
        yield lambda: received.read_text().splitlines() if received.exists() else []
    finally:
        entry.write_text(original)


def _click(ui, frame, *keys):
    """A click with `keys` held near the left edge of `frame`, a third of the way down, after a move from elsewhere."""
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    x, y, w, h = frame
    ui.move(window, offset=(0.9, 0.05))
    ui.move(window, offset=((x + INTO_LINE - wx) / ww, (y + h / 3 - wy) / wh))
    try:
        _post(ui, *keys, "down", "up")
    finally:
        _post(ui, *(-key for key in reversed(keys)))


@pytest.mark.parametrize("remote_origin", ORIGINS, indirect=True)
@pytest.mark.covers("browser.links")
def test_ctrl_shift_click_on_a_link_in_a_remote_program_that_keeps_the_mouse_opens_it_on_the_viewer(
    remote_origin, remote_viewer, ui_for, request
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = None
    try:
        local = _attach(remote_viewer, remote_origin, sid)
        assert_ok(remote_viewer.request("session.select", local))
        assert_ok(remote_viewer.request("browser.links", mode="browser"))
        ui = ui_for(remote_viewer)
        frame = _pane_frame(ui)
        with _server() as (server, seen), _recorded_browser(remote_viewer.instance) as opened:
            port = server.server_port
            probe = origin.instance.root / f"capture-{os.urandom(4).hex()}.py"
            probe.write_text(CAPTURING_PROBE, encoding="utf-8")
            captured = probe.with_suffix(".input")
            words = [sys.executable, "-I", os.fspath(probe), _link(port), os.fspath(captured)]
            assert all(" " not in word for word in words)
            assert_ok(remote_viewer.request("session.type", local, text=" ".join(words) + "\n"))
            remote_viewer.wait_text(local, "probe-ready", timeout=OVER_SSH)

            _click(ui, frame, CTRL)
            ui.press("x")
            wait_until(lambda: captured.exists() and captured.read_bytes().endswith(b"x"), timeout=OVER_SSH)
            reports = captured.read_bytes()
            assert re.fullmatch(rb"\x1b\[<16;(\d+);(\d+)M\x1b\[<16;\1;\2mx", reports), reports
            assert opened() == [], "a Ctrl-click goes to the program, not to the browser"

            _click(ui, frame, CTRL, SHIFT)
            (address,) = wait_until(lambda: opened() or None, timeout=OVER_SSH)
            _shot(ui, f"ctrl-shift-{request.node.callspec.id}")
            forwarded = urlsplit(address)
            assert (forwarded.hostname, forwarded.path, forwarded.query) == ("127.0.0.1", "/path", "q"), address
            assert forwarded.port != port, address
            with urlopen(address, timeout=OVER_SSH) as reply:
                assert reply.read() == BODY
            assert seen == ["/path?q"], seen
            ui.press("y")
            wait_until(lambda: captured.read_bytes().endswith(b"y"), timeout=OVER_SSH)
            assert captured.read_bytes() == reports + b"y", "the program gets no report of the Ctrl+Shift-click"
    finally:
        if local:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
