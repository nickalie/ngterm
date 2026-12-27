"""Attach Remote over the harness's own sshd (`remote_origin`): `live tree HOST` lists the origin's sessions, `live
attach` makes a row here that names its host, a line typed at either end runs in the origin's shell and shows at both,
a row closed here leaves the session running on the origin and attaches again with what it printed, and a parent the
origin respawns under its companions keeps its row here, attached to the new shell.

The typed lines are shell-neutral, as the origin's panes run the account's login shell."""

import shlex

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.remote_origin import BOTH_ORIGINS, HEADLESS_ORIGIN, ssh_bound_request

pytestmark = [
    pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's sessions must be Live"),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0


def _origin_session(origin, name):
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    _wait_listed(origin, sid)
    return sid


def _wait_listed(origin, sid):
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )


def _lead(tree, local):
    (left,) = [surface for surface in find_session(tree, local)["surfaces"] if surface["kind"] == "left"]
    return left.get("lead")


def _reattached_as_follower(tree, local):
    (left,) = [surface for surface in find_session(tree, local)["surfaces"] if surface["kind"] == "left"]
    return left.get("lead") == "follower" and "attachEnded" not in left


def _connected(tree, local):
    """The presentation stream is a separate ssh: until its first snapshot, the row cannot tell a later respawn."""
    return find_session(tree, local).get("presentation", {}).get("state") == "connected"


def _attach(viewer, host, sid):
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=host))["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    viewer.wait_tree(lambda tree: _lead(tree, local) == "leader" and _connected(tree, local), timeout=OVER_SSH)
    return local


def _close_if_open(ctl, *ids):
    for sid in ids:
        if sid is not None and sid in session_ids(ctl.tree()):
            assert_ok(ctl.request("session.close", sid))


@BOTH_ORIGINS
@pytest.mark.covers(
    "live.attach", "live.tree", "behavior:live.tree.remote-host", "field:tree.session.remoteHost", "session.type",
    "session.text",
)
def test_a_line_typed_at_either_end_runs_on_the_origin_and_shows_at_both(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "typed-both-ways")
    local = None
    try:
        listed = assert_ok(ssh_bound_request(remote_viewer, "live.tree", host=remote_origin.host))["remote"]
        assert listed["host"] == remote_origin.host
        assert sid in {row["id"] for row in listed["sessions"]}, listed

        local = _attach(remote_viewer, remote_origin.host, sid)
        node = find_session(remote_viewer.tree(), local)
        assert node["remoteHost"] == remote_origin.host
        assert node["remoteSessionID"] == sid

        assert_ok(remote_viewer.request("session.type", local, text="printf 'viewer-%s\\n' typed\n"))
        origin.wait_text(sid, r"(?m)^viewer-typed$", timeout=OVER_SSH)
        remote_viewer.wait_text(local, r"(?m)^viewer-typed$", timeout=OVER_SSH)

        assert_ok(origin.request("session.type", sid, text="printf 'origin-%s\\n' typed\n"))
        remote_viewer.wait_text(local, r"(?m)^origin-typed$", timeout=OVER_SSH)
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.upstream_bug(
    "reattach-during-alternate-screen-loses-primary-screen",
    reason="zmx's attach snapshot holds the active screen alone, so the end of a full-screen program shows an empty "
    "screen on the viewer (upstream's docs/backlog item of this name)",
)
@pytest.mark.covers("live.attach", "session.text")
def test_a_viewer_that_attaches_under_a_full_screen_program_shows_the_lines_below_after_its_end(
    remote_origin, remote_viewer
):
    origin = Ctl(remote_origin.instance)
    script = (
        "i=0; while [ $i -lt 60 ]; do echo below-$i; i=$((i+1)); done; "
        "printf '\\033[?1049h\\033[H\\033[2Jfull-screen'; read x; printf '\\033[?1049lafter'; read x"
    )
    sid = assert_ok(origin.request("session.new", command=f"sh -c {shlex.quote(script)}"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        _wait_listed(origin, sid)
        origin.wait_text(sid, r"\Afull-screen", timeout=OVER_SSH)

        local = _attach(remote_viewer, remote_origin.host, sid)
        remote_viewer.wait_text(local, r"\Afull-screen", timeout=OVER_SSH)
        # without `all` the text is what the viewer's own terminal shows
        assert "below-" not in assert_ok(remote_viewer.request("session.text", local))["text"]

        assert_ok(remote_viewer.request("session.type", local, text="\n"))
        remote_viewer.wait_text(local, r"(?m)^below-58\s*\nbelow-59\s*\nafter", timeout=OVER_SSH)
        assert "full-screen" not in assert_ok(remote_viewer.request("session.text", local))["text"]
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.progress", "field:tree.session.progress", "event:progress", "live.attach")
def test_progress_written_on_the_origin_shows_on_the_attached_row(remote_origin, remote_viewer):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "progress")
    local = None
    try:
        local = _attach(remote_viewer, remote_origin.host, sid)
        cursor = remote_viewer.events_baseline()
        assert_ok(origin.request("session.progress", sid, mode="set", percent=42))
        written = [{"pane": "left", "state": "set", "percent": 42}]
        remote_viewer.wait_tree(lambda tree: find_session(tree, local).get("progress") == written)
        assert_ok(origin.request("session.progress", sid, mode="clear"))
        remote_viewer.wait_tree(lambda tree: "progress" not in find_session(tree, local))
        cleared = {"pane": "left", "transition": "cleared", "reason": "remove"}
        remote_viewer.wait_event(cursor, "progress", {"session": local, "payload": cleared})
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@pytest.mark.parametrize("remote_origin", [HEADLESS_ORIGIN], indirect=True)
@pytest.mark.since("0.47.0")
@pytest.mark.covers("field:tree.session.progress", "event:progress", "live.attach", "session.close")
def test_a_headless_origin_keeps_its_progress_when_the_leading_viewer_goes(remote_origin, remote_viewer):
    """The origin's own terminal attaches again when the viewer that leads the pane goes, while the program runs on: the
    report stays until 15 s after the program's last one. The program reports all the time until the origin leads again,
    so a slow attach does not end the report."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "kept-progress")
    local = None
    try:
        program = RecordingProgram(origin, None)
        assert_ok(origin.request("session.type", sid, text=program.shell_line))
        local = _attach(remote_viewer, remote_origin.host, sid)
        origin.wait_tree(lambda tree: _lead(tree, sid) == "follower", timeout=OVER_SSH)
        cursor = origin.events_baseline()
        program.repeat("\x1b]9;4;1;42\x07")
        reported = [{"pane": "left", "state": "set", "percent": 42}]
        origin.wait_tree(lambda tree: find_session(tree, sid).get("progress") == reported)
        assert_ok(remote_viewer.request("session.close", local))
        local = None
        origin.wait_tree(lambda tree: _lead(tree, sid) == "leader", timeout=OVER_SSH)
        # the last report: no repeat follows it
        program.write("\x1b]9;4;1;42\x07")
        cleared = origin.wait_event(
            cursor, "progress", lambda event: event["payload"]["transition"] == "cleared", timeout=OVER_SSH
        )
        assert cleared["payload"]["reason"] == "expired"
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("live.attach", "session.close", "event:remote.opened", "event:remote.closed", "session.text")
def test_a_row_closed_here_leaves_the_origin_session_running_and_attaches_again_with_its_output(
    remote_origin, remote_viewer
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "detach-reattach")
    first = again = None
    cursor = remote_viewer.events_baseline()
    try:
        first = _attach(remote_viewer, remote_origin.host, sid)
        opened = remote_viewer.wait_event(cursor, "remote.opened", {"session": first})
        assert_ok(remote_viewer.request("session.type", first, text="printf 'before-%s\\n' detach\n"))
        origin.wait_text(sid, r"(?m)^before-detach$", timeout=OVER_SSH)

        assert_ok(remote_viewer.request("session.close", first))
        closed = remote_viewer.wait_event(cursor.past(opened), "remote.closed", {"session": first})
        assert closed["payload"]["remoteSessionID"] == sid
        first = None
        _wait_listed(origin, sid)
        assert_ok(origin.request("session.type", sid, text="printf 'while-%s\\n' detached\n"))
        origin.wait_text(sid, r"(?m)^while-detached$")

        again = _attach(remote_viewer, remote_origin.host, sid)
        shown = [node["id"] for node in sessions(remote_viewer.tree()) if node.get("remoteSessionID") == sid]
        assert shown == [again], shown
        remote_viewer.wait_text(again, r"(?m)^before-detach$", timeout=OVER_SSH)
        remote_viewer.wait_text(again, r"(?m)^while-detached$", timeout=OVER_SSH)
        assert_ok(remote_viewer.request("session.type", again, text="printf 'after-%s\\n' reattach\n"))
        origin.wait_text(sid, r"(?m)^after-reattach$", timeout=OVER_SSH)
    finally:
        _close_if_open(remote_viewer, first, again)
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("live.attach", "behavior:live.present.respawn-reattach", "session.lead", "session.type")
def test_a_parent_the_origin_respawns_keeps_its_row_here_attached_to_the_new_shell(remote_origin, remote_viewer):
    """The parent's shell exits while it has a companion, so the origin starts a new one under the same daemon name and
    publishes the respawn: the viewer's attach, which ended cleanly with the old shell, attaches to the new one. The
    origin's own pane leads the new shell, so the viewer takes the lead before it types."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "respawned-parent")
    companion = assert_ok(origin.request("session.companion.new", sid, noSelect=True))["id"]
    local = None
    try:
        origin.wait_mounted(companion, "left")
        local = _attach(remote_viewer, remote_origin.host, sid)

        assert_ok(remote_viewer.request("session.type", local, text="exit\n"))
        # the clean exit can come before the origin's respawn frame, so the pane may show "ended" for a moment
        remote_viewer.wait_tree(lambda tree: _reattached_as_follower(tree, local), timeout=OVER_SSH)
        assert sid in session_ids(origin.tree())

        assert_ok(remote_viewer.request("session.lead", local))
        remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "leader", timeout=OVER_SSH)
        assert_ok(remote_viewer.request("session.type", local, text="printf 'respawned-%s\\n' shell\n"))
        origin.wait_text(sid, r"(?m)^respawned-shell$", timeout=OVER_SSH)
        remote_viewer.wait_text(local, r"(?m)^respawned-shell$", timeout=OVER_SSH)
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, companion, sid)
