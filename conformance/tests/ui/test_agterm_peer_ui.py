"""The desktop's side of attaching a Mac that runs upstream agterm (`agterm-peer`, a Rust-only extension), driven as a
user does: File ▸ Attach Remote with the Mac in `remotes.conf`, the title bar of the attached row, and the remote row's
menu, whose New Session, Duplicate Session and End Session go to the Mac's `agtermctl`, and a Ctrl-click on an
`agterm://` session link one of its panes prints. The Mac is a loopback machine
answering as agterm v0.47.2 does (`agterm_conformance.fake_agterm`), reached by the instance's own ssh through a real
`sshd`."""

import re
import sys

import pytest
from agterm_conformance.agterm_mac import AgtermWorld
from agterm_conformance.link_clicks import active, ctrl_click, fill, shot
from agterm_conformance.match import assert_ok, find_session, sessions
from agterm_conformance.plugin import Cli
from agterm_conformance.wait import wait_remotes, wait_text, wait_until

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

# `peer::stream_limits_note(Agterm, …)`, the title bar badge's hover text over a stream that negotiated `companions` and
# `name` (agterm v0.47.2)
NOTE = "Attached from agterm: the agent chat view and Kitty clipboard paste are not available"
# an agterm before v0.47.0 negotiates no `name`
NOTE_WITHOUT_NAMES = (
    "Attached from agterm: the agent chat view, Kitty clipboard paste and renames made there are not available"
)
# an agterm before v0.44.0 negotiates no `companions` either
NOTE_WITHOUT_COMPANIONS = (
    "Attached from agterm: the agent chat view, Kitty clipboard paste, renames made there and page companions opened "
    "there later are not available"
)

@pytest.fixture
def world(tmp_path):
    world = AgtermWorld(tmp_path)
    try:
        yield world
    finally:
        world.stop()

@pytest.fixture
def studio(world):
    return world.agterm_mac("studio")

@pytest.fixture
def viewer(launch, world):
    ctl = launch(path_prefix=[world.client.bin])
    _list_remote(ctl, "agterm:studio", "Studio")
    return ctl

def _list_remote(ctl, host, label):
    """`host` in `remotes.conf`, once the app has checked it: until then the menu keeps the previous list, as upstream's
    does, so the first host leaves Attach Remote off."""
    conf = ctl.instance.state_dir / "config" / "remotes.conf"
    wait_remotes(ctl, conf, f"{host} {label}\n", [{"destination": host, "label": label}])

def _remote_rows(ctl):
    return [s for s in sessions(ctl.tree()) if s.get("remoteHost") is not None]

def _attach(cli, session_id):
    """`ngtermctl live attach agterm:studio ID`: the local row's id."""
    result = cli("live", "attach", "agterm:studio", session_id)
    assert result.returncode == 0, (result.stdout, result.stderr)
    return result.stdout.strip()


def _row(ui, name):
    return wait_until(
        lambda: next((row for row in ui.all("session-row") if ui.text(row) == name), None), timeout=ui.timeout
    )

def _attach_from_the_menu(ui, ctl, name):
    ui.menu("File", "Attach Remote…")
    ui.find("pick-palette")
    wait_until(lambda: name in ui.tree_dump(), timeout=ui.timeout)
    ui.press("return")
    ui.absent("pick-palette")
    return wait_until(lambda: next((s for s in _remote_rows(ctl) if s["name"] == name), None))

def test_attach_remote_lists_the_agterm_macs_sessions_and_attaches_the_chosen_one(viewer, ui_for, studio):
    build = studio.add_session("build")
    ui = ui_for(viewer)
    row = _attach_from_the_menu(ui, viewer, "build")
    assert row["remoteHost"] == "agterm:studio"
    # the row precedes its pane's mount; a text read before it answers "session not realized"
    viewer.wait_mounted(row["id"], "left")
    wait_text(viewer, row["id"], re.escape(f"attached {build['panes'][0]['daemon']}"), timeout=30)
    # the pinned destination reached agterm's CLI, ssh given the host alone
    studio.wait_call(lambda call: call["argv"] == ["zmx", "present", build["id"]], program="agtermctl")

def test_the_title_bar_names_the_host_and_badges_agterm_with_what_it_lacks(adapter, viewer, ui_for, studio):
    """The title bar of a row attached from `agterm:studio` reads the host without its pin and an `agterm` badge whose
    hover text says what that Mac lacks; both must reach the accessibility tree, as every other title-bar label does."""
    _assert_badge(adapter, viewer, ui_for, studio, NOTE)

def test_the_badge_of_an_agterm_before_v0_44_0_also_names_later_page_companions(adapter, viewer, ui_for, studio):
    """An agterm v0.43.0 stream negotiates no `companions`, so the badge also says that page companions opened there
    later are not handed over."""
    studio.release("0.43.0")
    _assert_badge(adapter, viewer, ui_for, studio, NOTE_WITHOUT_COMPANIONS)

def test_the_badge_of_an_agterm_before_v0_47_0_also_names_renames(adapter, viewer, ui_for, studio):
    studio.release("0.46.1")
    _assert_badge(adapter, viewer, ui_for, studio, NOTE_WITHOUT_NAMES)

def _assert_badge(adapter, viewer, ui_for, studio, note):
    build = studio.add_session("build")
    ui = ui_for(viewer)
    cli = Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)
    local = _attach(cli, build["id"])
    viewer.wait_mounted(local, "left")
    wait_text(viewer, local, re.escape(f"attached {build['panes'][0]['daemon']}"), timeout=30)

    # what a screen reader announces: the host as text without its `agterm:` pin, and the badge as text named after
    # the app whose description is its hover note
    host = re.compile(r"\(text name='studio'[ )]")
    badge = re.compile(rf"\(text name='agterm' [^)]*description={re.escape(repr(note))}\)")

    def labelled():
        dump = ui.tree_dump()
        assert host.search(dump) and badge.search(dump), dump
        return dump

    wait_until(labelled, timeout=ui.timeout)

@pytest.mark.since("0.44.0")
def test_a_page_companion_agterm_opens_later_shows_under_the_row_with_the_badge_of_its_stream(
    adapter, viewer, ui_for, studio
):
    """A page that agterm v0.47.2 opens later as a companion of an attached row shows under that row, loaded, and when
    the user selects it the title bar badges it `agterm` with the note of a stream that negotiated `companions`. A page
    row has no stream of its own and a missing stream also reads as that note, so the lookup of the group's stream is
    held by the core test
    `an_agterm_groups_note_names_later_page_companions_only_once_its_stream_lacks_the_companions_kind`."""
    build = studio.add_session("build")
    ui = ui_for(viewer)
    cli = Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)
    local = _attach(cli, build["id"])
    viewer.wait_tree(
        lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected", timeout=30
    )
    page = studio.add_page("board", parent=build)
    studio.push(build["id"], "companions", companions={"members": [{"id": page["id"], "kind": "page"}]})

    def loaded(tree):
        row = next((s for s in sessions(tree) if s.get("remoteSessionID") == page["id"]), None)
        shown = (row or {}).get("htmlOverlays", [])
        # WebKit can report the end of the load before the title
        return row if shown and shown[0].get("state") == "loaded" and shown[0].get("title") else None

    loaded.__qualname__ = f"the page companion {page['id']} loaded with a title under {local}"
    row = loaded(viewer.wait_tree(loaded, timeout=60))
    assert row.get("parent") == local, row
    assert row["htmlOverlays"][0].get("title") == studio.page_title("board"), row
    assert_ok(viewer.request("session.select", row["id"]))
    badge = re.compile(rf"\(text name='agterm' [^)]*description={re.escape(repr(NOTE))}\)")
    # the window takes the selected row's name in the sync that redraws the title bar, never before it: the parent's
    # title bar shows the same badge
    titled = f"(window name={row['name']!r})"

    def badged():
        dump = ui.tree_dump()
        assert active(viewer, row["id"]) and titled in dump and badge.search(dump), dump
        return dump

    wait_until(badged, timeout=ui.timeout)
    shot(ui, "agterm-page-companion")

def _menu_on(ui, name, item):
    ui.mouse_click(_row(ui, name), button="right")
    ui.choose(item)

def test_the_remote_rows_menu_ends_the_session_on_the_mac_after_confirming(adapter, viewer, ui_for, studio):
    build = studio.add_session("doomed")
    cli = Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)
    local = _attach(cli, build["id"])
    ui = ui_for(viewer)
    _menu_on(ui, "doomed", "End Session on agterm:studio…")
    # the confirmation's buttons carry no ui id; Return takes its highlighted End Session once it is up
    wait_until(lambda: "button name='End Session'" in ui.tree_dump(), timeout=ui.timeout)
    ui.press("return")
    # an agterm whose stream speaks `restart.respawn` (v0.43.0) serves `session.terminate`
    studio.wait_call(
        lambda call: call["argv"] == ["session", "close", "--terminate", "--target", build["id"], "--json"], "agtermctl"
    )
    viewer.wait_tree(lambda tree: local not in {s["id"] for s in sessions(tree)})
    assert studio.session(build["id"]) is None

def test_new_session_on_the_mac_creates_it_with_agtermctl_and_attaches_it(adapter, viewer, ui_for, studio):
    build = studio.add_session("first")
    cli = Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)
    _attach(cli, build["id"])
    ui = ui_for(viewer)
    _menu_on(ui, "first", "New Session on agterm:studio")
    studio.wait_call(lambda call: call["argv"] == ["restore", "mode", "--json"], "agtermctl")
    created = studio.wait_call(lambda call: call["argv"] == ["session", "new", "--no-select", "--json"], "agtermctl")
    assert created
    made = wait_until(lambda: next((s for s in studio.state()["sessions"] if s["id"] != build["id"]), None))
    row = wait_until(lambda: next((s for s in _remote_rows(viewer) if s["name"] == made["name"]), None))
    assert row["remoteHost"] == "agterm:studio"
    viewer.wait_mounted(row["id"], "left")
    wait_text(viewer, row["id"], re.escape(f"attached {made['panes'][0]['daemon']}"), timeout=30)

def test_duplicate_session_on_a_remote_row_duplicates_it_on_the_mac(adapter, viewer, ui_for, studio):
    build = studio.add_session("source")
    cli = Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)
    _attach(cli, build["id"])
    ui = ui_for(viewer)
    _menu_on(ui, "source", "Duplicate Session")
    studio.wait_call(
        lambda call: call["argv"] == ["session", "duplicate", "--target", build["id"], "--json"], "agtermctl"
    )
    copy = wait_until(
        lambda: next((s for s in studio.state()["sessions"] if s.get("duplicateOf") == build["id"]), None)
    )
    row = wait_until(lambda: next((s for s in _remote_rows(viewer) if s["name"] == copy["name"]), None))
    assert row["remoteHost"] == "agterm:studio"

def test_an_ask_from_the_agterm_session_is_drawn_here_and_its_answer_goes_back(adapter, viewer, ui_for, studio):
    """The presenter draws the ask agterm hands it and sends the chosen button back as `ask.resolve`."""
    build = studio.add_session("asking")
    cli = Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)
    local = _attach(cli, build["id"])
    viewer.wait_mounted(local, "left")
    hello = studio.wait_received(build["id"], "hello")["hello"]
    assert hello["mode"] == "presenter", hello
    studio.wait_received(build["id"], "presenter.acquire")
    owner = studio.wait_received(build["id"], "hello")["gen"]
    studio.push(
        build["id"],
        "ask.request",
        ask={
            "id": "deploy-1",
            "title": "Deploy from agterm?",
            "buttons": [{"id": "yes", "label": "Yes"}, {"id": "no", "label": "No"}],
            "style": "gui",
            "align": "center",
            "owner": owner,
        },
    )
    ui = ui_for(viewer)
    ui.find("ask-dialog")
    ui.click(ui.find(ui.ui_ids.expand("ask-button-{choice}", choice="yes"), name="Yes"))
    resolved = studio.wait_received(build["id"], "ask.resolve")["ask"]
    assert (resolved["id"], resolved.get("button")) == ("deploy-1", "yes"), resolved
    ui.absent("ask-dialog")


# -- one host that runs both apps


def test_attach_remote_on_a_host_running_both_apps_lists_both_marks_agterms_and_attaches_it(
    adapter, launch, world, ui_for
):
    """File ▸ Attach Remote on a host that runs agterm and an ngterm (another instance of the build, Live on, with one
    live session) offers the sessions of both after Attach All and New Session; agterm's row says which app it is,
    ngterm's does not, and the agterm session picked there by its typed name attaches through the Mac's own zmx."""
    mac = world.agterm_mac("both")
    origin = launch(settings={"restoreMode": "live"})
    mac.install_ngtermctl(adapter.ctl_path, origin.instance.state_dir)
    own = sessions(origin.tree())[0]
    build = mac.add_session("from-agterm")
    viewer = launch(path_prefix=[world.client.bin])
    _list_remote(viewer, "both", "Both")
    ui = ui_for(viewer)
    ui.menu("File", "Attach Remote…")
    ui.find("pick-palette")

    def item(session):
        return ui.ui_ids.expand("palette-item-{item}", item=session["id"])

    # Attach All and New Session first, then ngterm's session, then agterm's, each under its own name
    assert ui.text(ui.find(ui.ui_ids.expand("palette-item-{item}", item="attach-all"))) == "Attach All"
    assert ui.text(ui.find(ui.ui_ids.expand("palette-item-{item}", item="new-session"))) == "New Session"
    assert ui.text(ui.find(item(own))) == own["name"]
    assert ui.text(ui.find(item(build))) == "from-agterm"

    def four_subtitles():
        texts = [ui.text(element) for element in ui.all("palette-subtitle")]
        return texts if len(texts) > 3 else None

    subtitles = wait_until(four_subtitles, timeout=ui.timeout)
    assert subtitles[0] == "2 sessions not attached here", subtitles
    assert subtitles[1] == "create a session on both and attach it", subtitles
    assert "agterm" not in subtitles[2], subtitles
    assert subtitles[3].startswith("agterm  ·  Main/work"), subtitles

    # Enter would take Attach All: a typed name selects its session instead
    ui.type_text("from-agterm")
    wait_until(lambda: not ui.all(ui.ui_ids.expand("palette-item-{item}", item="attach-all")), timeout=ui.timeout)
    ui.press("return")
    ui.absent("pick-palette")
    row = wait_until(lambda: next((s for s in _remote_rows(viewer) if s["name"] == "from-agterm"), None))
    assert row["remoteHost"] == "both"
    viewer.wait_mounted(row["id"], "left")
    wait_text(viewer, row["id"], re.escape(f"attached {build['panes'][0]['daemon']}"), timeout=30)
    # the row's stream opens with agterm's CLI, though the host's own listing is ngterm's
    mac.wait_call(lambda call: call["argv"] == ["zmx", "present", build["id"]], program="agtermctl")


@pytest.mark.since("0.43.0")
def test_ctrl_click_on_an_agterm_session_link_in_an_agterm_pane_selects_the_row_attached_from_it(
    adapter, viewer, ui_for, studio
):
    """agterm prints its own session links (`agterm://session/ID`): in a pane attached from it, a plain-text one selects
    the row attached here from the session it names there."""
    if sys.platform != "linux":
        pytest.skip("the clicks are XTest input on the private Xvfb")
    target, source = studio.add_session("target"), studio.add_session("source")
    cli = Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)
    rows = {session["id"]: _attach(cli, session["id"]) for session in (target, source)}
    for row in rows.values():
        viewer.wait_mounted(row, "left")
    assert_ok(viewer.request("session.select", rows[source["id"]]))
    ui = ui_for(viewer)
    fill(viewer, ui, rows[source["id"]], f"api (agterm://session/{target['id']}).")
    assert not active(viewer, rows[target["id"]])
    ctrl_click(ui)
    viewer.wait_tree(lambda tree: find_session(tree, rows[target["id"]]).get("active") is True)
    shot(ui, "agterm-link-remote")
