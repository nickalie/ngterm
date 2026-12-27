"""`open` rules of `keymap.conf` on a clicked file (upstream's #1051, `LinkOpener.carryOut` and
`CustomCommandRunner.runOpener`): a Ctrl-click on a path the terminal detected, to a regular file ngterm would show
as a page, runs the rule that takes the file instead of the page, from HOME with `$AGT_PATH` and the clicked pane's
`$AGT_*`, and reports `opener.run`; `$AGT_LINE` is the line the click names (upstream's #1210); a failing rule reports as a custom command does. An OSC 8 hyperlink, the browser
and reveal chords, a directory and a file no rule takes keep their usual route. Clicks are XTest input on the private
Xvfb."""

import os
import re
import sys
from io import BytesIO

import pytest
from agterm_conformance.command_line import CommandLines, read_written
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import events_baseline, wait_event, wait_until

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the pane runs a POSIX sh script"),
]

CTRL = 0xFFE3
SHIFT = 0xFFE1
ALT = 0xFFE9
LINES = 80
# a click this far right of the pane's edge lands inside the path, which starts at the row's first cell
INTO_LINK = 120
ROW_HALF = 16


# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _xtest_host():
    if sys.platform != "linux":
        pytest.skip("the clicks are XTest input on the private Xvfb")


@pytest.fixture
def keymap(ctl):
    """Write the instance's `keymap.conf`; the file is removed and reloaded afterwards."""
    path = ctl.instance.state_dir / "config" / "keymap.conf"
    path.parent.mkdir(parents=True, exist_ok=True)
    yield path
    path.unlink(missing_ok=True)
    assert_ok(ctl.request("keymap.reload"))


def _fill(ctl, ui, sid, line, uri=None, pane="left"):
    """Fills the blank pane of `sid` with `line` on every row and waits until the window draws it: the click finds
    its link in the drawn frame, which comes after the text. With `uri`, each row is an OSC 8 hyperlink to it."""
    wait_until(lambda: not _row_shows_text(ui))
    stem = f"fill-{os.urandom(4).hex()}"
    script = ctl.instance.root / f"{stem}.sh"
    row = f"printf '%s\\n' '{line}'"
    if uri:
        row = f"printf '\\033]8;;%s\\033\\\\%s\\033]8;;\\033\\\\\\n' '{uri}' '{line}'"
    script.write_text(
        f"clear\ni=0\nwhile [ $i -lt {LINES} ]; do {row}; i=$((i+1)); done\n"
        f"printf 'filled-%s\\n' {stem}\n"
    )
    assert_ok(ctl.request("session.type", sid, pane=pane, text=f"sh {script}\n"))
    ctl.wait_text(sid, f"filled-{stem}", pane=pane)
    wait_until(lambda: _row_shows_text(ui))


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


def _click_point(ui):
    """Where a click lands, on the screen: inside the path of the row a third of the way down the pane."""
    _, wy, _, wh = ui.frame(ui.window())
    right = max(x + w for x, _, w, _ in (ui.frame(row) for row in ui.all("session-row")))
    return right + 8 + INTO_LINK, wy + wh / 3


def _row_shows_text(ui):
    from PIL import Image

    x, y = _click_point(ui)
    image = Image.open(BytesIO(ui.screenshot())).convert("RGB")
    row = image.crop((int(x - INTO_LINK / 2), int(y - ROW_HALF), int(x + INTO_LINK), int(y + ROW_HALF)))
    return row.getcolors(1) is None


def _ctrl_click(ui, *keys):
    """A Ctrl-click inside the path, with `keys` held too; the pointer comes from elsewhere, as a user's does."""
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    x, y = _click_point(ui)
    ui.move(window, offset=(0.9, 0.05))
    ui.move(window, offset=((x - wx) / ww, (y - wy) / wh))
    held = (CTRL, *keys)
    try:
        _post(ui, *held, "down", "up")
    finally:
        _post(ui, *(-key for key in reversed(held)))


@pytest.mark.since("0.44.0")
@pytest.mark.covers("keymap.reload", "session.new", "session.type", "event:opener.run")
def test_ctrl_click_on_a_detected_file_runs_its_open_rule(ctl, ui, keymap, adapter):
    lines = CommandLines.of(adapter, "the open rule")
    notes = ctl.instance.root / f"notes-{os.urandom(3).hex()}.md"
    notes.write_text("# Notes\n")
    marker = ctl.instance.root / f"opener-{os.urandom(3).hex()}.txt"
    shell = lines.write(marker, lines.var("AGT_PATH"), lines.var("AGT_PANE"), lines.var("PWD"))
    keymap.write_text(f"open *.md,*.markdown {shell}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = assert_ok(ctl.request("keymap.list"))["keymap"]
    assert listing["openers"] == [{"selectors": ["*.md", "*.markdown"], "command": shell, "line": 1}]
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, ui, sid, os.fspath(notes))
        cursor = events_baseline(ctl)
        _ctrl_click(ui)
        event = wait_event(ctl, cursor, "opener.run", {"session": sid})
        assert event["payload"]["path"] == os.fspath(notes)
        assert event["payload"]["selector"] == "*.md,*.markdown"
        assert event["payload"]["pane"] == "left"
        written = wait_until(lambda: marker.exists() and read_written(marker))
        path, pane, cwd = written.split("|")
        assert (path, pane) == (os.fspath(notes), "left")
        assert os.path.realpath(cwd) == os.path.realpath(ctl.instance.home)
        assert find_session(ctl.tree(), sid)["overlay"] is False, "the rule ran in place of the page"
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.47.0")
@pytest.mark.parametrize(
    ("suffix", "line"), [(":12", "12"), (":12:3", "12"), ("", "")], ids=["line", "line-and-column", "no-line"]
)
@pytest.mark.covers("keymap.reload", "session.new", "session.type", "event:opener.run")
def test_an_open_rule_gets_the_line_the_clicked_path_names(ctl, ui, keymap, adapter, suffix, line):
    lines = CommandLines.of(adapter, "the open rule")
    notes = ctl.instance.root / f"notes-{os.urandom(3).hex()}.md"
    notes.write_text("# Notes\n")
    marker = ctl.instance.root / f"opener-{os.urandom(3).hex()}.txt"
    keymap.write_text(f"open *.md {lines.write(marker, lines.var('AGT_PATH'), lines.var('AGT_LINE'))}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, ui, sid, f"{notes}{suffix}")
        cursor = events_baseline(ctl)
        _ctrl_click(ui)
        event = wait_event(ctl, cursor, "opener.run", {"session": sid})
        assert event["payload"]["path"] == os.fspath(notes)
        written = wait_until(lambda: marker.exists() and read_written(marker))
        assert written.split("|") == [os.fspath(notes), line]
        assert find_session(ctl.tree(), sid)["overlay"] is False, "the rule ran in place of the page"
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("keymap.reload", "session.new", "session.type", "event:opener.run")
def test_a_file_whose_name_ends_in_a_line_suffix_wins_over_the_line(ctl, ui, keymap, adapter):
    lines = CommandLines.of(adapter, "the open rule")
    tag = os.urandom(3).hex()
    notes, last = (ctl.instance.root / f"{name}-{tag}.md" for name in ("notes", "last"))
    # no page shows this name, so the rule that takes the shorter one must not run
    literal = ctl.instance.root / f"{notes.name}:12"
    for file in (notes, last, literal):
        file.write_text("# Notes\n")
    marker = ctl.instance.root / f"opener-{tag}.txt"
    keymap.write_text(f"open *.md {lines.write(marker, lines.var('AGT_PATH'), lines.var('AGT_LINE'))}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, ui, sid, os.fspath(literal))
        cursor = events_baseline(ctl)
        _ctrl_click(ui)
        # a click the rule takes comes after: once it ran, the click under test had its turn
        _clear(ctl, ui, sid)
        _fill(ctl, ui, sid, f"{last}:7")
        _ctrl_click(ui)
        wait_event(ctl, cursor, "opener.run", lambda event: event["payload"]["path"] == os.fspath(last))
        assert _opener_runs(ctl, cursor) == [os.fspath(last)]
        written = wait_until(lambda: marker.exists() and read_written(marker))
        assert written.split("|") == [os.fspath(last), "7"]
        assert find_session(ctl.tree(), sid)["overlay"] is False
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("keymap.reload", "session.new", "session.type", "event:opener.run")
def test_a_relative_path_in_a_compiler_message_gives_its_file_and_line_to_the_rule(ctl, ui, keymap, adapter):
    lines = CommandLines.of(adapter, "the open rule")
    tag = os.urandom(3).hex()
    folder = ctl.instance.root / f"project-{tag}"
    source = folder / f"src-{tag}" / "main.go"
    source.parent.mkdir(parents=True)
    source.write_text("package main\n")
    marker = ctl.instance.root / f"opener-{tag}.txt"
    keymap.write_text(f"open *.go {lines.write(marker, lines.var('AGT_PATH'), lines.var('AGT_LINE'))}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        # the harness's /bin/sh reports no directory, as a shell with the integration does
        report = f"printf '\\033]7;file://localhost%s\\007' '{folder}'"
        assert_ok(ctl.request("session.type", sid, text=f"{report}; clear\n"))
        ctl.wait_tree(lambda tree: find_session(tree, sid)["cwd"] == os.fspath(folder))
        _fill(ctl, ui, sid, f"{source.relative_to(folder)}:12:3: error: undefined: x")
        cursor = events_baseline(ctl)
        _ctrl_click(ui)
        event = wait_event(ctl, cursor, "opener.run", {"session": sid})
        assert event["payload"]["path"] == os.fspath(source)
        written = wait_until(lambda: marker.exists() and read_written(marker))
        assert written.split("|") == [os.fspath(source), "12"]
    finally:
        ctl.request("session.close", sid)


def _hover(ui, link, below=(0,)):
    """Holds Ctrl over the row a third of the way down, or as many pixels under it as one of `below`, until its link
    shows as `link`. The caller releases Ctrl."""
    window = ui.window()
    wx, wy, ww, wh = ui.frame(window)
    x, y = _click_point(ui)
    ui.move(window, offset=(0.9, 0.05))
    _post(ui, CTRL)

    def shown():
        labels = []
        for down in below:
            ui.move(window, offset=(0.9, 0.05))
            ui.move(window, offset=((x - wx) / ww, (y + down - wy) / wh))
            labels += [element.name for element in ui.all("link-hover")]
            if link in labels:
                return True
        raise AssertionError(f"the links under the pointer are {labels}, not {link!r}")

    wait_until(shown)


SENTENCES = {
    "period": ("See {}.", ""),
    "question": ("Is it {}?", ""),
    "exclamation": ("Edit {}!", ""),
    "semicolon": ("See {}; then go on", ""),
    "ellipsis": ("Read {}...", ""),
    "line-and-period": ("See {}:12:5.", "12"),
}


@pytest.mark.since("0.47.0")
@pytest.mark.parametrize("case", list(SENTENCES))
@pytest.mark.covers("keymap.reload", "session.new", "session.type", "event:opener.run")
def test_a_path_in_a_sentence_links_without_the_punctuation_after_it(ctl, ui, keymap, adapter, case):
    sentence, line = SENTENCES[case]
    lines = CommandLines.of(adapter, "the open rule")
    tag = os.urandom(3).hex()
    folder, source = _start_folder(ctl, tag, "start")
    marker = ctl.instance.root / f"opener-{tag}.txt"
    keymap.write_text(f"open *.go {lines.write(marker, lines.var('AGT_PATH'), lines.var('AGT_LINE'))}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new", cwd=os.fspath(folder)))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, ui, sid, sentence.format("./src/main.go"))
        try:
            _hover(ui, "./src/main.go:12:5" if line else "./src/main.go")
            _post(ui, "down", "up")
        finally:
            _post(ui, -CTRL)
        written = wait_until(lambda: marker.exists() and read_written(marker))
        assert written.split("|") == [os.fspath(source), line]
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("keymap.reload", "session.new", "session.type", "event:opener.run")
def test_a_path_over_the_end_of_a_row_links_whole_without_the_period_after_it(ctl, ui, keymap, adapter):
    lines = CommandLines.of(adapter, "the open rule")
    tag = os.urandom(3).hex()
    folder, source = _start_folder(ctl, tag, "start")
    marker = ctl.instance.root / f"opener-{tag}.txt"
    size = ctl.instance.root / f"size-{tag}.txt"
    keymap.write_text(f"open *.go {lines.write(marker, lines.var('AGT_PATH'))}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new", cwd=os.fspath(folder)))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.type", sid, text=f"stty size > {size}; clear\n"))
        columns = int(wait_until(lambda: size.exists() and size.read_text().split())[1])
        # the row ends inside the first segment, and the click lands in what the next row holds of the path
        path = "./src/" + "../src/" * 5 + "main.go"
        _fill(ctl, ui, sid, "x" * (columns - 9) + f" {path}.")
        try:
            # a row is lower than 20 pixels: one of these points is on the second row of a line
            _hover(ui, path, below=(0, 10, 20, 30))
            _post(ui, "down", "up")
        finally:
            _post(ui, -CTRL)
        assert wait_until(lambda: marker.exists() and read_written(marker)) == os.fspath(source)
    finally:
        ctl.request("session.close", sid)


def _start_folder(ctl, tag, name):
    """A folder for a pane, and the file that `src/main.go` names there."""
    folder = ctl.instance.root / f"{name}-{tag}"
    source = folder / "src" / "main.go"
    source.parent.mkdir(parents=True)
    source.write_text("package main\n")
    return folder, source


@pytest.mark.since("0.44.0")
@pytest.mark.covers("keymap.reload", "session.new", "session.type", "event:opener.run")
def test_a_relative_path_names_a_file_in_the_start_directory_of_a_silent_shell(ctl, ui, keymap, adapter):
    lines = CommandLines.of(adapter, "the open rule")
    tag = os.urandom(3).hex()
    folder, source = _start_folder(ctl, tag, "start")
    marker = ctl.instance.root / f"opener-{tag}.txt"
    keymap.write_text(f"open *.go {lines.write(marker, lines.var('AGT_PATH'))}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    # the harness's /bin/sh reports no directory
    sid = assert_ok(ctl.request("session.new", cwd=os.fspath(folder)))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, ui, sid, "src/main.go:12:3: error: undefined: x")
        cursor = events_baseline(ctl)
        _ctrl_click(ui)
        event = wait_event(ctl, cursor, "opener.run", {"session": sid})
        assert event["payload"]["path"] == os.fspath(source)
        assert wait_until(lambda: marker.exists() and read_written(marker)) == os.fspath(source)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("keymap.reload", "session.new", "session.split", "session.type", "event:opener.run")
def test_a_relative_path_in_a_silent_split_names_a_file_in_the_directory_of_the_first_pane(ctl, ui, keymap, adapter):
    """The first pane reports another folder with a file of the same name after the split starts, and the split follows
    it there (upstream's `Session.cwd(for:)`)."""
    lines = CommandLines.of(adapter, "the open rule")
    tag = os.urandom(3).hex()
    folder, _ = _start_folder(ctl, tag, "start")
    moved, source = _start_folder(ctl, tag, "moved")
    marker = ctl.instance.root / f"opener-{tag}.txt"
    keymap.write_text(f"open *.go {lines.write(marker, lines.var('AGT_PATH'), lines.var('AGT_PANE'))}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new", cwd=os.fspath(folder)))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "left", "right")
        report = f"cd '{moved}'; printf '\\033]7;file://localhost%s\\007' '{moved}'"
        assert_ok(ctl.request("session.type", sid, pane="left", text=f"{report}\n"))
        ctl.wait_tree(lambda tree: find_session(tree, sid)["cwd"] == os.fspath(moved))
        # hidden, the split leaves the focused right pane alone in the window, where the click lands
        assert_ok(ctl.request("session.split", sid, mode="off"))
        _fill(ctl, ui, sid, "src/main.go:12:3: error: undefined: x", pane="right")
        cursor = events_baseline(ctl)
        _ctrl_click(ui)
        event = wait_event(ctl, cursor, "opener.run", {"session": sid})
        assert (event["payload"]["path"], event["payload"]["pane"]) == (os.fspath(source), "right")
        written = wait_until(lambda: marker.exists() and read_written(marker))
        assert written.split("|") == [os.fspath(source), "right"]
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("keymap.reload", "session.new", "session.type", "event:opener.run")
def test_a_file_name_with_shell_text_reaches_the_rule_and_runs_nothing(ctl, ui, keymap, adapter):
    lines = CommandLines.of(adapter, "the open rule")
    tag = os.urandom(3).hex()
    # as shell text, this name makes the file `@ran-TAG` in HOME, where the rule starts
    notes = ctl.instance.root / f"notes;touch$IFS@ran-{tag};.md"
    notes.write_text("# Notes\n")
    marker = ctl.instance.root / f"opener-{tag}.txt"
    keymap.write_text(f"open *.md {lines.write(marker, lines.var('AGT_PATH'))}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, ui, sid, os.fspath(notes))
        cursor = events_baseline(ctl)
        _ctrl_click(ui)
        event = wait_event(ctl, cursor, "opener.run", {"session": sid})
        assert event["payload"]["path"] == os.fspath(notes)
        assert wait_until(lambda: marker.exists() and read_written(marker)) == os.fspath(notes)
        assert not (ctl.instance.home / f"@ran-{tag}").exists(), "the name ran as shell text"
    finally:
        ctl.request("session.close", sid)


# The app's log line for the banner a failed custom command posts (ngterm-core `report_command_failure`).
FAILED_BANNER = "notify: posting app banner identity=command-failure:"
COLOR = re.compile(r"\x1b\[[0-9;]*m")


def _opener_runs(ctl, cursor):
    request = ctl.request("events.read", run=cursor.run, after=str(cursor.after), kinds=["opener.run"])
    batch = assert_ok(request)["events"]
    return [event["payload"]["path"] for event in batch["items"]]


def _clear(ctl, ui, sid):
    assert_ok(ctl.request("session.type", sid, text="clear\n"))
    wait_until(lambda: not _row_shows_text(ui))


@pytest.mark.since("0.44.0")
@pytest.mark.covers("keymap.reload", "session.new", "session.type", "event:opener.run")
def test_ctrl_click_on_a_file_url_runs_the_rule_its_extension_takes_in_any_case(ctl, ui, keymap, adapter):
    lines = CommandLines.of(adapter, "the open rule")
    notes = ctl.instance.root / f"notes-{os.urandom(3).hex()}.Md"
    notes.write_text("# Notes\n")
    marker = ctl.instance.root / f"opener-{os.urandom(3).hex()}.txt"
    keymap.write_text(f"open *.MD {lines.write(marker, lines.var('AGT_PATH'))}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, ui, sid, notes.as_uri())
        cursor = events_baseline(ctl)
        _ctrl_click(ui)
        event = wait_event(ctl, cursor, "opener.run", {"session": sid})
        assert (event["payload"]["path"], event["payload"]["selector"]) == (os.fspath(notes), "*.MD")
        assert wait_until(lambda: marker.exists() and read_written(marker)) == os.fspath(notes)
        assert find_session(ctl.tree(), sid)["overlay"] is False, "the rule ran in place of the page"
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("keymap.reload", "session.new", "session.type", "event:opener.run", "field:tree.session.hud")
def test_a_failing_open_rule_posts_the_failure_banner_and_its_error_panel(ctl, ui, keymap):
    notes = ctl.instance.root / f"notes-{os.urandom(3).hex()}.md"
    notes.write_text("# Notes\n")
    keymap.write_text("open *.md --error-hud --error-position top sh -c 'echo rule-broke >&2; exit 3'\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        _fill(ctl, ui, sid, os.fspath(notes))
        logged = ctl.instance.log.stat().st_size
        cursor = events_baseline(ctl)
        _ctrl_click(ui)
        wait_event(ctl, cursor, "opener.run", {"session": sid})
        hud = wait_until(lambda: find_session(ctl.tree(), sid).get("hud"))
        assert (hud["message"], hud["detail"], hud["position"]) == ("*.md: exit 3", "rule-broke", "top-center")

        def posted():
            with ctl.instance.log.open("rb") as log:
                log.seek(logged)
                return f"{FAILED_BANNER}*.md" in COLOR.sub("", log.read().decode(errors="replace"))

        wait_until(posted)
        assert find_session(ctl.tree(), sid)["overlay"] is False
    finally:
        ctl.request("session.close", sid)


# What a click no rule takes does: `page` opens the built-in page; `handed` gives the link to the desktop. Shift is
# the browser chord only under an overlay link mode, which shows a local file's page at 95% in place of a browser.
KEPT = {
    "an OSC 8 hyperlink": ("md", True, (), "page", None),
    "the browser chord": ("md", False, (SHIFT,), "page", "overlay"),
    "the reveal chord": ("md", False, (ALT,), "handed", None),
    "a directory": ("dir", False, (), "handed", None),
    "a file no rule takes": ("txt", False, (), "page", None),
}


@pytest.mark.since("0.44.0")
@pytest.mark.parametrize("case", list(KEPT))
@pytest.mark.covers(
    "keymap.reload", "session.new", "session.type", "session.overlay.close", "browser.links", "event:opener.run"
)
def test_a_click_no_open_rule_takes_keeps_its_usual_route(ctl, ui, keymap, adapter, case):
    kind, osc8, keys, usual, mode = KEPT[case]
    lines = CommandLines.of(adapter, "the open rule")
    tag = os.urandom(3).hex()
    notes = ctl.instance.root / f"notes-{tag}.md"
    notes.write_text("# Notes\n")
    # the directory's name is one the rule selects, so only the regular-file check keeps it from the rule
    targets = {"md": notes, "txt": ctl.instance.root / f"plain-{tag}.txt", "dir": ctl.instance.root / f"dir-{tag}.md"}
    targets["txt"].write_text("plain\n")
    targets["dir"].mkdir()
    marker = ctl.instance.root / f"opener-{tag}.txt"
    keymap.write_text(f"open *.md {lines.write(marker, lines.var('AGT_PATH'))}\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    started = ctl.tree()["tree"]["linkOpenMode"]
    if mode:
        assert_ok(ctl.request("browser.links", mode=mode))
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        clicked = os.fspath(targets[kind])
        _fill(ctl, ui, sid, clicked, uri=targets[kind].as_uri() if osc8 else None)
        cursor = events_baseline(ctl)
        _ctrl_click(ui, *keys)
        if usual == "page":
            ctl.wait_tree(lambda tree: find_session(tree, sid)["overlay"] is True)
            assert_ok(ctl.request("session.overlay.close", sid))
            ctl.wait_tree(lambda tree: find_session(tree, sid)["overlay"] is False)
        # a plain Ctrl-click the rule takes comes after: once it ran, the click under test had its turn
        last = ctl.instance.root / f"last-{tag}.md"
        last.write_text("# Last\n")
        _clear(ctl, ui, sid)
        _fill(ctl, ui, sid, os.fspath(last))
        _ctrl_click(ui)
        wait_event(ctl, cursor, "opener.run", lambda event: event["payload"]["path"] == os.fspath(last))
        assert _opener_runs(ctl, cursor) == [os.fspath(last)], f"{case} ran the rule"
        assert find_session(ctl.tree(), sid)["overlay"] is False
    finally:
        ctl.request("session.close", sid)
        ctl.request("browser.links", mode=started)


test_an_open_rule_gets_the_line_the_clicked_path_names_below_the_level = ported_ahead(
    test_an_open_rule_gets_the_line_the_clicked_path_names
)
test_a_file_whose_name_ends_in_a_line_suffix_wins_over_the_line_below_the_level = ported_ahead(
    test_a_file_whose_name_ends_in_a_line_suffix_wins_over_the_line
)
test_a_relative_path_in_a_compiler_message_gives_its_file_and_line_to_the_rule_below_the_level = ported_ahead(
    test_a_relative_path_in_a_compiler_message_gives_its_file_and_line_to_the_rule
)
test_a_path_in_a_sentence_links_without_the_punctuation_after_it_below_the_level = ported_ahead(
    test_a_path_in_a_sentence_links_without_the_punctuation_after_it
)
