"""A process's children, parent and identity on Linux and macOS: for the children and the parent Linux reads /proc,
which macOS does not have, so there `ps` reads the process table; `ps` reads the identity on both. Tests reach no
process of their own (selftests/test_isolation.py), so they read it here."""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

LINUX = sys.platform.startswith("linux")


def children(pid: int) -> set[int]:
    """The pids whose parent is `pid`, an empty set when it has none or is gone."""
    if not LINUX:
        listed = subprocess.run(["ps", "-A", "-o", "pid=,ppid="], capture_output=True, text=True, check=True)
        rows = (line.split() for line in listed.stdout.splitlines())
        return {int(child) for child, parent in rows if int(parent) == pid}
    found: set[int] = set()
    try:
        tasks = os.listdir(f"/proc/{pid}/task")
    except OSError:
        return found
    for task in tasks:
        try:
            found |= {int(child) for child in Path(f"/proc/{pid}/task/{task}/children").read_text().split()}
        except OSError:
            pass
    return found


def parent(pid: int) -> int:
    """The parent pid of the running process `pid`."""
    if not LINUX:
        listed = subprocess.run(["ps", "-o", "ppid=", "-p", str(pid)], capture_output=True, text=True, check=True)
        return int(listed.stdout)
    with open(f"/proc/{pid}/stat") as stat:
        return int(stat.read().rsplit(")", 1)[1].split()[1])


def identity(pid: int) -> tuple[str, str] | None:
    """The start time and state (`ps`'s `lstart` and `stat`, `T…` when stopped) of `pid`; `None` once it is gone, a
    zombie included: a container's first process may never reap one. A pid is the same process while its start time
    is."""
    listed = subprocess.run(["ps", "-o", "lstart=,stat=", "-p", str(pid)], capture_output=True, text=True, check=False)
    started, _, state = listed.stdout.strip().rpartition(" ")
    return (started.strip(), state) if started and not state.startswith("Z") else None
