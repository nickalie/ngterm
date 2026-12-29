"""The shape of the mouse pointer as the display shows it (Linux and Windows): the image on the instance's own Xvfb, the
cursor handle of the desktop on Windows.

`PointerShape.of` names the shapes from the ones that a program asks for (`OSC 22`) in the same app, so no test holds an
image or a handle. On Linux a shape has an image of its own only when `cursor_theme.COLORS` holds it."""

from __future__ import annotations

import ctypes
from collections.abc import Hashable, Iterable
from typing import Any

from agterm_conformance.drivers.base import DriverError
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until

HIDDEN, OTHER = "hidden", "other"
CURSOR_SHOWING = 1


class CURSORINFO(ctypes.Structure):
    _fields_ = [("cbSize", ctypes.c_uint32), ("flags", ctypes.c_uint32), ("hCursor", ctypes.c_void_p),
                ("x", ctypes.c_int32), ("y", ctypes.c_int32)]  # fmt: skip


class PointerShape:
    def __init__(self, ui: Any) -> None:
        self._ui = ui
        self._names: dict[Hashable, str] = {}
        if ui.name == "atspi":
            ui.connection.xfixes_query_version()

    @classmethod
    def of(cls, program: RecordingProgram, shapes: Iterable[str], cell: tuple[int, int]) -> PointerShape:
        """Learns `shapes`, the names of OSC 22, over `cell` of the program. The program then has its default shape."""
        pointer = cls(program.ui)
        for shape in shapes:
            program.show(f"\x1b]22;{shape}\x1b\\")
            program.move(*cell)

            def new(shape: str = shape) -> bool:
                raw = pointer._raw()
                assert raw != HIDDEN and raw not in pointer._names, f"the pointer is still {pointer.shown()}"
                pointer._names[raw] = shape
                return True

            new.__qualname__ = f"the pointer shape {shape}"
            wait_until(new)
        program.write("\x1b]22;\x1b\\")
        return pointer

    def _raw(self) -> Hashable:
        if self._ui.name == "atspi":
            display = self._ui.connection
            image = display.xfixes_get_cursor_image(display.screen().root)
            pixels = tuple(image.cursor_image)
            return (image.width, image.height, image.xhot, image.yhot, pixels) if any(pixels) else HIDDEN
        info = CURSORINFO(cbSize=ctypes.sizeof(CURSORINFO))
        if not self._ui.user32.GetCursorInfo(ctypes.byref(info)):
            raise DriverError(f"GetCursorInfo failed: error {ctypes.get_last_error()}")
        return info.hCursor if info.flags & CURSOR_SHOWING and info.hCursor else HIDDEN

    def shown(self) -> str:
        """The name of the shape on the display now, `hidden`, or `other` for one that no program asked for."""
        raw = self._raw()
        return HIDDEN if raw == HIDDEN else self._names.get(raw, OTHER)

    def wait(self, shape: str) -> None:
        def shows() -> bool:
            seen = self.shown()
            assert seen == shape, f"the pointer is {seen}"
            return True

        shows.__qualname__ = f"the pointer shape {shape}"
        wait_until(shows)
