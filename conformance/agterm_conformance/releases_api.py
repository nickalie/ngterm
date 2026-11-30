"""A stand-in for GitHub's releases API, which an instrumented Rust build checks (`launch(releases_api=...)`).

Each answer is a function, so a rate limit's reset time comes from the clock when the request arrives."""

from __future__ import annotations

import json
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler

API_PATH = "/repos/nickalie/ngterm/releases/latest"
# Where the stand-in serves a release's files: `download/` beside the API's last segment, as `ngterm-update` reads it.
DOWNLOAD_PATH = API_PATH.rsplit("/", 1)[0] + "/download/"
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


def release(metadata: dict | None = None) -> Answer:
    return 200, {"Content-Type": "application/json"}, json.dumps(metadata or OLD_RELEASE).encode()


@dataclass(frozen=True)
class Request:
    path: str
    headers: dict[str, str]
    at: float


def downloads_url(port: int) -> str:
    """The base of a release's `browser_download_url` on the stand-in at `port`."""
    return f"http://127.0.0.1:{port}{DOWNLOAD_PATH}"


class StandIn:
    """Records each API request with its arrival time and gives the next answer of `answers`, then `then`. A request
    for a path of `files` gets that file and goes to `downloads` instead."""

    def __init__(
        self,
        answers: list[Callable[[], Answer]],
        then: Callable[[], Answer] = rate_limited,
        files: dict[str, bytes] | None = None,
    ) -> None:
        self.answers = answers
        self.then = then
        self.files = files or {}
        self.requests: list[Request] = []
        self.downloads: list[str] = []
        self.lock = threading.Lock()

    def handler(self) -> type[BaseHTTPRequestHandler]:
        stand_in = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802 - http.server's name
                if self.path in stand_in.files:
                    with stand_in.lock:
                        stand_in.downloads.append(self.path)
                    self._answer(200, {}, stand_in.files[self.path])
                    return
                with stand_in.lock:
                    index = len(stand_in.requests)
                    headers = {k.lower(): v for k, v in self.headers.items()}
                    stand_in.requests.append(Request(self.path, headers, time.monotonic()))
                self._answer(*(stand_in.answers[index] if index < len(stand_in.answers) else stand_in.then)())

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
