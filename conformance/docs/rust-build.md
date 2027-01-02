# What a Rust build must implement for the suite

## `version` extension

`version` is the harness's readiness probe: it is polled until it answers, and an error reply fails the launch.
Its result is the reference's `app` block and its optional `installed` block, plus a `conformance` block only the
Rust build reports, and no other key (`assert_version_result` in `agterm_conformance/match.py`):

```json
{"app": {"version": "0.1.0", "commit": "abc1234"},
 "installed": {"version": "0.1.0", "commit": "abc1234"},
 "conformance": {"parityLevel": "0.45.0", "capabilities": ["posix-shell", "live-sessions"]}}
```

- `app.version`: a non-empty string; `app.commit` is optional, and the CLI's `version` prints `version (commit)`.
  `tree` carries the same object as `tree.app`.
- `installed`: the same two values read at request time from the install the app was started from (upstream's bundle
  `Info.plist`; the Rust build's staged `share/ngterm/app-BUILD`, or the bundle's plist inside a macOS app bundle),
  absent when they cannot be read. The CLI's `version` prints an `installed:` line only when it differs from `app`. It
  is not on `tree`. Its tests rewrite the file of a private install the adapter lays out
  (`launch(private_install=True)`, `Adapter.write_installed`).
- `conformance.parityLevel`: the upstream version whose behavior the build claims, a dotted version with an optional
  `v` (no suffix such as `-beta`).
  A test marked `since(V)` above it skips as `not-yet-at-level`, and `--must-pass` excuses that skip
  (conformance/README.md > Markers).
  The Rust build claims `0.45.0` (`PARITY_LEVEL` in `ngterm-proto`), raised after the release's feature ports.
  The catalog independently names the reference release: a mechanical catalog bump does not raise the Rust claim.
  Tests through v0.45.0 are eligible at this level; capabilities and host requirements still govern execution.
  A case that `ported_ahead` collects again also runs below its level (conformance/README.md > Markers).
- `conformance.capabilities`: names from the vocabulary below; a test whose `requires` names one missing skips as
  `unsupported`.
  Names outside the vocabulary match nothing.
- A missing `conformance` block, or a run without `--bin`, puts the build below every level: every test skips and
  parity reads 0%.
  A malformed block fails the launch.
- The profile is read once per run, from the first instance launched, or from a probe launch.

## Launch contract

The harness execs the binary with:

- `HOME`, `XDG_{CONFIG,DATA,STATE,CACHE}_HOME`, `NGTERM_STATE_DIR` and `NGTERM_CONTROL_SOCKET` under a fresh
  `/tmp/agt-*` root; the build binds the control socket at `NGTERM_CONTROL_SOCKET` (under 104 bytes);
- on Linux, a unique `NGTERM_APP_ID` it must use as its application id, a private `XDG_RUNTIME_DIR`, and
  `WAYLAND_DISPLAY`/`DBUS_SESSION_BUS_ADDRESS` naming the instance's own headless weston and bus;
- `SHELL=/bin/sh`, `PATH=/usr/bin:/bin`, and `<state>/config/ghostty.conf` holding `command = /bin/sh`,
  `copy-on-select = false` and `clipboard-write = deny`;
- `<state>/windows` present, which skips the first-run welcome, and `<state>/settings.json` when a test seeds settings.

The Rust build (GPUI) gets, on top of that:

- `VK_DRIVER_FILES` (and `VK_ICD_FILENAMES`) naming lavapipe's ICD manifest alone, `LIBGL_ALWAYS_SOFTWARE=1`,
  Mesa's EGL vendor, and no inherited `VK_*`, `WGPU_*`, `__NV_*`, `__GLX_*`, `DRI_PRIME` or `MESA_LOADER_*`: it renders
  on lavapipe and llvmpipe only, never on the machine's GPU driver, and a launch without lavapipe fails;
- a headless weston started with `--fake-seat`, since GPUI needs a `wl_seat`: weston 15.0 or later (the system's, or
  the one `scripts/build-weston.sh` vendors where the system's is older).

A Linux ui instance (one a `tests/ui` module launches: its module fixtures, `launch()`, `relaunch`) runs on X11
instead, since Wayland gives a client neither global coordinates nor input injection (`agterm_conformance/linux_ui.py`):

- once per run, before the first ui test, the harness starts a private session bus with `at-spi-bus-launcher` on it
  (the a11y bus) and `at-spi2-registryd`, turns `org.a11y.Status.IsEnabled` on, sets its own `AT_SPI_BUS_ADDRESS` to
  that bus before `Atspi.init()` (libatspi binds one a11y bus per process) and reaps all three at the session's end;
- per instance, its own `Xvfb -displayfd` (no TCP, the weston instances' screen size, no window manager) and its own
  session bus, on which a helper (`a11y_status.py`) answers `org.a11y.Bus.GetAddress` with the run's bus and
  `IsEnabled` true, as AccessKit asks before it publishes;
- the env: `DISPLAY` the instance's Xvfb, `GDK_BACKEND=x11`, `AT_SPI_BUS_ADDRESS` the run's, `GSETTINGS_BACKEND=memory`,
  no `WAYLAND_DISPLAY` or `XAUTHORITY`. `XCURSOR_PATH` and `XCURSOR_THEME` name the cursor theme that the harness
  writes under the root (`agterm_conformance/cursor_theme.py`), thus no test depends on a cursor theme of the host.
  `check_launch_env` lets exactly these through and refuses any other display, a11y address or cursor theme.

The build publishes its AccessKit tree there (GPUI's X11 backend, `accesskit_unix`) with each node's author id as its
`AccessibleId` and screen extents (`build/patches/gpui-pre-linux/0005-a11y-window-bounds.patch` reports the window's
bounds to AccessKit); the `atspi` driver finds the application by the instance's pid and sends XTest input to the
instance's display. Rendering stays on lavapipe.

On Windows (`tools/run-windows.sh`) the launch differs where the OS does:

- the control socket's path is the identity, and the build serves the named pipe it names
  (`ngterm_core::paths::control_pipe_name`; `agterm_conformance/transport.py` derives the same name);
- `LOCALAPPDATA` and `APPDATA` lie under the root with `HOME`, a unique `NGTERM_APP_ID` names the single instance, and
  the live-session namespace is `<LOCALAPPDATA>\ngterm\live\<hash>` over the state dir's realpath
  (`live_socket_directory`), its server `ngterm-session.exe server <that dir>`;
- no `SHELL`; `PATH` is the system directories alone (`System32`, the Windows directory, `Wbem`), so the login shell
  is the inbox Windows PowerShell; the ghostty config's `command` is Git for Windows' `sh.exe` (absolute) in place of
  `/bin/sh`;
- no compositor, bus or lavapipe: the build renders through DirectX on the machine's adapter;
- the quit is the session's end (the Restart Manager's `WM_QUERYENDSESSION`, then `WM_ENDSESSION` with
  `ENDSESSION_CLOSEAPP`) posted to the build's hidden `ngterm-system-window`, which must quit within the same 10
  seconds; the app's process tree is then ended by pid, and the Job object holding the app's processes is closed.

SIGTERM must quit without a prompt within 10 seconds. Of that time, the Rust build gives a slow disk 1 second and a page
worker that does not answer 1 second.
Live sessions keep their sockets in a namespace directory named by the FNV-1a 64 hash (`%016x`, lowercase hex) over
the UTF-8 bytes of the state dir's realpath, with a leading `/private` dropped on macOS when the shorter path exists:
the Rust build's session server in `/tmp/ngterm-live-<hash>` (`live_socket_directory` in
`agterm_conformance/vocabulary.py`), the Swift reference's daemons in upstream's own directory
(`upstream_socket_directory` in `agterm_conformance/impls/swift_macos.py`); the adapter's vocabulary names it, prefixed
with the adapter's `app_dir_name` (the instance's `live_dir`). The Rust build's one server per instance runs as
`ngterm-session server <that dir>`, and its sessions' programs and their attach clients carry
`NGTERM_LIVE_DIR=<that dir>`; every daemon or session-host process of the reference carries its vocabulary's directory
variable. One left running after the stop fails it (the server gets its idle
grace to stop by itself once its sessions are reaped).
The CLI (`agtermctl` for the Swift build, `ngtermctl` for the Rust one: `Adapter.ctl_name`) is taken from `--ctl`,
else from beside `--bin`.

## Capability vocabulary

Source of truth: `CAPABILITIES` in `agterm_conformance/impls/base.py`; `selftests/test_docs.py` keeps this table equal
to it and to the reference's profile. `host`: claimed only where the account's login shell is zsh or fish.
A row with the reference column empty and a meaning starting `Rust-only` is an extension of the Rust build, see
Rust-only extensions below.
A capability names a divergence the platforms legitimately differ in; behavior both the reference and the Rust build
share is asserted directly, with no capability.

| capability | swift-macos | meaning |
|---|---|---|
| `posix-shell` | yes | panes run /bin/sh, so `session type` + `session.text` round-trips are deterministic |
| `live-sessions` | host | restoreMode live keeps panes in live sessions that outlive the app (upstream's per-session daemons; the Rust build's one session server per instance, ngterm-session) |
| `live-any-shell` |  | Rust-only: Live sessions in a bash or PowerShell login shell as well as upstream's zsh and fish, each started with its shell integration (Ghostty's, ngterm's own for PowerShell); claimed where the pane shell (the password-database login shell, or the one ghostty `command` names in its place) is one of them and ngterm-session is staged |
| `agent-chat` |  | Rust-only: the agent record behind the Android chat view: `ngtermctl agent hook` keeps a pane's Claude Code, Codex or Pi conversation from its hook payload, `agent.get` reads it back, `ngtermctl agent chat` streams its transcript as chat events, `ngtermctl agent commands` lists the agent's slash commands and `ngtermctl agent upload` stores a file the chat attaches |
| `pages-survive` |  | Rust-only: an HTML page lives until it is closed: a page handed to the viewer presenting a session is parked, its slot reserved and its outcome pending, when that presenter or its page helper goes, and handed again to the next presenter that speaks pages |
| `kitty-clipboard` |  | Rust-only: a program's Kitty clipboard protocol (OSC 5522) reads and writes per MIME type, refused under `clipboard-read`/`clipboard-write = deny`, asked about with a preview of their data under `ask`, a listing answered without a prompt, in a plain pane and in a Live one through the session server |
| `agterm-peer` |  | Rust-only: a Mac running upstream agterm is a remote origin too: `live tree HOST` and `live attach HOST ID` reach its `agtermctl zmx`, its panes attach through its own zmx, `agterm:HOST` and `ngterm:HOST` pin the app, and the listing and the title bar name what agterm lacks; `window remote open agterm:HOST` mirrors an agterm-server's catalog, or a window of the Mac app from v0.43.0 on |
| `web-worker-faults` |  | Rust-only, Linux: the HTML pages' engine runs in a worker process (`ngterm-web`) a launch can make misbehave (`launch(web_worker_fault=...)`): end before its hello, fail its read before it, stop reading after it, say hello only once its app is gone, answer an evaluation with a second hello, send a frame for a page the app closed, hold the answers to a page's requests until a page closes; and each page's web process lives as long as its page: a closed page's `WPEWebProcess` ends, also while its script spins, and an open or hidden page keeps its own |
| `shell-profiles` |  | Rust-only: a pane runs a shell profile (an absolute executable, its arguments and variables) in place of the login shell: Settings' `defaultShellProfile` for new sessions, a `shellProfiles` entry from the sidebar's + menu for one session, kept by the pane through splits, duplicates and restores |
| `sidebar-search` |  | Rust-only: the sidebar's session search: a field over the sidebar (`focus_sidebar_search`, Search Sessions…) keeps the sessions whose name holds its text, case-insensitive, under their workspaces (a top-level session with no workspace row), a matching companion's parent as context; Return opens the first match, Escape empties it, and the tree reads its text back as `sidebarSearch` |
| `auto-follow-skips-ended` |  | Rust-only: auto-follow never selects a blocked session that runs nothing: one whose live session was lost, or an attached row every pane of which holds its exit, since the build closes such a terminal companion row and the selection would come back at once |
| `live-attach-no-select` |  | Rust-only: `live attach HOST SESSION --no-select`, also with `--companions` (`noSelect` on `live.attach` and `live.attach.group`), adds the rows and leaves the window's selection and keyboard focus where they were |
| `split-focus-survives-relaunch` |  | Rust-only: a split's focused pane survives a relaunch (`splitFocused` in the session snapshot), so a hidden split shows the same pane after it; upstream restores every split on its left pane |
| `live-attach-one-row` |  | Rust-only: a `live attach HOST SESSION`, also with `--companions`, of an origin terminal session a row of the viewer already shows (same host, endpoint and session id) answers with that row, in the window that holds it, instead of adding a second one, and selects it unless `--no-select` is given |
| `own-updater` |  | Rust-only: ngterm's own updater in place of Sparkle: a build not installed from an official release archive (a source build, the suite's staged one too) has no update feed, so `update check` is refused before any feed is asked and `version` reports no schedule; the title bar's update button also shows the "Update needs attention" state that an earlier failed update leaves in the state directory (`update-error`) |
| `e2e-feed` |  | Rust-only: a build of the e2e suite's own, with the cargo feature `e2e-feed`: a launch can give it a release feed on 127.0.0.1 with a test signing key (`launch(release_feed=...)`); no release build has it, and the release workflow refuses one that does |
| `e2e-web-engine` |  | Rust-only, Linux: a build with `e2e-feed` whose pages download their web engine: a launch can give it a web engine fixture (`launch(web_engine=...)`) |
| `viewer-opens-urls` |  | Rust-only, Linux: a program in a session of a remote origin opens a web address through the opener a pane gets (`BROWSER`, and an `xdg-open` last on `PATH`), which runs `browser.open`, and the viewer that leads the session opens it in its own browser, a loopback address through a forward to the origin |
| `hud-text` |  | Rust-only: `session.hud.text` reads back the text the HUD's painter drew on the panel's screen (`session.overlay.text` refuses a HUD, as upstream does), so a test can wait until the panel shows its message |
| `hud-fits-pane` |  | Rust-only: a plain HUD wraps at the text columns of the widest panel its pane permits, at most 60, so a narrow pane shows each word whole; upstream wraps at 60 columns in any pane |
| `phone-fixture` |  | Rust-only: `NGTERM_SSH_FIXTURE` gives `ngtermctl phone` and Settings > Phones a directory in place of the user's home and sshd's own, so a test pairs a phone with a private sshd; upstream's release CLI reads no such variable and would edit the account's keys file |
| `window-geometry` | yes | window x/y position is settable through `window.move`, read back as `geometry` and restored |
| `window-minimize` | yes | `window.minimize` and `window.new --minimized` take effect and read back as `minimized` |
| `sidebar-min-width` | yes | `sidebar.width` narrows the sidebar down to the 160-point floor and reads that back |
| `settings-tabs-fit` | yes | each Settings tab fits its window, so the wheel scrolls none (upstream's settings rules) |
| `settings-help-on-label` | yes | the hover help of a setting can be on its label alone, not on its control |
| `tab-reaches-every-control` |  | Tab moves the keyboard through every control of the Settings popup; macOS lets it reach the text fields alone until the user turns on "Keyboard navigation" in System Settings |
| `open-menu-takes-the-click` | yes | an open menu is modal: a click beside it only closes it, so a test closes it before the next click or menu command |
| `sidebar-names-take-no-press` | yes | a sidebar row is an AppKit outline row, whose name is static text: assistive technology selects or opens the row, and the name takes no press |
| `hidden-split-holds-focus` |  | `session.focus` on a hidden split reads back as `splitFocused`; upstream's shown left pane takes the focus back while its window is key |
| `posix-command-line` | yes | a command line (an overlay's program, a scratch pane's command, a hook, a custom command) runs through `/bin/sh -c`, so a test's POSIX line runs as written; Windows runs it through `cmd.exe` |
| `posix-origin` | yes | `remote_origin` is a POSIX machine behind a real sshd, whose links a test cuts; a Windows host has one only with a guest origin (`CONFORMANCE_GUEST_ORIGIN`: `ngterm-headless` in WSL 2) |
| `desktop-origin` | yes | `remote_origin` can be the desktop app, which a guest origin has no display for |
| `cmd-command-line` |  | Rust-only, Windows: a command line (an overlay's program, a scratch pane's command, a hook, a custom command) runs as `cmd.exe`'s command text (`%ComSpec% /D /S /C`), so a test's `cmd` line runs as written where `posix-command-line` is not claimed |
| `untitled-panes` | yes | a pane has no title until a program sets one; Windows' console host titles each pane with its program's path |
| `osc-answers` | yes | a pane's program reads the terminal's OSC answers; Windows' pseudoconsole lets DCS and CSI answers through to it and drops OSC and APC ones |
| `private-primary` |  | a program's write to the primary selection lands in a clipboard of the instance's own, which Ghostty's `paste_from_selection` pastes: the primary selection of its own display on Linux, ngterm's app-wide selection buffer on Windows; macOS sends it to the system pasteboard, as upstream's OSC 52 `p` |
| `private-clipboard` |  | a program's write to the clipboard lands in a clipboard of the instance's own, which a paste (`session.paste`) reads: the clipboard of its own display on Linux; macOS and Windows share the desktop's with the user's session |
| `windows-shells` |  | Rust-only, Windows: a pane runs PowerShell or `cmd.exe` as its shell (the config's `command`), and a rerun restore types a captured program's replay, and a pinned line, as that shell reads them |
| `ui-string-values` | yes | an element's string accessibility value is readable: a button's state (`split-toggle`'s `none`), an image's tint, a row's name beside its label (AX's AXValue, UIA's ValuePattern); AT-SPI carries none for them (AccessKit exposes Text on labels and text fields only, Value only as a number), so the Linux build's tests read that state back through the protocol |

## Rust target profile

The capabilities the Rust build claims are held to upstream's contract: the build takes upstream's branch of every
capability whose behavior lives in upstream's own code, and claims each one in the task that implements its command,
never ahead of it. It claims (`CAPABILITIES` in `ngterm-gpui`'s `app.rs`, plus the live ones by host):

- `posix-shell`: panes run `/bin/sh` from the harness's ghostty config, as the reference;
- `hidden-split-holds-focus`: upstream's documented model contract (`control-api.md`, "works shown or hidden; read
  `splitFocused`", and `AppStorePaneTests`); macOS's reversion is an AppKit first-responder effect;
- `posix-command-line`, `untitled-panes`: on Linux and macOS, as upstream; not on Windows (below);
- `osc-answers`: on Linux and macOS; not on Windows, whose pseudoconsole drops the OSC answers on their way to a pane's
  program (`ngterm-session`'s `server::replies` > Windows records what it lets through);
- `private-primary`: on Linux and Windows; not on macOS, where a program's primary-selection write goes to the system
  pasteboard;
- `private-clipboard`: on Linux, whose clipboard is its own display's; not on macOS or Windows, where a program's
  clipboard write goes to the clipboard the desktop shares with the user's session;
- `tab-reaches-every-control`: on Linux and Windows; not on macOS, where the popup follows the system's "Keyboard
  navigation" (`crates/ngterm-gpui/src/settings/keyboard.rs`), which is off on a new account;
- `cmd-command-line`: on Windows, where a command line (an overlay's program, a scratch pane's command, a hook, a
  custom command) is `cmd`'s (below);
- `windows-shells`: on Windows, where a pane's shell may be PowerShell or `cmd.exe` and a rerun restore types its
  replay quoted for that shell (`ngterm-core`'s `shell_dialect`; the harness picks the shell with
  `launch(pane_shell=...)`), where upstream types a POSIX line into any shell;
- `live-sessions`: by host, where the pane shell is zsh or fish (upstream's two) and `ngterm-session` is staged. The
  pane shell is the login shell, or the one the ghostty config's last `command` names when that is an absolute
  path to a shell Live wraps with only login or interactive flags (upstream's #895; `live::support::command_shell`),
  read once at launch. The suite's `command = /bin/sh` names none, so its hosts claim by the login shell;
- `live-any-shell`: by host, live sessions for bash and PowerShell pane shells too, a Rust-only extension
  (below): claimed together with `live-sessions` for a zsh or fish pane shell, alone for the others;
- `agent-chat`: on every OS, the `agent.*` group and `ngtermctl agent` behind the Android chat view, a Rust-only
  extension (below);
- `pages-survive`: on every OS, a page handed to a presenter parked on its presenter's loss and handed to the next, a
  Rust-only extension (below);
- `kitty-clipboard`: on every OS, a program's Kitty clipboard protocol (OSC 5522), a Rust-only extension (below);
- `agterm-peer`: on every OS, attaching an upstream agterm Mac's live sessions, a Rust-only extension (below);
- `shell-profiles`: on every OS, a pane's shell profile in place of the login shell, a Rust-only extension (below);
- `web-worker-faults`: on Linux, the faults a launch asks of the pages' engine worker and the lifetime of each page's
  web process, a Rust-only extension (below);
- `sidebar-search`: on every OS, the sidebar's session search, a Rust-only extension (below);
- `auto-follow-skips-ended`: on every OS, auto-follow's skip of a blocked session that runs nothing, a Rust-only
  extension (below);
- `live-attach-no-select`: on every OS, `live attach --no-select`, a Rust-only extension (below);
- `split-focus-survives-relaunch`: on every OS, a split's focused pane kept across a relaunch, a Rust-only extension
  (below);
- `live-attach-one-row`: on every OS, one row per attached origin terminal session, a Rust-only extension (below);
- `own-updater`: on every OS, ngterm's own updater: no update feed outside a release archive and the title bar's
  "Update needs attention" state, a Rust-only extension (below);
- `e2e-feed`: only in the suite's own stages (the cargo feature of the same name), a release feed on 127.0.0.1, a
  Rust-only extension (below);
- `e2e-web-engine`: only in those stages on Linux, a web engine fixture, a Rust-only extension (below);
- `hud-text`: on every OS, `session.hud.text`, the read-back of a HUD's painted text, a Rust-only extension (below);
- `hud-fits-pane`: on every OS, a plain HUD's rows wrapped at the width of its panel, a Rust-only extension (below);
- `viewer-opens-urls`: on Linux, a program's web address opened in the browser of the viewer that leads its session, a
  Rust-only extension (below).

The harness adds `phone-fixture` on every OS (`CLI_CAPABILITIES` in `agterm_conformance/impls/rust.py`), a Rust-only
extension (below): `ngtermctl` serves it without the app.

It does not claim:

- `window-geometry`, `window-minimize`: Wayland gives a client no window position and no minimized read-back; their
  tests branch, and the Rust build passes the other branch, on Windows too, where it claims neither;
- `sidebar-min-width`: the GPUI frontend does not claim it; its test takes the other branch.
- `settings-tabs-fit`: the GPUI frontend does not claim it: its Appearance tab is taller than the window and scrolls.
- `settings-help-on-label`: the GPUI frontend does not claim it: each control has the help of its label.
- `open-menu-takes-the-click`: the GPUI frontend does not claim it: the click also opens the menu that it hits.
- `sidebar-names-take-no-press`: the GPUI frontend does not claim it: a row's name is the row for assistive technology,
  so it takes the press.
- `ui-string-values`: AccessKit's AT-SPI mapping exposes no string value on a button, a popup, an image or a row, so on Linux
  the ui tests take the other branch: they find the element and read its state back through the protocol. The
  Linux branch leaves that state unread by assistive technology there: it is an open accessibility gap, not a parity
  claim. UIA and AX do read a string value (ValuePattern, AXValue) where the app publishes one (the overlays
  button's state, an icon's tint, a companion row's name), and the Windows ui layer runs green on the other branch,
  but the app publishes none yet on `split-toggle` or the sidebar footer's toggles, which the claim's tests read
  (docs/backlog/the-split-and-sidebar-toggles-publish-no-state-value.md); macOS and Windows claim it once they do.
- on Windows, `posix-command-line`: a command line runs as `cmd.exe`'s command text there (`%ComSpec% /D /S /C`, as
  Ghostty runs a command on Windows; `ngterm-host`'s `command_line` chooses it for every caller), so the tests of
  hooks, custom commands, overlay programs and scratch commands take their `cmd` branch instead (`cmd-command-line`,
  claimed on Windows only, with `agterm_conformance.command_line` building each line in either dialect), and the few
  whose lines have no `cmd` form skip as unsupported; and `untitled-panes`: the console host
  (ConPTY) titles a pane with its program's path before any program sets one, so the title test reads that title on
  the other branch.
- on Windows a pane's `foreground` and `foregroundShell` come from a stand-in for the console's foreground (the
  one program that the facts of Windows show there, else the shell, `ngterm-session`'s `console_foreground`), and a foreground argv's `argv[0]` is the
  program as its parent started it (an MSYS shell's programs by their image's full path); the suite compares it by
  the program's name (`match.program_argv`), with no capability, since the reference never runs on Windows.

The table above stays the reference's profile; this list is the Rust build's.

Restore is lazy, unlike upstream's eager deck (the user's call, 2026-10-19): only each window's selected restored
session spawns at launch, the others once shown or once a command needs their terminal. No capability marks it: the
suite already waits for a restored session only once it is selected, and `test_session_type_early.py` asserts the unstarted
shell on this build alone.

Ghostty config keys mean what Ghostty at `LIBGHOSTTY_VT_REV` makes of them, not upstream's older libghostty. Where
the two differ the build follows the pin: `copy-on-select = clipboard`, both clipboards in upstream's libghostty
(upstream's docs give it for a selection on the system clipboard "as well"), is the system clipboard only, the
selection clipboard untouched (`both` is upstream's meaning). An explicit `copy-on-select = true` goes through Ghostty's
compatibility handler: the selection clipboard on Linux and macOS, as upstream's selection pasteboard, and the system
clipboard only on Windows, the one OS where `true` differs from upstream's (docs/development.md > The selection
clipboard). No capability marks it: the harness's ghostty config sets `copy-on-select = false`.

## Rust-only extensions

A Rust-only extension is a capability the reference does not claim, so its tests (`requires` on it) skip as
`unsupported` on the reference and the reference discipline holds them to nothing there: the Rust CI validates them
instead, with `--must-pass` on the capability in every job whose host can claim it.
Today there are nineteen: `live-any-shell`, `agent-chat`, `pages-survive`, `kitty-clipboard`, `agterm-peer`,
`shell-profiles`, `web-worker-faults`, `sidebar-search`, `auto-follow-skips-ended`, `live-attach-no-select`,
`split-focus-survives-relaunch`, `live-attach-one-row`, `own-updater`, `e2e-feed`, `e2e-web-engine`, `hud-text`,
`hud-fits-pane`, `viewer-opens-urls` and `phone-fixture`. `live-any-shell`: a Live pane runs its shell in its live session (the password database's login
shell, or the one ghostty `command` names in its place), zsh and fish as upstream, bash and PowerShell as well, each
started with its shell integration the way libghostty starts a shell it spawns itself (`ZDOTDIR` for zsh, `ENV` in
POSIX mode for bash, `XDG_DATA_DIRS` for fish, the integration's root merged in front of the pane's own value as
upstream; ngterm's own script for PowerShell, which Ghostty does not integrate).
Its tests are in `tests/protocol/test_live_any_shell.py`; the upstream Live tests that type no line of a particular
shell (`LIVE_IN_ANY_SHELL`: the inventory, lead, kill, presentation and tree reads) require either capability
(`requires(..., any=True)`), so they hold for bash and PowerShell too; a test that branches on Live being active
(`test_restore.py::test_seeded_live_mode_is_requested_at_launch`) takes the fallback branch only when the build has
neither `live-sessions` nor `live-any-shell`.
The `conformance` job of `.github/workflows/linux.yml` is a matrix over three login shells, each leg with
`--must-pass live-any-shell`: bash, fish and zsh. The zsh and fish legs, the hosts where the build claims
`live-sessions`, also run with `--must-pass live-sessions`, as reference-macos.
PowerShell's part of the claim is held on Windows: the `windows` job of `.github/workflows/cross-platform.yml` runs
the suite with `--must-pass live-any-shell` too, its login shell Windows PowerShell, and the tests type PowerShell's
lines there (`Write-Output`, `ping -n` for a long program). No Linux leg runs a PowerShell login shell; below the
suite, the same workflow runs `ngterm-session`'s PowerShell session tests (`tests/pwsh.rs`: the integration's marks
and working directory, the foreground read, a replay) on Linux, macOS and Windows, and `ngterm-core`'s replay round
trip through a real `pwsh` where one is installed.

`agent-chat`: the origin's per-pane agent record behind the Android chat view and its commands (Commands below).
Its tests are in `tests/cli/`. Those of `test_agent_chat.py` pipe the recorded hook payloads of `ngterm-core`'s parser
tests (`crates/ngterm-core/tests/fixtures/agent_chat`) to `ngtermctl agent hook` for a pane running `sleep`, read
the record with `agent.get`, stream the recorded Claude, Codex and Pi transcripts (subagents included) with `ngtermctl
agent chat` (its backlog, following, an older page, a resume, a cursor of another conversation, the end once the
pane is back at its shell) and list a config tree's skills, commands and plugins with `ngtermctl agent commands`.
Those of `test_agent_mail.py` pipe hook payloads to `ngtermctl agent mail` and check what it takes from a pane's
mailbox: the added context and the `Stop` block, what a subagent, a `claude -p` worker or a Codex run not created by
its TUI leaves there, and the `--wait` waiter's wake, its supersession by a newer one and its end with the pane.
The build claims it on every OS (`CAPABILITIES` in `ngterm-gpui`'s `app.rs`), and every conformance job that judges
the ratchet runs with `--must-pass agent-chat`: the three Linux legs and Windows' `windows` job.

`pages-survive`: a page lives until it is closed. Upstream's origin ends a page handed to the viewer presenting the
session when that presenter goes ("losing the presenter ends its overlays for good"), when its page helper's channel
closes and when an unclaimed file page's claim window passes; the build parks it instead, its slot reserved and its
outcome pending (`parked: true` in `htmlOverlays` and `remoteOverlays`), tells a presenter that stays to drop it, and
hands it again, as a fresh `page.request` under a new claim token, to the next presenter granted the session that
lists the page kinds. A presenter whose own helper for the page ends sends `page.detached`, a presentation kind of
this build listed in its hello and echoed by the origin, which parks the page the same way. An origin that does not
echo it gets `page.closed` with upstream's `channel-lost` reason, and an agterm origin applies its own rule for a lost
page to that. This build's origin parks a page for that reason too. A close of the page alone sends a plain
`page.closed`. When the row goes, an origin that echoes `page.detached` hears nothing, and each other origin gets a
plain `page.closed`. The end of the stream or of the app sends nothing. The end of the page's channel can arrive before
the viewer's `page.closed`. The `offer` number of the request, which each report of the page's state or end echoes,
lets that late close end the parked page. A close without it (a viewer of v0.2.15 or older) leaves the page parked. After the next presenter takes
the page, a late close of the earlier one changes nothing, where upstream ends the page. Its tests are in
`tests/protocol/test_live_sessions.py` (`PAGES_SURVIVE`): a presenter that goes and the next one that attaches, and a
page closed meanwhile that is not handed on; the upstream test of a helper that goes branches on the claim. They need
Live sessions too, so the zsh and fish legs run with `--must-pass pages-survive`. The build claims it on every OS
(`CAPABILITIES` in `ngterm-gpui`'s `app.rs`).

`kitty-clipboard`: a program's Kitty clipboard protocol (OSC 5522), which Ghostty took up after upstream's pin
(docs/development.md > The selection clipboard). Its tests are in `tests/protocol/test_kitty_clipboard.py` and
`tests/ui/test_kitty_clipboard_prompt.py`. The pane's program is a probe (`agterm_conformance/kitty_clipboard.py`) that
sends the request and echoes its input, and each case runs in a plain pane and in a Live one (`LIVE_IN_ANY_SHELL`),
whose request reaches the app through the session server. Two ways show what happened:

- the reply, echoed into the pane, where the program reads OSC answers (`osc-answers`; Windows' pseudoconsole drops
  them): a write with text, HTML and an image refused under `clipboard-write = deny`, a read refused under
  `clipboard-read = deny`, a listing answered without a prompt, a write and a read under `ask` answered only once
  their prompt is (Escape denies it), and an allowed write read back. The two read cases read what a write put on the
  selection clipboard, so they need `private-primary` too, and macOS runs only the asked write;
- the selection clipboard, pasted back into the probe with Ghostty's `paste_from_selection`, where it is the
  instance's own (`private-primary`; macOS sends a program's primary to the system pasteboard): an allowed write, and
  a write under `ask` that lands only once Return allows its prompt.

A write in these two files that goes through targets the selection clipboard (`loc=primary`); the protocol layer's
headless weston has no primary selection, so those are the ui layer's. The tests of the standard clipboard are in
`tests/ui/test_program_clipboard_ui.py`, under the `clipboard` marker (conformance/README.md). The build claims
`kitty-clipboard` on every OS (`CAPABILITIES` in `ngterm-gpui`'s `app.rs`), and every conformance job that judges the ratchet runs with
`--must-pass kitty-clipboard`: the three Linux legs and Windows' `windows` job.

`agterm-peer`: a viewer attaches the live sessions of a Mac running upstream agterm, which the reference cannot be an
origin for in its own suite. Its tests (`tests/*/test_agterm_peer*.py`) run the instance's real ssh against a loopback
`sshd` (`agterm_conformance/loopback_ssh.py`) whose far side answers as agterm does, or as an older release a test names, from upstream's sources
and fixtures (`agterm_conformance/fake_agterm.py`: `agtermctl zmx tree|present`, the session commands with
`session close --terminate`, the bundled zmx's attach, `version`, `window list`, `catalog subscribe` on an
agterm-server and on a Mac app since v0.43.0, and on an agterm-server a rename sent with an operation id); they skip with the reason on a host without OpenSSH's server, and fail under `CI`. They require
`posix-command-line` too, as Windows runs no unprivileged `sshd`; the Windows viewer's argument list
(`test_agterm_peer_windows.py`, which requires `cmd-command-line`) is tested on Windows alone. The build claims it on
every OS (`CAPABILITIES` in `ngterm-gpui`'s `app.rs`), and every conformance job that judges the ratchet runs with
`--must-pass agterm-peer`: the three Linux legs, whose container carries `openssh`, and Windows' `windows` job.

`tests/protocol/test_agterm_peer_server.py` attaches from a real agterm instead: upstream's `agterm-server` release for
Linux at the catalog's `upstream` tag (`agterm_conformance/agterm_server.py`), unprivileged on a private root behind
the same kind of `sshd`. Its tests read what a user sees at both ends. `fake_agterm` keeps what that server cannot do:
the Mac app, older releases and faults on request. `tools/fetch_reference.py --server --tag TAG` puts the release in
the cache, after a check of GitHub's digest. The tests never download it: without it they skip, and under `CI` the run
ends with exit 2.

`shell-profiles`: a pane runs a shell profile in place of the login shell (docs/development.md > Windows shell
profiles): Settings' default for new sessions, a `shellProfiles` entry the sidebar's + menu starts one session with,
each pane keeping its own copy through splits, duplicates and relaunches while the default changes. Windows detects
its installed shells (PowerShell, Windows PowerShell, Git Bash, Command Prompt, WSL distributions); other OSes offer
only the settings file's entries, so their tests name `/bin/sh` and `/bin/bash` profiles, each told apart by a
variable of its own (`agterm_conformance/shell_profiles.py`). Its tests are in `tests/protocol/test_shell_profiles.py`
(the default, a pane's copy, a malformed default, a creation command, a profile's arguments, Live with a profile) and
`tests/ui/test_shell_profile_ui.py` (Settings' Default shell picker and hints, the + menu's profiles, the fresh-shell
label under Live), with a Windows-only one there for the detected shells and a Command Prompt session (`requires`
`windows-shells` too). Command Prompt and WSL in Windows' live-session server are held below the suite by
`tools/check_windows_shell_profiles.py` and `tools/check_wsl_integration.py`, run by hand on a Windows host (a WSL
distribution for the latter). The Settings ids are the Rust build's own, under `rust:` in `ui-ids.yaml`. The build
claims it on every OS (`CAPABILITIES` in `ngterm-gpui`'s `app.rs`), and every conformance job that judges the
ratchet runs with `--must-pass shell-profiles`: the three Linux legs and Windows' `windows` job.

`web-worker-faults`: on Linux the pages' engine runs in a worker process of the app's own (`ngterm-web`,
`ngterm-wpe-client`'s `worker`), and a launch can make that worker break on purpose, so the app's handling of a broken
worker runs end to end, every run: `launch(web_worker_fault=...)` sets `NGTERM_TEST_WEB_WORKER_FAULT`, which the worker
inherits with the app's environment and nothing else reads (`ngterm-wpe`'s `worker::serve::Fault`). A worker that ends
before its hello, fails its read before it, or stops reading after it, fails the engine's start, and a later page is
refused with the reason; one that answers an evaluation with a second hello is dropped, its evaluation failed and every
page with "the web engine ended unexpectedly"; a frame it sends for a page the app closed is dropped; a page closed
while its request waits ends that request with the page, and the app's answer after the close finds none left; one that
says hello only once its app hung up ends when the app quits during its start. With no fault, each page's WPE web
process lives as long as its page: a closed page's `WPEWebProcess` ends, also one whose script never returns, and an
open or hidden page keeps its own and runs on. Its tests are in
`tests/protocol/test_page_worker.py`, each on an instance of its own: the engine starts once per process. Windows' and
macOS' pages run in the app's own WebView2 and WKWebView, with no worker, so the build claims it on Linux alone
(`CAPABILITIES` in `ngterm-gpui`'s `app.rs`), and the three Linux legs run with `--must-pass web-worker-faults`.

`sidebar-search`: upstream's sidebar has no search. This build puts a field over the sidebar, in the title bar (atop
the sidebar's column while the toolbar is hidden), that narrows the rows to the sessions whose name holds its text,
case-insensitive, within what the focus filter and the flagged view keep; a matching companion brings its parent as
context, and a workspace name never matches (docs/development.md > Names, paths and differences from upstream). The
keymap's `focus_sidebar_search` (Ctrl+Alt+Shift+F on Linux and Windows, no default key on macOS; the palette's and the View menu's Search Sessions…) gives the field
the keyboard; Return opens the first match, Escape empties the field and gives the terminal the keyboard back. The tree
reads its text back as `sidebarSearch`, after upstream's fields and omitted while empty. Its test is in
`tests/ui/test_sidebar_search.py`, on the ids under `rust:` in `ui-ids.yaml`. The build claims it on every OS
(`CAPABILITIES` in `ngterm-gpui`'s `app.rs`), and the three Linux legs run with `--must-pass sidebar-search`;
Windows' `windows` job runs the test under the ratchet alone until it is green there.

`auto-follow-skips-ended`: upstream's auto-follow selects any blocked session. This build closes a terminal companion
row whose session ended on its origin, so a jump to an ended row would move the selection back at once. Auto-follow
skips a blocked session that runs nothing. `live-attach-no-select`: upstream's `live attach` always selects the new row.
This build's `--no-select` (`noSelect` on `live.attach` and `live.attach.group`) leaves the selection and the focus as
they were. `live-attach-one-row`: upstream's `live attach` adds a second row for an origin session a row already shows,
and each row then runs its own presentation stream and posts each origin notification again. This build answers with
the row that shows a terminal session, in the window that holds it, and selects that row unless `--no-select` is
given. `--companions` and New Companion do the same for the parent, and for a terminal companion only when that row
is under the parent: a row outside the group makes `--companions` report the companion as not attached and New
Companion refuse it, and that row gets no tint. A page session still
gets the second view upstream gives it. Their tests are in
`tests/behaviors/test_auto_follow.py` and `tests/cli/test_live_attach_select.py`. The build claims all three on every
OS (`CAPABILITIES` in `ngterm-gpui`'s `app.rs`), and the three Linux legs run with
`--must-pass auto-follow-skips-ended --must-pass live-attach-no-select --must-pass live-attach-one-row`. The remote
tests still require `posix-command-line`, so Windows skips them, and no CI job runs this build's suite on
macOS: the Linux legs are the only check of the three capabilities. No event shows the keyboard focus of a new row, so the core's unit tests check
that `--no-select` keeps it.

`split-focus-survives-relaunch`: upstream's session snapshot has no split focus, so a relaunch restores every split
on its left pane, and a hidden split focused on its right pane comes back showing the left one. This build saves
`splitFocused` in the snapshot and starts the focused pane's terminal at once, so a hidden split shows the same pane
after a relaunch. Its test is in `tests/behaviors/test_relaunch.py` and needs a Live host too. The build claims it on
every OS (`CAPABILITIES` in `ngterm-gpui`'s `app.rs`), and the three Linux legs run with
`--must-pass split-focus-survives-relaunch`.

`own-updater`: upstream updates through Sparkle, and its release bundle carries a Sparkle feed, so its `update check`
asks the live appcast and its `version` prints a schedule. This build updates itself only when it is installed from an
official release archive: a source build, the suite's staged build among them, has no update feed, refuses
`update check` before any feed is asked and prints no `updates:` line. Its title bar's update button also shows the
"Update needs attention" state that an earlier failed update leaves in the state directory (`update-error`), which
upstream does not have. Its tests are in `tests/cli/test_v045_cli.py`, `tests/protocol/test_v045_shapes.py` and
`tests/ui/test_settings.py`. The build claims it on every OS (`CAPABILITIES` in `ngterm-gpui`'s `app.rs`), and the
three Linux legs run with `--must-pass own-updater`.

`e2e-feed`: the updater takes releases from GitHub alone, signed with ngterm's key, so no test can reach a real update.
The cargo feature `e2e-feed` (`ngterm-update`'s `e2e_feed`) reads variables that name a feed on 127.0.0.1 and the key
that its releases must have. A part of them, another host or an empty key turns the updates off: the app never asks
GitHub in their place and never accepts an unsigned release. On Linux, other variables name a web engine runtime that
replaces the system's engine (capability `e2e-web-engine`). `run-linux.sh` and `run-windows.sh` build their stages with the feature.

No release build has it. `version` lists the capability, and `ngterm --build-identity` prints `e2e-feed` on a third
line, which `scripts/stage.sh` records. `scripts/package-release.sh`, which makes every desktop package of a release,
refuses a stage with that line. `scripts/check-release-workflow.py` refuses a cargo feature option in the release
workflow.

A test gives a launch the feed with `launch(release_feed=...)` (`releases_api.StandIn`). `release_install=True` runs
the instance from the tree of a release archive, which an update replaces. The fixture `next_release` is the same stage
packed as 99.0.0, thus an install shows in `version`'s `installed`. `launch.adopt(ctl)` takes the app that Install
Update, or a live sessions reset, opens again. The tests are `tests/behaviors/test_update.py`, `test_release_check.py` and
`test_web_engine_download.py`, and `tests/ui/test_update_install.py` and `test_update_check.py`. The three Linux legs
and the Windows job run with `--must-pass e2e-feed`, and the Linux legs with `--must-pass e2e-web-engine` too.

`hud-text`: upstream paints a HUD with a shell script in a terminal, and `session.overlay.text` refuses a HUD, so no
command reads what the panel shows. This build paints the panel in process and serves `session.hud.text`: the text on
the panel's screen, `no hud` when the slot holds no HUD, `hud not realized` before the panel has a terminal, and
`failed to read surface buffer` when the read fails. ngterm-headless paints no HUD, so it refuses the command. A
test that opens or updates a HUD can thus wait until the panel shows its message before it replaces or closes it, so
the painter's frame of that message is never left to timing. Its test is `test_hud_text_reads_the_painted_panel` in
`tests/protocol/test_hud.py`, and the other tests there wait on it where the build claims it. The build claims it on
every OS (`CAPABILITIES` in `ngterm-gpui`'s `app.rs`), and the three Linux legs run with `--must-pass hud-text`.

`hud-fits-pane`: upstream wraps a plain message and its detail at 60 columns in any pane (`HudLayout.wrapColumns`), and
only a markdown message at the width of its panel. A panel is at most 80% of its pane, so in a pane of less than about
82 columns the terminal breaks upstream's rows inside a word, and the next row can write over the rest. This build
wraps both kinds at the text columns of the widest panel that the pane permits, a plain message at 60 at most, so a
wide pane gives upstream's rows. It counts the cells of a text, and upstream counts its characters, so a text with wide
or zero-width ones has other rows in any pane. Its test is `tests/ui/test_hud_narrow_pane_ui.py`. The build claims it on every OS
(`CAPABILITIES` in `ngterm-gpui`'s `app.rs`), and the three Linux legs run with `--must-pass hud-fits-pane`.

`phone-fixture`: `NGTERM_SSH_FIXTURE` keeps `ngtermctl phone` off the account's own keys file, which upstream's release
CLI would edit. Its tests are in `tests/cli/test_phone_cli.py` and `tests/ui/test_phones_settings_ui.py`. They also run
below the level (`ported_ahead`). `launch(ssh_home=DIR)` gives the app that directory. With no `ssh_home`, the app
gets its own private home, so no test reads the keys file of the account.
Those that pair a phone run a private sshd. The harness claims it on every OS. The three Linux legs run with
`--must-pass phone-fixture`. Windows' `windows` job does not: a Windows host runs no unprivileged sshd, so the pairing
tests skip there. The tests that need only a keys file run there too.

`viewer-opens-urls`: a program on a remote origin that opens a web address (Claude Code on a click, `gh`, Python's
`webbrowser`) runs `xdg-open` or `BROWSER` there, which has no display, so upstream's viewer never sees the address.
This build's Linux panes get an opener script's directory last on `PATH`, so only a machine with no `xdg-open` runs
it, and the script as `BROWSER` only when they would get none and the machine has no display (`ngterm-term`'s
`opener`). For an http or https address in a session pane the script runs `ngtermctl browser open` for that pane, and
the origin hands the address to the viewer that leads the pane over the `url.open` kind (below), else opens it in its
own browser; ngterm-headless refuses it when no such viewer shows the session. The script runs no other opener: it
fails on anything else and on a refused address, so the program prints the address itself. The viewer opens a loopback
address through a forward to the origin, as a click on it. Its test is `tests/protocol/test_remote_open_url.py`, which
needs the Linux harness's browser stand-in; the build claims it on Linux, and the zsh and fish legs run with
`--must-pass viewer-opens-urls`. macOS and Windows panes get no opener: their programs open addresses through `open`
and `start`, which no stand-in reaches.

### Commands

A Rust-only command is a control command, or an `ngtermctl` subcommand, that upstream's protocol and `agtermctl` do
not have. `catalog.yaml` is generated from upstream (`tools/gen_catalog.py`) and is never edited by hand, so it never
lists one; the build lists its own in `ngterm-proto`'s `command.rs` instead: `RUST_ONLY_COMMANDS` (wire names) and
`RUST_ONLY_CLI` (subcommand paths, as the catalog's `cli` keys them). The two catalog equality tests,
`ngterm-proto`'s `command_wire_names_equal_catalog_commands` and `ngterm-ctl`'s `the_command_tree_is_the_catalogs_cli`,
hold the build to the catalog plus that list (`check_rust_only`):

- a name in both the list and the catalog fails: once upstream adds the command, it is upstream's, and the build
  follows upstream's semantics;
- a name the build has that neither the catalog nor the list names fails, so no extension lands unlisted;
- a listed name the build lacks fails, and so does a name listed twice.

A Rust-only command is not in the catalog, so it has no catalog item to cover; the Rust crates' own tests cover it,
and so does its capability's tests in the suite (`agent-chat` above). Today the `agent.*` group is: `agent.report` and `agent.get`, the origin's per-pane agent record that the
agent-status hooks fill and the Android chat view reads, and `agent.locate`, which answers the pane whose record
holds a conversation or the one Claude Code moved it from, and `agent.answered`, a viewer's word that it answered
the pane's permission dialog itself, which moves the pane's status off `blocked` while that prompt is still the
live one, and `agent.interrupted`, which clears only the addressed pane's active status after a chat Stop
(`ngterm-core`'s `commands::agent`). Its CLI side is
`ngtermctl agent hook`, which the hooks run with the payload on stdin (`ngterm-ctl`'s `agent.rs`), and
`ngtermctl agent chat`, which the phone runs on the origin to read the record's transcript as NDJSON chat events
(`agent/chat.rs`), and `ngtermctl agent commands`, which prints the agent's slash commands and skills for the chat
composer's `/` dropdown (`agent/commands.rs`, over `ngterm-core`'s `agent_chat::catalog`), and
`ngtermctl agent upload`, which stores a file the chat composer attaches from its stdin and prints its path
(`agent/upload.rs`, over `ngterm-core`'s `agent_chat::upload`; no record or running instance needed), and
`ngtermctl agent answered`, which the phone runs once its approval card's key closed the agent's dialog
(`agent/answered.rs`, sending `agent.answered`), and `ngtermctl agent interrupted`, which the phone runs after
chat Stop sent Escape through the live attach (`agent/interrupted.rs`, sending `agent.interrupted`) to clear only
that pane's active status, and
`ngtermctl agent mail`, which the hooks and the Pi extension run to hand the pane's `msg` mailbox to its agent over
upstream's `msg.read` and `msg.ack` (`agent/mail.rs`; it adds no control command, but `ids` of a `msg.read` names the
messages to leave out, ngterm's own), and `ngtermctl agent rerun`, which the Claude hooks of a Claude Code
background job run themselves through: it asks `agent.locate` for the pane of the payload's conversation and runs
the hook as that pane, or runs nothing (`agent/rerun.rs`), and `ngtermctl agent options`, which the restore hooks run
to get the options that a restored agent keeps, from the command line of the agent above them (`agent/options.rs`).
Beside it, `session.hud.text` reads back a HUD's painted text (`ngterm-core`'s `commands::hud`, the `hud-text`
capability above). It has no `ngtermctl` subcommand: `session hud` posts its first argument as a message, so
`session hud text` already means a HUD that says "text".
And `browser.open` (`ngtermctl browser open URL`), which opens an http or https address for a session in the browser
of the machine that shows it (`ngterm-core`'s `commands::browser`, the `viewer-opens-urls` capability above).

### Presentation kinds

A Rust-only presentation kind is a `live.present` frame kind upstream's stream does not have. It is opt-in
(`OPT_IN_KINDS` in `ngterm-core`'s `remote/hub.rs`): sent, published state included, only to a viewer whose hello lists
it, so upstream's viewers and older desktops, which list none, get the stream they always got; today's desktop lists
only `url.open` and `url.open.names`. Today there are
four: `agent`, what each pane runs (`{pane, agent, conversationId}`, `agent` null for none), from the agent record
above, for the Android chat view (`remote::agents`); and `overlay.none`, which names no frame: the mobile apps list it
as they refuse every program overlay, and a presenter listing it keeps its asks and sounds while the origin hands
program overlays to a viewer beside it that shows them (`PresentationHub::surface_holder`); `url.open`
(`{url}`), a web address a program on the origin opened (`browser.open`), handed to the viewer that leads the pane
that opened it, which a desktop that is not headless lists and opens in its browser (`remote::link_forward`); the phones do not list it, so the origin keeps
the address. `url.open.names` names no frame: a desktop lists it when it also forwards names under `localhost`
(`app.localhost`), and the origin keeps such an address from an older desktop, which would open its own server.

Upstream's `link.click` (#923), a path clicked in an attached pane forwarded to the origin, is listed only by a viewer
that shows handed-over pages (`viewer_kinds` in `remote/client.rs`), as only a page answers it. The Android and iOS
apps send no such click, so they do not list the kind; the origin then never receives one from them.

Upstream's `status.clear` and `status.seen` (#999), a clear or a seen made on the presenter and applied by the origin
under its own reset rules, are what a desktop presenter sends (`remote/status_clear.rs`). The phones keep this build's
`pane.input` for their keys, from a mirror too, and an origin that lists both kinds takes both.

Upstream's loopback link forward (#999), a `localhost` web link clicked in a program on another host opened at the
local end of an ssh forward, runs each forward as its own ssh (`remote/link_forward.rs`, on the page tunnel's helper),
where upstream runs a server window's forward on that window's shared connection: Windows' OpenSSH shares no
connections. The sharing is upstream's: one forward per loopback port on a server window until the window closes, and
one per port on a host for its attached rows, ended with the last row. The forward listens on 127.0.0.1, on the
origin's own port when it is free here, as the page tunnel does. The opened link names 127.0.0.1 even when it named
`localhost`, where upstream keeps the link's host and binds it: the forward listens on IPv4 alone, and `localhost` here
may reach a server of this machine's own on `[::1]`. A name under `localhost` (`app.localhost`) stays in the link, as
upstream keeps it. Its forward listens on `localhost`, on a port that is free on `[::1]` too.

## Release behavior at v0.40.0

The [parity notes](../../docs/development.md#parity) describe the user-facing additions. Their observable contracts are:

- `msg.send/read/ack`: process-local pane mailboxes, one delivery per resolved pane, reader-scoped acknowledgement,
  bounded atomic read-and-ack and body-free `message` events. A read-and-ack whose client is gone leaves the mail in
  the mailbox (ngterm's own: upstream removes it). `ngtermctl msg read` whose output has no other end takes no
  mail and ends as a write to a broken pipe does (ngterm's own too). The tree omits `pendingMessages` at zero. Mail follows
  pane identity and is discarded on close, respawn and restart; persistence and undo never restore it.
- `session.info`: ephemeral `info`, `infoMarkdown` and `infoHideAfter`, all omitted when clear. A successful positive
  expiry refreshes its deadline; leaving it out cancels an old deadline. Rejections preserve the previous line and
  deadline. A local line takes precedence over mirrored remote info; origin expiry removes only the mirrored line.
  `sessionInfoDisplay` chooses `always`, `flagged` or `off`, defaulting to always; hiding a line leaves the data.
  The independent `workspaceIcons` and `sessionIcons` interface settings govern row icons.
- Image and Markdown pages: `session.overlay.open` accepts `image` or `markdownFile`; tree `htmlOverlays` reports
  `image` or `markdown`. Both are local document views with no bridge. An image takes no companion placement. From
  v0.47.1 a Markdown file does: `session.page` and `session.companion.page` accept `markdownFile`. Files are bounded
  before opening (images: 64 MiB and 100 megapixels; Markdown: 4 MiB); Markdown embeds at most 256 eligible images
  from its own folder, with no network fetches. Platform web engines render the generated pages; native WKWebView
  and WebView2 runtime checks remain the platform runners' responsibility.
- `live.attach.group` (`live attach --companions`): ordered group discovery, individual companion outcomes and
  retained successful attachments in `result.remoteGroup`. Conformance checks cover validation without ssh.
  `test_remote_split_focus.py` covers a successful receipt over the loopback sshd. Core fake-runner tests also cover
  the receipts.
- Origin-requested remote overlay point axes survive presentation when the viewer advertises `overlay.points`;
  older viewers receive percent-only sizes. A replica refuses local point resizing (the platform-adapted text below).
- Managed attach cleanup preserves screen and scrollback, resetting reports, SGR and colors; a creation command
  that has ended is never replaced by a new login shell. Linux runtime conformance covers the held output; Windows
  ConPTY and native macOS rendering remain platform checks.

## Release behavior at v0.41.1

The claim covers v0.41.0 and v0.41.1; the [parity notes](../../docs/development.md#parity) describe the user-facing
additions and how each OS does them. Their observable contracts are:

- Text pages: `session.overlay.open` takes `textFile` (with an optional `line`) and tree `htmlOverlays[].text` names
  the source; a log page adds `tail` and `followFile`, refused without a text file, with a line or out of `1...100000`,
  and reports its tail and follow state; `session.overlay.follow` sets `on|off|toggle` and answers the state it left.
  `session.overlay.search` sets, steps and closes a text page's search, a step pausing a following log page;
  `session.overlay.changes` steps a diff page between changes (`text.changes`). A step the renderer does not answer
  is refused `page not loaded`. Clicked pages carry `clicked`, clicked HTML files `document`; a socket page is never
  marked clicked.
- Presented sessions: image, Markdown and text pages go only to a presenter whose viewer lists `page.content`; the
  page serve channel serves a content page's files under the page's own rules. Status shapes go to a viewer as the
  original six unless it lists `status.shapes`, and without the checkmark unless it lists `status.checkmark`.
- `tree.sidebarDensity` (`default` or `compact`, set app-wide by `sidebar.density`, which echoes it) is always
  reported; `tree.snapshotUnsaved` is `true` while a window's state file cannot be written and absent otherwise.
- Tints take the five new names and `#rrggbb`, read back lowercase; info markup takes the new names but no hex.

Recorded divergences, each a platform adaptation of upstream's macOS mechanism rather than a capability:

- Live command shells: upstream starts the zsh or fish a ghostty `command` names; this build also starts bash and
  PowerShell (`pwsh`/`powershell` on Windows, a drive or UNC absolute path), the shells it wraps under
  `live-any-shell`. A bare `bash -l` is a shell here where upstream ignores it, PowerShell's login and interactive
  flags count in any case, and only one `direct:`/`shell:` prefix is stripped, as Ghostty reads one. Upstream's
  `SHELL` re-export in the attach line works around macOS's `login -flp`, which this build does not run.
- The pixels of a live session: upstream's PTY has a pixel size of zero (`PTYProcess.swift`), and a program that reads
  `TIOCGWINSZ`, such as `kitten icat`, then shows no image. This build gives the PTY the pixels that answer `CSI 14 t`,
  as Ghostty does, also after a change of the font size or of the client that leads. `ConPTY` has no pixels.
- Windows preconnect: WebView2 has no per-page switch for link hints, so a clicked HTML page on Windows renames
  every `<link>` start tag to an inert element and turns DNS prefetch off on top of the request filter; under the
  page's CSP no link could load anything anyway. On WPE a clicked link may still open a TCP connection without a
  request, the caveat upstream documents for WKWebView, and the tests assert no request rather than no connection.
- Density metrics: compact takes upstream's deltas off this build's own default geometry (row padding 13 to 8, the
  nesting indent 20 to 16, the info line's lift and bottom padding 6 to 4, the pill's vertical inset 1.5 to 0.5, the
  name lifted 1 point), so compact rows are 5 points shorter at every font size as upstream's, starting from rows 2
  points shorter than upstream's. With workspace chevrons hidden, nested rows shift by the strip less a disclosure
  width, since session icons sit under their workspace's here. To fit the new picker, Settings ▸ Appearance pairs its
  Terminal fields in two columns and the popup takes upstream's 540x710.

## Release behavior at v0.42.3

The claim covers v0.42.0 to v0.42.3; the [parity notes](../../docs/development.md#parity) describe the user-facing
additions and how each OS does them. Their observable contracts are:

- Sessions: `session go --to N` (`session.go`) selects the Nth session in sidebar order; `session status --if-idle`
  sets a status only on an idle row; `session convert --companion` (`session.companion.convert`) moves a running
  session and its companions under a fresh login shell in its slot. The status shapes take `checkmark`, sent only to a
  viewer that lists `status.checkmark`.
- `tree` gives `scratchCwd` (the scratch shell's own directory) and `remoteSessionID` (the origin's id of an attached
  row, also in `remote.opened` and `remote.closed`); `session.type` input never clears the unseen badge.
- Pages: `session overlay wrap on|off|toggle` (`session.overlay.wrap`) and `htmlOverlays[].text.wrap`; `session overlay
  open --markdown FILE --navigation` follows local links; `session overlay open --page` (`session.page`) makes a page
  session, saved and restored with its companions; `live.tree` and `live.attach` take a page root with its group.
- Picks and asks: `pick --session S`, `pick --timeout SEC` and `ask open --timeout SEC` (`pick.open`, `ask.open`).
- Presentation kinds: `page.text` (log pages and text-page actions run on the presenter), `page.links` (a Markdown
  page shown for another machine follows its links) and `link.click`/`link.refused` (a path clicked in an attached
  pane resolved by its origin), each sent only to a viewer that lists it.
- `ngterm-headless` serves `catalog.subscribe`, `catalog.op` and operation receipts (since v0.43 a desktop in Live
  sessions mode serves them for its windows too), holds asks, picks and overlay
  jobs for the next presenter, keeps a session whose live session is lost as an ended row, runs its scratch as a live
  session of its own and serves page rows. `window.remote.open` opens a remote window onto it; `session.detach`,
  `session.reattach`, `workspace.detach` and `workspace.reattach` hide and show that window's rows on this machine.
- `ngtermctl server install HOST` installs the matching `ngterm-headless` release on a Linux host.

Recorded divergences:

- Forwarded clicks (Task 21 of the sync, upstream #923): only a viewer that shows pages lists `link.click`, so the
  Android and iOS apps send no click ([Presentation kinds](#presentation-kinds)). The click is a Ctrl-click or
  Super-click on Linux and Windows, where upstream has ⌘-click. An origin answers `notFound` for an absolute path of
  another OS (a drive path on Linux or macOS, a `/` path on Windows), since such a path names no file there. A refusal
  that cannot show its HUD plays the alert sound.
- The session host (Task 25, upstream #972, #987, #968): one session server per namespace with an update handoff in
  place of a host per helper build, and `liveHostStale`/`splitLiveHostStale` set only on macOS
  ([The session host](#the-session-host-upstream-v0421-and-v0422)). The two fields stay exempted in `catalog.yaml`.
- `server install` (Task 33, upstream #949): the command runs on a desktop of any OS, where upstream's runs on macOS
  only; the host must be Linux with a systemd user manager, as upstream's; a macOS or Windows host keeps the manual
  install (docs/development.md > A server without a display), since neither has a user manager that keeps a server
  running after logout. The archive is checked against the release's signed `SHA256SUMS`, not a checksum sealed into
  the app ([Other strings of the build's own](#other-strings-of-the-builds-own)).
- agterm-server is `ngterm-headless`: the strings that name it name `ngterm-headless`, each in the table of
  [Other strings of the build's own](#other-strings-of-the-builds-own). It runs on all three OSes, with one session
  server, no zmx daemons and no systemd scope per pane. A remote window onto an agterm-server takes an `agterm:HOST`
  pin and keeps upstream's words.

## Release behavior at v0.45.0

The claim covers v0.43.0 to v0.45.0; the [parity notes](../../docs/development.md#parity) describe the user-facing
additions and how each OS does them. Their observable contracts are:

- Sessions: `session move --parent P [--index N]` (`session.companion.move`) moves a companion, or a top-level session
  with its companions, under another top-level session; `session move --top-level` (`session.companion.promote`) makes
  a companion top-level. Each window has one root container of top-level sessions: a workspace node with `root: true`
  and an empty name, addressed as `root`. `session close --terminate` (`session.terminate`), `session undo --target
  UNDO_ID` (`session.undo`, with `undoID` and `recentID` on the close result), `session paste --stdin`
  (`session.paste.text`) and `session new --remote HOST` (`session.remote.new`) are new. `session paste` waits for a
  file copy to another machine and answers why nothing was pasted.
- `tree` gives `activePanes` (a split session stays active while either pane works), `scratchPaneID`,
  `scratchPendingMessages`, `followsCompanions`, `catalogViewers`, `surfaces[].remote`, `presenters.viewers` and an
  ended attach's `attachEnded`; `version` gives `macCatalog` on a desktop in Live sessions mode, and `updates` on a
  build that updates itself.
- Remote work: an attached row's terminate, restart, kill (`live.kill.pane` for one pane), restore, convert,
  duplicate, split and scratch run once on its origin. A desktop in Live sessions mode serves each of its windows as a
  remote window (`catalog.subscribe`, `catalog.op`, `window remote open HOST --origin-window W`). `live attach` takes
  `--workspace`, `--workspace-name` and `--create-workspace`. A closed attached row is a `remote` entry of Recent
  Closed, and `ngterm-headless` keeps its own undo grace and Recent Closed.
- Presentation kinds: `message` and `mail` (pane mail), `status.clear` and `status.seen`, `presenter.vacant`,
  `lead.report`, `offer.id`, `ended`, `companions` (followed origin companions), `page.files`, `page.expand`,
  `page.accept` and `link.snapshot` (an open rule's copy of a clicked remote file), each sent only to a viewer that
  lists it.
- Leads: a managed attach names the attach whose lead it takes back after a dropped link or a relaunch
  (`NGTERM_LIVE_MANAGED_RECLAIM`); the lead cover reads "Reconnecting…" for a reattach that claims nothing.
- Pages: `session overlay files --go N|PATH` (`session.overlay.files`) on a diff page, `session overlay expand
  on|off|toggle` (`session.overlay.expand`) on a JSON Lines page, Esc closes a viewer page, `session overlay open`
  refuses a `/dev/fd/N` argument, and plain http goes to an overlay only for a local name or a loopback, private or
  link-local address.
- `keymap.conf`'s `open` rules run a command for a clicked file in place of its page (`keymap.list`'s `openers`, the
  `opener.run` event), also for a file of another host. `paste receive` takes pasted and dropped files and images on
  the origin. `update check` (`update.check`) asks the updater to check now. The `confirmQuit` setting turns off the
  quit confirmation.

Recorded divergences:

- The held program (Task 27 of the sync, upstream #1083): only `ngterm-headless` holds a program
  ([The held program](#the-held-program-upstream-v0441-1083)).
- A desktop window as a remote window (Tasks 13 and 14, upstream #1018): the refusals name the machine's host name and
  `this machine`, where upstream names the Mac ([Other strings of the build's own](#other-strings-of-the-builds-own)).
  The Android and iOS apps have no window picker: their machine list offers a desktop origin's sessions.
- Pasted and dropped files (Task 22, upstream #1035): each paste opens its own ssh connection, and a pane on a Windows
  origin gets paths quoted for its shell ([Other strings of the build's own](#other-strings-of-the-builds-own)).
- The updater (Task 45, upstream #1029): ngterm's own updater in place of Sparkle (`own-updater`, a Rust-only
  extension).
- Reopen Last Closed (Task 7, upstream #999) is enabled in a remote window whose server keeps a Recent Closed list,
  where upstream keeps it local only.
- A shared Live pane (Task 33, upstream #1122): a second window that shows a pane held by another window attaches it
  as a mirror with no cover, and a key there takes the lead at the session server.
- App Nap (Task 49, upstream #1108): macOS only; Linux and Windows have no counterpart (`docs/macos.md`).
- The agent-status hooks (Tasks 35 to 37): the hook name `ngterm-status`, the hooks file `ngterm-status.json` and the
  variables `NGTERM_CLAUDE_IGNORE_SHELLS` and `NGTERM_AGY_IGNORE_BACKGROUND`, where upstream names agterm; the
  PowerShell forms on Windows get a 10 s timeout, where the other forms get upstream's 5 s.
- The lead cover's titles say "In use from another machine" and "In use on the machine it runs on", where upstream says
  "another Mac" and "the Mac it runs on".
- Pages on a phone (sync v0.47.2, Task 34, upstream #1215): the origin parks an open page and hands it to the phone that
  takes the lead, where upstream offers it as a candidate and keeps the page before it until the phone loads it. When
  the phone leaves or loses the lead, a desktop origin shows the page in its slot again as soon as it leads the pane,
  also from a desktop viewer that got the page after the phone, and before that the page stays parked, where upstream
  mounts it at once. A page that was open before the phone got it stays open if the phone refuses it, and the phone does
  not get it again before its next lead report. The same applies to a desktop viewer that refuses a page from the phone.
  The page then goes to its slot here, or to the next viewer on a headless origin, where upstream leaves it on the phone.
  A page that the phone lost one time and then refuses also goes to the next viewer on a headless origin, where upstream
  ends it.
- Open gaps: an open page does not follow the pane lead from one desktop viewer to another or from this machine to a
  desktop viewer, where upstream moves it as a candidate (#1023; open asks and picks follow, and a page follows to and
  from a phone); the remote opener's file copy runs on the main loop; the Android and iOS apps'
  End Session detaches a session that the origin attached from a third machine, where the desktop ends it.
- Upstream bugs with a named reference-only allowance, which the tests keep on this build: `close-split-after-viewer-swap`,
  `attached-terminate-loses-to-ended`, `undo-close-chord-needs-a-local-pending-close`,
  `ended-leader-daemon-read-refused`, `reopened-pane-recreates-its-daemon-after-the-close`,
  `detach-waits-for-the-terminal`, `ended-attach-of-a-running-pane-closes-on-a-key`,
  `info-attribute-in-a-link-label-is-not-read`, `a-plain-shells-exit-runs-the-held-exit`,
  `failed-page-panel-takes-the-press`, `attach-into-a-workspace-is-refused`,
  `layout-of-an-unrealized-pane-is-dropped`, `reopen-of-a-parent-loop-ends-the-app`,
  `closed-pane-leaves-its-stopped-job-stopped` and `live-pty-without-pixels`.

## Pane messaging identity

`msg send/read/ack` use `NGTERM_SESSION_ID` and `NGTERM_PANE_ID` as a complete pair; `--as` replaces both.
They never fall back to upstream's `AGTERM_*` variables. A message with no sender prints `outside ngterm`
(upstream: `outside agterm`). The incomplete-pair diagnostic names `NGTERM_SESSION_ID` and `NGTERM_PANE_ID`
where upstream names `AGTERM_SESSION_ID` and `AGTERM_PANE_ID`. Both texts go through the reference vocabulary.

## The `live` group

The Rust build answers upstream's control-protocol group `zmx.*` as `live.*`, a deliberate deviation from upstream: no
`zmx` in its code, its control protocol or its CLI, and the session server (`ngterm-session`) in place of zmx itself. An upstream
Mac and this build can therefore no longer view each other's sessions (`live.tree HOST` runs `ngtermctl live tree` on
the far side, an attached row's stream `ngtermctl live present`), and neither can this build and a Rust build from
before the rename.

Remote overlays and pages retain origin-requested point axes and send them to presenters advertising
`overlay.points`; older presenters receive percent-only sizes. Replica-local point resizing remains refused.

| upstream | Rust build |
|---|---|
| `zmx.list`, `zmx.prune`, `zmx.kill`, `zmx.kill.pane`, `zmx.reset`, `zmx.tree`, `zmx.attach`, `zmx.attach.group`, `zmx.present`, `zmx.screen` | `live.list`, `live.prune`, `live.kill`, `live.kill.pane`, `live.reset`, `live.tree`, `live.attach`, `live.attach.group`, `live.present`, `live.screen` |
| `agtermctl zmx <subcommand>` | `ngtermctl live <subcommand>` |
| `result.zmx` (the inventory) | `result.live` |
| `tree.session.backedByZmx`, `surfaces[].backedByZmx` | `backedByLive` |
| `AGTERM_UITEST_ENABLE_ZMX` | `NGTERM_UITEST_ENABLE_LIVE` |

Every other field, every semantic and every error string that names no zmx is upstream's. The strings that named zmx:

| upstream | Rust build |
|---|---|
| `zmx.kill requires an explicit --target`, `… requires --pane left\|right`, `… requires --force`, `… needs a session id; 'active' is not accepted`, `… needs a window id; 'active' is not accepted` | the same under `live.kill` |
| `zmx.kill.pane requires --pane-id`, and the `zmx.kill` refusals under `zmx.kill.pane` | the same under `live.kill.pane` |
| `zmx.screen requires a daemon name` | `live.screen requires a daemon name` |
| `zmx.reset requires --force`, `… requires Live sessions mode both configured and active for this launch`, `… could not read the live session list`, `… refused: the pane inventory is incomplete`, `… found no live session to reset` | the same under `live.reset` (and `live.reset is not supported on this platform`, the build's own) |
| `zmx.present requires a session` | `live.present requires a session` |
| `zmx.attach requires a host`, `zmx.attach requires a remote session` | the same under `live.attach` |
| `zmx.attach.group requires a host`, `zmx.attach.group requires a remote session` | the same under `live.attach.group` |
| `zmx is unavailable in this instance` | `live sessions are unavailable in this instance` |
| `could not read the zmx session list` | `could not read the live session list` |
| `could not re-read the zmx session list before pruning` | `could not re-read the live session list before pruning` |
| `could not read the zmx screen of NAME` | `could not read the live session screen of NAME` |
| `NAME did not confirm the kill; zmx cleaned up a stale socket and the daemon may still be running` | `… the session host cleaned up a stale socket …` |
| `could not confirm that the pane's zmx daemon queued the input; do not retry automatically` | `could not confirm that the pane's live session queued the input; do not retry automatically` |
| `the remote agterm is too old to report its zmx endpoint` | `… its live-session endpoint` |
| `the zmx executable path is not absolute`, `the zmx executable is unavailable` (`restore.mode`'s `unavailableReason`) | `the live-session executable path is not absolute`, `the live-session executable is unavailable` |
| `this pane has no zmx daemon; run it in a main or split pane started under Live sessions` (`clipboard set`) | `this pane has no live session; run it in a main or split pane started under Live sessions` |
| `no zmx next to this agtermctl[; looked for PATH]`, `zmx print exited N: …` (`clipboard set`) | `no live-session executable next to this ngtermctl[; looked for PATH]`, `the live-session print exited N: …` |
| `created companion ID on HOST but the connection failed before attaching it; ``agtermctl zmx attach HOST ID`` attaches it`, `created companion ID on HOST but could not attach it: REASON; ``agtermctl zmx attach HOST ID`` attaches it` (a remote row's companion) | the same naming `` `ngtermctl live attach HOST ID` `` |

The help texts of `ngtermctl live` and `restore mode` speak of live-session daemons and the session host the same way.

The session server (`ngterm-session`) takes zmx's place with names of its own, which no control-protocol field or
error string carries: `bin/ngterm-session` and `share/ngterm/session-BUILD` in the stage (upstream's bundled zmx and
its build stamp), `NGTERM_SESSION_PATH` (upstream's `AGTERM_ZMX_PATH`), the `session-build.json` record in the state
dir (`zmx-build.json`), the namespace `/tmp/ngterm-live-<hash>` (`/tmp/agterm-zmx-<hash>`), its attach contract's
`ngterm-session attach` line and `NGTERM_LIVE_*` variables (zmx's `ZMX_*`, `NGTERM_LIVE_MANAGED_RECLAIM` for the
patched zmx's `ZMX_MANAGED_RECLAIM`), and the role title `ngterm-live-role;` (the patched zmx's `zmx-role;`). The
patched zmx sends each managed client's token and the token it takes the lead back from in an `Identity` message of
their own; ngterm-session reads both from the attach request, the token from its `Managed` nonce. ngterm's own panes attach to their sessions in process through the server's client
library, so no attach client runs under the app (upstream's live panes run `zmx attach` in their PTYs); the remote
path and a terminal outside the app run the attach line. `clipboard set` prints through `ngterm-session print`, so its texts are the table's
above with the print's own complaint after `the live-session print exited N: ` (the session gone, or no server:
`ngterm-session print: no live session named NAME`) where upstream shows zmx's.

The suite's tests, `catalog.yaml` (its generator renames upstream's group at that boundary, `tools/gen_catalog.py`),
their `covers(...)` markers and the ratchet speak this build's names. Each adapter carries a vocabulary object
(`agterm_conformance/vocabulary.py`) for every value that depends on it: command names, the result and tree keys, the
CLI argv, the error-text templates, the environment names, the socket directory and the leading client. The Rust
adapter's is this build's own (`LIVE`); the Swift adapter's (`UPSTREAM`, `agterm_conformance/impls/swift_macos.py`)
maps each to upstream's, the one place the suite speaks upstream's group. `base.py`, `cli_format.py` and the shared
tests read every such value through `ctl.vocabulary`, `cli.vocabulary` or the instance's. `UPSTREAM` refuses a text
that names the `live` group and that it does not list, and `selftests/test_vocabulary.py` checks each listed text
against the Rust sources.

The bundled agent skill (`resources/skills/ngterm`) is upstream's with
`build/patches/skill-ngterm/` applied (the `live` names, this build's `ngterm` and `ngtermctl`, then the attach
contract's `AGTERM_LIVE_*`, then the rest of this build's identity, `NGTERM_*` among it, then the restore adapter, then
`show-image.sh` passing the pane's socket, then the Windows build's paths and chord and `terminfo install`'s own
text, then `show-image.sh`'s Windows form, `show-image.ps1`, which shows the image in a page overlay, then what this
build does where upstream's v0.39 text names macOS behavior, then the Live `--command` text matching #840's change,
which upstream's skill still predates, then the Codex wrapper's own-process text, then the viewer's Attach All, New
Session and End Session, then the loopback page forward, then attached rows coming back after a relaunch, then
this build's own features that the skill names (`0015` to `0028`), then the v0.42.3 sync's fixes, the shell-neutral
wrapper, the remote ended panel and the v0.45.0 sync's adaptations (`0029` to `0032`: the desktop's remote windows,
the own updater, the `ngterm://` scheme, the Linux and Windows chords, open rules under `cmd.exe`, `ngterm.log`)):
`.claude/skills/agterm-upstream-sync/scripts/sync-resources.sh` rebuilds it as the new upstream tree plus those
patches on every sync, and `sync-resources.sh --check TAG TAG` with the pinned tag verifies the copy still equals it.

### The session host (upstream v0.42.1 and v0.42.2)

Upstream starts a new `agterm-session-host` for each helper build and login (#972) and, on macOS 27 and later, as a
launchd job (#987). This build starts its one session server per namespace as a launchd job there too, labelled
`com.nickalie.ngterm.session-server.<namespace hash>.<nonce>`, with upstream's fallback to the spawn; an update
handoff's replacement is spawned by the old server, a job itself, and outlives that job's removal. A server killed
with no chance to remove its job leaves the job loaded with no process; the next server of the namespace removes
such jobs of the namespace in its own launchd domain when it holds the endpoint, which upstream does not. The update
handoff already moves every session to a new build, so no server is left behind by an update. What remains is a
server left from an earlier macOS login:

- Its welcome carries the server's login (the audit session id of a GUI login; none outside one, an ssh login
  included); a client of another GUI login asks a server that holds no session to retire (`retire.request.v1`) and
  starts its own. One that holds sessions stays until they end, so new
  panes join it until then, where upstream starts them under a new host at once: a second server beside it would
  need a second endpoint for one namespace.
- `liveHostStale`/`splitLiveHostStale` are true beside the attribution of a pane on such a server; the Live sessions
  reset selects it as `staleHost` (marker version 3) whatever its attribution, which is always `unknown` here, since
  the server is the parent of every session it lists. The dialog names "a session server from an earlier login"
  where upstream names "a helper from an earlier agterm version or login"; `ngtermctl tree` prints upstream's
  ` (earlier helper)` suffix.
- Linux and Windows report no login, so no server there is ever of an earlier one and the two fields are never
  set: no forced logout leaves a server there whose new sessions fail. The suite starts one build in one login, so
  the fields stay exempted in `catalog.yaml` on every OS.
- zmx patch `0006-single-da-answer`: a new session's DA query gets one answer by construction, since the server
  answers every query and the attach client's filter drops each one from the output (`server::replies`,
  `attach_tty::filter`; `tests/cli.rs` `a_device_attributes_query_at_a_new_sessions_start_gets_one_answer`).
  `0005-detached-create` has nothing to port: a session is created by an attach request with no terminal through
  the client library, and its exit comes in the attach stream, not in an exit file.
- zmx patches `0007-drain-output-on-exit`, `0011-init-keeps-frame-boundary` and `0012-bounded-signal-cleanup`
  (v0.44.0). The attach stream puts the session's exit after all of its output, so the attach client never stops with
  output that it read but did not write. The port adds the deadlines. The client writes the output that remains for
  up to 2 s after the exit, on a writer thread of its own, then flushes what the terminal did not take and restores
  the terminal at once (`attach_tty`). A termination signal flushes, restores the terminal at once and gives the
  reset 100 ms; Windows has no such signal. The server disconnects a client that it did not send all to 2 s after the
  exit (`server::attach`). An ended session takes no attach, input or command: the registry drops it at the exit.
  The cause of 0011 is not in ngterm: one writer sends whole frames from a queue of events
  (`tests/attach.rs` `a_resize_partway_through_the_first_snapshot_leaves_every_frame_whole`).

### The held program (upstream v0.44.1, #1083)

Upstream's zmx patch `0013-hold-until-attach` holds a Live pane's program before it runs until the first leading
terminal attaches, 5 s for a local pane and 30 s on agterm-server, so that a program's first terminal queries (OSC
10/11, the cursor position) get the attached terminal's answers. This build holds only on `ngterm-headless`:

- A local Live pane has no hold. The pane's own attach request creates its session, with the pane's terminal facts
  and size, so the program starts at that size with the terminal's answers already known; upstream's 5 s local hold
  has no cause here.
- The hold is an option of `ngterm-session`'s create (`SessionSpec.hold`, protocol 7). `ngterm-headless` sets it to
  30 s for the panes created with `--attach-pending`. The program runs when a client other than its creator leads the
  session, after that client's size is applied, or at the bound. A kill or an end while held never runs it. An update
  handoff releases it before its pane moves to the replacement server; on Windows the program then starts once its
  cursor query is answered, after a rollback or in the replacement server, as the handoff carries the reply. A plain
  login shell is never held.
- A viewer adds `--attach-pending` when it asks another machine for a pane that it attaches and that starts a
  program, as upstream's Mac does (`ngterm-core`'s `remote/origin_line.rs`): New Remote Session, New Companion and a
  remote window's New Session with a command, Duplicate as Companion, a shown scratch with a command, and a restart of
  a pane that the window lays out. A far CLI that is too old for the option refuses it before it sends anything, so
  the viewer sends the same line again once, without the option and with the same operation id. A desktop origin
  ignores the option.
- The viewer's attach of a held pane on `ngterm-headless` claims the lead: on an attached row a held scratch or a
  restarted pane, and in a remote window the rows of a held New Session or New Companion and a held scratch (that
  window claims nothing else). Upstream's server pane has no client, so the Mac's attach fills the vacancy and leads.
  On `ngterm-headless`, the origin's own terminal leads the new pane, so an attach that does not claim follows and
  the program waits for the bound. A held row that the catalog lists before the reply already has an attach that
  follows; the window replaces that attach at once with one that claims.
- `ngterm-headless` marks the hold before its catalog's preparer starts the new pane, so a remote window's operation
  (sent with `--op-id`) holds its program as a plain request does.
- On macOS and Linux the program starts as `ngterm-session held -- <program> <argument>...`, which waits on its gate
  and then runs the program in its own place; the tree, restore capture, restart and Duplicate as Companion read that
  process as no foreground, as upstream reads its held daemon.
- On Windows the program's own main thread stays suspended until the release, so the process table shows the
  program itself, and a held pane on a Windows `ngterm-headless` reads its program as the foreground until it runs.
  This is an open gap: the foreground comes from the OS process table, not from the session server, so a fix needs a
  held flag carried from the server to that read.
- `0005`'s setsid acknowledgement has nothing to port, as `0005-detached-create` has not: no session is created
  detached ([The session host](#the-session-host-upstream-v0421-and-v0422)).

## The restore pin in Live mode

Upstream reads the `session.restore` pin only in rerun mode, and answers a pin set in another mode with a note. The
Rust build also runs the pin in Live mode, on the desktop app and on `ngterm-headless`, when the session server makes
a new session for the pane, which is the case after a reboot. The pin comes before the captured command and the
creation command, and the pane returns to its login shell when the program ends. A session that survived ignores the
pin, and a suppressed pane stays suppressed. Thus the note comes only in `none` mode, and names the rerun and live
modes. The Codex hooks keep a pin as the Claude Code hooks do; upstream has neither in its package.

Upstream's `agterm-server` saves no running command. `ngterm-headless` saves them every 5 minutes, as the desktop app
does, so a program without a pin also comes back after a power loss.

A row that a signal ended, or that ended with the session server, stays in the window file for 5 seconds
(`ngterm-core`'s `model/shutdown_rows.rs`). If the app ends in that time, it is part of one shutdown, and the next launch
has the row. zsh exits with 1 after SIGHUP, so there the report of its integration (Ghostty patch 0007) tells a hangup
from an `exit 1`. Upstream drops the row at once. While the app runs, the row closes when upstream's does.

A program that the user typed, and that a shutdown ended before the quit capture, keeps its saved command
(`ngterm-core`'s `model/foreground_sample.rs`). The exit code that the shell integration reports tells such an end from
one by the user. The replay script of a live zsh, bash or fish pane reports the start of its command and this code too
(`live/replay.rs`), which upstream's does not. Upstream writes over the command, and the program does not run again.

`session restore --if-pin TEXT` (`before` on the wire) leaves a pin without TEXT in it as it is, and answers ok. The
Codex, Claude Code and Pi hooks use it. `session restore --ended AGENT` (mode `ended` on the
wire, with the name in `command`) is Rust-only too: the hook of an agent sends it when the user ended the agent. It
drops the pin, and the saved command if it starts that agent. If the creation command starts it, the pane does not run
that command until a `--clear` without `--if-pin`. The refusals keep upstream's words, which do not name it. Each pane also has `NGTERM_SHELL`, the
program of its shell, so that a hook writes its line in the syntax of that shell.

The hooks repeat a fixed list of the options of the agent in both commands of the pin. Upstream has no counterpart:
the pin of its recipe has only the conversation. `ngtermctl agent options claude|codex` gives them. It adds no control
command. If an option that can hold a limit is not repeated, for example an inline `--settings`, the modes are
not repeated either, and the agent comes back in fixed modes that ask.

## Other strings of the build's own

Outside the `live` group, where the build does a thing differently from upstream and upstream's text would name what
it no longer does:

| upstream | Rust build |
|---|---|
| `--width/--height are not supported for an overlay this Mac shows for another Mac; resize it on that Mac` | the same refusal naming “this computer”, “another computer” and “that computer” on every ngterm platform |
| `another Mac presents this session` (a rename from a viewer that does not present the session) | `another computer presents this session` on every ngterm platform; the refusal of an agterm origin keeps upstream's words (`ngterm-core`'s `remote/origin_rename.rs`) |
| `infocmp exited N: …` (`terminfo install`, the local dump failing) | `could not read <file>: <reason>`: the CLI decompiles the staged compiled entry itself on every OS (`ngterm-ctl`'s `terminfo/source.rs`, a port of ncurses' entry reader and `infocmp -x`'s layout), since Windows has no `infocmp` |
| `the agterm on HOST is too old to open clicked files` (a forwarded click's `originTooOld` panel) | the same text naming `ngterm`, or upstream's `agterm` for an origin that runs agterm (`RemotePeer::name`; `ngterm-core`'s `remote/link_click.rs`) |
| `the agterm on HOST is too old for this`, `the agterm on HOST is too old to restart a pane from here` (a request on an attached row sent to its origin) | the same texts naming `ngterm`, or upstream's `agterm` for an origin that runs agterm (`RemotePeer::name`; `ngterm-core`'s `remote/attached.rs`, `remote/attached_route.rs`) |
| `the agterm-server on HOST is too old for companion moves`, `the agterm-server on HOST is too old for companion promotion` (a remote window's companion move or promotion refused by an older server; `the agterm on HOST` for a Mac) | the same texts naming `ngterm-headless`, or `ngterm` for a desktop origin; a window onto an `agterm:HOST` pin keeps upstream's words (`ngterm-core`'s `remote/catalog/actions.rs`) |
| `the agterm on HOST refused the command; nothing was done there` (a reopen or an undo of an attached row's Recent Closed entry, sent to its origin) | the same text naming `ngterm` (`ngterm-core`'s `remote/attached_recent.rs`) |
| `agterm-server keeps every pane running` (`session.restore` on a row attached from a headless origin) | the same refusal naming `ngterm-headless` (`ngterm-core`'s `remote/attached_route.rs`). The server does run its own pins after a reboot. The hooks and `ngtermctl` on the server set them |
| `catalog.subscribe is not served by this agterm`, `catalog.op is not served by this agterm`, `operation receipts are not taken by this agterm` (an app that serves no catalog) | the same refusals naming `ngterm` (`ngterm-core`'s `commands/catalog.rs` and `dispatch.rs`) |
| `HOST does not run Live sessions, which a remote window needs` and the other refusals of a Mac's window catalog, HOST being `Host.current().localizedName` (`this Mac` without one) | HOST is the machine's host name (`this machine` without one) on every ngterm platform (`ngterm-core`'s `catalog/origin.rs`, the GPUI frontend's launch) |
| `HOST could not list its sessions` (a Mac's `catalog.subscribe` answering an error when its read of the running panes fails) | the subscribe answers `ok` and the same text comes as a non-final `refused` frame after the hello, which the viewer retries: the read runs off the main loop, which a subscribe's reply cannot wait on (`ngterm-core`'s `catalog/origin.rs`) |
| `workspace NAME holds N sessions attached from other hosts, which a remote window does not show; delete it on this Mac` | the same refusal ending `delete it on this machine` (`ngterm-core`'s `catalog/origin.rs`) |
| `HOST runs agterm V, which cannot serve a remote window; update agterm there or run agterm-server` (a remote window's refusal of an app that serves no window) | `HOST runs ngterm V, which cannot serve a remote window; update ngterm there or run ngterm-headless`; a window onto an `agterm:HOST` pin keeps upstream's words (`ngterm-core`'s `remote/catalog/stream.rs`) |
| `HOST runs agterm-server, which has no windows to name` (`window.remote.open --origin-window` to a headless server) | the same refusal naming `ngterm-headless`; an `agterm:HOST` pin keeps upstream's words (`ngterm-core`'s `remote/catalog/origin_window.rs`) |
| `Windows mirroring an agterm-server or another Mac.`, `Open a window mirroring HOST's agterm-server or a window of the Mac HOST, or raise the one already showing it.`, `The ssh destination running agterm-server or agterm.`, `The Mac HOST's window to show, an id or unique prefix; needed when it has several open.` (`agtermctl window remote` help) | `Windows mirroring an ngterm-headless or a desktop ngterm.`, `Open a window mirroring HOST's ngterm-headless or a window of the desktop ngterm HOST, or raise the one already showing it.`, `The ssh destination running ngterm-headless or ngterm.`, `The desktop HOST's window to show, an id or unique prefix; needed when it has several open.`: a desktop ngterm serves its windows on every platform (`ngterm-ctl`'s `window.rs`) |
| `the agterm on HOST is too old to create sessions for another Mac`, `HOST runs agterm-server, which has no windows to name` (`session.remote.new` and File ▸ New Remote Session…) | `the ngterm on HOST is too old to create sessions for another machine`, or the same text naming upstream's `agterm` for an origin that runs agterm (`RemotePeer::name`), and `HOST runs ngterm-headless, which has no windows to name`: a desktop origin runs on every platform (`ngterm-core`'s `remote/session_new.rs`) |
| `the Mac showing this overlay is too old for this` (`session.progress` to an overlay that a viewer shows) | `the machine showing this overlay is too old for this`: a viewer runs on every platform (`ngterm-core`'s `remote/progress.rs`) |
| `NAME is not available on agterm-server: it drives a window on the Mac showing it` | `NAME is not available on ngterm-headless: it drives a window on the machine showing it` (`ngterm-core`'s `commands/headless.rs`) |
| `NAME is not available on agterm-server` (`session.copy`, `session.paste`, `session.paste.text`, `session.selectall`, `session.search`, `session.overlay.copy`, `session.overlay.text`, which the server does not serve) | `NAME is not available on ngterm-headless` (`ngterm-core`'s `commands/headless.rs`) |
| `session.new --wait is not available on agterm-server`, `session.companion.new --wait is not available on agterm-server`, `ask.open needs --target on agterm-server, which has no window to show it in`, `pick.open needs --session on agterm-server, which has no window to show it in` | the same refusals naming `ngterm-headless` (`ngterm-core`'s `commands/headless.rs`) |
| `a page on agterm-server's loopback cannot be a page session: no Mac would reach it` (a page row of a loopback URL) | `a page on ngterm-headless's loopback cannot be a page session: no other machine would reach it` (`ngterm-core`'s `commands/companion_page.rs`) |
| `server install`: `this agtermctl is not inside a release agterm.app; scripts/install-server.sh installs from a source tree` | `this ngtermctl is not part of an ngterm release; a development build has no release to install`: a release is an install its packaging marked (`share/ngterm/update-format`) or a running AppImage, which carries no marker, on every desktop OS, not a bundle only |
| `server install`: `this app's agterm-server.sha256 has no usable entry for ASSET: …`, `ASSET does not match the sha256 this app was built with; nothing was installed` | `release vVERSION has no usable checksum for ASSET: …`, `ASSET does not match the sha256 release vVERSION was published with; nothing was installed`: the checksum is the release's `SHA256SUMS`, verified with the build's release key as an update verifies it, not a file sealed into the bundle (`ngterm-update`'s `release_asset.rs`) |
| `paste receive`: `agterm sends the files on standard input` | `ngterm sends the files on standard input` (`ngterm-ctl`'s `paste.rs`) |
| `paste receive`: the bundle's version line `agterm-paste 1`, the staging folder `agterm/paste` in the user's cache folder | `ngterm-paste 1` and `ngterm/paste` (the local application data on Windows), or `paste` in a set `NGTERM_STATE_DIR`, so a dev or test instance stages in its own state; a paste into a pane attached from an agterm origin sends `agterm-paste 1` (`ngterm-core`'s `paste_transfer`) |
| `sendPaste` runs `paste receive` over the session's leased catalog connection (`catalogPool(forSession:)`) | each paste opens its own ssh connection with the same `BatchMode` options, so it pays a full handshake before the paths are inserted (`ngterm-core`'s `remote/ssh.rs` `paste_receive_command`) |
| `the origin's agterm is too old to receive pasted files` | the same text naming `ngterm`, or upstream's `agterm` for an origin that runs agterm (`RemotePeer::name`; `ngterm-core`'s `paste_transfer/send.rs`) |
| an attach to a live session replays its text only, so an image on the screen shows again when the program draws it again | the images of the session follow the text, to a viewer that shows images (`ngterm-session`'s `server/pane/images.rs`) |
| an accepting page's event `agterm:files` | `ngterm:files`; a page of an agterm origin keeps `agterm:files`, as it keeps `window.agterm` and `data-agterm` (`ngterm-core`'s `html/bridge.rs`) |
| `the Mac showing this session cannot take dropped files on a page (update agterm there)` | the same text naming `the machine` and `ngterm` (`ngterm-core`'s `commands/overlay_page.rs`) |
| `a text or document page cannot be shown on another Mac` (the attach of a page row that shows a text or a document) | `a text or document page cannot be shown on another machine`; a viewer takes both texts, and the text of an older ngterm, as final (`ngterm-core`'s `remote/companion_page.rs`) |
| `the agterm on HOST is too old for --markdown with --companion`, and a remote window's `the agterm-server on HOST is too old for --markdown with --page` or `--companion` (an origin whose CLI refuses a Markdown page row; `the agterm on HOST` for a remote window of a Mac) | the same texts naming `ngterm` and `ngterm-headless`, or `ngterm` for a remote window of a desktop origin; an origin that runs agterm, and a window onto an `agterm:HOST` pin, keep upstream's words (`ngterm-core`'s `remote/companions.rs`, `remote/catalog/actions.rs`) |
| `this page takes dropped files, which needs a newer agterm on the Mac showing it` | the same text naming `ngterm` and `the machine` (`ngterm-core`'s `remote/companion_page.rs`) |
| `a page on this Mac's loopback cannot be shown on another Mac` (the attach of a page row of a loopback URL) | `a page on this machine's loopback cannot be shown on another machine`; a viewer takes both texts as final. An older ngterm does not know the new text, so it asks again at each new list of companions (`ngterm-core`'s `remote/companion_page.rs`, `remote/follow.rs`) |
| `an unreadable saved page cannot be shown on another Mac`, `a page on HOST's loopback cannot be shown on this Mac` | the same texts naming `another machine` and `this machine` (`ngterm-core`'s `remote/companion_page.rs`, `remote/replica_page.rs`) |
| `pages are not shown on this Mac` | the answer to an origin keeps upstream's words, because an agterm origin gets it too; an attach that this machine refuses says `pages are not shown on this machine` (`ngterm-core`'s `remote/client.rs`, `remote/companions.rs`) |
| `overlay is shown on another Mac`, `overlay command too large to show on another Mac`, `page is shown on another Mac`, `page too large to show on another Mac`, `the page's file is on another Mac` | the same texts naming `another machine` (`ngterm-core`'s `commands/overlay.rs`, `model/overlay_visibility.rs`, `remote/page.rs`, `html/mod.rs`) |
| `a loopback url names this Mac, so the Mac presenting the session cannot load it`, `session.overlay.open: the Mac presenting this session cannot show a log page` | the same texts naming `this machine` and `the machine` (`ngterm-core`'s `remote/page.rs`, `commands/overlay_page.rs`) |
| `remote page: search it on the Mac that shows it` (also `step`, `wrap` and `expand`), `submit on the Mac that opened the page` | the same texts naming `the machine` (`ngterm-core`'s `model/html_overlay.rs`, `html/mod.rs`) |
| `ask is too large to send to a Mac`, `pick is too large to send to a Mac` | the same texts ending `to another machine` (`ngterm-core`'s `commands/ask.rs`, `commands/pick.rs`) |
| `convert it on the Mac it runs on` | `convert it on the machine it runs on` (`ngterm-core`'s `model/companions.rs`) |
| `pane is in use on the Mac it runs on; take the lead to drive it from here`, `pane is covered while another Mac leads it; take the lead first (session lead)` | the same texts naming `the machine` and `another machine` (`ngterm-core`'s `commands/live/lead.rs`, `ngterm-gpui`'s `terminal/paste.rs`) |
| `the file is on HOST; only a file on this Mac can be revealed in Finder`, `another Mac presents this session, so HOST cannot show the file here` (a forwarded click) | the same texts naming `this computer` and `another computer` (`ngterm-core`'s `remote/link_click.rs`) |
| `HOST speaks catalog N, this Mac speaks catalog M`, `HOST speaks presentation N, this Mac speaks presentation M` | the same texts naming `this machine` (`ngterm-core`'s `remote/catalog/stream.rs`) |
| the question of Close Session and Close Workspace in a remote window: `Detach hides it on this Mac …`, `Terminate ends it on HOST for every Mac showing it …` | the same texts naming `this machine` and `every machine` (`ngterm-core`'s `remote/catalog/close.rs`) |
| `agtermctl` help that names `this Mac`, `another Mac`, `the other Mac`, `that Mac`, `the asking Mac` or `the Mac`: `clipboard set`, `catalog subscribe`, `session detach`, `session lead`, `session overlay open`, `close`, `run-job`, `page-serve` and `page-attach`, `workspace detach`, `zmx tree`, `zmx attach`, `zmx present` | the same help naming a machine. The help of `live tree` keeps `A Mac running upstream agterm`. The selftest `test_platform_words.py` holds the list of the texts that keep the Mac |
| a copy for an accepting page ends when the page's view leaves its window (`HtmlOverlayFileDrop.detached`), and an offer with no file and no image that it can read beeps | the copy goes on, and the page gets the paths if its document and its wait are the same; such an offer gives nothing, with no beep (`ngterm-gpui`'s `html_overlay/files.rs`) |
| an accepting page takes each paste of files and an image dragged alone (`HtmlOverlayWebView`) | Linux takes each paste too, but not an image dragged alone, nor does Windows: the toolkit reports file lists only. On Windows and macOS the page's script hears the paste (`resources/html/file-guard.js`): one while an iframe has the focus gives nothing, a plain-text paste of text and files pastes the text, and the page's own `paste` listener does not hear text with an image beside it, though the text goes in |
| a PDF page follows the theme in place, and Back after its reload asks for the address of the earlier load, which fails (`HtmlPageWebView.swift`) | on Linux WPE's viewer reads the theme only as it starts, so a change between dark and light loads the file again. A PDF page there has no Back or Forward: the engine's history holds only addresses that served their file (`ngterm-gpui`'s `html_overlay/page.rs`). On Windows Back and Forward leave the shown file in place, because only a load that the app starts goes ahead (`ngterm-gpui`'s `html_overlay/webview2/page.rs`) |
| a PDF page runs with JavaScript off (`--pdf` help: the document runs no script) | the same on macOS and Linux, where WPE's viewer has the file's scripts off. On Windows WebView2's viewer is itself a page of scripts, so the page has them on, and the scripts of the file run: they change its form fields, and `app.alert` opens a dialog of the viewer. A script that asked for a web address (`app.launchURL`, `getURL`, `submitForm`) reached no server (`ngterm-gpui`'s `html_overlay/webview2/registry.rs`) |
| the PDF view's own "Open with" menu item and hover button give the file to the default PDF app (`control-api.md`, the PDF page entry) | ngterm leaves WebKit's PDF view on macOS as it is. On Linux and Windows a PDF page has no such item, and its viewer's print and save buttons are off: the context menu of each page there has no item to print, save or share, and the PDF viewer follows the same rule (`resources/html/pdf-viewer.js`, `ngterm-gpui`'s `html_overlay/webview2/native.rs`) |
| a PDF page checks only the `%PDF-` at the start of its file, and a damaged file behind it loads (`PdfPage.swift`) | the same on macOS, which shows an empty page, and on Windows, where the viewer says that it cannot open the file. On Linux WPE's viewer reports the file that it cannot read, and the page fails with `unreadable pdf file: PATH` (`resources/html/pdf-viewer.js`, `ngterm-gpui`'s `html_overlay/page.rs`) |
| the zoom of a PDF page is WebKit's `pageZoom` as it is for an HTML page (`HtmlOverlayRegistry.swift`). WebKit's viewer reads 1 as the size on paper and opens a file at a scale that fits the view, so a step to 1.1 can make the page smaller, a load at zoom 2 starts at the fit, and a resize keeps the old size | on macOS the zoom multiplies the viewer's own first scale, as on Linux: a step in makes the page larger, a reset gives the first view back, and a resize fits the page to the view again. A scale that the user sets in the viewer, such as a pinch, stays until the next zoom step (`ngterm-gpui`'s `html_overlay/wkwebview/pdf_zoom.rs`) |
| a pasted or dropped path escaped with backslashes (`ShellEscape.path`) | the same for a POSIX shell; a pane on Windows, or attached from a Windows origin, gets a path that needs it in double quotes, since a backslash is Windows' separator, or in PowerShell's literal single quotes when it holds a `$`, a backtick or a typographic double quote; `cmd.exe` reads no single quotes and expands a `%NAME%` of a defined variable in either form (`ngterm-core`'s `paste_transfer/offer.rs`) |
| `server install`: `installed agterm-server V on HOST`, `unsupported host architecture 'A'; agterm-server is built for aarch64 and x86_64`, the host installer's `install-server:` lines | the same texts naming `ngterm-headless` and `server install:` (`ngterm-ctl`'s `server.rs`, `scripts/server-host-install.sh`) |
| `update.check`: `agterm V is available on HOST; opening the update window`, HOST from `gethostname` (`this Mac` without one), and Sparkle's update window (#1029) | `ngterm V is available on HOST; opening the update window`, `this machine` without a host name; ngterm's own updater, no Sparkle or appcast: a find is downloaded and verified first, and its "Update ready" alert comes up then; a check that fails or finds nothing leaves no titlebar button (`ngterm-core`'s `commands/update.rs`, `ngterm-gpui`'s `updater/control.rs`) |
| `update-available` (#1029), an icon at the title bar's far right while Sparkle leaves a scheduled find to it | the id of ngterm's titlebar update button while an update waits ("Install Update"; `update-status` in its other states); Settings ▸ Interface ▸ Update available hides the button in every state, and an automatic find made while it is hidden opens its alert. "Restart to update?" is not ported: ngterm's Install Update restarts the app itself (`ngterm-gpui`'s `updater.rs`) |
| `update.check is not available on agterm-server` | the same refusal naming `ngterm-headless` (`ngterm-core`'s `commands/headless.rs`) |
| `session.close.checked is not available on agterm-server`, `remote.list is not available on agterm-server` | the same refusals naming `ngterm-headless` (`ngterm-core`'s `commands/headless.rs`) |
| `remote list` help: the entry `that is this Mac`, `reaches this Mac's own sshd`, and its line's `(this Mac)` | the same texts naming `this machine` (`ngterm-ctl`'s `remote.rs`) |
| `phone` help: `the agterm iPhone app` | the same help naming `the ngterm phone app`, since ngterm has an Android app too (`ngterm-ctl`'s `phone.rs`) |
| `phone pair`: `Scan this with the agterm app on your iPhone` | `Scan this with the ngterm app on your phone. It needs version V or later of the app.`: V is this build's own version, as an older app does not read the code (`ngterm-ctl`'s `phone/pair.rs`) |
| `phone pair`: a line typed before the digits show answers the question | input typed before the digits is dropped, so only an answer to the shown digits adds a phone. If the terminal cannot do that, the command refuses: `phone pair cannot drop what was typed in this terminal (ERROR); run it in another one` before the code, `cannot ask to confirm NAME: ERROR` after it (`ngterm-ctl`'s `phone/pair.rs`) |
| `phone pair`: `sshd did not report USER's settings for port PORT, …: ERROR` | the same text. If ERROR is a refused permission, it also gives the `sshd` command that an administrator can run for `--sshd-config`, because some Linux systems let only root read the config. If nobody gave a port and sshd reports none, the text and the command name no port. If ERROR names a line of the `--sshd-config` file, the text says to put back the quotes that sshd leaves out of its report (`ngterm-core`'s `phones/host_identity.rs`). The help of `phone pair` and of `--sshd-config` names that report too. The help of `phone pair` also says that a rule for a local address counts only if `--address` is that IP address (`ngterm-ctl`'s `phone/pair.rs`) |
| `phone pair --sshd-config`: an empty file is a config with sshd's defaults | `--sshd-config: FILE is empty`, because a report that failed leaves such a file (`ngterm-core`'s `phones/sshd.rs`) |
| `phone pair`: `It connects to HOST port PORT as USER.` | the same line. If HOST is this host's name with no domain and not from `--address`, a second line follows: `If the phone cannot find HOST, run this again with --address and an IP address of this host.` (`ngterm-ctl`'s `phone/pair.rs`) |
| `phone redeem`: SIGALRM ends it, with no text, if the phone does not end its request in 15 seconds | `the phone did not end its request in time`, and exit status 1 (`ngterm-ctl`'s `phone/redeem.rs`) |
| `phone`: a line that another program writes to `authorized_keys` during a change is lost | the change is refused and the line stays: `another program changed FILE at the same time, so ngterm changed nothing; try again`. A line written between the last check and the rename is still lost (`ngterm-core`'s `phones/keys_file.rs`) |
| `phone`: keys of the type `ecdsa-sha2-nistp256` only, and the code's scheme `agterm` | `ssh-ed25519` too, the type that the ngterm apps make, and the scheme `ngterm` (`ngterm-core`'s `phones/wire.rs` and `phones/code.rs`). The markers in `authorized_keys` are `ngterm-phone`, `ngterm-pairing` and `#ngterm-confirm`, so the two apps never change each other's lines |
| `phone`: `AGTERM_SSH_FIXTURE` in a debug build only | `NGTERM_SSH_FIXTURE` in each build, because the suite tests the release build (`phone-fixture`, above). A relative path is under the working directory, where upstream ignores it |
| `phone` on macOS and Linux | on Windows too: an administrator's phones go into `%ProgramData%\ssh\administrators_authorized_keys`, the file that Windows' sshd reads for that account, with access for SYSTEM and the administrators alone (docs/development.md > Phones) |
| Settings > Phones: `this Mac`, `your iPhone`, `Open agterm` | `this computer`, `your phone`, `Open ngterm` (`ngterm-gpui`'s `settings/phones.rs` and `settings/phone_dialog.rs`) |
| Settings > Phones: `No ssh server answers at ADDRESS port PORT.` with `Open Sharing Settings…` | the same text and how to turn the ssh server on for each OS; the button on macOS alone (`settings/phones.rs`) |
| Settings > Phones: a refused code has the texts of upstream's `HostIdentity` | the remedy names the fields of the page, not the options of `phone pair` (`ngterm-core`'s `phones/host_identity.rs`) |
| `phone pair` and Settings > Phones: each scan asks for all types of host keys, so a server that has only FIDO (`sk`) host keys `presented none of this host's ed25519 or ECDSA keys` | a scan asks for ed25519 and ECDSA keys, and for RSA keys only if there are none, because sshd limits the connections of a client. For a server that has only FIDO host keys, the texts say that no ssh server answered. Codes for one address and port can use a good scan for 15 seconds (`ngterm-core`'s `phones/host_identity.rs`) |
| `ask --agent-question` help: `while nobody is at a Mac` | `while nobody is at a desktop` (`ngterm-ctl`'s `ask.rs`) |
| `question answer` and `question presence`: `COMMAND is not served by this agterm` | `COMMAND is not served by this ngterm` (`ngterm-core`'s `commands/question.rs`) |
| `agent-question`, hidden: `while nobody is at a Mac`; the command and its hook run on macOS | `while nobody is at a computer`; on Windows and Linux too (`ngterm-ctl`'s `agent/question.rs`, `resources/agent-status/ngterm-claude-question.ps1`) |
| `keymap check`: `could not read FILE: ` and Foundation's `localizedDescription` (#1163) | `could not read FILE: ` and the OS's own text for a file that cannot be read, `not UTF-8` for a file that is not UTF-8 (`ngterm-ctl`'s `keymap.rs`) |
| `keymap.conf`: outside single quotes a backslash escapes the next character, so an escaped space keeps a `#` after it (#1163) | the same rule on every OS, so a Windows path that ends in `\` before a comment keeps the comment: `C:\dir\ # x` is the shell text `C:\dir\ # x`. Write `C:\dir\\ # x` (the shell gets `C:\dir\\`), `C:\dir # x`, or the comment on its own line (`ngterm-core`'s `keymap/parse/lines.rs`) |

Texts with no upstream counterpart, each the build's own: `live.reset is not supported on this platform` (above),
`phone alerts are not available in this build` (`phone push` in a build with no push relay address, which is each build of
today; `test_phone_cli.py` asserts it), and on Windows an HTML page's refusal without the WebView2 Runtime,
`the Microsoft Edge WebView2 Runtime is not installed; get it from <link>` (`ngterm-gpui`'s
`html_overlay/webview2/runtime.rs`). No suite test asserts the other two.

A request field with no upstream counterpart: `callerDrive`, the drive (`D:`) or share of a Windows `ngtermctl`'s
directory, sent only with a page companion (`session overlay open --companion`) whose `--html` or `--cwd` is rooted
with no drive; a local row puts the path on that drive, a remote row ignores it. No other client sends it, so the
wire is upstream's everywhere else.

## Ratchet

`conformance/tools/run-linux.sh` builds the workspace (release), stages it with `scripts/stage.sh` and runs the
protocol, cli, behaviors and ui layers with `--impl rust`, each instance on its own headless weston and session bus (a
ui instance on its own Xvfb, Launch contract above).
pytest writes each test's merged outcome with `--nodeid-report` next to the report in
`conformance/reports/rust-linux/`, and `conformance/tools/check_ratchet.py` holds `conformance/rust-passing.txt`
against it: one pytest node id per line, verbatim and sorted.
A listed id that fails, errors (a teardown error included) or skips breaks the run, except an `unsupported` skip
for a host-dependent capability (`live-sessions`, `live-any-shell`), which counts as not run.
A collection error or a `--must-pass` problem breaks it too.
When pytest refuses its arguments (a mistyped path after `--`) no report is written and the checker exits 2.
The checker prints the newly passing ids not yet listed; `--add` writes them into the list.
The report's run header names its mode: `full`; `ratchet-only` (`run-linux.sh --ratchet-only`, the listed ids
plus a task's `--also`/`--also-k` selections), judged like a full run, a listed id not collected warned about; or
`partial` (any narrower selection), where only the listed ids that ran are judged. No mode removes an id.
A change's local check is a partial run over the ids that cover what it touches; the full suite runs in CI on every PR
and push to main (conformance/README.md > Rust runner and ratchet).
The script exits with the ratchet's status, or 1 when an instance root was left behind, whatever pytest's own status.
CI runs each leg as shards (`--shard I/N`, split by test file): a shard's report is judged on the listed ids it ran,
and `conformance/tools/merge_shards.py` joins a leg's shards into one report judged as the whole run it is; a shard
without a report, or a set that is not one whole split, is no usable report (exit 2). The `--must-pass` problems of
a whole capability (no test requires it, or none passed) are the joined report's.

On Windows `conformance/tools/run-windows.sh` does the same from Git Bash, against the build staged with `.exe`
binaries (GPUI build below), into `conformance/reports/rust-windows/`, and holds its own list,
`conformance/rust-passing-windows.txt`, with the same checker and rules (`check_ratchet.py --list`). The `windows`
jobs of `.github/workflows/cross-platform.yml` run it, sharded the same way, on every PR, push to main and push to a
`ci/**` branch. The `posix-origin` tests run in a job of their own, `windows-origin`, against an origin in WSL 2; its
report is a partial run judged by the same list, and the shards skip those ids as not run on this host.

The historical ratchet ID `test_points_are_refused_for_an_overlay_a_presenter_shows` now checks the older-presenter
downgrade rather than an obsolete origin refusal. The replica-local refusal is in the core presenter tests and in
`test_remote_presentation.py`.

## GPUI build

The Rust build is the GPUI one since the switch (the GPUI plan's Task 34), which removed the GTK frontend: the binary
is `ngterm-gpui`'s `ngterm`, and `rust-passing.txt` holds it (the GPUI build's own ratchet, kept beside the GTK one
until the switch, was folded into it).

Build. The native inputs come first, each into its vendored prefix (docs/development.md > Native dependencies):
`scripts/build-ghostty-vt.sh` (the patched libghostty-vt source, which `ngterm-ghostty-vt-sys`'s build script builds
with Zig, offline, and Ghostty's resources at `LIBGHOSTTY_VT_REV`) and `scripts/fetch-fonts.sh` (the fonts the
terminal embeds); the live sessions' server, `ngterm-session`, is a workspace binary. `run-linux.sh` then builds
the release workspace without what links WPE WebKit, `ngterm-gpui` with its default `html` feature and
`ngterm-wpe`'s `ngterm-web` worker, so the staged app shows HTML overlays and the worker needs WPE WebKit
(docs/development.md > WPE WebKit; the CI's is Arch's `wpewebkit`). `--stage DIR` runs a tree staged elsewhere instead.

Ghostty pin. `LIBGHOSTTY_VT_REV` is Ghostty's `vt-1.1.0`, built with Zig 0.17.0 (`-Doptimize=fast`) and patched with
0002, 0003, 0004 (HTML only), 0005, 0006, 0007 (the zsh integration only) and 0008
(`build/patches/ghostty-vt/README.md`; 0001 is retired by the render-state image API). The pin follows the newest
`vt-*` tag, a release of the library, not the latest release of the Ghostty app.
The revision is on Ghostty's main between the app releases v1.4.0 and 1.5.0, and the themes, the terminfo, the shell
integration and the config keys come from it too (docs/development.md > Native dependencies). A triple click selects the
whole row, with its indentation, where upstream's older libghostty trims the line. What the library gives the build:
Kitty images drawn from the render-state API and animated by the library's tick, the session server's Kitty reply
barriers at `vt_write_until` boundaries, Kitty images kept across an equal-pin update handoff, and the Kitty clipboard
protocol (OSC 5522) per MIME type (docs/development.md > Native dependencies, The selection clipboard). The session server's message protocol is version 5: API and attach connections need the
exact version, the JSON control layer (and with it the update handoff) takes any (docs/development.md > Live
sessions).

Staging. `scripts/stage.sh` assembles the tree the harness launches, `target/conformance-stage` by default:
`bin/ngterm`, `bin/ngtermctl` (the harness takes it from beside `--bin`; upstream's CLI is `agtermctl`,
and the CLI tests expect the adapter's name in usage lines), `bin/ngterm-web` (the Linux HTML worker beside the app)
and `bin/ngterm-session` with
`share/ngterm/session-BUILD` (the staged server's build id), Ghostty's `share/terminfo` (`xterm-ghostty`) and
`share/ghostty` (themes, shell integration) from the libghostty-vt prefix, and the agent integrations' payloads under `share/ngterm` (this build's own name, not upstream's `share/agterm`).
There is no `lib/`: libghostty-vt is linked statically, and nothing of GTK,
libghostty or layer-shell is linked at all.

Lavapipe. GPUI renders through Vulkan (wgpu), so every run renders on Mesa's lavapipe, from
`scripts/fetch-lavapipe.sh`: `NGTERM_LAVAPIPE_ICD` when set; the distribution's package where one is installed
(Ubuntu/Debian/Fedora `mesa-vulkan-drivers`, Arch `vulkan-swrast`; the CI's source); else, on a rootless host with an
Arch-compatible userland, the pinned Arch `vulkan-swrast` package (`LAVAPIPE_*` in `build/pins.env`), checked against
its sha256 and unpacked into `${NGTERM_VENDOR}/lavapipe-<key>/`, refused where its libraries (libLLVM, glibc) do not
resolve. `run-linux.sh` exits 2 without one and hands its manifest to the harness, which makes it the only Vulkan
driver of every launch (Launch contract above). No lavapipe is an error, never a fallback to a hardware driver.
`ngterm-gpui`'s process tests take the same manifest from the same script (`tests/support/lavapipe.rs`).

Seat. GPUI needs a `wl_seat`, which a headless weston offers only with `--fake-seat` (weston 15.0 and later):
`run-linux.sh` takes the system's weston when it has the flag, else the one `scripts/build-weston.sh` built into
its vendored prefix (`WESTON_*` in `build/pins.env`; Ubuntu 26.04's is 14), and stops naming that script when there is
neither.

Probes. Three scripts beside the runner check what the suite cannot see, on the stage a run left (their `--bin`
default; CI runs them after the bash leg): `ghostty_probe.py` (a terminal draws its first frame), `webkit_probe.py`
(a page loads in WPE WebKit's sandbox) and `chrome_probe.py` (the title bar, the sidebar and the terminal draw the
theme's background, the sidebar tint washing the sidebar alone).

On Windows. `run-windows.sh` builds the release app with its `html` feature (the HTML overlays on WebView2, which
needs the WebView2 Runtime), `ngterm-ctl` and `ngterm-session`, and stages them with the same script
(`bin\ngterm.exe`, `bin\ngtermctl.exe`, `bin\ngterm-session.exe` beside the same `share\`); `--stage DIR` runs a tree
staged elsewhere, such as the `windows-build` job's `rust-windows-stage` artifact on a VM (a tar:
`tools/stage-archive.sh unpack TAR DIR` puts it back with the server's build id still good). No lavapipe, weston or bus: the
build renders through DirectX on the machine's adapter, on the desktop the run is on (Launch contract above). The
probes are Linux's.

## Coverage build

`run-linux.sh --coverage` and `run-windows.sh --coverage` (conformance/README.md > Code coverage) build the release
workspace under `cargo llvm-cov show-env`, which adds `-C instrument-coverage` and `cfg(coverage)` (declared in the
workspace's `check-cfg`), in a target dir of its own, `target/llvm-cov-target`, after `cargo llvm-cov clean
--workspace`, and stage it into `target/conformance-stage-cov`. It needs cargo-llvm-cov and the toolchain's
`llvm-tools` component (`rustup component add llvm-tools`), which `rust-toolchain.toml` does not list.

The harness gives every process it starts from the build `LLVM_PROFILE_FILE` in that target dir, pooled per binary
(`%4m`, merged online), and drops an inherited one when the run names none. The processes of a headless origin use
names that start with `headless-`, so the headless app's report can read them alone. The profile runtime writes from
an exit handler, so a process that ends past its handlers writes its profile first:
`ngterm_app::coverage::write_profile` (`__llvm_profile_write_file`, then the counters reset) runs in the app's
`exit_now` before `_exit` or `TerminateProcess` of itself, in `ngterm-headless`'s relaunch before its `exec`, and in
`ngterm-wpe`'s `exit_process` (its own `_exit`, the HTML worker's too); nothing in a build without `cfg(coverage)`. A
`process::exit` or a return from `main` needs nothing.
`ngterm-session` writes its profile before a termination signal's default action ends it
(`ngterm_session::coverage::write_profile_on_termination`), and a signal that meets its exit leaves one writer: the
runtime's file lock is a POSIX record lock, which a process's threads share, so two writers at once leave a cut-short
profile whose header is corrupt (`ngterm_session::coverage` has the rule). A kill in the middle of the write cuts a
profile too. Windows' process ids are multiples of 4, so `%4m` is one file per program there, and one cut fails the
whole merge. A job that kills on close ends its processes so: a pane's or an overlay command's job, an instance's job,
the job of a command that an ssh stand-in holds. So on Windows each program of the build, when it starts in such a
job, writes a profile of its own (`-%p` before the extension; `ngterm_core::coverage::own_profile_in_killing_job`).
The many `ngtermctl` calls of the harness run in no such job and keep the pooled profile. The report leaves out an own
profile that a kill cut and names it in the summary; a cut pooled profile still fails it. An own pattern keeps `%m`,
so an earlier or later process with the same process id merges into the same file, and a cut file loses its profile
too. The harness starts its app suspended in its job, so the app's `main` sees that job. The processes that the close
of a harness job ends (an instance's, a `launch_beside`'s) are listed in `lost-profiles.txt`.
After the suite the desktop app's e2e report reads the merged profiles against each of the app's programs
(`conformance/coverage/apps.toml`), whose staged copies must be the build's own byte for byte
(`agterm_conformance/code_coverage.py e2e`).
