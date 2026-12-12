"""A process's children and parent on Linux and macOS: Linux reads /proc, which macOS does not have, so there `ps`
reads the process table. Tests reach no process of their own (selftests/test_isolation.py), so they read it here."""

from __future__ import annotations

import os
import subprocess
import sys
from dataclasses import dataclass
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


@dataclass(frozen=True)
class Process:
    """One row of the process table: its parent, whether it has a controlling terminal, and its argv (on macOS the
    command line split at spaces)."""

    pid: int
    parent: int
    terminal: bool
    argv: tuple[str, ...]


def table() -> list[Process]:
    """Every running process this user can read."""
    if not LINUX:
        # -ww: without it ps cuts the command line at $COLUMNS
        listed = subprocess.run(
            ["ps", "-A", "-ww", "-o", "pid=,ppid=,tty=,args="], capture_output=True, text=True, check=True
        )
        rows = []
        for line in listed.stdout.splitlines():
            fields = line.split(None, 3)
            if len(fields) < 3:
                continue
            command = fields[3].split() if len(fields) == 4 else []
            rows.append(Process(int(fields[0]), int(fields[1]), fields[2] not in ("?", "??", "-"), tuple(command)))
        return rows
    rows = []
    for entry in os.listdir("/proc"):
        if not entry.isdigit():
            continue
        try:
            with open(f"/proc/{entry}/stat") as stat:
                fields = stat.read().rsplit(")", 1)[1].split()
            argv = Path(f"/proc/{entry}/cmdline").read_bytes().split(b"\0")
        except OSError:
            continue
        command = tuple(word.decode(errors="replace") for word in argv if word)
        rows.append(Process(int(entry), int(fields[1]), int(fields[4]) != 0, command))
    return rows
