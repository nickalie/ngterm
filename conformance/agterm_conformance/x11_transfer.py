"""What a desktop gives a pane to paste or drop, on an instance's private X display (Linux ui layer only): a clipboard
owner that offers files (`text/uri-list`), text or a PNG, as a file manager or an image viewer does when it copies,
and a drag source that drops files on a point of the screen through the XDND protocol, as a file manager's drag does.

Each runs as a child process of its own (`python -m agterm_conformance.x11_transfer`), on the display it is given, as
does the reader of what the app copied:

- `ClipboardOwner(display, offers)` owns CLIPBOARD and answers each request until it is closed.
- `drop_files(display, x, y, paths)` grabs the pointer, as the source of a drag does, so that the receiver gets no
  motion of it. It then warps the pointer to the root point (x, y), where the receiver reads the drop's position, finds
  the XdndAware window under it, and goes through enter, position, the receiver's read of the data, drop and the
  receiver's finish.
- `drag_out_before_the_list(display, x, y, paths)` starts the same drag, but leaves the window before it answers the
  receiver's request for the data, as a fast move across a window does.
- `read_clipboard(display, target)` asks CLIPBOARD's owner for `target`, as a program that pastes does.

All use python-xlib, which the atspi driver already needs."""

from __future__ import annotations

import os
import subprocess
import sys
import time
from collections.abc import Mapping, Sequence
from functools import partial
from pathlib import Path

URI_LIST = "text/uri-list"
PNG = "image/png"
TEXT = ("UTF8_STRING", "text/plain;charset=utf-8")
XDND_VERSION = 5
DROP_TIMEOUT = 30.0
READ_TIMEOUT = 10.0
# the reader's exit code for a clipboard that has no owner or does not offer the target
NOT_OFFERED = 3
READY = "owner"


def uri_list(paths: Sequence[Path]) -> bytes:
    """The `text/uri-list` of `paths`, CRLF-ended as RFC 2483 says."""
    return "".join(f"{Path(path).as_uri()}\r\n" for path in paths).encode()


def _env(display: str) -> dict[str, str]:
    env = {name: value for name, value in os.environ.items() if name not in ("WAYLAND_DISPLAY", "XAUTHORITY")}
    env["DISPLAY"] = display
    return env


def _command(*args: str) -> list[str]:
    return [sys.executable, "-m", "agterm_conformance.x11_transfer", *args]


class ClipboardOwner:
    """Owns the CLIPBOARD selection of `display` with `offers` (MIME type -> bytes) until `close`."""

    def __init__(self, display: str, offers: Mapping[str, bytes], directory: Path) -> None:
        args = []
        for index, (mime, data) in enumerate(offers.items()):
            path = directory / f"clipboard-offer-{index}"
            path.write_bytes(data)
            args += [mime, os.fspath(path)]
        self.process = subprocess.Popen(
            _command("clipboard", *args), env=_env(display), stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True,
        )
        assert self.process.stdout is not None
        line = self.process.stdout.readline().strip()
        if line != READY:
            self.close()
            raise RuntimeError(f"the clipboard owner did not start: {line!r}")

    def close(self) -> None:
        self.process.terminate()
        try:
            self.process.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.communicate()

    def __enter__(self) -> ClipboardOwner:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()


def drop_files(display: str, x: int, y: int, paths: Sequence[Path]) -> None:
    """Drops `paths` at the root point (x, y) of `display`; raises when the receiver does not finish the drop."""
    _drag("drop", display, x, y, paths)


def drag_out_before_the_list(display: str, x: int, y: int, paths: Sequence[Path]) -> None:
    """Drags `paths` over (x, y) of `display` and out again; the receiver gets them only after the drag left."""
    _drag("leave", display, x, y, paths)


def _drag(end: str, display: str, x: int, y: int, paths: Sequence[Path]) -> None:
    result = subprocess.run(
        _command(end, str(x), str(y), *(os.fspath(path) for path in paths)), env=_env(display),
        capture_output=True, text=True, timeout=DROP_TIMEOUT + 5,
    )
    if result.returncode != 0:
        raise RuntimeError(f"the drag failed: {result.stdout}{result.stderr}")


def read_clipboard(display: str, target: str) -> bytes | None:
    """What CLIPBOARD's owner on `display` gives for `target`; None when it has no owner or does not offer it."""
    result = subprocess.run(_command("read", target), env=_env(display), capture_output=True, timeout=READ_TIMEOUT + 5)
    if result.returncode == NOT_OFFERED:
        return None
    if result.returncode != 0:
        raise RuntimeError(f"the clipboard read failed: {result.stderr.decode(errors='replace')}")
    return result.stdout


# -- the child process


def _answer(display, request, offers: Mapping[str, bytes]) -> None:
    from Xlib import X, Xatom
    from Xlib.protocol import event

    targets = display.intern_atom("TARGETS")
    prop = request.property or request.target
    if request.target == targets:
        atoms = [targets] + [display.intern_atom(mime) for mime in offers]
        request.requestor.change_property(prop, Xatom.ATOM, 32, atoms)
    elif (name := display.get_atom_name(request.target)) in offers:
        request.requestor.change_property(prop, request.target, 8, offers[name])
    else:
        prop = X.NONE
    notify = event.SelectionNotify(
        time=request.time, requestor=request.requestor, selection=request.selection, target=request.target,
        property=prop,
    )
    request.requestor.send_event(notify)
    display.flush()


def _own_clipboard(args: Sequence[str]) -> None:
    from Xlib import X, display as xdisplay

    offers = {mime: Path(path).read_bytes() for mime, path in zip(args[::2], args[1::2], strict=True)}
    if any(mime in offers for mime in TEXT):
        offers.update({mime: next(offers[m] for m in TEXT if m in offers) for mime in TEXT})
    display = xdisplay.Display()
    window = display.screen().root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
    selection = display.intern_atom("CLIPBOARD")
    window.set_selection_owner(selection, X.CurrentTime)
    display.sync()
    if display.get_selection_owner(selection) != window:
        raise SystemExit("could not own CLIPBOARD")
    print(READY, flush=True)
    while True:
        request = display.next_event()
        if request.type == X.SelectionRequest:
            _answer(display, request, offers)
        elif request.type == X.SelectionClear:
            return


def _read_clipboard(args: Sequence[str]) -> None:
    from Xlib import X, display as xdisplay

    display = xdisplay.Display()
    window = display.screen().root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
    result = display.intern_atom("CONFORMANCE_READ")
    window.convert_selection(display.intern_atom("CLIPBOARD"), display.intern_atom(args[0]), result, X.CurrentTime)
    display.flush()
    end = time.monotonic() + READ_TIMEOUT
    while time.monotonic() < end:
        if not display.pending_events():
            time.sleep(0.01)
            continue
        answer = display.next_event()
        if answer.type != X.SelectionNotify:
            continue
        if answer.property == X.NONE:
            raise SystemExit(NOT_OFFERED)
        found = window.get_full_property(result, X.AnyPropertyType)
        if found.property_type == display.intern_atom("INCR"):
            raise SystemExit("the owner sends the data in parts, which this reader does not take")
        value = found.value
        sys.stdout.buffer.write(value.encode("latin-1") if isinstance(value, str) else bytes(value))
        return
    raise SystemExit("the clipboard's owner did not answer")


def _aware_window_at(display, window, x: int, y: int):
    """The XdndAware window under the root point (x, y), searched from the top of the stacking order."""
    from Xlib import X

    aware = display.intern_atom("XdndAware")
    root = display.screen().root
    from Xlib.error import XError

    for child in reversed(window.query_tree().children):
        try:
            if child.get_attributes().map_state != X.IsViewable:
                continue
            geometry = child.get_geometry()
            origin = child.translate_coords(root, 0, 0)
        except XError:
            continue
        left, top = -origin.x, -origin.y
        if not (left <= x < left + geometry.width and top <= y < top + geometry.height):
            continue
        if child.get_full_property(aware, X.AnyPropertyType):
            return child
        if found := _aware_window_at(display, child, x, y):
            return found
    return None


def _send(display, target, kind: str, data: list[int]) -> None:
    from Xlib.protocol import event

    message = event.ClientMessage(window=target, client_type=display.intern_atom(kind), data=(32, data))
    target.send_event(message)
    display.flush()


def _wait(display, offers: Mapping[str, bytes], wanted: str) -> None:
    """Serves the drop's data until the receiver read it (`wanted` "request") or sent the message `wanted`."""
    from Xlib import X

    end = time.monotonic() + DROP_TIMEOUT
    while time.monotonic() < end:
        while display.pending_events():
            received = display.next_event()
            if received.type == X.SelectionRequest:
                _answer(display, received, offers)
                if wanted == "request":
                    return
            elif received.type == X.ClientMessage and display.get_atom_name(received.client_type) == wanted:
                return
        time.sleep(0.02)
    raise SystemExit(f"the receiver sent no {wanted}")


def _drag_files(args: Sequence[str], *, leave: bool) -> None:
    from Xlib import X, display as xdisplay

    x, y, paths = int(args[0]), int(args[1]), [Path(path) for path in args[2:]]
    display = xdisplay.Display()
    root = display.screen().root
    offers = {URI_LIST: uri_list(paths)}
    source = root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
    source.set_selection_owner(display.intern_atom("XdndSelection"), X.CurrentTime)
    grabbed = root.grab_pointer(
        False, X.PointerMotionMask | X.ButtonReleaseMask, X.GrabModeAsync, X.GrabModeAsync, X.NONE, X.NONE,
        X.CurrentTime,
    )
    if grabbed != X.GrabSuccess:
        raise SystemExit(f"could not grab the pointer: {grabbed}")
    root.warp_pointer(x, y)
    display.sync()
    target = _aware_window_at(display, root, x, y)
    if target is None:
        raise SystemExit(f"no XdndAware window at {x},{y}")
    copy = display.intern_atom("XdndActionCopy")
    position = [source.id, 0, (x << 16) | y, X.CurrentTime, copy]
    _send(display, target, "XdndEnter", [source.id, XDND_VERSION << 24, display.intern_atom(URI_LIST), 0, 0])
    _send(display, target, "XdndPosition", position)
    if leave:
        _send(display, target, "XdndLeave", [source.id, 0, 0, 0, 0])
        _wait(display, offers, "request")
        display.sync()
        return
    _wait(display, offers, "request")
    # the receiver reads the data on the first position; a second one is answered once it has
    _send(display, target, "XdndPosition", position)
    _wait(display, offers, "XdndStatus")
    _send(display, target, "XdndDrop", [source.id, 0, X.CurrentTime, 0, 0])
    _wait(display, offers, "XdndFinished")


if __name__ == "__main__":
    {
        "clipboard": _own_clipboard,
        "read": _read_clipboard,
        "drop": partial(_drag_files, leave=False),
        "leave": partial(_drag_files, leave=True),
    }[sys.argv[1]](sys.argv[2:])
