"""Every test module collects without the POSIX-only names of Python: one that does not stops each Windows shard."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

CONFORMANCE = Path(__file__).parents[1]
# Takes the names away after the harness is imported, since it chooses its POSIX parts by `sys.platform`.
COLLECT = """
import os, signal, sys
import pytest

WINDOWS_SIGNALS = {"SIGABRT", "SIGFPE", "SIGILL", "SIGINT", "SIGSEGV", "SIGTERM"}

class NoPosixNames:
    def pytest_collection(self):
        import agterm_conformance.impls

        for name in [each.name for each in signal.Signals if each.name not in WINDOWS_SIGNALS]:
            delattr(signal, name)
        for name in ("fork", "geteuid", "getpgid", "getuid", "killpg", "mkfifo", "openpty", "setsid", "uname"):
            delattr(os, name)
        for name in ("fcntl", "grp", "pty", "pwd", "resource", "termios", "tty"):
            sys.modules[name] = None

sys.exit(pytest.main(sys.argv[1:], plugins=[NoPosixNames()]))
"""


@pytest.mark.skipif(sys.platform == "win32", reason="the names are not there to take away")
def test_every_test_module_collects_without_the_posix_only_names() -> None:
    options = ["--impl", "rust", "--collect-only", "-q", "-p", "no:cacheprovider"]
    env = {**os.environ, "PYTHONPATH": str(CONFORMANCE)}
    done = subprocess.run(
        [sys.executable, "-c", COLLECT, "tests", *options], cwd=CONFORMANCE, env=env, capture_output=True, text=True
    )
    assert done.returncode == pytest.ExitCode.OK, done.stdout[-4000:] + done.stderr
