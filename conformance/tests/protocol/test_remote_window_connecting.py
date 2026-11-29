"""A remote window whose server has not answered yet reports `connecting`, the state its connection strip shows as
`Connecting to <host>…` (test_remote_window_ui.py). The viewer's PATH starts with an `ssh` whose connection check
never answers, so the window stays connecting until the viewer gives the check up. `window.remote.open` answers once
the window stops connecting or its own wait ends, so the open waits on a thread while the test reads the window.

The remote window is upstream's v0.42.0 feature, but this case has no since("0.42.0"): the Rust build claims a lower
parity level and must run it too."""

import stat
import threading

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok
from agterm_conformance.plugin import Ctl
from agterm_conformance.wait import wait_until

pytestmark = pytest.mark.requires("posix-command-line", reason="the stand-in ssh is a POSIX shell script")

SILENT = "ngterm-silent.invalid"
# the master check and the master start never answer, so the window connects until both 15 s deadlines end; the
# sleep outlasts each and ends soon after a viewer that stopped first. `ssh -G` prints its config at once and the rest
# fail at once, as ssh's own do, so no ssh is left running behind a shell the viewer ended
SILENT_SSH = (
    '#!/bin/sh\ncase " $* " in *" -G "*) exit 0 ;; *" -O check "*|*" -M "*) exec sleep 40 ;; esac\nexit 255\n'
)
# the longest the open's answer may take, with room for a loaded host
GIVEN_UP = 120.0


def _remote_of(viewer, host):
    nodes = assert_ok(viewer.request("window.list"))["windows"]
    return next((node for node in nodes if (node.get("remote") or {}).get("host") == host), None)


@pytest.mark.covers("window.remote.open", "window.list", "tree", "field:window.remote", "field:tree.remote")
def test_a_server_that_has_not_answered_reports_connecting(adapter, tmp_path):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    ssh = bin_dir / "ssh"
    ssh.write_text(SILENT_SSH)
    ssh.chmod(ssh.stat().st_mode | stat.S_IXUSR)
    instance = adapter.launch(path_prefix=[bin_dir])
    try:
        viewer = Ctl(instance)
        replies = []
        payload = {"cmd": "window.remote.open", "args": {"host": SILENT}}
        opening = threading.Thread(target=lambda: replies.append(instance.client().send(payload, timeout=GIVEN_UP)))
        opening.start()

        node = wait_until(lambda: _remote_of(viewer, SILENT))
        tree = assert_ok(viewer.request("tree", window=node["id"]))["tree"]

        assert node["remote"] == {"host": SILENT, "state": "connecting"}, node
        assert tree["remote"] == node["remote"], tree
        assert clock.join(opening, GIVEN_UP + 10), "window.remote.open got no answer"
        assert replies[0].ok and replies[0].result["id"] == node["id"], replies[0].raw
    finally:
        adapter.stop(instance)
