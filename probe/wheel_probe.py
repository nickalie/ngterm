"""Probe 2947: wheel_probe.py <mode> <exe> <out dir> <minutes>. Old (PROBE_OLD_WAKE=1) and new code take turns."""
import collections, os, pathlib, re, subprocess, sys, threading, time

mode, exe, out, minutes = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3]), float(sys.argv[4])
out.mkdir(parents=True, exist_ok=True)
end = time.monotonic() + minutes * 60
TEST = "deck::tests::last_frame::the_wheel_before_the_selected_session_draws_scrolls_nothing"
counts, lock = collections.Counter(), threading.Lock()


def run(arm, args, extra=None):
    env = dict(os.environ, **(extra or {}))
    env.pop("PROBE_OLD_WAKE", None)
    if arm == "old":
        env["PROBE_OLD_WAKE"] = "1"
    done = subprocess.run([exe, *args], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=900,
                          cwd=os.environ.get("PROBE_CWD") or None)
    return done.returncode, done.stdout.decode("utf-8", "replace")


def note(kind, arm, code, text):
    with lock:
        counts[kind, arm, "runs"] += 1
        if code:
            counts[kind, arm, "fails"] += 1
            n = counts[kind, arm, "fails"]
            (out / f"{kind}-{arm}-{n}.txt").write_text(text, encoding="utf-8")
            if kind == "suite":
                print("SUITE", arm, re.findall(r"^test (\S+) \.\.\. FAILED", text, re.M), flush=True)
            if "timed out waiting for" in text:
                at = text.index("timed out waiting for")
                print(f"=== {kind} {arm} {n}\n{text[max(0, at - 300):at + 2500]}", flush=True)


def wheel(kind, offset):
    turn = offset
    while time.monotonic() < end:
        arm = ("old", "new")[turn % 2]
        turn += 1
        note(kind, arm, *run(arm, ["--exact", TEST]))


def suite():
    turn = 0
    while time.monotonic() < end:
        arm = ("old", "new")[turn % 2]
        turn += 1
        note("suite", arm, *run(arm, []))


if mode == "lines":
    turn = 0
    while time.monotonic() < end:
        arm = ("old", "new")[turn % 2]
        turn += 1
        threads = ("1", "4", "12")[turn // 2 % 3]
        code, text = run(arm, ["--ignored", "--exact", "lines", "--nocapture"], {"PROBE_SECONDS": "50", "PROBE_THREADS": threads})
        print("ARM", arm, "threads", threads, "code", code, flush=True)
        for line in re.findall(r"(?:STALL|LINES) .*", text):
            if line.startswith("STALL"):
                print(line[:600], flush=True)
            else:
                for key, value in re.findall(r"(\w+)=(\d+)", line):
                    counts["lines", arm, threads, key] += int(value)
else:
    jobs = [threading.Thread(target=wheel, args=("alone", 0))] if mode == "alone" else [
        threading.Thread(target=suite), *(threading.Thread(target=wheel, args=("beside", n)) for n in range(4))]
    for job in jobs:
        job.start()
    for job in jobs:
        job.join()
for key, value in sorted(counts.items()):
    print("COUNT", *key, value, flush=True)
