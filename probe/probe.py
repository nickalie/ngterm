"""probe.py <beside|alone> <exe> <out> <minutes>: the real browser test, with and without a load."""
import collections, os, pathlib, re, subprocess, sys, threading, time
import psutil
mode, exe, out, minutes = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3]), float(sys.argv[4])
out.mkdir(parents=True, exist_ok=True)
REAL = "html_overlay::webview2::native::native_tests::a_real_browser_reports_local_documents_in_an_isolated_process"
WHEEL = "deck::tests::last_frame::the_wheel_before_the_selected_session_draws_scrolls_nothing"
end = time.monotonic() + minutes * 60
counts, lock, waits = collections.Counter(), threading.Lock(), collections.defaultdict(list)
load = []

def sample():
    psutil.cpu_percent()
    while True:
        time.sleep(1)
        load.append(psutil.cpu_percent())

def loop(kind, args):
    n = 0
    while time.monotonic() < end:
        n += 1
        log = out / f"{kind}-{n}.waits"
        env = {k: v for k, v in os.environ.items() if not k.startswith("NGTERM_")} | {"PROBE_LOG": str(log)}
        try:
            p = subprocess.run([exe, *args], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=1200, cwd=os.environ["PROBE_CWD"])
            code, text = p.returncode, p.stdout.decode("utf-8", "replace")
        except subprocess.TimeoutExpired as e:
            code, text = 99, (e.stdout or b"").decode("utf-8", "replace") + "\nno end"
        with lock:
            counts[kind, "runs"] += 1
            if kind != "wheel":
                took = [l.split(" ", 2) for l in log.read_text().splitlines()] if log.exists() else []
                for line, ms, how in took:
                    waits[kind, int(line), how].append(int(ms))
                counts[kind, "runs of the real test"] += ("test " + REAL + " ... ok") in text or ("test " + REAL + " ... FAILED") in text
                counts[kind, "runs with a wait over 15 s"] += any(int(ms) > 15000 for _, ms, _ in took)
            if code:
                counts[kind, "fails"] += 1
                red = re.findall(r"^test (\S+) \.\.\. FAILED", text, re.M)
                counts[kind, "fails of the real test"] += REAL in red
                lines = text.splitlines()
                print("RED", kind, n, "code", code, red, [" | ".join(lines[i:i + 2])[:300] for i, l in enumerate(lines) if "panicked at" in l][:4], flush=True)
                (out / f"{kind}-{n}.txt").write_text(text, encoding="utf-8")

threading.Thread(target=sample, daemon=True).start()
real, wheel = ("real", ["--exact", REAL]), ("wheel", ["--exact", WHEEL])
# one copy of the real test at a time: it pastes from the clipboard of the machine
jobs = {"beside": [real, ("rest", ["--skip", REAL])] + [wheel] * 4, "suite": [("suite", [])] + [wheel] * 5, "alone": [real]}[mode]
threads = [threading.Thread(target=loop, args=j) for j in jobs]
for t in threads: t.start()
for t in threads: t.join()
load.sort()
print("CPU median", load[len(load) // 2], "p5", load[len(load) // 20])
print("== waits over 2 s, in ms, by the line of the test (0: the release of the folder)")
for key, v in sorted(waits.items()):
    v.sort()
    print("WAIT", *key, "n", len(v), "median", v[len(v) // 2], "p95", v[int(len(v) * .95)], "max", v[-1], "over 15 s", sum(x > 15000 for x in v), flush=True)
for key, v in sorted(counts.items()): print("COUNT", *key, v, flush=True)
