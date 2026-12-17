"""A window of another program on the instance's display, which takes the keyboard from the app.

On Linux it is a plain window of this process on the instance's own Xvfb. On Windows a process of its own shows a
message box, which runs its own message loop, so Windows gives it the foreground as any program's."""

from __future__ import annotations

import contextlib
import ctypes
import os
import subprocess
import sys
from collections.abc import Callable, Iterator
from typing import Any

from agterm_conformance.wait import wait_until

BOX = "import ctypes, sys; ctypes.windll.user32.MessageBoxW(None, 'another program', sys.argv[1], 0)"


class OtherApp:
    def __init__(self, ui: Any) -> None:
        self._ui = ui
        self._process: subprocess.Popen[bytes] | None = None
        if ui.name == "uia":
            title = f"other-app-{os.urandom(4).hex()}"
            self._process = subprocess.Popen([sys.executable, "-c", BOX, title])
            find = ui.user32.FindWindowW
            find.argtypes, find.restype = [ctypes.c_wchar_p, ctypes.c_wchar_p], ctypes.c_void_p
            self._hwnd = self._opened(lambda: find(None, title))
            return
        from Xlib import X
        from Xlib import display as xdisplay

        self._x = X
        self._display = xdisplay.Display(ui.instance.ui.display)
        screen = self._display.screen()
        self._window = screen.root.create_window(
            0, 0, 200, 100, 0, screen.root_depth, background_pixel=screen.white_pixel, event_mask=X.StructureNotifyMask)
        self._window.map()
        self._display.sync()
        self._opened(lambda: self._window.get_attributes().map_state == X.IsViewable)

    def _opened(self, shown: Callable[[], Any]) -> Any:
        """Waits until the window shows, and closes it if it does not: no later test may find it in front."""
        try:
            return wait_until(shown)
        except BaseException:
            self.close()
            raise

    def take_keyboard(self) -> None:
        """Makes this window the one that gets the keys."""
        if self._process is not None:
            self._ui._activate(self._hwnd)
            return
        self._window.set_input_focus(self._x.RevertToParent, self._x.CurrentTime)
        self._display.sync()

    def has_keyboard(self) -> bool:
        if self._process is not None:
            return (self._ui.user32.GetForegroundWindow() or 0) == self._hwnd
        return self._display.get_input_focus().focus == self._window

    @contextlib.contextmanager
    def grabbing_keyboard(self) -> Iterator[None]:
        """X11: each key goes to this program for the block, as for a hotkey of its own. The focus stays where it is."""
        root = self._display.screen().root
        status = root.grab_keyboard(False, self._x.GrabModeAsync, self._x.GrabModeAsync, self._x.CurrentTime)
        assert status == self._x.GrabSuccess, f"no keyboard grab: {status}"
        try:
            yield
        finally:
            self._display.ungrab_keyboard(self._x.CurrentTime)
            self._display.sync()

    def close(self) -> None:
        if self._process is not None:
            self._process.kill()
            self._process.wait()
            return
        self._window.destroy()
        self._display.close()

    def __enter__(self) -> OtherApp:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()
