"""A browser for an instance that writes down each address the instance opens in it, and can load it as a browser does.

The instance's mimeapps entry points at the harness's no-op handler (`impls.base`); this swaps its `Exec` for a script
that records the address. A test that must see a page arrive asks the browser to load it: the instance starts the load,
as it starts a real browser, so the test itself never connects to an address."""

from __future__ import annotations

import json
import os
import re
import sys
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from agterm_conformance.impls.base import NOOP_DESKTOP_ID

LOAD_TIMEOUT = 30.0
_LOADER = """import json, sys, urllib.parse, urllib.request
address, record, timeout = sys.argv[1], sys.argv[2], float(sys.argv[3])
if urllib.parse.urlsplit(address).hostname not in ("127.0.0.1", "::1", "localhost"):
    sys.exit()
try:
    with urllib.request.urlopen(address, timeout=timeout) as reply:
        result = {"address": address, "body": reply.read().decode("utf-8", "replace")}
except Exception as error:
    result = {"address": address, "error": f"{type(error).__name__}: {error}"}
with open(record, "a", encoding="utf-8") as out:
    out.write(json.dumps(result) + "\\n")
"""


@dataclass(frozen=True)
class RecordedBrowser:
    received: Path
    loads: Path

    def opened(self) -> list[str]:
        """The addresses the instance opened, in order."""
        return self.received.read_text().splitlines() if self.received.exists() else []

    def loaded(self) -> dict[str, dict[str, Any]]:
        """Each loopback address the browser finished loading, with its `body` or the `error` that stopped it."""
        if not self.loads.exists():
            return {}
        return {entry["address"]: entry for entry in map(json.loads, self.loads.read_text().splitlines())}


@contextmanager
def recorded_browser(instance: Any, load: bool = False) -> Iterator[RecordedBrowser]:
    """Makes `instance`'s browser record each address it gets; with `load`, it also loads each loopback address."""
    stem = instance.root / f"browser-{os.urandom(4).hex()}"
    browser = RecordedBrowser(stem.with_suffix(".txt"), stem.with_suffix(".loads"))
    handler = stem.with_suffix(".sh")
    script = f"#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{browser.received}'\n"
    if load:
        loader = stem.with_suffix(".py")
        loader.write_text(_LOADER, encoding="utf-8")
        script += f"exec '{sys.executable}' -I '{loader}' \"$1\" '{browser.loads}' {LOAD_TIMEOUT}\n"
    handler.write_text(script)
    handler.chmod(0o755)
    entry = Path(instance.env["XDG_DATA_HOME"]) / "applications" / NOOP_DESKTOP_ID
    original = entry.read_text()
    entry.write_text(re.sub(r"^Exec=.*$", f"Exec={handler} %u", original, flags=re.M))
    try:
        yield browser
    finally:
        entry.write_text(original)
