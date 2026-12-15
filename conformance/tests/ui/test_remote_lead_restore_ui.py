"""A row attached from another machine (`live attach`) and a remote window's row that led come back leading after a
quit and relaunch when the origin's own pane filled the lead and nobody used it there; one a person used at the
origin's window stays covered. A remote window the user opens again claims its rows' lead, used or not ("A remote
window's claim wins"). A relaunched row that followed does not claim the lead. Closing a remote window or a session ends
its panes' waits to reconnect (#1082: upstream's `AppStore+AttachedRestore`, `RemoteCatalogMirror`,
`WindowLibrary+Remote` and `ZmxLead`)."""

import time
import uuid

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok, find_session, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import HEADLESS_ORIGIN, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.44.1"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
]

OVER_SSH = 30.0
# The remote window's first snapshot comes after an ssh `version` probe and an ssh catalog stream.
CONNECT = 60.0
# A reconnect that failed a few times while the origin did not answer waits up to 8 s before its next try.
BACK = 3 * OVER_SSH
# How long a lead that must not move, or an attach that must not come, is watched.
SETTLE = 5.0
QUIET = 25.0
LIVE_VIEWER = {"restoreMode": "live"}
DESKTOP_ORIGIN = pytest.mark.parametrize("remote_origin", ["instance"], indirect=True)
# Only a desktop origin has a window where a person uses the pane.
ORIGIN_USES = pytest.mark.parametrize(
    ("remote_origin", "used"),
    [
        pytest.param("instance", False, id="unused-instance"),
        pytest.param("instance", True, id="used-instance"),
        pytest.param("headless", False, id="unused-headless", marks=HEADLESS_ORIGIN.marks),
    ],
    indirect=["remote_origin"],
)


def _surface(tree, sid):
    return next((s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "left"), None) or {}


def _tree(ctl, window=None):
    return assert_ok(ctl.request("tree", window=window)) if window else ctl.tree()


def _lead(ctl, sid, window=None):
    return _surface(_tree(ctl, window), sid).get("lead")


def _wait_lead(ctl, sid, role, window=None):
    wait_until(lambda: _lead(ctl, sid, window) == role, timeout=OVER_SSH)


def _settled_role(ctl, sid, window=None):
    """The role the pane's attach reports once it is attached, held for SETTLE."""

    def role():
        surface = _surface(_tree(ctl, window), sid)
        attached = "reconnect" not in surface and not surface.get("attachEnded")
        return surface.get("lead") if attached and surface.get("lead") in ("leader", "follower") else None

    first = wait_until(role, timeout=BACK)
    deadline = clock.monotonic() + SETTLE
    while clock.monotonic() < deadline:
        assert role() in (first, None), f"the role moved from {first}"
        time.sleep(0.25)
    return first


def _origin_session(origin):
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    return sid


def _rows_of(tree, origin_sid):
    return [node for node in sessions(tree) if (node.get("remoteSessionID") or "").lower() == origin_sid.lower()]


def _use_on_the_origin(ui_for, origin, sid):
    """A person at the origin's window types into its pane."""
    assert_ok(origin.request("session.select", sid))
    ui = ui_for(origin)
    marker = f"used{uuid.uuid4().hex[:6]}"
    ui.type_text(f"echo {marker}")
    ui.press("return")
    origin.wait_text(sid, marker)


def _filled(ui_for, origin, sid, used):
    """While the viewer's pane is away: the origin's own pane fills the lead, and a person there types if `used`."""

    def fill():
        _wait_lead(origin, sid, "leader")
        if used:
            _use_on_the_origin(ui_for, origin, sid)

    return fill


def _attached_row(remote_origin, viewer, origin, sid):
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    _wait_lead(viewer, local, "leader")
    _wait_lead(origin, sid, "follower")
    return local


def _expect(viewer, origin, row, sid, leads, window=None):
    role = _settled_role(viewer, row, window)
    if leads:
        assert role == "leader", role
        _wait_lead(origin, sid, "follower")
    else:
        assert role == "follower", role
        assert _lead(origin, sid) == "leader"


@ORIGIN_USES
@pytest.mark.covers("live.attach", "behavior:restore.live-session-survives-relaunch")
def test_an_attached_row_that_led_takes_back_its_lead_after_a_relaunch_unless_the_origin_used_it(
    remote_origin, launch, ui_for, used
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    viewer = launch(path_prefix=remote_origin.viewer_path, settings=LIVE_VIEWER)
    try:
        _attached_row(remote_origin, viewer, origin, sid)
        viewer = launch.relaunch(viewer, between=_filled(ui_for, origin, sid, used))
        row = wait_until(lambda: (_rows_of(viewer.tree(), sid) or [None])[0], timeout=OVER_SSH)["id"]
        viewer.wait_mounted(row, "left", timeout=OVER_SSH)
        _expect(viewer, origin, row, sid, leads=not used)
    finally:
        origin.request("session.close", sid)


@DESKTOP_ORIGIN
@pytest.mark.covers("live.attach", "session.lead", "behavior:restore.live-session-survives-relaunch")
def test_a_relaunched_attached_row_that_followed_does_not_claim_the_lead(remote_origin, launch):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    viewer = launch(path_prefix=remote_origin.viewer_path, settings=LIVE_VIEWER)
    try:
        local = _attached_row(remote_origin, viewer, origin, sid)
        assert_ok(origin.request("session.lead", sid))
        _wait_lead(origin, sid, "leader")
        _wait_lead(viewer, local, "follower")
        viewer = launch.relaunch(viewer)
        row = wait_until(lambda: (_rows_of(viewer.tree(), sid) or [None])[0], timeout=OVER_SSH)["id"]
        viewer.wait_mounted(row, "left", timeout=OVER_SSH)
        _expect(viewer, origin, row, sid, leads=False)
    finally:
        origin.request("session.close", sid)


def _window_node(viewer, window):
    return next((node for node in assert_ok(viewer.request("window.list"))["windows"] if node["id"] == window), {})


def _window_row(viewer, window, sid):
    return next((node for node in sessions(_tree(viewer, window)) if node["id"].lower() == sid.lower()), None)


def _remote_window(remote_origin, viewer, sid):
    """The viewer's remote window of the origin, connected, with `sid`'s row selected."""
    window = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=remote_origin.host))["id"]
    wait_until(lambda: (_window_node(viewer, window).get("remote") or {}).get("state") == "connected", timeout=CONNECT)
    wait_until(lambda: _window_row(viewer, window, sid), timeout=CONNECT)
    assert_ok(viewer.request("session.select", sid, window=window))
    return window


def _remote_window_leading(remote_origin, viewer, origin, sid):
    window = _remote_window(remote_origin, viewer, sid)
    # the window the user just opened claims its first rows' leads on a desktop origin only (upstream's `openClaim`)
    if remote_origin.kind == "headless":
        assert _settled_role(viewer, sid, window) == "follower"
        assert_ok(viewer.request("session.lead", sid, window=window))
    assert _settled_role(viewer, sid, window) == "leader"
    _wait_lead(origin, sid, "follower")
    return window


@ORIGIN_USES
@pytest.mark.covers("window.remote.open", "behavior:restore.live-session-survives-relaunch")
def test_a_remote_window_row_that_led_takes_back_its_lead_after_a_relaunch_unless_the_origin_used_it(
    remote_origin, launch, ui_for, used
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    viewer = launch(path_prefix=remote_origin.viewer_path, settings=LIVE_VIEWER)
    try:
        window = _remote_window_leading(remote_origin, viewer, origin, sid)
        viewer = launch.relaunch(viewer, between=_filled(ui_for, origin, sid, used))
        wait_until(lambda: _window_row(viewer, window, sid), timeout=CONNECT)
        _expect(viewer, origin, sid, sid, leads=not used, window=window)
    finally:
        origin.request("session.close", sid)


@DESKTOP_ORIGIN
@pytest.mark.parametrize("reopen", ["open-again", "select"])
@pytest.mark.parametrize("used", [False, True], ids=["unused", "used"])
@pytest.mark.covers("window.remote.open", "window.close", "window.select")
def test_a_remote_window_the_user_opens_again_claims_its_rows_lead_even_when_the_origin_used_it(
    remote_origin, launch, ui_for, used, reopen
):
    """Upstream's `WindowLibrary.loadStore` arms the open claim for a reopen that is not a launch restore, and the
    mirror's claim wins over the lead the window saved."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    viewer = launch(path_prefix=remote_origin.viewer_path, settings=LIVE_VIEWER)
    try:
        window = _remote_window_leading(remote_origin, viewer, origin, sid)
        assert_ok(viewer.request("window.new", name="kept open"))
        assert_ok(viewer.request("window.close", window))
        wait_until(lambda: not _window_node(viewer, window).get("open"))
        _filled(ui_for, origin, sid, used)()
        if reopen == "select":
            assert_ok(ssh_bound_request(viewer, "window.select", window))
        else:
            again = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=remote_origin.host))["id"]
            assert again == window
        wait_until(lambda: _window_row(viewer, window, sid), timeout=CONNECT)
        _expect(viewer, origin, sid, sid, leads=True, window=window)
    finally:
        origin.request("session.close", sid)


# The attach program's word in the remote command: `attach` (upstream's `zmx attach`, or ngterm's with no clipboard
# bridge), or ngterm's `attach-bridge` when it bridges the clipboard.
ATTACH_WORDS = ("'attach'", "'attach-bridge'")


def _attaches(remote_origin):
    """How many pane attaches the viewer's ssh ran."""
    calls = remote_origin.client.calls
    lines = calls.read_text().splitlines() if calls.exists() else []
    return sum(any(word in line for word in ATTACH_WORDS) for line in lines)


@DESKTOP_ORIGIN
@pytest.mark.parametrize("ended", [False, True], ids=["kept", "ended"])
@pytest.mark.parametrize("pane_of", ["remote-window", "attached-row"])
@pytest.mark.covers("window.remote.open", "window.close", "live.attach", "session.close")
def test_closing_a_remote_window_or_a_session_ends_its_panes_waits_to_reconnect(
    remote_origin, launch, pane_of, ended
):
    """A pane waits to reconnect while its origin does not answer; once the origin answers, a pane still there attaches
    again, and one whose remote window or session closed meanwhile does not."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    viewer = launch(path_prefix=remote_origin.viewer_path, settings=LIVE_VIEWER)
    try:
        if pane_of == "remote-window":
            window = _remote_window(remote_origin, viewer, sid)
            row = sid
            assert_ok(viewer.request("window.new", name="kept open"))
        else:
            window = None
            row = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
        _settled_role(viewer, row, window)
        with remote_origin.machine.unanswered():
            remote_origin.sever()
            wait_until(lambda: "reconnect" in _surface(_tree(viewer, window), row), timeout=OVER_SSH)
            if ended and window is not None:
                assert_ok(viewer.request("window.close", window))
            elif ended:
                assert_ok(viewer.request("session.close", row))
            before = _attaches(remote_origin)
        if ended:
            time.sleep(QUIET)
            assert _attaches(remote_origin) == before, "a closed pane attached again"
        else:
            wait_until(lambda: _attaches(remote_origin) > before, timeout=BACK)
    finally:
        origin.request("session.close", sid)
