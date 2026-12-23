"""A row attached from another machine (`live attach`) ends, restarts, kills, pins, converts, duplicates and splits on
that machine, not here (upstream's `AttachedForward` and `ControlServer+AttachedForward`, #999): each request runs once through the origin's
own CLI over ssh, and the viewer shows what the origin did."""

import os

import pytest
from agterm_conformance.match import assert_error, assert_ok, find_session, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import BOTH_ORIGINS, HEADLESS_ORIGIN, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0
TERMINATE_LOSES_TO_ENDED = pytest.mark.upstream_bug(
    "attached-terminate-loses-to-ended",
    reason="the origin's `ended` frame comes before the ssh reply of `session close` (`runTerminate`, "
    "ControlServer+AttachedForward.swift); `remoteSessionEnded` (AppStore+RemoteLayout.swift) marks the row "
    "origin-ended, so `recordRemoteClosed` (AppStore+RecentClosed.swift) writes no remote Recent Closed entry, and "
    "`closeAttachedRows` leaves out a row whose pane exit closed it first; upstream's ControlServerAttachedForwardTests "
    "expect the entry and every row in `closed`",
)


def _origin_session(origin, split=False, **args):
    sid = assert_ok(origin.request("session.new", **args))["id"]
    origin.wait_mounted(sid, "left")
    if split:
        assert_ok(origin.request("session.split", sid, mode="on"))
        origin.wait_mounted(sid, "right")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    return sid


def _attach(viewer, remote_origin, sid, *panes, **args):
    attached = ssh_bound_request(viewer, viewer.vocabulary.command("live.attach"), sid, host=remote_origin.host, **args)
    local = assert_ok(attached)["id"]
    viewer.wait_mounted(local, *(panes or ("left",)), timeout=OVER_SSH)
    return local


def _pane_ids(ctl, sid):
    return {s["kind"]: s["paneID"] for s in find_session(ctl.tree(), sid)["surfaces"] if s["kind"] in ("left", "right")}


def _ids(tree):
    return {node["id"] for node in sessions(tree)}


def _close_if_open(ctl, *ids):
    for sid in ids:
        if sid in _ids(ctl.tree()):
            assert_ok(ctl.request("session.close", sid))


def _by_origin(tree):
    return {node["remoteSessionID"]: node["id"] for node in sessions(tree) if node.get("remoteSessionID")}


def _forwards(remote_origin, verb, sid, pinned=True):
    """The viewer's ssh calls that ran `verb` (for example `session restart`) on origin session `sid`, each with a pane
    token unless `pinned` is false."""
    words = verb.split()
    return [
        argv
        for argv in remote_origin.client.invocations()
        if any(
            all(part in word for part in words) and sid in word and (not pinned or "--pane-id" in word)
            for word in argv
        )
    ]


def _kill(ctl):
    """The origin CLI's `live kill` words in `ctl`'s vocabulary."""
    return " ".join(ctl.vocabulary.cli("live", "kill"))


def _attached_group(origin, remote_viewer, remote_origin):
    """An origin session with one companion, attached as a group: the origin's ids and the rows here."""
    sid = _origin_session(origin)
    companion = assert_ok(origin.request("session.companion.new", sid, noSelect=True))["id"]
    origin.wait_mounted(companion, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: companion in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    reply = assert_ok(ssh_bound_request(
        remote_viewer, remote_viewer.vocabulary.command("live.attach.group"), sid, host=remote_origin.host
    ))
    (member,) = [row["id"] for row in reply["remoteGroup"]["companions"]]
    remote_viewer.wait_mounted(reply["id"], "left", timeout=OVER_SSH)
    remote_viewer.wait_mounted(member, "left", timeout=OVER_SSH)
    return sid, companion, reply["id"], member


@BOTH_ORIGINS
@pytest.mark.covers("session.terminate", "live.attach.group", "session.companion.new")
@TERMINATE_LOSES_TO_ENDED
def test_terminate_on_an_attached_row_ends_the_origin_session_and_closes_only_what_the_origin_ended(
    remote_origin, remote_viewer
):
    """The origin ends the session and its companion, and here both of their rows close."""
    origin = Ctl(remote_origin.instance)
    sid, companion, local, member = _attached_group(origin, remote_viewer, remote_origin)
    try:
        closed = assert_ok(ssh_bound_request(remote_viewer, "session.terminate", local))
        origin.wait_tree(lambda tree: sid not in _ids(tree), timeout=OVER_SSH)
        assert companion not in _ids(origin.tree())
        assert sorted(closed["closed"]) == sorted([local, member]), closed
        assert not set(_by_origin(remote_viewer.tree())) & {sid, companion}
    finally:
        _close_if_open(remote_viewer, member, local)
        _close_if_open(origin, companion, sid)


def _wait_linked(origin, viewer, sid, local):
    """Until the row has the origin's presentation: a status set there shows on the row."""
    assert_ok(origin.request("session.status", sid, status="blocked"))
    viewer.wait_tree(lambda tree: find_session(tree, local).get("status") == "blocked", timeout=OVER_SSH)


@BOTH_ORIGINS
@pytest.mark.covers("session.restart", "field:result.restart")
def test_restart_on_an_attached_row_restarts_the_origin_pane_and_names_the_local_one(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    try:
        _wait_linked(origin, remote_viewer, sid, local)
        pane = _pane_ids(remote_viewer, local)["left"]
        before = len(_forwards(remote_origin, "session restart", sid))
        reply = assert_ok(ssh_bound_request(remote_viewer, "session.restart", local, pane="left", command="cat"))
        assert reply["id"] == local and reply["restart"]["paneID"] == pane, reply
        assert reply["restart"]["newPid"] != reply["restart"]["oldPid"], reply
        assert len(_forwards(remote_origin, "session restart", sid)) == before + 1
        origin.wait_tree(lambda tree: find_session(tree, sid).get("foreground") == ["cat"], timeout=OVER_SSH)
        assert local in _ids(remote_viewer.tree())
        assert _pane_ids(remote_viewer, local)["left"] == pane
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("live.kill.pane")
def test_kill_on_an_attached_row_kills_the_origin_pane_and_a_stale_token_kills_nothing(remote_origin, remote_viewer):
    """A pinned kill with a stale token kills nothing; the right token kills the origin pane, in one forward."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, split=True)
    local = _attach(remote_viewer, remote_origin, sid, "left", "right")
    try:
        panes = _pane_ids(remote_viewer, local)
        stale = ssh_bound_request(
            remote_viewer, remote_viewer.vocabulary.command("live.kill.pane"), local,
            pane="right", force=True, paneID=panes["left"],
        )
        assert_error(stale, f"pane {panes['left']} is no longer the right pane; nothing was killed")
        assert find_session(origin.tree(), sid).get("hasSplit") is True
        before = len(_forwards(remote_origin, _kill(remote_viewer), sid))
        killed = ssh_bound_request(
            remote_viewer, remote_viewer.vocabulary.command("live.kill.pane"), local,
            pane="right", force=True, paneID=panes["right"],
        )
        assert assert_ok(killed)["id"] == local
        assert len(_forwards(remote_origin, _kill(remote_viewer), sid)) == before + 1
        origin.wait_tree(lambda tree: "hasSplit" not in find_session(tree, sid), timeout=OVER_SSH)
        remote_viewer.wait_tree(lambda tree: "hasSplit" not in find_session(tree, local), timeout=OVER_SSH)
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("live.kill")
def test_kill_with_no_token_on_an_attached_row_kills_the_origin_pane(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, split=True)
    local = _attach(remote_viewer, remote_origin, sid, "left", "right")
    try:
        before = len(_forwards(remote_origin, _kill(remote_viewer), sid))
        killed = ssh_bound_request(
            remote_viewer, remote_viewer.vocabulary.command("live.kill"), local, pane="right", force=True
        )
        assert assert_ok(killed)["id"] == local
        assert len(_forwards(remote_origin, _kill(remote_viewer), sid)) == before + 1
        origin.wait_tree(lambda tree: "hasSplit" not in find_session(tree, sid), timeout=OVER_SSH)
        remote_viewer.wait_tree(lambda tree: "hasSplit" not in find_session(tree, local), timeout=OVER_SSH)
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@pytest.mark.parametrize("remote_origin", ["instance"], indirect=True)
@pytest.mark.covers("session.restore", "field:tree.session.restoreCommand")
def test_restore_set_on_an_attached_row_pins_the_origin_pane(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    line = "printf '%s\\n' pinned-on-origin"
    try:
        before = len(_forwards(remote_origin, "session restore", sid))
        assert_ok(ssh_bound_request(remote_viewer, "session.restore", local, mode="set", command=line))
        assert len(_forwards(remote_origin, "session restore", sid)) == before + 1
        origin.wait_tree(lambda tree: find_session(tree, sid).get("restoreCommand") == line, timeout=OVER_SSH)
        assert "restoreCommand" not in find_session(remote_viewer.tree(), local)
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@pytest.mark.parametrize("remote_origin", [HEADLESS_ORIGIN], indirect=True)
@pytest.mark.covers("session.restore")
def test_restore_on_a_row_from_ngterm_headless_is_refused(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    try:
        reply = ssh_bound_request(remote_viewer, "session.restore", local, mode="set", command="true")
        assert_error(reply, "ngterm-headless keeps every pane running")
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("session.companion.convert")
def test_convert_on_an_attached_row_makes_the_parent_on_the_origin_and_nests_the_row_under_it(
    remote_origin, remote_viewer
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    parent = None
    origin_parent = None
    try:
        before = len(_forwards(remote_origin, "session convert", sid, pinned=False))
        reply = assert_ok(ssh_bound_request(remote_viewer, "session.companion.convert", local))
        parent = reply["parent"]
        assert reply["id"] == local, reply
        assert len(_forwards(remote_origin, "session convert", sid, pinned=False)) == before + 1
        origin_parent = find_session(origin.tree(), sid)["parent"]
        tree = remote_viewer.tree()
        assert find_session(tree, local)["parent"] == parent
        assert _by_origin(tree)[origin_parent] == parent
    finally:
        _close_if_open(remote_viewer, local, *([parent] if parent else []))
        _close_if_open(origin, sid, *([origin_parent] if origin_parent else []))


@BOTH_ORIGINS
@pytest.mark.covers("session.duplicate")
def test_duplicate_on_an_attached_row_creates_the_copy_on_the_origin_and_attaches_it_after_the_row(
    remote_origin, remote_viewer
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    copy = None
    created = set()
    try:
        before = len(_forwards(remote_origin, "session new", sid, pinned=False))
        mine = _ids(origin.tree())
        copy = assert_ok(ssh_bound_request(remote_viewer, "session.duplicate", local))["id"]
        assert len(_forwards(remote_origin, "session new", sid, pinned=False)) == before + 1
        created = _ids(origin.tree()) - mine
        assert len(created) == 1, created
        tree = remote_viewer.tree()
        assert _by_origin(tree)[next(iter(created))] == copy
        order = [node["id"] for node in sessions(tree)]
        assert order.index(copy) == order.index(local) + 1, order
    finally:
        _close_if_open(remote_viewer, *([copy] if copy else []), local)
        _close_if_open(origin, *created, sid)


@BOTH_ORIGINS
@pytest.mark.since("0.47.1")
@pytest.mark.covers("session.duplicate", "field:tree.session.cwd")
def test_duplicate_of_an_attached_row_with_a_silent_program_starts_in_the_folder_of_the_origin(
    remote_origin, remote_viewer, tmp_path
):
    """The program reports no directory, so only the folder that the origin listed can name one (upstream's #1243)."""
    origin = Ctl(remote_origin.instance)
    folder = tmp_path / "origin-folder"
    folder.mkdir()
    sid = _origin_session(origin, cwd=str(folder), command="sleep 600")
    local = _attach(remote_viewer, remote_origin, sid)
    copy = None
    created = set()
    try:
        mine = _ids(origin.tree())
        copy = assert_ok(ssh_bound_request(remote_viewer, "session.duplicate", local))["id"]
        created = _ids(origin.tree()) - mine
        (fresh,) = created
        for ctl, row in ((origin, fresh), (remote_viewer, copy)):
            # the shell of the copy can report the folder with its links resolved
            assert os.path.realpath(find_session(ctl.tree(), row)["cwd"]) == os.path.realpath(folder)
    finally:
        _close_if_open(remote_viewer, *([copy] if copy else []), local)
        _close_if_open(origin, *created, sid)


test_duplicate_of_an_attached_row_with_a_silent_program_starts_in_the_folder_of_the_origin_below_the_level = (
    ported_ahead(test_duplicate_of_an_attached_row_with_a_silent_program_starts_in_the_folder_of_the_origin)
)


@BOTH_ORIGINS
@pytest.mark.covers("session.split", "session.split.close")
def test_a_split_on_an_attached_row_is_made_and_closed_on_the_origin_and_its_pane_attaches_here(
    remote_origin, remote_viewer
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    try:
        _wait_linked(origin, remote_viewer, sid, local)
        before = len(_forwards(remote_origin, "session split", sid, pinned=False))
        assert assert_ok(ssh_bound_request(remote_viewer, "session.split", local, mode="on"))["id"] == local
        assert len(_forwards(remote_origin, "session split", sid, pinned=False)) == before + 1
        origin.wait_tree(lambda tree: find_session(tree, sid).get("hasSplit") is True, timeout=OVER_SSH)
        remote_viewer.wait_mounted(local, "right", timeout=OVER_SSH)
        assert_ok(ssh_bound_request(remote_viewer, "session.split.close", local))
        assert len(_forwards(remote_origin, "session split", sid, pinned=False)) == before + 2
        origin.wait_tree(lambda tree: "hasSplit" not in find_session(tree, sid), timeout=OVER_SSH)
        remote_viewer.wait_tree(lambda tree: "hasSplit" not in find_session(tree, local), timeout=OVER_SSH)
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("live.attach", "field:tree.session.hasSplit", "field:tree.session.splitFocused")
def test_a_split_the_origin_adds_after_the_attach_shows_here_and_leaves_the_focus_on_the_left(
    remote_origin, remote_viewer
):
    """The origin's own split focuses its new pane; here the pane attaches with no request sent back to the origin and
    the focus stays on the left pane."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)
    try:
        _wait_linked(origin, remote_viewer, sid, local)
        before = len(_forwards(remote_origin, "session split", sid, pinned=False))
        assert_ok(origin.request("session.split", sid, mode="on"))
        origin.wait_mounted(sid, "right")
        assert find_session(origin.tree(), sid)["splitFocused"] is True, "a new split focuses its right pane"
        remote_viewer.wait_mounted(local, "right", timeout=OVER_SSH)
        node = find_session(remote_viewer.tree(), local)
        active = {surface["kind"]: surface.get("active") for surface in node["surfaces"]}
        assert (node.get("hasSplit"), node.get("splitFocused"), active["left"], active["right"]) == (
            True, False, True, False
        ), node
        assert len(_forwards(remote_origin, "session split", sid, pinned=False)) == before
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


def _scratch(tree, sid):
    return next((s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "scratch"), None)


def _scratch_shown(tree, sid):
    scratch = _scratch(tree, sid)
    return scratch is not None and scratch["visible"]


@BOTH_ORIGINS
@pytest.mark.covers("session.scratch", "field:tree.session.scratchPaneID")
def test_the_scratch_of_an_attached_row_runs_on_its_origin(remote_origin, remote_viewer):
    """Upstream's scratch forward and `applyOriginScratch`: `session.scratch` on the row runs once on the origin, the
    row shows the origin's scratch under a key of its own, and hides it once the origin hides it."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    local = _attach(remote_viewer, remote_origin, sid)

    try:
        # the origin's layout, which says it can show its scratch here, comes with the stream
        remote_viewer.wait_tree(
            lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected",
            timeout=OVER_SSH,
        )
        before = len(_forwards(remote_origin, "scratch", sid, pinned=False))
        assert_ok(ssh_bound_request(remote_viewer, "session.scratch", local, mode="on"))
        assert len(_forwards(remote_origin, "scratch", sid, pinned=False)) == before + 1
        origin.wait_tree(lambda tree: _scratch_shown(tree, sid), timeout=OVER_SSH)
        remote_viewer.wait_tree(lambda tree: _scratch_shown(tree, local), timeout=OVER_SSH)
        remote_viewer.wait_mounted(local, "scratch", timeout=OVER_SSH)
        origin_scratch = find_session(origin.tree(), sid)["scratchPaneID"]
        assert _scratch(remote_viewer.tree(), local)["paneID"] != origin_scratch
        assert_ok(ssh_bound_request(remote_viewer, "session.scratch", local, mode="off"))
        origin.wait_tree(lambda tree: not _scratch_shown(tree, sid), timeout=OVER_SSH)
        remote_viewer.wait_tree(lambda tree: not _scratch_shown(tree, local), timeout=OVER_SSH)
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


def _scratch_clients(origin, sid):
    """How many clients the origin's live session of `sid`'s scratch has: 0 while the origin has no count yet (upstream
    leaves `clients` out of such a row)."""
    key = find_session(origin.tree(), sid)["scratchPaneID"].replace("-", "").lower()
    listed = assert_ok(origin.request(origin.vocabulary.command("live.list")))[origin.vocabulary.result_key]["entries"]
    return next(entry.get("clients", 0) for entry in listed if entry["daemon"].endswith(key))


@BOTH_ORIGINS
@pytest.mark.covers("session.scratch", "field:tree.session.scratchPaneID", "live.list")
def test_two_rows_of_one_origin_session_each_attach_its_scratch_under_a_key_of_their_own(
    remote_origin, remote_viewer, launch
):
    """Upstream's fix "give each attached row its own key for the origin scratch" (#999): two machines attach one
    origin session, and each row shows the origin's one scratch through an attach of its own, so neither drops the
    other's."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    first = _attach(remote_viewer, remote_origin, sid)
    other = launch(path_prefix=remote_origin.viewer_path)
    second = _attach(other, remote_origin, sid)
    try:
        for viewer, row in ((remote_viewer, first), (other, second)):
            viewer.wait_tree(
                lambda tree, row=row: (find_session(tree, row).get("presentation") or {}).get("state") == "connected",
                timeout=OVER_SSH,
            )
        assert_ok(ssh_bound_request(remote_viewer, "session.scratch", first, mode="on"))
        origin.wait_tree(lambda tree: _scratch_shown(tree, sid), timeout=OVER_SSH)
        # the origin app shows the scratch itself and holds one more client than ngterm-headless
        clients = 2 if remote_origin.kind == "headless" else 3
        for viewer, row in ((remote_viewer, first), (other, second)):
            viewer.wait_tree(lambda tree, row=row: _scratch_shown(tree, row), timeout=OVER_SSH)
            viewer.wait_mounted(row, "scratch", timeout=OVER_SSH)
        wait_until(lambda: _scratch_clients(origin, sid) >= clients, timeout=OVER_SSH)
        keys = {_scratch(remote_viewer.tree(), first)["paneID"], _scratch(other.tree(), second)["paneID"]}
        assert len(keys) == 2 and find_session(origin.tree(), sid)["scratchPaneID"] not in keys, keys

        assert_ok(ssh_bound_request(other, "session.scratch", second, mode="off"))
        origin.wait_tree(lambda tree: not _scratch_shown(tree, sid), timeout=OVER_SSH)
        for viewer, row in ((remote_viewer, first), (other, second)):
            viewer.wait_tree(lambda tree, row=row: not _scratch_shown(tree, row), timeout=OVER_SSH)
    finally:
        _close_if_open(other, second)
        _close_if_open(remote_viewer, first)
        _close_if_open(origin, sid)


@pytest.mark.parametrize("remote_origin", [HEADLESS_ORIGIN], indirect=True)
@pytest.mark.covers("session.companion.move", "field:tree.session.parent")
def test_a_companion_move_on_an_attached_row_moves_it_on_the_origin_then_here(remote_origin, remote_viewer):
    """The attached companion goes under another row attached from the same origin: the origin moves its own
    companion under its own session, and the row here then sits under the other row (upstream's `.moveCompanion`)."""
    origin = Ctl(remote_origin.instance)
    sid, companion, local, member = _attached_group(origin, remote_viewer, remote_origin)
    other = _origin_session(origin)
    other_local = _attach(remote_viewer, remote_origin, other)
    try:
        before = len(_forwards(remote_origin, "session move", companion, pinned=False))
        reply = assert_ok(ssh_bound_request(remote_viewer, "session.companion.move", member, parent=other_local))
        assert (reply["id"], reply["parent"]) == (member, other_local), reply
        assert len(_forwards(remote_origin, "session move", companion, pinned=False)) == before + 1
        origin.wait_tree(lambda tree: find_session(tree, companion).get("parent") == other, timeout=OVER_SSH)
        tree = remote_viewer.tree()
        assert find_session(tree, member)["parent"] == other_local
        assert [node["id"] for node in sessions(tree) if node.get("parent") == local] == []
    finally:
        _close_if_open(remote_viewer, member, local, other_local)
        _close_if_open(origin, companion, sid, other)


@pytest.mark.parametrize("remote_origin", [HEADLESS_ORIGIN], indirect=True)
@pytest.mark.covers("session.companion.move")
def test_a_companion_move_of_an_attached_row_under_a_local_session_is_refused_here(remote_origin, remote_viewer):
    """A session of this machine cannot take a companion of another: the refusal comes before any ssh call."""
    origin = Ctl(remote_origin.instance)
    sid, companion, local, member = _attached_group(origin, remote_viewer, remote_origin)
    here = assert_ok(remote_viewer.request("session.new", noSelect=True))["id"]
    try:
        before = len(_forwards(remote_origin, "session move", companion, pinned=False))
        assert_error(
            remote_viewer.request("session.companion.move", member, parent=here),
            "a companion moves only under a session from the same host",
        )
        assert len(_forwards(remote_origin, "session move", companion, pinned=False)) == before
        assert find_session(remote_viewer.tree(), member)["parent"] == local
        assert find_session(origin.tree(), companion)["parent"] == sid
    finally:
        _close_if_open(remote_viewer, member, local, here)
        _close_if_open(origin, companion, sid)
