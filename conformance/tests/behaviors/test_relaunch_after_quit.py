"""A launch right after the last window closes, as a user who quits and starts the app again at once meets it: the new
launch is the running app, with its window and its control socket, never a forward to the gone one. The app ends while
a page companion starts, so a child of the app can be between its fork and its exec at that moment. This is an
end-to-end smoke check of that path: the window of the race is short, so the reliable regression is
`immediate_exit_gives_the_name_up_while_a_forked_child_holds_the_connection` in `crates/ngterm-gpui/src/main_tests.rs`.
The SIGTERM quit is `test_relaunch.py`'s page companion case; the app menu's Quit is `test_quit_confirmation_ui.py`'s
relaunch case."""

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok, session_ids
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import DEFAULT_TIMEOUT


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


test_a_launch_right_after_the_last_window_closes_is_the_running_app_below_the_level = ported_ahead(
    test_a_launch_right_after_the_last_window_closes_is_the_running_app
)
