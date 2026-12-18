"""When `keymap.conf` takes effect (read at launch, and after an edit only once `keymap.reload` runs), and how the
escapes and inline comments of its lines reach the shell. Each test runs its own instance; the file is the instance's
`<state>/config/keymap.conf`, and every custom command only writes a file in the instance root, by absolute path, in
the build's command-line dialect (`agterm_conformance.command_line`)."""

import pytest
from agterm_conformance.command_line import CommandLines, read_written
from agterm_conformance.match import assert_error, assert_ok
from agterm_conformance.wait import wait_until


def _keymap(ctl):
    return ctl.instance.state_dir / "config" / "keymap.conf"


def _command(lines, name, marker):
    """A `command` line that writes the session it ran for into `marker`."""
    return f'command "{name}" {lines.write(marker, lines.var("AGT_SESSION_ID"))}\n'


def _commands(ctl):
    return [command["name"] for command in assert_ok(ctl.request("keymap.list"))["keymap"]["commands"]]


def _ran(ctl, name, marker):
    sid = assert_ok(ctl.request("tree"))["tree"]["workspaces"][0]["sessions"][0]["id"]
    assert assert_ok(ctl.request("keymap.run", sid, name=name)) == {"id": sid}
    assert wait_until(lambda: marker.exists() and read_written(marker)) == sid


@pytest.mark.covers("behavior:keymap.loaded-at-launch")
def test_keymap_file_is_read_at_launch(launch, adapter):
    lines = CommandLines.of(adapter, "the custom commands")
    ctl = launch()
    marker = ctl.instance.root / "launch-marker"
    _keymap(ctl).write_text(_command(lines, "from-launch", marker))
    ctl = launch.relaunch(ctl)
    assert _commands(ctl) == ["from-launch"]
    _ran(ctl, "from-launch", marker)


@pytest.mark.covers("behavior:keymap.edit-needs-reload")
def test_an_edit_takes_effect_only_on_reload(launch, adapter):
    lines = CommandLines.of(adapter, "the custom commands")
    ctl = launch()
    first, second = ctl.instance.root / "first-marker", ctl.instance.root / "second-marker"
    _keymap(ctl).write_text(_command(lines, "first", first))
    assert_ok(ctl.request("keymap.reload"))
    assert _commands(ctl) == ["first"]

    _keymap(ctl).write_text(_command(lines, "second", second))
    assert _commands(ctl) == ["first"]
    assert_error(ctl.request("keymap.run", name="second"), "no custom command named second")
    _ran(ctl, "first", first)

    assert_ok(ctl.request("keymap.reload"))
    assert _commands(ctl) == ["second"]
    assert_error(ctl.request("keymap.run", name="first"), "no custom command named first")
    _ran(ctl, "second", second)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("keymap.run", "keymap.list")
def test_an_escaped_hash_stays_in_the_line_and_the_last_hash_starts_the_comment(launch, adapter):
    """Outside single quotes a backslash escapes the next character, so `\\ #42` is text; the ` # note` after it is the
    comment. `sh` reads the escaped space as a space; `cmd.exe` keeps the backslash."""
    lines = CommandLines.of(adapter, "the custom commands")
    ctl = launch()
    marker = ctl.instance.root / "ticket-marker"
    escaped = "ticket\\ #42"
    _keymap(ctl).write_text(
        f'command "ticket" {lines.write(marker, escaped)} # note\n'
        "open *.md mdview ticket\\ #42 # note\n"
    )
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    openers = assert_ok(ctl.request("keymap.list"))["keymap"]["openers"]
    assert [(o["selectors"], o["command"]) for o in openers] == [(["*.md"], "mdview ticket\\ #42")]

    assert assert_ok(ctl.request("keymap.run", name="ticket"))
    expected = escaped if lines.cmd else "ticket #42"
    assert wait_until(lambda: marker.exists() and read_written(marker)) == expected


@pytest.mark.since("0.46.0")
@pytest.mark.covers("keymap.run")
@pytest.mark.requires("posix-command-line", reason="cmd.exe has no backslash escape for a double quote")
def test_an_escaped_quote_keeps_the_hash_inside_the_double_quotes(launch, adapter):
    lines = CommandLines.of(adapter, "the custom commands")
    ctl = launch()
    marker = ctl.instance.root / "quote-marker"
    tmp = lines.quote(f"{marker}.tmp")
    _keymap(ctl).write_text(
        f'command "commit" printf %s "Fix \\"Open #42\\"" > {tmp} && mv {tmp} {lines.quote(marker)} # note\n'
    )
    assert assert_ok(ctl.request("keymap.reload")) == {"count": 0}
    assert assert_ok(ctl.request("keymap.run", name="commit"))
    assert wait_until(lambda: marker.exists() and read_written(marker)) == 'Fix "Open #42"'
