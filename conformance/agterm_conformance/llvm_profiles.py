"""LLVM coverage profiles of an instrumented stage (`run-linux.sh --coverage`, `run-windows.sh --coverage`).

The runner names a profile directory in `CONFORMANCE_COVERAGE_DIR` (the coverage build's target dir, whose
`*.profraw` files `cargo llvm-cov report` reads). Under it every process the harness starts from the build under test
(the app through the adapter, `ngtermctl` through `Cli` and `CliProcess`, `ngterm-session attach` through
`live_client`) gets `LLVM_PROFILE_FILE` there, pooled per binary: `%4m` names one of four files per binary signature,
merged online, so thousands of `ngtermctl` calls leave a handful of files. What those processes start (the session
server) inherits it. A headless origin (`remote_origin.launch_headless`) and what runs for it (its session server, its
logins' and its tests' `ngtermctl`) pool into files of their own name in the same directory (`HEADLESS_POOL`), so the
headless app's report can read them alone. Without the variable an inherited `LLVM_PROFILE_FILE` is dropped, so an instance never writes
into a directory the run did not name.

A process that ends past its own exit (a signal death, `TerminateProcess`, a kill) writes no profile. Each one the
harness ends that way is recorded in `lost-profiles.txt` in the profile directory, one line per process, so a
coverage drop can be told from lost data. Only the build's own programs are recorded (`INSTRUMENTED_PROGRAMS`):
nothing else writes a profile.

A kill can also cut a profile in the middle of the write. Windows' process ids are multiples of 4, so `%4m` is one
file per program there, and a cut one fails the merge and so the whole report. A job that kills on close ends its
processes so: an instance's (`winproc.Job`), a command's that an ssh stand-in holds (`winproc.run_held`), and the
build's own pane and overlay jobs. So on Windows a program of the build in such a job writes a profile of its own
(`ngterm_core::coverage::own_profile_in_killing_job`, `-%p` before the extension; an own profile's name ends with its
process id, `is_own`). The report leaves out an own profile it cannot read and names it (`code_coverage.py`): it holds
what the kill lost anyway. The pattern keeps `%4m`, so the runtime still merges: an earlier or later process of the
same program that gets the same process id writes into the same file, and a cut file loses the profile of that
process too. A pooled profile it cannot read still fails the report. The harness starts a process suspended in its
job and resumes it there (`winproc.Job.hold`), so the process's `main` already sees the job. The processes that the
close of a harness job ends (an instance's, a `launch_beside`'s) are recorded in `lost-profiles.txt` too; the kills of
the build's own jobs and of a held command's job are not, as the harness does not see them.

The pool is read only once nothing writes it: a profile read in the middle of an online merge is corrupt, and so is
the whole report (`llvm-profdata merge`). A process of the build can outlive the test that started it (the live
sessions' server, a quit still saving), so the runner waits until no process of an instrumented program of the build
runs from the run's own roots: the stage and the parent of its instance roots, where an instance's own install
copies the stage. Another run's processes on the same host are not this run's writers.

`python -m agterm_conformance.llvm_profiles BIN_DIR` exits 2 when a staged `bin/` holds no instrumented app;
`python -m agterm_conformance.llvm_profiles --wait-writers SECONDS ROOT...` exits 2, naming them, when such processes
still run from under a ROOT after SECONDS.
"""

from __future__ import annotations

import mmap
import os
import re
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterable, Iterator, Mapping, MutableMapping
from pathlib import Path
from typing import Any

COVERAGE_DIR_VARIABLE = "CONFORMANCE_COVERAGE_DIR"
PROFILE_VARIABLE = "LLVM_PROFILE_FILE"
# `%4m`: a pool of four files per binary signature, merged online by the profile runtime (clang's
# "Running the instrumented program" docs).
PROFILE_NAME = "conformance-%4m.profraw"
# The pool of a headless origin's processes: the part of a profile's name before its first `-`.
HEADLESS_POOL = "headless"
LOST_FILE = "lost-profiles.txt"
# An own profile's name: the pattern's file name with `-%p` before its extension, expanded (`ngterm-core`'s
# `coverage::own_pattern`).
_OWN_NAME = re.compile(r"-[0-9]+\.profraw$")
# The programs of the build under test, which write profiles when instrumented; on Windows with `.exe`.
INSTRUMENTED_PROGRAMS = frozenset({"ngterm", "ngtermctl", "ngterm-session", "ngterm-headless"})
# The app the stage must hold instrumented.
APP_PROGRAM = "ngterm"
# compiler-rt's profile runtime's message prefix (`PROF_ERR`), in every binary linked with `-C instrument-coverage`.
RUNTIME_MARKER = b"LLVM Profile Error"
# How often the wait for the pool's writers looks again.
WRITER_POLL_SECONDS = 0.2

_lost_lock = threading.Lock()


class NotInstrumented(Exception):
    """A stage under coverage whose binaries carry no profile runtime: its run would write no profile."""


def profile_dir(environ: Mapping[str, str] | None = None) -> Path | None:
    """The run's profile directory, absolute (against the harness's working directory: the processes given it run from
    their instance homes), or None when the run measures no coverage."""
    value = (os.environ if environ is None else environ).get(COVERAGE_DIR_VARIABLE)
    return Path(os.path.abspath(value)) if value else None


def apply(env: MutableMapping[str, str], environ: Mapping[str, str] | None = None) -> MutableMapping[str, str]:
    """Points `env`'s `LLVM_PROFILE_FILE` at the run's pooled profile, or drops it when the run measures none. An `env`
    in the run's headless pool (`apply_headless`) stays there."""
    inherited = env.pop(PROFILE_VARIABLE, None)
    if (directory := profile_dir(environ)) is not None:
        headless = _headless_profile(directory)
        env[PROFILE_VARIABLE] = headless if inherited == headless else os.fspath(directory / PROFILE_NAME)
    return env


def apply_headless(env: MutableMapping[str, str], environ: Mapping[str, str] | None = None) -> MutableMapping[str, str]:
    """As `apply`, with the pool of the headless app's processes."""
    env.pop(PROFILE_VARIABLE, None)
    if (directory := profile_dir(environ)) is not None:
        env[PROFILE_VARIABLE] = _headless_profile(directory)
    return env


def _headless_profile(directory: Path) -> str:
    return os.fspath(directory / PROFILE_NAME.replace("conformance", HEADLESS_POOL, 1))


def with_profile(env: Mapping[str, str], environ: Mapping[str, str] | None = None) -> dict[str, str]:
    """A copy of `env` with `apply`'s profile variable."""
    copy = dict(env)
    apply(copy, environ)
    return copy


def is_own(profile: str | os.PathLike[str]) -> bool:
    """Whether `profile` is an own profile, which the processes with one process id wrote."""
    return _OWN_NAME.search(os.path.basename(os.fspath(profile))) is not None


def program_name(path: str | os.PathLike[str]) -> str:
    """The program's name without its directory or Windows' `.exe`."""
    name = os.path.basename(os.fspath(path))
    return name[: -len(".exe")] if name.lower().endswith(".exe") else name


def record_lost(
    pid: int | None, program: str | os.PathLike[str], how: str, environ: Mapping[str, str] | None = None
) -> None:
    """Records that the harness ended `program`'s process `pid` (None: not known) past its exit (`how`), under coverage
    only, and only for the build's own programs."""
    directory = profile_dir(environ)
    name = program_name(program)
    if directory is None or name not in INSTRUMENTED_PROGRAMS:
        return
    line = f"{'?' if pid is None else pid} {name}: {how}\n"
    with _lost_lock:
        directory.mkdir(parents=True, exist_ok=True)
        with open(directory / LOST_FILE, "a", encoding="utf-8") as sink:
            sink.write(line)


def terminate(process: subprocess.Popen[Any]) -> bool:
    """`process.terminate()`; whether it reached a running process. Popen skips one that has already exited and takes
    its exit code (on Windows from `TerminateProcess`'s refusal), so a `returncode` set here means the process exited
    by itself, writing its profile."""
    process.terminate()
    return process.returncode is None


def record_if_signalled(
    pid: int, program: str | os.PathLike[str], returncode: int | None, how: str, *, terminated: bool
) -> None:
    """Records a process the harness ended (`terminated`: its signal or `TerminateProcess` reached it running). On
    POSIX only one that died of the signal (a negative `returncode`): one that handled it and exited with a code wrote
    its profile. On Windows every `TerminateProcess` that took effect: recorded."""
    if terminated and (sys.platform == "win32" or (returncode is not None and returncode < 0)):
        record_lost(pid, program, how)


def is_instrumented(binary: Path) -> bool:
    """Whether `binary` carries the profile runtime."""
    with open(binary, "rb") as source:
        if os.fstat(source.fileno()).st_size == 0:
            return False
        with mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ) as mapped:
            return mapped.find(RUNTIME_MARKER) != -1


def check_instrumented(binaries: Iterable[Path]) -> None:
    """Refuses a coverage run on binaries of the build that are not instrumented: the app must be among them, and every
    one of the build's programs given must carry the profile runtime."""
    found = [Path(binary) for binary in binaries if program_name(binary) in INSTRUMENTED_PROGRAMS]
    if not any(program_name(binary) == APP_PROGRAM for binary in found):
        raise NotInstrumented(f"no {APP_PROGRAM} binary to measure coverage of")
    plain = [os.fspath(binary) for binary in found if not is_instrumented(binary)]
    if plain:
        raise NotInstrumented(
            f"not built with coverage (no LLVM profile runtime): {', '.join(plain)}; build the stage with "
            "cargo llvm-cov show-env (the runner's --coverage)"
        )


def stage_binaries(bin_dir: Path) -> list[Path]:
    """The build's programs in a staged `bin/`."""
    if not bin_dir.is_dir():
        return []
    return sorted(
        entry for entry in bin_dir.iterdir() if entry.is_file() and program_name(entry) in INSTRUMENTED_PROGRAMS
    )


def _linux_images() -> Iterator[tuple[int, str]]:
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            try:
                yield int(entry.name), os.readlink(entry / "exe")
            except OSError:
                continue


def _windows_images() -> Iterator[tuple[int, str]]:
    import ctypes
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    kernel32.CloseHandle.argtypes = (wintypes.HANDLE,)
    kernel32.GetExitCodeProcess.argtypes = (wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD))
    kernel32.QueryFullProcessImageNameW.argtypes = (
        wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)
    )
    query_limited_information = 0x1000
    still_active = 259
    size = 1024
    while True:
        pids = (wintypes.DWORD * size)()
        filled = wintypes.DWORD()
        if not kernel32.K32EnumProcesses(pids, ctypes.sizeof(pids), ctypes.byref(filled)):
            raise ctypes.WinError(ctypes.get_last_error())
        count = filled.value // ctypes.sizeof(wintypes.DWORD)
        if count < size:
            break
        size *= 2
    for pid in pids[:count]:
        handle = kernel32.OpenProcess(query_limited_information, False, pid)
        if not handle:
            continue
        try:
            code = wintypes.DWORD()
            # a process another handle keeps after its exit has written its profile
            if not kernel32.GetExitCodeProcess(handle, ctypes.byref(code)) or code.value != still_active:
                continue
            path = ctypes.create_unicode_buffer(32768)
            length = wintypes.DWORD(len(path))
            if kernel32.QueryFullProcessImageNameW(handle, 0, path, ctypes.byref(length)):
                yield pid, path.value
        finally:
            kernel32.CloseHandle(handle)


def running_images() -> list[tuple[int, str]]:
    """Every running process this user can see, with the path of its executable."""
    if sys.platform == "win32":
        return list(_windows_images())
    if Path("/proc/self/exe").exists():
        return list(_linux_images())
    raise OSError(f"no process table reader for {sys.platform}")


def _normal(path: str | os.PathLike[str]) -> str:
    return os.path.normcase(os.path.realpath(path))


def profile_writers(
    images: Iterable[tuple[int, str]],
    roots: Iterable[str | os.PathLike[str]],
    instrumented: Callable[[Path], bool] = is_instrumented,
) -> list[tuple[int, str]]:
    """The processes among `images` that can write into the pool: the build's programs under one of `roots` that carry
    the profile runtime. One whose executable cannot be read counts as one: the report must not guess."""
    prefixes = tuple(os.path.join(_normal(root), "") for root in roots)
    known: dict[str, bool] = {}
    writers = []
    for pid, image in images:
        if program_name(image) not in INSTRUMENTED_PROGRAMS or not _normal(image).startswith(prefixes):
            continue
        if image not in known:
            try:
                known[image] = instrumented(Path(image))
            except OSError:
                known[image] = True
        if known[image]:
            writers.append((pid, image))
    return writers


def wait_for_writers(
    seconds: float,
    roots: Iterable[str | os.PathLike[str]],
    images: Callable[[], Iterable[tuple[int, str]]] = running_images,
    instrumented: Callable[[Path], bool] = is_instrumented,
    clock: Callable[[], float] = time.monotonic,
    sleep: Callable[[float], None] = time.sleep,
) -> list[tuple[int, str]]:
    """Waits up to `seconds` until no process can write into the pool; the ones still running then (none: the pool
    is whole)."""
    roots = list(roots)
    deadline = clock() + seconds
    while (writers := profile_writers(images(), roots, instrumented)) and clock() < deadline:
        sleep(WRITER_POLL_SECONDS)
    return writers


def _wait_main(seconds: str, roots: list[str]) -> int:
    try:
        writers = wait_for_writers(float(seconds), roots)
    except (ValueError, OSError) as error:
        print(f"code coverage: cannot wait for the profile pool's writers: {error}", file=sys.stderr)
        return 2
    if not writers:
        return 0
    lines = [f"  {pid} {image}" for pid, image in writers]
    print(
        f"code coverage: processes of the build still run after {seconds}s and would write into the profile pool; "
        "no report is read from it:",
        *lines,
        sep="\n",
        file=sys.stderr,
    )
    return 2


def main(argv: list[str]) -> int:
    if len(argv) >= 3 and argv[0] == "--wait-writers":
        return _wait_main(argv[1], argv[2:])
    if len(argv) != 1:
        print(
            "usage: python -m agterm_conformance.llvm_profiles BIN_DIR | --wait-writers SECONDS ROOT...",
            file=sys.stderr,
        )
        return 2
    try:
        check_instrumented(stage_binaries(Path(argv[0])))
    except (NotInstrumented, OSError) as error:
        print(f"coverage: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
