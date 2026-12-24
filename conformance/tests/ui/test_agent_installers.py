"""The installers as a user starts them: the welcome window's Install and the three items of the Help menu.

Settings has no installer, and the app has no uninstall, as upstream. Each case presses the control, reads the alert,
then reads the files in the private home of the instance. The files of the user are there before the press."""

import json
import os
import stat
import sys
import tomllib
from pathlib import Path

import pytest
from agterm_conformance.match import session_ids
from agterm_conformance.wait import wait_until

pytestmark = pytest.mark.requires("agent-chat", reason="a Rust-only extension: the build's own installers")

WINDOWS = sys.platform == "win32"
# An install starts a login shell, and on Windows `cmd.exe`, before it writes.
INSTALL_TIMEOUT = 60.0

SKILL_DONE = "Agent Skill Installed"
HOOKS_DONE = "Agent Status Hooks Installed"
HOOKS_WARNING = "Agent Status Hooks Installed — with a warning"
CLI_DONE = "Command Line Tool Installed"
FAILED = "Install Failed"
CHOOSER = "Choose OpenCode Version"

SKILL_ITEM = "Install Agent Skill…"
HOOKS_ITEM = "Install Agent Status Hooks…"
CLI_ITEM = "Install Command Line Tool…"

PACKAGE = ".config/ngterm/agent-status"
CLAUDE = ".claude/settings.json"
CODEX = ".codex/config.toml"
AGY = ".gemini/config/hooks.json"
COPILOT = ".copilot/hooks/ngterm-status.json"
PI = ".pi/agent/extensions/ngterm-status.ts"
OMP = ".omp/agent/extensions/ngterm-status.ts"
OPENCODE_V1 = ".config/opencode/plugins/ngterm-status.js"
OPENCODE_V2 = ".config/opencode/plugins/ngterm-v2/tui.js"
SKILLS = (".claude/skills/ngterm", ".codex/skills/ngterm", ".pi/agent/skills/ngterm", ".omp/agent/skills/ngterm")
SKILL_MARKER = "<!-- ngterm-skill -->"
RC_FILES = (".zshrc", ".bashrc", ".config/fish/config.fish")
# What the installers write in. The app's own state and caches, which change by themselves, are elsewhere.
INSTALL_ROOTS = (".claude", ".codex", ".gemini", ".copilot", ".pi", ".omp", ".config/opencode", PACKAGE, *RC_FILES)

USER_CLAUDE_HOOK = {"hooks": [{"type": "command", "command": "echo mine"}], "matcher": "Bash"}
USER_CLAUDE = {"model": "opus", "note": "příliš", "hooks": {"Stop": [USER_CLAUDE_HOOK], "PreCompact": []}}
USER_AGY = {"user-hook": {"Stop": [{"type": "command", "command": "echo mine"}]}}
USER_FILES = {
    CLAUDE: json.dumps(USER_CLAUDE),
    CODEX: '# my note\nmodel = "mine"  # inline\n\n[tui]\ntheme = "dark"  # last\n',
    AGY: json.dumps(USER_AGY),
    ".copilot/config.json": '{"theme": "dark"}',
    ".copilot/hooks/mine.json": '{"version": 1, "hooks": {}}',
    ".pi/agent/extensions/mine.ts": "export default () => {} // mine\n",
    ".omp/agent/extensions/mine.ts": "export default () => {} // mine\n",
    ".config/opencode/opencode.json": '{"theme": "mine"}',
    ".config/opencode/plugins/mine.js": "export const mine = 1\n",
    ".claude/skills/mine/SKILL.md": "---\nname: mine\n---\n",
    ".zshrc": "# my zsh\nexport MINE=1",
    ".bashrc": "PS1='$ '\n# my bash\n",
    ".config/fish/config.fish": "# my fish\n",
}
# The files that an install extends. Each other file of the user stays byte for byte.
MERGED = (CLAUDE, CODEX, AGY, *RC_FILES)


def _write(home, files):
    for relative, text in files.items():
        path = home / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text if isinstance(text, bytes) else text.encode())


def _read(home, relative):
    return (home / relative).read_bytes().decode()


def _snapshot(home):
    """Each file that an installer can write or must keep, with its bytes."""
    files = {}
    for root in INSTALL_ROOTS:
        base = home / root
        for path in [base] if base.is_file() else sorted(base.rglob("*")):
            if path.is_file():
                files[path.relative_to(home).as_posix()] = path.read_bytes()
    return files


def _alert(ui, heading):
    """The text of the alert `heading`, when it is on the screen."""
    ui.find("alert-heading", name=heading, timeout=INSTALL_TIMEOUT)
    return ui.text("alert-body")


def _dismiss(ui, heading, *keys):
    """Answers the alert `heading` with `keys` (Return: its default button) and waits until it is gone."""
    ui.press(*(keys or ("return",)))
    wait_until(lambda: all(shown.name != heading for shown in ui.all("alert-heading")), timeout=ui.timeout)


def _install(ui, item, heading):
    """Runs the Help item, reads the alert that reports its result, and closes it."""
    ui.menu("Help", item)
    text = _alert(ui, heading)
    _dismiss(ui, heading)
    return text


def _says(text, *lines):
    for line in lines:
        assert line in text, f"{line!r} is not in:\n{text}"


@pytest.fixture
def opencode_v2(tmp_path):
    """A directory with an `opencode` of version 2, and a `claude` that takes the interrupt hook."""
    tools = tmp_path / "tools"
    tools.mkdir()
    for name, version in (("opencode", "2.0.0"), ("claude", "2.1.335")):
        if WINDOWS:
            (tools / f"{name}.cmd").write_bytes(f"@echo off\r\necho {version}\r\n".encode())
        else:
            (tools / name).write_text(f"#!/bin/sh\necho {version}\n")
            (tools / name).chmod(0o755)
    return tools


def _commands(groups):
    return [hook["command"] for group in groups for hook in group.get("hooks", [group])]


def _assert_hooks_merged(home):
    settings = json.loads(_read(home, CLAUDE))
    assert {key: value for key, value in settings.items() if key != "hooks"} == {
        key: value for key, value in USER_CLAUDE.items() if key != "hooks"
    }
    assert settings["hooks"]["Stop"][0] == USER_CLAUDE_HOOK, settings["hooks"]["Stop"]
    assert settings["hooks"]["PreCompact"] == []
    for event in ("UserPromptSubmit", "PostToolUse", "Stop", "Interrupt", "PermissionRequest", "Notification",
                  "SessionEnd"):
        ours = [command for command in _commands(settings["hooks"][event]) if "ngterm-claude-status." in command]
        assert len(ours) == 1, (event, settings["hooks"][event])

    codex = _read(home, CODEX)
    assert codex.startswith(USER_FILES[CODEX]), codex
    parsed = tomllib.loads(codex)
    assert (parsed["model"], parsed["tui"]) == ("mine", {"theme": "dark"})
    assert len(parsed["hooks"]) == 7, parsed["hooks"]

    agy = json.loads(_read(home, AGY))
    assert agy.pop("ngterm-status"), agy
    assert agy == USER_AGY
    assert json.loads(_read(home, COPILOT))["hooks"]

    for relative in (CLAUDE, CODEX, AGY):
        assert _read(home, f"{relative}.bak") == USER_FILES[relative]
    for relative in RC_FILES:
        text = _read(home, relative)
        script = "integration.fish" if relative.endswith(".fish") else "integration.sh"
        assert text.startswith(USER_FILES[relative]) and text.count(f"/shell/{script}'") == 1, text
    for relative, source in ((PI, "pi/ngterm-status.ts"), (OMP, "omp/ngterm-status.ts"),
                             (OPENCODE_V2, "opencode/ngterm-v2/tui.js")):
        assert _read(home, relative) == _read(home, f"{PACKAGE}/{source}"), relative


def _assert_the_rest_is_the_users(home):
    for relative, text in USER_FILES.items():
        if relative not in MERGED:
            assert _read(home, relative) == text, relative


@pytest.mark.covers("ui:welcome-install", "ui:alert-heading", "ui:alert-body")
def test_the_welcomes_install_merges_into_each_agent_and_a_second_install_changes_nothing(
    launch, ui_for, opencode_v2
):
    # The dialog holds the socket: the press comes before the launch serves.
    ctl = launch(first_run=True, path_prefix=[opencode_v2])
    home = ctl.instance.home
    _write(home, USER_FILES)
    ui = ui_for(ctl)
    ui.click("welcome-install")

    _says(_alert(ui, SKILL_DONE), "• Claude Code: ", "• Codex: ", "• Pi: ", "• Oh My Pi: ")
    assert not (home / PACKAGE).exists(), "the hooks wait for the first alert"
    _dismiss(ui, SKILL_DONE)
    _says(
        _alert(ui, HOOKS_DONE),
        "Claude Code hooks merged into ~/.claude/settings.json.",
        "Codex lifecycle hooks merged into ~/.codex/config.toml",
        "Pi lifecycle extension installed to ~/.pi/agent/extensions/ngterm-status.ts.",
        "OMP lifecycle extension installed to ~/.omp/agent/extensions/ngterm-status.ts.",
        "agy hooks merged into ~/.gemini/config/hooks.json.",
        "Copilot CLI hooks installed to ~/.copilot/hooks/ngterm-status.json.",
        "OpenCode v2 status plugin installed to ",
    )
    _dismiss(ui, HOOKS_DONE)
    ctl = launch.serving(ctl)
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")

    _assert_hooks_merged(home)
    _assert_the_rest_is_the_users(home)
    for skill in SKILLS:
        assert SKILL_MARKER in _read(home, f"{skill}/SKILL.md"), skill

    installed = _snapshot(home)
    _says(_install(ui, SKILL_ITEM, SKILL_DONE), "• Claude Code: ", "• Codex: ", "• Pi: ", "• Oh My Pi: ")
    _says(
        _install(ui, HOOKS_ITEM, HOOKS_DONE),
        "Codex lifecycle hooks are already present in ~/.codex/config.toml.",
        "Pi lifecycle extension is already current",
        "OMP lifecycle extension is already current",
        "agy hooks are already present",
        "Copilot CLI hooks are already present",
        "OpenCode v2 status plugin is already current",
    )
    assert _snapshot(home) == installed


@pytest.mark.covers("ui:welcome-install", "ui:welcome-skill-checkbox", "ui:welcome-hooks-checkbox")
@pytest.mark.parametrize("picked", ["skill", "hooks"])
def test_the_welcome_installs_only_what_stays_checked(launch, ui_for, picked):
    ctl = launch(first_run=True)
    home = ctl.instance.home
    ui = ui_for(ctl)
    other = {"skill": "welcome-hooks-checkbox", "hooks": "welcome-skill-checkbox"}[picked]
    ui.click(other)
    ui.find(other, role="checkbox", value=0)
    ui.click("welcome-install")
    heading = {"skill": SKILL_DONE, "hooks": HOOKS_DONE}[picked]
    _alert(ui, heading)
    _dismiss(ui, heading)
    # It serves only when no other dialog holds it.
    ctl = launch.serving(ctl)
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    ui.absent("alert-heading")
    assert (home / SKILLS[0] / "SKILL.md").is_file() == (picked == "skill")
    assert (home / CLAUDE).is_file() == (picked == "hooks")
    assert (home / PACKAGE).is_dir() == (picked == "hooks")


# Not a skipif marker, here and below: `--must-pass agent-chat` excuses only a skip for a capability the build lacks.
@pytest.mark.requires(
    "posix-command-line", reason="Windows puts the folder of the tool on the PATH and links nothing"
)
def test_help_links_the_command_line_tool_once_and_keeps_a_file_of_the_user(adapter, launch, ui_for):
    ctl = launch()
    ui = ui_for(ctl)
    link = ctl.instance.home / ".local/bin/ngtermctl"
    linked = f"ngtermctl was linked into {link}."
    tool = Path(os.path.realpath(adapter.bin)).with_name("ngtermctl")
    for _ in range(2):
        text = _install(ui, CLI_ITEM, CLI_DONE)
        _says(text, linked, f"{link.parent} is not on your PATH yet")
        assert link.readlink() == tool, "a link to the tool beside the app"
    link.unlink()
    link.symlink_to("/an/old/build/ngtermctl")
    _says(_install(ui, CLI_ITEM, CLI_DONE), linked)
    assert link.readlink() == tool, "the link of an earlier build is replaced"

    link.unlink()
    link.write_text("mine\n")
    text = _install(ui, CLI_ITEM, FAILED)
    assert text == (
        f"{link} exists and is not a link ngterm made, so ngterm left it untouched. Remove it and run this again."
    )
    assert link.read_text() == "mine\n"


@pytest.mark.requires("cmd-command-line", reason="the user PATH of Windows")
def test_help_leaves_the_user_path_when_the_folder_of_the_tool_is_on_it(adapter, launch, ui_for):
    """The folder is on the PATH of the app, so the install must not write the account's own `PATH` value. The write
    itself has no private place to go: `ngterm-app` tests it on a registry key of its own."""
    ctl = launch(path_prefix=[Path(adapter.ctl_path).parent])
    before = _user_path()
    try:
        _says(_install(ui_for(ctl), CLI_ITEM, CLI_DONE), "is already on your PATH")
        assert _user_path() == before
    finally:
        _restore_user_path(before)


def _user_path():
    import winreg

    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment") as key:
        try:
            return winreg.QueryValueEx(key, "Path")
        except FileNotFoundError:
            return None


def _restore_user_path(value):
    import winreg

    if _user_path() == value:
        return
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment", 0, winreg.KEY_WRITE) as key:
        if value is None:
            winreg.DeleteValue(key, "Path")
        else:
            winreg.SetValueEx(key, "Path", 0, value[1], value[0])


def test_broken_files_and_files_of_the_user_stay_with_a_warning(launch, ui_for, opencode_v2):
    ctl = launch(path_prefix=[opencode_v2])
    home = ctl.instance.home
    mine = "export default () => {} // mine\n"
    kept = {
        CLAUDE: '{"model": "opus", // a comment\n',
        CODEX: 'model = "mine" # my note\n[broken\n',
        AGY: '{"user-hook": {',
        COPILOT: '{"version": 1,',
        PI: mine,
        OMP: mine,
        OPENCODE_V2: mine,
        ".zshrc": b"# \xff\xfe mine\n",
        ".claude/skills/ngterm/SKILL.md": "---\nname: ngterm\n---\nmine\n",
    }
    _write(home, kept)
    before = _snapshot(home)
    ui = ui_for(ctl)

    _says(
        _install(ui, SKILL_ITEM, SKILL_DONE),
        "Skipped:\n  • Claude Code: a different 'ngterm' skill is already there — left untouched",
        "• Codex: ",
    )
    ui.menu("Help", HOOKS_ITEM)
    text = _alert(ui, HOOKS_WARNING)
    assert "button name='Open Docs'" in ui.tree_dump(), "the docs show the Codex block to add by hand"
    _dismiss(ui, HOOKS_WARNING)
    _says(
        text,
        "Your ~/.claude/settings.json couldn't be safely read or merged, so the Claude Code hooks were NOT added",
        "Your ~/.codex/config.toml isn't valid TOML, so ngterm left it untouched.",
        "Your ~/.gemini/config/hooks.json isn't valid JSON, so ngterm left it untouched.",
        "Your ~/.copilot/hooks/ngterm-status.json isn't valid JSON, so ngterm left it untouched.",
        "~/.pi/agent/extensions/ngterm-status.ts is user-owned, so ngterm left it untouched.",
        "~/.omp/agent/extensions/ngterm-status.ts is user-owned, so ngterm left it untouched.",
        "is user-owned, so the OpenCode v2 plugin was left untouched.",
        f"Except {home / '.zshrc'}: it couldn't be read",
    )
    after = _snapshot(home)
    assert {relative: after.get(relative) for relative in kept} == {relative: before[relative] for relative in kept}
    assert not [relative for relative in after if relative.endswith(".bak")]

    own_hooks = '# mine\n[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = "command"\ncommand = "echo"\n'
    _write(home, {CODEX: own_hooks})
    _says(_install(ui, HOOKS_ITEM, HOOKS_WARNING), "Your ~/.codex/config.toml already defines its own hooks")
    assert _read(home, CODEX) == own_hooks


def test_read_only_files_stay_as_they_were_and_the_alert_names_them(launch, ui_for):
    ctl = launch()
    home = ctl.instance.home
    ui = ui_for(ctl)
    _write(home, {relative: USER_FILES[relative] for relative in (CLAUDE, CODEX, AGY, ".zshrc")})
    locked = [home / relative for relative in (CLAUDE, CODEX, AGY, ".zshrc")]
    try:
        for path in locked:
            path.chmod(stat.S_IREAD)
        # A failed write of Claude Code's or Codex's config stops the install, as upstream's does; the refusal of a
        # read-only file is ngterm's own. The next one gets its turn when the user makes the file writable.
        for relative in (CLAUDE, CODEX):
            path = home / relative
            assert _install(ui, HOOKS_ITEM, FAILED) == f"Could not write {path}: the file is read-only"
            assert _read(home, relative) == USER_FILES[relative]
            assert not (home / f"{relative}.bak").exists()
            path.chmod(stat.S_IREAD | stat.S_IWRITE)
        _says(
            _install(ui, HOOKS_ITEM, HOOKS_WARNING),
            "Codex lifecycle hooks merged into ~/.codex/config.toml",
            "agy hooks couldn't be written to ~/.gemini/config/hooks.json",
            f"Except {home / '.zshrc'}: it couldn't be read or is read-only, so ngterm left it untouched",
        )
        for relative in (AGY, ".zshrc"):
            assert _read(home, relative) == USER_FILES[relative]
            assert not (home / f"{relative}.bak").exists()
    finally:
        for path in locked:
            path.chmod(stat.S_IREAD | stat.S_IWRITE)


def test_the_opencode_choice_installs_that_version_and_v2_replaces_v1(launch, ui_for):
    # No `opencode` on the PATH: the app cannot tell the version, so it asks.
    ctl = launch()
    home = ctl.instance.home
    mine = {relative: text for relative, text in USER_FILES.items() if relative.startswith(".config/opencode/")}
    _write(home, mine)
    ui = ui_for(ctl)

    def choose(*keys):
        ui.menu("Help", HOOKS_ITEM)
        _says(_alert(ui, CHOOSER), "Could not determine the OpenCode version in your login shell")
        _dismiss(ui, CHOOSER, *keys)
        text = _alert(ui, HOOKS_DONE)
        _dismiss(ui, HOOKS_DONE)
        return text

    # The focus starts on Skip OpenCode, the default; v1 and v2 come after it.
    _says(choose("tab", "space"), "OpenCode v1 status plugin installed to ")
    assert _read(home, OPENCODE_V1) == _read(home, f"{PACKAGE}/opencode/ngterm-status.js")
    assert not (home / OPENCODE_V2).exists()

    _says(choose("tab", "tab", "space"), "OpenCode v2 status plugin installed to ")
    assert _read(home, OPENCODE_V2) == _read(home, f"{PACKAGE}/opencode/ngterm-v2/tui.js")
    assert not (home / OPENCODE_V1).exists(), "OpenCode 2 loads both"
    for relative, text in mine.items():
        assert _read(home, relative) == text
