"""A web address that a program in a session of another machine opens shows in the browser of the machine that presents
the session (`browser.open`, a Rust-only extension, `viewer-opens-urls`). A pane gets ngterm's opener as an `xdg-open`
on `PATH` after ngterm's bin dir (for a machine that has none), and as `BROWSER` when it inherits none on a machine with no display; the opener
sends the address to the origin, which hands it to the viewer over the presentation stream. The viewer opens a loopback
address through a forward to the origin, as a click on it.

The viewer's browser is the harness's no-op handler, made to write down what it gets; every address names port 25, so
nothing connects."""

import os
import re
from contextlib import contextmanager
from pathlib import Path
from urllib.parse import urlsplit

import pytest
from agterm_conformance.impls.base import NOOP_DESKTOP_ID
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import BOTH_ORIGINS, show_another, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("viewer-opens-urls", reason="upstream has no way for an origin's program to open an address"),
    pytest.mark.requires("posix-command-line", reason="the remote origin's sshd is POSIX only"),
    pytest.mark.requires("live-sessions", reason="the origin's session must be Live to attach from another machine"),
]

OVER_SSH = 30.0


@pytest.fixture
def browser(remote_viewer):
    """The addresses the viewer hands its browser, one per line."""
    received = remote_viewer.instance.root / f"browser-{os.urandom(4).hex()}.txt"
    handler = received.with_suffix(".sh")
    handler.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{received}'\n")
    handler.chmod(0o755)
    entry = Path(remote_viewer.instance.env["XDG_DATA_HOME"]) / "applications" / NOOP_DESKTOP_ID
    original = entry.read_text()
    entry.write_text(re.sub(r"^Exec=.*$", f"Exec={handler} %u", original, flags=re.M))
    try:
        yield lambda: received.read_text().splitlines() if received.exists() else []
    finally:
        entry.write_text(original)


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
    with _presented(origin, remote_viewer, remote_origin.host) as (sid, local):
        address = "http://192.0.2.10:25/from-the-origin?x=1#top"
        # through sh, as the login shell may be fish
        assert_ok(origin.request("session.type", sid, text=f"sh {script} '{address}'\n"))
        remote_viewer.wait_text(local, r"(?m)^opener-after-bin$", timeout=OVER_SSH)
        wait_until(lambda: browser() == [address], timeout=OVER_SSH)

        assert_ok(origin.request("session.type", sid, text=f"sh {script} 'http://localhost:25/on-the-origin?y=2'\n"))

        def forwarded():
            opened = browser()
            assert len(opened) == 2, opened
            return urlsplit(opened[1])

        local_address = wait_until(forwarded, timeout=OVER_SSH)
        assert (local_address.hostname, local_address.path, local_address.query) == (
            "127.0.0.1",
            "/on-the-origin",
            "y=2",
        )
        assert local_address.port not in (None, 25), local_address
