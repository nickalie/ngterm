"""The mouse reports that a program reads, for each tracking mode and each format it can ask for (Ghostty's
`input/mouse_encode.zig` at the libghostty-vt pin): where the pointer is, in the cells that the program drew."""

import re
import sys
from itertools import groupby

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.recording_program import RecordingProgram

SGR = "\x1b[?1006h"
PRESS, DRAG, HOVER, WHEEL_UP, WHEEL_DOWN = 0, 32, 35, 64, 65
# cells clear of the key, (column, row) from 0
FROM, TO, AWAY = (6, 8), (12, 10), (20, 9)


@pytest.fixture(autouse=True)
def _platform():
    if sys.platform == "darwin":
        pytest.skip("the cells are found by their pixels; a macOS runner's screenshot needs a grant")


@pytest.fixture
def program(ctl, ui):
    recording = RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new", command=recording.command))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        yield recording
    finally:
        ctl.request("session.close", sid)


def _reports(data):
    """The SGR reports in `data`, which holds nothing else: (code, (column, row) from 0, "press" or "release")."""
    found = re.findall(rb"\x1b\[<(\d+);(\d+);(\d+)([Mm])", data)
    assert re.sub(rb"\x1b\[<\d+;\d+;\d+[Mm]", b"", data) == b"", data
    return [
        (int(code), (int(col) - 1, int(row) - 1), "press" if end == b"M" else "release") for code, col, row, end in found
    ]


# What each mode reports of the same gestures, as (code, the last cell of a run of reports with that code, kind).
CLICK = [(PRESS, FROM, "press"), (PRESS, TO, "release")]
WHEEL = [(WHEEL_UP, AWAY, "press"), (WHEEL_DOWN, AWAY, "press")]
TRACKING = {
    "x10": (9, [(PRESS, FROM, "press")]),
    "normal": (1000, CLICK + WHEEL),
    "button": (1002, [CLICK[0], (DRAG, TO, "press"), CLICK[1], *WHEEL]),
    "any": (
        1003, [(HOVER, FROM, "press"), CLICK[0], (DRAG, TO, "press"), CLICK[1], (HOVER, AWAY, "press"), *WHEEL]
    ),
}


@pytest.mark.covers("session.new", "behavior:pane.mouse-reports")
@pytest.mark.parametrize("mode", TRACKING)
def test_a_program_gets_the_reports_of_its_tracking_mode(ui, program, mode):
    """A move to a cell, a drag to another, a move away, and the wheel both ways."""
    number, expected = TRACKING[mode]
    program.show(f"\x1b[?{number}h{SGR}")
    program.move(*FROM)
    program.drag(FROM, TO)
    program.move(*AWAY)
    ui.wheel(-1)
    ui.wheel(1)
    reports = _reports(program.received_before_key())
    runs = [list(run) for _, run in groupby(reports, key=lambda report: (report[0], report[2]))]
    assert [run[-1] for run in runs] == expected, reports


@pytest.mark.covers("session.new", "behavior:pane.mouse-reports")
def test_a_program_that_turns_the_mouse_off_gets_no_more_reports(ui, program):
    program.show(f"\x1b[?1003h{SGR}")
    program.move(*FROM)
    program.wait_received(rb"\x1b\[<35;%d;%dM" % (FROM[0] + 1, FROM[1] + 1))
    program.show("\x1b[?1003l")
    before = program.received()
    program.drag(FROM, TO)
    ui.wheel(-1)
    assert program.received_before_key() == before


X, Y = FROM[0] + 1, FROM[1] + 1
FORMATS = {
    "x10": ("", b"\x1b[M" + bytes([32, 32 + X, 32 + Y]) + b"\x1b[M" + bytes([35, 32 + X, 32 + Y])),
    "utf8": ("\x1b[?1005h", b"\x1b[M" + bytes([32, 32 + X, 32 + Y]) + b"\x1b[M" + bytes([35, 32 + X, 32 + Y])),
    "sgr": (SGR, b"\x1b[<0;%d;%dM\x1b[<0;%d;%dm" % (X, Y, X, Y)),
    "urxvt": ("\x1b[?1015h", b"\x1b[32;%d;%dM\x1b[35;%d;%dM" % (X, Y, X, Y)),
}


def _click(ui, program):
    ui.mouse_click(ui.window(), offset=program.offset(*FROM))


@pytest.mark.covers("session.new", "behavior:pane.mouse-reports")
@pytest.mark.parametrize("form", FORMATS)
def test_a_click_is_reported_in_the_format_that_the_program_chose(ui, program, form):
    choose, expected = FORMATS[form]
    program.show(f"\x1b[?1000h{choose}")
    _click(ui, program)
    assert program.received_before_key() == expected


@pytest.mark.covers("session.new", "behavior:pane.mouse-reports")
def test_the_pixel_format_reports_the_point_in_the_terminal(ui, program):
    program.show("\x1b[?1000h\x1b[?1016h")
    _click(ui, program)
    reports = re.fullmatch(rb"\x1b\[<0;(\d+);(\d+)M\x1b\[<0;\1;\2m", program.received_before_key())
    assert reports, program.received()
    width, height = program.cell_size
    col, row = FROM
    assert (int(reports[1]) // width, int(reports[2]) // height) == (col, row)
