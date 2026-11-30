"""Typing into the selected pane through the OS's text input, read back from the terminal: its text and its cursor.

Upstream's UI tests type into the focused terminal with `typeText` (`SessionNavUITests`, `ControlSurfaceZoomUITests`
v0.39.1). The pane runs `cat` instead of a login shell (`session.new --command`), so no prompt of unknown length sits
before the typed text: the terminal echoes it from column 0, and the cursor's column (the protocol reports no row)
counts what was typed without wrapping. The pane mounts before its program starts, and the reference's `login` prints
its `Last login` line before running the command, into the middle of anything typed that early: the test first has
`cat` print a line back, the same probe `test_terminal_bindings` uses.

On the Mac, Ghostty's `macos-option-as-alt` decides what Option does. With the option off, Option is a text key: it
types the layout's character. With the option on, Option is Alt: the key goes with ESC before it, which `cat -v` shows
as `^[`. Left unset, the option is on for the U.S. and U.S. International layouts and off for the others (Ghostty's
`KeyboardLayout.detectOptionAsAlt`, which upstream's `ghostty_surface_key_translation_mods` applies). The Option cases
press the U.S. layout's keys (macOS CI's and the test Macs'). Its Option dead keys (e, u, n) compose with the next key,
as posted key codes too (remote desktops, automation tools), and leave no accent for a later key or another session.
Backspace or Escape right after a dead key cancels only its accent: the program gets neither key."""

import contextlib
import ctypes
import os
import re
import sys

import pytest
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_ok
from agterm_conformance.wait import wait_cursor

MAC = pytest.mark.skipif(sys.platform != "darwin", reason="the Mac's Option key")
# the input source ids for which Ghostty's unset `macos-option-as-alt` is on
OPTION_AS_ALT_LAYOUTS = ("com.apple.keylayout.US", "com.apple.keylayout.USInternational")
OPTION_TYPES_TEXT = "macos-option-as-alt = false\n"

# Case, digits and shifted symbols; no Return follows them, so `cat` never prints them back and the echo is their only
# copy in the pane.
FIRST = "Typed"
REST = "-Ab_C:1@2"


@pytest.mark.covers("session.text", "surface.cursor", "behavior:pane.typing")
def test_typed_text_reaches_the_selected_pane_and_moves_its_cursor(ctl, ui):
    sid = assert_ok(ctl.request("session.new", command="cat"))["id"]
    ctl.wait_mounted(sid, "left")
    try:
        assert_ok(ctl.request("session.type", sid, text="cat-reads\n"))
        ctl.wait_text(sid, r"cat-reads[\s\S]*cat-reads", all=True)
        # no target: the active surface, the selected session's focused pane the keys go to
        wait_cursor(ctl, None, 0)
        ui.type_text(FIRST)
        ctl.wait_text(sid, re.escape(FIRST))
        wait_cursor(ctl, None, len(FIRST))
        ui.type_text(REST)
        ctl.wait_text(sid, re.escape(FIRST + REST))
        wait_cursor(ctl, None, len(FIRST + REST))
    finally:
        ctl.request("session.close", sid)


# Text expanders and password managers type text as key events that carry it as a Unicode string on a key that does
# not type it (macOS: key code 0, the A key; Windows: VK_PACKET): letters of other scripts, CJK and an emoji.
UNICODE_TEXT = "über-жук-你好-🙂"


@pytest.mark.covers("session.text", "behavior:pane.typing")
def test_text_typed_as_unicode_key_events_reaches_the_pane_as_typed(ctl, ui):
    sid = assert_ok(ctl.request("session.new", command="cat"))["id"]
    ctl.wait_mounted(sid, "left")
    try:
        assert_ok(ctl.request("session.type", sid, text="cat-reads\n"))
        ctl.wait_text(sid, r"cat-reads[\s\S]*cat-reads", all=True)
        ui.type_text(UNICODE_TEXT)
        ui.press("return")
        # MSYS2's echo writes byte by byte and breaks a split 4-byte character: only cat's copy, after it, is whole
        ctl.wait_text(sid, rf"(?m)^{re.escape(UNICODE_TEXT[:-1])}.*\n{re.escape(UNICODE_TEXT)}$")
    finally:
        ctl.request("session.close", sid)


# A program that turned bracketed paste on (mode 2004, as a shell's line editor does) and prints back, with each control
# character shown as `^X`, what it read before a Return. On Windows it asks the pseudoconsole for the terminal's input
# as it came (ENABLE_VIRTUAL_TERMINAL_INPUT, as a Git Bash program does), so a bracketed paste's marks reach it there
# too. The command line is the probe's words alone, unquoted, as `test_pane_keys`' probe's.
TEXT_PROBE = r"""
import os


def say(text):
    os.write(1, (text + "\r\n").encode())


def shown(text):
    return "".join(f"^{chr(ord(c) ^ 0x40)}" if ord(c) < 0x20 or c == "\x7f" else c for c in text)


if os.name == "nt":
    import ctypes
    from ctypes import wintypes

    kernel32 = ctypes.windll.kernel32
    out, inp = kernel32.GetStdHandle(-11), kernel32.GetStdHandle(-10)
    mode = wintypes.DWORD()
    if kernel32.GetConsoleMode(out, ctypes.byref(mode)):
        kernel32.SetConsoleMode(out, mode.value | 0x1 | 0x4)
    kernel32.SetConsoleMode(inp, 0x200)
    # `say` writes UTF-8 bytes, which the console decodes with its output code page
    kernel32.SetConsoleOutputCP(65001)
    buffer, count = ctypes.create_unicode_buffer(256), wintypes.DWORD()

    def read():
        if not kernel32.ReadConsoleW(inp, buffer, len(buffer), ctypes.byref(count), None):
            return ""
        return buffer[: count.value]
else:
    import tty

    tty.setraw(0)
    pending = b""

    def read():
        global pending
        pending += os.read(0, 256)
        whole = pending.decode("utf-8", "ignore")
        pending = pending[len(whole.encode()):]
        return whole

os.write(1, b"\x1b[?2004h")
say("text-ready")
line = ""
while chunk := read():
    line += chunk
    while "\r" in line:
        typed, line = line.split("\r", 1)
        say(f"typed {shown(typed)}")
"""
TYPED_WORDS = "typed-ж"


@pytest.mark.covers("session.text", "behavior:pane.typing")
def test_typed_text_reaches_a_program_in_bracketed_paste_mode_as_keys(ctl, ui, tmp_path):
    """Text the OS types as Unicode key events (Windows: VK_PACKET, which GPUI gives the terminal as the input
    method's committed text) is typed, not pasted: upstream sends committed text as a key press that carries it, so a
    line editor never gets one bracketed paste per character (`^[[200~t^[[201~`)."""
    probe = tmp_path / "text_probe.py"
    probe.write_text(TEXT_PROBE, encoding="utf-8")
    words = [sys.executable, "-I", os.fspath(probe)]
    if any(" " in word for word in words):
        pytest.fail(f"the probe's words go unquoted to every pane shell, so none may hold a space: {words}")
    sid = assert_ok(ctl.request("session.new", command=" ".join(words)))["id"]
    ctl.wait_mounted(sid, "left")
    try:
        ctl.wait_text(sid, "text-ready")
        ui.type_text(TYPED_WORDS)
        ui.press("return")
        typed = ctl.wait_text(sid, r"(?m)^typed (.*?)\s*$")[1]
        assert typed == TYPED_WORDS, assert_ok(ctl.request("session.text", sid, all=True))["text"]
    finally:
        ctl.request("session.close", sid)


@contextlib.contextmanager
def _reading(ctl, command):
    """A new session that runs `command`, once it has printed a typed line back."""
    sid = assert_ok(ctl.request("session.new", command=command))["id"]
    ctl.wait_mounted(sid, "left")
    try:
        assert_ok(ctl.request("session.type", sid, text="cat-reads\n"))
        ctl.wait_text(sid, r"cat-reads[\s\S]*cat-reads", all=True)
        yield sid
    finally:
        ctl.request("session.close", sid)


@MAC
@pytest.mark.covers("session.text", "config.reload", "behavior:pane.typing")
def test_option_types_the_layouts_character(ctl, ui):
    with configured(ctl, OPTION_TYPES_TEXT), _reading(ctl, "cat") as sid:
        ui.press("alt+s", "alt+g", "alt+p", "alt+shift+a", "return")
        ctl.wait_text(sid, r"ß©πÅ\s+ß©πÅ", all=True)


@MAC
@pytest.mark.covers("session.text", "config.reload", "behavior:pane.typing")
def test_option_dead_keys_compose_with_the_next_key_and_leave_nothing_pending(ctl, ui):
    with configured(ctl, OPTION_TYPES_TEXT):
        with _reading(ctl, "cat") as sid:
            ui.press("alt+e", "e", "alt+u", "u", "alt+n", "n", "alt+u", "a", "1", "alt+e", "space", "2", "return")
            ctl.wait_text(sid, r"éüñä1´2\s+éüñä1´2", all=True)
        with _reading(ctl, "cat") as sid:
            ui.press("3", "alt+u", "u", "alt+s", "return")
            ctl.wait_text(sid, r"\n3üß\s+3üß", all=True)


@MAC
@pytest.mark.covers("session.text", "config.reload", "behavior:pane.typing")
@pytest.mark.upstream_bug(
    "posted-dead-key-lets-backspace-and-escape-through",
    reason="upstream's keyDown (GhosttySurfaceView+Input.swift) holds a key back only while hasMarkedText() "
    "(`composing`, which libghostty's key_encode.zig does not encode), but for a posted Option dead key AppKit's "
    "input context keeps the accent with no marked text: the reference typed `e¨^[u` for x, ⌥e, ⌫, e, ⌥u, ⎋, u "
    "(reference-macos run 44833274949): the Backspace erased the x, and the Escape put the accent and an ESC",
)
def test_backspace_or_escape_after_a_dead_key_cancels_only_its_accent(ctl, ui):
    with configured(ctl, OPTION_TYPES_TEXT), _reading(ctl, "cat -v") as sid:
        ui.press("x", "alt+e", "delete", "e", "alt+u", "escape", "u", "return")
        ctl.wait_text(sid, r"\nxeu\s+xeu", all=True)


@MAC
@pytest.mark.covers("session.text", "config.reload", "behavior:pane.typing")
def test_option_as_alt_sends_escape_before_the_key(ctl, ui):
    with configured(ctl, "macos-option-as-alt = true\n"), _reading(ctl, "cat -v") as sid:
        ui.press("alt+u", "a", "alt+e", "e", "return")
        ctl.wait_text(sid, r"\^\[ua\^\[ee\s+\^\[ua\^\[ee", all=True)


def _keyboard_layout():
    """The input source id of the keyboard layout Ghostty reads: `TISCopyCurrentKeyboardLayoutInputSource`'s."""
    import objc

    carbon = ctypes.CDLL("/System/Library/Frameworks/Carbon.framework/Carbon")
    foundation = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
    carbon.TISCopyCurrentKeyboardLayoutInputSource.restype = ctypes.c_void_p
    carbon.TISGetInputSourceProperty.restype = ctypes.c_void_p
    carbon.TISGetInputSourceProperty.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    foundation.CFRelease.argtypes = [ctypes.c_void_p]
    source = carbon.TISCopyCurrentKeyboardLayoutInputSource()
    assert source, "no current keyboard layout"
    try:
        key = ctypes.c_void_p.in_dll(carbon, "kTISPropertyInputSourceID")
        return str(objc.objc_object(c_void_p=carbon.TISGetInputSourceProperty(source, key)))
    finally:
        foundation.CFRelease(source)


@MAC
@pytest.mark.covers("session.text", "behavior:pane.typing")
def test_option_is_alt_by_default_on_the_us_layouts(ctl, ui):
    layout = _keyboard_layout()
    if layout not in OPTION_AS_ALT_LAYOUTS:
        pytest.skip(f"the keyboard layout {layout} leaves Option a text key by default")
    with _reading(ctl, "cat -v") as sid:
        ui.press("alt+s", "alt+e", "e", "return")
        ctl.wait_text(sid, r"\^\[s\^\[ee\s+\^\[s\^\[ee", all=True)


def _option_echo(ctl, ui):
    """What `cat -v` prints back for Option-s and Option-g, between two marks."""
    with _reading(ctl, "cat -v") as sid:
        ui.type_text("[")
        ui.press("alt+s", "alt+g")
        ui.type_text("]")
        ui.press("return")
        return ctl.wait_text(sid, r"\[(.*)\]\s+\[(.*)\]", all=True).group(2)


@MAC
@pytest.mark.covers("session.text", "config.reload", "behavior:pane.typing")
def test_option_types_the_layouts_text_by_default_on_other_layouts(ctl, ui):
    layout = _keyboard_layout()
    if layout in OPTION_AS_ALT_LAYOUTS:
        pytest.skip(f"the keyboard layout {layout} makes Option Alt by default")
    with configured(ctl, OPTION_TYPES_TEXT):
        text = _option_echo(ctl, ui)
    # `cat -v` shows a 0x9B byte of UTF-8 text (ś is C5 9B) as `M-^[`: only a `^[` without `M-` is an ESC
    assert not re.search(r"(?<!M-)\^\[", text), text
    assert _option_echo(ctl, ui) == text
