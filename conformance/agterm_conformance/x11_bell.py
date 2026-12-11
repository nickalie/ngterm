"""The Bells an instance's private X display gets (Linux ui layer only): a watcher counts each core `Bell` request any
client sends that the X server dispatches, as the server would ring it on a desktop.

The watcher is a child process of its own (`python -m agterm_conformance.x11_bell <display>`) on a RECORD context of
the display; it prints `ready` once the server records, then one `bell` line per Bell. A server without the RECORD
extension prints `no-record` and the watcher is not usable. python-xlib, which the atspi driver already needs, is its
X client."""

from __future__ import annotations

import os
import subprocess
import sys
import threading
import time

READY = "ready"
NO_RECORD = "no-record"
BELL_OPCODE = 104


class NoRecord(RuntimeError):
    """The display has no RECORD extension, so no watcher can see its Bells."""


class BellWatcher:
    """Counts the Bells `display` dispatches from the moment it starts until `close`."""

    def __init__(self, display: str) -> None:
        # without HOME python-xlib reads no ~/.Xauthority, whose warnings would come before `ready`
        env = {name: value for name, value in os.environ.items()
               if name not in ("WAYLAND_DISPLAY", "XAUTHORITY", "HOME")}
        env["DISPLAY"] = display
        self.process = subprocess.Popen(
            [sys.executable, "-m", "agterm_conformance.x11_bell", display],
            env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        assert self.process.stdout is not None
        first = self.process.stdout.readline().strip()
        if first == NO_RECORD:
            self.close()
            raise NoRecord(f"{display} has no RECORD extension")
        if first != READY:
            try:
                rest, _ = self.process.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                rest, _ = self.process.communicate()
            output = "\n".join(line for line in (first, rest.rstrip()) if line)
            raise RuntimeError(f"the bell watcher did not start:\n{output}")
        self._bells = 0
        self._other: list[str] = []
        self._changed = threading.Condition()
        self._reader = threading.Thread(target=self._read, daemon=True)
        self._reader.start()

    def _read(self) -> None:
        assert self.process.stdout is not None
        for line in self.process.stdout:
            with self._changed:
                if line.strip() == "bell":
                    self._bells += 1
                else:
                    self._other.append(line.rstrip())
                self._changed.notify_all()

    @property
    def bells(self) -> int:
        with self._changed:
            return self._bells

    def wait_bells(self, count: int, timeout: float) -> int:
        """The Bells so far once there are `count` of them, or when `timeout` seconds pass with fewer."""
        deadline = time.monotonic() + timeout
        with self._changed:
            while self._bells < count and (left := deadline - time.monotonic()) > 0:
                self._changed.wait(left)
            return self._bells

    def problems(self) -> list[str]:
        """What the watcher printed besides Bells (an X error, a traceback), and its exit if it stopped."""
        with self._changed:
            lines = list(self._other)
        code = self.process.poll()
        return lines + ([f"the bell watcher exited with {code}"] if code is not None else [])

    def close(self) -> None:
        self.process.terminate()
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()

    def __enter__(self) -> BellWatcher:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()


def _requests(data: bytes, byteorder: str):
    """The opcodes of the core requests in one RECORD block of client data."""
    while len(data) >= 4:
        length = int.from_bytes(data[2:4], byteorder) * 4 or 4
        yield data[0]
        data = data[length:]


def _watch(display_name: str) -> None:
    from Xlib import display as xdisplay
    from Xlib.ext import record

    control = xdisplay.Display(display_name)
    if not control.has_extension("RECORD"):
        print(NO_RECORD, flush=True)
        return
    data = xdisplay.Display(display_name)
    context = control.record_create_context(0, [record.AllClients], [{
        "core_requests": (BELL_OPCODE, BELL_OPCODE), "core_replies": (0, 0),
        "ext_requests": (0, 0, 0, 0), "ext_replies": (0, 0, 0, 0), "delivered_events": (0, 0),
        "device_events": (0, 0), "errors": (0, 0), "client_started": False, "client_died": False,
    }])
    control.sync()

    def recorded(reply) -> None:
        if reply.category == record.StartOfData:
            print(READY, flush=True)
        elif reply.category == record.FromClient:
            # a local client speaks this host's byte order
            for opcode in _requests(reply.data, sys.byteorder):
                if opcode == BELL_OPCODE:
                    print("bell", flush=True)

    data.record_enable_context(context, recorded)


if __name__ == "__main__":
    _watch(sys.argv[1])
