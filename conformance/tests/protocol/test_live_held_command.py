"""A Live pane's program held until its terminal attaches (upstream #1083): a program that queries its terminal at
start gets the pane's own answer, a fast command's output reaches the pane, and a `--wait` pane's quick end holds on
the exit prompt, never on the failure to launch (upstream's `exitConfig`)."""

import os
import shlex
import sys
import uuid

import pytest
from agterm_conformance.match import assert_ok

pytestmark = [
    pytest.mark.since("0.44.1"),
    pytest.mark.requires(
        "live-sessions",
        "live-any-shell",
        any=True,
        reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
    ),
]

WINDOWS = sys.platform == "win32"
HELD_PROMPT = r"Process exited\. Press any key to close the terminal\."
# the pane's theme, and how a terminal answers it: 16 bits a channel
BACKGROUND, BACKGROUND_REPLY = "#12569a", "rgb:1212/5656/9a9a"
FOREGROUND, FOREGROUND_REPLY = "#c0ffee", "rgb:c0c0/ffff/eeee"

PROBE = r"""
import os, re, select, termios, time, tty

fd = os.open("/dev/tty", os.O_RDWR)
saved = termios.tcgetattr(fd)
tty.setraw(fd)
os.write(fd, b"\x1b]10;?\x07\x1b]11;?\x07")
reply, deadline = b"", time.time() + 10
while time.time() < deadline and len(re.findall(rb"\x07|\x1b\\", reply)) < 2:
    if select.select([fd], [], [], 0.2)[0]:
        reply += os.read(fd, 256)
termios.tcsetattr(fd, termios.TCSADRAIN, saved)
for slot, color in re.findall(rb"\x1b\](1[01]);(rgb:[0-9a-fA-F/]+)", reply):
    print("osc%s=%s" % (slot.decode(), color.decode()), flush=True)
print("probe-" + "done", flush=True)
time.sleep(600)
"""


def _marker():
    return f"LH{uuid.uuid4().hex[:8].upper()}"


@pytest.mark.requires("posix-command-line", reason="the probe program reads its terminal through /dev/tty")
@pytest.mark.covers("session.new")
def test_a_live_programs_startup_query_gets_the_panes_answer(launch):
    ctl = launch(settings={"restoreMode": "live"})
    config = ctl.instance.state_dir / "config" / "ghostty.conf"
    config.write_text(config.read_text() + f"background = {BACKGROUND}\nforeground = {FOREGROUND}\n")
    assert assert_ok(ctl.request("config.reload")) == {"count": 0}
    probe = ctl.instance.root / "probe.py"
    probe.write_text(PROBE)
    sid = assert_ok(ctl.request("session.new", command=shlex.join([sys.executable, "-I", os.fspath(probe)])))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, r"(?m)^probe-done$", all=True)
    ctl.wait_text(sid, rf"(?m)^osc10={FOREGROUND_REPLY}$", all=True)
    ctl.wait_text(sid, rf"(?m)^osc11={BACKGROUND_REPLY}$", all=True)


@pytest.mark.covers("session.new")
def test_a_fast_live_wait_command_keeps_its_output_and_holds_on_the_exit_prompt(launch):
    ctl = launch(settings={"restoreMode": "live"})
    marker = _marker()
    head, tail = marker[:4], marker[4:]
    # a quick failing end: still the exit prompt, as the held command's run fits in the abnormal runtime
    command = (
        f"Write-Output ('{head}' + '{tail}'); exit 3" if WINDOWS else f"printf '%s%s\\n' {head} {tail}; exit 3"
    )
    sid = assert_ok(ctl.request("session.new", command=command, wait=True))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, rf"(?m)^{marker}$", all=True)
    ctl.wait_text(sid, HELD_PROMPT, all=True)
    text = assert_ok(ctl.request("session.text", sid, all=True))["text"]
    assert "failed to launch" not in text, text
