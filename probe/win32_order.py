"""PROBE 2940: plain Win32, no WebView2 and no ngterm. Process A has a window with two containers. Process B, which
stands for the browser, puts a child window into each. The one in container 2 has the focus and gets text while A
destroys container 1. Does the text stay in order?

    win32_order.py OUT ROUNDS          runs each mode
"""

import ctypes
import json
import multiprocessing
import sys
import time
import uuid
from ctypes import wintypes

from agterm_conformance.drivers import uia

WS_CHILD, WS_VISIBLE, WS_OVERLAPPEDWINDOW = 0x40000000, 0x10000000, 0x00CF0000
WM_DESTROY, WM_CHAR, WM_KEYDOWN, WM_APP = 0x0002, 0x0102, 0x0100, 0x8000
WINDOWS = 1
MAKE, CLOSE, FOCUS = WM_APP + 1, WM_APP + 2, WM_APP + 3
LRESULT = ctypes.c_ssize_t
WNDPROC = getattr(ctypes, "WINFUNCTYPE", ctypes.CFUNCTYPE)(
    LRESULT, wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM)


class WNDCLASS(ctypes.Structure):
    _fields_ = [("style", wintypes.UINT), ("lpfnWndProc", WNDPROC), ("cbClsExtra", ctypes.c_int),
                ("cbWndExtra", ctypes.c_int), ("hInstance", wintypes.HINSTANCE), ("hIcon", wintypes.HANDLE),
                ("hCursor", wintypes.HANDLE), ("hbrBackground", wintypes.HANDLE),
                ("lpszMenuName", wintypes.LPCWSTR), ("lpszClassName", wintypes.LPCWSTR)]


def user32():
    u = ctypes.WinDLL("user32", use_last_error=True)
    u.DefWindowProcW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    u.DefWindowProcW.restype = LRESULT
    u.CreateWindowExW.argtypes = [wintypes.DWORD, wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.DWORD, ctypes.c_int,
                                  ctypes.c_int, ctypes.c_int, ctypes.c_int, wintypes.HWND, wintypes.HMENU,
                                  wintypes.HINSTANCE, wintypes.LPVOID]
    u.CreateWindowExW.restype = wintypes.HWND
    u.SendInput.argtypes = [ctypes.c_uint, ctypes.POINTER(uia.INPUT), ctypes.c_int]
    u.SendMessageW.argtypes = u.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    u.SendMessageW.restype = LRESULT
    u.GetMessageW.argtypes = [ctypes.POINTER(wintypes.MSG), wintypes.HWND, wintypes.UINT, wintypes.UINT]
    for name in ("SetFocus", "DestroyWindow", "SetForegroundWindow", "GetFocus", "GetForegroundWindow"):
        getattr(u, name).restype = wintypes.HWND
    for name in ("SetFocus", "DestroyWindow", "SetForegroundWindow"):
        getattr(u, name).argtypes = [wintypes.HWND]
    return u


def register(u, name, proc):
    made = WNDCLASS(lpfnWndProc=proc, lpszClassName=name)
    assert u.RegisterClassW(ctypes.byref(made)), ctypes.get_last_error()


def pump(u):
    message = wintypes.MSG()
    while u.GetMessageW(ctypes.byref(message), None, 0, 0) > 0:
        u.TranslateMessage(ctypes.byref(message))
        u.DispatchMessageW(ctypes.byref(message))


def child(name, parent, u):
    return u.CreateWindowExW(0, name, "", WS_CHILD | WS_VISIBLE, 0, 0, 300, 200, parent, None, None, None)


def process_b(pipe, slow):
    """A window `control` takes MAKE(container) and FOCUS(window); the others log what they get."""
    u = user32()
    got = pipe["got"]

    def on_message(hwnd, message, wparam, lparam):
        if message == WM_KEYDOWN:
            time.sleep(slow)
        elif message == WM_CHAR:
            got.put((hwnd, chr(wparam)))
            return 0
        elif message == MAKE:
            return child("ProbeB", lparam, u)
        elif message == FOCUS:
            u.SetFocus(lparam)
            return u.GetFocus() or 0
        elif message == CLOSE:
            return 1 if u.DestroyWindow(lparam) else 0
        return u.DefWindowProcW(hwnd, message, wparam, lparam)

    proc = WNDPROC(on_message)
    register(u, "ProbeB", proc)
    pipe["ready"].put(u.CreateWindowExW(0, "ProbeB", "b", 0, 0, 0, 10, 10, None, None, None, None))
    pump(u)


def process_a(pipe):
    """The window of the app: MAKE gives a container, CLOSE destroys one."""
    u = user32()

    def on_message(hwnd, message, wparam, lparam):
        if message == MAKE:
            return child("ProbeA", hwnd, u)
        if message == CLOSE:
            u.DestroyWindow(lparam)
            time.sleep(wparam / 1000)
            return 0
        return u.DefWindowProcW(hwnd, message, wparam, lparam)

    proc = WNDPROC(on_message)
    register(u, "ProbeA", proc)
    window = u.CreateWindowExW(0, "ProbeA", "a", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 50, 50, 600, 400, None, None, None, None)
    pipe["ready"].put(window)
    pump(u)


def main():
    out, rounds = sys.argv[1], int(sys.argv[2])
    context = multiprocessing.get_context("spawn")
    u = user32()

    def send(inputs):
        array = (uia.INPUT * len(inputs))(*inputs)
        assert u.SendInput(len(inputs), array, ctypes.sizeof(uia.INPUT)) == len(inputs)

    def typed(text, packets):
        if packets:
            send(uia.text_inputs(text))
        else:
            send([uia.key_input(uia.virtual_key(key), down) for key in text for down in (True, False)])

    a = {"ready": context.Queue()}
    b = {"ready": context.Queue(), "got": context.Queue()}
    processes = [context.Process(target=process_a, args=(a,), daemon=True),
                 context.Process(target=process_b, args=(b, 0.001), daemon=True)]
    for process in processes:
        process.start()
    window, control = a["ready"].get(timeout=30), b["ready"].get(timeout=30)
    time.sleep(1)
    send([uia.key_input(uia.VK_MENU, True), uia.key_input(uia.VK_MENU, False)])
    u.SetForegroundWindow(window)
    time.sleep(0.5)
    staying = u.SendMessageW(control, MAKE, 0, u.SendMessageW(window, MAKE, 0, 0))
    try:
        modes = ("none", "container-0", "container-10", "container-30", "child-then-container-0", "child-then-container-30")
        # the modes in turn, round by round
        for number in range(rounds):
            for mode in modes:
                for packets in (True, False):
                    name = f"win32-{mode}-{'packets' if packets else 'keys'}"
                    containers = [u.SendMessageW(window, MAKE, 0, 0) for _ in range(WINDOWS)]
                    children = [u.SendMessageW(control, MAKE, 0, container) for container in containers]
                    focus = u.SendMessageW(control, FOCUS, 0, staying)
                    time.sleep(0.03)
                    while not b["got"].empty():
                        b["got"].get()
                    word = f"t{uuid.uuid4().hex[:7]}x"
                    rest = "0123456789abkjh"
                    typed(word, packets)
                    if mode != "none":
                        for container, closing in zip(containers, children):
                            if mode.startswith("child"):
                                u.PostMessageW(control, CLOSE, 0, closing)
                            u.PostMessageW(window, CLOSE, int(mode.rsplit("-", 1)[1]), container)
                    for key in rest:
                        typed(key, packets)
                        time.sleep(0.002)
                    got, other = "", 0
                    try:
                        while len(got) < len(word + rest):
                            hwnd, char = b["got"].get(timeout=2)
                            other += hwnd != staying
                            got += char
                    except Exception:  # queue.Empty: text is lost
                        pass
                    good = got == word + rest
                    with open(out, "a", encoding="utf-8") as lines:
                        lines.write(json.dumps({"case": name, "round": number, "ok": good, "want": word + rest,
                                                "error": None if good else f"got {got!r}", "other": other,
                                                "focus": focus == staying,
                                                "logs": {"foreground": u.GetForegroundWindow() == window}}) + "\n")
                    for container in containers:
                        u.SendMessageW(window, CLOSE, 0, container)
    finally:
        for process in processes:
            process.terminate()


if __name__ == "__main__":
    main()
