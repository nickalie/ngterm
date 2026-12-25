"""File ▸ Edit Remotes… (#1169): a missing `remotes.conf` is written as a starter of comments and opens in the editor
overlay, the remote items stay off while the file lists no host, and a saved host turns them on with no reload."""

import sys

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.46.0"),
    pytest.mark.skipif(sys.platform == "win32", reason="the editor there is Notepad, a window of its own"),
]


def _attention_enabled(ctl):
    """Whether File ▸ Attach Remote Attention… is on: `keymap.list` marks a disabled menu item."""
    items = assert_ok(ctl.request("keymap.list"))["keymap"]["menu"]
    (item,) = [item for item in items if item["title"] == "Attach Remote Attention…"]
    return item.get("enabled", True)


def _editor(directory):
    """A `vi` for a host that has none: it shows the top of its file and stays open, as `vi` does."""
    directory.mkdir()
    editor = directory / "vi"
    editor.write_text('#!/bin/sh\nhead -n 3 "$1"\nexec cat\n', encoding="utf-8")
    editor.chmod(0o755)
    return directory


def _wait_edits_remotes(ctl, sid, app):
    def named():
        assert find_session(ctl.tree(), sid).get("overlay") is True
        text = assert_ok(ctl.request("session.overlay.text", sid))["text"]
        return f"# {app} remotes" in text

    wait_until(named)


@pytest.mark.covers("field:tree.session.overlay", "keymap.list")
def test_edit_remotes_writes_a_starter_and_a_saved_host_turns_the_remote_items_on(launch, ui_for, adapter, tmp_path):
    ctl = launch(path_prefix=[_editor(tmp_path / "bin")])
    remotes = ctl.instance.state_dir / "config" / "remotes.conf"
    assert not remotes.exists(), "a launch writes no remotes.conf"
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    ui = ui_for(ctl)
    ui.menu("File", "Edit Remotes…")
    _wait_edits_remotes(ctl, sid, adapter.app_dir_name)
    starter = remotes.read_text(encoding="utf-8")
    assert "destination [label]" in starter
    assert all(line.startswith("#") for line in starter.splitlines() if line.strip()), starter
    assert_ok(ctl.request("session.overlay.close", sid))
    assert not _attention_enabled(ctl)

    remotes.write_text(starter + "studio.invalid Studio\n", encoding="utf-8")

    def turned_on():
        ui.refresh_menu("File")
        return _attention_enabled(ctl)

    wait_until(turned_on)

    ui.menu("File", "Edit Remotes…")
    _wait_edits_remotes(ctl, sid, adapter.app_dir_name)
    assert remotes.read_text(encoding="utf-8") == starter + "studio.invalid Studio\n", "an existing file is kept"
