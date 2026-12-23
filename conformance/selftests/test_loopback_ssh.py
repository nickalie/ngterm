"""When a conformance case can take 127.0.0.1 for this machine (`loopback_ssh.loopback_stays_a_remote`)."""

import sys
from pathlib import Path

import pytest
from agterm_conformance import loopback_ssh

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the stand-in programs are shell scripts")


def _program(path: Path, body: str) -> str:
    path.write_text(f"#!/bin/sh\n{body}\n")
    path.chmod(0o755)
    return str(path)


def _reason(directory: Path, sshd: str | None) -> str | None:
    """The answer with an ssh on PATH and, after a path that holds none, an sshd whose script is `sshd`."""
    _program(directory / "ssh", "exit 0")
    paths = [str(directory / "missing")]
    if sshd is not None:
        paths.append(_program(directory / "sshd", sshd))
    return loopback_ssh.loopback_stays_a_remote(str(directory), paths)


def test_loopback_stays_a_remote_without_an_ssh_on_path(tmp_path: Path) -> None:
    sshd = _program(tmp_path / "sshd", "echo Port 22")
    assert loopback_ssh.loopback_stays_a_remote(str(tmp_path), [sshd]) == "no ssh on the app's PATH"


def test_loopback_stays_a_remote_without_an_sshd(tmp_path: Path) -> None:
    assert _reason(tmp_path, None) == "no sshd of the system on this machine"


@pytest.mark.parametrize("body", ["echo Port 22", "echo port 2222; echo port 22", "echo usage >&2; exit 1"],
                         ids=["22", "one-of-two", "prints-no-config"])
def test_loopback_is_this_machine_with_an_sshd_on_22(tmp_path: Path, body: str) -> None:
    assert _reason(tmp_path, body) is None


def test_loopback_stays_a_remote_with_an_sshd_on_another_port(tmp_path: Path) -> None:
    assert _reason(tmp_path, "echo Port 2222") == "the system's sshd listens on 2222, not on 22"
