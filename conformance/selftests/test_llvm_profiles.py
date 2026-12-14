"""The wait for the profile pool's writers (agterm_conformance.llvm_profiles): the report reads the pool only once no
process of the build can still write it."""

import os
import shutil
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path

import pytest

import sleeper
from sleeper import install_sleeper

from agterm_conformance import llvm_profiles

needs_proc = pytest.mark.skipif(not Path("/proc/self/exe").exists(), reason="the writer is an ELF copy, read in /proc")
needs_process_table = pytest.mark.skipif(
    sys.platform != "win32" and not Path("/proc/self/exe").exists(),
    reason="the process table is read on Windows and from /proc only",
)
posix_sleeper = pytest.mark.skipif(sys.platform == "win32", reason="the sleeper stands in for a POSIX program")


def mark_instrumented(program: Path) -> None:
    with open(program, "ab") as sink:
        sink.write(b"\n" + llvm_profiles.RUNTIME_MARKER + b"\n")


def instrumented_copy(directory: Path, name: str) -> list[str]:
    """The command of a real program that sleeps under one of the build's names, with the profile runtime's marker
    after its code; the seconds come last."""
    directory.mkdir(parents=True, exist_ok=True)
    command = install_sleeper(directory / name)
    mark_instrumented(directory / name)
    return command


@pytest.fixture
def started() -> Iterator[list[subprocess.Popen[bytes]]]:
    processes: list[subprocess.Popen[bytes]] = []
    yield processes
    for process in processes:
        process.kill()
        process.wait()


@needs_process_table
def test_the_process_table_holds_this_process_with_its_executable() -> None:
    images = dict(llvm_profiles.running_images())
    assert Path(images[os.getpid()]).name.lower().startswith("python"), images.get(os.getpid())


def test_only_the_builds_instrumented_programs_under_the_runs_roots_are_writers(tmp_path: Path) -> None:
    stage, run = tmp_path / "stage", tmp_path / "agt-run-1"
    images = [
        (1, str(stage / "bin" / "ngterm-session.exe")),
        (2, str(run / "agt-x" / "install" / "bin" / "ngterm")),
        (3, str(tmp_path / "Program Files" / "ngterm.exe")),
        (4, str(stage / "bin" / "python.exe")),
        (5, str(tmp_path / "agt-run-2" / "agt-y" / "install" / "bin" / "ngterm")),
        (6, str(tmp_path / "stage-plain" / "bin" / "ngtermctl")),
    ]
    plain = {Path(images[2][1]), Path(images[5][1])}
    writers = llvm_profiles.profile_writers(images, [stage, run], instrumented=lambda path: path not in plain)
    assert writers == images[:2]


def test_a_writer_whose_executable_cannot_be_read_counts_as_one() -> None:
    def unreadable(path: Path) -> bool:
        raise PermissionError(path)

    gone = [(7, "/gone/ngtermctl")]
    assert llvm_profiles.profile_writers(gone, ["/gone"], instrumented=unreadable) == gone


def test_the_wait_returns_once_the_last_writer_ends() -> None:
    tables = [[(5, "/stage/ngterm")], [(5, "/stage/ngterm")], []]
    now = [0.0]
    slept: list[float] = []

    def sleep(seconds: float) -> None:
        slept.append(seconds)
        now[0] += seconds

    left = llvm_profiles.wait_for_writers(
        60,
        ["/stage"],
        images=lambda: tables.pop(0),
        instrumented=lambda path: True,
        clock=lambda: now[0],
        sleep=sleep,
    )
    assert left == []
    assert slept == [llvm_profiles.WRITER_POLL_SECONDS] * 2


def test_the_wait_names_the_writers_still_running_at_its_limit() -> None:
    now = [0.0]

    def sleep(seconds: float) -> None:
        now[0] += seconds

    left = llvm_profiles.wait_for_writers(
        1,
        ["/stage"],
        images=lambda: [(9, "/stage/ngtermctl")],
        instrumented=lambda path: True,
        clock=lambda: now[0],
        sleep=sleep,
    )
    assert left == [(9, "/stage/ngtermctl")]
    assert now[0] >= 1


@needs_proc
def test_a_running_instrumented_copy_is_waited_for_and_a_plain_one_is_not(
    tmp_path: Path, started: list[subprocess.Popen[bytes]]
) -> None:
    writer = instrumented_copy(tmp_path / "install", "ngterm-session")
    plain = tmp_path / "release" / "ngtermctl"
    plain.parent.mkdir()
    started.append(subprocess.Popen([*writer, "30"]))
    started.append(subprocess.Popen([*install_sleeper(plain), "30"]))
    left = llvm_profiles.wait_for_writers(0.5, [tmp_path])
    assert [(pid, image) for pid, image in left] == [(started[0].pid, writer[0])]


@needs_proc
def test_the_wait_ends_when_the_writer_exits(tmp_path: Path, started: list[subprocess.Popen[bytes]]) -> None:
    writer = instrumented_copy(tmp_path / "install", "ngtermctl")
    started.append(subprocess.Popen([*writer, "1"]))
    assert llvm_profiles.wait_for_writers(30, [tmp_path]) == []
    # the wait itself reaps nothing: the writer ended by itself, with its own exit
    assert started[0].wait(timeout=5) == 0


@needs_proc
def test_the_cli_fails_naming_a_writer_still_running(tmp_path: Path, started: list[subprocess.Popen[bytes]]) -> None:
    writer = instrumented_copy(tmp_path / "install", "ngtermctl")
    started.append(subprocess.Popen([*writer, "30"]))
    stuck = subprocess.run(
        [sys.executable, "-m", "agterm_conformance.llvm_profiles", "--wait-writers", "0.5", str(tmp_path)],
        capture_output=True, text=True, timeout=60, check=False,
    )
    assert stuck.returncode == 2
    lines = stuck.stderr.splitlines()
    assert lines[0] == (
        "code coverage: processes of the build still run after 0.5s and would write into the profile pool; no report "
        "is read from it:"
    )
    assert lines[1:] == [f"  {started[0].pid} {writer[0]}"]


def test_the_cli_refuses_a_limit_that_is_not_a_number(capsys: pytest.CaptureFixture[str]) -> None:
    assert llvm_profiles.main(["--wait-writers", "soon", "/stage"]) == 2
    assert "cannot wait for the profile pool's writers" in capsys.readouterr().err


def short_form(path: Path) -> Path:
    import ctypes
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.GetShortPathNameW.argtypes = (wintypes.LPCWSTR, wintypes.LPWSTR, wintypes.DWORD)
    kernel32.GetShortPathNameW.restype = wintypes.DWORD
    size = kernel32.GetShortPathNameW(str(path), None, 0)
    if not size:
        raise ctypes.WinError(ctypes.get_last_error())
    short = ctypes.create_unicode_buffer(size)
    if not kernel32.GetShortPathNameW(str(path), short, size):
        raise ctypes.WinError(ctypes.get_last_error())
    return Path(short.value)


@pytest.mark.skipif(sys.platform != "win32", reason="the Windows process table and its image paths")
@pytest.mark.parametrize(("root_form", "writer_form"), [("long", "long"), ("short", "long"), ("long", "short")])
def test_a_running_build_program_under_a_windows_root_is_waited_for_until_it_ends(
    root_form: str, writer_form: str, tmp_path: Path, started: list[subprocess.Popen[bytes]]
) -> None:
    """A real console program as ngtermctl.exe under the run's root. The root and the writer's path can each be in
    8.3 form, as %TEMP% is under a user name longer than eight characters (`RUNNER~1`), while the instances' roots
    are resolved to the long form."""
    short = short_form(tmp_path)
    if short == tmp_path and "short" in (root_form, writer_form):
        pytest.skip("this volume makes no 8.3 names")
    forms = {"long": tmp_path, "short": short}
    root = forms[root_form]
    base = Path(sys.base_prefix)
    install = forms[writer_form] / "install"
    install.mkdir()
    writer = install / "ngtermctl.exe"
    shutil.copy2(base / "python.exe", writer)
    for library in base.glob("*.dll"):
        shutil.copy2(library, install)
    mark_instrumented(writer)
    started.append(
        subprocess.Popen(
            [writer, "-c", "import time; time.sleep(60)"],
            stdin=subprocess.DEVNULL,
            env={**os.environ, "PYTHONHOME": str(base)},
        )
    )
    left = llvm_profiles.wait_for_writers(0.5, [root])
    assert started[0].poll() is None, "the writer did not start"
    assert [pid for pid, _ in left] == [started[0].pid], left
    assert Path(left[0][1]).samefile(writer)
    started[0].kill()
    started[0].wait()
    assert llvm_profiles.wait_for_writers(10, [root]) == []


@posix_sleeper
def test_the_sleeper_falls_back_to_the_interpreter(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(shutil, "which", lambda name: None)
    command = install_sleeper(tmp_path / "ngtermctl")
    assert command[1:] == ["-c", sleeper.SLEEP_IN_PYTHON]
    assert subprocess.run([*command, "0"], capture_output=True, check=False).returncode == 0


@posix_sleeper
def test_the_sleeper_refuses_a_box_where_nothing_sleeps_under_its_name(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    refusing = tmp_path / "refusing"
    refusing.write_text("#!/bin/sh\nexit 127\n")
    refusing.chmod(0o755)
    monkeypatch.setattr(shutil, "which", lambda name: str(refusing))
    monkeypatch.setattr(sys, "executable", str(refusing))
    with pytest.raises(RuntimeError, match="no program here sleeps under the name ngtermctl"):
        install_sleeper(tmp_path / "ngtermctl")


def test_an_own_profile_is_told_from_a_pooled_one_by_the_process_id_at_the_end_of_its_name() -> None:
    assert llvm_profiles.is_own(Path("D:/t/conformance-18231280914189822559_0-4120.profraw"))
    assert not llvm_profiles.is_own(Path("D:/t/conformance-18231280914189822559_0.profraw"))


@pytest.mark.skipif(sys.platform != "win32", reason="a Windows job object")
def test_the_close_of_a_job_names_the_processes_it_ended_and_not_one_that_exited_before(
    tmp_path: Path, started: list[subprocess.Popen[bytes]]
) -> None:
    from agterm_conformance import winproc

    job = winproc.Job()
    try:
        for name, seconds in (("ngtermctl.exe", "60"), ("ngterm.exe", "3")):
            started.append(subprocess.Popen([*install_sleeper(tmp_path / name), seconds], stdin=subprocess.DEVNULL))
            job.assign(started[-1].pid)
        running, exited = started
        assert exited.wait(30) == 0
        assert job.process_ids() == [running.pid]
    finally:
        ended = job.close()
    assert [(pid, Path(path).name.lower()) for pid, path in ended] == [(running.pid, "ngtermctl.exe")]
    assert running.wait(10) == winproc.JOB_CLOSED_STATUS
    assert job.close() == []


@pytest.mark.skipif(sys.platform != "win32", reason="a Windows job object")
def test_a_held_process_runs_to_its_end_inside_the_job_and_one_that_cannot_join_is_killed(tmp_path: Path) -> None:
    from agterm_conformance import winproc

    sleeper = install_sleeper(tmp_path / "ngtermctl.exe")
    job = winproc.Job()
    try:
        held = subprocess.Popen([*sleeper, "1"], stdin=subprocess.DEVNULL, creationflags=winproc.CREATE_SUSPENDED)
        job.hold(held)
        assert job.process_ids() == [held.pid]
        assert held.wait(30) == 0
    finally:
        job.close()
    refused = subprocess.Popen([*sleeper, "60"], stdin=subprocess.DEVNULL, creationflags=winproc.CREATE_SUSPENDED)
    with pytest.raises(OSError):
        job.hold(refused)
    assert refused.poll() is not None
