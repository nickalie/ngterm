"""The host probes of `command_line`."""

import subprocess
import sys

import pytest
from agterm_conformance.command_line import env_has_argv0, login_shell_print, root_reads_no_ghostty_terminfo

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the probe runs a POSIX env")


def _env(tmp_path, body):
    path = tmp_path / "env"
    path.write_text(f"#!/bin/sh\n{body}\n")
    path.chmod(0o755)
    return str(path)


def test_an_env_that_takes_argv0_has_it(tmp_path):
    assert env_has_argv0(_env(tmp_path, '[ "$1" = --argv0 ] && [ "$2" = sh ] && shift 2 && exec "$@"'))


def test_an_env_that_refuses_argv0_lacks_it(tmp_path):
    assert not env_has_argv0(_env(tmp_path, "echo 'env: illegal option -- -' >&2; exit 1"))


def test_a_missing_env_lacks_argv0(tmp_path):
    assert not env_has_argv0(str(tmp_path / "no-env"))


# the probe reads the system's entries alone: root's ncurses ignores TERMINFO
SYSTEM_TPUT = '[ "$2" = xterm-ghostty ] && [ -z "$TERMINFO$TERMINFO_DIRS" ] && exit {status}; exit 9'


@pytest.mark.parametrize(("status", "missing"), [(0, False), (3, True)])
def test_root_reads_no_ghostty_terminfo_when_the_system_has_no_entry(tmp_path, monkeypatch, status, missing):
    monkeypatch.setattr("os.geteuid", lambda: 0)
    monkeypatch.setenv("TERMINFO", str(tmp_path))
    monkeypatch.setenv("TERMINFO_DIRS", str(tmp_path))
    assert root_reads_no_ghostty_terminfo(_env(tmp_path, SYSTEM_TPUT.format(status=status))) is missing


def test_root_without_tput_reads_no_ghostty_terminfo(tmp_path, monkeypatch):
    monkeypatch.setattr("os.geteuid", lambda: 0)
    assert root_reads_no_ghostty_terminfo(str(tmp_path / "no-tput"))


def test_a_user_reads_terminfo(tmp_path, monkeypatch):
    monkeypatch.setattr("os.geteuid", lambda: 1000)
    assert not root_reads_no_ghostty_terminfo(_env(tmp_path, "exit 3"))


def test_a_line_for_a_login_shell_prints_text_that_the_line_itself_does_not_show() -> None:
    line = login_shell_print("MARKER12", powershell=False)
    assert "MARKER12" not in line
    assert subprocess.run(["sh", "-c", line], capture_output=True, text=True, check=True).stdout == "MARKER12\n"
    assert login_shell_print("MARKER12", powershell=True) == "Write-Output ('MARK' + 'ER12')\n"
