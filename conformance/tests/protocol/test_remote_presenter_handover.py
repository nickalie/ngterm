"""Two viewers on one session attached from another machine (upstream #1008, `presenter.vacant`): the first viewer
presents it and the second mirrors it. When the presenter's row, its window or its whole app goes away, the mirror takes
the presenter role on the stream it already has, with no new ssh to the origin, and the origin lists a presenter again.
A pick that a headless origin holds goes to the viewer that leads its pane last (upstream's `placePick`), so the mirror
takes it from the presenter when its claim lands and keeps it as the new presenter; on a desktop origin, which takes a
pick back into its own window, the next pick shows there. An app that quits first cancels every pick its windows show
(upstream's `cancelAllPendingModals` on `willTerminate`), so a held pick it drew ends cancelled on the origin instead;
the suite's stop is SIGTERM, a quit for some builds and the end of the process for others."""

import signal

import pytest
from agterm_conformance.match import assert_ok, find_session, presenters_read, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request, wait_hands_over

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-any-shell", reason="the origin's session must be Live in any login shell"),
]

ITEMS = [{"id": "a", "label": "Alpha"}, {"id": "b", "label": "Beta"}]


def _presents(remote_origin, sid):
    """The viewers' ssh launches of the presentation stream of origin session `sid`."""
    return [
        argv
        for argv in remote_origin.client.invocations()
        if any("live present" in word and sid in word for word in argv)
    ]


def _origin_session(origin):
    before = set(session_ids(origin.tree()))
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    if before:
        # a desktop origin's window leads the session it shows: it shows another one
        assert_ok(origin.request("session.select", sorted(before)[0]))
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    return sid


def _attach(viewer, remote_origin, sid, **args):
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host, **args))["id"]
    viewer.wait_tree(lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected")
    return local


def _mode(viewer, local):
    return find_session(viewer.tree(), local)["presentation"]["mode"]


def _presenters(origin, sid, expected):
    def listed(tree):
        assert presenters_read(tree, sid, expected), find_session(tree, sid).get("presenters")
        return True

    listed.__qualname__ = f"presenters of {sid} reading {expected}"

    origin.wait_tree(listed)


def _leads(viewer, local):
    """Waits until the left pane of `local` leads at the origin's daemon: its attach claimed the lead."""

    def leader(tree):
        (left,) = [surface for surface in find_session(tree, local)["surfaces"] if surface["kind"] == "left"]
        assert left.get("lead") == "leader", left
        return True

    leader.__qualname__ = f"the left pane of {local} leads"
    viewer.wait_tree(leader)


def _replica(viewer, local, pick_id):
    viewer.wait_tree(lambda tree: find_session(tree, local).get("pick") == {"id": pick_id, "replica": True})


def _go_away(how, first, local, window, launch):
    if how == "row":
        assert_ok(first.request("session.close", local))
    elif how == "window":
        assert_ok(first.request("window.close", window))
    else:
        launch.stop(first)


def _quit(viewer):
    """Whether the viewer's app ran its quit: a process that died of SIGTERM itself never answered its picks."""
    return viewer.instance.process.returncode != -signal.SIGTERM


@pytest.mark.parametrize("remote_origin", ["instance", "headless"], indirect=True)
@pytest.mark.parametrize("how", ["row", "window", "app"])
@pytest.mark.covers(
    "live.attach", "pick.open", "pick.result", "pick.cancel", "field:tree.session.presenters", "field:tree.session.pick"
)
def test_the_mirror_takes_the_presenter_role_when_the_presenter_goes(remote_origin, launch, how):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    first = launch(path_prefix=remote_origin.viewer_path)
    second = launch(path_prefix=remote_origin.viewer_path)
    mirrored = None
    try:
        window = assert_ok(first.request("window.new"))["id"] if how == "window" else None
        presented = _attach(first, remote_origin, sid, **({"window": window} if window else {}))
        # the stream reads connected on the hello answer, before the grant it asks for after it
        first.wait_tree(lambda tree: find_session(tree, presented)["presentation"]["mode"] == "presenter")
        held = None
        if remote_origin.kind == "headless":
            # opened before the mirror attaches, so the presenter shows it first (upstream's #1012)
            held = assert_ok(origin.request("pick.open", sid, items=ITEMS, prompt="Branch"))["id"]
            _replica(first, presented, held)
        mirrored = _attach(second, remote_origin, sid)
        assert _mode(second, mirrored) == "mirror"
        _presenters(origin, sid, {"mirrors": 1, "presenter": True})
        # else the presenter can still lead as it goes, and the origin's pane leads until the mirror's claim lands
        _leads(second, mirrored)
        if held is not None:
            _replica(second, mirrored, held)
            first.wait_tree(lambda tree: "pick" not in find_session(tree, presented))

        launches = len(_presents(remote_origin, sid))

        _go_away(how, first, presented, window, launch)
        second.wait_tree(lambda tree: find_session(tree, mirrored)["presentation"]["mode"] == "presenter")
        _presenters(origin, sid, {"mirrors": 0, "presenter": True})
        assert find_session(second.tree(), mirrored)["presentation"]["state"] == "connected"
        assert len(_presents(remote_origin, sid)) == launches, "the mirror took the role on a new stream"

        if held is None:
            wait_hands_over(origin, sid)
            held = assert_ok(origin.request("pick.open", sid, items=ITEMS, prompt="Branch"))["id"]
        _replica(second, mirrored, held)
        assert_ok(origin.request("pick.cancel", held))
        second.wait_tree(lambda tree: "pick" not in find_session(tree, mirrored))
    finally:
        if mirrored is not None:
            second.request("session.close", mirrored)
        origin.request("session.close", sid)


@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
@pytest.mark.covers("live.attach", "pick.open", "pick.result", "field:tree.session.pick")
def test_a_presenter_app_that_quits_cancels_the_pick_it_shows(remote_origin, launch):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    viewer = launch(path_prefix=remote_origin.viewer_path)
    try:
        presented = _attach(viewer, remote_origin, sid)
        viewer.wait_tree(lambda tree: find_session(tree, presented)["presentation"]["mode"] == "presenter")
        held = assert_ok(origin.request("pick.open", sid, items=ITEMS, prompt="Branch"))["id"]
        _replica(viewer, presented, held)

        launch.stop(viewer)
        # the answer goes on the stream before its end, so the origin read it once it lists no viewer
        _presenters(origin, sid, None)
        expected = "cancelled" if _quit(viewer) else "pending"
        assert assert_ok(origin.request("pick.result", held)) == {"pick": {"result": expected}}
    finally:
        origin.request("session.close", sid)
