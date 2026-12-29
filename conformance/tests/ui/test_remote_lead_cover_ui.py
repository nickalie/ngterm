"""The lead cover of a pane attached from another machine while its link drops (upstream's #1066, #1071, #1095 and
#1100), on a POSIX origin (`remote_origin`, the staged `ngterm-headless`).

A client on the origin claims the lead, so the viewer's pane follows and shows the cover. The test then ends the
viewer's ssh connections, as a dropped link does:

- The reattach of the reconnect claims nothing: its cover reads "Reconnecting…", not "Taking over…", and offers the
  takeover. A key, a click on the cover or `ngtermctl session lead` during the reattach takes the lead at its first
  report. With none, the pane follows again.
- While the origin does not answer, the pane waits to reconnect: a click on its cover and one on the reconnect panel
  retry at once and claim nothing.
- A dashboard cell's cover offers no takeover and lets a click through to the cell.
- A screen reader gets no text from the pane below a cover, as the cover hides it from everyone.

A slow link holds the reattach open while the test acts: the viewer's ssh holds the reattach's first call (its
`ssh -G` probe) until the block ends."""

import os
import re
import shlex
import time
from contextlib import contextmanager

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.45.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-any-shell", reason="the origin's session must be Live in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]

COVER = "pane-lead-cover-{pane}"
NOTICE = "remote-pane-notice-{pane}"
HINT = "Press any key or click to use it here"
FOLLOWING = "In use on the machine it runs on"
RECONNECTING = "Reconnecting…"
# A probe of an origin whose sshd does not answer fails at the viewer's ConnectTimeout (10 s); with room for a loaded
# host.
PROBE_TIMEOUT = 60.0
# Time for a change to show in the window, which takes a frame or two: a claiming reattach on the cover, new output.
TAKE_WINDOW = 2.0


def _left(tree, sid):
    return next(surface for surface in find_session(tree, sid)["surfaces"] if surface["kind"] == "left")


def _lead(tree, sid):
    return _left(tree, sid).get("lead")


def _reconnect(viewer, local):
    return _left(viewer.tree(), local).get("reconnect") or {}


def _words(ui, cover):
    """The cover's own words, its title and hint, without the reconnect panel under it."""
    return ui.find(cover).name or ""


def _holds(check, duration):
    """Fail at once when `check` does within `duration`."""
    deadline = time.monotonic() + duration
    while time.monotonic() < deadline:
        check()
        time.sleep(0.1)


def _reads_reconnecting(ui, cover):
    covers = ui.all(cover)
    assert covers, "the cover went away during the reattach"
    words = covers[0].name or ""
    assert RECONNECTING in words, words


def _attach(remote_origin, viewer, name):
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
    )
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"))
    viewer.wait_tree(lambda tree: _lead(tree, local) == "leader")
    return origin, sid, local


@contextmanager
def _origin_leads(origin, sid):
    """A client on the origin claims the lead of the session's left pane, so the viewer's pane follows."""
    vocabulary = origin.vocabulary
    endpoint = assert_ok(origin.request(vocabulary.command("live.tree")))["remote"]["endpoint"]
    rows = assert_ok(origin.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
    (daemon,) = [row["daemon"] for row in rows if row.get("sessionID") == sid and row["pane"] == "left"]
    with vocabulary.leading_client(origin.instance, endpoint, daemon) as client:
        yield client


def _replace(wrapper, text):
    # a new inode: a held shell still reads the script it started with, and a new ssh never reads a partial one
    temporary = wrapper.with_name(f".{wrapper.name}.tmp")
    temporary.write_text(text)
    temporary.chmod(0o755)
    os.replace(temporary, wrapper)


@contextmanager
def _slow_link(remote_origin):
    """Inside the block the viewer's ssh holds the first call of a new attach, its `ssh -G` probe, as a slow link
    does."""
    wrapper = remote_origin.client.bin / "ssh"
    gate = remote_origin.client.directory / "slow-link"
    original = wrapper.read_text()
    shebang, rest = original.split("\n", 1)
    hold = f'case "$*" in *attach*) while [ -e {shlex.quote(os.fspath(gate))} ]; do sleep 0.1; done ;; esac\n'
    gate.touch()
    _replace(wrapper, f"{shebang}\n{hold}{rest}")
    try:
        yield
    finally:
        gate.unlink(missing_ok=True)
        _replace(wrapper, original)


def _close(origin, viewer, sid, local):
    viewer.request("session.close", local)
    origin.request("session.close", sid)
    wait_until(lambda: sid not in session_ids(origin.tree()))


def _take(how, ui, cover, cli, local):
    if how == "key":
        ui.press("x")
    elif how == "click":
        ui.mouse_click(ui.find(cover))
    elif how == "session-lead":
        result = cli("session", "lead", "--target", local)
        assert result.returncode == 0, result


@pytest.mark.parametrize("how", ["key", "click", "session-lead", "nothing"])
@pytest.mark.covers("live.attach", "session.lead", "tree", "ui:pane-lead-cover-{pane}")
def test_a_reconnect_reads_reconnecting_and_a_take_during_it_leads_at_the_first_report(
    remote_origin, remote_viewer, ui_for, adapter, how
):
    origin, sid, local = _attach(remote_origin, remote_viewer, f"lead-cover-{how}")
    ui = ui_for(remote_viewer)
    cover = ui.ui_ids.expand(COVER, pane="left")
    cli = Cli(adapter.ctl_path, remote_viewer.instance, adapter.ctl_name)
    try:
        with _origin_leads(origin, sid):
            remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "follower", timeout=30)
            words = _words(ui, cover)
            assert FOLLOWING in words and HINT in words, words

            with _slow_link(remote_origin):
                remote_origin.sever()
                wait_until(lambda: RECONNECTING in _words(ui, cover), timeout=PROBE_TIMEOUT)
                words = _words(ui, cover)
                assert "Taking over" not in words and HINT in words, words
                _take(how, ui, cover, cli, local)
                # the take waits for the first report of the attach under way: no claiming reattach ("Taking over…")
                _holds(lambda: _reads_reconnecting(ui, cover), TAKE_WINDOW)

            if how == "nothing":
                remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "follower", timeout=PROBE_TIMEOUT)
                wait_until(lambda: FOLLOWING in _words(ui, cover))
            else:
                remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "leader", timeout=PROBE_TIMEOUT)
                ui.absent(cover)
    finally:
        _close(origin, remote_viewer, sid, local)


@pytest.mark.covers("live.attach", "tree", "ui:pane-lead-cover-{pane}", "ui:remote-pane-notice-{pane}")
def test_a_click_on_a_pane_waiting_to_reconnect_retries_and_claims_nothing(remote_origin, remote_viewer, ui_for):
    origin, sid, local = _attach(remote_origin, remote_viewer, "lead-cover-waiting")
    ui = ui_for(remote_viewer)
    cover = ui.ui_ids.expand(COVER, pane="left")
    notice = ui.ui_ids.expand(NOTICE, pane="left")
    try:
        with _origin_leads(origin, sid):
            remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "follower", timeout=30)
            with remote_origin.machine.unanswered():
                remote_origin.sever()
                wait_until(lambda: _reconnect(remote_viewer, local).get("failures", 0) >= 1, timeout=PROBE_TIMEOUT)
                ui.find(notice, role="group", name=re.compile(r"^Connection to .+ lost, Reconnecting…"))
                assert HINT not in _words(ui, cover)

                ui.mouse_click(ui.find(cover), offset=(0.5, 0.25))
                wait_until(lambda: _reconnect(remote_viewer, local).get("failures") == 0)

                wait_until(lambda: _reconnect(remote_viewer, local).get("failures", 0) >= 1, timeout=PROBE_TIMEOUT)
                ui.mouse_click(notice)
                wait_until(lambda: _reconnect(remote_viewer, local).get("failures") == 0)

            remote_viewer.wait_tree(lambda tree: "reconnect" not in _left(tree, local), timeout=PROBE_TIMEOUT)
            ui.absent(notice)
            remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "follower", timeout=PROBE_TIMEOUT)
            wait_until(lambda: FOLLOWING in _words(ui, cover))
    finally:
        _close(origin, remote_viewer, sid, local)


@pytest.mark.covers("live.attach", "tree", "ui:pane-lead-cover-{pane}")
def test_a_screen_reader_gets_no_text_from_below_the_cover(remote_origin, remote_viewer, ui_for):
    origin, sid, local = _attach(remote_origin, remote_viewer, "lead-cover-text")
    ui = ui_for(remote_viewer)
    cover = ui.ui_ids.expand(COVER, pane="left")

    def reads(word):
        text = "\n".join(ui.terminal_text().lines)
        assert word in text, text
        return True

    def held():
        """Every text that the accessibility tree holds."""
        return "\n".join(ui.texts(ui.window()))

    def holds_nothing():
        text = held()
        assert "the-cover" not in text, text

    try:
        assert_ok(origin.request("session.type", sid, text="echo before-the-cover\n"))
        wait_until(lambda: reads("\nbefore-the-cover"), timeout=30)
        assert "before-the-cover" in held()
        with _origin_leads(origin, sid):
            remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "follower", timeout=30)
            ui.find(cover)
            wait_until(lambda: "before-the-cover" not in held())
            # the title comes after the text, so the viewer has the text too; `cat` keeps a prompt from setting its own
            line = "echo below-the-cover; printf '\\033]0;%s-%s\\007' all here; cat\n"
            assert_ok(origin.request("session.type", sid, text=line))
            remote_viewer.wait_tree(lambda tree: find_session(tree, local).get("title") == "all-here", timeout=30)
            _holds(holds_nothing, TAKE_WINDOW)
            _take("key", ui, cover, None, local)
            remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "leader", timeout=PROBE_TIMEOUT)
            wait_until(lambda: reads("\nbelow-the-cover"), timeout=30)
    finally:
        _close(origin, remote_viewer, sid, local)


@pytest.mark.covers("dashboard", "tree", "ui:pane-lead-cover-{pane}")
def test_a_dashboard_cells_cover_offers_no_takeover_and_lets_a_click_through(remote_origin, remote_viewer, ui_for):
    origin, sid, local = _attach(remote_origin, remote_viewer, "lead-cover-dashboard")
    ui = ui_for(remote_viewer)
    cover = ui.ui_ids.expand(COVER, pane="left")
    try:
        with _origin_leads(origin, sid):
            remote_viewer.wait_tree(lambda tree: _lead(tree, local) == "follower", timeout=30)
            assert_ok(remote_viewer.request("dashboard", targets=[local]))
            remote_viewer.wait_tree(lambda tree: tree["tree"].get("dashboardMembers"))
            ui.find("dashboard")
            # the deck's cover, with its hint, stays in the tree until the dashboard's first frame
            wait_until(lambda: HINT not in _words(ui, cover))
            words = _words(ui, cover)
            assert FOLLOWING in words and HINT not in words, words

            ui.mouse_click(ui.find(cover))
            remote_viewer.wait_tree(lambda tree: "dashboardMembers" not in tree["tree"])
            assert _lead(remote_viewer.tree(), local) == "follower"
            wait_until(lambda: HINT in _words(ui, cover))
    finally:
        remote_viewer.request("dashboard", close=True)
        _close(origin, remote_viewer, sid, local)
