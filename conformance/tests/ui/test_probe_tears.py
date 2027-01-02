"""Probe only: how often one read of the window mixes two frames."""
import json, os, sys, time
from pathlib import Path
import pytest
from agterm_conformance.drivers.pixels import Picture
from agterm_conformance.painted_pane import KEYS
from agterm_conformance.wait import wait_until
import importlib.util
spec = importlib.util.spec_from_file_location("live_images", Path(__file__).with_name("test_live_images.py"))
live = importlib.util.module_from_spec(spec); spec.loader.exec_module(live)
OUT = Path(os.environ["TEARS_OUT"])

@pytest.fixture
def front(ui_for):
    def get(ctl):
        ui = ui_for(ctl); ui.move(ui.window()); return ui
    return get

def test_cursor(launch, front):
    """The program moves `mark` and the cursor behind it from row to row. One frame always has both together."""
    ctl, program, sid = live._start(launch)
    ui = front(ctl)
    from threading import Thread
    steps = "".join(f"\x1b[2J\x1b[{1 + n % 20};1H{'m' * (1 + n % 7)}" for n in range(4))
    stop = []
    def draw():
        n = 0
        while not stop:
            program.write(f"\x1b[2J\x1b[{1 + n % 20};1H{'m' * (1 + n % 7)}"); n += 1
    thread = Thread(target=draw); thread.start()
    plain = mixed = checked = checked_mixed = 0
    def area():
        return [el for el in ui._all_elements() if el.role == "text-field" and el.name == "Terminal"][0]
    def good(text, caret, _):
        rows = text[:caret].split("\n"); lines = text.split("\n")
        at = next((i for i, row in enumerate(lines) if row.strip()), None)
        return at is None or (len(rows) - 1, len(rows[-1])) == (at, len(lines[at].rstrip()))
    end = time.monotonic() + 40
    examples = []
    while time.monotonic() < end:
        element = area()
        try:
            first = ui._read_text_area(element)
            second = ui._read_text_area(element)
        except Exception as error:
            continue
        plain += 1
        if not good(*first):
            mixed += 1; examples.append([first[0].rstrip()[-30:], first[1]])
        # two equal reads in a row are of one frame
        if first == second:
            checked += 1; checked_mixed += not good(*first)
    stop.append(1); thread.join()
    found = dict(reads=plain, mixed=mixed, equal_pairs=checked, mixed_equal_pairs=checked_mixed, examples=examples[:5])
    print("TEARS cursor", json.dumps(found)); (OUT / "cursor.json").write_text(json.dumps(found))

def test_picture(launch, front):
    """An image of one color comes and goes; the heights that a copy of the screen shows."""
    ctl, program, sid = live._start(launch)
    ui = front(ctl)
    heights, series, end, n = {}, [], time.monotonic() + 45, 0
    pixels = live._noise(KEYS[0], 1000)
    while time.monotonic() < end:
        n += 1
        program.write("\x1b_Ga=d,d=A,q=2\x1b\\\x1b[2J\x1b[H")
        wait_until(lambda: Picture.of_window(ui).solid(KEYS[0]) is None)
        program.write(live._image(KEYS[0], n, 1000, pixels))
        run = []
        until = time.monotonic() + 3
        while time.monotonic() < until:
            picture = Picture.of_window(ui); box = picture.solid(KEYS[0])
            height = box[3] - box[1] if box else 0
            if height and (not run or run[-1][0] != height) and len(series) < 400:
                if height not in heights: picture.image.save(OUT / f"picture-{n}-{height}.png")
            run.append((height, round(time.monotonic(), 3)))
            heights[height] = heights.get(height, 0) + 1
            if len([h for h, _ in run if h]) >= 6: break
        series.append([h for h, _ in run if h])
    found = dict(images=n, heights=heights, series=[s for s in series if len(set(s)) > 1][:20])
    print("TEARS picture", json.dumps(found)); (OUT / "picture.json").write_text(json.dumps(found))
