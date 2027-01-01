"""A plain HUD over a narrow split pane (capability `hud-fits-pane`, a Rust-only extension): the panel's rows wrap at the
width of the panel, thus each word of the message and of the detail is whole on one row. Upstream wraps a plain message
at 60 columns in any pane, and a narrower panel breaks its rows inside a word. The painted rows are read back with
`session.hud.text`."""

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.wait import wait_until

MESSAGE = (
    "Attach Remote: origin gave no answer (Connection timed out during banner exchange Connection to 127.0.0.1 port "
    "56509 timed out); nothing was created"
)
DETAIL = "Restore sessions to Live sessions and restart the app"
# upstream's `HudLayout.maxColumns`
LONGEST_ROW = 60


def _shows_whole_words(ctl, sid, *texts):
    """The panel comes to show the words of `texts` in their order; its rows. It paints again when its cell or its pane
    is measured, so the first paint can wrap at another width."""
    words = [word for text in texts for word in text.split()]

    def painted():
        response = ctl.request("session.hud.text", sid)
        text = response.result["text"] if response.ok else ""
        assert text.split() == words, text
        return [row.strip() for row in text.split("\n") if row.strip()]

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
        assert max(map(len, half)) < LONGEST_ROW, half

        assert_ok(ctl.request("session.resize", sid, ratio=0.4))
        narrower = wait_until(lambda: (rows := _shows_whole_words(ctl, sid, MESSAGE, DETAIL)) != half and rows)
        assert len(narrower) > len(half), narrower

        assert_ok(ctl.request("session.hud.update", sid, message=DETAIL, pane="left"))
        _shows_whole_words(ctl, sid, DETAIL)
    finally:
        ctl.request("session.close", sid)
