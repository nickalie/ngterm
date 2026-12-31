"""The keys of a local pane on Windows as a person presses them, by the console programs that read them.

A local pane sends its keys as win32-input-mode records, so a program that reads key records (PowerShell, cmd, Far) gets
each key with its modifiers and its release, and a program that reads virtual terminal input (Git Bash, vim) gets the
bytes of the key. Each case runs in a pane of the app's own and in a Live one, whose console a server holds.

The keys are those of a real keyboard: scan codes, which Windows turns into the characters of the layout that the window
has (`agterm_conformance.windows_keyboard`)."""

import pytest
from agterm_conformance.ghostty_config import configured
from agterm_conformance.key_record_program import LEFT_CTRL, RIGHT_ALT, SHIFT, KeyRecordProgram
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.other_app import OtherApp
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until
from agterm_conformance.windows_keyboard import GERMAN, US, US_INTERNATIONAL, WindowsKeyboard

# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
pytestmark = pytest.mark.requires("cmd-command-line", reason="only Windows' console host asks for key records")

VK = {"a": 0x41, "return": 0x0D, "escape": 0x1B, "tab": 0x09, "delete": 0x08, "up": 0x26, "f5": 0x74, "space": 0x20}


@pytest.fixture(scope="module", params=["none", "live"])
def desktop(request, adapter):
    """An instance whose panes are its own, and one whose panes are Live."""
    instance = adapter.launch(settings={"restoreMode": request.param})
    try:
        yield instance
    finally:
        adapter.stop(instance)


@pytest.fixture
def ctl(desktop):
    return Ctl(desktop)


@pytest.fixture
def ui(ctl, ui_for):
    driver = ui_for(ctl)
    driver._activate(driver._key_window())
    return driver


@pytest.fixture
def keyboard(ui):
    keys = WindowsKeyboard(ui)
    keys.num_lock(False)
    try:
        with keys.layout(US):
            yield keys
    finally:
        keys.release_all()


@pytest.fixture
def start(ctl):
    """`start(program)` runs the program in a new session in front: the session's id."""
    sessions = []

    def started(program):
        sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
        sessions.append(sid)
        ctl.wait_mounted(sid, "left")
        if isinstance(program, KeyRecordProgram):
            program.wait_ready()
        else:
            program.write("ready")
        return sid

    yield started
    for sid in sessions:
        ctl.request("session.close", sid)


@pytest.fixture
def records(ctl, start):
    program = KeyRecordProgram(ctl)
    program.sid = start(program)
    return program


@pytest.fixture
def terminal(ctl, ui, start):
    program = RecordingProgram(ctl, ui)
    program.sid = start(program)
    return program


def events(records):
    """The records as `+vk` and `-vk`."""
    return [("+" if record.down else "-") + f"{record.code:02x}" for record in records]


def pressed(*codes):
    return [half + f"{code:02x}" for code in codes for half in "+-"]


# -- each press has one release


@pytest.mark.covers("behavior:pane.typing")
def test_each_key_that_goes_down_goes_up_again(records, keyboard):
    keyboard.tap(*VK)
    keyboard.tap("ctrl+c", "shift+tab", "alt+v", "shift+a")
    found = records.records_before_key(keyboard)
    assert events(found) == pressed(*VK.values(), 0x43, 0x09, 0x56, 0x41), found
    assert found[-1].character == "A" and found[-1].state & SHIFT, found


@pytest.mark.covers("behavior:pane.typing")
def test_a_key_that_stays_down_repeats_and_goes_up_one_time(records, keyboard):
    with keyboard.held("a"):
        # Windows merges the repeats that the app does not read in time
        wait_until(lambda: keyboard.repeat("a") or len(records.records()) > 3)
    found = events(records.records_before_key(keyboard))
    assert found == ["+41"] * (len(found) - 1) + ["-41"], found


@pytest.mark.covers("behavior:pane.typing", "session.focus")
def test_a_key_held_while_another_pane_takes_the_keyboard_leaves_no_half_there(ctl, records, keyboard):
    other = KeyRecordProgram(ctl)
    assert_ok(ctl.request("session.split", records.sid, mode="on"))
    ctl.wait_mounted(records.sid, "right")
    assert_ok(ctl.request("session.type", records.sid, pane="right", text=other.shell_line))
    other.wait_ready()
    # the shell of the pane leaves the release of its Return to the program
    before = other.records_before_key(keyboard)

    def focus(pane):
        assert_ok(ctl.request("session.focus", records.sid, pane=pane))
        ctl.wait_tree(lambda tree: find_session(tree, records.sid)["splitFocused"] is (pane == "right"))

    focus("left")
    with keyboard.held("a"):
        records.wait_records(1)
        focus("right")
        records.wait_records(2)
        keyboard.repeat("a", 3)
    assert other.records_before_key(keyboard) == before
    focus("left")
    keyboard.tap("a")
    assert events(records.records_before_key(keyboard)) == pressed(0x41, 0x41)


@pytest.mark.covers("behavior:pane.typing", "session.select")
def test_a_key_held_while_another_session_takes_the_keyboard_leaves_no_half_there(ctl, records, start, keyboard):
    other = KeyRecordProgram(ctl)
    second = start(other)
    assert_ok(ctl.request("session.select", records.sid))
    keyboard.tap("b")
    records.wait_records(2)
    with keyboard.held("a"):
        records.wait_records(3)
        assert_ok(ctl.request("session.select", second))
        records.wait_records(4)
        keyboard.repeat("a", 3)
    assert other.records_before_key(keyboard) == []
    assert events(records.records()) == pressed(0x42, 0x41)


@pytest.mark.covers("behavior:pane.typing")
def test_a_key_held_while_another_window_takes_the_keyboard_is_whole_at_its_next_press(ui, records, keyboard):
    with OtherApp(ui) as other:
        # a new window can take the keyboard late by itself
        other.take_keyboard()
        wait_until(other.has_keyboard)
        ui._activate(ui._key_window())
        wait_until(lambda: not other.has_keyboard())
        with keyboard.held("a"):
            records.wait_records(1)
            other.take_keyboard()
            wait_until(other.has_keyboard)
            records.wait_records(2)
    ui._activate(ui._key_window())
    keyboard.tap("a")
    assert events(records.records_before_key(keyboard)) == pressed(0x41, 0x41)


@pytest.mark.covers("behavior:pane.binding-actions", "config.reload")
def test_a_key_held_while_read_only_mode_starts_goes_up(ctl, records, keyboard):
    with configured(ctl, "keybind = ctrl+shift+y=toggle_readonly\n"):
        with keyboard.held("a"):
            records.wait_records(1)
            keyboard.tap("ctrl+shift+y")
        keyboard.tap("b", "ctrl+shift+y")
        assert events(records.records_before_key(keyboard)) == pressed(0x41)


@pytest.mark.covers("behavior:pane.binding-actions", "config.reload")
def test_a_key_that_the_app_takes_reaches_no_program(ctl, records, keyboard):
    with configured(ctl, "keybind = f9=select_all\nkeybind = ctrl+f9=select_all\n"):
        keyboard.tap("f9", "ctrl+f9")
        for chord in (["f9"], ["ctrl", "f9"]):
            with keyboard.held(*chord):
                keyboard.repeat("f9", 3)
        assert records.records_before_key(keyboard) == []
    keyboard.tap("f9", "ctrl+f9")
    found = records.records_before_key(keyboard)
    assert events(found) == pressed(0x78, 0x78) and found[-1].state & LEFT_CTRL, found


@pytest.mark.covers("behavior:pane.binding-actions", "config.reload")
def test_a_sequence_of_two_keys_reaches_the_program_whole_or_not_at_all(ctl, records, keyboard):
    with configured(ctl, "keybind = ctrl+b>c=select_all\n"):
        keyboard.tap("ctrl+b", "c")
        assert records.records_before_key(keyboard) == []
        keyboard.tap("ctrl+b", "1")
        found = records.records_before_key(keyboard)
        assert events(found) == pressed(0x42, 0x31), found


@pytest.mark.covers("behavior:pane.binding-actions", "config.reload")
@pytest.mark.parametrize("last", ["c", "1"], ids=["bound", "not-bound"])
def test_a_leader_that_stays_down_goes_up_one_time(ctl, records, keyboard, last):
    def repeat_breaks_the_sequence():
        keyboard.repeat("b")
        # another repeat is correct only if Windows merged this one into the press: a late record gets the full wait
        return records.wait_records(2)

    with configured(ctl, "keybind = ctrl+b>c=select_all\n"):
        with keyboard.held("ctrl", "b"):
            wait_until(repeat_breaks_the_sequence, timeout=30.0)
            # this one starts the sequence again, so the leader waits when it goes up
            keyboard.repeat("b")
        keyboard.tap(last)
        found = events(records.records_before_key(keyboard))
        assert found == ["+42", "+42", "-42"] + ([] if last == "c" else pressed(0x31)), found


@pytest.mark.covers("behavior:pane.typing")
def test_a_key_held_while_the_window_changes_its_size_goes_up_one_time(ctl, ui, records, keyboard):
    window = ui._key_window()
    _, _, width, height = ui.frame(ui.window())
    with keyboard.held("a"):
        records.wait_records(1)
        for change in (-160, 0):
            ui.user32.SetWindowPos(window, None, 0, 0, int(width) + change, int(height) + change, 0x0002 | 0x0004)
            wait_until(lambda: abs(ui.frame(ui.window())[2] - int(width) - change) < 40)  # noqa: B023
    assert events(records.records_before_key(keyboard)) == pressed(0x41)


# -- the characters of a layout

# the key at the US position, the character of AltGr with it on a German keyboard
ALT_GR = {"q": "@", "e": "€", "7": "{", "8": "[", "9": "]", "0": "}", "-": "\\", "]": "~", "m": "µ", "2": "²"}


@pytest.mark.covers("behavior:pane.typing")
def test_a_program_that_reads_key_records_gets_the_characters_of_alt_gr(records, keyboard):
    with keyboard.layout(GERMAN):
        keyboard.tap(*(f"right-alt+{key}" for key in ALT_GR))
        found = records.records_before_key(keyboard)
    downs = [record for record in found if record.down]
    assert "".join(record.character for record in downs) == "".join(ALT_GR.values()), found
    assert all(record.state & (RIGHT_ALT | LEFT_CTRL) == RIGHT_ALT | LEFT_CTRL for record in downs), found
    assert events(found) == pressed(*(record.code for record in downs)), found


@pytest.mark.covers("behavior:pane.typing")
def test_a_terminal_program_gets_the_characters_of_alt_gr(terminal, keyboard):
    with keyboard.layout(GERMAN):
        keyboard.tap(*(f"right-alt+{key}" for key in ALT_GR), "z", "x")
        terminal.wait_received(b"x")
    assert terminal.received().decode() == "".join(ALT_GR.values()) + "yx"


# what a person presses on a German keyboard, `^` its dead circumflex, and what the program reads
CIRCUMFLEX = "`"
ACCENTS = {
    "letter": ([CIRCUMFLEX, "e", "e"], "êe"),
    "capital": ([CIRCUMFLEX, "shift+a", "a"], "Âa"),
    "space": ([CIRCUMFLEX, "space", "e"], "^e"),
    "two": ([CIRCUMFLEX, CIRCUMFLEX, "e", "e"], "^^ee"),
    "no-combination": ([CIRCUMFLEX, "k", "e"], "^ke"),
    "return": ([CIRCUMFLEX, "return", "e"], "\re"),
    "escape": ([CIRCUMFLEX, "escape", "e"], "\x1be"),
    "tab": ([CIRCUMFLEX, "tab", "e"], "\te"),
    "arrow": ([CIRCUMFLEX, "up", "e"], "\x1b[Ae"),
    "control": ([CIRCUMFLEX, "ctrl+k", "e"], "\x0be"),
    "app-chord": ([CIRCUMFLEX, "ctrl+shift+c", "e"], "e"),
}


@pytest.mark.covers("behavior:pane.typing")
@pytest.mark.parametrize("case", ACCENTS)
def test_an_accent_goes_with_the_next_key_only(terminal, keyboard, case):
    keys, expected = ACCENTS[case]
    with keyboard.layout(GERMAN):
        keyboard.tap(*keys, "x")
        terminal.wait_received(b"x")
        keyboard.tap("e", "return")
        terminal.wait_received(b"\r$")
    assert terminal.received().decode() == expected + "xe\r"


@pytest.mark.covers("behavior:pane.typing")
def test_the_quotes_of_the_us_international_layout_are_accents(terminal, keyboard):
    with keyboard.layout(US_INTERNATIONAL):
        keyboard.tap("'", "e", "e", "`", "a", "shift+'", "u", "shift+`", "n", "shift+6", "o", "'", "c")
        keyboard.tap("'", "space", "'", "t", "right-alt+e", "x")
        terminal.wait_received(b"x")
    assert terminal.received().decode() == "éeàüñôç''téx"


@pytest.mark.covers("behavior:pane.typing", "session.split")
def test_an_accent_before_a_key_that_changes_the_pane_reaches_neither_pane(ctl, ui, terminal, keyboard):
    other = RecordingProgram(ctl, ui)
    assert_ok(ctl.request("session.split", terminal.sid, mode="on"))
    ctl.wait_mounted(terminal.sid, "right")
    assert_ok(ctl.request("session.type", terminal.sid, pane="right", text=other.shell_line))
    other.write("ready")

    def focused(right):
        ctl.wait_tree(lambda tree: find_session(tree, terminal.sid)["splitFocused"] is right)

    with keyboard.layout(GERMAN):
        focused(True)
        keyboard.tap(CIRCUMFLEX, "ctrl+shift+left")
        focused(False)
        keyboard.tap("e", "x")
        terminal.wait_received(b"x")
        keyboard.tap(CIRCUMFLEX, "ctrl+shift+right")
        focused(True)
        keyboard.tap("e", "x")
        other.wait_received(b"x")
    assert (terminal.received(), other.received()) == (b"ex", b"ex")


# -- a question that a paired phone can answer

PHONE = (
    b"restrict,pty ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El "
    b"ngterm-phone:0f2c7a4e-9b1d-4c3a-8e5f-1a2b3c4d5e6f:2026-12-01:Pocket\n"
)
WM_SYSCOMMAND, SC_MONITORPOWER, DISPLAY_OFF = 0x0112, 0xF170, 2


class Agent:
    """An agent's pane on a desktop with a paired phone: the program in it keeps its key records."""

    def __init__(self, launch, ui_for, tmp_path):
        keys = tmp_path / "phones" / ".ssh" / "authorized_keys"
        keys.parent.mkdir(parents=True)
        keys.write_bytes(PHONE)
        self.ctl = launch(ssh_home=keys.parent.parent, settings={"restoreMode": "live"})
        self.ui = ui_for(self.ctl)
        self.ui._activate(self.ui._key_window())
        self.keyboard = WindowsKeyboard(self.ui)
        self.program = KeyRecordProgram(self.ctl)
        self.sid = assert_ok(self.ctl.request("session.new", command=self.program.command))["id"]
        self.ctl.wait_mounted(self.sid, "left")
        self.program.wait_ready()

    def ask(self):
        """The question, which the host holds for the phone once its display is off."""
        surfaces = find_session(self.ctl.tree(), self.sid)["surfaces"]
        (pane,) = [node["paneID"] for node in surfaces if node["kind"] == "left"]
        self.ui.user32.PostMessageW(self.ui._key_window(), WM_SYSCOMMAND, SC_MONITORPOWER, DISPLAY_OFF)

        def held():
            reply = self.ctl.request(
                "ask.agent", self.sid, title="Where?", paneID=pane, timeout=60, defaultButton="send",
                cancelButton="agent",
                buttons=[{"id": "agent", "label": "In Claude"}, {"id": "send", "label": "Send"}])
            assert reply.ok, reply.raw
            return reply.result["id"]

        question = wait_until(held, timeout=20)
        assert self.state(question) == "pending"
        return question

    def state(self, question):
        return assert_ok(self.ctl.request("ask.result", question))["ask"]["result"]

    def wait_back(self, question):
        wait_until(lambda: self.state(question) == "cancelled")


@pytest.fixture
def agent(launch, ui_for, tmp_path):
    agent = Agent(launch, ui_for, tmp_path)
    with agent.keyboard.layout(US):
        yield agent


@pytest.mark.requires("phone-fixture", reason="upstream's release build reads the keys file of the account")
@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "behavior:pane.typing")
def test_the_key_that_gives_a_question_back_reaches_the_agent_in_no_part(agent):
    question = agent.ask()
    with agent.keyboard.held("a"):
        agent.wait_back(question)
        agent.keyboard.repeat("a", 3)
    agent.keyboard.tap("a")
    found = agent.program.records_before_key(agent.keyboard)
    assert events(found) == pressed(VK["a"]), found


@pytest.mark.requires("phone-fixture", reason="upstream's release build reads the keys file of the account")
@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "behavior:pane.typing")
def test_a_key_that_is_down_before_a_question_comes_goes_up_after_its_repeat_gives_it_back(agent):
    with agent.keyboard.held("a"):
        agent.program.wait_records(1)
        question = agent.ask()
        agent.keyboard.repeat("a")
        agent.wait_back(question)
        agent.keyboard.repeat("a", 3)
    found = agent.program.records_before_key(agent.keyboard)
    assert events(found) == pressed(VK["a"]), found


test_the_key_that_gives_a_question_back_reaches_the_agent_in_no_part_below_the_level = ported_ahead(
    test_the_key_that_gives_a_question_back_reaches_the_agent_in_no_part
)
test_a_key_that_is_down_before_a_question_comes_goes_up_after_its_repeat_gives_it_back_below_the_level = ported_ahead(
    test_a_key_that_is_down_before_a_question_comes_goes_up_after_its_repeat_gives_it_back
)


# -- the keypad

KEYPAD = {
    "keypad-8": b"\x1b[A", "keypad-2": b"\x1b[B", "keypad-6": b"\x1b[C", "keypad-4": b"\x1b[D", "keypad-7": b"\x1b[H",
    "keypad-1": b"\x1b[F", "keypad-9": b"\x1b[5~", "keypad-3": b"\x1b[6~", "keypad-0": b"\x1b[2~",
    "keypad-decimal": b"\x1b[3~",
}  # fmt: skip
OPERATORS = {"keypad-add": "+", "keypad-subtract": "-", "keypad-multiply": "*", "keypad-divide": "/"}


@pytest.mark.covers("behavior:pane.typing")
def test_the_keypad_moves_the_cursor_without_num_lock_and_types_digits_with_it(terminal, keyboard):
    keyboard.tap(*KEYPAD, "x")
    terminal.wait_received(b"x")
    assert terminal.received() == b"".join(KEYPAD.values()) + b"x"
    before = len(terminal.received())
    keyboard.num_lock(True)
    keyboard.tap(*KEYPAD, *OPERATORS, "keypad-5", "z")
    terminal.wait_received(b"z")
    assert terminal.received()[before:] == b"826471930.+-*/5z"


@pytest.mark.covers("behavior:pane.typing")
def test_alt_with_an_operator_of_the_keypad_keeps_alt(terminal, keyboard):
    keyboard.tap(*(f"alt+{key}" for key in OPERATORS), "alt+keypad-enter", "x")
    terminal.wait_received(b"x")
    assert terminal.received() == b"\x1b+\x1b-\x1b*\x1b/\x1b\rx"


# -- text that no key typed

TEXT = "plain [1;2_ text: grüße, 你好\n"


@pytest.mark.covers("session.type", "session.paste.text", "behavior:pane.typing")
def test_text_typed_and_pasted_after_a_key_record_stays_as_it_is(ctl, terminal, keyboard):
    keyboard.tap("a", "up")
    terminal.wait_received(rb"\x1b\[A")
    with keyboard.held("b"):
        terminal.wait_received(b"b")
        assert_ok(ctl.request("session.type", terminal.sid, text=TEXT))
        terminal.wait_received(b"\r|\n")
    keyboard.tap("c")
    terminal.wait_received(b"c$")
    assert_ok(ctl.request("session.paste.text", terminal.sid, text="PASTE"))
    keyboard.tap("d")
    terminal.wait_received(b"d$")
    typed = TEXT.replace("\n", "\r")
    assert terminal.received().decode() == f"a\x1b[Ab{typed}cPASTEd"
