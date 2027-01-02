"""Probe only: what a repaint of the pseudoconsole leaves of text and images that `print` wrote."""
import sys

import pytest
from agterm_conformance.live_client import print_output
from agterm_conformance.match import assert_ok
from agterm_conformance.recording_program import RecordingProgram

sys.path.insert(0, __file__.rpartition("\\")[0])
import test_live_images as base
import time

ui_for = base.ui_for


@pytest.mark.parametrize("how", ["printed", "beside"])
def test_probe(launch, ui_for, how):
    ctl = launch(settings={"restoreMode": "live"})
    program = RecordingProgram(ctl, None)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    base._wait_live(ctl, sid)
    program.write("started\r\n\r\n\r\n\r\n\r\n\r\nunder" if how == "beside" else "started")
    ctl.wait_text(sid, "started")
    endpoint, daemon = base._daemon(ctl, sid)
    image = base._image(base.PAST, 1).rstrip("\r\n")
    data = f"\x1b7\x1b[2;1H{image}\x1b8" if how == "beside" else f"\x1b[H\x1b[2J{image}\r\nprinted"
    print_output(ctl.instance, endpoint, daemon, data.encode())

    def look(step):
        time.sleep(3)
        print(f"PROBE {how} {step}: {base._look(ui_for(ctl))}", file=sys.__stdout__, flush=True)

    look("drawn")
    ctl = base._relaunch(launch, ctl, sid)
    look("after the relaunch")
    ctl = base._relaunch(launch, ctl, sid)
    look("after a second relaunch")
    assert_ok(ctl.request("window.resize", width=900, height=600))
    look("after a resize")
    ctl = base._relaunch(launch, ctl, sid)
    look("after a relaunch at that size")
