"""The background jobs of a pane's shell go on after a restart and a close of the pane, as after the end of a terminal:
only the shell and the foreground program end. A restart also ends a foreground program that ignores the hangup, before
the new shell starts. A pane outside Live keeps the rule of a close, also when the app quits. The jobs are `nohup` and
`disown`ed ones, because a shell can hang up its other jobs itself. The lines are valid in zsh, bash and fish. On
Windows the pane's Job object ends every program of the pane."""

import os
import shlex
import signal
from pathlib import Path

import pytest
from agterm_conformance import process_tree
from agterm_conformance.match import assert_ok, session_ids
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="Windows has no background jobs that outlive their terminal"),
]
LIVE_IN_ANY_SHELL = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
NO_TERMINAL = "</dev/null >/dev/null 2>&1"


class Program:
    """A long `sleep` that wrote its pid first, known by its pid and start time."""

    def __init__(self, directory: Path, name: str) -> None:
        self.name = name
        self.pid_file = directory / f"{name}.pid"
        self.pid = 0
        self.started = ""

    def line(self, prelude: str = "") -> str:
        written = shlex.quote(os.fspath(self.pid_file))
        part = shlex.quote(f"{self.pid_file}.part")
        return f"sh -c {shlex.quote(f'{prelude}echo $$ >{part}; mv {part} {written}; exec sleep 600')}"

    def wait_started(self) -> None:
        wait_until(self.pid_file.exists)
        assert self._identified(), f"{self.name}: no process {self.pid}"

    def _identified(self) -> bool:
        self.pid = int(self.pid_file.read_text(encoding="utf-8"))
        found = process_tree.identity(self.pid)
        self.started = found[0] if found else ""
        return bool(found)

    def alive(self) -> bool:
        found = process_tree.identity(self.pid) if self.started else None
        return bool(found) and found[0] == self.started

    def end(self) -> None:
        if not self.started and self.pid_file.exists():
            self._identified()
        if self.alive():
            os.kill(self.pid, signal.SIGKILL)


@pytest.fixture
def programs(tmp_path: Path):
    """The `nohup` job, the `disown`ed job and the foreground program; each one that survived is killed at the end."""
    made = [Program(tmp_path, name) for name in ("nohup", "disowned", "foreground")]
    try:
        yield made
    finally:
        for program in made:
            program.end()


def _started(launch, programs, mode="live"):
    """A session whose shell has the two background jobs and the foreground program, which ignores the hangup."""
    ctl = launch(settings={"restoreMode": mode})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    nohup, disowned, foreground = programs
    for line in (
        f"nohup {nohup.line()} {NO_TERMINAL} &",
        f"{disowned.line()} {NO_TERMINAL} & disown",
        foreground.line("trap '' HUP; "),
    ):
        assert_ok(ctl.request("session.type", sid, text=f"{line}\n"))
    for program in programs:
        program.wait_started()
    return ctl, sid


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("cli:session restart", "session.restart")
def test_a_restart_ends_the_foreground_program_and_no_background_job(launch, cli, programs, tmp_path):
    ctl, sid = _started(launch, programs)
    nohup, disowned, foreground = programs
    seen = tmp_path / "seen"
    look = (
        f"if kill -0 {foreground.pid} 2>/dev/null; then echo runs; else echo gone; fi >{shlex.quote(f'{seen}.part')}; "
        f"mv {shlex.quote(f'{seen}.part')} {shlex.quote(os.fspath(seen))}"
    )

    restarted = cli.on(ctl.instance)(
        "session", "restart", "--pane", "left", "--target", sid, "--command", f"sh -c {shlex.quote(look)}"
    )

    assert restarted.returncode == 0, restarted
    wait_until(seen.exists)
    assert seen.read_text(encoding="utf-8") == "gone\n", "the new shell met the old foreground program"
    assert [program.name for program in (nohup, disowned) if not program.alive()] == []


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.close")
def test_a_close_leaves_what_ignores_the_hangup_and_every_background_job(launch, programs):
    ctl, sid = _started(launch, programs)
    live_list = ctl.vocabulary.command("live.list")

    def rows(response) -> list:
        return assert_ok(response)[ctl.vocabulary.result_key]["entries"]

    [daemon] = [row["daemon"] for row in rows(ctl.request(live_list)) if row.get("sessionID") == sid]

    assert_ok(ctl.request("session.close", sid))

    assert sid not in session_ids(ctl.tree())
    # by the name of its daemon: a daemon that outlived the close has no session any more
    ctl.wait_response(live_list, None, lambda response: all(row["daemon"] != daemon for row in rows(response)))
    assert [program.name for program in programs if not program.alive()] == []


@pytest.mark.parametrize("end", ["close", "quit"])
@pytest.mark.covers("session.close")
def test_the_end_of_a_pane_outside_live_leaves_the_same_programs(launch, programs, end):
    ctl, sid = _started(launch, programs, mode="none")
    shell = process_tree.parent(programs[0].pid)
    started = process_tree.identity(shell)[0]

    def shell_ended() -> bool:
        found = process_tree.identity(shell)
        return not found or found[0] != started

    def check() -> None:
        wait_until(shell_ended)
        assert [program.name for program in programs if not program.alive()] == []

    if end == "quit":
        launch.relaunch(ctl, between=check, user_quit=True)
    else:
        assert_ok(ctl.request("session.close", sid))
        check()
