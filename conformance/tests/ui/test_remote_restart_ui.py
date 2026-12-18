"""A pane attached from another machine whose origin restarts it with `ngtermctl session restart`, as the user saw it
on the viewer's screen (the report of 2026-12-17: the row showed the old program's exit, and a key closed it).

- The viewer keeps the row: the pane follows the new program, never shows the ended or the reconnecting panel, and
  prints no exit line. The next key takes the lead and shows the new program, and the keys after it reach it. This holds
  over three restarts in a row, from an origin that announces the restart (`pane.respawn`) and from one that does not
  (before ngterm v0.2.10).
- Restarts in quick succession while the user presses keys: the pane can then wait before it attaches again, and no key
  closes the row or shows a panel.
- Both panes of a split, restarted at the same time by two CLI calls, come back in the same row, and each one takes
  keys.
- A restart while the origin does not answer (the link is cut, and its sshd takes no new login): the pane waits on the
  reconnecting panel through failed probes, never the ended one, and a key keeps the row. Once the origin answers, the
  pane follows the new program and takes keys.
- A program that really ends on the origin (`exit` in its shell): the origin ends the session or drops the split, and
  the viewer closes the row or drops the pane the same way, with no panel and no key."""

import contextlib
import re
from concurrent.futures import ThreadPoolExecutor
from contextvars import copy_context

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.remote_origin import BOTH_ORIGINS, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", reason="the origin session must be Live"),
]

NO_RESPAWN = pytest.mark.upstream_bug(
    "restart-publishes-no-respawn",
    reason="restartSessionPane (ControlServer+Restart.swift) never calls ownerRespawned, so a viewer stays on its exit "
    "prompt",
)

NOTICE = "remote-pane-notice-{pane}"
LOST = re.compile(r"^Connection to .+ lost")
EXIT_LINES = ("Process exited", "remote session is gone", "disconnected, exit")
# An attach over ssh, and the viewer's follow of a restart, take a second or two; with room for a loaded host.
OVER_SSH = 60.0
# The reply of a restart whose new shell starts past the reply's wait, on a loaded origin: the viewer follows it all the
# same (test_remote_restart_late.py).
UNVERIFIED = re.compile(
    r"^error: the old shell ended \(pid \d+\) and the replacement was requested but could not be verified in time$"
)
NOT_REALIZED = "error: session not realized"
ANNOUNCED = pytest.mark.parametrize("announced", [True, False], ids=["announced", "unannounced"])


def _surface(tree, sid, pane):
    return next(surface for surface in find_session(tree, sid)["surfaces"] if surface["kind"] == pane)


def _new_program(round_):
    """A program that prints its own line, then echoes what it reads."""
    return f"printf 'new-%s-%s\\n' {round_} program; cat"


@contextlib.contextmanager
def _attached(remote_origin, viewer, name, panes):
    """A new session of the origin, attached on the viewer: (origin, its id there, its row's id here). Both close at the
    end, also when a step of the attach fails."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        if "right" in panes:
            assert_ok(origin.request("session.split", sid, mode="on"))
            origin.wait_mounted(sid, "right")
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: any(row["id"] == sid for row in assert_ok(response)["remote"]["sessions"]),
        )
        local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
        viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"), timeout=OVER_SSH)
        for pane in panes:
            viewer.wait_mounted(local, pane, timeout=OVER_SSH)
        viewer.wait_tree(
            lambda tree: find_session(tree, local).get("presentation", {}).get("state") == "connected",
            timeout=OVER_SSH,
        )
        yield origin, sid, local
    finally:
        # a test may end either one itself, so a refusal is fine
        try:
            if local is not None:
                viewer.request("session.close", local)
        finally:
            origin.request("session.close", sid)
            wait_until(lambda: sid not in session_ids(origin.tree()))


def _restart(cli, sid, pane, round_):
    def restarted():
        result = cli("session", "restart", "--target", sid, "--pane", pane, "--command", _new_program(round_))
        error = result.stderr.strip()
        # a dormant pane on a desktop origin wakes on the first call and refuses it (upstream's unrealized view)
        if error == NOT_REALIZED:
            return False
        if result.returncode != 0 and not UNVERIFIED.match(error):
            pytest.fail(f"the restart of the {pane} pane failed: {error or result.stdout}")
        return True

    wait_until(restarted, timeout=OVER_SSH)


def _submit_restart(pool, cli, sid, pane, round_):
    """Restarts the pane on a thread of `pool`, with the context of the test, so its trace records the CLI calls."""
    return pool.submit(copy_context().run, _restart, cli, sid, pane, round_)


def _lead_all(viewer, local, panes):
    """The viewer leads each pane, so a follow of the restart shows."""
    tree = viewer.wait_tree(
        lambda tree: all(_surface(tree, local, pane).get("lead") is not None for pane in panes), timeout=OVER_SSH
    )
    for pane in panes:
        if _surface(tree, local, pane).get("lead") != "leader":
            assert_ok(viewer.request("session.lead", local, pane=pane))
    viewer.wait_tree(
        lambda tree: all(_surface(tree, local, pane).get("lead") == "leader" for pane in panes), timeout=OVER_SSH
    )


def _shows_panel(surface):
    return surface.get("attachEnded") or "reconnect" in surface


def _wait_without(viewer, fault, done):
    """Waits until `done` takes the viewer's tree; fails at once with the text that `fault` gives for a tree. The
    assertion is outside the wait, which tries again after one, and an upstream allowance excuses only an assertion."""

    def settled():
        tree = viewer.tree()
        found = fault(tree)
        return (found,) if found or done(tree) else None

    (found,) = wait_until(settled, timeout=OVER_SSH)
    assert not found, found


def _wait_followed(viewer, local, panes):
    """Waits until each pane follows the new program, as the origin's new attach leads it; fails at once when a pane
    shows ended or a lost connection, or the row goes."""

    def fault(tree):
        if local not in session_ids(tree):
            return "the viewer closed the row of a restarted pane"
        shown = [surface for pane in panes if _shows_panel(surface := _surface(tree, local, pane))]
        return f"a pane showed a panel after a restart on its origin: {shown}" if shown else None

    _wait_without(
        viewer, fault, lambda tree: all(_surface(tree, local, pane).get("lead") == "follower" for pane in panes)
    )


def _text(viewer, local, pane):
    return assert_ok(viewer.request("session.text", local, pane=pane, all=True))["text"]


def _keys_reach(ui, viewer, origin, local, sid, pane, round_, word, split=False):
    """The first key takes the pane's lead and shows the new program; a typed line reaches it on the origin."""
    if split:
        assert_ok(viewer.request("session.focus", local, pane=pane))
    ui.press("x")
    viewer.wait_tree(lambda tree: _surface(tree, local, pane).get("lead") == "leader", timeout=OVER_SSH)
    viewer.wait_text(local, rf"(?m)^new-{round_}-program\s*$", pane=pane, timeout=OVER_SSH)
    ui.type_text(word)
    ui.press("return")
    # the terminal echoes the line, and cat prints it again
    origin.wait_text(sid, rf"(?m){word}\s*\n\S*{word}\s*$", pane=pane, timeout=OVER_SSH)
    viewer.wait_text(local, rf"(?m){word}\s*\n\S*{word}\s*$", pane=pane, timeout=OVER_SSH)


def _assert_kept(ui, viewer, local, sid, panes):
    tree = viewer.tree()
    assert local in session_ids(tree), "the viewer closed the row"
    assert find_session(tree, local)["remoteSessionID"] == sid, "the viewer's row was replaced"
    for pane in panes:
        surface = _surface(tree, local, pane)
        assert not surface.get("attachEnded"), surface
        assert "reconnect" not in surface, surface
        ui.absent(ui.ui_ids.expand(NOTICE, pane=pane))
        if surface.get("lead") == "leader":
            text = _text(viewer, local, pane)
            assert not any(line in text for line in EXIT_LINES), text


def _frames(remote_origin, announced):
    return contextlib.nullcontext() if announced else remote_origin.client.without_respawns()


@NO_RESPAWN
@BOTH_ORIGINS
@ANNOUNCED
@pytest.mark.covers("live.attach", "session.restart", "tree", "ui:remote-pane-notice-{pane}")
def test_a_cli_restart_on_the_origin_keeps_the_row_and_keys_reach_the_new_program(
    adapter, remote_origin, remote_viewer, ui_for, announced
):
    with (
        _frames(remote_origin, announced),
        _attached(remote_origin, remote_viewer, f"cli-restart-{announced}", ["left"]) as (origin, sid, local),
    ):
        ui = ui_for(remote_viewer)
        cli = Cli(adapter.ctl_path, remote_origin.instance, adapter.ctl_name)
        for round_ in range(3):
            _lead_all(remote_viewer, local, ["left"])
            _restart(cli, sid, "left", round_)
            _wait_followed(remote_viewer, local, ["left"])
            _assert_kept(ui, remote_viewer, local, sid, ["left"])
            _keys_reach(ui, remote_viewer, origin, local, sid, "left", round_, f"typed-{round_}")
            _assert_kept(ui, remote_viewer, local, sid, ["left"])


@NO_RESPAWN
@BOTH_ORIGINS
@ANNOUNCED
@pytest.mark.covers("live.attach", "session.restart", "tree", "ui:remote-pane-notice-{pane}")
def test_keys_pressed_while_a_pane_follows_restarts_in_quick_succession_keep_the_row(
    adapter, remote_origin, remote_viewer, ui_for, announced
):
    with (
        _frames(remote_origin, announced),
        _attached(remote_origin, remote_viewer, f"keys-restart-{announced}", ["left"]) as (origin, sid, local),
        ThreadPoolExecutor(1) as pool,
    ):
        ui = ui_for(remote_viewer)
        cli = Cli(adapter.ctl_path, remote_origin.instance, adapter.ctl_name)
        _lead_all(remote_viewer, local, ["left"])
        for round_ in range(4):
            restart = _submit_restart(pool, cli, sid, "left", round_)
            try:
                # a key that the new terminal echoes before the program starts shares the program's line
                _press_until_led(ui, remote_viewer, local, rf"new-{round_}-program", restart)
            finally:
                # a failed restart is the cause of what the viewer shows, so its error comes first
                restart.result()
            _assert_kept(ui, remote_viewer, local, sid, ["left"])
            ui.type_text(f"typed-{round_}")
            ui.press("return")
            origin.wait_text(sid, rf"(?m)typed-{round_}\s*\n\S*typed-{round_}\s*$", pane="left", timeout=OVER_SSH)
        _assert_kept(ui, remote_viewer, local, sid, ["left"])


def _press_until_led(ui, viewer, local, program, restart):
    """Presses a key again and again until the left pane leads and shows `program`; fails at once when `restart` fails,
    the pane shows a panel or the row goes."""

    def fault(tree):
        if restart.done() and (error := restart.exception()):
            return f"the restart failed: {error}"
        if local not in session_ids(tree):
            return "a key closed the row of a restarted pane"
        surface = _surface(tree, local, "left")
        return f"the pane showed a panel after a restart on its origin: {surface}" if _shows_panel(surface) else None

    def led(tree):
        if _surface(tree, local, "left").get("lead") == "leader" and re.search(program, _text(viewer, local, "left")):
            return True
        ui.press("x")
        return False

    _wait_without(viewer, fault, led)


@NO_RESPAWN
@BOTH_ORIGINS
@ANNOUNCED
@pytest.mark.covers("live.attach", "session.restart", "session.focus", "tree", "ui:remote-pane-notice-{pane}")
def test_two_panes_restarted_at_once_on_the_origin_stay_in_the_row_and_take_keys(
    adapter, remote_origin, remote_viewer, ui_for, announced
):
    panes = ["left", "right"]
    with (
        _frames(remote_origin, announced),
        _attached(remote_origin, remote_viewer, f"split-restart-{announced}", panes) as (origin, sid, local),
    ):
        ui = ui_for(remote_viewer)
        cli = Cli(adapter.ctl_path, remote_origin.instance, adapter.ctl_name)
        _lead_all(remote_viewer, local, panes)
        with ThreadPoolExecutor(len(panes)) as pool:
            for done in [_submit_restart(pool, cli, sid, pane, 0) for pane in panes]:
                done.result()
        _wait_followed(remote_viewer, local, panes)
        _assert_kept(ui, remote_viewer, local, sid, panes)
        for pane in panes:
            _keys_reach(ui, remote_viewer, origin, local, sid, pane, 0, f"typed-{pane}", split=True)
        _assert_kept(ui, remote_viewer, local, sid, panes)


@NO_RESPAWN
@BOTH_ORIGINS
@ANNOUNCED
@pytest.mark.covers("live.attach", "session.restart", "tree", "ui:remote-pane-notice-{pane}")
def test_a_restart_while_the_origin_does_not_answer_waits_and_follows_once_it_answers(
    adapter, remote_origin, remote_viewer, ui_for, announced
):
    with (
        _frames(remote_origin, announced),
        _attached(remote_origin, remote_viewer, f"unanswered-restart-{announced}", ["left"]) as (origin, sid, local),
    ):
        ui = ui_for(remote_viewer)
        notice = ui.ui_ids.expand(NOTICE, pane="left")
        cli = Cli(adapter.ctl_path, remote_origin.instance, adapter.ctl_name)
        _lead_all(remote_viewer, local, ["left"])
        with remote_origin.machine.unanswered():
            remote_origin.sever()
            remote_viewer.wait_tree(lambda tree: "reconnect" in _surface(tree, local, "left"), timeout=OVER_SSH)
            _restart(cli, sid, "left", 0)
            _waits_until(remote_viewer, local, lambda failures: failures >= 1)
            ui.find(notice, role="group", name=LOST)
            ui.press("x")
            # the key starts the count over, and the next probe fails as well
            _waits_until(remote_viewer, local, lambda failures: failures == 0)
            _waits_until(remote_viewer, local, lambda failures: failures >= 1)
            ui.find(notice, role="group", name=LOST)
        remote_viewer.wait_tree(
            lambda tree: "reconnect" not in _surface(tree, local, "left")
            and _surface(tree, local, "left").get("lead") is not None,
            timeout=OVER_SSH,
        )
        ui.absent(notice)
        if _surface(remote_viewer.tree(), local, "left").get("lead") == "follower":
            ui.press("x")
        remote_viewer.wait_tree(lambda tree: _surface(tree, local, "left").get("lead") == "leader", timeout=OVER_SSH)
        remote_viewer.wait_text(local, r"(?m)^new-0-program\s*$", pane="left", timeout=OVER_SSH)
        ui.type_text("typed-back")
        ui.press("return")
        origin.wait_text(sid, r"(?m)typed-back\s*\n\S*typed-back\s*$", pane="left", timeout=OVER_SSH)
        _assert_kept(ui, remote_viewer, local, sid, ["left"])


def _waits_until(viewer, local, reached):
    """Waits until `reached` takes the count of failed probes of the waiting left pane; fails at once when the row goes
    or the pane stops waiting."""

    def fault(tree):
        if local not in session_ids(tree):
            return "the viewer closed the row while its origin did not answer"
        surface = _surface(tree, local, "left")
        if surface.get("attachEnded") or "reconnect" not in surface:
            return f"the pane stopped waiting while its origin did not answer: {surface}"
        return None

    _wait_without(viewer, fault, lambda tree: reached(_surface(tree, local, "left")["reconnect"]["failures"]))


@BOTH_ORIGINS
@pytest.mark.parametrize("pane", ["left", "right"])
@pytest.mark.covers("live.attach", "session.type", "tree", "ui:remote-pane-notice-{pane}")
def test_a_program_that_ends_on_the_origin_closes_its_pane_on_the_viewer_with_no_panel(
    remote_origin, remote_viewer, ui_for, pane
):
    panes = ["left", "right"] if pane == "right" else ["left"]
    with _attached(remote_origin, remote_viewer, f"exit-{pane}", panes) as (origin, sid, local):
        ui = ui_for(remote_viewer)
        assert_ok(origin.request("session.type", sid, text="exit\n", pane=pane))

        def fault(tree):
            if local not in session_ids(tree):
                return "the viewer closed the row of a split that keeps a pane" if pane == "right" else None
            shown = [surface for surface in find_session(tree, local)["surfaces"] if _shows_panel(surface)]
            return f"a pane showed a panel for a program that ended on its origin: {shown}" if shown else None

        def gone(tree):
            if pane == "left":
                return local not in session_ids(tree)
            return [surface["kind"] for surface in find_session(tree, local)["surfaces"]] == ["left"]

        _wait_without(remote_viewer, fault, gone)
        if pane == "left":
            wait_until(lambda: sid not in session_ids(origin.tree()))
        else:
            ui.absent(ui.ui_ids.expand(NOTICE, pane="left"))
            _lead_all(remote_viewer, local, ["left"])
            assert_ok(remote_viewer.request("session.type", local, text="echo left-alive\n", pane="left"))
            origin.wait_text(sid, r"(?m)^left-alive\s*$", pane="left", timeout=OVER_SSH)
            assert local in session_ids(remote_viewer.tree())
