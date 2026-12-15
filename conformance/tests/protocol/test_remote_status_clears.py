"""A viewer presenting a session attached from another machine ends its status and unseen badge on the origin, under
the origin's own rules (upstream #999): `session seen` and the selection of an auto-reset status reach the origin, and
the cleared status stays cleared across a reconnect; a second viewer, a mirror, changes nothing there while it only
follows, and lowers the badge too once it leads a pane (upstream #1012). At the origin itself, typing into a pane clears
its status and leaves its badge to `session seen`."""

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
    pytest.mark.parametrize(
        "remote_origin",
        [
            "instance",
            pytest.param(
                "headless",
                marks=pytest.mark.requires(
                    "live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"
                ),
            ),
        ],
        indirect=True,
    ),
]


def _listed(origin, sid):
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )


def _attach(viewer, remote_origin, sid):
    attach = viewer.vocabulary.command("live.attach")
    return assert_ok(ssh_bound_request(viewer, attach, sid, host=remote_origin.host))["id"]


def _mode(viewer, local):
    viewer.wait_tree(lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected")
    return find_session(viewer.tree(), local)["presentation"]["mode"]


def _unseen(ctl, sid):
    return find_session(ctl.tree(), sid).get("unseen", 0)


def _lead(viewer, local, role):
    """Waits until the left pane of `local` reads `role` at the origin's daemon."""

    def reads(tree):
        (left,) = [surface for surface in find_session(tree, local)["surfaces"] if surface["kind"] == "left"]
        assert left.get("lead") == role, left
        return True

    reads.__qualname__ = f"the left pane of {local} reading {role}"
    viewer.wait_tree(reads)


def _origin_session(origin, name):
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    _listed(origin, sid)
    return sid


@pytest.mark.covers("live.attach", "session.seen", "session.lead", "notify", "field:tree.session.unseen")
def test_a_presenters_seen_lowers_the_origins_badge_and_a_mirrors_only_while_it_leads_a_pane(
    remote_origin, remote_viewer, launch
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "seen-at-origin")
    presenter = None
    mirrored = None
    try:
        presenter = _attach(remote_viewer, remote_origin, sid)
        mirror = launch(path_prefix=remote_origin.viewer_path)
        assert _mode(remote_viewer, presenter) == "presenter"
        mirrored = _attach(mirror, remote_origin, sid)
        assert _mode(mirror, mirrored) == "mirror"
        # the mirror's attach claims the pane's lead: the presenter takes it back, so the mirror only follows
        _lead(mirror, mirrored, "leader")
        # `session.lead` does nothing while the presenter still reads its old `leader`
        _lead(remote_viewer, presenter, "follower")
        assert_ok(remote_viewer.request("session.lead", presenter))
        _lead(remote_viewer, presenter, "leader")
        _lead(mirror, mirrored, "follower")
        assert_ok(origin.request("notify", sid, title="build", body="done"))
        origin.wait_tree(lambda tree: find_session(tree, sid).get("unseen", 0) >= 1)
        mirror.wait_tree(lambda tree: find_session(tree, mirrored).get("unseen", 0) >= 1)

        assert_ok(mirror.request("session.seen", mirrored))
        mirror.wait_tree(lambda tree: "unseen" not in find_session(tree, mirrored))
        assert_ok(origin.request("session.context", sid, mode="set", text="fence"))
        mirror.wait_tree(lambda tree: find_session(tree, mirrored).get("context") == "fence")
        assert _unseen(origin, sid) >= 1, "a following mirror's seen leaves the origin's badge"

        assert_ok(remote_viewer.request("session.seen", presenter))
        origin.wait_tree(lambda tree: "unseen" not in find_session(tree, sid))

        assert_ok(mirror.request("session.lead", mirrored))
        _lead(mirror, mirrored, "leader")
        assert_ok(origin.request("notify", sid, title="build", body="again"))
        origin.wait_tree(lambda tree: find_session(tree, sid).get("unseen", 0) >= 1)
        mirror.wait_tree(lambda tree: find_session(tree, mirrored).get("unseen", 0) >= 1)
        assert_ok(mirror.request("session.seen", mirrored))
        origin.wait_tree(lambda tree: "unseen" not in find_session(tree, sid))
    finally:
        if mirrored is not None:
            assert_ok(mirror.request("session.close", mirrored))
        if presenter is not None:
            assert_ok(remote_viewer.request("session.close", presenter))
        assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("live.attach", "session.select", "session.status", "field:tree.session.status")
def test_selecting_an_auto_reset_status_ends_it_on_the_origin_past_a_reconnect(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "select-at-origin")
    other = assert_ok(remote_viewer.request("session.new", name="elsewhere"))["id"]
    local = _attach(remote_viewer, remote_origin, sid)
    try:
        assert _mode(remote_viewer, local) == "presenter"
        assert_ok(remote_viewer.request("session.select", other))
        remote_viewer.wait_tree(lambda tree: find_session(tree, other)["active"])
        assert_ok(origin.request("session.status", sid, status="blocked"))
        remote_viewer.wait_tree(lambda tree: find_session(tree, local).get("status") == "blocked")
        assert_ok(remote_viewer.request("session.select", local))
        remote_viewer.wait_tree(lambda tree: find_session(tree, local)["active"])
        assert_ok(remote_viewer.request("session.select", other))
        assert_ok(origin.request("session.context", sid, mode="set", text="fence"))
        remote_viewer.wait_tree(lambda tree: find_session(tree, local).get("context") == "fence")
        kept = find_session(origin.tree(), sid).get("status")
        assert kept == "blocked", "a selection keeps a status without auto-reset"

        assert_ok(origin.request("session.status", sid, status="completed", autoReset=True))
        remote_viewer.wait_tree(lambda tree: find_session(tree, local).get("status") == "completed")
        assert_ok(remote_viewer.request("session.select", local))
        origin.wait_tree(lambda tree: "status" not in find_session(tree, sid))
        remote_viewer.wait_tree(lambda tree: "status" not in find_session(tree, local))

        remote_origin.sever()
        # the context set after the cut reaches the viewer only on the stream it reconnects
        assert_ok(origin.request("session.context", sid, mode="set", text="reconnected"))
        remote_viewer.wait_tree(lambda tree: find_session(tree, local).get("context") == "reconnected", timeout=60)
        assert "status" not in find_session(remote_viewer.tree(), local), "the cleared status came back on reconnect"
        assert "status" not in find_session(origin.tree(), sid)
    finally:
        assert_ok(remote_viewer.request("session.close", local))
        assert_ok(remote_viewer.request("session.close", other))
        assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("session.type", "session.seen", "session.status", "notify")
def test_typing_into_an_origin_pane_clears_its_status_and_seen_lowers_its_badge(remote_origin):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "typed-at-origin")
    try:
        assert_ok(origin.request("session.status", sid, status="blocked"))
        assert_ok(origin.request("notify", sid, title="build", body="done"))
        origin.wait_tree(lambda tree: find_session(tree, sid).get("unseen", 0) >= 1)
        assert_ok(origin.request("session.type", sid, text="\n"))
        origin.wait_tree(lambda tree: "status" not in find_session(tree, sid))
        assert _unseen(origin, sid) >= 1, "typed input leaves the unseen badge"
        assert assert_ok(origin.request("session.seen", sid)) == {"id": sid}
        origin.wait_tree(lambda tree: "unseen" not in find_session(tree, sid))
    finally:
        assert_ok(origin.request("session.close", sid))
