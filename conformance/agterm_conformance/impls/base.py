"""Implementation adapter contract: isolated launch, socket wait, own-pid stop, leftover-process check.

Safety is an allowlist: instance paths live under a fresh `mkdtemp` root. Guards run before spawning
and again after helper startup. Linux UI instances additionally use a run-owned accessibility bus
and their own Xvfb display, pinned by X11Context.check.

On Windows (the Rust build only) the control socket's path names a named pipe (`agterm_conformance.transport`), the
instance's local and roaming application data move under the root with its home, its panes run a POSIX `sh`
(`posix_shell`), the quit is the session's end sent to the app's hidden window (`winproc.ask_to_end`) and the app's
process tree is reaped by pid at the stop (`reap_process_tree`).
"""

from __future__ import annotations

import contextlib
import functools
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import uuid
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import TYPE_CHECKING, Any, ClassVar, NoReturn

from agterm_conformance import adopted_process, clock, llvm_profiles, winproc
from agterm_conformance.adopted_process import AdoptedProcess
from agterm_conformance.client import (
    Client,
    ClientError,
    ClientTimeout,
    ConnectFailed,
    NoResponse,
    Response,
    check_under_root,
)
from agterm_conformance.plugin import RUST_PREFIX, SCRUB_PREFIXES, UPSTREAM_PREFIX
from agterm_conformance.vocabulary import LIVE, Vocabulary

if TYPE_CHECKING:
    from agterm_conformance.releases_api import ReleaseFeed
    from agterm_conformance.web_engine_fixture import WebEngine

if sys.platform != "win32":
    import pwd

WINDOWS = sys.platform == "win32"
if WINDOWS:
    winproc.quiet_error_mode()

# Upstream refuses to bind at `path.utf8.count >= 104` (Darwin's sun_path, mirrored on Linux).
SOCKET_PATH_CAP = 104
# `/tmp`, not `$TMPDIR`: a macOS runner's `/var/folders/...` temp dir eats most of the socket cap.
# `CONFORMANCE_TMP` (not `AGTERM_`- or `NGTERM_`-prefixed, which the plugin scrubs) gives run-linux.sh its own
# parent.
# Windows has no `/tmp`: its temporary directory there, its long name (a runner's `%TEMP%` is `C:\Users\RUNNER~1\...`),
# the one a shell's or the app's working directory reports.
TEMP_PARENT = os.environ.get("CONFORMANCE_TMP") or (tempfile.gettempdir() if WINDOWS else "/tmp")
if WINDOWS:
    TEMP_PARENT = os.path.realpath(TEMP_PARENT)
_SYSTEM_ROOT = os.environ.get("SystemRoot") or r"C:\Windows"
# Windows: the system directories alone, so the app's login shell is the inbox Windows PowerShell
# (crates/ngterm-session/src/launch/windows_shell.rs), never a PowerShell 7 the machine's PATH carries.
MINIMAL_PATH = (
    f"{_SYSTEM_ROOT}\\System32;{_SYSTEM_ROOT};{_SYSTEM_ROOT}\\System32\\Wbem" if WINDOWS else "/usr/bin:/bin"
)
# Windows has no /bin/sh: the panes run Git for Windows' `sh.exe` (`posix_shell`), named by this variable, else found
# beside the `git` on PATH or in Git's default install directory.
POSIX_SHELL_VARIABLE = "CONFORMANCE_POSIX_SHELL"
GIT_SHELL_DEFAULT = r"C:\Program Files\Git\bin\sh.exe"
# The Windows instance's application data, under its home as a profile keeps them; the Rust build's live-session
# namespace is derived from the local one (`ngterm_core::live::windows_socket_directory`).
WINDOWS_APP_DATA = {"LOCALAPPDATA": "AppData/Local", "APPDATA": "AppData/Roaming"}
# The startup variables a Live pane's shell integration hands on to the login shell (zsh's ZDOTDIR, bash's ENV and
# HISTFILE), which would point the pane at the user's real startup and history files.
SHELL_STARTUP_VARIABLES = ("ZDOTDIR", "GHOSTTY_ZSH_ZDOTDIR", "ENV", "BASH_ENV", "GHOSTTY_BASH_ENV", "HISTFILE")
# Where a coding agent keeps its configuration when one of these names it: an inherited one points at the user's own,
# which the app's installers write (`CODEX_HOME`, `COPILOT_HOME`, `OPENCODE_CONFIG_DIR`). Without them each is under HOME.
AGENT_HOME_VARIABLES = ("CLAUDE_CONFIG_DIR", "CODEX_HOME", "COPILOT_HOME", "OPENCODE_CONFIG_DIR")
# Tells a hook that it runs in a background job of Claude Code: `ngtermctl agent-question` then asks nothing.
AGENT_JOB_VARIABLE = "CLAUDE_JOB_DIR"
DEFAULT_APP_ID = "com.nickalie.ngterm"
# Upstream's macOS session host, which the Swift reference's vocabulary counts among its leftovers.
SESSION_HOST = "agterm-session-host"
# What a session server leaves in its namespace directory once it stopped: the lock file it held (kept on purpose,
# crates/ngterm-session/src/endpoint/unix.rs) and, should it have stopped unclean, its socket.
SERVER_NAMESPACE_FILES = frozenset({"server.lock", "server.sock"})
# With SHELL=/bin/sh this is belt and braces on Linux; on macOS only this one gives the pane /bin/sh
# (conformance/docs/spike-macos.md).
GHOSTTY_SHELL_CONFIG = "command = /bin/sh\n"
# A macOS pane runs a login /bin/sh, which reads this after /etc/profile: that prompt carries the host name, long
# enough on a CI runner that a split pane wraps the typed line and the redraw mangles it. Git for Windows' sh is an
# interactive bash that is no login shell: it reads `~/.bashrc` after Git's own `/etc/bash.bashrc`, whose two-line
# prompt (user, host, MSYSTEM, the directory, the title) this replaces.
SHELL_PROFILE = "PS1='$ '\n"
SHELL_RC = ".bashrc" if WINDOWS else None
# A selection (`session.selectall`) would otherwise land in the desktop's own primary selection, and an OSC 52 write
# (`agtermctl clipboard set` in a Live pane) in the desktop clipboard the user's session shares.
GHOSTTY_ISOLATION_CONFIG = "copy-on-select = false\nclipboard-write = deny\n"
# The private `XDG_RUNTIME_DIR` under the root: the instance's weston and bus sockets live there, and nothing the app
# writes into its runtime dir lands beside the live app's own files.
RUNTIME_DIR_NAME = "run"
# Every URI or file the instance hands the desktop (`session.reveal`, a clicked link, a page's browser hand-off) goes to
# `true`: the system defaults resolve through XDG_DATA_DIRS, which the isolated XDG_DATA_HOME does not replace, and
# opened real windows on the user's desktop. Show in Files (`session.overlay.navigate` finder) asks the session
# bus's FileManager1 instead, which no mimeapps entry reaches: no test may drive it under the `session` display.
NOOP_DESKTOP_ID = "agterm-conformance-noop.desktop"
NOOP_MIME_TYPES = (
    "inode/directory",
    "x-scheme-handler/http",
    "x-scheme-handler/https",
    "x-scheme-handler/file",
    "text/html",
    "text/plain",
    "application/octet-stream",
)
# Linux instances use a private headless weston, or Xvfb for the UI layer, plus their own session bus.
# No window or notification reaches the user's desktop; `session` remains available outside UI tests only.
DISPLAY_MODE_VARIABLE = "CONFORMANCE_LINUX_DISPLAY"
DISPLAY_MODES = ("headless", "session")
WESTON_SOCKET = "wayland-0"
# weston's GL renderer, on the Mesa vendor below.
WESTON_RENDERER = "gl"
# weston runs on glvnd's Mesa vendor where one is installed, and its clients follow it onto that device, never onto
# another vendor's EGL.
GLVND_VENDOR_DIRS = ("/usr/share/glvnd/egl_vendor.d", "/etc/glvnd/egl_vendor.d")
EGL_VENDOR_VARIABLE = "__EGL_VENDOR_LIBRARY_FILENAMES"
# The Rust build's GPUI frontend renders through wgpu on Vulkan, with GL beside it, and in this harness on
# Mesa's lavapipe and llvmpipe only, never on the machine's GPU driver: the Vulkan loader gets lavapipe's ICD manifest
# as its one driver (run-linux.sh resolves it through scripts/fetch-lavapipe.sh into this variable, which is not
# AGTERM_- or NGTERM_-prefixed so the plugin keeps it), GL is forced onto llvmpipe, and every inherited loader or
# driver selection is dropped. No lavapipe fails the launch; there is no fallback.
LAVAPIPE_ICD_VARIABLE = "CONFORMANCE_LAVAPIPE_ICD"
LAVAPIPE_LIBRARY_PREFIX = "libvulkan_lvp"
# Inherited selections that would steer the loader, GL or wgpu onto another device or add layers to the process.
GPU_SELECTION_PREFIXES = ("VK_", "WGPU_", "__NV_", "__GLX_", "DRI_PRIME", "MESA_VK_DEVICE_SELECT", "MESA_LOADER_")
# GPUI panics on a Wayland compositor without a `wl_seat`, which headless weston offers only with this flag.
FAKE_SEAT_ARG = "--fake-seat"
WESTON_SIZE = (1920, 1080)
# No idle lock, no panel, and no `weston-keyboard` input-method client: the desktop shell's own helper is its only one.
WESTON_CONFIG = "[core]\nidle-time=0\n\n[shell]\npanel-position=none\nlocking=false\n\n[input-method]\npath=\n"
DBUS_SOCKET = "bus"
# No service directories: nothing is activated. Weston instances have no AT-SPI bus owner; UI instances
# explicitly serve discovery through the harness-owned linux_ui.start_status helper.
# The instance's single-instance server still owns its app id here.
DBUS_CONFIG = """<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={path}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"""
HEADLESS_HELPERS = ("weston", "dbus-daemon", "Xvfb")
LAUNCH_TIMEOUT = 30.0
STOP_TIMEOUT = 10.0
# How long the processes of a Windows app's tree get to end by themselves once it quit (its panes' ConPTYs closed)
# before they are ended by pid.
REAP_TREE_GRACE = 3.0
# How long a Windows stop looks for the app's quit window (`Adapter.quit_window_class`) before it kills the app.
QUIT_WINDOW_WAIT = 2.0
# How long an app outliving STOP_TIMEOUT gets to write its core after SIGABRT before it is killed.
ABORT_GRACE = 10.0
PROC_ROOT = Path("/proc")
REAP_SETTLE = 8.0
# Kills of one daemon name while reaping: its first leader, a respawn, and one spare.
REAP_KILLS = 3
# The panes `live.kill` takes; any other claimed row (a scratch) ends with its session.
KILLABLE_PANES = ("left", "right")
LEFTOVER_GRACE = 5.0
# How many times a stop quits an app that a helper opened again: once for a reset before the stop, once for one after
# it, and one spare. It kills one that starts after that.
REOPENS = 3
POLL_INTERVAL = 0.05

# The command that serves a remote origin in another OS of this machine (`agterm_conformance.guest_origin`).
GUEST_ORIGIN_VARIABLE = "CONFORMANCE_GUEST_ORIGIN"

# The capability vocabulary `requires(...)` and `Adapter.has(...)` may name. A reason for each absence lives on the
# test marker, or beside the branch a test takes on `has`.
CAPABILITIES: Mapping[str, str] = {
    "posix-shell": "panes run /bin/sh, so `session type` + `session.text` round-trips are deterministic",
    "live-sessions": "restoreMode live keeps panes in live sessions that outlive the app (upstream's per-session daemons; "
    "the Rust build's one session server per instance, ngterm-session)",
    "live-any-shell": "Rust-only: Live sessions in a bash or PowerShell login shell as well as upstream's zsh and fish, "
    "each started with its shell integration (Ghostty's, ngterm's own for PowerShell); claimed where the pane "
    "shell (the password-database login shell, or the one ghostty `command` names in its place) is one of them and "
    "ngterm-session is staged",
    "agent-chat": "Rust-only: the agent record behind the Android chat view: `ngtermctl agent hook` keeps a pane's "
    "Claude Code, Codex or Pi conversation from its hook payload, `agent.get` reads it back, `ngtermctl agent chat` "
    "streams its transcript as chat events, `ngtermctl agent commands` lists the agent's slash commands and "
    "`ngtermctl agent upload` stores a file the chat attaches",
    "pages-survive": "Rust-only: an HTML page lives until it is closed: a page handed to the viewer presenting a "
    "session is parked, its slot reserved and its outcome pending, when that presenter or its page helper goes, and "
    "handed again to the next presenter that speaks pages",
    "kitty-clipboard": "Rust-only: a program's Kitty clipboard protocol (OSC 5522) reads and writes per MIME type, "
    "refused under `clipboard-read`/`clipboard-write = deny`, asked about with a preview of their data under `ask`, a "
    "listing answered without a prompt, in a plain pane and in a Live one through the session server",
    "agterm-peer": "Rust-only: a Mac running upstream agterm is a remote origin too: `live tree HOST` and `live attach "
    "HOST ID` reach its `agtermctl zmx`, its panes attach through its own zmx, `agterm:HOST` and `ngterm:HOST` pin the "
    "app, and the listing and the title bar name what agterm lacks; `window remote open agterm:HOST` mirrors an "
    "agterm-server's catalog, or a window of the Mac app from v0.43.0 on",
    "web-worker-faults": "Rust-only, Linux: the HTML pages' engine runs in a worker process (`ngterm-web`) a launch "
    "can make misbehave (`launch(web_worker_fault=...)`): end before its hello, fail its read before it, stop "
    "reading after it, say hello only once its app is gone, answer an evaluation with a second hello, send a frame "
    "for a page the app closed, hold the answers to a page's requests until a page closes; and each page's web "
    "process lives as long as its page: a closed page's `WPEWebProcess` ends, also while its script spins, and an "
    "open or hidden page keeps its own",
    "shell-profiles": "Rust-only: a pane runs a shell profile (an absolute executable, its arguments and variables) "
    "in place of the login shell: Settings' `defaultShellProfile` for new sessions, a `shellProfiles` entry from the "
    "sidebar's + menu for one session, kept by the pane through splits, duplicates and restores",
    "sidebar-search": "Rust-only: the sidebar's session search: a field over the sidebar (`focus_sidebar_search`, "
    "Search Sessions…) keeps the sessions whose name holds its text, case-insensitive, under their workspaces (a "
    "top-level session with no workspace row), a matching companion's parent as context; Return opens the first match, Escape empties it, and the tree reads its "
    "text back as `sidebarSearch`",
    "auto-follow-skips-ended": "Rust-only: auto-follow never selects a blocked session that runs nothing: one whose "
    "live session was lost, or an attached row every pane of which holds its exit, since the build closes such a "
    "terminal companion row and the selection would come back at once",
    "live-attach-no-select": "Rust-only: `live attach HOST SESSION --no-select`, also with `--companions` "
    "(`noSelect` on `live.attach` and `live.attach.group`), adds the rows and leaves the window's selection and "
    "keyboard focus where they were",
    "split-focus-survives-relaunch": "Rust-only: a split's focused pane survives a relaunch (`splitFocused` in the "
    "session snapshot), so a hidden split shows the same pane after it; upstream restores every split on its left pane",
    "live-attach-one-row": "Rust-only: a `live attach HOST SESSION`, also with `--companions`, of an origin terminal "
    "session a row of the viewer already shows (same host, endpoint and session id) answers with that row, in the "
    "window that holds it, instead of adding a second one, and selects it unless `--no-select` is given",
    "own-updater": "Rust-only: ngterm's own updater in place of Sparkle: a build not installed from an official "
    "release archive (a source build, the suite's staged one too) has no update feed, so `update check` is refused "
    "before any feed is asked and `version` reports no schedule; the title bar's update button also shows the "
    "\"Update needs attention\" state that an earlier failed update leaves in the state directory (`update-error`)",
    "e2e-feed": "Rust-only: a build of the e2e suite's own, with the cargo feature `e2e-feed`: a launch can give it a "
    "release feed on 127.0.0.1 with a test signing key (`launch(release_feed=...)`); no release build has it, and the "
    "release workflow refuses one that does",
    "e2e-web-engine": "Rust-only, Linux: a build with `e2e-feed` whose pages download their web engine: a launch can "
    "give it a web engine fixture (`launch(web_engine=...)`)",
    "viewer-opens-urls": "Rust-only, Linux: a program in a session of a remote origin opens a web address through the "
    "opener a pane gets (`BROWSER`, and an `xdg-open` last on `PATH`), which runs `browser.open`, and the viewer that "
    "leads the session opens it in its own browser, a loopback address through a forward to the origin",
    "hud-text": "Rust-only: `session.hud.text` reads back the text the HUD's painter drew on the panel's screen "
    "(`session.overlay.text` refuses a HUD, as upstream does), so a test can wait until the panel shows its message",
    "hud-fits-pane": "Rust-only: a plain HUD wraps at the text columns of the widest panel its pane permits, at most 60, "
    "so a narrow pane shows each word whole; upstream wraps at 60 columns in any pane",
    "phone-fixture": "Rust-only: `NGTERM_SSH_FIXTURE` gives `ngtermctl phone` and Settings > Phones a directory in place of the user's home and "
    "sshd's own, so a test pairs a phone with a private sshd; upstream's release CLI reads no such variable and would "
    "edit the account's keys file",
    "window-geometry": "window x/y position is settable through `window.move`, read back as `geometry` and restored",
    "window-minimize": "`window.minimize` and `window.new --minimized` take effect and read back as `minimized`",
    "sidebar-min-width": "`sidebar.width` narrows the sidebar down to the 160-point floor and reads that back",
    "settings-tabs-fit": "each Settings tab fits its window, so the wheel scrolls none (upstream's settings rules)",
    "settings-help-on-label": "the hover help of a setting can be on its label alone, not on its control",
    "tab-reaches-every-control": "Tab moves the keyboard through every control of the Settings popup; macOS lets it "
    "reach the text fields alone until the user turns on \"Keyboard navigation\" in System Settings",
    "open-menu-takes-the-click": "an open menu is modal: a click beside it only closes it, so a test closes it "
    "before the next click or menu command",
    "sidebar-names-take-no-press": "a sidebar row is an AppKit outline row, whose name is static text: assistive "
    "technology selects or opens the row, and the name takes no press",
    "hidden-split-holds-focus": "`session.focus` on a hidden split reads back as `splitFocused`; upstream's shown "
    "left pane takes the focus back while its window is key",
    "posix-command-line": "a command line (an overlay's program, a scratch pane's command, a hook, a custom command) "
    "runs through `/bin/sh -c`, so a test's POSIX line runs as written; Windows runs it through `cmd.exe`",
    "posix-origin": "`remote_origin` is a POSIX machine behind a real sshd, whose links a test cuts; a Windows host has one "
    "only with a guest origin (`CONFORMANCE_GUEST_ORIGIN`: `ngterm-headless` in WSL 2)",
    "desktop-origin": "`remote_origin` can be the desktop app, which a guest origin has no display for",
    "cmd-command-line": "Rust-only, Windows: a command line (an overlay's program, a scratch pane's command, a hook, a "
    "custom command) runs as `cmd.exe`'s command text (`%ComSpec% /D /S /C`), so a test's `cmd` line runs as written "
    "where `posix-command-line` is not claimed",
    "untitled-panes": "a pane has no title until a program sets one; Windows' console host titles each pane with its "
    "program's path",
    "osc-answers": "a pane's program reads the terminal's OSC answers; Windows' pseudoconsole lets DCS and CSI answers "
    "through to it and drops OSC and APC ones",
    "private-primary": "a program's write to the primary selection lands in a clipboard of the instance's own, which "
    "Ghostty's `paste_from_selection` pastes: the primary selection of its own display on Linux, ngterm's app-wide "
    "selection buffer on Windows; macOS sends it to the system pasteboard, as upstream's OSC 52 `p`",
    "private-clipboard": "a program's write to the clipboard lands in a clipboard of the instance's own, which a paste "
    "(`session.paste`) reads: the clipboard of its own display on Linux; macOS and Windows share the desktop's with the "
    "user's session",
    "windows-shells": "Rust-only, Windows: a pane runs PowerShell or `cmd.exe` as its shell (the config's `command`), "
    "and a rerun restore types a captured program's replay, and a pinned line, as that shell reads them",
    "ui-string-values": "an element's string accessibility value is readable: a button's state (`split-toggle`'s "
    "`none`), an image's tint, a row's name beside its label (AX's AXValue, UIA's ValuePattern); AT-SPI carries none for "
    "them (AccessKit exposes Text on labels and text fields only, Value only as a number), so the Linux build's tests "
    "read that state back through the protocol",
}


def origin_capabilities(environ: Mapping[str, str] | None = None) -> frozenset[str]:
    """The remote origins this host gives a test: the harness's own, whatever the build claims."""
    if (os.environ if environ is None else environ).get(GUEST_ORIGIN_VARIABLE):
        return frozenset({"posix-origin"})
    return frozenset() if WINDOWS else frozenset({"posix-origin", "desktop-origin"})


class LaunchError(Exception):
    pass


class LaunchRefused(LaunchError):
    """A guard rejected the launch env, either before spawning or after owned helper startup."""


class NotServing(LaunchError):
    """The app kept running past the launch wait with no socket that answers."""


class StopError(Exception):
    pass


class LeftoverProcesses(StopError):
    pass


@dataclass(frozen=True)
class Profile:
    """What an implementation claims: `parity_level` None means it is below every `since` version.

    `absent` says why a capability the implementation has is missing on this host, for the skip reason.
    """

    parity_level: str | None
    capabilities: frozenset[str]
    absent: Mapping[str, str] = field(default_factory=dict, compare=False, hash=False)

    def at_level(self, since: str) -> bool:
        return self.parity_level is not None and version_tuple(since) <= version_tuple(self.parity_level)


NO_PROFILE = Profile(parity_level=None, capabilities=frozenset())


def version_tuple(version: str) -> tuple[int, ...]:
    match = re.fullmatch(r"v?(\d+(?:\.\d+)*)", version.strip())
    if not match:
        raise ValueError(f"not a dotted version: {version!r}")
    parts = [int(part) for part in match.group(1).split(".")]
    while len(parts) > 1 and parts[-1] == 0:
        parts.pop()
    return tuple(parts)


def login_shell_blocker() -> str | None:
    """Why Live sessions cannot run for this account, or None: upstream wraps a pane in a live session only when
    the password-database login shell is zsh or fish (`ZmxSupport.configuration`), and the pane then execs it."""
    if WINDOWS:
        return "Windows has no password-database login shell"
    shell = pwd.getpwuid(os.getuid()).pw_shell
    if os.path.basename(shell) not in ("zsh", "fish"):
        return f"the password-database login shell is {shell or 'unset'}, not zsh or fish"
    if not os.access(shell, os.X_OK):
        return f"the login shell {shell} is not executable"
    return None


def posix_shell(environ: Mapping[str, str] | None = None) -> str:
    """The POSIX `sh` a pane runs: `/bin/sh`; on Windows Git for Windows' `bin\\sh.exe` (`CONFORMANCE_POSIX_SHELL`, else
    the one of the `git` on PATH, else Git's default install directory), absolute, refused when missing."""
    if not WINDOWS:
        return "/bin/sh"
    source = os.environ if environ is None else environ
    candidates = [source.get(POSIX_SHELL_VARIABLE, "")]
    if git := shutil.which("git", path=source.get("PATH")):
        # <git>\cmd\git.exe or <git>\bin\git.exe
        candidates.append(os.path.join(os.path.dirname(os.path.dirname(git)), "bin", "sh.exe"))
    candidates.append(GIT_SHELL_DEFAULT)
    for candidate in candidates:
        if candidate and os.path.isabs(candidate) and os.path.isfile(candidate):
            return candidate
    raise LaunchError(
        f"no POSIX sh for the panes: install Git for Windows, or set {POSIX_SHELL_VARIABLE} to its bin\\sh.exe"
    )


def posix_tools(environ: Mapping[str, str] | None = None) -> str:
    """Where the POSIX tools beside the panes' `sh` live, for the app's `PATH` on Windows (Git for Windows' `usr\\bin`,
    beside its `bin\\sh.exe`): a pane's command line runs through `cmd.exe` there, which finds `cat` only on `PATH`, as
    `/bin/sh -c` finds it in the minimal `PATH`'s `/usr/bin` elsewhere."""
    return os.path.join(os.path.dirname(os.path.dirname(posix_shell(environ))), "usr", "bin")


def scrubbed_environ(environ: Mapping[str, str] | None = None) -> dict[str, str]:
    source = os.environ if environ is None else environ
    return {name: value for name, value in source.items() if not name.startswith(SCRUB_PREFIXES)}


_APP_ID_ELEMENT = re.compile(r"[A-Za-z_-][A-Za-z0-9_-]*")
_app_ids_in_use: set[str] = set()
_app_ids_lock = threading.Lock()


def check_app_id(app_id: str | None, prefix: str = UPSTREAM_PREFIX) -> str:
    """Missing, default or malformed ids reach the user's running instance or abort GApplication. `prefix` names the
    implementation's variables (`Adapter.env_prefix`), so the refusal names the one it reads."""
    variable = f"{prefix}APP_ID"
    if not app_id:
        raise LaunchRefused(f"{variable} is required: without it the launch is forwarded to the running app")
    if app_id == DEFAULT_APP_ID:
        raise LaunchRefused(f"{variable} {app_id} is the installed app's id")
    elements = app_id.split(".")
    if len(app_id) > 255 or len(elements) < 2 or not all(_APP_ID_ELEMENT.fullmatch(e) for e in elements):
        raise LaunchRefused(f"{variable} {app_id!r} is not a valid GApplication id")
    return app_id


def unique_app_id() -> str:
    return f"{DEFAULT_APP_ID}.conformance.i{uuid.uuid4().hex[:12]}"


# The GitHub token variables: an instance never gets the run's, and its release check must ignore them.
GITHUB_TOKEN_VARIABLES = ("GH_TOKEN", "GITHUB_TOKEN")


# The harness-owned variables, after the implementation's prefix (`Adapter.env_prefix`: upstream's `AGTERM_`, the
# Rust build's `NGTERM_`); everything else under a scrubbed prefix is inherited and refused.
OWN_VARIABLE_NAMES = (
    "STATE_DIR",
    "CONTROL_SOCKET",
    "APP_ID",
    "UITEST_FORCE_SIDEBAR_VISIBLE",
    # The seconds between two saves of the running commands (`launch(autosave_seconds=...)`), which the Rust build reads.
    "UITEST_AUTOSAVE_SECONDS",
    # The Rust build's page worker fault (`launch(web_worker_fault=...)`), for the `web-worker-faults` tests alone.
    "TEST_WEB_WORKER_FAULT",
    # The release feed, its key and the web engine fixture (`launch(release_feed=..., web_engine=...)`) of a Rust build
    # with the feature `e2e-feed`; `WEB_ENGINE_URL` is every build's mirror override.
    "E2E_UPDATE_FEED",
    "E2E_UPDATE_KEY",
    "E2E_WEB_ENGINE_PINS",
    "WEB_ENGINE_URL",
    # `ssh_home` of a launch: the directory in place of the home and of sshd's own
    "SSH_FIXTURE",
    # The Rust build's log filter, set only by tools/ghostty_probe.py and tools/chrome_probe.py; an inherited one is
    # still scrubbed.
    "LOG",
)


def own_variables(prefix: str, vocabulary: Vocabulary = LIVE) -> frozenset[str]:
    """The harness-owned variables of an implementation whose variables start with `prefix`, with its vocabulary's
    UI-test opt-in (set only for the reference, which reads one, swift_macos.py)."""
    return frozenset({*(prefix + name for name in OWN_VARIABLE_NAMES), vocabulary.ui_test_opt_in})


# Every implementation's harness-owned variables.
OWN_VARIABLES = own_variables(UPSTREAM_PREFIX) | own_variables(RUST_PREFIX)


def display_mode(environ: Mapping[str, str] | None = None) -> str:
    mode = (os.environ if environ is None else environ).get(DISPLAY_MODE_VARIABLE) or DISPLAY_MODES[0]
    if mode not in DISPLAY_MODES:
        raise LaunchRefused(f"{DISPLAY_MODE_VARIABLE}={mode!r} is not one of {', '.join(DISPLAY_MODES)}")
    return mode


def isolated_runtime_env(
    env: dict[str, str], runtime_dir: str, parent: Mapping[str, str], headless: bool = False
) -> None:
    """Point `XDG_RUNTIME_DIR` at `runtime_dir`, keeping the session's sockets reachable by absolute path.

    Wayland accepts an absolute `WAYLAND_DISPLAY`; D-Bus (and through it the AT-SPI bus) takes an explicit
    address. X11 and an inherited `XAUTHORITY` are absolute already. `headless` points Wayland and D-Bus at the
    instance's own weston and session bus instead, gives it no system bus and drops X11, so nothing it starts falls
    back to the user's Xwayland.
    """
    parent_runtime = parent.get("XDG_RUNTIME_DIR")
    env["XDG_RUNTIME_DIR"] = runtime_dir
    display = parent.get("WAYLAND_DISPLAY") or "wayland-0"  # libwayland's default, relative to the runtime dir
    if headless:
        env["WAYLAND_DISPLAY"] = os.path.join(runtime_dir, WESTON_SOCKET)
        env["GDK_BACKEND"] = "wayland"
        env.pop("DISPLAY", None)
        env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={os.path.join(runtime_dir, DBUS_SOCKET)}"
        # no bus listens there: the host's logind would tell the app of the user's lock and idle time
        env["DBUS_SYSTEM_BUS_ADDRESS"] = f"unix:path={os.path.join(runtime_dir, 'no-system-bus')}"
        env.pop("AT_SPI_BUS_ADDRESS", None)  # an AT-SPI client would reach the user's bus directly
        return
    if not os.path.isabs(display):
        if parent_runtime:
            env["WAYLAND_DISPLAY"] = os.path.join(parent_runtime, display)
        else:
            env.pop("WAYLAND_DISPLAY", None)  # unresolvable without a runtime dir, as it was in the parent
    if not parent.get("DBUS_SESSION_BUS_ADDRESS") and parent_runtime:
        env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={os.path.join(parent_runtime, 'bus')}"


# Where the app's config, data, state and cache resolve; each must lie under the instance root.
XDG_HOMES = ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME")


def check_launch_env(
    env: Mapping[str, str],
    root: str | os.PathLike[str],
    needs_app_id: bool,
    needs_runtime_dir: bool = False,
    headless: bool = False,
    prefix: str = UPSTREAM_PREFIX,
    ui: Any = None,
    vocabulary: Vocabulary = LIVE,
) -> None:
    """`prefix` and `vocabulary` are the implementation's (`Adapter.env_prefix`, `Adapter.vocabulary`): its
    harness-owned variables are the only ones under a scrubbed prefix the launch may carry, another implementation's
    included."""
    own = own_variables(prefix, vocabulary)
    for name in sorted(env):
        if name.startswith(SCRUB_PREFIXES) and name not in own:
            raise LaunchRefused(f"{name} would leak into the instance: only harness-set {prefix}* are allowed")
    rooted = [f"{prefix}STATE_DIR", f"{prefix}CONTROL_SOCKET", "HOME", *XDG_HOMES]
    rooted += ["XDG_RUNTIME_DIR"] if needs_runtime_dir else []
    rooted += list(WINDOWS_APP_DATA) if WINDOWS else []
    if headless:
        if ui is not None:
            ui.check(env, root)
        if ui is None and "DISPLAY" in env:
            raise LaunchRefused("DISPLAY is set: a headless instance would reach the user's X server")
        if ui is None and "AT_SPI_BUS_ADDRESS" in env:
            raise LaunchRefused("AT_SPI_BUS_ADDRESS is set: a headless instance would reach the user's a11y bus")
        if ui is None:
            rooted.append("WAYLAND_DISPLAY")
        address = env.get("DBUS_SESSION_BUS_ADDRESS", "")
        if not address.startswith("unix:path=") or "," in address or ";" in address:
            raise LaunchRefused(f"DBUS_SESSION_BUS_ADDRESS {address!r} is not the instance's own unix:path= bus")
        try:
            check_under_root(address.removeprefix("unix:path="), root)
        except ClientError as error:
            raise LaunchRefused(f"DBUS_SESSION_BUS_ADDRESS: {error}") from None
    for name in rooted:
        if not env.get(name):
            raise LaunchRefused(f"{name} must be set")
        try:
            check_under_root(env[name], root)
        except ClientError as error:
            raise LaunchRefused(f"{name}: {error}") from None
    socket_bytes = len(os.fsencode(env[f"{prefix}CONTROL_SOCKET"]))
    if socket_bytes >= SOCKET_PATH_CAP:
        raise LaunchRefused(f"socket path is {socket_bytes} bytes, cap {SOCKET_PATH_CAP - 1}: the app would not bind")
    if needs_app_id:
        check_app_id(env.get(f"{prefix}APP_ID"), prefix)


@dataclass
class Instance:
    process: subprocess.Popen[bytes] | AdoptedProcess
    root: Path
    state_dir: Path
    home: Path
    socket: Path
    env: dict[str, str]
    log: Path
    app_id: str | None
    # The live-session socket directory the vocabulary derives from the state dir; leftovers are looked for under it.
    live_dir: str
    version: dict[str, Any] = field(default_factory=dict)
    # What the implementation calls the live-session group (agterm_conformance.vocabulary).
    vocabulary: Vocabulary = LIVE
    # The prefix of the implementation's own variables (`Adapter.env_prefix`).
    env_prefix: str = UPSTREAM_PREFIX
    # The instance's own headless compositor (weston or Xvfb) and session bus; relaunch keeps both.
    compositor: subprocess.Popen[bytes] | None = None
    session_bus: subprocess.Popen[bytes] | None = None
    ui: Any = None  # X11Context, retained through relaunch
    # Windows: the class of the top-level window the quit is asked of (`Adapter.quit_window_class`).
    quit_window_class: str | None = None
    # Windows: every app process launched on this root (relaunches too), with its creation time, kept open so no pid
    # is reused: the roots of the process tree the stop reaps.
    launched: list[tuple[subprocess.Popen[bytes], int | None]] = field(default_factory=list)
    # Windows: the Job object every app process launched on this root is in, with what it starts (`winproc.Job`).
    job: Any = None
    # Windows: the app runs on a hidden console of its own, whose Ctrl+Break is its quit (`ngterm-headless`).
    console_quit: bool = False

    @property
    def pid(self) -> int:
        return self.process.pid

    def client(self, timeout: float | None = None) -> Client:
        from agterm_conformance.drivers.trace import remember
        remember(self)
        if timeout is None:
            return Client(self.socket, self.root)
        return Client(self.socket, self.root, timeout=timeout)

    def request(self, cmd: str, target: str | None = None, **args: Any) -> Response:
        return self.client().request(cmd, target, **args)

    def log_tail(self, lines: int = 20) -> str:
        return _tail(self.log, lines)

    def variable(self, name: str) -> str:
        """The implementation's name for its variable `name` (`STATE_DIR`: `AGTERM_STATE_DIR`, `NGTERM_STATE_DIR`)."""
        return self.env_prefix + name


@dataclass(frozen=True)
class Beside:
    """What `Adapter.launch_beside` saw: the exit status (None when it had to be killed) and the output."""

    returncode: int | None
    stdout: str
    stderr: str
    # The control socket it was given, which a refused launch never creates.
    socket: Path


class Adapter:
    """One implementation under test. Subclasses supply the executable and platform env."""

    name: ClassVar[str] = ""
    # The name the implementation gives its state directory under the platform's application support directory, its
    # control socket (`<name>.sock`) and its live-session socket directories (the vocabulary's: `/tmp/<name>-live-*` for the Rust build).
    app_dir_name: ClassVar[str] = "agterm"
    # The implementation's CLI: the executable beside its binary and the name its usage lines and help print.
    ctl_name: ClassVar[str] = "agtermctl"
    # The prefix of the implementation's own variables, the ones the harness sets (`STATE_DIR`, `CONTROL_SOCKET`,
    # `APP_ID`, ...) and the ones its panes carry: upstream's `AGTERM_`, the Rust build's `NGTERM_`.
    env_prefix: ClassVar[str] = UPSTREAM_PREFIX
    needs_app_id: ClassVar[bool] = False
    # A Linux desktop app: its runtime dir is the live session's, so the instance gets a private one.
    needs_runtime_dir: ClassVar[bool] = False
    # Arguments appended to the headless weston's command line, set only by tools/chrome_probe.py (`--debug`, which
    # lets weston-screenshooter read the output); `weston_args` adds an adapter's own.
    compositor_args: ClassVar[tuple[str, ...]] = ()
    # The names the implementation answers the shared tests' live-session group by (agterm_conformance.vocabulary).
    vocabulary: ClassVar[Vocabulary] = LIVE
    # Windows: the class of the app's top-level window that takes the session's end, the polite quit (the Rust
    # build's hidden window, crates/ngterm-gpui/src/system_window.rs); None: the stop kills the app.
    quit_window_class: ClassVar[str | None] = None

    def __init__(self, bin: Path | None, ctl: Path | None = None) -> None:
        # Absolute now: the child starts in the isolated HOME, where a relative path would not resolve.
        self.bin = _absolute(bin)
        self._ctl = _absolute(ctl)

    @classmethod
    def variable(cls, name: str) -> str:
        """The implementation's name for its variable `name` (`STATE_DIR`: `AGTERM_STATE_DIR`, `NGTERM_STATE_DIR`)."""
        return cls.env_prefix + name

    # -- what the implementation claims

    @property
    def profile(self) -> Profile:
        raise NotImplementedError

    @property
    def capabilities(self) -> frozenset[str]:
        return self.profile.capabilities

    def has(self, capability: str) -> bool:
        """For a test that branches on a capability; a name outside the vocabulary would pick a branch silently."""
        if capability not in CAPABILITIES:
            raise ValueError(f"unknown capability {capability!r} (known: {', '.join(sorted(CAPABILITIES))})")
        return capability in self.capabilities

    @property
    def parity_level(self) -> str | None:
        return self.profile.parity_level

    @property
    def available(self) -> bool:
        return self.bin is not None

    @property
    def ctl_path(self) -> Path | None:
        return self._ctl if self._ctl is not None else self.default_ctl()

    def default_ctl(self) -> Path | None:
        return None

    def executable(self) -> list[str]:
        if self.bin is None:
            raise LaunchError(f"{self.name}: no binary to launch")
        return [os.fspath(self.bin)]

    def instance_executable(self, root: Path, private_install: bool = False) -> list[str]:
        """The command one instance runs, given its root; a relaunch on the same root gets the same one.

        `private_install` runs it from an install of its own under the root, whose installed-build metadata
        (`write_installed`) a test may rewrite without touching the build under test.
        """
        if private_install:
            raise LaunchError(f"{self.name}: no private install")
        return self.executable()

    def write_installed(self, instance: Instance, version: str | None, commit: str | None = None) -> None:
        """Rewrites the installed-build metadata of `instance`'s private install, the file `version`'s `installed` is
        read from at request time; a `version` of None removes it."""
        raise NotImplementedError(f"{self.name}: no installed-build metadata")

    def make_updatable(self, root: Path, env: dict[str, str]) -> None:
        """Makes the private install under `root` one that the app's updater checks for releases, for a launch with
        `env`."""
        raise NotImplementedError(f"{self.name}: no updatable private install")

    def lay_out_release(self, root: Path) -> None:
        """Makes `root` hold the tree of a release archive, which `instance_executable` then runs."""
        raise NotImplementedError(f"{self.name}: no release install")

    @property
    def headless(self) -> bool:
        return self.needs_runtime_dir and display_mode() == "headless"

    def weston_args(self) -> tuple[str, ...]:
        """What the headless weston's command line gets appended: `compositor_args`, and an adapter's own."""
        return self.compositor_args

    def platform_env(self, env: dict[str, str]) -> None:
        """Hook for adapter-specific variables; `env` is already isolated."""

    def first_run_env(self, env: dict[str, str]) -> None:
        """Hook for what a first-run launch needs beyond a state dir with no prior state."""

    def ghostty_config(self, pane_shell: str | None = None) -> str:
        """The agterm-scoped `<state>/config/ghostty.conf` the instance starts with: on Windows its `command` is the
        POSIX `sh` there (`posix_shell`); `pane_shell`, a shell's full path, as the `command` instead."""
        if pane_shell is not None:
            shell = f"command = {pane_shell}\n"
        else:
            shell = f"command = {posix_shell()}\n" if WINDOWS else GHOSTTY_SHELL_CONFIG
        return shell + GHOSTTY_ISOLATION_CONFIG

    # -- launch

    def build_env(self, root: Path, app_id: str | None = None) -> dict[str, str]:
        home, state = root / "home", root / "state"
        env = scrubbed_environ()
        # A Live pane's zsh restores an inherited ZDOTDIR (as GHOSTTY_ZSH_ZDOTDIR) and sources the user's startup
        # files from it, a bash one its ENV and HISTFILE; without them they read the isolated HOME.
        for name in (*SHELL_STARTUP_VARIABLES, *AGENT_HOME_VARIABLES, AGENT_JOB_VARIABLE):
            env.pop(name, None)
        env.update(
            HOME=os.fspath(home),
            XDG_CONFIG_HOME=os.fspath(home / ".config"),
            XDG_DATA_HOME=os.fspath(home / ".local/share"),
            XDG_STATE_HOME=os.fspath(home / ".local/state"),
            XDG_CACHE_HOME=os.fspath(home / ".cache"),
            PATH=MINIMAL_PATH,
        )
        if WINDOWS:
            # The live-session namespace, PowerShell's caches and every per-user file a pane writes stay in the root.
            for name, relative in WINDOWS_APP_DATA.items():
                env[name] = os.fspath(home / relative)
            # after the system directories, so their programs win over Git's same-named ones (`find`, `sort`)
            env["PATH"] = f"{MINIMAL_PATH};{posix_tools()}"
        else:
            env.update(SHELL="/bin/sh", BROWSER="true")
        env[self.variable("STATE_DIR")] = os.fspath(state)
        env[self.variable("CONTROL_SOCKET")] = os.fspath(state / f"{self.app_dir_name}.sock")
        if self.needs_app_id:
            env[self.variable("APP_ID")] = app_id or unique_app_id()
        if self.needs_runtime_dir:
            isolated_runtime_env(env, os.fspath(root / RUNTIME_DIR_NAME), os.environ, self.headless)
            # An inherited portal opt-in would route launches through the user's session, past the mimeapps no-op.
            env["GIO_USE_PORTALS"] = "0"
            env.pop("GTK_USE_PORTAL", None)
        self.platform_env(env)
        # the run's pooled coverage profile, inherited by what the app starts (the session server); else none
        llvm_profiles.apply(env)
        return env

    def launch(
        self,
        timeout: float = LAUNCH_TIMEOUT,
        app_id: str | None = None,
        settings: Mapping[str, Any] | None = None,
        first_run: bool = False,
        private_install: bool = False,
        pane_shell: str | None = None,
        ui: Any = None,
        path_prefix: Sequence[os.PathLike[str] | str] = (),
        web_worker_fault: str | None = None,
        autosave_seconds: int | None = None,
        release_feed: ReleaseFeed | None = None,
        github_token: str | None = None,
        release_install: bool = False,
        web_engine: WebEngine | None = None,
        ssh_home: Path | None = None,
    ) -> Instance:
        """`settings` seeds `<state>/settings.json`, which every implementation reads at launch (`restoreMode`, ...).
        `ui` is the run-wide A11yRun selecting private Xvfb (headless only); Instance.ui keeps its X11Context.
        `pane_shell` names the shell the panes run by its full path (`ghostty_config`), kept by relaunches.

        `path_prefix` puts directories ahead of the instance's PATH, kept by relaunches: an outside program's
        stand-in or set-up (a loopback machine's `ssh`).

        `first_run` leaves out the prior-state marker and asks for the welcome dialog an isolated launch suppresses.
        The dialog is modal and holds the socket unanswered, so such a launch returns without waiting for it: the
        caller dismisses the dialog, then calls `serving`. `private_install`: see `instance_executable`.
        `web_worker_fault` names the fault the Rust build's page worker plays (`web-worker-faults`), kept by relaunches.
        `autosave_seconds` shortens the 5 minutes between two saves of the panes' running commands, kept by relaunches.
        Only the Rust build reads it: a test still waits the 5 minutes for another implementation.
        `release_feed` gives a Rust build with the capability `e2e-feed` a local feed in place of GitHub's releases,
        kept by relaunches. The instance runs from a private install that the updater checks (`make_updatable`), and it
        gets no GitHub token of the run's, only `github_token` as `GH_TOKEN`, which the check must not send.
        `release_install` runs the instance from the tree of a release archive in its root (`release_root`), which an
        update replaces. `web_engine` is the runtime that such a build downloads in place of the system's engine.
        `ssh_home` is the directory that the phones of the Rust build use in place of the user's home and sshd's own
        (`agterm_conformance.phone_host`), kept by relaunches: the instance's own home, unless the test gives one.
        """
        self.executable()  # refuses before anything exists
        headless = self.headless
        if ui is not None and not headless:
            raise LaunchRefused("Linux UI instances require headless display mode")
        root = make_root()
        ui_context = None
        compositor: subprocess.Popen[bytes] | None = None
        session_bus: subprocess.Popen[bytes] | None = None
        try:
            env = self.build_env(root, app_id)
            if path_prefix:
                env["PATH"] = os.pathsep.join([*map(os.fspath, path_prefix), env["PATH"]])
            if first_run:
                self.first_run_env(env)
            if web_worker_fault is not None:
                env[self.variable("TEST_WEB_WORKER_FAULT")] = web_worker_fault
            if autosave_seconds is not None:
                env[self.variable("UITEST_AUTOSAVE_SECONDS")] = str(autosave_seconds)
            if web_engine is not None:
                env[self.variable("WEB_ENGINE_URL")] = web_engine.url
                env[self.variable("E2E_WEB_ENGINE_PINS")] = web_engine.pins
            env[self.variable("SSH_FIXTURE")] = os.fspath(ssh_home or env["HOME"])
            if release_feed is not None:
                env[self.variable("E2E_UPDATE_FEED")] = release_feed.url
                env[self.variable("E2E_UPDATE_KEY")] = release_feed.key
                for name in GITHUB_TOKEN_VARIABLES:
                    env.pop(name, None)
                if github_token is not None:
                    env["GH_TOKEN"] = github_token
            check_launch_env(
                env, root, self.needs_app_id, self.needs_runtime_dir, headless, self.env_prefix, vocabulary=self.vocabulary
            )
            app_id = env.get(self.variable("APP_ID"))
            state_dir = env[self.variable("STATE_DIR")]
            config = self.ghostty_config(pane_shell)
            _prepare_tree(root, Path(env["HOME"]), Path(state_dir), config, settings, first_run)
            if release_install:
                self.lay_out_release(root)
            updatable = release_feed is not None and not release_install
            command = self.instance_executable(root, private_install or updatable)
            if updatable:
                self.make_updatable(root, env)
            if self.needs_runtime_dir:
                os.mkdir(env["XDG_RUNTIME_DIR"], 0o700)  # the XDG spec's mode
                write_noop_launchers(Path(env["XDG_CONFIG_HOME"]), Path(env["XDG_DATA_HOME"]))
            if headless:
                session_bus = start_session_bus(root, env, timeout)
                if ui is not None:
                    from agterm_conformance.linux_ui import start_xvfb
                    compositor, ui_context = start_xvfb(root, env, ui, timeout)
                else:
                    compositor = start_compositor(root, env, timeout, self.weston_args())
                check_launch_env(
                    env, root, self.needs_app_id, self.needs_runtime_dir, headless, self.env_prefix, ui=ui_context,
                    vocabulary=self.vocabulary,
                )
            if app_id is not None:
                _claim_app_id(app_id)
        except BaseException as error:
            _note_headless_stop(error, compositor, session_bus, root, ui_context)
            shutil.rmtree(root, ignore_errors=True)
            raise
        log = root / "app.log"
        job = _new_job() if WINDOWS else None
        try:
            process = _spawn(command, env, log, "wb", job=job)
        except BaseException as error:
            if job is not None:
                job.close()
            _release_app_id(app_id)
            _note_headless_stop(error, compositor, session_bus, root, ui_context)
            shutil.rmtree(root, ignore_errors=True)
            raise
        launched = [(process, winproc.creation_time(process.pid) if WINDOWS else None)]
        instance = Instance(
            process=process,
            root=root,
            state_dir=Path(state_dir),
            home=Path(env["HOME"]),
            socket=Path(env[self.variable("CONTROL_SOCKET")]),
            env=env,
            log=log,
            app_id=app_id,
            live_dir=self.vocabulary.socket_directory(state_dir, self.app_dir_name, env),
            vocabulary=self.vocabulary,
            env_prefix=self.env_prefix,
            compositor=compositor,
            session_bus=session_bus,
            ui=ui_context,
            quit_window_class=self.quit_window_class,
            launched=launched,
            job=job,
        )
        return instance if first_run else self._serving(instance, timeout)

    def serving(self, instance: Instance, timeout: float = LAUNCH_TIMEOUT) -> Instance:
        """Wait until a `first_run` launch answers on its socket; a failure stops it and keeps its root."""
        return self._serving(instance, timeout)

    def relaunch(
        self,
        instance: Instance,
        timeout: float = LAUNCH_TIMEOUT,
        between: Callable[[], None] | None = None,
        user_quit: bool = False,
    ) -> Instance:
        """Quit `instance` with SIGTERM, or with `user_quit` as a person quits it (`quit_as_user`), then start the
        binary again on the same root, env and state directory.

        Nothing is reaped and no leftover is checked in between: a Live daemon outliving the quit is what the next
        launch adopts. `between` runs once the old process is gone and before the new one starts, for what a test
        does while no app runs; when it raises, the new app still starts so that its own server reaps the live
        sessions, is stopped, and the error of `between` is raised. A relaunch failing before the new process exists
        reports what the old one left instead. The returned instance replaces `instance`; stop that one, never the old.
        """
        command = self.instance_executable(instance.root)
        problem = self.quit_as_user(instance) if user_quit else _terminate_app(instance)
        _release_app_id(instance.app_id)
        failed: Exception | None = None
        try:
            if problem is not None:
                raise StopError(problem)
            if between is not None:
                try:
                    between()
                except Exception as error:  # noqa: BLE001 - reaped through the next app, then raised
                    failed = error
            check_launch_env(
                instance.env,
                instance.root,
                self.needs_app_id,
                self.needs_runtime_dir,
                instance.compositor is not None,
                instance.env_prefix,
                ui=instance.ui,
                vocabulary=instance.vocabulary,
            )
            if instance.app_id is not None:
                _claim_app_id(instance.app_id)
            try:
                process = _spawn(command, instance.env, instance.log, "ab", job=instance.job)
            except BaseException:
                _release_app_id(instance.app_id)
                raise
        except BaseException as error:
            _note_headless_stop(error, instance.compositor, instance.session_bus, instance.root, instance.ui)
            if failed is not None:
                error.add_note(f"`between` had failed first: {failed!r}")
            if (leftovers := _leftovers_error(instance.live_dir, vocabulary=instance.vocabulary)) is not None:
                raise leftovers from error
            raise
        relaunched = Instance(
            process=process,
            root=instance.root,
            state_dir=instance.state_dir,
            home=instance.home,
            socket=instance.socket,
            env=instance.env,
            log=instance.log,
            app_id=instance.app_id,
            live_dir=instance.live_dir,
            vocabulary=instance.vocabulary,
            env_prefix=instance.env_prefix,
            compositor=instance.compositor,
            session_bus=instance.session_bus,
            ui=instance.ui,
            quit_window_class=instance.quit_window_class,
            launched=[*instance.launched, (process, winproc.creation_time(process.pid) if WINDOWS else None)],
            job=instance.job,
        )
        if failed is not None:
            self._reap_after_between(relaunched, failed, timeout)
        return self._serving(relaunched, timeout)

    def adopt(self, instance: Instance, timeout: float = LAUNCH_TIMEOUT) -> Instance:
        """Takes the app that a helper opens again after `instance` quit by itself (Install Update, a live sessions
        reset), once it serves. The returned instance replaces `instance`, whose root, environment and app id it has."""
        try:
            clock.wait_process(instance.process, timeout)
            deadline = clock.monotonic() + timeout
            while (adopted := self._reopened_instance(instance)) is None:
                if clock.monotonic() >= deadline:
                    raise NotServing(f"nothing opened {instance.process.args[0]} again within {timeout}s of the quit")
                threading.Event().wait(POLL_INTERVAL)
        except BaseException:
            self.stop(instance, cleanup=False)
            raise
        return self._serving(adopted, timeout)

    def reopened(self, instance: Instance) -> list[int]:
        """Hook: the pids of the app that a helper opened again, or opens now, for `instance`, whose process ended."""
        # not `instance_executable`: the install is not on disk while the helper replaces it
        return adopted_process.running(instance.process.args[0]) if adopted_process.SUPPORTED else []

    def _reopened_instance(self, instance: Instance) -> Instance | None:
        for pid in self.reopened(instance):
            try:
                process = AdoptedProcess(pid, instance.process.args[0])
            except ProcessLookupError:
                continue  # it ended after the search
            process.args = [os.fspath(word) for word in instance.process.args]
            created = winproc.creation_time(process.pid) if WINDOWS else None
            return replace(instance, process=process, version={}, launched=[*instance.launched, (process, created)])
        return None

    def _reap_after_between(self, instance: Instance, failed: Exception, timeout: float) -> NoReturn:
        """Stops the app a relaunch started after its `between` raised `failed`, reaping the live sessions through
        that app's own server, then raises `failed`; what the stop reports goes into its notes."""
        try:
            self.stop(self._serving(instance, timeout), cleanup=False)
        except Exception as error:  # noqa: BLE001 - the error of `between` is the cause; the stop's goes with it
            failed.add_note(f"stopping the relaunched app: {error}")
        raise failed

    def launch_beside(self, instance: Instance, timeout: float = LAUNCH_TIMEOUT) -> Beside:
        """Run the binary once more on `instance`'s root and state directory, with an app id and a control socket of
        its own (so neither the single-instance forwarding nor the socket lock stops it first), and wait for it to exit
        (`_run_beside`): a state directory another instance owns."""
        env = dict(instance.env)
        env[self.variable("CONTROL_SOCKET")] = os.fspath(instance.root / "beside.sock")
        if self.needs_app_id:
            env[self.variable("APP_ID")] = unique_app_id()
        return self._run_beside(instance, env, (), timeout)

    def launch_again(self, instance: Instance, *arguments: str, timeout: float = LAUNCH_TIMEOUT) -> Beside:
        """Run the binary once more as `instance` was started, with `arguments`, as a person who opens the app a second
        time, and wait for it to exit (`_run_beside`): the second launch gives its request to the running app."""
        return self._run_beside(instance, dict(instance.env), arguments, timeout)

    def _run_beside(self, instance: Instance, env: dict[str, str], arguments: Sequence[str], timeout: float) -> Beside:
        """Runs a launch that stops at once: one still running after `timeout` loses its process group to SIGKILL (on
        Windows its process tree, by pid) and reports a `returncode` of None."""
        check_launch_env(
            env,
            instance.root,
            self.needs_app_id,
            self.needs_runtime_dir,
            instance.compositor is not None,
            instance.env_prefix,
            ui=instance.ui,
            vocabulary=instance.vocabulary,
        )
        job = _new_job() if WINDOWS else None
        try:
            process = _popen(
                [*self.instance_executable(instance.root), *arguments],
                job,
                env=env,
                cwd=env["HOME"],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                **_own_group(),
            )
        except BaseException:
            if job is not None:
                job.close()
            raise
        created = winproc.creation_time(process.pid) if WINDOWS else None
        ended: list[tuple[int, str]] = []
        try:
            stdout, stderr = clock.communicate(process, timeout=timeout)
            code: int | None = process.returncode
        except subprocess.TimeoutExpired:
            if WINDOWS:
                if job is not None:
                    ended += job.close()
                _end_tree([(process, created)], grace=0)
            else:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
            stdout, stderr = process.communicate()
            code = None
            llvm_profiles.record_lost(process.pid, process.args[0], "launch_beside: killed after its timeout")
        finally:
            if job is not None:
                ended += job.close()
            for pid, path in ended:
                if pid != process.pid:  # the root has its own line after a timeout, and exited by itself otherwise
                    llvm_profiles.record_lost(pid, path, "launch_beside: ended by its job (TerminateJobObject)")
        return Beside(
            returncode=code,
            stdout=stdout.decode(errors="replace"),
            stderr=stderr.decode(errors="replace"),
            socket=Path(env[self.variable("CONTROL_SOCKET")]),
        )

    def _serving(self, instance: Instance, timeout: float) -> Instance:
        try:
            instance.version = wait_for_socket(instance, timeout)
        except NotServing as error:
            try:
                if instance.process.poll() is None:
                    self.diagnose_unserved(instance)
            except Exception as diagnosis_error:
                error.add_note(f"diagnose_unserved failed: {diagnosis_error!r}")
            finally:
                self.stop(instance, cleanup=False)
            raise
        except BaseException:
            self.stop(instance, cleanup=False)
            raise
        return instance

    # -- stop

    def quit_as_user(self, instance: Instance) -> str | None:
        """Hook: quit the app as a person does, its quit-time save included; the StopError message when it fails. An
        app that takes SIGTERM as its quit (the Rust build: `conformance/docs/rust-build.md`) needs no more."""
        return _terminate_app(instance)

    def stop(self, instance: Instance, cleanup: bool = True) -> None:
        """Reap daemons, SIGTERM the launched pid, end what `stop_helpers` owns, then require no live-session process
        left (`find_leftovers`); on Windows the app's process tree is then reaped by pid (`reap_process_tree`).

        An app that a helper opened again, before the stop or as its quit, is stopped in the same way (`reopened`).

        The compositor and session bus go last, once the app is gone, and must leave no process of their own.
        """
        from agterm_conformance.drivers.trace import before_stop
        before_stop(instance)
        headless_problem: str | None = None
        try:
            steps: list[str] = []
            problem = self._quit(instance, steps)
            instance, again = self._quit_reopened(instance, steps)
            problem = problem or again
            helper_problem = self.stop_helpers(instance)
            leftovers = _leftovers_error(instance.live_dir, steps, instance.vocabulary)
            if leftovers is not None and (ended := self.reap_leftovers(instance)):
                leftovers.add_note(ended)
            reap_process_tree(instance)
        finally:
            _release_app_id(instance.app_id)
            headless_problem = stop_headless(instance.compositor, instance.session_bus, instance.root, instance.ui)
            keep_logs(instance)
        if leftovers is not None:
            raise leftovers
        if problem is not None:
            raise StopError(problem)
        if helper_problem is not None:
            raise StopError(helper_problem)
        if headless_problem is not None:
            raise StopError(headless_problem)
        if cleanup:
            _remove_root(instance.root)
            remove_live_dir(instance.live_dir)

    def _quit(self, instance: Instance, steps: list[str]) -> str | None:
        """Reaps the live sessions, then ends the app; adds to `steps` what it did. The StopError message or None."""
        try:
            if (code := instance.process.poll()) is not None:
                steps.append(f"the app had already exited with {code}")
            elif find_leftovers(instance.live_dir, instance.vocabulary) or _lists_daemons(instance):
                # Listed too: a daemon still starting has no process yet and would outlive the quit.
                steps += reap_live_sessions(instance)
            else:
                steps.append("nothing listed or running to reap before the quit")
        finally:
            problem = _terminate_app(instance)
        return problem

    def _quit_reopened(self, instance: Instance, steps: list[str]) -> tuple[Instance, str | None]:
        """Ends each app that a helper opened again for `instance`, its live sessions first through its own server.
        The last instance, and the StopError message or None."""
        problem = None
        for _ in range(REOPENS):
            if (again := self._reopened_instance(instance)) is None:
                return instance, problem
            instance = again
            steps.append(f"the app had started again as pid {instance.pid}")
            try:
                wait_for_socket(instance, LAUNCH_TIMEOUT)
            except LaunchError as error:
                steps.append(f"pid {instance.pid} served no socket: {error}")
            problem = self._quit(instance, steps) or problem
        # killed, not quit: a quit of this build starts the app again
        while (again := self._reopened_instance(instance)) is not None:
            steps.append(f"the app had started again as pid {again.pid}: killed")
            # the helper that becomes the app has the program only as an argument
            ran = adopted_process.image(again.pid)
            again.process.kill()
            clock.wait_process(again.process, STOP_TIMEOUT)
            if ran is not None:
                llvm_profiles.record_lost(again.pid, ran, "stop: killed after it started again too often")
        return instance, problem or f"the app started again {REOPENS} times"

    def reap_leftovers(self, instance: Instance) -> str | None:
        """Hook: end the live sessions that an app left when it is gone, through their own server; gives what it did.
        The stop still reports them."""
        return None

    def stop_helpers(self, instance: Instance) -> str | None:
        """Hook: end a helper the implementation detaches on purpose once the app is gone, with what that helper
        starts; returns what went wrong."""
        return None

    def diagnose_unserved(self, instance: Instance) -> None:
        """Hook: record into the instance's root, which the failure keeps, why a running app serves no socket by the end
        of the launch wait. An error it raises becomes a note on the launch error."""


def compositor_program() -> str:
    if program := shutil.which("weston"):
        return program
    raise LaunchError(f"no weston on PATH: install it, or set {DISPLAY_MODE_VARIABLE}=session to draw on this desktop")


@functools.cache
def weston_takes_fake_seat(program: str) -> bool:
    """Whether `program --help` lists `--fake-seat` (weston 15.0 and later); asked once per program."""
    env = {name: value for name, value in os.environ.items() if name not in ("WAYLAND_DISPLAY", "DISPLAY")}
    try:
        shown = clock.run(
            [program, "--help"], 10, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True
        )
    except (OSError, subprocess.TimeoutExpired):
        return False
    return FAKE_SEAT_ARG in shown.stdout + shown.stderr


def require_fake_seat(program: str) -> None:
    """Refuse a weston without `--fake-seat`: older ones exit on the unknown option, and GPUI panics without a seat."""
    if not weston_takes_fake_seat(program):
        raise LaunchError(
            f"{program} does not take {FAKE_SEAT_ARG}, which the GPUI build needs (weston 15.0 or later; Ubuntu 24.04 "
            "ships 13): build one with scripts/build-weston.sh and put its bin/ first on PATH"
        )


def weston_argv(program: str, root: Path, extra: Sequence[str] = ()) -> list[str]:
    """The headless weston's command line; `extra` comes last, so an option there overrides the one before it."""
    width, height = WESTON_SIZE
    return [
        program,
        "--backend=headless",
        f"--renderer={WESTON_RENDERER}",
        f"--socket={WESTON_SOCKET}",
        f"--config={root / 'weston.ini'}",
        f"--log={root / 'weston.log'}",
        f"--width={width}",
        f"--height={height}",
        *extra,
    ]


def start_compositor(
    root: Path, env: Mapping[str, str], timeout: float = LAUNCH_TIMEOUT, extra: Sequence[str] = ()
) -> subprocess.Popen[bytes]:
    """Start the instance's weston in its runtime dir and return once its socket accepts a connection."""
    (root / "weston.ini").write_text(WESTON_CONFIG)
    socket_path = os.path.join(env["XDG_RUNTIME_DIR"], WESTON_SOCKET)
    check_under_root(socket_path, root)
    # Its own env without a display: given a WAYLAND_DISPLAY or DISPLAY, weston would nest into that server.
    weston_env = {name: value for name, value in env.items() if name not in ("WAYLAND_DISPLAY", "DISPLAY")}
    if vendor := mesa_egl_vendor():
        weston_env[EGL_VENDOR_VARIABLE] = vendor
    process = _spawn(weston_argv(compositor_program(), root, extra), weston_env, root / "weston.out", "wb")
    _wait_serving(socket_path, process, timeout, "weston", root / "weston.log")
    return process


def session_bus_program() -> str:
    if program := shutil.which("dbus-daemon"):
        return program
    raise LaunchError(
        f"no dbus-daemon on PATH: install it, or set {DISPLAY_MODE_VARIABLE}=session to use this desktop's bus"
    )


def session_bus_argv(program: str, root: Path) -> list[str]:
    return [program, "--nofork", "--nopidfile", "--nosyslog", f"--config-file={root / 'dbus.conf'}"]


def start_session_bus(root: Path, env: Mapping[str, str], timeout: float = LAUNCH_TIMEOUT) -> subprocess.Popen[bytes]:
    """Start the instance's private session bus in its runtime dir and return once it accepts a connection."""
    socket_path = os.path.join(env["XDG_RUNTIME_DIR"], DBUS_SOCKET)
    check_under_root(socket_path, root)
    (root / "dbus.conf").write_text(DBUS_CONFIG.format(path=socket_path))
    bus_env = {name: value for name, value in env.items() if name not in ("WAYLAND_DISPLAY", "DISPLAY")}
    process = _spawn(session_bus_argv(session_bus_program(), root), bus_env, root / "dbus.log", "wb")
    _wait_serving(socket_path, process, timeout, "dbus-daemon", root / "dbus.log")
    return process


def _wait_serving(path: str, process: subprocess.Popen[bytes], timeout: float, label: str, log: Path) -> None:
    try:
        wait_for_unix_socket(path, process, timeout, log, label)
    except BaseException as error:
        if problem := _stop_helper(process, label, log):
            error.add_note(problem)
        raise


def mesa_egl_vendor() -> str | None:
    for directory in GLVND_VENDOR_DIRS:
        if found := sorted(Path(directory).glob("*mesa*.json")):
            return os.fspath(found[0])
    return None


def lavapipe_icd(environ: Mapping[str, str] | None = None) -> str:
    """The lavapipe ICD manifest `CONFORMANCE_LAVAPIPE_ICD` names, checked to load lavapipe and nothing else."""
    path = (os.environ if environ is None else environ).get(LAVAPIPE_ICD_VARIABLE)
    hint = (
        f"set {LAVAPIPE_ICD_VARIABLE} to lavapipe's ICD manifest (`scripts/fetch-lavapipe.sh` prints it; "
        "run-linux.sh sets it): the GPUI build renders on lavapipe only, "
        "never on a hardware driver"
    )
    if not path:
        raise LaunchError(f"no lavapipe: {hint}")
    try:
        manifest = json.loads(Path(path).read_text())
        library = manifest["ICD"]["library_path"]
    except (OSError, ValueError, KeyError, TypeError) as error:
        raise LaunchError(f"{LAVAPIPE_ICD_VARIABLE}={path} is no readable ICD manifest ({error}): {hint}") from None
    if not isinstance(library, str) or not os.path.basename(library).startswith(LAVAPIPE_LIBRARY_PREFIX):
        raise LaunchError(f"{LAVAPIPE_ICD_VARIABLE}={path} loads {library!r}, not lavapipe: {hint}")
    # A missing driver would leave wgpu no Vulkan device, and it would quietly render through GL instead.
    if icd_library(path, library) is None:
        raise LaunchError(f"{LAVAPIPE_ICD_VARIABLE}={path} names {library!r}, which is not there: {hint}")
    return os.path.abspath(path)


# Where the loader's dlopen finds a driver named without a slash, beyond LD_LIBRARY_PATH and the ldconfig cache.
LIBRARY_DIRS = ("/usr/local/lib", "/usr/lib64", "/usr/lib", "/lib64", "/lib")


def icd_library(manifest: str | os.PathLike[str], library: str) -> str | None:
    """The file an ICD manifest's `library_path` loads, by the Vulkan loader's rules, or None when there is none:
    absolute as is, with a slash relative to the manifest's directory, a bare name through the library search path."""
    if "/" in library:
        found = os.path.join(os.path.dirname(os.path.abspath(manifest)), library)
        return found if os.path.isfile(found) else None
    dirs = [d for d in os.environ.get("LD_LIBRARY_PATH", "").split(":") if d]
    dirs += sorted(str(d) for d in Path("/usr/lib").glob("*-linux-gnu*")) + list(LIBRARY_DIRS)
    for directory in dirs:
        if os.path.isfile(candidate := os.path.join(directory, library)):
            return candidate
    for program in ("ldconfig", "/sbin/ldconfig", "/usr/sbin/ldconfig"):
        try:
            cache = clock.run([program, "-p"], 10, capture_output=True, text=True).stdout
        except (OSError, subprocess.TimeoutExpired):
            continue
        for line in cache.splitlines():
            name, _, target = line.strip().partition(" => ")
            if name.split(" ", 1)[0] == library and os.path.isfile(target):
                return target
        break
    return None


def software_rendering_env(env: dict[str, str], icd: str) -> None:
    """Make lavapipe the process's only Vulkan driver and llvmpipe its GL, dropping any inherited device selection."""
    for name in [name for name in env if name.startswith(GPU_SELECTION_PREFIXES)]:
        del env[name]
    env.pop(LAVAPIPE_ICD_VARIABLE, None)  # the harness's, not the instance's
    env["VK_DRIVER_FILES"] = icd
    env["VK_ICD_FILENAMES"] = icd  # the loader's name for it before 1.3.234
    env["LIBGL_ALWAYS_SOFTWARE"] = "1"
    env["MESA_SHADER_CACHE_DISABLE"] = "true"  # its nice-19 writer thread can hold up exit under load
    if vendor := mesa_egl_vendor():
        env[EGL_VENDOR_VARIABLE] = vendor


def wait_for_unix_socket(
    path: str, process: subprocess.Popen[bytes], timeout: float, log: Path, label: str = "weston"
) -> None:
    deadline = clock.monotonic() + timeout
    while True:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
            try:
                probe.connect(path)
                return
            except OSError as error:
                last = error
        if clock.monotonic() >= deadline:
            raise LaunchError(f"{label} socket {path} not accepting after {timeout}s ({last}):\n{_tail(log)}")
        try:
            code = process.wait(timeout=POLL_INTERVAL)
        except subprocess.TimeoutExpired:
            continue
        raise LaunchError(f"{label} exited with {code} before serving {path}:\n{_tail(log)}")


def stop_headless(
    compositor: subprocess.Popen[bytes] | None, session_bus: subprocess.Popen[bytes] | None, root: Path, ui: Any = None
) -> str | None:
    """Stop the a11y status helper, compositor and bus, wait for clients, and return any cleanup problems."""
    ui_problem = ui.close() if ui is not None else None
    if compositor is None and session_bus is None:
        return ui_problem
    problems = [
        problem
        for process, label, log in (
            (compositor, "Xvfb" if ui is not None else "weston", root / ("xvfb.log" if ui is not None else "weston.log")),
            (session_bus, "dbus-daemon", root / "dbus.log"),
        )
        if process is not None and (problem := _stop_helper(process, label, log))
    ]
    if ui_problem:
        problems.insert(0, ui_problem)
    # Weston's desktop-shell helper exits on its own once the socket closes.
    runtime_dir = os.fspath(root / RUNTIME_DIR_NAME)
    deadline = clock.monotonic() + STOP_TIMEOUT
    while (left := find_headless_leftovers(runtime_dir)) and clock.monotonic() < deadline:
        threading.Event().wait(POLL_INTERVAL)
    if left:
        described = ", ".join(f"{pid} {command}" for pid, _, command in left)
        problems.append(f"compositor or bus processes left under XDG_RUNTIME_DIR {runtime_dir}: {described}")
    return "; ".join(problems) or None


def _stop_helper(process: subprocess.Popen[bytes], label: str, log: Path) -> str | None:
    if (code := process.poll()) is not None:
        return f"{label} pid {process.pid} had already exited with {code}:\n{_tail(log)}"
    if _terminate(process):
        return f"{label} pid {process.pid} ignored SIGTERM for {STOP_TIMEOUT}s and was killed"
    return None


def _note_headless_stop(
    error: BaseException,
    compositor: subprocess.Popen[bytes] | None,
    session_bus: subprocess.Popen[bytes] | None,
    root: Path,
    ui: Any = None,
) -> None:
    if (problem := stop_headless(compositor, session_bus, root, ui)) is not None:
        error.add_note(problem)


def find_headless_leftovers(runtime_dir: str) -> list[tuple[int, str, str]]:
    """(pid, name, command) of weston, its clients, Xvfb and dbus-daemon carrying this instance's runtime dir."""
    marker = f"XDG_RUNTIME_DIR={runtime_dir}"
    return [
        (pid, name, command)
        for pid, name, command, words in processes()
        if name.startswith(HEADLESS_HELPERS) and marker in words
    ]


def _tail(log: Path, lines: int = 20) -> str:
    try:
        return "\n".join(log.read_text(errors="replace").splitlines()[-lines:])
    except OSError:
        return ""


def _leftovers_error(
    live_dir: str, steps: Iterable[str] = (), vocabulary: Vocabulary = LIVE
) -> LeftoverProcesses | None:
    # A killed per-session daemon (the reference's) is confirmed gone by its socket and still exits for a moment after; a session server stops
    # by itself once its last session and client are gone, after its idle grace.
    deadline = clock.monotonic() + LEFTOVER_GRACE + vocabulary.server_idle
    while (leftovers := find_leftovers(live_dir, vocabulary)) and clock.monotonic() < deadline:
        threading.Event().wait(POLL_INTERVAL * 4)
    if not leftovers:
        return None
    # Cut: on macOS the command carries the whole `ps -E` environment.
    described = ", ".join(f"{pid} {command[:300]}" for pid, _, command in leftovers)
    reaping = f"; reaping: {'; '.join(steps)}" if steps else ""
    return LeftoverProcesses(f"processes left under {vocabulary.directory_variable} {live_dir}: {described}{reaping}")


# Where a run keeps each stopped instance's logs (the harness's app.log and the app's own state-dir log), named after
# the test that ran it; unset, they go with the root. CI's Windows job sets it, since its roots go with the runner.
KEEP_LOGS_VARIABLE = "CONFORMANCE_KEEP_LOGS"
# The app's own log in its state dir (crates/ngterm-app/src/logging.rs).
APP_STATE_LOGS = ("ngterm.log", "ngterm.log.1")


def keep_logs(instance: Instance) -> None:
    """Copies the instance's logs into `CONFORMANCE_KEEP_LOGS` when it is set, before the root goes."""
    target = os.environ.get(KEEP_LOGS_VARIABLE)
    if not target:
        return
    test = os.environ.get("PYTEST_CURRENT_TEST", "outside-a-test").rsplit(" ", 1)[0]
    name = re.sub(r"[^A-Za-z0-9_.-]+", "_", test)[-150:] + "." + instance.root.name
    directory = Path(target) / name
    sources = [instance.log, *(instance.state_dir / log for log in APP_STATE_LOGS)]
    for source in sources:
        if source.is_file():
            directory.mkdir(parents=True, exist_ok=True)
            with contextlib.suppress(OSError):
                shutil.copy2(source, directory / source.name)


def _remove_root(root: Path) -> None:
    """The instance root, gone; on Windows, where a file another process still has open cannot be removed, retried
    while a process the app left goes (its tree was reaped just before)."""
    deadline = clock.monotonic() + (REAP_TREE_GRACE if WINDOWS else 0)
    while True:
        shutil.rmtree(root, ignore_errors=True)
        if not root.exists() or clock.monotonic() >= deadline:
            return
        threading.Event().wait(POLL_INTERVAL * 4)


def _absolute(path: Path | None) -> Path | None:
    return Path(os.path.abspath(path)) if path is not None else None


def make_root() -> Path:
    return Path(tempfile.mkdtemp(prefix="agt-", dir=TEMP_PARENT))


def _spawn(
    command: list[str],
    env: dict[str, str],
    log: Path,
    mode: str,
    console: bool = False,
    job: winproc.Job | None = None,
) -> subprocess.Popen[bytes]:
    with open(log, mode) as sink:
        return _popen(
            command,
            job,
            env=env,
            cwd=env["HOME"],
            stdin=subprocess.DEVNULL,
            stdout=sink,
            stderr=subprocess.STDOUT,
            **_own_group(console),
        )


def _popen(command: Sequence[str] | str, job: winproc.Job | None, **options: Any) -> subprocess.Popen[bytes]:
    """`subprocess.Popen(command, **options)`; with a Windows `job`, started suspended and resumed inside it
    (`winproc.Job.hold`), so its own `main` sees the job (`ngterm_core::coverage::own_profile_in_killing_job`)."""
    if job is None:
        return subprocess.Popen(command, **options)
    options["creationflags"] = options.get("creationflags", 0) | winproc.CREATE_SUSPENDED
    process = subprocess.Popen(command, **options)
    job.hold(process)
    return process


def _own_group(console: bool = False) -> dict[str, Any]:
    """A session of its own on POSIX; on Windows a process group of its own, so no console Ctrl event of the harness's
    reaches it, and with `console` a hidden console of its own too: the stop sends that group Ctrl+Break
    (`Instance.console_quit`)."""
    if not WINDOWS:
        return {"start_new_session": True}
    if not console:
        return {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
    hidden = subprocess.STARTUPINFO(dwFlags=subprocess.STARTF_USESHOWWINDOW, wShowWindow=subprocess.SW_HIDE)
    flags = subprocess.CREATE_NEW_CONSOLE | subprocess.CREATE_NEW_PROCESS_GROUP
    return {"creationflags": flags, "startupinfo": hidden}


def _prepare_tree(
    root: Path,
    home: Path,
    state: Path,
    ghostty_config: str,
    settings: Mapping[str, Any] | None = None,
    first_run: bool = False,
) -> None:
    for directory in (home / ".claude", home / ".codex", state / "config"):
        directory.mkdir(parents=True)
    # `FirstRunWelcome.hasPriorState` reads this directory: its presence skips the welcome dialog.
    if not first_run:
        (state / "windows").mkdir()
    (state / "config" / "ghostty.conf").write_text(ghostty_config)
    (home / ".profile").write_text(SHELL_PROFILE)
    if SHELL_RC is not None:
        (home / SHELL_RC).write_text(SHELL_PROFILE)
    if settings is not None:
        (state / "settings.json").write_text(json.dumps(settings))


def write_noop_launchers(config_home: Path, data_home: Path) -> None:
    types = ";".join(NOOP_MIME_TYPES)
    # Absolute: xdg-utils resolves Exec's first word to a file and skips an entry naming a shell builtin.
    noop = shutil.which("true", path=MINIMAL_PATH) or "true"
    applications = data_home / "applications"
    applications.mkdir(parents=True, exist_ok=True)
    (applications / NOOP_DESKTOP_ID).write_text(
        f"[Desktop Entry]\nType=Application\nName=agterm conformance no-op\nExec={noop} %u\nNoDisplay=true\n"
        f"MimeType={types};\n"
    )
    entries = "".join(f"{mime}={NOOP_DESKTOP_ID};\n" for mime in NOOP_MIME_TYPES)
    config_home.mkdir(parents=True, exist_ok=True)
    (config_home / "mimeapps.list").write_text(f"[Default Applications]\n{entries}\n[Added Associations]\n{entries}")


def _claim_app_id(app_id: str) -> None:
    with _app_ids_lock:
        if app_id in _app_ids_in_use:
            raise LaunchRefused(f"the app id {app_id} is already used by a running instance")
        _app_ids_in_use.add(app_id)


def _release_app_id(app_id: str | None) -> None:
    if app_id is not None:
        with _app_ids_lock:
            _app_ids_in_use.discard(app_id)


def wait_for_socket(instance: Instance, timeout: float) -> dict[str, Any]:
    """Poll `version` until it answers; the process wait doubles as the poll interval and an exit check."""
    deadline = clock.monotonic() + timeout
    last: Exception | None = None
    while True:
        try:
            per_request = max(POLL_INTERVAL, min(2.0, deadline - clock.monotonic()))
            response = instance.client(timeout=per_request).request("version")
        except (ConnectFailed, NoResponse, ClientTimeout) as error:
            last = error
        else:
            if response.ok:
                return response.result or {}
            raise LaunchError(f"version refused during launch: {response.error!r}")
        if clock.monotonic() >= deadline:
            raise NotServing(
                f"socket {instance.socket} not serving after {timeout}s ({last}); app log:\n{instance.log_tail()}"
            )
        try:
            code = instance.process.wait(timeout=POLL_INTERVAL)
        except subprocess.TimeoutExpired:
            continue
        raise LaunchError(f"app exited with {code} before serving {instance.socket}; app log:\n{instance.log_tail()}")


def reap_live_sessions(instance: Instance, settle: float = REAP_SETTLE) -> list[str]:
    """Best effort over the protocol; returns what it did, for the leftover check to report with what survived.

    Re-lists after every kill: killing a left pane promotes its split survivor into the left slot, so a
    selector read before the kill no longer names that survivor. A claimed daemon the host does not list yet
    (`observation: absent`, as right after it starts) refuses a kill as not running, and a `pendingClose` one
    refuses it outright, so both are waited for until `settle` runs out. A session with companions starts its shell
    again when its last pane exits (upstream's respawn on last pane exit), under the same daemon name with another
    leader, so a daemon listed with a leader not yet killed is killed again, `REAP_KILLS` times at most. A scratch
    daemon, which `live.kill` refuses, ends with its session, after the panes (`_end_daemon`); the scratch of an
    unindexed window stays for the stop's session-server fallback.
    """
    steps: list[str] = []
    deadline = clock.monotonic() + settle
    try:
        steps.append(f"listed: {_listed(instance)}")
        tried: set[tuple[str, Any]] = set()
        while True:
            entry, waiting = _next_claimed(instance, tried, clock.monotonic() < deadline)
            if entry is None:
                if not waiting:
                    break
                threading.Event().wait(POLL_INTERVAL)
                continue
            tried.add(_kill_key(entry))
            steps.append(_end_daemon(instance, entry))
        prune_command = instance.vocabulary.command("live.prune")
        prune = instance.request(prune_command)
        if not prune.ok:
            steps.append(f"{prune_command}: {prune.error}")
        steps.append(f"left listed: {_listed(instance)}")
    except ClientError as error:
        steps.append(f"reaping: {error}")
    return steps


def _end_daemon(instance: Instance, entry: dict[str, Any]) -> str:
    """Ends one claimed daemon; the step to report. `live.kill` takes only a left or right pane (upstream's
    `killArguments`), so a scratch daemon ends with its session, which a single-target `session.close` closes at once.
    `session.close` finds a session only in an open window, so a closed one is opened again first."""
    window = {"window": entry["windowID"]} if entry.get("windowID") else {}
    if entry["pane"] in KILLABLE_PANES:
        command = instance.vocabulary.command("live.kill")
        response = instance.request(command, entry["sessionID"], pane=entry["pane"], force=True, **window)
    else:
        if refused := _reopen(instance, entry):
            return refused
        command = "session.close"
        response = instance.request(command, entry["sessionID"], **window)
    return f"{command} {_daemon_key(entry)}: {'ok' if response.ok else response.error}"


def _reopen(instance: Instance, entry: dict[str, Any]) -> str | None:
    """Opens the closed window of a row; the step of its refusal, else None."""
    if entry.get("windowState") != "closed" or not entry.get("windowID"):
        return None
    response = instance.request("window.select", entry["windowID"])
    return None if response.ok else f"window.select {entry['windowID']} for {_daemon_key(entry)}: {response.error}"


def _listed(instance: Instance) -> str:
    listing = instance.request(instance.vocabulary.command("live.list"))
    inventory = _inventory(listing, instance.vocabulary)
    entries = inventory.get("entries") if isinstance(inventory, dict) else None
    if not isinstance(entries, list):
        return f"no inventory ({listing.error})"
    rows = [f"{e.get('daemon')} {e.get('state')}/{e.get('observation')}" for e in entries if isinstance(e, dict)]
    return ", ".join(rows) or "nothing"


def _inventory(listing: Response, vocabulary: Vocabulary) -> Any:
    """The `live.list` inventory a reply carries under the vocabulary's result key; None for a refusal."""
    return (listing.result or {}).get(vocabulary.result_key) if listing.ok else None


def _lists_daemons(instance: Instance) -> bool:
    try:
        listing = instance.request(instance.vocabulary.command("live.list"))
    except ClientError:
        return False
    inventory = _inventory(listing, instance.vocabulary)
    return bool(isinstance(inventory, dict) and inventory.get("entries"))


def _next_claimed(instance: Instance, tried: set[str], wait_absent: bool) -> tuple[dict[str, Any] | None, bool]:
    """The next claimed daemon to kill, and whether one not yet killable is still worth waiting for."""
    inventory = _inventory(instance.request(instance.vocabulary.command("live.list")), instance.vocabulary)
    entries = inventory.get("entries") if isinstance(inventory, dict) else None
    waiting = False
    # Panes first: killing a session's last pane can close it, and its scratch daemon with it.
    for entry in sorted(entries if isinstance(entries, list) else [], key=_scratch_last):
        # A closed session's daemon outlives it for the undo window (3s upstream), then the app kills it.
        if wait_absent and isinstance(entry, dict) and entry.get("state") == "pendingClose":
            waiting = True
        if (
            isinstance(entry, dict)
            and entry.get("state") == "claimed"
            and entry.get("sessionID")
            and entry.get("pane")
            and _kill_key(entry) not in tried
            and sum(key[0] == _daemon_key(entry) for key in tried) < REAP_KILLS
        ):
            if wait_absent and entry.get("observation") == "absent":
                waiting = True
                continue
            return entry, False
    return None, waiting


def _scratch_last(entry: Any) -> bool:
    return isinstance(entry, dict) and entry.get("pane") not in KILLABLE_PANES


def _daemon_key(entry: dict[str, Any]) -> str:
    return str(entry.get("daemon") or (entry["sessionID"], entry["pane"], entry.get("windowID")))


def _kill_key(entry: dict[str, Any]) -> tuple[str, Any]:
    """A daemon as one kill ends it: a respawned one keeps its name under another leader."""
    return _daemon_key(entry), entry.get("leaderPID")


def _terminate(process: subprocess.Popen[bytes]) -> bool:
    if process.poll() is not None:
        return False
    process.send_signal(signal.SIGTERM)
    try:
        clock.wait_process(process, STOP_TIMEOUT)
        return False
    except subprocess.TimeoutExpired:
        process.kill()
        clock.wait_process(process, STOP_TIMEOUT)
        return True


def _terminate_app(instance: Instance) -> str | None:
    """SIGTERM the app; the StopError message when it outlives STOP_TIMEOUT, else None.

    An app that stalls gets its threads snapshotted into its log and SIGABRT, so the system writes a core naming the
    stalled step, then SIGKILL once ABORT_GRACE runs out. Weston and the session bus keep the plain `_terminate`.
    Windows has neither: `_end_windows_app`.
    """
    process = instance.process
    if process.poll() is not None:
        return None
    if WINDOWS:
        return _end_windows_app(instance)
    process.send_signal(signal.SIGTERM)
    try:
        clock.wait_process(process, STOP_TIMEOUT)
        # the app's quit ends in `exit_now`, which writes its profile; a death by the signal itself writes none
        llvm_profiles.record_if_signalled(
            process.pid, process.args[0], process.returncode, "stop: died of SIGTERM", terminated=True
        )
        return None
    except subprocess.TimeoutExpired:
        pass
    snapshot = thread_snapshot(process.pid)
    process.send_signal(signal.SIGABRT)
    llvm_profiles.record_lost(process.pid, process.args[0], "stop: SIGABRT after outliving SIGTERM")
    outlived_kill = ""
    try:
        clock.wait_process(process, ABORT_GRACE)
    except subprocess.TimeoutExpired:
        process.kill()
        try:
            clock.wait_process(process, STOP_TIMEOUT)
        except subprocess.TimeoutExpired:
            # Uninterruptible sleep, a driver call say: the snapshot taken before SIGABRT names where.
            outlived_kill = f" nor within {STOP_TIMEOUT}s of SIGKILL"
    # Appended once the app is gone (or stuck in the kernel): a first launch's stdout is not opened for appending, so a
    # later write of the app would land on top of the snapshot.
    try:
        with open(instance.log, "a", errors="replace") as sink:
            sink.write(snapshot)
        written, unwritten = f"thread snapshot in {instance.log}", ""
    except OSError as error:
        # The snapshot is what names the stalled step: carried in the message when the log takes no write.
        written, unwritten = f"thread snapshot not written to {instance.log} ({error}), below", f"\n{snapshot}"
    return (
        f"pid {process.pid} did not exit within {STOP_TIMEOUT}s of SIGTERM{outlived_kill}; {written}; "
        f"core requested ({_core_hint(process.pid)}){unwritten}"
    )


def _end_windows_app(instance: Instance) -> str | None:
    """The Windows quit: the session's end asked of the app's quit window (`winproc.ask_to_end`), SIGTERM's
    counterpart for a GUI process, which takes no console Ctrl event, or Ctrl+Break to an app on a console of its own
    (`Instance.console_quit`). An app without either, or still running STOP_TIMEOUT after it, is ended by its pid and
    reported; an app that outlived its quit gets its threads' stacks (`winproc.thread_stacks`) into its log first."""
    process = instance.process
    asked = False
    unsent = None
    if instance.console_quit:
        unsent = winproc.console_ctrl_break(process.pid, STOP_TIMEOUT)
        asked = unsent is None
        # An app that ended by itself has no console left to attach to.
        if not asked and process.poll() is not None:
            return None
    elif instance.quit_window_class is not None:
        deadline = clock.monotonic() + QUIT_WINDOW_WAIT
        # The window opens with the app's quit handlers; a launch still starting may not have it yet.
        while not (asked := winproc.ask_to_end(process.pid, instance.quit_window_class)):
            if process.poll() is not None:
                return None
            if clock.monotonic() >= deadline:
                break
            threading.Event().wait(POLL_INTERVAL)
    snapshot = None
    if asked:
        try:
            clock.wait_process(process, STOP_TIMEOUT)
            return None
        except subprocess.TimeoutExpired:
            snapshot = winproc.thread_stacks(process.pid)
    process.kill()
    llvm_profiles.record_lost(process.pid, process.args[0], "stop: ended by its pid (TerminateProcess)")
    try:
        clock.wait_process(process, STOP_TIMEOUT)
        outlived = ""
    except subprocess.TimeoutExpired:
        outlived = f", and it outlived TerminateProcess by {STOP_TIMEOUT}s"
    quit = "its console's Ctrl+Break" if instance.console_quit else "the session's end"
    if asked:
        why = f"did not exit within {STOP_TIMEOUT}s of {quit}"
    elif instance.console_quit:
        why = f"took no Ctrl+Break on its console ({unsent})"
    else:
        why = f"showed no {instance.quit_window_class or 'quit'} window to ask the quit of"
    if snapshot is None:
        return f"pid {process.pid} {why}; ended by its pid{outlived}"
    header = f"--- conformance: pid {process.pid} {why}; its threads:\n"
    try:
        with open(instance.log, "a", errors="replace") as sink:
            sink.write(header + snapshot)
        written, unwritten = f"thread stacks in {instance.log}", ""
    except OSError as error:
        written, unwritten = f"thread stacks not written to {instance.log} ({error}), below", f"\n{snapshot}"
    return f"pid {process.pid} {why}; ended by its pid{outlived}; {written}{unwritten}"


def reap_process_tree(instance: Instance) -> None:
    """Windows: what is left of every app process launched on the instance's root and its descendants (its panes'
    programs and ConPTY hosts, a session server and its sessions) gets REAP_TREE_GRACE to end by itself, then is ended
    by pid, each re-checked by its creation time first, never by image name; the instance's Job object then ends
    whatever is still in it, a program whose parent chain no longer leads to the app included. Each process of the
    build that either kill ends is recorded as lost (`llvm_profiles.record_lost`). A no-op elsewhere,
    where a pane's program ends with its pty and the leftover check names what a live session left."""
    if WINDOWS:
        try:
            _end_tree(instance.launched, REAP_TREE_GRACE)
        finally:
            if instance.job is not None:
                for pid, path in instance.job.close():
                    llvm_profiles.record_lost(pid, path, "reap: ended by the instance's job (TerminateJobObject)")


def _new_job() -> winproc.Job | None:
    """A Job object for an app process and what it starts (`_popen`); None when the system refused one."""
    try:
        return winproc.Job()
    except OSError:
        return None


def _end_tree(launched: Iterable[tuple[subprocess.Popen[bytes], int | None]], grace: float) -> None:
    roots = [
        winproc.Process(process.pid, 0, os.path.basename(process.args[0]), created) for process, created in launched
    ]
    deadline = clock.monotonic() + grace
    while True:
        left = [process for process in [*roots, *winproc.descendants(roots)] if winproc.alive(process)]
        if not left or clock.monotonic() >= deadline:
            break
        threading.Event().wait(POLL_INTERVAL * 4)
    for process in left:
        # one that exited by itself since the snapshot wrote its profile
        if winproc.terminate(process):
            llvm_profiles.record_lost(process.pid, process.name, "reap: ended by its pid (TerminateProcess)")


def thread_snapshot(pid: int) -> str:
    """Best effort: each thread's id, name, state and the kernel function it sleeps in, read from /proc."""
    header = f"--- conformance: pid {pid} outlived SIGTERM by {STOP_TIMEOUT}s; its threads:\n"
    try:
        tasks = sorted((PROC_ROOT / str(pid) / "task").iterdir(), key=lambda task: (len(task.name), task.name))
    except OSError as error:
        return f"{header}  thread snapshot unavailable: {error}\n"
    lines = [
        f"  tid={task.name} comm={_proc_line(task / 'comm')} state={_proc_state(task)} "
        f"wchan={_proc_line(task / 'wchan')}\n"
        for task in tasks
    ]
    return header + "".join(lines)


def _proc_line(path: Path) -> str:
    try:
        return path.read_text(errors="replace").strip() or "-"
    except OSError:
        return "?"


def _proc_state(task: Path) -> str:
    try:
        status = (task / "status").read_text(errors="replace")
    except OSError:
        return "?"
    return next((line.split(":", 1)[1].strip() for line in status.splitlines() if line.startswith("State:")), "?")


def _core_hint(pid: int) -> str:
    if sys.platform == "darwin":
        return f"a crash report for pid {pid} in ~/Library/Logs/DiagnosticReports"
    return f"coredumpctl info {pid}"


def find_leftovers(live_dir: str, vocabulary: Vocabulary = LIVE) -> list[tuple[int, str, str]]:
    """(pid, name, command) of this instance's live-session processes: under a vocabulary with a session server, that
    server (`<server> server <live_dir>`) and every process carrying the socket directory in the directory variable
    (`NGTERM_LIVE_DIR`: its sessions' programs and their attach clients); else the vocabulary's daemon processes
    (`daemon_names`) carrying it or hosting it (`hosts`)."""
    marker = f"{vocabulary.directory_variable}={live_dir}"
    if WINDOWS:
        return _windows_leftovers(live_dir, vocabulary)
    if vocabulary.server is not None:
        return [
            (pid, name, command)
            for pid, name, command, words in processes()
            if marker in words or serves_namespace(words, live_dir, vocabulary.server)
        ]
    return [
        (pid, name, command)
        for pid, name, command, words in processes()
        if name in vocabulary.daemon_names
        and (marker in words or (vocabulary.hosts is not None and vocabulary.hosts(words, live_dir)))
    ]


def _windows_leftovers(live_dir: str, vocabulary: Vocabulary) -> list[tuple[int, str, str]]:
    """Windows: the namespace's session server, found by its argv, and every process descending from it (its sessions'
    programs and their ConPTY hosts)."""
    if vocabulary.server is None:
        return []
    table = winproc.processes()
    servers: list[tuple[winproc.Process, list[str]]] = []
    for process in table:
        if program_name(process.name) != vocabulary.server:
            continue
        words = winproc.command_line(process.pid)
        if words is not None and serves_namespace(words, live_dir, vocabulary.server):
            servers.append((process, words))
    found = [(process.pid, process.name, " ".join(words)) for process, words in servers]
    sessions = winproc.descendants((process for process, _ in servers), table)
    found += [(process.pid, process.name, process.name) for process in sessions]
    return found


def session_servers(live_dir: str, vocabulary: Vocabulary = LIVE) -> list[int]:
    """The pids of the session servers of `live_dir`'s namespace (`<server> server <live_dir>`); none under a
    vocabulary with no session server."""
    server = vocabulary.server
    if server is None:
        return []
    return [
        pid for pid, name, _, words in processes()
        if program_name(name) == server and serves_namespace(words, live_dir, server)
    ]


def program_name(path: str) -> str:
    """The program a path names: its file name, on Windows case-folded and without `.exe`."""
    name = os.path.basename(path)
    return name.lower().removesuffix(".exe") if WINDOWS else name


def serves_namespace(words: Iterable[str], live_dir: str, server: str) -> bool:
    """`<server> server <live_dir>`, the argv a session server of that namespace runs with (its environment carries
    no `NGTERM_*`: the spawn drops them). On Windows paths compare as the file system does, ignoring case."""
    words = list(words)
    if len(words) < 3 or program_name(words[0]) != server or words[1] != "server":
        return False
    if WINDOWS:
        return os.path.normcase(words[2]) == os.path.normcase(live_dir)
    return words[2] == live_dir


@dataclass(frozen=True)
class ProcessIdentity:
    """The running image's resolved path, and argv followed by the environment (one `ps -E` line split on macOS)."""

    executable: str
    words: tuple[str, ...]


def process_identity(pid: int) -> ProcessIdentity | None:
    """None when the process is gone or unreadable."""
    if os.path.isdir("/proc/self"):
        try:
            executable = os.readlink(f"/proc/{pid}/exe").removesuffix(" (deleted)")
            words = _proc_words(pid)
        except OSError:
            return None
    else:
        executable = _darwin_pidpath(pid)
        line = subprocess.run(
            ["ps", "-E", "-ww", "-o", "command=", "-p", str(pid)], capture_output=True, text=True, check=False
        ).stdout.strip()
        if executable is None or not line:
            return None
        words = tuple(line.split(" "))
    return ProcessIdentity(os.path.realpath(executable), words)


def _darwin_pidpath(pid: int) -> str | None:
    import ctypes

    buffer = ctypes.create_string_buffer(4096)  # PROC_PIDPATHINFO_MAXSIZE
    length = ctypes.CDLL(None).proc_pidpath(ctypes.c_int(pid), buffer, ctypes.c_uint32(len(buffer)))
    return buffer.value.decode(errors="replace") if length > 0 else None


def processes() -> Iterable[tuple[int, str, str, list[str]]]:
    """(pid, program name, command, words) for every readable process: the words are its argv, then its environment
    where the OS lets another process read it (not on Windows)."""
    if WINDOWS:
        yield from _windows_processes()
    elif os.path.isdir("/proc/self"):
        yield from _proc_processes()
    else:
        yield from _ps_processes()


def _windows_processes() -> Iterable[tuple[int, str, str, list[str]]]:
    """Windows keeps no process's environment where another can read it cheaply: the words are the argv alone, and a
    session server's sessions are found as its descendants instead (`find_leftovers`)."""
    for process in winproc.processes():
        words = winproc.command_line(process.pid)
        if words is None:
            continue  # gone, or another user's process
        yield process.pid, process.name, " ".join(words), words


def _proc_processes() -> Iterable[tuple[int, str, str, list[str]]]:
    for entry in os.scandir("/proc"):
        if not entry.name.isdigit():
            continue
        try:
            words = _proc_words(int(entry.name))
            executable = os.readlink(f"/proc/{entry.name}/exe")
        except OSError:
            continue  # gone, or another user's process
        executable = executable.removesuffix(" (deleted)")
        yield int(entry.name), os.path.basename(executable), executable, list(words)


def _proc_words(pid: int) -> tuple[str, ...]:
    words: list[str] = []
    for part in ("cmdline", "environ"):
        with open(f"/proc/{pid}/{part}", "rb") as source:
            words.extend(item.decode(errors="replace") for item in source.read().split(b"\0") if item)
    return tuple(words)


def _ps_processes() -> Iterable[tuple[int, str, str, list[str]]]:
    # macOS `ps -E` appends the environment to the command line for the user's own processes.
    output = subprocess.run(
        ["ps", "-E", "-ww", "-o", "pid=,command=", "-u", str(os.getuid())],
        capture_output=True,
        text=True,
        check=False,
    ).stdout
    for line in output.splitlines():
        pid, _, command = line.strip().partition(" ")
        if pid.isdigit():
            # A command line cannot tell a space inside the executable path from an argument separator.
            yield (int(pid), os.path.basename(command.split(" ", 1)[0]), command, command.split(" "))


def remove_live_dir(path: str) -> None:
    """The instance's live-session socket directory, outside its root, once nothing runs there: the reference's daemons'
    own `logs/*.log` and a stopped session server's lock file go with it; anything else keeps the directory for
    diagnosis."""
    logs = os.path.join(path, "logs")
    try:
        names = set(os.listdir(path))
        if names - {"logs"} - SERVER_NAMESPACE_FILES or os.path.islink(logs):
            return
        for name in names & SERVER_NAMESPACE_FILES:
            entry = os.path.join(path, name)
            if os.path.islink(entry) or os.path.isdir(entry):
                return
        for name in names & SERVER_NAMESPACE_FILES:
            os.unlink(os.path.join(path, name))
        if os.path.isdir(logs):
            entries = list(os.scandir(logs))
            if not all(entry.name.endswith(".log") and entry.is_file(follow_symlinks=False) for entry in entries):
                return
            for entry in entries:
                os.unlink(entry.path)
            os.rmdir(logs)
        os.rmdir(path)
    except OSError:
        pass
