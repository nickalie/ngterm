"""What a command answers and keeps when the file it writes cannot be written: a directory stands in the file's place, so
each save fails until it is gone."""

import contextlib
import shutil

import pytest
from agterm_conformance.match import assert_absent, assert_error, assert_ok, assert_subset, find_session, session_ids
from agterm_conformance.wait import wait_until

RESTORE_UNSAVED = "failed to save the restore override, the previous value is still in effect"
HUD_UNWRITTEN = "could not write the hud message"


@contextlib.contextmanager
def _blocked(path):
    """`path` a directory that no file can replace, its file put back afterwards."""
    kept = path.read_bytes() if path.is_file() else None
    path.unlink(missing_ok=True)
    path.mkdir()
    (path / "blocker").write_text("")
    try:
        yield
    finally:
        shutil.rmtree(path)
        if kept is not None:
            path.write_bytes(kept)


def _window_file(app, ctl):
    """The window's own file, once a change wrote it."""
    (window,) = assert_ok(ctl.request("window.list"))["windows"]
    assert_ok(ctl.request("session.rename", session_ids(ctl.tree())[0], name="saved"))

    def written():
        files = (app.state_dir / "windows").glob("*.json")
        return next((path for path in files if path.stem.lower() == window["id"].lower()), None)

    return wait_until(written)


@pytest.mark.covers("session.restore")
def test_a_pin_that_cannot_be_saved_is_refused_and_the_old_one_stays(app, ctl):
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    fields = {"left": "restoreCommand", "right": "splitRestoreCommand"}
    for pane in fields:
        assert_ok(ctl.request("session.restore", sid, mode="set", command=f"echo {pane}", pane=pane))
    with _blocked(_window_file(app, ctl)):
        for pane, field in fields.items():
            for args in ({"mode": "set", "command": "echo new"}, {"mode": "none"}, {"mode": "clear"}):
                assert_error(ctl.request("session.restore", sid, pane=pane, **args), RESTORE_UNSAVED)
                assert find_session(ctl.tree(), sid)[field] == f"echo {pane}"
    assert_ok(ctl.request("session.restore", sid, mode="clear", pane="left"))
    assert_absent(find_session(ctl.tree(), sid), "restoreCommand")


@pytest.mark.covers("restore.mode", "restore.capture", "restore.clear")
def test_a_restore_mode_or_capture_that_cannot_be_saved_is_refused(app, ctl):
    ctl.wait_mounted(session_ids(ctl.tree())[0], "left")
    with _blocked(app.state_dir / "settings.json"):
        assert_error(
            ctl.request("restore.mode", mode="rerun"), "could not save the restore mode; settings keep none"
        )
        assert assert_ok(ctl.request("restore.mode"))["restore"]["configured"] == "none"
    assert assert_ok(ctl.request("restore.mode", mode="rerun"))["restore"]["configured"] == "rerun"
    with _blocked(_window_file(app, ctl)):
        assert_error(
            ctl.request("restore.capture"),
            "captured 0 panes but at least one window's save failed; failed windows keep their argv in memory until "
            "they save successfully",
        )
        assert_error(
            ctl.request("restore.clear"),
            "cleared every open pane but at least one window's save failed; those windows keep their captured commands "
            "on disk until they save successfully",
        )
    assert_ok(ctl.request("restore.capture"))
    assert_ok(ctl.request("restore.clear"))


@pytest.mark.requires("hud-text", reason="reads the painted rows")
@pytest.mark.covers("session.hud.open", "session.hud.update", "session.overlay.resize", "field:tree.session.hud")
def test_a_hud_that_cannot_be_written_keeps_the_message_it_shows(app, ctl):
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    bodies = app.state_dir / "hud"
    shutil.rmtree(bodies, ignore_errors=True)
    bodies.write_text("")
    assert_error(ctl.request("session.hud.open", sid, message="first"), HUD_UNWRITTEN)
    assert_absent(find_session(ctl.tree(), sid), "hud")
    bodies.unlink()

    assert_ok(ctl.request("session.hud.open", sid, message="first", sizePercent=40))
    shown = find_session(ctl.tree(), sid)["hud"]
    (body,) = bodies.glob("*.txt")
    # the new body is written beside the shown one, which its painter keeps reading
    with _blocked(body.with_suffix(".txt.tmp")):
        assert_error(ctl.request("session.hud.update", sid, message="second", sizePercent=70), HUD_UNWRITTEN)
        assert find_session(ctl.tree(), sid)["hud"] == shown
        assert_error(ctl.request("session.overlay.resize", sid, sizePercent=70), HUD_UNWRITTEN)
        assert find_session(ctl.tree(), sid)["hud"] == shown
        shown_text = ctl.wait_response("session.hud.text", sid, lambda reply: "first" in assert_ok(reply)["text"])
        assert "second" not in assert_ok(shown_text)["text"]
    assert_ok(ctl.request("session.overlay.resize", sid, sizePercent=70))
    assert_subset(find_session(ctl.tree(), sid)["hud"], {"sizePercent": 70})
