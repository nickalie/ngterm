"""A program in a pane that logs the size of its terminal: at its start, at each SIGWINCH, and when it reads a key.

Each line has the kind (`start`, `winch`, `key`), the grid and the pixels of the PTY (`TIOCGWINSZ`), then the pixels of
the terminal's answer to `CSI 14 t`. POSIX only: Windows' pseudoconsole has no pixels."""

from __future__ import annotations

import os
import sys
from dataclasses import dataclass
from pathlib import Path

from agterm_conformance.wait import wait_until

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
    _, high, wide = answer[answer.index(b"\\x1b[4;") + 2:-1].split(b";")
    print(kind, columns, rows, width, height, int(wide), int(high), file=log)


report("start")
while True:
    ready = select.select([wake, 0], [], [])[0]
    if wake in ready:
        os.read(wake, 1)
        report("winch")
    elif os.read(0, 1) == b"?":
        report("key")
"""


@dataclass(frozen=True)
class Size:
    kind: str
    columns: int
    rows: int
    cell: tuple[int, int]


class PtySizes:
    """The program's files in `directory`; `command` is its words alone, so any pane shell runs the line."""

    def __init__(self, directory: Path) -> None:
        self._log = directory / "sizes.log"
        script = directory / "sizes.py"
        script.write_text(PROGRAM, encoding="utf-8")
        words = [sys.executable, "-I", os.fspath(script), os.fspath(self._log)]
        assert not any(character.isspace() for word in words for character in word), words
        self.command = " ".join(words)

    def seen(self) -> list[Size]:
        """The sizes logged. Each has pixels, a whole number for each cell, and the same ones as the answer."""
        text = self._log.read_text(encoding="utf-8") if self._log.exists() else ""
        return [_size(line) for line in text.splitlines(keepends=True) if line.endswith("\n")]

    def after(self, count: int, timeout: float = 15.0) -> list[Size]:
        """The sizes past the first `count`, once there is one."""
        return wait_until(lambda: self.seen()[count:], timeout)


def _size(line: str) -> Size:
    kind, *numbers = line.split()
    columns, rows, width, height, *answered = map(int, numbers)
    assert [width, height] == answered, f"TIOCGWINSZ and CSI 14 t differ: {line}"
    assert width and height, f"no pixels: {line}"
    assert width % columns == 0 and height % rows == 0, line
    return Size(kind, columns, rows, (width // columns, height // rows))
