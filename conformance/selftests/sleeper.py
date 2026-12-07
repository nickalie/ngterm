"""A stand-in for a program of the build that the process table names: a real executable under the build's name that
sleeps."""

import shutil
import subprocess
import sys
from pathlib import Path

SLEEP_IN_PYTHON = "import sys, time; time.sleep(float(sys.argv[1]))"


def install_sleeper(program: Path) -> list[str]:
    """Puts at `program` an executable that sleeps for its last argument's seconds under any file name, and gives the
    command before those seconds: `sleep`, or where that is a multicall binary that refuses a name it does not know
    (uutils coreutils, BusyBox), `gnusleep`, this interpreter last."""
    candidates = (
        (shutil.which("sleep"), []),
        (shutil.which("gnusleep"), []),
        (sys.executable, ["-c", SLEEP_IN_PYTHON]),
    )
    for source, options in candidates:
        if not source:
            continue
        shutil.copy2(source, program)
        command = [str(program), *options]
        if subprocess.run([*command, "0"], stdin=subprocess.DEVNULL, capture_output=True, check=False).returncode == 0:
            return command
    raise RuntimeError(f"no program here sleeps under the name {program.name}")
