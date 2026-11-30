"""The app's automatic release check at launch asks GitHub anonymously and, on a rate limit, does not ask again with a
GitHub token from its environment (`ngterm-update`'s `metadata_response`).

Only an instrumented build points its check at a stand-in for GitHub's API (`launch(releases_api=...)`, which
`ngterm-update` reads under `cfg(coverage)` alone), so this test runs on the runners' `--coverage` runs only. The
instance gets a fake `GH_TOKEN` and none of the run's."""

from __future__ import annotations

import sys

import pytest
from agterm_conformance import llvm_profiles
from agterm_conformance.loopback import serve
from agterm_conformance.releases_api import API_PATH, FAKE_TOKEN, StandIn, rate_limited, release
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
