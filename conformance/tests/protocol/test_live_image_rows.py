"""The rows below a picture in a Live pane: the session server and the window each have a terminal of their own, and a
program, the window and a later attach must all have the text in the same row."""

import base64
import re
import struct
import sys
import zlib

import pytest
from agterm_conformance.match import assert_ok, find_session

# The size of the picture in cells, below the first row of the screen.
COLUMNS, ROWS = 20, 8
# Draws the picture, asks for the cursor in the row below it, and writes the row that it hears there.
PROGRAM = r"""
import os, sys, time, tty

tty.setraw(0)
with open(sys.argv[1], "rb") as picture:
    os.write(1, b"\x1b[H\x1b[2Jabove\r\n" + picture.read() + b"\r\n\x1b[6n")
report = b""
while not report.endswith(b"R"):
    report += os.read(0, 64)
os.write(1, b"heard-row-" + report[2:-1].split(b";")[0] + b".")
time.sleep(600)
"""


def _png(interlaced=False):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    side = 8
    # the columns and rows of each pass: Adam7's seven for this side
    passes = [(1, 1), (1, 1), (2, 1), (2, 2), (4, 2), (4, 4), (8, 4)] if interlaced else [(side, side)]
    header = struct.pack(">IIBBBBB", side, side, 8, 2, 0, 0, interlaced)
    pixels = zlib.compress(b"".join((b"\0" + b"\x40\x80\xc0" * columns) * rows for columns, rows in passes))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", pixels) + chunk(b"IEND", b"")


def _rows(ctl, sid):
    lines = assert_ok(ctl.request("session.text", sid))["text"].split("\n")
    return [row for row, line in enumerate(lines, 1) if line.startswith(("above", "heard"))]


@pytest.mark.requires("live-any-shell", reason="agterm's session daemon reads no PNG, so its rows change at an attach")
@pytest.mark.requires("posix-command-line", reason="Windows' pseudoconsole drops a program's Kitty graphics escapes")
@pytest.mark.covers("session.text", "behavior:restore.live-session-survives-relaunch")
@pytest.mark.parametrize(
    ("keys", "data"),
    [("f=100", _png()), ("f=100", _png(interlaced=True)), ("f=24,s=1,v=1", b"\x40\x80\xc0")],
    ids=["png", "interlaced-png", "rgb"],
)
def test_the_text_below_a_picture_stays_in_its_row_after_a_relaunch(launch, tmp_path, keys, data):
    picture, program = tmp_path / "picture", tmp_path / "program.py"
    payload = base64.b64encode(data).decode()
    picture.write_text(f"\x1b_Ga=T,q=2,{keys},c={COLUMNS},r={ROWS};{payload}\x1b\\", encoding="ascii")
    program.write_text(PROGRAM, encoding="utf-8")
    ctl = launch(settings={"restoreMode": "live"})
    sid = assert_ok(ctl.request("session.new", command=f"{sys.executable} -I {program} {picture}"))["id"]
    ctl.wait_mounted(sid, "left")
    backed = ctl.vocabulary.backed_key
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(backed) is True)

    below = ROWS + 2
    heard = ctl.wait_text(sid, re.compile(r"heard-row-(\d+)\."))
    assert int(heard[1]) == below, "what the program heard"
    assert _rows(ctl, sid) == [1, below]

    ctl = launch.relaunch(ctl, user_quit=True)
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, r"heard-row-")
    assert _rows(ctl, sid) == [1, below], "after the relaunch"
