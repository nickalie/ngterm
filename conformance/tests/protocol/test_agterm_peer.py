"""Attaching a Mac that runs upstream agterm, not ngterm (`agterm-peer`, a Rust-only extension): `ngtermctl live tree
HOST`, `live attach HOST ID` and what an attached session then shows, a remote window onto an agterm-server or a Mac
app (`window.remote.open agterm:HOST`) and a page on its loopback, against loopback machines whose far side answers as
agterm does (`agterm_conformance.fake_agterm`), reached by the instance's own ssh through a real `sshd`
(`agterm_conformance.loopback_ssh`). The last section holds what the remote layer took from upstream since
v0.43.0, each toward agterm's names.

The module's viewer runs with the machines' ssh client first on its PATH. `studio` runs agterm alone; `both` runs agterm
and an ngterm (another instance of the build, Live on), so a listing of both apps shows; `server` runs agterm-server;
`lan` runs agterm behind a proxy whose ssh links a test cuts.
Each test adds the sessions it needs to the app on `studio` and closes the rows it attached; the app keeps no state
between tests that a test reads."""

import re
import shlex
import uuid
from http.server import BaseHTTPRequestHandler
from urllib.parse import urlsplit

import pytest
from agterm_conformance import fake_agterm
from agterm_conformance.agterm_mac import LISTING_HEADER, AgtermMac, AgtermWorld
from agterm_conformance.loopback import serve
from agterm_conformance.match import assert_error, assert_ok, find_session, session_ids, sessions
from agterm_conformance.plugin import Cli, Ctl, launch_options
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_text, wait_until

pytestmark = [
    pytest.mark.requires(
        "agterm-peer",
        reason="attaching an upstream agterm Mac is the Rust build's extension; agterm attaches only agterm",
    ),
    # the loopback machine's sshd is POSIX only; Windows lacks this claim, so `--must-pass agterm-peer` excuses the skip
    # there and holds the Windows viewer to test_agterm_peer_windows.py instead
    pytest.mark.requires(
        "posix-command-line",
        reason="a Windows viewer runs a remote pane's attach through viewer-run, not as a /bin/sh line",
    ),
]

# `peer::missing_phrase(Agterm)`, the header of an agterm listing: what agterm lacks at every release
MISSING = "the agent chat view and Kitty clipboard paste are not available"
GONE = "ngterm: remote session is gone"
# an agterm before v0.43.0, whose Mac app serves no remote window
AGTERM_VERSION = "0.42.3"
# a remote window's first snapshot comes after an ssh `version` probe and an ssh catalog stream
CONNECT = 60.0
# `not_live::hint` for an agterm in restore mode none
NOT_LIVE = (
    "agterm on studio is not in Live sessions mode: set Settings > General > Restore sessions to Live sessions and "
    "restart agterm; only sessions started after that can be attached"
)


@pytest.fixture(scope="module")
def world(tmp_path_factory):
    world = AgtermWorld(tmp_path_factory.mktemp("agterm-peer"))
    try:
        yield world
    finally:
        world.stop()


@pytest.fixture(scope="module")
def studio(world) -> AgtermMac:
    return world.agterm_mac("studio")


@pytest.fixture(scope="module")
def viewer(adapter, world, request):
    instance = adapter.launch(path_prefix=[world.client.bin], **launch_options(request))
    try:
        yield Ctl(instance)
    finally:
        adapter.stop(instance)


@pytest.fixture
def vcli(adapter, viewer) -> Cli:
    return Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)


@pytest.fixture
def fresh(studio, viewer):
    """The app on `studio` starts empty and every row a test attached is closed after it (which only detaches)."""
    studio.remove_all()
    before = {s["id"] for s in _sessions(viewer)}
    yield studio
    for session in _sessions(viewer):
        if session["id"] not in before:
            viewer.request("session.close", session["id"])
    studio.remove_all()


def _sessions(ctl):
    return list(sessions(ctl.tree()))


def _attach(vcli, host, session_id):
    """`ngtermctl live attach HOST ID`: the local row's id, which a create command echoes."""
    result = vcli("live", "attach", host, session_id)
    assert result.returncode == 0, (result.stdout, result.stderr)
    local = result.stdout.strip()
    assert re.fullmatch(r"[0-9A-F-]{36}", local), result.stdout
    # its pane reads back only once the row is realized
    Ctl(vcli.instance).wait_tree(lambda tree: find_session(tree, local).get("realized"))
    return local


def _left(tree, local):
    return next(surface for surface in find_session(tree, local)["surfaces"] if surface["kind"] == "left")


def _zmx_attaches(mac, daemon):
    return [call for call in mac.calls("zmx") if call["argv"][:2] == ["attach", daemon]]


# -- the listing


def test_live_tree_lists_an_agterm_macs_sessions_under_a_header_naming_what_it_lacks(vcli, fresh):
    build = fresh.add_session("build", cwd="/Users/me/repo", split=True, foreground=["claude"])
    notes = fresh.add_session("notes", cwd="/Users/me/notes", context="writing")
    result = vcli("live", "tree", "studio")
    assert (result.returncode, result.stderr) == (0, ""), result.stdout
    assert result.stdout == (
        f"agterm on studio: {MISSING}\n"
        f"  Main/work/build (split horizontal)  [{build['id']}]  /Users/me/repo  claude\n"
        f"  Main/work/notes  [{notes['id']}]  /Users/me/notes  writing\n"
    )
    # the listing reached agterm's CLI with its own live group
    assert fresh.calls("agtermctl")[-1]["argv"] == ["zmx", "tree", "--json"]


@pytest.mark.parametrize("release", ["0.47.2", "0.45.0", "0.43.0", AGTERM_VERSION])
def test_live_tree_names_the_same_limits_for_every_agterm_release(vcli, fresh, release):
    """A listing reads no stream, so its header names only what agterm lacks at every release: never the page
    companions that only an agterm before v0.44.0 does not hand over, nor the renames that only one before v0.47.0 does
    not send."""
    fresh.release(release)
    build = fresh.add_session("build", cwd="/Users/me/repo")
    page = fresh.add_page("board", parent=build)
    result = vcli("live", "tree", "studio")
    assert (result.returncode, result.stderr) == (0, ""), result.stdout
    assert result.stdout.splitlines()[0] == f"agterm on studio: {MISSING}", result.stdout
    assert f"[{page['id']}]" in result.stdout, result.stdout


def test_live_tree_json_stamps_the_agterm_peer_on_the_endpoint(vcli, fresh):
    build = fresh.add_session("build")
    result = vcli("live", "tree", "studio", "--json")
    assert result.returncode == 0, result.stderr
    remote = result.json()["result"]["remote"]
    assert remote["host"] == "studio"
    assert remote["endpoint"] == {**fresh.endpoint, "peer": "agterm"}
    assert [s["id"] for s in remote["sessions"]] == [build["id"]]
    assert remote["sessions"][0]["panes"] == build["panes"]


def test_an_empty_agterm_listing_names_the_app(vcli, fresh):
    result = vcli("live", "tree", "studio")
    assert (result.returncode, result.stdout, result.stderr) == (0, "no attachable sessions on studio (agterm)\n", "")
    # agterm listed nothing, so it was asked its restore mode: Live sessions, so nothing more is said
    assert fresh.calls("agtermctl")[-1]["argv"] == ["restore", "mode", "--json"]


def test_an_empty_agterm_outside_live_sessions_mode_says_how_to_turn_it_on(vcli, fresh):
    fresh.update(lambda state: state.update(restore="none"))
    try:
        result = vcli("live", "tree", "studio")
        assert (result.returncode, result.stderr) == (0, ""), result.stdout
        assert result.stdout == f"no attachable sessions on studio (agterm)\n{NOT_LIVE}\n"
        remote = vcli("live", "tree", "studio", "--json").json()["result"]["remote"]
        assert remote["sessions"] == []
        assert remote["restore"]["active"] == "none"
        # the ask only reads the mode: nothing set it
        asked = [call["argv"] for call in fresh.calls("agtermctl")]
        assert ["restore", "mode", "--json"] in asked
        assert all(argv[:2] != ["restore", "mode"] or argv == ["restore", "mode", "--json"] for argv in asked)
        assert fresh.state()["restore"] == "none"
        # an agterm with a session is not asked
        fresh.add_session("build")
        before = len(fresh.calls("agtermctl"))
        listed = vcli("live", "tree", "studio")
        assert NOT_LIVE not in listed.stdout
        assert [call["argv"] for call in fresh.calls("agtermctl")[before:]] == [["zmx", "tree", "--json"]]
    finally:
        fresh.update(lambda state: state.update(restore="live"))


def test_the_listing_offers_the_macs_own_pages_with_no_panes(vcli, fresh):
    build = fresh.add_session("build")
    docs = fresh.add_page("docs")
    notes = fresh.add_page("notes", parent=build)
    orphan = fresh.add_page("orphan", parent={"id": "AAAAAAAA-0000-0000-0000-000000000000"})
    result = vcli("live", "tree", "studio", "--json")
    assert result.returncode == 0, result.stderr
    remote = result.json()["result"]["remote"]
    assert "headless" not in remote, "a Mac app is not an agterm-server"
    rows = {row["id"]: row for row in remote["sessions"]}
    assert set(rows) == {build["id"], docs["id"], notes["id"]}, "a page companion of no listed parent is left out"
    assert orphan["id"] not in rows
    for page in (docs, notes):
        assert (rows[page["id"]]["content"], rows[page["id"]]["panes"]) == ("page", []), rows[page["id"]]
    assert rows[notes["id"]]["parent"] == build["id"]
    assert rows[build["id"]]["companions"] == [{"id": notes["id"], "name": "notes"}]
    text = vcli("live", "tree", "studio")
    assert (text.returncode, text.stderr) == (0, ""), text.stdout
    assert docs["id"] in text.stdout and build["id"] in text.stdout, text.stdout


def test_a_session_whose_daemons_are_gone_is_not_listed(vcli, fresh):
    gone = fresh.add_session("gone")
    kept = fresh.add_session("kept")
    fresh.end_daemons(gone)
    remote = vcli("live", "tree", "studio", "--json").json()["result"]["remote"]
    assert [s["id"] for s in remote["sessions"]] == [kept["id"]]


def test_agterm_pin_reaches_agterm_and_ngterm_pin_refuses_a_mac_without_ngterm(vcli, fresh):
    build = fresh.add_session("build")
    pinned = vcli("live", "tree", "agterm:studio", "--json")
    assert pinned.returncode == 0, pinned.stderr
    remote = pinned.json()["result"]["remote"]
    assert remote["endpoint"]["peer"] == "agterm"
    assert [s["id"] for s in remote["sessions"]] == [build["id"]]
    # the pin reaches the app ssh is given the destination without: ssh connected to studio
    asked = len(fresh.calls("agtermctl"))
    ngterm_only = vcli("live", "tree", "ngterm:studio")
    assert ngterm_only.returncode != 0, ngterm_only.stdout
    assert "agterm" not in ngterm_only.stdout + ngterm_only.stderr, ngterm_only
    assert len(fresh.calls("agtermctl")) == asked, "ngterm:studio must not fall back to agterm's CLI"


def test_the_listing_runs_ssh_with_the_destination_alone(vcli, fresh, world):
    fresh.add_session("build")
    assert vcli("live", "tree", "agterm:studio").returncode == 0
    argv = world.client.invocations()[-1]
    assert "studio" in argv and "agterm:studio" not in argv, argv
    assert argv[:2] == ["-T", "-o"], argv
    assert "BatchMode=yes" in argv, argv
    command = shlex.split(argv[-1])
    assert command[:2] == ["/bin/sh", "-c"], command
    assert LISTING_HEADER in command[2] and "agtermctl zmx tree --json" in command[2], command


# -- one host that runs both apps


@pytest.fixture(scope="module")
def both(world, adapter, request):
    """`both` runs agterm and an ngterm: another instance of the build under test, Live on, with one live session."""
    mac = world.agterm_mac("both")
    origin = adapter.launch(settings={"restoreMode": "live"}, **launch_options(request))
    try:
        mac.install_ngtermctl(adapter.ctl_path, origin.state_dir)
        yield mac, Ctl(origin)
    finally:
        adapter.stop(origin)


def test_a_host_running_both_apps_lists_the_sessions_of_both_and_a_pin_lists_one(vcli, both):
    mac, origin = both
    mac.remove_all()
    agterm_session = mac.add_session("from-agterm")
    ngterm_ids = {s["id"] for s in sessions(origin.tree())}
    plain = vcli("live", "tree", "both", "--json")
    assert plain.returncode == 0, plain.stderr
    remote = plain.json()["result"]["remote"]
    # ngterm's answer, with agterm's beside it: each app's sessions under the endpoint they attach through
    assert "peer" not in remote["endpoint"], remote["endpoint"]
    assert {s["id"] for s in remote["sessions"]} <= ngterm_ids, remote["sessions"]
    beside = remote["beside"]
    assert beside["host"] == "both"
    assert beside["endpoint"] == {**mac.endpoint, "peer": "agterm"}
    assert [s["id"] for s in beside["sessions"]] == [agterm_session["id"]]
    assert mac.calls("agtermctl")[-1]["argv"] == ["zmx", "tree", "--json"], "one listing asked both apps"

    text = vcli("live", "tree", "both")
    assert (text.returncode, text.stderr) == (0, ""), text.stdout
    lines = text.stdout.splitlines()
    header = lines.index(f"agterm on both: {MISSING}")
    assert header > 0 and "agterm" not in "".join(lines[:header]), text.stdout
    assert lines[header + 1 :] == [f"  Main/work/from-agterm  [{agterm_session['id']}]  {agterm_session['cwd']}"]

    pinned = vcli("live", "tree", "agterm:both", "--json")
    assert pinned.returncode == 0, pinned.stderr
    remote = pinned.json()["result"]["remote"]
    assert remote["endpoint"]["peer"] == "agterm"
    assert [s["id"] for s in remote["sessions"]] == [agterm_session["id"]]
    assert "beside" not in remote, remote

    own = vcli("live", "tree", "ngterm:both", "--json").json()["result"]["remote"]
    assert {s["id"] for s in own["sessions"]} <= ngterm_ids and "beside" not in own, own


def test_an_agterm_outside_live_sessions_mode_beside_an_ngterm_says_why_after_ngterms_sessions(vcli, both):
    mac, _ = both
    mac.remove_all()
    mac.update(lambda state: state.update(restore="none"))
    try:
        result = vcli("live", "tree", "both")
        assert (result.returncode, result.stderr) == (0, ""), result.stdout
        lines = result.stdout.splitlines()
        assert lines[-2:] == ["no attachable sessions on both (agterm)", NOT_LIVE.replace(" on studio ", " on both ")]
        assert "agterm" not in "".join(lines[:-2]), result.stdout
        remote = vcli("live", "tree", "both", "--json").json()["result"]["remote"]
        assert "restore" not in remote, "the restore mode is agterm's, not ngterm's"
        assert remote["beside"]["restore"]["active"] == "none"
    finally:
        mac.update(lambda state: state.update(restore="live"))


def test_an_agterm_session_beside_an_ngterm_attaches_through_the_macs_own_zmx(viewer, vcli, both):
    mac, _origin = both
    mac.remove_all()
    build = mac.add_session("beside")
    daemon = build["panes"][0]["daemon"]
    before = {s["id"] for s in _sessions(viewer)}
    try:
        local = _attach(vcli, "both", build["id"])
        session = find_session(viewer.tree(), local)
        assert (session["name"], session["remoteHost"]) == ("beside", "both")
        wait_text(viewer, local, re.escape(f"attached {daemon}"), timeout=30)
        env = _zmx_attaches(mac, daemon)[0]["env"]
        assert env.get("ZMX_DIR") == mac.endpoint["socketDirectory"], env
        # the row's stream opens with agterm's CLI, though the host's own listing is ngterm's
        mac.wait_call(lambda call: call["argv"] == ["zmx", "present", build["id"]], program="agtermctl")
    finally:
        for session in _sessions(viewer):
            if session["id"] not in before:
                viewer.request("session.close", session["id"])
        mac.remove_all()


# -- attaching


def test_live_attach_runs_each_pane_through_the_macs_own_zmx(viewer, vcli, fresh, world):
    build = fresh.add_session("build")
    daemon = build["panes"][0]["daemon"]
    local = _attach(vcli, "studio", build["id"])
    session = find_session(viewer.tree(), local)
    assert session["name"] == "build"
    assert session["remoteHost"] == "studio"
    assert session["remoteSessionID"] == build["id"], "the row names its session on the Mac"
    wait_text(viewer, local, re.escape(f"attached {daemon}"), timeout=30)

    call = _zmx_attaches(fresh, daemon)[0]
    # zmx's attach contract (upstream's `attachCommand`), its create-only guard after the daemon's name
    assert call["argv"][2:4] == ["/bin/sh", "-c"], call
    assert GONE in call["argv"][4], call
    env = call["env"]
    assert (env.get("ZMX_SESSION"), env.get("ZMX_SESSION_PREFIX"), env.get("ZMX_NO_DETACH_KEY")) == ("", "", "1"), env
    assert env.get("ZMX_DIR") == fresh.endpoint["socketDirectory"], env
    assert env.get("ZMX_MANAGED"), "the pane opts into explicit leadership"
    assert call["ngterm"] == [], "nothing of this build's own attach contract reaches agterm's zmx"

    # the zmx client's role report is read as this pane's lead
    viewer.wait_tree(lambda tree: find_session(tree, local)["surfaces"][0].get("lead") == "leader")

    # the pane is the Mac's shell: a typed line runs there
    viewer.request("session.type", local, text="echo $((6*7))-on-agterm\r")
    wait_text(viewer, local, r"42-on-agterm", timeout=30)

    # the attach ran ssh with a pty, quiet, to the destination
    attach = next(
        argv
        for argv in world.client.invocations()
        if argv[0] != "-G" and any("attach" in word and daemon in word for word in argv)
    )
    assert attach[0] == "-tt" and "LogLevel=ERROR" in attach and "studio" in attach, attach


def test_an_attached_agterm_split_arrives_split_with_both_panes_attached(viewer, vcli, fresh):
    build = fresh.add_session("pair", split=True)
    local = _attach(vcli, "studio", build["id"])
    for pane in build["panes"]:
        fresh.wait_call(lambda call, d=pane["daemon"]: call["argv"][:2] == ["attach", d], program="zmx")
    session = find_session(viewer.tree(), local)
    assert session.get("hasSplit") is True, session


def test_the_presentation_stream_opens_with_agterms_cli_and_mirrors_its_frames(viewer, vcli, fresh):
    build = fresh.add_session(
        "watched",
        snapshot={
            "status": {"status": "active", "blink": False},
            "context": "compiling",
        },
    )
    local = _attach(vcli, "studio", build["id"])
    fresh.wait_call(lambda call: call["argv"] == ["zmx", "present", build["id"]], program="agtermctl")
    hello = fresh.wait_received(build["id"], "hello")["hello"]
    assert hello["version"] == 1, hello

    viewer.wait_tree(lambda tree: find_session(tree, local).get("status") == "active")
    viewer.wait_tree(lambda tree: find_session(tree, local).get("context") == "compiling")

    fresh.push(build["id"], "context", context="linking")
    viewer.wait_tree(lambda tree: find_session(tree, local).get("context") == "linking")
    fresh.push(build["id"], "status", status={"status": "blocked", "blink": True})
    viewer.wait_tree(lambda tree: find_session(tree, local).get("status") == "blocked")


def test_the_stream_speaks_agterms_new_kinds_and_shows_its_checkmark(viewer, vcli, fresh):
    build = fresh.add_session("checked")
    local = _attach(vcli, "studio", build["id"])
    kinds = fresh.wait_received(build["id"], "hello")["hello"]["kinds"]
    assert "status.checkmark" in kinds, kinds
    # agterm's name for the loopback forward goes with the page kinds, and only toward agterm
    assert ("page.forward" in kinds) == ("page.request" in kinds), kinds
    fresh.push(build["id"], "status", status={"status": "blocked", "blink": False, "shape": "checkmark"})
    viewer.wait_tree(lambda tree: find_session(tree, local).get("statusShape") == "checkmark")


def test_a_notification_from_the_agterm_session_reaches_the_viewer(viewer, vcli, fresh):
    build = fresh.add_session("notifier")
    local = _attach(vcli, "studio", build["id"])
    fresh.wait_received(build["id"], "hello")
    baseline = viewer.events_baseline()
    fresh.push(build["id"], "notify", notify={"title": "Build", "body": "done on agterm", "source": "control"})
    viewer.wait_event(baseline, "notify", lambda event: "done on agterm" in str(event), timeout=30)


def test_an_agterm_hud_shows_on_the_attached_row(viewer, vcli, fresh):
    build = fresh.add_session("hud")
    local = _attach(vcli, "studio", build["id"])
    fresh.wait_received(build["id"], "hello")
    fresh.push(build["id"], "hud", hud={"spec": {"message": "deploying from agterm"}, "generation": 1})
    viewer.wait_tree(
        lambda tree: (find_session(tree, local).get("hud") or {}).get("message") == "deploying from agterm"
    )
    fresh.push(build["id"], "hud")
    viewer.wait_tree(lambda tree: not find_session(tree, local).get("hud"))


def test_an_overlay_agterm_hands_over_runs_its_job_through_agtermctl(viewer, vcli, fresh, world):
    build = fresh.add_session("overlaid")
    local = _attach(vcli, "studio", build["id"])
    fresh.wait_received(build["id"], "presenter.acquire")
    fresh.push(build["id"], "overlay.request", overlay={"job": "job-7", "follow": False, "wait": False})
    fresh.wait_call(lambda call: call["argv"] == ["session", "overlay", "run-job", "job-7"], program="agtermctl")
    viewer.wait_tree(lambda tree: find_session(tree, local).get("overlay") is True)
    kinds = [surface["kind"] for surface in find_session(viewer.tree(), local)["surfaces"]]
    assert "overlay" in kinds, kinds
    run = next(argv for argv in world.client.invocations() if any("run-job" in word for word in argv))
    assert run[0] == "-tt" and "studio" in run, run


@pytest.fixture
def slow_abnormal_exit(viewer):
    """The viewer counts any nonzero exit within a minute as a failure to launch, so the gone attach (a fast loopback
    login, ~200 ms) always falls inside `abnormal-command-exit-runtime`, however loaded the host is."""
    path = viewer.instance.state_dir / "config" / "ghostty.conf"
    original = path.read_text(encoding="utf-8")
    path.write_text(original.rstrip("\n") + "\nabnormal-command-exit-runtime = 60000\n", encoding="utf-8")
    assert assert_ok(viewer.request("config.reload")) == {"count": 0}
    yield
    path.write_text(original, encoding="utf-8")
    assert assert_ok(viewer.request("config.reload")) == {"count": 0}


def test_a_daemon_gone_before_the_attach_prints_the_gone_line_and_hands_back_no_shell(
    viewer, vcli, fresh, slow_abnormal_exit
):
    build = fresh.add_session("vanishing")
    fresh.vanish_on_attach(build)
    local = _attach(vcli, "studio", build["id"])
    # the attach ends within `abnormal-command-exit-runtime`, and a remote pane, whose end the app's notice panel
    # names, never gets the terminal's "failed to launch" note, which would echo the internal ssh line and scroll the
    # gone line off the screen
    viewer.wait_tree(lambda tree: _left(tree, local).get("attachEnded") is True, timeout=30)
    wait_text(viewer, local, re.compile(rf"^{re.escape(GONE)}$", re.M), timeout=30)
    text = assert_ok(viewer.request("session.text", local, all=True))["text"]
    assert "agterm$" not in text and "attached " not in text, text
    assert "failed to launch" not in text and "ssh" not in text, text
    # upstream's `attachPaneCommand` prints only its mode reset once the attach ends: no exit line under the gone line
    assert "disconnected" not in text and "Process exited" not in text, text


def test_attach_refuses_a_session_the_mac_no_longer_lists(vcli, fresh):
    refused = vcli("live", "attach", "studio", "AAAAAAAA-0000-0000-0000-000000000000")
    assert refused.returncode != 0
    assert "no attachable session AAAAAAAA-0000-0000-0000-000000000000 on studio" in refused.stderr, refused.stderr


# -- a remote window onto an agterm-server


@pytest.fixture(scope="module")
def server(world) -> AgtermMac:
    return world.agterm_server("server")


def _remote(viewer, window):
    node = next(node for node in assert_ok(viewer.request("window.list"))["windows"] if node["id"] == window)
    return node.get("remote") or {}


def _window_tree(viewer, window):
    return assert_ok(viewer.request("tree", window=window))


@pytest.fixture
def remote_window(viewer):
    """Opens remote windows and closes them after the test."""
    opened = []

    def open_window(host, **args):
        window = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=host, **args))["id"]
        opened.append(window)
        return window

    yield open_window
    for window in opened:
        viewer.request("window.close", window)


def test_an_agterm_servers_listing_says_headless(vcli, server):
    server.remove_all()
    server.add_session("build")
    remote = vcli("live", "tree", "agterm:server", "--json").json()["result"]["remote"]
    assert remote["headless"] is True, remote


def test_a_remote_window_onto_an_agterm_server_mirrors_it_through_agtermctl_and_zmx(viewer, server, remote_window):
    server.remove_all()
    build = server.add_session("sh", manual_name="build")
    unnamed = server.add_session("title on agterm", cwd="/Users/me/notes")
    daemon = build["panes"][0]["daemon"]
    window = remote_window("agterm:server")
    wait_until(lambda: _remote(viewer, window).get("state") == "connected", timeout=CONNECT)
    tree = wait_until(lambda: build["id"] in session_ids(_window_tree(viewer, window)) and _window_tree(viewer, window))
    assert find_session(tree, build["id"])["name"] == "build"
    # agterm sends no manual name for a session that nobody named, so the row takes its name from its directory here
    assert find_session(tree, unnamed["id"])["name"] == "notes"
    asked = [call["argv"] for call in server.calls("agtermctl")]
    assert ["version", "--json"] in asked and ["catalog", "subscribe"] in asked, asked
    # upstream RemoteCatalogClient.swift: a viewer's opening hello says it shows page rows
    assert server.catalog_received()[0] == {"kind": "hello", "hello": {"version": 1, "pageRows": True}}

    # the row's pane attaches through agterm-server's zmx, under its variables
    attach = server.wait_call(lambda call: call["argv"][:2] == ["attach", daemon], program="zmx")
    assert attach["env"].get("ZMX_DIR") == server.endpoint["socketDirectory"], attach
    assert attach["ngterm"] == [], attach

    # a rename goes to agtermctl with an operation id, and the catalog's delta renames the row
    assert_ok(ssh_bound_request(viewer, "session.rename", build["id"], name="renamed-here"))
    rename = server.wait_call(lambda call: call["argv"][:2] == ["session", "rename"], program="agtermctl")["argv"]
    assert rename[rename.index("--target") + 1] == build["id"], rename
    assert "--op-id" in rename and "--epoch" in rename, rename
    assert rename[-2:] == ["--", "renamed-here"], rename
    wait_until(lambda: find_session(_window_tree(viewer, window), build["id"])["name"] == "renamed-here")
    assert server.session(build["id"])["name"] == "renamed-here"


def test_a_page_companion_in_a_remote_window_onto_an_agterm_server_loads_through_agtermctl(
    viewer, server, remote_window
):
    server.remove_all()
    build = server.add_session("site")
    page = server.add_page("board", parent=build)
    window = remote_window("agterm:server")

    def loaded():
        row = find_session(_window_tree(viewer, window), page["id"])
        pages = [(shown.get("state"), shown.get("title")) for shown in row.get("htmlOverlays", [])]
        assert pages == [("loaded", server.page_title("board"))], pages
        return row

    assert wait_until(loaded, timeout=CONNECT).get("parent") == build["id"]
    attach = ["session", "overlay", "page-attach", "--target", page["id"]]
    assert any(call["argv"][:5] == attach for call in server.calls("agtermctl")), server.calls("agtermctl")


def test_a_remote_window_onto_an_agterm_mac_app_is_refused_in_upstreams_words(viewer, fresh, remote_window):
    fresh.release(AGTERM_VERSION)
    window = remote_window("agterm:studio")
    remote = wait_until(lambda: (node := _remote(viewer, window)).get("state") == "refused" and node, timeout=CONNECT)
    assert remote["reason"] == (
        f"agterm:studio runs agterm {AGTERM_VERSION}, which cannot serve a remote window; update agterm there or run "
        "agterm-server"
    ), remote
    assert ["version", "--json"] in [call["argv"] for call in fresh.calls("agtermctl")]
    assert not any(call["argv"][:2] == ["catalog", "subscribe"] for call in fresh.calls("agtermctl"))


@pytest.mark.since("0.43.0")
def test_a_remote_window_onto_an_agterm_mac_app_mirrors_its_window(viewer, fresh, remote_window):
    build = fresh.add_session("sh", manual_name="on-the-mac")
    window = remote_window("agterm:studio")
    wait_until(lambda: _remote(viewer, window).get("state") == "connected", timeout=CONNECT)
    tree = wait_until(lambda: build["id"] in session_ids(_window_tree(viewer, window)) and _window_tree(viewer, window))
    assert find_session(tree, build["id"])["name"] == "on-the-mac"
    asked = [call["argv"] for call in fresh.calls("agtermctl")]
    assert ["version", "--json"] in asked and ["window", "list", "--json"] in asked, asked
    # the hello names the Mac's window it mirrors (#1018)
    hello = next(frame for frame in fresh.catalog_received() if frame["kind"] == "hello")["hello"]
    assert hello["window"] == fresh.state()["window"]["id"], hello
    fresh.wait_call(lambda call: call["argv"][:2] == ["attach", build["panes"][0]["daemon"]], program="zmx")


# -- a page on an agterm-server's loopback

PAGE_TITLE = "Server Board"
PAGE_BODY = f"<!doctype html><title>{PAGE_TITLE}</title><p>served on the agterm-server</p>".encode()


class _Board(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200 if self.path == "/board" else 404)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(PAGE_BODY)))
        self.end_headers()
        self.wfile.write(PAGE_BODY)

    def log_message(self, *args):
        pass


def _forwarded_page(page, address):
    """agterm's `page.request` for a page on its own loopback (`PresentationPageSource.forwarded`)."""
    return {
        "page": page,
        "token": f"token-{page}",
        "source": {"forwarded": {"_0": address}},
        "identity": address,
        "chromeless": False,
        "javascript": False,
        "navigation": True,
        "browse": False,
        "persistent": False,
        "follow": False,
    }


def test_an_agterm_servers_loopback_page_loads_through_a_forward_of_the_viewers_own(viewer, vcli, server):
    server.remove_all()
    build = server.add_session("site")
    local = _attach(vcli, "agterm:server", build["id"])
    try:
        kinds = server.wait_received(build["id"], "hello")["hello"]["kinds"]
        assert "page.forward" in kinds, kinds
        with serve(_Board) as board:
            port = board.server_port
            address = f"http://127.0.0.1:{port}/board"
            server.push(build["id"], "page.request", page=_forwarded_page(str(uuid.uuid4()).upper(), address))

            def loaded(tree):
                pages = find_session(tree, local).get("htmlOverlays", [])
                assert len(pages) == 1, pages
                assert pages[0]["state"] == "loaded" and pages[0].get("title") == PAGE_TITLE, pages
                return True

            loaded.__qualname__ = f"the forwarded page loaded in {local}"
            (page,) = find_session(viewer.wait_tree(loaded, timeout=CONNECT), local)["htmlOverlays"]
            shown = urlsplit(page["url"])
            assert (shown.hostname, shown.path) == ("127.0.0.1", "/board"), page
            assert shown.port != port, f"the server's port {port} is busy here, so the forward takes its own: {page}"
            assert page.get("replica") is True, page

        # a forwarded address off the loopback names no server of the origin's: the viewer refuses it
        off = str(uuid.uuid4()).upper()
        server.push(build["id"], "page.request", page=_forwarded_page(off, "http://example.com/"))
        rejected = server.wait_received(build["id"], "page.rejected")["page"]
        assert rejected == {"page": off, "reason": "invalid url"}, rejected
    finally:
        viewer.request("session.close", local)
        server.remove_all()


# -- what the remote layer ported from upstream since v0.43.0, toward agterm's names


def _stream(fresh, vcli, name):
    """A session of the Mac's attached here, its stream connected: the local row, the session and its pane."""
    build = fresh.add_session(name)
    local = _attach(vcli, "studio", build["id"])
    Ctl(vcli.instance).wait_tree(
        lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected", timeout=30
    )
    return local, build, AgtermMac.pane_identity(build["panes"][0]["daemon"])


@pytest.mark.since("0.44.0")
def test_the_viewers_hello_lists_the_kinds_agterm_added_since_v0_42_3(viewer, vcli, fresh):
    _, build, _ = _stream(fresh, vcli, "kinds")
    kinds = fresh.received(build["id"])[0]["hello"]["kinds"]
    assert set(fake_agterm.KINDS_SINCE) <= set(kinds), kinds


@pytest.mark.since("0.43.0")
def test_the_viewer_reports_the_agterm_pane_it_leads(viewer, vcli, fresh):
    local, build, pane = _stream(fresh, vcli, "leading")
    viewer.wait_tree(lambda tree: _left(tree, local).get("lead") == "leader")
    # a report goes out on each change of the set, an empty one first when the hello answer comes before the lead
    wait_until(
        lambda: {"leaders": [pane]} in [f.get("lead") for f in fresh.received(build["id"]) if f["kind"] == "lead.report"],
        timeout=30,
    )


@pytest.mark.since("0.46.1")
def test_the_viewer_reports_that_its_machine_is_in_use(viewer, vcli, fresh):
    _, build, pane = _stream(fresh, vcli, "used")

    def views():
        return [f["view"] for f in fresh.received(build["id"]) if f["kind"] == "view.report"]

    # a headless Linux instance has no system bus, thus no logind that tells of a lock or an idle time, and the machine
    # reads as in use; the report repeats while it is
    wait_until(lambda: len(views()) > 1, timeout=30)
    assert all(view["inUse"] is True for view in views()), views()
    wait_until(lambda: views()[-1]["panes"] == [pane], timeout=30)


@pytest.mark.since("0.43.0")
def test_a_mirror_asks_for_the_role_again_when_agterm_says_it_is_vacant(viewer, vcli, fresh):
    fresh.hold_presenter(True)
    local, build, _ = _stream(fresh, vcli, "handover")
    fresh.wait_received(build["id"], "presenter.acquire")
    viewer.wait_tree(lambda tree: find_session(tree, local)["presentation"]["mode"] == "mirror")
    fresh.hold_presenter(False)
    fresh.push(build["id"], "presenter.vacant")
    wait_until(lambda: [f["kind"] for f in fresh.received(build["id"])].count("presenter.acquire") == 2, timeout=30)
    viewer.wait_tree(lambda tree: find_session(tree, local)["presentation"]["mode"] == "presenter")


@pytest.mark.since("0.43.0")
def test_an_ended_session_on_agterm_closes_its_row_here(viewer, vcli, fresh):
    """agterm's `ended` (#1030): the row stops for good and closes once its attach ends, with no notice. Without the
    frame the row would stay behind its ended notice: agterm answers no `zmx list` that could prove the session gone."""
    local, build, _ = _stream(fresh, vcli, "ending")
    fresh.push(build["id"], "ended")
    fresh.end_session(build)
    viewer.wait_tree(lambda tree: local not in session_ids(tree), timeout=30)


@pytest.mark.since("0.44.0")
def test_a_companion_agterm_adds_later_attaches_under_the_row(viewer, vcli, fresh):
    """`companions` (#1044): the row follows the membership agterm sends, attaching a new member under itself."""
    local, build, _ = _stream(fresh, vcli, "followed")
    later = fresh.add_session("later", parent=build)
    fresh.push(build["id"], "companions", companions={"members": [{"id": later["id"], "kind": "terminal"}]})
    def followed(tree):
        return next((s for s in sessions(tree) if s.get("remoteSessionID") == later["id"]), None)

    row = followed(viewer.wait_tree(followed, timeout=CONNECT))
    assert row.get("parent") == local, row
    assert row["remoteHost"] == "studio", row
    fresh.wait_call(lambda call: call["argv"][:2] == ["attach", later["panes"][0]["daemon"]], program="zmx")


@pytest.mark.since("0.44.0")
def test_a_page_companion_agterm_opens_later_attaches_under_the_row_and_loads(viewer, vcli, fresh):
    """`companions` (#1044) with a page member: the row asks agterm for one attachment of the page (`session overlay
    page-attach`, `ControlServer+FollowCompanions.swift` `followPage`), shows it under itself and loads its file over
    the `page-serve` channel the handover's token claims."""
    fresh.release("0.45.0")
    local, build, _ = _stream(fresh, vcli, "paged")
    page = fresh.add_page("board", parent=build)
    row, asked = _page_member(viewer, fresh, build, page)
    assert (row.get("parent"), row["remoteHost"]) == (local, "studio"), row
    # an agterm before v0.46.0 refuses `--accept-files`, and the same line runs once more without it (#1144)
    plain = ["session", "overlay", "page-attach", "--target", page["id"], "--json"]
    assert [sorted(argv) for argv in asked] == [sorted([*plain, "--accept-files"]), sorted(plain)], asked


@pytest.mark.since("0.46.0")
def test_a_page_companion_that_takes_dropped_files_attaches_from_an_agterm_that_hands_it_over(viewer, vcli, fresh):
    """Upstream's #1144: the viewer says that it shows a page that takes dropped files, and agterm hands one over."""
    local, build, _ = _stream(fresh, vcli, "dropped-files")
    page = fresh.add_page("drop", parent=build, accept_files=True)
    row, asked = _page_member(viewer, fresh, build, page)
    assert (row.get("parent"), row["htmlOverlays"][0].get("acceptFiles")) == (local, True), row
    assert len(asked) == 1 and "--accept-files" in asked[0], asked


test_a_page_companion_that_takes_dropped_files_attaches_below_the_level = ported_ahead(
    test_a_page_companion_that_takes_dropped_files_attaches_from_an_agterm_that_hands_it_over
)


def _page_member(viewer, fresh, build, page):
    """The row of `page` once agterm says that it is a member of `build` and its file loaded, and the attach lines."""
    before = len(fresh.calls("agtermctl"))
    fresh.push(build["id"], "companions", companions={"members": [{"id": page["id"], "kind": "page"}]})

    def loaded(tree):
        row = next((s for s in sessions(tree) if s.get("remoteSessionID") == page["id"]), None)
        shown = (row or {}).get("htmlOverlays", [])
        # WebKit can report the end of the load before the title
        return row if shown and shown[0].get("state") == "loaded" and shown[0].get("title") else None

    loaded.__qualname__ = f"the page companion {page['id']} loaded with a title"
    row = loaded(viewer.wait_tree(loaded, timeout=CONNECT))
    (shown,) = row["htmlOverlays"]
    assert shown.get("title") == fresh.page_title(page["name"]), shown
    assert shown.get("replica") is True, shown
    ran = [call["argv"] for call in fresh.calls("agtermctl")[before:]]
    assert len([argv for argv in ran if argv[1:3] == ["overlay", "page-serve"]]) == 1, ran
    assert fresh.state()["pageOffers"] == {}, "the viewer claimed the token it was handed"
    return row, [argv for argv in ran if argv[1:3] == ["overlay", "page-attach"]]


@pytest.mark.since("0.44.1")
@pytest.mark.parametrize(("release", "held"), [("0.45.0", True), ("0.44.0", False)])
def test_new_remote_session_with_a_command_asks_agterm_to_hold_it_for_this_terminal(vcli, fresh, release, held):
    """`--attach-pending` toward agterm (#1083); an agterm before v0.44.1 refuses the option, and the same line runs
    once more without it."""
    fresh.release(release)
    before = len(fresh.calls("agtermctl"))
    result = vcli("session", "new", "--remote", "agterm:studio", "--command", "top", timeout=CONNECT)
    assert (result.returncode, result.stderr) == (0, ""), (result.returncode, result.stderr)
    local = result.stdout.strip()
    creates = [call["argv"] for call in fresh.calls("agtermctl")[before:] if call["argv"][:2] == ["session", "new"]]
    assert ["--attach-pending" in argv for argv in creates] == ([True] if held else [True, False]), creates
    assert all("--command=top" in argv for argv in creates), creates
    made = next(s for s in fresh.state()["sessions"])
    Ctl(vcli.instance).wait_tree(lambda tree: find_session(tree, local).get("remoteSessionID") == made["id"])
    fresh.wait_call(lambda call: call["argv"][:2] == ["attach", made["panes"][0]["daemon"]], program="zmx")


@pytest.fixture(scope="module")
def lan(world) -> AgtermMac:
    """A Mac running agterm whose ssh links a test cuts."""
    return world.agterm_mac("lan", severable=True)


@pytest.mark.since("0.44.0")
@pytest.mark.parametrize("used", [False, True], ids=["idle", "used-on-the-mac"])
def test_a_reconnect_takes_back_the_agterm_lead_it_lost_with_its_link(viewer, vcli, lan, used):
    """`ZMX_MANAGED_RECLAIM` (zmx 0008, #1072): the attach that comes back after a dropped link names the attach that
    led, and leads again while the Mac's window only filled the vacancy; once someone used it there, it follows."""
    lan.remove_all()
    build = lan.add_session("dropped")
    daemon = build["panes"][0]["daemon"]
    local = _attach(vcli, "lan", build["id"])
    try:
        viewer.wait_tree(lambda tree: _left(tree, local).get("lead") == "leader", timeout=30)
        dropped = _zmx_attaches(lan, daemon)[-1]["env"]
        with lan.machine.unanswered():
            lan.sever()
            viewer.wait_tree(lambda tree: "reconnect" in _left(tree, local), timeout=CONNECT)
            wait_until(lambda: lan.leader(daemon) is None, timeout=30)
            if used:
                lan.use_window(daemon)
        back = wait_until(lambda: (calls := _zmx_attaches(lan, daemon))[1:] and calls[-1], timeout=2 * CONNECT)
        assert back["env"].get("ZMX_MANAGED_RECLAIM") == dropped["ZMX_MANAGED"], (dropped, back)
        assert "ZMX_MANAGED_CLAIM" not in back["env"], back
        role = "follower" if used else "leader"
        viewer.wait_tree(
            lambda tree: "reconnect" not in _left(tree, local) and _left(tree, local).get("lead") == role,
            timeout=2 * CONNECT,
        )
    finally:
        viewer.request("session.close", local)
        lan.remove_all()


@pytest.mark.since("0.47.0")
@pytest.mark.covers("session.rename")
def test_a_rename_agterm_does_not_answer_is_not_confirmed_and_changes_nothing(viewer, vcli, fresh):
    fresh.mute()
    local, build, _ = _stream(fresh, vcli, "unanswered")
    _wait_presenter(viewer, local)
    refused = ssh_bound_request(viewer, "session.rename", local, name="asked")
    assert_error(refused, "the origin did not confirm the rename")
    assert fresh.wait_received(build["id"], "rename")["rename"]["name"] == "asked"
    assert find_session(viewer.tree(), local)["name"] == "unanswered"

    fresh.push(build["id"], "name", name="named on agterm")
    viewer.wait_tree(lambda tree: find_session(tree, local)["name"] == "named on agterm")


test_a_rename_agterm_does_not_answer_is_not_confirmed_below_the_level = ported_ahead(
    test_a_rename_agterm_does_not_answer_is_not_confirmed_and_changes_nothing
)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("session.rename")
def test_a_rename_of_an_agterm_row_renames_the_session_there_and_a_rename_there_shows_here(viewer, vcli, fresh):
    """Upstream's #1167: a rename goes to the origin, which confirms it, and a name set there reaches the row."""
    local, build, _ = _stream(fresh, vcli, "renamed")
    _wait_presenter(viewer, local)
    assert_ok(ssh_bound_request(viewer, "session.rename", local, name="named here"))
    assert fresh.session(build["id"])["customName"] == "named here"
    assert find_session(viewer.tree(), local)["name"] == "named here"

    fresh.push(build["id"], "name", name="named there")
    viewer.wait_tree(lambda tree: find_session(tree, local)["name"] == "named there")


test_a_rename_of_an_agterm_row_renames_the_session_there_below_the_level = ported_ahead(
    test_a_rename_of_an_agterm_row_renames_the_session_there_and_a_rename_there_shows_here
)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("session.rename")
def test_a_rename_of_a_row_of_an_agterm_before_v0_47_0_stays_here(viewer, vcli, fresh):
    fresh.release("0.46.1")
    local, build, _ = _stream(fresh, vcli, "older")
    _wait_presenter(viewer, local)
    assert_ok(viewer.request("session.rename", local, name="named here"))
    assert find_session(viewer.tree(), local)["name"] == "named here"
    assert "rename" not in [frame["kind"] for frame in fresh.received(build["id"])]
    assert "customName" not in fresh.session(build["id"])


test_a_rename_of_a_row_of_an_agterm_before_v0_47_0_stays_here_below_the_level = ported_ahead(
    test_a_rename_of_a_row_of_an_agterm_before_v0_47_0_stays_here
)


@pytest.mark.since("0.46.0")
def test_the_progress_of_an_agterm_pane_shows_on_its_row(viewer, vcli, fresh):
    """`progress` (`PresentationProgress`): the row shows the bar that agterm says its pane shows, until its end."""
    local, build, pane = _stream(fresh, vcli, "progressing")
    fresh.push(build["id"], "progress", progress={"pane": pane, "state": "set", "percent": 42, "remaining": 60})
    shown = [{"pane": "left", "state": "set", "percent": 42}]
    viewer.wait_tree(lambda tree: find_session(tree, local).get("progress") == shown)
    fresh.push(build["id"], "progress", progress={"pane": pane, "remaining": 0})
    viewer.wait_tree(lambda tree: "progress" not in find_session(tree, local))


test_the_progress_of_an_agterm_pane_shows_on_its_row_below_the_level = ported_ahead(
    test_the_progress_of_an_agterm_pane_shows_on_its_row
)


def _wait_presenter(viewer, local):
    viewer.wait_tree(lambda tree: find_session(tree, local)["presentation"]["mode"] == "presenter", timeout=30)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("window.remote.open")
@pytest.mark.parametrize("release", ["0.47.2", "0.43.0"])
def test_an_agterm_mac_with_several_windows_lists_them_and_the_one_named_opens(viewer, fresh, remote_window, release):
    """Upstream's #1018 toward an agterm app: the refusal names each window that its `window list` gives, and
    `originWindow` then shows the sessions of the window it names alone."""
    fresh.release(release)
    first = fresh.state()["window"]
    notes = fresh.add_window("notes")
    elsewhere, shown = fresh.add_session("elsewhere"), fresh.add_session("shown", window=notes)
    refused = ssh_bound_request(viewer, "window.remote.open", host="agterm:studio")
    assert_error(
        refused,
        f"agterm:studio has 2 open windows; name one with --origin-window: "
        f"{first['id'][:8].lower()} {first['name']}, {notes['id'][:8].lower()} notes",
    )
    window = remote_window("agterm:studio", originWindow=notes["id"][:8].lower())
    wait_until(lambda: _remote(viewer, window).get("state") == "connected", timeout=CONNECT)

    def listed():
        return session_ids(_window_tree(viewer, window))

    wait_until(lambda: shown["id"] in listed(), timeout=CONNECT)
    assert elsewhere["id"] not in listed()
