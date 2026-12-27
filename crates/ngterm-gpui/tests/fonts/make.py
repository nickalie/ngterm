"""Writes the fonts of the emoji tests (src/terminal/font/tests/emoji.rs): boxes, three text fonts and two color fonts.

Usage: uv run --with fonttools==4.60.1 crates/ngterm-gpui/tests/fonts/make.py
"""

from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib.tables.otTables import PaintFormat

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


def build(file, family, postscript, codepoints, colr=None, width=1000, alternate=None):
    cmap = {codepoint: f"u{codepoint:04X}" for codepoint in codepoints}
    layers = [f"{name}.layer" for name in cmap.values()] if colr is not None else []
    alternates = [f"u{alternate:04X}.alt"] if alternate else []
    empty = {"space", *(cmap.values() if colr == 1 else [])}
    # the space is glyph 3, as in Noto Color Emoji: GPUI drops that glyph of an emoji font
    order = [".notdef", "null", "tab", "space", *cmap.values(), *layers, *alternates]
    font = FontBuilder(1000, isTTF=True)
    font.font.recalcTimestamp = False
    font.setupHead(unitsPerEm=1000, created=0, modified=0)
    font.setupGlyphOrder(order)
    font.setupCharacterMap({0x20: "space", **cmap})
    font.setupGlyf({name: TTGlyphPen(None).glyph() if name in empty else box(width) for name in order})
    font.setupHorizontalMetrics({name: (width, 0 if name in empty else 50) for name in order})
    font.setupHorizontalHeader(ascent=800, descent=-200)
    font.setupNameTable({"familyName": family, "styleName": "Regular", "psName": postscript})
    width_class = 5 if width == 1000 else 3
    font.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200, usWidthClass=width_class)
    font.setupPost()
    if alternate:
        font.addOpenTypeFeatures(f"feature ss01 {{ sub u{alternate:04X} by {alternates[0]}; }} ss01;")
    if colr == 0:
        font.setupCOLR({name: [(f"{name}.layer", 0)] for name in cmap.values()})
    if colr == 1:
        fill = {"Format": PaintFormat.PaintSolid, "PaletteIndex": 0, "Alpha": 1.0}
        paint = {"Format": PaintFormat.PaintGlyph, "Paint": fill}
        font.setupCOLR({name: {**paint, "Glyph": f"{name}.layer"} for name in cmap.values()}, version=1)
    if colr is not None:
        font.setupCPAL([[(1.0, 0.0, 0.0, 1.0)]])
    font.save(HERE / file)


# the families are ones cosmic-text falls back to by name on Linux, the text one before the color one
TEXT = [ord("m"), CHECK_MARK, *EMOJI]
build("text.ttf", "Noto Sans Symbols2", "NotoSansSymbols2-Regular", TEXT)
build("other-text.ttf", "Emoji Test Text", "EmojiTestText-Regular", TEXT, alternate=0x2764)
build("condensed-text.ttf", "Emoji Test Text", "EmojiTestText-Condensed", TEXT, width=500)
build("color.ttf", "Noto Color Emoji", "NotoColorEmoji", EMOJI, colr=0)
# the format that GPUI does not draw: its outlines are empty
build("color-v1.ttf", "Noto Color Emoji", "NotoColorEmoji", EMOJI, colr=1)
