"""The lead cover names the phone that leads the pane (upstream's #1179). `android` is a name of the Rust build alone."""

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.wait import wait_frame, wait_until

pytestmark = [
    pytest.mark.since("0.46.0"),
    pytest.mark.requires("live-any-shell", reason="upstream has no Android phone"),
]


@pytest.mark.parametrize(
    ("device", "title"), [("iphone", "In use from iPhone"), ("android", "In use from Android")], ids=["iphone", "android"]
)
@pytest.mark.covers("live.present", "ui:pane-lead-cover-{pane}", streams=("live.present",))
def test_the_cover_names_the_phone_that_leads_the_pane(launch, ui_for, device, title):
    ctl = launch(settings={"restoreMode": "live"})
    vocabulary = ctl.vocabulary
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_own_lead(sid, "left")
    ui = ui_for(ctl)
    cover = ui.ui_ids.expand("pane-lead-cover-{pane}", pane="left")
    endpoint = assert_ok(ctl.request(vocabulary.command("live.tree")))["remote"]["endpoint"]
    rows = assert_ok(ctl.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
    (daemon,) = [row["daemon"] for row in rows if row.get("sessionID") == sid and row.get("pane") == "left"]

    def words():
        return ui.find(cover).name or ""

    with vocabulary.leading_client(ctl.instance, endpoint, daemon):
        wait_until(lambda: "In use from another machine" in words())
        (pane,) = [s["paneID"] for s in find_session(ctl.tree(), sid)["surfaces"] if s["kind"] == "left"]
        with ctl.stream(vocabulary.command("live.present"), sid) as phone:
            hello = {"version": 1, "kinds": ["lead.report", "asks.only"], "mode": "mirror", "device": device}
            phone.send({"kind": "hello", "gen": 0, "rev": 0, "hello": hello})
            gen = wait_frame(phone.read, "hello", phone.send)["gen"]
            phone.send({"kind": "lead.report", "gen": gen, "rev": 1, "lead": {"leaders": [pane]}})
            wait_until(lambda: title in words())
        wait_until(lambda: "In use from another machine" in words())
