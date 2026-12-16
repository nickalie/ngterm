"""The input source's composition, and its messages against the bytes of the X Input Method Protocol."""

import struct

from agterm_conformance import x11_input_method as xim

ESCAPE, CONTROL = 0xFF1B, 4


def _opcodes(messages):
    return [data[0] for data in messages]


def test_letters_compose_and_space_commits_their_characters():
    composer = xim.Composer()
    assert _opcodes(composer.key(7, ord("n"), 0)) == [xim.PREEDIT_START, xim.PREEDIT_DRAW]
    assert composer.key(7, ord("i"), 0) == [xim.preedit_draw(7, 1, "ni")]
    answers = composer.key(7, ord(" "), 0)
    assert _opcodes(answers) == [xim.PREEDIT_DRAW, xim.PREEDIT_DONE, xim.COMMIT]
    assert answers[-1] == xim.commit(7, "你") and composer.letters == ""


def test_escape_drops_the_composition():
    composer = xim.Composer()
    composer.key(7, ord("n"), 0)
    assert _opcodes(composer.key(7, ESCAPE, 0)) == [xim.PREEDIT_DRAW, xim.PREEDIT_DONE]
    assert composer.letters == ""


def test_the_keys_of_the_program_go_back_to_it():
    composer = xim.Composer()
    assert composer.key(7, ord(" "), 0) is None
    assert composer.key(7, ord("a"), CONTROL) is None
    assert composer.letters == ""


def test_each_message_names_its_length_in_words():
    for data in (xim.open_reply(), xim.commit(1, "你"), xim.preedit_draw(1, 2, "nih"), xim.preedit_draw(1, 3, "")):
        _major, _minor, words = struct.unpack("=BBH", data[:4])
        assert len(data) == 4 + 4 * words


def test_a_commit_carries_utf8_in_compound_text():
    assert xim.commit(3, "é") == struct.pack("=BBHHHHH", 63, 0, 4, 1, 3, 2, 8) + b"\x1b%G\xc3\xa9\x1b%@"
