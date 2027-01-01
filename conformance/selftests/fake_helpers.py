"""Finds the stand-in westons and dbus-daemons that a self-test left running (fake_compositor.py, fake_session_bus.py)."""

import os
import signal
from pathlib import Path

from agterm_conformance.impls import base


def end_left(program: Path) -> list[str]:
    """Kills each process of the stand-in `program` that started since the last call and still runs, and names them."""
    record = program.with_name("started")
    if not record.exists():
        return []
    started = dict(line.split(" ", 1) for line in record.read_text().splitlines())
    record.unlink()
    left = [pid for pid, _, _, words in base.processes() if started.get(str(pid)) in words]
    for pid in left:
        os.kill(pid, signal.SIGKILL)
    return [f"{program.name} {pid}" for pid in left]
