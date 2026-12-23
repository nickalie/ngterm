"""File ▸ Attach Remote on a host that runs ngterm, driven as a user does: the command palette's Attach Remote… and the
action's shipped chord open the same picker as the menu item; the session picker of the one host in `remotes.conf` puts Attach All and New Session above the sessions, Attach All counts the sessions not attached here,
Enter on the untouched picker takes Attach All, and a typed name takes its session. The origin is the staged
`ngterm-headless` behind the harness's own sshd (`remote_origin`); each test opens its own viewer and ends the origin
sessions it made."""

import contextlib
import re

import pytest
from agterm_conformance import clock
from agterm_conformance.loopback_ssh import loopback_stays_a_remote
from agterm_conformance.match import assert_ok, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_remotes, wait_until

pytestmark = [
    pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd"),
    pytest.mark.requires("live-any-shell", reason="the origin's sessions must be Live in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]

ATTACH_ALL = "attach-all"
NEW_SESSION = "new-session"
OTHER_ITEMS = [{"id": "alpha", "label": "Alpha"}, {"id": "beta", "label": "Beta"}]
COLOR = re.compile(r"\x1b\[[0-9;]*m")
# a failed Attach All's panel stays 5 s (attach.rs ERROR_SECONDS), far longer than a poll
SETTLE_SECONDS = 1.0
# the product gives a listing over ssh up to 20 s (tree.rs tree_deadline)
LISTING_SECONDS = 30


@contextlib.contextmanager
def _origin_sessions(remote_origin, *names):
    """The origin's only sessions: named `names`, mounted, by name; ended on the way out. The sessions it had before
    (`ngterm-headless` starts with one) end first."""
    origin = Ctl(remote_origin.instance)
    for session in sessions(origin.tree()):
        assert_ok(origin.request("session.close", session["id"]))
    origin.wait_tree(lambda tree: not sessions(tree))
    made = {}
    try:
        for name in names:
            made[name] = assert_ok(origin.request("session.new", name=name))["id"]
            origin.wait_mounted(made[name], "left")
        yield made
    finally:
        for sid in made.values():
            origin.request("session.close", sid)


def _viewer(launch, remote_origin, *others):
    """A viewer that has the origin in `remotes.conf` from its start, after the lines `others`: Attach Remote ignores a
    chord until the app has read a host there."""
    viewer = launch(path_prefix=remote_origin.viewer_path)
    lines = "".join(f"{line}\n" for line in [*others, f"{remote_origin.host} Origin"])
    return launch.relaunch(viewer, between=lambda: _conf(viewer).write_text(lines))


def _conf(viewer):
    return viewer.instance.state_dir / "config" / "remotes.conf"


def _shown(ui_for, viewer):
    """The viewer's driver once its window shows a row."""
    ui = ui_for(viewer)
    ui.find("session-row")
    return ui


def _remote_rows(ctl):
    return [s for s in sessions(ctl.tree()) if s.get("remoteHost") is not None]


def _item(ui, item):
    return ui.ui_ids.expand("palette-item-{item}", item=item)


def _find_listed_picker(ui, **attributes):
    """The picker that opens only after the host's listing arrives over ssh."""
    return ui.find("pick-palette", timeout=LISTING_SECONDS, **attributes)


def _open_picker(ui, *wanted):
    """File ▸ Attach Remote… until the rows `wanted` (palette item ids) show."""
    ui.menu("File", "Attach Remote…")
    _find_listed_picker(ui)
    for item in wanted:
        ui.find(_item(ui, item))


def _palette_runs(ui, title):
    """The command palette, filtered to `title` until it is the first row, then Return."""
    ui.press("ctrl+shift+p")
    ui.set_text(ui.find("command-palette", role="text-field"), title)
    wait_until(lambda: _first_palette_row_reads(ui, title), timeout=ui.timeout)
    ui.press("return")
    ui.absent("command-palette")


def _first_palette_row_reads(ui, title):
    rows = re.findall(r"^(palette-item-[^(]+)\(", ui.tree_dump(), re.MULTILINE)
    # unwaited: the filter can remove the row after the dump
    return bool(rows) and [ui.texts(row)[:1] for row in ui.all(rows[0])] == [[title]]


def _shipped_chord(ctl, action):
    listing = assert_ok(ctl.request("keymap.list"))["keymap"]
    (chord,) = [entry["chord"] for entry in listing["actions"] if entry["action"] == action]
    return chord


def _rows_top_down(ui, items):
    """`items` (palette item ids) sorted by where they sit, top first."""
    return sorted(items, key=lambda item: ui.frame(_item(ui, item))[1])


def _subtitles(ui, count):
    def enough():
        texts = [ui.text(element) for element in ui.all("palette-subtitle")]
        return texts if len(texts) >= count else None

    return wait_until(enough, timeout=ui.timeout)


def _panels_until_quiet(viewer):
    """The messages of every panel the viewer's sessions show until none shows, past SETTLE_SECONDS."""
    seen = []
    started = clock.monotonic()

    def quiet():
        shown = [s["hud"]["message"] for s in sessions(viewer.tree()) if s.get("hud")]
        seen.extend(shown)
        return not shown and clock.monotonic() - started > SETTLE_SECONDS

    # Attach All lists the host again before its panel closes
    wait_until(quiet, timeout=LISTING_SECONDS)
    return seen


def _attached_names(viewer):
    return sorted(s["name"] for s in _remote_rows(viewer))


def _wait_attached(viewer, names):
    """Until the viewer's remote rows are named `names` (sorted)."""

    def attached(tree):
        shown = sorted(s["name"] for s in sessions(tree) if s.get("remoteHost") is not None)
        assert shown == names, shown
        return True

    viewer.wait_tree(attached, timeout=30)


@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}")
def test_a_host_with_no_sessions_offers_new_session_first_and_no_attach_all(launch, remote_origin, ui_for):
    with _origin_sessions(remote_origin):
        viewer = _viewer(launch, remote_origin)
        ui = _shown(ui_for, viewer)
        _open_picker(ui, NEW_SESSION)
        assert ui.text(ui.find(_item(ui, NEW_SESSION))) == "New Session"
        assert not ui.all(_item(ui, ATTACH_ALL)), ui.tree_dump()
        assert _subtitles(ui, 1)[0] == f"create a session on {remote_origin.host} and attach it"
        ui.press("escape")
        ui.absent("pick-palette")
        assert _remote_rows(viewer) == []


@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}", "ui:palette-subtitle")
def test_attach_all_and_new_session_come_first_and_enter_attaches_every_session(launch, remote_origin, ui_for):
    """Enter on the untouched picker takes its first row, Attach All; opened again, the row says all are attached, and
    choosing it attaches nothing and shows no error."""
    with _origin_sessions(remote_origin, "alpha", "beta", "gamma") as made:
        viewer = _viewer(launch, remote_origin)
        ui = _shown(ui_for, viewer)
        _open_picker(ui, ATTACH_ALL, NEW_SESSION, *made.values())
        order = [ATTACH_ALL, NEW_SESSION, *made.values()]
        assert _rows_top_down(ui, order)[:2] == [ATTACH_ALL, NEW_SESSION]
        assert ui.text(ui.find(_item(ui, ATTACH_ALL))) == "Attach All"
        subtitles = _subtitles(ui, 2)
        new_session = f"create a session on {remote_origin.host} and attach it"
        assert subtitles[:2] == ["3 sessions not attached here", new_session], subtitles

        ui.press("return")
        ui.absent("pick-palette")
        _wait_attached(viewer, ["alpha", "beta", "gamma"])

        _open_picker(ui, ATTACH_ALL)
        assert _subtitles(ui, 1)[0] == "all sessions are attached here"
        ui.press("return")
        ui.absent("pick-palette")
        assert set(_panels_until_quiet(viewer)) <= {"Attach Remote: attaching all sessions…"}
        assert _attached_names(viewer) == ["alpha", "beta", "gamma"]


@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}", "ui:palette-subtitle")
def test_attach_all_offers_the_one_session_not_attached_here(launch, remote_origin, ui_for):
    with _origin_sessions(remote_origin, "kept", "left") as made:
        viewer = _viewer(launch, remote_origin)
        assert_ok(ssh_bound_request(viewer, "live.attach", made["kept"], host=remote_origin.host))
        _wait_attached(viewer, ["kept"])
        ui = _shown(ui_for, viewer)
        _open_picker(ui, ATTACH_ALL, NEW_SESSION)
        assert _subtitles(ui, 1)[0] == "1 session not attached here"
        ui.press("return")
        ui.absent("pick-palette")
        _wait_attached(viewer, ["kept", "left"])


@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}")
def test_a_typed_session_name_and_enter_attach_that_session_alone(launch, remote_origin, ui_for):
    with _origin_sessions(remote_origin, "build", "deploy") as made:
        viewer = _viewer(launch, remote_origin)
        ui = _shown(ui_for, viewer)
        _open_picker(ui, ATTACH_ALL, made["deploy"])
        ui.type_text("deploy")
        wait_until(lambda: not ui.all(_item(ui, ATTACH_ALL)), timeout=ui.timeout)
        ui.press("return")
        ui.absent("pick-palette")
        _wait_attached(viewer, ["deploy"])


@pytest.mark.parametrize("opener", ["palette", "chord"])
@pytest.mark.covers("ui:command-palette", "ui:pick-palette", "ui:palette-item-{item}", "keymap.list")
def test_the_palette_command_and_the_shipped_chord_open_the_picker_and_attach(launch, remote_origin, ui_for, opener):
    with _origin_sessions(remote_origin, "solo"):
        viewer = _viewer(launch, remote_origin)
        ui = _shown(ui_for, viewer)
        if opener == "palette":
            _palette_runs(ui, "Attach Remote…")
        else:
            ui.press(_shipped_chord(viewer, "attach_remote"))
        _find_listed_picker(ui)
        ui.find(_item(ui, ATTACH_ALL))
        ui.press("return")
        ui.absent("pick-palette")
        _wait_attached(viewer, ["solo"])


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}", "keymap.list")
def test_attach_remote_attention_lists_only_the_sessions_with_a_status_blocked_first(launch, remote_origin, ui_for):
    """The menu item says so when no session of the host reports a status; the shipped chord then lists the two that
    do, blocked before active, and Enter attaches the first."""
    with _origin_sessions(remote_origin, "quiet", "runs", "waits") as made:
        origin = Ctl(remote_origin.instance)
        viewer = _viewer(launch, remote_origin)
        ui = _shown(ui_for, viewer)
        ui.menu("File", "Attach Remote Attention…")
        nothing = f"no attachable session on {remote_origin.host} reports a status"

        def says_so():
            shown = [s["hud"]["message"] for s in sessions(viewer.tree()) if s.get("hud")]
            return shown == [f"Attach Remote Attention: {nothing}"]

        wait_until(says_so, timeout=LISTING_SECONDS)
        assert not ui.all("pick-palette"), ui.tree_dump()

        assert_ok(origin.request("session.status", made["runs"], status="active"))
        assert_ok(origin.request("session.status", made["waits"], status="blocked"))
        ui.press(_shipped_chord(viewer, "attach_remote_attention"))
        _find_listed_picker(ui)
        shown = [_item(ui, made[name]) for name in ("waits", "runs")]
        for item in shown:
            ui.find(item)
        rows = re.findall(r"^(palette-item-[^(]+)\(", ui.tree_dump(), re.MULTILINE)
        assert sorted(rows) == sorted(shown)
        assert _rows_top_down(ui, [made["runs"], made["waits"]]) == [made["waits"], made["runs"]]
        ui.press("return")
        ui.absent("pick-palette")
        _wait_attached(viewer, ["waits"])


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}")
@pytest.mark.parametrize("title", ["Attach Remote…", "Attach Remote Attention…"])
def test_the_picker_lists_top_level_sessions_before_workspace_sessions(launch, remote_origin, ui_for, title):
    """As the sidebar of the host shows them (#1228), whichever was made first; Attention keeps that order in a status."""
    with _origin_sessions(remote_origin, "nested") as made:
        origin = Ctl(remote_origin.instance)
        made["top"] = assert_ok(origin.request("session.new", name="top", workspace="root"))["id"]
        for sid in made.values():
            assert_ok(origin.request("session.status", sid, status="active"))
        ui = _shown(ui_for, _viewer(launch, remote_origin))
        ui.menu("File", title)
        _find_listed_picker(ui)
        for sid in made.values():
            ui.find(_item(ui, sid))
        assert _rows_top_down(ui, [made["nested"], made["top"]]) == [made["top"], made["nested"]]


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}")
def test_with_two_hosts_attention_asks_which_host_then_lists_only_its_sessions_with_a_status(
    launch, remote_origin, ui_for
):
    with _origin_sessions(remote_origin, "quiet", "waits") as made:
        assert_ok(Ctl(remote_origin.instance).request("session.status", made["waits"], status="blocked"))
        viewer = _viewer(launch, remote_origin, "unreachable.invalid Nowhere")
        ui = _shown(ui_for, viewer)
        ui.menu("File", "Attach Remote Attention…")
        ui.find("pick-palette", name="Attach from which host?")
        ui.find(_item(ui, "unreachable.invalid"))
        ui.type_text("Origin")
        wait_until(lambda: not ui.all(_item(ui, "unreachable.invalid")), timeout=ui.timeout)
        ui.press("return")
        _find_listed_picker(ui, name=f"Attention on {remote_origin.host}")
        ui.find(_item(ui, made["waits"]))
        assert not ui.all(_item(ui, made["quiet"])), ui.tree_dump()
        ui.press("return")
        ui.absent("pick-palette")
        _wait_attached(viewer, ["waits"])


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}", "pick.open")
@pytest.mark.parametrize("action", ["Attach Remote", "Attach Remote Attention"])
def test_a_picker_that_opens_during_the_ssh_wait_stays_and_a_banner_names_the_blocked_action(
    launch, remote_origin, ui_for, action
):
    with _origin_sessions(remote_origin, "waits") as made:
        assert_ok(Ctl(remote_origin.instance).request("session.status", made["waits"], status="blocked"))
        # ssh must outlast the steps inside the block: at its timeout the app shows an error panel and no banner
        viewer = _viewer(launch, remote_origin, "connect-timeout = 120")
        ui = _shown(ui_for, viewer)
        with remote_origin.machine.unanswered():
            ui.menu("File", f"{action}…")
            wait_until(lambda: any("listing sessions" in (s.get("hud") or {}).get("message", "")
                                   for s in sessions(viewer.tree())))
            assert_ok(viewer.request("pick.open", items=OTHER_ITEMS))
            ui.find(_item(ui, "alpha"))
        # the line break ends the name: "Attach Remote" also starts "Attach Remote Attention"
        banner = f"notify: posting app banner identity=command-failure:{action}\n"
        # the log line ends the wait: a banner is outside the window's accessibility tree
        wait_until(
            lambda: banner in COLOR.sub("", viewer.instance.log.read_text(encoding="utf-8", errors="replace")),
            timeout=LISTING_SECONDS,
        )
        ui.find(_item(ui, "alpha"))
        assert not ui.all(_item(ui, made["waits"])), ui.tree_dump()


THIS_MACHINE = {"destination": "127.0.0.1", "label": "This one", "self": True}


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}", "remote.list")
def test_the_host_picker_leaves_out_this_machine(launch, remote_origin, ui_for):
    """The origin is the one host left, so the picker lists its sessions and asks for no host."""
    viewer = _viewer(launch, remote_origin, "127.0.0.1 This one")
    if reason := loopback_stays_a_remote(viewer.instance.env):
        pytest.skip(f"127.0.0.1 is not this machine here: {reason}")
    ui = _shown(ui_for, viewer)
    origin = {"destination": remote_origin.host, "label": "Origin"}
    wait_remotes(viewer, _conf(viewer), f"127.0.0.1 This one\n{remote_origin.host} Origin\n", [THIS_MACHINE, origin])

    _open_picker(ui, NEW_SESSION)

    assert ui.all(_item(ui, "127.0.0.1")) == []


HOST_MENUS = ("Attach Remote…", "Attach Remote Attention…", "New Remote Session…", "Open Remote Window…")
UNREACHABLE = "ngterm-ui-unreachable.invalid"


@pytest.mark.since("0.47.0")
@pytest.mark.covers("ui:pick-palette", "ui:palette-item-{item}", "ui:command-palette", "remote.list")
def test_each_host_question_leaves_out_this_machine_and_each_command_is_off_with_no_other(
    launch, remote_origin, ui_for
):
    before = f"127.0.0.1 This one\n{UNREACHABLE}\n"
    viewer = _viewer(launch, remote_origin, "127.0.0.1 This one", UNREACHABLE)
    if reason := loopback_stays_a_remote(viewer.instance.env):
        pytest.skip(f"127.0.0.1 is not this machine here: {reason}")
    ui = _shown(ui_for, viewer)
    unreachable = {"destination": UNREACHABLE, "label": UNREACHABLE}
    origin = {"destination": remote_origin.host, "label": "Origin"}
    wait_remotes(viewer, _conf(viewer), f"{before}{remote_origin.host} Origin\n", [THIS_MACHINE, unreachable, origin])
    for title in HOST_MENUS:
        ui.menu("File", title)
        ui.find(_item(ui, remote_origin.host))
        ui.find(_item(ui, UNREACHABLE))
        assert ui.all(_item(ui, "127.0.0.1")) == [], title
        ui.press("escape")
        ui.absent("pick-palette")

    wait_remotes(viewer, _conf(viewer), "127.0.0.1 This one\n", [THIS_MACHINE])
    for title in HOST_MENUS:
        ui.press("ctrl+shift+p")
        ui.set_text(ui.find("command-palette", role="text-field"), title)
        wait_until(lambda: _first_palette_row_reads(ui, title), timeout=ui.timeout)
        ui.press("return")
        # a row that runs closes the palette, so only a row that is off lets the field get this key
        ui.type_text("x")
        wait_until(lambda: ui.text(ui.find("command-palette", role="text-field")).endswith("x"), timeout=ui.timeout)
        ui.press("escape")
        ui.absent("command-palette")
