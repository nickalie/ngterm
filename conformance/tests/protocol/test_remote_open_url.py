"""A web address that a program in a session of another machine opens shows in the browser of the machine that presents
the session (`browser.open`, a Rust-only extension, `viewer-opens-urls`). A pane gets ngterm's opener as an `xdg-open`
on `PATH` after ngterm's bin dir (for a machine that has none), and as `BROWSER` when it inherits none on a machine with no display; the opener
sends the address to the origin, which hands it to the viewer over the presentation stream. The viewer opens a loopback
address through a forward to the origin, as a click on it.

The browser is the harness's no-op handler, made to write down what it gets: the viewer's, and the origin's when no
viewer shows the session. An address on port 25 goes nowhere. The tests serve their loopback addresses from a real
server, and the viewer's browser loads them through the viewer's forward."""

import os
import re
import shutil
import sys
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler
from urllib.parse import urlsplit

import pytest
from agterm_conformance.impls.base import MINIMAL_PATH
from agterm_conformance.loopback import serve
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.recorded_browser import recorded_browser
from agterm_conformance.remote_origin import BOTH_ORIGINS, DESKTOP_ORIGIN, HEADLESS_ORIGIN, show_another, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("viewer-opens-urls", reason="upstream has no way for an origin's program to open an address"),
    pytest.mark.requires("posix-command-line", reason="the remote origin's sshd is POSIX only"),
    pytest.mark.requires("live-sessions", reason="the origin's session must be Live to attach from another machine"),
]

OVER_SSH = 30.0


@pytest.fixture
def browser(remote_viewer):
    """The viewer's browser: the addresses it gets, and the loopback pages it loads."""
    with recorded_browser(remote_viewer.instance, load=True) as recorded:
        yield recorded


def _follows(tree, sid):
    session = find_session(tree, sid)
    (left,) = [surface for surface in session["surfaces"] if surface["kind"] == "left"]
    assert left.get("lead") == "follower", left
    assert (session.get("presenters") or {}).get("presenter") is True, session.get("presenters")
    return True


@contextmanager
def _presented(origin, viewer, host):
    """An origin session whose pane follows `viewer`, which attached it: `(origin id, the viewer's row)`."""
    sid = assert_ok(origin.request("session.new"))["id"]
    rows = []
    try:
        origin.wait_mounted(sid, "left")
        show_another(origin, sid)
        local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=host))["id"]
        rows.append(local)
        viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"))
        origin.wait_tree(lambda tree: _follows(tree, sid))
        yield sid, local
    finally:
        for row in rows:
            assert_ok(viewer.request("session.close", row))
        assert_ok(origin.request("session.close", sid))


def _opener_script(instance):
    """A script that opens its argument through the `xdg-open` the pane finds on `PATH` right after ngterm's bin dir,
    and first prints `opener-after-bin` when the pane also kept the `BROWSER` the harness gives it."""
    script = instance.root / f"open-{os.urandom(4).hex()}.sh"
    script.write_text(
        "next=\nopener=\n"
        "for dir in $(printf '%s' \"$PATH\" | tr ':' ' '); do\n"
        "  if [ -n \"$next\" ]; then opener=$dir; break; fi\n"
        "  [ \"$dir\" = \"$GHOSTTY_BIN_DIR\" ] && next=1\n"
        "done\n"
        "[ \"$BROWSER\" = true ] && [ -x \"$opener/xdg-open\" ] && printf '%s-%s\\n' opener after-bin\n"
        "exec \"$opener/xdg-open\" \"$1\"\n"
    )
    return script


@BOTH_ORIGINS
def test_an_address_a_program_on_the_origin_opens_shows_in_the_viewers_browser(remote_origin, remote_viewer, browser):
    origin = Ctl(remote_origin.instance)
    script = _opener_script(remote_origin.instance)
    seen = []
    with serve(_handler(seen)) as server, _presented(origin, remote_viewer, remote_origin.host) as (sid, local):
        address = "http://192.0.2.10:25/from-the-origin?x=1#top"
        # through sh, as the login shell may be fish
        assert_ok(origin.request("session.type", sid, text=f"sh {script} '{address}'\n"))
        remote_viewer.wait_text(local, r"(?m)^opener-after-bin$", timeout=OVER_SSH)
        wait_until(lambda: browser.opened() == [address], timeout=OVER_SSH)

        port = server.server_port
        on_the_origin = f"http://localhost:{port}/on-the-origin?y=2"
        assert_ok(origin.request("session.type", sid, text=f"sh {script} '{on_the_origin}'\n"))

        def forwarded():
            opened = browser.opened()
            assert len(opened) == 2, opened
            return opened[1]

        forwarded_address = wait_until(forwarded, timeout=OVER_SSH)
        local_address = urlsplit(forwarded_address)
        assert (local_address.hostname, local_address.path, local_address.query) == (
            "127.0.0.1",
            "/on-the-origin",
            "y=2",
        )
        # the origin's server holds its port here too, so only a forward can answer on another one
        assert local_address.port != port, forwarded_address
        loaded = wait_until(lambda: browser.loaded().get(forwarded_address), timeout=OVER_SSH)
        assert loaded.get("body") == BODY.decode(), loaded
        assert seen == ["/on-the-origin?y=2"], seen


BODY = b"served on the origin"


def _handler(seen):
    class Recorder(BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append(self.path)
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(BODY)))
            self.end_headers()
            self.wfile.write(BODY)

        def log_message(self, *args):
            pass

    return Recorder


def _no_opener_of_its_own(instance):
    """A script that runs a program as on a machine with no `xdg-open` of its own: it first prints the `xdg-open` the
    pane finds (`first-ngterm` or `first-system`), then drops every `PATH` entry whose `xdg-open` is not ngterm's, and runs
    `xdg-open` on its first argument and the one after (printing each status as `xdg-open-N`), then a program that
    reads `BROWSER` (Python's `webbrowser`) on the third, with `BROWSER` naming the `xdg-open` found, as ngterm
    sets it on a machine with no display."""
    script = instance.root / f"bare-{os.urandom(4).hex()}.sh"
    script.write_text(
        "if grep -q 'Written by ngterm' \"$(command -v xdg-open)\"; then echo first-ngterm; else echo first-system; fi\n"
        "kept=\n"
        "for dir in $(printf '%s' \"$PATH\" | tr ':' ' '); do\n"
        "  if [ -x \"$dir/xdg-open\" ] && ! grep -q 'Written by ngterm' \"$dir/xdg-open\"; then continue; fi\n"
        "  kept=${kept:+$kept:}$dir\n"
        "done\n"
        "PATH=$kept\n"
        "export PATH\n"
        "xdg-open \"$1\"; echo \"xdg-open-$?\"\n"
        "[ -n \"$2\" ] && { xdg-open \"$2\"; echo \"xdg-open-$?\"; }\n"
        "[ -n \"$3\" ] && BROWSER=$(command -v xdg-open) "
        f"'{sys.executable}' -I -c 'import sys, webbrowser; print(\"reader-%s\" % webbrowser.open(sys.argv[1]))' \"$3\"\n"
        "echo bare-done\n"
    )
    return script


def _system_opener():
    return shutil.which("xdg-open", path=MINIMAL_PATH)


@BOTH_ORIGINS
def test_an_origin_with_no_opener_of_its_own_opens_what_its_programs_open_in_the_viewers_browser(
    remote_origin, remote_viewer
):
    """The user's case: Claude Code on a dev box with no desktop runs `xdg-open` on a server's address. A loopback
    address opens on the viewer through a forward that reaches the origin's server; a LAN address opens as it is; a
    program that reads `BROWSER` gets there too."""
    origin = Ctl(remote_origin.instance)
    script = _no_opener_of_its_own(remote_origin.instance)
    seen = []
    with (
        recorded_browser(remote_viewer.instance, load=True) as browser,
        serve(_handler(seen)) as server,
        _presented(origin, remote_viewer, remote_origin.host) as (sid, local),
    ):
        port = server.server_port
        loopback = f"http://127.0.0.1:{port}/from-xdg-open?a=1"
        lan = "http://100.64.0.7:25/on-the-lan"
        reader = f"http://localhost:{port}/from-browser?b=2"
        assert_ok(origin.request("session.type", sid, text=f"sh {script} '{loopback}' '{lan}' '{reader}'\n"))
        screen = remote_viewer.wait_text(local, r"bare-done", timeout=OVER_SSH).string
        first = "first-system" if _system_opener() else "first-ngterm"
        assert re.search(rf"(?m)^{first}$", screen), (first, screen)
        assert re.findall(r"(?m)^xdg-open-\d+$", screen) == ["xdg-open-0", "xdg-open-0"], screen
        assert re.search(r"(?m)^reader-True$", screen), screen

        # a loopback address opens once its forward is up, so after one that opens as it is
        opened = wait_until(lambda: (lambda got: got if len(got) == 3 else None)(browser.opened()), timeout=OVER_SSH)
        assert lan in opened, opened
        forwarded = {urlsplit(address).path: address for address in opened if address != lan}
        assert sorted(forwarded) == ["/from-browser", "/from-xdg-open"], opened
        for path, query in (("/from-xdg-open", "a=1"), ("/from-browser", "b=2")):
            local_address = urlsplit(forwarded[path])
            assert (local_address.hostname, local_address.query) == ("127.0.0.1", query), opened
            assert local_address.port != port, opened
        loaded = wait_until(lambda: (lambda got: got if len(got) == 2 else None)(browser.loaded()), timeout=OVER_SSH)
        assert {address: entry.get("body") for address, entry in loaded.items()} == {
            address: BODY.decode() for address in forwarded.values()
        }, loaded
        assert sorted(seen) == ["/from-browser?b=2", "/from-xdg-open?a=1"], seen


@pytest.mark.parametrize(
    ("remote_origin", "where"),
    [
        pytest.param("instance", "browser", marks=DESKTOP_ORIGIN.marks, id="instance"),
        pytest.param("headless", "refused", marks=HEADLESS_ORIGIN.marks, id="headless"),
    ],
    indirect=["remote_origin"],
)
def test_a_session_no_viewer_shows_opens_on_a_desktop_origin_and_a_headless_one_refuses(remote_origin, where):
    """With no viewer, a desktop origin opens the address in its own browser; `ngterm-headless` has none, so the
    opener fails with the reason and the program prints the address itself."""
    origin = Ctl(remote_origin.instance)
    script = _no_opener_of_its_own(remote_origin.instance)
    address = "http://127.0.0.1:25/nobody-shows-it"
    sid = assert_ok(origin.request("session.new", noSelect=True))["id"]
    try:
        origin.wait_mounted(sid, "left")
        if where == "browser":
            with recorded_browser(remote_origin.instance) as recorded:
                assert_ok(origin.request("session.type", sid, text=f"sh {script} '{address}'\n"))
                screen = origin.wait_text(sid, r"bare-done", timeout=OVER_SSH).string
                assert re.search(r"(?m)^xdg-open-0$", screen), screen
                wait_until(lambda: recorded.opened() == [address], timeout=OVER_SSH)
        else:
            assert_ok(origin.request("session.type", sid, text=f"sh {script} '{address}'\n"))
            screen = origin.wait_text(sid, r"bare-done", timeout=OVER_SSH).string
            assert "no viewer shows this session to open the address in" in screen.replace("\n", ""), screen
            assert re.search(r"(?m)^xdg-open-3$", screen), screen
    finally:
        assert_ok(origin.request("session.close", sid))
