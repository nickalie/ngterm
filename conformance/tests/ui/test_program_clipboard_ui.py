"""A program's own access to the clipboard: OSC 52 and the Kitty clipboard protocol (OSC 5522), under the config's
`clipboard-read` and `clipboard-write`, and the prompt that a person answers.

The other side of each case is another program on the desktop, which fills or reads the same clipboard (the `clipboard`
fixture). Return answers the prompt with Allow, its default, and Escape with Deny. Each case with a prompt also runs in
a Live pane, whose requests go through the session server. Windows' pseudoconsole drops the terminal's OSC answers, so
a read there has no case (`osc-answers`)."""

import base64
import re
import sys

import pytest
from agterm_conformance.ghostty_config import configured
from agterm_conformance.kitty_clipboard import PNG, read_request, write_transaction
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until

pytestmark = pytest.mark.clipboard

OSC_ANSWERS = pytest.mark.requires(
    "osc-answers", reason="the program reads its reply, an OSC answer, which Windows' pseudoconsole drops"
)
KITTY = pytest.mark.requires(
    "kitty-clipboard", reason="a Rust-only extension: the Kitty clipboard protocol of Ghostty 1.4, after upstream's pin"
)
LIVE = pytest.mark.requires(
    "live-sessions", "live-any-shell", any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
PANES = pytest.mark.parametrize("live", [False, pytest.param(True, marks=LIVE)], ids=["plain", "live"])
ANSWERS = pytest.mark.parametrize("answer", ["allow", "deny"])
KEYS = {"allow": "return", "deny": "escape"}

# upstream's ClipboardPromptController
READ_PROMPT = (
    "Allow a program to read the clipboard?",
    "A program running in the terminal is trying to read your clipboard contents, which could expose passwords or "
    "other copied data.",
)
WRITE_PROMPT = (
    "Allow a program to set the clipboard?",
    "A program running in the terminal is trying to replace your clipboard contents.",
)
ASK = "clipboard-read = ask\nclipboard-write = ask\n"
ALLOW = "clipboard-read = allow\nclipboard-write = allow\n"
COPIED_BEFORE = "copied-before"
TEXT = "from-the-program ü"
READ_52 = "\x1b]52;c;?\x07"


@pytest.fixture(autouse=True)
def _platform():
    if sys.platform == "darwin":
        pytest.skip("macOS has one clipboard, which the desktop's user shares")


def _b64(data):
    return base64.b64encode(data.encode() if isinstance(data, str) else data).decode()


def _write_52(text):
    return f"\x1b]52;c;{_b64(text)}\x07"


@pytest.fixture
def start(launch, ui_for):
    """`start(live)`: an instance, its ui and a program in a pane of it."""

    def started(live):
        ctl = launch(settings={"restoreMode": "live"} if live else None)
        ui = ui_for(ctl)
        program = RecordingProgram(ctl, ui)
        sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
        ctl.wait_mounted(sid, "left")
        if live:
            ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
        program.show("ready")
        wait_until(ui.terminal_has_focus)
        return ctl, ui, program

    return started


def _answer(ui, prompt, answer):
    heading, body = prompt
    assert ui.text("alert-body") == body
    # a key from before the prompt has the keyboard goes to the program
    wait_until(lambda: not ui.terminal_has_focus())
    ui.press(KEYS[answer])
    ui.absent("alert-heading")


@pytest.mark.covers("config.reload", "behavior:pane.program-clipboard", "ui:alert-heading", "ui:alert-body")
@PANES
@ANSWERS
def test_an_osc52_write_waits_for_the_prompt(start, clipboard, live, answer):
    ctl, ui, program = start(live)
    shared = clipboard(ctl)
    shared.set_text(COPIED_BEFORE)
    with configured(ctl, ASK):
        program.write(_write_52(TEXT))
        ui.find("alert-heading", name=WRITE_PROMPT[0])
        assert shared.text() == COPIED_BEFORE, "written before the prompt was answered"
        _answer(ui, WRITE_PROMPT, answer)
        if answer == "allow":
            shared.wait_text(TEXT)
        assert program.received_before_key() == b"", "the prompt's key reached the program"
        assert shared.text() == (TEXT if answer == "allow" else COPIED_BEFORE)


@OSC_ANSWERS
@pytest.mark.covers("config.reload", "behavior:pane.program-clipboard", "ui:alert-heading", "ui:alert-body")
@PANES
@ANSWERS
def test_an_osc52_read_waits_for_the_prompt(start, clipboard, live, answer):
    ctl, ui, program = start(live)
    clipboard(ctl).set_text(COPIED_BEFORE)
    with configured(ctl, ASK):
        program.write(READ_52)
        ui.find("alert-heading", name=READ_PROMPT[0])
        assert program.received() == b"", "answered before its prompt was"
        _answer(ui, READ_PROMPT, answer)
        if answer == "allow":
            reply = program.wait_received(rb"\x1b\]52;c;([^\x07\x1b]*)(?:\x07|\x1b\\)")
            assert base64.b64decode(reply[1]).decode() == COPIED_BEFORE
        else:
            assert _b64(COPIED_BEFORE).encode() not in program.received_before_key()


@pytest.mark.covers("config.reload", "behavior:pane.program-clipboard")
def test_osc52_asks_nothing_where_the_config_allows_it(start, clipboard, adapter):
    ctl, ui, program = start(False)
    shared = clipboard(ctl)
    shared.set_text(COPIED_BEFORE)
    with configured(ctl, ALLOW):
        program.write(_write_52(TEXT))
        shared.wait_text(TEXT)
        if adapter.has("osc-answers"):
            program.write(READ_52)
            program.wait_received(rb"\x1b\]52;c;" + re.escape(_b64(TEXT).encode()))
        assert not ui.all("alert-heading")


@pytest.mark.covers("config.reload", "behavior:pane.program-clipboard")
def test_a_denied_osc52_write_changes_nothing_and_asks_nothing(start, clipboard):
    ctl, ui, program = start(False)
    shared = clipboard(ctl)
    shared.set_text(COPIED_BEFORE)
    with configured(ctl, "clipboard-write = deny\n"):
        program.write(_write_52("denied"))
        # text printed after the request is on the window only when the terminal is past the request
        program.show("after the write")
        assert not ui.all("alert-heading")
        assert shared.text() == COPIED_BEFORE


@KITTY
@pytest.mark.covers("config.reload", "behavior:pane.program-clipboard", "ui:alert-heading", "ui:alert-body")
@PANES
@ANSWERS
def test_a_kitty_write_waits_for_the_prompt_and_gives_each_type(start, clipboard, adapter, live, answer):
    ctl, ui, program = start(live)
    shared = clipboard(ctl)
    shared.set_text(COPIED_BEFORE)
    with configured(ctl, ASK):
        program.write(write_transaction(TEXT))
        ui.find("alert-heading", name=WRITE_PROMPT[0])
        assert shared.text() == COPIED_BEFORE, "written before the prompt was answered"
        _answer(ui, WRITE_PROMPT, answer)
        if answer == "allow":
            shared.wait_text(TEXT)
            assert shared.data("text/html") == f"<b>{TEXT}</b>".encode()
            png = base64.b64decode(PNG)
            # Windows gives a block of memory, which can be longer than the data
            assert (shared.data("image/png") or b"")[: len(png)] == png
        if adapter.has("osc-answers"):
            status = b"DONE" if answer == "allow" else b"EPERM"
            program.wait_received(rb"\x1b\]5522;type=write:status=" + status)
        if answer == "deny":
            program.received_before_key()
            assert shared.text() == COPIED_BEFORE


@KITTY
@OSC_ANSWERS
@pytest.mark.covers("config.reload", "behavior:pane.program-clipboard", "ui:alert-heading", "ui:alert-body")
@PANES
@ANSWERS
def test_a_kitty_read_waits_for_the_prompt(start, clipboard, live, answer):
    ctl, ui, program = start(live)
    clipboard(ctl).set_text(COPIED_BEFORE)
    with configured(ctl, ASK):
        program.write(read_request("text/plain"))
        ui.find("alert-heading", name=READ_PROMPT[0])
        assert program.received() == b"", "answered before its prompt was"
        _answer(ui, READ_PROMPT, answer)
        data = _b64(COPIED_BEFORE).encode()
        if answer == "allow":
            program.wait_received(rb"\x1b\]5522;type=read:status=DATA[^;]*;" + re.escape(data))
            program.wait_received(rb"\x1b\]5522;type=read:status=DONE")
        else:
            program.wait_received(rb"\x1b\]5522;type=read:status=EPERM")
            assert data not in program.received_before_key()
