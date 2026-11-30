"""scripts/test-android-e2e.sh: where it makes its scratch directory, which holds the private control socket. Each case
runs the real script over a copy of it, its library and the pins, with stand-in uname, setup-android.sh, adb, sshd,
cargo and a stage.sh that fails, so the run stops right after the scratch directory is made and names it; nothing is
built and no device is used."""

import os
import re
import shutil
import subprocess
import tempfile
from collections.abc import Iterator
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
SCRIPT = "scripts/test-android-e2e.sh"
KEPT = re.compile(r"its scratch directory is kept: (.+)\n")

TOOLS = {
    "uname": "echo Linux",
    "adb": 'echo "adb $*" >>"$TOOL_LOG"\n'
    '[[ "$1" != devices ]] || printf "List of devices attached\\nstand-in-1\\tdevice\\n"',
    "sshd": "exit 0",
    "cargo": 'echo "cargo $*" >>"$TOOL_LOG"',
}


class Checkout:
    """The script and its library as a repository of their own, with stand-in tools first on PATH."""

    def __init__(self, root: Path, short: Path) -> None:
        self.root = root
        self.short = short
        for name in (SCRIPT, "scripts/lib/native.sh", "build/pins.env"):
            destination = root / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(REPO / name, destination)
        self.log = root / "calls.log"
        self.script("scripts/setup-android.sh", f"echo ANDROID_HOME={root / 'no-sdk'}")
        self.script("scripts/stage.sh", 'echo "stage $1" >>"$TOOL_LOG"; exit 3')
        bin_dir = root / "bin"
        for name, body in TOOLS.items():
            self.script(f"bin/{name}", body)
        self.env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith(("NGTERM_", "AGTERM_", "ANDROID_"))
            and key not in ("CARGO_TARGET_DIR", "MOBILE_E2E_WORK_ROOT")
        }
        self.env.update(PATH=f"{bin_dir}{os.pathsep}{os.environ['PATH']}", TOOL_LOG=str(self.log), TMPDIR=str(short))

    def script(self, name: str, body: str) -> None:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"#!/usr/bin/env bash\n{body}\n")
        path.chmod(0o755)

    def run(self, **env: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", str(self.root / SCRIPT)],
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
    short = Path(tempfile.mkdtemp(prefix="ae2e-st", dir="/tmp"))
    try:
        yield Checkout(tmp_path / "repo", short)
    finally:
        shutil.rmtree(short)


# ROOT/ae2e.XXXXXX/s/ngterm.sock must fit in 103 bytes: a root of 77 bytes fits, one of 78 does not
def padded(base: Path, length: int) -> Path:
    path = base / ("p" * (length - len(str(base)) - 1))
    assert len(str(path)) == length
    return path


def test_the_scratch_directory_is_made_in_a_target_dir_that_leaves_room_for_the_socket(checkout: Checkout) -> None:
    target = padded(checkout.short, 77)
    result = checkout.run(CARGO_TARGET_DIR=str(target))
    work = checkout.work(result)
    assert work.parent == target and work.name.startswith("ae2e.")
    assert checkout.calls() == [
        "adb devices",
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
        assert work.parent == Path("/tmp")
    finally:
        shutil.rmtree(work)


def test_the_work_root_override_wins_over_a_short_target_dir(checkout: Checkout) -> None:
    root = checkout.short / "root"
    result = checkout.run(CARGO_TARGET_DIR=str(checkout.short / "t"), MOBILE_E2E_WORK_ROOT=str(root))
    assert checkout.work(result).parent == root


def test_a_work_root_override_too_long_for_the_socket_is_refused_before_the_device_and_cargo(
    checkout: Checkout,
) -> None:
    root = padded(checkout.short, 78)
    result = checkout.run(MOBILE_E2E_WORK_ROOT=str(root))
    assert result.returncode == 1
    assert result.stderr == (
        f"android e2e: MOBILE_E2E_WORK_ROOT is too long for the control socket ({root}/ae2e.XXXXXX/s/ngterm.sock): "
        "give a shorter path\n"
    )
    assert checkout.calls() == []
