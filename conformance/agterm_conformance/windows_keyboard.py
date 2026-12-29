"""The keys of a Windows keyboard as a person presses them: each key by its position, down and up apart.

`ui.press` sends virtual keys of the US layout with no scan code, both halves of a chord at once. This keyboard sends
the scan code alone, so Windows gives each key the meaning that the layout of the window has, a dead key and AltGr too,
and a test can hold a key while something else changes. `layout` puts the app's window on another layout."""

from __future__ import annotations

import contextlib
import ctypes
import threading
import time
from collections.abc import Iterator
from typing import Any

from agterm_conformance.drivers.uia import INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP
from agterm_conformance.wait import wait_until

GERMAN, US, US_INTERNATIONAL = "00000407", "00000409", "00020409"

KEYEVENTF_SCANCODE = 0x0008
KLF_NOTELLSHELL = 0x0080
WM_INPUTLANGCHANGEREQUEST = 0x0050
VK_NUMLOCK = 0x90
EXTENDED = 0xE000
# Windows gives a program that is slower than the repeats fewer of them: these come as fast as a real keyboard's.
REPEAT_INTERVAL = 0.04

# Set 1 scan codes by the name that the key has on a US keyboard.
_ROWS = {
    0x02: "1234567890-=", 0x10: "qwertyuiop[]", 0x1E: "asdfghjkl;'`", 0x2B: "\\zxcvbnm,./",
}  # fmt: skip
SCAN_CODES: dict[str, int] = {
    **{key: first + place for first, row in _ROWS.items() for place, key in enumerate(row)},
    **{f"f{number}": 0x3A + number for number in range(1, 11)}, "f11": 0x57, "f12": 0x58,
    **{f"keypad-{digit}": code for digit, code in zip(
        "7894561230", (0x47, 0x48, 0x49, 0x4B, 0x4C, 0x4D, 0x4F, 0x50, 0x51, 0x52), strict=True)},
    "keypad-decimal": 0x53, "keypad-multiply": 0x37, "keypad-subtract": 0x4A, "keypad-add": 0x4E,
    "keypad-divide": EXTENDED | 0x35, "keypad-enter": EXTENDED | 0x1C,
    "escape": 0x01, "delete": 0x0E, "tab": 0x0F, "return": 0x1C, "space": 0x39, "num-lock": 0x45,
    "shift": 0x2A, "ctrl": 0x1D, "alt": 0x38, "right-alt": EXTENDED | 0x38,
    "home": EXTENDED | 0x47, "up": EXTENDED | 0x48, "page-up": EXTENDED | 0x49, "left": EXTENDED | 0x4B,
    "right": EXTENDED | 0x4D, "end": EXTENDED | 0x4F, "down": EXTENDED | 0x50, "page-down": EXTENDED | 0x51,
    "forward-delete": EXTENDED | 0x53,
}  # fmt: skip


def key_input(key: str, down: bool) -> INPUT:
    code = SCAN_CODES[key]
    flags = KEYEVENTF_SCANCODE | (0 if down else KEYEVENTF_KEYUP) | (KEYEVENTF_EXTENDEDKEY if code & EXTENDED else 0)
    return INPUT(type=INPUT_KEYBOARD, ki=KEYBDINPUT(wVk=0, wScan=code & 0xFF, dwFlags=flags))


class WindowsKeyboard:
    def __init__(self, ui: Any) -> None:
        self._ui = ui
        self._user32 = user32 = ctypes.WinDLL("user32", use_last_error=True)
        user32.LoadKeyboardLayoutW.argtypes = [ctypes.c_wchar_p, ctypes.c_uint]
        user32.LoadKeyboardLayoutW.restype = ctypes.c_void_p
        user32.GetKeyboardLayout.argtypes, user32.GetKeyboardLayout.restype = [ctypes.c_uint32], ctypes.c_void_p
        user32.GetWindowThreadProcessId.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
        user32.PostMessageW.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_size_t, ctypes.c_void_p]
        self._held: list[str] = []

    # -- keys

    def down(self, *keys: str) -> None:
        for key in keys:
            assert key not in self._held, f"{key} is down"
            self._held.append(key)
            self._ui._send([key_input(key, True)])

    def repeat(self, key: str, times: int = 1) -> None:
        """The autorepeat of a key that is down."""
        assert key in self._held, f"{key} is not down"
        for _ in range(times):
            time.sleep(REPEAT_INTERVAL)
            self._ui._send([key_input(key, True)])

    def up(self, *keys: str) -> None:
        for key in keys:
            self._held.remove(key)
            self._ui._send([key_input(key, False)])

    def tap(self, *chords: str) -> None:
        """Each chord (`ctrl+shift+c`) in the window in front: its keys go down in order, and up in reverse."""
        for chord in chords:
            keys = chord.split("+")
            self.down(*keys)
            self.up(*reversed(keys))

    @contextlib.contextmanager
    def held(self, *keys: str) -> Iterator[None]:
        self.down(*keys)
        try:
            yield
        finally:
            self.up(*reversed(keys))

    def release_all(self) -> None:
        self.up(*reversed(self._held))

    # -- the state of the keyboard

    def num_lock(self, on: bool) -> None:
        if self._num_lock_is_on() != on:
            self.tap("num-lock")
            wait_until(lambda: self._num_lock_is_on() == on)

    def _num_lock_is_on(self) -> bool:
        # a new thread starts with the state that the desktop has now; the state of an old one follows its own messages
        states: list[int] = []
        reader = threading.Thread(target=lambda: states.append(self._user32.GetKeyState(VK_NUMLOCK)))
        reader.start()
        reader.join()
        return bool(states[0] & 1)

    @contextlib.contextmanager
    def layout(self, name: str) -> Iterator[None]:
        """The app's window in front uses the layout `name` (`GERMAN`) in the block."""
        window = self._ui._key_window()
        thread = self._user32.GetWindowThreadProcessId(window, None)
        before = self._user32.GetKeyboardLayout(thread)
        wanted = self._user32.LoadKeyboardLayoutW(name, KLF_NOTELLSHELL)
        assert wanted, f"Windows did not load the layout {name}"
        self._use(window, thread, wanted)
        try:
            yield
        finally:
            self._use(window, thread, before)

    def _use(self, window: int, thread: int, layout: int) -> None:
        self._user32.PostMessageW(window, WM_INPUTLANGCHANGEREQUEST, 0, layout)

        def used() -> bool:
            now = self._user32.GetKeyboardLayout(thread)
            assert now == layout, f"the window uses the layout {now or 0:#x}, not {layout:#x}"
            return True

        used.__qualname__ = f"the layout {layout:#x} in the window"
        wait_until(used)
