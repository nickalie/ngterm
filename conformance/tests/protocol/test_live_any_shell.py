"""Live sessions in the host's own login shell: a Rust-only extension (capability `live-any-shell`).

Upstream wraps a pane in a live session only for a zsh or fish login shell; the Rust build also wraps bash (and PowerShell),
starting each with its shell integration. The reference skips these tests as unsupported; the Rust CI runs them
under zsh, bash and fish login shells, and its Windows job under PowerShell, with `--must-pass live-any-shell`.

The host picks the shell (the password database's), so every line typed here is valid in zsh, bash and fish alike. On
Windows the login shell is PowerShell (`ngterm-session`'s `windows_shell.rs`), which gets lines of its own."""

import ntpath
import os
import sys
import time
import uuid
from pathlib import Path

import pytest
from agterm_conformance.command_line import login_shell_print
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until

LIVE_ANY_SHELL = pytest.mark.requires(
    "live-any-shell",
    reason="a Rust-only extension: upstream wraps a pane in a live session only for a zsh or fish login shell",
)


WINDOWS = sys.platform == "win32"
# The line a `--wait` pane holds on once its command ended (Ghostty's `wait-after-command`).
HELD_PROMPT = r"Process exited\. Press any key to close the terminal\."
# A program that runs until interrupted, and its name in the pane's foreground. PowerShell's `sleep` is its own
# Start-Sleep, which starts no process.
LONG_COMMAND, LONG_PROGRAM = ("ping -n 600 127.0.0.1", "ping") if WINDOWS else ("sleep 600", "sleep")


def _marker():
    return f"LA{uuid.uuid4().hex[:8].upper()}"


def _print_line(marker, posix_variable=None, powershell_variable=None):
    """A line printing `marker` (then `|<the variable>|` when one is named) on a line of its own, typed in two halves so
    the echoed line never matches."""
    head, tail = marker[:4], marker[4:]
    if WINDOWS:
        variable = f" + '|' + ${powershell_variable} + '|'" if powershell_variable else ""
        return f"Write-Output ('{head}' + '{tail}'{variable})\n"
    if posix_variable:
        return f"printf '%s%s|%s|\\n' {head} {tail} \"${posix_variable}\"\n"
    return f"printf '%s%s\\n' {head} {tail}\n"


def _runs(foreground, program):
    """Whether the foreground argv is `program`'s: on Windows by its image's basename, any case, without `.exe`."""
    if not foreground:
        return False
    name = ntpath.basename(foreground[0]).lower().removesuffix(".exe") if WINDOWS else foreground[0]
    return name == program


def _daemon_row(ctl, sid, response=None):
    response = response or ctl.request(ctl.vocabulary.command("live.list"))
    rows = assert_ok(response)[ctl.vocabulary.result_key]["entries"]
    (row,) = [row for row in rows if row.get("sessionID") == sid and row["pane"] == "left"]
    return row


def _wait_observation(ctl, sid, running):
    """Until the left pane's daemon is observed running, or (`running` false) no longer is."""

    def observed(response):
        row = _daemon_row(ctl, sid, response)
        assert (row["observation"] == "running") == running, row
        return True

    ctl.wait_response(ctl.vocabulary.command("live.list"), None, observed)


@LIVE_ANY_SHELL
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "field:tree.session.cwd")
def test_a_live_pane_in_the_login_shell_reports_its_cwd_and_survives_the_relaunch(launch):
    ctl = launch(settings={"restoreMode": "live"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
    # The shell integration reports the directory through OSC 7, which the pane's cwd follows.
    directory = ctl.instance.root / "live-cwd"
    directory.mkdir()
    assert_ok(ctl.request("session.type", sid, text=f"cd '{directory}'\n"))
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("cwd") == str(directory))
    marker = _marker()
    assert_ok(ctl.request("session.type", sid, text=_print_line(marker)))
    ctl.wait_text(sid, rf"(?m)^{marker}$")
    before = _daemon_row(ctl, sid)

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)

    def same_daemon(response):
        rows = assert_ok(response)[ctl.vocabulary.result_key]["entries"]
        (row,) = [row for row in rows if row.get("sessionID") == sid]
        assert (row["daemon"], row["observation"]) == (before["daemon"], "running"), row
        return row

    ctl.wait_response(ctl.vocabulary.command("live.list"), None, same_daemon)
    # The same shell, still in its directory: its leader pid, its screen and its cwd came through the quit.
    assert _daemon_row(ctl, sid)["leaderPID"] == before["leaderPID"]
    ctl.wait_text(sid, rf"(?m)^{marker}$", all=True)
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("cwd") == str(directory))


@LIVE_ANY_SHELL
@pytest.mark.since("0.39.1")
@pytest.mark.covers("session.new")
def test_an_ended_live_command_closes_its_pane(launch):
    # A pane's own creation command ends the pane in every login shell, as outside Live (#840): no shell after it.
    ctl = launch(settings={"restoreMode": "live"})
    marker = _marker()
    command = (
        f"Write-Output ('{marker[:4]}' + '{marker[4:]}'); Start-Sleep -Seconds 1"
        if WINDOWS
        else f"printf '%s%s\\n' {marker[:4]} {marker[4:]}; sleep 1"
    )
    sid = assert_ok(ctl.request("session.new", command=command, wait=True))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, rf"(?m)^{marker}$")
    # held by --wait once the command and its daemon have ended
    _wait_observation(ctl, sid, running=False)
    # only the exit prompt proves the hold: the pane closes a moment after its daemon reads as ended
    ctl.wait_text(sid, HELD_PROMPT)
    assert sid in session_ids(ctl.tree())
    assert_ok(ctl.request("session.close", sid))
    closing = assert_ok(ctl.request("session.new", command=command))["id"]
    ctl.wait_tree(lambda tree: closing not in session_ids(tree))


@LIVE_ANY_SHELL
@pytest.mark.covers("session.restart", "session.type")
def test_an_interrupted_live_restart_command_leaves_the_login_shell_prompt(launch):
    ctl = launch(settings={"restoreMode": "live"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
    _wait_observation(ctl, sid, running=True)
    assert_ok(ctl.request("session.restart", sid, pane="left", command=LONG_COMMAND))

    def sleeping(tree):
        foreground = find_session(tree, sid).get("foreground") or []
        assert _runs(foreground, LONG_PROGRAM), foreground
        return True

    ctl.wait_tree(sleeping)
    if WINDOWS:
        # A Windows process gets the console's Ctrl+C only once its startup has joined it to the console, after the
        # process table already lists it: a Ctrl+C typed in between is lost. ping's first line proves it joined.
        ctl.wait_text(sid, r"127\.0\.0\.1")
    before = _daemon_row(ctl, sid)
    # Ctrl+C ends the command, not the pane: a restart's line goes on into the login shell (#773), where a pane's own
    # creation command now ends the pane (#840)
    assert_ok(ctl.request("session.type", sid, text="\x03"))
    ctl.wait_tree(lambda tree: not _runs(find_session(tree, sid).get("foreground"), LONG_PROGRAM))
    if WINDOWS:
        # the console drops what is typed before PowerShell's prompt is back from the Ctrl+C: the screen ends in it
        ctl.wait_text(sid, r"(?m)^PS [^\n]*>\s*\Z")
    marker = _marker()
    assert_ok(ctl.request("session.type", sid, text=_print_line(marker)))
    ctl.wait_text(sid, rf"(?m)^{marker}$")
    after = _daemon_row(ctl, sid)
    assert (after["daemon"], after["observation"]) == (before["daemon"], "running"), after


@LIVE_ANY_SHELL
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "config.reload")
def test_a_live_pane_keeps_the_configs_xdg_data_dirs(launch):
    # A ghostty config `env` entry reaches a Live pane's shell. Under fish its integration rides XDG_DATA_DIRS: the
    # session starts with the integration's root in front of the config's value, which the integration then removes
    # again, so fish sees the config's value with the integration active (#761); zsh and bash get it as it is.
    ctl = launch(settings={"restoreMode": "live"})
    config = ctl.instance.state_dir / "config" / "ghostty.conf"
    config.write_text(config.read_text() + "env = XDG_DATA_DIRS=/conf/share\n")
    assert assert_ok(ctl.request("config.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
    # the integration is active: the directory comes through OSC 7
    directory = ctl.instance.root / "xdg-cwd"
    directory.mkdir()
    assert_ok(ctl.request("session.type", sid, text=f"cd '{directory}'\n"))
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("cwd") == str(directory))
    _assert_the_configs_data_dirs(ctl, sid)
    before = _daemon_row(ctl, sid)

    # the same shell after a relaunch, its environment as it was
    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)

    def same_shell(response):
        rows = assert_ok(response)[ctl.vocabulary.result_key]["entries"]
        (row,) = [row for row in rows if row.get("sessionID") == sid]
        assert (row["daemon"], row["observation"], row["leaderPID"]) == (
            before["daemon"],
            "running",
            before["leaderPID"],
        ), row
        return row

    ctl.wait_response(ctl.vocabulary.command("live.list"), None, same_shell)
    _assert_the_configs_data_dirs(ctl, sid)


def _assert_the_configs_data_dirs(ctl, sid):
    """The pane's shell has the config's XDG_DATA_DIRS last (a login profile may put its own in front, as flatpak's
    does) and no shell-integration directory left in it."""
    marker = _marker()
    line = _print_line(marker, posix_variable="XDG_DATA_DIRS", powershell_variable="env:XDG_DATA_DIRS")
    assert_ok(ctl.request("session.type", sid, text=line))
    entries = ctl.wait_text(sid, rf"(?m)^{marker}\|([^|\n]*)\|$").group(1).split(":")
    assert entries[-1] == "/conf/share", entries
    assert not any(entry.rstrip("/").endswith("shell-integration") for entry in entries), entries


@LIVE_ANY_SHELL
@pytest.mark.covers("config.reload")
def test_a_config_reload_keeps_the_shell_of_a_live_pane(launch):
    ctl = launch(settings={"restoreMode": "live"})
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    _wait_observation(ctl, sid, running=True)
    before = _daemon_row(ctl, sid)
    config = ctl.instance.state_dir / "config" / "ghostty.conf"
    config.write_text(config.read_text() + "scrollback-limit = 4000000\n")
    assert assert_ok(ctl.request("config.reload")) == {"count": 0}
    marker = _marker()
    assert_ok(ctl.request("session.type", sid, text=login_shell_print(marker)))
    ctl.wait_text(sid, rf"(?m)^{marker}$")
    after = _daemon_row(ctl, sid)
    assert (after["daemon"], after["leaderPID"]) == (before["daemon"], before["leaderPID"])


@pytest.mark.requires("cmd-command-line", reason="only Windows runs the session server from a copy of its program")
@LIVE_ANY_SHELL
def test_a_new_session_server_removes_the_copies_that_no_server_runs(launch):
    ctl = launch()
    images = Path(ctl.instance.live_dir) / "run"
    unused = images / "1-1-1"
    unfinished, recent = images / ".unfinished", images / ".recent"
    for image in (unused, unfinished, recent):
        (image / "bin").mkdir(parents=True)
        (image / "bin" / "ngterm-session.exe").write_bytes(b"an old copy")
    two_minutes_ago = time.time() - 120
    os.utime(unfinished, (two_minutes_ago, two_minutes_ago))
    assert_ok(ctl.request("restore.mode", mode="live"))

    ctl = launch.relaunch(ctl)
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    wait_until(lambda: not unused.exists() and not unfinished.exists())
    _wait_observation(ctl, sid, running=True)
    assert recent.is_dir(), "a copy that another start can still write was removed"


def _colors(ctl, config, original, background, foreground):
    config.write_text(original + f"background = {background}\nforeground = {foreground}\n", encoding="utf-8")
    assert assert_ok(ctl.request("config.reload")) == {"count": 0}


def _recording_session(ctl):
    program = RecordingProgram(ctl, None)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    ctl.wait_mounted(sid, "left")
    return program


def _ask_for_scheme_reports(program):
    program.write("\x1b[?2031h\x1b[?996n")
    program.wait_received(rb"\x1b\[\?997;[12]n")


def _wait_reload_report(program):
    """The report of the reload, after the answer that `_ask_for_scheme_reports` read."""
    program.wait_received(rb"\x1b\[\?997;[12]n.*\x1b\[\?997;[12]n")


@LIVE_ANY_SHELL
@pytest.mark.covers("config.reload")
def test_a_running_live_program_hears_of_a_reload_that_changes_nothing(launch):
    ctl = launch(settings={"restoreMode": "live"})
    program = _recording_session(ctl)
    _ask_for_scheme_reports(program)
    assert assert_ok(ctl.request("config.reload")) == {"count": 0}
    _wait_reload_report(program)


@LIVE_ANY_SHELL
@pytest.mark.requires(
    "osc-answers", reason="the program reads its colors as OSC answers, which Windows' pseudoconsole drops"
)
@pytest.mark.covers("config.reload")
def test_a_running_live_program_hears_of_a_config_reload_and_reads_the_new_colors(launch):
    ctl = launch(settings={"restoreMode": "live"})
    config = ctl.instance.state_dir / "config" / "ghostty.conf"
    original = config.read_text(encoding="utf-8")
    _colors(ctl, config, original, "#12569a", "#c0ffee")
    program = _recording_session(ctl)
    program.write("\x1b]10;?\x1b\\\x1b]11;?\x1b\\")
    program.wait_received(rb"\x1b\]11;rgb:1212/5656/9a9a")
    program.wait_received(rb"\x1b\]10;rgb:c0c0/ffff/eeee")

    # the report says that the reload reached the session server, so the next query reads the new colors
    _ask_for_scheme_reports(program)
    _colors(ctl, config, original, "#fedcba", "#010203")
    _wait_reload_report(program)
    program.write("\x1b]10;?\x1b\\\x1b]11;?\x1b\\")
    program.wait_received(rb"\x1b\]11;rgb:fefe/dcdc/baba")
    program.wait_received(rb"\x1b\]10;rgb:0101/0202/0303")


STUBBORN = r"""
import os, signal, sys, time

signal.signal(signal.SIGHUP, signal.SIG_IGN)
signal.signal(signal.SIGTERM, signal.SIG_IGN)
with open(sys.argv[1], "w") as file:
    file.write(str(os.getpid()))
time.sleep(600)
"""


@LIVE_ANY_SHELL
@pytest.mark.requires("posix-command-line", reason="the program ignores POSIX signals, which Windows lacks")
@pytest.mark.covers("session.restart", "field:result.restart")
def test_a_restart_ends_a_program_that_ignores_the_hangup_of_its_shell(launch):
    ctl = launch(settings={"restoreMode": "live"})
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    old = wait_until(lambda: _daemon_row(ctl, sid).get("leaderPID"))
    script, pid_file = ctl.instance.root / "stubborn.py", ctl.instance.root / "stubborn.pid"
    script.write_text(STUBBORN)
    assert_ok(ctl.request("session.type", sid, text=f"'{sys.executable}' -I '{script}' '{pid_file}'; :\n"))
    pid = int(wait_until(lambda: pid_file.exists() and pid_file.read_text()))

    receipt = assert_ok(ctl.request("session.restart", sid, pane="left", command=LONG_COMMAND))["restart"]

    assert receipt["oldPid"] == old != receipt["newPid"]
    with pytest.raises(ProcessLookupError):
        os.kill(pid, 0)
    ctl.wait_tree(lambda tree: _runs(find_session(tree, sid).get("foreground"), LONG_PROGRAM))
