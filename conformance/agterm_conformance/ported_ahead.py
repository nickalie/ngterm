"""A since-marked case that the Rust build ports ahead of its parity level, collected again without its `since`.

During a sync the build implements a release's commands task by task and raises its level only after the last one,
so the since-marked cases skip as `not-yet-at-level` and the e2e coverage runs never reach the ported code.
`ported_ahead(case)` gives the same case, with the same fixtures, parameters and other markers, that runs on a build
below the case's level and skips on a build at it, where the since-marked case holds it. The task that raises the
level removes each copy. Only the case's own `since` goes: a module's or a `pytest.param`'s `since` stays on the copy
and still gates it. `ported_ahead` refuses one at or above the case's level, and the plugin errors, instead of
skipping, a copy that a kept `since` above the build's level holds: either way the copy would never run.
The copy's `ported_ahead` attribute is the case's level: the plugin skips a copy at it before its fixtures start, and
`--must-pass` excuses that skip, as the since-marked case runs in its place.
"""

from __future__ import annotations

import functools
import inspect
import sys
from collections.abc import Callable
from typing import Any

import pytest

from agterm_conformance.impls.base import version_tuple


def ported_ahead(case: Callable[..., Any]) -> Callable[..., Any]:
    marks = list(getattr(case, "pytestmark", []))
    levels = [mark.args[0] for mark in marks if mark.name == "since"]
    if not levels:
        raise ValueError(f"{case.__name__} has no since marker of its own: ported_ahead drops only that one")
    level = max(levels, key=version_tuple)
    held = [since for since in _kept_levels(case, marks) if version_tuple(since) >= version_tuple(level)]
    if held:
        raise ValueError(
            f"{case.__name__}: its module or a param holds it at {max(held, key=version_tuple)}: the copy never runs"
        )
    signature = inspect.signature(case)
    takes_adapter = "adapter" in signature.parameters

    @functools.wraps(case)
    def below_the_level(**kwargs: Any) -> Any:
        adapter = kwargs["adapter"] if takes_adapter else kwargs.pop("adapter")
        if adapter.profile.at_level(level):
            pytest.skip(f"{adapter.name} is at {adapter.profile.parity_level}: {case.__name__} holds it")
        return case(**kwargs)

    # pytest would follow `__wrapped__` back to the since-marked case
    del below_the_level.__wrapped__
    parameters = list(signature.parameters.values())
    if not takes_adapter:
        parameters.append(inspect.Parameter("adapter", inspect.Parameter.KEYWORD_ONLY))
    below_the_level.__signature__ = signature.replace(parameters=parameters)  # type: ignore[attr-defined]
    below_the_level.pytestmark = [mark for mark in marks if mark.name != "since"]  # type: ignore[attr-defined]
    below_the_level.ported_ahead = level  # type: ignore[attr-defined]
    return below_the_level


def _kept_levels(case: Callable[..., Any], marks: list[Any]) -> list[str]:
    module_marks = getattr(sys.modules.get(case.__module__), "pytestmark", [])
    if not isinstance(module_marks, list):
        module_marks = [module_marks]
    param_marks = [
        param_mark
        for mark in marks
        if mark.name == "parametrize"
        for value in mark.args[1]
        for param_mark in getattr(value, "marks", ())
    ]
    return [mark.args[0] for mark in [*module_marks, *param_marks] if mark.name == "since"]
