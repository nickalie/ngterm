"""Windows: a pane's foreground is the program that the user typed, never a hidden one or one in the background. So the
tree names the typed one, and a restart or the next launch starts only that one again (capability `windows-shells`).

Windows tells no foreground program of a console, so the build finds it from other facts (`ngterm-session`'s
`console_foreground`). Here the program in the background always starts before the typed one. Its crates' tests hold the
single facts."""

import functools
import sys

import pytest
from agterm_conformance.command_line import login_shell_print
from agterm_conformance.match import assert_error, assert_ok, find_session, program_argv
from agterm_conformance.wait import wait_until

WINDOWS = sys.platform == "win32"
if WINDOWS:
    from agterm_conformance.windows_pings import SHELL_START, addresses, running, wait_prompt, windows_shell

WINDOWS_SHELLS = pytest.mark.requires(
    "windows-shells", reason="Rust-only, Windows: elsewhere the terminal itself names its foreground group"
)
LIVE = pytest.mark.requires("live-any-shell", reason="Rust-only: a live session in PowerShell")
# The end of a pane's programs, which its job ends.
TREE_END = 15.0


def _hidden(address, folder):
    return f"Start-Process -WindowStyle Hidden ping -ArgumentList '-t','{address}'"


def _no_new_window(address, folder):
    output = folder / f"{address}.txt"
    return f"Start-Process -NoNewWindow ping -ArgumentList '-t','{address}' -RedirectStandardOutput '{output}'"


def _minimized(address, folder):
    return f'start "" /min ping -t {address}'


def _start_b(address, folder):
    return f"start /b ping -t {address} >NUL"


def _ampersand(address, folder):
    return f"ping -t {address} >/dev/null &"


def _nohup(address, folder):
    return f"nohup ping -t {address} >/dev/null 2>&1 &"


def _typed(address):
    return ["ping", "-t", address]


def _named(ctl, sid):
    return program_argv(find_session(ctl.tree(), sid).get("foreground"))


def _wait_typed(ctl, sid, address):
    def names(tree):
        named = program_argv(find_session(tree, sid).get("foreground"))
        assert named == _typed(address), named
        return True

    ctl.wait_tree(names, timeout=SHELL_START)


def _print_line(shell, text):
    half = len(text) // 2
    if shell == "cmd":
        return f"echo {text[:half]}^{text[half:]}\n"
    return login_shell_print(text, powershell=shell != "sh")


def _at_prompt(session, shell):
    if shell == "cmd":
        # no login shell by name, so the tree names it as a program
        return program_argv(session.get("foreground")) == ["cmd"]
    return session.get("foregroundShell") and "foreground" not in session


def _start_background(ctl, sid, shell, line, address):
    """Runs `line`, then waits until its program runs and the shell ran one more line, thus is at its prompt again."""
    assert_ok(ctl.request("session.type", sid, text=f"{line}\n"))
    wait_until(lambda: running([address]), timeout=SHELL_START)
    marker = f"BG{address.replace('.', 'X')}"
    assert_ok(ctl.request("session.type", sid, text=_print_line(shell, marker)))
    ctl.wait_text(sid, rf"(?m)^{marker}$", timeout=SHELL_START)
    ctl.wait_tree(lambda tree: _at_prompt(find_session(tree, sid), shell))


def _type_ping(ctl, sid, address):
    assert_ok(ctl.request("session.type", sid, text=f"ping -t {address}\n"))
    wait_until(lambda: running([address]), timeout=SHELL_START)
    _wait_typed(ctl, sid, address)


def _live_powershell(launch):
    ctl = launch(settings={"restoreMode": "live"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
    wait_prompt(ctl, sid, "pwsh")
    return ctl, sid


BACKGROUNDS = pytest.mark.parametrize("background", [_hidden, _no_new_window], ids=["hidden", "no-new-window"])


@WINDOWS_SHELLS
@LIVE
@pytest.mark.covers("session.restart", "field:tree.session.foregroundShell", "field:tree.session.foreground")
@BACKGROUNDS
def test_a_live_restart_brings_back_the_typed_program_and_none_from_the_background(launch, tmp_path, background):
    ctl, sid = _live_powershell(launch)
    behind, typed = addresses(2)
    _start_background(ctl, sid, "pwsh", background(behind, tmp_path), behind)
    # at the prompt there is no program to start again
    response = ctl.request("session.restart", sid, pane="left")
    assert_error(response)
    assert "holds the pane; pass --command to name the line. nothing was changed" in response.error, response.error
    assert running([behind]) == {behind}

    _type_ping(ctl, sid, typed)
    receipt = assert_ok(ctl.request("session.restart", sid, pane="left"))["restart"]
    assert program_argv(receipt["replayedArgv"]) == _typed(typed)
    wait_until(lambda: running([behind, typed]) == {typed}, timeout=SHELL_START)
    _wait_typed(ctl, sid, typed)


@WINDOWS_SHELLS
@LIVE
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch")
def test_a_relaunch_still_names_the_typed_program_of_a_live_pane(launch, tmp_path):
    """The session and its programs run on, but the new app did not read what the shell reported before."""
    ctl, sid = _live_powershell(launch)
    behind, typed = addresses(2)
    _start_background(ctl, sid, "pwsh", _hidden(behind, tmp_path), behind)
    _type_ping(ctl, sid, typed)
    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    _wait_typed(ctl, sid, typed)
    assert running([behind, typed]) == {behind, typed}


@WINDOWS_SHELLS
@LIVE
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch")
@BACKGROUNDS
def test_a_live_pane_whose_session_ended_starts_only_the_typed_program_again(launch, adapter, tmp_path, background):
    ctl, sid = _live_powershell(launch)
    behind, typed = addresses(2)
    _start_background(ctl, sid, "pwsh", background(behind, tmp_path), behind)
    _type_ping(ctl, sid, typed)

    def end_sessions():
        ended = adapter.reap_leftovers(ctl.instance)
        assert ended and "killed session" in ended, ended
        wait_until(lambda: not running([behind, typed]), timeout=TREE_END)

    ctl = launch.relaunch(ctl, between=end_sessions)
    ctl.wait_mounted(sid, "left")
    _wait_typed(ctl, sid, typed)
    assert running([behind, typed]) == {typed}


@WINDOWS_SHELLS
@LIVE
@pytest.mark.covers("field:tree.session.foreground")
@BACKGROUNDS
def test_an_import_of_the_line_editor_keeps_the_typed_program_in_the_foreground(launch, tmp_path, background):
    ctl, sid = _live_powershell(launch)
    behind, typed = addresses(2)
    _start_background(ctl, sid, "pwsh", background(behind, tmp_path), behind)
    # the import replaces the line reader of ngterm's integration
    probe = "('LR' + \"${function:PSConsoleHostReadLine}\".Contains('__NgtermIntegration'))"
    assert_ok(ctl.request("session.type", sid, text=f"Import-Module PSReadLine -Force; Write-Output {probe}\n"))
    ctl.wait_text(sid, r"(?m)^LRFalse$", timeout=SHELL_START)
    wait_prompt(ctl, sid, "pwsh")
    _type_ping(ctl, sid, typed)
    assert running([behind]) == {behind}


@WINDOWS_SHELLS
@LIVE
@pytest.mark.covers("field:tree.session.foreground", "field:tree.session.foregroundShell")
def test_an_import_of_the_line_editor_keeps_a_later_program_in_the_background(launch, tmp_path):
    ctl, sid = _live_powershell(launch)
    behind, typed = addresses(2)
    assert_ok(ctl.request("session.type", sid, text="Import-Module PSReadLine -Force; 'IM' + 'PORTED'\n"))
    ctl.wait_text(sid, r"(?m)^IMPORTED$", timeout=SHELL_START)
    wait_prompt(ctl, sid, "pwsh")
    _start_background(ctl, sid, "pwsh", _no_new_window(behind, tmp_path), behind)
    _type_ping(ctl, sid, typed)
    assert running([behind]) == {behind}


@WINDOWS_SHELLS
@LIVE
@pytest.mark.covers("field:tree.session.foreground")
def test_a_shell_in_the_typed_program_does_not_take_its_foreground(launch, tmp_path):
    """As `ssh` to a host whose shell reports its prompts and its command lines too."""
    ctl, sid = _live_powershell(launch)
    program = tmp_path / "remote.py"
    marks = r"\x1b]133;D;0\x07\x1b]133;A\x07remote> \x1b]133;B\x07"
    program.write_text(
        "import sys, time\n"
        f'sys.stdout.write("{marks}\\x1b]133;C;cmdline_url=ls\\x07\\n{marks}ready")\n'
        "sys.stdout.flush()\n"
        "time.sleep(600)\n"
    )
    assert_ok(ctl.request("session.type", sid, text=f"& '{sys.executable}' '{program}'\n"))
    ctl.wait_text(sid, r"(?m)^remote> ready", timeout=SHELL_START)
    named = _named(ctl, sid)
    assert named and named[1:] == [str(program)], named


@WINDOWS_SHELLS
@pytest.mark.covers("behavior:restore.rerun-replays-captured-command")
@pytest.mark.parametrize(
    ("shell", "background"),
    [
        pytest.param("powershell", _hidden, id="powershell-hidden"),
        pytest.param("pwsh", _hidden, id="pwsh-hidden"),
        pytest.param("powershell", _no_new_window, id="powershell-no-new-window"),
        pytest.param("pwsh", _no_new_window, id="pwsh-no-new-window"),
        pytest.param("cmd", _minimized, id="cmd-minimized"),
        pytest.param("cmd", _start_b, id="cmd-start-b"),
        pytest.param("sh", _ampersand, id="git-bash"),
        pytest.param("sh", _nohup, id="git-bash-nohup"),
    ],
)
def test_a_rerun_starts_only_the_typed_program_again(launch, tmp_path, shell, background):
    path = None if shell == "sh" else windows_shell(shell)
    if path is None and shell != "sh":
        pytest.skip(f"no {shell} on this machine")
    ctl = launch(settings={"restoreMode": "rerun"}, pane_shell=path)
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    if shell == "sh":
        ctl.wait_text(sid, r"\$\s*\Z", timeout=SHELL_START)
    else:
        wait_prompt(ctl, sid, shell)
    behind, typed = addresses(2)
    _start_background(ctl, sid, shell, background(behind, tmp_path), behind)
    _type_ping(ctl, sid, typed)
    assert running([behind]) == {behind}
    gone = functools.partial(wait_until, lambda: not running([behind, typed]), timeout=TREE_END)
    ctl = launch.relaunch(ctl, between=gone)
    ctl.wait_mounted(sid, "left")
    _wait_typed(ctl, sid, typed)
    assert running([behind, typed]) == {typed}


@WINDOWS_SHELLS
@pytest.mark.covers("behavior:restore.rerun-replays-captured-command", "field:tree.session.foregroundShell")
@pytest.mark.parametrize(
    ("shell", "background"),
    [
        pytest.param("powershell", _no_new_window, id="powershell-no-new-window"),
        pytest.param("pwsh", _no_new_window, id="pwsh-no-new-window"),
        pytest.param("sh", _nohup, id="git-bash-nohup"),
    ],
)
def test_a_rerun_leaves_a_prompt_after_a_program_in_the_background(launch, tmp_path, shell, background):
    path = None if shell == "sh" else windows_shell(shell)
    if path is None and shell != "sh":
        pytest.skip(f"no {shell} on this machine")
    ctl = launch(settings={"restoreMode": "rerun"}, pane_shell=path)
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    prompt = functools.partial(ctl.wait_text, sid, r"\$\s*\Z", timeout=SHELL_START)
    if shell != "sh":
        prompt = functools.partial(wait_prompt, ctl, sid, shell)
    prompt()
    (behind,) = addresses(1)
    _start_background(ctl, sid, shell, background(behind, tmp_path), behind)
    gone = functools.partial(wait_until, lambda: not running([behind]), timeout=TREE_END)
    ctl = launch.relaunch(ctl, between=gone)
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.type", sid, text=_print_line(shell, "AFTERRELAUNCH")))
    ctl.wait_text(sid, r"(?m)^AFTERRELAUNCH$", timeout=SHELL_START)
    ctl.wait_tree(lambda tree: _at_prompt(find_session(tree, sid), shell))
    assert running([behind]) == set()
