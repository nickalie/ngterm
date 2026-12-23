"""The program that keeps what a terminal gives it (agterm_conformance/recording_program.py), on a pty of its own."""

import os
import shlex
import sys
import time
from types import SimpleNamespace

import pytest
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_until

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the test gives the program a POSIX pty")


@pytest.fixture
def running(tmp_path):
    from agterm_conformance.pty_process import PtyProcess

    ui = SimpleNamespace(press=lambda key: terminal.send(key.encode()))
    program = RecordingProgram(SimpleNamespace(instance=SimpleNamespace(root=tmp_path)), ui, timeout=10)
    terminal = PtyProcess(shlex.split(program.command), os.environ)
    yield program, terminal
    terminal.stop()


def test_it_writes_each_piece_in_order_and_keeps_its_input_byte_for_byte(running):
    program, terminal = running
    program.write("\x1b[?2004hfirst ")
    program.write("second")
    wait_until(lambda: terminal.output() == "\x1b[?2004hfirst second")
    terminal.send("a\x03\r\n\x1b[200~ü\x1b[201~".encode())
    assert program.wait_received(rb"\x1b\[200~(.*)\x1b\[201~")[1] == "ü".encode()
    assert program.received_before_key("x") == "a\x03\r\n\x1b[200~ü\x1b[201~".encode()
    assert terminal.output() == "\x1b[?2004hfirst second", "the terminal echoed the input"


def test_it_repeats_a_piece_until_the_next_one(running):
    program, terminal = running
    program.repeat("again ")
    wait_until(lambda: terminal.output().count("again ") >= 3)
    program.write("last")
    wait_until(lambda: terminal.output().endswith("last"))
    time.sleep(0.5)
    assert terminal.output().endswith("last")


def test_the_typed_line_names_windows_paths_with_forward_slashes(tmp_path, monkeypatch):
    monkeypatch.setattr(sys, "executable", r"C:\Python\python.exe")
    program = RecordingProgram(SimpleNamespace(instance=SimpleNamespace(root=tmp_path)), None)
    assert program.shell_line.startswith("C:/Python/python.exe -I ")


def test_a_command_line_that_a_shell_would_split_is_refused(tmp_path):
    spaced = tmp_path / "a b"
    spaced.mkdir()
    with pytest.raises(ValueError, match="none may hold a space"):
        RecordingProgram(SimpleNamespace(instance=SimpleNamespace(root=spaced)), None)
