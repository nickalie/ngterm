"""Probe 2914: the wait for the tracking lists in cold starts of WebView2, per variant, and the price in memory."""
import ctypes, http.server, json, math, mmap, os, queue, random, re, shutil, statistics, subprocess, sys, threading, time
from ctypes import wintypes
from pathlib import Path

import psutil

EXE, OUT = sys.argv[1], Path(sys.argv[2])
OUT.mkdir(parents=True, exist_ok=True)
DATA = OUT.parent / "probe-data"
DATA.mkdir(exist_ok=True)
RUNTIME = max((p for p in Path(r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application").iterdir() if p.name[0].isdigit()),
              key=lambda p: [int(n) for n in p.name.split(".")])
LISTS = RUNTIME / "Trust Protection Lists"
STALL = 4500
WEB = 18080
kernel = ctypes.WinDLL("kernel32", use_last_error=True)
kernel.CreateFileW.restype = wintypes.HANDLE
kernel.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
kernel.CloseHandle.argtypes = [wintypes.HANDLE]


def files(folder):
    return [p for p in folder.rglob("*") if p.is_file()]


def evict(paths):
    """An open without buffering drops a file's cached pages."""
    for path in paths:
        handle = kernel.CreateFileW(str(path), 0x80000000, 7, None, 3, 0x20000000, None)
        if handle != wintypes.HANDLE(-1).value:
            kernel.CloseHandle(handle)


def read(paths):
    begun = time.perf_counter()
    size = sum(len(p.read_bytes()) for p in paths)
    return (time.perf_counter() - begun) * 1000, size


def privilege(name):
    advapi = ctypes.WinDLL("advapi32", use_last_error=True)

    class Privileges(ctypes.Structure):
        _pack_ = 4
        _fields_ = [("count", wintypes.DWORD), ("luid", ctypes.c_int64), ("attributes", wintypes.DWORD)]

    kernel.GetCurrentProcess.restype = wintypes.HANDLE
    token = wintypes.HANDLE()
    advapi.OpenProcessToken.argtypes = [wintypes.HANDLE, wintypes.DWORD, ctypes.POINTER(wintypes.HANDLE)]
    advapi.OpenProcessToken(kernel.GetCurrentProcess(), 0x28, ctypes.byref(token))
    wanted = Privileges(1, 0, 2)
    luid = ctypes.c_int64()
    advapi.LookupPrivilegeValueW(None, name, ctypes.byref(luid))
    wanted.luid = luid.value
    advapi.AdjustTokenPrivileges.argtypes = [wintypes.HANDLE, wintypes.BOOL, ctypes.c_void_p, wintypes.DWORD, ctypes.c_void_p, ctypes.c_void_p]
    advapi.AdjustTokenPrivileges(token, False, ctypes.byref(wanted), 0, None, None)


def purge():
    """Writes the changed pages and drops the whole standby list: each file is cold, as after a boot."""
    status = []
    for command in (3, 4):
        value = ctypes.c_int(command)
        status.append(ctypes.WinDLL("ntdll").NtSetSystemInformation(80, ctypes.byref(value), 4) & 0xFFFFFFFF)
    return status


def browsers():
    found = []
    for process in psutil.process_iter(["name"]):
        if process.info["name"] == "msedgewebview2.exe":
            found.append(process)
    return found


class Driver:
    def __init__(self):
        env = {k: v for k, v in os.environ.items() if not k.startswith("NGTERM_")} | {"PROBE_LISTS": str(LISTS)}
        self.process = subprocess.Popen([EXE, "--exact", "html_overlay::webview2::native::native_tests::probe_starts", "--ignored",
                                         "--nocapture", "--test-threads=1"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=open(OUT / "driver.err", "a"), text=True, encoding="utf-8", errors="replace")
        self.lines = queue.Queue()
        threading.Thread(target=self.pump, daemon=True).start()

    def pump(self):
        for line in self.process.stdout:
            if "PROBE {" in line:
                self.lines.put(json.loads(line.split("PROBE ", 1)[1]))
        self.lines.put(None)

    def ask(self, line):
        self.process.stdin.write(line + "\n")
        self.process.stdin.flush()
        got = self.lines.get(timeout=90)
        if got is None:
            raise SystemExit("the driver ended: " + (OUT / "driver.err").read_text(errors="replace")[-3000:])
        return got

    def open(self, variant, folder, profile="page-1", private=True, address="", switches=""):
        return self.ask(f"open|{variant}|{folder}|{profile}|{int(private)}|{address}|{switches}")

    def close(self):
        self.ask("close")
        until = time.time() + 20
        while browsers() and time.time() < until:
            time.sleep(0.05)
        for process in browsers():
            print("   a browser stayed 20 s", process.pid, flush=True)
            process.kill()


def brief(values):
    return f"{min(values):.0f}/{statistics.median(values):.0f}/{max(values):.0f}" if values else "-"


def bound(hits, count):
    """The 95 % upper bound of a rate (Clopper-Pearson, by bisection)."""
    low, high = hits / count, 1.0
    for _ in range(50):
        rate = (low + high) / 2
        tail = sum(math.comb(count, k) * rate**k * (1 - rate) ** (count - k) for k in range(hits + 1))
        low, high = (rate, high) if tail > 0.05 else (low, rate)
    return 100 * low


def flat(value, path=""):
    if isinstance(value, dict):
        for key, inner in value.items():
            yield from flat(inner, f"{path}.{key}" if path else key)
    else:
        yield path, value


def preferences(folder, profile):
    return json.loads((folder / "EBWebView" / f"WV2Profile_{profile}" / "Preferences").read_text(encoding="utf-8"))


SEED = {}


def learn(driver):
    """What the level None writes into a profile: the settings of two saved profiles, one with the level set."""
    folder = DATA / "learn"
    driver.open("on", folder, "plain", False)
    got = driver.open("on", folder, "none", False)
    set_level = driver.ask("none")
    time.sleep(2)
    driver.close()
    plain, none = dict(flat(preferences(folder, "plain"))), dict(flat(preferences(folder, "none")))
    print("level before", got["level"], "after", set_level["level"], flush=True)
    for key in sorted(none):
        if plain.get(key, "absent") != none[key]:
            print("   differs:", key, str(plain.get(key, "absent"))[:60], "->", str(none[key])[:60], flush=True)
            if "track" in key.lower():
                SEED[key] = none[key]
    print("SEED", SEED, flush=True)
    secure = folder / "EBWebView" / "WV2Profile_none" / "Secure Preferences"
    if secure.exists():
        print("   in Secure Preferences:", "track" in secure.read_text(errors="replace").lower(), flush=True)
    again = driver.open("on", folder, "none", False)
    print("level in the next browser", again["level"], flush=True)
    driver.close()
    for root in (folder / "EBWebView").iterdir():
        if "rust" in root.name:
            print("   in the data folder:", root.name, [str(p.relative_to(root)) for p in files(root)][:20], flush=True)


def seeded(folder, profile):
    value = {}
    for key, leaf in SEED.items():
        at = value
        *parents, last = key.split(".")
        for name in parents:
            at = at.setdefault(name, {})
        at[last] = leaf
    target = folder / "EBWebView" / f"WV2Profile_{profile}"
    target.mkdir(parents=True)
    (target / "Preferences").write_text(json.dumps(value))


def waits(path):
    """The waits for the lists and the parses of them in a trace, in ms."""
    for _ in range(40):
        if path.exists() and path.stat().st_size:
            break
        time.sleep(0.25)
    events = json.loads(path.read_text(encoding="utf-8", errors="replace"))
    events = events["traceEvents"] if isinstance(events, dict) else events
    found = {"wait": [], "parse": [], "long": []}
    browser = [e["pid"] for e in events if e.get("name") == "thread_name" and e["args"]["name"] == "CrBrowserMain"]
    for e in events:
        if e.get("ph") == "X" and e["pid"] in browser:
            text = json.dumps(e.get("args", {}))
            if "EnsureTrackingListsParsed" in text and "BlockingCall" in e["name"]:
                found["wait"].append(round(e["dur"] / 1000, 1))
            if "ParseTrackingListsFromDisk" in text and e["name"] == "ThreadPool_RunTask":
                found["parse"].append(round(e["dur"] / 1000, 1))
    main = {(e["pid"], e["tid"]) for e in events if e.get("name") == "thread_name" and e["args"]["name"] == "CrBrowserMain"}
    starts = [e["ts"] for e in events if e.get("ts") and (e["pid"], e["tid"]) in main]
    slices = sorted((e for e in events if e.get("ph") == "X" and (e["pid"], e["tid"]) in main), key=lambda e: e["ts"])
    end = None
    for e in slices:
        at = round((e["ts"] - min(starts)) / 1000)
        if end and e["ts"] - end > 700_000:
            found["long"].append(f"no task for {(e['ts'] - end) / 1000:.0f} ms before {at}")
        end = max(end or 0, e["ts"] + e.get("dur", 0))
        args = e.get("args", {})
        if e.get("dur", 0) > 700_000 and ("src_func" in args or "Blocking" in e["name"]):
            found["long"].append(f"{args.get('src_func', e['name'])} {e['dur'] / 1000:.0f} ms, cpu {e.get('tdur', 0) / 1000:.0f}, at {at}")
    found["long"] = found["long"][:6]
    return found


ROWS = []


def start(driver, mode, variant, number, trace=False, address=""):
    folder = DATA / f"{mode}-{variant}-{number}"
    folder.mkdir()
    if variant == "seeded":
        seeded(folder, "page-1")
    if mode == "cold-lists":
        evict(files(LISTS))
    elif mode == "cold-all":
        purge()
    path = folder / "trace.json"
    switches = ("--trace-startup=toplevel,base --trace-startup-duration=60 --trace-startup-format=json "
                f"--trace-startup-file={path}") if trace else ""
    got = driver.open(variant, folder, address=address, switches=switches)
    driver.close()
    got |= {"mode": mode, "variant": variant, "trace": trace}
    if trace:
        try:
            got |= waits(path)
        except (OSError, ValueError) as err:
            got["lost"] = str(err)
    ROWS.append(got)
    shutil.rmtree(folder, ignore_errors=True)


def compare(driver, mode, variants, rounds, limit, trace=False, address=""):
    """Each round has every variant once, in a new order."""
    first, until = len(ROWS), time.time() + limit
    for number in range(rounds):
        for variant in random.sample(variants, len(variants)):
            start(driver, mode, variant, number, trace, address)
        if time.time() > until:
            break
    print(f"== {mode}{' with a trace' if trace else ''}", flush=True)
    for variant in variants:
        rows = [r for r in ROWS[first:] if r["variant"] == variant]
        slow = [r for r in rows if r["loaded"] > STALL]
        line = (f"   {variant:7} starts {len(rows):3}  stalls {len(slow):3}  (95 % bound of the rate {bound(len(slow), len(rows)):.1f} %)"
                f"  loaded {brief([r['loaded'] for r in rows])}  level {sorted({r['level'] for r in rows})}"
                f"  failed {sum(not r['success'] for r in rows)}")
        if variant == "ahead":
            line += f"  read ahead {brief([r['ahead'] for r in rows])} ms"
        if trace:
            line += (f"  waits {[w for r in rows for w in r.get('wait', [])]}  parse {brief([p for r in rows for p in r.get('parse', [])])}"
                     f"  no trace {sum('lost' in r for r in rows)}")
        print(line, flush=True)
    (OUT / "starts.json").write_text(json.dumps(ROWS, indent=0))


def memory():
    total, count = 0, 0
    for process in browsers():
        try:
            total += process.memory_info().private / 2**20
            count += 1
        except psutil.Error:
            pass
    return total, count


def price(driver, rounds):
    url = f"http://127.0.0.1:{WEB}/page"
    layouts = {
        "one text page, protection on": [("on", "a", "")],
        "one text page, protection off": [("off", "a", "")],
        "one URL page, protection on": [("on", "a", url)],
        "text and URL page, one environment": [("on", "a", ""), ("on", "a", url)],
        "text and URL page, two environments": [("off", "b", ""), ("on", "a", url)],
    }
    got = {name: [] for name in layouts}
    for number in range(rounds):
        for name in random.sample(list(layouts), len(layouts)):
            folder = DATA / f"price-{number}-{abs(hash(name))}"
            for index, (variant, place, address) in enumerate(layouts[name]):
                driver.open(variant, folder / place, f"page-{index}", address=address)
            time.sleep(5)
            got[name].append(memory())
            driver.close()
            shutil.rmtree(folder, ignore_errors=True)
    print("== the price: private MB min/median/max, processes", flush=True)
    for name, values in got.items():
        print(f"   {name:38} {brief([v[0] for v in values])} MB  {brief([v[1] for v in values])} processes", flush=True)


class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"<!doctype html><title>page</title><p>page"
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def names():
    """The names in the browser's library that speak of the lists: a switch or a feature may be among them."""
    with open(RUNTIME / "msedge.dll", "rb") as file, mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as data:
        found = {m.group().decode() for m in re.finditer(rb"[\x20-\x7e]{6,90}", data)
                 if re.search(rb"(?i)tracking.?(prev|prot|list)|trust.?protection", m.group())}
    (OUT / "names.txt").write_text("\n".join(sorted(found)), encoding="utf-8")
    shown = [n for n in sorted(found) if re.fullmatch(r"[A-Za-z0-9_.-]+", n) and re.match(r"(ms|k[A-Z]|enable|disable|edge[-_]|Edge)", n)]
    print("== names", len(found), shown[:90], flush=True)


def main():
    threading.Thread(target=http.server.ThreadingHTTPServer(("127.0.0.1", WEB), Page).serve_forever, daemon=True).start()
    part = sys.argv[3]
    privilege("SeProfileSingleProcessPrivilege")
    print("runtime", RUNTIME.name, "cpus", os.cpu_count(), flush=True)
    for path in files(LISTS):
        print("   ", path.relative_to(LISTS), path.stat().st_size, flush=True)
    evict(files(LISTS))
    cold, size = read(files(LISTS))
    print(f"lists: {size} bytes, read cold {cold:.1f} ms, warm {read(files(LISTS))[0]:.1f} ms; purge status {purge()}", flush=True)
    random.seed(2914)
    driver = Driver()
    web = f"http://127.0.0.1:{WEB}/page"
    for turn in range(10):
        compare(driver, "cold-all", ["local"] * 1 + ["web"], 1, 60, trace=True, address=web)
        compare(driver, "cold-all", ["local"], 6, 120, trace=True)
    print("== all", flush=True)
    for variant in ("local", "web"):
        rows = [r for r in ROWS if r["variant"] == variant and "lost" not in r]
        waited = [r for r in rows if r["wait"]]
        slow = [r for r in rows if r["loaded"] > 2500]
        print(f"   {variant}: starts with a trace {len(rows)}, with a wait for the lists {len(waited)} (95 % bound {bound(len(waited), len(rows)):.1f} %), "
              f"with a parse of them {sum(bool(r['parse']) for r in rows)}, loaded {brief([r['loaded'] for r in rows])}, over 2.5 s {len(slow)}", flush=True)
        for r in slow:
            if variant == "local" or not r["wait"]:
                print("      slow:", r["loaded"], "waits", r["wait"], "main thread", r["long"], flush=True)
    print("   lost traces", sum("lost" in r for r in ROWS), flush=True)
    driver.process.stdin.close()


main()
