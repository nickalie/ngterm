"""A pane of a session attached from another machine, restarted on its origin with `session.restart`, through the
private loopback sshd: the viewer's pane attaches to the new shell by itself, with no detach and no new attach, and
what the viewer types runs there. A viewer that attaches after the restart reads the new shell too. An origin before
ngterm v0.2.10 does not announce the restart on the presentation stream: the viewer's pane follows it all the same. A
restart that the viewer asks for makes the viewer the leader of the new shell (upstream's #1191)."""

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import BOTH_ORIGINS, ssh_bound_request

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", reason="the origin session must be Live"),
]

NO_RESPAWN = pytest.mark.upstream_bug(
    "restart-publishes-no-respawn",
    reason="restartSessionPane (ControlServer+Restart.swift) never calls ownerRespawned, so a viewer stays on its exit "
    "prompt",
)

RESTARTED = "printf 'restarted-%s\\n' 7"
TYPED = "printf 'after-%s\\n' restart"
REPLAYED = "cat"
ECHOED = "replayed-cat-line"


def _attach(viewer, host, sid, pane):
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=host))["id"]
    viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"))
    viewer.wait_mounted(local, pane)
    viewer.wait_tree(lambda tree: _lead(tree, local, pane) == "leader")
    return local


def _follow_restart(viewer, local, pane):
    """Waits for the viewer's attach to the new shell, then takes the pane's lead. The origin's new attach leads the
    new shell and the viewer's attach claims nothing, so it follows: a state the viewer's leading attach before the
    restart cannot report."""
    viewer.wait_tree(lambda tree: _lead(tree, local, pane) == "follower")
    assert_ok(viewer.request("session.lead", local, pane=pane))
    viewer.wait_tree(lambda tree: _lead(tree, local, pane) == "leader")


def _lead(tree, local, pane):
    surfaces = find_session(tree, local)["surfaces"]
    return next(surface.get("lead") for surface in surfaces if surface["kind"] == pane)


@NO_RESPAWN
@BOTH_ORIGINS
@pytest.mark.parametrize("pane", ["left", "right"])
@pytest.mark.parametrize("replay", [False, True], ids=["command", "replay"])
@pytest.mark.covers("live.attach", "session.restart", "session.lead", "session.type")
def test_an_attached_pane_follows_a_restart_on_its_origin(remote_origin, remote_viewer, pane, replay):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name=f"restart-{pane}"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        if pane == "right":
            assert_ok(origin.request("session.split", sid, mode="on"))
            origin.wait_mounted(sid, "right")
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
        )
        local = _attach(remote_viewer, remote_origin.host, sid, pane)
        if replay:
            assert_ok(origin.request("session.type", sid, text=f"{REPLAYED}\n", pane=pane))
            origin.wait_tree(lambda tree: _foreground(tree, sid, pane) == [REPLAYED])
            assert_ok(origin.request("session.restart", sid, pane=pane))
            origin.wait_tree(lambda tree: _foreground(tree, sid, pane) == [REPLAYED])
            _follow_restart(remote_viewer, local, pane)
            assert_ok(remote_viewer.request("session.type", local, text=f"{ECHOED}\n", pane=pane))
            # the terminal echoes the line, and the replayed program prints it again
            origin.wait_text(sid, rf"(?m)^{ECHOED}\n{ECHOED}$", pane=pane)
        else:
            assert_ok(origin.request("session.restart", sid, pane=pane, command=RESTARTED))
            _follow_restart(remote_viewer, local, pane)
            remote_viewer.wait_text(local, r"(?m)^restarted-7$", pane=pane)
            assert_ok(remote_viewer.request("session.type", local, text=f"{TYPED}\n", pane=pane))
            origin.wait_text(sid, r"(?m)^after-restart$", pane=pane)
            remote_viewer.wait_text(local, r"(?m)^after-restart$", pane=pane)
        assert find_session(remote_viewer.tree(), local)["remoteSessionID"] == sid, "the viewer's row was replaced"

        assert_ok(remote_viewer.request("session.close", local))
        local = _attach(remote_viewer, remote_origin.host, sid, pane)
        remote_viewer.wait_text(local, ECHOED if replay else r"(?m)^after-restart$", pane=pane)
    finally:
        if local is not None:
            assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))


@NO_RESPAWN
@BOTH_ORIGINS
@pytest.mark.parametrize("pane", ["left", "right"])
@pytest.mark.covers("live.attach", "session.restart", "session.lead", "session.type")
def test_an_attached_pane_follows_a_restart_its_origin_does_not_announce(remote_origin, remote_viewer, pane):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name=f"unannounced-{pane}"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        if pane == "right":
            assert_ok(origin.request("session.split", sid, mode="on"))
            origin.wait_mounted(sid, "right")
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
        )
        with remote_origin.client.without_respawns():
            local = _attach(remote_viewer, remote_origin.host, sid, pane)
            remote_viewer.wait_tree(
                lambda tree: find_session(tree, local).get("presentation", {}).get("state") == "connected"
            )
            assert_ok(origin.request("session.restart", sid, pane=pane, command=RESTARTED))
            _follow_restart(remote_viewer, local, pane)
        remote_viewer.wait_text(local, r"(?m)^restarted-7$", pane=pane)
        assert_ok(remote_viewer.request("session.type", local, text=f"{TYPED}\n", pane=pane))
        origin.wait_text(sid, r"(?m)^after-restart$", pane=pane)
        node = find_session(remote_viewer.tree(), local)
        assert node["remoteSessionID"] == sid, "the viewer's row was replaced"
        assert not any(surface.get("attachEnded") for surface in node["surfaces"]), node
    finally:
        if local is not None:
            assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))


@BOTH_ORIGINS
@pytest.mark.since("0.46.1")
@pytest.mark.parametrize("pane", ["left", "right"])
@pytest.mark.covers("live.attach", "session.restart", "session.lead", "session.type", "tree")
def test_a_pane_the_viewer_restarts_is_led_by_the_viewer(remote_origin, remote_viewer, pane):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name=f"viewer-restarts-{pane}"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        assert_ok(origin.request("session.split", sid, mode="on"))
        origin.wait_mounted(sid, "right")
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
        )
        local = _attach(remote_viewer, remote_origin.host, sid, pane)
        remote_viewer.wait_tree(
            lambda tree: find_session(tree, local).get("presentation", {}).get("state") == "connected"
        )
        there = {surface["kind"]: surface for surface in find_session(origin.tree(), sid)["surfaces"]}
        here = {surface["kind"]: surface for surface in find_session(remote_viewer.tree(), local)["surfaces"]}
        assert {kind: surface["originPaneID"] for kind, surface in here.items()} == {
            kind: surface["paneID"] for kind, surface in there.items()
        }
        assert not any("originPaneID" in surface for surface in there.values()), there

        restarted = assert_ok(
            ssh_bound_request(remote_viewer, "session.restart", local, pane=pane, command=RESTARTED)
        )["restart"]
        assert restarted["paneID"] == here[pane]["paneID"], restarted
        # the reply starts a fresh attach, whose terminal answers once it reports the lead
        remote_viewer.wait_tree(lambda tree: _lead(tree, local, pane) == "leader")
        remote_viewer.wait_text(local, r"(?m)^restarted-7$", pane=pane)
        origin.wait_tree(lambda tree: _lead(tree, sid, pane) == "follower")
        assert_ok(remote_viewer.request("session.type", local, text=f"{TYPED}\n", pane=pane))
        origin.wait_text(sid, r"(?m)^after-restart$", pane=pane)
        assert _lead(remote_viewer.tree(), local, pane) == "leader"

        # the origin takes the pane back, and the viewer takes it by the identity of the pane
        assert_ok(origin.request("session.lead", sid, pane=there[pane]["paneID"]))
        remote_viewer.wait_tree(lambda tree: _lead(tree, local, pane) == "follower")
        assert_ok(remote_viewer.request("session.lead", local, pane=here[pane]["paneID"]))
        remote_viewer.wait_tree(lambda tree: _lead(tree, local, pane) == "leader")
    finally:
        if local is not None:
            assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))


def _attached_split(origin, viewer, host, name):
    """A split session of the origin and its row on the viewer, which leads both panes: (id there, id here)."""
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    assert_ok(origin.request("session.split", sid, mode="on"))
    origin.wait_mounted(sid, "right")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
    )
    local = _attach(viewer, host, sid, "right")
    viewer.wait_tree(
        lambda tree: _lead(tree, local, "left") == "leader"
        and find_session(tree, local).get("presentation", {}).get("state") == "connected"
    )
    # the origin's own report comes later, and a take from a pane that still reads leader does nothing
    origin.wait_tree(lambda tree: all(_lead(tree, sid, pane) == "follower" for pane in ("left", "right")))
    return sid, local


@BOTH_ORIGINS
@pytest.mark.since("0.46.1")
@pytest.mark.upstream_bug(
    "layout-of-an-unrealized-pane-is-dropped",
    reason="applyRemoteLayout (AppStore+RemoteLayout.swift) shows a split only while both panes have a terminal, and "
    "the fresh attach of a hidden pane has none until it shows: a show that comes after the respawn is lost for good",
)
@pytest.mark.covers("session.restart", "session.split", "tree")
def test_a_viewer_that_restarts_a_hidden_pane_takes_no_lead(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid, local = _attached_split(origin, remote_viewer, remote_origin.host, "restarts-hidden")
    try:
        assert_ok(origin.request("session.lead", sid, pane="right"))
        remote_viewer.wait_tree(lambda tree: _lead(tree, local, "right") == "follower")
        assert_ok(ssh_bound_request(remote_viewer, "session.split", local, mode="off"))
        remote_viewer.wait_tree(lambda tree: _visible(tree, local, "right") is False)

        assert_ok(ssh_bound_request(remote_viewer, "session.restart", local, pane="right", command=RESTARTED))
        origin.wait_text(sid, r"(?m)^restarted-7$", pane="right")
        # the pane shows again and follows, which a claim at the reply would have changed
        assert_ok(ssh_bound_request(remote_viewer, "session.split", local, mode="on"))
        remote_viewer.wait_tree(
            lambda tree: _visible(tree, local, "right") and _lead(tree, local, "right") == "follower"
        )
        assert _lead(origin.tree(), sid, "right") == "leader"
        assert _lead(remote_viewer.tree(), local, "left") == "leader"
    finally:
        assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))


@BOTH_ORIGINS
@pytest.mark.since("0.46.1")
@pytest.mark.covers("session.lead", "session.swap", "tree")
def test_a_swapped_pane_keeps_its_origin_pane_id_and_is_led_by_its_identity(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid, local = _attached_split(origin, remote_viewer, remote_origin.host, "swapped-ids")
    try:
        there = {surface["kind"]: surface["paneID"] for surface in find_session(origin.tree(), sid)["surfaces"]}
        here = {surface["kind"]: surface["paneID"] for surface in find_session(remote_viewer.tree(), local)["surfaces"]}
        assert_ok(remote_viewer.request("session.swap", local))
        remote_viewer.wait_tree(lambda tree: _pane_ids(tree, local)[0] == (here["right"], there["right"]))
        assert _pane_ids(remote_viewer.tree(), local)[1] == (here["left"], there["left"])

        assert_ok(origin.request("session.lead", sid, pane=there["right"]))
        remote_viewer.wait_tree(lambda tree: _lead(tree, local, "left") == "follower")
        assert _lead(remote_viewer.tree(), local, "right") == "leader"
        assert_ok(remote_viewer.request("session.lead", local, pane=here["right"]))
        remote_viewer.wait_tree(lambda tree: _lead(tree, local, "left") == "leader")
    finally:
        assert_ok(remote_viewer.request("session.close", local))
        assert_ok(origin.request("session.close", sid))


def _visible(tree, sid, pane):
    return next(s.get("visible") for s in find_session(tree, sid)["surfaces"] if s["kind"] == pane)


def _pane_ids(tree, sid):
    """(this machine's id, the origin's id) of the left pane, then of the right one."""
    panes = {surface["kind"]: surface for surface in find_session(tree, sid)["surfaces"]}
    return [(panes[kind]["paneID"], panes[kind].get("originPaneID")) for kind in ("left", "right")]


def _foreground(tree, sid, pane):
    node = find_session(tree, sid)
    return node.get("foreground" if pane == "left" else "splitForeground")
