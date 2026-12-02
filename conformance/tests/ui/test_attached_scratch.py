"""The origin's scratch on a row attached from another machine (`live attach`): the row attaches it without the lead,
so it shows the lead cover, and a key press on the cover takes the scratch over, as upstream's `PaneLeadCover` and
`reattachScratch` do (#999)."""

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request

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


@pytest.mark.parametrize("remote_origin", ["instance", HEADLESS], indirect=True)
@pytest.mark.covers("session.scratch", "ui:pane-lead-cover-{pane}")
def test_a_key_on_the_cover_of_the_origin_scratch_takes_it_over(remote_origin, remote_viewer, ui_for):
    origin = Ctl(remote_origin.instance)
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
    try:
        remote_viewer.wait_mounted(local, "left", timeout=OVER_SSH)
        remote_viewer.wait_tree(
            lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected",
            timeout=OVER_SSH,
        )
        assert_ok(remote_viewer.request("session.select", local))
        assert_ok(ssh_bound_request(remote_viewer, "session.scratch", local, mode="on"))
        remote_viewer.wait_mounted(local, "scratch", timeout=OVER_SSH)
        remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "follower", timeout=OVER_SSH)
        ui = ui_for(remote_viewer)
        cover = ui.ui_ids.expand("pane-lead-cover-{pane}", pane="scratch")
        ui.mouse_click(ui.find(cover))
        ui.press("x")
        remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "leader", timeout=OVER_SSH)
        ui.absent(cover)
        ui.type_text("echo scratch-keys-here")
        ui.press("return")
        origin.wait_text(sid, r"scratch-keys-here", pane="scratch", timeout=OVER_SSH)
    finally:
        remote_viewer.request("session.close", local)
        origin.request("session.close", sid)
