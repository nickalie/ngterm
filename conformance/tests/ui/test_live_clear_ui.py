"""A clear of the screen in a Live pane: its rows are gone from the session too, so no reattach shows them again, also
not from a new session server. A viewer of the session clears it for all its windows. A clear inside a sequence of
the program waits for its end and keeps its place between the keys. An image goes with its rows. A reset of the
terminal leaves no row in the session either, also from under a full-screen program, and the row of the session keeps
the title and the folder that its program last reported."""

import base64
import os
import shlex
import shutil
import sys

import pytest
from agterm_conformance.drivers.pixels import Picture
from agterm_conformance.ghostty_config import configured
from agterm_conformance.impls import base
from agterm_conformance.impls.rust import PRIVATE_INSTALL_DIR
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.painted_pane import KEYS, PAINT_TIMEOUT
from agterm_conformance.plugin import Ctl
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.remote_origin import BOTH_ORIGINS, ssh_bound_request
from agterm_conformance.wait import wait_until

CLEAR = "ctrl+shift+k"
# The prompt of sh, bash, zsh and fish, as a user and as root.
SHELL_PROMPT = r"[$#%>❯]\s*\Z"
CLEARED = r"\A(?![\s\S]*old-row)[\s\S]*echo half-typed\s*\Z"
ROWS = "i=0; while [ $i -lt 200 ]; do echo old-row-$i; i=$((i+1)); done"

LIVE = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
CLEARS_THE_SURFACE_ALONE = pytest.mark.upstream_bug(
    "live-cleared-rows-return-at-a-reattach",
    reason="`clear_screen` acts on the Ghostty surface alone (`Termio.clearScreen`), so zmx keeps the rows for "
    "`session text --all` and shows them at its next attach",
)
# a clear, or an attach over ssh, with room for a loaded host
SLOW = 30.0


def _session_rows(ctl, sid):
    """All the rows that the live session of `sid` holds, whatever its window shows."""
    listed = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]["entries"]
    (daemon,) = [row["daemon"] for row in listed if row.get("sessionID") == sid]
    return assert_ok(ctl.request(ctl.vocabulary.command("live.screen"), name=daemon, all=True))["text"]


@LIVE
@pytest.mark.requires("posix-command-line", reason="the typed line is a POSIX one")
@CLEARS_THE_SURFACE_ALONE
@pytest.mark.covers("live.screen", "behavior:pane.binding-actions", "behavior:restore.live-session-survives-relaunch")
def test_the_rows_of_a_cleared_screen_do_not_return_at_a_reattach(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live"})
    with configured(ctl, f"keybind = {CLEAR}=clear_screen\n"):
        sid = assert_ok(ctl.request("session.new"))["id"]
        ctl.wait_mounted(sid, "left")
        ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
        ctl.wait_text(sid, SHELL_PROMPT)
        assert_ok(ctl.request("session.type", sid, text=f"sh -c {shlex.quote(ROWS)}\n"))
        ctl.wait_text(sid, rf"(?m)^old-row-199\s*$[\s\S]*{SHELL_PROMPT}")
        assert "old-row-0\n" in _session_rows(ctl, sid)
        assert_ok(ctl.request("session.type", sid, text="echo half-typed"))
        ctl.wait_text(sid, r"echo half-typed\s*\Z")

        ui_for(ctl).press(CLEAR)
        ctl.wait_text(sid, CLEARED, all=True)
        held = _session_rows(ctl, sid)
        assert "old-row" not in held, held

    ctl = launch.relaunch(ctl, user_quit=True)
    ctl.wait_mounted(sid, "left")
    # without `all` the text is what the window's own terminal shows after its attach
    ctl.wait_text(sid, CLEARED)
    ctl.wait_text(sid, CLEARED, all=True)
    assert_ok(ctl.request("session.type", sid, text="-command\n"))
    ctl.wait_text(sid, r"(?m)^half-typed-command\s*$")


def _live_program(ctl, program):
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
    return sid


def _old_rows(count=100):
    return "".join(f"old-row-{n}\r\n" for n in range(count))


@LIVE
@pytest.mark.requires("posix-command-line", reason="the program of the session is a POSIX one")
@pytest.mark.upstream_bug(
    "live-rows-before-a-reset-return-at-a-reattach",
    reason="`reset` acts on the Ghostty surface alone (`Terminal.fullReset` in `Surface.zig`), so zmx keeps the rows and "
    "the alternate screen for `session text --all` and shows them at its next attach",
)
@pytest.mark.covers("live.screen", "behavior:pane.binding-actions", "behavior:restore.live-session-survives-relaunch")
def test_the_rows_before_a_reset_do_not_return_at_a_reattach(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live"})
    program = RecordingProgram(ctl, None)
    with configured(ctl, f"keybind = {CLEAR}=reset\n"):
        sid = _live_program(ctl, program)
        program.write(f"{_old_rows()}\x1b[?1049h\x1b[?1000h\x1b[Hfull screen")
        ctl.wait_text(sid, r"\Afull screen\s*\Z")
        ui_for(ctl).press(CLEAR, "a")
        ctl.wait_text(sid, r"\A\s*\Z", all=True)
        program.wait_received(b"a")
        assert program.received() == b"a", "the program reads nothing for the reset"
        assert not _session_rows(ctl, sid).strip()

    ctl = launch.relaunch(ctl, user_quit=True)
    ctl.wait_mounted(sid, "left")
    program.write("after")
    ctl.wait_text(sid, r"\Aafter\s*\Z")
    # the end of the full-screen program brings no row back either
    program.write("\x1b[?1049l\r\n-end")
    ctl.wait_text(sid, r"\A(?![\s\S]*(old-row|full))[\s\S]*-end\s*\Z", all=True)


@LIVE
@pytest.mark.requires("posix-command-line", reason="the program of the session is a POSIX one")
@pytest.mark.upstream_bug(
    "live-title-before-a-ris-is-gone-at-a-reattach",
    reason="zmx takes the title for an attach from its own terminal (`getTitle` in `serializeTerminalState`), which a RIS "
    "of the program empties (`Terminal.fullReset`), while the Ghostty surface keeps its title",
)
@pytest.mark.covers(
    "field:tree.session.title",
    "field:tree.session.cwd",
    "behavior:pane.binding-actions",
    "behavior:restore.live-session-survives-relaunch",
)
def test_a_reset_keeps_the_title_and_the_folder_of_a_row_at_a_relaunch(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live"})
    folder = ctl.instance.root / "reported"
    folder.mkdir()
    by_the_action, by_the_program, emptied = (RecordingProgram(ctl, None) for _ in range(3))
    rows = {}

    def shown(sid):
        row = find_session(ctl.tree(), sid)
        return row.get("title") or "", row["cwd"]

    def reported(sid, title):
        ctl.wait_tree(lambda tree: (find_session(tree, sid).get("title") or "") == title)

    with configured(ctl, f"keybind = {CLEAR}=reset\n"):
        for program, title in ((by_the_program, "program"), (emptied, "emptied"), (by_the_action, "action")):
            rows[title] = sid = _live_program(ctl, program)
            program.write(f"\x1b]7;file://localhost{folder}\x07\x1b]2;{title}\x07before")
            reported(sid, title)
        ui_for(ctl).press(CLEAR, "a")
        by_the_action.wait_received(b"a")
        by_the_program.write("\x1bcafter")
        emptied.write("\x1bc\x1b]2;\x07after")
        for title in ("program", "emptied"):
            ctl.wait_text(rows[title], r"\Aafter\s*\Z")
        reported(rows["emptied"], "")
        assert not _session_rows(ctl, rows["action"]).strip()
        expected = {"program": "program", "emptied": "", "action": "action"}
        for name, title in expected.items():
            assert shown(rows[name]) == (title, str(folder)), name

    ctl = launch.relaunch(ctl, user_quit=True)
    for name, program in (("program", by_the_program), ("emptied", emptied), ("action", by_the_action)):
        # a row attaches when it shows
        assert_ok(ctl.request("session.select", rows[name]))
        ctl.wait_mounted(rows[name], "left")
        # the snapshot of the attach carries the title ahead of the output after it
        program.write("-attached")
        ctl.wait_text(rows[name], r"-attached\s*\Z")
        reported(rows[name], expected[name])
        assert shown(rows[name]) == (expected[name], str(folder)), name


def _install_another_server(ctl):
    """Another build of the session server beside the app: the next launch hands the sessions over to it."""
    program = ctl.instance.root / PRIVATE_INSTALL_DIR / "bin" / ctl.vocabulary.server
    staged = program.resolve()
    program.unlink()
    shutil.copy(staged, program)
    written = program.stat()
    build = program.parent.parent / "share" / "ngterm" / "session-BUILD"
    build.unlink(missing_ok=True)
    build.write_text(f"{os.urandom(32).hex()}\nbinary {written.st_size} {written.st_mtime_ns}\n", encoding="utf-8")


@pytest.mark.requires("live-any-shell", reason="the update handoff of the Rust build's session server")
@pytest.mark.requires("posix-command-line", reason="Windows runs the session server from a copy of its program")
@pytest.mark.covers("live.screen", "behavior:pane.binding-actions", "behavior:restore.live-session-survives-relaunch")
def test_the_rows_of_a_cleared_screen_do_not_return_from_a_new_session_server(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live"}, private_install=True)
    program = RecordingProgram(ctl, None)
    with configured(ctl, f"keybind = {CLEAR}=clear_screen\n"):
        sid = _live_program(ctl, program)
        program.write(f"{_old_rows()}question: ")
        ctl.wait_text(sid, r"question:\s*\Z")
        assert "old-row-0\n" in _session_rows(ctl, sid)
        ui_for(ctl).press(CLEAR)
        ctl.wait_text(sid, r"\Aquestion:\s*\Z", all=True)
    servers = {*base.session_servers(ctl.instance.live_dir, ctl.vocabulary)}

    ctl = launch.relaunch(ctl, between=lambda: _install_another_server(ctl), user_quit=True)
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, r"\Aquestion:\s*\Z", timeout=SLOW)
    # the old server answers the handoff before it exits
    wait_until(lambda: not servers & {*base.session_servers(ctl.instance.live_dir, ctl.vocabulary)}, SLOW)
    ctl.wait_text(sid, r"\Aquestion:\s*\Z", all=True)
    program.write("answered")
    ctl.wait_text(sid, r"\Aquestion: answered\s*\Z", all=True)


def _lead(ctl, sid):
    surfaces = find_session(ctl.tree(), sid)["surfaces"]
    return next(surface for surface in surfaces if surface["kind"] == "left").get("lead")


@BOTH_ORIGINS
@LIVE
@pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd")
@pytest.mark.requires("posix-command-line", reason="the program of the session runs from this host's files")
@CLEARS_THE_SURFACE_ALONE
@pytest.mark.covers("live.attach", "session.text", "behavior:pane.binding-actions")
def test_a_clear_in_a_viewer_clears_the_session_on_its_origin(remote_origin, remote_viewer, ui_for):
    origin, local = Ctl(remote_origin.instance), None
    program = RecordingProgram(origin, None)
    sid = assert_ok(origin.request("session.new", command=program.command))["id"]
    try:
        origin.wait_mounted(sid, "left")
        origin.wait_response(
            origin.vocabulary.command("live.tree"),
            None,
            lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
        )
        program.write(f"{_old_rows()}last\r\nbelow\x1b[A")
        with configured(remote_viewer, f"keybind = {CLEAR}=clear_screen\n"):
            local = assert_ok(ssh_bound_request(remote_viewer, "live.attach", sid, host=remote_origin.host))["id"]
            remote_viewer.wait_mounted(local, "left", timeout=SLOW)
            remote_viewer.wait_tree(lambda _: _lead(remote_viewer, local) == "leader", timeout=SLOW)
            remote_viewer.wait_text(local, r"old-row-99\s*\nlast\s*\nbelow\s*\Z", timeout=SLOW)

            ui_for(remote_viewer).press(CLEAR)
            for ctl, row in ((remote_viewer, local), (origin, sid)):
                ctl.wait_text(row, r"\Alast\s*\nbelow\s*\Z", timeout=SLOW, all=True)
                ctl.wait_text(row, r"\Alast\s*\nbelow\s*\Z")
            program.write("-after")
            for ctl, row in ((remote_viewer, local), (origin, sid)):
                ctl.wait_text(row, r"\Alast -after\s*\nbelow\s*\Z", timeout=SLOW)
    finally:
        for ctl, row in ((remote_viewer, local), (origin, sid)):
            if row in session_ids(ctl.tree()):
                assert_ok(ctl.request("session.close", row))


@LIVE
@pytest.mark.requires("posix-command-line", reason="a pseudoconsole keeps half a sequence to itself")
@CLEARS_THE_SURFACE_ALONE
@pytest.mark.covers("session.text", "behavior:pane.binding-actions")
def test_a_clear_inside_a_sequence_waits_for_its_end_and_stays_between_the_keys(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live"})
    program = RecordingProgram(ctl, None)
    with configured(ctl, f"keybind = {CLEAR}=clear_screen\n"):
        sid, ui = _live_program(ctl, program), ui_for(ctl)
        program.write(f"{_old_rows()}see \x1b]8;;http://host/pa")
        ctl.wait_text(sid, r"old-row-99\s*\nsee\s*\Z", all=True)
        ui.press(CLEAR, "a")
        program.wait_received(b"a")
        program.write("ge\x1b\\the page\x1b]8;;\x1b\\ now")
        ctl.wait_text(sid, r"\Asee the page now\s*\Z", all=True)
        ctl.wait_text(sid, r"\Asee the page now\s*\Z")

        # at a prompt the program gets a form feed for the clear
        program.write("\r\n\x1b]133;A\x07ask> \x1b]133;B\x07")
        ctl.wait_text(sid, r"ask>\s*\Z", all=True)
        ui.press("b", CLEAR, "c")
        program.wait_received(b"c")
        assert program.received() == b"ab\x0cc"
        ctl.wait_text(sid, r"\A\s*\Z", all=True)


def _image(color, number):
    pixels = base64.standard_b64encode(bytes(color) * 400).decode()
    return f"\x1b_Ga=T,q=2,i={number},f=24,s=20,v=20,c=20,r=4;{pixels}\x1b\\\r\n"


@LIVE
@pytest.mark.requires("posix-command-line", reason="a pseudoconsole passes no Kitty image")
@pytest.mark.skipif(
    sys.platform == "darwin", reason="the images are found by their pixels; a macOS runner's screenshot needs a grant"
)
@CLEARS_THE_SURFACE_ALONE
@pytest.mark.covers("behavior:pane.binding-actions", "behavior:restore.live-session-survives-relaunch")
def test_the_images_of_a_cleared_screen_and_history_are_gone_and_a_new_one_shows(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live"})
    program = RecordingProgram(ctl, None)
    top, bottom = "ctrl+shift+u", "ctrl+shift+y"
    binds = {CLEAR: "clear_screen", top: "scroll_to_top", bottom: "scroll_to_bottom"}
    past, present, later = KEYS

    def shows(ui, *expected):
        def painted():
            picture = Picture.of_window(ui)
            shown = [color for color in KEYS if picture.solid(color)]
            assert shown == list(expected), f"the window shows {shown}"
            return True

        wait_until(painted, PAINT_TIMEOUT)

    with configured(ctl, "".join(f"keybind = {chord}={action}\n" for chord, action in binds.items())):
        ui = ui_for(ctl)
        sid = _live_program(ctl, program)
        program.write(_image(past, 1) + "\r\n" * 80 + _image(present, 2) + "\r\nlast")
        shows(ui, present)
        ui.press(top)
        shows(ui, past)
        ui.press(bottom)
        shows(ui, present)
        ui.press(CLEAR)
        ctl.wait_text(sid, r"\Alast\s*\Z", all=True)
        shows(ui)
        # an image at the new top makes the scroll visible: a frame from before it cannot pass
        program.write("\r\n" + _image(present, 3) + "\r\n" * 80 + "end")
        ctl.wait_text(sid, r"\A\s*end\s*\Z")
        ui.press(top)
        shows(ui, present)
        ui.press(CLEAR)
        ctl.wait_text(sid, r"\Aend\s*\Z", all=True)

    ctl = launch.relaunch(ctl, user_quit=True)
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, r"\Aend\s*\Z")
    ui = ui_for(ctl)
    shows(ui)
    program.write("\r\n" + _image(later, 4))
    shows(ui, later)
