"""A process that the harness did not start, with the part of `subprocess.Popen` that an instance needs: the app that
a helper opens again after Install Update or a live sessions reset. Linux and Windows; `alive` is for macOS too."""

from __future__ import annotations

import contextlib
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
EXEC_WAIT = 0.5  # the longest time that a search waits for one process in an `exec`
UNREADABLE_AFTER = 5  # reads in a row that show a command line but no environment: no `exec` explains them
SUPPORTED = WINDOWS or sys.platform.startswith("linux")


class AdoptedProcess:
    """Process `pid`, which runs `program`. It is no child of the harness, so its exit status is not known: after its
    end `returncode` is 0. A pid used again is never taken for it (a pidfd on Linux, the creation time on Windows).
    The process group of a helper has only its number, which stays its own while a member lives."""

    def __init__(self, pid: int, program: str | os.PathLike[str]) -> None:
        self.pid = pid
        self.args = [os.fspath(program)]
        self.returncode: int | None = None
        self._with_group = False
        if WINDOWS:
            self._seen = winproc.Process(pid, 0, os.path.basename(self.args[0]), winproc.creation_time(pid))
        else:
            self._fd = os.pidfd_open(pid)

    def _ended(self, timeout: float) -> bool:
        deadline = time.monotonic() + timeout
        if not WINDOWS:
            poller = select.poll()
            poller.register(self._fd, select.POLLIN)
            if not poller.poll(timeout * 1000):
                return False
        while winproc.alive(self._seen) if WINDOWS else self._with_group and _group_runs(self.pid):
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
        """On Linux, a helper that is not `program` yet gets the signal with its whole process group, and then ends when
        that group does: the child it waits on (its `sleep`) would outlive it."""
        if self.poll() is not None:
            return
        if WINDOWS:
            winproc.terminate(self._seen)
            return
        with contextlib.suppress(ProcessLookupError):
            if not self._with_group:
                leads = os.getpgid(self.pid) == self.pid
                # no image: an `exec` or the end of the process, and a helper waits on no child then
                self._with_group = leads and image(self.pid) not in (None, os.path.realpath(self.args[0]))
            if self._with_group:
                os.killpg(self.pid, number)
            else:
                signal.pidfd_send_signal(self._fd, number)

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
    child of one of them is left out, as in `running`. Linux."""
    # a shell that starts puts a NUL on the `=` of each variable for a moment
    entry_wanted = b"\0%b\0" % os.fsencode(state).replace(b"=", b"\0")
    real = os.path.realpath(program)
    names = {os.fsencode(program), os.fsencode(real)}
    parents = {}
    for entry in PROC_ROOT.iterdir():
        if entry.name.isdigit():
            try:
                environ, words = _environ_and_words(entry)
                if entry_wanted not in b"\0" + environ.replace(b"=", b"\0"):
                    continue
                if names.intersection(words.split(b"\0")) or os.readlink(entry / "exe") == real:
                    parents[int(entry.name)] = int(_stat(entry)[1])
            except (OSError, IndexError):
                pass  # gone, or another user's process
    return _without_forks(parents)


def _environ_and_words(entry: Path) -> tuple[bytes, bytes]:
    """The environment and the command line of a process, read again while an `exec` hides or cuts them. An `exec` hides
    the command line too, thus a process that shows it and no environment is soon left out: an ssh login is never
    readable."""
    deadline = time.monotonic() + EXEC_WAIT
    unreadable = 0
    while unreadable < UNREADABLE_AFTER and time.monotonic() < deadline:
        words, environ = (entry / "cmdline").read_bytes(), b""
        with contextlib.suppress(PermissionError):
            environ = (entry / "environ").read_bytes()
        if words and environ.endswith(b"\0"):
            return environ, words
        if not _own_and_newer(entry):
            break
        unreadable = unreadable + 1 if words else 0
        time.sleep(0.005)
    return b"", b""


def _own_and_newer(entry: Path) -> bool:
    """Whether a process runs, is of this user and started after the harness."""
    state, *_, started = _stat(entry)[:20]
    # not the owner of `entry`: during an `exec` that can be root
    user = int((entry / "status").read_text().split("\nUid:", 1)[1].split()[0])
    return state not in ("Z", "X") and user == os.getuid() and int(started) >= int(_stat(Path("/proc/self"))[19])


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
    """The file that `pid` runs, also after its removal, or None when it is gone or not readable."""
    if WINDOWS:
        return winproc.image_path(pid)
    try:
        return os.readlink(PROC_ROOT / str(pid) / "exe").removesuffix(" (deleted)")
    except OSError:
        return None


def _stat(entry: Path) -> list[str]:
    # the name in parentheses can hold spaces; the state and the parent's pid come after it
    return (entry / "stat").read_text().rsplit(")", 1)[1].split()


def _group_runs(leader: int) -> bool:
    """Whether a process of the group that `leader` led still runs. Linux."""
    for entry in PROC_ROOT.iterdir():
        with contextlib.suppress(ValueError, ProcessLookupError):
            if os.getpgid(int(entry.name)) == leader and alive(int(entry.name)):
                return True
    return False


def alive(pid: int) -> bool:
    """Whether `pid` still runs. A zombie does not: a container's first process may never reap one. macOS has no
    `/proc`, so a zombie counts as a process that runs there."""
    if WINDOWS:
        return winproc.alive(winproc.Process(pid, 0, "", None))
    if not PROC_ROOT.is_dir():
        return _takes_signals(pid)
    try:
        return _stat(PROC_ROOT / str(pid))[0] not in ("Z", "X")
    except (OSError, IndexError):
        return False


def _takes_signals(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        pass  # another user's process
    return True
