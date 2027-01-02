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

@pytest.mark.parametrize("load", [0, 1], ids=["idle", "loaded"])
def test_parts(launch, ui_for, load):
    ctl, program, sid = live._start(launch)
    ui = ui_for(ctl); ui.move(ui.window())
    noise = [live._noise(color, 1000) for color in KEYS]
    draw = lambda: program.write("".join(live._image(c, n, 1000, p) for n, (c, p) in enumerate(zip(KEYS, noise), 1)))
    draw()
    whole = {}
    def all_shown():
        picture = Picture.of_window(ui)
        boxes = [picture.solid(c) for c in KEYS]
        assert all(boxes) and len({b[3] - b[1] for b in boxes}) == 1
        whole["boxes"] = boxes; return True
    wait_until(all_shown, 30)
    x, y, _, _ = ui.frame(ui.window())
    l, t, r, b = whole["boxes"][0][0], whole["boxes"][0][1], whole["boxes"][0][2], whole["boxes"][2][3]
    area = (round(x + l + 80), round(y + t), round(x + l + 100), round(y + b))
    options = {} if sys.platform == "win32" else {"xdisplay": ui.instance.ui.display}
    full = whole["boxes"][0][3] - whole["boxes"][0][1]
    heights = lambda: tuple((s[3] - s[1]) if (s := Picture(ImageGrab.grab(area, **options)).solid(c)) else 0 for c in KEYS)
    busy = [subprocess.Popen([sys.executable, "-c", "while 1: pass"]) for _ in range((os.cpu_count() or 1) if load else 0)]
    copies = shown = 0; partial = []
    try:
        end = time.monotonic() + LIMIT
        while time.monotonic() < end:
            program.write("\x1b_Ga=d,d=A,q=2\x1b\\\x1b[2J\x1b[H")
            wait_until(lambda: heights() == (0, 0, 0), 30)
            draw(); shown += 1
            run, limit = [], time.monotonic() + 30
            while time.monotonic() < limit:
                now = time.monotonic(); seen = heights(); copies += 1
                if not run or run[-1][1] != seen: run.append((round(now, 4), seen))
                if seen == (full,) * 3: break
            if any(h not in (0, full) for _, s in run for h in s):
                partial.append([(round(at - run[0][0], 4), s) for at, s in run])
    finally:
        for p in busy: p.kill(); p.wait()
    found = dict(load=bool(busy), full=full, shown=shown, copies=copies, partial=len(partial), runs=partial[:12])
    print("PARTS", json.dumps(found)); (OUT / f"parts-{load}.json").write_text(json.dumps(found))
