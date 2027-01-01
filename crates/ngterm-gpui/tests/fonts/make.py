"""Writes the fonts of the emoji tests (src/terminal/font/tests/emoji.rs): boxes, 13 text fonts and five color
fonts. It also writes the seven fonts of the weight tests (src/terminal/font/tests/weight.rs).

Usage: uv run --with fonttools==4.60.1 crates/ngterm-gpui/tests/fonts/make.py
"""

import struct
import zlib
from pathlib import Path

from fontTools.designspaceLib import AxisDescriptor, DesignSpaceDocument, SourceDescriptor
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib.tables.DefaultTable import DefaultTable
from fontTools.ttLib.tables.otTables import PaintFormat
from fontTools.varLib import build as merge_masters

HERE = Path(__file__).parent
CHECK_MARK = 0x2714
# emoji by default: in the text fonts only, in the embedded fonts and the color fonts, in both kinds
CHECK_BUTTON, HIGH_VOLTAGE, GRINNING = 0x2705, 0x26A1, 0x1F600
SKIN_TONE = 0x1F3FB
EMOJI = [0x31, 0x20E3, 0x270C, 0x2764, SKIN_TONE, 0x1F590, GRINNING]
COLOR = [*EMOJI, HIGH_VOLTAGE]
WAVING_HAND = 0x1F44B
ALEF = 0x0627
D, E, F, R = 0x1F1E9, 0x1F1EA, 0x1F1EB, 0x1F1F7
PPEM = 8


def box(width):
    pen = TTGlyphPen(None)
    pen.moveTo((50, 0))
    pen.lineTo((50, 700))
    pen.lineTo((width - 50, 700))
    pen.lineTo((width - 50, 0))
    pen.closePath()
    return pen.glyph()


def png():
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    rows = (b"\0" + b"\xff\0\0\xff" * PPEM) * PPEM
    header = struct.pack(">IIBBBBB", PPEM, PPEM, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows, 0)) + chunk(b"IEND", b"")


def bitmap_tables(first, last):
    """The CBLC and CBDT tables with one strike: a red square for each glyph from `first` to `last`."""
    image = png()
    small_metrics = struct.pack(">BBbbB", PPEM, PPEM, 0, PPEM, PPEM)
    glyph = small_metrics + struct.pack(">I", len(image)) + image
    count = last - first + 1
    offsets = struct.pack(f">{count + 1}I", *(ix * len(glyph) for ix in range(count + 1)))
    # index format 1, image format 17, after the 4 bytes of the CBDT version
    index = struct.pack(">HHI", first, last, 8) + struct.pack(">HHI", 1, 17, 4) + offsets
    line_metrics = struct.pack(">bbB9x", PPEM, 0, PPEM)
    size = struct.pack(">IIII", 56, len(index), 1, 0) + line_metrics * 2
    size += struct.pack(">HHBBBb", first, last, PPEM, PPEM, 32, 1)
    return {"CBLC": struct.pack(">HHI", 3, 0, 1) + size + index, "CBDT": struct.pack(">HH", 3, 0) + glyph * count}


def build_variable(file, family, postscript, codepoints, weights, default):
    """A font with a weight axis. A glyph of the weight W has the width 200 + W."""
    space = DesignSpaceDocument()
    low, high = min(weights), max(weights)
    space.addAxis(AxisDescriptor(tag="wght", name="Weight", minimum=low, default=default, maximum=high))
    for weight in weights:
        master = build(None, family, postscript, codepoints, width=200 + weight, weight=weight)
        space.addSource(SourceDescriptor(font=master, name=str(weight), location={"Weight": weight}))
    font, _, _ = merge_masters(space)
    font.recalcTimestamp = False
    font["head"].modified = font["head"].created
    font.save(HERE / file)


def build(
    file,
    family,
    postscript,
    codepoints,
    colr=None,
    width=1000,
    weight=400,
    alternate=None,
    feature="ss01",
    bitmaps=False,
    joined=(),
):
    cmap = {codepoint: f"u{codepoint:04X}" for codepoint in codepoints}
    layers = [f"{name}.layer" for name in cmap.values()] if colr is not None else []
    alternates = [f"u{alternate:04X}.alt"] if alternate else []
    ligatures = {"_".join(cmap[code] for code in codes): " ".join(cmap[code] for code in codes) for codes in joined}
    empty = {"space", *(cmap.values() if colr == 1 or bitmaps else [])}
    # the space is glyph 3, as in Noto Color Emoji: GPUI drops that glyph of an emoji font
    order = [".notdef", "null", "tab", "space", *cmap.values(), *layers, *alternates, *ligatures]
    font = FontBuilder(1000, isTTF=True)
    font.font.recalcTimestamp = False
    font.setupHead(unitsPerEm=1000, created=0, modified=0)
    font.setupGlyphOrder(order)
    font.setupCharacterMap({0x20: "space", **cmap})
    font.setupGlyf({name: TTGlyphPen(None).glyph() if name in empty else box(width) for name in order})
    font.setupHorizontalMetrics({name: (width, 0 if name in empty else 50) for name in order})
    font.setupHorizontalHeader(ascent=800, descent=-200)
    font.setupNameTable({"familyName": family, "styleName": "Regular", "psName": postscript})
    width_class = 3 if width == 500 else 5
    metrics = {"sTypoAscender": 800, "sTypoDescender": -200, "usWinAscent": 800, "usWinDescent": 200}
    font.setupOS2(**metrics, usWidthClass=width_class, usWeightClass=weight)
    font.setupPost()
    if alternate:
        font.addOpenTypeFeatures(f"feature {feature} {{ sub u{alternate:04X} by {alternates[0]}; }} {feature};")
    if ligatures:
        rules = " ".join(f"sub {glyphs} by {name};" for name, glyphs in ligatures.items())
        font.addOpenTypeFeatures(f"feature ccmp {{ {rules} }} ccmp;")
    if colr == 0:
        font.setupCOLR({name: [(f"{name}.layer", 0)] for name in cmap.values()})
    if colr == 1:
        fill = {"Format": PaintFormat.PaintSolid, "PaletteIndex": 0, "Alpha": 1.0}
        paint = {"Format": PaintFormat.PaintGlyph, "Paint": fill}
        font.setupCOLR({name: {**paint, "Glyph": f"{name}.layer"} for name in cmap.values()}, version=1)
    if colr is not None:
        font.setupCPAL([[(1.0, 0.0, 0.0, 1.0)]])
    if bitmaps:
        for tag, data in bitmap_tables(order.index("space") + 1, order.index("space") + len(cmap)).items():
            font.font[tag] = DefaultTable(tag)
            font.font[tag].data = data
    if file is None:
        return font.font
    font.save(HERE / file)


# the families are ones cosmic-text falls back to by name on Linux, the text one before the color one
TEXT = [ord("m"), CHECK_MARK, CHECK_BUTTON, *EMOJI]
build("text.ttf", "Noto Sans Symbols2", "NotoSansSymbols2-Regular", TEXT)
build("other-text.ttf", "Emoji Test Text", "EmojiTestText-Regular", TEXT, alternate=0x2764)
build("condensed-text.ttf", "Emoji Test Text", "EmojiTestText-Condensed", TEXT, width=500)
build("bold-text.ttf", "Emoji Test Text", "EmojiTestText-Bold", [ord("m")], weight=700)
build("plain-text.ttf", "Emoji Test Text", "EmojiTestText-Plain", [ord("m")])
build("emoji-text.ttf", "Noto Emoji", "NotoEmoji-Regular", EMOJI)
build("emoji-bold-text.ttf", "Noto Emoji", "NotoEmoji-Bold", EMOJI, weight=700)
build("emoji-condensed-text.ttf", "Noto Emoji", "NotoEmoji-Condensed", EMOJI, width=500)
build("toneless-text.ttf", "DejaVu Sans", "DejaVuSans", [code for code in TEXT if code != SKIN_TONE])
build("system-bold-text.ttf", "DejaVu Sans", "DejaVuSans-Bold", [ord("m"), 0x2764], weight=700)
build("system-bold-script-text.ttf", "DejaVu Sans", "DejaVuSans-Bold", [ord("m"), ALEF], weight=700)
# a family with letters in its bold file alone, and a second regular file that has them
build("script-text.ttf", "Script Test Text", "ScriptTestText-Regular", [ord("1"), ALEF, 0x2764])
build("script-letters-text.ttf", "Script Test Text", "ScriptTestText-Letters", [ord("1"), ord("m"), ALEF])
build("script-bold-text.ttf", "Script Test Text", "ScriptTestText-Bold", [ord("1"), ord("m"), ALEF], weight=700)
build("color.ttf", "Noto Color Emoji", "NotoColorEmoji", COLOR, colr=0)
SEQUENCES = [(WAVING_HAND, SKIN_TONE), (0x270C, SKIN_TONE), (0x31, 0x20E3), (D, E), (D, F), (F, R)]
build(
    "color-joined.ttf", "Noto Color Emoji", "NotoColorEmoji", [*COLOR, WAVING_HAND, D, E, F, R], colr=0, joined=SEQUENCES
)
build("color-bitmap.ttf", "Noto Color Emoji", "NotoColorEmoji", COLOR, bitmaps=True)
build("other-color.ttf", "Emoji Test Color", "EmojiTestColor", COLOR, bitmaps=True)
# the format that GPUI does not draw: its outlines are empty
build("color-v1.ttf", "Noto Color Emoji", "NotoColorEmoji", COLOR, colr=1)

build_variable("variable-text.ttf", "Weight Test Text", "WeightTestText", [ord("m"), 0x0416], [300, 400, 700], 400)
# a second family with more characters, an axis that ends before bold, and a default that is not the regular weight
OTHER = [ord("m"), 0x0416, ALEF, 0x2764]
build_variable("other-variable-text.ttf", "Weight Test Fallback", "WeightTestFallback", OTHER, [300, 600], 300)

# the font of a script by the fallback names of cosmic-text, a usual fallback font with the long vowel mark and the full
# stop alone (and a peh), and a font with no glyph for a mark or a selector
SA, LONG_VOWEL, KA, GA, VOICED, KUZU, SELECTOR = 0x30B5, 0x30FC, 0x304B, 0x304C, 0x3099, 0x845B, 0xE0100
FULL_STOP = 0x3002
BEH, PEH = 0x0628, 0x067E
KANA = [ord("m"), SA, LONG_VOWEL, KA, GA, VOICED, KUZU, SELECTOR, FULL_STOP]
build("kana-text.ttf", "Noto Sans CJK JP", "NotoSansCJKjp-Regular", KANA)
build("long-vowel-text.ttf", "DejaVu Sans", "DejaVuSans", [ord("m"), LONG_VOWEL, FULL_STOP, PEH])
build("precomposed-text.ttf", "Composed Test Text", "ComposedTestText", [ord("m"), KA, GA, KUZU])
# a beh with another form before a letter that it joins
build("joined-text.ttf", "Joined Test Text", "JoinedTestText", [ord("m"), BEH], alternate=BEH, feature="init")
