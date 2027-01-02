"""Rows attached from another machine that an older build saved beside the tree (`remoteSessions` in the window file).
They wait in that file while their machine does not answer, and a row whose host ssh never gets is dropped. The
viewer's `ssh` is a stand-in that reaches no machine."""

import json
import time

import pytest
from agterm_conformance.match import assert_ok, session_ids
from agterm_conformance.ssh_stand_in import SshStandIn
from agterm_conformance.state_files import saved_json, wait_window_saved
from agterm_conformance.wait import wait_until

pytestmark = pytest.mark.requires("live-any-shell", reason="the file format of an older Rust build")

HOST = "asleep.invalid"
# The first listing fails at once, and its save follows.
SETTLE = 30.0


def _saved_row(workspace, host, name):
    return {"host": host, "sessionID": f"session-{name}", "name": name, "workspaceID": workspace["id"], "order": 0}


@pytest.mark.covers("behavior:restore.relaunch-keeps-layout")
def test_the_rows_of_a_machine_that_does_not_answer_stay_saved_with_the_start_of_their_wait(launch, tmp_path):
    ssh = SshStandIn(tmp_path)
    ctl = launch(path_prefix=[ssh.bin])
    local = session_ids(ctl.tree())
    (window,) = assert_ok(ctl.request("window.list"))["windows"]
    path = wait_window_saved(ctl.instance.state_dir, window["id"], local[0])

    def save():
        window = saved_json(path)
        workspace = window["workspaces"][0]
        window["remoteSessions"] = [_saved_row(workspace, HOST, "waits"), _saved_row(workspace, "-oProxy", "invalid")]
        path.write_text(json.dumps(window), encoding="utf-8")

    def waiting():
        rows = saved_json(path).get("remoteSessions", [])
        assert [(row["host"], row["name"]) for row in rows] == [(HOST, "waits")]
        assert "waitingSince" in rows[0], rows
        return rows[0]["waitingSince"]

    started = time.time()
    ctl = launch.relaunch(ctl, between=save)
    since = wait_until(waiting, timeout=SETTLE)
    assert started <= since <= time.time()
    assert session_ids(ctl.tree()) == local
    assert not any("-oProxy" in word for call in ssh.invocations() for word in call)

    # the next run fails to reach it too, and the wait goes on from its first start
    before = len(ssh.invocations())
    ctl = launch.relaunch(ctl)
    # the second call comes after the first one's failure
    wait_until(lambda: len(ssh.invocations()) >= before + 2, timeout=SETTLE)
    written = []
    launch.relaunch(ctl, between=lambda: written.append(waiting()))
    assert written == [since]
