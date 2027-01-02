"""PROBE 2940: rounds of the cases that type across a close. Not for main."""

import datetime
import json
import os
import traceback

import pytest
import test_page_close_keyboard_ui as cases
from test_page_close_keyboard_ui import _ngterm_only  # noqa: F401

STRICT = cases._same_text
MIXED = []
ANY_ORDER = os.environ.get("PROBE_ANY_ORDER") == "1"


def _same_text(ui, shown, typed):
    same = STRICT(ui, shown, typed) or (ANY_ORDER and sorted(shown) == sorted(typed))
    if same and shown != typed:
        MIXED.append([shown, typed])
    return same


class Keys:
    """The driver, with a real key for each character of a text."""

    def __init__(self, ui):
        self._ui = ui

    def __getattr__(self, name):
        return getattr(self._ui, name)

    def type_text(self, text):
        self._ui.press(*text)


class Drops(Keys):
    """The driver, which loses the piece `5`."""

    def type_text(self, text):
        if text != "5":
            self._ui.type_text(text)


class Strays(Keys):
    """The driver, which gives `q` in place of the piece `5`."""

    def type_text(self, text):
        self._ui.type_text("q" if text == "5" else text)


def _stay(closing, closes):
    return lambda ctl, ui, sid: (
        cases.test_the_page_of_one_pane_closes_and_the_page_of_the_other_keeps_the_keyboard(ctl, ui, sid, closing, closes))


def _pane(closes):
    return lambda ctl, ui, sid: (
        cases.test_text_typed_into_the_other_pane_loses_nothing_while_a_page_closes(ctl, ui, sid, closes))


def _layer(layer):
    return lambda ctl, ui, sid: cases.test_a_page_closes_under_a_layer_that_keeps_the_keyboard(ctl, ui, sid, layer)


def _away(away):
    return lambda ctl, ui, sid: (
        cases.test_a_page_that_went_out_of_sight_closes_and_the_keyboard_is_in_the_pane(ctl, ui, sid, away, "out-of-sight"))


CASES = {
    "left-control": _stay("left", "control"), "left-script": _stay("left", "script"),
    "right-control": _stay("right", "control"), "right-script": _stay("right", "script"),
    "pane-control": _pane("control"), "pane-script": _pane("script"),
    "palette": _layer(cases._palette), "dialog": _layer(cases._dialog),
    "hidden": _away(cases._hidden), "other-session": _away(cases._behind_another_session),
}


@pytest.mark.parametrize("how", ["packets", "keys", "drops", "strays"])
@pytest.mark.parametrize("case", list(CASES))
@pytest.mark.covers("behavior:pane.typing")
def test_rounds(ctl, ui, monkeypatch, case, how):
    monkeypatch.setattr(cases, "_same_text", _same_text)
    if how == "keys":
        monkeypatch.setattr(cases, "_word", lambda word=cases._word: word().replace("-", "x"))
    driver = {"packets": lambda ui: ui, "keys": Keys, "drops": Drops, "strays": Strays}[how](ui)
    failed = []
    for number in range(int(os.environ.get("PROBE_ROUNDS", "40"))):
        MIXED.clear()
        record = {"case": f"{case}-{how}", "round": number, "start": str(datetime.datetime.now(datetime.UTC)), "ok": True}
        sid = None
        try:
            cases._window_in_front(ui)
            sid = cases._cat(ctl)
            CASES[case](ctl, driver, sid)
        except Exception as error:  # a round reports its failure, and the next one runs
            failed.append(number)
            record |= {"ok": False, "error": f"{type(error).__name__}: {error}"[:900],
                       "at": [f"{f.name}:{f.lineno}" for f in traceback.extract_tb(error.__traceback__)][-6:]}
        finally:
            record |= {"end": str(datetime.datetime.now(datetime.UTC)), "mixed": MIXED[-1:], "logs": {}}
            with open(os.environ["PROBE_OUT"], "a", encoding="utf-8") as out:
                out.write(json.dumps(record) + "\n")
            if sid:
                ctl.request("session.close", sid)
    assert not failed, failed
