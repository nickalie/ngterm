"""Probe 1377: the cost of a warm profile, and the click test before and after its correction."""
import ctypes, json, os, re, socket, statistics, subprocess, sys, threading, time
from ctypes import wintypes
from pathlib import Path

EXE, OUT = sys.argv[1], Path(sys.argv[2])
OUT.mkdir(parents=True, exist_ok=True)
WEB, SOCKS = 18080, 18081
seen, lock = [], threading.Lock()


def note(what, line):
    with lock:
        seen.append((time.time() * 1000, what, line))


PAGES = {}


def answer(conn, port):
    conn.settimeout(5)
    try:
        data = b""
        while b"\r\n\r\n" not in data:
            chunk = conn.recv(4096)
            if not chunk:
                return
            data += chunk
        line = data.split(b"\r\n", 1)[0].decode("latin1")
        note(f"http:{port}", line)
        target = line.split(" ")[1]
        kind, body = "text/html", "<title>page</title>ok"
        if target.endswith(".pac") or target.endswith("wpad.dat"):
            kind = "application/x-ns-proxy-autoconfig"
            how = f"SOCKS5 127.0.0.1:{SOCKS}" if "socks" in target else f"PROXY 127.0.0.1:{WEB}"
            body = f'function FindProxyForURL(url, host) {{ if (host == "other.test") return "{how}"; return "DIRECT"; }}'
        elif target.endswith("/tick"):
            body = "<title>tick</title><script>setInterval(() => chrome.webview.postMessage('tick'), 20)</script>"
        elif "/input/" in target:
            body = PAGES["render"](target)
        conn.sendall(f"HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {len(body)}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}".encode())
    except OSError:
        pass
    finally:
        conn.close()


def socks(conn, _):
    conn.settimeout(5)
    try:
        first = conn.recv(1)
        note("socks", f"version {first[0] if first else None}")
    except OSError:
        pass
    finally:
        conn.close()


def listen(port, serve):
    server = socket.socket()
    server.bind(("127.0.0.1", port))
    server.listen(64)

    def loop():
        while True:
            conn, _ = server.accept()
            threading.Thread(target=serve, args=(conn, port), daemon=True).start()

    threading.Thread(target=loop, daemon=True).start()


# MARK: the system's proxy (WinINet's per-connection options, which WinHTTP and Chromium read)
class Option(ctypes.Structure):
    class Value(ctypes.Union):
        _fields_ = [("number", wintypes.DWORD), ("text", wintypes.LPWSTR), ("time", wintypes.FILETIME)]

    _fields_ = [("option", wintypes.DWORD), ("value", Value)]


class Options(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("connection", wintypes.LPWSTR), ("count", wintypes.DWORD),
                ("error", wintypes.DWORD), ("options", ctypes.POINTER(Option))]


def system_proxy(flags, server="", bypass="", pac=""):
    items = (Option * 4)()
    items[0].option, items[0].value.number = 1, flags
    items[1].option, items[1].value.text = 2, server
    items[2].option, items[2].value.text = 3, bypass
    items[3].option, items[3].value.text = 4, pac
    options = Options(ctypes.sizeof(Options), None, 4, 0, items)
    wininet = ctypes.WinDLL("wininet", use_last_error=True)
    if not wininet.InternetSetOptionW(None, 75, ctypes.byref(options), ctypes.sizeof(options)):
        raise ctypes.WinError(ctypes.get_last_error())
    wininet.InternetSetOptionW(None, 39, None, 0)
    wininet.InternetSetOptionW(None, 37, None, 0)


HOSTS = Path(os.environ["SystemRoot"]) / "System32/drivers/etc/hosts"
HOSTS_TEXT = HOSTS.read_text()


def wpad_host(on):
    HOSTS.write_text(HOSTS_TEXT + ("\n127.0.0.1 wpad\n" if on else ""))
    subprocess.run(["ipconfig", "/flushdns"], capture_output=True)


DIRECT, MANUAL, PAC, DETECT = 1, 2, 4, 8
CONFIGS = {
    "detect": lambda: system_proxy(DIRECT | DETECT),
    "off": lambda: system_proxy(DIRECT),
    "manual": lambda: system_proxy(DIRECT | MANUAL, server=f"127.0.0.1:{WEB}", bypass="<local>"),
    "pac": lambda: system_proxy(DIRECT | PAC, pac=f"http://127.0.0.1:{WEB}/proxy.pac"),
    "pac-socks5": lambda: system_proxy(DIRECT | PAC, pac=f"http://127.0.0.1:{WEB}/socks.pac"),
    "detect+manual": lambda: system_proxy(DIRECT | DETECT | MANUAL, server=f"127.0.0.1:{WEB}", bypass="<local>"),
    "wpad": lambda: (wpad_host(True), system_proxy(DIRECT | DETECT)),
}
SWITCHES = {
    "today": ("", ""),
    "bypass-list": ("", "--proxy-bypass-list=127.0.0.1;localhost;[::1]"),
    "system-resolver": ("SystemProxyResolver,", "--use-system-proxy-resolver"),
    "winhttp-resolver": ("", "--winhttp-proxy-resolver"),
    "no-proxy": ("", "--no-proxy-server"),
}


def run(test, plan, features, switches, log, limit=400):
    env = {k: v for k, v in os.environ.items() if not k.startswith("NGTERM_")}
    env |= {"PROBE_PLAN": "\n".join(plan), "PROBE_FEATURES": features, "PROBE_SWITCHES": switches}
    with open(OUT / f"{log}.err", "w") as err:
        try:
            done = subprocess.run([EXE, "--exact", f"html_overlay::webview2::native::native_tests::{test}", "--ignored",
                                   "--nocapture", "--test-threads=1"], env=env, stdout=subprocess.PIPE, stderr=err,
                                  text=True, timeout=limit)
            text = done.stdout
        except subprocess.TimeoutExpired as late:
            text = (late.stdout or b"").decode() if isinstance(late.stdout, bytes) else late.stdout or ""
            print(f"  {log}: no end in {limit} s", flush=True)
    return [json.loads(line.split("PROBE ", 1)[1]) for line in text.splitlines() if "PROBE {" in line]


def brief(values):
    values = [round(v) for v in values if v is not None]
    return f"{min(values)}/{round(statistics.median(values))}/{max(values)}" if values else "-"


def netlog(path):
    """The waits for the PAC decision in the net-log, in ms, and the last proxy settings in force."""
    try:
        text = path.read_text(errors="replace")
        try:
            log = json.loads(text)
        except ValueError:
            log = json.loads(text.rstrip().rstrip(",") + "]}")
    except (OSError, ValueError) as err:
        return f"net-log unreadable: {err}"
    names = {v: k for k, v in log["constants"]["logEventTypes"].items()}
    begun, waits, kinds = {}, [], {}
    for event in log["events"]:
        name = names.get(event["type"], "")
        if "PROXY" in name or "WPAD" in name or "PAC_FILE" in name:
            kinds[name] = kinds.get(name, 0) + 1
        if name == "PROXY_RESOLUTION_SERVICE_WAITING_FOR_INIT_PAC":
            key = event["source"]["id"]
            if event["phase"] == 1:
                begun[key] = int(event["time"])
            elif key in begun:
                waits.append(int(event["time"]) - begun.pop(key))
    return f"INIT_PAC waits {brief(waits)} of {len(waits)}; {kinds}"


def proxies():
    rows = []
    for config, apply in CONFIGS.items():
        wpad_host(False)
        apply()
        time.sleep(1)
        for switch, (features, switches) in SWITCHES.items():
            if switch == "no-proxy" and config != "detect":
                continue
            if switch == "bypass-list" and config not in ("detect", "manual", "pac"):
                continue
            rounds = 6 if config == "detect" and switch in ("today", "system-resolver") else 3
            tag = f"{config}-{switch}"
            plan = ["text|0|first"]
            for index in range(rounds):
                plan += [f"text|0|{tag}-t{index}", f"url|0|http://127.0.0.1:{WEB}/loop-{tag}-{index}",
                         f"url|0|http://localhost:{WEB}/name-{tag}-{index}", f"url|0|http://other.test/other-{tag}-{index}"]
                if config in ("detect", "wpad") and switch == "today":
                    plan.append(f"url|3500|http://127.0.0.1:{WEB}/warm-{tag}-{index}")
            log = OUT / f"{tag}.netlog.json"
            with lock:
                seen.clear()
            results = run("probe_loads", plan, features, f"{switches} --log-net-log={log}", tag)
            time.sleep(1.5)
            waits = {}
            for got in results:
                what = got["what"]
                kind = "text" if got["kind"] == "text" else re.match(r"http://[^/]+/([a-z]+)-", what).group(1)
                if what == "first":
                    kind = "first-text"
                path = what.rsplit("/", 1)[-1]
                with lock:
                    hits = [(at, where, line) for at, where, line in seen if path in line]
                arrival = hits[0][0] - got["asked"] if hits else None
                waits.setdefault(kind, []).append((arrival, got["completed"] - got["asked"], got["success"],
                                                   bool(hits) and "http://other" in hits[0][2], got["made"] - got["begun"]))
            with lock:
                socks5 = sum(1 for _, where, _ in seen if where == "socks")
                pacs = sum(1 for _, _, line in seen if ".pac" in line or "wpad.dat" in line)
            print(f"== {config} | {switch}  (ms min/median/max)", flush=True)
            for kind, got in waits.items():
                print(f"   {kind:10} request {brief([g[0] for g in got]):>16}  completed {brief([g[1] for g in got]):>16}"
                      f"  ok {sum(g[2] for g in got)}/{len(got)}  through-proxy {sum(g[3] for g in got)}"
                      f"  make {brief([g[4] for g in got])}", flush=True)
            print(f"   pac fetches {pacs}, socks connections {socks5}; {netlog(log)}", flush=True)
            rows.append({"config": config, "switch": switch, "waits": waits, "pac": pacs, "socks": socks5})
    (OUT / "proxies.json").write_text(json.dumps(rows, indent=1))
    wpad_host(False)
    system_proxy(DIRECT | DETECT)


# MARK: input around the first frame
def render(target):
    block = int((re.search(r"b=(\d+)", target) or [0, 0])[1])
    paint = "p=1" in target
    late = f"requestAnimationFrame(() => {{ const t = performance.now(); while (performance.now() - t < {block}); }});" if block else ""
    drawn = """new PerformanceObserver(() => { document.title = "page-ready"; }).observe({type: "paint", buffered: true});"""
    ready = drawn if paint else 'document.title = "page-ready";'
    if "/click" in target:
        return f"""<!doctype html><title>loading</title><body><script>
addEventListener("load", () => {{ {late} document.body.insertAdjacentHTML("beforeend",
 "<a href='/input/next' style='position:fixed;left:0;top:0;width:100px;height:100px'>next</a>"); {ready} }});</script>"""
    if "/wheel" in target:
        return f"""<!doctype html><title>loading</title><body style="height: 6000px; margin: 0"><script>
addEventListener("load", () => {{ scrollTo(0, 2000); {late}
 addEventListener("scroll", () => {{ if (scrollY < 2000) document.title = "page-scrolled"; }});
 {'document.body.insertAdjacentHTML("beforeend", "<p style=position:fixed;top:0>page</p>");' if paint else ""} {ready} }});</script>"""
    return "<title>next</title>next"


PAGES["render"] = render


def inputs(label):
    base = f"http://127.0.0.1:{WEB}/input"
    for name, features, switches in [("today", "", ""), ("pre-commit", "", "--allow-pre-commit-input")]:
        plan = []
        for action in ("click", "wheel"):
            plan += [f"{action}|80|{base}/{action}?b=0&p=0&i=", f"{action}|80|{base}/{action}?b=0&p=1&i=",
                     f"{action}|12|{base}/{action}?b=700&p=0&i=", f"{action}|12|{base}/{action}?b=700&p=1&i="]
        plan.append("click|60|site")
        results = run("probe_input", plan, features, switches, f"input-{label}-{name}", 600)
        table = {}
        for got in results:
            key = f"{got['action']} {got['url'].split('?')[-1].split('&i')[0]}"
            table.setdefault(key, []).append(got)
        print(f"== input | {label} | {name}", flush=True)
        for key, got in table.items():
            lost = [g for g in got if not g["ok"]]
            print(f"   {key:22} lost {len(lost)}/{len(got)}  recovered by a second {sum(g['again'] for g in lost)}"
                  f"  answer {brief([g['took'] for g in got if g['ok']])}  load {brief([g['load'] for g in got])}", flush=True)
        (OUT / f"input-{label}-{name}.json").write_text(json.dumps(results, indent=1))


def children(stop, samples):
    import psutil
    while not stop.is_set():
        total, count = 0, 0
        for process in psutil.process_iter(["name"]):
            if process.info["name"] == "msedgewebview2.exe":
                try:
                    total += process.memory_info().private
                    count += 1
                except psutil.Error:
                    pass
        samples.append((time.time() * 1000, total / 2**20, count))
        time.sleep(0.3)


def spare(label, rounds):
    stop, samples = threading.Event(), []
    threading.Thread(target=children, args=(stop, samples), daemon=True).start()
    os.environ["PROBE_ROUNDS"], os.environ["PROBE_WEB"] = str(rounds), f"http://127.0.0.1:{WEB}"
    with lock:
        seen.clear()
    got = run("probe_spare", [], "", "", f"spare-{label}", 900)
    stop.set()
    print(f"== spare | {label}", flush=True)
    for warm in (True, False):
        rows = [g for g in got if g["warm"] == warm]
        for g in rows:
            hit = [at for at, _, line in seen if f"/spare-{g['index']}-end" in line]
            g["request"] = hit[0] - g["asked"] if hit else None
            before = [s for s in samples if g["before"] - 1000 < s[0] < g["before"]]
            after = [s for s in samples if g["after"] - 1000 < s[0] < g["after"]]
            g["memory"] = after[-1][1] - before[-1][1] if before and after else None
            g["processes"] = after[-1][2] - before[-1][2] if before and after else None
        print(f"   warm={warm}: {len(rows)} rounds; request {brief([g['request'] for g in rows])}  completed "
              f"{brief([g['completed'] - g['asked'] for g in rows])}  create {brief([g['create'] for g in rows])}  spare made "
              f"{brief([g['spare_made'] for g in rows])}  longest gap of the shown page's 20 ms ticks {brief([g['stall'] for g in rows])}"
              f" (calm {brief([g['calm_gap'] for g in rows])})  memory MB {brief([g['memory'] for g in rows])}"
              f"  processes {brief([g['processes'] for g in rows])}", flush=True)
    (OUT / f"spare-{label}.json").write_text(json.dumps(got, indent=1))


def ahead(label, old, rounds):
    os.environ["PROBE_ROUNDS"] = str(rounds)
    os.environ.pop("PROBE_OLD", None)
    if old:
        os.environ["PROBE_OLD"] = "1"
    got = run("probe_ahead", [], "", "", f"ahead-{label}-{old}", 900)
    print(f"== click | {label} | {'old wait' if old else 'corrected'}: failed {sum(not g['ok'] for g in got)}/{len(got)}", flush=True)


def whole(label, rounds):
    """The whole real-browser test, as `cargo test` runs it."""
    failed = 0
    for index in range(rounds):
        done = subprocess.run([EXE, "--exact", "html_overlay::webview2::native::native_tests::a_real_browser_reports_local_documents_in_an_isolated_process"],
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
        if done.returncode:
            failed += 1
            (OUT / f"whole-{label}-{index}.log").write_text(done.stdout, encoding="utf-8")
            print("\n".join(line for line in done.stdout.splitlines() if "panicked" in line), flush=True)
    print(f"== whole test | {label}: failed {failed}/{rounds}", flush=True)


CDB = r"C:\Program Files (x86)\Windows Kits\10\Debuggers\x64\cdb.exe"
SYMBOLS = r"srv*D:\sym*https://msdl.microsoft.com/download/symbols"


def browser_of(pid):
    import psutil
    for child in psutil.Process(pid).children():
        if child.name() == "msedgewebview2.exe":
            return child.pid
    return None


def stacks(pid, name):
    try:
        done = subprocess.run([CDB, "-pv", "-p", str(pid), "-y", SYMBOLS, "-c", "~0kn 90; ~*kn 45; qd"],
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace", timeout=420)
        text = done.stdout
    except (OSError, subprocess.TimeoutExpired) as err:
        text = f"no stacks: {err}"
    (OUT / f"stacks-{name}.txt").write_text(text, encoding="utf-8")
    print(f"   stacks {name}: {len(text)} characters", flush=True)


def create(label, rounds, trace=None, stack=False):
    """The phases of each creation; with `stack`, the browser's threads once a round takes over 1.5 s."""
    switches = f"--trace-startup=toplevel,base,browser,startup,ipc,mojom,navigation,disabled-by-default-toplevel.flow --trace-startup-duration=45 --trace-startup-format=json --trace-startup-file={trace}" if trace else ""
    env = os.environ | {"PROBE_ROUNDS": str(rounds), "PROBE_FEATURES": "", "PROBE_SWITCHES": switches}
    process = subprocess.Popen([EXE, "--exact", "html_overlay::webview2::native::native_tests::probe_create", "--ignored",
                                "--nocapture", "--test-threads=1"], env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    got, state = [], {"at": None, "index": 0}

    def read():
        for line in process.stdout:
            if "BEGIN " in line:
                state.update(at=time.time(), index=line.split("BEGIN ")[1].strip())
            if "PROBE {" in line:
                state["at"] = None
                got.append(json.loads(line.split("PROBE ", 1)[1]))

    reader = threading.Thread(target=read, daemon=True)
    reader.start()
    taken = 0
    while process.poll() is None:
        time.sleep(0.1)
        at = state["at"]
        if stack and at and taken < 3 and time.time() - at > 1.5:
            pid = browser_of(process.pid)
            if pid:
                stacks(pid, f"{label}-{state['index']}")
                taken += 1
                state["at"] = None
    reader.join(5)
    slow = [g for g in got if g["loaded"] > 2500]
    print(f"== create | {label}: {len(slow)} of {len(got)} over 2.5 s; loaded {brief([g['loaded'] for g in got])}", flush=True)
    for g in slow[:8]:
        print(f"   {g}", flush=True)
    return len(slow)


def long_tasks(path):
    """The browser's main thread in the trace: each slice over 1 s, and each time over 1 s with no task."""
    try:
        events = json.loads(path.read_text(encoding="utf-8", errors="replace"))
        events = events["traceEvents"] if isinstance(events, dict) else events
    except (OSError, ValueError) as err:
        print(f"   no trace {path.name}: {err}", flush=True)
        return
    names = {(e["pid"], e["tid"]): e["args"]["name"] for e in events if e.get("name") == "thread_name"}
    first = min(e["ts"] for e in events if e.get("ts"))
    print(f"   trace {path.name}: {len(events)} events", flush=True)
    for (pid, tid), name in names.items():
        mine = sorted((e for e in events if e.get("pid") == pid and e.get("tid") == tid and e.get("ph") == "X"), key=lambda e: e["ts"])
        for e in mine:
            if e.get("dur", 0) > 1_000_000:
                print(f"     {name}: {e['name']} {e['dur'] / 1000:.0f} ms at {(e['ts'] - first) / 1000:.0f}  {json.dumps(e.get('args', {}))[:300]}", flush=True)
        if name == "CrBrowserMain":
            end = None
            for e in mine:
                if end and e["ts"] - end > 1_000_000:
                    print(f"     {name}: idle {(e['ts'] - end) / 1000:.0f} ms at {(end - first) / 1000:.0f}, then {e['name']} {json.dumps(e.get('args', {}))[:300]}", flush=True)
                end = max(end or 0, e["ts"] + e.get("dur", 0))


def burners(count):
    return [subprocess.Popen([sys.executable, "-c", "while True: pass"]) for _ in range(count)]


def main():
    if sys.argv[3] == "trace":
        long_tasks(Path(sys.argv[4]))
        return
    listen(WEB, answer)
    if sys.argv[3] == "click":
        ahead("one message at a time", True, 60)
        ahead("one message at a time", False, 60)
        return
    system_proxy(DIRECT | DETECT)
    slow = 0
    for index in range(10):
        trace = OUT / f"first-{index}.trace.json"
        if create(f"first-{index}", 2, trace):
            long_tasks(trace)
        else:
            trace.unlink(missing_ok=True)
    create("symbols", 3, stack=False)
    for count in (4, 6):
        burn = burners(count)
        try:
            trace = OUT / f"burn-{count}.trace.json"
            create(f"burn-{count}", 25, trace)
            long_tasks(trace)
            create(f"burn-{count}-stacks", 25, stack=True)
        finally:
            for process in burn:
                process.kill()


main()
