"""A web engine runtime that a Rust build of the feature `e2e-feed` downloads (`launch(web_engine=...)`), and its mirror.
The archive has the files of a release's runtime, but its engine is no library: a page fails once its worker starts on
it. It tests the download, the checks and the cache; the release workflow runs the real runtime. Linux."""

from __future__ import annotations

import hashlib
import io
import os
import re
import struct
import subprocess
import tarfile
import threading
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from typing import TYPE_CHECKING

from agterm_conformance import clock
from agterm_conformance.loopback import LoopbackServer
from agterm_conformance.release_fixture import architecture

if TYPE_CHECKING:
    from agterm_conformance.impls.base import Adapter, Instance

KEY = "conformance-engine"
ENGINE_PATH = "/engine"
ENGINE = "lib/libWPEWebKit-2.0.so.1"
# More than one read of the downloader, so that a half of the archive is a real prefix.
ENGINE_SIZE = 512 * 1024
DIRECTORIES = ("lib/gio/modules", "lib/gstreamer-1.0", "lib/wpe-webkit-2.0/injected-bundle")
ZSTD_BLOCK = 128 * 1024
INSTALL_TIMEOUT = 30.0


@dataclass(frozen=True)
class WebEngine:
    """What a launch gets: the mirror's URL, and the pins `<size>:<sha256>:<key>`."""

    url: str
    pins: str


def zstd(data: bytes) -> bytes:
    """`data` as one zstd frame of uncompressed blocks (RFC 8878): the standard library has zstd from 3.14 on only."""
    blocks = [data[start : start + ZSTD_BLOCK] for start in range(0, len(data), ZSTD_BLOCK)] or [b""]
    frame = [b"\x28\xb5\x2f\xfd\xa0", struct.pack("<I", len(data))]
    for index, block in enumerate(blocks):
        last = index == len(blocks) - 1
        frame += [(len(block) << 3 | last).to_bytes(3, "little"), block]
    return b"".join(frame)


def archive(key: str = KEY) -> bytes:
    files = {
        "MANIFEST": f"key={key}\narch={architecture()}\nwpe_version=0\n".encode(),
        ENGINE: b"no library\n".ljust(ENGINE_SIZE, b"\0"),
        "lib/wpe-webkit-2.0/WPEWebProcess": b"",
        "lib/wpe-webkit-2.0/WPENetworkProcess": b"",
        "libexec/gstreamer-1.0/gst-plugin-scanner": b"",
    }
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as tar:
        for name in DIRECTORIES:
            entry = tarfile.TarInfo(name)
            entry.type, entry.mode = tarfile.DIRTYPE, 0o755
            tar.addfile(entry)
        for name, data in files.items():
            entry = tarfile.TarInfo(name)
            entry.size = len(data)
            tar.addfile(entry, io.BytesIO(data))
    return zstd(buffer.getvalue())


def install_offline(adapter: Adapter, instance: Instance, path: Path) -> subprocess.CompletedProcess[str]:
    """Runs the app's `--install-web-engine` on the archive at `path` in the instance's environment: it installs into
    the instance's cache and exits, with no window."""
    command = [*adapter.instance_executable(instance.root), "--install-web-engine", os.fspath(path)]
    return clock.run(command, INSTALL_TIMEOUT, env=instance.env, capture_output=True, text=True)


def cache(state_dir: Path) -> Path:
    return state_dir / "web-engine"


class Mirror:
    """Serves the archive and records each request's `Range` (None without one). The next request takes the first of
    `faults` instead: `refuse` is a 503, `cut` sends a half of the archive and closes."""

    def __init__(self, faults: list[str] | None = None, body: bytes | None = None) -> None:
        self.archive = archive()
        self.body = self.archive if body is None else body
        self.faults = list(faults or [])
        self.ranges: list[str | None] = []
        self.lock = threading.Lock()

    @property
    def half(self) -> int:
        return len(self.body) // 2

    def engine(self, server: LoopbackServer) -> WebEngine:
        digest = hashlib.sha256(self.archive).hexdigest()
        return WebEngine(
            f"http://127.0.0.1:{server.server_port}{ENGINE_PATH}", f"{len(self.archive)}:{digest}:{KEY}"
        )

    def _next(self, wanted: str | None) -> str | None:
        with self.lock:
            self.ranges.append(wanted)
            return self.faults.pop(0) if self.faults else None

    def handler(self) -> type[BaseHTTPRequestHandler]:
        mirror = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802 - http.server's name
                wanted = self.headers.get("Range")
                fault = mirror._next(wanted)
                if fault == "refuse" or self.path != ENGINE_PATH:
                    self._head(503, 0)
                    return
                total = len(mirror.body)
                start = int(match.group(1)) if (match := re.fullmatch(r"bytes=(\d+)-", wanted or "")) else 0
                if start:
                    self._head(206, total - start, f"bytes {start}-{total - 1}/{total}")
                else:
                    self._head(200, total)
                self.wfile.write(mirror.body[start : mirror.half if fault == "cut" else total])

            def _head(self, status: int, length: int, content_range: str | None = None) -> None:
                self.send_response(status)
                self.send_header("Content-Length", str(length))
                if content_range is not None:
                    self.send_header("Content-Range", content_range)
                self.end_headers()

            def log_message(self, format: str, *args: object) -> None:  # noqa: A002 - http.server's signature
                pass

        return Handler
