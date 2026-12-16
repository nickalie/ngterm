"""Live sessions older than the session server's build: the ones that Reset Live Sessions offers. An app update makes them;
a run of the suite has one build, thus it dates the record of that build (`session-build.json`,
crates/ngterm-core/src/live/build_record.rs) after the sessions it made."""

from __future__ import annotations

import json
import time
from typing import TYPE_CHECKING

from agterm_conformance.wait import wait_until

if TYPE_CHECKING:
    from agterm_conformance.impls.base import Instance
    from agterm_conformance.plugin import Ctl, Launcher


def date_the_build_after_the_sessions(instance: Instance) -> int:
    """Gives the date, in the whole seconds of a session's creation time."""
    path = instance.state_dir / "session-build.json"
    record = json.loads(path.read_text())
    record["changedAt"] = int(time.time()) + 1
    path.write_text(json.dumps(record))
    return record["changedAt"]


def relaunch_with_older_sessions(launch: Launcher, ctl: Ctl) -> Ctl:
    """The app started again, with each session made before now older than the build, and each later one not."""
    dates: list[int] = []
    ctl = launch.relaunch(ctl, between=lambda: dates.append(date_the_build_after_the_sessions(ctl.instance)))
    wait_until(lambda: time.time() >= dates[0])
    return ctl
