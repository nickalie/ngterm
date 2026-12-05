"""A Live pane another client of its session leads (the vocabulary's leading client): its own window covers it until it
takes the lead back."""

import pytest
from agterm_conformance.drivers.base import ElementNotFound
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl, launch_options
from agterm_conformance.ported_ahead import ported_ahead

# no case types a line of a particular shell: they hold in any login shell Live wraps (`live-any-shell`)
LIVE = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)


@pytest.fixture(scope="module")
def live(adapter, request):
    instance = adapter.launch(settings={"restoreMode": "live"}, **launch_options(request))
    try:
        ctl = Ctl(instance)
        assert assert_ok(ctl.request("restore.mode"))["restore"]["active"] == "live"
        yield ctl
    finally:
        adapter.stop(instance)


def _lead(tree, sid):
    return next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == "left").get("lead")


@LIVE
@pytest.mark.covers("ui:pane-lead-cover-{pane}")
def test_a_pane_another_client_leads_is_covered(live, ui_for):
    ui = ui_for(live)
    cover = ui.ui_ids.expand("pane-lead-cover-{pane}", pane="left")
    sid = assert_ok(live.request("session.new"))["id"]
    live.wait_mounted(sid, "left")
    vocabulary = live.vocabulary
    live.wait_tree(
        lambda tree: find_session(tree, sid).get(vocabulary.backed_key) is True and _lead(tree, sid) == "leader"
    )
    ui.absent(cover)
    endpoint = assert_ok(live.request(vocabulary.command("live.tree")))["remote"]["endpoint"]
    rows = assert_ok(live.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
    (daemon,) = [row["daemon"] for row in rows if row.get("sessionID") == sid and row["pane"] == "left"]
    with vocabulary.leading_client(live.instance, endpoint, daemon) as viewer:
        live.wait_tree(lambda tree: _lead(tree, sid) == "follower", timeout=15)
        try:
            ui.find(cover)
        except ElementNotFound as error:
            pytest.fail(f"{error}\nleading client output: {viewer.output()[-300:]!r}")
        assert_ok(live.request("session.lead", sid))
        live.wait_tree(lambda tree: _lead(tree, sid) == "leader")
        ui.absent(cover)
    assert_ok(live.request("session.close", sid))


@LIVE
@pytest.mark.since("0.45.0")
@pytest.mark.covers("ui:pane-lead-cover-{pane}")
def test_a_click_on_the_cover_takes_the_lead_back(live, ui_for):
    ui = ui_for(live)
    cover = ui.ui_ids.expand("pane-lead-cover-{pane}", pane="left")
    sid = assert_ok(live.request("session.new"))["id"]
    live.wait_mounted(sid, "left")
    vocabulary = live.vocabulary
    live.wait_tree(
        lambda tree: find_session(tree, sid).get(vocabulary.backed_key) is True and _lead(tree, sid) == "leader"
    )
    endpoint = assert_ok(live.request(vocabulary.command("live.tree")))["remote"]["endpoint"]
    rows = assert_ok(live.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
    (daemon,) = [row["daemon"] for row in rows if row.get("sessionID") == sid and row["pane"] == "left"]
    with vocabulary.leading_client(live.instance, endpoint, daemon) as viewer:
        live.wait_tree(lambda tree: _lead(tree, sid) == "follower", timeout=15)
        try:
            words = " ".join(ui.texts(ui.find(cover)))
        except ElementNotFound as error:
            pytest.fail(f"{error}\nleading client output: {viewer.output()[-300:]!r}")
        assert "Press any key or click to use it here" in words, words
        ui.mouse_click(ui.find(cover))
        live.wait_tree(lambda tree: _lead(tree, sid) == "leader", timeout=15)
        ui.absent(cover)
    assert_ok(live.request("session.close", sid))


# -- ported ahead of the level: a click on the cover (below 0.45.0)

test_a_click_on_the_cover_takes_the_lead_back_below_the_level = ported_ahead(
    test_a_click_on_the_cover_takes_the_lead_back
)
