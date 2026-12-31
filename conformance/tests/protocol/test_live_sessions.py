"""The `live` group, `session.lead`/`session.restart` and the Live-sessions read-back.

Every group command, result key, tree key and error text goes through the instance's vocabulary
(`agterm_conformance.vocabulary`): the Swift reference answers this group by upstream's names.

The module's shared instance runs without Live, so its daemons are only claimed, never observed: the inventory,
prune, the hostless `live.tree` and every refusal are checked there. The Live tests share one instance launched with
`restoreMode: live` seeded; a pane in it runs the account's zsh or fish inside a live session (a session of the Rust
build's server, a daemon of its own upstream), so a line typed there only prints a marker. The tests that type no such
line (`LIVE_IN_ANY_SHELL`) also run where the Rust build wraps a bash or PowerShell login shell (`live-any-shell`). Each test ends the sessions
it opens, which ends their daemons; the harness's stop then finds no process left in the instance's namespace (under the
vocabulary's directory variable, or the session server of the namespace).

`live.reset` is refused here without `--force` only: a confirmed reset quits the app, which starts again by itself
(`behaviors/test_live_reset.py`, the Rust build only)."""

import base64
import concurrent.futures
import contextlib
import functools
import itertools
import json
import os
import shlex
import signal
import socket
import time
import uuid

import pytest
from agterm_conformance import clock, process_tree
from agterm_conformance.client import ClientTimeout, NoResponse
from agterm_conformance.command_line import login_shell_print
from agterm_conformance.match import (
    WINDOWS,
    assert_absent,
    assert_error,
    assert_ok,
    assert_subset,
    find_session,
    held_interactions,
    presenters_read,
    program_argv,
    session_ids,
)
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.vocabulary import foundation_resolved
from agterm_conformance.wait import frames_before_context, wait_frame, wait_until

UNKNOWN = "zzz"
LIVE = pytest.mark.requires(
    "live-sessions", reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell"
)
# A Live test that types no line of a particular shell: it holds in any login shell Live wraps, upstream's zsh and fish
# and the Rust build's bash and PowerShell too (`live-any-shell`).
LIVE_IN_ANY_SHELL = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
# The Rust-only extension that keeps a page handed to a presenter past that presenter's loss (rust-build.md >
# Rust-only extensions): the reference ends it, as upstream does.
PAGES_SURVIVE = pytest.mark.requires("pages-survive", reason="upstream ends a page with its presenter")
ATTRIBUTIONS = ("supervisor", "app", "orphaned", "unknown")
PRESENTATION_VERSION = 1
# These observed failures have no established cause (README > Reference observations). In particular, a command
# released only after attach cannot have ended in upstream's documented host-handoff gap.
RESTART_OUTPUT_MISSING = pytest.mark.upstream_bug(
    "live-restarted-command-output-missing",
    reason="a restarted Live command's first line can stay absent for 10 s, the pane showing only a shell prompt; "
    "whether the command ran is unknown, cause unknown, observed in reference-macos 42520472215 "
    "(conformance/README.md > Reference observations)",
)
WAIT_OUTPUT_LOST = pytest.mark.upstream_bug(
    "live-wait-command-loses-output",
    reason="a Live --wait pane can leave its output above an empty visible screen or lose it from the whole "
    "scrollback at exit even after attach; cause unknown, observed in reference-macos 42520472215 "
    "(conformance/README.md > Reference observations)",
)
# The line a `--wait` pane holds on once its command ended (Ghostty's `wait-after-command`).
HELD_PROMPT = r"Process exited\. Press any key to close the terminal\."
# The prompt of sh, bash, zsh and fish, as a user and as root.
SHELL_PROMPT = r"[$#%>❯]\s*\Z"
# A restart command any Live shell runs as a program of its own, and the foreground argv it shows: PowerShell's `cat`
# is its own Get-Content, which starts no process.
RESTART_COMMAND, RESTART_ARGV = (
    ("ping -n 600 127.0.0.1", ["ping", "-n", "600", "127.0.0.1"]) if WINDOWS else ("cat", ["cat"])
)
_markers = itertools.count(1)


def _rows(ctl, response, sid):
    """This session's `live.list` rows by pane."""
    rows = assert_ok(response)[ctl.vocabulary.result_key]["entries"]
    return {row["pane"]: row for row in rows if row.get("sessionID") == sid}


def _entries(ctl, sid):
    return _rows(ctl, ctl.request(ctl.vocabulary.command("live.list")), sid)


def _initial_session(ctl):
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    return sid


# -- without Live


@pytest.mark.covers("live.list", "field:result.live")
def test_list_joins_each_pane_claim(ctl):
    sid = _initial_session(ctl)
    inventory = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]
    assert_subset(
        inventory,
        {
            "inventoryComplete": True,
            "restore": {"configured": "none", "requestedAtLaunch": "none", "active": "none"},
            # The socket namespace is the state dir's hash, the one the harness checks for leftovers under.
            "endpoint": {"socketDirectory": ctl.instance.live_dir},
        },
    )
    (row,) = [row for row in inventory["entries"] if row.get("sessionID") == sid]
    # Outside Live a pane still claims its daemon name; no daemon runs, so none is observed.
    assert_subset(row, {"pane": "left", "state": "claimed", "observation": "absent", "windowState": "open"})
    assert row["daemon"].startswith(ctl.vocabulary.daemon_prefix)
    assert_absent(row, "clients", "leaderPID")


@pytest.mark.covers("live.prune", "field:result.text", "field:result.affected")
def test_prune_finds_no_orphans(ctl):
    assert assert_ok(ctl.request(ctl.vocabulary.command("live.prune"))) == {"text": "no orphan daemons", "affected": 0}


@pytest.mark.covers("live.tree", "field:result.remote")
def test_tree_without_a_host_lists_no_attachable_session_outside_live(ctl):
    remote = assert_ok(ctl.request(ctl.vocabulary.command("live.tree")))["remote"]
    assert remote["sessions"] == []
    assert remote["presentation"] >= PRESENTATION_VERSION
    assert remote["endpoint"]["socketDirectory"] == ctl.instance.live_dir


@pytest.mark.covers("live.kill")
@pytest.mark.parametrize(
    ("target", "args", "error"),
    [
        pytest.param(None, {"pane": "left", "force": True}, "live.kill requires an explicit --target", id="no-target"),
        pytest.param("SID", {"force": True}, "live.kill requires --pane left|right", id="no-pane"),
        pytest.param("SID", {"pane": "scratch", "force": True}, "live.kill requires --pane left|right", id="scratch"),
        pytest.param("SID", {"pane": "left"}, "live.kill requires --force", id="no-force"),
        pytest.param(
            "active",
            {"pane": "left", "force": True},
            "live.kill needs a session id; 'active' is not accepted",
            id="active",
        ),
        pytest.param(
            UNKNOWN, {"pane": "left", "force": True}, f"no left pane daemon for session {UNKNOWN}", id="unknown"
        ),
        pytest.param("SID", {"pane": "right", "force": True}, "no right pane daemon for session SID", id="no-split"),
    ],
)
def test_kill_rejects(ctl, target, args, error):
    sid = _initial_session(ctl)
    target = sid if target == "SID" else target
    error = ctl.vocabulary.text(error).replace("SID", sid)
    assert_error(ctl.request(ctl.vocabulary.command("live.kill"), target, **args), error)


@pytest.mark.covers("live.kill")
def test_kill_refuses_a_daemon_that_is_not_running(ctl):
    sid = _initial_session(ctl)
    daemon = _entries(ctl, sid)["left"]["daemon"]
    kill = ctl.vocabulary.command("live.kill")
    assert_error(ctl.request(kill, sid, pane="left", force=True), f"{daemon} is not running")
    assert find_session(ctl.tree(), sid)["realized"] is True


@pytest.mark.covers("live.screen")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        pytest.param({}, "live.screen requires a daemon name", id="no-name"),
        pytest.param({"name": "two words"}, "live.screen requires a daemon name", id="not-plain"),
        pytest.param({"name": "agterm-x", "all": True, "lines": 3}, "use either --all or --lines, not both", id="both"),
        pytest.param({"name": "agterm-x", "lines": 0}, "--lines must be greater than 0", id="zero-lines"),
        pytest.param({"name": "agterm-x"}, "could not read the live session screen of {name}", id="no-daemon"),
    ],
)
def test_screen_rejects(ctl, args, error):
    assert_error(ctl.request(ctl.vocabulary.command("live.screen"), **args), ctl.vocabulary.text(error, **args))


@pytest.mark.covers("live.reset")
def test_reset_requires_force(ctl):
    assert_error(ctl.request(ctl.vocabulary.command("live.reset")), ctl.vocabulary.text("live.reset requires --force"))
    assert_absent(ctl.tree()["tree"], "liveReset")


@pytest.mark.covers("session.lead")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        pytest.param({}, "pane has no lead to take", id="not-live"),
        pytest.param({"pane": "right"}, "session has no split pane", id="no-split"),
        pytest.param({"pane": "scratch"}, "the scratch terminal has no lead", id="scratch"),
    ],
)
def test_lead_rejects(ctl, args, error):
    assert_error(ctl.request("session.lead", _initial_session(ctl), **args), error)


@pytest.mark.since("0.46.1")
@pytest.mark.covers("session.lead")
def test_lead_by_identity_takes_only_a_pane_of_the_session(ctl):
    sid = _initial_session(ctl)
    (left,) = find_session(ctl.tree(), sid)["surfaces"]
    assert_error(ctl.request("session.lead", sid, pane=left["paneID"].lower()), "pane has no lead to take")
    stranger = str(uuid.uuid4()).upper()
    assert_error(ctl.request("session.lead", sid, pane=stranger), f"no pane {stranger} in this session")


@pytest.mark.covers("session.restart")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        pytest.param({}, "session.restart requires --pane-id or --pane", id="no-pane"),
        pytest.param(
            {"pane": "left"},
            "session.restart needs Live sessions mode; this pane has no live shell to replace",
            id="not-live",
        ),
        pytest.param({"pane": "right"}, "session has no split pane", id="no-split"),
        pytest.param({"pane": "scratch"}, "session.restart does not address the scratch pane", id="scratch"),
        pytest.param({"paneID": UNKNOWN}, f"unknown pane id: {UNKNOWN}", id="unknown-pane-id"),
        pytest.param(
            {"pane": "left", "command": "  "},
            "session.restart takes a non-empty command, or none to replay",
            id="blank-command",
        ),
    ],
)
def test_restart_rejects(ctl, args, error):
    assert_error(ctl.request("session.restart", _initial_session(ctl), **args), error)


@pytest.mark.covers("live.present")
def test_present_refuses_without_a_session(ctl):
    with ctl.stream(ctl.vocabulary.command("live.present")) as stream:
        assert_error(stream.reply, ctl.vocabulary.text("live.present requires a session"))


@pytest.mark.covers("live.present", "session.overlay.job.run", "session.overlay.page.serve")
@pytest.mark.parametrize(
    ("cmd", "target", "error"),
    [
        pytest.param(
            "live.present", "SID", "session is not live-backed, so nothing can be attached to it", id="present-not-live"
        ),
        pytest.param("session.overlay.job.run", None, "session.overlay.job.run requires a job id", id="job-no-id"),
        pytest.param("session.overlay.job.run", UNKNOWN, "invalid job id", id="job-invalid"),
        pytest.param(
            "session.overlay.job.run", "00000000-0000-0000-0000-000000000000", "job not claimable", id="job-unknown"
        ),
        pytest.param(
            "session.overlay.page.serve",
            None,
            "session.overlay.page.serve requires a page token",
            id="page-no-token",
        ),
        pytest.param("session.overlay.page.serve", UNKNOWN, "invalid page token", id="page-invalid"),
        pytest.param(
            "session.overlay.page.serve", "00000000-0000-0000-0000-000000000000", "page not claimable", id="page-unknown"
        ),
    ],
)
def test_stream_commands_refuse_before_streaming(ctl, cmd, target, error):
    target = _initial_session(ctl) if target == "SID" else target
    cmd = ctl.vocabulary.command(cmd) if cmd.startswith("live.") else cmd
    with ctl.stream(cmd, target) as stream:
        assert_error(stream.reply, error)


# -- Live


@pytest.fixture(scope="module")
def live(adapter):
    instance = adapter.launch(settings={"restoreMode": "live"})
    try:
        ctl = Ctl(instance)
        # An adapter that advertises Live must get it: a fallback to plain shells fails here rather than skipping.
        assert assert_ok(ctl.request("restore.mode"))["restore"]["active"] == "live"
        yield ctl
    finally:
        adapter.stop(instance)


def _live_session(live, split=False, **args):
    sid = assert_ok(live.request("session.new", **args))["id"]
    live.wait_mounted(sid, "left")
    if split:
        assert_ok(live.request("session.split", sid, mode="on"))
        live.wait_mounted(sid, "right")

    def backed(tree):
        key = live.vocabulary.backed_key
        node = find_session(tree, sid)
        assert node.get(key) is True, f"{key} {node.get(key)!r}"
        return True

    live.wait_tree(backed)
    panes = ("left", "right") if split else ("left",)

    def running(response):
        rows = _rows(live, response, sid)
        assert all(rows.get(pane, {}).get("observation") == "running" for pane in panes), rows
        return True

    live.wait_response(live.vocabulary.command("live.list"), None, running)
    return sid


def _gone(live, daemon):
    def gone(response):
        return all(row["daemon"] != daemon for row in assert_ok(response)[live.vocabulary.result_key]["entries"])

    live.wait_response(live.vocabulary.command("live.list"), None, gone)


@LIVE_IN_ANY_SHELL
@pytest.mark.covers(
    "live.list",
    "field:result.live",
    "field:tree.session.backedByLive",
    "field:tree.session.liveAttribution",
    "field:tree.session.splitLiveAttribution",
)
def test_live_panes_run_in_claimed_daemons(live):
    sid = _live_session(live, split=True)
    node = find_session(live.tree(), sid)
    assert [surface[live.vocabulary.backed_key] for surface in node["surfaces"]] == [True, True]
    assert node["liveAttribution"] in ATTRIBUTIONS and node["splitLiveAttribution"] in ATTRIBUTIONS
    # one build in one login: no pane is on a server of an earlier helper or login (#972)
    assert_absent(node, "liveHostStale", "splitLiveHostStale")
    # One reply with both clients attached: upstream's count drops to 0 for a moment while a pane's client attaches.
    attached = live.wait_response(
        live.vocabulary.command("live.list"),
        None,
        lambda r: all(_rows(live, r, sid).get(p, {}).get("clients", 0) >= 1 for p in ("left", "right")),
    )
    rows = _rows(live, attached, sid)
    for pane in ("left", "right"):
        assert_subset(rows[pane], {"state": "claimed", "observation": "running"})
        assert rows[pane]["leaderPID"] > 0
    assert rows["left"]["daemon"] != rows["right"]["daemon"]
    assert_ok(live.request("session.close", sid))
    for pane in ("left", "right"):
        _gone(live, rows[pane]["daemon"])


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("live.screen", "field:result.text")
def test_screen_reads_the_daemon_grid(live):
    sid = _live_session(live)
    marker = f"ZMARK{next(_markers)}"
    assert_ok(live.request("session.type", sid, text=login_shell_print(marker)))
    live.wait_text(sid, rf"(?m)^{marker}$")
    daemon = _entries(live, sid)["left"]["daemon"]
    screen = assert_ok(live.request(live.vocabulary.command("live.screen"), name=daemon))
    assert f"\n{marker}\n" in f"\n{screen['text']}\n"
    assert_ok(live.request("session.close", sid))
    _gone(live, daemon)


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.lead")
def test_lead_on_a_pane_that_already_leads(live):
    sid = _live_session(live)
    _wait_leads(live, sid)
    assert assert_ok(live.request("session.lead", sid)) == {"id": sid}
    assert_ok(live.request("session.close", sid))


# a stopped server never answers, so the app's own limit on the call (3 s) ends the request
@pytest.mark.since("0.46.0")
@pytest.mark.requires("posix-command-line", reason="the case stops the server with SIGSTOP, a POSIX signal")
@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.type")
def test_input_the_live_session_does_not_confirm_is_not_for_a_retry(live):
    sid = _live_session(live)
    _wait_leads(live, sid)
    server = process_tree.parent(_entries(live, sid)["left"]["leaderPID"])
    os.kill(server, signal.SIGSTOP)
    try:
        response = live.request("session.type", sid, text="x")
    finally:
        os.kill(server, signal.SIGCONT)
    assert_error(
        response,
        live.vocabulary.text(
            "could not confirm that the pane's live session queued the input; do not retry automatically"
        ),
    )
    assert_ok(live.request("session.close", sid))


# upstream lists on its main actor, and it has one daemon for each session in place of one session server
@pytest.mark.requires("posix-command-line", reason="the case stops the server with SIGSTOP, a POSIX signal")
@pytest.mark.requires("live-any-shell", reason="only the Rust build has one session server, and lists off its main loop")
@pytest.mark.covers("live.list", "live.tree", "tree", "window.list", "session.status")
def test_a_stopped_session_server_holds_only_the_commands_that_list_its_sessions(live):
    sid = _live_session(live)
    _wait_leads(live, sid)
    server = process_tree.parent(_entries(live, sid)["left"]["leaderPID"])
    listing = [live.vocabulary.command("live.list"), live.vocabulary.command("live.tree"), "tree"]
    with concurrent.futures.ThreadPoolExecutor(max_workers=2 * len(listing)) as pool:
        os.kill(server, signal.SIGSTOP)
        try:
            waiting = [pool.submit(live.request, command) for command in listing * 2]
            # the time in which each request reaches the app, and less than its 3 s limit on a listing
            time.sleep(0.5)
            for blink in (True, False, True):
                start = clock.monotonic()
                assert_ok(live.request("session.status", sid, status="active", blink=blink))
                assert_ok(live.request("window.list"))
                took = clock.monotonic() - start
                assert took < 1, f"two commands that list no session took {took:.2f} s"
            assert not any(answer.done() for answer in waiting), "the server answered a listing"
            answers = [answer.result(timeout=20) for answer in waiting]
        finally:
            os.kill(server, signal.SIGCONT)
    for command, response in zip(listing * 2, answers, strict=True):
        if command == "tree":
            assert_absent(find_session(assert_ok(response), sid), "liveAttribution")
        else:
            assert_error(response, "could not read the live session list")
    assert _entries(live, sid)["left"]["observation"] == "running"
    assert_ok(live.request("session.close", sid))


# upstream has one daemon for each session, so a stopped one holds only its own end, which upstream does not try again
@pytest.mark.requires("posix-command-line", reason="the case stops the server with SIGSTOP, a POSIX signal")
@pytest.mark.requires("live-any-shell", reason="only the Rust build has one session server")
@pytest.mark.covers("session.close", "session.split.close", "live.list")
def test_a_session_closed_while_the_session_server_is_stopped_ends_when_it_goes_on(live):
    kept, closed = _live_session(live), _live_session(live, split=True)
    split = _live_session(live, split=True)
    rows = _entries(live, closed)
    ends = [rows["left"], rows["right"], _entries(live, split)["right"]]
    stays = [_entries(live, kept)["left"], _entries(live, split)["left"]]
    server = process_tree.parent(stays[0]["leaderPID"])
    os.kill(server, signal.SIGSTOP)
    try:
        assert_ok(live.request("session.close", closed))
        assert_ok(live.request("session.split.close", split))
        assert_absent(find_session(live.tree(), split), "hasSplit")
    finally:
        os.kill(server, signal.SIGCONT)
    for row in ends:
        _gone(live, row["daemon"])
    response = live.request(live.vocabulary.command("live.list"))
    listed = {row["daemon"]: row for row in assert_ok(response)[live.vocabulary.result_key]["entries"]}
    for row in stays:
        assert listed[row["daemon"]]["leaderPID"] == row["leaderPID"]
    for sid in (kept, split):
        assert_ok(live.request("session.close", sid))


def _pane_id(live, sid):
    return next(s for s in find_session(live.tree(), sid)["surfaces"] if s["kind"] == "left")["paneID"]


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.restart", "field:result.restart", "field:result.pane")
def test_restart_replaces_the_pane_shell(live):
    sid = _live_session(live)
    before = _entries(live, sid)["left"]
    pane_id = _pane_id(live, sid)
    result = assert_ok(live.request("session.restart", sid, pane="left", command=RESTART_COMMAND))
    assert_subset(result, {"id": sid, "pane": "left", "restart": {"paneID": pane_id, "oldPid": before["leaderPID"]}})
    new_pid = result["restart"]["newPid"]
    assert new_pid != before["leaderPID"]
    assert result["text"].startswith(f"restarted left pane: shell {before['leaderPID']} -> {new_pid}")
    # The daemon keeps its name: the pane identity it is derived from survives the restart.
    live.wait_response(
        live.vocabulary.command("live.list"),
        None,
        lambda response: _rows(live, response, sid)["left"]["leaderPID"] == new_pid,
    )
    # Closed only once the pane runs the new program: a close racing the restart has left upstream's daemon
    # orphaned rather than ended.
    live.wait_tree(lambda tree: program_argv(find_session(tree, sid).get("foreground")) == RESTART_ARGV)
    assert_ok(live.request("session.close", sid))
    _gone(live, before["daemon"])


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.restart", "field:tree.session.progress")
def test_restart_ends_the_progress_of_the_old_program(live):
    sid = _live_session(live)
    program = RecordingProgram(live, None)
    assert_ok(live.request("session.restart", sid, pane="left", command=program.command))
    program.repeat("\x1b]9;4;1;42\x07")
    reported = [{"pane": "left", "state": "set", "percent": 42}]
    live.wait_tree(lambda tree: find_session(tree, sid).get("progress") == reported)
    assert_ok(live.request("session.restart", sid, pane="left", command=RESTART_COMMAND))
    assert "progress" not in find_session(live.tree(), sid)
    assert_ok(live.request("session.close", sid))


def _pane_layout(live, sid):
    node = find_session(live.tree(), sid)
    panes = {s["kind"]: (s["active"], s["visible"]) for s in node["surfaces"] if s["kind"] in ("left", "right")}
    return node.get("split"), node.get("splitFocused"), panes


@LIVE_IN_ANY_SHELL
@pytest.mark.parametrize(
    ("focus", "restarted"), [("left", "left"), ("right", "left"), ("left", "right"), ("right", "right")]
)
@pytest.mark.covers("session.restart", "field:tree.session.splitFocused")
def test_restart_keeps_a_hidden_split_on_its_shown_pane(live, focus, restarted):
    """A hidden split shows only its focused pane; restarting either pane keeps that pane on screen."""
    sid = _live_session(live, split=True)
    try:
        assert_ok(live.request("session.focus", sid, pane=focus))
        assert_ok(live.request("session.split", sid, mode="off"))
        before = _pane_layout(live, sid)
        assert before[0] is False and before[2][focus] == (True, True), before
        # the answer comes once the window holds the new terminal
        assert_ok(live.request("session.restart", sid, pane=restarted, command=RESTART_COMMAND))
        assert _pane_layout(live, sid) == before
    finally:
        assert_ok(live.request("session.close", sid))


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.restart", "session.restore", "field:tree.session.splitFocused")
def test_a_pinned_restart_by_pane_id_keeps_a_hidden_split_on_the_main_pane(live):
    """A program that restarts its own main pane with a new pin (`session restore --pane-id`, then `session restart
    --pane-id --command`) while a hidden split shows that pane: the window still shows the main pane, focused, while
    the old program ends and the new one starts."""
    sid = _live_session(live, split=True)
    try:
        assert_ok(live.request("session.focus", sid, pane="left"))
        assert_ok(live.request("session.split", sid, mode="off"))
        before = _pane_layout(live, sid)
        assert before == (False, False, {"left": (True, True), "right": (False, False)}), before
        pane_id = _pane_id(live, sid)
        line = RESTART_COMMAND
        assert_ok(live.request("session.restore", sid, mode="set", command=line, paneID=pane_id))
        assert_ok(live.request("session.restart", sid, paneID=pane_id, command=line))
        live.wait_tree(lambda tree: program_argv(find_session(tree, sid).get("foreground")) == RESTART_ARGV)
        for _ in range(10):
            assert _pane_layout(live, sid) == before
            time.sleep(0.3)
    finally:
        assert_ok(live.request("session.close", sid))


@LIVE
@pytest.mark.covers("session.restart", "field:result.restart")
def test_restart_without_a_command_replays_the_foreground_program(live, tmp_path):
    sid = _live_session(live)
    pane_id = _pane_id(live, sid)
    daemon = _entries(live, sid)["left"]["daemon"]
    marker = tmp_path / "replay runs.txt"
    work = tmp_path / "work dir"
    work.mkdir()
    # A `sh -c` job of the pane's shell, not its root: the trailing `:` keeps sh from exec'ing the sleep.
    script = f"pwd -P >> '{marker}'; sleep 600; :"
    assert_ok(live.request("session.restart", sid, paneID=pane_id, command=f"cd '{work}' && sh -c \"{script}\""))
    ran = f"{os.path.realpath(work)}\n"
    wait_until(lambda: marker.exists() and marker.read_text() == ran, timeout=20)

    receipt = assert_ok(live.request("session.restart", sid, paneID=pane_id))["restart"]
    assert receipt["replayedArgv"] == ["sh", "-c", script]
    assert receipt["paneID"] == pane_id
    # The replay runs the program again where it was running, its quoting intact.
    wait_until(lambda: marker.read_text() == ran + ran, timeout=20)
    assert _pane_id(live, sid) == pane_id
    assert_ok(live.request("session.close", sid))
    _gone(live, daemon)


@LIVE_IN_ANY_SHELL
@RESTART_OUTPUT_MISSING
@pytest.mark.covers("session.restart", "field:result.restart")
def test_restart_without_a_command_starts_the_foreground_program_again(live):
    """In each login shell: the program gets a new process under a new shell."""
    sid = _live_session(live)
    daemon = _entries(live, sid)["left"]["daemon"]

    def runs(tree):
        return program_argv(find_session(tree, sid).get("foreground")) == RESTART_ARGV

    assert_ok(live.request("session.restart", sid, pane="left", command=RESTART_COMMAND))
    live.wait_tree(runs)
    shell = _entries(live, sid)["left"]["leaderPID"]
    receipt = assert_ok(live.request("session.restart", sid, pane="left"))["restart"]
    assert program_argv(receipt["replayedArgv"]) == RESTART_ARGV
    assert receipt["oldPid"] == shell != receipt["newPid"]
    live.wait_tree(runs)
    assert _entries(live, sid)["left"]["leaderPID"] == receipt["newPid"]
    assert_ok(live.request("session.close", sid))
    _gone(live, daemon)


@LIVE_IN_ANY_SHELL
@pytest.mark.requires("posix-command-line", reason="Windows does not remove a folder in use")
@pytest.mark.covers("session.restart")
def test_restart_replay_refuses_a_program_whose_folder_is_gone(live, tmp_path):
    folder = tmp_path / "gone"
    folder.mkdir()
    sid = _live_session(live, cwd=str(folder))
    live.wait_text(sid, SHELL_PROMPT)
    assert_ok(live.request("session.type", sid, text="sleep 600\n"))

    def runs(tree):
        return program_argv(find_session(tree, sid).get("foreground")) == ["sleep", "600"]

    live.wait_tree(runs)
    before = _entries(live, sid)["left"]
    folder.rmdir()
    response = live.request("session.restart", sid, paneID=_pane_id(live, sid))
    assert_error(response)
    assert "the foreground program's working directory is unavailable" in response.error, response.error
    # the refused restart ends nothing
    assert runs(live.tree())
    assert _entries(live, sid)["left"]["leaderPID"] == before["leaderPID"]
    assert_ok(live.request("session.close", sid))
    _gone(live, before["daemon"])


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.restart")
def test_restart_replay_refuses_a_shell_at_its_prompt(live):
    sid = _live_session(live)
    marker = f"ZMARK{next(_markers)}"
    # Once the marker prints, the pane's own shell is back at its prompt.
    assert_ok(live.request("session.type", sid, text=login_shell_print(marker)))
    live.wait_text(sid, rf"(?m)^{marker}$")
    before = _entries(live, sid)["left"]
    response = live.request("session.restart", sid, paneID=_pane_id(live, sid))
    assert_error(response)
    assert response.error.endswith("holds the pane; pass --command to name the line. nothing was changed"), (
        response.error
    )
    assert _entries(live, sid)["left"]["leaderPID"] == before["leaderPID"]
    assert_ok(live.request("session.close", sid))
    _gone(live, before["daemon"])


def _ctrl_c_leaves_a_prompt(live, sid, daemon):
    """Ctrl+C on the pane's `sleep 600` ends it, and the pane's daemon goes on in its login shell: the session and its
    pane stay, `live.list` lists the same daemon, and a marker typed afterwards prints (#773)."""

    def sleeping(tree):
        foreground = find_session(tree, sid).get("foreground") or []
        assert foreground[:1] == ["sleep"], foreground
        return True

    live.wait_tree(sleeping)
    pane_id = _pane_id(live, sid)
    assert_ok(live.request("session.type", sid, text="\x03"))
    live.wait_tree(lambda tree: (find_session(tree, sid).get("foreground") or [])[:1] != ["sleep"])
    marker = f"ZMARK{next(_markers)}"
    assert_ok(live.request("session.type", sid, text=f"printf '%s%s\\n' {marker[:5]} {marker[5:]}\n"))
    live.wait_text(sid, rf"(?m)^{marker}$")
    assert _pane_id(live, sid) == pane_id
    row = _entries(live, sid)["left"]
    assert (row["daemon"], row["observation"]) == (daemon, "running"), row
    assert_ok(live.request("session.close", sid))
    _gone(live, daemon)


@LIVE
@RESTART_OUTPUT_MISSING
@pytest.mark.covers("session.restart")
def test_restart_command_interrupted_by_ctrl_c_leaves_a_prompt(live):
    sid = _live_session(live)
    daemon = _entries(live, sid)["left"]["daemon"]
    marker = f"ZMARK{next(_markers)}"
    line = f"printf '%s%s\\n' {marker[:5]} {marker[5:]}; sleep 600"
    assert_ok(live.request("session.restart", sid, paneID=_pane_id(live, sid), command=line))
    # The reply comes once the daemon runs the new shell, before the pane's own client has attached to it: until the
    # marker shows, the pane's terminal is not yet the client's raw one, and a Ctrl+C there ends the client and the
    # pane with it (upstream's session host hands a daemon it created over to the pane's client afterwards).
    # test_ctrl_c_right_after_a_restart_reaches_its_command holds the reply itself to the attach.
    live.wait_text(sid, rf"(?m)^{marker}$")
    _ctrl_c_leaves_a_prompt(live, sid, daemon)


@LIVE
@pytest.mark.upstream_bug(
    "restart-answers-before-the-pane-attaches",
    reason="session.restart answers, and the tree reads the command as the pane's foreground, once the daemon runs "
    "it (ControlServer+Restart.swift, shell(daemon:otherThan:)), before the pane's own client has attached to it "
    "(SessionHostRuntime/Client.swift run): a Ctrl+C typed then ends the client and the pane with it",
)
@pytest.mark.covers("session.restart")
def test_ctrl_c_right_after_a_restart_reaches_its_command(live):
    """Once the restart has answered and the tree reads its command as the pane's foreground, the pane runs it: a
    Ctrl+C typed then interrupts the command and leaves a prompt, as one typed later does (above)."""
    sid = _live_session(live)
    daemon = _entries(live, sid)["left"]["daemon"]
    assert_ok(live.request("session.restart", sid, paneID=_pane_id(live, sid), command="sleep 600"))
    _ctrl_c_leaves_a_prompt(live, sid, daemon)


@LIVE
@pytest.mark.since("0.39.1")
@pytest.mark.covers("session.new")
@WAIT_OUTPUT_LOST
def test_a_live_command_session_closes_when_its_command_exits_and_holds_with_wait(live):
    """A Live `--command` session closes when its command exits, as outside Live, and `--wait` holds its final output
    after the command and its daemon have ended (#840). This replaced #773's Ctrl+C-leaves-a-prompt case for
    `session new --command`, which v0.39.0 reversed; `session restart --command` keeps it (above)."""
    closing = assert_ok(live.request("session.new", command="sleep 1"))["id"]
    live.wait_tree(lambda tree: closing not in session_ids(tree))

    holding = assert_ok(live.request("session.new", command="echo held-output; sleep 1", wait=True))["id"]
    live.wait_mounted(holding, "left")
    live.wait_text(holding, r"(?m)^held-output$")

    def ended(response):
        row = _rows(live, response, holding).get("left", {})
        assert row.get("observation") != "running", row
        return True

    live.wait_response(live.vocabulary.command("live.list"), None, ended)
    # only the exit prompt proves the hold: the pane closes a moment after its daemon reads as ended
    live.wait_text(holding, HELD_PROMPT)
    assert holding in session_ids(live.tree())
    live.wait_text(holding, r"(?m)^held-output$")
    assert_ok(live.request("session.close", holding))


@LIVE
@pytest.mark.covers("session.new", "session.text")
def test_a_device_attributes_query_at_a_new_live_sessions_start_gets_one_answer(live):
    """A DA query a new Live session's program writes at once, while its pane still attaches, gets one answer, not a
    second one that a shell would show at its prompt (upstream zmx patch 0006-single-da-answer, c9abe6ff)."""
    script = (
        "stty raw -echo min 0 time 5; printf '\\033[c'; sleep 2; "
        "r=$(dd bs=4096 count=1 2>/dev/null | od -An -tx1 | tr -d ' \\n'); "
        "stty sane; printf 'DAREPLY:%s:END\\n' \"$r\"; sleep 600"
    )
    sid = assert_ok(live.request("session.new", command=f"sh -c {shlex.quote(script)}"))["id"]
    try:
        live.wait_mounted(sid, "left")
        reply = bytes.fromhex(live.wait_text(sid, r"DAREPLY:([0-9a-f]*):END").group(1))
        assert reply.count(b"\x1b[?") == 1, f"one answer: {reply!r}"
        assert reply.startswith(b"\x1b[?") and reply.endswith(b"c"), reply
    finally:
        assert_ok(live.request("session.close", sid))


@LIVE
@pytest.mark.since("0.40.0")
@pytest.mark.covers("session.new", "session.text", "field:result.text")
@WAIT_OUTPUT_LOST
def test_a_wait_command_keeps_scrollback_after_attached_exit(live, tmp_path):
    """An attached Live client keeps both scrollback and the final screen when its command exits (#859)."""
    release = tmp_path / "release-scrollback"
    script = (
        "printf 'pane-attached-marker\\n'; "
        f"while [ ! -e {shlex.quote(str(release))} ]; do sleep 0.05; done; "
        "printf 'first-held-line\\n'; seq 1 300; "
        "printf '\\033[?1000h\\033[?1006h\\033[?2004h'; printf 'last-held-line\\n'"
    )
    sid = assert_ok(live.request("session.new", command=f"sh -c {shlex.quote(script)}", wait=True))["id"]
    try:
        live.wait_mounted(sid, "left")
        # Seeing the marker on the visible screen proves the pane's client has attached before the exit payload runs.
        live.wait_text(sid, r"(?m)^pane-attached-marker$")
        release.touch()
        live.wait_text(sid, HELD_PROMPT)
        text = assert_ok(live.request("session.text", sid, all=True))["text"]
        expected = "\n".join(["first-held-line", *map(str, range(1, 301)), "last-held-line"])
        assert expected in text, text
        assert "pane-attached-marker" in text, text
        assert sid in session_ids(live.tree())
    finally:
        assert_ok(live.request("session.close", sid))


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("live.kill", "field:result.pane")
def test_kill_ends_the_daemon_and_closes_its_pane(live):
    sid = _live_session(live, split=True)
    daemon = _entries(live, sid)["right"]["daemon"]
    result = assert_ok(live.request(live.vocabulary.command("live.kill"), sid, pane="right", force=True))
    assert result == {"id": sid, "text": f"killed {daemon}", "pane": "right"}
    live.wait_tree(lambda tree: "hasSplit" not in find_session(tree, sid))
    _gone(live, daemon)
    assert_ok(live.request("session.close", sid))


def _scratch_pane(live, sid):
    """The Live scratch's pane id once the tree names it as the session's scratch and its daemon runs claimed."""

    def named(tree):
        node = find_session(tree, sid)
        scratch = next((s for s in node["surfaces"] if s["kind"] == "scratch"), None)
        assert scratch is not None, "no scratch surface yet"
        assert node.get("scratchPaneID") == scratch["paneID"], f"scratchPaneID {node.get('scratchPaneID')!r}"
        return True

    live.wait_tree(named)
    pane = find_session(live.tree(), sid)["scratchPaneID"]

    def running(response):
        row = _rows(live, response, sid).get("scratch", {})
        assert_subset(row, {"state": "claimed", "observation": "running"})
        return True

    live.wait_response(live.vocabulary.command("live.list"), None, running)
    return pane


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.43.0")
@pytest.mark.covers("field:tree.session.scratchPaneID")
def test_a_live_scratch_runs_in_a_claimed_daemon_of_its_own(live):
    sid = _live_session(live)
    assert_absent(find_session(live.tree(), sid), "scratchPaneID")
    assert_ok(live.request("session.scratch", sid, mode="on"))
    pane = _scratch_pane(live, sid)
    daemon = _entries(live, sid)["scratch"]["daemon"]
    assert daemon != _entries(live, sid)["left"]["daemon"]

    # a hide keeps its daemon, so a show attaches the same scratch
    assert_ok(live.request("session.scratch", sid, mode="off"))
    assert_ok(live.request("session.scratch", sid, mode="on"))
    assert _scratch_pane(live, sid) == pane

    # a command replaces it with a new daemon
    assert_ok(live.request("session.scratch", sid, mode="on", command="sleep 600"))
    live.wait_tree(lambda tree: find_session(tree, sid).get("scratchPaneID") not in (None, pane))
    fresh = _scratch_pane(live, sid)
    assert fresh != pane
    _gone(live, daemon)

    replaced = _entries(live, sid)["scratch"]["daemon"]
    assert_ok(live.request("session.close", sid))
    _gone(live, replaced)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.scratch", "field:tree.session.scratchPaneID")
def test_an_exit_in_a_live_scratch_ends_its_live_session_and_keeps_the_session(live):
    sid = _live_session(live)
    assert_ok(live.request("session.scratch", sid, mode="on"))
    _scratch_pane(live, sid)
    entries = _entries(live, sid)
    daemon = entries["scratch"]["daemon"]
    left = entries["left"]
    assert_ok(live.request("session.type", sid, pane="scratch", text="exit\n"))
    _gone(live, daemon)
    live.wait_tree(lambda tree: "scratchPaneID" not in find_session(tree, sid))
    assert sid in session_ids(live.tree())
    after = _entries(live, sid)["left"]
    assert (after["daemon"], after["leaderPID"], after["observation"]) == (
        left["daemon"],
        left["leaderPID"],
        "running",
    ), after
    assert_ok(live.request("session.close", sid))


def _scratch_lead(live, sid, role):
    def leads(tree):
        scratch = next((s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "scratch"), {})
        assert scratch.get("lead") == role, f"scratch lead {scratch.get('lead')!r}"
        return True

    leads.__qualname__ = f"scratch of {sid} reading lead {role}"
    live.wait_tree(leads)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.lead", "field:tree.session.scratchPaneID")
def test_a_second_client_takes_a_live_scratchs_lead_and_session_lead_takes_it_back(live):
    sid = _live_session(live)
    assert_ok(live.request("session.scratch", sid, mode="on"))
    pane = _scratch_pane(live, sid)
    _scratch_lead(live, sid, "leader")
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    before = _entries(live, sid)["scratch"]
    daemon = before["daemon"]
    with live.vocabulary.leading_client(live.instance, endpoint, daemon):
        _scratch_lead(live, sid, "follower")
        assert assert_ok(live.request("session.lead", sid, pane="scratch")) == {"id": sid}
        _scratch_lead(live, sid, "leader")
        # the same scratch, attached again with the claim
        assert find_session(live.tree(), sid)["scratchPaneID"] == pane
        row = _entries(live, sid)["scratch"]
        assert (row["daemon"], row["leaderPID"], row["observation"]) == (daemon, before["leaderPID"], "running"), row
    assert_ok(live.request("session.close", sid))
    _gone(live, daemon)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.43.0")
@pytest.mark.covers("live.kill.pane", "field:result.pane")
def test_a_pinned_kill_ends_only_the_pane_its_token_still_names(live):
    """`live.kill.pane` refuses a token that is not the named role's pane and kills nothing; the role's own token
    kills it as `live.kill` does."""
    sid = _live_session(live, split=True)
    surfaces = {s["kind"]: s["paneID"] for s in find_session(live.tree(), sid)["surfaces"]}
    daemon = _entries(live, sid)["right"]["daemon"]
    command = live.vocabulary.command("live.kill.pane")
    try:
        stale = live.request(command, sid, pane="right", force=True, paneID=surfaces["left"])
        assert_error(stale, f"pane {surfaces['left']} is no longer the right pane; nothing was killed")
        assert _entries(live, sid)["right"]["daemon"] == daemon
        result = assert_ok(live.request(command, sid, pane="right", force=True, paneID=surfaces["right"]))
        assert result == {"id": sid, "text": f"killed {daemon}", "pane": "right"}
        live.wait_tree(lambda tree: "hasSplit" not in find_session(tree, sid))
        _gone(live, daemon)
    finally:
        assert_ok(live.request("session.close", sid))


# -- presentation streams


# The kinds a viewer from before status sounds lists, and one that plays them.
OLDER_KINDS = ["status", "hud", "notify", "context", "layout"]
SOUND_KINDS = [*OLDER_KINDS, "sound"]


def _hello(mode, kinds=OLDER_KINDS):
    return {
        "kind": "hello",
        "gen": 0,
        "rev": 0,
        "hello": {"version": PRESENTATION_VERSION, "kinds": kinds, "mode": mode},
    }


def _subscribed(live, sid, mode, kinds=OLDER_KINDS):
    stream, hello = _subscribed_hello(live, sid, mode, kinds)
    return stream, hello["gen"]


def _subscribed_hello(live, sid, mode, kinds):
    """A `mode` subscriber of `sid` whose hello lists `kinds`, and the origin's hello answer."""
    stream = live.stream(live.vocabulary.command("live.present"), sid)
    assert stream.reply.ok, stream.reply.raw
    assert stream.reply.result == {"id": sid}
    stream.send(_hello(mode, kinds))
    hello = wait_frame(stream.read, "hello", stream.send)
    assert hello["hello"]["mode"] == mode and hello["hello"]["version"] == PRESENTATION_VERSION
    wait_frame(stream.read, "snapshot", stream.send)
    return stream, hello


def _wait_leads(live, sid):
    """Until the left pane's attach client has reported its role: before that `session.lead` has no lead to take."""

    def leads(tree):
        left = next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "left")
        assert left.get("lead") == "leader", f"lead {left.get('lead')!r}"
        return True

    live.wait_tree(leads)


def _follows(tree, sid, viewer):
    left = next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "left")
    assert left.get("lead") == "follower", f"lead {left.get('lead')!r}; viewer's client: {viewer.output()[-500:]!r}"
    return True


def _lead_of_left(tree, sid):
    return next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "left").get("lead")


def _left_lead(live, sid, role):
    def leads(tree):
        assert _lead_of_left(tree, sid) == role, f"lead {_lead_of_left(tree, sid)!r}"
        return True

    leads.__qualname__ = f"left pane of {sid} reading lead {role}"
    live.wait_tree(leads)


def _told(client, nonce, role):
    """`client`, attached under `nonce`, wrote the role title reporting `role` (`ngterm-live-role;` here, zmx's
    `zmx-role;` on the reference)."""
    report = f"role;{nonce}:{role}:"
    wait_until(lambda: report in client.output(), timeout=20)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.44.0")
@pytest.mark.covers("session.lead")
def test_a_reconnect_takes_back_a_lead_the_pane_filled_without_use(live):
    """#1072: a viewer's attach claims a pane's lead; while it leads, a reconnect naming another attach follows. The
    viewer's attach goes away and the pane's own client fills the free lead without a claim; a reconnect that names
    the dropped attach takes the lead back while nobody used it. `session.lead` takes it back here."""
    sid = _live_session(live)
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    daemon = _entries(live, sid)["left"]["daemon"]
    live.wait_own_lead(sid, "left")
    attach = functools.partial(live.vocabulary.leading_client, live.instance, endpoint, daemon)
    dropped = uuid.uuid4().hex
    with attach(nonce=dropped) as viewer:
        live.wait_tree(lambda tree: _follows(tree, sid, viewer))
        stranger_nonce = uuid.uuid4().hex
        with attach(nonce=stranger_nonce, claim=False, reclaim=uuid.uuid4().hex) as stranger:
            _told(stranger, stranger_nonce, "follower")
            assert f"role;{dropped}:follower:" not in viewer.output()
    _left_lead(live, sid, "leader")

    back_nonce = uuid.uuid4().hex
    with attach(nonce=back_nonce, claim=False, reclaim=dropped) as back:
        _told(back, back_nonce, "leader")
        live.wait_tree(lambda tree: _follows(tree, sid, back))
        assert assert_ok(live.request("session.lead", sid)) == {"id": sid}
        _left_lead(live, sid, "leader")
        _told(back, back_nonce, "follower")
    assert_ok(live.request("session.close", sid))


def _presenters(live, sid, expected):
    def counted(tree):
        assert presenters_read(tree, sid, expected), find_session(tree, sid).get("presenters")
        return True

    counted.__qualname__ = f"presenters of {sid} reading {expected}"
    live.wait_tree(counted)


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("live.present", "field:tree.session.presenters", streams=("live.present",))
def test_present_mirrors_a_live_session(live):
    sid = _live_session(live)
    stream, _ = _subscribed(live, sid, "mirror")
    with stream:
        _presenters(live, sid, {"mirrors": 1})
        assert_ok(live.request("session.status", sid, status="active"))
        assert wait_frame(stream.read, "status", stream.send)["status"]["status"] == "active"
    _presenters(live, sid, None)
    assert_ok(live.request("session.close", sid))


def _until_ended(stream):
    """Reads what the origin wrote to `stream` before it closed it, until the close: the frames' kinds."""
    kinds = []
    while True:
        try:
            kinds.append(stream.read().get("kind"))
        except NoResponse:
            return kinds


# A notification's body rides its frame whole: a few of these fill any socket's or pipe's buffer toward a viewer that
# reads nothing, while the frames left waiting stay far under the writer's queue bound.
BIG_NOTIFY_BODY = "x" * (64 * 1024)
BIG_NOTIFIES = 16


def _wait_dropped(live, sid, viewer, gen, timeout, between=lambda: None):
    """Until the origin dropped `viewer`, calling `between` and acking each round: an ack is a viewer's sign of life
    whether or not it read anything, so the heartbeat's 30 s silence bound cannot drop it first on a slow runner. An
    ack the drop beat goes nowhere."""
    deadline = clock.monotonic() + timeout
    while find_session(live.tree(), sid).get("presenters") is not None:
        assert clock.monotonic() < deadline, f"the viewer was not dropped within {timeout}s"
        between()
        with contextlib.suppress(OSError, ClientTimeout):
            viewer.send({"kind": "ack", "gen": gen, "rev": 0})


def _a_new_viewer_gets_frames(live, sid):
    """The session and its later viewers go on after a viewer was dropped."""
    reading, _ = _subscribed(live, sid, "mirror")
    with reading:
        _presenters(live, sid, {"mirrors": 1})
        assert_ok(live.request("session.status", sid, status="completed"))
        assert wait_frame(reading.read, "status", reading.send)["status"]["status"] == "completed"
    _presenters(live, sid, None)
    assert_ok(live.request("session.close", sid))


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("live.present", "notify", "field:tree.session.presenters", streams=("live.present",))
def test_a_viewer_that_stops_reading_is_dropped(live):
    """A viewer that reads nothing is dropped, never waited on: upstream's `ControlStreamOwner` closes the stream once
    one write blocks past its timeout (5 s). Big frames fill the stream's buffer, however large the host makes it, and
    leave the backlog far under its 256-frame bound, so the write timeout is what drops it (the bound has its own test
    below)."""
    sid = _live_session(live)
    stalled, gen = _subscribed(live, sid, "mirror")
    with stalled:
        _presenters(live, sid, {"mirrors": 1})
        for _ in range(BIG_NOTIFIES):
            assert_ok(live.request("notify", sid, body=BIG_NOTIFY_BODY))
        def another():
            time.sleep(0.5)
            assert_ok(live.request("notify", sid, body=BIG_NOTIFY_BODY))

        _wait_dropped(live, sid, stalled, gen, timeout=60, between=another)
        # the stream ends; a socket keeps what the viewer had not read before the end, a Windows pipe drops it
        _until_ended(stalled)
    _a_new_viewer_gets_frames(live, sid)


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("live.present", "notify", "field:tree.session.presenters", streams=("live.present",))
def test_a_viewer_that_hangs_up_with_frames_backed_up_is_dropped(live):
    """A viewer that hangs up while a write to it is blocked on a full buffer is dropped: the write fails at the
    hang-up, well before its timeout, and the session goes on."""
    sid = _live_session(live)
    leaving, _ = _subscribed(live, sid, "mirror")
    with leaving:
        _presenters(live, sid, {"mirrors": 1})
        for _ in range(6):
            assert_ok(live.request("notify", sid, body=BIG_NOTIFY_BODY))
        # a socket's shutdown ends it both ways with no reset (closing it with frames unread would send one), so the
        # origin's read sees a plain end; a pipe has no shutdown, and closing it is the hang-up
        if isinstance(leaving.sock, socket.socket):
            leaving.sock.shutdown(socket.SHUT_RDWR)
        else:
            leaving.close()
        _presenters(live, sid, None)
    _a_new_viewer_gets_frames(live, sid)


@LIVE_IN_ANY_SHELL
@pytest.mark.covers(
    "live.present", "session.status", "field:tree.session.presenters", streams=("live.present",)
)
def test_a_viewer_that_falls_behind_is_dropped_at_its_backlog(live):
    """A viewer that reads, but slower than its frames come, is dropped once 256 frames wait for the writer (upstream's
    `ControlStreamOwner` refuses a frame past that). It takes a little of the stream every half second, so where a
    reader's room lets a blocked write go on (a Windows pipe, macOS) no write waits as long as its 5 s timeout; status
    changes come as fast as the origin answers them. Linux wakes a blocked writer only once three quarters of its
    buffer are free, which these reads never free: there the bound comes first only while the flood queues 256 frames
    within the timeout, and a drop looks the same either way, so the Windows run is what pins the bound end to end."""
    sid = _live_session(live)
    slow, gen = _subscribed(live, sid, "mirror")
    with slow:
        _presenters(live, sid, {"mirrors": 1})
        statuses = itertools.cycle(["active", "blocked"])
        took = clock.monotonic()

        def burst():
            nonlocal took
            for _ in range(16):
                assert_ok(live.request("session.status", sid, status=next(statuses)))
            if clock.monotonic() - took >= 0.5:
                _take(slow, 1024)
                took = clock.monotonic()

        _wait_dropped(live, sid, slow, gen, timeout=120, between=burst)
        while (chunk := _take(slow, 65536, timeout=10)) != b"":
            assert chunk is not None, "the dropped viewer's stream stayed open"
    _a_new_viewer_gets_frames(live, sid)


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("live.present", "notify", "field:tree.session.presenters", streams=("live.present",))
def test_a_viewer_that_stops_reading_is_heard_until_it_is_dropped(live):
    """A viewer that reads nothing is still heard while a write to it waits: its `presenter.acquire` makes it the
    presenter. Then the write's timeout drops it like any viewer that stops reading, and the session goes on."""
    sid = _live_session(live)
    stalled, gen = _subscribed(live, sid, "presenter")
    with stalled:
        _presenters(live, sid, {"mirrors": 1})
        # far past the buffer of a socket or a pipe, so a write to the viewer waits
        for _ in range(6):
            assert_ok(live.request("notify", sid, body=BIG_NOTIFY_BODY))
        stalled.send({"kind": "presenter.acquire", "gen": gen, "rev": 1})
        _presenters(live, sid, {"mirrors": 0, "presenter": True})

        def another():
            time.sleep(0.5)
            assert_ok(live.request("notify", sid, body=BIG_NOTIFY_BODY))

        _wait_dropped(live, sid, stalled, gen, timeout=60, between=another)
        _until_ended(stalled)
    _a_new_viewer_gets_frames(live, sid)


STALLED_VIEWERS = 6


def _notify_bodies(stream, last):
    """The bodies of the `notify` frames `stream` reads, up to and including `last`."""
    bodies = []
    while not bodies or bodies[-1] != last:
        bodies.append(wait_frame(stream.read, "notify", stream.send, timeout=60)["notify"]["body"])
    return bodies


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("live.present", "notify", "field:tree.session.presenters", streams=("live.present",))
def test_viewers_that_stop_reading_together_are_dropped_while_a_reading_one_gets_every_frame(live):
    """Several viewers that stop reading at once are each dropped, while a viewer that reads gets every frame sent
    meanwhile, in order, and stays; the app answers throughout and a later viewer gets frames."""
    sid = _live_session(live)
    reading, _ = _subscribed(live, sid, "mirror")
    with reading, contextlib.ExitStack() as viewers:
        stalled = [_subscribed(live, sid, "mirror") for _ in range(STALLED_VIEWERS)]
        for viewer, _ in stalled:
            viewers.enter_context(viewer)
        _presenters(live, sid, {"mirrors": STALLED_VIEWERS + 1})
        sent = []
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
            received = pool.submit(_notify_bodies, reading, "last")

            def notify(body):
                assert_ok(live.request("notify", sid, body=body))
                sent.append(body)

            for n in range(BIG_NOTIFIES):
                notify(f"{n:04d}{BIG_NOTIFY_BODY}")
            deadline = clock.monotonic() + 60
            while not presenters_read(live.tree(), sid, {"mirrors": 1}):
                assert clock.monotonic() < deadline, find_session(live.tree(), sid).get("presenters")
                assert not received.done(), received.result()
                time.sleep(0.5)
                # as in _wait_dropped: a sign of life, so the heartbeat's silence bound cannot drop them first
                for viewer, gen in stalled:
                    with contextlib.suppress(OSError, ClientTimeout):
                        viewer.send({"kind": "ack", "gen": gen, "rev": 0})
                notify(f"{len(sent):04d}{BIG_NOTIFY_BODY}")
            for viewer, _ in stalled:
                _until_ended(viewer)
            notify("last")
            assert clock.result(received, 60) == sent
        assert assert_ok(live.request("version"))
        _presenters(live, sid, {"mirrors": 1})
    _a_new_viewer_gets_frames(live, sid)


def _take(stream, size, timeout=0.05):
    """Up to `size` raw bytes of `stream`, past its frame parsing: empty once it ended, `None` when nothing came in
    time."""
    stream.sock.settimeout(timeout)
    try:
        return stream.sock.recv(size)
    except TimeoutError:
        return None
    except OSError:
        return b""


@LIVE_IN_ANY_SHELL
@pytest.mark.covers(
    "session.overlay.job.run",
    "field:tree.session.presenters",
    "field:tree.session.remoteOverlays",
    streams=("session.overlay.job.run",),
)
def test_job_run_serves_an_overlay_a_presenter_shows(live):
    sid = _live_session(live)
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    # Upstream hands an overlay to the presenter only while the pane's own client follows, and open it
    # locally otherwise; a viewer's client claiming the lead makes it follow.
    daemon = _entries(live, sid)["left"]["daemon"]
    live.wait_own_lead(sid, "left")
    with live.vocabulary.leading_client(live.instance, endpoint, daemon) as viewer:
        live.wait_tree(lambda tree: _follows(tree, sid, viewer))
        presenter, gen = _subscribed(live, sid, "presenter")
        with presenter:
            presenter.send({"kind": "presenter.acquire", "gen": gen, "rev": 1})
            wait_frame(presenter.read, "presenter.granted", presenter.send)
            _presenters(live, sid, {"mirrors": 0, "presenter": True})
            # Handed to the presenter to show, and run by a helper that claims the job.
            assert assert_ok(live.request("session.overlay.open", sid, command="true"))["id"] == sid
            job = wait_frame(presenter.read, "overlay.request", presenter.send)["overlay"]["job"]
            live.wait_tree(lambda tree: find_session(tree, sid).get("remoteOverlays") == [{}])
            assert find_session(live.tree(), sid)["overlay"] is False
            with live.stream("session.overlay.job.run", job) as helper:
                assert helper.reply.ok and helper.reply.result == {"id": job}
                context = helper.read()
                assert context["kind"] == "context" and context["context"]["command"] == "true"
                helper.send({"kind": "started"})
                helper.send({"kind": "exited", "code": 0})
                live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))
            # A job is claimable once.
            with live.stream("session.overlay.job.run", job) as again:
                assert_error(again.reply, "job not claimable")
    _presenters(live, sid, None)
    assert_ok(live.request("session.close", sid))


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.46.0")
@pytest.mark.covers(
    "session.progress", "session.overlay.job.run", "live.present",
    streams=("live.present", "session.overlay.job.run"),
)
def test_a_progress_write_reaches_the_viewers_and_an_overlays_presenter(live):
    """A write to a pane goes to each viewer that lists `progress`; one to an overlay that a presenter shows goes to
    it as `job.progress` once a helper claimed the job, and is not recorded here."""
    kinds = [*OLDER_KINDS, "progress", "job.progress"]
    with _page_presenter(live, kinds) as (sid, presenter, _):
        assert_ok(live.request("session.progress", sid, mode="set", percent=42))
        written = wait_frame(presenter.read, "progress", presenter.send)["progress"]
        assert_subset(written, {"state": "set", "percent": 42})
        assert 14 <= written["remaining"] <= 15, written
        assert_ok(live.request("session.progress", sid, mode="clear"))
        cleared = wait_frame(presenter.read, "progress", presenter.send)["progress"]
        assert_absent(cleared, "state", "percent")
        assert (cleared["pane"], cleared["remaining"]) == (written["pane"], 0)

        assert_ok(live.request("session.overlay.open", sid, command="true"))
        job = wait_frame(presenter.read, "overlay.request", presenter.send)["overlay"]["job"]
        write = {"mode": "pause", "pane": "overlay"}
        assert_error(live.request("session.progress", sid, **write), "no running terminal in overlay")
        with live.stream("session.overlay.job.run", job) as helper:
            assert helper.reply.ok, helper.reply.raw
            assert assert_ok(live.request("session.progress", sid, **write)) == {"id": sid, "pane": "overlay"}
            shown = wait_frame(presenter.read, "job.progress", presenter.send)["progress"]
            assert_subset(shown, {"job": job, "state": "pause"})
            assert_absent(find_session(live.tree(), sid), "progress")
            helper.send({"kind": "exited", "code": 0})
            live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.overlay.open", "session.overlay.resize", "field:tree.session.remoteOverlays")
def test_points_are_refused_for_an_overlay_a_presenter_shows(live):
    """Historical ratchet ID: an older presenter now gets percent-only origin requests, including point resizes.

    A local replica's refusal is covered by core presenter tests: creating one here would require successful SSH.
    """
    with _page_presenter(live) as (sid, presenter, _):
        assert_ok(live.request("session.overlay.open", sid, command="true", sizePercent=60, height=240))
        opened = wait_frame(presenter.read, "overlay.request", presenter.send)["overlay"]
        assert opened["sizePercent"] == 60
        assert_absent(opened, "width", "height")
        resized = live.request("session.overlay.resize", sid, sizePercent=40, height=360)
        assert_ok(resized)
        change = wait_frame(presenter.read, "overlay.resize", presenter.send)["overlay"]
        assert change["sizePercent"] == 40
        assert_absent(change, "width", "height")
        assert find_session(live.tree(), sid)["remoteOverlays"] == [{"sizePercent": 40}]
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "overlay.close", presenter.send)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.40.0")
@pytest.mark.covers("session.overlay.open", "session.overlay.resize", "field:tree.session.remoteOverlays")
def test_remote_overlay_points_reach_capable_presenters(live):
    with _page_presenter(live, [*PAGE_PRESENTER_KINDS, "overlay.points"]) as (sid, presenter, _):
        assert_ok(live.request("session.overlay.open", sid, command="true", sizePercent=60, width=320, height=240))
        opened = wait_frame(presenter.read, "overlay.request", presenter.send)["overlay"]
        assert_subset(opened, {"sizePercent": 60, "width": 320, "height": 240})
        # Points merge axes; percent plus points replaces them; percent alone and full clear them.
        for args, expected, omitted in [
            ({"height": 360}, {"sizePercent": 60, "width": 320, "height": 360}, ()),
            ({"sizePercent": 40, "width": 420}, {"sizePercent": 40, "width": 420}, ("height",)),
            ({"sizePercent": 30}, {"sizePercent": 30}, ("width", "height")),
            ({"full": True}, {}, ("sizePercent", "width", "height")),
        ]:
            assert_ok(live.request("session.overlay.resize", sid, **args))
            change = wait_frame(presenter.read, "overlay.resize", presenter.send)["overlay"]
            assert_subset(change, expected)
            assert_absent(change, *omitted)
            percent = expected.get("sizePercent")
            assert find_session(live.tree(), sid)["remoteOverlays"] == ([{}] if percent is None else [{"sizePercent": percent}])
        assert_error(
            live.request("session.overlay.resize", sid, height=240),
            "session.overlay.resize: --width/--height need a floating overlay; pass --size-percent too",
        )
        assert find_session(live.tree(), sid)["remoteOverlays"] == [{}]
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "overlay.close", presenter.send)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.40.0")
@pytest.mark.covers("live.present", "session.overlay.open", "session.overlay.resize", streams=("live.present",))
@pytest.mark.parametrize("source", [{"command": "true"}, {"url": "https://example.com/points"}], ids=["program", "page"])
def test_older_presenter_gets_percent_without_points(live, source):
    with _page_presenter(live) as (sid, presenter, _):
        assert_ok(live.request("session.overlay.open", sid, **source, sizePercent=60, width=320, height=240))
        page = "url" in source
        body = "page" if page else "overlay"
        opened = wait_frame(presenter.read, "page.request" if page else "overlay.request", presenter.send)[body]
        assert opened["sizePercent"] == 60
        assert_absent(opened, "width", "height")
        assert_ok(live.request("session.overlay.resize", sid, height=360))
        resized = wait_frame(presenter.read, "page.command" if page else "overlay.resize", presenter.send)[body]
        assert resized["sizePercent"] == 60
        assert_absent(resized, "width", "height")
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "page.close" if page else "overlay.close", presenter.send)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.40.0")
@pytest.mark.covers("live.present", "session.overlay.open", "session.overlay.resize", streams=("live.present",))
def test_remote_page_points_and_resizes_reach_presenter(live):
    with _page_presenter(live, [*PAGE_PRESENTER_KINDS, "overlay.points"]) as (sid, presenter, _):
        page_id, opened = _handed_over(
            live, sid, presenter, url="https://example.com/points", sizePercent=70, width=320, height=240
        )
        assert_subset(opened, {"width": 320, "height": 240, "sizePercent": 70})
        for seq, (args, expected, omitted) in enumerate([
            ({"height": 360}, {"sizePercent": 70, "width": 320, "height": 360}, ()),
            ({"sizePercent": 40, "width": 420}, {"sizePercent": 40, "width": 420}, ("height",)),
            ({"sizePercent": 30}, {"sizePercent": 30}, ("width", "height")),
            ({"full": True}, {}, ("sizePercent", "width", "height")),
        ], start=1):
            assert_ok(live.request("session.overlay.resize", sid, **args))
            changed = wait_frame(presenter.read, "page.command", presenter.send)["page"]
            assert_subset(changed, {"page": page_id, "seq": seq, "action": "resize", **expected})
            assert_absent(changed, *omitted)
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "page.close", presenter.send)


def _acquired(live, sid, kinds):
    """A presenter of `sid` whose hello lists `kinds`, granted the role."""
    presenter, gen = _subscribed(live, sid, "presenter", kinds)
    presenter.send({"kind": "presenter.acquire", "gen": gen, "rev": 1})
    wait_frame(presenter.read, "presenter.granted", presenter.send)
    _presenters(live, sid, {"mirrors": 0, "presenter": True})
    return presenter


def _sounds_before_fence(live, sid, stream, fence):
    """The `sound` payloads `stream` got before the context frame a `session.context set fence` publishes: the origin
    sends a sound while it answers `session.status`, so one sent by an earlier request precedes the fence."""
    assert_ok(live.request("session.context", sid, mode="set", text=fence))
    return [frame.get("sound") for frame in frames_before_context(stream, fence) if frame.get("kind") == "sound"]


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.status", "live.present", "field:tree.session.presenters", streams=("live.present",))
def test_status_sound_goes_to_a_following_presenter(live):
    sid = _live_session(live)
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    # A status sound goes to the presenter only while the status pane's own client follows.
    daemon = _entries(live, sid)["left"]["daemon"]
    live.wait_own_lead(sid, "left")
    with live.vocabulary.leading_client(live.instance, endpoint, daemon) as viewer:
        live.wait_tree(lambda tree: _follows(tree, sid, viewer))
        with _acquired(live, sid, SOUND_KINDS) as presenter:
            assert_ok(live.request("session.status", sid, status="blocked", sound="Glass"))
            assert _sounds_before_fence(live, sid, presenter, "fence 1") == [{"name": "Glass"}]
            # entering blocked without a sound sends the marker the presenter plays as its own blocked sound
            assert_ok(live.request("session.status", sid, status="idle"))
            assert_ok(live.request("session.status", sid, status="blocked"))
            assert _sounds_before_fence(live, sid, presenter, "fence 2") == [{}]
            # staying blocked plays nothing
            assert_ok(live.request("session.status", sid, status="blocked"))
            assert _sounds_before_fence(live, sid, presenter, "fence 3") == []
        _presenters(live, sid, None)
        # a sound is never part of a snapshot, so a reconnect while blocked replays none
        with _acquired(live, sid, SOUND_KINDS) as presenter:
            assert _sounds_before_fence(live, sid, presenter, "fence 4") == []
        _presenters(live, sid, None)
        # a presenter whose hello omits the kind never gets one
        with _acquired(live, sid, OLDER_KINDS) as presenter:
            assert_ok(live.request("session.status", sid, status="idle"))
            assert_ok(live.request("session.status", sid, status="blocked", sound="Glass"))
            assert _sounds_before_fence(live, sid, presenter, "fence 5") == []
        _presenters(live, sid, None)
    assert_ok(live.request("session.close", sid))


def _kinds_before(stream, fence):
    """The kinds of the frames `stream` got before the context frame carrying `fence`."""
    return [frame.get("kind") for frame in frames_before_context(stream, fence)]


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.status", "live.present", "field:tree.session.presenters", streams=("live.present",))
def test_a_skipped_if_idle_status_sends_the_viewers_nothing(live):
    """Upstream's `testASkippedIfIdleStatusAnswersOkAndPlaysNothing`: an `ifIdle` write a busy row skips sends a
    following presenter no status and no sound, and a mirror no status."""
    sid = _live_session(live)
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    daemon = _entries(live, sid)["left"]["daemon"]
    live.wait_own_lead(sid, "left")
    with live.vocabulary.leading_client(live.instance, endpoint, daemon) as viewer:
        live.wait_tree(lambda tree: _follows(tree, sid, viewer))
        with _acquired(live, sid, SOUND_KINDS) as presenter, _subscribed(live, sid, "mirror")[0] as mirror:
            _presenters(live, sid, {"mirrors": 1, "presenter": True})
            assert_ok(live.request("session.status", sid, status="completed"))
            assert wait_frame(presenter.read, "status", presenter.send)["status"]["status"] == "completed"
            assert wait_frame(mirror.read, "status", mirror.send)["status"]["status"] == "completed"
            skipped = live.request("session.status", sid, status="blocked", sound="Glass", ifIdle=True)
            assert assert_ok(skipped)["id"] == sid
            assert_ok(live.request("session.context", sid, mode="set", text="fence"))
            for stream in (presenter, mirror):
                kinds = _kinds_before(stream, "fence")
                assert "status" not in kinds and "sound" not in kinds, kinds
        _presenters(live, sid, None)
    assert_ok(live.request("session.close", sid))


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("live.tree", "field:result.remote", "session.status")
def test_tree_rows_carry_the_session_status(live):
    sid = _live_session(live)
    tree_cmd = live.vocabulary.command("live.tree")

    def row(response):
        return next((session for session in assert_ok(response)["remote"]["sessions"] if session["id"] == sid), None)

    assert_ok(live.request("session.status", sid, status="blocked", color="#ff8800", shape="star"))
    blocked = row(live.wait_response(tree_cmd, None, lambda r: (row(r) or {}).get("status") == "blocked"))
    assert_subset(blocked, {"status": "blocked", "statusColor": "#ff8800", "statusShape": "star"})
    assert_ok(live.request("session.status", sid, status="idle"))
    idle = row(live.wait_response(tree_cmd, None, lambda r: row(r) is not None and "status" not in row(r)))
    assert_absent(idle, "status", "statusColor", "statusShape")
    assert_ok(live.request("session.close", sid))


# A viewer that draws the shapes added after upstream's first six (#898).
SHAPES_KINDS = [*OLDER_KINDS, "status.shapes"]


def _subscribed_snapshot(live, sid, kinds):
    """A mirror of `sid` whose hello lists `kinds`, and the snapshot it was sent."""
    stream = live.stream(live.vocabulary.command("live.present"), sid)
    assert stream.reply.ok, stream.reply.raw
    stream.send(_hello("mirror", kinds))
    wait_frame(stream.read, "hello", stream.send)
    return stream, wait_frame(stream.read, "snapshot", stream.send)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.status", "live.present", streams=("live.present",))
def test_a_viewer_without_status_shapes_gets_only_shapes_it_decodes(live):
    """An older viewer decodes only upstream's first six shapes, so the origin clears any other from its status and
    snapshot; a viewer listing `status.shapes` gets every shape as set (#898)."""
    sid = _live_session(live)
    older, _ = _subscribed(live, sid, "mirror")
    capable, _ = _subscribed(live, sid, "mirror", SHAPES_KINDS)
    with older, capable:
        for status, shape in [("blocked", "bolt"), ("active", "star"), ("completed", "triangle-down")]:
            assert_ok(live.request("session.status", sid, status=status, color="#ff8800", shape=shape))
            seen = wait_frame(older.read, "status", older.send)["status"]
            assert_subset(seen, {"status": status, "color": "#ff8800"})
            if shape == "star":
                assert seen["shape"] == "star"
            else:
                assert_absent(seen, "shape")
            assert_subset(wait_frame(capable.read, "status", capable.send)["status"], {"status": status, "shape": shape})
        # the shape set when a viewer subscribes reaches it in the snapshot, cleared for an older one alike
        late_older, snapshot = _subscribed_snapshot(live, sid, OLDER_KINDS)
        with late_older:
            assert_subset(snapshot["snapshot"]["status"], {"status": "completed", "color": "#ff8800"})
            assert_absent(snapshot["snapshot"]["status"], "shape")
        late_capable, snapshot = _subscribed_snapshot(live, sid, SHAPES_KINDS)
        with late_capable:
            assert_subset(snapshot["snapshot"]["status"], {"status": "completed", "shape": "triangle-down"})
    assert_ok(live.request("session.status", sid, status="idle"))
    assert_ok(live.request("session.close", sid))


# A viewer that also draws the checkmark, the shape added after `status.shapes` shipped (#947).
CHECKMARK_KINDS = [*SHAPES_KINDS, "status.checkmark"]


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.status", "live.present", streams=("live.present",))
def test_a_viewer_without_status_checkmark_gets_no_checkmark(live):
    """A viewer listing `status.shapes` but not `status.checkmark` decodes only the shapes before the checkmark, so the
    origin clears a checkmark from its status and snapshot, and keeps every other shape; a viewer listing
    `status.checkmark` gets the checkmark as set (#947)."""
    sid = _live_session(live)
    shapes, _ = _subscribed(live, sid, "mirror", SHAPES_KINDS)
    current, _ = _subscribed(live, sid, "mirror", CHECKMARK_KINDS)
    with shapes, current:
        for status, shape in [("active", "bell"), ("completed", "checkmark")]:
            assert_ok(live.request("session.status", sid, status=status, color="#ff8800", shape=shape))
            seen = wait_frame(shapes.read, "status", shapes.send)["status"]
            assert_subset(seen, {"status": status, "color": "#ff8800"})
            if shape == "checkmark":
                assert_absent(seen, "shape")
            else:
                assert seen["shape"] == shape
            assert_subset(wait_frame(current.read, "status", current.send)["status"], {"status": status, "shape": shape})
        late_shapes, snapshot = _subscribed_snapshot(live, sid, SHAPES_KINDS)
        with late_shapes:
            assert_subset(snapshot["snapshot"]["status"], {"status": "completed", "color": "#ff8800"})
            assert_absent(snapshot["snapshot"]["status"], "shape")
        late_current, snapshot = _subscribed_snapshot(live, sid, CHECKMARK_KINDS)
        with late_current:
            assert_subset(snapshot["snapshot"]["status"], {"status": "completed", "shape": "checkmark"})
    assert_ok(live.request("session.status", sid, status="idle"))
    assert_ok(live.request("session.close", sid))


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.39.1")
@pytest.mark.covers("live.tree", "field:result.remote", "session.companion.page", "session.companion.new")
def test_tree_lists_a_page_companion_without_panes_under_its_listed_parent(live, tmp_path):
    """A page companion owns no daemon, so the hostless tree lists it with no panes, naming its parent, beside that
    listed parent; a terminal companion is listed as any session, with its parent (#840)."""
    sid = _live_session(live)
    page_path = tmp_path / "report.html"
    page_path.write_text("<!doctype html><title>report</title><p>companion page</p>")
    page = assert_ok(live.request("session.companion.page", sid, html=str(page_path)))["id"]
    companion = assert_ok(live.request("session.companion.new", sid, noSelect=True))["id"]
    tree_cmd = live.vocabulary.command("live.tree")

    def rows(response):
        return {session["id"]: session for session in assert_ok(response)["remote"]["sessions"]}

    listed = rows(live.wait_response(tree_cmd, None, lambda r: {sid, page, companion} <= rows(r).keys()))
    assert_subset(listed[page], {"panes": [], "parent": sid, "content": "page", "cwd": listed[sid]["cwd"]})
    assert_absent(listed[page], "splitAxis", "status")
    assert_subset(listed[companion], {"parent": sid})
    assert_absent(listed[companion], "content")
    assert_absent(listed[sid], "parent", "content")
    assert [entry["pane"] for entry in listed[companion]["panes"]] == ["left"]
    assert_ok(live.request("session.close", sid))
    live.wait_tree(lambda tree: not {sid, page, companion} & set(session_ids(tree)))


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.39.1")
@pytest.mark.covers("live.present", "session.companion.new", streams=("live.present",))
def test_a_respawned_live_parent_publishes_its_respawn_to_a_presenter(live):
    """A parent whose shell exits while it has companions restarts it under the same daemon name; once a new leader
    runs under that name the origin publishes `pane.respawn` with the pane's count, under the epoch every snapshot
    carries, so a viewer whose attach exited cleanly can attach again (#840)."""
    sid = _live_session(live)
    companion = assert_ok(live.request("session.companion.new", sid, noSelect=True))["id"]
    daemon = _entries(live, sid)["left"]["daemon"]
    stream = live.stream(live.vocabulary.command("live.present"), sid)
    assert stream.reply.ok, stream.reply.raw
    with stream:
        stream.send(_hello("mirror"))
        wait_frame(stream.read, "hello", stream.send)
        respawns = wait_frame(stream.read, "snapshot", stream.send)["snapshot"]["respawns"]
        assert respawns["generations"] == {} and respawns["epoch"]
        assert_ok(live.request("session.type", sid, text="exit\n"))
        frame = wait_frame(stream.read, "pane.respawn", stream.send, timeout=30)
        assert frame["respawn"] == {"epoch": respawns["epoch"], "generations": {daemon: 1}}
    assert sid in session_ids(live.tree())

    def running(response):
        row = _rows(live, response, sid).get("left", {})
        assert row.get("observation") == "running", row
        return True

    live.wait_response(live.vocabulary.command("live.list"), None, running)
    # a later viewer's snapshot carries every count under the same epoch
    later = live.stream(live.vocabulary.command("live.present"), sid)
    with later:
        later.send(_hello("mirror"))
        wait_frame(later.read, "hello", later.send)
        snapshot = wait_frame(later.read, "snapshot", later.send)["snapshot"]
        assert snapshot["respawns"] == {"epoch": respawns["epoch"], "generations": {daemon: 1}}
    assert_ok(live.request("session.close", sid))
    live.wait_tree(lambda tree: not {sid, companion} & set(session_ids(tree)))


@LIVE_IN_ANY_SHELL
@pytest.mark.upstream_bug(
    "restart-publishes-no-respawn",
    reason="restartSessionPane (ControlServer+Restart.swift) kills the daemon every viewer attaches to and starts "
    "the new shell under the same name, but never calls ownerRespawned, so a viewer stays on its exit prompt",
)
@pytest.mark.covers("live.present", "session.restart", streams=("live.present",))
def test_a_restart_publishes_its_new_shell_as_a_respawn_to_a_presenter(live):
    """A restart ends the attach of each viewer of the pane; the origin publishes the new shell as `pane.respawn`, so
    the viewer attaches to it again instead of a detach and a new attach."""
    sid = _live_session(live)
    daemon = _entries(live, sid)["left"]["daemon"]
    stream = live.stream(live.vocabulary.command("live.present"), sid)
    assert stream.reply.ok, stream.reply.raw
    with stream:
        stream.send(_hello("mirror"))
        wait_frame(stream.read, "hello", stream.send)
        respawns = wait_frame(stream.read, "snapshot", stream.send)["snapshot"]["respawns"]
        assert respawns["generations"] == {} and respawns["epoch"]
        assert_ok(live.request("session.restart", sid, pane="left", command=RESTART_COMMAND))
        frame = wait_frame(stream.read, "pane.respawn", stream.send, timeout=30)
        assert frame["respawn"] == {"epoch": respawns["epoch"], "generations": {daemon: 1}}
    later = live.stream(live.vocabulary.command("live.present"), sid)
    with later:
        later.send(_hello("mirror"))
        wait_frame(later.read, "hello", later.send)
        snapshot = wait_frame(later.read, "snapshot", later.send)["snapshot"]
        assert snapshot["respawns"] == {"epoch": respawns["epoch"], "generations": {daemon: 1}}
    live.wait_tree(lambda tree: program_argv(find_session(tree, sid).get("foreground")) == RESTART_ARGV)
    assert_ok(live.request("session.close", sid))
    _gone(live, daemon)


# -- pages handed to a presenter

PAGE_KINDS = ["page.request", "page.rejected", "page.close", "page.closed", "page.command", "page.state"]
# The kinds a presenter that shows pages lists, in upstream's order.
PAGE_PRESENTER_KINDS = [*SOUND_KINDS, "ask.form", "ask.other", *PAGE_KINDS]
NO_PAGES = "a viewer presents this session: an html overlay would open where nobody sees it"
PAGE_NO_RESULT = "no overlay result: the slot holds an html page"
PAGE_NO_READ = "no overlay to read: the slot holds an html page"


@contextlib.contextmanager
def _page_presenter(live, kinds=PAGE_PRESENTER_KINDS, **session_args):
    """A Live session (`session_args` go to `session.new`) whose left pane follows a viewer's client, and a presenter
    of it whose hello lists `kinds`: `(sid, presenter stream, its generation)`. Upstream hands a page over only while
    the pane's own client follows."""
    sid = _live_session(live, **session_args)
    endpoint = assert_ok(live.request(live.vocabulary.command("live.tree")))["remote"]["endpoint"]
    daemon = _entries(live, sid)["left"]["daemon"]
    live.wait_own_lead(sid, "left")
    with live.vocabulary.leading_client(live.instance, endpoint, daemon) as viewer:
        live.wait_tree(lambda tree: _follows(tree, sid, viewer))
        presenter, gen = _subscribed(live, sid, "presenter", kinds)
        with presenter:
            presenter.send({"kind": "presenter.acquire", "gen": gen, "rev": 1})
            wait_frame(presenter.read, "presenter.granted", presenter.send)
            _presenters(live, sid, {"mirrors": 0, "presenter": True})
            yield sid, presenter, gen
        _presenters(live, sid, None)
    assert_ok(live.request("session.close", sid))


def _page_file(tmp_path):
    path = tmp_path / "docs" / "index.html"
    path.parent.mkdir()
    path.write_text("<!doctype html><title>page</title><p>shown on another machine</p>")
    return path


def _handed_over(live, sid, presenter, **args):
    """Opens a page that goes to the presenter: its page id and the `page.request` the presenter got."""
    result = assert_ok(live.request("session.overlay.open", sid, **args))
    assert result["id"] == sid
    request = wait_frame(presenter.read, "page.request", presenter.send)["page"]
    assert request["page"] == result["pageID"]
    return result["pageID"], request


def _outcome(live, page_id):
    return assert_ok(live.request("session.overlay.result", page=page_id))["pageOutcome"]


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.overlay.open")
def test_a_presenter_without_page_kinds_keeps_the_page_refusal(live, tmp_path):
    page = _page_file(tmp_path)
    with _page_presenter(live, SOUND_KINDS) as (sid, _, _):
        assert_error(live.request("session.overlay.open", sid, html=str(page)), NO_PAGES)
        node = find_session(live.tree(), sid)
        assert "remoteOverlays" not in node and node["overlay"] is False


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.overlay.open")
def test_a_loopback_url_bound_for_the_presenter_is_refused(live):
    with _page_presenter(live) as (sid, _, _):
        assert_error(
            live.request("session.overlay.open", sid, url="http://127.0.0.1:8080/"),
            live.vocabulary.text("a loopback url names this machine, so the machine presenting the session cannot load it"),
        )
        assert "remoteOverlays" not in find_session(live.tree(), sid)


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.overlay.open", "field:tree.session.remoteOverlays", "field:tree.session.htmlOverlays")
def test_a_page_goes_to_the_presenter_and_its_reports_reach_the_tree(live, tmp_path):
    page = _page_file(tmp_path)
    with _page_presenter(live) as (sid, presenter, gen):
        result = assert_ok(
            live.request("session.overlay.open", sid, html=str(page), cwd=str(page.parent), sizePercent=70)
        )
        page_id = result["pageID"]
        request = wait_frame(presenter.read, "page.request", presenter.send)["page"]
        assert_subset(
            request,
            {
                "page": page_id,
                "source": {"file": {"path": str(page), "grantRoot": str(page.parent)}},
                "identity": "index.html",
                "sizePercent": 70,
                "follow": False,
            },
        )
        live.wait_tree(
            lambda tree: find_session(tree, sid).get("remoteOverlays") == [{"sizePercent": 70, "pageID": page_id}]
        )
        node = find_session(live.tree(), sid)
        assert node["overlay"] is False, "nothing covers the session here"
        [shown] = node["htmlOverlays"]
        assert_subset(shown, {"id": page_id, "file": str(page), "cwd": str(page.parent), "remote": True})
        assert_absent(shown, "zoom", "hidden", "replica")
        assert _outcome(live, page_id) == {"pageID": page_id, "outcome": "pending"}
        # what the presenter reports is what the tree shows
        state = {
            "page": page_id,
            "title": "Remote",
            "address": str(page.parent / "b.html"),
            "load": "loaded",
            "canGoBack": True,
            "canGoForward": False,
            "hidden": True,
            "appliedSeq": 0,
        }
        presenter.send({"kind": "page.state", "gen": gen, "rev": 2, "page": state})
        live.wait_tree(lambda tree: find_session(tree, sid).get("hiddenOverlays") == ["session"])
        assert_subset(
            find_session(live.tree(), sid)["htmlOverlays"][0],
            {"title": "Remote", "page": str(page.parent / "b.html"), "state": "loaded", "hidden": True, "remote": True},
        )
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "page.close", presenter.send)


@LIVE_IN_ANY_SHELL
@pytest.mark.covers(
    "session.overlay.reload",
    "session.overlay.navigate",
    "session.overlay.resize",
    "session.overlay.result",
    "session.overlay.text",
)
def test_origin_commands_on_a_remote_page_reach_the_presenter(live):
    with _page_presenter(live) as (sid, presenter, _):
        page_id, request = _handed_over(live, sid, presenter, url="https://example.com/a")
        # Swift's synthesized coding of an unlabeled associated value
        assert request["source"] == {"url": {"_0": "https://example.com/a"}}
        sent = [
            ("session.overlay.reload", {}, "reloadOriginal"),
            ("session.overlay.reload", {"current": True}, "reloadCurrent"),
            ("session.overlay.navigate", {"to": "back"}, "back"),
            ("session.overlay.navigate", {"to": "forward"}, "forward"),
            ("session.overlay.navigate", {"to": "browser"}, "browser"),
        ]
        for seq, (cmd, args, action) in enumerate(sent, start=1):
            assert assert_ok(live.request(cmd, sid, **args))["id"] == sid
            command = wait_frame(presenter.read, "page.command", presenter.send)["page"]
            assert command == {"page": page_id, "seq": seq, "action": action}, cmd
        assert assert_ok(live.request("session.overlay.resize", sid, sizePercent=40))["id"] == sid
        command = wait_frame(presenter.read, "page.command", presenter.send)["page"]
        assert command == {"page": page_id, "seq": len(sent) + 1, "action": "resize", "sizePercent": 40}
        resized = [{"sizePercent": 40, "pageID": page_id}]
        live.wait_tree(lambda tree: find_session(tree, sid).get("remoteOverlays") == resized)
        # the file manager is a file page's, a page runs no program, and it has no text here
        assert_error(live.request("session.overlay.navigate", sid, to="finder"), "show in Finder requires a file page")
        assert_error(live.request("session.overlay.result", sid), PAGE_NO_RESULT)
        assert_error(live.request("session.overlay.text", sid), PAGE_NO_READ)
        assert_ok(live.request("session.overlay.close", sid))


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.overlay.close", "session.overlay.result")
def test_closing_or_rejecting_a_remote_page_ends_it_dismissed(live, tmp_path):
    page = _page_file(tmp_path)
    with _page_presenter(live) as (sid, presenter, gen):
        closed, _ = _handed_over(live, sid, presenter, html=str(page))
        assert assert_ok(live.request("session.overlay.close", sid))["id"] == sid
        assert wait_frame(presenter.read, "page.close", presenter.send)["page"] == {"page": closed}
        live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))
        assert _outcome(live, closed) == {"pageID": closed, "outcome": "dismissed"}
        # the presenter refuses the next one: it ends at once, dismissed
        rejected, _ = _handed_over(live, sid, presenter, html=str(page))
        presenter.send({"kind": "page.rejected", "gen": gen, "rev": 2, "page": {"page": rejected, "reason": "busy"}})
        live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))
        assert _outcome(live, rejected) == {"pageID": rejected, "outcome": "dismissed"}
        assert_error(live.request("session.overlay.close", sid), "no overlay")


def _claimed_page(live, sid, presenter, tmp_path):
    """A file page granted its folder, handed to the presenter and its channel claimed with the request's token:
    `(page id, page file, token, helper stream)`. The folder also holds a file larger than one chunk."""
    page = _page_file(tmp_path)
    (page.parent / "big.bin").write_bytes(bytes(range(256)) * 600)
    page_id, request = _handed_over(live, sid, presenter, html=str(page), cwd=str(page.parent))
    helper = live.stream("session.overlay.page.serve", request["token"])
    assert helper.reply.ok, helper.reply.raw
    assert helper.reply.result == {"id": page_id}
    return page_id, page, request["token"], helper


def _transfer(helper, request_id):
    """The frames answering resource `request_id`: its MIME type, its body and its failure."""
    mime, body = None, b""
    while True:
        frame = helper.read()
        assert frame["id"] == request_id, frame
        if frame["kind"] == "head":
            mime = frame["mimeType"]
        elif frame["kind"] == "chunk":
            data = base64.b64decode(frame["data"])
            assert len(data) <= 64 * 1024
            body += data
        elif frame["kind"] == "end":
            return mime, body, None
        elif frame["kind"] == "failure":
            return mime, body, frame["error"]
        else:
            raise AssertionError(frame)


def _until_closed(helper):
    """The `reply` frames a helper reads until the origin closes its channel."""
    replies = []
    while True:
        try:
            frame = helper.read()
        except NoResponse:
            return replies
        if frame.get("kind") == "reply":
            replies.append(frame)


@LIVE_IN_ANY_SHELL
@pytest.mark.covers(
    "session.overlay.page.serve",
    "session.overlay.submit",
    "session.overlay.result",
    streams=("session.overlay.page.serve",),
)
def test_page_serve_serves_a_page_a_presenter_shows(live, tmp_path):
    with _page_presenter(live) as (sid, presenter, _):
        page_id, page, token, helper = _claimed_page(live, sid, presenter, tmp_path)
        with helper:
            # a token claims once
            with live.stream("session.overlay.page.serve", token) as again:
                assert_error(again.reply, "page not claimable")
            helper.send({"kind": "resource", "id": 1, "path": str(page)})
            assert _transfer(helper, 1) == ("text/html", page.read_bytes(), None)
            big = page.parent / "big.bin"
            helper.send({"kind": "resource", "id": 2, "path": str(big)})
            assert _transfer(helper, 2)[1:] == (big.read_bytes(), None)
            helper.send({"kind": "resource", "id": 3, "path": str(page.parent.parent / "elsewhere.txt")})
            assert _transfer(helper, 3) == (None, b"", "file is outside the page's folder")
            # a bridge call runs here, against the page's own session: the submit closes the page and its channel
            submit = {"cmd": "session.overlay.submit", "args": {"value": "done"}}
            helper.send({"kind": "bridge", "id": 4, "request": json.dumps(submit)})
            assert wait_frame(presenter.read, "page.close", presenter.send)["page"] == {"page": page_id}
            replies = _until_closed(helper)
            assert all(json.loads(frame["response"])["ok"] is True for frame in replies), replies
        live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))
        assert _outcome(live, page_id) == {"pageID": page_id, "outcome": "submitted", "value": "done"}


# -- image, Markdown and text pages handed to a presenter (#891)

# A presenter that builds image, Markdown and text pages from the bytes it fetches lists `page.content`.
CONTENT_PRESENTER_KINDS = [*PAGE_PRESENTER_KINDS, "page.content"]
# A 1x1 picture.
PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
TEXT_MIME = "text/plain; charset=utf-8"
NOT_A_PICTURE = "not a png, jpg, gif or webp image"


def _content_files(tmp_path):
    """A folder with a picture, a Markdown file showing it and a source file: `(folder, picture, readme, source)`."""
    folder = tmp_path / "notes"
    folder.mkdir()
    picture, readme, source = folder / "shot.png", folder / "README.md", folder / "main.go"
    picture.write_bytes(PNG)
    readme.write_text("# notes\n\n![s](shot.png)\n")
    source.write_text("package main\n")
    return folder, picture, readme, source


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.open", "field:tree.session.remoteOverlays", "field:tree.session.htmlOverlays")
def test_content_pages_go_only_to_a_presenter_listing_page_content(live, tmp_path):
    _, picture, readme, source = _content_files(tmp_path)
    # the origin sends each path standardized as upstream's Foundation does: macOS's /private/var/... as /var/...
    sent_picture, sent_readme, sent_source = (foundation_resolved(str(path)) for path in (picture, readme, source))
    opens = [
        ({"image": str(picture)}, {"image": {"path": sent_picture, "width": 1, "height": 1}}),
        ({"markdownFile": str(readme)}, {"markdown": {"path": sent_readme}}),
        ({"textFile": str(source), "line": 1}, {"text": {"path": sent_source, "line": 1}}),
        ({"textFile": str(source)}, {"text": {"path": sent_source}}),
    ]
    # an older presenter keeps the refusal, and nothing is reserved for it
    with _page_presenter(live) as (sid, _, _):
        for args, _ in opens:
            assert_error(live.request("session.overlay.open", sid, **args), NO_PAGES)
        node = find_session(live.tree(), sid)
        assert "remoteOverlays" not in node and node["overlay"] is False
    with _page_presenter(live, CONTENT_PRESENTER_KINDS) as (sid, presenter, _):
        for args, sent in opens:
            page_id, request = _handed_over(live, sid, presenter, **args)
            assert request["source"] == sent, args
            # the presenter sizes a picture for its own screen: the origin sends no size
            assert_absent(request, "sizePercent", "width", "height")
            reserved = {"pageID": page_id, **({"sizePercent": 95} if "image" in args else {})}
            live.wait_tree(lambda tree: find_session(tree, sid).get("remoteOverlays") == [reserved])
            node = find_session(live.tree(), sid)
            assert node["overlay"] is False, "nothing covers the session here"
            [shown] = node["htmlOverlays"]
            assert_subset(shown, {"id": page_id, "remote": True})
            assert_ok(live.request("session.overlay.close", sid))
            wait_frame(presenter.read, "page.close", presenter.send)
        # the file is read before anything is reserved
        missing = str(tmp_path / "notes" / "missing.png")
        assert_error(
            live.request("session.overlay.open", sid, image=missing),
            f"session.overlay.open: unreadable image: {missing}",
        )
        assert "remoteOverlays" not in find_session(live.tree(), sid)


# A presenter that hands an accepting page its dropped files lists `page.accept` (#1144).
ACCEPT_PRESENTER_KINDS = [*PAGE_PRESENTER_KINDS, "page.accept"]
NO_ACCEPT = "the machine showing this session cannot take dropped files on a page"


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
def test_an_accepting_page_goes_only_to_a_presenter_listing_page_accept(live, tmp_path):
    page = str(_page_file(tmp_path))
    with _page_presenter(live) as (sid, presenter, _):
        refused = live.request("session.overlay.open", sid, html=page, javascript=True, acceptFiles=True)
        assert not refused.ok and live.vocabulary.text(NO_ACCEPT) in refused.error, refused.raw
        assert "remoteOverlays" not in find_session(live.tree(), sid)
        # an ordinary page still goes to it
        _, request = _handed_over(live, sid, presenter, html=page, javascript=True)
        assert_absent(request, "acceptFiles")
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "page.close", presenter.send)
    with _page_presenter(live, ACCEPT_PRESENTER_KINDS) as (sid, presenter, _):
        _, request = _handed_over(live, sid, presenter, html=page, javascript=True, acceptFiles=True)
        assert request["acceptFiles"] is True
        [shown] = find_session(live.tree(), sid)["htmlOverlays"]
        assert shown["acceptFiles"] is True
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "page.close", presenter.send)


test_an_accepting_page_goes_only_to_a_presenter_listing_page_accept_below_the_level = ported_ahead(
    test_an_accepting_page_goes_only_to_a_presenter_listing_page_accept
)


# A presenter that forwards a path clicked in a pane it shows lists `link.click` (#923).
LINK_CLICK_PRESENTER_KINDS = [*CONTENT_PRESENTER_KINDS, "link.click"]
# A presenter that also builds an HTML document page lists `page.document`.
DOCUMENT_PRESENTER_KINDS = [*LINK_CLICK_PRESENTER_KINDS, "page.document"]


def _slot_pages(tree, sid):
    return [slot.get("pageID") for slot in find_session(tree, sid).get("remoteOverlays", [])]


def _forward_click(presenter, gen, rev, raw, pane):
    presenter.send({"kind": "link.click", "gen": gen, "rev": rev, "link": {"raw": raw, "pane": pane, "mode": "overlay"}})


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.42.0")
@pytest.mark.covers("live.present", "field:tree.session.remoteOverlays", streams=("live.present",))
def test_a_presenters_forwarded_click_opens_its_page_there_or_is_refused(live, tmp_path):
    """A path the presenter forwards with `link.click` opens for it as a clicked page with nothing shown here; a missing
    file, a pane the session does not have and a file no page shows each answer one `link.refused` and reserve
    nothing (#923)."""
    _, _, readme, _ = _content_files(tmp_path)
    binary = tmp_path / "notes" / "tool.bin"
    binary.write_bytes(bytes(range(16)))
    with _page_presenter(live, LINK_CLICK_PRESENTER_KINDS) as (sid, presenter, gen):
        pane = _pane_id(live, sid)
        refusals = [
            (str(tmp_path / "notes" / "missing.md"), pane, "notFound"),
            (str(readme), "00000000-0000-0000-0000-000000000000", "paneNotAttached"),
            (str(binary), pane, "notAPage"),
        ]
        for rev, (raw, clicked, reason) in enumerate(refusals, start=2):
            _forward_click(presenter, gen, rev, raw, clicked)
            refused = wait_frame(presenter.read, "link.refused", presenter.send)
            assert refused["link"] == {"reason": reason}, raw
            assert "remoteOverlays" not in find_session(live.tree(), sid), raw
        _forward_click(presenter, gen, len(refusals) + 2, str(readme), pane)
        request = wait_frame(presenter.read, "page.request", presenter.send)["page"]
        assert request["source"] == {"markdown": {"path": str(readme)}}, "the path as clicked, symlinks kept"
        page_id = request["page"]
        live.wait_tree(lambda tree: find_session(tree, sid).get("remoteOverlays") == [{"pageID": page_id}])
        assert find_session(live.tree(), sid)["overlay"] is False, "nothing covers the session here"
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "page.close", presenter.send)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.43.0")
@pytest.mark.covers("live.present", "field:tree.session.remoteOverlays", streams=("live.present",))
def test_a_forwarded_click_on_a_json_lines_file_opens_a_text_page(live, tmp_path):
    """A clicked `.jsonl` or `.ndjson` file, its extension in any case, opens as the presenter's text page (#1028)."""
    folder, *_ = _content_files(tmp_path)
    records = [folder / "events.jsonl", folder / "trace.NDJSON"]
    for path in records:
        path.write_text('{"a":1}\n')
    with _page_presenter(live, LINK_CLICK_PRESENTER_KINDS) as (sid, presenter, gen):
        pane = _pane_id(live, sid)
        for rev, path in enumerate(records, start=2):
            _forward_click(presenter, gen, rev, str(path), pane)
            request = wait_frame(presenter.read, "page.request", presenter.send)["page"]
            assert request["source"] == {"text": {"path": str(path)}}, path
            assert_ok(live.request("session.overlay.close", sid))
            wait_frame(presenter.read, "page.close", presenter.send)


# A presenter that also shows a PDF file lists `page.pdf` (#1155).
PDF_PRESENTER_KINDS = [*LINK_CLICK_PRESENTER_KINDS, "page.pdf"]


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.46.0")
@pytest.mark.covers(
    "session.overlay.open",
    "session.overlay.page.serve",
    "live.present",
    "field:tree.session.remoteOverlays",
    streams=("live.present", "session.overlay.page.serve"),
)
def test_a_pdf_page_goes_only_to_a_presenter_listing_page_pdf(live, tmp_path):
    """A presenter without `page.pdf` gets a refusal of the command and of a forwarded click. One with it gets the page,
    and its channel serves the page's own file, checked again at each read (#1155)."""
    paper, fake = tmp_path / "paper.pdf", tmp_path / "fake.pdf"
    paper.write_bytes(b"%PDF-1.7\npaper\n")
    fake.write_bytes(b"<html>")
    with _page_presenter(live, LINK_CLICK_PRESENTER_KINDS) as (sid, presenter, gen):
        assert_error(live.request("session.overlay.open", sid, pdf=str(paper)), NO_PAGES)
        _forward_click(presenter, gen, 2, str(paper), _pane_id(live, sid))
        refused = wait_frame(presenter.read, "link.refused", presenter.send)
        assert refused["link"] == {"reason": "notOpened"}
        node = find_session(live.tree(), sid)
        assert "remoteOverlays" not in node and node["overlay"] is False
    with _page_presenter(live, PDF_PRESENTER_KINDS) as (sid, presenter, gen):
        page_id, request = _handed_over(live, sid, presenter, pdf=str(paper))
        # macOS's /private/var/... goes as /var/..., as upstream's Foundation standardizes it
        sent = foundation_resolved(str(paper))
        assert request["source"] == {"pdf": {"path": sent}}
        assert_absent(request, "sizePercent", "width", "height")
        assert_subset(find_session(live.tree(), sid)["htmlOverlays"][0], {"id": page_id, "remote": True})
        with live.stream("session.overlay.page.serve", request["token"]) as helper:
            assert helper.reply.ok, helper.reply.raw
            helper.send({"kind": "resource", "id": 1, "path": sent})
            assert _transfer(helper, 1) == ("application/pdf", paper.read_bytes(), None)
            helper.send({"kind": "resource", "id": 2, "path": os.path.join(os.path.dirname(sent), "fake.pdf")})
            assert _transfer(helper, 2) == (None, b"", "file is outside the page's folder")
            paper.write_bytes(b"<html>")
            helper.send({"kind": "resource", "id": 3, "path": sent})
            assert _transfer(helper, 3) == (None, b"", "not a pdf file")
            helper.send({"kind": "bridge", "id": 4, "request": json.dumps({"cmd": "tree"})})
            assert helper.read() == {"kind": "failure", "id": 4, "error": "this page has no bridge"}
            # upstream ends a page whose helper went, so the close comes while the helper serves it
            assert_ok(live.request("session.overlay.close", sid))
            wait_frame(presenter.read, "page.close", presenter.send)
        paper.write_bytes(b"%PDF-1.7\npaper\n")
        _forward_click(presenter, gen, 2, str(fake), _pane_id(live, sid))
        refused = wait_frame(presenter.read, "link.refused", presenter.send)
        assert refused["link"] == {"reason": "notOpened"}, "the origin refuses a file that is no pdf"
        _forward_click(presenter, gen, 3, str(paper), _pane_id(live, sid))
        request = wait_frame(presenter.read, "page.request", presenter.send)["page"]
        assert request["source"] == {"pdf": {"path": str(paper)}}, "the path as clicked"
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "page.close", presenter.send)


# A presenter that runs its own `open` rules on the files it clicks lists `link.snapshot` (#1051).
SNAPSHOT_PRESENTER_KINDS = [*LINK_CLICK_PRESENTER_KINDS, "link.snapshot"]


def _booked_click(presenter, gen, rev, raw, pane, click, openers):
    link = {"raw": raw, "pane": pane, "mode": "overlay", "click": click, "openers": openers}
    presenter.send({"kind": "link.click", "gen": gen, "rev": rev, "link": link})


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.45.0")
@pytest.mark.covers(
    "live.present",
    "session.overlay.page.serve",
    "field:tree.session.remoteOverlays",
    streams=("live.present", "session.overlay.page.serve"),
)
def test_a_booked_click_a_selector_takes_is_offered_one_read_of_its_file(live, tmp_path):
    """A click booked with the presenter's `open` selectors is answered with one `link.snapshot` claim on its file in
    place of a page: the claim serves one read of the offered name, exactly the offered bytes. A refusal names its
    click, and a file no selector takes opens its page as before (#1051)."""
    folder, _, readme, _ = _content_files(tmp_path)
    with _page_presenter(live, SNAPSHOT_PRESENTER_KINDS) as (sid, presenter, gen):
        pane = _pane_id(live, sid)
        click = str(uuid.uuid4()).upper()
        _booked_click(presenter, gen, 2, str(readme), pane, click, ["*.md"])
        offer = wait_frame(presenter.read, "link.snapshot", presenter.send)["link"]
        assert offer["click"].upper() == click
        assert (offer["name"], offer["size"]) == ("README.md", len(readme.read_bytes()))
        assert "remoteOverlays" not in find_session(live.tree(), sid), "a snapshot reserves no page"
        with live.stream("session.overlay.page.serve", offer["token"]) as helper:
            assert helper.reply.ok, helper.reply.raw
            helper.send({"kind": "resource", "id": 1, "path": str(readme)})
            assert _transfer(helper, 1) == (None, b"", "not offered")
            helper.send({"kind": "resource", "id": 2, "path": "README.md"})
            assert _transfer(helper, 2) == ("application/octet-stream", readme.read_bytes(), None)
            helper.send({"kind": "resource", "id": 3, "path": "README.md"})
            assert _transfer(helper, 3) == (None, b"", "not offered")
        with live.stream("session.overlay.page.serve", offer["token"]) as again:
            assert not again.reply.ok, "a token claims once"
        missing = str(uuid.uuid4()).upper()
        _booked_click(presenter, gen, 3, str(folder / "missing.md"), pane, missing, ["*.md"])
        refused = wait_frame(presenter.read, "link.refused", presenter.send)["link"]
        assert (refused["reason"], refused["click"].upper()) == ("notFound", missing)
        _booked_click(presenter, gen, 4, str(readme), pane, str(uuid.uuid4()).upper(), ["*.go"])
        request = wait_frame(presenter.read, "page.request", presenter.send)["page"]
        assert request["source"] == {"markdown": {"path": str(readme)}}
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "page.close", presenter.send)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.46.0")
@pytest.mark.covers("live.present", "field:tree.session.remoteOverlays", streams=("live.present",))
def test_a_booked_click_on_a_pdf_file_follows_the_open_rules(live, tmp_path):
    """A clicked `.pdf` file that an `open *.pdf` selector takes is offered as its bytes, with no page. A file over the
    64 MB limit of a PDF page is refused (#1155)."""
    paper, big = tmp_path / "paper.pdf", tmp_path / "big.pdf"
    paper.write_bytes(b"%PDF-1.7\n")
    with big.open("wb") as handle:
        handle.write(b"%PDF-1.7\n")
        handle.truncate((64 << 20) + 1)
    with _page_presenter(live, [*SNAPSHOT_PRESENTER_KINDS, "page.pdf"]) as (sid, presenter, gen):
        pane = _pane_id(live, sid)
        _booked_click(presenter, gen, 2, str(paper), pane, str(uuid.uuid4()).upper(), ["*.pdf"])
        offer = wait_frame(presenter.read, "link.snapshot", presenter.send)["link"]
        assert (offer["name"], offer["size"]) == ("paper.pdf", 9)
        _booked_click(presenter, gen, 3, str(big), pane, str(uuid.uuid4()).upper(), ["*.pdf"])
        refused = wait_frame(presenter.read, "link.refused", presenter.send)["link"]
        assert refused["reason"] == "notOpened"
        assert "remoteOverlays" not in find_session(live.tree(), sid)


# The origin's claim window for an offered file, and a margin past it.
SNAPSHOT_CLAIM_WINDOW = 30.0
PAST_THE_WINDOW = 2.0


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.45.0")
@pytest.mark.covers(
    "live.present", "session.overlay.page.serve", streams=("live.present", "session.overlay.page.serve")
)
def test_an_offered_file_not_claimed_within_its_window_expires(live, tmp_path):
    """A `link.snapshot` offer that no viewer claims within 30 s expires: its token then claims nothing, as a token
    the origin never offered does, and nothing else of the session changes (#1051)."""
    _, _, readme, _ = _content_files(tmp_path)
    with _page_presenter(live, SNAPSHOT_PRESENTER_KINDS) as (sid, presenter, gen):
        pane = _pane_id(live, sid)
        with live.stream("session.overlay.page.serve", str(uuid.uuid4()).upper()) as unknown:
            assert_error(unknown.reply, "page not claimable")
        _booked_click(presenter, gen, 2, str(readme), pane, str(uuid.uuid4()).upper(), ["*.md"])
        offer = wait_frame(presenter.read, "link.snapshot", presenter.send)["link"]
        time.sleep(SNAPSHOT_CLAIM_WINDOW + PAST_THE_WINDOW)
        with live.stream("session.overlay.page.serve", offer["token"]) as late:
            assert_error(late.reply, "page not claimable")
        assert "remoteOverlays" not in find_session(live.tree(), sid)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.42.0")
@pytest.mark.covers("live.present", "field:tree.session.remoteOverlays", streams=("live.present",))
def test_a_forwarded_relative_line_or_file_url_click_replaces_the_hidden_clicked_page(live, tmp_path):
    """A relative path against the clicked pane's directory, a `path:line`, a `file://` URL and an HTML file each open
    as the presenter's clicked page; once the presenter hides one, the next click closes it there first (#923)."""
    folder, picture, readme, source = _content_files(tmp_path)
    source.write_text("package main\n\nfunc main() {}\n")
    document = folder / "pr.html"
    document.write_text("<!doctype html><title>pr</title><p>a pull request</p>")
    clicks = [
        ("notes/README.md", {"markdown": {"path": str(readme)}}),
        ("notes/main.go:3", {"text": {"path": str(source), "line": 3}}),
        (picture.as_uri(), {"image": {"path": str(picture), "width": 1, "height": 1}}),
        (str(document), {"document": {"path": str(document)}}),
    ]
    with _page_presenter(live, DOCUMENT_PRESENTER_KINDS, cwd=str(tmp_path)) as (sid, presenter, gen):
        pane = _pane_id(live, sid)
        hidden = None
        for rev, (raw, expected) in enumerate(clicks, start=1):
            _forward_click(presenter, gen, 2 * rev, raw, pane)
            if hidden is not None:
                assert wait_frame(presenter.read, "page.close", presenter.send)["page"]["page"] == hidden, raw
            request = wait_frame(presenter.read, "page.request", presenter.send)["page"]
            assert request["source"] == expected, raw
            page_id = request["page"]
            live.wait_tree(lambda tree, page_id=page_id: _slot_pages(tree, sid) == [page_id])
            state = {
                "page": page_id,
                "title": "clicked",
                "address": str(folder),
                "load": "loaded",
                "canGoBack": False,
                "canGoForward": False,
                "hidden": True,
                "appliedSeq": 0,
            }
            presenter.send({"kind": "page.state", "gen": gen, "rev": 2 * rev + 1, "page": state})
            live.wait_tree(lambda tree: find_session(tree, sid).get("hiddenOverlays") == ["session"])
            hidden = page_id
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "page.close", presenter.send)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.page.serve", streams=("session.overlay.page.serve",))
def test_page_serve_serves_a_content_pages_files_under_its_rules(live, tmp_path):
    folder, picture, readme, _ = _content_files(tmp_path)
    (folder / "plot").write_bytes(PNG)
    (folder / "notes.txt").write_text("secret")
    (folder / "fake.png").write_text("<svg/>")
    (tmp_path / "outside.png").write_bytes(PNG)
    with _page_presenter(live, CONTENT_PRESENTER_KINDS) as (sid, presenter, _):
        page_id, request = _handed_over(live, sid, presenter, markdownFile=str(readme))
        with live.stream("session.overlay.page.serve", request["token"]) as helper:
            assert helper.reply.ok, helper.reply.raw
            assert helper.reply.result == {"id": page_id}
            # its own file as text, and a file of its folder only as a picture, whatever its name
            for request_id, (path, expected) in enumerate([
                (readme, (TEXT_MIME, readme.read_bytes(), None)),
                (picture, ("image/png", PNG, None)),
                (folder / "plot", ("image/png", PNG, None)),
                (folder / "notes.txt", (None, b"", NOT_A_PICTURE)),
                (folder / "fake.png", (None, b"", NOT_A_PICTURE)),
                (tmp_path / "outside.png", (None, b"", "file is outside the page's folder")),
            ], start=1):
                helper.send({"kind": "resource", "id": request_id, "path": str(path)})
                assert _transfer(helper, request_id) == expected, path
            # a content page runs no control request
            helper.send({"kind": "bridge", "id": 9, "request": json.dumps({"cmd": "tree"})})
            assert helper.read() == {"kind": "failure", "id": 9, "error": "this page has no bridge"}
            # closed while its helper is still connected: upstream ends a page whose helper goes (see
            # test_losing_the_page_helper_takes_only_the_page_off_its_presenter), and the close ends the helper's channel
            assert_ok(live.request("session.overlay.close", sid))
            wait_frame(presenter.read, "page.close", presenter.send)
            _until_closed(helper)


# A presenter that shows live text pages lists `page.text`: log pages, the text page actions and their results (#978).
TEXT_PRESENTER_KINDS = [*CONTENT_PRESENTER_KINDS, "page.text"]
LOG_REMOTE = "session.overlay.open: the machine presenting this session cannot show a log page"


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.42.1")
@pytest.mark.covers(
    "live.present",
    "session.overlay.open",
    "session.overlay.follow",
    "session.overlay.search",
    "session.overlay.page.serve",
    streams=("live.present", "session.overlay.page.serve"),
)
def test_a_log_page_goes_to_a_presenter_listing_page_text_which_answers_its_text_actions(live, tmp_path):
    """A presenter without `page.text` is refused a log page; one listing it gets the page with its log request, its
    channel serves the log's end and `log.unchanged` while the file holds, and `session.overlay.follow` and `.search`
    run there: the origin answers with the presenter's `page.result`, whose state the tree shows at once, and `presenter
    did not answer` when none comes (#978)."""
    log = tmp_path / "app.log"
    log.write_bytes(b"one\ntwo\n")
    with _page_presenter(live, CONTENT_PRESENTER_KINDS) as (sid, _, _):
        assert_error(live.request("session.overlay.open", sid, textFile=str(log), followFile=True),
                     live.vocabulary.text(LOG_REMOTE))
        assert "remoteOverlays" not in find_session(live.tree(), sid)
    with _page_presenter(live, TEXT_PRESENTER_KINDS) as (sid, presenter, gen):
        page_id, request = _handed_over(live, sid, presenter, textFile=str(log), followFile=True, tail=50)
        assert request["textLog"] == {"tail": 50, "follow": True}
        assert_absent(request, "textSeed")
        with live.stream("session.overlay.page.serve", request["token"]) as helper:
            assert helper.reply.ok, helper.reply.raw
            helper.send({"kind": "log.tail", "id": 1})
            head = helper.read()
            assert head["kind"] == "log.head" and head["offset"] == 0, head
            assert head["stamp"]["size"] == 8
            assert _transfer(helper, 1) == (None, b"one\ntwo\n", None)
            helper.send({"kind": "log.tail", "id": 2, "stamp": head["stamp"]})
            assert helper.read() == {"kind": "log.unchanged", "id": 2}
            # the follow goes to the presenter and the origin replies with its result
            with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
                following = pool.submit(live.request, "session.overlay.follow", sid, mode="off")
                command = wait_frame(presenter.read, "page.command", presenter.send)["page"]
                assert_subset(command, {"page": page_id, "action": "follow", "toggle": "off"})
                state = {"following": False, "revision": 0, "wrap": False,
                         "log": {"lines": 2, "clipped": False, "waiting": False, "unreadable": False}}
                presenter.send({"kind": "page.result", "gen": gen, "rev": 2,
                                "page": {"page": page_id, "seq": command["seq"], "ok": True, "text": "paused",
                                         "state": state}})
                assert assert_ok(clock.result(following, 10)) == {"id": sid, "text": "paused"}
            [shown] = find_session(live.tree(), sid)["htmlOverlays"]
            assert_subset(shown["text"], {"following": False, "lines": 2})
            # a presenter that never answers
            assert_error(live.request("session.overlay.search", sid, text="two"), "presenter did not answer")
            assert_subset(
                wait_frame(presenter.read, "page.command", presenter.send)["page"],
                {"page": page_id, "action": "search", "query": "two"},
            )
            assert_ok(live.request("session.overlay.close", sid))
            wait_frame(presenter.read, "page.close", presenter.send)
            _until_closed(helper)


def _text_action(live, presenter, sid, command, args, expected):
    """Runs `command` on the origin while the presenter takes its `page.command`, checks it against `expected` and
    hands it to the caller, whose answer the origin's reply carries: `(page command, future reply)`."""
    pool = concurrent.futures.ThreadPoolExecutor(max_workers=1)
    reply = pool.submit(live.request, command, sid, **args)
    pool.shutdown(wait=False)
    sent = wait_frame(presenter.read, "page.command", presenter.send)["page"]
    assert_subset(sent, expected)
    return sent, reply


def _page_result(presenter, gen, rev, sent, **result):
    presenter.send({"kind": "page.result", "gen": gen, "rev": rev,
                    "page": {"page": sent["page"], "seq": sent["seq"], **result}})


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.42.1")
@pytest.mark.covers(
    "live.present",
    "session.overlay.wrap",
    "session.overlay.changes",
    "session.overlay.search",
    "session.overlay.follow",
    streams=("live.present",),
)
def test_wrap_changes_and_search_on_a_presenters_log_page_answer_its_result_and_a_page_gone_meanwhile_fails(
    live, tmp_path
):
    """`session.overlay.wrap`, `.changes` and `.search` aimed at a log page a `page.text` presenter shows run there in
    seq order: the origin answers with the presenter's text or error and the tree shows the wrap and query its state
    carries at once; a page the presenter ends while an action waits answers `the viewer showing this overlay is gone`
    (#978)."""
    log = tmp_path / "app.log"
    log.write_bytes(b"one\ntwo\n")
    state = {"following": True, "revision": 0, "wrap": False,
             "log": {"lines": 2, "clipped": False, "waiting": False, "unreadable": False}}
    with _page_presenter(live, TEXT_PRESENTER_KINDS) as (sid, presenter, gen):
        page_id, _ = _handed_over(live, sid, presenter, textFile=str(log), followFile=True, tail=50)
        seqs = []

        sent, reply = _text_action(live, presenter, sid, "session.overlay.wrap", {"mode": "on"},
                                   {"page": page_id, "action": "wrap", "toggle": "on"})
        seqs.append(sent["seq"])
        _page_result(presenter, gen, 2, sent, ok=True, state={**state, "wrap": True})
        assert assert_ok(clock.result(reply, 10)) == {"id": sid}
        [shown] = find_session(live.tree(), sid)["htmlOverlays"]
        assert_subset(shown["text"], {"wrap": True, "following": True})

        sent, reply = _text_action(live, presenter, sid, "session.overlay.search", {"text": "two"},
                                   {"page": page_id, "action": "search", "query": "two"})
        seqs.append(sent["seq"])
        found = {**state, "wrap": True, "query": "two", "revision": 1, "matches": 1, "current": 1}
        _page_result(presenter, gen, 3, sent, ok=True, text="1 of 1", state=found)
        assert assert_ok(clock.result(reply, 10)) == {"id": sid, "text": "1 of 1"}
        [shown] = find_session(live.tree(), sid)["htmlOverlays"]
        assert shown["text"]["search"] == {"query": "two", "matches": 1, "current": 1}

        sent, reply = _text_action(live, presenter, sid, "session.overlay.changes", {"to": "next"},
                                   {"page": page_id, "action": "changes", "step": "next"})
        seqs.append(sent["seq"])
        _page_result(presenter, gen, 4, sent, ok=False, error="no changes", state=found)
        assert_error(clock.result(reply, 10), "no changes")
        assert seqs == sorted(seqs) and len(set(seqs)) == len(seqs), seqs

        # the presenter ends the page before it answers
        _, reply = _text_action(live, presenter, sid, "session.overlay.follow", {"mode": "off"},
                                {"page": page_id, "action": "follow", "toggle": "off"})
        presenter.send({"kind": "page.rejected", "gen": gen, "rev": 5, "page": {"page": page_id, "reason": "closed"}})
        assert_error(clock.result(reply, 10), "the viewer showing this overlay is gone")
        live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))


# A presenter that runs a diff page's file jumps lists `page.files` beside `page.text` (#997).
FILES_PRESENTER_KINDS = [*TEXT_PRESENTER_KINDS, "page.files"]


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.43.0")
@pytest.mark.covers("live.present", "session.overlay.files", "session.overlay.changes", streams=("live.present",))
def test_a_file_jump_goes_only_to_a_presenter_listing_page_files_and_answers_its_result(live, tmp_path):
    """`session.overlay.files` aimed at a diff page a presenter shows runs there only when its hello lists `page.files`:
    the jump travels with its file, the origin answers with the presenter's text, and the tree shows the file its state
    carries at once. A `page.text` presenter without it is sent no jump, which it could not decode, and the local
    refusal answers; its other text actions still go (#997)."""
    patch = tmp_path / "change.diff"
    patch.write_text("diff --git a/a.go b/a.go\n--- a/a.go\n+++ b/a.go\n@@ -1 +1 @@\n-a\n+b\n"
                     "diff --git a/b.go b/b.go\n--- a/b.go\n+++ b/b.go\n@@ -1 +1 @@\n-c\n+d\n", encoding="utf-8")
    with _page_presenter(live, FILES_PRESENTER_KINDS) as (sid, presenter, gen):
        page_id, _ = _handed_over(live, sid, presenter, textFile=str(patch))
        sent, reply = _text_action(live, presenter, sid, "session.overlay.files", {"to": "b.go"},
                                   {"page": page_id, "action": "files", "file": "b.go"})
        assert_absent(sent, "step")
        state = {"revision": 0, "wrap": False, "files": {"count": 2, "current": 2, "path": "b.go"}}
        _page_result(presenter, gen, 2, sent, ok=True, text="2 of 2: b.go", state=state)
        assert assert_ok(clock.result(reply, 10)) == {"id": sid, "text": "2 of 2: b.go"}
        [shown] = find_session(live.tree(), sid)["htmlOverlays"]
        assert shown["text"]["files"] == {"count": 2, "current": 2, "path": "b.go"}

        sent, reply = _text_action(live, presenter, sid, "session.overlay.files", {"to": "9"},
                                   {"page": page_id, "action": "files", "file": "9"})
        _page_result(presenter, gen, 3, sent, ok=False, error="no file 9", state=state)
        assert_error(clock.result(reply, 10), "no file 9")
    with _page_presenter(live, TEXT_PRESENTER_KINDS) as (sid, presenter, gen):
        page_id, _ = _handed_over(live, sid, presenter, textFile=str(patch))
        assert_error(live.request("session.overlay.files", sid, to="2"),
                     live.vocabulary.text("remote page: step it on the machine that shows it"))
        # the next page command the presenter reads is the change step, not the jump
        _text_action(live, presenter, sid, "session.overlay.changes", {"to": "next"},
                     {"page": page_id, "action": "changes", "step": "next"})


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.42.1")
@pytest.mark.covers("live.present", "field:tree.session.remoteOverlays", streams=("live.present",))
@pytest.mark.parametrize(
    ("kinds", "text_log"),
    [
        pytest.param([*LINK_CLICK_PRESENTER_KINDS, "page.text"], {"tail": 5000, "follow": True}, id="page-text"),
        pytest.param(LINK_CLICK_PRESENTER_KINDS, None, id="older"),
    ],
)
def test_a_forwarded_log_click_opens_a_log_page_only_on_a_presenter_listing_page_text(live, tmp_path, kinds, text_log):
    """A `.log` file the presenter forwards with `link.click` opens there as a log page that follows the file's end
    when the presenter lists `page.text`, and as the plain text page it can show when it does not (#978)."""
    log = tmp_path / "app.log"
    log.write_text("one\n")
    with _page_presenter(live, kinds) as (sid, presenter, gen):
        _forward_click(presenter, gen, 2, str(log), _pane_id(live, sid))
        request = wait_frame(presenter.read, "page.request", presenter.send)["page"]
        assert request["source"] == {"text": {"path": str(log)}}
        if text_log is None:
            assert_absent(request, "textLog")
        else:
            assert request["textLog"] == text_log
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "page.close", presenter.send)


# A presenter that follows a Markdown page's links under the grant its request carries lists `page.links` (#931).
LINKS_PRESENTER_KINDS = [*CONTENT_PRESENTER_KINDS, "page.links"]


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.open", "session.overlay.page.serve", streams=("session.overlay.page.serve",))
def test_a_link_grant_goes_only_to_a_presenter_listing_page_links_and_its_channel_serves_under_it(live, tmp_path):
    """`--markdown FILE --navigation` hands a presenter listing `page.links` the grant the origin froze, and the page's
    channel serves Markdown inside the grant as text and anything else only as a picture; any other presenter gets the
    page without links or navigation, served as before links (#931)."""
    folder, _, readme, _ = _content_files(tmp_path)
    (folder / "sub").mkdir()
    guide = folder / "sub" / "guide.md"
    guide.write_text("# guide\n")
    (folder / "sub" / "plot.png").write_bytes(PNG)
    (folder / ".env").write_text("SECRET=1\n")
    (tmp_path / "outside.md").write_text("# outside\n")
    os.symlink(folder / ".env", folder / "secret.md")
    real = os.path.realpath(folder)
    with _page_presenter(live, CONTENT_PRESENTER_KINDS) as (sid, presenter, _):
        _, request = _handed_over(live, sid, presenter, markdownFile=str(readme), navigation=True)
        assert_absent(request, "markdownLinks")
        assert request["navigation"] is False
        with live.stream("session.overlay.page.serve", request["token"]) as helper:
            assert helper.reply.ok, helper.reply.raw
            # a Markdown file below the page's folder is no picture, so it does not cross
            helper.send({"kind": "resource", "id": 1, "path": str(guide)})
            assert _transfer(helper, 1) == (None, b"", NOT_A_PICTURE)
            assert_ok(live.request("session.overlay.close", sid))
            wait_frame(presenter.read, "page.close", presenter.send)
            _until_closed(helper)
    with _page_presenter(live, LINKS_PRESENTER_KINDS) as (sid, presenter, _):
        page_id, request = _handed_over(live, sid, presenter, markdownFile=str(readme), navigation=True)
        assert request["navigation"] is True
        grant = request["markdownLinks"]
        # a Windows origin spells its grant as `canonicalize` does, behind `\\?\`, where only `\` separates
        sep = "\\" if WINDOWS else "/"
        assert grant["root"] in {real, foundation_resolved(real), *([f"\\\\?\\{real}"] if WINDOWS else [])}, grant
        assert grant == {"path": f"{grant['root']}{sep}README.md", "root": grant["root"]}
        root = grant["root"]
        with live.stream("session.overlay.page.serve", request["token"]) as helper:
            assert helper.reply.ok, helper.reply.raw
            assert helper.reply.result == {"id": page_id}
            for request_id, (path, expected) in enumerate([
                (grant["path"], (TEXT_MIME, readme.read_bytes(), None)),
                (sep.join([root, "sub", "guide.md"]), (TEXT_MIME, guide.read_bytes(), None)),
                (sep.join([root, "sub", "plot.png"]), ("image/png", PNG, None)),
                (sep.join([root, ".env"]), (None, b"", NOT_A_PICTURE)),
                (sep.join([root, "secret.md"]), (None, b"", "file is outside the page's folder")),
                (sep.join([root, "..", "outside.md"]), (None, b"", "file is outside the page's folder")),
            ], start=1):
                helper.send({"kind": "resource", "id": request_id, "path": path})
                assert _transfer(helper, request_id) == expected, path
            assert_ok(live.request("session.overlay.close", sid))
            wait_frame(presenter.read, "page.close", presenter.send)
            _until_closed(helper)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.41.0")
@pytest.mark.covers("live.present", "session.overlay.open", "session.overlay.resize", streams=("live.present",))
def test_a_point_resize_of_an_auto_sized_image_merges_on_the_presenter(live, tmp_path):
    _, picture, _, _ = _content_files(tmp_path)
    with _page_presenter(live, [*CONTENT_PRESENTER_KINDS, "overlay.points"]) as (sid, presenter, _):
        page_id, request = _handed_over(live, sid, presenter, image=str(picture))
        assert_absent(request, "sizePercent", "width", "height")
        # a point resize of the picture the presenter fitted sends only its axes, to merge into that fit; a resize
        # that replaces the size ends it
        for seq, (args, expected, omitted) in enumerate([
            ({"width": 600}, {"sizePercent": 95, "width": 600, "merge": True}, ("height",)),
            ({"height": 300}, {"sizePercent": 95, "height": 300, "merge": True}, ("width",)),
            ({"sizePercent": 60, "width": 500}, {"sizePercent": 60, "width": 500}, ("height", "merge")),
            ({"height": 200}, {"sizePercent": 60, "width": 500, "height": 200}, ("merge",)),
        ], start=1):
            assert_ok(live.request("session.overlay.resize", sid, **args))
            changed = wait_frame(presenter.read, "page.command", presenter.send)["page"]
            assert_subset(changed, {"page": page_id, "seq": seq, "action": "resize", **expected})
            assert_absent(changed, *omitted)
        assert_ok(live.request("session.overlay.close", sid))
        wait_frame(presenter.read, "page.close", presenter.send)


def _lost_page(adapter, page_id):
    """The `page.close` of a page whose channel was lost: an origin that keeps the page says that nobody closed it."""
    return {"page": page_id, **({"reason": "channel-lost"} if adapter.has("pages-survive") else {})}


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.overlay.page.serve", streams=("session.overlay.page.serve",))
def test_losing_the_page_helper_takes_only_the_page_off_its_presenter(live, adapter, tmp_path):
    with _page_presenter(live) as (sid, presenter, _):
        page_id, _, _, helper = _claimed_page(live, sid, presenter, tmp_path)
        helper.close()
        assert wait_frame(presenter.read, "page.close", presenter.send)["page"] == _lost_page(adapter, page_id)
        if adapter.has("pages-survive"):
            # the page waits, parked, for the next presenter, and still closes for good here
            parked = [{"pageID": page_id, "parked": True}]
            live.wait_tree(lambda tree: find_session(tree, sid).get("remoteOverlays") == parked)
            assert _outcome(live, page_id) == {"pageID": page_id, "outcome": "pending"}
            assert_ok(live.request("session.overlay.close", sid))
        else:
            # upstream ends it
            live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))
        assert _outcome(live, page_id) == {"pageID": page_id, "outcome": "dismissed"}
        _presenters(live, sid, {"mirrors": 0, "presenter": True})


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("session.overlay.page.serve", streams=("session.overlay.page.serve",))
def test_a_page_helper_that_stops_reading_loses_its_channel(live, adapter, tmp_path):
    """A helper that asks for a file and reads none of it: the origin's file worker waits for room (upstream's
    `sendWaiting`) until the blocked write times out (5 s) and the channel closes, which ends the wait. The page then
    goes off its presenter as when the helper hangs up."""
    with _page_presenter(live) as (sid, presenter, _):
        page_id, page, _, helper = _claimed_page(live, sid, presenter, tmp_path)
        with helper:
            # far more than the socket, the channel's queue (8 lines) and one more line hold
            huge = page.parent / "huge.bin"
            huge.write_bytes(bytes(range(256)) * (16 * 1024))
            helper.send({"kind": "resource", "id": 1, "path": str(huge)})
            # the origin started to serve the file; the helper reads nothing more of it
            assert helper.read()["kind"] == "head"
            closed = wait_frame(presenter.read, "page.close", presenter.send, timeout=30)
            assert closed["page"] == _lost_page(adapter, page_id)
            kinds = _until_ended(helper)
            # Windows' pipe disconnect discards what the helper left unread; a socket's close keeps it readable.
            assert set(kinds) <= {"chunk"}, kinds
        if adapter.has("pages-survive"):
            parked = [{"pageID": page_id, "parked": True}]
            live.wait_tree(lambda tree: find_session(tree, sid).get("remoteOverlays") == parked)
            assert_ok(live.request("session.overlay.close", sid))
        else:
            live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))
        assert _outcome(live, page_id) == {"pageID": page_id, "outcome": "dismissed"}
        _presenters(live, sid, {"mirrors": 0, "presenter": True})


def _granted(live, sid, kinds=PAGE_PRESENTER_KINDS):
    """Another presenter of `sid` whose hello lists `kinds`, granted the role: `(stream, its generation)`."""
    presenter, gen = _subscribed(live, sid, "presenter", kinds)
    presenter.send({"kind": "presenter.acquire", "gen": gen, "rev": 1})
    wait_frame(presenter.read, "presenter.granted", presenter.send)
    return presenter, gen


def _parked(live, sid, entry):
    def parked(tree):
        assert find_session(tree, sid).get("remoteOverlays") == [entry]
        return True

    parked.__qualname__ = f"remoteOverlays of {sid} reading {entry}"
    live.wait_tree(parked)


@LIVE_IN_ANY_SHELL
@PAGES_SURVIVE
@pytest.mark.covers(
    "session.overlay.open",
    "session.overlay.close",
    "session.overlay.result",
    "field:tree.session.remoteOverlays",
    "field:tree.session.htmlOverlays",
)
def test_a_page_whose_presenter_goes_waits_parked_for_the_next_one(live, tmp_path):
    page = _page_file(tmp_path)
    with _page_presenter(live) as (sid, presenter, _):
        page_id, first = _handed_over(live, sid, presenter, html=str(page), cwd=str(page.parent), sizePercent=70)
        presenter.close()
        _parked(live, sid, {"sizePercent": 70, "pageID": page_id, "parked": True})
        assert_subset(find_session(live.tree(), sid)["htmlOverlays"][0], {"id": page_id, "remote": True, "parked": True})
        assert _outcome(live, page_id) == {"pageID": page_id, "outcome": "pending"}
        # the next presenter is handed the same page again, under a fresh claim and without raising the session
        later, _ = _granted(live, sid)
        with later:
            again = wait_frame(later.read, "page.request", later.send)["page"]
            assert_subset(again, {"page": page_id, "source": first["source"], "sizePercent": 70, "follow": False})
            assert again["token"] != first["token"]
            _parked(live, sid, {"sizePercent": 70, "pageID": page_id})
            assert _outcome(live, page_id) == {"pageID": page_id, "outcome": "pending"}
            assert_ok(live.request("session.overlay.close", sid))
            assert wait_frame(later.read, "page.close", later.send)["page"] == {"page": page_id}
        assert _outcome(live, page_id) == {"pageID": page_id, "outcome": "dismissed"}


@LIVE_IN_ANY_SHELL
@PAGES_SURVIVE
@pytest.mark.covers("session.overlay.open", "session.overlay.close", "session.overlay.result")
def test_a_page_closed_while_parked_is_not_handed_on(live, tmp_path):
    page = _page_file(tmp_path)
    with _page_presenter(live) as (sid, presenter, _):
        closed, _ = _handed_over(live, sid, presenter, html=str(page))
        presenter.close()
        _parked(live, sid, {"pageID": closed, "parked": True})
        assert assert_ok(live.request("session.overlay.close", sid))["id"] == sid
        live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))
        assert _outcome(live, closed) == {"pageID": closed, "outcome": "dismissed"}
        later, _ = _granted(live, sid)
        with later:
            # the first page the next presenter is handed is one opened now, never the closed one
            opened, _ = _handed_over(live, sid, later, url="https://example.com/a")
            assert opened != closed
            assert_ok(live.request("session.overlay.close", sid))
            assert wait_frame(later.read, "page.close", later.send)["page"] == {"page": opened}


@pytest.mark.since("0.40.0")
@pytest.mark.covers("live.attach.group")
def test_group_attach_validates_before_remote_discovery(ctl):
    command = ctl.vocabulary.command("live.attach.group")
    assert_error(ctl.request(command), f"{command} requires a host")
    assert_error(ctl.request(command, host="  "), f"{command} requires a host")
    assert_error(ctl.request(command, host="unused.invalid"), f"{command} requires a remote session")
    assert_error(ctl.request(command, "bad\nname", host="unused.invalid"), "invalid remote session")


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.40.0")
@pytest.mark.covers("live.tree", "field:result.remote", "session.companion.page", "session.companion.new")
def test_tree_parent_membership_lists_companions_in_sidebar_order(live, tmp_path):
    sid = _live_session(live)
    page_path = tmp_path / "membership.html"
    page_path.write_text("<!doctype html><title>membership</title>")
    page = assert_ok(live.request("session.companion.page", sid, html=str(page_path)))["id"]
    companion = assert_ok(live.request("session.companion.new", sid, noSelect=True))["id"]
    tree_cmd = live.vocabulary.command("live.tree")

    def rows(response):
        return {row["id"]: row for row in assert_ok(response)["remote"]["sessions"]}

    listed = rows(live.wait_response(tree_cmd, None, lambda r: {sid, page, companion} <= rows(r).keys()))
    members = listed[sid]["companions"]
    assert {member["id"] for member in members} == {page, companion}
    assert all(member["name"] == listed[member["id"]]["name"] for member in members)
    assert [member["id"] for member in members] == [
        row for row in session_ids(live.tree()) if row in {page, companion}
    ]
    assert_absent(listed[page], "companions")
    assert_absent(listed[companion], "companions")
    assert_ok(live.request("session.close", sid))


HEADLESS_ORIGIN_MARKS = (
    pytest.mark.since("0.42.0"),
    pytest.mark.requires("posix-command-line", reason="the remote origin's sshd is POSIX only"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
)


def headless_origin(test):
    """A test against the staged `ngterm-headless` (upstream's agterm-server), behind the harness's own sshd."""
    for mark in reversed(HEADLESS_ORIGIN_MARKS):
        test = mark(test)
    return test


@headless_origin
@pytest.mark.covers("live.tree", "field:result.remote")
def test_live_tree_reports_a_headless_origin(ctl, remote_origin):
    """A headless origin has no screen of its own to show what its presenter refuses, and says so; an app with windows
    does not."""
    app = assert_ok(ctl.request(ctl.vocabulary.command("live.tree")))["remote"]
    assert_absent(app, "headless")
    origin = Ctl(remote_origin.instance)
    assert assert_ok(origin.request(origin.vocabulary.command("live.tree")))["remote"]["headless"] is True


WINDOW_COMMANDS = (
    "window.new",
    "window.select",
    "window.go",
    "window.close",
    "window.rename",
    "window.delete",
    "window.resize",
    "window.move",
    "window.zoom",
    "window.fullscreen",
    "window.minimize",
    "window.remote.open",
    "sidebar",
    "sidebar.mode",
    "sidebar.flagged-layout",
    "sidebar.density",
    "sidebar.workspace-weight",
    "sidebar.expand",
    "sidebar.collapse",
    "sidebar.width",
    "font.inc",
    "font.dec",
    "font.reset",
    "quick",
    "quick.type",
    "quick.text",
    "dashboard",
    "surface.zoom",
    "theme.set",
    "theme.list",
    "keymap.reload",
    "keymap.list",
    "keymap.run",
    "config.reload",
    "browser.clear",
    "browser.links",
)


@headless_origin
@pytest.mark.covers("window.new", "sidebar", "font.inc", "quick", "dashboard", "theme.set", "config.reload")
def test_a_headless_origin_refuses_what_drives_a_window(remote_origin):
    """Upstream's `HeadlessCommandPolicy`: each command only a window can carry out is refused by name, before it runs."""
    origin = Ctl(remote_origin.instance)
    for command in WINDOW_COMMANDS:
        assert_error(
            origin.request(command),
            f"{command} is not available on ngterm-headless: it drives a window on the machine showing it",
        )


@pytest.mark.since("0.42.0")
@pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell")
@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
@pytest.mark.covers(
    "session.copy",
    "session.paste",
    "session.selectall",
    "session.search",
    "session.overlay.copy",
    "session.overlay.text",
)
def test_a_headless_origin_refuses_a_panes_clipboard_commands(remote_origin):
    """Upstream's `ServerCommandPolicy` leaves them out of what the server serves: each is refused by name, before it
    runs, also for a session whose pane is up. It needs no ssh, so it runs on Windows too."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    try:
        for command in (
            "session.copy",
            "session.paste",
            "session.selectall",
            "session.search",
            "session.overlay.copy",
            "session.overlay.text",
        ):
            assert_error(origin.request(command, sid), f"{command} is not available on ngterm-headless")
    finally:
        assert_ok(origin.request("session.close", sid))


@pytest.mark.since("0.43.0")
@pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell")
@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
@pytest.mark.covers("update.check", "version")
def test_a_headless_origin_refuses_an_update_check_and_reports_no_schedule(remote_origin):
    """Upstream's `ServerCommandPolicy` leaves `update.check` out of what the server serves: it drives the desktop
    app's own updater. `version` carries no `updates`. It needs no ssh, so it runs on Windows too."""
    origin = Ctl(remote_origin.instance)
    assert_error(origin.request("update.check"), "update.check is not available on ngterm-headless")
    assert_absent(assert_ok(origin.request("version")), "updates")


@pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell")
@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
@pytest.mark.covers("session.close.checked", "remote.list")
def test_a_headless_origin_refuses_a_checked_close_and_the_remotes_list(remote_origin):
    """Upstream's `ServerCommandPolicy` (v0.47.0) leaves both out of what the server serves. No `since`: the build
    gives these answers below that level too."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    for command, target in (("session.close.checked", sid), ("remote.list", None)):
        assert_error(origin.request(command, target), f"{command} is not available on ngterm-headless")
    assert sid in session_ids(origin.tree())
    assert_ok(origin.request("session.close", sid))


@headless_origin
@pytest.mark.covers("session.new", "session.companion.new", "ask.open", "pick.open")
def test_a_headless_origin_refuses_a_wait_and_an_ask_or_pick_with_nowhere_to_show(remote_origin):
    """A `--wait` pane has no window to be held in, and a GUI ask or a pick with no session to bind it to has no window
    to show in; each is refused after the command's own checks."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    assert_error(
        origin.request("session.new", command="true", wait=True),
        "session.new --wait is not available on ngterm-headless",
    )
    assert_error(origin.request("session.new", wait=True), "--wait requires --command")
    assert_error(
        origin.request("session.companion.new", sid, command="true", wait=True),
        "session.companion.new --wait is not available on ngterm-headless",
    )
    buttons = [{"id": "y", "label": "Yes"}]
    assert_error(
        origin.request("ask.open", title="deploy?", style="gui", buttons=buttons),
        "ask.open needs --target on ngterm-headless, which has no window to show it in",
    )
    items = [{"id": "a", "label": "Alpha"}]
    assert_error(
        origin.request("pick.open", items=items),
        "pick.open needs --session on ngterm-headless, which has no window to show it in",
    )
    assert_error(origin.request("pick.open"), "pick.open requires items")
    assert_ok(origin.request("session.close", sid))


HELD_PRESENTER_KINDS = [*PAGE_PRESENTER_KINDS, "pick.request", "pick.resolve", "pick.rejected", "pick.dismiss",
                        "pending.snapshot", "job.token"]


def _pending_batch(stream, timeout=30):
    """The frames a headless origin held for a new presenter: its `pending.chunk` frames' slices joined in order at the
    `pending.commit`, pings acked on the way."""
    deadline = clock.monotonic() + timeout
    data = b""
    while (remaining := deadline - clock.monotonic()) > 0:
        frame = stream.read(remaining)
        if frame.get("kind") == "ping":
            stream.send({"kind": "ack", "gen": frame["gen"], "rev": 0})
        elif frame.get("kind") == "pending.chunk":
            data += base64.b64decode(frame["pending"]["data"])
        elif frame.get("kind") == "pending.commit":
            return json.loads(data)
    pytest.fail(f"no pending.commit within {timeout}s")


@headless_origin
@pytest.mark.covers(
    "ask.open",
    "pick.open",
    "session.overlay.open",
    "session.overlay.job.run",
    "live.present",
    "field:tree.session.interactions",
    streams=("live.present", "session.overlay.job.run"),
)
def test_a_headless_origin_holds_interactions_for_the_next_presenter(remote_origin):
    """Upstream's `ServerStreams` pending interactions: an ask, a pick and a program opened while nobody presents the
    session wait there, unpresented, and are listed on its node; the next presenter listing `pending.snapshot` gets
    them at once as one batch, the job under an offer token its helper must claim with; when that presenter goes, what
    it did not settle waits again."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    buttons = [{"id": "y", "label": "Yes"}]
    ask = assert_ok(origin.request("ask.open", sid, title="deploy?", style="terminal", buttons=buttons,
                                   timeout=600))["id"]
    pick = assert_ok(origin.request("pick.open", sid, items=[{"id": "a", "label": "Alpha"}]))["id"]
    assert_ok(origin.request("session.overlay.open", sid, command="true"))
    held = find_session(origin.tree(), sid)["interactions"]
    assert [(entry["kind"], entry["state"]) for entry in held] == [
        ("ask", "unpresented"),
        ("pick", "unpresented"),
        ("job", "unpresented"),
    ]
    assert [held[0]["id"], held[1]["id"]] == [ask, pick]
    assert isinstance(held[0]["deadline"], float), "an ask's --timeout is its deadline"
    assert_absent(held[2], "deadline")
    job = held[2]["id"]
    with origin.stream("session.overlay.job.run", job) as early:
        assert_error(early.reply, "job not claimable")

    presenter, gen = _subscribed(origin, sid, "presenter", HELD_PRESENTER_KINDS)
    with presenter:
        presenter.send({"kind": "presenter.acquire", "gen": gen, "rev": 1})
        wait_frame(presenter.read, "presenter.granted", presenter.send)
        batch = _pending_batch(presenter)
        assert [frame["kind"] for frame in batch] == ["ask.request", "pick.request", "overlay.request"]
        assert [batch[0]["ask"]["id"], batch[1]["pick"]["id"], batch[2]["overlay"]["job"]] == [ask, pick, job]
        token = batch[2]["overlay"]["token"]
        assert held_interactions(origin.tree(), sid) == [("ask", "offered"), ("pick", "offered"), ("job", "offered")]
        assert isinstance(find_session(origin.tree(), sid)["interactions"][2]["deadline"], float), \
            "a job's launch window starts at its offer"
        with origin.stream("session.overlay.job.run", job) as untokened:
            assert_error(untokened.reply, "job not claimable")
        with origin.stream("session.overlay.job.run", job, token=token) as helper:
            assert helper.reply.ok, helper.reply.raw
            assert helper.read()["context"]["command"] == "true"
            helper.send({"kind": "started"})
            helper.send({"kind": "exited", "code": 0})
            origin.wait_tree(lambda tree: [kind for kind, _ in held_interactions(tree, sid)] == ["ask", "pick"])
    origin.wait_tree(lambda tree: held_interactions(tree, sid) == [("ask", "unpresented"), ("pick", "unpresented")])
    assert_ok(origin.request("session.close", sid))


# A presenter whose clears and seens its origin applies under its own reset rules (#999).
STATUS_CLEAR_KINDS = [*OLDER_KINDS, "status.clear"]


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.43.0")
@pytest.mark.covers("live.present", "session.status", "notify", streams=("live.present",))
def test_the_origin_applies_its_presenters_status_clear_and_seen(live):
    """Upstream's `onlyThePresentersStatusClearAndSeenReachTheHost` and `aClearedOriginStatusIsGoneFromTheNextSnapshot`:
    the origin lists `status.clear`; a mirror's clear and seen change nothing; the presenter's manual clear ends the
    status, which its viewers then get as idle, and its viewed seen lowers the unseen badge."""
    sid = _live_session(live)
    assert_ok(live.request("session.status", sid, status="blocked"))
    assert_ok(live.request("notify", sid, title="build", body="done"))
    live.wait_tree(lambda tree: find_session(tree, sid).get("unseen", 0) >= 1)
    presenter, hello = _subscribed_hello(live, sid, "presenter", STATUS_CLEAR_KINDS)
    assert "status.clear" in hello["hello"]["kinds"], hello
    gen = hello["gen"]
    mirror, mirror_gen = _subscribed(live, sid, "mirror", STATUS_CLEAR_KINDS)
    with presenter, mirror:
        presenter.send({"kind": "presenter.acquire", "gen": gen, "rev": 1})
        wait_frame(presenter.read, "presenter.granted", presenter.send)
        mirror.send({"kind": "status.clear", "gen": mirror_gen, "rev": 1, "status": {"reason": "manual"}})
        mirror.send({"kind": "status.seen", "gen": mirror_gen, "rev": 2, "status": {"reason": "viewed"}})
        assert_ok(live.request("session.context", sid, mode="set", text="fence"))
        assert "status" not in _kinds_before(mirror, "fence")
        node = find_session(live.tree(), sid)
        assert node.get("status") == "blocked" and node.get("unseen", 0) >= 1, node
        presenter.send({"kind": "status.clear", "gen": gen, "rev": 2, "status": {"reason": "manual"}})
        assert wait_frame(mirror.read, "status", mirror.send).get("status") is None
        presenter.send({"kind": "status.seen", "gen": gen, "rev": 3, "status": {"reason": "viewed"}})
        live.wait_tree(lambda tree: "status" not in find_session(tree, sid) and "unseen" not in find_session(tree, sid))
    assert_ok(live.request("session.close", sid))


# A viewer that asks for the presenter role again when the origin reports it vacant (#1008).
VACANCY_KINDS = [*OLDER_KINDS, "presenter.vacant"]


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.43.0")
@pytest.mark.covers("live.present", "field:tree.session.presenters", streams=("live.present",))
def test_the_presenter_leaving_tells_the_mirrors_that_list_it_the_role_is_vacant(live):
    """Upstream's `aClosedStreamTellsTheMirrorsThatSpeakItTheRoleIsVacant`: when the presenter's stream ends, a refused
    mirror that lists `presenter.vacant` is told so and its next acquire is granted; an older mirror is not told."""
    sid = _live_session(live)
    presenter = _acquired(live, sid, VACANCY_KINDS)
    mirror, mirror_gen = _subscribed(live, sid, "presenter", VACANCY_KINDS)
    older, older_gen = _subscribed(live, sid, "presenter")
    with mirror, older:
        with presenter:
            for stream, gen in [(mirror, mirror_gen), (older, older_gen)]:
                stream.send({"kind": "presenter.acquire", "gen": gen, "rev": 1})
                wait_frame(stream.read, "presenter.refused", stream.send)
        wait_frame(mirror.read, "presenter.vacant", mirror.send)
        mirror.send({"kind": "presenter.acquire", "gen": mirror_gen, "rev": 2})
        wait_frame(mirror.read, "presenter.granted", mirror.send)
        _presenters(live, sid, {"mirrors": 1, "presenter": True})
        assert_ok(live.request("session.context", sid, mode="set", text="fence"))
        assert "presenter.vacant" not in _kinds_before(older, "fence")
    assert_ok(live.request("session.close", sid))


def _status_clear(gen, rev, reason, pane):
    return {"kind": "status.clear", "gen": gen, "rev": rev, "status": {"reason": reason, "pane": pane}}


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.43.0")
@pytest.mark.covers("live.present", "session.status", streams=("live.present",))
def test_a_presenters_typing_clears_the_origins_status_by_the_origins_status_reset(adapter):
    """Upstream's `applyPresenterClear` for typing: a key or a submit in the pane that owns the status clears it only as
    the origin's own Status reset says (here `enter`), and a key in a pane that does not own it never does."""
    instance = adapter.launch(settings={"restoreMode": "live", "statusReset": "enter"})
    live = Ctl(instance)
    try:
        sid = _live_session(live)
        assert_ok(live.request("session.status", sid, status="blocked"))
        presenter = live.stream(live.vocabulary.command("live.present"), sid)
        assert presenter.reply.ok, presenter.reply.raw
        with presenter:
            presenter.send(_hello("presenter", STATUS_CLEAR_KINDS))
            gen = wait_frame(presenter.read, "hello", presenter.send)["gen"]
            snapshot = wait_frame(presenter.read, "snapshot", presenter.send)["snapshot"]
            owner = snapshot["status"].get("pane") or snapshot["layout"]["primary"]
            presenter.send({"kind": "presenter.acquire", "gen": gen, "rev": 1})
            wait_frame(presenter.read, "presenter.granted", presenter.send)
            presenter.send(_status_clear(gen, 2, "key", owner))
            presenter.send(_status_clear(gen, 3, "submit", "scratch"))
            assert_ok(live.request("session.context", sid, mode="set", text="fence"))
            assert "status" not in _kinds_before(presenter, "fence")
            assert find_session(live.tree(), sid).get("status") == "blocked"
            presenter.send(_status_clear(gen, 4, "submit", owner))
            assert wait_frame(presenter.read, "status", presenter.send).get("status") is None
            live.wait_tree(lambda tree: "status" not in find_session(tree, sid))
        assert_ok(live.request("session.close", sid))
    finally:
        adapter.stop(instance)


# -- what a presenter answers to an ask

CHOICES = [{"id": name, "label": name.title()} for name in ("red", "green", "blue")]
OK_CANCEL = {"buttons": [{"id": "ok", "label": "OK"}, {"id": "no", "label": "Cancel"}], "cancelButton": "no"}
# name: (what `ask.open` adds, the answers that change nothing, the answer taken, the result's own fields)
PRESENTED_ASKS = {
    "buttons": (
        {},
        [{"button": "other"}, {"button": "ok", "text": "x"}, {"button": "ok", "selected": []}, {"text": "x"}],
        {"button": "ok"},
        {"id": "ok", "label": "OK", "index": 0},
    ),
    "cancel-button": ({}, [{"button": "no", "text": "x"}], {"button": "no"}, None),
    "dismissed": ({}, [{"selected": ["red"]}], {}, None),
    "input": (
        {"input": "line"},
        [{"button": "ok"}, {"button": "ok", "text": "a\nb"}, {"button": "ok", "text": "a", "selected": []}],
        {"button": "ok", "text": "typed"},
        {"id": "ok", "text": "typed"},
    ),
    "one-of-a-list": (
        {"choices": CHOICES},
        [
            {"button": "ok"},
            {"button": "ok", "selected": []},
            {"button": "ok", "selected": ["red", "blue"]},
            {"button": "ok", "selected": ["pink"]},
            {"button": "ok", "selected": ["red"], "text": "x"},
        ],
        {"button": "ok", "selected": ["green"]},
        {"id": "ok", "selected": ["green"]},
    ),
    "many-of-a-list": (
        {"choices": CHOICES, "multiple": True, "other": "Other"},
        [
            {"button": "ok", "selected": ["blue", "red"]},
            {"button": "ok", "selected": ["red"], "text": "  "},
            {"button": "ok", "selected": ["red"], "text": "a\tb"},
        ],
        {"button": "ok", "selected": ["red", "blue"], "text": "mauve"},
        {"id": "ok", "selected": ["red", "blue"], "text": "mauve"},
    ),
}


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("ask.open", "ask.result", "field:result.ask", "live.present", streams=("live.present",))
def test_a_presenters_answer_is_taken_only_when_the_ask_could_give_it(live):
    kinds = [*PAGE_PRESENTER_KINDS, "ask.request", "ask.dismiss"]
    with _page_presenter(live, kinds) as (sid, presenter, gen):
        rev = itertools.count(2)
        for name, (form, refused, taken, expected) in PRESENTED_ASKS.items():
            ask = assert_ok(live.request("ask.open", sid, title="Proceed?", style="terminal", **OK_CANCEL, **form))["id"]
            request = wait_frame(presenter.read, "ask.request", presenter.send)["ask"]
            assert request["id"] == ask, name
            about = {key: request[key] for key in ("id", "owner", "offer") if key in request}

            def answer(about=about, **values):
                presenter.send({"kind": "ask.resolve", "gen": gen, "rev": next(rev), "ask": {**about, **values}})

            # an answer under another hand-over is late
            answer(about={**about, "owner": about["owner"] + 1}, **taken)
            for values in refused:
                answer(**values)
            # frames are applied in order, so the answer to a ping comes after all of them
            presenter.send({"kind": "ping", "gen": gen, "rev": next(rev)})
            wait_frame(presenter.read, "ack", presenter.send)
            assert assert_ok(live.request("ask.result", ask))["ask"]["result"] == "pending", name
            answer(**taken)
            result = live.wait_response(
                "ask.result", ask, lambda reply: assert_ok(reply)["ask"]["result"] != "pending"
            )
            got = assert_ok(result)["ask"]
            if expected is None:
                assert got == {"result": "escaped"}, name
            else:
                assert_subset(got, {"result": "answered", **expected})


@LIVE_IN_ANY_SHELL
@pytest.mark.covers(
    "session.overlay.job.run",
    "session.overlay.open",
    "session.overlay.close",
    "session.overlay.result",
    streams=("session.overlay.job.run",),
)
def test_a_presenters_overlay_that_never_exits_leaves_why_it_ended(live):
    with _page_presenter(live) as (sid, presenter, gen):
        rev = itertools.count(2)

        def opened():
            assert_ok(live.request("session.overlay.open", sid, command="true"))
            return wait_frame(presenter.read, "overlay.request", presenter.send)["overlay"]["job"]

        def ended(why):
            live.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid))
            assert_error(live.request("session.overlay.result", sid), f"overlay ended: {why}")

        # the presenter cannot show it
        presenter.send({"kind": "overlay.rejected", "gen": gen, "rev": next(rev), "overlay": {"job": opened()}})
        ended("launch-failed")

        for line, why in (
            ({"kind": "launch-failed", "reason": "no such program"}, "launch-failed"),
            ({"kind": "canceled"}, "canceled"),
            # the helper never told how the program ended: its connection closes on a frame that only the origin sends
            ({"kind": "cancel"}, "unknown"),
        ):
            with live.stream("session.overlay.job.run", opened()) as helper:
                assert helper.read()["kind"] == "context"
                helper.send({"kind": "started"})
                helper.send(line)
                ended(why)

        # a close tells the helper to stop its program
        with live.stream("session.overlay.job.run", opened()) as helper:
            assert helper.read()["kind"] == "context"
            helper.send({"kind": "started"})
            assert_ok(live.request("session.overlay.close", sid))
            assert wait_frame(helper.read, "cancel", helper.send) == {"kind": "cancel"}
