"""What a quit and a relaunch on the same state directory bring back. Each test starts its own instance through the
`launch` fixture and relaunches it with `launch.relaunch`, which SIGTERMs the launched pid and starts the same binary
on the same root."""

import json
import os
import re
import shutil
import signal
import sys
import time
import uuid
from contextlib import contextmanager

import pytest
from agterm_conformance import clock, llvm_profiles
from agterm_conformance.command_line import login_shell_print, read_written
from agterm_conformance.match import (
    assert_absent,
    assert_error,
    assert_ok,
    find_session,
    program_argv,
    session_ids,
    workspaces,
)
from agterm_conformance.plugin import Launcher, launch_options
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.state_files import blocked, wait_window_saved
from agterm_conformance.wait import MOUNTED_FIELD, wait_until

WINDOWS = sys.platform == "win32"
WINDOWS_SHELLS = pytest.mark.requires(
    "windows-shells", reason="Rust-only, Windows: panes run PowerShell or cmd.exe, which read a replay their own way"
)
# How long a pane's PowerShell may take to start on a loaded Windows: its first start in a fresh profile builds caches.
SHELL_START = 60.0
# A program that runs until it is ended, and arguments each shell reads specially: Python ignores what follows its
# `-c` script, which keeps them in the argv the pane's foreground reports.
PROGRAM_ARGUMENTS = (
    "-c",
    "import time; time.sleep(600)",
    "a b",
    "it's",
    'say "hi"',
    "",
    "$HOME",
    "semi;colon",
    "x&y|z",
    "100%",
    "^caret",
    "(paren)",
)
# A restart command any Live shell runs as a program of its own, and the foreground argv it shows: PowerShell's `cat`
# is its own Get-Content, which starts no process.
RESTART_COMMAND, RESTART_ARGV = (
    ("ping -n 600 127.0.0.1", ["ping", "-n", "600", "127.0.0.1"]) if WINDOWS else ("cat", ["cat"])
)
LIVE = pytest.mark.requires(
    "live-sessions", reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell"
)
# A Live test that types no line of a particular shell, so it holds in the Rust build's bash and PowerShell Live too.
LIVE_IN_ANY_SHELL = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)


def _new(ctl, **args):
    sid = assert_ok(ctl.request("session.new", **args))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _layout(tree):
    """What a relaunch must keep: the workspace/session model, without the live process state."""
    kept = (
        "id",
        "name",
        "flagged",
        "context",
        "tint",
        "tintOn",
        "split",
        "hasSplit",
        "splitAxis",
        "restoreCommand",
        "active",
    )
    return [
        {
            "id": workspace["id"],
            "name": workspace["name"],
            "collapsed": workspace.get("collapsed", False),
            "tint": (workspace.get("tint"), workspace.get("tintOn")),
            "sessions": [{key: session.get(key) for key in kept} for session in workspace["sessions"]],
        }
        for workspace in workspaces(tree)
    ]


def _marker():
    return f"RL{uuid.uuid4().hex[:8].upper()}"


@pytest.mark.covers("behavior:restore.relaunch-keeps-layout")
def test_relaunch_keeps_workspaces_sessions_and_their_metadata(launch):
    ctl = launch()
    window = assert_ok(ctl.request("window.list"))["windows"][0]
    assert_ok(ctl.request("window.rename", window["id"], name="kept window"))
    alpha = assert_ok(ctl.request("workspace.new", name="alpha"))["id"]
    first = _new(ctl, workspace=alpha, name="first")
    assert_ok(ctl.request("session.flag", first, mode="on"))
    assert_ok(ctl.request("session.context", first, mode="set", text="what it is for"))
    assert_ok(ctl.request("session.tint", first, mode="set", tint="green", tintOn=["icon", "name"]))
    assert_ok(ctl.request("workspace.tint", alpha, mode="set", tint="red", tintOn=["name"]))
    assert_ok(ctl.request("session.split", first, mode="on", axis="horizontal"))
    ctl.wait_mounted(first, "right")
    second = _new(ctl, workspace=alpha, name="second")
    assert_ok(ctl.request("session.split", second, mode="on"))
    ctl.wait_mounted(second, "right")
    assert_ok(ctl.request("session.split", second, mode="off"))
    assert_ok(ctl.request("session.restore", second, mode="none"))
    # Before a structural change: upstream saves a selection 0.3s later, and SIGTERM ends it with no final save.
    assert_ok(ctl.request("session.select", first))
    folded = assert_ok(ctl.request("workspace.new", name="folded", collapsed=True))["id"]
    before = ctl.tree()
    assert folded in {node["id"] for node in workspaces(before)}
    assert find_session(before, first)["active"] is True
    assert find_session(before, first)["tint"] == "green"

    ctl = launch.relaunch(ctl)
    after = ctl.wait_tree(lambda tree: find_session(tree, first)["realized"] is True)
    assert _layout(after) == _layout(before)
    assert find_session(after, first)["active"] is True
    (restored,) = assert_ok(ctl.request("window.list"))["windows"]
    assert (restored["id"], restored["name"]) == (window["id"], "kept window")


@pytest.mark.parametrize(
    "mode", ["none", pytest.param("live", marks=pytest.mark.requires("live-any-shell", reason="Live in any login shell"))]
)
@pytest.mark.since("0.42.0")
@pytest.mark.covers("behavior:restore.relaunch-keeps-layout", "window.new", "session.page")
def test_every_window_comes_back_with_its_sessions_splits_and_page_after_a_quit(launch, mode):
    ctl = launch(settings={"restoreMode": mode})
    assert_ok(ctl.request("session.rename", session_ids(ctl.tree())[0], name="in the first"))
    second = assert_ok(ctl.request("window.new", name="second"))["id"]
    wide = assert_ok(ctl.request("session.new", window=second, name="wide"))["id"]
    assert_ok(ctl.request("session.split", wide, mode="on", axis="horizontal"))
    ctl.wait_mounted(wide, "left", "right")
    page_file = ctl.instance.root / "page.html"
    page_file.write_text("<!doctype html><title>Page</title><p>a page", encoding="utf-8")
    page = assert_ok(ctl.request("session.page", wide, window=second, html=str(page_file)))["id"]
    assert_ok(ctl.request("window.rename", second, name="renamed"))

    def windows(ctl):
        listed = assert_ok(ctl.request("window.list"))["windows"]
        return {
            (window["id"], window["name"], window["open"]): _layout(assert_ok(ctl.request("tree", window=window["id"])))
            for window in listed
        }

    # the last change before the quit
    assert_ok(ctl.request("session.rename", wide, name="the last title"))
    before = windows(ctl)
    assert len(before) == 2
    ctl = launch.relaunch(ctl)
    assert windows(ctl) == before
    restored = find_session(assert_ok(ctl.request("tree", window=second)), page)
    assert restored["content"] == "page"
    assert [shown["file"] for shown in restored["htmlOverlays"]] == [str(page_file)]


@pytest.mark.since("0.41.0")
@pytest.mark.covers("behavior:restore.relaunch-keeps-layout")
def test_hex_tints_survive_a_relaunch(launch):
    """A hex tint is saved as its one lowercase color string and read back after a relaunch
    (`AppStoreTintTests.tintsSurviveASaveAndReload`, `SidebarTintTests.hexTintEncodesAsOneColorString`)."""
    ctl = launch()
    work = assert_ok(ctl.request("workspace.new", name="hex"))["id"]
    sid = _new(ctl, workspace=work)
    assert_ok(ctl.request("session.tint", sid, mode="set", tint="#3A7BD5", tintOn=["icon", "name"]))
    assert_ok(ctl.request("workspace.tint", work, mode="set", tint="112233", tintOn=["name"]))
    assert_ok(ctl.request("session.select", sid))
    before = ctl.tree()

    ctl = launch.relaunch(ctl)
    after = ctl.wait_tree(lambda tree: find_session(tree, sid)["realized"] is True)
    session = find_session(after, sid)
    assert (session["tint"], session["tintOn"]) == ("#3a7bd5", ["icon", "name"])
    (workspace,) = [node for node in workspaces(after) if node["id"] == work]
    assert (workspace["tint"], workspace["tintOn"]) == ("#112233", ["name"])
    assert _layout(after) == _layout(before)


@pytest.mark.covers("behavior:restore.relaunch-keeps-layout")
def test_relaunch_forgets_what_is_not_persisted(launch):
    ctl = launch()
    sid = _new(ctl)
    assert_ok(ctl.request("session.select", sid))
    assert_ok(ctl.request("session.status", sid, status="blocked"))
    assert_ok(ctl.request("session.scratch", sid, mode="on"))
    ctl.wait_mounted(sid, "scratch")
    # After the select, which clears unseen.
    assert_ok(ctl.request("notify", sid, body="relaunch"))
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("unseen", 0) >= 1)

    ctl = launch.relaunch(ctl)
    node = find_session(ctl.wait_tree(lambda tree: find_session(tree, sid)["realized"] is True), sid)
    assert node["scratch"] is False
    assert_absent(node, "status", "statusChangedAt", "unseen")


@pytest.mark.since("0.39.1")
@pytest.mark.covers("behavior:restore.relaunch-keeps-layout", "field:tree.session.lastSelectedAt")
def test_last_selected_at_survives_a_relaunch(launch):
    ctl = launch()
    first = _new(ctl)
    second = _new(ctl)
    assert_ok(ctl.request("session.select", first))
    assert_ok(ctl.request("session.select", second))
    # A structural change after the selections: upstream saves a selection 0.3s later, and SIGTERM ends it unsaved.
    assert_ok(ctl.request("workspace.new", name="saved", collapsed=True))
    before = ctl.tree()
    stamps = {sid: find_session(before, sid)["lastSelectedAt"] for sid in (first, second)}

    ctl = launch.relaunch(ctl)
    # The restore reselects `second` without restamping either one; approx for the epoch's float round trip.
    after = ctl.wait_tree(lambda tree: find_session(tree, second)["realized"] is True)
    assert find_session(after, second)["active"] is True
    for sid, stamp in stamps.items():
        assert find_session(after, sid)["lastSelectedAt"] == pytest.approx(stamp, abs=1e-3), sid


@pytest.mark.since("0.39.1")
@pytest.mark.covers("behavior:restore.relaunch-keeps-layout", "field:tree.flaggedOrder")
def test_flagged_order_survives_relaunch(launch):
    ctl = launch()
    first, second, third = _new(ctl), _new(ctl), _new(ctl)
    for sid in (third, first, second):
        assert_ok(ctl.request("session.flag", sid, mode="on"))
    assert_ok(ctl.request("session.flag", second, mode="move", before=third))
    assert ctl.tree()["tree"]["flaggedOrder"] == [second, third, first]

    ctl = launch.relaunch(ctl)
    assert ctl.tree()["tree"]["flaggedOrder"] == [second, third, first]


@pytest.mark.since("0.39.1")
@pytest.mark.covers("behavior:restore.relaunch-keeps-layout", "session.companion.page")
def test_a_page_companion_comes_back_after_relaunch(launch):
    """A page companion is saved like any session (#930): its row comes back as a page under its parent, its page open
    again, and the parent's terminal companion stays under the parent too."""
    ctl = launch()
    parent = _new(ctl)
    page_file = ctl.instance.root / "companion.html"
    page_file.write_text("<!doctype html><title>Companion</title><p>companion page</p>")
    page = assert_ok(ctl.request("session.companion.page", parent, html=str(page_file)))["id"]
    terminal = assert_ok(ctl.request("session.companion.new", parent, noSelect=True))["id"]
    assert find_session(ctl.tree(), page)["content"] == "page"
    # A structural change after the creates, so the saved layout is current when SIGTERM ends the run.
    assert_ok(ctl.request("workspace.new", name="saved", collapsed=True))

    ctl = launch.relaunch(ctl)
    tree = ctl.wait_tree(lambda tree: find_session(tree, parent)["realized"] is True)
    restored = find_session(tree, page)
    assert restored["content"] == "page" and restored["parent"] == parent
    (shown,) = restored["htmlOverlays"]
    assert shown["file"] == str(page_file)
    assert find_session(tree, terminal)["parent"] == parent


@pytest.mark.since("0.42.0")
@pytest.mark.covers("behavior:restore.relaunch-keeps-layout", "session.page")
def test_a_page_session_comes_back_with_its_companions_after_relaunch(launch):
    ctl = launch()
    target = _new(ctl)
    page_file = ctl.instance.root / "session.html"
    page_file.write_text("<!doctype html><title>Session</title><p>session page</p>")
    held_file = ctl.instance.root / "held.html"
    held_file.write_text("<!doctype html><title>Held</title><p>held page</p>")
    page = assert_ok(ctl.request("session.page", target, html=str(page_file)))["id"]
    terminal = assert_ok(ctl.request("session.companion.new", page, noSelect=True))["id"]
    held = assert_ok(ctl.request("session.companion.page", page, html=str(held_file)))["id"]
    # A structural change after the creates, so the saved layout is current when SIGTERM ends the run.
    assert_ok(ctl.request("workspace.new", name="saved", collapsed=True))

    ctl = launch.relaunch(ctl)
    tree = ctl.wait_tree(lambda tree: find_session(tree, target)["realized"] is True)
    ids = session_ids(tree)
    assert ids[ids.index(target) :][:4] == [target, page, terminal, held]
    restored = find_session(tree, page)
    assert restored["content"] == "page"
    assert_absent(restored, "parent")
    (shown,) = restored["htmlOverlays"]
    assert shown["file"] == str(page_file)
    assert find_session(tree, terminal)["parent"] == page
    companion_page = find_session(tree, held)
    assert companion_page["content"] == "page" and companion_page["parent"] == page
    (shown,) = companion_page["htmlOverlays"]
    assert shown["file"] == str(held_file)


@pytest.mark.since("0.47.1")
@pytest.mark.covers("behavior:restore.relaunch-keeps-layout", "session.page", "session.companion.page")
def test_markdown_page_rows_come_back_after_relaunch(launch):
    ctl = launch()
    target = _new(ctl)
    folder = ctl.instance.root / "notes"
    folder.mkdir()
    path = folder / "notes.md"
    path.write_text("# Notes\n\n[guide](guide.md)\n", encoding="utf-8")
    page = assert_ok(ctl.request("session.page", target, markdownFile=str(path), navigation=True))["id"]
    held = assert_ok(ctl.request("session.companion.page", page, markdownFile=str(path)))["id"]
    # a structural change after the creates, so the saved layout is current when SIGTERM ends the run
    assert_ok(ctl.request("workspace.new", name="saved", collapsed=True))

    ctl = launch.relaunch(ctl)
    tree = ctl.wait_tree(lambda tree: find_session(tree, target)["realized"] is True)
    for row, parent, navigation in ((page, None, True), (held, page, False)):
        restored = find_session(tree, row)
        assert (restored["content"], restored.get("parent")) == ("page", parent)
        (shown,) = restored["htmlOverlays"]
        assert (shown["markdown"], shown.get("navigation", False)) == (str(path), navigation)


test_markdown_page_rows_come_back_after_relaunch_below_the_level = ported_ahead(
    test_markdown_page_rows_come_back_after_relaunch
)


@pytest.mark.covers("behavior:restore.rerun-types-pinned-command")
@pytest.mark.requires("posix-shell", reason="the pinned line runs in /bin/sh")
def test_rerun_types_the_pinned_line_at_the_next_launch(launch):
    ctl = launch(settings={"restoreMode": "rerun"})
    sid = _new(ctl)
    marker = _marker()
    # The pin prints the marker split in two, so only its output matches.
    assert_ok(ctl.request("session.restore", sid, mode="set", command=f"printf '%s%s\\n' {marker[:4]} {marker[4:]}"))
    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    # Not anchored at the line's start: the line is typed before the shell's first prompt, and a /bin/sh without a
    # line editor (dash) does not echo it again after that prompt, so the output follows the prompt on its line.
    ctl.wait_text(sid, rf"(?m){marker}$")
    # The pin persists for the launches after this one too.
    assert find_session(ctl.tree(), sid)["restoreCommand"].endswith(marker[4:])


@pytest.mark.covers("behavior:restore.fresh-shells-ignore-pins")
@pytest.mark.requires("posix-shell", reason="the pinned line and the probe run in /bin/sh")
def test_fresh_shells_do_not_run_the_pin(launch):
    ctl = launch()
    assert assert_ok(ctl.request("restore.mode"))["restore"]["configured"] == "none"
    sid = _new(ctl)
    pinned, probe = _marker(), _marker()
    assert_ok(ctl.request("session.restore", sid, mode="set", command=f"printf '%s%s\\n' {pinned[:4]} {pinned[4:]}"))
    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    # A line typed after the launch shows up; had the pin run, its output would sit above it.
    assert_ok(ctl.request("session.type", sid, text=f"printf '%s%s\\n' {probe[:4]} {probe[4:]}\n"))
    ctl.wait_text(sid, rf"(?m)^{probe}$")
    assert not re.search(rf"(?m)^{pinned}$", assert_ok(ctl.request("session.text", sid, all=True))["text"])


@pytest.mark.covers("behavior:restore.rerun-replays-captured-command")
@pytest.mark.requires("posix-shell", reason="the captured program is started from /bin/sh")
def test_rerun_replays_the_captured_foreground_program(launch):
    ctl = launch(settings={"restoreMode": "rerun"})
    sid = _new(ctl)
    # A job of its own: upstream captures the foreground group's leader, and an exec'd program would share the
    # shell's group, led by macOS's setuid `login`. The shell passes the pane's hangup on to it at the quit.
    assert_ok(ctl.request("session.type", sid, text="sleep 600\n"))
    ctl.wait_tree(lambda tree: program_argv(find_session(tree, sid).get("foreground")) == ["sleep", "600"])
    assert assert_ok(ctl.request("restore.capture"))["count"] >= 1
    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: program_argv(find_session(tree, sid).get("foreground")) == ["sleep", "600"])


def _kill(instance):
    """Ends the app as a crash does, with no quit; `launch.relaunch` then only starts it again."""
    # Windows has no SIGKILL: os.kill there ends the process with TerminateProcess
    os.kill(instance.process.pid, getattr(signal, "SIGKILL", signal.SIGTERM))
    clock.wait_process(instance.process, 10)
    llvm_profiles.record_lost(instance.process.pid, instance.process.args[0], "a test killed the app")


def _wait_saved(ctl, programs):
    """Waits until the window files hold exactly `programs`, {session: argv}, as the running commands."""

    def saved():
        files = (ctl.instance.state_dir / "windows").glob("*.json")
        commands = {
            session["id"].upper(): program_argv(session["foregroundCommand"])
            for file in files
            for workspace in json.loads(read_written(file))["workspaces"]
            for session in workspace["sessions"]
            if session.get("foregroundCommand")
        }
        return commands == {sid.upper(): argv for sid, argv in programs.items()}

    # an implementation that does not read `autosave_seconds` saves each 5 minutes
    wait_until(saved, timeout=330)


def _runs_sleep(ctl, sid, seconds):
    ctl.wait_tree(lambda tree: program_argv(find_session(tree, sid).get("foreground")) == ["sleep", seconds])


def _one_program(launch, folder):
    ctl = launch(settings={"restoreMode": "rerun"}, autosave_seconds=2)
    sid = _new(ctl)
    assert_ok(ctl.request("session.type", sid, text="sleep 600\n"))
    _runs_sleep(ctl, sid, "600")
    return ctl, sid


def _programs_in_folders(launch, folder):
    ctl = launch(settings={"restoreMode": "rerun"}, autosave_seconds=2)
    folders = {name: folder / name for name in ("kept", "gone", "away")}
    for path in folders.values():
        path.mkdir()
    sids = {name: _new(ctl, cwd=os.fspath(path)) for name, path in folders.items()}
    moves = folder / "moves.py"
    moves.write_text("import os, time\nos.chdir('/')\ntime.sleep(600)\n")
    # `away` runs first: a save that holds the other two then read it too
    lines = {"away": f"'{sys.executable}' '{moves}'", "kept": "sleep 601", "gone": "sleep 602"}
    for name, line in lines.items():
        assert_ok(ctl.request("session.type", sids[name], text=f"{line}\n"))
        ctl.wait_tree(lambda tree, name=name: find_session(tree, sids[name]).get("foreground"))
    return ctl, sids, folders


@pytest.fixture(scope="module")
def before_crash(adapter, request, tmp_path_factory):
    """`before_crash(scene)` gives the launcher of the scene and what the scene returned, and then stops its instance.
    All scenes start together: the reference saves each 5 minutes, so they wait for their own saves at the same time."""
    launchers, started = [], {}

    def start(scene):
        launch = Launcher(adapter, **launch_options(request))
        launchers.append(launch)
        try:
            return launch, scene(launch, tmp_path_factory.mktemp("crash"))
        except Exception as error:  # noqa: BLE001 - it fails only the test of its scene
            return launch, error

    @contextmanager
    def take(scene):
        # a rerun of the test finds no scene
        launch, ready = started.pop(scene, None) or start(scene)
        try:
            if isinstance(ready, Exception):
                raise ready
            yield launch, *ready
        finally:
            launchers.remove(launch)
            launch.stop_all()

    try:
        for scene in (_one_program, _programs_in_folders):
            started[scene] = start(scene)
        yield take
    finally:
        for launch in launchers:
            launch.stop_all()


@pytest.mark.since("0.47.0")
@pytest.mark.covers("behavior:restore.rerun-replays-captured-command")
@pytest.mark.requires("posix-shell", reason="the captured program is started from /bin/sh")
def test_rerun_replays_the_running_program_after_a_crash(before_crash):
    with before_crash(_one_program) as (launch, ctl, sid):
        _wait_saved(ctl, {sid: ["sleep", "600"]})
        _kill(ctl.instance)
        ctl = launch.relaunch(ctl)
        ctl.wait_mounted(sid, "left")
        _runs_sleep(ctl, sid, "600")


@pytest.mark.since("0.47.0")
@pytest.mark.covers("behavior:restore.rerun-replays-captured-command")
@pytest.mark.requires("posix-shell", reason="the captured programs are started from /bin/sh")
def test_a_crash_replays_no_program_of_another_or_a_missing_directory(before_crash):
    with before_crash(_programs_in_folders) as (launch, ctl, sids, folders):
        _wait_saved(ctl, {sids["kept"]: ["sleep", "601"], sids["gone"]: ["sleep", "602"]})
        _kill(ctl.instance)
        ctl = launch.relaunch(ctl, between=folders["gone"].rmdir)
        for name in ("gone", "away", "kept"):
            assert_ok(ctl.request("session.select", sids[name]))
            ctl.wait_mounted(sids[name], "left")
        _runs_sleep(ctl, sids["kept"], "601")
        for name in ("gone", "away"):
            # a shell reads the line: a replayed program would hold the pane
            marker = _marker()
            assert_ok(ctl.request("session.type", sids[name], text=f"printf '%s%s\\n' {marker[:4]} {marker[4:]}\n"))
            ctl.wait_text(sids[name], rf"(?m)^{marker}$")


@pytest.mark.since("0.47.0")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "behavior:restore.rerun-replays-captured-command")
@pytest.mark.requires("live-any-shell", reason="ends the live session through the Rust build's own session server")
@pytest.mark.requires("posix-shell", reason="the captured program is started from a POSIX login shell")
def test_live_replays_the_saved_program_whose_session_died_in_the_crash(launch, adapter):
    ctl = launch(settings={"restoreMode": "live"}, autosave_seconds=2)
    sid = _new(ctl)
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
    assert_ok(ctl.request("session.type", sid, text="sleep 600\n"))

    def runs(tree):
        return program_argv(find_session(tree, sid).get("foreground")) == ["sleep", "600"]

    ctl.wait_tree(runs)
    _wait_saved(ctl, {sid: ["sleep", "600"]})
    _kill(ctl.instance)
    ended = adapter.reap_leftovers(ctl.instance)
    assert ended and "killed session" in ended, ended
    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(runs)


def _windows_shell(name):
    """The full path of the Windows shell `name` (`powershell` 5.1 and `cmd` from the system directory, `pwsh` 7 from
    `PATH`), or None when this machine has none."""
    system = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32")
    path = {
        "powershell": os.path.join(system, "WindowsPowerShell", "v1.0", "powershell.exe"),
        "cmd": os.path.join(system, "cmd.exe"),
    }.get(name) or shutil.which("pwsh")
    return path if path and os.path.isfile(path) else None


def _crt_quoted(argument, always=False):
    """`argument` as one word of a command line the C runtime splits."""
    if not always and argument and not re.search(r'[ \t"]', argument):
        return argument
    quoted, backslashes = '"', 0
    for character in argument:
        if character == "\\":
            backslashes += 1
            continue
        quoted += "\\" * (backslashes * 2 + 1 if character == '"' else backslashes) + character
        backslashes = 0
    return quoted + "\\" * (backslashes * 2) + '"'


def _program_line(shell, argv):
    """The line that starts `argv` at `shell`'s prompt, as a user would type it: in PowerShell under the legacy argument
    passing every version has, each word already quoted for the C runtime; in `cmd.exe` every word in quotes."""
    if shell == "cmd":
        return " ".join(_crt_quoted(word, always=True) for word in argv) + "\n"
    words = " ".join("'" + _crt_quoted(word).replace("'", "''") + "'" for word in argv[1:])
    return f"& {{ $PSNativeCommandArgumentPassing = 'Legacy' ; & '{argv[0]}' {words} }}\n"


def _launch_in(launch, shell):
    path = _windows_shell(shell)
    if path is None:
        pytest.skip(f"no {shell} on this machine")
    return launch(settings={"restoreMode": "rerun"}, pane_shell=path)


def _wait_prompt(ctl, sid, shell):
    """Wait for `shell`'s first prompt: what is typed before PowerShell's line editor reads keys can be lost."""
    prompt = r"(?m)^[A-Z]:\\[^\n]*>\s*\Z" if shell == "cmd" else r"(?m)^PS [^\n]*>\s*\Z"
    ctl.wait_text(sid, prompt, timeout=SHELL_START)


@WINDOWS_SHELLS
@pytest.mark.covers("behavior:restore.rerun-replays-captured-command")
@pytest.mark.parametrize("shell", ["powershell", "pwsh", "cmd"])
def test_rerun_replays_the_captured_program_into_a_windows_shell(launch, shell):
    ctl = _launch_in(launch, shell)
    sid = _new(ctl)
    _wait_prompt(ctl, sid, shell)
    argv = [sys.executable, *PROGRAM_ARGUMENTS]
    assert_ok(ctl.request("session.type", sid, text=_program_line(shell, argv)))

    def running(tree):
        foreground = program_argv(find_session(tree, sid).get("foreground"))
        assert foreground and foreground[1:] == list(PROGRAM_ARGUMENTS), foreground
        return foreground

    captured = running(ctl.wait_tree(running, timeout=SHELL_START))
    assert assert_ok(ctl.request("restore.capture"))["count"] >= 1
    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    # the replay is typed as the shell starts, quoted for it: the same argv runs again
    ctl.wait_tree(lambda tree: program_argv(find_session(tree, sid).get("foreground")) == captured, timeout=SHELL_START)


@WINDOWS_SHELLS
@pytest.mark.covers("behavior:restore.rerun-types-pinned-command")
@pytest.mark.parametrize("shell", ["powershell", "pwsh", "cmd"])
def test_rerun_types_the_pinned_line_into_a_windows_shell(launch, shell):
    ctl = _launch_in(launch, shell)
    sid = _new(ctl)
    marker = _marker()
    # The pin prints the marker joined from two halves, so only its output matches.
    line = f"echo {marker[:4]}^{marker[4:]}" if shell == "cmd" else f"Write-Output ('{marker[:4]}' + '{marker[4:]}')"
    assert_ok(ctl.request("session.restore", sid, mode="set", command=line))
    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, rf"(?m)^{marker}\s*$", timeout=SHELL_START)


@LIVE
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch")
def test_live_session_survives_the_relaunch(launch):
    ctl = launch(settings={"restoreMode": "live"})
    sid = _new(ctl)
    vocabulary = ctl.vocabulary
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(vocabulary.backed_key) is True)
    marker = _marker()
    assert_ok(ctl.request("session.type", sid, text=f"printf '%s%s\\n' {marker[:4]} {marker[4:]}\n"))
    ctl.wait_text(sid, rf"(?m)^{marker}$")
    rows = assert_ok(ctl.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
    (before,) = [row for row in rows if row.get("sessionID") == sid and row["pane"] == "left"]

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(vocabulary.backed_key) is True)

    def same_daemon(response):
        rows = assert_ok(response)[vocabulary.result_key]["entries"]
        (row,) = [row for row in rows if row.get("sessionID") == sid]
        assert (row["daemon"], row["observation"]) == (before["daemon"], "running"), row
        return row

    after = ctl.wait_response(vocabulary.command("live.list"), None, same_daemon)
    (row,) = [row for row in after.result[vocabulary.result_key]["entries"] if row.get("sessionID") == sid]
    # The same shell, not a new one: its leader pid and its screen came through the quit.
    assert row["leaderPID"] == before["leaderPID"]
    ctl.wait_text(sid, rf"(?m)^{marker}$", all=True)
    # the relaunched app is of the server's own login, so its pane is not on an earlier helper (#972)
    assert_absent(find_session(ctl.tree(), sid), "liveHostStale")


def _inventory(ctl):
    return assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]


def _live_row(ctl, sid):
    """The row of the session's left pane, once its live session runs."""

    def running(response):
        rows = assert_ok(response)[ctl.vocabulary.result_key]["entries"]
        (row,) = [row for row in rows if row.get("sessionID") == sid and row["pane"] == "left"]
        assert row["observation"] == "running", row
        return row

    return running(ctl.wait_response(ctl.vocabulary.command("live.list"), None, running))


def _refused_saves(ctl, kept):
    """The only window's file as a directory, so each save of the window fails; the file with the session `kept` is back
    afterwards."""
    (window,) = assert_ok(ctl.request("window.list"))["windows"]
    return blocked(wait_window_saved(ctl.instance.state_dir, window["id"], kept))


@pytest.mark.requires("live-any-shell", reason="the mark of a window whose file lacks panes is the Rust build's own")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "live.prune", "live.list")
def test_a_live_session_that_no_save_took_outlives_a_crash(launch):
    ctl = launch(settings={"restoreMode": "live"})
    kept = _live_row(ctl, _new(ctl))
    with _refused_saves(ctl, kept["sessionID"]):
        unsaved = _live_row(ctl, _new(ctl))
        _kill(ctl.instance)

    # twice: the first launch writes the window's file again
    for _ in range(2):
        ctl = launch.relaunch(ctl)
        listed = _inventory(ctl)
        rows = {row["daemon"]: row for row in listed["entries"]}
        for row in (kept, unsaved):
            after = rows[row["daemon"]]
            assert (after["observation"], after["leaderPID"]) == ("running", row["leaderPID"]), after
        assert listed["inventoryComplete"] is False
        assert_error(
            ctl.request(ctl.vocabulary.command("live.prune")),
            "the pane inventory is incomplete or has conflicting owners, so no daemon can be safely pruned",
        )

    # the way out for the user: without that window, the session is an orphan that the prune ends
    (lost,) = assert_ok(ctl.request("window.list"))["windows"]
    assert_ok(ctl.request("window.new", name="other"))
    assert_ok(ctl.request("window.delete", lost["id"]))
    prune = ctl.vocabulary.command("live.prune")
    pruned = ctl.wait_response(prune, None, lambda response: assert_ok(response)["affected"] == 1)
    assert assert_ok(pruned)["text"] == f"killed {unsaved['daemon']}"


@pytest.mark.requires("live-any-shell", reason="the mark of a window whose file lacks panes is the Rust build's own")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "live.list")
def test_a_save_that_lands_after_a_refused_one_brings_the_live_session_back_after_a_crash(launch):
    ctl = launch(settings={"restoreMode": "live"})
    kept = _live_row(ctl, _new(ctl))
    with _refused_saves(ctl, kept["sessionID"]) as saved:
        sid = _new(ctl)
        before = _live_row(ctl, sid)
    assert_ok(ctl.request("session.rename", sid, name="saved again"))
    wait_until(lambda: "saved again" in read_written(saved))
    wait_until(lambda: not list(ctl.instance.state_dir.glob("*.unsaved")))
    _kill(ctl.instance)

    ctl = launch.relaunch(ctl)
    assert find_session(ctl.tree(), sid)["name"] == "saved again"
    after = _live_row(ctl, sid)
    assert (after["daemon"], after["leaderPID"]) == (before["daemon"], before["leaderPID"])
    assert _inventory(ctl)["inventoryComplete"] is True


def _numbered_lines(marker, count):
    """A line for the shell of a Live pane that prints `marker` with the numbers 1 to `count`, one on each line."""
    if WINDOWS:
        return f'1..{count} | ForEach-Object {{ "{marker}-$_" }}\n'
    return f"seq -f '{marker}-%g' 1 {count}\n"


# zmx keeps 10,000 lines since the pin of 0.44.0, and 2,000 before.
@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.44.0")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch")
def test_a_live_session_keeps_thousands_of_lines_of_history_after_a_relaunch(launch):
    lines = 6000
    ctl = launch(settings={"restoreMode": "live"})
    sid = _new(ctl)
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
    marker = _marker()
    assert_ok(ctl.request("session.type", sid, text=_numbered_lines(marker, lines)))
    ctl.wait_text(sid, rf"(?m)^{marker}-{lines}\s*$", timeout=SHELL_START)

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, rf"(?m)^{marker}-{lines}\s*$")
    text = assert_ok(ctl.request("session.text", sid, all=True))["text"]
    numbers = [int(number) for number in re.findall(rf"(?m)^{marker}-(\d+)\s*$", text)]
    assert len(numbers) == lines, f"{len(numbers)} lines, the first is {numbers[:1]}"
    assert numbers == list(range(1, lines + 1))
    assert_ok(ctl.request("session.close", sid))


def _live_rows(ctl, sid):
    rows = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]["entries"]
    return {row["pane"]: row for row in rows if row.get("sessionID") == sid}


def _running_scratch(ctl, sid):
    def running(response):
        rows = assert_ok(response)[ctl.vocabulary.result_key]["entries"]
        row = next((row for row in rows if row.get("sessionID") == sid and row["pane"] == "scratch"), {})
        assert (row.get("state"), row.get("observation")) == ("claimed", "running"), row
        return row

    return running(ctl.wait_response(ctl.vocabulary.command("live.list"), None, running))


def _shown_live_scratch(ctl, sid):
    assert_ok(ctl.request("session.scratch", sid, mode="on"))
    ctl.wait_mounted(sid, "scratch")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("scratchPaneID") is not None)
    return find_session(ctl.tree(), sid)["scratchPaneID"], _running_scratch(ctl, sid)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.43.0")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "field:tree.session.scratchPaneID")
def test_a_live_scratch_comes_back_hidden_and_shows_the_same_shell_after_a_relaunch(launch):
    ctl = launch(settings={"restoreMode": "live"})
    sid = _new(ctl)
    pane, before = _shown_live_scratch(ctl, sid)
    marker = _marker()
    assert_ok(ctl.request("session.type", sid, pane="scratch", text=login_shell_print(marker)))
    ctl.wait_text(sid, rf"(?m)^{marker}$", pane="scratch")

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    assert find_session(ctl.tree(), sid)["scratch"] is False
    # hidden, yet its live session runs on, claimed
    hidden = _running_scratch(ctl, sid)
    assert (hidden["daemon"], hidden["leaderPID"]) == (before["daemon"], before["leaderPID"])

    assert _shown_live_scratch(ctl, sid)[0] == pane
    ctl.wait_text(sid, rf"(?m)^{marker}$", pane="scratch", all=True)
    assert _live_rows(ctl, sid)["scratch"]["leaderPID"] == before["leaderPID"]
    assert_ok(ctl.request("session.close", sid))


def _write_settings(text):
    def write(path):
        if path.is_dir():
            path.rmdir()
        path.write_text(text, encoding="utf-8")

    return write


def _unreadable_settings(path):
    # A directory in the file's place: it exists, yet no platform reads it as a file.
    path.unlink()
    path.mkdir()


BROKEN_SETTINGS = [
    pytest.param(_write_settings('{"restoreMode": "live",}x'), id="damaged"),
    pytest.param(_write_settings('{"restoreMode": "Live"}'), id="unknown-mode"),
    pytest.param(_unreadable_settings, id="unreadable"),
]


def _live_pane_and_scratch(launch):
    """A Live session whose pane and shown scratch run, and a check that the same two shells still run."""
    ctl = launch(settings={"restoreMode": "live"})
    sid = _new(ctl)
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
    _shown_live_scratch(ctl, sid)
    before = {pane: (row["daemon"], row["leaderPID"]) for pane, row in _live_rows(ctl, sid).items()}
    assert set(before) == {"left", "scratch"}

    def kept(ctl):
        rows = _live_rows(ctl, sid)
        # An ended session has no leaderPID.
        assert {pane: (row["daemon"], row.get("leaderPID")) for pane, row in rows.items()} == before
        assert {row["observation"] for row in rows.values()} == {"running"}

    return ctl, sid, kept


def _on_fresh_shells(ctl, sid):
    ctl.wait_mounted(sid, "left")
    assert find_session(ctl.tree(), sid).get(ctl.vocabulary.backed_key) is not True, "a fresh shell"
    assert_ok(ctl.request("session.scratch", sid, mode="on"))
    ctl.wait_mounted(sid, "scratch")


def _attached_again(launch, ctl, sid, kept):
    settings = ctl.instance.state_dir / "settings.json"
    ctl = launch.relaunch(ctl, between=lambda: _write_settings('{"restoreMode": "live"}')(settings))
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
    _shown_live_scratch(ctl, sid)
    kept(ctl)
    assert_ok(ctl.request("session.close", sid))


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.47.0")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "field:tree.session.backedByLive")
@pytest.mark.parametrize("broken", BROKEN_SETTINGS)
def test_live_shells_outlive_a_launch_on_broken_settings(launch, broken):
    """A settings file that cannot give the restore mode opens fresh shells and ends nothing (#1211): the next Live
    launch attaches the pane and the scratch to the shells they had."""
    ctl, sid, kept = _live_pane_and_scratch(launch)
    ctl = launch.relaunch(ctl, between=lambda: broken(ctl.instance.state_dir / "settings.json"))
    _on_fresh_shells(ctl, sid)
    kept(ctl)
    _attached_again(launch, ctl, sid, kept)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.47.0")
@pytest.mark.upstream_bug(
    "a-settings-change-makes-an-unknown-restore-mode-none",
    reason="upstream's SettingsStore.save writes the settings that loadChecked gave, whose restoreMode is the default "
    "`none` when the file could not give the mode, so the next launch takes `none` as the user's choice and ends "
    "the detached Live shells",
)
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "sidebar.density")
@pytest.mark.parametrize("broken", BROKEN_SETTINGS[:2])
def test_a_settings_change_in_a_launch_on_broken_settings_keeps_the_live_shells(launch, broken):
    """A setting the user changes while the restore mode is not known saves the settings file, and the next launch
    still ends no Live shell."""
    ctl, sid, kept = _live_pane_and_scratch(launch)
    ctl = launch.relaunch(ctl, between=lambda: broken(ctl.instance.state_dir / "settings.json"))
    _on_fresh_shells(ctl, sid)
    assert assert_ok(ctl.request("sidebar.density", mode="compact"))["text"] == "compact"

    ctl = launch.relaunch(ctl)
    _on_fresh_shells(ctl, sid)
    assert ctl.tree()["tree"]["sidebarDensity"] == "compact"
    kept(ctl)
    _attached_again(launch, ctl, sid, kept)


@LIVE_IN_ANY_SHELL
@pytest.mark.since("0.43.0")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "session.lead")
def test_a_relaunch_without_live_gives_a_plain_scratch_and_forgets_the_live_one(launch):
    ctl = launch(settings={"restoreMode": "live"})
    sid = _new(ctl)
    _shown_live_scratch(ctl, sid)
    assert_ok(ctl.request("restore.mode", mode="none"))

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    assert assert_ok(ctl.request("restore.mode"))["restore"]["active"] == "none"
    assert_ok(ctl.request("session.scratch", sid, mode="on"))
    ctl.wait_mounted(sid, "scratch")
    assert_absent(find_session(ctl.tree(), sid), "scratchPaneID")
    assert "scratch" not in _live_rows(ctl, sid)
    assert_error(ctl.request("session.lead", sid, pane="scratch"), "the scratch terminal has no lead")

    # the next Live launch has no saved scratch to bring back
    assert_ok(ctl.request("session.scratch", sid, mode="off"))
    assert_ok(ctl.request("restore.mode", mode="live"))
    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    assert "scratch" not in _live_rows(ctl, sid)
    assert_ok(ctl.request("session.close", sid))


@LIVE_IN_ANY_SHELL
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "live.tree", "field:result.remote")
def test_a_live_session_with_a_hidden_split_stays_attachable_across_the_relaunch(launch):
    """A split hidden across the relaunch builds no terminal until shown, yet its daemon runs on claimed: the session
    still reads as backed, pane and all, and stays on offer to another machine (upstream #762)."""
    ctl = launch(settings={"restoreMode": "live"})
    sid = _new(ctl)
    vocabulary = ctl.vocabulary
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")

    def both_running(response):
        rows = assert_ok(response)[vocabulary.result_key]["entries"]
        observed = {row["pane"]: row["observation"] for row in rows if row.get("sessionID") == sid}
        return observed == {"left": "running", "right": "running"}

    ctl.wait_response(vocabulary.command("live.list"), None, both_running)
    # the left pane keeps the focus, so the relaunch starts no terminal for the hidden right pane
    assert_ok(ctl.request("session.focus", sid, pane="left"))
    assert_ok(ctl.request("session.split", sid, mode="off"))
    ctl.wait_tree(lambda tree: find_session(tree, sid)["split"] is False)

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")

    def backed(tree):
        node = find_session(tree, sid)
        (right,) = [surface for surface in node.get("surfaces", []) if surface["kind"] == "right"]
        return node.get(vocabulary.backed_key) is True and right.get(vocabulary.backed_key) is True

    ctl.wait_tree(backed)
    assert find_session(ctl.tree(), sid)["hasSplit"] is True

    def row(response):
        sessions = assert_ok(response)["remote"]["sessions"]
        return next((session for session in sessions if session["id"] == sid), None)

    offered = row(ctl.wait_response(vocabulary.command("live.tree"), None, lambda response: row(response) is not None))
    assert [pane["pane"] for pane in offered["panes"]] == ["left", "right"]
    ctl.wait_response(vocabulary.command("live.list"), None, both_running)
    # the claimed daemon still has no terminal: the hidden right pane is not mounted
    assert not find_session(ctl.tree(), sid).get(MOUNTED_FIELD["right"])
    assert_ok(ctl.request("session.close", sid))


def _shown_panes(ctl, sid, tree=None):
    node = find_session(tree or ctl.tree(), sid)
    shown = {s["kind"]: s["visible"] for s in node["surfaces"] if s["kind"] in ("left", "right")}
    return node.get("split"), node.get("splitFocused"), shown


@LIVE_IN_ANY_SHELL
@pytest.mark.parametrize(
    "focus",
    [
        "left",
        pytest.param(
            "right",
            marks=pytest.mark.requires(
                "split-focus-survives-relaunch", reason="upstream restores every split on its left pane"
            ),
        ),
    ],
)
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "session.restart", "field:tree.session.splitFocused")
def test_a_hidden_split_shows_the_same_pane_after_a_relaunch_and_a_restart(launch, focus):
    """A hidden split shows only its focused pane; the relaunch and a later restart of the main pane keep that pane on
    screen (the right pane: the Rust-only `split-focus-survives-relaunch`)."""
    ctl = launch(settings={"restoreMode": "live"})
    sid = _new(ctl)
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    assert_ok(ctl.request("session.focus", sid, pane=focus))
    assert_ok(ctl.request("session.split", sid, mode="off"))
    before = _shown_panes(ctl, sid)
    assert before == (False, focus == "right", {"left": focus == "left", "right": focus == "right"}), before

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, focus)
    assert _shown_panes(ctl, sid) == before
    # as a program restarts its own main pane: a new pin, then the restart, both by pane id
    pane_id = next(s for s in find_session(ctl.tree(), sid)["surfaces"] if s["kind"] == "left")["paneID"]
    assert_ok(ctl.request("session.restore", sid, mode="set", command=RESTART_COMMAND, paneID=pane_id))
    assert_ok(ctl.request("session.restart", sid, paneID=pane_id, command=RESTART_COMMAND))
    ctl.wait_tree(lambda tree: program_argv(find_session(tree, sid).get("foreground")) == RESTART_ARGV)
    assert _shown_panes(ctl, sid) == before


def _pane_lead(ctl, sid, pane, role, window=None):
    def leads(tree):
        surface = next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == pane)
        assert surface.get("lead") == role, f"lead {surface.get('lead')!r}"
        return True

    leads.__qualname__ = f"{pane} pane of {sid} reading lead {role}"
    if window is None:
        ctl.wait_tree(leads)
    else:
        wait_until(lambda: leads(assert_ok(ctl.request("tree", window=window))))


def _told(client, nonce, role, after=0):
    """`client`, attached under `nonce`, wrote the role title reporting `role` past offset `after` of its output; the
    offset past that report."""
    report = f"role;{nonce}:{role}:"
    wait_until(lambda: report in client.output()[after:], timeout=20)
    return client.output().index(report, after) + len(report)


def _last_role(client, nonce):
    output = client.output()
    return max(("leader", "follower", "unowned"), key=lambda role: output.rfind(f"role;{nonce}:{role}:"))


# A program that turns on mouse reports (SGR) and prints each input it reads raw, so a key, a paste or a mouse press
# shows as it was sent.
INPUT_PROBE = r"""
import os, tty
tty.setraw(0)
os.write(1, b"\x1b[?1000h\x1b[?1006h" + b"reporting\r\n")
while data := os.read(0, 4096):
    os.write(1, repr(data).encode() + b"\r\n")
"""
# What a person at the other attach sends, and what the probe prints for it.
USES = {
    "keys": (b"k", "b'k'"),
    "paste": (b"\x1b[200~pasted\x1b[201~", "200~pasted"),
    "click": (b"\x1b[<0;3;3M", "[<0;3;3M"),
}
PANES = pytest.mark.parametrize("pane", ["left", "right", "scratch"])
POSIX_PROBE = pytest.mark.requires("posix-command-line", reason="the input probe runs on a POSIX terminal")


def _pane_args(pane):
    return {} if pane == "left" else {"pane": pane}


def _led(ctl, pane, tmp_path=None):
    """A Live session whose `pane` (shown: a hidden split or scratch builds no terminal) leads; with `tmp_path` the
    pane runs the input probe."""
    sid = _new(ctl)
    if pane == "right":
        assert_ok(ctl.request("session.split", sid, mode="on"))
    elif pane == "scratch":
        assert_ok(ctl.request("session.scratch", sid, mode="on"))
    ctl.wait_mounted(sid, pane)
    wait_until(lambda: pane in _live_rows(ctl, sid))
    _pane_lead(ctl, sid, pane, "leader")
    if tmp_path is not None:
        probe = tmp_path / "input_probe.py"
        probe.write_text(INPUT_PROBE, encoding="utf-8")
        assert_ok(ctl.request("session.type", sid, text=f"{sys.executable} -I {probe}\n", **_pane_args(pane)))
        ctl.wait_text(sid, "reporting", **_pane_args(pane))
    return sid


class _Filler:
    """Another attach of `pane`'s live session watching it from the start; `fill` waits until the pane's own client
    left the lead free, attaches one more client without a claim, which fills it, and sends what `use` names."""

    def __init__(self, ctl, sid, pane):
        self.vocabulary, self.instance = ctl.vocabulary, ctl.instance
        self.endpoint = assert_ok(ctl.request(ctl.vocabulary.command("live.tree")))["remote"]["endpoint"]
        self.daemon = _live_rows(ctl, sid)[pane]["daemon"]
        self.nonce = uuid.uuid4().hex
        self.watcher = self._attach(self.nonce)
        try:
            self.followed = _told(self.watcher, self.nonce, "follower")
        except BaseException:
            self.watcher.stop()
            raise
        self.filler = None
        self.filler_nonce = uuid.uuid4().hex

    def _attach(self, nonce):
        return self.vocabulary.leading_client(self.instance, self.endpoint, self.daemon, nonce=nonce, claim=False)

    def fill(self, use=None):
        _told(self.watcher, self.nonce, "unowned", self.followed)
        self.filler = self._attach(self.filler_nonce)
        _told(self.filler, self.filler_nonce, "leader")
        if use is not None:
            data, shown = USES[use]
            self.filler.send(data)
            wait_until(lambda: shown in self.filler.output(), timeout=20)

    def stop(self):
        for client in (self.filler, self.watcher):
            if client is not None:
                client.stop()


def _shown(ctl, sid, pane, window=None):
    """A relaunch brings a scratch back hidden: show it again."""
    if pane == "scratch":
        assert_ok(ctl.request("session.scratch", sid, mode="on", **({"window": window} if window else {})))
    if window is None:
        ctl.wait_mounted(sid, pane)


def _stays_follower(ctl, sid, pane, window=None):
    """The pane follows, and stays so. A reopened window's pane shows the lead it held before the close until its
    attach reports, so the wait is for the follower role, not for the first role read."""

    def role():
        tree = assert_ok(ctl.request("tree", window=window)) if window else ctl.tree()
        surface = next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == pane)
        return surface.get("lead") if surface.get("lead") in ("leader", "follower") else None

    wait_until(lambda: role() == "follower", timeout=30)
    deadline = clock.monotonic() + SETTLE
    while clock.monotonic() < deadline:
        assert role() in ("follower", None), "the pane took the lead"
        time.sleep(0.25)


# How long a lead that must not move is watched.
SETTLE = 5.0


@LIVE_IN_ANY_SHELL
@PANES
@pytest.mark.since("0.44.1")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "session.split", "session.scratch")
def test_a_live_pane_takes_back_after_a_relaunch_a_lead_another_attach_filled_without_use(launch, pane):
    """#1082: a pane that led saves its lead at quit. While no app runs, an attach of its live session that does not
    claim fills the lead the quit left free; the relaunched pane names the attach it led with and takes the lead back,
    since nobody typed, pasted or clicked through that attach meanwhile."""
    ctl = launch(settings={"restoreMode": "live"})
    sid = _led(ctl, pane)
    other = _Filler(ctl, sid, pane)
    try:
        # the quit left the lead free: an attach without a claim fills it, as a session server fills a vacancy only at
        # attach, and then sends nothing. The reference saves a split's or scratch's lead only at its Quit.
        ctl = launch.relaunch(ctl, between=other.fill, user_quit=True)
        _shown(ctl, sid, pane)
        _pane_lead(ctl, sid, pane, "leader")
        _told(other.filler, other.filler_nonce, "follower")
    finally:
        other.stop()
    assert_ok(ctl.request("session.close", sid))


@LIVE_IN_ANY_SHELL
@POSIX_PROBE
@PANES
@pytest.mark.parametrize("use", list(USES))
@pytest.mark.since("0.44.1")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "session.split", "session.scratch")
def test_a_live_pane_stays_covered_after_a_relaunch_when_the_attach_that_filled_its_lead_was_used(
    launch, pane, use, tmp_path
):
    """#1082: a key, a paste or a mouse press through the attach that filled the lead keeps the lead there; the
    relaunched pane follows."""
    ctl = launch(settings={"restoreMode": "live"})
    sid = _led(ctl, pane, tmp_path)
    other = _Filler(ctl, sid, pane)
    try:
        ctl = launch.relaunch(ctl, between=lambda: other.fill(use), user_quit=True)
        _shown(ctl, sid, pane)
        _stays_follower(ctl, sid, pane)
        assert _last_role(other.filler, other.filler_nonce) == "leader"
    finally:
        other.stop()
    assert_ok(ctl.request("session.close", sid))


def _window_open(ctl, window):
    return next(w for w in assert_ok(ctl.request("window.list"))["windows"] if w["id"] == window)["open"]


@LIVE_IN_ANY_SHELL
@POSIX_PROBE
@PANES
@pytest.mark.parametrize("use", [None, "keys"])
@pytest.mark.since("0.44.1")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "window.close", "window.select")
def test_a_live_pane_in_a_reopened_window_takes_back_its_lead_unless_the_filling_attach_was_used(
    launch, pane, use, tmp_path
):
    """#1082: a closed window saves each pane's lead as a quit does, and its reopen takes it back from an attach that
    filled it unused; one used keeps it."""
    ctl = launch(settings={"restoreMode": "live"})
    first = assert_ok(ctl.request("window.list"))["windows"][0]["id"]
    sid = _led(ctl, pane, tmp_path)
    other = _Filler(ctl, sid, pane)
    try:
        assert_ok(ctl.request("window.new", name="kept open"))
        assert_ok(ctl.request("window.close", first))
        wait_until(lambda: not _window_open(ctl, first))
        other.fill(use)
        assert_ok(ctl.request("window.select", first))
        wait_until(lambda: _window_open(ctl, first))
        _shown(ctl, sid, pane, window=first)
        if use is None:
            _pane_lead(ctl, sid, pane, "leader", window=first)
            _told(other.filler, other.filler_nonce, "follower")
        else:
            _stays_follower(ctl, sid, pane, window=first)
            assert _last_role(other.filler, other.filler_nonce) == "leader"
    finally:
        other.stop()
