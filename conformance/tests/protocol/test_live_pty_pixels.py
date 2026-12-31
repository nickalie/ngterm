"""The PTY of a live session has the pixel size that answers `CSI 14 t` (Ghostty's `TIOCGWINSZ`), so a program that reads
the one or the other, as `kitten icat` does, sees the same screen. The size is that of the client that leads, also of a
viewer over ssh, and each change is one SIGWINCH."""

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.pty_sizes import PtySizes, Size
from agterm_conformance.remote_origin import BOTH_ORIGINS, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the pane must be Live"),
    pytest.mark.requires("posix-command-line", reason="Windows' pseudoconsole has no pixels"),
    pytest.mark.upstream_bug(
        "live-pty-without-pixels",
        reason="PTYProcess.swift sets ws_xpixel and ws_ypixel of a live session's PTY to 0, where Ghostty sets its "
        "pixels",
    ),
]

LIVE = {"restoreMode": "live"}
OVER_SSH = 30.0


@pytest.fixture(scope="module")
def live(adapter):
    instance = adapter.launch(settings=LIVE)
    try:
        yield Ctl(instance)
    finally:
        adapter.stop(instance)


def _start(ctl, tmp_path):
    """A live session that logs its sizes, once the pane shows it."""
    sizes = PtySizes(tmp_path)
    sid = assert_ok(ctl.request("session.new", command=sizes.command))["id"]
    ctl.wait_mounted(sid, "left")
    sizes.after(0)
    return sid, sizes


def _asked(ctl, sid, sizes):
    """All sizes, the last one asked for now, so each signal before it is in the list."""
    def keys():
        return sum(size.kind == "key" for size in sizes.seen())

    count = keys()
    assert_ok(ctl.request("session.type", sid, text="?"))
    wait_until(lambda: keys() > count)
    return sizes.seen()


def _at(kind, size):
    return Size(kind, size.columns, size.rows, size.cell)


def _lead(tree, sid):
    (left,) = [surface for surface in find_session(tree, sid)["surfaces"] if surface["kind"] == "left"]
    return left.get("lead")


@pytest.mark.covers("behavior:live.pty-pixels", "font.inc")
def test_the_pixels_of_a_live_sessions_pty_are_those_the_terminal_reports(live, tmp_path):
    sid, sizes = _start(live, tmp_path)
    steps = 2
    for step in range(steps):
        seen = sizes.seen()
        assert_ok(live.request("font.inc", sid))
        assert sizes.after(len(seen))[0].cell[1] > seen[-1].cell[1], (step, seen)
    kinds = [size.kind for size in sizes.seen()]
    assert kinds == ["start"] + ["winch"] * steps, f"one new font size, one SIGWINCH: {sizes.seen()}"
    assert_ok(live.request("session.close", sid))


@pytest.mark.covers("behavior:live.pty-pixels", "session.lead")
def test_the_client_that_leads_gives_the_pty_its_pixels_in_one_signal(live, tmp_path):
    sid, sizes = _start(live, tmp_path)
    live.wait_own_lead(sid, "left")
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    rows = assert_ok(live.request(live.vocabulary.command("live.list")))[live.vocabulary.result_key]["entries"]
    (daemon,) = [row["daemon"] for row in rows if row.get("sessionID") == sid and row["pane"] == "left"]
    own, theirs = sizes.seen()[-1], Size("winch", 100, 30, (7, 15))
    before = _asked(live, sid, sizes)
    terminal = {"columns": theirs.columns, "rows": theirs.rows, "cell": theirs.cell}
    with live.vocabulary.leading_client(live.instance, endpoint, daemon, terminal=terminal):
        live.wait_tree(lambda tree: _lead(tree, sid) == "follower")
        led = _asked(live, sid, sizes)
        assert led[len(before):] == [theirs, _at("key", theirs)]
        assert_ok(live.request("session.lead", sid))
        live.wait_tree(lambda tree: _lead(tree, sid) == "leader")
        assert _asked(live, sid, sizes)[len(led):] == [_at("winch", own), _at("key", own)]
    assert_ok(live.request("session.close", sid))


@pytest.mark.covers("behavior:live.pty-pixels", "behavior:restore.live-session-survives-relaunch")
def test_a_relaunch_of_the_app_keeps_the_pixels_and_signals_nothing(launch, tmp_path):
    ctl = launch(settings=LIVE)
    sid, sizes = _start(ctl, tmp_path)
    before = _asked(ctl, sid, sizes)

    ctl = launch.relaunch(ctl)

    ctl.wait_mounted(sid, "left")
    ctl.wait_own_lead(sid, "left")
    assert _asked(ctl, sid, sizes)[len(before):] == [before[-1]], "the last size known, with no SIGWINCH"
    assert_ok(ctl.request("session.close", sid))


@BOTH_ORIGINS
@pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd")
@pytest.mark.covers("behavior:live.pty-pixels", "live.attach", "font.inc")
def test_a_viewer_over_ssh_gives_the_origins_pty_the_pixels_of_its_cells(remote_origin, remote_viewer, tmp_path):
    origin = Ctl(remote_origin.instance)
    sid, sizes = _start(origin, tmp_path)
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    attached = ssh_bound_request(
        remote_viewer, remote_viewer.vocabulary.command("live.attach"), sid, host=remote_origin.host
    )
    local = assert_ok(attached)["id"]
    remote_viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "leader", timeout=OVER_SSH)
    before = _asked(origin, sid, sizes)
    assert_ok(remote_viewer.request("font.inc", local))
    larger = sizes.after(len(before), timeout=OVER_SSH)[0]
    assert larger.cell[1] > before[-1].cell[1], (before, larger)
    assert_ok(remote_viewer.request("session.close", local))
    assert_ok(origin.request("session.close", sid))
