"""The wait for the profile pool's writers (agterm_conformance.llvm_profiles): the report reads the pool only once no
process of the build can still write it."""

import os
import shutil
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path

import pytest

from agterm_conformance import llvm_profiles

needs_proc = pytest.mark.skipif(not Path("/proc/self/exe").exists(), reason="the writer is an ELF copy, read in /proc")


def instrumented_copy(directory: Path, name: str) -> Path:
    """A real program (`sleep`) under one of the build's names, with the profile runtime's marker after its code."""
    directory.mkdir(parents=True, exist_ok=True)
    copy = directory / name
    shutil.copy2(shutil.which("sleep") or "/bin/sleep", copy)
    with open(copy, "ab") as sink:
        sink.write(b"\n" + llvm_profiles.RUNTIME_MARKER + b"\n")
    return copy


@pytest.fixture
def started() -> Iterator[list[subprocess.Popen[bytes]]]:
    processes: list[subprocess.Popen[bytes]] = []
    yield processes
    for process in processes:
        process.kill()
        process.wait()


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


def test_the_wait_returns_once_the_last_writer_ends(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(llvm_profiles, "is_instrumented", lambda path: True)
    tables = [[(5, "/stage/ngterm")], [(5, "/stage/ngterm")], []]
    now = [0.0]
    slept: list[float] = []

    def sleep(seconds: float) -> None:
        slept.append(seconds)
        now[0] += seconds

    left = llvm_profiles.wait_for_writers(
        60, ["/stage"], images=lambda: tables.pop(0), clock=lambda: now[0], sleep=sleep
    )
    assert left == []
    assert slept == [llvm_profiles.WRITER_POLL_SECONDS] * 2


def test_the_wait_names_the_writers_still_running_at_its_limit(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(llvm_profiles, "is_instrumented", lambda path: True)
    now = [0.0]

    def sleep(seconds: float) -> None:
        now[0] += seconds

    left = llvm_profiles.wait_for_writers(
        1, ["/stage"], images=lambda: [(9, "/stage/ngtermctl")], clock=lambda: now[0], sleep=sleep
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
    shutil.copy2(shutil.which("sleep") or "/bin/sleep", plain)
    started.append(subprocess.Popen([writer, "30"]))
    started.append(subprocess.Popen([plain, "30"]))
    left = llvm_profiles.wait_for_writers(0.5, [tmp_path])
    assert [(pid, Path(image)) for pid, image in left] == [(started[0].pid, writer)]


@needs_proc
def test_the_wait_ends_when_the_writer_exits(tmp_path: Path, started: list[subprocess.Popen[bytes]]) -> None:
    writer = instrumented_copy(tmp_path / "install", "ngtermctl")
    started.append(subprocess.Popen([writer, "1"]))
    assert llvm_profiles.wait_for_writers(30, [tmp_path]) == []
    # the wait itself reaps nothing: the writer ended by itself, with its own exit
    assert started[0].wait(timeout=5) == 0


@needs_proc
def test_the_cli_fails_naming_a_writer_still_running(tmp_path: Path, started: list[subprocess.Popen[bytes]]) -> None:
    writer = instrumented_copy(tmp_path / "install", "ngtermctl")
    started.append(subprocess.Popen([writer, "30"]))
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
    assert lines[1:] == [f"  {started[0].pid} {writer}"]


def test_the_cli_refuses_a_limit_that_is_not_a_number(capsys: pytest.CaptureFixture[str]) -> None:
    assert llvm_profiles.main(["--wait-writers", "soon", "/stage"]) == 2
    assert "cannot wait for the profile pool's writers" in capsys.readouterr().err
