"""When a conformance case can take 127.0.0.1 for this machine (`loopback_ssh.loopback_stays_a_remote`), and how it
waits for the app to do so (`wait.wait_remotes`)."""

import sys
from pathlib import Path

import pytest
from agterm_conformance import loopback_ssh, wait
from agterm_conformance.client import Response

shell_programs = pytest.mark.skipif(sys.platform == "win32", reason="the stand-in programs are shell scripts")
SSH = "echo hostname 127.0.0.1; echo port 22"


def _program(path: Path, body: str) -> str:
    path.write_text(f"#!/bin/sh\n{body}\n")
    path.chmod(0o755)
    return str(path)


def _reason(directory: Path, sshd: str | None, ssh: str = SSH) -> str | None:
    """The answer with an ssh on PATH whose script is `ssh` and, after a path that holds none, an sshd whose script is
    `sshd`."""
    _program(directory / "ssh", ssh)
    paths = [str(directory / "missing")]
    if sshd is not None:
        paths.append(_program(directory / "sshd", sshd))
    return loopback_ssh.loopback_stays_a_remote({"PATH": str(directory)}, paths)


@shell_programs
def test_loopback_stays_a_remote_without_an_ssh_on_path(tmp_path: Path) -> None:
    sshd = _program(tmp_path / "sshd", "echo Port 22")
    assert loopback_ssh.loopback_stays_a_remote({"PATH": str(tmp_path)}, [sshd]) == "no ssh on the app's PATH"


@shell_programs
def test_loopback_stays_a_remote_without_an_sshd(tmp_path: Path) -> None:
    assert _reason(tmp_path, None) == "no sshd of the system on this machine"


@shell_programs
@pytest.mark.parametrize("body", ["echo Port 22", "echo port 2222; echo port 22", "echo usage >&2; exit 1"],
                         ids=["22", "one-of-two", "prints-no-config"])
def test_loopback_is_this_machine_with_an_sshd_on_the_port_of_ssh(tmp_path: Path, body: str) -> None:
    assert _reason(tmp_path, body) is None


@shell_programs
def test_loopback_is_this_machine_with_ssh_and_sshd_on_the_same_other_port(tmp_path: Path) -> None:
    ssh = "echo hostname 127.0.0.1; echo port 2222; echo proxycommand none"
    assert _reason(tmp_path, "echo Port 2222", ssh) is None


@shell_programs
@pytest.mark.parametrize(
    ("sshd", "ssh", "reason"),
    [
        pytest.param("echo Port 2222", SSH, "the system's sshd listens on 2222, and ssh uses 22", id="port-of-sshd"),
        pytest.param("echo Port 22", "echo hostname 127.0.0.1; echo port 2222",
                     "the system's sshd listens on 22, and ssh uses 2222", id="port-of-ssh"),
        pytest.param("echo Port 22", f"{SSH}; echo proxyjump bastion", "ssh reaches 127.0.0.1 through a proxy",
                     id="proxyjump"),
        pytest.param("echo Port 22", f"{SSH}; echo proxycommand nc %h %p", "ssh reaches 127.0.0.1 through a proxy",
                     id="proxycommand"),
        pytest.param("echo Port 22", "echo hostname studio; echo port 22", "ssh takes 127.0.0.1 for studio",
                     id="host-name"),
        pytest.param("echo Port 22", f"{SSH}; exit 255", "ssh prints no config for 127.0.0.1", id="ssh-fails"),
    ],
)
def test_loopback_stays_a_remote_by_the_config(tmp_path: Path, sshd: str, ssh: str, reason: str) -> None:
    assert _reason(tmp_path, sshd, ssh) == reason


class _App:
    """An app that checks its one entry when its line in `conf` changes. Its first `missed` checks end too late."""

    def __init__(self, conf: Path, missed: int) -> None:
        self.conf, self.missed = conf, missed
        self.line, self.checks = -1, 0

    def request(self, cmd: str, target: str | None = None, **args: object) -> Response:
        line = self.conf.read_text().splitlines().index("127.0.0.1 Here")
        if line != self.line:
            self.line, self.checks = line, self.checks + 1
        entry = {"destination": "127.0.0.1", "label": "Here", **({"self": True} if self.checks > self.missed else {})}
        result = {"remotes": {"entries": [entry]}}
        return Response(True, result, None, {"ok": True, "result": result})


HERE = [{"destination": "127.0.0.1", "label": "Here", "self": True}]


def test_a_check_that_ended_too_late_is_done_again(tmp_path: Path) -> None:
    app = _App(tmp_path / "config" / "remotes.conf", missed=1)
    wait.wait_remotes(app, app.conf, "127.0.0.1 Here\n", HERE, timeout=0.1)
    assert app.checks == 2


def test_an_app_that_never_marks_this_machine_fails_the_wait(tmp_path: Path) -> None:
    app = _App(tmp_path / "config" / "remotes.conf", missed=99)
    with pytest.raises(wait.WaitTimeout, match="remote.list"):
        wait.wait_remotes(app, app.conf, "127.0.0.1 Here\n", HERE, timeout=0.1)
