"""Keys on the X display of a Linux ui instance that `ui.press` cannot send: one that stays down, so that the X server
repeats it, a dead key, which the display's US layout does not have, a second layout, and chords with a click between
them and no pause."""

from __future__ import annotations

import contextlib
import ctypes
import subprocess
import time
from collections.abc import Callable, Iterator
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


def chord_click_chord(ui: Any, first: str, at: tuple[float, float], second: str) -> None:
    """`first`, a click at the point `at` of the display and `second`, quicker than an app that draws takes its input:
    `ui.mouse_click` lets the app see the pointer before it presses."""
    from Xlib import X
    from Xlib.ext import xtest

    from agterm_conformance.drivers.atspi import key_symbol, modifier_symbols
    from agterm_conformance.drivers.base import parse_chord

    keys = [(key_symbol(chord.key), modifier_symbols(chord)) for chord in map(parse_chord, (first, second))]
    ui._activate()
    ui._keys(*keys[0])
    xtest.fake_input(ui.connection, X.MotionNotify, x=round(at[0]), y=round(at[1]))
    xtest.fake_input(ui.connection, X.ButtonPress, 1)
    xtest.fake_input(ui.connection, X.ButtonRelease, 1)
    ui._keys(*keys[1])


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


@contextlib.contextmanager
def second_layout(ui: Any) -> Iterator[Callable[[int], None]]:
    """The keyboard has the US and the Russian layout for the block: a call selects 0 or 1, as a desktop does for a
    window with a layout of its own."""
    name = ui.instance.ui.display
    use_core_keyboard = 0x100
    x11 = ctypes.CDLL("libX11.so.6")
    x11.XOpenDisplay.argtypes, x11.XOpenDisplay.restype = [ctypes.c_char_p], ctypes.c_void_p
    x11.XkbLockGroup.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_uint]
    x11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
    x11.XCloseDisplay.argtypes = [ctypes.c_void_p]
    keyboard = x11.XOpenDisplay(name.encode())
    assert keyboard, f"no X display {name}"

    def select(layout: int) -> None:
        assert x11.XkbLockGroup(keyboard, use_core_keyboard, layout), "no XKB"
        x11.XSync(keyboard, False)

    subprocess.run(["setxkbmap", "-display", name, "-layout", "us,ru"], check=True)
    try:
        yield select
    finally:
        select(0)
        subprocess.run(["setxkbmap", "-display", name, "-layout", "us"], check=True)
        x11.XCloseDisplay(keyboard)
