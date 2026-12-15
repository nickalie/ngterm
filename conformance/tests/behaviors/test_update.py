"""The desktop app updates itself from a release: it finds the newer one, downloads and verifies it, installs it when
the app quits and runs it at the next launch; a release that fails a check changes nothing, and an install that fails
restores the previous one (`ngterm-update`, `ngterm-gpui`'s `updater`).

A Rust-only extension (capability `e2e-feed`). Each instance runs from the tree of a release archive of the stage
(`launch(release_install=True)`), and its feed on 127.0.0.1 offers the same stage as 99.0.0, signed with a key of the
test. `installed` in `version` names the build on disk."""

from __future__ import annotations

import os
import shutil
import sys

import pytest
from agterm_conformance import release_fixture
from agterm_conformance.impls.rust import release_root
from agterm_conformance.loopback import serve
from agterm_conformance.match import assert_error, assert_ok
from agterm_conformance.releases_api import (
    SIGNATURE,
    SUMS,
    ReleaseFeed,
    StandIn,
    release_answer,
    trusted_comment,
)
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("e2e-feed", reason="only a build of the e2e suite's own takes releases from a local feed"),
    pytest.mark.skipif(sys.platform == "darwin", reason="no release install of the stage on macOS"),
]

TIMEOUT = 60.0
BAD_SIGNATURE = "Release signature verification failed. The installation was not changed."
BAD_CHECKSUM = "Downloaded release failed SHA-256 verification. The installation was not changed."
NO_FEED = "update checks are off: this build has no update feed"
RESTORED = "The update could not be installed. The previous installation was restored."


@pytest.fixture
def stand_in():
    return StandIn([], then=release_answer)


@pytest.fixture
def server(stand_in):
    with serve(stand_in.handler()) as server:
        yield server


@pytest.fixture
def start(launch, stand_in, server):
    def start(**options):
        return launch(release_feed=stand_in.feed(server), release_install=True, **options)

    return start


def _root(ctl):
    return release_root(ctl.instance.root)


def _installed(ctl):
    return assert_ok(ctl.request("version"))["installed"]["version"]


def _wait_ready(ctl):
    """Waits until the update waits for the quit: a check then names its window in place of a new check."""

    def ready():
        response = ctl.request("update.check")
        return response.ok and response.result["text"].startswith("update window opened on ")

    wait_until(ready, timeout=TIMEOUT)
    (stage,) = release_fixture.stages(_root(ctl))
    return stage


def _wait_installer(adapter, ctl):
    assert (problem := adapter.wait_for_installer(ctl.instance)) is None, problem


def _log(ctl):
    return ctl.instance.log.read_text(encoding="utf-8", errors="replace")


def test_a_check_finds_the_newer_release(start, stand_in, server, next_release):
    ctl = start(settings={"autoUpdate": False})
    assert stand_in.count() == 0, "a check ran with the automatic checks off"
    stand_in.publish(server, next_release)

    answer = assert_ok(ctl.request("update.check"))["text"]

    assert answer.startswith(f"ngterm {next_release.version} is available on "), answer
    # the check ends with the download, after its answer
    wait_until(lambda: "lastCheck" in assert_ok(ctl.request("version"))["updates"], timeout=TIMEOUT)
    assert stand_in.count() == 1


def test_a_verified_release_waits_for_the_quit_and_changes_nothing_before(start, stand_in, server, next_release):
    stand_in.publish(server, next_release)
    ctl = start()
    before = _installed(ctl)

    stage = _wait_ready(ctl)

    assert stand_in.downloaded() == [SUMS, SIGNATURE, next_release.name]
    assert release_fixture.installed(stage / "unpacked" / release_fixture.ROOT_NAME) == next_release.version
    assert release_fixture.installed(_root(ctl)) == _installed(ctl) == before != next_release.version


def _other_key(stand_in, release):
    right = f"{release.sha256}  {release.name}\n".encode()
    return {"signature": StandIn([]).key.sign(right, trusted_comment(release.version))}


def _changed_manifest(stand_in, release):
    return {"sums": f"{'0' * 64}  {release.name}\n".encode()}


def _changed_comment(stand_in, release):
    right = f"{release.sha256}  {release.name}\n".encode()
    # signed for another release, its comment then changed to name this one
    signed = stand_in.key.sign(right, trusted_comment("98.0.0"))
    return {"signature": signed.replace(b"v98.0.0", f"v{release.version}".encode())}


def _other_release(stand_in, release):
    right = f"{release.sha256}  {release.name}\n".encode()
    return {"signature": stand_in.key.sign(right, trusted_comment("98.0.0"))}


def _changed_archive(stand_in, release):
    sums = f"{'0' * 64}  {release.name}\n".encode()
    return {"sums": sums, "signature": stand_in.key.sign(sums, trusted_comment(release.version))}


@pytest.mark.parametrize(
    ("change", "reason", "archives"),
    [
        (_other_key, BAD_SIGNATURE, 0),
        (_changed_manifest, BAD_SIGNATURE, 0),
        (_changed_comment, BAD_SIGNATURE, 0),
        (_other_release, BAD_SIGNATURE, 0),
        (_changed_archive, BAD_CHECKSUM, 1),
    ],
    ids=["other-key", "changed-manifest", "changed-trusted-comment", "other-release", "changed-archive"],
)
def test_a_release_that_fails_verification_is_refused(
    start, launch, adapter, stand_in, server, next_release, change, reason, archives
):
    stand_in.publish(server, next_release, **change(stand_in, next_release))
    ctl = start()
    before = _installed(ctl)

    wait_until(lambda: reason in _log(ctl), timeout=TIMEOUT)

    assert stand_in.downloaded() == [SUMS, SIGNATURE, *[next_release.name] * archives]
    wait_until(lambda: not release_fixture.stages(_root(ctl)), timeout=TIMEOUT)
    # a quit installs nothing either
    again = launch.relaunch(ctl, between=lambda: _wait_installer(adapter, ctl))
    assert _installed(again) == before


def test_a_quit_installs_the_release_and_the_next_launch_is_up_to_date(
    start, launch, adapter, stand_in, server, next_release
):
    stand_in.publish(server, next_release)
    ctl = start()
    _wait_ready(ctl)
    checks, downloads = stand_in.count(), stand_in.downloaded()

    updated = launch.relaunch(ctl, between=lambda: _wait_installer(adapter, ctl))

    assert _installed(updated) == next_release.version
    assert not release_fixture.stages(_root(updated))
    wait_until(lambda: stand_in.received(checks + 1), timeout=TIMEOUT)

    def up_to_date():
        response = updated.request("update.check")
        return response.ok and response.result["text"].startswith("no update offered on ")

    wait_until(up_to_date, timeout=TIMEOUT)
    assert stand_in.downloaded() == downloads
    assert not release_fixture.stages(_root(updated))


def test_a_failed_install_restores_the_previous_one_and_a_later_one_installs(
    start, launch, adapter, stand_in, server, next_release
):
    stand_in.publish(server, next_release)
    ctl = start()
    before = _installed(ctl)
    stage = _wait_ready(ctl)
    shutil.rmtree(stage / "unpacked" / release_fixture.ROOT_NAME)
    notice = ctl.instance.state_dir / "update-error"
    seen = []

    def installer_failed():
        _wait_installer(adapter, ctl)
        seen.append(notice.read_text(encoding="utf-8").strip())

    restored = launch.relaunch(ctl, between=installer_failed)

    assert seen == [RESTORED]
    assert _installed(restored) == before
    _wait_ready(restored)
    updated = launch.relaunch(restored, between=lambda: _wait_installer(adapter, restored))
    assert _installed(updated) == next_release.version
    assert not os.path.exists(notice)


@pytest.mark.parametrize("broken", ["host", "key"])
def test_a_broken_feed_turns_the_updates_off(launch, stand_in, server, next_release, broken):
    stand_in.publish(server, next_release)
    feed = stand_in.feed(server)
    if broken == "host":
        feed = ReleaseFeed(feed.url.replace("127.0.0.1", "localhost"), feed.key)
    else:
        feed = ReleaseFeed(feed.url, " ")
    ctl = launch(release_feed=feed, release_install=True)

    assert_error(ctl.request("update.check"), NO_FEED)
    assert "updates" not in assert_ok(ctl.request("version"))
    assert stand_in.count() == 0
