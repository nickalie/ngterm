"""scripts/test-ios-e2e.sh: the tests a class stands for, and where it makes its scratch directory, which holds the
private control socket. Each case runs the real script over a copy of it, its library and the pins, as on a Mac that
holds the iOS build lock, with stand-in uname, sshd, lockf, build-ios.sh, setup-ios.sh, cargo and a stage.sh that
fails, so the run stops right after the scratch directory is made and names it; nothing is built and no simulator is
used."""

import os
import re
import shutil
import subprocess
import tempfile
from collections.abc import Iterator
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
SCRIPT = "scripts/test-ios-e2e.sh"
COPIED = (SCRIPT, "scripts/lib/native.sh", "build/pins.env")
KEPT = re.compile(r"its scratch directory is kept: (.+)\n")

TOOLS = {
    "uname": "echo Darwin",
    "sshd": "exit 0",
    "cargo": 'echo "cargo $*" >>"$TOOL_LOG"',
    "lockf": 'echo "lockf $*" >>"$TOOL_LOG"',
}


class Checkout:
    """The script and its library as a repository of their own, with stand-in tools first on PATH."""

    def __init__(self, root: Path, short: Path) -> None:
        self.root = root
        self.short = short
        for name in COPIED:
            destination = root / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(REPO / name, destination)
        bin_dir = root / "bin"
        self.log = root / "calls.log"
        self.script("scripts/build-ios.sh", 'echo "build-ios $*" >>"$TOOL_LOG"')
        self.script("scripts/setup-ios.sh", 'echo "setup-ios $*" >>"$TOOL_LOG"')
        self.script("scripts/stage.sh", 'echo "stage $1" >>"$TOOL_LOG"; exit 3')
        for name, body in TOOLS.items():
            self.script(f"bin/{name}", body)
        cache = root / "cache"
        self.env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith(("NGTERM_", "AGTERM_", "BUILD_IOS_"))
            and key not in ("CARGO_TARGET_DIR", "MOBILE_E2E_WORK_ROOT")
        }
        self.env.update(
            PATH=f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
            TOOL_LOG=str(self.log),
            TMPDIR=str(short),
            XDG_CACHE_HOME=str(cache),
            # the iOS build lock as an outer run holds it: the stand-in lockf would end the run, not run the script again
            BUILD_IOS_LOCK_HELD=str(cache / "ngterm" / "build-ios.flock"),
        )

    def script(self, name: str, body: str) -> None:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"#!/usr/bin/env bash\n{body}\n")
        path.chmod(0o755)

    def run(self, **env: str) -> subprocess.CompletedProcess[str]:
        return self.run_tests(**env)

    def run_tests(self, *tests: str, **env: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", str(self.root / SCRIPT), *tests],
            env={**self.env, **env},
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )

    def calls(self) -> list[str]:
        return self.log.read_text().splitlines() if self.log.exists() else []

    @staticmethod
    def work(result: subprocess.CompletedProcess[str]) -> Path:
        match = KEPT.search(result.stderr)
        assert match, result.stderr
        return Path(match.group(1))


@pytest.fixture
def checkout(tmp_path: Path) -> Iterator[Checkout]:
    # pytest's tmp_path is too long for the control socket: TMPDIR is a short one, removed with what runs left in it
    short = Path(tempfile.mkdtemp(prefix="ie2e-st", dir="/tmp")).resolve()
    try:
        yield Checkout(tmp_path / "repo", short)
    finally:
        shutil.rmtree(short)


# ROOT/ie2e.XXXXXX/s/ngterm.sock must fit in 103 bytes: a root of 77 bytes fits, one of 78 does not
def padded(base: Path, length: int) -> Path:
    path = base / ("p" * (length - len(str(base)) - 1))
    assert len(str(path)) == length
    return path


def test_the_scratch_directory_is_made_in_a_target_dir_that_leaves_room_for_the_socket(checkout: Checkout) -> None:
    target = padded(checkout.short, 77)
    result = checkout.run(CARGO_TARGET_DIR=str(target))
    work = checkout.work(result)
    assert work.parent == target and work.name.startswith("ie2e.")
    assert checkout.calls() == [
        "build-ios --profile release build",
        "setup-ios --check",
        "cargo build -p ngterm-headless -p ngterm-ctl -p ngterm-session",
        f"stage {work}/stage",
    ]


def test_a_target_dir_too_long_for_the_socket_moves_the_scratch_directory_to_tmpdir(checkout: Checkout) -> None:
    result = checkout.run(CARGO_TARGET_DIR=str(padded(checkout.short, 78)))
    assert checkout.work(result).parent == checkout.short


def test_with_a_long_tmpdir_as_well_the_scratch_directory_goes_to_tmp(checkout: Checkout) -> None:
    long = padded(checkout.short, 78)
    long.mkdir()
    result = checkout.run(CARGO_TARGET_DIR=str(long / "target"), TMPDIR=str(long))
    work = checkout.work(result)
    try:
        assert work.parent == Path("/tmp").resolve()
    finally:
        shutil.rmtree(work)


def test_a_tmpdir_behind_a_link_is_measured_by_its_physical_path(checkout: Checkout) -> None:
    # as /var/folders is a link to /private/var/folders on macOS: the link fits, the directory it names does not
    real = padded(checkout.short, 78)
    real.mkdir()
    link = checkout.short / "l"
    link.symlink_to(real)
    result = checkout.run(CARGO_TARGET_DIR=str(real / "target"), TMPDIR=str(link))
    work = checkout.work(result)
    try:
        assert work.parent == Path("/tmp").resolve()
    finally:
        shutil.rmtree(work)


def test_the_work_root_override_wins_over_a_short_target_dir(checkout: Checkout) -> None:
    root = checkout.short / "root"
    result = checkout.run(CARGO_TARGET_DIR=str(checkout.short / "t"), MOBILE_E2E_WORK_ROOT=str(root))
    assert checkout.work(result).parent == root


def test_a_work_root_override_too_long_for_the_socket_is_refused_before_the_lock(checkout: Checkout) -> None:
    root = padded(checkout.short, 78)
    result = checkout.run(MOBILE_E2E_WORK_ROOT=str(root), BUILD_IOS_LOCK_HELD="")
    assert result.returncode == 1
    assert result.stderr == (
        f"ios e2e: MOBILE_E2E_WORK_ROOT is too long for the control socket ({root}/ie2e.XXXXXX/s/ngterm.sock): "
        "give a shorter path\n"
    )
    assert checkout.calls() == []


def test_a_class_stands_for_each_of_its_test_methods_in_source_order(checkout: Checkout) -> None:
    checkout.script(
        "mobile/ios/NgTermUITests/TwoOnAMachineTests.swift",
        """internal final class TwoOnAMachineTests: XCTestCase {
    @MainActor
    internal func testFirst() throws {}
    @MainActor internal func testSecond() async throws {}
    override func testThird() {}
    func testFourth () {}
    private func testHidden() {}
    internal func helper() {}
    internal static func testStatic() {}
}""",
    )
    result = checkout.run_tests("TwoOnAMachineTests", "LogsOnAMachineTests/testOne", "NoSuchTests")
    tests = [line for line in result.stderr.splitlines() if line.startswith("→ the tests: ")]
    assert tests == [
        "→ the tests: TwoOnAMachineTests/testFirst TwoOnAMachineTests/testSecond TwoOnAMachineTests/testThird "
        "TwoOnAMachineTests/testFourth LogsOnAMachineTests/testOne NoSuchTests"
    ]


def test_a_class_with_no_test_method_stops_the_run_before_anything_starts(checkout: Checkout) -> None:
    checkout.script(
        "mobile/ios/NgTermUITests/EmptyOnAMachineTests.swift",
        "internal final class EmptyOnAMachineTests: XCTestCase {\n    internal func helper() {}\n}",
    )
    result = checkout.run_tests("EmptyOnAMachineTests")
    assert result.returncode == 1
    assert "scripts/test-ios-e2e.sh: EmptyOnAMachineTests has no test method" in result.stderr
    assert checkout.calls() == []
