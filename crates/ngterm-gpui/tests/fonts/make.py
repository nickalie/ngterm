"""Writes the fonts of the emoji tests (src/terminal/font/tests/emoji.rs): boxes, two text fonts and one color font.

Usage: uv run --with fonttools==4.60.1 crates/ngterm-gpui/tests/fonts/make.py
"""

from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

HERE = Path(__file__).parent
CHECK_MARK = 0x2714
EMOJI = [0x31, 0x20E3, 0x270C, 0x2764, 0x1F3FB, 0x1F590]


def box(width):
    pen = TTGlyphPen(None)
    pen.moveTo((50, 0))
    pen.lineTo((50, 700))
    pen.lineTo((width - 50, 700))
    pen.lineTo((width - 50, 0))
    pen.closePath()
    return pen.glyph()


def build(file, family, postscript, codepoints, color):
    cmap = {codepoint: f"u{codepoint:04X}" for codepoint in codepoints}
    layers = [f"{name}.layer" for name in cmap.values()] if color else []
    # the space is glyph 3, as in Noto Color Emoji: GPUI drops that glyph of an emoji font
    order = [".notdef", "null", "tab", "space", *cmap.values(), *layers]
    font = FontBuilder(1000, isTTF=True)
    font.font.recalcTimestamp = False
    font.setupHead(unitsPerEm=1000, created=0, modified=0)
    font.setupGlyphOrder(order)
    font.setupCharacterMap({0x20: "space", **cmap})
    font.setupGlyf({name: TTGlyphPen(None).glyph() if name == "space" else box(1000) for name in order})
    font.setupHorizontalMetrics({name: (1000, 0 if name == "space" else 50) for name in order})
    font.setupHorizontalHeader(ascent=800, descent=-200)
    font.setupNameTable({"familyName": family, "styleName": "Regular", "psName": postscript})
    font.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
    font.setupPost()
    if color:
        font.setupCOLR({name: [(f"{name}.layer", 0)] for name in cmap.values()})
        font.setupCPAL([[(1.0, 0.0, 0.0, 1.0)]])
    font.save(HERE / file)


# the families are ones cosmic-text falls back to by name on Linux, the text one before the color one
build("text.ttf", "Noto Sans Symbols2", "NotoSansSymbols2-Regular", [ord("m"), CHECK_MARK, *EMOJI], color=False)
build("other-text.ttf", "Emoji Test Text", "EmojiTestText-Regular", [ord("m"), CHECK_MARK, *EMOJI], color=False)
build("color.ttf", "Noto Color Emoji", "NotoColorEmoji", EMOJI, color=True)
