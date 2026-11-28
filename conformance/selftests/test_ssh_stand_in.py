"""The `ssh` stand-ins a viewer takes first on its PATH (agterm_conformance/ssh_stand_in.py). Each notes every call.
`SshStandIn` answers a remote command from the answers set when the call runs, and fails any other as an unreachable
host does. `LocalOriginSsh` runs a remote command to its one host in the panes' POSIX shell (Git for Windows' on
Windows), on ssh's stdio, with the login's environment, and fails what ssh would fail."""

import os
import shutil
import subprocess

import pytest
from agterm_conformance.impls.base import posix_shell
from agterm_conformance.ssh_stand_in import LocalOriginSsh, SshStandIn


def _ssh(stand_in, *words):
    program = shutil.which("ssh", path=os.fspath(stand_in.bin))
    assert program is not None, sorted(os.listdir(stand_in.bin))
    return subprocess.run([program, *words], capture_output=True, text=True, timeout=60, check=False)


def test_a_call_with_no_answer_fails_as_an_unreachable_host_and_is_noted(tmp_path):
    stand_in = SshStandIn(tmp_path)
    result = _ssh(stand_in, "-T", "-o", "BatchMode=yes", "box", "ngtermctl version")
    assert (result.returncode, result.stdout) == (255, "")
    assert result.stderr.strip() == "ssh: connect to host box port 22: Connection refused"
    assert stand_in.invocations() == [["-T", "-o", "BatchMode=yes", "box", "ngtermctl version"]]


def test_the_first_answer_whose_words_the_remote_command_holds_wins(tmp_path):
    stand_in = SshStandIn(tmp_path)
    stand_in.answer(("catalog subscribe", "", 0), ("version", '{"ok": true}\n', 0), ("ngtermctl", "any\n", 3))
    assert _ssh(stand_in, "box", "ngtermctl version").stdout == '{"ok": true}\n'
    assert _ssh(stand_in, "box", "ngtermctl catalog subscribe").returncode == 0
    other = _ssh(stand_in, "box", "ngtermctl tree")
    assert (other.returncode, other.stdout) == (3, "any\n")


def test_answers_set_later_reach_the_next_call(tmp_path):
    stand_in = SshStandIn(tmp_path)
    stand_in.answer(("version", "first\n", 0))
    assert _ssh(stand_in, "box", "version").stdout == "first\n"
    stand_in.answer()
    assert _ssh(stand_in, "box", "version").returncode == 255
    assert len(stand_in.invocations()) == 2


def test_answers_reach_the_next_call_when_a_running_call_holds_them_open_for_a_moment(tmp_path, monkeypatch):
    stand_in = SshStandIn(tmp_path)
    replace = os.replace
    held = iter([True, True])

    def replace_while_held(source, target):
        # Windows refuses to replace a file that another process has open
        if next(held, False):
            raise PermissionError(13, "The process cannot access the file", os.fspath(target))
        replace(source, target)

    monkeypatch.setattr(os, "replace", replace_while_held)
    stand_in.answer(("version", "late\n", 0))
    assert _ssh(stand_in, "box", "version").stdout == "late\n"


def _relay(tmp_path, env=None):
    shell = posix_shell()
    return LocalOriginSsh(tmp_path, "origin", shell, env or {**os.environ, "QA_ORIGIN": "here"})


def test_the_relay_runs_the_remote_command_in_the_shell_with_the_logins_environment(tmp_path):
    relay = _relay(tmp_path)
    words = ["-T", "-o", "BatchMode=yes", "-oConnectTimeout=5", "origin", "printf", "'%s|%s'", '"$QA_ORIGIN"', "x"]
    result = _ssh(relay, *words)
    assert (result.returncode, result.stdout, result.stderr) == (0, "here|x", "")
    assert relay.invocations() == [words]


def _posix_quoted(word):
    return "'" + word.replace("'", "'\\''") + "'"


def _login_quoted(word):
    """`word` quoted as the viewer quotes its remote command for any login shell: a backslash or an apostrophe goes
    outside the quotes, escaped (`ngterm_core::remote::ssh::account_shell_quoted`)."""
    return "'" + "".join({"'": "'\\''", "\\": "'\\\\'"}.get(char, char) for char in word) + "'"


def test_the_relay_keeps_the_backslashes_and_quotes_of_both_quoting_layers(tmp_path):
    relay = _relay(tmp_path)
    inner = " ".join(map(_posix_quoted, ["printf", "%s|", "--cwd=C:\\Users\\me", 'a"b', "it's", "next"]))
    line = " ".join(map(_login_quoted, ["/bin/sh", "-c", inner]))
    result = _ssh(relay, "-T", "origin", line)
    assert (result.returncode, result.stdout, result.stderr) == (0, '--cwd=C:\\Users\\me|a"b|it\'s|next|', "")


def test_the_relay_reaches_the_origin_by_any_user_and_returns_the_commands_status(tmp_path):
    relay = _relay(tmp_path)
    assert _ssh(relay, "-tt", "someone@origin", "exit 7").returncode == 7
    assert _ssh(relay, "-l", "someone", "origin", "exit 0").returncode == 0


def test_the_relay_hands_its_stdin_to_the_remote_command_unless_told_not_to(tmp_path):
    relay = _relay(tmp_path)
    program = shutil.which("ssh", path=os.fspath(relay.bin))
    assert program is not None
    piped = subprocess.run([program, "origin", "cat"], input="hello\n", capture_output=True, text=True, timeout=60)
    assert piped.stdout == "hello\n"
    closed = subprocess.run(
        [program, "-n", "origin", "cat"], input="hello\n", capture_output=True, text=True, timeout=60
    )
    assert (closed.returncode, closed.stdout) == (0, "")


@pytest.mark.parametrize(
    "words",
    [["box", "true"], ["user@box", "true"], ["origin"], ["-O", "check", "origin"], ["-N", "-L", "1:h:2", "origin"]],
    ids=["other-host", "other-host-with-user", "no-command", "control", "forward"],
)
def test_the_relay_refuses_another_host_a_login_shell_and_what_it_cannot_do_as_ssh_fails(tmp_path, words):
    relay = _relay(tmp_path)
    result = _ssh(relay, *words)
    assert (result.returncode, result.stdout) == (255, ""), result.stderr
    assert result.stderr.strip(), "ssh says why it failed"
