"""An X input method (XIM) on a Linux ui instance's own Xvfb, as IBus and Fcitx are to an X11 program.

It composes as a Pinyin input source does: the letters of a word are the composition that the program shows, Space
commits the characters for it, and Escape drops it. Each other key goes back to the program. The app connects to it at
its start, so the server must run before that, and the app's environment must name it (`XMODIFIERS`).

The messages are those of the X Input Method Protocol 1.0, each in a property of the client's window."""

from __future__ import annotations

import os
import select
import struct
import threading
from typing import Any

from agterm_conformance.wait import wait_until

SERVER = "ngterm-conformance"
XMODIFIERS = f"@im={SERVER}"
WORDS = {"ni": "你", "hao": "好", "nihao": "你好"}

CONNECT, CONNECT_REPLY, DISCONNECT, DISCONNECT_REPLY = 1, 2, 3, 4
OPEN, OPEN_REPLY, CLOSE, CLOSE_REPLY = 30, 31, 32, 33
ENCODING_NEGOTIATION, ENCODING_NEGOTIATION_REPLY = 38, 39
GET_IM_VALUES, GET_IM_VALUES_REPLY = 44, 45
CREATE_IC, CREATE_IC_REPLY, DESTROY_IC, DESTROY_IC_REPLY = 50, 51, 52, 53
SET_IC_VALUES, SET_IC_VALUES_REPLY = 54, 55
FORWARD_EVENT, COMMIT, RESET_IC, RESET_IC_REPLY = 60, 63, 64, 65
PREEDIT_START, PREEDIT_DRAW, PREEDIT_DONE = 73, 75, 78

INPUT_METHOD = 1
PREEDIT_CALLBACKS_STATUS_NOTHING = 0x402
COMMIT_CHARS = 2
NO_STRING, NO_FEEDBACK = 1, 2
UNDERLINE = 2
KEY_PRESS = 2
# the modifiers that make a key a shortcut: Control, Alt and Super
SHORTCUT = 0x4 | 0x8 | 0x40
IM_ATTRIBUTES = (("queryInputStyle", 10),)
IC_ATTRIBUTES = (("inputStyle", 3), ("clientWindow", 5), ("focusWindow", 5), ("preeditAttributes", 0x7FFF),
                 ("spotLocation", 12))  # fmt: skip


def _padded(data: bytes) -> bytes:
    return data + bytes(-len(data) % 4)


def _compound_text(text: str) -> bytes:
    return b"\x1b%G" + text.encode() + b"\x1b%@"


def message(opcode: int, body: bytes = b"") -> bytes:
    body = _padded(body)
    return struct.pack("=BBH", opcode, 0, len(body) // 4) + body


def _attributes(attributes: tuple[tuple[str, int], ...], first: int) -> bytes:
    return b"".join(
        struct.pack("=HHH", first + index, kind, len(name)) + name.encode() + bytes(-(2 + len(name)) % 4)
        for index, (name, kind) in enumerate(attributes)
    )


def open_reply() -> bytes:
    im = _attributes(IM_ATTRIBUTES, 0)
    ic = _attributes(IC_ATTRIBUTES, len(IM_ATTRIBUTES))
    return message(OPEN_REPLY, struct.pack("=HH", INPUT_METHOD, len(im)) + im + struct.pack("=HH", len(ic), 0) + ic)


def commit(context: int, text: str) -> bytes:
    data = _compound_text(text)
    return message(COMMIT, struct.pack("=HHHH", INPUT_METHOD, context, COMMIT_CHARS, len(data)) + data)


def preedit_draw(context: int, replaced: int, text: str) -> bytes:
    """The composition is now `text`, in place of `replaced` characters."""
    data = _compound_text(text) if text else b""
    string = struct.pack("=H", len(data)) + data
    feedback = struct.pack("=I", UNDERLINE) * len(text)
    return message(
        PREEDIT_DRAW,
        struct.pack("=HHiiiI", INPUT_METHOD, context, len(text), 0, replaced, 0 if text else NO_STRING | NO_FEEDBACK)
        + string + bytes(-len(string) % 4) + struct.pack("=HH", len(feedback), 0) + feedback,
    )  # fmt: skip


class Composer:
    """What the input source does with a key: the messages that answer it, or None for a key that is the program's."""

    def __init__(self) -> None:
        self.letters = ""

    def key(self, context: int, symbol: int, modifiers: int) -> list[bytes] | None:
        if modifiers & SHORTCUT:
            return None
        before = len(self.letters)
        ids = struct.pack("=HH", INPUT_METHOD, context)
        if ord("a") <= symbol <= ord("z"):
            self.letters += chr(symbol)
            start = [] if before else [message(PREEDIT_START, ids)]
            return [*start, preedit_draw(context, before, self.letters)]
        if not self.letters:
            return None
        if symbol not in (ord(" "), 0xFF1B):
            return []
        word, self.letters = self.letters, ""
        done = [preedit_draw(context, before, ""), message(PREEDIT_DONE, ids)]
        return done if symbol == 0xFF1B else [*done, commit(context, WORDS[word])]


class InputMethod:
    def __init__(self, display: str) -> None:
        from Xlib import X, Xatom
        from Xlib import display as xdisplay
        from Xlib.protocol import event

        self._x, self._xatom, self._event = X, Xatom, event
        self._display = xdisplay.Display(display)
        root = self._display.screen().root
        self._window = root.create_window(0, 0, 1, 1, 0, X.CopyFromParent, X.InputOnly)
        self._atoms = {name: self._display.intern_atom(name) for name in (
            "XIM_SERVERS", f"@server={SERVER}", "LOCALES", "TRANSPORT", "_XIM_XCONNECT", "_XIM_PROTOCOL")}  # fmt: skip
        self._selection = self._atoms[f"@server={SERVER}"]
        self._window.set_selection_owner(self._selection, X.CurrentTime)
        root.change_property(self._atoms["XIM_SERVERS"], Xatom.ATOM, 32, [self._selection], X.PropModePrepend)
        self._display.sync()
        # the app's window for each window of ours that takes its messages
        self._clients: dict[int, Any] = {}
        self._composer = Composer()
        self._contexts = 0
        self._sent = 0
        self._failure: BaseException | None = None
        self._stop, self._stopped = os.pipe()
        self._thread = threading.Thread(target=self._serve, name="x11-input-method", daemon=True)
        self._thread.start()

    # -- what a test reads

    @property
    def composition(self) -> str:
        if self._failure is not None:
            raise RuntimeError("the input method stopped") from self._failure
        return self._composer.letters

    def wait_connected(self) -> None:
        """The app has an input context: the next keys go to this input source."""

        def connected() -> bool:
            assert self.composition == "" and self._contexts > 0, "the app made no input context"
            return True

        connected.__qualname__ = "the app has an input context"
        wait_until(connected)

    def wait_composition(self, letters: str) -> None:
        def composed() -> bool:
            assert self.composition == letters, f"the composition is {self.composition!r}"
            return True

        composed.__qualname__ = f"the composition {letters!r}"
        wait_until(composed)

    # -- the server

    def _serve(self) -> None:
        try:
            while True:
                while self._display.pending_events():
                    self._handle(self._display.next_event())
                ready, _, _ = select.select([self._display.fileno(), self._stop], [], [])
                if self._stop in ready:
                    return
        except BaseException as error:  # noqa: BLE001 - raised by the test's next read
            self._failure = error

    def _handle(self, event: Any) -> None:
        if event.type == self._x.SelectionRequest:
            self._convert(event)
        elif event.type == self._x.ClientMessage and event.client_type == self._atoms["_XIM_XCONNECT"]:
            self._connect(event)
        elif event.type == self._x.ClientMessage and event.client_type == self._atoms["_XIM_PROTOCOL"]:
            self._answer(event.window, self._read(event))

    def _convert(self, request: Any) -> None:
        answers = {self._atoms["LOCALES"]: b"@locale=C", self._atoms["TRANSPORT"]: b"@transport=X/"}
        answer = answers.get(request.target)
        if answer is not None:
            request.requestor.change_property(request.property, request.target, 8, answer)
        request.requestor.send_event(self._event.SelectionNotify(
            time=request.time, requestor=request.requestor, selection=request.selection, target=request.target,
            property=request.property if answer is not None else self._x.NONE))  # fmt: skip
        self._display.flush()

    def _connect(self, event: Any) -> None:
        client = self._display.create_resource_object("window", event.data[1][0])
        ours = self._window.create_window(0, 0, 1, 1, 0, self._x.CopyFromParent, self._x.InputOnly)
        self._clients[ours.id] = client
        self._message(client, "_XIM_XCONNECT", [ours.id, 0, 0, 0, 0])

    def _message(self, client: Any, kind: str, data: list[int]) -> None:
        client.send_event(self._event.ClientMessage(window=client, client_type=self._atoms[kind], data=(32, data)))
        self._display.flush()

    def _read(self, event: Any) -> bytes:
        form, data = event.data
        if form == 8:
            return bytes(data)
        length, atom = data[0], data[1]
        return event.window.get_property(atom, self._x.AnyPropertyType, 0, length, delete=True).value

    def _send(self, client: Any, data: bytes) -> None:
        self._sent += 1
        atom = self._display.intern_atom(f"_NGTERM_XIM_{self._sent % 64}")
        client.change_property(atom, self._xatom.STRING, 8, data, self._x.PropModeAppend)
        self._message(client, "_XIM_PROTOCOL", [len(data), atom, 0, 0, 0])

    def _answer(self, ours: Any, data: bytes) -> None:
        client = self._clients[ours.id]
        opcode, body = data[0], data[4:]
        if opcode == FORWARD_EVENT:
            self._key(client, data)
            return
        ids = body[:4]
        if opcode == CREATE_IC:
            self._contexts += 1
            ids = struct.pack("=HH", INPUT_METHOD, self._contexts)
        elif opcode == RESET_IC:
            self._composer.letters = ""
        replies = {
            CONNECT: lambda: message(CONNECT_REPLY, struct.pack("=HH", 1, 0)),
            DISCONNECT: lambda: message(DISCONNECT_REPLY),
            OPEN: open_reply,
            CLOSE: lambda: message(CLOSE_REPLY, ids),
            ENCODING_NEGOTIATION: lambda: message(
                ENCODING_NEGOTIATION_REPLY, struct.pack("=HHhH", INPUT_METHOD, 0, 0, 0)),
            GET_IM_VALUES: lambda: message(GET_IM_VALUES_REPLY, struct.pack(
                "=HHHHHHI", INPUT_METHOD, 12, 0, 8, 1, 0, PREEDIT_CALLBACKS_STATUS_NOTHING)),
            CREATE_IC: lambda: message(CREATE_IC_REPLY, ids),
            DESTROY_IC: lambda: message(DESTROY_IC_REPLY, ids),
            SET_IC_VALUES: lambda: message(SET_IC_VALUES_REPLY, ids),
            RESET_IC: lambda: message(RESET_IC_REPLY, ids + bytes(4)),
        }  # fmt: skip
        if opcode in replies:
            self._send(client, replies[opcode]())

    def _key(self, client: Any, data: bytes) -> None:
        _method, context, _flag, _serial, kind, code = struct.unpack("=HHHHBB", data[4:14])
        (state,) = struct.unpack("=H", data[40:42])
        answers = None
        if kind == KEY_PRESS:
            answers = self._composer.key(context, self._display.keycode_to_keysym(code, 0), state)
        for answer in [data] if answers is None else answers:
            self._send(client, answer)

    def close(self) -> None:
        os.write(self._stopped, b"x")
        self._thread.join(5)
        self._display.close()
        os.close(self._stop)
        os.close(self._stopped)

    def __enter__(self) -> InputMethod:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()
