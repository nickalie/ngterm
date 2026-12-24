"""`open` rules on a file in a session attached from another host, as a user Ctrl-clicks its path (upstream's #1051,
`RemoteOpeners` and `PendingOpenerClicks`): the viewer's own rule runs on a private copy of the origin's file, under
the viewer's state directory, and `opener.run` names the host. A copy that fails (the file gone or changed before the
read, the helper that cannot reach the host) shows "the file from HOST could not be copied here" and runs nothing; a
file no rule takes opens its page as before. The origin is a second instance of the build or the headless app, behind
the harness's own sshd (`remote_origin`); the viewer's `ssh` is the client's, behind a wrapper that can remove or change
the file, or fail, when the viewer claims its copy. Clicks are XTest input on the viewer's private Xvfb."""

import os
import sys
from pathlib import Path

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl, launch_options
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import BOTH_ORIGINS, ssh_bound_request
from agterm_conformance.wait import events_baseline, wait_event, wait_until

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the private sshd and the rules use a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's sessions must be Live"),
]

OVER_SSH = 30.0
CTRL = 0xFFE3
LINES = 80
# where a click lands in a pane: far enough right of its edge to sit on the path each line starts with
INTO_LINE = 24
BODY = "# Notes from the origin\n\nline three\n"


# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _xtest_host():
    if sys.platform != "linux":
        pytest.skip("the clicks are XTest input on the private Xvfb")


class ClaimHook:
    """An `ssh` in front of the client's: on the call that claims a copy (`page-serve`) it removes the file `remove`
    names, cuts the file `truncate` names to one byte, or fails as an unreachable host does, when a test set one."""

    def __init__(self, root: Path, real: Path) -> None:
        self.bin = root / "claim-hook"
        self.bin.mkdir()
        self.remove = root / "claim-remove"
        self.truncate = root / "claim-truncate"
        self.fail = root / "claim-fail"
        script = self.bin / "ssh"
        script.write_text(
            "#!/bin/sh\n"
            'for word in "$@"; do\n'
            '  case "$word" in *page-serve*)\n'
            f'    if [ -f "{self.fail}" ]; then\n'
            '      echo "ssh: connect to host origin port 22: Connection refused" >&2; exit 255\n'
            "    fi\n"
            f'    if [ -f "{self.remove}" ]; then rm -f "$(cat "{self.remove}")"; fi\n'
            f'    if [ -f "{self.truncate}" ]; then t="$(cat "{self.truncate}")"; head -c 1 "$t" > "$t.cut"; '
            'mv "$t.cut" "$t"; fi\n'
            "  ;; esac\n"
            "done\n"
            f'exec "{real}" "$@"\n'
        )
        script.chmod(0o755)

    def clear(self) -> None:
        for switch in (self.remove, self.truncate, self.fail):
            switch.unlink(missing_ok=True)


@pytest.fixture(scope="module")
def hook(remote_origin, tmp_path_factory):
    return ClaimHook(tmp_path_factory.mktemp("claim-hook"), remote_origin.client.bin / "ssh")


@pytest.fixture(scope="module")
def viewer(adapter, remote_origin, hook, request):
    """An instance whose ssh reaches `remote_origin` through `hook`."""
    instance = adapter.launch(path_prefix=[hook.bin, *remote_origin.viewer_path], **launch_options(request))
    try:
        yield Ctl(instance)
    finally:
        adapter.stop(instance)


@pytest.fixture
def keymap(viewer, hook):
    """The viewer's `keymap.conf`; removed and reloaded afterwards, the hook's switches cleared."""
    path = viewer.instance.state_dir / "config" / "keymap.conf"
    path.parent.mkdir(parents=True, exist_ok=True)
    yield path
    hook.clear()
    path.unlink(missing_ok=True)
    assert_ok(viewer.request("keymap.reload"))


def _rule(keymap, viewer, selectors, out):
    """An `open` rule on `selectors` that copies the file it gets to `out`, then notes its path in `out.path`."""
    keymap.write_text(f'open {selectors} cp "$AGT_PATH" {out}; printf %s "$AGT_PATH" > {out}.path\n')
    assert assert_ok(viewer.request("keymap.reload")) == {"count": 0}


def _origin_session(origin):
    """A session on the origin, which the origin's own window does not show, so the viewer leads it."""
    sid = assert_ok(origin.request("session.new", noSelect=True))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    return sid


def _attach(viewer, remote_origin, sid):
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    viewer.wait_tree(
        lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected",
        timeout=OVER_SSH,
    )
    assert_ok(viewer.request("session.select", local))
    return local


def _fill(viewer, local, line, folder):
    """Fills the attached pane with `line` at the start of every row, typed on the viewer, which leads the pane."""
    stem = f"fill-{os.urandom(4).hex()}"
    script = folder / f"{stem}.sh"
    script.write_text(
        f"clear\ni=0\nwhile [ $i -lt {LINES} ]; do printf '%s\\n' '{line}'; i=$((i+1)); done\n"
        f"printf 'filled-%s\\n' {stem}\n"
    )
    assert_ok(viewer.request("session.type", local, pane="left", text=f"sh {script}\n"))
    viewer.wait_text(local, f"filled-{stem}", pane="left", timeout=OVER_SSH)


def _post(ui, *events):
    from Xlib import X
    from Xlib.ext import xtest

    connection = ui.connection
    for event in events:
        if event in ("down", "up"):
            xtest.fake_input(connection, X.ButtonPress if event == "down" else X.ButtonRelease, 1)
        else:
            kind = X.KeyPress if event > 0 else X.KeyRelease
            xtest.fake_input(connection, kind, connection.keysym_to_keycode(abs(event)))
        connection.sync()


def _ctrl_click(ui):
    """A Ctrl-click on the path of the row a third of the way down the session's pane. The pointer comes from
    elsewhere, as a user's does: the reference (Ghostty's Surface) finds a link only after a move."""
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    right = max(x + w for x, _, w, _ in (ui.frame(row) for row in ui.all("session-row")))
    ui.move(window, offset=(0.9, 0.05))
    ui.move(window, offset=((right + 8 + INTO_LINE - wx) / ww, (wh / 4 + wh / 6) / wh))
    try:
        _post(ui, CTRL, "down", "up")
    finally:
        _post(ui, -CTRL)


def _hud(tree, local):
    return (find_session(tree, local).get("hud") or {}).get("message")


def _pages(tree, local):
    return find_session(tree, local).get("htmlOverlays") or []


def _shot(ui, name):
    """A screenshot of the step into the folder `QA_SHOTS` names, when it names one."""
    folder = os.environ.get("QA_SHOTS")
    if folder:
        with open(os.path.join(folder, f"{name}.png"), "wb") as out:
            out.write(ui.screenshot())


def _staged(viewer):
    """The copies staged under the viewer's state directory; an earlier case's stay for an hour."""
    return set((viewer.instance.state_dir / "open").glob("*/*"))


def _notes(origin):
    folder = origin.instance.root / f"clicked-{os.urandom(4).hex()}"
    folder.mkdir()
    notes = folder / "notes.md"
    notes.write_text(BODY)
    return folder, notes


@BOTH_ORIGINS
@pytest.mark.since("0.45.0")
@pytest.mark.covers("live.attach", "keymap.reload", "event:opener.run")
def test_a_ctrl_click_in_an_attached_pane_runs_the_local_rule_on_a_private_copy(
    remote_origin, viewer, keymap, ui_for, tmp_path
):
    origin = Ctl(remote_origin.instance)
    folder, notes = _notes(origin)
    out = tmp_path / "ran.md"
    _rule(keymap, viewer, "*.md", out)
    sid = _origin_session(origin)
    local = None
    try:
        local = _attach(viewer, remote_origin, sid)
        ui = ui_for(viewer)
        _fill(viewer, local, os.fspath(notes), folder)
        cursor = events_baseline(viewer)
        _ctrl_click(ui)
        event = wait_event(viewer, cursor, "opener.run", {"session": local}, timeout=OVER_SSH)
        assert event["payload"]["host"] == remote_origin.host
        assert event["payload"]["selector"] == "*.md"
        copy = Path(event["payload"]["path"])
        assert copy.name == "notes.md"
        assert copy.parent.parent == viewer.instance.state_dir / "open", copy
        noted = Path(f"{out}.path")
        assert wait_until(lambda: noted.exists() and noted.read_text()) == os.fspath(copy)
        assert out.read_text() == BODY
        assert copy.read_text() == BODY, "the copy stays for the program the rule started"
        assert notes.read_text() == BODY
        tree = viewer.tree()
        assert not _pages(tree, local) and _hud(tree, local) is None, "the rule ran in place of the page"
        assert "remoteOverlays" not in find_session(origin.tree(), sid), "the origin opened no page"
        _shot(ui, "remote-open-rule-ran")
    finally:
        if local:
            viewer.request("session.close", local)
        origin.request("session.close", sid)


@BOTH_ORIGINS
@pytest.mark.since("0.47.0")
@pytest.mark.covers("live.attach", "keymap.reload", "event:opener.run")
def test_a_ctrl_click_in_an_attached_pane_gives_the_line_to_the_local_rule(
    remote_origin, viewer, keymap, ui_for, tmp_path
):
    origin = Ctl(remote_origin.instance)
    folder, notes = _notes(origin)
    out = tmp_path / "line.txt"
    keymap.write_text(f'open *.md printf "%s|%s" "$AGT_PATH" "$AGT_LINE" > {out}.new; mv {out}.new {out}\n')
    assert assert_ok(viewer.request("keymap.reload")) == {"count": 0}
    sid = _origin_session(origin)
    local = None
    try:
        local = _attach(viewer, remote_origin, sid)
        ui = ui_for(viewer)
        _fill(viewer, local, f"{notes}:12:3", folder)
        cursor = events_baseline(viewer)
        _ctrl_click(ui)
        event = wait_event(viewer, cursor, "opener.run", {"session": local}, timeout=OVER_SSH)
        assert event["payload"]["host"] == remote_origin.host
        copy = event["payload"]["path"]
        assert Path(copy).name == "notes.md"
        assert wait_until(lambda: out.exists() and out.read_text()).split("|") == [copy, "12"]
    finally:
        if local:
            viewer.request("session.close", local)
        origin.request("session.close", sid)


test_a_ctrl_click_in_an_attached_pane_gives_the_line_to_the_local_rule_below_the_level = ported_ahead(
    test_a_ctrl_click_in_an_attached_pane_gives_the_line_to_the_local_rule
)


@pytest.mark.since("0.45.0")
@pytest.mark.parametrize("failure", ["gone", "changed", "unreachable"])
@pytest.mark.covers("live.attach", "keymap.reload", "field:tree.session.hud")
def test_a_copy_that_fails_shows_its_panel_and_runs_nothing(
    remote_origin, viewer, keymap, hook, ui_for, tmp_path, failure
):
    origin = Ctl(remote_origin.instance)
    folder, notes = _notes(origin)
    out = tmp_path / "ran.md"
    _rule(keymap, viewer, "*.md", out)
    sid = _origin_session(origin)
    local = None
    try:
        local = _attach(viewer, remote_origin, sid)
        ui = ui_for(viewer)
        _fill(viewer, local, os.fspath(notes), folder)
        switch = {"gone": hook.remove, "changed": hook.truncate, "unreachable": hook.fail}[failure]
        switch.write_text(os.fspath(notes))
        kept = _staged(viewer)
        cursor = events_baseline(viewer)
        _ctrl_click(ui)
        panel = f"the file from {remote_origin.host} could not be copied here"
        viewer.wait_tree(lambda tree: _hud(tree, local) == panel, timeout=OVER_SSH)
        _shot(ui, f"remote-open-rule-{failure}")
        hook.clear()
        assert not out.exists(), "no rule ran"
        assert not _pages(viewer.tree(), local)
        events = assert_ok(
            viewer.request("events.read", run=cursor.run, after=str(cursor.after), kinds=["opener.run"])
        )["events"]["items"]
        assert events == []
        assert _staged(viewer) == kept, "no copy is left"
    finally:
        hook.clear()
        if local:
            viewer.request("session.close", local)
        origin.request("session.close", sid)


@BOTH_ORIGINS
@pytest.mark.since("0.45.0")
@pytest.mark.covers("live.attach", "keymap.reload", "field:tree.session.htmlOverlays")
def test_a_file_no_rule_takes_opens_its_page_from_the_origin(remote_origin, viewer, keymap, ui_for, tmp_path):
    origin = Ctl(remote_origin.instance)
    folder, notes = _notes(origin)
    out = tmp_path / "ran.txt"
    _rule(keymap, viewer, "*.txt", out)
    sid = _origin_session(origin)
    local = None
    try:
        local = _attach(viewer, remote_origin, sid)
        ui = ui_for(viewer)
        _fill(viewer, local, os.fspath(notes), folder)
        _ctrl_click(ui)
        shown = viewer.wait_tree(
            lambda tree: [page["state"] for page in _pages(tree, local)] == ["loaded"], timeout=OVER_SSH
        )
        page = _pages(shown, local)[0]
        assert page.get("markdown") == os.fspath(notes) and page.get("replica") is True, page
        _shot(ui, "remote-no-rule-page")
        assert not out.exists()
        assert_ok(viewer.request("session.overlay.close", local))
        viewer.wait_tree(lambda tree: not _pages(tree, local))
    finally:
        if local:
            viewer.request("session.close", local)
        origin.request("session.close", sid)
