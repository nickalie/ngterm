import inspect
from types import SimpleNamespace

import pytest

from agterm_conformance.impls.base import Profile
from agterm_conformance.ported_ahead import ported_ahead


def _adapter(level):
    return SimpleNamespace(name="rust", profile=Profile(parity_level=level, capabilities=frozenset()))


def _since_case(calls):
    @pytest.mark.since("0.43.0")
    @pytest.mark.covers("session.companion.move")
    @pytest.mark.parametrize("args", [{}, {"parent": " "}], ids=["none", "blank"])
    @pytest.mark.since("0.44.0")
    def case(ctl, args):
        calls.append((ctl, args))

    return case


def test_a_copy_drops_since_and_keeps_its_other_markers_and_fixtures():
    copy = ported_ahead(_since_case([]))
    assert sorted(mark.name for mark in copy.pytestmark) == ["covers", "parametrize"]
    assert list(inspect.signature(copy).parameters) == ["ctl", "args", "adapter"]
    assert not hasattr(copy, "__wrapped__")


def test_a_copy_runs_the_case_below_its_highest_level():
    calls = []
    ported_ahead(_since_case(calls))(ctl="CTL", args={"parent": " "}, adapter=_adapter("0.43.9"))
    assert calls == [("CTL", {"parent": " "})]


def test_a_copy_skips_on_a_build_at_the_level():
    calls = []
    with pytest.raises(pytest.skip.Exception, match=r"rust is at 0\.44\.0: case holds it"):
        ported_ahead(_since_case(calls))(ctl="CTL", args={}, adapter=_adapter("0.44.0"))
    assert calls == []


def test_a_case_that_takes_the_adapter_gets_it():
    seen = []

    @pytest.mark.since("0.44.0")
    def case(adapter, ctl):
        seen.append((adapter.name, ctl))

    copy = ported_ahead(case)
    assert list(inspect.signature(copy).parameters) == ["adapter", "ctl"]
    copy(adapter=_adapter("0.42.3"), ctl="CTL")
    assert seen == [("rust", "CTL")]


def test_a_case_with_no_level_is_refused():
    with pytest.raises(ValueError, match="has no since marker"):
        ported_ahead(lambda ctl: None)
