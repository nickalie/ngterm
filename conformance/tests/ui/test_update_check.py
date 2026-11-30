"""The automatic release check waits out GitHub's rate limit and a server error with no titlebar button and no
alert, and checks again once the limit resets; Help > Check for Updates still tells the user when to retry; an error
that no later check clears keeps the "Update needs attention" button (`ngterm-gpui`'s `updater`).

Only an instrumented build points its check at a stand-in for GitHub's API (`launch(releases_api=...)`, which
`ngterm-update` reads under `cfg(coverage)` alone), so these tests run on the runners' `--coverage` runs only. The
six-hour interval between automatic checks is the updater's unit tests' (GPUI's test clock); here a limit that resets
in seconds shows the wait."""

from __future__ import annotations

import os
import re
import sys
import time
from pathlib import Path

import pytest
from agterm_conformance import clock, llvm_profiles
from agterm_conformance.loopback import serve
from agterm_conformance.releases_api import (
    API_PATH,
    FAKE_TOKEN,
    NEWER_RELEASE,
    StandIn,
    exhausted,
    rate_limited,
    release,
    server_error,
    too_many_requests,
    unmarked_secondary_limit,
)
from agterm_conformance.wait import WaitTimeout, wait_until

pytestmark = [
    pytest.mark.skipif(
        llvm_profiles.profile_dir() is None,
        reason="only an instrumented build reads a stand-in releases API (the runners' --coverage)",
    ),
    pytest.mark.skipif(sys.platform == "darwin", reason="no update format fits a private install on macOS"),
]

CHECK_TIMEOUT = 30.0
# The updater's RETRY_MARGIN: how long after the limit resets the automatic check tries again.
RETRY_MARGIN = 30.0
# The reset in seconds that a limit names here; `Date` and the reset have whole seconds, so the wait is off by one.
RESET_IN = 2
# The second button of the alert that a failed check opens: no other alert of the app has it.
RELEASE_DOWNLOADS = "button name='Release Downloads'"
DEFERRED = "automatic update check deferred"


def _url(server) -> str:
    return f"http://127.0.0.1:{server.server_port}{API_PATH}"


def _log(ctl) -> str:
    return ctl.instance.log.read_text(encoding="utf-8", errors="replace")


_FAKE_GH = """\
import sys

with open({log!r}, "a", encoding="utf-8") as out:
    out.write(" ".join(sys.argv[1:]) + "\\n")
print({token!r})
"""


def _fake_gh(folder: Path, log: Path) -> None:
    """A `gh` in `folder` that logs each run and prints a token. Windows finds a program by `.exe` alone, so there it
    is distlib's script launcher (as pip makes console scripts) over a Python script."""
    body = _FAKE_GH.format(log=os.fspath(log), token=FAKE_TOKEN)
    if sys.platform != "win32":
        script = folder / "gh"
        script.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8")
        script.chmod(0o755)
        return
    from distlib.scripts import ScriptMaker

    source = folder / "gh-source"
    source.mkdir()
    (source / "gh.py").write_text(f"#!python\n{body}", encoding="utf-8")
    maker = ScriptMaker(os.fspath(source), os.fspath(folder))
    maker.executable = sys.executable
    maker.make("gh.py")
    assert (folder / "gh.exe").is_file(), sorted(os.listdir(folder))


def _assert_quiet(ui) -> None:
    assert not ui.all("update-status"), ui.tree_dump()
    tree = ui.tree_dump()
    assert RELEASE_DOWNLOADS not in tree, tree


def _stay_quiet(ui, until, timeout: float):
    """Checks the titlebar and the alerts again and again until `until()` is true, and returns its value."""
    deadline = clock.monotonic() + timeout
    while True:
        _assert_quiet(ui)
        if value := until():
            return value
        if clock.monotonic() >= deadline:
            raise WaitTimeout(f"the app stayed quiet, but the condition did not hold within {timeout}s")
        time.sleep(0.5)


def _stay_quiet_for(ui, seconds: float) -> None:
    deadline = clock.monotonic() + seconds
    _stay_quiet(ui, lambda: clock.monotonic() > deadline, seconds + CHECK_TIMEOUT)


@pytest.mark.covers("ui:update-status")
@pytest.mark.parametrize(
    "limit",
    [lambda: rate_limited(RESET_IN), lambda: too_many_requests(RESET_IN)],
    ids=["403-ratelimit-reset", "429-retry-after"],
)
def test_an_automatic_check_waits_out_a_rate_limit_with_no_button(launch, ui_for, limit):
    stand_in = StandIn([limit, release])
    with serve(stand_in.handler()) as server:
        ctl = launch(releases_api=_url(server))
        ui = ui_for(ctl)
        wait_until(lambda: stand_in.received(1), timeout=CHECK_TIMEOUT)
        wait_until(lambda: DEFERRED in _log(ctl), timeout=CHECK_TIMEOUT)
        first, second = _stay_quiet(ui, lambda: stand_in.received(2), RETRY_MARGIN + RESET_IN + CHECK_TIMEOUT)[:2]
        # The next check returns to a quiet, current app: nothing to show.
        _stay_quiet_for(ui, 3)

    gap = second.at - first.at
    assert RETRY_MARGIN + RESET_IN - 1 <= gap <= RETRY_MARGIN + RESET_IN + 10, gap
    assert stand_in.count() == 2
    log = _log(ctl)
    assert log.count(DEFERRED) == 1 and "release update failed" not in log, log


def test_an_automatic_check_keeps_a_server_error_quiet(launch, ui_for):
    stand_in = StandIn([server_error], then=release)
    with serve(stand_in.handler()) as server:
        ctl = launch(releases_api=_url(server))
        ui = ui_for(ctl)
        wait_until(lambda: stand_in.received(1), timeout=CHECK_TIMEOUT)
        wait_until(lambda: DEFERRED in _log(ctl), timeout=CHECK_TIMEOUT)
        _stay_quiet_for(ui, 3)

    # A server error names no wait: the next automatic check comes at the six-hour interval.
    assert stand_in.count() == 1
    assert "503" in _log(ctl)


@pytest.mark.covers("ui:update-status")
def test_an_automatic_check_with_no_matching_asset_shows_the_button(launch, ui_for):
    stand_in = StandIn([lambda: release(NEWER_RELEASE)], then=lambda: release(NEWER_RELEASE))
    with serve(stand_in.handler()) as server:
        ctl = launch(releases_api=_url(server))
        ui = ui_for(ctl)
        # The button carries no accessible name (QA 1028 Q1): its id and the alert it opens tell its state.
        button = ui.find("update-status", role="button", timeout=CHECK_TIMEOUT)
        assert RELEASE_DOWNLOADS not in ui.tree_dump()
        ui.click(button)
        wait_until(lambda: RELEASE_DOWNLOADS in ui.tree_dump(), timeout=ui.timeout)
        ui.press("return")
        ui.absent("update-status")
    log = _log(ctl)
    assert DEFERRED not in log
    assert re.search(r"release update failed.*Release is missing a unique", log), log


@pytest.mark.parametrize(
    ("answer", "retry"),
    [
        (rate_limited, range(590, 601)),
        (lambda: too_many_requests(120), range(120, 121)),
        (unmarked_secondary_limit, range(60, 61)),
        (exhausted, None),
    ],
    ids=["403-ratelimit-reset", "429-retry-after", "403-secondary-no-wait", "403-no-reset"],
)
def test_check_for_updates_reports_a_rate_limit_with_the_retry_time(launch, ui_for, tmp_path, answer, retry):
    # With no token in the environment, a check that asked for one would run `gh`.
    gh_runs = tmp_path / "gh-runs.log"
    _fake_gh(tmp_path, gh_runs)
    stand_in = StandIn([answer])
    with serve(stand_in.handler()) as server:
        # No automatic check: only the menu's check reaches the stand-in.
        ctl = launch(releases_api=_url(server), settings={"autoUpdate": False}, path_prefix=[tmp_path])
        ui = ui_for(ctl)
        ui.menu("Help", "Check for Updates…")
        wait_until(lambda: RELEASE_DOWNLOADS in ui.tree_dump(), timeout=CHECK_TIMEOUT)
        tree = ui.tree_dump()
        ui.press("return")
        wait_until(lambda: RELEASE_DOWNLOADS not in ui.tree_dump(), timeout=ui.timeout)

    assert "button name='OK'" in tree, tree
    # The alert's heading and body are not in the accessibility tree (QA 1028 Q2). Its body is the check's error,
    # which the app logs with it.
    log = _log(ctl)
    match = re.search(
        r"release update failed.*GitHub's API rate limit was reached\. Retry (in (\d+) seconds|later) or use Release "
        r"Downloads\.\r?$",
        log,
        re.MULTILINE,
    )
    assert match, log
    if retry is None:
        assert match.group(1) == "later", match.group(0)
    else:
        assert match.group(2) and int(match.group(2)) in retry, match.group(0)
    line = log[log.rfind("\n", 0, match.start()) + 1 : match.end()]
    assert not re.search(r"token|\bgh\b|authenticat", line, re.IGNORECASE), line
    (request,) = stand_in.requests
    assert "authorization" not in request.headers
    assert not gh_runs.exists(), gh_runs.read_text(encoding="utf-8")
    assert DEFERRED not in log
