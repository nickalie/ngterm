"""Paste and drop of files into a pane (upstream's #1035), as a desktop user does it: a file manager's copy on the
clipboard, then a paste; or a drag of files from it onto the pane. Files and folders insert as shell-escaped paths,
before any text the clipboard also offers. In a pane attached from another machine, the files are copied to that
origin first (its `paste receive`), the row shows "Paste: copying to HOST" while they go, and the pasted paths are the
origin's copies.

- `session.paste` replies once the paste is done or refused: a second paste while a copy still goes is refused with
  "a paste is still copying", and the copy's panel hides after 30 s, as upstream's progress panels do.
- A pane another machine leads refuses a paste with upstream's covered text over the row, from `session.paste`, the
  paste chord and a drop alike, and the lead stays where it is; a held exit takes a paste.

The clipboard and the drag come from agterm_conformance/x11_transfer.py on the instance's own X display (Linux ui
layer), so nothing reaches the desktop's clipboard or windows. A slow copy is the origin's `paste receive` stopped with
SIGSTOP while the test reads the panel and the refusal."""

import base64
import os
import re
import signal
import sys

import pytest
from agterm_conformance import clock, kitty_clipboard
from agterm_conformance.impls.base import processes
from agterm_conformance.match import assert_error, assert_ok, find_session, sessions
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until
from agterm_conformance.x11_transfer import PNG, TEXT, URI_LIST, ClipboardOwner, drop_files, uri_list

pytestmark = [
    pytest.mark.since("0.44.0"),
    pytest.mark.requires("posix-command-line", reason="the panes run a POSIX shell, which reads the escaped paths"),
]

OVER_SSH = 60.0
HEADLESS = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)
STILL_COPYING = "a paste is still copying"
COVERED = "pane is covered while another machine leads it; take the lead first (session lead)"
PANEL = "Paste: copying to {host}"
# upstream's remoteAttachProgressSeconds, with room for a loaded host on each side
PANEL_SECONDS = 30.0
PANEL_SLACK = 8.0
# a file large enough that its copy is still going when the test stops the origin's receiver
BIG_BYTES = 64 * 1024 * 1024
RECEIVE_WORDS = ("paste", "receive")
HELD = "Process exited. Press any key"
# sh, bash, zsh and fish, as a user and as root
PROMPT = r"[$#%>❯]\s*\Z"


# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _x11_host():
    if sys.platform != "linux":
        pytest.skip("the clipboard owner and the drag source are X11 clients on the private Xvfb")


def _files(tmp_path):
    """A file whose name needs escaping and a folder with a file in it."""
    spaced = tmp_path / "a b.txt"
    spaced.write_text("hello")
    folder = tmp_path / "pics"
    folder.mkdir()
    (folder / "x.txt").write_text("why")
    return spaced, folder


def _escaped(path):
    return str(path).replace(" ", "\\ ")


def _clipboard(ctl, tmp_path, offers):
    return ClipboardOwner(ctl.instance.ui.display, offers, tmp_path)


def _drop(ui, ctl, paths, **how):
    """Drops `paths` in the middle of the shown pane: right of the sidebar, half way down the window."""
    left, top, width, height = ui.frame(ui.window())
    drop_files(ctl.instance.ui.display, int(left + width * 0.7), int(top + height * 0.5), paths, **how)


def _shell(ctl):
    """A new shown session at its first prompt: the tty echoes an earlier drop, and the shell then prints it again."""
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.select", sid))
    ctl.wait_text(sid, PROMPT)
    return sid


# -- local


@pytest.mark.covers("session.paste")
@pytest.mark.requires(
    "private-clipboard",
    reason="the test's clipboard owner would replace the clipboard the desktop shares with the user's session",
)
def test_a_file_list_on_the_clipboard_pastes_its_paths_shell_escaped_before_its_text(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    spaced, folder = _files(tmp_path)
    sid = _shell(ctl)
    offers = {URI_LIST: uri_list([spaced, folder]), TEXT[0]: b"text-the-paths-win-over"}
    with _clipboard(ctl, tmp_path, offers):
        assert_ok(ctl.request("session.paste", sid))
        ctl.wait_text(sid, re.escape(f"{_escaped(spaced)} {folder}"))
        ui.press("ctrl+u")
        ui.press("ctrl+shift+v")
        ctl.wait_text(sid, re.escape(_escaped(spaced)))
    assert "text-the-paths-win-over" not in assert_ok(ctl.request("session.text", sid, all=True))["text"]


def test_files_dropped_on_a_pane_insert_their_paths_shell_escaped(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    spaced, folder = _files(tmp_path)
    sid = _shell(ctl)
    _drop(ui, ctl, [spaced, folder])
    ctl.wait_text(sid, re.escape(f"{_escaped(spaced)} {folder}"))


def test_files_dropped_after_a_key_press_insert_their_paths(launch, ui_for, tmp_path):
    """The drag source holds the pointer: the window gets no mouse move between the key and the drop."""
    ctl = launch()
    ui = ui_for(ctl)
    spaced, _ = _files(tmp_path)
    sid = _shell(ctl)
    ui.type_text("typed-first ")
    ctl.wait_text(sid, "typed-first")
    _drop(ui, ctl, [spaced])
    ctl.wait_text(sid, re.escape(f"typed-first {_escaped(spaced)}"))


def test_a_folder_dropped_on_a_workspace_row_after_a_key_press_opens_one_session_in_it(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    _, folder = _files(tmp_path)
    sid = _shell(ctl)
    ui.type_text("typed-first")
    ctl.wait_text(sid, "typed-first")
    left, top, width, height = ui.frame("workspace-row")
    drop_files(ctl.instance.ui.display, int(left + width / 2), int(top + height / 2), [folder])

    def opened(tree):
        return [row for row in sessions(tree) if row.get("cwd") == str(folder)]

    assert len(opened(ctl.wait_tree(opened))) == 1


def test_files_dropped_on_a_scaled_display_land_under_the_pointer(launch, ui_for, tmp_path, monkeypatch):
    monkeypatch.setenv("GPUI_X11_SCALE_FACTOR", "2")
    ctl = launch()
    ui = ui_for(ctl)
    spaced, _ = _files(tmp_path)
    sid = _shell(ctl)
    _drop(ui, ctl, [spaced])
    ctl.wait_text(sid, re.escape(_escaped(spaced)))


def test_a_drop_of_many_files_inserts_each_path(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    files = [tmp_path / f"file-{index:02}-{'x' * 60}" for index in range(60)]
    for file in files:
        file.touch()
    assert len(uri_list(files)) > 4096, "more than one short read of the list"
    sid = _shell(ctl)
    _drop(ui, ctl, files)
    ctl.wait_text(sid, re.escape(" ".join(map(str, files[-2:]))))


def test_files_dragged_out_before_their_list_came_are_not_dropped_by_the_next_click(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    passed, dropped = tmp_path / "passed.txt", tmp_path / "dropped.txt"
    for file in (passed, dropped):
        file.touch()
    sid = _shell(ctl)
    _drop(ui, ctl, [passed], case="leave")
    ui.mouse_click(ui.window(), offset=(0.7, 0.5))
    _drop(ui, ctl, [dropped])
    ctl.wait_text(sid, re.escape(str(dropped)))
    assert str(passed) not in assert_ok(ctl.request("session.text", sid, all=True))["text"]


def test_files_dropped_before_their_list_came_insert_their_paths(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    spaced, _ = _files(tmp_path)
    sid = _shell(ctl)
    _drop(ui, ctl, [spaced], case="early")
    ctl.wait_text(sid, re.escape(_escaped(spaced)))


def test_a_drop_whose_source_refuses_its_list_does_not_insert_the_files_of_the_drop_before(launch, ui_for, tmp_path):
    ctl = launch()
    ui = ui_for(ctl)
    before, after = tmp_path / "before.txt", tmp_path / "after.txt"
    for file in (before, after):
        file.touch()
    sid = _shell(ctl)
    _drop(ui, ctl, [before])
    ctl.wait_text(sid, re.escape(str(before)))
    _drop(ui, ctl, [], case="refuse")
    _drop(ui, ctl, [after])
    ctl.wait_text(sid, re.escape(str(after)))
    assert assert_ok(ctl.request("session.text", sid, all=True))["text"].count(before.name) == 1


@pytest.mark.covers("session.paste")
@pytest.mark.requires(
    "private-clipboard",
    reason="the test's clipboard owner would replace the clipboard the desktop shares with the user's session",
)
def test_a_pane_holding_its_exit_takes_a_paste(launch, tmp_path):
    """Upstream's pasteRefusal holds only while another machine leads the pane: a held exit takes the paste."""
    ctl = launch()
    spaced, _ = _files(tmp_path)
    held = assert_ok(ctl.request("session.new", command="echo held-output; sleep 1", wait=True))["id"]
    ctl.wait_mounted(held, "left")
    ctl.wait_text(held, re.escape(HELD))
    with _clipboard(ctl, tmp_path, {URI_LIST: uri_list([spaced])}):
        assert_ok(ctl.request("session.paste", held))


@pytest.mark.covers("session.paste", "session.overlay.open")
@pytest.mark.requires(
    "private-clipboard",
    reason="the test's clipboard owner would replace the clipboard the desktop shares with the user's session",
)
def test_a_pane_under_a_finished_overlay_takes_a_paste(launch, tmp_path):
    """Upstream's pasteRefusal holds only while another machine leads the pane: a finished overlay that holds its exit
    on screen takes the paste into the pane under it, and stays."""
    ctl = launch()
    spaced, _ = _files(tmp_path)
    sid = _shell(ctl)
    assert_ok(ctl.request("session.overlay.open", sid, command="echo overlay-done", wait=True))
    ctl.wait_response("session.overlay.text", sid, lambda response: response.ok and HELD in response.result["text"])
    with _clipboard(ctl, tmp_path, {URI_LIST: uri_list([spaced])}):
        assert_ok(ctl.request("session.paste", sid))
        ctl.wait_text(sid, re.escape(_escaped(spaced)))
    assert find_session(ctl.tree(), sid)["overlay"] is True


def _staged_pngs(ctl):
    return sorted((ctl.instance.state_dir / "paste").rglob("clipboard-*.png"))


@pytest.mark.covers("session.paste")
@pytest.mark.requires(
    "private-clipboard",
    reason="the test's clipboard owner would replace the clipboard the desktop shares with the user's session",
)
def test_an_image_an_image_viewer_copied_pastes_the_path_of_a_staged_png(launch, ui_for, tmp_path):
    """An image viewer offers only image/png: the paste stages it as a PNG before the reply and inserts its path."""
    ctl = launch()
    ui = ui_for(ctl)
    image = base64.b64decode(kitty_clipboard.PNG)
    sid = _shell(ctl)
    with _clipboard(ctl, tmp_path, {PNG: image}):
        assert_ok(ctl.request("session.paste", sid))
        staged = _staged_pngs(ctl)
        assert len(staged) == 1, f"the reply came before the PNG was staged: {staged}"
        assert staged[0].read_bytes() == image
        ctl.wait_text(sid, re.escape(str(staged[0])))
        ui.press("ctrl+u")
        ui.press("ctrl+shift+v")
        second = wait_until(lambda: [p for p in _staged_pngs(ctl) if p not in staged] or None)
        assert second[0].read_bytes() == image
        ctl.wait_text(sid, re.escape(str(second[0])))


@pytest.mark.covers("session.paste")
@pytest.mark.requires(
    "private-clipboard",
    reason="the test's clipboard owner would replace the clipboard the desktop shares with the user's session",
)
def test_text_copied_with_its_picture_pastes_the_text(launch, ui_for, tmp_path):
    """A spreadsheet copies its cells as text with a picture of them: no PNG is staged."""
    ctl = launch()
    ui = ui_for(ctl)
    sid = _shell(ctl)
    with _clipboard(ctl, tmp_path, {TEXT[0]: b"cells-of-a-sheet", PNG: base64.b64decode(kitty_clipboard.PNG)}):
        assert_ok(ctl.request("session.paste", sid))
        ctl.wait_text(sid, "cells-of-a-sheet")
        ui.press("ctrl+shift+v")
        ctl.wait_text(sid, "cells-of-a-sheetcells-of-a-sheet")
    assert _staged_pngs(ctl) == []


# -- into a pane attached from another machine


def _attach(remote_origin, viewer):
    """A new session on the origin, attached and shown on the viewer."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    viewer.wait_tree(
        lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected",
        timeout=OVER_SSH,
    )
    assert_ok(viewer.request("session.select", local))
    return origin, sid, local


def _close(viewer, origin, local, sid):
    viewer.request("session.close", local)
    origin.request("session.close", sid)


def _origin_copy(origin, sid, name):
    """The path of the origin's copy of `name` its pane shows: the staged folder's item, escaped."""
    found = origin.wait_text(sid, r"(/\S*/\d+/" + re.escape(_escaped(name)) + ")", timeout=OVER_SSH)
    return found.group(1).replace("\\ ", " ")


def _panels(viewer, local):
    return [s["hud"].get("message") for s in sessions(viewer.tree()) if s["id"] == local and s.get("hud")]


def _receivers(remote_origin):
    """The origin's running `paste receive` processes: its logins' (HOME is the origin's) that run the subcommand."""
    marker = f"HOME={remote_origin.instance.home}"
    return [
        pid for pid, _, _, words in processes()
        if words[1:3] == list(RECEIVE_WORDS) and marker in words
    ]


@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
@pytest.mark.covers("session.paste")
@pytest.mark.requires(
    "private-clipboard",
    reason="the test's clipboard owner would replace the clipboard the desktop shares with the user's session",
)
def test_a_paste_into_an_attached_pane_copies_the_files_to_the_origin(remote_origin, remote_viewer, tmp_path):
    origin, sid, local = _attach(remote_origin, remote_viewer)
    spaced, folder = _files(tmp_path)
    try:
        with _clipboard(remote_viewer, tmp_path, {URI_LIST: uri_list([spaced, folder])}):
            assert_ok(ssh_bound_request(remote_viewer, "session.paste", local))
        copy = _origin_copy(origin, sid, spaced.name)
        assert copy != str(spaced) and open(copy).read() == "hello"
        folder_copy = _origin_copy(origin, sid, folder.name)
        assert open(os.path.join(folder_copy, "x.txt")).read() == "why"
        assert not _panels(remote_viewer, local), "the panel closes once the files are there"
    finally:
        _close(remote_viewer, origin, local, sid)


@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
def test_a_drop_on_an_attached_pane_copies_the_file_to_the_origin(remote_origin, remote_viewer, ui_for, tmp_path):
    origin, sid, local = _attach(remote_origin, remote_viewer)
    spaced, _ = _files(tmp_path)
    try:
        _drop(ui_for(remote_viewer), remote_viewer, [spaced])
        copy = _origin_copy(origin, sid, spaced.name)
        assert copy != str(spaced) and open(copy).read() == "hello"
    finally:
        _close(remote_viewer, origin, local, sid)


@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
@pytest.mark.covers("session.paste")
@pytest.mark.requires(
    "private-clipboard",
    reason="the test's clipboard owner would replace the clipboard the desktop shares with the user's session",
)
def test_a_copy_shows_its_panel_for_30s_and_refuses_a_second_paste(remote_origin, remote_viewer, adapter, tmp_path):
    """The first paste's own outcome is not asserted: the stopped receiver's sshd ends the stream when it resumes."""
    origin, sid, local = _attach(remote_origin, remote_viewer)
    big = tmp_path / "big.bin"
    big.write_bytes(os.urandom(BIG_BYTES))
    stopped = []
    first = None
    try:
        with _clipboard(remote_viewer, tmp_path, {URI_LIST: uri_list([big])}):
            first = Cli(adapter.ctl_path, remote_viewer.instance, adapter.ctl_name).spawn(
                "session", "paste", "--target", local
            )
            pids = wait_until(lambda: _receivers(remote_origin) or None, timeout=OVER_SSH)
            for pid in pids:
                os.kill(pid, signal.SIGSTOP)
                stopped.append(pid)
            panel = PANEL.format(host=remote_origin.host)
            wait_until(lambda: panel in _panels(remote_viewer, local) or None, timeout=OVER_SSH)
            shown = clock.monotonic()
            assert_error(remote_viewer.request("session.paste", local), STILL_COPYING)
            wait_until(lambda: panel not in _panels(remote_viewer, local), timeout=PANEL_SECONDS + PANEL_SLACK)
            assert clock.monotonic() - shown > PANEL_SECONDS - PANEL_SLACK
    finally:
        for pid in stopped:
            os.kill(pid, signal.SIGCONT)
        if first is not None:
            first.close()
        _close(remote_viewer, origin, local, sid)


def _scratch_lead(tree, local):
    return next((s for s in find_session(tree, local)["surfaces"] if s["kind"] == "scratch"), {}).get("lead")


def _cover_scratch(viewer, local):
    """Shows the origin's scratch on the attached row, which the origin leads until the viewer takes it over."""
    assert_ok(ssh_bound_request(viewer, "session.scratch", local, mode="on"))
    viewer.wait_mounted(local, "scratch", timeout=OVER_SSH)
    viewer.wait_tree(lambda tree: _scratch_lead(tree, local) == "follower", timeout=OVER_SSH)


def _assert_refused_and_still_led(viewer, local):
    """The covered text shows over the row, and the origin still leads the scratch."""
    refused = f"Paste: {COVERED}"
    wait_until(lambda: refused in _panels(viewer, local) or None, timeout=OVER_SSH)
    assert _scratch_lead(viewer.tree(), local) == "follower"


@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
@pytest.mark.covers("session.paste", "session.scratch")
@pytest.mark.requires(
    "private-clipboard",
    reason="the test's clipboard owner would replace the clipboard the desktop shares with the user's session",
)
def test_a_paste_into_a_pane_another_machine_leads_is_refused_with_the_covered_text(
    remote_origin, remote_viewer, tmp_path
):
    """The origin's scratch on an attached row is led by the origin until the viewer takes it over."""
    origin, sid, local = _attach(remote_origin, remote_viewer)
    spaced, _ = _files(tmp_path)
    try:
        _cover_scratch(remote_viewer, local)
        with _clipboard(remote_viewer, tmp_path, {URI_LIST: uri_list([spaced])}):
            assert_error(remote_viewer.request("session.paste", local, pane="scratch"), COVERED)
    finally:
        _close(remote_viewer, origin, local, sid)


@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
@pytest.mark.requires(
    "private-clipboard",
    reason="the test's clipboard owner would replace the clipboard the desktop shares with the user's session",
)
def test_the_paste_chord_on_a_pane_another_machine_leads_shows_the_covered_text_and_keeps_the_lead(
    remote_origin, remote_viewer, ui_for, tmp_path
):
    """Upstream's Edit ▸ Paste on a covered pane: Linux's paste chord refuses there, and never takes the lead."""
    origin, sid, local = _attach(remote_origin, remote_viewer)
    ui = ui_for(remote_viewer)
    spaced, _ = _files(tmp_path)
    try:
        _cover_scratch(remote_viewer, local)
        ui.find(ui.ui_ids.expand("pane-lead-cover-{pane}", pane="scratch"))
        with _clipboard(remote_viewer, tmp_path, {URI_LIST: uri_list([spaced])}):
            ui.press("ctrl+shift+v")
            _assert_refused_and_still_led(remote_viewer, local)
    finally:
        _close(remote_viewer, origin, local, sid)


@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
def test_a_drop_on_a_pane_another_machine_leads_shows_the_covered_text_and_keeps_the_lead(
    remote_origin, remote_viewer, ui_for, tmp_path
):
    """Upstream's performDragOperation on a covered pane: the drop is refused, and the lead does not change."""
    origin, sid, local = _attach(remote_origin, remote_viewer)
    ui = ui_for(remote_viewer)
    spaced, _ = _files(tmp_path)
    try:
        _cover_scratch(remote_viewer, local)
        left, top, width, height = ui.frame(ui.find(ui.ui_ids.expand("pane-lead-cover-{pane}", pane="scratch")))
        drop_files(remote_viewer.instance.ui.display, int(left + width / 2), int(top + height / 2), [spaced])
        _assert_refused_and_still_led(remote_viewer, local)
    finally:
        _close(remote_viewer, origin, local, sid)
