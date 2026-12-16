"""Pixels of the app's own window, read back from `Driver.image`: what a user sees, cell by cell.

A test finds its cells through a key: a rectangle of cells in one color that nothing else on the window has
(`Grid.from_key`). The rectangle gives the cell size and the grid's origin in device pixels, so no test holds a font's
metrics. Every check raises an `AssertionError` that names what it saw, so `wait_until` reads it as "not yet".
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from PIL import Image, ImageChops, ImageFilter, ImageStat

Color = tuple[int, int, int]
Box = tuple[int, int, int, int]  # left, top, right, bottom (exclusive)

# Per channel. GPUI takes a color through HSLA floats and the renderers round it, which moves a channel by 1 or 2. The
# tests' colors are 85 or more apart in a channel, so this margin is wide for rounding and cannot confuse two of them.
TOLERANCE = 24
# How much of the way from the ground to the ink a pixel must be to count as lit, or may be to count as dark. The
# pixels between are an edge that the rasterizer smooths.
LIT = 0.8
DARK = 0.15
# The pixels a filter takes off each side of a key, so that a stray pixel of its color is no part of it: the smooth edge
# of a letter between two colors can have any mix of them.
MARGIN = 2


def hex_color(color: Color) -> str:
    return "#{:02x}{:02x}{:02x}".format(*color)


def bands(values: list[float], at_least: float) -> list[tuple[int, int]]:
    """The runs (start, end exclusive) of `values` that are `at_least` or more."""
    runs: list[tuple[int, int]] = []
    start = None
    for index, value in enumerate([*values, -1.0]):
        if value >= at_least and start is None:
            start = index
        elif value < at_least and start is not None:
            runs.append((start, index))
            start = None
    return runs


class Ink:
    """How far each pixel of a box is from the ground color (0.0) to the ink color (1.0)."""

    def __init__(self, levels: Image.Image) -> None:
        self.levels = levels
        self.width, self.height = levels.size

    def part(self, left: float, top: float, right: float, bottom: float) -> Ink:
        """The part between fractions of the box, at least one pixel each way."""
        x, y = min(round(left * self.width), self.width - 1), min(round(top * self.height), self.height - 1)
        return Ink(self.levels.crop((x, y, max(x + 1, round(right * self.width)),
                                     max(y + 1, round(bottom * self.height)))))

    @property
    def least(self) -> float:
        return self.levels.getextrema()[0] / 255

    @property
    def most(self) -> float:
        return self.levels.getextrema()[1] / 255

    @property
    def mean(self) -> float:
        return ImageStat.Stat(self.levels).mean[0] / 255

    def rows(self) -> list[float]:
        """The mean of each pixel row, top to bottom."""
        return [level / 255 for level in self.levels.resize((1, self.height), Image.Resampling.BOX).tobytes()]

    def columns(self) -> list[float]:
        """The mean of each pixel column, left to right."""
        return [level / 255 for level in self.levels.resize((self.width, 1), Image.Resampling.BOX).tobytes()]

    def lines(self) -> list[tuple[int, int]]:
        """The bands of pixel rows that are lit from the left edge to the right edge."""
        full = [self.levels.crop((0, y, self.width, y + 1)).getextrema()[0] / 255 for y in range(self.height)]
        return bands(full, LIT)


class Picture:
    """The window as it is on the screen; boxes are in pixels from the window's top-left corner."""

    def __init__(self, image: Image.Image) -> None:
        self.image = image.convert("RGB")
        self.width, self.height = self.image.size

    @classmethod
    def of_window(cls, ui: Any) -> Picture:
        x, y, width, height = ui.frame(ui.window())
        return cls(ui.image().crop((round(x), round(y), round(x + width), round(y + height))))

    def _crop(self, box: Box) -> Image.Image:
        left, top, right, bottom = box
        assert 0 <= left < right <= self.width and 0 <= top < bottom <= self.height, (
            f"box {box} is not inside the {self.width}x{self.height} window")
        return self.image.crop(box)

    def _mask(self, color: Color, box: Box) -> Image.Image:
        """255 where the pixel has `color`, 0 elsewhere."""
        mask = None
        for channel, target in zip(self._crop(box).split(), color):
            match = channel.point([255 if abs(level - target) <= TOLERANCE else 0 for level in range(256)])
            mask = match if mask is None else ImageChops.darker(mask, match)
        assert mask is not None
        return mask

    def share(self, color: Color, box: Box) -> float:
        """The share of the box's pixels that have `color`."""
        return ImageStat.Stat(self._mask(color, box)).mean[0] / 255

    def bounds(self, color: Color, box: Box | None = None) -> Box | None:
        """The smallest box that holds every pixel of `color`."""
        left, top, right, bottom = box or (0, 0, self.width, self.height)
        found = self._mask(color, (left, top, right, bottom)).getbbox()
        return found and (left + found[0], top + found[1], left + found[2], top + found[3])

    def solid(self, color: Color) -> Box | None:
        """The smallest box that holds every area of `color` at least 2 * MARGIN + 1 pixels wide and high."""
        mask = self._mask(color, (0, 0, self.width, self.height)).filter(ImageFilter.MinFilter(2 * MARGIN + 1))
        found = mask.getbbox()
        if found is None:
            return None
        left, top, right, bottom = found
        return (max(0, left - MARGIN), max(0, top - MARGIN), min(self.width, right + MARGIN),
                min(self.height, bottom + MARGIN))

    def color(self, box: Box) -> Color:
        """The mean color of the box."""
        red, green, blue = ImageStat.Stat(self._crop(box)).mean
        return round(red), round(green), round(blue)

    def ink(self, box: Box, color: Color, ground: Color) -> Ink:
        """How much of `color` each pixel of `box` has over `ground`, read in the channel where the two differ most."""
        channel = max(range(3), key=lambda index: abs(color[index] - ground[index]))
        low, high = ground[channel], color[channel]
        assert low != high, f"ink and ground are both {hex_color(color)}"
        scale = [round(255 * min(1.0, max(0.0, (level - low) / (high - low)))) for level in range(256)]
        return Ink(self._crop(box).split()[channel].point(scale))

    def assert_color(self, box: Box, color: Color, what: str) -> None:
        """Every pixel of the box has `color`."""
        share = self.share(color, box)
        assert share == 1.0, (
            f"{what}: {share:.0%} of box {box} is {hex_color(color)}, its mean is {hex_color(self.color(box))}")


@dataclass(frozen=True)
class Grid:
    """A pane's cells on the window, in pixels."""

    left: int
    top: int
    cell_width: int
    cell_height: int

    @classmethod
    def from_key(cls, picture: Picture, color: Color, at: tuple[int, int], span: tuple[int, int]) -> Grid:
        """The grid whose cells from `at` (column, row), `span` cells (columns, rows) large, are filled with `color`."""
        found = picture.solid(color)
        assert found is not None, f"the frame is not on the screen: no pixel of its key {hex_color(color)}"
        left, top, right, bottom = found
        width, height = right - left, bottom - top
        assert picture.share(color, found) == 1.0 and width % span[0] == 0 and height % span[1] == 0, (
            f"the frame's key {hex_color(color)} is not a whole {span[0]}x{span[1]} cell rectangle: {found}")
        cell_width, cell_height = width // span[0], height // span[1]
        return cls(left - at[0] * cell_width, top - at[1] * cell_height, cell_width, cell_height)

    def box(self, col: int, row: int, cols: int = 1, rows: int = 1) -> Box:
        left, top = self.left + col * self.cell_width, self.top + row * self.cell_height
        return left, top, left + cols * self.cell_width, top + rows * self.cell_height
