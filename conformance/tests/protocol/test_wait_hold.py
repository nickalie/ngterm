"""A `--wait` pane keeps its exit hold through a change of its colors during the run (upstream #1083, `exitConfig`):
a theme, a background or a config reload replaces the surface's config upstream, and the hold is part of it.
A pane that waits gives no input to a job that its program left."""

import contextlib
import os
import re
import shlex
import signal
import sys
import time
import uuid

import pytest
from agterm_conformance import clock
from agterm_conformance.command_line import CommandLines
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.wait import wait_until

pytestmark = pytest.mark.since("0.44.1")

WINDOWS = sys.platform == "win32"
HELD_PROMPT = r"Process exited\. Press any key to close the terminal\."
THEME = "Nord"
BACKGROUND = "#203040"


def _gated_command(marker, gate, lines=None):
    """Print `marker` (split, so only the output matches), wait for the `gate` file, then fail.

    Without `lines` the line runs in a Live pane's login shell (PowerShell on Windows); with them, in the build's
    command-line dialect. The program runs past the abnormal-exit runtime first: outside Live a quicker failing end is
    a failure to launch.
    """
    head, tail = marker[:4], marker[4:]
    if lines is not None and lines.cmd:
        wait = "ping -n 2 127.0.0.1 > nul"
        return (
            # cmd prints a blank before the `&` too
            f"echo {head}^{tail}& {wait} & "
            f"for /l %i in (0,0,1) do @if exist {lines.quote(gate)} (exit 3) else {wait}"
        )
    if lines is None and WINDOWS:
        return (
            f"Write-Output ('{head}' + '{tail}'); Start-Sleep -Seconds 1; "
            f"while (-not (Test-Path -LiteralPath '{gate}')) {{ Start-Sleep -Milliseconds 100 }}; exit 3"
        )
    # through sh: a Live pane runs its command in the login shell, which may not read POSIX loops
    script = f'printf "%s%s\\n" {head} {tail}; sleep 1; while [ ! -e "{gate}" ]; do sleep 0.1; done; exit 3'
    return f"sh -c '{script}'"


def _change_colors(ctl, sid):
    assert_ok(ctl.request("theme.set", name=THEME))
    assert_ok(ctl.request("session.background", sid, mode="color", color=BACKGROUND))
    assert_ok(ctl.request("config.reload"))


def _gate(ctl):
    marker = f"WH{uuid.uuid4().hex[:8].upper()}"
    return marker, ctl.instance.root / f"gate-{marker}"


LIVE = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)

# The reads after a Live pane's command ended, up to its exit hold, refused on the reference: seen in reference-macos
# run 48898555932, where test_a_wait_pane_holds_on_the_exit_prompt_after_its_colors_change[live] read it once.
ENDED_LEADER_READ_REFUSED = pytest.mark.upstream_bug(
    "ended-leader-daemon-read-refused",
    reason="upstream's ControlServer+PaneLead.swift coveredText answers 'failed to read surface buffer' when "
    "client.screen fails for a pane with a lead role, a leader included, and forgets the role only in onExitHeld "
    "(remotePaneStopped), which GhosttyCallbacks.swift queues with DispatchQueue.main.async after the daemon ended",
)


@pytest.mark.parametrize("restore_mode", [pytest.param("live", marks=[LIVE, ENDED_LEADER_READ_REFUSED]), "none"])
@pytest.mark.covers("session.new", "theme.set", "session.background", "config.reload")
def test_a_wait_pane_holds_on_the_exit_prompt_after_its_colors_change(launch, adapter, restore_mode):
    lines = None if restore_mode == "live" else CommandLines.of(adapter, "a pane's command outside Live")
    ctl = launch(settings={"restoreMode": restore_mode})
    marker, gate = _gate(ctl)
    sid = assert_ok(ctl.request("session.new", command=_gated_command(marker, gate, lines), wait=True))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, rf"(?m)^{marker}$", all=True)
    _change_colors(ctl, sid)
    gate.touch()
    ctl.wait_text(sid, HELD_PROMPT, all=True)
    text = assert_ok(ctl.request("session.text", sid, all=True))["text"]
    assert "failed to launch" not in text, text
    assert sid in session_ids(ctl.tree())


@LIVE
@pytest.mark.covers("session.new", "session.text")
@ENDED_LEADER_READ_REFUSED
def test_a_live_wait_pane_whose_command_ends_at_once_reads_its_text_from_the_mount_on(launch):
    """Every read from the mount to the exit prompt answers: the pane's daemon ends before the pane holds."""
    ctl = launch(settings={"restoreMode": "live"})
    marker = f"WH{uuid.uuid4().hex[:8].upper()}"
    head, tail = marker[:4], marker[4:]
    if WINDOWS:
        command = f"Write-Output ('{head}' + '{tail}'); exit 3"
    else:
        command = f"sh -c 'printf \"%s%s\\n\" {head} {tail}; exit 3'"
    sid = assert_ok(ctl.request("session.new", command=command, wait=True))["id"]
    ctl.wait_mounted(sid, "left")
    deadline = clock.monotonic() + 10
    reads = 0
    # no pause between reads, unlike ctl.wait_text: the window between the daemon's end and the hold is short
    while True:
        text = assert_ok(ctl.request("session.text", sid, all=True))["text"]
        reads += 1
        if re.search(HELD_PROMPT, text):
            break
        assert clock.monotonic() < deadline, f"no exit prompt after {reads} reads: {text!r}"
    assert re.search(rf"(?m)^{marker}$", text), text
    assert "failed to launch" not in text, text


@pytest.mark.covers("session.overlay.open", "theme.set", "session.background", "config.reload")
def test_a_wait_overlay_holds_on_the_exit_prompt_after_its_colors_change(launch, adapter):
    lines = CommandLines.of(adapter, "the overlay's program")
    ctl = launch()
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    marker, gate = _gate(ctl)
    opened = ctl.request("session.overlay.open", sid, command=_gated_command(marker, gate, lines), wait=True)
    assert assert_ok(opened)["id"] == sid

    def showing(needle):
        def accept(response):
            # `overlay not realized` is the moment between the open and the overlay's terminal coming up.
            return response.ok and needle in response.result["text"]

        accept.__qualname__ = f"overlay text containing {needle!r}"
        return accept

    ctl.wait_response("session.overlay.text", sid, showing(marker), all=True)
    _change_colors(ctl, sid)
    gate.touch()
    text = ctl.wait_response("session.overlay.text", sid, showing("Process exited."), all=True).result["text"]
    assert "Press any key to close the terminal." in text, text
    assert "failed to launch" not in text, text
    assert find_session(ctl.tree(), sid)["overlay"] is True


@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="macOS revokes the terminal of an ended program")
@pytest.mark.requires("posix-command-line", reason="the program is a script of a POSIX shell")
@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.new", "session.type", "session.paste.text")
def test_a_job_that_an_ended_program_left_reads_no_more_input(launch, tmp_path):
    """Ghostty's `Exec.queueWrite` drops a write after the program's end, also if a job still reads the terminal."""
    # a live session closes its terminal at the program's end, which ends the job
    ctl = launch(settings={"restoreMode": "none"})
    _, gate = _gate(ctl)
    got, job, program = tmp_path / "got", tmp_path / "job", tmp_path / "program.sh"
    program.write_text(
        f"""stty raw -echo
trap '' HUP
exec 3<&0
cat <&3 >{shlex.quote(str(got))} &
echo $! >{shlex.quote(str(job))}
while [ ! -e {shlex.quote(str(gate))} ]; do sleep 0.1; done
"""
    )
    sid = assert_ok(ctl.request("session.new", command=f"sh {shlex.quote(str(program))}", wait=True))["id"]
    ctl.wait_mounted(sid, "left")
    pid = int(wait_until(lambda: job.exists() and job.read_text().strip()))
    try:
        assert_ok(ctl.request("session.type", sid, text="before"))
        wait_until(lambda: got.read_text() == "before")
        gate.touch()
        ctl.wait_text(sid, HELD_PROMPT, all=True)
        assert_ok(ctl.request("session.type", sid, text="typed"))
        assert_ok(ctl.request("session.paste.text", sid, text="pasted"))
        time.sleep(0.5)
        # fails if the job is gone, which would read nothing in any build
        os.kill(pid, 0)
        assert got.read_text() == "before"
    finally:
        with contextlib.suppress(ProcessLookupError):
            os.kill(pid, signal.SIGKILL)
