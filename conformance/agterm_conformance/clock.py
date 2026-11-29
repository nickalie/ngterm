"""The harness's clock for deadlines: on POSIX it does not count the time in which this process was stopped.

A job control or a heat guard can stop the whole run with SIGSTOP (the app, its servers and the harness alike) and
continue it minutes later with SIGCONT. `time.monotonic()` counts that pause, so each deadline set before it ran out
during it, and a reply that came a moment after the SIGCONT failed as a timeout. Here `monotonic()` counts at most
`STOP_GRACE` of each stop, and `sliced` splits a blocking wait into parts of `SLICE` at most, so that a wait the kernel
timed during a pause checks this clock again before it gives up. A wait with no stop ends at the same time as before.

A stop is found by a heartbeat thread that ticks each `TICK`: wall time between two ticks that the process did not
spend on its CPU is a stop. A thread that holds the GIL for a long time uses CPU time, thus it is not a stop.

On Windows, which has no SIGSTOP, `monotonic()` is `time.monotonic()` and `sliced` waits for all the time that is
left, again when a wait of the kernel ends a timer tick early.
"""

from __future__ import annotations

import os
import queue
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Sequence
from concurrent.futures import Future
from concurrent.futures import wait as wait_futures
from typing import Any, TypeVar

POSIX = sys.platform != "win32"
TICK = 0.05
# The part of each stop the clock counts; it also keeps scheduling delays on a loaded host out of the pauses.
STOP_GRACE = 0.5
# The longest single blocking wait: after a pause, a wait the kernel timed ends at most this late to re-check the clock.
SLICE = 0.5
# A socket takes a zero timeout as non-blocking mode, so the last wait before a deadline is never shorter.
MIN_WAIT = 0.001
T = TypeVar("T")


class PauseClock:
    """`now()` is `wall()` less the part of each stop that is longer than `STOP_GRACE`. `heartbeat` starts the thread
    that ticks; without it, only the calls of `tick()` record the stops."""

    def __init__(
        self,
        wall: Callable[[], float] = time.monotonic,
        cpu: Callable[[], float] = time.process_time,
        heartbeat: bool = True,
    ) -> None:
        self._read_wall, self._read_cpu = wall, cpu
        self._lock = threading.Lock()
        self._paused = 0.0
        self._wall, self._cpu = wall(), cpu()
        self._heartbeat = heartbeat
        self._thread: threading.Thread | None = None

    def _stopped(self, wall: float, cpu: float) -> float:
        return max(0.0, (wall - self._wall) - (cpu - self._cpu) - STOP_GRACE)

    def now(self) -> float:
        with self._lock:
            if self._heartbeat and self._thread is None:
                self._thread = threading.Thread(target=self._beat, name="pause-clock", daemon=True)
                self._thread.start()
            wall, cpu = self._read_wall(), self._read_cpu()
            return wall - self._paused - self._stopped(wall, cpu)

    def tick(self) -> None:
        with self._lock:
            wall, cpu = self._read_wall(), self._read_cpu()
            self._paused += self._stopped(wall, cpu)
            self._wall, self._cpu = wall, cpu

    def _beat(self) -> None:
        while True:
            time.sleep(TICK)
            self.tick()


_clock = PauseClock()


def _reset_after_fork() -> None:
    global _clock
    _clock = PauseClock()


if POSIX:
    os.register_at_fork(after_in_child=_reset_after_fork)


def monotonic() -> float:
    """Seconds on a monotonic clock that, on POSIX, counts at most `STOP_GRACE` of each stop of this process."""
    return _clock.now() if POSIX else time.monotonic()


def remaining(deadline: float) -> float:
    """The time left to `deadline`, a `monotonic()` value; negative once it passed."""
    return deadline - monotonic()


def until(wait: Callable[[float | None], T], deadline: float | None, *expired: type[BaseException]) -> T:
    """`wait(seconds)` until it returns, up to `deadline`, a `monotonic()` value (None: no limit).

    `wait` must raise one of `expired` when its seconds end, and leave nothing half done then: a socket `recv`, a
    `Popen.wait`, a `communicate`, a `queue.get`. Past the deadline the last of these exceptions is raised again. It
    always waits once, as a zero timeout does.
    """
    longest = SLICE if POSIX else None
    while True:
        left = longest if deadline is None else max(MIN_WAIT, remaining(deadline))
        if longest is not None and left is not None:
            left = min(longest, left)
        try:
            return wait(left)
        except expired:
            if deadline is not None and remaining(deadline) <= 0:
                raise


def sliced(wait: Callable[[float | None], T], timeout: float | None, *expired: type[BaseException]) -> T:
    """`until` with a deadline `timeout` seconds from now; a `subprocess.TimeoutExpired` names this whole timeout."""
    try:
        return until(wait, None if timeout is None else monotonic() + timeout, *expired)
    except subprocess.TimeoutExpired as error:
        error.timeout = timeout
        raise


def wait_process(process: subprocess.Popen[Any], timeout: float | None) -> int:
    """`process.wait(timeout)` on `monotonic()`: raises `subprocess.TimeoutExpired` past the timeout."""
    return sliced(lambda seconds: process.wait(seconds), timeout, subprocess.TimeoutExpired)


def communicate(
    process: subprocess.Popen[Any], input: Any = None, timeout: float | None = None
) -> tuple[Any, Any]:
    """`process.communicate(input, timeout)` on `monotonic()`. A repeated `communicate` loses no output and takes no
    input, thus only the first part gives `input`."""
    first = [input]

    def part(seconds: float | None) -> tuple[Any, Any]:
        given, first[0] = first[0], None
        return process.communicate(given, seconds)

    return sliced(part, timeout, subprocess.TimeoutExpired)


def run(argv: Sequence[str | os.PathLike[str]], timeout: float, *, input: Any = None, **popen: Any) -> subprocess.CompletedProcess[Any]:
    """`subprocess.run(argv, timeout=timeout, check=False, ...)` on `monotonic()`: past the timeout the process is
    killed and `subprocess.TimeoutExpired` carries its output, as `subprocess.run` does."""
    if input is not None:
        popen["stdin"] = subprocess.PIPE
    if popen.pop("capture_output", False):
        popen["stdout"] = popen["stderr"] = subprocess.PIPE
    with subprocess.Popen(argv, **popen) as process:
        try:
            stdout, stderr = communicate(process, input, timeout)
        except subprocess.TimeoutExpired as error:
            process.kill()
            if POSIX:
                # A descendant can hold the pipes open for ever, so read only what is in them already.
                process.wait()
                error.output = _with_buffered(process.stdout, error.output)
                error.stderr = _with_buffered(process.stderr, error.stderr)
            else:
                error.output, error.stderr = process.communicate()
            raise
        except BaseException:
            process.kill()
            raise
    return subprocess.CompletedProcess(process.args, process.returncode, stdout, stderr)


def _with_buffered(pipe: Any, read: bytes | None) -> bytes | None:
    """`read` and the bytes in `pipe` now (POSIX only): no wait for more, and none a descendant writes later."""
    if pipe is None or pipe.closed:
        return read
    import fcntl
    import termios

    fd = pipe.fileno()
    left = int.from_bytes(fcntl.ioctl(fd, termios.FIONREAD, bytes(4)), sys.byteorder)
    os.set_blocking(fd, False)
    chunks = [] if read is None else [read]
    while left > 0:
        try:
            chunk = os.read(fd, left)
        except BlockingIOError:
            break
        if not chunk:
            break
        chunks.append(chunk)
        left -= len(chunk)
    return b"".join(chunks) if chunks else read


def queue_get(source: queue.Queue[T], timeout: float | None) -> T:
    """`source.get(timeout=timeout)` on `monotonic()`: raises `queue.Empty` past the timeout."""
    return sliced(lambda seconds: source.get(timeout=seconds), timeout, queue.Empty)


class _NotDone(Exception):
    pass


def done_within(done: Callable[[float | None], bool], timeout: float | None) -> bool:
    """`done(seconds)` in waits of `sliced` until it is True, up to `timeout`: False past the timeout."""

    def part(seconds: float | None) -> None:
        if not done(seconds):
            raise _NotDone

    try:
        sliced(part, timeout, _NotDone)
    except _NotDone:
        return False
    return True


def result(future: Future[T], timeout: float | None) -> T:
    """`future.result(timeout)` on `monotonic()`: raises `TimeoutError` past the timeout, and the job's own exception
    at once."""
    if not done_within(lambda seconds: bool(wait_futures([future], seconds).done), timeout):
        raise TimeoutError
    return future.result()


def join(thread: threading.Thread, timeout: float | None) -> bool:
    """`thread.join(timeout)` on `monotonic()`: True once the thread ended."""

    def ended(seconds: float | None) -> bool:
        thread.join(seconds)
        return not thread.is_alive()

    return done_within(ended, timeout)
