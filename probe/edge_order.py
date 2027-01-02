"""PROBE 2940: the text of the page close case, typed without a key into Edge, with no ngterm in the way."""

import ctypes
import json
import queue
import re
import shutil
import subprocess
import sys
import tempfile
import time
import uuid
from ctypes import wintypes
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread

from agterm_conformance.drivers import uia

EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
source = Path("conformance/tests/ui/test_page_close_keyboard_ui.py").read_text(encoding="utf-8")
PAGE = re.search(r'^PAGE = """(.*?)"""', source, re.S | re.M)[1]
PAGE = PAGE.replace('if (location.protocol === "http:") fetch("/wait").then(() => window.close());', "")
PAGE = PAGE.replace("</script>", """
let timer = 0;
const send = () => fetch("/log", {method: "POST", body: document.title});
field.addEventListener("input", () => { clearTimeout(timer); timer = setTimeout(send, 800); });
addEventListener("focus", send);
setTimeout(send, 300);
</script>""")
states = queue.Queue()


class Served(BaseHTTPRequestHandler):
    def do_GET(self):
        body = PAGE.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        states.put(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        self.send_response(204)
        self.end_headers()

    def log_message(self, *args):
        pass


def windows_of(user32, title):
    found = []

    def visit(hwnd, _):
        text = ctypes.create_unicode_buffer(8192)
        user32.GetWindowTextW(wintypes.HWND(hwnd), text, 8192)
        if user32.IsWindowVisible(hwnd) and title in text.value:
            found.append(hwnd)
        return 1

    user32.EnumWindows(uia.ENUM_WINDOWS_PROC(visit), None)
    return found


def main():
    out, rounds, how = Path(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
    _, _, user32 = uia._bindings()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Served)
    Thread(target=server.serve_forever, daemon=True).start()
    profile = tempfile.mkdtemp()
    edge = subprocess.Popen([EDGE, f"--app=http://127.0.0.1:{server.server_port}/", f"--user-data-dir={profile}",
                             "--no-first-run", "--no-default-browser-check"])

    def send(inputs):
        array = (uia.INPUT * len(inputs))(*inputs)
        assert user32.SendInput(len(inputs), array, ctypes.sizeof(uia.INPUT)) == len(inputs)

    try:
        states.get(timeout=60)
        deadline = time.monotonic() + 20
        while not (shown := windows_of(user32, '"focused"')):
            assert time.monotonic() < deadline, "no window of Edge"
            time.sleep(0.2)
        send([uia.key_input(uia.VK_MENU, True), uia.key_input(uia.VK_MENU, False)])
        user32.SetForegroundWindow(shown[0])
        time.sleep(2)
        before, wrong = "", 0
        for number in range(rounds):
            pieces = [f"t{uuid.uuid4().hex[:7]}-", *(f"{n:x}" for n in range(12))]
            text = "".join(pieces) + "kjh"
            while not states.empty():
                states.get()
            if how == "batch":
                send(uia.text_inputs("".join(pieces)))
            else:
                for piece in pieces:
                    send(uia.text_inputs(piece))
                    time.sleep(0.005)
            for key in "kjh":
                send([uia.key_input(uia.virtual_key(key), True), uia.key_input(uia.virtual_key(key), False)])
            try:
                state = states.get(timeout=15)
            except queue.Empty:
                state = {"text": None}
            got = state["text"]
            good = got == before + text
            wrong += not good
            with out.open("a", encoding="utf-8") as lines:
                lines.write(json.dumps({"case": f"edge-{how}", "round": number, "ok": good, "want": text,
                                        "error": None if good else f"got {(got or '')[len(before):]!r}",
                                        "foreground": user32.GetForegroundWindow() == shown[0],
                                        "logs": {"None": state.get("log")}}) + "\n")
            before = got if got is not None else before
        print(f"edge-{how}: {wrong} of {rounds} wrong")
    finally:
        subprocess.run(["taskkill", "/PID", str(edge.pid), "/T", "/F"], capture_output=True)
        server.shutdown()
        shutil.rmtree(profile, ignore_errors=True)


main()
