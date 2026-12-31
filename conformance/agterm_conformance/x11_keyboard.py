"""Keys on the X display of a Linux ui instance that `ui.press` cannot send: one that stays down, so that the X server
repeats it, and a dead key, which the display's US layout does not have."""

from __future__ import annotations

import contextlib
import time
from collections.abc import Iterator
from typing import Any

DEAD_KEY_AT = "F9"
# GPUI drops a release that is at most 20 ms before a press of the same key, as X11 sends an autorepeat that way.
NO_AUTOREPEAT = 0.03


@contextlib.contextmanager
def held_down(ui: Any, key: str) -> Iterator[None]:
    """`key` goes down at the start of the block and up at its end. The X server repeats it after 660 ms, each 40 ms."""
    from Xlib import X, XK, display
    from Xlib.ext import xtest

    # with no window manager, a key goes to the window below the pointer until something sets the focus
    ui._activate()
    keyboard = display.Display(ui.instance.ui.display)
    code = keyboard.keysym_to_keycode(XK.string_to_keysym(key))
    xtest.fake_input(keyboard, X.KeyPress, code)
    keyboard.sync()
    try:
        yield
    finally:
        xtest.fake_input(keyboard, X.KeyRelease, code)
        keyboard.sync()
        time.sleep(NO_AUTOREPEAT)
        keyboard.close()


@contextlib.contextmanager
def dead_acute(ui: Any) -> Iterator[str]:
    """The key F9 is the dead acute accent while the block runs: the name that `held_down` takes for it."""
    from Xlib import XK, display

    XK.load_keysym_group("xkb")
    keyboard = display.Display(ui.instance.ui.display)
    code = keyboard.keysym_to_keycode(XK.string_to_keysym(DEAD_KEY_AT))
    before = [tuple(symbols) for symbols in keyboard.get_keyboard_mapping(code, 1)]
    keyboard.change_keyboard_mapping(code, [(XK.string_to_keysym("dead_acute"),) * 7])
    keyboard.sync()
    try:
        yield "dead_acute"
    finally:
        keyboard.change_keyboard_mapping(code, before)
        keyboard.sync()
        keyboard.close()
