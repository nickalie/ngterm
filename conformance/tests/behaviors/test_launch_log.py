"""Each launch logs its milestones once (upstream's `LaunchTrace`, #1080), so the log of a launch that stops short
shows the stage it never reached. Upstream logs them to the unified log; ngterm to `ngterm.log` in its state dir."""

import re

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import wait_until

STAGES = (
    "init entry",
    "init exit",
    "did finish launching entry",
    "socket bound=true",
    "did finish launching exit windows=",
    "window registered",
)


def _launches(ctl):
    """The `launch` lines of the state dir's log, split per launch at each `init entry`."""
    log = ctl.instance.state_dir / "ngterm.log"
    text = log.read_text(encoding="utf-8", errors="replace") if log.is_file() else ""
    launches = []
    for line in text.splitlines():
        found = re.search(r" launch: (.*)$", line)
        if found is None:
            continue
        if found.group(1).startswith("init entry"):
            launches.append([])
        if launches:
            launches[-1].append(found.group(1).strip())
    return launches


def _logged(ctl, count):
    def check():
        launches = _launches(ctl)
        return launches if len(launches) == count and "window registered" in launches[-1] else None

    return wait_until(check)


def _assert_each_stage_once(launch_lines, windows):
    for stage in STAGES:
        matching = [line for line in launch_lines if line.startswith(stage)]
        assert len(matching) == 1, f"{stage!r} in {launch_lines}"
    assert "socket bound=true" in launch_lines, launch_lines
    assert f"did finish launching exit windows={windows}" in launch_lines, launch_lines


@pytest.mark.since("0.44.1")
def test_each_launch_logs_each_milestone_once(adapter, launch):
    if adapter.name != "rust":
        pytest.skip("upstream logs the milestones to the unified log; ngterm's state-dir log is the one a test reads")
    ctl = launch()
    (first,) = _logged(ctl, 1)
    _assert_each_stage_once(first, windows=1)

    assert_ok(ctl.request("window.new", name="second"))
    wait_until(lambda: len(assert_ok(ctl.request("window.list"))["windows"]) == 2)
    ctl = launch.relaunch(ctl)
    wait_until(lambda: len(assert_ok(ctl.request("window.list"))["windows"]) == 2)
    _, second = _logged(ctl, 2)
    _assert_each_stage_once(second, windows=2)


test_each_launch_logs_each_milestone_once_below_the_level = ported_ahead(test_each_launch_logs_each_milestone_once)
