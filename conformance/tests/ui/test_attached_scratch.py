"""The origin's scratch on a row attached from another machine (`live attach`): the row attaches it without the lead,
so it shows the lead cover, and a key press on the cover takes the scratch over, as upstream's `PaneLeadCover` and
`reattachScratch` do; the scratch it leads keeps the keyboard when its link drops and comes back (#999)."""

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
]

OVER_SSH = 30.0
HEADLESS = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)


def _scratch(tree, sid):
    return next((s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "scratch"), None)


def _lead(tree, sid):
    return (_scratch(tree, sid) or {}).get("lead")


def _attach(origin, remote_origin, remote_viewer):
    """A new session on the origin and its row attached on the viewer."""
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
    return sid, local


def _origin_scratch_leads(origin, sid):
    """The origin shows its scratch and its own client leads it before the row attaches: neither attach claims the
    lead, so the first one to reach the daemon leads (upstream's `scratchAttach` and zmx's explicit leadership)."""
    assert_ok(origin.request("session.scratch", sid, mode="on"))
    origin.wait_mounted(sid, "scratch")
    origin.wait_tree(lambda tree: _lead(tree, sid) == "leader", timeout=OVER_SSH)


def _show_followed_scratch(remote_viewer, local):
    remote_viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    remote_viewer.wait_tree(
        lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected",
        timeout=OVER_SSH,
    )
    assert_ok(remote_viewer.request("session.select", local))
    assert_ok(ssh_bound_request(remote_viewer, "session.scratch", local, mode="on"))
    remote_viewer.wait_mounted(local, "scratch", timeout=OVER_SSH)
    remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "follower", timeout=OVER_SSH)


def _take_over(ui, remote_viewer, local):
    cover = ui.ui_ids.expand("pane-lead-cover-{pane}", pane="scratch")
    ui.mouse_click(ui.find(cover))
    ui.press("x")
    remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "leader", timeout=OVER_SSH)
    ui.absent(cover)


def _type_reaches(ui, origin, sid, text, timeout=OVER_SSH):
    ui.type_text(f"echo {text}")
    ui.press("return")
    return origin.wait_text(sid, text, pane="scratch", timeout=timeout)


def _typed_reaches(ui, origin, sid, text):
    """Types `text` once on a clean line and waits a short time for it on the origin's scratch."""
    ui.press("ctrl+u")
    return _type_reaches(ui, origin, sid, text, timeout=3.0)


@pytest.mark.parametrize("remote_origin", ["instance", HEADLESS], indirect=True)
@pytest.mark.covers("session.scratch", "ui:pane-lead-cover-{pane}")
def test_a_key_on_the_cover_of_the_origin_scratch_takes_it_over(remote_origin, remote_viewer, ui_for):
    origin = Ctl(remote_origin.instance)
    sid, local = _attach(origin, remote_origin, remote_viewer)
    try:
        if remote_origin.kind == "instance":
            _origin_scratch_leads(origin, sid)
        _show_followed_scratch(remote_viewer, local)
        ui = ui_for(remote_viewer)
        _take_over(ui, remote_viewer, local)
        _type_reaches(ui, origin, sid, "scratch-keys-here")
    finally:
        remote_viewer.request("session.close", local)
        origin.request("session.close", sid)


@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
@pytest.mark.covers("session.scratch")
def test_typed_keys_reach_the_origin_scratch_after_its_link_drops_and_comes_back(remote_origin, remote_viewer, ui_for):
    """A headless origin has no client of its own, so the scratch attached again leads at once: the keyboard stays on
    it, as upstream's `focusAfterReparent` keeps it (#999)."""
    origin = Ctl(remote_origin.instance)
    sid, local = _attach(origin, remote_origin, remote_viewer)
    try:
        _show_followed_scratch(remote_viewer, local)
        ui = ui_for(remote_viewer)
        _take_over(ui, remote_viewer, local)
        _type_reaches(ui, origin, sid, "before-the-drop")
        proxy = remote_origin.proxy
        links, opened = proxy.connections(), proxy.opened()
        remote_origin.sever()
        wait_until(lambda: proxy.opened() >= opened + links and proxy.connections() >= links, timeout=OVER_SSH)
        remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "leader", timeout=OVER_SSH)
        # the links coming back do not mean the fresh scratch has mounted: until it does, the dropped one swallows the
        # keys, and only keys the fresh one takes reach the origin
        wait_until(lambda: _typed_reaches(ui, origin, sid, "after-the-drop"), timeout=OVER_SSH)
    finally:
        remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
