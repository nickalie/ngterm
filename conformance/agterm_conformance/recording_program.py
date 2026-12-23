"""A program in a terminal that writes what a test gives it and keeps each byte that it reads.

The terminal is raw, with no echo, so what the program got is exact: keys, a paste with or without its marks, a mouse
report, the answer to a question it asked. On Windows the program asks the pseudoconsole for the terminal's input as it
came (ENABLE_VIRTUAL_TERMINAL_INPUT, as a Git Bash program does).

`show` draws text and waits until the window shows it, through the key that `painted_pane` describes; the key also tells
where each cell is, for the pointer. `command` is the program's words alone, unquoted, so that each pane shell
(`/bin/sh`, `cmd.exe`, PowerShell, zsh, fish) runs it as written. `shell_line` is for `session.type` into a POSIX shell,
Git's on Windows, which finds a program by its path only if the path has a forward slash."""

from __future__ import annotations

import os
import re
import shlex
import sys
from collections.abc import Iterable
from pathlib import Path, PurePath
from typing import Any

from agterm_conformance.drivers.pixels import Grid, Picture
from agterm_conformance.painted_pane import KEY_AT, KEY_SPAN, KEYS, PAINT_TIMEOUT, fill
from agterm_conformance.wait import wait_until

# `argv[1]` is the stem of the program's files: it writes `<stem>-N.out` as each comes, then makes `<stem>-N.sent`, and
# keeps its input in `<stem>.in`. With `<stem>-N.repeat` it writes that piece again each second until the next one.
PROGRAM = r"""
import os, sys, threading, time

stem = sys.argv[1]
if os.name == "nt":
    import ctypes
    from ctypes import wintypes

    kernel32 = ctypes.windll.kernel32
    out, inp = kernel32.GetStdHandle(-11), kernel32.GetStdHandle(-10)
    mode = wintypes.DWORD()
    kernel32.GetConsoleMode(out, ctypes.byref(mode))
    kernel32.SetConsoleMode(out, mode.value | 0x1 | 0x4)
    kernel32.SetConsoleMode(inp, 0x200)
    kernel32.SetConsoleOutputCP(65001)
    buffer, count = ctypes.create_unicode_buffer(4096), wintypes.DWORD()

    def read():
        # a character outside the basic plane comes as two units, maybe in two reads
        if not kernel32.ReadConsoleW(inp, buffer, len(buffer) - 1, ctypes.byref(count), None):
            return b""
        return ctypes.string_at(buffer, 2 * count.value)
else:
    import tty

    tty.setraw(0)

    def read():
        return os.read(0, 65536)


def write_all(data):
    while data:
        data = data[os.write(1, data):]


def write_each():
    number, repeated, written = 1, b"", 0.0
    while True:
        try:
            with open(f"{stem}-{number}.out", "rb") as file:
                data = file.read()
        except OSError:
            # not there yet, or on Windows the rename still holds it
            time.sleep(0.02)
            if repeated and time.monotonic() - written >= 1:
                write_all(repeated)
                written = time.monotonic()
            continue
        write_all(data)
        repeated, written = data if os.path.exists(f"{stem}-{number}.repeat") else b"", time.monotonic()
        open(f"{stem}-{number}.sent", "w").close()
        number += 1


threading.Thread(target=write_each, daemon=True).start()
with open(f"{stem}.in", "wb", buffering=0) as log:
    while data := read():
        log.write(data)
"""


def posix_line(program: PurePath, *args: PurePath) -> str:
    """The line that runs the Python `program` with `args` in a POSIX shell."""
    return shlex.join([program.as_posix(), "-I", *(arg.as_posix() for arg in args)]) + "\n"


class RecordingProgram:
    def __init__(self, ctl: Any, ui: Any, timeout: float = PAINT_TIMEOUT) -> None:
        self.ui, self.timeout = ui, timeout
        self._stem = ctl.instance.root / f"recording-{os.urandom(4).hex()}"
        self._input = Path(f"{self._stem}.in")
        self._count = 0
        self._shown = 0
        self._grid: Grid | None = None
        script = self._stem.with_suffix(".py")
        script.write_text(PROGRAM, encoding="utf-8")
        words = [sys.executable, "-I", os.fspath(script), os.fspath(self._stem)]
        if any(" " in word for word in words):
            raise ValueError(f"the program's words go unquoted to every pane shell, so none may hold a space: {words}")
        self.command = " ".join(words)
        self.shell_line = posix_line(Path(sys.executable), script, self._stem)

    # -- what the program writes

    def write(self, data: str) -> None:
        """Has the program write `data`, and waits until it did."""
        self._count += 1
        target = Path(f"{self._stem}-{self._count}.out")
        partial = target.with_suffix(".part")
        partial.write_bytes(data.encode())
        # the program must never write half of it
        partial.replace(target)
        wait_until(target.with_suffix(".sent").exists, self.timeout)

    def repeat(self, data: str) -> None:
        """Has the program write `data` now and again each second, until the next write or its end."""
        Path(f"{self._stem}-{self._count + 1}.repeat").touch()
        self.write(data)

    def show(self, content: str) -> None:
        """Clears the screen, draws `content` with the cursor hidden, and waits until the window shows it."""
        # a Windows runner's console covers the app's window, and input needs the window in front
        self.ui.move(self.ui.window())
        self._shown += 1
        key = KEYS[self._shown % len(KEYS)]
        self.write(f"\x1b[?25l\x1b[0m\x1b[H\x1b[2J{content}\x1b[0m{fill(*KEY_AT, *KEY_SPAN, key)}")
        self._grid = wait_until(lambda: Grid.from_key(Picture.of_window(self.ui), key, KEY_AT, KEY_SPAN), self.timeout)

    # -- what it read

    def received(self) -> bytes:
        data = self._input.read_bytes() if self._input.exists() else b""
        if sys.platform != "win32":
            return data
        return data[: len(data) // 2 * 2].decode("utf-16-le", "ignore").encode()

    def wait_received(self, pattern: bytes) -> re.Match[bytes]:
        """The first match of `pattern` in all that the program read, once there is one."""

        def found() -> re.Match[bytes] | None:
            data = self.received()
            match = re.search(pattern, data, re.DOTALL)
            assert match, f"the program read {data!r}"
            return match

        found.__qualname__ = f"the program read {pattern!r}"
        return wait_until(found)

    def received_before_key(self, key: str = "x") -> bytes:
        """What the program read up to now: a key pressed now comes after all input that is on its way."""
        seen = len(self.received())
        self.ui.press(key)

        def arrived() -> bool:
            data = self.received()
            assert key.encode() in data[seen:], f"the program read {data!r}"
            return True

        arrived.__qualname__ = f"the key {key} arrived"
        wait_until(arrived)
        return self.received().rpartition(key.encode())[0]

    def keys_read(self, chords: Iterable[str], mark: str = "x") -> dict[str, bytes]:
        """What the program reads for each chord. The plain key `mark` after each one ends its bytes, so no chord may
        send that byte."""
        chords, seen = list(chords), len(self.received())
        for chord in chords:
            self.ui.press(chord, mark)

        def read() -> list[bytes]:
            parts = self.received()[seen:].split(mark.encode())
            assert len(parts) > len(chords), f"the program read {parts} for {chords}"
            return parts

        read.__qualname__ = "the bytes of each chord"
        return dict(zip(chords, wait_until(read), strict=False))

    # -- where its cells are

    def _point(self, col: int, row: int, across: float) -> tuple[float, float]:
        assert self._grid is not None, "show something first"
        left, top, right, bottom = self._grid.box(col, row)
        return left + (right - left) * across, (top + bottom) / 2

    @property
    def cell_size(self) -> tuple[int, int]:
        assert self._grid is not None, "show something first"
        return self._grid.cell_width, self._grid.cell_height

    def inked(self, cells: Iterable[tuple[int, int]]) -> list[bool]:
        """If each cell (from 0) shows more than one color: a character, not an empty cell."""
        assert self._grid is not None, "show something first"
        picture = Picture.of_window(self.ui)
        boxes = [self._grid.box(*cell) for cell in cells]
        return [picture.share(picture.color(box), box) < 1.0 for box in boxes]

    def wait_inked(self, cells: Iterable[tuple[int, int]], expected: list[bool]) -> None:
        cells = list(cells)

        def shown() -> bool:
            found = self.inked(cells)
            assert found == expected, f"the cells {cells} show a character: {found}"
            return True

        shown.__qualname__ = f"a character in each of the cells {cells}: {expected}"
        wait_until(shown, self.timeout)

    def offset(self, col: int, row: int, across: float = 0.5) -> tuple[float, float]:
        """The cell (from 0) as a pointer offset in the window, `across` of the way through its width."""
        x, y = self._point(col, row, across)
        _, _, width, height = self.ui.frame(self.ui.window())
        return x / width, y / height

    def move(self, col: int, row: int) -> None:
        self.ui.move(self.ui.window(), offset=self.offset(col, row))

    def drag(self, start: tuple[int, int], end: tuple[int, int]) -> None:
        """Drags from the left edge of the cell `start` to the right edge of the cell `end`, as a person who selects
        both."""
        (x, y), (to_x, to_y) = self._point(*start, 0.1), self._point(*end, 0.9)
        self.ui.drag_by(self.ui.window(), to_x - x, to_y - y, offset=self.offset(*start, 0.1), steps=8, duration=0.3)
