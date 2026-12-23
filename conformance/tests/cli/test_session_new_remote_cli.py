"""`ngtermctl session new --remote HOST` against a real origin (upstream's `session new --remote`, #1061): the origin
creates the session once over ssh and the viewer attaches it, selected, into the current workspace of its window (or
of `--window`). `--workspace-name`, `--cwd` and `--command` reach the origin's session; `--origin-window` names a
desktop origin's window, and a desktop with several windows refuses without it. The origin is `ngterm-headless` or a
desktop instance behind the harness's own sshd (`remote_origin`)."""

import re
from collections.abc import Mapping
from typing import Any

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids, sessions, workspaces
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.remote_origin import SSH_BOUND_REPLY

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the remote origin's sshd is POSIX only"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's sessions must be Live"),
    pytest.mark.since("0.43.0"),
]

UNREACHABLE = "ngterm-cli-unreachable.invalid"
HEADLESS_ORIGIN = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)
HEADLESS = pytest.mark.parametrize("remote_origin", [HEADLESS_ORIGIN], indirect=True)
DESKTOP = pytest.mark.parametrize("remote_origin", ["instance"], indirect=True)


def _cli(adapter: Any, viewer: Ctl) -> Cli:
    return Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)


def _created(result) -> str:
    """The new row's id, the one line `session new --remote` prints."""
    assert (result.returncode, result.stderr) == (0, ""), (result.argv, result.returncode, result.stderr)
    assert re.fullmatch(r"[0-9A-F-]{36}\n", result.stdout), result.stdout
    return result.stdout.strip()


def _refused(result, error: str) -> None:
    assert (result.returncode, result.stdout, result.stderr) == (1, "", f"error: {error}\n"), result


def _new(cli: Cli, *argv: str):
    return cli("session", "new", "--remote", *argv, timeout=SSH_BOUND_REPLY)


def _workspace_of(tree: Any, session_id: str) -> Mapping:
    return next(ws for ws in workspaces(tree) if any(s["id"] == session_id for s in ws.get("sessions", [])))


def _select_window(ctl: Ctl, window: str) -> None:
    """Makes `window` frontmost, so that a request without a window does not go to the window under test."""
    assert_ok(ctl.request("window.select", window))

    def active(response: Any) -> bool:
        return any(w["id"] == window and w.get("active") is True for w in assert_ok(response)["windows"])

    active.__qualname__ = f"window {window} active"
    ctl.wait_response("window.list", None, active)


def _all_session_ids(ctl: Ctl, windows: list[str]) -> dict[str, Any]:
    return {window: session_ids(assert_ok(ctl.request("tree", window=window))) for window in windows}


def _origin_session(origin: Ctl, row: Any) -> str:
    sid = row["remoteSessionID"]
    origin.wait_tree(lambda tree: any(s["id"] == sid for s in sessions(tree)))
    return sid


@HEADLESS
@pytest.mark.covers("cli:session new", "session.remote.new")
def test_the_new_session_attaches_selected_into_the_current_workspace(adapter, remote_origin, remote_viewer):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    current = assert_ok(viewer.request("workspace.new", name="cli-remote-current"))["id"]
    assert_ok(viewer.request("workspace.select", current))

    row_id = _created(_new(_cli(adapter, viewer), remote_origin.host))

    tree = viewer.tree()
    row = find_session(tree, row_id)
    assert (row["remoteHost"], row["active"]) == (remote_origin.host, True), row
    assert _workspace_of(tree, row_id)["id"] == current
    sid = _origin_session(origin, row)
    origin_ws = _workspace_of(origin.tree(), sid)
    assert origin_ws["name"] == "cli-remote-current"
    assert find_session(origin.tree(), sid)["active"] is False, "the origin keeps its own selection"


@HEADLESS
@pytest.mark.covers("cli:session new", "session.remote.new")
def test_the_workspace_name_cwd_and_command_reach_the_origins_session(adapter, remote_origin, remote_viewer, tmp_path):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    command = "sh -c 'printf \"%s-%s\\n\" from command; exec sh'"

    row_id = _created(_new(_cli(adapter, viewer), remote_origin.host, "--workspace-name", "cli-remote-ws",
                           "--cwd", str(tmp_path), "--command", command))

    sid = _origin_session(origin, find_session(viewer.tree(), row_id))
    tree = origin.tree()
    assert _workspace_of(tree, sid)["name"] == "cli-remote-ws"
    assert find_session(tree, sid)["cwd"] == str(tmp_path)
    origin.wait_text(sid, r"from-command")


@HEADLESS
@pytest.mark.since("0.47.0")
@pytest.mark.covers("cli:session new", "session.remote.new")
@pytest.mark.parametrize("place", ["id", "root"])
def test_an_existing_workspace_of_the_origin_takes_the_session_and_the_viewer_keeps_its_selection(
    adapter, remote_origin, remote_viewer, place
):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    named = assert_ok(origin.request("workspace.new", name="cli-remote-existing"))["id"]
    count = len(workspaces(origin.tree()))
    selected = assert_ok(viewer.request("session.new"))["id"]

    row_id = _created(_new(_cli(adapter, viewer), remote_origin.host, "--no-select", "--workspace",
                           named if place == "id" else "root"))

    tree = viewer.tree()
    assert find_session(tree, row_id)["active"] is False
    assert find_session(tree, selected)["active"] is True
    sid = _origin_session(origin, find_session(tree, row_id))
    origin_ws = _workspace_of(origin.tree(), sid)
    if place == "id":
        assert origin_ws["id"] == named
        assert len(workspaces(origin.tree())) == count, "no workspace is created"
    else:
        assert origin_ws.get("root") is True, origin_ws


@HEADLESS
@pytest.mark.covers("cli:session new", "session.remote.new")
def test_window_names_the_viewer_window_the_row_lands_in(adapter, remote_origin, remote_viewer):
    viewer = remote_viewer
    first = assert_ok(viewer.request("window.list"))["windows"][0]["id"]
    second = assert_ok(viewer.request("window.new", name="cli-remote-second"))["id"]
    _select_window(viewer, first)

    row_id = _created(_new(_cli(adapter, viewer), remote_origin.host, "--window", second))

    row = find_session(assert_ok(viewer.request("tree", window=second)), row_id)
    assert (row["remoteHost"], row["active"]) == (remote_origin.host, True), row
    assert row_id not in session_ids(assert_ok(viewer.request("tree", window=first)))


@HEADLESS
@pytest.mark.covers("cli:session new", "session.remote.new")
def test_the_refusals_name_their_reason(adapter, remote_origin, remote_viewer):
    viewer = remote_viewer
    cli = _cli(adapter, viewer)
    origin = Ctl(remote_origin.instance)
    windows = [w["id"] for w in assert_ok(viewer.request("window.list"))["windows"] if w["open"]]
    before = _all_session_ids(viewer, windows)
    origin_before = session_ids(origin.tree())

    _refused(_new(cli, remote_origin.host, "--origin-window", "w1"),
             f"{remote_origin.host} runs ngterm-headless, which has no windows to name")
    _refused(_new(cli, UNREACHABLE), f"{UNREACHABLE} did not answer; nothing was created")
    remote = assert_ok(viewer.instance.client().send(
        {"cmd": "window.remote.open", "args": {"host": UNREACHABLE}}, timeout=SSH_BOUND_REPLY))["id"]
    _refused(_new(cli, remote_origin.host, "--window", remote),
             "session.remote.new is not available in a remote window")
    _refused(_new(cli.on(remote_origin.instance), remote_origin.host),
             "session.remote.new is not supported on this platform")

    assert _all_session_ids(viewer, windows) == before
    assert session_ids(origin.tree()) == origin_before


@DESKTOP
@pytest.mark.covers("cli:session new", "session.remote.new")
def test_a_desktop_with_several_windows_needs_origin_window(adapter, remote_origin, remote_viewer):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    first = assert_ok(origin.request("window.list"))["windows"][0]
    second = assert_ok(origin.request("window.new", name="cli-origin-second"))["id"]
    cli = _cli(adapter, viewer)
    try:
        _select_window(origin, first["id"])
        viewer_windows = [w["id"] for w in assert_ok(viewer.request("window.list"))["windows"] if w["open"]]
        viewer_before = _all_session_ids(viewer, viewer_windows)
        origin_before = _all_session_ids(origin, [first["id"], second])
        listed = ", ".join(f"{w['id'][:8].lower()} {w['name']}"
                           for w in (first, {"id": second, "name": "cli-origin-second"}))
        _refused(_new(cli, remote_origin.host),
                 f"{remote_origin.host} has 2 open windows; name one with --origin-window: {listed}")
        _refused(_new(cli, remote_origin.host, "--origin-window", "zzzz"), f"{remote_origin.host} has no window zzzz")
        assert _all_session_ids(viewer, viewer_windows) == viewer_before
        assert _all_session_ids(origin, [first["id"], second]) == origin_before

        row_id = _created(_new(cli, remote_origin.host, "--origin-window", second[:8]))

        sid = find_session(viewer.tree(), row_id)["remoteSessionID"]
        assert any(s["id"] == sid for s in sessions(assert_ok(origin.request("tree", window=second))))
        assert all(s["id"] != sid for s in sessions(assert_ok(origin.request("tree", window=first["id"]))))
    finally:
        assert_ok(origin.request("window.close", second))
