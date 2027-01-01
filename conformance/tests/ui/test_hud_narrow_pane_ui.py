"""A plain HUD over a narrow split pane (capability `hud-fits-pane`, a Rust-only extension): the panel's rows wrap at the
width of the panel, thus each word of the message and of the detail is whole on one row. Upstream wraps a plain message
at 60 columns in any pane, and a narrower panel breaks its rows inside a word. A Japanese text has rows of the same width
as a Latin one: upstream counts its characters, which take two cells each. The painted rows are read back with
`session.hud.text`."""

import textwrap
import unicodedata

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.wait import wait_until

MESSAGE = (
    "Attach Remote: origin gave no answer (Connection timed out during banner exchange Connection to 127.0.0.1 port "
    "56509 timed out); nothing was created"
)
DETAIL = "Restore sessions to Live sessions and restart the app"
JAPANESE = "ホストから応答がありませんでした。何も作成されていません。もう一度お試しください。"
# upstream's `HudLayout.maxColumns`
MAX_COLUMNS = 60


def _widest_at_most(columns, *texts):
    """The longest row of `texts` wrapped at `columns`."""
    return max(len(row) for text in texts for row in textwrap.wrap(text, columns, break_on_hyphens=False))


def _shows_whole_words(ctl, sid, *texts, narrower_than=None):
    """The panel comes to show the words of `texts` in their order, each row shorter than `narrower_than`, or than the
    longest row of the same `texts` in a wide pane; its rows. It paints again when its cell or its pane is measured, so
    the first paint can wrap at another width."""
    narrower_than = narrower_than or _widest_at_most(MAX_COLUMNS, *texts)
    words = [word for text in texts for word in text.split()]

    def painted():
        response = ctl.request("session.hud.text", sid)
        text = response.result["text"] if response.ok else ""
        assert text.split() == words, text
        rows = [row.strip() for row in text.split("\n") if row.strip()]
        assert max(map(len, rows)) < narrower_than, rows
        return rows

    return wait_until(painted)


@pytest.mark.requires("hud-fits-pane", reason="upstream wraps a plain HUD at 60 columns in any pane")
@pytest.mark.requires("hud-text", reason="upstream has no read-back of a HUD's painted text")
@pytest.mark.covers("session.hud.open", "session.hud.update", "session.resize")
def test_a_long_plain_hud_shows_each_word_whole_in_a_narrow_split(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        assert_ok(ctl.request("session.hud.open", sid, message=MESSAGE, detail=DETAIL, pane="left"))
        half = _shows_whole_words(ctl, sid, MESSAGE, DETAIL)

        assert_ok(ctl.request("session.resize", sid, ratio=0.4))
        narrower = _shows_whole_words(ctl, sid, MESSAGE, DETAIL, narrower_than=max(map(len, half)))
        assert len(narrower) > len(half), narrower

        assert_ok(ctl.request("session.hud.update", sid, message=DETAIL, pane="left"))
        _shows_whole_words(ctl, sid, DETAIL)
    finally:
        ctl.request("session.close", sid)


def _cells(text):
    return sum(2 if unicodedata.east_asian_width(character) in "WF" else 1 for character in text)


@pytest.mark.requires("hud-fits-pane", reason="upstream counts the characters of a row, not its cells")
@pytest.mark.requires("hud-text", reason="upstream has no read-back of a HUD's painted text")
@pytest.mark.covers("session.hud.open")
def test_a_japanese_text_fills_the_rows_of_a_narrow_hud_as_a_latin_one_does(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        assert_ok(ctl.request("session.hud.open", sid, message="x" * 80, detail=JAPANESE, pane="left"))

        def painted():
            response = ctl.request("session.hud.text", sid)
            text = response.result["text"] if response.ok else ""
            rows = [row.rstrip() for row in text.split("\n") if row.strip()]
            latin = [row for row in rows if "x" in row]
            japanese = [row for row in rows if "x" not in row]
            assert "".join(row.strip() for row in latin) == "x" * 80, text
            assert "".join(row.strip() for row in japanese) == JAPANESE, text
            assert len(latin) > 1 and len(japanese) > 1, text
            edge = _cells(latin[0])
            # a wide character that has one cell left goes to the next row
            assert all(_cells(row) in (edge - 1, edge) for row in japanese[:-1]), text
            return rows

        wait_until(painted)
    finally:
        ctl.request("session.close", sid)
