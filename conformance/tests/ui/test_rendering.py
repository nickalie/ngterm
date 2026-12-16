"""What the terminal paints, read back from the window's pixels: the procedural sprites, cell styles and underlines,
the cursor's shapes, background images, Kitty graphics, the HUD's braille spinner and a hovered link's underline.

Each frame is the test's own (`agterm_conformance.painted_pane`), and each check is a condition on the painted frame.
The geometry is Ghostty's at the libghostty-vt pin (`src/font/sprite/draw`, `src/renderer/cell.zig`), written as parts
of a cell, so it holds for any font size."""

import base64
import sys
from io import BytesIO

import pytest
from agterm_conformance.drivers.pixels import DARK, LIT, bands, hex_color
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.painted_pane import KEY_AT, KEY_SPAN, KEYS, PaintedPane, at, fill, ground, ink

WHITE, BLACK = (255, 255, 255), (0, 0, 0)
RED, GREEN, BLUE = (255, 0, 0), (0, 255, 0), (0, 0, 255)
# the cells a test reads start here, clear of the frame's key
COL, ROW = 4, 6


@pytest.fixture(autouse=True)
def _platform():
    if sys.platform == "darwin":
        pytest.skip("the pixels are read on Linux and Windows; a macOS runner's screenshot needs a grant")


@pytest.fixture
def pane(ctl, ui):
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        yield PaintedPane(ctl, ui, sid).start()
    finally:
        ctl.request("session.close", sid)


# -- sprites

TOP, BOTTOM = (0, 0, 1, 0.3), (0, 0.7, 1, 1)
LEFT, RIGHT = (0, 0, 0.25, 1), (0.75, 0, 1, 1)
# where a line through the middle of the cell meets each edge
TO_LEFT, TO_RIGHT = (0, 0.3, 0.1, 0.7), (0.9, 0.3, 1, 0.7)
TO_TOP, TO_BOTTOM = (0.25, 0, 0.75, 0.05), (0.25, 0.95, 0.75, 1)
CORNERS = ((0, 0, 0.2, 0.25), (0.8, 0, 1, 0.25), (0, 0.75, 0.2, 1), (0.8, 0.75, 1, 1))
BRAILLE = {
    (column, row): (column / 2, row / 4, (column + 1) / 2, (row + 1) / 4) for column in range(2) for row in range(4)
}
# the dot of each bit of a braille code point
BRAILLE_BITS = ((0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3))


def _braille(char):
    dots = [dot for bit, dot in enumerate(BRAILLE_BITS) if ord(char) & 1 << bit]
    return char, {"has": [BRAILLE[dot] for dot in dots], "dark": [BRAILLE[dot] for dot in BRAILLE if dot not in dots]}


# Per character, the parts of its cell that are: `solid`, every pixel lit; `has`, some pixel lit; `dark`, no pixel lit;
# and `mean`, the cell's mean level.
SPRITES = {
    "box-drawing": [
        ("─", {"has": [TO_LEFT, TO_RIGHT], "dark": [TOP, BOTTOM]}),
        ("│", {"has": [TO_TOP, TO_BOTTOM], "dark": [LEFT, RIGHT]}),
        ("┌", {"has": [TO_RIGHT, TO_BOTTOM], "dark": [TOP, LEFT]}),
        ("┘", {"has": [TO_LEFT, TO_TOP], "dark": [BOTTOM, RIGHT]}),
        ("╬", {"has": [TO_LEFT, TO_RIGHT, TO_TOP, TO_BOTTOM], "dark": CORNERS}),
        ("╱", {"has": [(0.8, 0, 1, 0.2), (0, 0.8, 0.2, 1)], "dark": [(0, 0, 0.4, 0.3), (0.6, 0.7, 1, 1)]}),
    ],
    "blocks": [
        ("▀", {"solid": [(0, 0, 1, 0.45)], "dark": [(0, 0.55, 1, 1)]}),
        ("▄", {"solid": [(0, 0.55, 1, 1)], "dark": [(0, 0, 1, 0.45)]}),
        ("▌", {"solid": [(0, 0, 0.4, 1)], "dark": [(0.6, 0, 1, 1)]}),
        ("▐", {"solid": [(0.6, 0, 1, 1)], "dark": [(0, 0, 0.4, 1)]}),
        ("▁", {"solid": [(0, 0.93, 1, 1)], "dark": [(0, 0, 1, 0.8)]}),
        ("▙", {"solid": [(0, 0, 0.4, 1), (0, 0.55, 1, 1)], "dark": [(0.6, 0, 1, 0.45)]}),
        ("░", {"mean": 0.25}),
        ("▒", {"mean": 0.5}),
        ("▓", {"mean": 0.75}),
    ],
    "braille": [_braille(char) for char in "⠁⠋⡇⢸⣿"],
    "powerline": [
        ("", {"solid": [(0, 0.3, 0.4, 0.7)], "dark": [(0.7, 0, 1, 0.2), (0.7, 0.8, 1, 1)]}),
        ("", {"solid": [(0.6, 0.3, 1, 0.7)], "dark": [(0, 0, 0.3, 0.2), (0, 0.8, 0.3, 1)]}),
        ("", {"solid": [(0, 0.3, 0.5, 0.7)], "dark": [(0.9, 0, 1, 0.05), (0.9, 0.95, 1, 1)]}),
        ("", {"solid": [(0, 0, 0.4, 0.4)], "dark": [(0.6, 0.6, 1, 1)]}),
    ],
    "legacy-computing": [
        ("\U0001fb00", {"solid": [(0, 0, 0.4, 0.3)], "dark": [(0.6, 0, 1, 1), (0, 0.4, 1, 1)]}),
        ("\U0001fb70", {"has": [(0.1, 0.4, 0.3, 0.6)], "dark": [(0.4, 0, 1, 1)]}),
        ("\U0001fb9a", {"has": [(0.4, 0, 0.6, 0.1), (0.4, 0.9, 0.6, 1)],
                        "dark": [(0, 0.4, 0.15, 0.6), (0.85, 0.4, 1, 0.6)]}),
        ("\U0001fbce", {"solid": [(0, 0, 0.55, 1)], "dark": [(0.8, 0, 1, 1)]}),
        ("\U0001cd00", {"solid": [(0, 0.3, 0.4, 0.45)],
                        "dark": [(0, 0, 1, 0.2), (0, 0.55, 1, 1), (0.6, 0, 1, 1)]}),
    ],
}


def _assert_sprite(cell, name, wanted):
    for part in wanted.get("solid", ()):
        assert cell.part(*part).least >= LIT, f"{name}: part {part} has a pixel at {cell.part(*part).least:.2f}"
    for part in wanted.get("has", ()):
        assert cell.part(*part).most >= LIT, f"{name}: part {part} is at most {cell.part(*part).most:.2f}"
    for part in wanted.get("dark", ()):
        assert cell.part(*part).most <= DARK, f"{name}: part {part} has a pixel at {cell.part(*part).most:.2f}"
    if "mean" in wanted:
        # the levels are 1/4 apart, so a third of that tells them from each other
        assert abs(cell.mean - wanted["mean"]) <= 0.08, f"{name}: mean {cell.mean:.2f}, wanted {wanted['mean']}"


@pytest.mark.parametrize("family", SPRITES)
@pytest.mark.covers("session.type")
def test_sprites_light_the_parts_of_their_cells(pane, family):
    samples = SPRITES[family]
    # every other cell, so that a glyph that spills into its neighbor shows there
    columns = [COL + 1 + 2 * index for index in range(len(samples))]
    content = fill(COL, ROW, 2 * len(samples) + 1, 1, BLACK) + ink(WHITE) + ground(BLACK)
    pane.show(content + "".join(at(column, ROW) + char for column, (char, _) in zip(columns, samples)))

    def check(picture):
        for column, (char, wanted) in zip(columns, samples):
            name = f"U+{ord(char):04X}"
            _assert_sprite(picture.ink(pane.grid.box(column, ROW), WHITE, BLACK), name, wanted)
            beside = picture.ink(pane.grid.box(column + 1, ROW), WHITE, BLACK)
            # a diagonal's ends reach out of its cell, as Ghostty's do
            inner = beside.part(0.2, 0, 0.8, 1).most
            assert inner <= DARK, f"{name}: the next cell has a pixel at {inner:.2f}"

    pane.until(f"the {family} sprites", check)


# -- cell styles

RUN = 6


def _underline(style):
    return f"\x1b[4:{style}m\x1b[58:2::255:0:0m"


def _rows_with_ink(cells):
    return bands([row.most for row in _each_row(cells)], LIT / 2)


def _each_row(cells):
    return [cells.part(0, y / cells.height, 1, (y + 1) / cells.height) for y in range(cells.height)]


def _gaps(cells):
    """The runs of pixel columns with no ink between two that have some."""
    inked = bands([column.most for column in _each_column(cells)], LIT / 2)
    return len(inked) - 1


def _each_column(cells):
    return [cells.part(x / cells.width, 0, (x + 1) / cells.width, 1) for x in range(cells.width)]


@pytest.mark.covers("session.type")
def test_each_underline_style_draws_its_own_line(pane):
    styles = {"single": 1, "double": 2, "curly": 3, "dotted": 4, "dashed": 5}
    rows = {name: ROW + 2 * index for index, name in enumerate(styles)}
    content = "".join(
        fill(COL - 1, rows[name], RUN + 2, 2, BLACK) + at(COL, rows[name]) + ground(BLACK) + _underline(style) + " " * RUN
        for name, style in styles.items()
    )
    pane.show(content)

    def check(picture):
        # a line can reach into the row below, as Ghostty's sprites do
        cells = {name: picture.ink(pane.grid.box(COL, row, RUN, 2), RED, BLACK) for name, row in rows.items()}
        for name, row in rows.items():
            assert cells[name].part(0, 0, 1, 0.3).most <= DARK, f"{name}: ink in the upper part of the cell"
            for column in (COL - 1, COL + RUN):
                beside = picture.ink(pane.grid.box(column, row), RED, BLACK)
                # the first or the last column of a smooth curve can bleed one pixel out of its cell
                assert beside.part(0.2, 0, 0.8, 1).most <= DARK, f"{name}: ink outside the run, in column {column}"
        assert len(cells["single"].lines()) == 1, f"single: full lines {cells['single'].lines()}"
        assert len(cells["double"].lines()) == 2, f"double: full lines {cells['double'].lines()}"
        for name in ("curly", "dotted", "dashed"):
            assert not cells[name].lines(), f"{name}: full lines {cells[name].lines()}"
        ((top, bottom),) = cells["single"].lines()
        (curl,) = _rows_with_ink(cells["curly"])
        assert curl[1] - curl[0] > bottom - top, f"curly: {curl} is no higher than the single line {(top, bottom)}"
        assert _gaps(cells["curly"]) == 0, f"curly: {_gaps(cells['curly'])} gaps"
        assert _gaps(cells["dashed"]) >= RUN - 1, f"dashed: {_gaps(cells['dashed'])} gaps"
        assert _gaps(cells["dotted"]) > _gaps(cells["dashed"]), (
            f"dotted: {_gaps(cells['dotted'])} gaps, dashed: {_gaps(cells['dashed'])}")

    pane.until("the underline styles", check)


@pytest.mark.covers("session.type")
def test_styled_text_shows_its_weight_slant_level_and_colors(pane):
    styles = {
        "plain": "", "bold": "\x1b[1m", "italic": "\x1b[3m", "faint": "\x1b[2m", "invisible": "\x1b[8m",
        "strikethrough": "\x1b[9m", "overline": "\x1b[53m",
    }  # fmt: skip
    rows = {name: ROW + index for index, name in enumerate([*styles, "inverse", "palette"])}
    # letters with a straight stem: their tops and bottoms stand in one column unless they slant
    text = "I" * RUN
    content = "".join(
        fill(COL, rows[name], RUN, 1, BLACK) + at(COL, rows[name]) + ink(WHITE) + ground(BLACK) + sgr + text
        for name, sgr in styles.items()
    )
    content += f"{at(COL, rows['inverse'])}\x1b[0m{ink(RED)}{ground(BLUE)}\x1b[7m{' ' * RUN}"
    # two entries of the 256-color cube: 46 is pure green, 21 pure blue
    content += f"{at(COL, rows['palette'])}\x1b[0m\x1b[38;5;21m\x1b[48;5;46m{'▀' * RUN}"
    pane.show(content)

    def check(picture):
        cells = {name: picture.ink(pane.grid.box(COL, rows[name], RUN), WHITE, BLACK) for name in styles}
        plain = cells["plain"]
        assert plain.most >= LIT, f"plain text is at most {plain.most:.2f}"
        assert not plain.lines(), f"plain text has full lines {plain.lines()}"
        assert cells["bold"].mean > plain.mean * 1.1, f"bold covers {cells['bold'].mean:.3f}, plain {plain.mean:.3f}"
        assert cells["invisible"].most <= DARK, f"invisible text shows at {cells['invisible'].most:.2f}"
        # Ghostty's `faint-opacity` is 0.5
        assert abs(cells["faint"].most - 0.5 * plain.most) <= 0.1, (
            f"faint text is at most {cells['faint'].most:.2f}, plain {plain.most:.2f}")
        slant = {name: _slant(picture.ink(pane.grid.box(COL + 1, rows[name]), WHITE, BLACK))
                 for name in ("plain", "italic")}
        assert abs(slant["plain"]) < 0.5 and slant["italic"] >= 1, f"the stems lean by {slant} pixels"
        (strike,) = cells["strikethrough"].lines()
        assert 0.3 * plain.height < strike[0] and strike[1] < 0.8 * plain.height, f"strikethrough at {strike}"
        (over,) = cells["overline"].lines()
        assert over[0] == 0, f"overline at {over}"
        picture.assert_color(pane.grid.box(COL, rows["inverse"], RUN), RED, "an inverse cell's background")
        left, top, right, bottom = pane.grid.box(COL, rows["palette"], RUN)
        middle = (top + bottom) // 2
        picture.assert_color((left, top, right, middle - 1), BLUE, "palette color 21 as the foreground")
        picture.assert_color((left, middle + 2, right, bottom), GREEN, "palette color 46 as the background")

    pane.until("the text styles", check)


def _slant(cell):
    """How many pixels to the right of a letter's lower half its upper half stands."""
    def center(part):
        columns = part.columns()
        total = sum(columns)
        assert total > 0, "no ink in half a letter"
        return sum(index * level for index, level in enumerate(columns)) / total

    (letter,) = bands([row.most for row in _each_row(cell)], LIT / 2)
    middle = (letter[0] + letter[1]) / 2
    return (center(cell.part(0, letter[0] / cell.height, 1, middle / cell.height))
            - center(cell.part(0, middle / cell.height, 1, letter[1] / cell.height)))


# -- the cursor

CURSOR_CONFIG = f"cursor-color = {hex_color(RED)}\ncursor-text = {hex_color(BLUE)}\ncursor-opacity = 1\n"


def _cursor_frame(shape, text=" "):
    """Black cells around the cursor's, which holds `text`."""
    return f"{fill(COL - 2, ROW - 1, 5, 3, BLACK)}{at(COL, ROW)}{ink(WHITE)}{ground(BLACK)}{text}\x1b[{shape} q"


def _cursor_ink(pane, picture):
    """The cursor's cell and, for the bar, which stands on the cell's left edge, one pixel on its left."""
    left, top, right, bottom = pane.grid.box(COL, ROW)
    return picture.ink((left, top, right, bottom), RED, BLACK), picture.ink((left - 1, top, right, bottom), RED, BLACK)


def _assert_block(pane, picture):
    cell, _ = _cursor_ink(pane, picture)
    assert cell.least >= LIT, f"block: a pixel at {cell.least:.2f}"


def _assert_no_cursor(pane, picture):
    _, cell = _cursor_ink(pane, picture)
    assert cell.most <= DARK, f"a cursor pixel at {cell.most:.2f}"


@pytest.mark.covers("session.type", "config.reload")
def test_the_cursor_has_the_shape_its_program_asks_for(ctl, pane):
    with configured(ctl, CURSOR_CONFIG):
        pane.show(_cursor_frame(2), cursor=(COL, ROW))
        pane.until("a block cursor", lambda picture: _assert_block(pane, picture))

        pane.show(_cursor_frame(4), cursor=(COL, ROW))

        def underline(picture):
            left, top, right, bottom = pane.grid.box(COL, ROW, 1, 2)
            cells = picture.ink((left, top, right, bottom), RED, BLACK)
            assert len(cells.lines()) == 1, f"underline: full lines {cells.lines()}"
            assert cells.part(0, 0, 1, 0.35).most <= DARK, "underline: ink in the upper part of the cell"

        pane.until("an underline cursor", underline)

        pane.show(_cursor_frame(6), cursor=(COL, ROW))

        def bar(picture):
            _, cell = _cursor_ink(pane, picture)
            (band,) = bands(cell.columns(), LIT)
            assert band[0] <= 1 and band[1] <= 0.3 * cell.width, f"bar: lit columns {band} of {cell.width}"
            assert cell.part(0.4, 0, 1, 1).most <= DARK, "bar: ink in the right part of the cell"

        pane.until("a bar cursor", bar)

        pane.show(_cursor_frame(2))
        pane.until("a hidden cursor", lambda picture: _assert_no_cursor(pane, picture))


@pytest.mark.covers("session.type", "config.reload")
def test_a_blinking_cursor_goes_and_comes_back(ctl, pane):
    with configured(ctl, CURSOR_CONFIG):
        pane.show(_cursor_frame(1), cursor=(COL, ROW))
        pane.until("the cursor shows", lambda picture: _assert_block(pane, picture))
        pane.until("the cursor blinks off", lambda picture: _assert_no_cursor(pane, picture))
        pane.until("the cursor blinks on", lambda picture: _assert_block(pane, picture))


@pytest.mark.covers("session.split", "session.focus", "config.reload")
def test_the_cursor_of_a_pane_without_the_focus_is_hollow(ctl, pane):
    with configured(ctl, CURSOR_CONFIG):
        assert_ok(ctl.request("session.split", pane.sid, mode="on"))
        ctl.wait_mounted(pane.sid, "left", "right")
        assert_ok(ctl.request("session.focus", pane.sid, pane="left"))
        pane.show(_cursor_frame(2), cursor=(COL, ROW))
        assert_ok(ctl.request("session.focus", pane.sid, pane="right"))

        def hollow(picture):
            # the pane without the focus lies under the mute wash: the black cell beside the cursor tells its colors
            black = picture.color(pane.grid.box(COL - 1, ROW))
            key = picture.color(pane.grid.box(*KEY_AT, *KEY_SPAN))
            level = (key[2] - black[2]) / KEYS[pane.count % len(KEYS)][2]
            red = (round(black[0] + 255 * level), black[1], black[2])
            assert level > 0.3, f"the pane's colors are at {level:.0%}"
            cell = picture.ink(pane.grid.box(COL, ROW), red, black)
            edges = {"top": (0, 0, 1, 0), "bottom": (0, 1, 1, 1), "left": (0, 0, 0, 1), "right": (1, 0, 1, 1)}
            for name, edge in edges.items():
                assert cell.part(*edge).least >= LIT, f"hollow: the {name} edge has a pixel at {cell.part(*edge).least:.2f}"
            assert cell.part(0.3, 0.2, 0.7, 0.8).most <= DARK, "hollow: ink inside the outline"

        pane.until("a hollow cursor", hollow)
        assert_ok(ctl.request("session.focus", pane.sid, pane="left"))
        pane.until("a block cursor with the focus", lambda picture: _assert_block(pane, picture))


@pytest.mark.parametrize("sprite", [False, True], ids=["letter", "sprite"])
@pytest.mark.covers("session.type", "config.reload")
def test_a_block_cursor_shows_the_text_under_it_in_the_cursor_text_color(ctl, pane, sprite):
    with configured(ctl, CURSOR_CONFIG):
        pane.show(_cursor_frame(2, "▄" if sprite else "E"), cursor=(COL, ROW))

        def check(picture):
            box = pane.grid.box(COL, ROW)
            text = picture.ink(box, BLUE, RED)
            low, high = (0.4, 0.6) if sprite else (0.1, 0.6)
            assert text.most >= LIT and text.least <= DARK and low <= text.mean <= high, (
                f"text color from {text.least:.2f} to {text.most:.2f}, mean {text.mean:.2f}")
            assert picture.share(WHITE, box) == 0, "the text keeps its own color"

        pane.until("the text under the cursor", check)


@pytest.mark.covers("session.type", "config.reload")
def test_a_cursor_color_that_follows_the_cell_takes_the_cells_colors(ctl, pane):
    with configured(ctl, "cursor-color = cell-foreground\ncursor-text = cell-background\ncursor-opacity = 1\n"):
        pane.show(f"{at(COL, ROW)}{ink(RED)}{ground(BLUE)}▄\x1b[2 q", cursor=(COL, ROW))

        def check(picture):
            left, top, right, bottom = pane.grid.box(COL, ROW)
            middle = (top + bottom) // 2
            picture.assert_color((left, top, right, middle - 1), RED, "the cursor in the cell's foreground")
            picture.assert_color((left, middle + 2, right, bottom), BLUE, "the text in the cell's background")

        pane.until("the cursor in the cell's colors", check)


# -- the background

def _png(size, *parts):
    """A PNG of `size` painted with (box, color) parts."""
    from PIL import Image

    image = Image.new("RGB", size)
    for box, color in parts:
        image.paste(color, box)
    data = BytesIO()
    image.save(data, format="PNG")
    return data.getvalue()


def _sides(pane, picture):
    """A cell at the pane's left side and one at its right side, both with no text."""
    left = pane.grid.box(COL, ROW)
    return left, (picture.width - 60, left[1], picture.width - 40, left[3])


@pytest.mark.parametrize("opacity", [1.0, 0.5])
@pytest.mark.covers("session.background")
def test_a_background_image_lies_behind_the_cells_until_it_is_cleared(ctl, pane, opacity):
    path = ctl.instance.root / f"halves-{opacity}.png"
    path.write_bytes(_png((64, 64), ((0, 0, 32, 64), RED), ((32, 0, 64, 64), BLUE)))
    pane.show(fill(COL, ROW + 2, RUN, 1, GREEN))
    before = pane.picture()
    plain = before.color(_sides(pane, before)[0])
    assert_ok(ctl.request("session.background", pane.sid, mode="image", path=str(path), fit="stretch", opacity=opacity))

    def drawn(picture):
        for box, color in zip(_sides(pane, picture), (RED, BLUE)):
            mixed = tuple(round(base + (channel - base) * opacity) for base, channel in zip(plain, color))
            picture.assert_color(box, mixed, f"the image's {hex_color(color)} half")
        picture.assert_color(pane.grid.box(COL, ROW + 2, RUN), GREEN, "a cell with its own background")

    pane.until("the background image", drawn)
    assert_ok(ctl.request("session.background", pane.sid, mode="clear"))

    def cleared(picture):
        for box in _sides(pane, picture):
            picture.assert_color(box, plain, "the pane without its image")

    pane.until("the pane without its image", cleared)


@pytest.mark.covers("session.background")
def test_a_background_text_and_a_background_color_show_behind_the_cells(ctl, pane):
    pane.show("")
    assert_ok(ctl.request("session.background", pane.sid, mode="text", text="MMMM", color=hex_color(RED), opacity=1.0))

    def text(picture):
        area = (pane.grid.left, pane.grid.box(0, ROW)[1], picture.width, picture.height)
        share = picture.share(RED, area)
        # letters over the pane's width: more than a stray line, less than a filled box
        assert 0.02 < share < 0.9, f"the text covers {share:.1%} of the pane"

    pane.until("the background text", text)
    color = (32, 64, 160)
    assert_ok(ctl.request("session.background", pane.sid, mode="color", color=hex_color(color)))

    def solid(picture):
        for box in _sides(pane, picture):
            picture.assert_color(box, color, "the background color")

    pane.until("the background color", solid)


# -- Kitty graphics

IMAGE_COLS, IMAGE_ROWS = 8, 4
IMAGE_SIDE = 64


def _kitty(control, data=b""):
    return f"\x1b_G{control},q=2;{base64.b64encode(data).decode()}\x1b\\"


def _quarters(*colors):
    half = IMAGE_SIDE // 2
    corners = ((0, 0), (half, 0), (0, half), (half, half))
    return _png((IMAGE_SIDE, IMAGE_SIDE), *(((x, y, x + half, y + half), color) for (x, y), color in zip(corners, colors)))


def _plain(color):
    return _png((IMAGE_SIDE, IMAGE_SIDE), ((0, 0, IMAGE_SIDE, IMAGE_SIDE), color))


def _place(number, image, z=0):
    """The image drawn over IMAGE_COLS by IMAGE_ROWS cells at (COL, ROW), the cursor left where it is."""
    return f"{at(COL, ROW)}{_kitty(f'a=T,f=100,i={number},c={IMAGE_COLS},r={IMAGE_ROWS},z={z},C=1', image)}"


@pytest.fixture
def kitty(pane):
    if sys.platform == "win32":
        pytest.skip("Windows' pseudoconsole drops a program's Kitty graphics escapes")
    return pane


# four quarters of the image, in cells: their middle columns and rows, clear of the smooth seams between them
QUARTERS = ((0, 0), (IMAGE_COLS // 2 + 1, 0), (0, IMAGE_ROWS // 2 + 1), (IMAGE_COLS // 2 + 1, IMAGE_ROWS // 2 + 1))
QUARTER_SPAN = (IMAGE_COLS // 2 - 1, IMAGE_ROWS // 2 - 1)


def _assert_around_image(pane, picture, plain):
    """The cells around the image show the pane."""
    for what, box in {
        "left of": pane.grid.box(COL - 1, ROW, 1, IMAGE_ROWS), "right of": pane.grid.box(COL + IMAGE_COLS, ROW, 1, IMAGE_ROWS),
        "above": pane.grid.box(COL, ROW - 1, IMAGE_COLS), "below": pane.grid.box(COL, ROW + IMAGE_ROWS, IMAGE_COLS),
    }.items():
        picture.assert_color(box, plain, f"the cells {what} the image")


@pytest.mark.covers("session.type")
def test_a_kitty_image_shows_at_its_cells_and_goes_when_it_is_deleted(kitty):
    kitty.show("")
    plain = kitty.picture().color(kitty.grid.box(COL, ROW))
    colors = (RED, GREEN, BLUE, WHITE)
    kitty.show(_place(7, _quarters(*colors)))

    def drawn(picture):
        for (col, row), color in zip(QUARTERS, colors):
            picture.assert_color(kitty.grid.box(COL + col, ROW + row, *QUARTER_SPAN), color, f"the quarter at {col, row}")
        _assert_around_image(kitty, picture, plain)

    kitty.until("the Kitty image", drawn)
    kitty.show(_kitty("a=d,d=I,i=7"), clear=False)
    kitty.until("the pane without the Kitty image", lambda picture: picture.assert_color(
        kitty.grid.box(COL, ROW, IMAGE_COLS, IMAGE_ROWS), plain, "the deleted image's cells"))


@pytest.mark.covers("session.type")
def test_a_kitty_image_goes_below_or_above_the_text_as_its_z_index_says(kitty):
    text = f"{at(COL, ROW + 1)}{ink(WHITE)}{'▄' * IMAGE_COLS}"
    for z, lower in ((-1, WHITE), (1, RED)):
        kitty.show(text + _place(8, _plain(RED), z))

        def drawn(picture, z=z, lower=lower):
            left, top, right, bottom = kitty.grid.box(COL, ROW + 1, IMAGE_COLS)
            middle = (top + bottom) // 2
            picture.assert_color((left, top, right, middle - 1), RED, f"the image with z={z} beside the text")
            picture.assert_color((left, middle + 2, right, bottom), lower, f"the text's cells with z={z}")

        kitty.until(f"the image with z={z}", drawn)


@pytest.mark.covers("session.type")
def test_a_kitty_animation_shows_its_frames_in_turn(kitty):
    # no output follows the start: the terminal itself draws each next frame, 0.7 s after the last
    kitty.show(
        _place(9, _plain(RED)) + _kitty("a=f,i=9,f=100,z=700", _plain(GREEN)) + _kitty("a=a,i=9,r=1,z=700")
        + _kitty("a=a,i=9,s=3,v=1")
    )
    for turn, color in enumerate((RED, GREEN, RED, GREEN)):
        kitty.until(f"frame {turn + 1} of the animation", lambda picture, color=color: picture.assert_color(
            kitty.grid.box(COL, ROW, IMAGE_COLS, IMAGE_ROWS), color, "the animation's cells"))


# -- the HUD's spinner

SPINNER = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"


@pytest.mark.covers("session.hud.open", "session.hud.close")
def test_the_braille_spinner_paints_one_frame_after_another(ctl, pane):
    pane.show("")
    # full blocks, which show where the panel's cells are; the spinner's cell is two to their left
    message = "█" * RUN
    assert_ok(ctl.request("session.hud.open", pane.sid, message=message, spinner="braille", position="center",
                          color=hex_color(BLACK), textColor=hex_color(RED), frame=False))
    seen = set()

    def spins(picture):
        found = picture.bounds(RED)
        assert found is not None, "no pixel of the panel's text color"
        _, _, right, bottom = found
        width, height = pane.grid.cell_width, pane.grid.cell_height
        blocks = (right - RUN * width, bottom - height, right, bottom)
        picture.assert_color(blocks, RED, "the panel's message")
        left = blocks[0] - 2 * width
        cell = picture.ink((left, blocks[1], left + width, bottom), RED, BLACK)
        dots = sum(1 << bit for bit, dot in enumerate(BRAILLE_BITS) if cell.part(*BRAILLE[dot]).most >= LIT)
        shown = chr(0x2800 + dots)
        assert shown in SPINNER, f"the spinner's cell shows {shown!r}, which is none of its frames"
        seen.add(shown)
        assert len(seen) >= 3, f"frames seen: {sorted(seen)}"

    try:
        pane.until("three frames of the spinner", spins)
    finally:
        ctl.request("session.hud.close", pane.sid)


# -- links

@pytest.mark.covers("session.type", "tree")
def test_an_osc8_link_is_underlined_under_the_pointer_and_a_click_opens_it(ctl, ui, pane):
    """The link modifier over the link underlines all of it and nothing beside it, and the click goes through the link
    policy, which selects the session of a session link."""
    target = assert_ok(ctl.request("session.new", noSelect=True))["id"]
    link = f"\x1b]8;;ngterm://session/{target}\x1b\\{'H' * RUN}\x1b]8;;\x1b\\"
    try:
        pane.show(f"{fill(COL - 2, ROW, RUN + 4, 2, BLACK)}{at(COL - 2, ROW)}{ink(WHITE)}{ground(BLACK)}HH{link}HH")

        def underlined(picture, wanted):
            lines = picture.ink(pane.grid.box(COL, ROW, RUN), WHITE, BLACK).lines()
            assert len(lines) == wanted, f"full lines under the link: {lines}"
            for column in (COL - 2, COL + RUN):
                lines = picture.ink(pane.grid.box(column, ROW, 2), WHITE, BLACK).lines()
                assert not lines, f"full lines beside the link: {lines}"

        pane.until("the link at rest", lambda picture: underlined(picture, 0))
        pane.pointer(COL + RUN + 6, ROW + 4)
        with ui.holding("ctrl"):
            pane.pointer(COL + 2, ROW)
            pane.until("the link under the pointer", lambda picture: underlined(picture, 1))
            pane.pointer(COL + RUN + 6, ROW + 4)
            pane.until("the link after the pointer left", lambda picture: underlined(picture, 0))
            pane.pointer(COL + 2, ROW)
            pane.until("the link under the pointer again", lambda picture: underlined(picture, 1))
            left, top, right, bottom = pane.grid.box(COL + 2, ROW)
            window = ui.window()
            _, _, width, height = ui.frame(window)
            ui.mouse_click(window, offset=((left + right) / 2 / width, (top + bottom) / 2 / height))
        ctl.wait_tree(lambda tree: find_session(tree, target).get("active") is True)
    finally:
        ctl.request("session.close", target)
