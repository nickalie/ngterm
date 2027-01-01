"""Probe only: the time of a quit's save on a busy disk, with the save on the main thread and with the writer."""
import json, os, re, threading, time
from datetime import datetime
import pytest
from agterm_conformance.match import assert_ok

MARK = re.compile(r"^(\S+)Z .*quit: (it starts|the state is saved)", re.M)

def _load(folder, stop):
    block = os.urandom(8 << 20); n = 0
    while not stop.is_set():
        path = folder / f"load-{threading.get_ident()}-{n % 8}"; n += 1
        with open(path, "wb") as out:
            out.write(block); out.flush(); os.fsync(out.fileno())

@pytest.mark.parametrize("mode", ["sync", "writer"])
def test_quits(launch, tmp_path, mode):
    ctl = launch(); state = ctl.instance.state_dir
    for name in ("a", "b"): assert_ok(ctl.request("window.new", name=name))
    def between():
        if mode == "sync": (state / "probe-sync").write_text("")
        else: (state / "probe-sync").unlink(missing_ok=True)
    stop = threading.Event()
    load = [threading.Thread(target=_load, args=(tmp_path, stop), daemon=True) for _ in range(3)]
    ctl = launch.relaunch(ctl, between=between)
    for thread in load: thread.start()
    end = time.monotonic() + 420; lost = 0; failed = None
    while time.monotonic() < end:
        name = f"n{time.monotonic_ns()}"
        assert_ok(ctl.request("window.new", name=name)); made = name
        try: ctl = launch.relaunch(ctl)
        except Exception as error: failed = error; break
        windows = assert_ok(ctl.request("window.list"))["windows"]
        lost += made not in [w["name"] for w in windows]
        for w in windows:
            if w["name"] == made: assert_ok(ctl.request("window.delete", w["id"]))
    stop.set()
    took, begun = [], None
    text = "".join((state / n).read_text(encoding="utf-8", errors="replace") for n in ("ngterm.log.1", "ngterm.log") if (state / n).exists())
    for at, what in MARK.findall(text):
        at = datetime.fromisoformat(at[:26])
        if what == "it starts": begun = at
        elif begun: took.append((at - begun).total_seconds()); begun = None
    took.sort(); n = len(took)
    line = f"PROBE {mode}: {n} quits, save p50 {took[n//2]:.3f} s, p90 {took[n*9//10]:.3f} s, max {took[-1]:.3f} s, last state lost {lost}, {failed!r}"
    with open(os.environ["PROBE_OUT"], "a") as out: out.write(line + "\n")
    assert n > 5 and lost == 0 and failed is None, line
