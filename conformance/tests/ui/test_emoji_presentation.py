"""Which font draws a character that has a text form and an emoji form, read back from the window's pixels.

The app gets fonts of boxes (`crates/ngterm-gpui/tests/fonts`) in place of the machine's: a text font that has each base
character, and a color font whose glyphs are red. The rules are Ghostty's (`src/font/shaper/run.zig`): U+FE0F or a skin
tone after the base asks for the color font, U+FE0E for a text font. With none of them, an emoji by default takes the
color font (`src/font/CodepointResolver.zig`)."""

import sys
from pathlib import Path

import pytest
from agterm_conformance.drivers.pixels import LIT, hex_color
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_ok
from agterm_conformance.painted_pane import PaintedPane, at, fill, ground, ink
from agterm_conformance.wait import wait_until

FONTS = Path(__file__).resolve().parents[3] / "crates/ngterm-gpui/tests/fonts"
# GPUI does not start without a font for the interface, and DejaVu Sans, the family of this one, is on its list
INTERFACE = "toneless-text.ttf"
# the family of text.ttf
TEXT_FAMILY = "Noto Sans Symbols2"
# the family of color.ttf, which has no letters
COLOR_FAMILY = "Noto Color Emoji"
# the family of condensed-text.ttf, half as wide as the interface font
NARROW_FAMILY = "Emoji Test Text"
WHITE, BLACK, RED, BLUE = (255, 255, 255), (0, 0, 0), (255, 0, 0), (0, 0, 255)
COL, ROW, SPAN = 4, 6, 4
EMOJI = {"heart": "\u2764\ufe0f", "hand": "\U0001f590\U0001f3fb", "victory hand": "\u270c\U0001f3fb"}
TEXT = {"text heart": "\u2764\ufe0e"}
BARE = {"bare heart": "\u2764"}
# the text form of the second one is in the app's embedded fonts, and not in the text font
BY_DEFAULT = {"grinning face": "\U0001f600", "high voltage": "\u26a1"}
# a tone does not join these, so it takes the cells after them
APART = {"digit": "1\U0001f3fb", "heart before a tone": "\u2764\U0001f3fb"}


@pytest.fixture(autouse=True)
def _platform():
    if not sys.platform.startswith("linux"):
        pytest.skip("only the app on Linux reads its fonts from the directories of a fontconfig file")


@pytest.fixture
def pane_with(launch, ui_for, monkeypatch, tmp_path):
    def start(*fonts):
        for font in (INTERFACE, *fonts):
            (tmp_path / font).write_bytes((FONTS / font).read_bytes())
        config = tmp_path / "fonts.conf"
        config.write_text(f"<fontconfig><dir>{tmp_path}</dir></fontconfig>", encoding="utf-8")
        monkeypatch.setenv("FONTCONFIG_FILE", str(config))
        ctl = launch()
        sid = assert_ok(ctl.request("session.new"))["id"]
        return PaintedPane(ctl, ui_for(ctl), sid).start()

    return start


def _show(pane, clusters, style):
    content = fill(COL, ROW, SPAN * len(clusters), 1, BLACK) + ink(WHITE) + ground(BLACK) + style
    pane.show(content + "".join(at(COL + SPAN * index, ROW) + text for index, text in enumerate(clusters.values())))
    return {name: pane.grid.box(COL + SPAN * index, ROW, 2) for index, name in enumerate(clusters)}


def _is_text(picture, box, name):
    assert picture.share(RED, box) == 0, f"{name}: the color font draws it"
    # the green channel: white has it and red has not
    assert picture.ink(box, (0, 255, 0), BLACK).most >= LIT, f"{name}: the cell is blank"


@pytest.mark.covers("session.type")
@pytest.mark.parametrize("style", ["", "\x1b[1m", "\x1b[3m"], ids=["regular", "bold", "italic"])
def test_a_selector_or_a_skin_tone_decides_between_the_color_font_and_the_text_font(pane_with, style):
    pane = pane_with("text.ttf", "color.ttf")
    boxes = _show(pane, EMOJI | TEXT, style)

    def check(picture):
        for name in EMOJI:
            assert picture.share(RED, boxes[name]) > 0.2, f"{name}: the color font does not draw it"
        for name in TEXT:
            _is_text(picture, boxes[name], name)

    pane.until("each cluster in its presentation", check)


@pytest.mark.covers("session.type")
def test_a_color_font_that_the_app_cannot_draw_leaves_no_blank_cell(pane_with):
    pane = pane_with("text.ttf", "color-v1.ttf")
    boxes = _show(pane, EMOJI | TEXT | BARE, "")

    def check(picture):
        for name, box in boxes.items():
            _is_text(picture, box, name)

    pane.until("each cluster in the text font", check)


@pytest.mark.covers("session.type")
def test_a_skin_tone_in_the_next_cell_leaves_the_character_before_it_to_the_text_font(pane_with):
    pane = pane_with("text.ttf", "color.ttf")
    boxes = _show(pane, EMOJI | APART, "")

    def check(picture):
        for name in EMOJI:
            assert picture.share(RED, boxes[name]) > 0.2, f"{name}: the color font does not draw it"
        for index, name in enumerate(APART, len(EMOJI)):
            _is_text(picture, pane.grid.box(COL + SPAN * index, ROW, 1), name)

    pane.until("the digit and the heart in the text font", check)


@pytest.mark.covers("session.type")
def test_a_bare_emoji_takes_the_color_font_and_a_bare_heart_the_text_font(pane_with):
    pane = pane_with("text.ttf", "color.ttf")
    boxes = _show(pane, BY_DEFAULT | BARE, "")

    def check(picture):
        for name in BY_DEFAULT:
            assert picture.share(RED, boxes[name]) > 0.2, f"{name}: the color font does not draw it"
        for name in BARE:
            _is_text(picture, boxes[name], name)

    pane.until("each character in its default presentation", check)


@pytest.mark.covers("config.reload")
def test_a_text_font_of_the_config_keeps_a_bare_emoji_until_a_reload_drops_it(pane_with):
    pane = pane_with("text.ttf", "color.ttf")
    name = "grinning face"
    shown = {name: BY_DEFAULT[name], "heart": EMOJI["heart"]}

    def all_in_color(what):
        boxes = _show(pane, shown, "")

        def check(picture):
            for cluster, box in boxes.items():
                assert picture.share(RED, box) > 0.2, f"{cluster}: the color font does not draw it"

        pane.until(what, check)

    all_in_color("the color font with no font in the config")
    with configured(pane.ctl, f"font-family = {TEXT_FAMILY}\n"):
        boxes = _show(pane, shown, "")

        def check(picture):
            _is_text(picture, boxes[name], name)
            assert picture.share(RED, boxes["heart"]) > 0.2, "heart: the color font does not draw it"

        pane.until("the bare emoji in the font of the config", check)
    all_in_color("the color font after the reload")


@pytest.mark.covers("config.reload")
@pytest.mark.parametrize("next_family", [None, TEXT_FAMILY], ids=["alone", "before-a-text-font"])
def test_a_first_font_without_letters_leaves_the_text_and_the_cell_to_the_next_one(pane_with, next_family):
    pane = pane_with("text.ttf", "color.ttf")
    # the color font has the digit too, for a keycap, and the text font has the heart
    shown = BARE | {"digit": "1", "letter": "m"}

    def cell(families, expected=None):
        lines = "".join(f"font-family = {family}\n" for family in families)
        with configured(pane.ctl, lines):
            boxes = _show(pane, shown, "")
            size = pane.grid.cell_width, pane.grid.cell_height
            assert expected in (None, size), f"{families}: the cell is {size}"

            def check(picture):
                for name in ("digit", "letter"):
                    _is_text(picture, boxes[name], name)
                if COLOR_FAMILY in families:
                    assert picture.share(RED, boxes["bare heart"]) > 0.2, "heart: the first font does not draw it"

            pane.until(f"the text with {families}", check)
        return size

    rest = [next_family] if next_family else []
    cell([COLOR_FAMILY, *rest], cell(rest))


def _is_gone(box):
    assert box is None, f"the panel is still at {box}"


@pytest.mark.covers("session.hud.open", "session.hud.close", "config.reload")
def test_a_first_font_without_letters_leaves_the_size_of_the_hud_to_the_text_font(pane_with):
    pane = pane_with("condensed-text.ttf", "color.ttf")

    def panel(families, expected=None):
        with configured(pane.ctl, "".join(f"font-family = {family}\n" for family in families)):
            pane.show("")
            assert_ok(pane.ctl.request("session.hud.open", pane.sid, message="m1" * 8, position="center", frame=False,
                                       color=hex_color(BLUE), textColor=hex_color(WHITE)))
            seen = [None, None]

            def check(picture):
                seen[:] = seen[1], picture.bounds(BLUE)
                assert seen[1] is not None and seen[0] == seen[1], f"the panel is at {seen[0]}, then at {seen[1]}"
                assert expected in (None, seen[1]), f"{families}: the panel is at {seen[1]}, not at {expected}"

            try:
                pane.until(f"the panel with {families}", check)
            finally:
                pane.ctl.request("session.hud.close", pane.sid)
            pane.until("no panel", lambda picture: _is_gone(picture.bounds(BLUE)))
        return seen[1]

    panel([COLOR_FAMILY, NARROW_FAMILY], panel([NARROW_FAMILY]))


def _box(ui, target):
    left, top, width, height = ui.frame(target)
    x, y, *_ = ui.frame(ui.window())
    return left - x, top - y, left - x + width, top - y + height


@pytest.mark.covers("session.rename", "pick.open", "ui:session-row", "ui:palette-item-{item}")
def test_the_sidebar_the_title_bar_and_a_list_show_a_bare_emoji_in_color_with_few_fonts(pane_with):
    # the font of the interface has both characters, and nobody configured it
    pane = pane_with("color.ttf")
    ctl, ui = pane.ctl, pane.ui
    name = BARE["bare heart"] + BY_DEFAULT["grinning face"]

    def until(boxes):
        def check(picture):
            for place, box in boxes.items():
                face = picture.bounds(RED, box)
                assert face is not None, f"{place}: the color font does not draw the face"
                left, top, right, bottom = face
                # an icon is before the text, and its thin lines do not fill this box
                heart = picture.ink((2 * left - right, top, left, bottom), (0, 255, 0), BLACK)
                assert heart.mean > 0.7, f"{place}: the heart before the face is blank or in color"

        pane.until(f"{name!r} in the interface", check)

    assert_ok(ctl.request("session.rename", pane.sid, name=name))
    row = wait_until(lambda: next((row for row in ui.all("session-row") if ui.text(row) == name), None))
    _, top, right, bottom = _box(ui, "sidebar-toggle-button")
    _, _, width, _ = ui.frame(ui.window())
    until({"sidebar": _box(ui, row), "title bar": (right, top, width, bottom)})
    # the list dims the rest of the window
    pick = assert_ok(ctl.request("pick.open", items=[{"id": "emoji", "label": name}]))["id"]
    try:
        until({"list": _box(ui, "palette-item-emoji")})
    finally:
        ctl.request("pick.cancel", pick)
