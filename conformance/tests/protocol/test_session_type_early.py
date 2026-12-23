"""`session.type` to a session that a relaunch restored and did not select. The Rust build starts only the selected shell,
and the first text for another session starts that one. Upstream starts each shell at the relaunch (ContentView.swift:9)."""

import re

import pytest
from agterm_conformance.match import assert_error, assert_ok, find_session, session_ids
from agterm_conformance.wait import wait_until

LINE = r"(?m)^typed-early\s*$"


@pytest.mark.covers("session.type", "field:tree.session.realized")
def test_text_for_a_session_that_has_not_started_reaches_its_shell_once(launch, adapter):
    ctl = launch()
    (selected,) = session_ids(ctl.tree())
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.select", selected))
    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(selected, "left")
    if adapter.name == "rust":
        assert not find_session(ctl.tree(), sid).get("realized")

    def typed():
        # the request waits less than a slow shell needs, and then says that it typed nothing
        response = ctl.request("session.type", sid, text="echo typed-early\n")
        if not response.ok:
            assert_error(response, "session not realized")
        return response.ok

    wait_until(typed, timeout=30.0)
    ctl.wait_text(sid, LINE, all=True)
    assert_ok(ctl.request("session.type", sid, text="echo typed-later\n"))
    ctl.wait_text(sid, r"(?m)^typed-later\s*$", all=True)
    assert len(re.findall(LINE, assert_ok(ctl.request("session.text", sid, all=True))["text"])) == 1
