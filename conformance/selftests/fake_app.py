"""A stand-in app for adapter self-tests: serves the JSON-line protocol on `AGTERM_CONTROL_SOCKET` (under the Rust
adapter, `NGTERM_CONTROL_SOCKET`: whichever prefix the adapter set).

FAKE_APP_MODE: serve (default), exit (exit 3 before binding), silent (never binds), refuse (`version` fails), no-window
(Windows: serve without the quit window),
ignore-term (serve, ignoring SIGTERM and SIGABRT, each recorded in `fake-signals`; FAKE_ABORT=exit makes SIGABRT
exit 134 instead, without a core). FAKE_TERM=quit: SIGTERM exits 0, as the app's orderly quit does. FAKE_VERSION:
JSON for the `version` result. FAKE_LIVE_LIST: JSON replacing the `<group>.list` result. FAKE_LIVE_GROUP: the live-session
group's name, by default the one of the implementation whose prefix the adapter set (the Rust build's `live`, the
Swift reference's own under `AGTERM_`); the fake answers `<group>.list` under the result key `<group>`.
`fake.adopt {pid, session?, pane?, daemon?, respawn?, closed?, window?}` makes that pid a claimed daemon (listed as its
`leaderPID`) which `<group>.kill` terminates; killing a left pane promotes the session's right pane into the left slot,
as upstream does, and a daemon with `respawn` pids left takes the next one as its leader under the same name, as a
session with companions starts its shell again. `<group>.kill` refuses any other pane (a `scratch` one) as upstream
does; `session.close` terminates every daemon of its target session, its scratch's included, and refuses one in a
`closed` window (listed as `windowState: closed`) until `window.select` opens it, as the Rust build does;
`window.select` refuses any window but `w1`, the default `window`.
`tree` serves a settable tree (`fake.set_tree {tree?, error?, delay?}`); `events.read` serves a ring with
upstream's cursor semantics, appended to by `fake.emit {kind, session?, payload?, delay?}`. A delay applies the
change from a timer after the reply, as an app does work after acknowledging a command.

On Windows it serves the named pipe the socket path names (agterm_conformance.transport) and opens a hidden top-level
window of the class FAKE_QUIT_WINDOW_CLASS (default: the Rust build's `ngterm-system-window`) whose `WM_ENDSESSION`
quits it with 0, as the app's does; in ignore-term mode it records `ENDSESSION` in `fake-signals` and keeps running.
`fake.reset {gate?}` quits the app after its reply and starts it again as the Rust build's live sessions reset does
(crates/ngterm-gpui/src/live_runtime.rs): on Linux a detached `sh` waits for the exit, and for the file `gate` in a
long `sleep`, then becomes the app; on Windows the app's own program waits with `--relaunch-after`. FAKE_TERM=reset:
SIGTERM does it too, once; FAKE_TERM=reset-always: on each SIGTERM.
FAKE_CHILD=1 starts a child that sleeps, its pid written to `fake-child`, for the stop's process-tree reap;
FAKE_CHILD=orphan starts it through a launcher that leaves at once, its pid written to `fake-grandchild`.
"""

import json
import os
import signal
import socket
import sys
import threading
import uuid

if sys.argv[1:2] == ["--relaunch-after"]:
    import subprocess

    from agterm_conformance import winproc

    app = winproc.Process(int(sys.argv[2]), 0, "", None)
    while winproc.alive(app) or (sys.argv[3] and not os.path.exists(sys.argv[3])):
        threading.Event().wait(0.05)
    subprocess.Popen([sys.executable, sys.argv[0]])
    sys.exit(0)

mode = os.environ.get("FAKE_APP_MODE", "serve")
# The adapter's prefix: upstream's AGTERM_, the Rust build's NGTERM_.
PREFIX = "NGTERM_" if "NGTERM_STATE_DIR" in os.environ else "AGTERM_"
state = os.environ[PREFIX + "STATE_DIR"]
with open(os.path.join(state, "fake-env.json"), "w") as sink:
    json.dump(dict(os.environ), sink)
with open(os.path.join(state, "fake-arguments"), "w") as sink:
    sink.write(" ".join(sys.argv[1:]))

if mode == "exit":
    print("fake app: refusing to start", file=sys.stderr)
    sys.exit(3)
if mode == "silent":
    threading.Event().wait()
WINDOWS = sys.platform == "win32"


def record_signal(name: str) -> None:
    with open(os.path.join(state, "fake-signals"), "a") as sink:
        sink.write(f"{name}\n")


def quit_window() -> None:
    """The app's hidden window (crates/ngterm-gpui/src/system_window.rs): the session's end quits."""
    import ctypes
    from ctypes import wintypes

    user32 = ctypes.WinDLL("user32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    procedure = ctypes.WINFUNCTYPE(ctypes.c_ssize_t, wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM)
    user32.DefWindowProcW.restype = ctypes.c_ssize_t
    user32.DefWindowProcW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]

    def on_message(window: int, message: int, wparam: int, lparam: int) -> int:
        if message == 0x0011:  # WM_QUERYENDSESSION
            return 1
        if message == 0x0016:  # WM_ENDSESSION
            if wparam:
                if mode == "ignore-term":
                    record_signal("ENDSESSION")
                else:
                    os._exit(0)
            return 0
        return user32.DefWindowProcW(window, message, wparam, lparam)

    class WindowClass(ctypes.Structure):
        _fields_ = [
            ("style", wintypes.UINT),
            ("lpfnWndProc", procedure),
            ("cbClsExtra", ctypes.c_int),
            ("cbWndExtra", ctypes.c_int),
            ("hInstance", wintypes.HINSTANCE),
            ("hIcon", wintypes.HICON),
            ("hCursor", wintypes.HANDLE),
            ("hbrBackground", wintypes.HBRUSH),
            ("lpszMenuName", wintypes.LPCWSTR),
            ("lpszClassName", wintypes.LPCWSTR),
        ]

    name = os.environ.get("FAKE_QUIT_WINDOW_CLASS", "ngterm-system-window")
    kernel32.GetModuleHandleW.restype = wintypes.HMODULE
    instance = kernel32.GetModuleHandleW(None)
    callback = procedure(on_message)
    description = WindowClass(lpfnWndProc=callback, hInstance=instance, lpszClassName=name)
    if not user32.RegisterClassW(ctypes.byref(description)):
        raise ctypes.WinError(ctypes.get_last_error())
    user32.CreateWindowExW.restype = wintypes.HWND
    user32.CreateWindowExW.argtypes = [
        wintypes.DWORD, wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.DWORD, ctypes.c_int, ctypes.c_int, ctypes.c_int,
        ctypes.c_int, wintypes.HWND, wintypes.HMENU, wintypes.HINSTANCE, wintypes.LPVOID,
    ]
    if not user32.CreateWindowExW(0, name, name, 0, 0, 0, 0, 0, None, None, instance, None):
        raise ctypes.WinError(ctypes.get_last_error())
    message = wintypes.MSG()
    while user32.GetMessageW(ctypes.byref(message), None, 0, 0) > 0:
        user32.TranslateMessage(ctypes.byref(message))
        user32.DispatchMessageW(ctypes.byref(message))


if WINDOWS and mode != "no-window":
    threading.Thread(target=quit_window, daemon=True).start()
if os.environ.get("FAKE_CHILD") == "1":
    import subprocess

    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
    with open(os.path.join(state, "fake-child"), "w") as sink:
        sink.write(str(child.pid))
if os.environ.get("FAKE_CHILD") == "orphan":
    import subprocess

    # a launcher that starts the sleeper and leaves at once, as Git for Windows' sh.exe leaves its bash.exe: the
    # sleeper's parent pid then names a process that is gone
    grandchild = os.path.join(state, "fake-grandchild")
    launcher = (
        "import subprocess, sys; "
        "child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(600)']); "
        f"open({grandchild!r}, 'w').write(str(child.pid))"
    )
    subprocess.Popen([sys.executable, "-c", launcher]).wait()

RELAUNCH = """
while kill -0 "$1" 2>/dev/null; do sleep 0.05; done
[ -z "$3" ] || until [ -e "$3" ]; do sleep 30; done
exec "$2"
"""


def relaunch(gate: str = "") -> None:
    import subprocess

    if WINDOWS:
        command = [sys.executable, sys.argv[0], "--relaunch-after", str(os.getpid()), gate]
        subprocess.Popen(command, creationflags=subprocess.CREATE_NEW_PROCESS_GROUP)
    else:
        command = ["/bin/sh", "-c", RELAUNCH, "fake-live-reset", str(os.getpid()), sys.argv[0], gate]
        subprocess.Popen(command, start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    os._exit(0)


if mode == "ignore-term" and not WINDOWS:

    def record(signum: int, frame: object) -> None:
        name = signal.Signals(signum).name.removeprefix("SIG")
        with open(os.path.join(state, "fake-signals"), "a") as sink:
            sink.write(f"{name}\n")
        if signum == signal.SIGABRT and os.environ.get("FAKE_ABORT") == "exit":
            os._exit(134)

    signal.signal(signal.SIGTERM, record)
    # Handled, never the default action: no test may leave a real core behind.
    signal.signal(signal.SIGABRT, record)

if os.environ.get("FAKE_TERM") == "quit" and not WINDOWS:
    # the app's quit on SIGTERM: an orderly exit with a status, as `exit_now` ends it (writing its coverage profile)
    signal.signal(signal.SIGTERM, lambda signum, frame: os._exit(0))

if os.environ.get("FAKE_TERM", "").startswith("reset") and not WINDOWS:

    def reset_once(signum: int, frame: object) -> None:
        marker = os.path.join(state, "fake-reset")
        if os.path.exists(marker) and os.environ["FAKE_TERM"] == "reset":
            os._exit(0)
        open(marker, "w").close()
        relaunch()

    signal.signal(signal.SIGTERM, reset_once)

daemons: list[dict] = []
lock = threading.Lock()
tree = {"workspaces": [{"id": "w1", "active": True, "sessions": [{"id": "s1", "name": "one", "active": True}]}]}
tree_error = None
run_id = str(uuid.uuid4()).upper()
ring: list[dict] = []


def later(args: dict, change) -> None:
    delay = float(args.get("delay", 0))
    if delay:
        threading.Timer(delay, change).start()
    else:
        change()


def set_tree(args: dict) -> None:
    global tree, tree_error
    with lock:
        tree, tree_error = args.get("tree", tree), args.get("error")


def emit(args: dict) -> None:
    with lock:
        ring.append(
            {
                "seq": len(ring) + 1,
                "ts": 0,
                "kind": args["kind"],
                "session": args.get("session"),
                "payload": args.get("payload", {}),
            }
        )


def read_events(args: dict) -> dict:
    with lock:
        anchor = {"run": run_id, "next": len(ring), "items": []}
        if "run" not in args and "after" not in args:
            return {"ok": True, "result": {"events": anchor}}
        if args.get("run") != run_id:
            return {"ok": False, "error": "event run changed", "result": {"events": anchor}}
        after = int(args["after"])
        if after > len(ring):
            return {"ok": False, "error": "event cursor is ahead of the current sequence", "result": {"events": anchor}}
        kinds, limit = args.get("kinds"), int(args.get("limit", 100))
        items = []
        for event in ring[after:]:
            if kinds and event["kind"] not in kinds:
                continue
            items.append(event)
            if len(items) == limit:
                return {"ok": True, "result": {"events": {"run": run_id, "next": event["seq"], "items": items}}}
        return {"ok": True, "result": {"events": {"run": run_id, "next": len(ring), "items": items}}}


def handle(request: dict) -> dict:
    with open(os.path.join(state, "fake-requests.jsonl"), "a") as log:
        log.write(json.dumps(request) + "\n")
    cmd, args = request.get("cmd"), request.get("args") or {}
    if cmd == "version":
        if mode == "refuse":
            return {"ok": False, "error": "not ready"}
        return {"ok": True, "result": json.loads(os.environ.get("FAKE_VERSION", '{"app": {"version": "0.0.1"}}'))}
    if cmd == "tree":
        with lock:
            return {"ok": False, "error": tree_error} if tree_error else {"ok": True, "result": {"tree": tree}}
    if cmd == "fake.set_tree":
        later(args, lambda: set_tree(args))
        return {"ok": True}
    if cmd == "fake.emit":
        later(args, lambda: emit(args))
        return {"ok": True}
    if cmd == "events.read":
        return read_events(args)
    if cmd == "fake.reset":
        threading.Timer(0.1, relaunch, [args.get("gate", "")]).start()
        return {"ok": True}
    if cmd == "fake.adopt":
        pid = int(args["pid"])
        daemons.append(
            {
                "pid": pid,
                "daemon": args.get("daemon", f"d{pid}"),
                "sessionID": args.get("session", f"s{pid}"),
                "pane": args.get("pane", "left"),
                "respawn": [int(pid) for pid in args.get("respawn", [])],
                "closed": bool(args.get("closed")),
                "windowID": args.get("window", "w1"),
            }
        )
        return {"ok": True}
    # the Swift reference's group is upstream's, named after its zmx daemons (impls/swift_macos.py)
    group = os.environ.get("FAKE_LIVE_GROUP") or ("live" if PREFIX == "NGTERM_" else "zmx")
    if cmd == f"{group}.list":
        if "FAKE_LIVE_LIST" in os.environ:
            return {"ok": True, "result": json.loads(os.environ["FAKE_LIVE_LIST"])}
        entries = [
            {
                "daemon": d["daemon"],
                "state": "claimed",
                "sessionID": d["sessionID"],
                "pane": d["pane"],
                "windowID": d["windowID"],
                "windowState": "closed" if d["closed"] else "open",
                "leaderPID": d["pid"],
            }
            for d in sorted(daemons, key=lambda d: d["daemon"])
        ]
        return {"ok": True, "result": {group: {"entries": entries}}}
    if cmd == f"{group}.kill":
        session, pane = request.get("target"), args.get("pane")
        if pane not in ("left", "right"):
            return {"ok": False, "error": f"{group}.kill requires --pane left|right"}
        match = next((d for d in daemons if d["sessionID"] == session and d["pane"] == pane), None)
        if match is None:
            return {"ok": False, "error": f"no {pane} pane daemon for session {session}"}
        os.kill(match["pid"], signal.SIGTERM)
        if match["respawn"]:
            match["pid"] = match["respawn"].pop(0)
            return {"ok": True}
        daemons.remove(match)
        for survivor in daemons:
            if pane == "left" and survivor["sessionID"] == session and survivor["pane"] == "right":
                survivor["pane"] = "left"
        return {"ok": True}
    if cmd == "session.close":
        closed = [d for d in daemons if d["sessionID"] == request.get("target")]
        if not closed:
            return {"ok": False, "error": f"no such session: {request.get('target')}"}
        if any(d["closed"] for d in closed):
            return {"ok": False, "error": "window not open — window.select it first"}
        for daemon in closed:
            os.kill(daemon["pid"], signal.SIGTERM)
            daemons.remove(daemon)
        return {"ok": True}
    if cmd == "window.select":
        if request.get("target") != "w1":
            return {"ok": False, "error": f"window not found: {request.get('target')}"}
        for daemon in daemons:
            if daemon["windowID"] == "w1":
                daemon["closed"] = False
        return {"ok": True}
    return {"ok": False, "error": f"unknown command: {cmd}"}


if WINDOWS:
    from agterm_conformance import transport

    listener = transport.Listener(os.environ[PREFIX + "CONTROL_SOCKET"])
else:
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    # A previous run on the same state dir (a relaunch) leaves its socket file behind, as a quit app may.
    try:
        os.unlink(os.environ[PREFIX + "CONTROL_SOCKET"])
    except FileNotFoundError:
        pass
    listener.bind(os.environ[PREFIX + "CONTROL_SOCKET"])
    listener.listen()
while True:
    conn = listener.accept()
    if not WINDOWS:
        conn = conn[0]
    with conn:
        data = b""
        while b"\n" not in data:
            chunk = conn.recv(65536)
            if not chunk:
                break
            data += chunk
        if b"\n" in data:
            reply = handle(json.loads(data.split(b"\n", 1)[0]))
            conn.sendall(json.dumps(reply).encode() + b"\n")
