import inspect
import sys
from pathlib import Path
from types import ModuleType, SimpleNamespace

import pytest

from agterm_conformance.impls.base import Profile
from agterm_conformance.impls.rust import RustAdapter
from agterm_conformance.ported_ahead import ported_ahead

PORTED_MODULE = """
import pytest
from agterm_conformance.ported_ahead import ported_ahead

@pytest.mark.since("0.44.0")
@pytest.mark.parametrize("args", [{}, {"parent": " "}], ids=["none", "blank"])
def test_case(impl_options, args):
    pass

test_case_below_the_level = ported_ahead(test_case)
"""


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
    with pytest.raises(ValueError, match="has no since marker of its own"):
        ported_ahead(lambda ctl: None)


@pytest.mark.parametrize(
    ("level", "passed", "skip"),
    [
        ("0.42.3", "test_case_below_the_level", "not-yet-at-level: since 0.44.0, rust is at 0.42.3"),
        ("0.44.0", "test_case", "rust is at 0.44.0: test_case holds it"),
    ],
)
def test_pytest_runs_the_copy_below_the_level_and_the_case_at_it(
    pytester: pytest.Pytester, monkeypatch: pytest.MonkeyPatch, tmp_path: Path, level, passed, skip
) -> None:
    build = Profile(parity_level=level, capabilities=frozenset())
    monkeypatch.setattr(RustAdapter, "profile", property(lambda _: build))
    (tmp_path / "ngterm").write_text("")
    pytester.makepyfile(test_ported=PORTED_MODULE)
    result = pytester.runpytest("--impl", "rust", "--bin", str(tmp_path / "ngterm"), "-rs", "-v")
    result.assert_outcomes(passed=2, skipped=2)
    result.stdout.fnmatch_lines_random([f"*::{passed}[[]none[]] PASSED*", f"*::{passed}[[]blank[]] PASSED*"])
    result.stdout.fnmatch_lines([f"SKIPPED [[]2[]] *{skip}*"])


def _module_with(monkeypatch, name, marks):
    module = ModuleType(name)
    module.pytestmark = marks
    monkeypatch.setitem(sys.modules, name, module)
    return name


def test_a_module_level_at_the_cases_level_is_refused(monkeypatch):
    @pytest.mark.since("0.43.0")
    def case(ctl):
        pass

    case.__module__ = _module_with(monkeypatch, "held_by_its_module", [pytest.mark.since("0.43.0")])
    with pytest.raises(ValueError, match=r"case: its module or a param holds it at 0\.43\.0"):
        ported_ahead(case)


def test_a_module_level_below_the_cases_level_lets_the_copy_run(monkeypatch):
    @pytest.mark.since("0.44.0")
    def case(ctl):
        pass

    case.__module__ = _module_with(monkeypatch, "older_module", pytest.mark.since("0.42.0"))
    assert ported_ahead(case).pytestmark == []


def test_a_param_level_at_the_cases_level_is_refused():
    @pytest.mark.parametrize("args", [{}, pytest.param({"x": 1}, marks=pytest.mark.since("0.45.0"))])
    @pytest.mark.since("0.44.0")
    def case(ctl, args):
        pass

    with pytest.raises(ValueError, match=r"holds it at 0\.45\.0"):
        ported_ahead(case)


HELD_MODULE = """
import pytest
from agterm_conformance.ported_ahead import ported_ahead

pytestmark = pytest.mark.since("0.43.0")

@pytest.mark.since("0.44.0")
def test_case(impl_options):
    pass

test_case_below_the_level = ported_ahead(test_case)
"""


@pytest.mark.parametrize(
    ("level", "outcomes"), [("0.42.3", {"errors": 1, "skipped": 1}), ("0.43.0", {"passed": 1, "skipped": 1})]
)
def test_a_copy_that_its_module_holds_above_the_build_errors(
    pytester: pytest.Pytester, monkeypatch: pytest.MonkeyPatch, tmp_path: Path, level, outcomes
) -> None:
    build = Profile(parity_level=level, capabilities=frozenset())
    monkeypatch.setattr(RustAdapter, "profile", property(lambda _: build))
    (tmp_path / "ngterm").write_text("")
    pytester.makepyfile(test_held=HELD_MODULE)
    result = pytester.runpytest("--impl", "rust", "--bin", str(tmp_path / "ngterm"), "-rs")
    result.assert_outcomes(**outcomes)
    if "errors" in outcomes:
        result.stdout.fnmatch_lines(["*a param holds it: not-yet-at-level: since 0.43.0, rust is at 0.42.3*"])
