"""Install Update in the title bar: the app quits, the update helper replaces the install, and the new build opens by
itself. An install that failed shows the title bar's notice at the next launch, and the user reads why in its alert
(`ngterm-gpui`'s `updater`). On Linux, a page that could not download the web engine offers Try again.

A Rust-only extension (capability `e2e-feed`), as `behaviors/test_update.py` describes it."""

from __future__ import annotations

import shutil
import sys

import pytest
from agterm_conformance import release_fixture
from agterm_conformance.impls.rust import release_root
from agterm_conformance.loopback import serve
from agterm_conformance.match import assert_ok
from agterm_conformance.releases_api import StandIn, server_error
from agterm_conformance.wait import wait_until
from agterm_conformance.web_engine_fixture import KEY, Mirror, cache

pytestmark = [
    pytest.mark.requires("e2e-feed", reason="only a build of the e2e suite's own takes releases from a local feed"),
    pytest.mark.skipif(sys.platform == "darwin", reason="no release install of the stage on macOS"),
]

TIMEOUT = 60.0
RELEASE_DOWNLOADS = "button name='Release Downloads'"


@pytest.mark.covers("ui:update-available")
def test_install_update_opens_the_app_again_on_the_new_build(launch, ui_for, next_release):
    stand_in = StandIn([])
    with serve(stand_in.handler()) as server:
        stand_in.publish(server, next_release)
        ctl = launch(release_feed=stand_in.feed(server), release_install=True)
        ui = ui_for(ctl)
        button = ui.find("update-available", role="button", timeout=TIMEOUT)
        ui.click(button)

        updated = launch.adopt(ctl)

        assert updated.instance.process.pid != ctl.instance.process.pid
        assert assert_ok(updated.request("version"))["installed"]["version"] == next_release.version
        assert not release_fixture.stages(release_root(updated.instance.root))

        def up_to_date():
            response = updated.request("update.check")
            return response.ok and response.result["text"].startswith("no update offered on ")

        wait_until(up_to_date, timeout=TIMEOUT)
        ui_for(updated).absent("update-available")


@pytest.mark.covers("ui:update-status", "ui:update-available")
def test_a_failed_install_shows_its_notice_at_the_next_launch(launch, ui_for, adapter, next_release):
    stand_in = StandIn([])
    with serve(stand_in.handler()) as server:
        stand_in.publish(server, next_release)
        ctl = launch(release_feed=stand_in.feed(server), release_install=True)
        ui_for(ctl).find("update-available", role="button", timeout=TIMEOUT)
        (stage,) = release_fixture.stages(release_root(ctl.instance.root))
        shutil.rmtree(stage / "unpacked" / release_fixture.ROOT_NAME)

        def installer_failed():
            assert (problem := adapter.wait_for_installer(ctl.instance)) is None, problem
            # no next check clears the notice
            stand_in.then = server_error

        restored = launch.relaunch(ctl, between=installer_failed)

        ui = ui_for(restored)
        ui.click(ui.find("update-status", role="button", timeout=TIMEOUT))
        wait_until(lambda: RELEASE_DOWNLOADS in ui.tree_dump(), timeout=TIMEOUT)
        ui.press("return")
        ui.absent("update-status")


@pytest.mark.requires("e2e-web-engine", reason="only Linux downloads a web engine")
@pytest.mark.covers("ui:htmlOverlay.engine", "ui:htmlOverlay.engine-retry")
def test_a_page_tries_the_web_engine_download_again(launch, ui_for):
    mirror = Mirror(faults=["refuse"])
    with serve(mirror.handler()) as server:
        ctl = launch(web_engine=mirror.engine(server))
        sid = assert_ok(ctl.request("session.new"))["id"]
        ctl.wait_mounted(sid, "left")
        path = ctl.instance.root / "page.html"
        path.write_text("<!doctype html><title>page</title>", encoding="utf-8")
        assert_ok(ctl.request("session.overlay.open", sid, html=str(path)))
        ui = ui_for(ctl)
        ui.find("htmlOverlay.engine", timeout=TIMEOUT)
        retry = ui.find("htmlOverlay.engine-retry", role="button", timeout=TIMEOUT)
        assert len(mirror.ranges) == 1

        ui.click(retry)

        wait_until(lambda: (cache(ctl.instance.state_dir) / KEY).is_dir(), timeout=TIMEOUT)
        ui.absent("htmlOverlay.engine-retry")
    assert len(mirror.ranges) == 2
