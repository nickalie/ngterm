"""A row attached from another machine (`live attach`) follows its origin's companions (upstream's
`ControlServer+FollowCompanions`, #1044): a companion the origin adds later attaches under the row without the selection
or a lead, one there at attach does not, one closed here stays closed, and one added while the stream is down attaches
when it is back."""

import time

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok, find_session, session_ids, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.45.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0
# How long a follow that should not happen has to show a row.
SETTLE = 5.0
HEADLESS = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)
BOTH_ORIGINS = pytest.mark.parametrize("remote_origin", ["instance", HEADLESS], indirect=True)


def _listed(origin, *sids):
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: set(sids) <= {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )


def _origin_session(origin):
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    _listed(origin, sid)
    return sid


def _companion(origin, sid):
    """A terminal companion the origin adds under `sid`, mounted and listed."""
    member = assert_ok(origin.request("session.companion.new", sid, noSelect=True))["id"]
    origin.wait_mounted(member, "left")
    _listed(origin, member)
    return member


def _page_companion(origin, sid, name):
    folder = origin.instance.root / f"follow-page-{name}"
    folder.mkdir()
    page = folder / f"{name}.html"
    page.write_text(f"<!doctype html><title>{name}</title><p>{name}</p>")
    return assert_ok(origin.request("session.companion.page", sid, html=str(page)))["id"]


def _attach(viewer, remote_origin, sid, **args):
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host, **args))["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    return local


def _rows_of(tree, origin_sid):
    return [node for node in sessions(tree) if (node.get("remoteSessionID") or "").lower() == origin_sid.lower()]


def _row_of(viewer, origin_sid, timeout=OVER_SSH):
    """The viewer's one row for `origin_sid`, once it shows."""

    def shown(tree):
        rows = _rows_of(tree, origin_sid)
        assert len(rows) <= 1, rows
        return rows[0] if rows else None

    shown.__qualname__ = f"a row for origin session {origin_sid}"
    return shown(viewer.wait_tree(shown, timeout=timeout))


def _follows(viewer, local, timeout=OVER_SSH):
    viewer.wait_tree(lambda tree: find_session(tree, local).get("followsCompanions") is True, timeout=timeout)


def _never_shown(viewer, *origin_sids):
    deadline = clock.monotonic() + SETTLE
    while clock.monotonic() < deadline:
        tree = viewer.tree()
        for sid in origin_sids:
            assert _rows_of(tree, sid) == [], f"origin session {sid} was attached: {_rows_of(tree, sid)}"
        time.sleep(0.25)


def _wait_unled(viewer, local):
    """Until the pane's attach client reports a role that is not the lead, some time after the mount."""

    def reported(tree):
        lead = next(s for s in find_session(tree, local)["surfaces"] if s["kind"] == "left").get("lead")
        assert lead != "leader", "the follow took the lead"
        return lead in ("follower", "unowned")

    reported.__qualname__ = f"session {local}'s pane reporting its role"
    viewer.wait_tree(reported, timeout=OVER_SSH)


def _window_tree(ctl, window):
    return assert_ok(ctl.request("tree", window=window))


def _close_if_open(ctl, *ids):
    for sid in ids:
        if sid in session_ids(ctl.tree()):
            ctl.request("session.close", sid)


@BOTH_ORIGINS
@pytest.mark.covers(
    "live.attach", "session.companion.new", "session.companion.page", "field:tree.session.followsCompanions",
    "field:tree.session.parent", "field:tree.session.active", "behavior:companion.remote-page",
)
def test_a_companion_the_origin_adds_later_attaches_under_the_row_without_the_selection_or_a_lead(
    remote_origin, remote_viewer
):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid = _origin_session(origin)
    baseline = _companion(origin, sid)
    other = assert_ok(viewer.request("session.new", name="kept-selected"))["id"]
    local = None
    try:
        local = _attach(viewer, remote_origin, sid)
        _follows(viewer, local)
        assert_ok(viewer.request("session.select", other))
        viewer.wait_tree(lambda tree: find_session(tree, other)["active"])

        terminal = _companion(origin, sid)
        row = _row_of(viewer, terminal)
        assert row.get("parent") == local, row
        viewer.wait_mounted(row["id"], "left", timeout=OVER_SSH)
        _wait_unled(viewer, row["id"])
        tree = viewer.tree()
        assert find_session(tree, other)["active"] is True, "the follow moved the selection"
        assert find_session(tree, row["id"])["active"] is False

        page = _page_companion(origin, sid, "followed")
        page_row = _row_of(viewer, page)
        assert page_row.get("parent") == local and page_row.get("content") == "page", page_row
        tree = viewer.tree()
        assert find_session(tree, other)["active"] is True, "the page's follow moved the selection"
        assert [node["id"] for node in sessions(tree) if node.get("parent") == local] == [row["id"], page_row["id"]]
        _never_shown(viewer, baseline)
    finally:
        if local is not None:
            _close_if_open(viewer, local)
        _close_if_open(viewer, other)
        _close_if_open(origin, sid)


@pytest.mark.covers("live.attach", "session.companion.new", "session.close", "field:tree.session.followsCompanions")
def test_a_followed_companion_closed_here_stays_closed_after_a_relaunch(remote_origin, launch):
    viewer = launch(path_prefix=remote_origin.viewer_path, settings={"restoreMode": "live"})
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    try:
        local = _attach(viewer, remote_origin, sid)
        _follows(viewer, local)
        closed = _companion(origin, sid)
        assert_ok(viewer.request("session.close", _row_of(viewer, closed)["id"]))
        viewer.wait_tree(lambda tree: _rows_of(tree, closed) == [])

        viewer = launch.relaunch(viewer)
        local = _row_of(viewer, sid)["id"]
        _follows(viewer, local)
        _never_shown(viewer, closed)

        later = _companion(origin, sid)
        assert _row_of(viewer, later).get("parent") == local
        assert _rows_of(viewer.tree(), closed) == [], "the closed companion came back after the relaunch"
    finally:
        _close_if_open(origin, sid)


@pytest.mark.covers("live.attach", "window.new", "window.close", "window.select", "session.close")
def test_a_followed_companion_closed_here_stays_closed_in_a_closed_window_that_reopens(remote_origin, launch):
    viewer = launch(path_prefix=remote_origin.viewer_path)
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    first = assert_ok(viewer.request("window.list"))["windows"][0]["id"]
    try:
        _follows(viewer, _attach(viewer, remote_origin, sid, window=first))
        second = assert_ok(viewer.request("window.new", name="second"))["id"]
        assert_ok(viewer.request("window.close", first))
        wait_until(
            lambda: not next(w for w in assert_ok(viewer.request("window.list"))["windows"] if w["id"] == first)["open"]
        )

        copy = _attach(viewer, remote_origin, sid, window=second)
        _follows(viewer, copy)
        closed = _companion(origin, sid)
        assert _row_of(viewer, closed).get("parent") == copy
        assert_ok(viewer.request("session.close", _row_of(viewer, closed)["id"]))
        viewer.wait_tree(lambda tree: _rows_of(tree, closed) == [])

        # the reopened window brings its row back only while no other row shows the origin session
        assert_ok(viewer.request("session.close", copy))
        viewer.wait_tree(lambda tree: _rows_of(tree, sid) == [])
        assert_ok(viewer.request("window.select", first))

        def reopened():
            rows = _rows_of(_window_tree(viewer, first), sid)
            return rows[0] if rows and rows[0].get("followsCompanions") is True else None

        row = wait_until(reopened, timeout=OVER_SSH)
        _never_shown(viewer, closed)
        later = _companion(origin, sid)
        assert _row_of(viewer, later).get("parent") == row["id"]
        assert _rows_of(viewer.tree(), closed) == [], "the closed companion came back in the reopened window"
    finally:
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers(
    "live.attach", "session.companion.new", "field:tree.session.remoteSessionID", "behavior:companion.remote-create"
)
def test_a_new_companion_made_here_is_attached_once(remote_origin, remote_viewer):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid = _origin_session(origin)
    local = None
    try:
        local = _attach(viewer, remote_origin, sid)
        _follows(viewer, local)
        created = assert_ok(ssh_bound_request(viewer, "session.companion.new", local, noSelect=True))
        assert created["parent"] == local, created
        viewer.wait_mounted(created["id"], "left", timeout=OVER_SSH)
        member = find_session(viewer.tree(), created["id"])["remoteSessionID"]
        deadline = clock.monotonic() + SETTLE
        while clock.monotonic() < deadline:
            rows = _rows_of(viewer.tree(), member)
            assert [node["id"] for node in rows] == [created["id"]], rows
            time.sleep(0.25)
    finally:
        if local is not None:
            _close_if_open(viewer, local)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("live.attach", "session.companion.new", "field:tree.session.followsCompanions")
def test_a_stream_that_is_down_drops_the_follow_and_attaches_a_companion_added_then_once_back(
    remote_origin, remote_viewer
):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid = _origin_session(origin)
    local = None
    try:
        local = _attach(viewer, remote_origin, sid)
        _follows(viewer, local)
        with remote_origin.machine.unanswered():
            remote_origin.sever()
            viewer.wait_tree(lambda tree: "followsCompanions" not in find_session(tree, local), timeout=OVER_SSH)
            member = _companion(origin, sid)
        _follows(viewer, local, timeout=60)
        assert _row_of(viewer, member, timeout=60).get("parent") == local
    finally:
        if local is not None:
            _close_if_open(viewer, local)
        _close_if_open(origin, sid)
