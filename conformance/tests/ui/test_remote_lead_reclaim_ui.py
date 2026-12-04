"""A remote pane this machine led when its ssh link dropped comes back leading, with no lead cover, when nobody used it
on the origin during the drop; one used there comes back behind the cover (#1072). Upstream's `ZmxLead.reclaimAfterDrop`
and `RemoteReconnect` for the row's pane, `scratchAttach`'s reclaim for its origin scratch."""

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.44.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
    # an origin with a window of its own: its pane's own client takes the lead the dropped link left
    pytest.mark.parametrize("remote_origin", ["instance"], indirect=True),
]

OVER_SSH = 30.0
# a reconnect that failed a few times while the origin did not answer waits up to 8 s before its next try
BACK = 3 * OVER_SSH


def _surface(tree, sid, pane):
    return next((s for s in find_session(tree, sid)["surfaces"] if s["kind"] == pane), None) or {}


def _lead(tree, sid, pane):
    return _surface(tree, sid, pane).get("lead")


def _attached(origin, remote_origin, remote_viewer, pane):
    """A new session on the origin, its row attached on the viewer and selected, and `pane` led by the viewer."""
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    attached = ssh_bound_request(
        remote_viewer, remote_viewer.vocabulary.command("live.attach"), sid, host=remote_origin.host
    )
    local = assert_ok(attached)["id"]
    remote_viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    remote_viewer.wait_tree(
        lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected",
        timeout=OVER_SSH,
    )
    assert_ok(remote_viewer.request("session.select", local))
    if pane == "scratch":
        assert_ok(ssh_bound_request(remote_viewer, "session.scratch", local, mode="on"))
        remote_viewer.wait_mounted(local, "scratch", timeout=OVER_SSH)
    return sid, local


def _lead_here(ui, remote_viewer, local, pane):
    """The attach of the origin's scratch follows (`test_attached_scratch`): a key on its cover takes it over."""
    remote_viewer.wait_tree(lambda tree: _lead(tree, local, pane) in ("leader", "follower"), timeout=OVER_SSH)
    if _lead(remote_viewer.tree(), local, pane) == "follower":
        ui.mouse_click(ui.find(_cover(ui, pane)))
        ui.press("x")
    remote_viewer.wait_tree(lambda tree: _lead(tree, local, pane) == "leader", timeout=OVER_SSH)
    ui.absent(_cover(ui, pane))


def _cover(ui, pane):
    return ui.ui_ids.expand("pane-lead-cover-{pane}", pane=pane)


def _drop(remote_origin, remote_viewer, origin, sid, local, pane):
    """Cuts every ssh link while the origin answers no new login, until the viewer's pane waits to reconnect and the
    origin's own pane leads the one the dropped attach left."""
    remote_origin.sever()
    remote_viewer.wait_tree(lambda tree: "reconnect" in _surface(tree, local, pane), timeout=OVER_SSH)
    origin.wait_tree(lambda tree: _lead(tree, sid, pane) == "leader", timeout=OVER_SSH)


def _type_on_the_origin(ui, origin, sid, pane, text):
    """A person at the origin's window types `text` into its `pane` with the keyboard. Not `session.type`: that goes
    through the daemon's automation path, which upstream's zmx (`handleType`) does not count as a use of the lead."""
    assert_ok(origin.request("session.select", sid))
    target = {}
    if pane == "scratch":
        # keys go to a scratch that is up
        assert_ok(origin.request("session.scratch", sid, mode="on"))
        target = {"pane": pane}
    ui.type_text(f"echo {text}")
    ui.press("return")
    origin.wait_text(sid, text, **target)


def _back(remote_viewer, local, pane):
    """The viewer's pane once its reconnect attached it again: the lead it reads then."""

    def attached(tree):
        surface = _surface(tree, local, pane)
        assert "reconnect" not in surface and not surface.get("attachEnded"), surface
        assert surface.get("lead") in ("leader", "follower"), surface
        return True

    return _lead(remote_viewer.wait_tree(attached, timeout=BACK), local, pane)


@pytest.mark.parametrize("pane", ["left", "scratch"])
@pytest.mark.covers("session.scratch", "ui:pane-lead-cover-{pane}")
def test_a_pane_led_here_comes_back_leading_when_nobody_used_it_during_the_drop(
    remote_origin, remote_viewer, ui_for, pane
):
    origin = Ctl(remote_origin.instance)
    sid, local = _attached(origin, remote_origin, remote_viewer, pane)
    try:
        ui = ui_for(remote_viewer)
        _lead_here(ui, remote_viewer, local, pane)
        with remote_origin.machine.unanswered():
            _drop(remote_origin, remote_viewer, origin, sid, local, pane)
        assert _back(remote_viewer, local, pane) == "leader"
        ui.absent(_cover(ui, pane))
        wait_until(lambda: _lead(origin.tree(), sid, pane) == "follower", timeout=OVER_SSH)
    finally:
        remote_viewer.request("session.close", local)
        origin.request("session.close", sid)


@pytest.mark.parametrize("pane", ["left", "scratch"])
@pytest.mark.covers("session.scratch", "ui:pane-lead-cover-{pane}")
def test_a_pane_typed_in_on_the_origin_during_the_drop_comes_back_behind_the_cover(
    remote_origin, remote_viewer, ui_for, pane
):
    origin = Ctl(remote_origin.instance)
    sid, local = _attached(origin, remote_origin, remote_viewer, pane)
    try:
        ui = ui_for(remote_viewer)
        _lead_here(ui, remote_viewer, local, pane)
        with remote_origin.machine.unanswered():
            _drop(remote_origin, remote_viewer, origin, sid, local, pane)
            _type_on_the_origin(ui_for(remote_origin.instance), origin, sid, pane, "used-on-the-origin")
        assert _back(remote_viewer, local, pane) == "follower"
        ui.find(_cover(ui, pane))
        assert _lead(origin.tree(), sid, pane) == "leader"
    finally:
        remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
