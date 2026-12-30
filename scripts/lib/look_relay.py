"""The look of a machine in the Android end-to-end tests (scripts/test-android-e2e.sh). A machine sends its terminal's
look only with a window to draw it in, and `ngterm-headless` has none: this relay stands between the phone and the
real `ngtermctl live present`, passes every frame on and adds the look that a file names.

Usage: look_relay.py LOOK COMMAND...
  LOOK      the file with the look's name, `light`, `dark` or `none`; a change of it goes out at once
  COMMAND   the real `ngtermctl live present SESSION`, which keeps this process's input"""

import json
import os
import select
import subprocess
import sys

POLL = 0.2
# room between two of the machine's revisions for the frames added here
REVISIONS = 1_000

LOOKS = {
    "light": {
        "foreground": "#073642", "background": "#fdf6e3", "cursor": "#dc322f", "cursorStyle": "bar",
        "palette": ["#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198", "#eee8d5",
                    "#002b36", "#cb4b16", "#586e75", "#657b83", "#839496", "#6c71c4", "#93a1a1", "#fdf6e3"],
    },
    "dark": {
        "foreground": "#f8f8f2", "background": "#282a36", "cursorStyle": "underline", "cursorBlink": False,
        "palette": ["#21222c", "#ff5555", "#50fa7b", "#f1fa8c", "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2",
                    "#6272a4", "#ff6e6e", "#69ff94", "#ffffa5", "#d6acff", "#ff92df", "#a4ffff", "#ffffff"],
    },
}
NONE = {"palette": []}


def named(path):
    try:
        with open(path) as file:
            return LOOKS.get(file.read().strip(), NONE)
    except FileNotFoundError:
        return NONE


class Relay:
    def __init__(self, path):
        self.path = path
        self.look = NONE
        self.generation = None
        self.revision = 0

    def send(self, frame):
        sys.stdout.buffer.write(json.dumps(frame, separators=(",", ":")).encode() + b"\n")
        sys.stdout.buffer.flush()

    def frame(self, line):
        frame = json.loads(line)
        self.revision = frame["rev"] = frame["rev"] * REVISIONS
        if frame["kind"] == "snapshot":
            self.generation = frame["gen"]
            self.look = frame["snapshot"]["appearance"] = named(self.path)
        self.send(frame)

    def changed(self):
        look = named(self.path)
        if self.generation is None or look == self.look:
            return
        self.look = look
        self.revision += 1
        self.send({"kind": "appearance", "gen": self.generation, "rev": self.revision, "appearance": look})


def main():
    relay = Relay(sys.argv[1])
    machine = subprocess.Popen(sys.argv[2:], stdout=subprocess.PIPE)
    try:
        held = b""
        while True:
            if select.select([machine.stdout], [], [], POLL)[0]:
                piece = os.read(machine.stdout.fileno(), 65536)
                if not piece:
                    break
                *lines, held = (held + piece).split(b"\n")
                for line in lines:
                    relay.frame(line)
            relay.changed()
    except BrokenPipeError:
        machine.terminate()
    sys.exit(machine.wait())


main()
