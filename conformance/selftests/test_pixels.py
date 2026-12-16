"""The pixel helper on pictures drawn here, and the pane that paints a test's frames on a fake instance."""

from types import SimpleNamespace

import pytest
from agterm_conformance import painted_pane
from agterm_conformance.drivers.pixels import Grid, Picture, bands
from agterm_conformance.painted_pane import KEY_AT, KEY_SPAN, KEYS, PaintedPane
from agterm_conformance.wait import WaitTimeout
from PIL import Image

RED, GREEN, WHITE, BLACK = (255, 0, 0), (0, 255, 0), (255, 255, 255), (0, 0, 0)
KEY = KEYS[0]


def picture(*parts, size=(100, 60), base=BLACK):
    image = Image.new("RGB", size, base)
    for box, color in parts:
        image.paste(color, box)
    return Picture(image)


def test_bounds_and_share_take_a_color_the_renderer_rounded_and_no_other():
    shot = picture(((10, 5, 30, 15), (250, 3, 4)), ((50, 5, 60, 15), (200, 0, 0)))
    assert shot.bounds(RED) == (10, 5, 30, 15)
    assert shot.bounds(RED, (20, 0, 100, 60)) == (20, 5, 30, 15)
    assert shot.bounds(GREEN) is None
    assert shot.share(RED, (0, 5, 40, 15)) == pytest.approx(0.5)
    assert shot.color((50, 5, 60, 15)) == (200, 0, 0)


def test_a_box_outside_the_window_is_an_assertion_that_names_it():
    with pytest.raises(AssertionError, match="not inside the 100x60 window"):
        picture().share(RED, (90, 0, 110, 10))


def test_assert_color_names_the_share_and_the_mean():
    with pytest.raises(AssertionError, match=r"the image: 50% of box .* is #ff0000, its mean is #808000"):
        picture(((0, 0, 10, 10), RED), ((10, 0, 20, 10), GREEN)).assert_color((0, 0, 20, 10), RED, "the image")


def test_ink_reads_the_level_between_the_ground_and_the_color():
    shot = picture(((0, 0, 5, 10), WHITE), ((5, 0, 10, 10), (128, 128, 128)))
    cell = shot.ink((0, 0, 10, 10), WHITE, BLACK)
    assert (cell.most, cell.least) == (1.0, pytest.approx(0.5, abs=0.01))
    assert cell.mean == pytest.approx(0.75, abs=0.01)
    assert cell.part(0, 0, 0.5, 1).least == 1.0
    assert cell.part(1, 0, 1, 1).most == pytest.approx(0.5, abs=0.01), "an edge is one pixel wide"
    assert cell.columns()[:5] == [1.0] * 5
    inverse = shot.ink((0, 0, 10, 10), BLACK, WHITE)
    assert inverse.part(0, 0, 0.5, 1).most == 0.0
    with pytest.raises(AssertionError, match="both #ff0000"):
        shot.ink((0, 0, 10, 10), RED, RED)


def test_lines_are_the_rows_lit_from_edge_to_edge():
    shot = picture(((0, 2, 10, 4), WHITE), ((0, 6, 9, 8), WHITE), ((0, 9, 10, 10), WHITE))
    assert shot.ink((0, 0, 10, 10), WHITE, BLACK).lines() == [(2, 4), (9, 10)]


def test_bands_are_the_runs_at_or_over_the_level():
    assert bands([1, 1, 0, 0.5, 1], 0.5) == [(0, 2), (3, 5)]
    assert bands([], 0.5) == []


def test_the_grid_comes_from_a_whole_key():
    left, top = 7, 3
    key = (left + 2 * 4, top + 1 * 8, left + 10 * 4, top + 3 * 8)
    grid = Grid.from_key(picture((key, KEY)), KEY, at=(2, 1), span=(8, 2))
    assert grid == Grid(left, top, 4, 8)
    assert grid.box(3, 2, 2, 1) == (19, 19, 27, 27)


def test_a_stray_pixel_of_the_keys_color_is_no_part_of_the_key():
    key = (10, 10, 42, 26)
    strays = [((60, 40, 62, 48), KEY), ((5, 50, 25, 54), KEY)]
    assert Grid.from_key(picture((key, KEY), *strays), KEY, at=(2, 1), span=(8, 2)) == Grid(2, 2, 4, 8)


@pytest.mark.parametrize("parts, message", [
    ([], "the frame is not on the screen"),
    ([((10, 10, 42, 26), KEY), ((20, 12, 22, 14), BLACK)], "not a whole 8x2 cell rectangle"),
    ([((10, 10, 41, 26), KEY)], "not a whole 8x2 cell rectangle"),
], ids=["missing", "part-painted", "cut"])  # fmt: skip
def test_a_frame_that_is_not_there_yet_is_an_assertion(parts, message):
    with pytest.raises(AssertionError, match=message):
        Grid.from_key(picture(*parts), KEY, at=(2, 1), span=(8, 2))


class FakeScreen:
    """A display that shows the key of the frame `painted` names, 4x8 cells from (20, 10), the window's corner."""

    def __init__(self, root, paints=True):
        self.root, self.paints = root, paints
        self.typed = []
        self.instance = SimpleNamespace(root=root)
        self.moves = []

    def wait_mounted(self, *panes):
        pass

    def request(self, command, target, **args):
        self.typed.append((command, target, args["text"]))
        return SimpleNamespace(ok=True, result={}, error=None, raw="")

    def window(self):
        return "window"

    def frame(self, _):
        return 20, 10, 100, 60

    def move(self, target, offset=(0.5, 0.5)):
        self.moves.append(offset)

    def frames(self):
        return sorted(path for path in self.root.glob("painted-*-*") if path.suffix == "")

    def image(self):
        image = Image.new("RGB", (140, 90), BLACK)
        if self.paints and self.frames():
            column, row = KEY_AT
            left, top = 20 + column * 4, 10 + row * 8
            key = KEYS[len(self.frames()) % len(KEYS)]
            image.paste(key, (left, top, left + KEY_SPAN[0] * 4, top + KEY_SPAN[1] * 8))
        return image


def test_each_frame_is_whole_and_ends_with_a_key_of_its_own(tmp_path):
    screen = FakeScreen(tmp_path)
    pane = PaintedPane(screen, screen, "s1", timeout=0.2).start()
    (typed,) = screen.typed
    assert typed[:2] == ("session.type", "s1") and typed[2].startswith("sh '") and typed[2].endswith("'\n")
    assert pane.show("first") == Grid(0, 0, 4, 8)
    pane.show("second", cursor=(3, 2), clear=False)
    first, second = (path.read_text() for path in screen.frames())
    assert "\x1b[2J" in first and first.index("first") < first.index("\x1b[48;2;") and "\x1b[?25h" not in first
    assert "\x1b[2J" not in second and second.endswith("\x1b[3;4H\x1b[?25h")
    colors = ["\x1b[48;2;{};{};{}m".format(*KEYS[index]) for index in (1, 2)]
    assert colors[0] in first and colors[1] in second
    assert not list(tmp_path.glob("*.part"))


def test_a_frame_that_is_never_painted_fails_and_says_so(tmp_path):
    screen = FakeScreen(tmp_path, paints=False)
    with pytest.raises(WaitTimeout, match="the frame is not on the screen: no pixel of its key"):
        PaintedPane(screen, screen, "s1", timeout=0.1).show("text")


def test_a_check_that_never_holds_names_itself_and_its_last_reading(tmp_path):
    screen = FakeScreen(tmp_path)
    pane = PaintedPane(screen, screen, "s1", timeout=0.1)
    pane.show("")
    with pytest.raises(WaitTimeout, match=r"pixels: the green cell did not hold .* the cell: 0% of box"):
        pane.until("the green cell", lambda shot: shot.assert_color(pane.grid.box(1, 4), GREEN, "the cell"))


def test_the_pointer_goes_to_the_middle_of_a_cell(tmp_path):
    screen = FakeScreen(tmp_path)
    pane = PaintedPane(screen, screen, "s1", timeout=0.2).start()
    pane.show("")
    pane.pointer(5, 3)
    raised, moved = screen.moves
    assert raised == (0.5, 0.5), "the start raises the window"
    assert moved == (22 / 100, 28 / 60)


def test_a_fill_covers_its_rows_with_the_color():
    assert painted_pane.fill(1, 2, 3, 2, RED) == (
        "\x1b[0m\x1b[3;2H\x1b[48;2;255;0;0m   \x1b[4;2H\x1b[48;2;255;0;0m   \x1b[0m")
