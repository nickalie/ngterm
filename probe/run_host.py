"""PROBE 2940: run_host.py EXE OUT ROUNDS SECONDS packets|keys LABEL [reader]"""

import subprocess
import sys
from pathlib import Path

exe, out, rounds, seconds, how, label, *reader = sys.argv[1:]
host = subprocess.Popen([exe, out, rounds, seconds, how, label])
reads = None
if reader:
    reads = subprocess.Popen([sys.executable, str(Path(__file__).with_name("reader.py")), str(host.pid), seconds])
try:
    print("host exit", host.wait(timeout=float(seconds) + 120))
finally:
    for process in (host, reads):
        if process and process.poll() is None:
            process.kill()
