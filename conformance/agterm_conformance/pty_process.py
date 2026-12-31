"""A program on a pty of its own, its output drained: a live session's second client (`live_client`, and the Swift
reference's own in impls/swift_macos.py), the local stand-in for a viewer attached over ssh."""

from __future__ import annotations

import fcntl
import os
import struct
import subprocess
import termios
import threading
from collections.abc import Mapping, Sequence
from types import TracebackType
from typing import Self

from agterm_conformance import clock, llvm_profiles
from agterm_conformance.piped_process import KEPT_OUTPUT, STOP_TIMEOUT


class PtyProcess:
    """A program on a pty of its own, its output drained so it never blocks writing; `stop` ends and reaps it."""

    def __init__(
        self,
        argv: Sequence[str],
        env: Mapping[str, str],
        columns: int = 80,
        rows: int = 24,
        cell: tuple[int, int] = (0, 0),
    ) -> None:
        """`cell` is the pixel size of a cell; with none, the terminal tells no pixels."""
        master, slave = os.openpty()
        try:
            size = struct.pack("HHHH", rows, columns, columns * cell[0], rows * cell[1])
            fcntl.ioctl(slave, termios.TIOCSWINSZ, size)
            self.process = subprocess.Popen(
                list(argv), stdin=slave, stdout=slave, stderr=slave, env=dict(env), start_new_session=True
            )
        except BaseException:
            os.close(master)
            raise
        finally:
            os.close(slave)
        self._master: int | None = master
        self._output = bytearray()
        self._lock = threading.Lock()
        self._reading = threading.Event()
        self._reading.set()
        self._drain = threading.Thread(target=self._read_all, args=(master,), daemon=True)
        self._drain.start()

    def _read_all(self, master: int) -> None:
        while True:
            self._reading.wait()
            try:
                chunk = os.read(master, 4096)
            except OSError:  # EIO on Linux once the program and its pty slave are gone
                return
            if not chunk:
                return
            with self._lock:
                self._output += chunk
                del self._output[:-KEPT_OUTPUT]

    def output(self) -> str:
        with self._lock:
            return self._output.decode(errors="replace")

    def send(self, data: bytes) -> None:
        """Writes `data` to the program's terminal, as a person typing at it does."""
        assert self._master is not None, "the process has stopped"
        os.write(self._master, data)

    def pause(self) -> None:
        """Stops reading the terminal, as a terminal that stopped reading does: past what the pty holds, the program's
        writes block. `stop` reads again."""
        self._reading.clear()

    def line_mode(self) -> bool:
        """Whether the terminal is in its own line mode (canonical input), not a raw mode its program set."""
        if self._master is None:
            raise ValueError("the pty is closed")
        return bool(termios.tcgetattr(self._master)[3] & termios.ICANON)

    def stop(self, timeout: float = STOP_TIMEOUT) -> None:
        """SIGTERM this program's own pid, SIGKILL it if it ignores that, then close the pty."""
        self._reading.set()
        if self.process.poll() is None:
            terminated = llvm_profiles.terminate(self.process)
            try:
                clock.wait_process(self.process, timeout)
            except subprocess.TimeoutExpired:
                self.process.kill()
                clock.wait_process(self.process, timeout)
            llvm_profiles.record_if_signalled(
                self.process.pid, self.process.args[0], self.process.returncode, "PtyProcess.stop: ended before it exited",
                terminated=terminated,
            )
        self._drain.join(timeout)
        if self._master is not None:
            os.close(self._master)
            self._master = None

    def __enter__(self) -> Self:
        return self

    def __exit__(
        self, kind: type[BaseException] | None, error: BaseException | None, trace: TracebackType | None
    ) -> None:
        self.stop()

