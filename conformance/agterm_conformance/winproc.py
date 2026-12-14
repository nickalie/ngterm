"""Windows processes for the harness, through the Win32 API (`ctypes`): the process table, a process's command line and
creation time, its descendants, a kill by pid that re-checks the process is the one seen, the polite quit a Windows GUI
app gets, and a program the harness starts outside every instance.

Windows has no `/proc` and no signals. A process is identified by its pid together with its creation time, so a pid
the system handed to a new process is never taken for the old one; a descendant is a process whose parent pid is an
ancestor's and which was created after it (a parent pid is never cleared, and may be reused once its process is gone).
The quit is the Restart Manager's: `WM_QUERYENDSESSION` then `WM_ENDSESSION` with `ENDSESSION_CLOSEAPP`, sent to a
top-level window of the process (a GUI app with no console takes no Ctrl event). Importable anywhere; every function
needs Windows.
"""

from __future__ import annotations

import ctypes
import os
import subprocess
import sys
from collections.abc import Iterable, Iterator, Sequence
from contextlib import contextmanager
from dataclasses import dataclass

if sys.platform == "win32":
    from ctypes import wintypes

    _kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    _user32 = ctypes.WinDLL("user32", use_last_error=True)
    _shell32 = ctypes.WinDLL("shell32", use_last_error=True)
    _ntdll = ctypes.WinDLL("ntdll")

    class _ProcessEntry(ctypes.Structure):
        _fields_ = [
            ("dwSize", wintypes.DWORD),
            ("cntUsage", wintypes.DWORD),
            ("th32ProcessID", wintypes.DWORD),
            ("th32DefaultHeapID", ctypes.c_size_t),
            ("th32ModuleID", wintypes.DWORD),
            ("cntThreads", wintypes.DWORD),
            ("th32ParentProcessID", wintypes.DWORD),
            ("pcPriClassBase", wintypes.LONG),
            ("dwFlags", wintypes.DWORD),
            ("szExeFile", wintypes.WCHAR * 260),
        ]

    class _UnicodeString(ctypes.Structure):
        _fields_ = [("Length", wintypes.USHORT), ("MaximumLength", wintypes.USHORT), ("Buffer", ctypes.c_void_p)]

    _kernel32.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
    _kernel32.CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
    _kernel32.Process32FirstW.argtypes = [wintypes.HANDLE, ctypes.POINTER(_ProcessEntry)]
    _kernel32.Process32NextW.argtypes = [wintypes.HANDLE, ctypes.POINTER(_ProcessEntry)]
    _kernel32.OpenProcess.restype = wintypes.HANDLE
    _kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    _kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    _kernel32.GetProcessTimes.argtypes = [wintypes.HANDLE, *([ctypes.POINTER(wintypes.FILETIME)] * 4)]
    _kernel32.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
    _kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    _kernel32.WaitForSingleObject.restype = wintypes.DWORD
    _kernel32.GetExitCodeProcess.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
    _kernel32.QueryFullProcessImageNameW.argtypes = [
        wintypes.HANDLE,
        wintypes.DWORD,
        wintypes.LPWSTR,
        ctypes.POINTER(wintypes.DWORD),
    ]
    _kernel32.LocalFree.argtypes = [ctypes.c_void_p]
    _ntdll.NtResumeProcess.restype = wintypes.LONG
    _ntdll.NtResumeProcess.argtypes = [wintypes.HANDLE]
    _ntdll.NtQueryInformationProcess.restype = wintypes.LONG
    _ntdll.NtQueryInformationProcess.argtypes = [
        wintypes.HANDLE,
        ctypes.c_int,
        ctypes.c_void_p,
        wintypes.ULONG,
        ctypes.POINTER(wintypes.ULONG),
    ]
    _shell32.CommandLineToArgvW.restype = ctypes.POINTER(wintypes.LPWSTR)
    _shell32.CommandLineToArgvW.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(ctypes.c_int)]
    _EnumWindowsProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    _user32.EnumWindows.argtypes = [_EnumWindowsProc, wintypes.LPARAM]
    _user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    _user32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    _user32.SendMessageTimeoutW.restype = wintypes.LPARAM
    _user32.SendMessageTimeoutW.argtypes = [
        wintypes.HWND,
        wintypes.UINT,
        wintypes.WPARAM,
        wintypes.LPARAM,
        wintypes.UINT,
        wintypes.UINT,
        ctypes.POINTER(ctypes.c_size_t),
    ]
    _user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]

TH32CS_SNAPPROCESS = 0x2
INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value
PROCESS_TERMINATE = 0x0001
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
SYNCHRONIZE = 0x00100000
# NtQueryInformationProcess's ProcessCommandLineInformation (Windows 8.1 and later).
PROCESS_COMMAND_LINE_INFORMATION = 60
STATUS_INFO_LENGTH_MISMATCH = ctypes.c_long(0xC0000004).value
WAIT_OBJECT_0 = 0
STILL_ACTIVE = 259
WM_QUERYENDSESSION = 0x0011
WM_ENDSESSION = 0x0016
ENDSESSION_CLOSEAPP = 0x1
SMTO_ABORTIFHUNG = 0x2
# How long a window gets to answer `WM_QUERYENDSESSION`.
QUERY_TIMEOUT_MS = 5000
SEM_FAILCRITICALERRORS = 0x0001
SEM_NOGPFAULTERRORBOX = 0x0002
SEM_NOOPENFILEERRORBOX = 0x8000


def quiet_error_mode() -> None:
    """No modal error box for this process or the ones it starts, which inherit the mode: a crash, or an app that
    failed to start (a DLL's initialisation, `0xc0000142`), ends with its status instead of waiting on the desktop
    for someone to click OK, which would hold the harness until its timeouts."""
    _kernel32.SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX)


@dataclass(frozen=True)
class Process:
    """One process as the snapshot saw it: its creation time (a FILETIME count) is None when it could not be read
    (gone already, or another user's)."""

    pid: int
    ppid: int
    name: str
    created: int | None


def processes() -> list[Process]:
    """Every process in the system's process table now."""
    snapshot = _kernel32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
    if snapshot in (None, INVALID_HANDLE_VALUE):
        raise ctypes.WinError(ctypes.get_last_error())
    seen: list[tuple[int, int, str]] = []
    try:
        entry = _ProcessEntry()
        entry.dwSize = ctypes.sizeof(_ProcessEntry)
        more = _kernel32.Process32FirstW(snapshot, ctypes.byref(entry))
        while more:
            seen.append((entry.th32ProcessID, entry.th32ParentProcessID, entry.szExeFile))
            more = _kernel32.Process32NextW(snapshot, ctypes.byref(entry))
    finally:
        _kernel32.CloseHandle(snapshot)
    return [Process(pid, ppid, name, creation_time(pid)) for pid, ppid, name in seen if pid]


def _open(pid: int, access: int) -> int | None:
    handle = _kernel32.OpenProcess(access, False, pid)
    return handle or None


def creation_time(pid: int) -> int | None:
    handle = _open(pid, PROCESS_QUERY_LIMITED_INFORMATION)
    if handle is None:
        return None
    try:
        return _creation_time(handle)
    finally:
        _kernel32.CloseHandle(handle)


def _creation_time(handle: int) -> int | None:
    times = [wintypes.FILETIME() for _ in range(4)]
    if not _kernel32.GetProcessTimes(handle, *(ctypes.byref(time) for time in times)):
        return None
    return (times[0].dwHighDateTime << 32) | times[0].dwLowDateTime


def image_path(pid: int) -> str | None:
    handle = _open(pid, PROCESS_QUERY_LIMITED_INFORMATION)
    if handle is None:
        return None
    try:
        return _image_path(handle)
    finally:
        _kernel32.CloseHandle(handle)


def _image_path(handle: int) -> str | None:
    size = wintypes.DWORD(32768)
    buffer = ctypes.create_unicode_buffer(size.value)
    if not _kernel32.QueryFullProcessImageNameW(handle, 0, buffer, ctypes.byref(size)):
        return None
    return buffer.value


def command_line(pid: int) -> list[str] | None:
    """The process's argv, its command line split as the C runtime splits it (`CommandLineToArgvW`); None when it
    cannot be read."""
    handle = _open(pid, PROCESS_QUERY_LIMITED_INFORMATION)
    if handle is None:
        return None
    try:
        size = wintypes.ULONG(0)
        status = _ntdll.NtQueryInformationProcess(handle, PROCESS_COMMAND_LINE_INFORMATION, None, 0, ctypes.byref(size))
        if status != STATUS_INFO_LENGTH_MISMATCH or not size.value:
            return None
        buffer = ctypes.create_string_buffer(size.value)
        status = _ntdll.NtQueryInformationProcess(
            handle, PROCESS_COMMAND_LINE_INFORMATION, buffer, size, ctypes.byref(size)
        )
        if status < 0:
            return None
        text = _UnicodeString.from_buffer(buffer)
        line = ctypes.wstring_at(text.Buffer, text.Length // 2) if text.Buffer else ""
    finally:
        _kernel32.CloseHandle(handle)
    return split_command_line(line)


def split_command_line(line: str) -> list[str]:
    if not line:
        return []
    count = ctypes.c_int(0)
    words = _shell32.CommandLineToArgvW(line, ctypes.byref(count))
    if not words:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        return [words[index] for index in range(count.value)]
    finally:
        _kernel32.LocalFree(words)


def descendants(roots: Iterable[Process], table: list[Process] | None = None) -> list[Process]:
    """Every process descending from one of `roots` (the roots left out): a child names its parent's pid and was
    created after it, so a pid reused since is not mistaken for the parent."""
    table = processes() if table is None else table
    children: dict[int, list[Process]] = {}
    for process in table:
        children.setdefault(process.ppid, []).append(process)
    found: dict[tuple[int, int | None], Process] = {}
    pending = list(roots)
    seen = {(root.pid, root.created) for root in pending}
    while pending:
        parent = pending.pop()
        for child in children.get(parent.pid, []):
            key = (child.pid, child.created)
            if key in seen or child.pid == parent.pid:
                continue
            if parent.created is not None and (child.created is None or child.created < parent.created):
                continue
            seen.add(key)
            found[key] = child
            pending.append(child)
    return list(found.values())


def alive(process: Process) -> bool:
    """Whether the process the snapshot saw is still running (the same pid, created at the same time)."""
    handle = _open(process.pid, PROCESS_QUERY_LIMITED_INFORMATION)
    if handle is None:
        return False
    try:
        if process.created is not None and _creation_time(handle) != process.created:
            return False
        code = wintypes.DWORD(0)
        return bool(_kernel32.GetExitCodeProcess(handle, ctypes.byref(code))) and code.value == STILL_ACTIVE
    finally:
        _kernel32.CloseHandle(handle)


def terminate(process: Process, code: int = 1, wait_ms: int = 5000) -> bool:
    """Ends `process` by its pid once its creation time shows it is the one seen; True when it ended here."""
    handle = _open(process.pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE)
    if handle is None:
        return False
    try:
        if process.created is not None and _creation_time(handle) != process.created:
            return False
        if not _kernel32.TerminateProcess(handle, code):
            return False
        _kernel32.WaitForSingleObject(handle, wait_ms)
        return True
    finally:
        _kernel32.CloseHandle(handle)


@contextmanager
def outside_program(argv: Sequence[str]) -> Iterator[Process]:
    """Starts `argv` as a program that no pane started, as one from the Start menu: a child of the harness, in no job
    of an instance. Gives it as the process table sees it (for `alive`); ends and reaps it on exit."""
    program = subprocess.Popen(list(argv), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        yield Process(program.pid, os.getpid(), os.path.basename(argv[0]), creation_time(program.pid))
    finally:
        program.kill()
        program.wait()


def top_level_windows(pid: int, class_name: str | None = None) -> list[int]:
    """The process's top-level windows, hidden ones included, of `class_name` when given."""
    found: list[int] = []

    def visit(window: int, _: int) -> bool:
        owner = wintypes.DWORD(0)
        _user32.GetWindowThreadProcessId(window, ctypes.byref(owner))
        if owner.value == pid:
            if class_name is None:
                found.append(window)
            else:
                name = ctypes.create_unicode_buffer(256)
                if _user32.GetClassNameW(window, name, 256) and name.value == class_name:
                    found.append(window)
        return True

    _user32.EnumWindows(_EnumWindowsProc(visit), 0)
    return found


def ask_to_end(pid: int, class_name: str) -> bool:
    """The Restart Manager's quit, sent to the process's top-level windows of `class_name`: `WM_QUERYENDSESSION`, then
    `WM_ENDSESSION` posted (its handler may hold the window until the process ends). False without such a window."""
    windows = top_level_windows(pid, class_name)
    for window in windows:
        answer = ctypes.c_size_t(0)
        _user32.SendMessageTimeoutW(
            window, WM_QUERYENDSESSION, 0, ENDSESSION_CLOSEAPP, SMTO_ABORTIFHUNG, QUERY_TIMEOUT_MS, ctypes.byref(answer)
        )
        _user32.PostMessageW(window, WM_ENDSESSION, 1, ENDSESSION_CLOSEAPP)
    return bool(windows)


# The helper that sends the Ctrl+Break: attaching to another console detaches the caller from its own, so it runs apart.
_CTRL_BREAK_HELPER = """\
import ctypes
import sys

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
kernel32.FreeConsole()
pid = int(sys.argv[1])
if not kernel32.AttachConsole(pid):
    sys.exit(f"AttachConsole: error {ctypes.get_last_error()}")
kernel32.SetConsoleCtrlHandler(None, True)
if not kernel32.GenerateConsoleCtrlEvent(1, pid):
    sys.exit(f"GenerateConsoleCtrlEvent: error {ctypes.get_last_error()}")
"""


def console_ctrl_break(pid: int, timeout: float) -> str | None:
    """Sends Ctrl+Break to the process group of process `pid`, which leads it on a console of its own: the quit of a
    console program that has no window (`ngterm-headless`). Not Ctrl+C, which a process group starts with ignored. A
    helper with no console of its own sends it. None once sent, else why it was not."""
    from agterm_conformance import clock

    try:
        sent = clock.run(
            [sys.executable, "-I", "-c", _CTRL_BREAK_HELPER, str(pid)],
            timeout,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            creationflags=subprocess.DETACHED_PROCESS,
        )
    except subprocess.TimeoutExpired:
        return f"its helper still ran after {timeout}s"
    if sent.returncode == 0:
        return None
    return f"exit {sent.returncode}: {sent.stderr.decode(errors='replace').strip()}"


JOB_OBJECT_LIMIT_BREAKAWAY_OK = 0x0800
JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000
JOB_OBJECT_BASIC_PROCESS_ID_LIST_CLASS = 3
JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS = 9
PROCESS_SET_QUOTA = 0x0100
ERROR_MORE_DATA = 234
# The exit code `Job.close` ends the job's processes with: one that no program of a run exits with by itself.
JOB_CLOSED_STATUS = 0x4A4F4221
JOB_CLOSE_WAIT_MS = 5000


class Job:
    """A Job object holding an instance's app processes and everything they start: ended with the job, whatever their
    parent did. A program can outlive the pid chain that leads to it (Git for Windows' `sh.exe` is a launcher whose
    `bash.exe` outlives it when the launcher alone is ended by its pid, its parent pid then naming a process that is
    gone), which a walk of the process table no longer reaches; a job still holds it. Breakaway is allowed, so the
    live-session server leaves the job as it is built to (`ngterm-session`'s `spawn/windows.rs`), unless `breakaway`
    is False; closing the job's last handle, the harness's exit included, ends what is left."""

    def __init__(self, breakaway: bool = True) -> None:
        self._handle: int | None = _kernel32.CreateJobObjectW(None, None) or None
        if self._handle is None:
            raise ctypes.WinError(ctypes.get_last_error())
        limits = _ExtendedLimits()
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | (
            JOB_OBJECT_LIMIT_BREAKAWAY_OK if breakaway else 0
        )
        if not _kernel32.SetInformationJobObject(
            self._handle, JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS, ctypes.byref(limits), ctypes.sizeof(limits)
        ):
            error = ctypes.WinError(ctypes.get_last_error())
            self.close()
            raise error

    def assign(self, pid: int) -> None:
        """Puts the process `pid` (one the harness just started) into the job: what it starts from then on is in it."""
        handle = _open(pid, PROCESS_SET_QUOTA | PROCESS_TERMINATE)
        if handle is None:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            if not _kernel32.AssignProcessToJobObject(self._handle, handle):
                raise ctypes.WinError(ctypes.get_last_error())
        finally:
            _kernel32.CloseHandle(handle)

    def hold(self, process: subprocess.Popen[bytes]) -> None:
        """Puts `process`, started with CREATE_SUSPENDED, into the job, then resumes it: it starts nothing outside the
        job, and its `main` already runs in it. One that cannot join or resume is killed, and the error raised."""
        try:
            self.assign(process.pid)
            status = _ntdll.NtResumeProcess(int(process._handle))  # type: ignore[attr-defined]
            if status < 0:
                raise OSError(f"NtResumeProcess: status {status & 0xFFFFFFFF:#010x}")
        except BaseException:
            process.kill()
            process.wait()
            raise

    def process_ids(self) -> list[int]:
        """The ids of the processes in the job now."""
        if self._handle is None:
            return []
        count = 64
        while True:
            listing = _process_id_list(count)()
            if _kernel32.QueryInformationJobObject(
                self._handle,
                JOB_OBJECT_BASIC_PROCESS_ID_LIST_CLASS,
                ctypes.byref(listing),
                ctypes.sizeof(listing),
                None,
            ):
                return list(listing.ProcessIdList[: listing.NumberOfProcessIdsInList])
            if ctypes.get_last_error() != ERROR_MORE_DATA:
                raise ctypes.WinError(ctypes.get_last_error())
            count *= 4

    def close(self) -> list[tuple[int, str]]:
        """Ends every process in the job, then lets go of it. Gives the processes that the close ended, each with the
        path of its executable: a process that exited by itself before the close is not one of them."""
        handle = self._handle
        if handle is None:
            return []
        try:
            held = _hold(self.process_ids())
        except OSError:
            # the job still has to end; only the list of what its close ended is lost
            held = []
        self._handle = None
        try:
            _kernel32.TerminateJobObject(handle, JOB_CLOSED_STATUS)
            _kernel32.CloseHandle(handle)
            return [(pid, path) for pid, path, process in held if _ended_by_close(process)]
        finally:
            for _, _, process in held:
                _kernel32.CloseHandle(process)


def _process_id_list(count: int) -> type[ctypes.Structure]:
    """`JOBOBJECT_BASIC_PROCESS_ID_LIST` with room for `count` ids."""

    class ProcessIdList(ctypes.Structure):
        _fields_ = [
            ("NumberOfAssignedProcesses", wintypes.DWORD),
            ("NumberOfProcessIdsInList", wintypes.DWORD),
            ("ProcessIdList", ctypes.c_size_t * count),
        ]

    return ProcessIdList


def _hold(pids: Iterable[int]) -> list[tuple[int, str, int]]:
    """Each of `pids` that still runs, with the path of its executable and a handle that keeps its exit code."""
    held = []
    for pid in pids:
        handle = _open(pid, PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE)
        if handle is None:
            continue
        code = wintypes.DWORD(0)
        path = _image_path(handle)
        if path is None or not _kernel32.GetExitCodeProcess(handle, ctypes.byref(code)) or code.value != STILL_ACTIVE:
            _kernel32.CloseHandle(handle)
            continue
        held.append((pid, path, handle))
    return held


def _ended_by_close(process: int) -> bool:
    _kernel32.WaitForSingleObject(process, JOB_CLOSE_WAIT_MS)
    code = wintypes.DWORD(0)
    return bool(_kernel32.GetExitCodeProcess(process, ctypes.byref(code))) and code.value == JOB_CLOSED_STATUS


CREATE_SUSPENDED = 0x00000004


def run_held(argv: Sequence[str], env: dict[str, str], stdin: int | None) -> int:
    """Runs `argv` to its end and gives its exit status. It and what it starts are in a Job object of the caller's,
    which ends them when the caller ends, by its pid too: as an sshd ends a session's processes when the connection
    drops. The job permits no breakaway: Git Bash starts a native program out of a job that permits it."""
    job = Job(breakaway=False)
    process = subprocess.Popen(argv, env=env, stdin=stdin, creationflags=CREATE_SUSPENDED)
    job.hold(process)
    return process.wait()


# The console debugger of the Windows SDK's Debugging Tools, where the SDK installs it (the runner images carry it).
_CDB_DIRS = ("Windows Kits/10/Debuggers/x64", "Windows Kits/10/Debuggers/arm64")
CDB_TIMEOUT = 60.0


def cdb_path() -> str | None:
    """The SDK's `cdb.exe`, if this machine has it."""
    for base in (os.environ.get("ProgramFiles(x86)"), os.environ.get("ProgramFiles")):
        for sub in _CDB_DIRS:
            if base and os.path.isfile(candidate := os.path.join(base, sub, "cdb.exe")):
                return candidate
    return None


def thread_stacks(pid: int) -> str:
    """Best effort: each thread's call stack of process `pid`, read by `cdb` with the PDBs beside its image. The attach
    is noninvasive: it does not end the process, but it pauses its threads until cdb detaches. Why not, when it
    cannot."""
    from agterm_conformance import clock

    cdb = cdb_path()
    if cdb is None:
        return "no thread stacks: the Windows SDK's cdb.exe is not installed\n"
    path = os.path.dirname(image_path(pid) or "") or "."
    try:
        done = clock.run(
            [cdb, "-pv", "-p", str(pid), "-y", path, "-lines", "-c", "~*kn 60; qd"],
            CDB_TIMEOUT,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            errors="replace",
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        return f"no thread stacks: cdb did not run ({error})\n"
    return done.stdout + done.stderr

if sys.platform == "win32":

    class _BasicLimits(ctypes.Structure):
        _fields_ = [
            ("PerProcessUserTimeLimit", ctypes.c_int64),
            ("PerJobUserTimeLimit", ctypes.c_int64),
            ("LimitFlags", wintypes.DWORD),
            ("MinimumWorkingSetSize", ctypes.c_size_t),
            ("MaximumWorkingSetSize", ctypes.c_size_t),
            ("ActiveProcessLimit", wintypes.DWORD),
            ("Affinity", ctypes.c_size_t),
            ("PriorityClass", wintypes.DWORD),
            ("SchedulingClass", wintypes.DWORD),
        ]

    class _IoCounters(ctypes.Structure):
        _fields_ = [(name, ctypes.c_uint64) for name in (
            "ReadOperationCount", "WriteOperationCount", "OtherOperationCount",
            "ReadTransferCount", "WriteTransferCount", "OtherTransferCount",
        )]

    class _ExtendedLimits(ctypes.Structure):
        _fields_ = [
            ("BasicLimitInformation", _BasicLimits),
            ("IoInfo", _IoCounters),
            ("ProcessMemoryLimit", ctypes.c_size_t),
            ("JobMemoryLimit", ctypes.c_size_t),
            ("PeakProcessMemoryUsed", ctypes.c_size_t),
            ("PeakJobMemoryUsed", ctypes.c_size_t),
        ]

    _kernel32.CreateJobObjectW.restype = wintypes.HANDLE
    _kernel32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
    _kernel32.SetInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]
    _kernel32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
    _kernel32.TerminateJobObject.argtypes = [wintypes.HANDLE, wintypes.UINT]
    _kernel32.QueryInformationJobObject.argtypes = [
        wintypes.HANDLE,
        ctypes.c_int,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
    ]
