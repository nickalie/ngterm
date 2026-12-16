"""A pane that draws frames a test writes, and the wait for each frame on the screen.

A POSIX `sh` in the pane prints each frame file as it comes, with no prompt and no echo between them. A frame ends with
its key (`drivers.pixels.Grid.from_key`) in a color the last frame did not have: when the key is on the screen, the
window draws that frame. `until` then repeats a check of the window's pixels, so nothing sleeps for a paint."""

from __future__ import annotations

import os
from collections.abc import Callable
from typing import Any

from agterm_conformance.drivers.pixels import Color, Grid, Picture
from agterm_conformance.match import assert_ok
from agterm_conformance.wait import wait_until

KEY_AT = (2, 1)
KEY_SPAN = (8, 2)
# colors no test, theme or icon uses, each far from the others
KEYS: tuple[Color, ...] = ((255, 0, 170), (170, 0, 255), (0, 255, 170))
# A software renderer on a loaded runner can hold a frame back for seconds.
PAINT_TIMEOUT = 30.0

_SCRIPT = """\
n=1
while :; do
  while [ ! -f "$1-$n" ]; do sleep 0.05; done
  cat "$1-$n"
  n=$((n+1))
done
"""


def at(col: int, row: int) -> str:
    """Moves the cursor to a cell, counted from 0."""
    return f"\x1b[{row + 1};{col + 1}H"


def ink(color: Color) -> str:
    return "\x1b[38;2;{};{};{}m".format(*color)


def ground(color: Color) -> str:
    return "\x1b[48;2;{};{};{}m".format(*color)


def fill(col: int, row: int, cols: int, rows: int, color: Color) -> str:
    """A rectangle of cells with `color` as their background."""
    lines = (f"{at(col, row + index)}{ground(color)}{' ' * cols}" for index in range(rows))
    return f"\x1b[0m{''.join(lines)}\x1b[0m"


class PaintedPane:
    def __init__(self, ctl: Any, ui: Any, sid: str, timeout: float = PAINT_TIMEOUT) -> None:
        self.ctl, self.ui, self.sid, self.timeout = ctl, ui, sid, timeout
        self._stem = ctl.instance.root / f"painted-{os.urandom(4).hex()}"
        self.count = 0
        self._grid: Grid | None = None

    def start(self) -> PaintedPane:
        self.ctl.wait_mounted(self.sid, "left")
        # a Windows runner's console covers the app's window, and a window without the keyboard draws a hollow cursor
        self.ui.move(self.ui.window())
        script = self._stem.with_suffix(".sh")
        script.write_text(_SCRIPT, encoding="utf-8", newline="\n")
        line = f"sh '{script.as_posix()}' '{self._stem.as_posix()}'\n"
        assert_ok(self.ctl.request("session.type", self.sid, text=line))
        return self

    @property
    def grid(self) -> Grid:
        assert self._grid is not None, "show a frame first"
        return self._grid

    def show(self, content: str, *, cursor: tuple[int, int] | None = None, clear: bool = True) -> Grid:
        """Draws `content` and waits for it on the screen. The cursor is hidden, or left at `cursor`. Without `clear`,
        the frame draws over the last one."""
        self.count += 1
        key = KEYS[self.count % len(KEYS)]
        shown = "" if cursor is None else f"{at(*cursor)}\x1b[?25h"
        wipe = "\x1b[H\x1b[2J" if clear else ""
        frame = (f"\x1b[?25l\x1b[0m{wipe}{content}\x1b[0m"
                 f"{fill(*KEY_AT, *KEY_SPAN, key)}{shown}")
        target = self._stem.with_name(f"{self._stem.name}-{self.count}")
        partial = target.with_suffix(".part")
        partial.write_bytes(frame.encode())
        # the pane's loop must never print half a frame
        partial.replace(target)
        self._grid = wait_until(lambda: Grid.from_key(self.picture(), key, KEY_AT, KEY_SPAN), self.timeout)
        return self._grid

    def picture(self) -> Picture:
        return Picture.of_window(self.ui)

    def until(self, what: str, check: Callable[[Picture], Any]) -> None:
        """Waits until `check` raises no AssertionError for the window's pixels; the timeout names `what`."""
        def holds() -> bool:
            check(self.picture())
            return True

        holds.__qualname__ = f"the window's pixels: {what}"
        wait_until(holds, self.timeout)

    def pointer(self, col: int, row: int) -> None:
        """Moves the pointer to the middle of a cell."""
        window = self.ui.window()
        _, _, width, height = self.ui.frame(window)
        left, top, right, bottom = self.grid.box(col, row)
        self.ui.move(window, offset=((left + right) / 2 / width, (top + bottom) / 2 / height))
