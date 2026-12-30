"""A key that stays down on an instance's own Xvfb: `press` of a driver sends the release at once."""

from __future__ import annotations

import contextlib
from collections.abc import Iterator
from typing import Any


@contextlib.contextmanager
def held_down(ui: Any, key: str) -> Iterator[None]:
    """`key`, an X keysym name, goes down at the start of the block and up at its end."""
    from Xlib import XK, X, display
    from Xlib.ext import xtest

    keyboard = display.Display(ui.instance.ui.display)
    code = keyboard.keysym_to_keycode(XK.string_to_keysym(key))
    xtest.fake_input(keyboard, X.KeyPress, code)
    keyboard.sync()
    try:
        yield
    finally:
        xtest.fake_input(keyboard, X.KeyRelease, code)
        keyboard.sync()
        keyboard.close()
