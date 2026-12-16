"""The app menu's Quit while a program runs in a pane: what the alert tells, and what stays after Cancel and after Quit.
Without Live sessions, Quit ends the program. With them it continues, and the next launch shows it again."""

import random
import sys

import pytest
from agterm_conformance import adopted_process, clock
from agterm_conformance.match import assert_ok, session_ids
from agterm_conformance.wait import DEFAULT_TIMEOUT, wait_until

pytestmark = [
    pytest.mark.requires(
        "live-any-shell", reason="a Rust-only extension: these tests find the program by its command line"
    ),
    pytest.mark.skipif(sys.platform == "darwin", reason="the harness finds no process by its argument on macOS"),
]

TITLE = "Quit Ngterm?"
ENDS = "This closes 1 window and 1 session, ending all running shells."
STAYS = "This closes 1 window and 1 session."


def _start_program(ctl, sid):
    """A program in the pane that runs until something ends it, and its pid."""
    # a duration of its own names the process: no other one on this machine has it
    seconds = str(random.randrange(100_000_000, 999_999_999))
    line = f"ping -n {seconds} 127.0.0.1\n" if sys.platform == "win32" else f"sleep {seconds}\n"
    assert_ok(ctl.request("session.type", sid, text=line))
    (pid,) = wait_until(lambda: adopted_process.given(seconds))
    return pid


def _quit_asked(ui):
    ui.menu("ngterm", "Quit")
    return wait_until(lambda: TITLE in (tree := ui.tree_dump()) and tree, timeout=ui.timeout)


def _cancel(ui):
    ui.press("escape")
    wait_until(lambda: TITLE not in ui.tree_dump(), timeout=ui.timeout)


def _quit(ctl, ui):
    _quit_asked(ui)
    ui.press("return")
    clock.wait_process(ctl.instance.process, DEFAULT_TIMEOUT)


def _leader(ctl, sid):
    rows = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]["entries"]
    return next(
        (row.get("leaderPID") for row in rows if row.get("sessionID") == sid and row["observation"] == "running"), None
    )


def test_quit_tells_that_it_ends_the_program_and_only_quit_ends_it(launch, ui_for):
    ctl = launch()
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    program = _start_program(ctl, sid)
    ui = ui_for(ctl)

    tree = _quit_asked(ui)
    assert ENDS in tree, tree
    _cancel(ui)
    assert ctl.instance.process.poll() is None
    assert adopted_process.alive(program), "Cancel ended the program"

    _quit(ctl, ui)
    wait_until(lambda: not adopted_process.alive(program))


@pytest.mark.covers("behavior:restore.live-session-survives-relaunch")
def test_quit_with_live_sessions_leaves_the_program_for_the_next_launch(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live"})
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    shell = wait_until(lambda: _leader(ctl, sid))
    program = _start_program(ctl, sid)
    ui = ui_for(ctl)

    tree = _quit_asked(ui)
    assert STAYS in tree and "ending all running shells" not in tree, tree
    _cancel(ui)
    assert ctl.instance.process.poll() is None and adopted_process.alive(program)

    _quit(ctl, ui)
    assert adopted_process.alive(program), "Quit ended a program of a live session"
    ctl = launch.relaunch(ctl)
    assert session_ids(ctl.tree()) == [sid]
    ctl.wait_mounted(sid, "left")
    assert wait_until(lambda: _leader(ctl, sid)) == shell
    assert adopted_process.alive(program)
