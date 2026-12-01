"""The host-agent reads a headless origin serves (upstream's agterm-server, `ngterm-headless` here) as an app with
windows does, so an agent running on that host can drive its own sessions (#999): `surface.cursor` reads a pane's
screen, `session.text --lines` reaches the scrollback, `events.read` answers the origin's own events, `session.info`
expires there, the tree names each pane's foreground program, and the live group covers the origin's sessions."""

import pytest
from agterm_conformance.match import assert_error, assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the remote origin's sshd is POSIX only"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]


def _session(origin, **args):
    sid = assert_ok(origin.request("session.new", **args))["id"]
    origin.wait_mounted(sid, "left")
    return sid


@pytest.mark.covers("surface.cursor", "field:result.cursor")
def test_surface_cursor_reads_a_pane_of_the_origin(remote_origin):
    """Upstream's `cursorReadsTheColumnFromThePaneDaemonsScreen` and its refusals: upstream's server took
    `surface.cursor` off the commands only a window carries out."""
    origin = Ctl(remote_origin.instance)
    sid = _session(origin)
    left = f"surface:{sid}:left"
    read = assert_ok(origin.request("surface.cursor", left))
    assert read["id"] == left and isinstance(read["cursor"]["column"], int), read
    token = next(s for s in find_session(origin.tree(), sid)["surfaces"] if s["kind"] == "left")["paneID"]
    assert assert_ok(origin.request("surface.cursor", sid, paneID=token))["id"] == left
    assert_error(origin.request("surface.cursor", "quick"), "surface not available: quick")
    assert_error(origin.request("surface.cursor", left, paneID="tok"),
                 "surface.cursor: --pane-id takes a session target")
    assert_error(origin.request("surface.cursor", sid, paneID="tok"), "unknown pane id: tok")
    assert_error(origin.request("surface.cursor", "nonsense"), "invalid surface: nonsense")
    overlay = f"surface:{sid}:overlay"
    assert_error(origin.request("surface.cursor", overlay), f"surface not available: {overlay}")
    assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("session.text", "field:result.text")
def test_text_lines_reach_the_scrollback_on_the_origin(remote_origin):
    """Upstream's `textLinesReachScrollbackAboveTheScreen`: `--lines` counts back from the end of the whole buffer."""
    origin = Ctl(remote_origin.instance)
    sid = _session(origin)
    assert_ok(origin.request("session.type", sid, text="seq 1 200\n"))
    origin.wait_text(sid, r"(?m)^200$")
    lines = assert_ok(origin.request("session.text", sid, lines=150))["text"].splitlines()
    assert "60" in lines and "200" in lines, lines
    assert "60" not in assert_ok(origin.request("session.text", sid))["text"].splitlines()
    assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("events.read", "event:session.created")
def test_events_read_answers_the_origins_own_events(remote_origin):
    """Upstream's server event ring: a session made on the origin is read back as its event, which `session wait`
    polls."""
    origin = Ctl(remote_origin.instance)
    cursor = origin.events_baseline()
    sid = assert_ok(origin.request("session.new"))["id"]
    assert origin.wait_event(cursor, "session.created", {"session": sid})["session"] == sid
    assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("session.info", "field:tree.session.info")
def test_session_info_expires_on_the_origin(remote_origin):
    """Upstream's `session.info` auto-hide, now served on the server: the line leaves the tree once its time is up."""
    origin = Ctl(remote_origin.instance)
    sid = _session(origin)
    assert_ok(origin.request("session.info", sid, mode="set", text="building", hideAfter=1))
    assert find_session(origin.tree(), sid).get("info") == "building"
    origin.wait_tree(lambda tree: "info" not in find_session(tree, sid))
    assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("tree", "field:tree.session.foreground", "field:tree.session.foregroundShell")
def test_the_tree_names_each_panes_foreground_on_the_origin(remote_origin):
    """Upstream's `theTreeReportsEachPanesForegroundProgramOrShell`: the program a pane runs, else the shell at its
    prompt."""
    origin = Ctl(remote_origin.instance)
    sid = _session(origin, command="cat")
    origin.wait_tree(lambda tree: find_session(tree, sid).get("foreground") == ["cat"])
    assert "foregroundShell" not in find_session(origin.tree(), sid)
    assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("live.list", "live.screen")
def test_the_live_group_covers_the_origins_sessions(remote_origin):
    """Upstream's `zmx list` and `zmx screen` over the server's daemons: each pane's live session is listed as
    claimed and running, and its screen reads back."""
    origin = Ctl(remote_origin.instance)
    sid = _session(origin)
    vocabulary = origin.vocabulary
    assert_ok(origin.request("session.type", sid, text="echo host-read-marker\n"))
    origin.wait_text(sid, r"(?m)^host-read-marker$")

    def row():
        entries = assert_ok(origin.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
        return next((entry for entry in entries if entry.get("sessionID") == sid), None)

    listed = wait_until(row)
    assert (listed["state"], listed["observation"], listed["pane"]) == ("claimed", "running", "left"), listed
    screen = assert_ok(origin.request(vocabulary.command("live.screen"), name=listed["daemon"]))
    assert "host-read-marker" in screen["text"], screen
    assert_ok(origin.request("session.close", sid))
