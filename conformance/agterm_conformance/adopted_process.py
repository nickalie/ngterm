"""A process that the harness did not start, with the part of `subprocess.Popen` that an instance needs: the app that
a helper opens again after Install Update or a live sessions reset. Linux and Windows."""

from __future__ import annotations

import os
import select
import signal
import subprocess
import sys
import time
from pathlib import Path

from agterm_conformance import winproc

WINDOWS = sys.platform == "win32"
PROC_ROOT = Path("/proc")
EXEC_WAIT = 0.5  # how long a search reads a process again that can be in an `exec`
SUPPORTED = WINDOWS or sys.platform.startswith("linux")


class AdoptedProcess:
    """Process `pid`, which runs `program`. It is no child of the harness, so its exit status is not known: after its
    end `returncode` is 0. A pid used again is never taken for it (a pidfd on Linux, the creation time on Windows)."""

    def __init__(self, pid: int, program: str | os.PathLike[str]) -> None:
        self.pid = pid
        self.args = [os.fspath(program)]
        self.returncode: int | None = None
        if WINDOWS:
            self._seen = winproc.Process(pid, 0, os.path.basename(self.args[0]), winproc.creation_time(pid))
        else:
            self._fd = os.pidfd_open(pid)

    def _ended(self, timeout: float) -> bool:
        if not WINDOWS:
            poller = select.poll()
            poller.register(self._fd, select.POLLIN)
            return bool(poller.poll(timeout * 1000))
        deadline = time.monotonic() + timeout
        while winproc.alive(self._seen):
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.05)
        return True

    def _finish(self) -> int:
        if self.returncode is None:
            self.returncode = 0
            if not WINDOWS:
                os.close(self._fd)
        return self.returncode

    def poll(self) -> int | None:
        if self.returncode is None and self._ended(0):
            self._finish()
        return self.returncode

    def wait(self, timeout: float | None = None) -> int:
        while self.returncode is None:
            if self._ended(1.0 if timeout is None else timeout):
                return self._finish()
            if timeout is not None:
                raise subprocess.TimeoutExpired(self.args, timeout)
        return self.returncode

    def send_signal(self, number: int) -> None:
        if self.poll() is not None:
            return
        if WINDOWS:
            winproc.terminate(self._seen)
        else:
            try:
                signal.pidfd_send_signal(self._fd, number)
            except ProcessLookupError:
                pass

    def terminate(self) -> None:
        self.send_signal(signal.SIGTERM)

    def kill(self) -> None:
        self.send_signal(signal.SIGTERM if WINDOWS else signal.SIGKILL)


def running(program: str | os.PathLike[str]) -> list[int]:
    """The pids that run the file `program`, without a child of one of them: for a moment after a fork, a child still
    runs its parent's program."""
    wanted = os.path.normcase(os.path.realpath(program))
    return _without_forks(dict(_windows_matches(wanted) if WINDOWS else _proc_matches(wanted)))


def _without_forks(parents: dict[int, int]) -> list[int]:
    return sorted(pid for pid, parent in parents.items() if parent not in parents)


def reopened_on(state: str, program: str | os.PathLike[str]) -> list[int]:
    """The pids that have `state`, an environment entry (`NAME=value`) of one instance's own, and run `program` or have
    it as an argument. The second is the helper that becomes the app, thus the pid is the same before and after. A
    child of one of them is left out, as in `running`. A process in an `exec` shows neither, or a part of its
    environment, for a moment, thus it is read again. Linux."""
    # a shell that starts puts a NUL on the `=` of each variable for a moment
    entry_wanted = b"\0%b\0" % os.fsencode(state).replace(b"=", b"\0")
    real = os.path.realpath(program)
    names = {os.fsencode(program), os.fsencode(real)}
    parents = {}
    started = int(_stat(Path("/proc/self"))[19])
    deadline = time.monotonic() + EXEC_WAIT
    pending = [entry for entry in PROC_ROOT.iterdir() if entry.name.isdigit()]
    while pending:
        unread = []
        for entry in pending:
            try:
                environ = _readable(entry / "environ")
                found = entry_wanted in b"\0" + environ.replace(b"=", b"\0")
                words = _readable(entry / "cmdline") if found else b""
                if not environ.endswith(b"\0") or (found and not words):
                    if _can_be_in_exec(entry, started):
                        unread.append(entry)
                elif found and (names.intersection(words.split(b"\0")) or os.readlink(entry / "exe") == real):
                    parents[int(entry.name)] = int(_stat(entry)[1])
            except (OSError, IndexError):
                pass  # gone
        if not unread or time.monotonic() >= deadline:
            break
        time.sleep(0.005)
        pending = unread
    return _without_forks(parents)


def _readable(file: Path) -> bytes:
    try:
        return file.read_bytes()
    except PermissionError:  # another user's process, or one in an `exec`
        return b""


def _can_be_in_exec(entry: Path, started: int) -> bool:
    """Whether a process that is not readable runs as this user and started after the harness (`started`)."""
    fields = _stat(entry)
    if fields[0] in ("Z", "X") or int(fields[19]) < started:
        return False
    # not the owner of `entry`: during an `exec` that can be root
    return int((entry / "status").read_text().split("\nUid:", 1)[1].split()[0]) == os.getuid()


def reopened_in(job: winproc.Job, argv: list[str], helper_flag: str, timeout: float) -> list[int]:
    """The pids in `job` whose command line is `argv`, after the wait for the helper that starts it: the program with
    `helper_flag`. A process's environment is not readable on Windows, thus the instance's own job finds them."""
    deadline = time.monotonic() + timeout
    while True:
        lines = {pid: winproc.command_line(pid) for pid in job.process_ids()}
        if found := sorted(pid for pid, line in lines.items() if line and _same_command(line, argv)):
            return found
        # a process with no readable line ends now; the next list shows what it started
        if not any(line is None or helper_flag in line for line in lines.values()) or time.monotonic() >= deadline:
            return []
        time.sleep(0.05)


def _same_command(line: list[str], argv: list[str]) -> bool:
    def path(word: str) -> str:
        return os.path.normcase(os.path.realpath(word))

    return path(line[0]) == path(argv[0]) and line[1:] == argv[1:]


def given(argument: str | os.PathLike[str]) -> list[int]:
    """The pids with `argument` as one whole argument of their command line."""
    if WINDOWS:
        wanted_word = os.fspath(argument)
        return [p.pid for p in winproc.processes() if wanted_word in (winproc.command_line(p.pid) or ())]
    wanted = os.fsencode(argument)
    found = []
    for entry in PROC_ROOT.iterdir():
        if entry.name.isdigit():
            try:
                if wanted in (entry / "cmdline").read_bytes().split(b"\0"):
                    found.append(int(entry.name))
            except OSError:
                pass  # gone, or another user's process
    return found


def _windows_matches(wanted: str) -> list[tuple[int, int]]:
    name = os.path.basename(wanted)
    found = []
    for process in winproc.processes():
        if process.name.lower() == name and (path := winproc.image_path(process.pid)) is not None:
            if os.path.normcase(os.path.realpath(path)) == wanted:
                found.append((process.pid, process.ppid))
    return found


def _proc_matches(wanted: str) -> list[tuple[int, int]]:
    found = []
    for entry in PROC_ROOT.iterdir():
        if entry.name.isdigit():
            try:
                if os.readlink(entry / "exe") == wanted:
                    found.append((int(entry.name), int(_stat(entry)[1])))
            except (OSError, IndexError):
                pass  # gone, or another user's process
    return found


def image(pid: int) -> str | None:
    """The file that `pid` runs, or None when it is gone or not readable."""
    if WINDOWS:
        return winproc.image_path(pid)
    try:
        return os.readlink(PROC_ROOT / str(pid) / "exe")
    except OSError:
        return None


def _stat(entry: Path) -> list[str]:
    # the name in parentheses can hold spaces; the state and the parent's pid come after it
    return (entry / "stat").read_text().rsplit(")", 1)[1].split()


def in_group(pgid: int) -> list[int]:
    """The pids in process group `pgid` that still run, a zombie left out as in `alive`. Linux; elsewhere none."""
    if not sys.platform.startswith("linux"):
        return []
    found = []
    for entry in PROC_ROOT.iterdir():
        if entry.name.isdigit():
            try:
                state, _, group = _stat(entry)[:3]
                if int(group) == pgid and state not in ("Z", "X"):
                    found.append(int(entry.name))
            except (OSError, ValueError):
                pass  # gone
    return sorted(found)


def alive(pid: int) -> bool:
    """Whether `pid` still runs. A zombie does not: a container's first process may never reap one."""
    if WINDOWS:
        return winproc.alive(winproc.Process(pid, 0, "", None))
    try:
        return _stat(PROC_ROOT / str(pid))[0] not in ("Z", "X")
    except (OSError, IndexError):
        return False
