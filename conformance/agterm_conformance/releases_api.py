"""A stand-in for GitHub's releases, the feed that a Rust build of the feature `e2e-feed` checks
(`launch(release_feed=stand_in.feed(server))`), and the key its releases are signed with.

Each answer is a function, so a rate limit's reset time comes from the clock when the request arrives."""

from __future__ import annotations

import json
import os
import shutil
import threading
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler
from pathlib import Path

from agterm_conformance.loopback import LoopbackServer
from agterm_conformance.minisign import SigningKey
from agterm_conformance.release_fixture import Release

# The paths under the feed's base URL, as `ngterm-update`'s `e2e_feed` reads them.
API_PATH = "/latest"
DOWNLOAD_PATH = "/download/"
SUMS = "SHA256SUMS"
SIGNATURE = "SHA256SUMS.minisig"
FAKE_TOKEN = "conformance-fake-github-token"
# Below every release: the check finds no newer one and downloads nothing.
OLD_RELEASE = {"tag_name": "v0.0.1", "draft": False, "prerelease": False, "assets": []}
# Above every release, with no asset for any installation: a check of it fails, and no next check clears that.
NEWER_RELEASE = {"tag_name": "v999.0.0", "draft": False, "prerelease": False, "assets": []}

Answer = tuple[int, dict[str, str], bytes]


def rate_limited(reset_in: int = 600) -> Answer:
    """GitHub's primary limit: a 403 that names the reset time. http.server adds the `Date` it is read against."""
    headers = {"x-ratelimit-remaining": "0", "x-ratelimit-reset": str(int(time.time()) + reset_in)}
    return 403, headers, b'{"message": "API rate limit exceeded"}'


def too_many_requests(retry_after: int) -> Answer:
    """GitHub's secondary limit: a 429 with `Retry-After`."""
    return 429, {"retry-after": str(retry_after)}, b'{"message": "You have exceeded a secondary rate limit."}'


def unmarked_secondary_limit() -> Answer:
    """GitHub's secondary limit as a 403 with no wait in its headers: only the message names it."""
    return 403, {}, b'{"message": "You have exceeded a secondary rate limit. Please wait a few minutes."}'


def exhausted() -> Answer:
    """A primary limit that names no reset time: the quota is empty and no header gives the wait."""
    return 403, {"x-ratelimit-remaining": "0"}, b'{"message": "API rate limit exceeded"}'


def server_error() -> Answer:
    return 503, {}, b'{"message": "Service Unavailable"}'


def release_answer(metadata: dict | None = None) -> Answer:
    return 200, {"Content-Type": "application/json"}, json.dumps(metadata or OLD_RELEASE).encode()


@dataclass(frozen=True)
class Request:
    path: str
    headers: dict[str, str]
    at: float


@dataclass(frozen=True)
class ReleaseFeed:
    """What a launch gets: the feed's base URL and the `minisign.pub` text that its releases must be signed for."""

    url: str
    key: str


def download_path(version: str, name: str) -> str:
    return f"{DOWNLOAD_PATH}v{version}/{name}"


def trusted_comment(version: str) -> str:
    """The comment that binds a signature to one release."""
    return f"ngterm v{version} {SUMS}"


class StandIn:
    """Records each API request with its arrival time and gives the next answer of `answers`, then `then`. A request
    for a path of `files` gets that file and goes to `downloads` instead."""

    def __init__(
        self,
        answers: list[Callable[[], Answer]],
        then: Callable[[], Answer] = rate_limited,
    ) -> None:
        self.answers = answers
        self.then = then
        self.files: dict[str, bytes | Path] = {}
        self.key = SigningKey()
        self.requests: list[Request] = []
        self.downloads: list[str] = []
        self.lock = threading.Lock()

    def feed(self, server: LoopbackServer) -> ReleaseFeed:
        return ReleaseFeed(f"http://127.0.0.1:{server.server_port}/", self.key.public)

    def publish(
        self,
        server: LoopbackServer,
        release: Release,
        *,
        sums: bytes | None = None,
        signature: bytes | None = None,
    ) -> None:
        """Offers `release` to each next check that has no answer of its own. `sums` and `signature` replace the
        correct manifest and its signature by this stand-in's key."""
        right = f"{release.sha256}  {release.name}\n".encode()
        files: Mapping[str, bytes | Path] = {
            release.name: release.path,
            SUMS: right if sums is None else sums,
            SIGNATURE: signature or self.key.sign(right, trusted_comment(release.version)),
        }
        assets = []
        for name, body in files.items():
            path = download_path(release.version, name)
            self.files[path] = body
            size = len(body) if isinstance(body, bytes) else body.stat().st_size
            url = f"http://127.0.0.1:{server.server_port}{path}"
            assets.append({"name": name, "browser_download_url": url, "size": size})
        offer = {"tag_name": f"v{release.version}", "draft": False, "prerelease": False, "assets": assets}
        self.then = lambda: release_answer(offer)

    def downloaded(self) -> list[str]:
        """The names of the files that the app asked for, in order."""
        with self.lock:
            return [path.rsplit("/", 1)[1] for path in self.downloads]

    def handler(self) -> type[BaseHTTPRequestHandler]:
        stand_in = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802 - http.server's name
                if self.path in stand_in.files:
                    with stand_in.lock:
                        stand_in.downloads.append(self.path)
                    self._file(stand_in.files[self.path])
                    return
                with stand_in.lock:
                    index = len(stand_in.requests)
                    headers = {k.lower(): v for k, v in self.headers.items()}
                    stand_in.requests.append(Request(self.path, headers, time.monotonic()))
                self._answer(*(stand_in.answers[index] if index < len(stand_in.answers) else stand_in.then)())

            def _file(self, body: bytes | Path) -> None:
                if isinstance(body, bytes):
                    self._answer(200, {}, body)
                    return
                with open(body, "rb") as source:
                    self.send_response(200)
                    self.send_header("Content-Length", str(os.fstat(source.fileno()).st_size))
                    self.end_headers()
                    shutil.copyfileobj(source, self.wfile)

            def _answer(self, status: int, headers: dict[str, str], body: bytes) -> None:
                self.send_response(status)
                for name, value in headers.items():
                    self.send_header(name, value)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format: str, *args: object) -> None:  # noqa: A002 - http.server's signature
                pass

        return Handler

    def received(self, count: int) -> list[Request] | None:
        with self.lock:
            return list(self.requests) if len(self.requests) >= count else None

    def count(self) -> int:
        with self.lock:
            return len(self.requests)
