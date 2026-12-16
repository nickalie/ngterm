"""The banner that a notification shows on the desktop, and what a click on it does (upstream's
`NotificationManager`). On Linux the instance's own session bus has a notification server of the test's
(`notification_server`). On Windows the test reads the app's toasts from the notification center."""

import json
import sys

import pytest
from agterm_conformance import clock
from agterm_conformance.match import active_session_id, assert_absent, assert_ok, find_session, session_ids
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until

LINUX = pytest.mark.skipif(not sys.platform.startswith("linux"), reason="a D-Bus notification server")
WINDOWS = pytest.mark.skipif(sys.platform != "win32", reason="the Windows notification center")


@pytest.fixture
def desktop(ctl):
    from agterm_conformance.notification_server import NotificationServer

    with NotificationServer(ctl.instance) as server:
        yield server


@pytest.fixture
def background(ctl):
    """A session behind the selected one: `(selected, background)`."""
    (selected, *_) = session_ids(ctl.tree())
    sid = assert_ok(ctl.request("session.new", name="Builder"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.select", selected))
    yield selected, sid
    ctl.request("session.close", sid)


def _selected(ctl, sid):
    ctl.wait_tree(lambda tree: active_session_id(tree) == sid)


@LINUX
@pytest.mark.covers("notify", "field:tree.session.unseen")
def test_a_click_on_a_banner_shows_its_session(ctl, desktop, background):
    selected, sid = background
    assert_ok(ctl.request("notify", sid, title="Build", body="tests passed"))
    banner = desktop.wait_banner("tests passed")
    assert (banner.app, banner.title, banner.replaces) == ("ngterm", "Build", 0)
    assert banner.hints["desktop-entry"] == ctl.instance.app_id
    assert active_session_id(ctl.tree()) == selected
    desktop.click(banner)
    _selected(ctl, sid)
    ctl.wait_tree(lambda tree: "unseen" not in find_session(tree, sid))


@LINUX
@pytest.mark.covers("session.split", "event:notify", "field:tree.session.splitFocused")
def test_a_click_on_the_banner_of_a_program_focuses_its_pane(ctl, ui, desktop, background):
    """The program's own notification (OSC 777) comes from the split pane, and the main pane had the keys."""
    _, sid = background
    program = RecordingProgram(ctl, ui)
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    assert_ok(ctl.request("session.type", sid, pane="right", text=f"{program.command}\n"))
    assert_ok(ctl.request("session.focus", sid, pane="left"))
    ctl.wait_tree(lambda tree: not find_session(tree, sid).get("splitFocused"))
    program.write("\x1b]777;notify;Deploy;done in the split\x07")
    banner = desktop.wait_banner("done in the split")
    assert banner.title == "Deploy"
    desktop.click(banner)
    _selected(ctl, sid)
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("splitFocused") is True)


@LINUX
@pytest.mark.covers("notify", "session.select")
def test_a_newer_note_takes_the_place_of_a_banner_and_a_visit_withdraws_it(ctl, desktop, background):
    _, sid = background
    assert_ok(ctl.request("notify", sid, body="first note"))
    first = desktop.wait_banner("first note")
    assert first.title == "Builder"
    assert_ok(ctl.request("notify", sid, body="second note"))
    second = desktop.wait_banner("second note")
    assert (second.id, second.replaces) == (first.id, first.id)
    assert desktop.withdrawn == []
    assert_ok(ctl.request("session.select", sid))
    desktop.wait_withdrawn(second)


# The notification center's toasts of one app, oldest last: tag, group and the texts of each.
TOASTS = r"""
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
$toasts = [Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory($env:TOAST_APP_ID)
$read = foreach ($toast in $toasts) {
    @{ tag = $toast.Tag; group = $toast.Group
       texts = @($toast.Content.GetElementsByTagName('text') | ForEach-Object { $_.InnerText }) }
}
ConvertTo-Json -Compress -Depth 4 @($read)
"""


def _toasts(app_id):
    import os

    read = clock.run(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", TOASTS], 60,
        env={**os.environ, "TOAST_APP_ID": app_id}, capture_output=True, encoding="utf-8",
    )  # fmt: skip
    assert read.returncode == 0, read.stderr
    return [toast["texts"] for toast in json.loads(read.stdout or "[]") if toast]


# No test clicks a toast: Windows raises `Activated` for a click in its own shell only, which draws the toast outside the
# app's windows, and a Windows Server runner shows no banner to click.
@WINDOWS
@pytest.mark.covers("notify", "session.select")
def test_a_notification_is_a_toast_until_a_visit_withdraws_it(ctl, background):
    _, sid = background

    def toasts(expected):
        def read():
            found = _toasts(ctl.instance.app_id)
            assert found == expected, f"the notification center has {found}"
            return True

        read.__qualname__ = f"the toasts {expected}"
        wait_until(read, timeout=60.0)

    assert_ok(ctl.request("notify", sid, title="Build", body="tests passed"))
    toasts([["Build", "tests passed"]])
    assert_ok(ctl.request("notify", sid, title="Build", body="deployed"))
    toasts([["Build", "deployed"]])
    assert_ok(ctl.request("session.select", sid))
    toasts([])
    ctl.wait_tree(lambda tree: assert_absent(find_session(tree, sid), "unseen") is None)
