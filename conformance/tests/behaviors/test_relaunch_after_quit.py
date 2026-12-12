"""A launch right after the app ends, as a user who quits and starts it again at once meets it: the new launch is the
running app, with its window and its control socket, never a forward to the gone one. Each app ends while a page
companion starts, so a child of the app may sit between its fork and its exec at that moment. The SIGTERM quit is
`test_relaunch.py`'s page companion case; the app menu's Quit is `test_quit_confirmation_ui.py`'s relaunch case."""

import pytest
from agterm_conformance import clock, llvm_profiles
from agterm_conformance.match import assert_ok, session_ids
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import DEFAULT_TIMEOUT


def _start_a_page(ctl):
    (parent,) = session_ids(ctl.tree())
    ctl.wait_mounted(parent, "left")
    page_file = ctl.instance.root / "starting.html"
    page_file.write_text("<!doctype html><title>Starting</title><p>a page that starts as the app ends</p>")
    assert_ok(ctl.request("session.companion.page", parent, html=str(page_file)))


def _open_windows(ctl):
    return [window for window in assert_ok(ctl.request("window.list"))["windows"] if window.get("open", True)]


def _assert_the_running_app(old, ctl):
    new = ctl.instance
    assert new.process.pid != old.process.pid
    assert new.socket == old.socket
    assert new.process.poll() is None, "the new launch exited after it served"
    assert _open_windows(ctl), "the new launch has no open window"
    ctl.wait_mounted(session_ids(ctl.tree())[0], "left")


def test_a_launch_right_after_a_kill_is_the_running_app(launch):
    ctl = launch()
    old = ctl.instance
    _start_a_page(ctl)

    old.process.kill()
    clock.wait_process(old.process, DEFAULT_TIMEOUT)
    llvm_profiles.record_lost(old.process.pid, old.process.args[0], "test: killed to relaunch at once")
    ctl = launch.relaunch(ctl)

    _assert_the_running_app(old, ctl)


@pytest.mark.since("0.45.0")
def test_a_launch_right_after_the_last_window_closes_is_the_running_app(launch):
    ctl = launch()
    old = ctl.instance
    _start_a_page(ctl)
    (window,) = _open_windows(ctl)

    assert_ok(ctl.request("window.close", window["id"]))
    clock.wait_process(old.process, DEFAULT_TIMEOUT)
    assert old.process.returncode == 0
    ctl = launch.relaunch(ctl)

    _assert_the_running_app(old, ctl)


test_a_launch_right_after_the_last_window_closes_is_the_running_app_below_the_level = ported_ahead(
    test_a_launch_right_after_the_last_window_closes_is_the_running_app
)
