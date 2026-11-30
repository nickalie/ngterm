"""The app's automatic release check at launch asks GitHub anonymously and, on a rate limit, does not ask again with a
GitHub token from its environment (`ngterm-update`'s `metadata_response`). A newer release downloads its checksum
manifest and the manifest's signature, and a signature that does not verify stops the update before the asset
(`Source::prepare`).

Only an instrumented build points its check at a stand-in for GitHub's API (`launch(releases_api=...)`, which
`ngterm-update` reads under `cfg(coverage)` alone), so this test runs on the runners' `--coverage` runs only. The
instance gets a fake `GH_TOKEN` and none of the run's."""

from __future__ import annotations

import sys

import pytest
from agterm_conformance import llvm_profiles
from agterm_conformance.loopback import serve
from agterm_conformance.releases_api import (
    API_PATH,
    DOWNLOAD_PATH,
    FAKE_TOKEN,
    StandIn,
    downloads_url,
    rate_limited,
    release,
)
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.skipif(
        llvm_profiles.profile_dir() is None,
        reason="only an instrumented build reads a stand-in releases API (the runners' --coverage)",
    ),
    pytest.mark.skipif(sys.platform == "darwin", reason="no update format fits a private install on macOS"),
]

CHECK_TIMEOUT = 30.0
DEFERRED = "automatic update check deferred"
FAILED = "release update failed"
REFUSED = "Release signature verification failed. The installation was not changed."
VERSION = "999.0.0"
# The asset of each update format that a private install has: an MSI on Windows, an AppImage on Linux.
ASSETS = [
    f"ngterm-{VERSION}-windows-x86_64.msi",
    f"ngterm-{VERSION}-linux-x86_64.AppImage",
    f"ngterm-{VERSION}-linux-aarch64.AppImage",
]
SUMS = "".join(f"{'0' * 64}  {name}\n" for name in ASSETS).encode()
# Not signed by the release key: the app must refuse the manifest.
SIGNATURE = b"untrusted comment: not the release key\nnot a signature\ntrusted comment: ngterm v999.0.0 SHA256SUMS\n"
RELEASE_FILES = {name: b"not an installer" for name in ASSETS} | {"SHA256SUMS": SUMS, "SHA256SUMS.minisig": SIGNATURE}


def test_a_rate_limited_check_stays_anonymous_and_does_not_ask_again(launch):
    stand_in = StandIn([rate_limited], then=release)
    with serve(stand_in.handler()) as server:
        ctl = launch(
            releases_api=f"http://127.0.0.1:{server.server_port}{API_PATH}",
            github_token=FAKE_TOKEN,
        )
        (request,) = wait_until(lambda: stand_in.received(1), timeout=CHECK_TIMEOUT)[:1]
        wait_until(
            lambda: DEFERRED in ctl.instance.log.read_text(encoding="utf-8", errors="replace"),
            timeout=CHECK_TIMEOUT,
        )
        count = stand_in.count()

    assert request.path == API_PATH
    assert request.headers["accept"] == "application/vnd.github+json"
    assert request.headers["user-agent"].startswith("ngterm/")
    assert "authorization" not in request.headers
    assert count == 1


def _path(name: str) -> str:
    return f"{DOWNLOAD_PATH}v{VERSION}/{name}"


def _newer_release(port: int) -> dict:
    assets = [
        {"name": name, "browser_download_url": f"{downloads_url(port)}v{VERSION}/{name}", "size": len(body)}
        for name, body in RELEASE_FILES.items()
    ]
    return {"tag_name": f"v{VERSION}", "draft": False, "prerelease": False, "assets": assets}


def test_a_newer_release_whose_signature_does_not_verify_downloads_no_asset(launch):
    stand_in = StandIn([], files={_path(name): body for name, body in RELEASE_FILES.items()})
    with serve(stand_in.handler()) as server:
        stand_in.then = lambda: release(_newer_release(server.server_port))
        ctl = launch(releases_api=f"http://127.0.0.1:{server.server_port}{API_PATH}")
        wait_until(
            lambda: REFUSED in ctl.instance.log.read_text(encoding="utf-8", errors="replace"),
            timeout=CHECK_TIMEOUT,
        )

    log = ctl.instance.log.read_text(encoding="utf-8", errors="replace")
    assert any(FAILED in line and REFUSED in line for line in log.splitlines()), log
    assert stand_in.count() == 1
    assert stand_in.downloads == [_path("SHA256SUMS"), _path("SHA256SUMS.minisig")]
