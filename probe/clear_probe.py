"""Probe 2903: clear_probe.py <beside|alone> <exe> <out dir> <minutes>: the clear of a new profile of WebView2, step by step."""
import collections, gzip, json, os, pathlib, re, shutil, statistics, subprocess, sys, threading, time

import psutil

mode, exe, out, minutes = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3]), float(sys.argv[4])
out.mkdir(parents=True, exist_ok=True)
NATIVE = "html_overlay::webview2::native::native_tests::"
WHEEL = "deck::tests::last_frame::the_wheel_before_the_selected_session_draws_scrolls_nothing"
REAL = NATIVE + "a_real_browser_reports_local_documents_in_an_isolated_process"
end = time.monotonic() + minutes * 60
counts, lock = collections.Counter(), threading.Lock()
steps = collections.defaultdict(list)
tasks = collections.defaultdict(list)


def sample():
    """The load of the machine, each second."""
    psutil.cpu_percent()
    before = psutil.disk_io_counters()
    with open(out / "load.csv", "w") as file:
        file.write("epoch,cpu,read_ms,write_ms,reads,writes,read_mb,write_mb,free_mb,processes\n")
        while True:
            time.sleep(1)
            now = psutil.disk_io_counters()
            file.write(f"{time.time():.1f},{psutil.cpu_percent()},{now.read_time - before.read_time},{now.write_time - before.write_time},"
                       f"{now.read_count - before.read_count},{now.write_count - before.write_count},"
                       f"{(now.read_bytes - before.read_bytes) >> 20},{(now.write_bytes - before.write_bytes) >> 20},"
                       f"{psutil.virtual_memory().available >> 20},{len(psutil.pids())}\n")
            file.flush()
            before = now


def run(args, extra=None, limit=900):
    env = {k: v for k, v in os.environ.items() if not k.startswith("NGTERM_")} | (extra or {})
    try:
        done = subprocess.run([exe, *args], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=limit,
                              cwd=os.environ.get("PROBE_CWD") or None)
    except subprocess.TimeoutExpired as err:
        return 99, (err.stdout or b"").decode("utf-8", "replace") + "\nno end"
    return done.returncode, done.stdout.decode("utf-8", "replace")


def read(kind, path):
    """The times of the steps of each clear in the log of one run."""
    begun, late = {}, []
    if not path.exists():
        return late
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            got = json.loads(line)
        except ValueError:
            continue
        step, detail, at = got["step"], got["detail"], got["us"] / 1000
        name = detail.split(" ")[0]
        label = re.sub(r"-\d+$", "", name) if name.startswith("probe-all") else name
        order = {"prepared": "call", "anchor": "prepared", "profile": "anchor", "started": "profile", "answer": "started"}
        if step in order and (got["pid"], name, order[step]) in begun:
            steps[kind, label, step].append(at - begun[got["pid"], name, order[step]])
        begun[got["pid"], name, step] = at
        if step == "answer" and (got["pid"], name, "call") in begun:
            steps[kind, label, "whole"].append(at - begun[got["pid"], name, "call"])
        if step == "kind":
            begun[got["pid"], detail, "kind"] = at
        if step == "kind-answer":
            asked = " ".join(detail.split(" ")[:-1])
            if (got["pid"], asked, "kind") in begun:
                steps[kind, asked, "kind"].append(at - begun[got["pid"], asked, "kind"])
        if step in ("late", "late-end", "after-close", "process-failed", "devtools-answer"):
            late.append(f"{at:.0f} {step} {detail}")
    return late


def traced(path, kind, number, keep):
    """The tasks of the remover of browsing data in a trace, in ms."""
    for _ in range(40):
        if path.exists() and path.stat().st_size:
            break
        time.sleep(0.25)
    try:
        events = json.loads(path.read_text(encoding="utf-8", errors="replace"))
    except (OSError, ValueError) as err:
        print("no trace", err, flush=True)
        return
    events = events["traceEvents"] if isinstance(events, dict) else events
    open_, rows = {}, []
    for e in events:
        if "browsing_data" not in e.get("cat", ""):
            continue
        key = (e["pid"], e["name"], str(e.get("id", e.get("id2", ""))), e.get("scope", ""))
        if e["ph"] in "bS":
            open_[key] = (e["ts"], e.get("args", {}))
        elif e["ph"] in "eF" and key in open_:
            at, args = open_.pop(key)
            rows.append(((e["ts"] - at) / 1000, e["name"], json.dumps(args)[:80]))
        elif e["ph"] == "X":
            rows.append((e["dur"] / 1000, e["name"], json.dumps(e.get("args", {}))[:80]))
    with lock:
        for took, name, args in rows:
            tasks[kind, name, args].append(took)
        for key in open_:
            tasks[kind, "NO END " + key[1], json.dumps(open_[key][1])[:80]].append(0)
        counts[kind, "traces"] += 1
        first = counts[kind, "traces"] == 1
    if keep or first:
        with open(path, "rb") as source, gzip.open(out / f"{kind}-{number}.trace.json.gz", "wb") as target:
            shutil.copyfileobj(source, target)


def one(kind, args, number, extra=None):
    log = out / f"{kind}-{number}.steps.jsonl"
    code, text = run(args, {"PROBE_LOG": str(log)} | (extra or {}))
    with lock:
        late = read(kind, log)
        counts[kind, "runs"] += 1
        counts[kind, "answer after 15 s"] += bool(any(" late " in line for line in late))
        red = re.findall(r"^test (\S+) \.\.\. FAILED", text, re.M)
        if late:
            print("LATE", kind, number, *late, sep="\n   ", flush=True)
        if code:
            counts[kind, "fails"] += 1
            at = [line for line in text.splitlines() if "panicked at" in line][:3]
            print("RED", kind, number, "code", code, red, at, flush=True)
        if code or late:
            (out / f"{kind}-{number}.txt").write_text(text, encoding="utf-8")
    return bool(code or late)


def loop(kind, args, until=None, trace=False):
    number = 0
    while time.monotonic() < (until or end):
        number += 1
        extra, path = {}, out / f"{kind}-{number}.trace.json"
        if trace and number % 2:
            extra["PROBE_SWITCHES"] = ("--trace-startup=browsing_data,browser,base,toplevel --trace-startup-duration=900 "
                                       f"--trace-startup-format=json --trace-startup-file={path}")
        bad = one(kind, args, number, extra)
        if extra:
            traced(path, kind, number, bad)
            path.unlink(missing_ok=True)


def wheels():
    while time.monotonic() < end:
        code, _ = run(["--exact", WHEEL])
        with lock:
            counts["wheel", "runs"] += 1
            counts["wheel", "fails"] += bool(code)


def brief(values):
    values = sorted(values)
    return f"n {len(values):5}  min {values[0]:8.0f}  median {statistics.median(values):8.0f}  p95 {values[int(len(values) * .95)]:8.0f}  max {values[-1]:8.0f}"


CLEARS = ["--exact", NATIVE + "probe_clears", "--ignored", "--nocapture", "--test-threads=1"]
threading.Thread(target=sample, daemon=True).start()
if mode == "beside":
    jobs = [threading.Thread(target=loop, args=("suite", [])), threading.Thread(target=loop, args=("clears", CLEARS, None, True)),
            *(threading.Thread(target=wheels) for _ in range(4))]
    for job in jobs:
        job.start()
    for job in jobs:
        job.join()
else:
    begun = time.monotonic()
    for how in ["close", "kill0", "kill5", "kill20", "kill60", "hang"]:
        for turn in range(2 if how == "hang" else 6):
            log = out / f"death-{how}-{turn}.jsonl"
            code, text = run(["--exact", NATIVE + "probe_deaths", "--ignored", "--nocapture", "--test-threads=1"],
                             {"PROBE_LOG": str(log), "PROBE_DEATH": how}, 300)
            rows = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
            zero = next((r["us"] for r in rows if r["step"] == "death"), 0)
            shown = [f"{(r['us'] - zero) / 1000:.0f} ms {r['step']} {r['detail']}" for r in rows if r["us"] >= zero or r["step"] == "started"]
            print("DEATH", how, turn, "code", code, *shown, sep="\n   ", flush=True)
            if code:
                (out / f"death-{how}-{turn}.txt").write_text(text, encoding="utf-8")
    left = end - time.monotonic()
    loop("real", ["--exact", REAL], time.monotonic() + left * .6)
    loop("clears", CLEARS, None, True)
print("== steps, in ms (each from the step before it; whole: from the call to the answer)")
for key, values in sorted(steps.items()):
    print("STEP", f"{key[0]:7} {key[1]:28} {key[2]:9}", brief(values), flush=True)
print("== tasks of the remover, in ms")
for key, values in sorted(tasks.items(), key=lambda item: -max(item[1])):
    print("TASK", f"{key[0]:7} {key[1]:40} {key[2]:60}", brief(values), flush=True)
for key, value in sorted(counts.items()):
    print("COUNT", *key, value, flush=True)
