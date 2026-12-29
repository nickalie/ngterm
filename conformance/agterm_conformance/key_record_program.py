"""A Windows console program that keeps each key record it reads (`ReadConsoleInputW`), as PowerShell, cmd and Far read
their keys: each press, each autorepeat and each release, with the key's code, its character and the modifiers.

`command` is the program's words alone, unquoted, so that each pane shell runs it as written. `shell_line` is the same
line for `session.type` into the panes' `sh`."""

from __future__ import annotations

import os
import sys
from pathlib import Path
from typing import Any, NamedTuple

from agterm_conformance.wait import wait_until

RIGHT_ALT, LEFT_ALT, RIGHT_CTRL, LEFT_CTRL, SHIFT = 0x1, 0x2, 0x4, 0x8, 0x10

PROGRAM = r"""
import ctypes, sys
from ctypes import wintypes


class Key(ctypes.Structure):
    _fields_ = [("down", wintypes.BOOL), ("repeat", wintypes.WORD), ("code", wintypes.WORD),
                ("scan", wintypes.WORD), ("unit", wintypes.WORD), ("state", wintypes.DWORD)]


class Record(ctypes.Structure):  # INPUT_RECORD: its union is no larger than KEY_EVENT_RECORD
    _fields_ = [("type", wintypes.WORD), ("key", Key)]


kernel32 = ctypes.windll.kernel32
inp = kernel32.GetStdHandle(-10)
# no line input, no echo, no processed input: Ctrl+C is a key record, not a signal
kernel32.SetConsoleMode(inp, 0)
record, count = Record(), wintypes.DWORD()
with open(sys.argv[1], "w", buffering=1) as log:
    print("ready", file=log)
    while kernel32.ReadConsoleInputW(inp, ctypes.byref(record), 1, ctypes.byref(count)):
        key = record.key
        if record.type == 1:
            print(int(bool(key.down)), key.code, key.unit, key.state, key.repeat, file=log)
"""


class KeyRecord(NamedTuple):
    down: bool
    code: int
    character: str
    state: int


class KeyRecordProgram:
    def __init__(self, ctl: Any) -> None:
        stem = ctl.instance.root / f"key-records-{os.urandom(4).hex()}"
        self._log = Path(f"{stem}.log")
        script = stem.with_suffix(".py")
        script.write_text(PROGRAM, encoding="utf-8")
        words = [sys.executable, "-I", os.fspath(script), os.fspath(self._log)]
        if any(" " in word for word in words):
            raise ValueError(f"the program's words go unquoted to every pane shell, so none may hold a space: {words}")
        self.command = " ".join(words)
        self.shell_line = self.command.replace("\\", "/") + "\n"

    def _lines(self) -> list[str]:
        text = self._log.read_text() if self._log.exists() else ""
        return text[: text.rfind("\n") + 1].splitlines()

    def wait_ready(self) -> None:
        wait_until(self._lines, 30.0)

    def records(self) -> list[KeyRecord]:
        """Each record of a key, a repeat count written out. The pseudoconsole's own key-ups have no key."""
        records = []
        for line in self._lines()[1:]:
            down, code, unit, state, repeat = map(int, line.split())
            if code:
                records += [KeyRecord(bool(down), code, chr(unit), state)] * max(repeat, 1)
        return records

    def wait_records(self, count: int) -> list[KeyRecord]:
        """All records, once there are `count`."""

        def arrived() -> list[KeyRecord]:
            records = self.records()
            assert len(records) >= count, f"the program read {records}"
            return records

        arrived.__qualname__ = f"{count} key records"
        return wait_until(arrived)

    def records_before_key(self, keyboard: Any, key: str = "x") -> list[KeyRecord]:
        """What the program read up to now: a key tapped now comes after all input that is on its way."""
        code = ord(key.upper())

        def fences() -> int:
            return sum(record.code == code and not record.down for record in self.records())

        seen = fences()
        keyboard.tap(key)

        def arrived() -> bool:
            assert fences() > seen, f"the program read {self.records()}"
            return True

        arrived.__qualname__ = f"the release of {key}"
        wait_until(arrived)
        return [record for record in self.records() if record.code != code]
