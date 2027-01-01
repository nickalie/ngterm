"""A launch right after the last window closes, as a user who quits and starts the app again at once meets it: the new
launch is the running app, with its window and its control socket, never a forward to the gone one. The app ends while
a page companion starts, so a child of the app can be between its fork and its exec at that moment. This is an
end-to-end smoke check of that path: the window of the race is short, so the reliable regression is
`immediate_exit_gives_the_name_up_while_a_forked_child_holds_the_connection` in `crates/ngterm-gpui/src/main_tests.rs`.
The SIGTERM quit is `test_relaunch.py`'s page companion case; the app menu's Quit is `test_quit_confirmation_ui.py`'s
relaunch case. The app also ends on SIGTERM while a program in a pane reports in a loop.
A state file that an app wrote but could not put in place before its end goes at the next launch."""

import os
import shlex
import sys
import time

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok, session_ids
from agterm_conformance.wait import DEFAULT_TIMEOUT, wait_until

# Sends titles, directories and progress states for as long as it runs; `argv[1]` is written once the first ones are out.
REPORTS_IN_A_LOOP = """import os, sys
block = b"".join(
    b"\\033]2;title %d\\007\\033]7;file://localhost/d%d\\007\\033]9;4;%d;5\\007" % (n, n, n % 2 + 1) for n in range(2000)
)
started = False
while True:
    left = memoryview(block)
    while left:
        left = left[os.write(1, left) :]
    if not started:
        started = True
        open(sys.argv[1], "w").close()
"""


def _open_windows(ctl):
    return [window for window in assert_ok(ctl.request("window.list"))["windows"] if window.get("open", True)]


@pytest.mark.since("0.45.0")
def test_a_launch_right_after_the_last_window_closes_is_the_running_app(launch):
    ctl = launch()
    old = ctl.instance
    (parent,) = session_ids(ctl.tree())
    ctl.wait_mounted(parent, "left")
    page_file = old.root / "starting.html"
    page_file.write_text("<!doctype html><title>Starting</title><p>a page that starts as the app ends</p>")
    assert_ok(ctl.request("session.companion.page", parent, html=str(page_file)))
    (window,) = _open_windows(ctl)

    assert_ok(ctl.request("window.close", window["id"]))
    clock.wait_process(old.process, DEFAULT_TIMEOUT)
    assert old.process.returncode == 0
    ctl = launch.relaunch(ctl)

    assert ctl.instance.process.poll() is None, "the new launch exited after it served"
    assert _open_windows(ctl), "the new launch has no open window"
    ctl.wait_mounted(session_ids(ctl.tree())[0], "left")


@pytest.mark.since("0.45.0")
@pytest.mark.requires("posix-command-line", reason="SIGTERM ends the app, and a POSIX shell line starts the program")
def test_the_app_ends_on_sigterm_while_a_program_reports_in_a_loop(launch):
    """The quit waits for no backlog of titles, directories and progress states, and the next launch is the running
    app."""
    ctl = launch()
    program = ctl.instance.root / "reports.py"
    program.write_text(REPORTS_IN_A_LOOP)
    started = ctl.instance.root / "reports-started"
    command = shlex.join([sys.executable, "-I", str(program), str(started)])
    assert_ok(ctl.request("session.new", command=command))
    wait_until(started.exists)

    ctl = launch.relaunch(ctl)

    assert _open_windows(ctl), "the new launch has no open window"


@pytest.mark.covers("behavior:restore.relaunch-keeps-layout")
def test_a_launch_deletes_the_state_file_that_a_dead_app_did_not_put_in_place(adapter, launch):
    if adapter.name != "rust":
        pytest.skip("upstream saves with Foundation's atomic write, which names its temporary files in its own way")
    ctl = launch()
    left = ctl.instance.state_dir / ".windows.json.1.7.tmp"

    def leave():
        left.write_text("{}", encoding="utf-8")
        an_hour_ago = time.time() - 3600
        os.utime(left, (an_hour_ago, an_hour_ago))

    ctl = launch.relaunch(ctl, between=leave)
    wait_until(lambda: not left.exists())
    assert _open_windows(ctl)
