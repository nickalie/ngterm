"""The Windows desktop's clipboard through user32 (`clipboard.Clipboard`)."""

from __future__ import annotations

import contextlib
import ctypes
import re
from collections.abc import Iterator
from ctypes import wintypes

from agterm_conformance.clipboard import Clipboard
from agterm_conformance.wait import wait_until

CF_UNICODETEXT = 13
GMEM_MOVEABLE = 0x0002
# the registered formats that programs use for a MIME type
FORMATS = {"text/html": "HTML Format", "image/png": "PNG"}
_FRAGMENT = re.compile(rb"<!--StartFragment-->(.*)<!--EndFragment-->", re.DOTALL)


def html_fragment(data: bytes) -> bytes:
    """What a program copied, out of `HTML Format`'s header and page."""
    found = _FRAGMENT.search(data)
    return found[1] if found else data


def _library(name: str, functions: dict[str, tuple[object, list[object]]]) -> ctypes.WinDLL:
    library = ctypes.WinDLL(name, use_last_error=True)
    for function, (result, arguments) in functions.items():
        getattr(library, function).restype = result
        getattr(library, function).argtypes = arguments
    return library


class WindowsClipboard(Clipboard):
    def __init__(self) -> None:
        self.user32 = _library("user32", {
            "CreateWindowExW": (wintypes.HWND, [
                wintypes.DWORD, wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.DWORD, ctypes.c_int, ctypes.c_int,
                ctypes.c_int, ctypes.c_int, wintypes.HWND, wintypes.HMENU, wintypes.HINSTANCE, wintypes.LPVOID,
            ]),
            "DestroyWindow": (wintypes.BOOL, [wintypes.HWND]),
            "OpenClipboard": (wintypes.BOOL, [wintypes.HWND]),
            "CloseClipboard": (wintypes.BOOL, []),
            "EmptyClipboard": (wintypes.BOOL, []),
            "GetClipboardData": (wintypes.HANDLE, [wintypes.UINT]),
            "SetClipboardData": (wintypes.HANDLE, [wintypes.UINT, wintypes.HANDLE]),
            "IsClipboardFormatAvailable": (wintypes.BOOL, [wintypes.UINT]),
            "RegisterClipboardFormatW": (wintypes.UINT, [wintypes.LPCWSTR]),
        })
        self.kernel32 = _library("kernel32", {
            "GlobalAlloc": (wintypes.HGLOBAL, [wintypes.UINT, ctypes.c_size_t]),
            "GlobalLock": (wintypes.LPVOID, [wintypes.HGLOBAL]),
            "GlobalUnlock": (wintypes.BOOL, [wintypes.HGLOBAL]),
            "GlobalSize": (ctypes.c_size_t, [wintypes.HGLOBAL]),
        })

    @contextlib.contextmanager
    def _open(self, owner: int | None = None) -> Iterator[None]:
        # one program at a time has the clipboard open: the app, or a desktop service that reads each copy
        def opened() -> bool:
            return bool(self.user32.OpenClipboard(owner))

        opened.__qualname__ = "the desktop's clipboard opened"
        wait_until(opened)
        try:
            yield
        finally:
            self.user32.CloseClipboard()

    def _check(self, result: object) -> None:
        if not result:
            raise ctypes.WinError(ctypes.get_last_error())

    def set_text(self, text: str) -> None:
        data = text.encode("utf-16-le") + b"\0\0"
        # an owner is necessary: the clipboard takes no data after a program without a window emptied it
        window = self.user32.CreateWindowExW(0, "STATIC", None, 0, 0, 0, 0, 0, None, None, None, None)
        self._check(window)
        try:
            with self._open(window):
                self._check(self.user32.EmptyClipboard())
                block = self.kernel32.GlobalAlloc(GMEM_MOVEABLE, len(data))
                self._check(block)
                ctypes.memmove(self.kernel32.GlobalLock(block), data, len(data))
                self.kernel32.GlobalUnlock(block)
                self._check(self.user32.SetClipboardData(CF_UNICODETEXT, block))
        finally:
            self.user32.DestroyWindow(window)

    def _read(self, kind: int) -> bytes | None:
        with self._open():
            if not self.user32.IsClipboardFormatAvailable(kind):
                return None
            block = self.user32.GetClipboardData(kind)
            self._check(block)
            address = self.kernel32.GlobalLock(block)
            self._check(address)
            try:
                return ctypes.string_at(address, self.kernel32.GlobalSize(block))
            finally:
                self.kernel32.GlobalUnlock(block)

    def text(self) -> str | None:
        data = self._read(CF_UNICODETEXT)
        # CF_UNICODETEXT ends its lines with CR LF
        return None if data is None else data.decode("utf-16-le").split("\0", 1)[0].replace("\r\n", "\n")

    def data(self, mime: str) -> bytes | None:
        data = self._read(self.user32.RegisterClipboardFormatW(FORMATS[mime]))
        return html_fragment(data) if data is not None and mime == "text/html" else data
