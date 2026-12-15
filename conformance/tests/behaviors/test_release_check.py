"""The app's automatic release check at launch asks for the latest release anonymously and, on a rate limit, does not
ask again with a GitHub token from its environment (`ngterm-update`'s `metadata_response`). The instance gets a fake
`GH_TOKEN` and none of the run's. A Rust-only extension (capability `e2e-feed`): the check goes to a stand-in for
GitHub (`launch(release_feed=...)`)."""

from __future__ import annotations

import sys

import pytest
from agterm_conformance.loopback import serve
from agterm_conformance.releases_api import API_PATH, FAKE_TOKEN, StandIn, rate_limited, release_answer
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("e2e-feed", reason="only a build of the e2e suite's own takes releases from a local feed"),
    pytest.mark.skipif(sys.platform == "darwin", reason="no update format fits a private install on macOS"),
]

CHECK_TIMEOUT = 30.0
DEFERRED = "automatic update check deferred"


def test_a_rate_limited_check_stays_anonymous_and_does_not_ask_again(launch):
    stand_in = StandIn([rate_limited], then=release_answer)
    with serve(stand_in.handler()) as server:
        ctl = launch(release_feed=stand_in.feed(server), github_token=FAKE_TOKEN)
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
