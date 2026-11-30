"""Deadlines across a SIGSTOP of the whole run, as a heat guard or job control sends it: a pause longer than a deadline
does not fail the wait, and a wait with no pause still fails at its deadline."""

import os
import signal
import subprocess
import sys
import textwrap
import time
from collections.abc import Callable, Iterator
from concurrent.futures import Future
from contextlib import contextmanager, suppress
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import pytest
from agterm_conformance import clock

POSIX_ONLY = pytest.mark.skipif(sys.platform == "win32", reason="Windows has no SIGSTOP")
CONFORMANCE = Path(clock.__file__).resolve().parents[1]
# Longer than each deadline below, as a heat pause of minutes is longer than the harness's 10s deadlines.
PAUSE = 3.0
# Room for a loaded host in the child's run time around a stop.
LATE = 0.4


class Child:
    """A Python child in a process group of its own, which the test stops and continues as a heat guard does."""

    def __init__(self, process: subprocess.Popen[str], stopped: Path) -> None:
        self.process = process
        self.stopped = stopped

    def line(self) -> str:
        assert self.process.stdout is not None
        line = self.process.stdout.readline().strip()
        assert line, f"the child ended early: {self.process.wait()}, {self.process.stderr.read() if self.process.stderr else ''}"
        return line

    def send(self, text: str) -> None:
        assert self.process.stdin is not None
        self.process.stdin.write(text + "\n")
        self.process.stdin.flush()

    def pause(self, seconds: float = PAUSE) -> float:
        """Stops the group for `seconds` and returns the `time.monotonic()` seconds in which it was surely stopped."""
        os.killpg(self.process.pid, signal.SIGSTOP)
        try:
            # SIGSTOP is asynchronous: the child can run on for a while on a starved host.
            _, status = os.waitpid(self.process.pid, os.WUNTRACED)
            assert os.WIFSTOPPED(status), f"the child did not stop: {status}"
            start = time.monotonic()
            self.stopped.touch()
            time.sleep(seconds)
        finally:
            end = time.monotonic()
            os.killpg(self.process.pid, signal.SIGCONT)
        return end - start


@contextmanager
def child(body: str, tmp_path: Path) -> Iterator[Child]:
    script = tmp_path / "child.py"
    script.write_text(HELPERS + textwrap.dedent(body))
    env = {**os.environ, "PYTHONPATH": os.pathsep.join([os.fspath(CONFORMANCE), os.environ.get("PYTHONPATH", "")])}
    process = subprocess.Popen(
        [sys.executable, "-u", os.fspath(script), os.fspath(tmp_path)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
        start_new_session=True,
    )
    try:
        yield Child(process, tmp_path / "stopped")
    finally:
        # An unreaped child keeps its pid, thus the group is still its own: a grandchild ends with it.
        if process.returncode is None:
            with suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGCONT)
                os.killpg(process.pid, signal.SIGKILL)
        process.communicate(timeout=10)


# Helpers for a child. `announced(call, line)` prints `line` when `call` starts for the first time: the timed wait has
# its deadline then, so the test can stop the child at once. `observed(call)` prints "resumed" at the first end of
# `call` after `Child.pause` touched `stopped`, which it does while the child is stopped: that end comes after the
# SIGCONT. Observe the call whose "not yet" result makes the harness compare its deadline. The test releases the wait
# only after "resumed": a harness that counted the pause gives up at that comparison, before the release. `wait_for`
# has a bound, so that a test never hangs on a file that never comes.
HELPERS = textwrap.dedent("""
    import sys, time
    from pathlib import Path

    def announced(call, line):
        started = [False]

        def wrapper(*args, **kwargs):
            if not started[0]:
                started[0] = True
                print(line, flush=True)
            return call(*args, **kwargs)

        return wrapper

    def observed(call):
        stopped, seen = Path(sys.argv[1]) / "stopped", [False]

        def wrapper(*args, **kwargs):
            try:
                return call(*args, **kwargs)
            finally:
                if not seen[0] and stopped.exists():
                    seen[0] = True
                    print("resumed", flush=True)

        return wrapper

    def wait_for(path):
        deadline = time.monotonic() + 120
        while not path.exists():
            if time.monotonic() > deadline:
                raise SystemExit(f"no {path.name} in 120s")
            time.sleep(0.01)
""")


@POSIX_ONLY
def test_a_stop_of_the_process_does_not_advance_the_clock(tmp_path: Path) -> None:
    body = """
        import sys, time
        from agterm_conformance import clock
        print(clock.monotonic(), time.monotonic())
        sys.stdin.readline()
        print(clock.monotonic(), time.monotonic())
    """
    with child(body, tmp_path) as proc:
        before, wall_before = map(float, proc.line().split())
        stopped = proc.pause()
        proc.send("go")
        after, wall_after = map(float, proc.line().split())
    assert wall_after - wall_before >= PAUSE
    # The child's run time around the stop counts on the clock, and on a starved host it is long.
    assert after - before <= wall_after - wall_before - stopped + clock.STOP_GRACE + LATE


# The server replies when the test releases it, after the client's first wait after the SIGCONT.
SERVER = """
    import socket, sys, threading
    from pathlib import Path
    from agterm_conformance.client import Client

    root = Path(sys.argv[1])
    socket.socket.recv = observed(socket.socket.recv)
    path = root / "control.sock"
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    listener.bind(str(path))
    listener.listen()

    def serve():
        conn, _ = listener.accept()
        with conn:
            data = b""
            while not data.endswith(b"\\n"):
                data += conn.recv(4096)
            print("received", flush=True)
            wait_for(root / "go")
            conn.sendall(b'{"ok":true,"result":{}}\\n')

    threading.Thread(target=serve, daemon=True).start()
"""


@POSIX_ONLY
def test_a_request_that_a_stop_interrupts_gets_its_reply(tmp_path: Path) -> None:
    body = SERVER + """
    try:
        print("ok" if Client(path, root, timeout=3.0).request("version").ok else "refused")
    except Exception as error:
        print(type(error).__name__, error)
    """
    with child(body, tmp_path) as proc:
        assert proc.line() == "received"
        proc.pause(PAUSE + 1)
        released(proc, tmp_path)
        assert proc.line() == "ok"


@POSIX_ONLY
def test_a_wait_that_a_stop_interrupts_does_not_time_out(tmp_path: Path) -> None:
    body = """
        import sys
        from pathlib import Path
        from agterm_conformance.wait import wait_until

        go = Path(sys.argv[1]) / "go"

        try:
            wait_until(observed(announced(go.exists, "polling")), timeout=3.0)
            print("ok")
        except AssertionError as error:
            print(type(error).__name__, error)
    """
    with child(body, tmp_path) as proc:
        assert proc.line() == "polling"
        proc.pause(PAUSE + 1)
        released(proc, tmp_path)
        assert proc.line() == "ok"


# A command that ends when the test releases it: it has no timed steps, as each wake on a starved host comes late.
RELEASED = """
    import os, pathlib, sys

    ready, go = map(pathlib.Path, sys.argv[1:])
    ready.touch()
    wait_for(go)
    print("done", flush=True)
    os._exit(0)
"""


@POSIX_ONLY
def test_a_command_that_a_stop_interrupts_does_not_time_out(tmp_path: Path) -> None:
    body = """
        import sys
        from pathlib import Path
        from agterm_conformance import clock

        root = Path(sys.argv[1])
        ready, go = root / "ready", root / "go"
        communicate = clock.communicate

        def once_up(process, input, seconds):
            deadline = time.monotonic() + 120
            while not ready.exists():
                if process.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("the command did not start")
                time.sleep(0.01)
            process.communicate = observed(announced(process.communicate, "started"))
            return communicate(process, input, seconds)

        clock.communicate = once_up
        argv = [sys.executable, str(root / "released.py"), str(ready), str(go)]
        try:
            print(clock.run(argv, 3.0, capture_output=True, text=True).stdout.strip())
        except Exception as error:
            print(type(error).__name__, error)
    """
    (tmp_path / "released.py").write_text(HELPERS + textwrap.dedent(RELEASED))
    with child(body, tmp_path) as proc:
        assert proc.line() == "started"
        proc.pause(PAUSE + 1)
        released(proc, tmp_path)
        assert proc.line() == "done"


def released(proc: Child, tmp_path: Path) -> None:
    """Lets the child end its wait once its first wait after the SIGCONT ended."""
    assert proc.line() == "resumed"
    (tmp_path / "go").touch()


def test_a_command_gets_its_input_once_across_slices(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    ready = tmp_path / "ready"
    echo = (
        "import os, pathlib, sys, time; pathlib.Path(sys.argv[1]).touch(); data = sys.stdin.read(); time.sleep(1.2); "
        "sys.stdout.write(data + '\\n'); sys.stdout.flush(); os._exit(0)"
    )
    timed_once_up(monkeypatch, ready)
    done = clock.run([sys.executable, "-c", echo, os.fspath(ready)], 5, input="once", capture_output=True, text=True)
    assert (done.returncode, done.stdout) == (0, "once\n")


def timed_once_up(
    monkeypatch: pytest.MonkeyPatch, ready: Path, started: Callable[[subprocess.Popen[str]], None] = lambda _: None
) -> None:
    """`clock.run` starts its timeout once the command touched `ready`, and then calls `started` with the process:
    on a starved host the spawn of Python takes some seconds."""
    communicate = clock.communicate

    def once_up(process: subprocess.Popen[str], input: object, seconds: float | None) -> tuple[object, object]:
        deadline = time.monotonic() + 120
        while not ready.exists():
            assert time.monotonic() < deadline, "the command did not start"
            time.sleep(0.01)
        started(process)
        return communicate(process, input, seconds)

    monkeypatch.setattr(clock, "communicate", once_up)


@dataclass(frozen=True)
class Wait:
    began: float
    asked: float | None
    ended: float


class Waits:
    """The real blocking waits under a harness wait, on `clock.monotonic()`, the clock of its deadline.

    On a starved host each wake of the OS comes late by an amount with no bound, thus a real-time upper bound on the
    whole wait fails at times. What the harness controls is what it asks: each wait asks for no more than the time left,
    and no wait starts after one that ended past the deadline. `assert_end_at` checks that, which no load can break."""

    def __init__(self) -> None:
        self.waits: list[Wait] = []

    def wrap(self, wait: Callable[..., Any], asked: Callable[..., float | None]) -> Callable[..., Any]:
        def recorded(*args: Any, **kwargs: Any) -> Any:
            seconds, began = asked(*args, **kwargs), clock.monotonic()
            try:
                return wait(*args, **kwargs)
            finally:
                self.waits.append(Wait(began, seconds, clock.monotonic()))

        return recorded

    def assert_end_at(self, started: float, timeout: float, slack: float = clock.MIN_WAIT) -> None:
        """`started` is a `clock.monotonic()` read before the harness set its deadline. The deadline is at most
        `latest`, as the harness set it before its first wait. A wait asks for the time left after the end of the one
        before it (or `started`) at most, and only a wait that ended before the deadline has a next one. `slack` is the
        part of a wait that the harness asks past the deadline by design. A deadline that passed before the first wait
        needs no wait."""
        if not self.waits:
            assert clock.monotonic() - started >= timeout, "the harness did not wait"
            return
        latest = self.waits[0].began + timeout
        before = started
        for index, wait in enumerate(self.waits):
            assert wait.asked is not None, f"wait {index} has no timeout"
            assert before + wait.asked <= latest + slack, f"wait {index} asked {wait.asked}s past the deadline"
            if index < len(self.waits) - 1:
                assert wait.ended < latest, f"wait {index} ended past the deadline and the harness waited again"
            before = wait.ended


def test_a_deadline_that_passed_before_the_first_wait_needs_no_wait() -> None:
    now = clock.monotonic()
    Waits().assert_end_at(now - 1.0, 1.0)
    with pytest.raises(AssertionError, match="the harness did not wait"):
        Waits().assert_end_at(now, 1.0)


def test_a_request_with_no_reply_still_times_out_at_its_deadline(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    import socket

    from agterm_conformance import transport
    from agterm_conformance.client import Client, ClientTimeout

    waits = Waits()
    for kind in (socket.socket, transport.PipeConnection):
        monkeypatch.setattr(kind, "recv", waits.wrap(kind.recv, lambda sock, *_: sock.gettimeout()))
    path = tmp_path / "control.sock"
    listener = transport.Listener(path)
    try:
        started, wall = clock.monotonic(), time.monotonic()
        with pytest.raises(ClientTimeout):
            Client(path, tmp_path, timeout=1.0).request("version")
        took, wall_took = clock.monotonic() - started, time.monotonic() - wall
    finally:
        listener.close()
    assert took >= 1.0 and wall_took >= 1.0
    waits.assert_end_at(started, 1.0)


def test_a_wait_that_never_holds_still_times_out_at_its_deadline(monkeypatch: pytest.MonkeyPatch) -> None:
    from agterm_conformance import wait
    from agterm_conformance.wait import WaitTimeout, wait_until

    waits = Waits()
    monkeypatch.setattr(wait, "_pause", waits.wrap(wait._pause, lambda seconds: seconds))
    started, wall = clock.monotonic(), time.monotonic()
    with pytest.raises(WaitTimeout):
        wait_until(lambda: False, timeout=0.6)
    assert clock.monotonic() - started >= 0.6 and time.monotonic() - wall >= 0.6
    # A poll waits its whole interval, also the last one before the deadline.
    waits.assert_end_at(started, 0.6, slack=wait.POLL_INTERVAL)


def killed_at_timeout(
    monkeypatch: pytest.MonkeyPatch, argv: list[str], ready: Path, timeout: float, **popen: object
) -> tuple[subprocess.Popen[str], subprocess.TimeoutExpired]:
    """`clock.run(argv, timeout)` once the command touched `ready`: the command and the error. It checks that the one
    kill came at the timeout, from its start, as `Waits` says. The spawn before the timeout is not in it, as
    `timed_once_up` says. A command in a session of its own loses its whole process group at the end."""
    spans: list[float] = []
    processes: list[subprocess.Popen[str]] = []
    waits = Waits()

    def timed(process: subprocess.Popen[str]) -> None:
        processes.append(process)
        started, kill = clock.monotonic(), process.kill
        communicate = waits.wrap(process.communicate, lambda _input=None, timeout=None: timeout)
        process.communicate = communicate  # type: ignore[method-assign]

        def timed_kill() -> None:
            spans.append(clock.monotonic() - started)
            kill()
            waits.assert_end_at(started, timeout)

        monkeypatch.setattr(process, "kill", timed_kill)

    timed_once_up(monkeypatch, ready, timed)
    try:
        with pytest.raises(subprocess.TimeoutExpired) as raised:
            clock.run(argv, timeout, capture_output=True, text=True, **popen)
    finally:
        if popen.get("start_new_session"):
            for process in processes:
                with suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
    (span,) = spans
    assert span >= timeout
    (process,) = processes
    return process, raised.value


def test_a_command_that_outlives_its_timeout_is_killed_at_it(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    ready = tmp_path / "ready"
    body = "import pathlib, sys, time; print('up', flush=True); pathlib.Path(sys.argv[1]).touch(); time.sleep(30)"
    process, error = killed_at_timeout(monkeypatch, [sys.executable, "-c", body, os.fspath(ready)], ready, 1.0)
    # Reaped, and by the kill: a run that waited for the command's own end would see it exit with 0.
    assert process.returncode == (-signal.SIGKILL if clock.POSIX else 1)
    assert error.timeout == 1.0
    assert text(error.output).strip() == "up"


@POSIX_ONLY
def test_a_command_whose_descendant_holds_its_output_is_killed_at_its_timeout(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    ready, ended = tmp_path / "ready", tmp_path / "ended"
    script = 'echo up; (sleep 30; touch "$2") & touch "$1"; sleep 30'
    process, error = killed_at_timeout(
        monkeypatch, ["sh", "-c", script, "sh", os.fspath(ready), os.fspath(ended)], ready, 1.0, start_new_session=True
    )
    # The descendant touches `ended` and then closes the pipes: a run that waited for them would find it.
    assert not ended.exists(), "the run waited for the descendant that holds the pipes"
    assert process.returncode == -signal.SIGKILL
    assert text(error.output).strip() == "up"


@pytest.mark.skipif(not clock.POSIX, reason="POSIX reads the pipes after the kill without a wait")
def test_the_output_kept_after_a_kill_is_what_the_pipe_held_then(monkeypatch: pytest.MonkeyPatch) -> None:
    read_end, write_end = os.pipe()
    os.write(write_end, b"up\n")
    read, refills = os.read, iter(range(100))

    def refilled(fd: int, size: int) -> bytes:
        chunk = read(fd, size)
        if next(refills, None) is not None:
            os.write(write_end, b"later\n")
        return chunk

    monkeypatch.setattr(clock.os, "read", refilled)
    try:
        with os.fdopen(read_end, "rb") as pipe:
            assert clock._with_buffered(pipe, b"so far\n") == b"so far\nup\n"
    finally:
        os.close(write_end)


def text(output: str | bytes | None) -> str:
    """The output a `TimeoutExpired` carries: bytes on POSIX, as `subprocess.run` gives it."""
    return output.decode() if isinstance(output, bytes) else output or ""


@contextmanager
def times_out_at_deadline(waits: Waits, timeout: float) -> Iterator[None]:
    """The block ends past `timeout`, never before it, and its waits end at the deadline, as `Waits` says."""
    started, wall = clock.monotonic(), time.monotonic()
    yield
    assert clock.monotonic() - started >= timeout and time.monotonic() - wall >= timeout
    waits.assert_end_at(started, timeout)


def test_a_process_wait_a_queue_get_and_a_future_time_out_at_their_deadline(monkeypatch: pytest.MonkeyPatch) -> None:
    import queue

    with subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"]) as process:
        try:
            waits = Waits()
            process.wait = waits.wrap(process.wait, lambda seconds=None: seconds)  # type: ignore[method-assign]
            with times_out_at_deadline(waits, 0.7), pytest.raises(subprocess.TimeoutExpired) as raised:
                clock.wait_process(process, 0.7)
            assert raised.value.timeout == 0.7
        finally:
            process.kill()
        assert clock.wait_process(process, 5) != 0
    waits, empty = Waits(), queue.Queue[object]()
    empty.get = waits.wrap(empty.get, lambda timeout=None: timeout)  # type: ignore[method-assign]
    with times_out_at_deadline(waits, 0.7), pytest.raises(queue.Empty):
        clock.queue_get(empty, 0.7)
    waits = Waits()
    monkeypatch.setattr(clock, "wait_futures", waits.wrap(clock.wait_futures, lambda _futures, seconds: seconds))
    with times_out_at_deadline(waits, 0.7), pytest.raises(TimeoutError):
        clock.result(Future(), 0.7)


class SteppedTime:
    """`clock.monotonic` for the logic of a wait, free of the host's load: each read moves it by `READ`, and each
    wait by the seconds it asks."""

    READ = 0.001

    def __init__(self) -> None:
        self.now = 100.0

    def read(self) -> float:
        self.now += self.READ
        return self.now

    def wait(self, seconds: float | None) -> None:
        self.now += seconds or 0.0


@pytest.fixture
def stepped(monkeypatch: pytest.MonkeyPatch) -> SteppedTime:
    time_ = SteppedTime()
    monkeypatch.setattr(clock, "monotonic", time_.read)
    return time_


def test_a_future_whose_job_raised_a_timeout_raises_it_at_once(stepped: SteppedTime) -> None:
    future: Future[None] = Future()
    future.set_exception(TimeoutError("the job's own"))
    started = clock.monotonic()
    with pytest.raises(TimeoutError, match="the job's own"):
        clock.result(future, 5)
    assert clock.monotonic() - started < 10 * SteppedTime.READ


def test_a_thread_join_ends_at_its_deadline_or_when_the_thread_ends(stepped: SteppedTime) -> None:
    import threading

    class SteppedThread(threading.Thread):
        def join(self, timeout: float | None = None) -> None:
            stepped.wait(timeout)
            super().join(timeout)

    stop = threading.Event()
    thread = SteppedThread(target=stop.wait, daemon=True)
    thread.start()
    started = clock.monotonic()
    assert not clock.join(thread, 0.7)
    assert 0.7 <= clock.monotonic() - started < 0.7 + 10 * SteppedTime.READ
    stop.set()
    assert clock.join(thread, 5)


@POSIX_ONLY
def test_a_thread_join_that_a_stop_interrupts_does_not_time_out(tmp_path: Path) -> None:
    body = """
        import sys, threading
        from pathlib import Path
        from agterm_conformance import clock

        class Observed(threading.Thread):
            join = announced(threading.Thread.join, "started")
            is_alive = observed(threading.Thread.is_alive)

        thread = Observed(target=wait_for, args=(Path(sys.argv[1]) / "go",))
        thread.start()
        print("ok" if clock.join(thread, 3.0) else "timed out")
    """
    with child(body, tmp_path) as proc:
        assert proc.line() == "started"
        proc.pause(PAUSE + 1)
        released(proc, tmp_path)
        assert proc.line() == "ok"


class FakeTime:
    def __init__(self) -> None:
        self.wall = 100.0
        self.cpu = 1.0

    def clock(self) -> clock.PauseClock:
        return clock.PauseClock(lambda: self.wall, lambda: self.cpu, heartbeat=False)


def test_the_clock_counts_only_the_grace_of_a_stop_even_before_the_heartbeat_sees_it() -> None:
    fake = FakeTime()
    paused = fake.clock()
    fake.wall += 0.05
    paused.tick()
    start = paused.now()
    fake.wall += 600
    assert paused.now() - start == pytest.approx(clock.STOP_GRACE)
    paused.tick()
    assert paused.now() - start == pytest.approx(clock.STOP_GRACE)
    fake.wall += 2
    fake.cpu += 2
    assert paused.now() - start == pytest.approx(clock.STOP_GRACE + 2)


def test_the_clock_counts_time_on_the_cpu_as_time() -> None:
    fake = FakeTime()
    busy = fake.clock()
    start = busy.now()
    fake.wall += 5
    fake.cpu += 5
    busy.tick()
    assert busy.now() - start == pytest.approx(5)


def test_the_clock_counts_short_gaps_between_ticks_in_full() -> None:
    fake = FakeTime()
    ticking = fake.clock()
    start = ticking.now()
    for _ in range(100):
        fake.wall += clock.STOP_GRACE
        ticking.tick()
    assert ticking.now() - start == pytest.approx(100 * clock.STOP_GRACE)


@pytest.mark.skipif(sys.platform != "win32", reason="the Windows clock")
def test_windows_keeps_the_plain_monotonic_clock() -> None:
    assert not clock.POSIX
    assert abs(clock.monotonic() - time.monotonic()) < 0.1


def test_a_windows_wait_takes_all_the_time_left_and_waits_again_when_it_ends_early(
    monkeypatch: pytest.MonkeyPatch, stepped: SteppedTime
) -> None:
    monkeypatch.setattr(clock, "POSIX", False)
    asked: list[float | None] = []

    def early(seconds: float | None) -> None:
        asked.append(seconds)
        stepped.wait(max(0.0, (seconds or 0) - 0.02))
        raise TimeoutError

    deadline = clock.monotonic() + 1.0
    with pytest.raises(TimeoutError):
        clock.until(early, deadline, TimeoutError)
    assert clock.remaining(deadline) <= 0
    assert asked[0] > clock.SLICE
    assert len(asked) >= 2
    assert clock.until(lambda seconds: seconds, None) is None
