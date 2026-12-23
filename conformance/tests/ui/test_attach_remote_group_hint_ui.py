"""File ▸ Attach Remote of a parent whose origin does not list one of its companions as attachable: the parent attaches,
and the panel over it ends with one hint about a hidden split (upstream's #1243). The origin is another instance of the
build behind the harness's own sshd (`remote_origin`)."""

import pytest
from agterm_conformance.match import assert_ok, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd"),
    pytest.mark.requires("desktop-origin", reason="the origin is the desktop app"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's sessions must be Live"),
]

HINT = "; if a split is hidden there, show it and attach that companion on its own"
# The listing, the attach over ssh and the companions after it, on a loaded host.
ATTACHED = 60.0


@pytest.mark.since("0.47.1")
@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}", "live.attach.group", "field:tree.session.hud")
def test_attach_remote_of_a_parent_with_an_unlisted_companion_shows_the_hint_once(launch, remote_origin, ui_for):
    origin = Ctl(remote_origin.instance)
    parent = assert_ok(origin.request("session.new", name="hint-parent"))["id"]
    try:
        origin.wait_mounted(parent, "left")
        # its program ends at once and its pane stays, so the origin names it as a member and offers no live session
        gone = assert_ok(
            origin.request("session.companion.new", parent, name="hint-gone", command="true", wait=True, noSelect=True)
        )["id"]

        def only_the_parent(response):
            rows = {row["id"]: row for row in assert_ok(response)["remote"]["sessions"]}
            members = {member["id"] for member in (rows.get(parent) or {}).get("companions") or []}
            return gone in members and gone not in rows

        origin.wait_response(origin.vocabulary.command("live.tree"), None, only_the_parent)
        viewer = launch(path_prefix=remote_origin.viewer_path)
        remotes = viewer.instance.state_dir / "config" / "remotes.conf"
        # Attach Remote knows only the hosts that the app read there
        viewer = launch.relaunch(viewer, between=lambda: remotes.write_text(f"{remote_origin.host} Origin\n"))
        ui = ui_for(viewer)
        ui.find("session-row")
        ui.menu("File", "Attach Remote…")
        ui.find("pick-palette")
        ui.mouse_click(ui.find(ui.ui_ids.expand("palette-item-{item}", item=parent)))

        def error():
            shown = [node["hud"]["message"] for node in sessions(viewer.tree()) if node.get("hud")]
            return next((message for message in shown if "not attached" in message), None)

        message = wait_until(error, timeout=ATTACHED)
        assert message.endswith(f"not attached: hint-gone (unavailable on {remote_origin.host}){HINT}"), message
        assert message.count(HINT) == 1, message
        assert [node["name"] for node in sessions(viewer.tree()) if node.get("remoteHost")] == ["hint-parent"]
    finally:
        origin.request("session.close", parent)


test_attach_remote_of_a_parent_with_an_unlisted_companion_shows_the_hint_once_below_the_level = ported_ahead(
    test_attach_remote_of_a_parent_with_an_unlisted_companion_shows_the_hint_once
)
