"""The first HTML page of an app with no web engine downloads the engine's runtime from its mirror
(`NGTERM_WEB_ENGINE_URL`), checks it, and keeps it for the next launch (`ngterm-update`'s `web_engine`).

A Rust-only extension (capability `e2e-feed`), Linux only: the other builds use the system's engine. The runtime is a
fixture with no working engine in it (`agterm_conformance.web_engine_fixture`): a page that has it fails when its worker
starts, which is how a test sees that the app used it."""

from __future__ import annotations

import sys

import pytest
from agterm_conformance.loopback import serve
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.web_engine_fixture import ENGINE, KEY, Mirror, WebEngine, cache, install_offline

pytestmark = [
    pytest.mark.requires("e2e-feed", reason="only a build of the e2e suite's own takes a web engine fixture"),
    pytest.mark.skipif(not sys.platform.startswith("linux"), reason="only Linux downloads a web engine"),
]

TIMEOUT = 30.0
STARTED_ON_THE_FIXTURE = "the web engine did not start: "
REFUSED = "session.overlay.open: html overlays are not available here: "


def _failure(ctl):
    """Opens a page and gives the reason it fails with, or is refused with: a page that the app restored at its launch
    can have failed the engine already."""
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    path = ctl.instance.root / "page.html"
    path.write_text("<!doctype html><title>page</title>", encoding="utf-8")
    response = ctl.request("session.overlay.open", sid, html=str(path))
    if not response.ok:
        assert response.error.startswith(REFUSED), response
        return response.error.removeprefix(REFUSED)
    page = response.result["pageID"]

    def failed(tree):
        (found,) = [entry for entry in find_session(tree, sid).get("htmlOverlays", []) if entry["id"] == page]
        assert found["state"] == "failed", found
        return found["error"]

    return failed(ctl.wait_tree(failed, timeout=TIMEOUT))


def _cached(ctl):
    """The entries of the cache, its lock left out."""
    root = cache(ctl.instance.state_dir)
    return sorted(entry.name for entry in root.iterdir() if entry.name != ".install.lock")


def test_the_engine_comes_from_the_mirror_once_and_then_from_the_cache(launch):
    mirror = Mirror()
    with serve(mirror.handler()) as server:
        ctl = launch(web_engine=mirror.engine(server))
        assert mirror.ranges == [], "the engine was downloaded before any page needed it"
        assert _failure(ctl).startswith(STARTED_ON_THE_FIXTURE)
        assert mirror.ranges == [None]
        assert _cached(ctl) == [KEY]
        assert (cache(ctl.instance.state_dir) / KEY / ENGINE).read_bytes().startswith(b"no library")

    # The mirror is gone: the next launch has the engine from the cache alone.
    again = launch.relaunch(ctl)
    assert _failure(again).startswith(STARTED_ON_THE_FIXTURE)
    assert mirror.ranges == [None] and _cached(again) == [KEY]


def test_an_interrupted_download_continues_at_the_next_launch(launch):
    mirror = Mirror(faults=["cut"])
    with serve(mirror.handler()) as server:
        ctl = launch(web_engine=mirror.engine(server))
        assert not _failure(ctl).startswith(STARTED_ON_THE_FIXTURE)
        assert _cached(ctl) == [f"{KEY}.download"]
        again = launch.relaunch(ctl)
        assert _failure(again).startswith(STARTED_ON_THE_FIXTURE)

    assert mirror.ranges == [None, f"bytes={mirror.half}-"]
    assert _cached(again) == [KEY]


def test_an_engine_that_fails_its_checksum_is_refused_and_not_kept(launch):
    good = Mirror().archive
    mirror = Mirror(body=good[:-1] + bytes([good[-1] ^ 1]))
    with serve(mirror.handler()) as server:
        ctl = launch(web_engine=mirror.engine(server))
        assert _failure(ctl) == "The web engine archive failed SHA-256 verification."
    assert _cached(ctl) == []


def test_broken_pins_reach_the_page_and_download_nothing(launch):
    mirror = Mirror()
    with serve(mirror.handler()) as server:
        ctl = launch(web_engine=WebEngine(mirror.engine(server).url, f"12:no-hash:{KEY}"))
        assert _failure(ctl) == "Invalid web engine integrity pins."
    assert mirror.ranges == []


def test_an_archive_installs_offline_and_only_with_the_pinned_checksum(launch, adapter, tmp_path):
    mirror = Mirror()
    archive = tmp_path / "engine.tar.zst"
    with serve(mirror.handler()) as server:
        ctl = launch(web_engine=mirror.engine(server))

        def install(data):
            archive.write_bytes(data)
            return install_offline(adapter, ctl.instance, archive)

        refused = install(mirror.archive[:-1] + b"x")
        assert refused.returncode == 1
        assert refused.stderr == "ngterm: The web engine archive failed SHA-256 verification.\n"
        assert _cached(ctl) == []

        installed = install(mirror.archive)
        assert installed.returncode == 0, installed.stderr
        assert installed.stdout == f"Web engine installed in {cache(ctl.instance.state_dir) / KEY}\n"
        assert _failure(ctl).startswith(STARTED_ON_THE_FIXTURE)
    assert mirror.ranges == []
