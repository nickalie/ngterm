"""A click at the prompt of a real shell (`cursor-click-to-move`): bash, zsh and fish, each with Ghostty's shell
integration. The test types a mark after each click. The command line that the shell then runs shows where its cursor
was. test_prompt_click.py has the bytes that each kind of prompt gets."""

import re
import shutil
import sys

import pytest
from agterm_conformance.command_line import root_reads_no_ghostty_terminfo
from agterm_conformance.drivers.pixels import Grid, Picture
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.other_app import OtherApp
from agterm_conformance.painted_pane import KEY_AT, KEY_SPAN, KEYS, PAINT_TIMEOUT, fill
from agterm_conformance.shell_profiles import SHELL_START
from agterm_conformance.wait import wait_cursor, wait_until

pytestmark = pytest.mark.requires("posix-command-line", reason="the panes run POSIX shells the host installs")

PROMPT = "CLICK> "
# the prompt, and `say`, which writes its words into ~/said
POSIX = f"PS1='{PROMPT}'\nsay() {{ printf %s \"$*\" > ~/said; }}\n"
STARTUP = {
    # a live bash is a login shell, which reads its profile instead
    "bash": {".bashrc": POSIX, ".bash_profile": POSIX},
    "zsh": {".zshrc": POSIX},
    "fish": {
        ".config/fish/config.fish": f"function fish_greeting; end\nfunction fish_prompt; printf '{PROMPT}'; end\n"
        "function say; printf %s \"$argv\" > ~/said; end\n",
    },
}
# the first fish whose prompt takes clicks (`click_events=1`)
FISH = (4, 1)
SHELLS = pytest.mark.parametrize("name", ["bash", "zsh", "fish"])
# one shell that gets arrow keys, and the one that gets the mouse press
EACH_WAY = pytest.mark.parametrize("name", ["bash", "fish"])


@pytest.fixture(autouse=True)
def _platform():
    if sys.platform == "darwin":
        pytest.skip("the cells are found by their pixels; a macOS runner's screenshot needs a grant")


class ShellPane:
    """A pane with a real shell, whose command line is `say ` and the text of the test, on the first row."""

    def __init__(self, launch, ui_for, name, **options):
        path = shutil.which(name, path="/usr/bin:/bin")
        if path is None:
            pytest.skip(f"no {name} on this machine")
        if name == "bash" and root_reads_no_ghostty_terminfo():
            pytest.skip("as root, ncurses ignores TERMINFO and this host has no xterm-ghostty entry for bash")
        self.ctl, self.ui_for = launch(pane_shell=path, **options), ui_for
        home = self.ctl.instance.home
        self.said = home / "said"
        for file, text in STARTUP[name].items():
            (home / file).parent.mkdir(parents=True, exist_ok=True)
            (home / file).write_text(text)
        config = self.ctl.instance.state_dir / "config" / "ghostty.conf"
        config.write_text(f"{config.read_text()}cursor-click-to-move = true\n")
        assert assert_ok(self.ctl.request("config.reload")) == {"count": 0}
        self.sid = assert_ok(self.ctl.request("session.new"))["id"]
        self.shown_in(self.ctl)
        self.wait_prompt()
        if name == "fish":
            self._skip_an_old_fish()
        self._measure()

    def shown_in(self, ctl):
        self.ctl, self.ui = ctl, self.ui_for(ctl)
        ctl.wait_mounted(self.sid, "left")

    def _skip_an_old_fish(self):
        self.type("say $version\n")
        version = self.wait_said()
        if tuple(map(int, re.findall(r"\d+", version)[:2])) < FISH:
            pytest.skip(f"fish {version} takes no clicks at its prompt: that came with 4.1")

    def _measure(self):
        """Finds the cells by a key of one color that the shell prints, and reads how many columns the pane has."""
        key = self.ctl.instance.root / "key"
        key.write_text(f"\x1b[H\x1b[2J{fill(*KEY_AT, *KEY_SPAN, KEYS[0])}\x1b[{KEY_AT[1] + KEY_SPAN[1] + 2};1H")
        self.type(f"cat '{key}'; say $(stty size)\n")
        self.cols = int(self.wait_said().split()[1])
        self.ui.move(self.ui.window())
        self.grid = wait_until(
            lambda: Grid.from_key(Picture.of_window(self.ui), KEYS[0], KEY_AT, KEY_SPAN), PAINT_TIMEOUT)

    def type(self, text, pane="left"):
        assert_ok(self.ctl.request("session.type", self.sid, text=text, pane=pane))

    def shown(self, pane="left"):
        """The screen, with no white space: a row that wraps and a wide character bring their own."""
        return re.sub(r"\s", "", assert_ok(self.ctl.request("session.text", self.sid, pane=pane))["text"])

    def wait_shown(self, text):
        def shows():
            screen = self.shown()
            assert text.replace(" ", "") in screen, screen
            return True

        wait_until(shows)

    def wait_prompt(self, pane="left"):
        """An empty prompt: a key before it can be lost."""
        self.ctl.wait_text(self.sid, rf"(?:^|\n){PROMPT.rstrip()}\s*\Z", timeout=SHELL_START, pane=pane)

    def wait_said(self):
        text = wait_until(lambda: self.said.exists() and self.said.read_text())
        self.said.unlink()
        self.wait_prompt()
        return text

    def clear(self):
        # the word tells the new prompt from the one that is on the screen already
        self.type("clear; say cleared\n")
        self.wait_said()

    def type_words(self, text):
        self.clear()
        self.type(f"say {text}")
        self.wait_shown(f"{PROMPT}say {text}")
        self.wait_cursor_on(text, len(text))

    def runs(self):
        """The words of the command line, which Return runs."""
        self.ui.press("return")
        return self.wait_said()

    def _offset(self, col, row):
        left, top, right, bottom = self.grid.box(col, row)
        _, _, width, height = self.ui.frame(self.ui.window())
        return (left + right) / 2 / width, (top + bottom) / 2 / height

    def click(self, col, row):
        self.ui.mouse_click(self.ui.window(), offset=self._offset(col, row))

    def click_on_from(self, other, text, index):
        """Clicks while the window of the program `other` has the keyboard."""
        # the driver activates the window for a move
        self.ui.move(self.ui.window(), offset=self._offset(*self._cell(text, index)))
        other.take_keyboard()
        wait_until(other.has_keyboard)
        self.ui._press("left")
        self.ui._pointer_button("left", False)

    def _cell(self, text, index):
        """The cell of the character `index` of the words `text`."""
        before = sum(2 if ord(char) > 0x2E80 else 1 for char in f"{PROMPT}say {text[:index]}")
        return before % self.cols, before // self.cols

    def click_on(self, text, index):
        self.click(*self._cell(text, index))

    def wait_cursor_on(self, text, index):
        """The arrow keys of a click count from the cursor, thus the shell must be done with the last key."""
        wait_cursor(self.ctl, f"surface:{self.sid}:left", self._cell(text, index)[0])

    def mark(self, text, index, key):
        """Types `key` where the shell's cursor is, which must be on the character `index` of `text`: the new text."""
        self.ui.press(key)
        marked = text[:index] + key + text[index:]
        self.wait_shown(f"say {marked}")
        self.wait_cursor_on(marked, index + 1)
        return marked


@pytest.mark.covers("session.new", "session.type", "behavior:pane.prompt-click")
@SHELLS
def test_a_click_puts_the_cursor_of_a_real_shell_on_the_clicked_character(launch, ui_for, name):
    shell = ShellPane(launch, ui_for, name)
    # two rows; fish counts the characters before a click, not their cells, thus it gets no wide ones
    text = ("abcdefg" if name == "fish" else "a.漢字.b") + "c" * shell.cols
    shell.type_words(text)
    # from the end to the left, up over the wrap, and down to the right
    for key, index in (("1", len(text) - 4), ("2", 3), ("3", len(text) - 1)):
        shell.click_on(text, index)
        text = shell.mark(text, index, key)
    # after the end of the text
    shell.click(shell.cols - 2, 1)
    text = shell.mark(text, len(text), "4")
    assert shell.runs() == text


@pytest.mark.covers("session.new", "session.type", "behavior:pane.prompt-click")
@SHELLS
def test_a_click_off_the_prompt_leaves_the_cursor_of_a_real_shell(launch, ui_for, name):
    shell = ShellPane(launch, ui_for, name)
    # a program that reads its input gets no key for a click
    read = shell.ctl.instance.root / "read"
    shell.clear()
    shell.type(f"cat > '{read}'\n")
    wait_until(read.exists)
    shell.type("typed")
    shell.wait_shown("typed")
    shell.click(2, 1)
    shell.click(2, 4)
    shell.ui.press("return", "ctrl+d")
    assert wait_until(read.read_text) == "typed\n"
    # the prompt is below that output now
    shell.wait_prompt()
    shell.type("say abcd")
    shell.wait_shown(f"{PROMPT}say abcd")
    shell.ui.press("left", "left")
    shell.wait_cursor_on("abcd", 2)
    shell.click(12, 0)
    shell.mark("abcd", 2, "1")
    assert shell.runs() == "ab1cd"


@pytest.mark.covers("session.split", "behavior:pane.prompt-click", "behavior:pane.typing")
@EACH_WAY
def test_a_click_that_gives_a_split_the_keyboard_leaves_the_cursor_of_a_real_shell(launch, ui_for, name):
    shell = ShellPane(launch, ui_for, name)
    assert_ok(shell.ctl.request("session.split", shell.sid, mode="on"))
    shell.ctl.wait_mounted(shell.sid, "right")
    shell.wait_prompt("right")
    shell.ctl.wait_tree(lambda tree: find_session(tree, shell.sid)["splitFocused"] is True)
    shell.type_words("abcdef")
    shell.click_on("abcdef", 2)
    shell.ctl.wait_tree(lambda tree: find_session(tree, shell.sid)["splitFocused"] is False)
    text = shell.mark("abcdef", 6, "1")
    shell.click_on(text, 2)
    shell.mark(text, 2, "2")
    assert shell.runs() == "ab2cdef1"
    assert shell.shown("right") == PROMPT.rstrip()


@pytest.mark.covers("session.new", "behavior:pane.prompt-click", "behavior:pane.typing")
def test_a_click_that_activates_the_window_leaves_the_cursor_of_a_real_shell(launch, ui_for):
    shell = ShellPane(launch, ui_for, "bash")
    shell.type_words("abcdef")
    with OtherApp(shell.ui) as other:
        shell.click_on_from(other, "abcdef", 2)
        # the key activates the window
        text = shell.mark("abcdef", 6, "1")
    shell.click_on(text, 2)
    shell.mark(text, 2, "2")
    assert shell.runs() == "ab2cdef1"


@pytest.mark.requires("live-any-shell", reason="needs a live session in a shell that the config names")
@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "behavior:pane.prompt-click")
@EACH_WAY
def test_a_live_shell_takes_clicks_again_at_its_next_prompt_after_a_relaunch(launch, ui_for, name):
    shell = ShellPane(launch, ui_for, name, settings={"restoreMode": "live"})
    shell.type_words("abcdef")
    shell.shown_in(launch.relaunch(shell.ctl))
    shell.wait_shown("say abcdef")
    # the first click gives the keyboard if the pane does not have it
    shell.click_on("abcdef", 2)
    shell.click_on("abcdef", 3)
    shell.mark("abcdef", 6, "1")
    assert shell.runs() == "abcdef1"
    shell.type_words("abcdef")
    shell.click_on("abcdef", 2)
    shell.mark("abcdef", 2, "2")
    assert shell.runs() == "ab2cdef"
