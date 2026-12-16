"""What a markdown HUD shows: the rows the panel's painter draws, read back with `session.hud.text` (`hud-text`, a
Rust-only extension). The spacing around the block depends on the panel's measured size, so a test compares the rows
from the first column any of them uses, without the empty rows around them."""

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.wait import wait_until

pytestmark = pytest.mark.requires("hud-text", reason="upstream has no read-back of a HUD's painted text")


@pytest.fixture
def sid(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    yield sid
    assert_ok(ctl.request("session.close", sid))


def _block(text):
    rows = [row.rstrip() for row in text.split("\n")]
    while rows and not rows[0]:
        rows.pop(0)
    while rows and not rows[-1]:
        rows.pop()
    margin = min((len(row) - len(row.lstrip(" ")) for row in rows if row), default=0)
    return [row[margin:] for row in rows]


def _shows(ctl, sid, expected, message, **args):
    assert_ok(ctl.request("session.hud.open", sid, message=message, markdown=True, **args))
    last = None

    def painted():
        nonlocal last
        response = ctl.request("session.hud.text", sid)
        last = _block(response.result["text"]) if response.ok else response.error
        assert last == expected
        return True

    wait_until(painted)
    assert_ok(ctl.request("session.hud.close", sid))


@pytest.mark.covers("session.hud.open")
@pytest.mark.parametrize(
    ("message", "rows"),
    [
        pytest.param(
            "# Deploy\n\nThe *new* **build** is ~~late~~ `live`", ["Deploy", "", "The new build is late live"], id="inline"
        ),
        pytest.param("one\ntwo  \nthree", ["one two", "three"], id="soft-and-hard-breaks"),
        pytest.param("- build\n- ship\n  - docs\n  - site", ["• build", "• ship", "  • docs", "  • site"], id="bullets"),
        pytest.param("9. build\n10. ship\n\n    then rest", ["9. build", "10. ship", "    then rest"], id="ordered"),
        pytest.param("> quoted\n>\n> - item", ["│ quoted", "", "│ • item"], id="quote"),
        pytest.param("run\n\n```\nif x:\n\ty\n```", ["run", "", "  if x:", "      y"], id="code-block-tab"),
        pytest.param("above the rule\n\n---\n\nbelow", ["above the rule", "", "─" * 14, "", "below"], id="rule"),
        pytest.param("<div>\n<i>html</i>\n</div>\n", ["<div>", "<i>html</i>", "</div>"], id="html-block"),
        pytest.param("a&#27;[31mb&#9;c", ["a\N{REPLACEMENT CHARACTER}[31mb c"], id="decoded-control-characters"),
        pytest.param(
            "see [the docs](https://example.com/a) or <me@example.com>", ["see the docs or me@example.com"], id="links"
        ),
        pytest.param("![a picture](/tmp/a.png) beside", ["a picture beside"], id="image-shows-its-alt-text"),
    ],
)
def test_each_kind_of_block_paints_its_rows(ctl, sid, message, rows):
    _shows(ctl, sid, rows, message)


@pytest.mark.covers("session.hud.open")
def test_a_table_is_drawn_in_a_frame_with_aligned_columns(ctl, sid):
    _shows(
        ctl,
        sid,
        [
            "┌───────┬──────┐",
            "│ Step  │ Ok   │",
            "├───────┼──────┤",
            "│ build │ yes  │",
            "│ ship  │ soon │",
            "└───────┴──────┘",
        ],
        "| Step | Ok |\n|---|---|\n| **build** | yes |\n| ship | *soon* |",
    )


@pytest.mark.covers("session.hud.open")
def test_a_table_without_a_header_has_no_header_rule_and_drops_its_empty_last_row(ctl, sid):
    _shows(
        ctl,
        sid,
        ["┌───┬───┐", "│ a │ b │", "│ c │   │", "└───┴───┘"],
        "| | |\n|---|---|\n| a | b |\n| c |\n| | |",
    )


@pytest.mark.covers("session.hud.open")
def test_a_table_that_opens_a_list_item_carries_the_marker_once(ctl, sid):
    _shows(
        ctl,
        sid,
        ["1. ┌───┐", "   │ a │", "   ├───┤", "   │ b │", "   └───┘"],
        "1. | a |\n   |---|\n   | b |",
    )


def _rows(ctl, sid, message, **args):
    """The rows a markdown HUD shows of `message`, once it shows any."""
    assert_ok(ctl.request("session.hud.open", sid, message=message, markdown=True, **args))
    reply = ctl.wait_response("session.hud.text", sid, lambda reply: _block(assert_ok(reply)["text"]))
    rows = _block(assert_ok(reply)["text"])
    assert_ok(ctl.request("session.hud.close", sid))
    return rows


@pytest.mark.covers("session.hud.open")
def test_words_wrap_at_the_panels_width_and_a_longer_word_is_cut(ctl, sid):
    words = [f"word{number:02}" for number in range(40)]
    rows = _rows(ctl, sid, " ".join(words), sizePercent=40)
    assert len(rows) > 1
    assert " ".join(rows) == " ".join(words)

    word = "".join(f"{number:04}" for number in range(60))
    rows = _rows(ctl, sid, f"a {word} z", sizePercent=40)
    assert rows[0] == "a"
    *full, last = rows[1:]
    assert len({len(row) for row in full}) == 1 and len(full) > 1, rows
    assert "".join([*full, last]) == f"{word} z"


@pytest.mark.covers("session.hud.open")
def test_a_message_taller_than_the_pane_ends_in_the_count_of_its_hidden_rows(ctl, sid):
    items = 120
    rows = _rows(ctl, sid, "\n".join(f"- item {number}" for number in range(items)))
    *shown, last = rows
    assert shown == [f"\N{BULLET} item {number}" for number in range(len(shown))]
    assert last.strip() == f"\N{HORIZONTAL ELLIPSIS} {items - len(shown)} more"
