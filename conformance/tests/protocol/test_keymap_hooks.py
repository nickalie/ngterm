"""`keymap.conf` and `hooks.conf`: editing the instance's own files, reloading them, and their `keymap.list` and
`hooks.list` read-back, plus `keymap.run`. The module shares one instance and every test leaves both files absent.

Both files live in `<state>/config`, never the account's. Every custom command and hook here only writes into the
instance root, by absolute path: a command runs in the session's directory (HOME when that is gone), and a hook
in the app's. Their lines are in the build's command-line dialect (`agterm_conformance.command_line`)."""

import json
import os
import shlex
import sys
from pathlib import Path

import pytest
from agterm_conformance import transport
from agterm_conformance.command_line import CommandLines, read_written
from agterm_conformance.match import (
    ANY,
    assert_absent,
    assert_error,
    assert_ok,
    assert_subset,
    find_session,
    window_ids,
)
from agterm_conformance.wait import wait_until

UNKNOWN = "zzz"


def _quoted(path):
    return shlex.quote(os.fspath(path))


def _new(ctl, **args):
    sid = assert_ok(ctl.request("session.new", **args))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _written(path):
    """The text of `path` once it exists: commands write a temp file and rename it, so it is never half written."""

    def written():
        assert path.exists(), f"{path.name} not written yet"
        return read_written(path)

    written.__qualname__ = f"{path.name} written"
    return wait_until(written)


# -- keymap


@pytest.fixture
def keymap(ctl):
    """Write the instance's `keymap.conf`; the file is removed and reloaded afterwards."""
    path = ctl.instance.state_dir / "config" / "keymap.conf"
    yield path
    path.unlink(missing_ok=True)
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}


def _listed(ctl):
    return assert_ok(ctl.request("keymap.list"))["keymap"]


def _action(listing, name):
    (action,) = [action for action in listing["actions"] if action["action"] == name]
    return action


def _marker_command(lines, name, marker):
    """A `command` line recording the session, pane and window the command ran for."""
    fields = [lines.var(name) for name in ("AGT_SESSION_ID", "AGT_PANE", "AGT_WINDOW_ID")]
    return f'command "{name}" {lines.write(marker, *fields)}\n'


@pytest.mark.covers("keymap.list", "keymap.reload", "field:result.keymap", "field:result.count")
def test_list_without_a_file_reports_the_builtins_alone(ctl, keymap):
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    assert listing["path"] == os.fspath(keymap)
    assert listing["commands"] == [] and listing["diagnostics"] == []
    names = [action["action"] for action in listing["actions"]]
    assert {"new_session", "close_session", "toggle_split", "toggle_overlay"} <= set(names)
    assert "chord" in _action(listing, "toggle_overlay"), "it ships with a default"
    assert len(names) == len(set(names))
    for action in listing["actions"]:
        assert_absent(action, "overridden", "repeats")
    assert listing["menu"] and all({"menu", "title", "chord"} <= set(item) for item in listing["menu"])


@pytest.mark.covers("keymap.reload", "keymap.list", "field:result.keymap", "field:result.count")
def test_reload_applies_the_edited_file(ctl, keymap):
    keymap.write_text(
        "# conformance keymap\n"
        "map ctrl+shift+f12|ctrl+shift+f10 new_session\n"
        'command "plain" true\n'
        'command "keyed" ctrl+shift+f11 --error-hud --error-position top-left --error-pane right true\n'
        "bogus line here\n"
    )
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 1}
    listing = _listed(ctl)
    assert _action(listing, "new_session") == {
        "action": "new_session",
        "chord": "ctrl+shift+f12",
        "alternates": ["ctrl+shift+f10"],
        "overridden": True,
    }
    assert listing["commands"] == [
        {"name": "plain", "errorHud": False, "errorPosition": "center", "repeats": False},
        {
            "name": "keyed",
            "shortcut": "ctrl+shift+f11",
            "errorHud": True,
            "errorPosition": "top-left",
            "errorPane": "right",
            "repeats": False,
        },
    ]
    assert listing["diagnostics"] == [{"line": 5, "message": "unknown verb 'bogus'"}]

    keymap.write_text('command "plain" true\n')
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    assert_absent(_action(listing, "new_session"), "overridden", "alternates")
    assert [command["name"] for command in listing["commands"]] == ["plain"]
    assert listing["diagnostics"] == []


@pytest.mark.covers("keymap.list", "keymap.reload", "field:result.keymap", "field:result.count")
def test_attach_remote_ships_a_default_that_an_existing_binding_keeps(ctl, keymap):
    """`attach_remote` came after files could already bind its chord: a file that does keeps it, and the action is
    left unbound unless the file maps it. The chord is the platform's (cmd+shift+r on macOS), so it is read back."""
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    shipped = _action(_listed(ctl), "attach_remote")
    assert_absent(shipped, "overridden")
    chord = shipped["chord"]

    keymap.write_text(f"map {chord} toggle_workspace_filter\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    assert _action(listing, "toggle_workspace_filter") == {
        "action": "toggle_workspace_filter",
        "chord": chord,
        "overridden": True,
    }
    assert _action(listing, "attach_remote") == {"action": "attach_remote", "overridden": True}

    keymap.write_text("map ctrl+shift+y attach_remote\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    assert _action(_listed(ctl), "attach_remote") == {
        "action": "attach_remote",
        "chord": "ctrl+shift+y",
        "overridden": True,
    }


@pytest.mark.since("0.46.0")
@pytest.mark.covers("keymap.list", "keymap.reload", "field:result.keymap", "field:result.count")
def test_attach_remote_attention_follows_new_remote_session_and_gives_its_chord_to_an_existing_binding(ctl, keymap):
    """File ▸ Attach Remote Attention… (#1143) is a built-in after `new_remote_session`; a file that already binds its
    chord (cmd+opt+shift+r on macOS, ctrl+alt+shift+r elsewhere) keeps it, with no diagnostic."""
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    names = [action["action"] for action in listing["actions"]]
    assert names[names.index("new_remote_session") + 1] == "attach_remote_attention"
    chord = _action(listing, "attach_remote_attention")["chord"]

    keymap.write_text(f"map {chord} toggle_workspace_filter\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    assert listing["diagnostics"] == []
    assert _action(listing, "toggle_workspace_filter")["chord"] == chord
    assert _action(listing, "attach_remote_attention") == {"action": "attach_remote_attention", "overridden": True}


@pytest.mark.covers("keymap.list", "keymap.reload", "field:result.keymap", "field:result.count")
def test_a_file_binding_the_toggle_overlay_chord_keeps_it(ctl, keymap):
    """`toggle_overlay` came after files could already bind its chord (cmd+shift+j on macOS, ctrl+alt+shift+j on
    Linux): a file that binds it keeps it, with no diagnostic, and the action is left unbound unless the file maps it.
    The chord is the platform's, so it is read back."""
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    shipped = _action(_listed(ctl), "toggle_overlay")
    assert_absent(shipped, "overridden")
    chord = shipped["chord"]

    keymap.write_text(f"map {chord} toggle_workspace_filter\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    assert listing["diagnostics"] == []
    assert _action(listing, "toggle_workspace_filter") == {
        "action": "toggle_workspace_filter",
        "chord": chord,
        "overridden": True,
    }
    assert _action(listing, "toggle_overlay") == {"action": "toggle_overlay", "overridden": True}

    keymap.write_text("map ctrl+shift+y toggle_overlay\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    assert _action(_listed(ctl), "toggle_overlay") == {
        "action": "toggle_overlay",
        "chord": "ctrl+shift+y",
        "overridden": True,
    }


@pytest.mark.since("0.42.0")
@pytest.mark.covers("keymap.list", "keymap.reload", "field:result.keymap", "field:result.count")
def test_the_remote_window_builtins_are_keyless_and_follow_attach_remote(ctl, keymap):
    """File ▸ Open Remote Window… and File ▸ Detached Sessions… (#949) are built-ins that ship with no chord, listed
    right after `attach_remote`; a file maps one like any other built-in."""
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    names = [action["action"] for action in listing["actions"]]
    assert names[names.index("attach_remote") + 1 :][:2] == ["open_remote_window", "detached_sessions"]
    for name in ("open_remote_window", "detached_sessions"):
        assert _action(listing, name) == {"action": name}, "keyless"

    keymap.write_text("map ctrl+shift+f8 detached_sessions\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    assert _action(_listed(ctl), "detached_sessions") == {
        "action": "detached_sessions",
        "chord": "ctrl+shift+f8",
        "overridden": True,
    }


@pytest.mark.since("0.43.0")
@pytest.mark.covers("keymap.list", "keymap.reload", "field:result.keymap", "field:result.count")
def test_new_remote_session_is_a_keyless_builtin_after_detached_sessions(ctl, keymap):
    """File ▸ New Remote Session… (#1034) is a built-in that ships with no chord, listed right after
    `detached_sessions`; a file maps it like any other built-in."""
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    names = [action["action"] for action in listing["actions"]]
    assert names[names.index("detached_sessions") + 1] == "new_remote_session"
    assert _action(listing, "new_remote_session") == {"action": "new_remote_session"}, "keyless"

    keymap.write_text("map ctrl+shift+f7 new_remote_session\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    assert listing["diagnostics"] == []
    assert _action(listing, "new_remote_session") == {
        "action": "new_remote_session",
        "chord": "ctrl+shift+f7",
        "overridden": True,
    }


@pytest.mark.since("0.44.0")
@pytest.mark.covers("keymap.list", "keymap.reload", "field:result.keymap", "field:result.count")
def test_new_root_session_is_a_keyless_builtin_after_new_session(ctl, keymap):
    """File ▸ New Top-Level Session (#1069) is a built-in that ships with no chord, listed right after `new_session`; a
    file maps it like any other built-in."""
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    names = [action["action"] for action in listing["actions"]]
    assert names[names.index("new_session") + 1] == "new_root_session"
    assert _action(listing, "new_root_session") == {"action": "new_root_session"}, "keyless"

    keymap.write_text("map ctrl+shift+f6 new_root_session\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    assert listing["diagnostics"] == []
    assert _action(listing, "new_root_session") == {
        "action": "new_root_session",
        "chord": "ctrl+shift+f6",
        "overridden": True,
    }


@pytest.mark.since("0.44.0")
@pytest.mark.covers("keymap.list", "keymap.reload", "field:result.keymap", "field:result.count")
def test_open_rules_are_listed_as_openers_last_line_winning_per_selector(ctl, keymap):
    keymap.write_text(
        'open *.md,*.TXT,README view "$AGT_PATH"\n'
        "open *.md --error-hud --error-position top-right --error-pane left mdview\n"
        "open *.md cmd+e view\n"
        "open *.log view {AGT_SESSION_PWD}\n"
    )
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 3}
    listing = _listed(ctl)
    assert listing["openers"] == [
        {"selectors": ["*.txt", "README"], "command": 'view "$AGT_PATH"', "line": 1},
        {
            "selectors": ["*.md"],
            "command": "mdview",
            "line": 2,
            "errorHud": True,
            "errorPosition": "top-right",
            "errorPane": "left",
        },
    ]
    assert listing["commands"] == []
    assert listing["diagnostics"] == [
        {"line": 3, "message": "open '*.md' takes no shortcut; line skipped"},
        {
            "line": 4,
            "message": "open '*.log' shell text is run as written, so {AGT_...} is not expanded; "
            'use "$AGT_PATH" and $AGT_*; line skipped',
        },
        {"line": 1, "message": "open selector '*.md' is taken by line 2; selector dropped"},
    ]
    keymap.write_text('command "plain" true\n')
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    assert_absent(_listed(ctl), "openers")


@pytest.mark.since("0.44.0")
@pytest.mark.covers("keymap.list", "keymap.reload", "field:result.keymap", "field:result.count")
def test_bad_open_lines_are_skipped_with_a_diagnostic_and_ext_selectors_take_any_case(ctl, keymap):
    keymap.write_text(
        "open\n"
        "open *.md, view\n"
        "open *.tar.gz view\n"
        "open md* view\n"
        "open *.md --repeat view\n"
        "open *.MD,*.Md,Notes.TXT view\n"
    )
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 5}
    listing = _listed(ctl)
    assert listing["openers"] == [{"selectors": ["*.md", "Notes.TXT"], "command": "view", "line": 6}]
    assert listing["diagnostics"] == [
        {"line": 1, "message": "open needs selectors and a shell line"},
        {"line": 2, "message": "open '*.md,' has an empty selector; line skipped"},
        {"line": 3, "message": "open selector '*.tar.gz' is neither *.ext nor a file name; line skipped"},
        {"line": 4, "message": "open selector 'md*' is neither *.ext nor a file name; line skipped"},
        {"line": 5, "message": "open '*.md' takes no --repeat; line skipped"},
    ]


@pytest.mark.since("0.39.1")
@pytest.mark.covers("keymap.list", "keymap.reload", "field:result.keymap", "field:result.count")
def test_membership_editors_are_keyless_builtins(ctl, keymap):
    """The palette's membership editors (#803) are built-ins that ship with no chord, listed together after
    `attach_remote` (v0.42.0 puts the remote window's two built-ins between them); a file maps one like any other
    built-in."""
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    names = [action["action"] for action in listing["actions"]]
    editors = names.index("edit_flagged_sessions")
    assert names.index("attach_remote") < editors
    assert names[editors : editors + 2] == ["edit_flagged_sessions", "edit_focused_workspaces"]
    for name in ("edit_flagged_sessions", "edit_focused_workspaces"):
        assert _action(listing, name) == {"action": name}, "keyless"

    keymap.write_text("map ctrl+shift+f9 edit_flagged_sessions\n")
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    assert listing["diagnostics"] == []
    assert _action(listing, "edit_flagged_sessions") == {
        "action": "edit_flagged_sessions",
        "chord": "ctrl+shift+f9",
        "overridden": True,
    }
    assert _action(listing, "edit_focused_workspaces") == {"action": "edit_focused_workspaces"}


@pytest.mark.since("0.39.1")
@pytest.mark.covers("keymap.list", "field:result.keymap")
def test_new_companion_is_a_keyless_builtin(ctl, keymap):
    """New Companion (#840) is a built-in that ships with no chord, listed right after `duplicate_session`."""
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    names = [action["action"] for action in listing["actions"]]
    assert names[names.index("duplicate_session") + 1] == "new_companion"
    assert _action(listing, "new_companion") == {"action": "new_companion"}, "keyless"


@pytest.mark.since("0.39.1")
@pytest.mark.covers("keymap.list", "field:result.keymap")
def test_duplicate_companion_is_a_keyless_builtin(ctl, keymap):
    """Duplicate as Companion (#840) is a built-in that ships with no chord, listed right after `new_companion`."""
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    names = [action["action"] for action in listing["actions"]]
    assert names[names.index("new_companion") + 1] == "duplicate_companion"
    assert _action(listing, "duplicate_companion") == {"action": "duplicate_companion"}, "keyless"


@pytest.mark.since("0.42.0")
@pytest.mark.covers("keymap.list", "field:result.keymap")
def test_convert_companion_is_a_keyless_builtin(ctl, keymap):
    """Convert to Companion (#926) is a built-in that ships with no chord, listed right after `duplicate_companion`."""
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    listing = _listed(ctl)
    names = [action["action"] for action in listing["actions"]]
    assert names[names.index("duplicate_companion") + 1] == "convert_companion"
    assert _action(listing, "convert_companion") == {"action": "convert_companion"}, "keyless"


@pytest.mark.covers("keymap.run", "field:result.id", "behavior:protocol.target-resolution")
def test_run_starts_the_command_for_the_addressed_session(ctl, keymap, adapter):
    lines = CommandLines.of(adapter)
    first, second = ctl.instance.root / "run-first", ctl.instance.root / "run-active"
    keymap.write_text(_marker_command(lines, "mark-first", first) + _marker_command(lines, "mark-active", second))
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    window = window_ids(ctl.request("window.list"))[0]
    target = _new(ctl)
    active = _new(ctl)
    try:
        assert assert_ok(ctl.request("keymap.run", target, name="mark-first")) == {"id": target}
        assert _written(first) == f"{target}|left|{window}"
        assert assert_ok(ctl.request("keymap.run", name="mark-active")) == {"id": active}
        assert _written(second) == f"{active}|left|{window}"
    finally:
        for sid in (target, active):
            ctl.request("session.close", sid)


@pytest.mark.covers("keymap.run")
@pytest.mark.requires(
    "posix-command-line",
    reason="the command is a POSIX command line, and Windows keeps the directory a pane's shell works in from being "
    "removed",
)
def test_run_in_a_removed_session_directory_starts_in_home(ctl, keymap):
    # upstream #740: a session whose directory was removed runs its custom commands in HOME, and
    # `$AGT_SESSION_PWD` keeps the reported path
    directory = ctl.instance.root / "run-removed-directory"
    directory.mkdir()
    marker = ctl.instance.root / "run-in-home"
    tmp = _quoted(f"{marker}.tmp")
    keymap.write_text(
        f"command \"where\" printf '%s|%s' \"$AGT_SESSION_PWD\" \"$PWD\" > {tmp} && mv {tmp} {_quoted(marker)}\n"
    )
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = _new(ctl, cwd=os.fspath(directory))
    try:
        directory.rmdir()
        assert assert_ok(ctl.request("keymap.run", sid, name="where")) == {"id": sid}
        reported, cwd = _written(marker).split("|")
        assert os.path.realpath(reported) == os.path.realpath(directory)
        assert os.path.realpath(cwd) == os.path.realpath(ctl.instance.home)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.42.1")
@pytest.mark.requires(
    "posix-command-line", reason="the command is a POSIX command line, and the scratch reports its directory with printf"
)
@pytest.mark.covers("keymap.run", "session.scratch")
def test_run_keeps_the_primary_context_while_the_scratch_has_its_own_directory(ctl, keymap):
    # upstream #981: the scratch's directory reaches only a chord typed in it; `keymap.run` keeps the primary pane
    primary = ctl.instance.root / "run-primary"
    scratch = primary / "scratch"
    scratch.mkdir(parents=True)
    marker = ctl.instance.root / "run-primary-context"
    tmp = _quoted(f"{marker}.tmp")
    keymap.write_text(
        f"command \"where\" printf '%s|%s|%s|%s' \"$AGT_SESSION_PWD\" \"$AGT_SESSION_HOST\" \"$AGT_PANE\" \"$PWD\" "
        f"> {tmp} && mv {tmp} {_quoted(marker)}\n"
    )
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = _new(ctl, cwd=os.fspath(primary))
    try:
        report = f"printf '\\033]7;file://localhost%s\\007' {_quoted(scratch)}; exec cat"
        assert_ok(ctl.request("session.scratch", sid, mode="on", command="sh -c " + shlex.quote(report)))
        ctl.wait_tree(lambda tree: find_session(tree, sid).get("scratchCwd") == os.fspath(scratch))
        assert assert_ok(ctl.request("keymap.run", sid, name="where")) == {"id": sid}
        pwd, host, pane, cwd = _written(marker).split("|")
        assert (pwd, host, pane) == (os.fspath(primary), "", "left")
        assert os.path.realpath(cwd) == os.path.realpath(primary)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("keymap.run", "keymap.reload")
def test_reload_reaches_every_window(ctl, keymap, adapter):
    lines = CommandLines.of(adapter)
    marker = ctl.instance.root / "run-second-window"
    wid = assert_ok(ctl.request("window.new", name="second"))["id"]
    try:
        sid = _new(ctl, window=wid)
        keymap.write_text(_marker_command(lines, "mark", marker))
        assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
        assert assert_ok(ctl.request("keymap.run", sid, name="mark", window=wid)) == {"id": sid}
        assert _written(marker) == f"{sid}|left|{wid}"
    finally:
        assert_ok(ctl.request("window.delete", wid))


@pytest.mark.covers("keymap.run")
@pytest.mark.parametrize(
    ("target", "args", "error"),
    [
        (None, {}, "keymap.run requires a command name"),
        (None, {"name": ""}, "keymap.run requires a command name"),
        (None, {"name": "nope"}, "no custom command named nope"),
        (None, {"name": " plain"}, "no custom command named  plain"),
        (UNKNOWN, {"name": "plain"}, f"no such session: {UNKNOWN}"),
    ],
)
def test_run_refusals(ctl, keymap, target, args, error):
    keymap.write_text('command "plain" true\n')
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    assert_error(ctl.request("keymap.run", target, **args), error)


# what a failing command writes to stderr: its message colored, then `tput sgr0` (`ESC ( B ESC [ m`), an XTGETTCAP
# DCS and a kitty image APC on the same line, and a last line with only another `tput sgr0`
FAILED_STDERR = (
    "warning: first\n\x1b[31mfatal: disk full\x1b(B\x1b[m\x1bP+q544e\x1b\\ \x1b_Gf=1;AAAA\x1b\\end\n\x1b(B\x1b[m"
)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("keymap.run", "field:tree.session.hud")
def test_a_failed_commands_panel_shows_its_last_line_without_escape_residue(ctl, keymap, adapter):
    # the panel's detail is the last line the command wrote to stderr that still has text once its escape sequences
    # are gone, with no "B" left by `tput sgr0` and no DCS or APC payload
    lines = CommandLines.of(adapter)
    written = ctl.instance.root / "failed-stderr.txt"
    written.write_bytes(FAILED_STDERR.encode())
    shown = f"type {lines.quote(written)} 1>&2 & exit 3" if lines.cmd else f"cat {lines.quote(written)} >&2; exit 3"
    keymap.write_text(f'command "fails" --error-hud {shown}\n')
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = _new(ctl)
    try:
        assert assert_ok(ctl.request("keymap.run", sid, name="fails")) == {"id": sid}

        def panel(tree):
            hud = find_session(tree, sid).get("hud")
            assert hud is not None, "no panel yet"
            return hud

        hud = panel(ctl.wait_tree(panel))
        assert (hud["message"], hud["detail"]) == ("fails: exit 3", "fatal: disk full end")
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("keymap.run", "field:tree.session.hud")
def test_a_failed_commands_panel_covers_the_session_when_its_pane_is_not_there(ctl, keymap):
    keymap.write_text('command "fails" --error-hud --error-pane right exit 3\n')
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    sid = _new(ctl)
    try:
        for split in (False, True):
            if split:
                assert_ok(ctl.request("session.hud.close", sid))
                assert_ok(ctl.request("session.split", sid, mode="on"))
                ctl.wait_mounted(sid, "right")
            assert_ok(ctl.request("keymap.run", sid, name="fails"))
            tree = ctl.wait_tree(lambda tree: find_session(tree, sid).get("hud"))
            hud = find_session(tree, sid)["hud"]
            assert (hud["message"], hud.get("pane")) == ("fails: exit 3", "right" if split else None)
    finally:
        ctl.request("session.close", sid)


# -- hooks


@pytest.fixture
def hooks(ctl):
    """Write the instance's `hooks.conf`; the file is removed and reloaded afterwards."""
    path = ctl.instance.state_dir / "config" / "hooks.conf"
    yield path
    path.unlink(missing_ok=True)
    assert assert_ok(ctl.request("hooks.reload")) == {"count": 0}
    # a hook still exiting stays listed, retired, and would be a second row in the next test's list
    wait_until(lambda: not any("runningPid" in hook for hook in _hooks(ctl)["hooks"]))


def _hooks(ctl):
    return assert_ok(ctl.request("hooks.list"))["hooks"]


@pytest.mark.covers("hooks.list", "hooks.reload", "field:result.hooks", "field:result.count")
def test_list_without_a_file_has_no_hooks(ctl, hooks):
    assert assert_ok(ctl.request("hooks.reload")) == {"count": 0}
    assert _hooks(ctl) == {"path": os.fspath(hooks), "diagnostics": [], "hooks": []}


@pytest.mark.covers("hooks.reload", "hooks.list", "field:result.hooks", "field:result.count")
def test_reload_reports_each_bad_line_and_keeps_the_good_ones(ctl, hooks):
    good = "echo created > /dev/null"
    hooks.write_text(
        "# conformance hooks\n"
        f"on session.created {good}\n"
        "on session.renamed true\n"
        "off status true\n"
        "on notify\n"
        f"on session.created   {good}  \n"
    )
    assert assert_ok(ctl.request("hooks.reload")) == {"count": 4}
    assert _hooks(ctl) == {
        "path": os.fspath(hooks),
        "diagnostics": [
            {"line": 3, "message": "unknown event kind 'session.renamed'"},
            {"line": 4, "message": "unknown verb 'off'"},
            {"line": 5, "message": "hook for 'notify' has no shell line"},
            {"line": 6, "message": f"hook 'on session.created {good}' is already defined; hook skipped"},
        ],
        "hooks": [{"kind": "session.created", "command": good, "line": 2, "pending": 0, "dropped": 0}],
    }


def _event_recorder(lines, kind, out):
    """A hook line saving its event's stdin and variables under `out`, in files named after the kind and session."""
    variables = ("AGT_EVENT_KIND", "AGT_SESSION_ID", "AGT_WINDOW_ID", "AGT_SOCKET")
    if lines.cmd:
        base = f"{out}\\{kind}-%AGT_SESSION_ID%"
        fields = "|".join(f"%{name}%" for name in variables)
        return (
            f'on {kind} more > "{base}.json.tmp" & >"{base}.env.tmp" <nul set /p "={fields}" &'
            f' move /y "{base}.json.tmp" "{base}.json" >nul & move /y "{base}.env.tmp" "{base}.env" >nul\n'
        )
    base = _quoted(out) + f"/{kind}-$AGT_SESSION_ID"
    fields = " ".join(f'"${name}"' for name in variables)
    return (
        f"on {kind} cat > {base}.json.tmp; printf '%s|%s|%s|%s' {fields} > {base}.env.tmp;"
        f" mv {base}.json.tmp {base}.json; mv {base}.env.tmp {base}.env\n"
    )


@pytest.mark.covers("hooks.reload", "event:session.created", "event:session.closed")
def test_hook_gets_its_event_on_stdin_and_in_its_environment(ctl, hooks, adapter):
    lines = CommandLines.of(adapter)
    out = ctl.instance.root / "hook-events"
    out.mkdir()
    hooks.write_text("".join(_event_recorder(lines, kind, out) for kind in ("session.created", "session.closed")))
    assert assert_ok(ctl.request("hooks.reload")) == {"count": 0}
    window = window_ids(ctl.request("window.list"))[0]
    cursor = ctl.events_baseline()
    sid = assert_ok(ctl.request("session.new"))["id"]
    created = ctl.wait_event(cursor, "session.created", {"session": sid})
    assert json.loads(_written(out / f"session.created-{sid}.json")) == created
    socket = os.fspath(ctl.instance.socket)
    assert _written(out / f"session.created-{sid}.env") == f"session.created|{sid}|{window}|{socket}"
    assert not (out / f"session.closed-{sid}.env").exists()

    assert_ok(ctl.request("session.close", sid))
    closed = ctl.wait_event(cursor, "session.closed", {"session": sid})
    assert json.loads(_written(out / f"session.closed-{sid}.json")) == closed
    assert _written(out / f"session.closed-{sid}.env") == f"session.closed|{sid}|{window}|{socket}"


@pytest.mark.covers("session.rename", "field:tree.session.name")
def test_a_hook_that_sends_a_request_and_exits_has_it_run(ctl, hooks, adapter):
    # A user's hook script that writes its request and exits without waiting for the answer.
    lines = CommandLines.of(adapter)
    script = ctl.instance.root / "rename-hook.py"
    script.write_text(
        "import json, os, sys\n"
        f"sys.path.insert(0, {os.fspath(Path(transport.__file__).parents[1])!r})\n"
        "from agterm_conformance import transport\n"
        "sys.stdin.read()\n"
        'request = {"cmd": "session.rename", "target": os.environ["AGT_SESSION_ID"], "args": {"name": "hooked"}}\n'
        'with transport.connect(os.environ["AGT_SOCKET"], 10) as connection:\n'
        '    connection.sendall(json.dumps(request).encode() + b"\\n")\n'
    )
    hooks.write_text(f"on session.created {lines.quote(sys.executable)} {lines.quote(script)}\n")
    assert assert_ok(ctl.request("hooks.reload")) == {"count": 0}
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("name") == "hooked")
    assert_ok(ctl.request("version"))
    assert_ok(ctl.request("session.close", sid))


class _Gate:
    """What a gated hook waits on: a FIFO it reads a line from, or for `cmd`, which has no FIFO, a file it waits to
    find, polling every second, and deletes as it passes."""

    def __init__(self, lines, path):
        self.lines, self.path = lines, path
        if not lines.cmd:
            os.mkfifo(path)

    def command(self):
        """The hook's line: read stdin to its end, then wait at the gate."""
        if self.lines.cmd:
            gate = self.lines.quote(self.path)
            return (
                f"more > nul & for /l %i in (0,0,1) do @if exist {gate} (del {gate} & exit) else ping -n 2 127.0.0.1"
                " > nul"
            )
        return f"cat > /dev/null; read gate < {_quoted(self.path)}"

    def release(self):
        """Let one blocked hook run past the gate; False while nothing waits on it (for `cmd`: while the last opening
        is still untaken)."""
        if self.lines.cmd:
            if self.path.exists():
                return False
            self.path.touch()
            return True
        try:
            descriptor = os.open(self.path, os.O_WRONLY | os.O_NONBLOCK)
        except OSError:
            return False
        try:
            os.write(descriptor, b"go\n")
        finally:
            os.close(descriptor)
        return True

    def remove(self):
        self.path.unlink(missing_ok=True)


@pytest.mark.covers("hooks.list", "hooks.reload", "field:result.hooks")
def test_a_running_hook_queues_its_events_and_survives_its_removal(ctl, hooks, adapter):
    gate = _Gate(CommandLines.of(adapter), ctl.instance.root / "hook-gate")
    command = gate.command()
    hooks.write_text(f"on session.created {command}\n")
    assert assert_ok(ctl.request("hooks.reload")) == {"count": 0}
    sessions = []

    def row(**expected):
        def accept(response):
            (entry,) = assert_ok(response)["hooks"]["hooks"]
            for key, value in expected.items():
                assert entry.get(key) == value, entry
            return True

        accept.__qualname__ = f"the hook row reading {expected}"
        (entry,) = ctl.wait_response("hooks.list", None, accept).result["hooks"]["hooks"]
        return entry

    try:
        sessions.append(assert_ok(ctl.request("session.new"))["id"])
        running = wait_until(lambda: _hooks(ctl)["hooks"][0].get("runningPid"))
        entry = row(runningPid=running, pending=0)
        assert entry["elapsedSeconds"] >= 0
        assert_absent(entry, "retired", "lastFailure")

        sessions.append(assert_ok(ctl.request("session.new"))["id"])
        row(runningPid=running, pending=1)
        assert assert_ok(ctl.request("hooks.reload")) == {"count": 0}
        row(runningPid=running, pending=1)

        hooks.write_text("# no hooks\n")
        assert assert_ok(ctl.request("hooks.reload")) == {"count": 0}
        entry = row(runningPid=running, pending=0, retired=True)
        assert_subset(
            entry,
            {"kind": "session.created", "command": command, "line": 1, "elapsedSeconds": ANY, "dropped": 0},
        )
        assert_absent(entry, "lastFailure")
        wait_until(gate.release)
        ctl.wait_response("hooks.list", None, lambda response: assert_ok(response)["hooks"]["hooks"] == [])
    finally:
        # A gated child is detached from the app and would outlive it: retire the hook, then open the gate until
        # nothing runs.
        hooks.write_text("# no hooks\n")
        ctl.request("hooks.reload")
        wait_until(lambda: not gate.release() and not any("runningPid" in hook for hook in _hooks(ctl)["hooks"]))
        gate.remove()
        for sid in sessions:
            ctl.request("session.close", sid)


@pytest.mark.covers("hooks.reload", "hooks.list")
@pytest.mark.parametrize("cmd", ["hooks.reload", "hooks.list"])
@pytest.mark.parametrize(("target", "args"), [("active", {}), (UNKNOWN, {}), (None, {"window": UNKNOWN})])
def test_hooks_take_no_target_or_window(ctl, cmd, target, args):
    assert_error(ctl.request(cmd, target, **args), f"{cmd} takes no target or --window")
