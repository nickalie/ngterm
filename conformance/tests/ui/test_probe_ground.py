"""Probe only: does a copy of the screen show a part of an image, and for how long?"""
import importlib.util, json, os, subprocess, sys, time
from pathlib import Path
import pytest
from PIL import ImageGrab
from agterm_conformance.drivers.pixels import Picture
from agterm_conformance.painted_pane import KEYS
from agterm_conformance.wait import wait_until
spec = importlib.util.spec_from_file_location("live_images", Path(__file__).with_name("test_live_images.py"))
live = importlib.util.module_from_spec(spec); spec.loader.exec_module(live)
OUT, LIMIT = Path(os.environ["PARTS_OUT"]), float(os.environ.get("PARTS_SECONDS", "420"))

def test_ground(launch, ui_for):
    """One short sequence gives all cells another ground: no image, no texture, one frame."""
    ctl, program, sid = live._start(launch)
    ui = ui_for(ctl); ui.move(ui.window())
    ground = lambda c: program.write("\x1b[?25l\x1b[48;2;{};{};{}m\x1b[2J".format(*c))
    ground(KEYS[0])
    box = wait_until(lambda: Picture.of_window(ui).solid(KEYS[0]), 30)
    x, y, _, _ = ui.frame(ui.window())
    left, top, right, bottom = (box[0] + box[2]) // 2, box[1], (box[0] + box[2]) // 2 + 60, box[3]
    area = (round(x + left), round(y + top), round(x + right), round(y + bottom))
    options = {} if sys.platform == "win32" else {"xdisplay": ui.instance.ui.display}
    def bands():
        picture = Picture(ImageGrab.grab(area, **options))
        rows = [picture.image.crop((0, r, picture.width, r + 1)) for r in range(picture.height)]
        names = []
        for row in rows:
            p = Picture(row); hit = [i for i, c in enumerate(KEYS) if p.share(c, (0, 0, p.width, 1)) == 1.0]
            names.append(hit[0] if hit else -1)
        out = []
        for r, n in enumerate(names):
            if not out or out[-1][0] != n: out.append([n, r])
        return out
    from threading import Thread
    counts, stop = [0], []
    def change():
        while not stop:
            counts[0] += 1; ground(KEYS[counts[0] % 3])
    thread = Thread(target=change); thread.start()
    copies = 0; mixed = []; after = {}; last = None
    end = time.monotonic() + LIMIT
    while time.monotonic() < end:
        seen = bands(); copies += 1
        if last and len(last) > 1: after[len(seen)] = after.get(len(seen), 0) + 1
        if len(seen) > 1: mixed.append([counts[0] % 3, seen])
        last = seen
    stop.append(1); thread.join(); changes = counts[0]
    found = dict(height=bottom - top, changes=changes, copies=copies, mixed=len(mixed), after_mixed=after, examples=mixed[:25])
    print("PARTS", json.dumps(found)); (OUT / "ground.json").write_text(json.dumps(found))
