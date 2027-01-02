"""A `cursor-style-blink` of the user holds the cursor's blink against a program's DEC mode 12, as in Ghostty
(`src/termio/stream_handler.zig`'s `setMode`), and the program reads the held value back (DECRQM). On a session attached
from another machine the value is that of the user whose terminal leads."""

import os
import shlex
import sys

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import BOTH_ORIGINS, ssh_bound_request

pytestmark = [
    pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd"),
    pytest.mark.requires("posix-command-line", reason="the probe program reads its terminal through /dev/tty"),
    pytest.mark.requires("live-sessions", reason="the origin session must be Live"),
]

# after each byte typed: resets mode 12 and asks for it, sets it and asks for it
PROBE = r"""
import os, re, select, time, tty

fd = os.open("/dev/tty", os.O_RDWR)
tty.setraw(fd)
print("probe-" + "ready", end="\r\n", flush=True)
while True:
    asked = os.read(fd, 1).decode()
    os.write(fd, b"\x1b[?12l\x1b[?12$p\x1b[?12h\x1b[?12$p")
    reply, deadline = b"", time.time() + 10
    while time.time() < deadline and len(re.findall(rb"\$y", reply)) < 2:
        if select.select([fd], [], [], 0.2)[0]:
            reply += os.read(fd, 256)
    values = [value.decode() for value in re.findall(rb"\x1b\[\?12;(\d)\$y", reply)]
    print("blink-%s=%s" % (asked, "".join(values)), end="\r\n", flush=True)
"""
# what the program reads for a user with each `cursor-style-blink`: 1 is set, 2 is reset
ANSWERS = {None: "21", "true": "11", "false": "22"}


def _configure(ctl, text, blink):
    line = "" if blink is None else f"cursor-style-blink = {blink}\n"
    (ctl.instance.state_dir / "config" / "ghostty.conf").write_text(text + line)
    assert assert_ok(ctl.request("config.reload")) == {"count": 0}


def _lead(tree, sid):
    return next(surface.get("lead") for surface in find_session(tree, sid)["surfaces"] if surface["kind"] == "left")


def _reads(ctl, sid, keys, blink):
    """The program reads the answers of `blink`. The server learns a changed value a moment after the config applies, so
    the program asks again until then, each time with another of `keys`."""
    seen = []
    for key in keys:
        assert_ok(ctl.request("session.type", sid, text=key))
        seen.append(ctl.wait_text(sid, rf"(?m)^blink-{key}=(\d*)$", all=True).group(1))
        if seen[-1] == ANSWERS[blink]:
            return
    raise AssertionError(f"{blink}: the program read {seen}")


@BOTH_ORIGINS
@pytest.mark.covers("live.attach", "config.reload")
def test_a_program_reads_the_cursor_blink_of_the_user_that_leads(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    config = remote_viewer.instance.state_dir / "config" / "ghostty.conf"
    text = config.read_text()
    probe = remote_viewer.instance.root / "probe.py"
    probe.write_text(PROBE)
    command = shlex.join([sys.executable, "-I", os.fspath(probe)])
    sid = assert_ok(origin.request("session.new", command=command))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        origin.wait_text(sid, r"(?m)^probe-ready$", all=True)
        _reads(origin, sid, "a", None)
        origin.wait_response(
            origin.vocabulary.command("live.tree"),
            None,
            lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
        )
        _configure(remote_viewer, text, "true")
        local = assert_ok(ssh_bound_request(remote_viewer, "live.attach", sid, host=remote_origin.host))["id"]
        remote_viewer.wait_mounted(local, "left")
        remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "leader")
        _reads(remote_viewer, local, "bcdefgh", "true")
        _configure(remote_viewer, text, "false")
        _reads(remote_viewer, local, "ijklmno", "false")
        _configure(remote_viewer, text, None)
        _reads(remote_viewer, local, "pqrstuv", None)
    finally:
        _configure(remote_viewer, text, None)
        if local is not None:
            assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))
