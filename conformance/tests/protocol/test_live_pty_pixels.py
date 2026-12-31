"""The PTY of a live session has the pixel size that answers `CSI 14 t` (Ghostty's `TIOCGWINSZ`), so a program that reads
the one or the other, as `kitten icat` does, sees the same screen; a new font size changes both with one SIGWINCH."""

import os
import re
import sys

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.plugin import Ctl
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the pane must be Live"),
    pytest.mark.requires("posix-command-line", reason="Windows' pseudoconsole has no pixels"),
]

# One line for each size: the kind (`start`, `winch`), the grid, the PTY's pixels, then the terminal's answer.
PROGRAM = """
import fcntl, os, select, signal, struct, sys, termios, tty

signal.signal(signal.SIGWINCH, lambda *_: None)
wake, poke = os.pipe()
os.set_blocking(poke, False)
signal.set_wakeup_fd(poke)
tty.setraw(0)
log = open(sys.argv[1], "a", buffering=1)


def report(kind):
    rows, columns, width, height = struct.unpack("4H", fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))
    os.write(1, b"\\x1b[14t")
    answer = b""
    while not answer.endswith(b"t"):
        answer += os.read(0, 1)
    _, high, wide = answer[2:-1].split(b";")
    print(kind, columns, rows, width, height, int(wide), int(high), file=log)


report("start")
while True:
    select.select([wake], [], [])
    os.read(wake, 1)
    report("winch")
"""


@pytest.fixture(scope="module")
def live(adapter):
    instance = adapter.launch(settings={"restoreMode": "live"})
    try:
        yield Ctl(instance)
    finally:
        adapter.stop(instance)


@pytest.mark.upstream_bug(
    "live-pty-without-pixels",
    reason="PTYProcess.swift sets ws_xpixel and ws_ypixel of a live session's PTY to 0, where Ghostty sets its pixels",
)
@pytest.mark.covers("behavior:live.pty-pixels", "font.inc")
def test_the_pixels_of_a_live_sessions_pty_are_those_the_terminal_reports(live, tmp_path):
    script, log = tmp_path / "sizes.py", tmp_path / "sizes.log"
    script.write_text(PROGRAM, encoding="utf-8")
    words = [sys.executable, "-I", os.fspath(script), os.fspath(log)]
    assert not any(re.search(r"\s", word) for word in words), words
    sid = assert_ok(live.request("session.new", command=" ".join(words)))["id"]
    live.wait_mounted(sid, "left")

    def reports():
        text = log.read_text(encoding="utf-8") if log.exists() else ""
        return [line.split() for line in text.splitlines(keepends=True) if line.endswith("\n")]

    def cell(report):
        columns, rows, width, height, *answered = map(int, report[1:])
        assert [width, height] == answered, report
        assert width and height, report
        assert width % columns == 0 and height % rows == 0, report
        return width // columns, height // rows

    wait_until(reports)
    steps = 2
    for step in range(steps):
        seen = reports()
        assert_ok(live.request("font.inc", sid))
        after = wait_until(lambda seen=seen: reports()[len(seen):])
        assert cell(after[0])[1] > cell(seen[-1])[1], (step, seen, after)
    kinds = [report[0] for report in reports()]
    assert kinds == ["start"] + ["winch"] * steps, f"one new font size, one SIGWINCH: {reports()}"
    assert_ok(live.request("session.close", sid))
