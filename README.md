<h1 align="center"><img src="resources/icons/ngterm-logo.png" alt="ngterm" width="220"></h1>

<p align="center"><strong>A fast, scriptable terminal for running many coding agents at once.</strong></p>

<p align="center">Linux · Windows · macOS · with companion apps for Android and iOS</p>

<p align="center">
  <a href="https://github.com/nickalie/ngterm/releases/latest"><img src="https://img.shields.io/github/v/release/nickalie/ngterm?label=download" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/nickalie/ngterm" alt="MIT license"></a>
</p>

<p align="center"><img src="docs/images/ngterm.png" alt="ngterm with several workspaces, agent status in the sidebar and a split session" width="900"></p>

Run three or four coding agents and a row of tabs stops helping: which one finished, which one is stuck, which one is
waiting for your answer? ngterm gives every agent a named session, groups sessions into workspaces, and shows at a
glance who needs you. Your sessions keep running when you quit or update the app, and you can pick them up from
another computer or your phone.

## What you get

**See who needs you.** Claude Code, Codex, Pi, Oh My Pi and OpenCode report whether they are working, blocked or
done, right on their row in the sidebar. Jump straight to whatever needs attention, or watch several sessions at once
in the dashboard.

**Sessions that outlive the app.** With Live sessions on, you can quit, update or relaunch ngterm while your programs
keep running, an agent in the middle of a task included. The next launch brings them back exactly as they were. Works
with bash, zsh, fish and PowerShell.

**Choose your Windows shell.** Select Git Bash, PowerShell, Command Prompt or an installed WSL distribution from
the sidebar's **+** menu. Set **Settings ▸ General ▸ Default shell** for new sessions. Live sessions keep these
shells running when the window closes. Existing sessions keep their selected profile.

**Your work on any machine.** Attach a session running on another computer as a row in your own sidebar, status and
notifications included. A server with no display can host sessions too.

**Your agents on your phone.** The Android and iOS apps connect over ssh to view and drive your sessions. A pane
running Claude Code or Codex can appear as a chat: send prompts, answer permission requests and attach photos or files
from your phone.

**Organized, with nothing extra to learn.** Workspaces hold sessions, sessions can split in two, and that is the whole
model. A scratch terminal, floating overlays, and companion sessions that stay pinned under their parent cover the
rest.

**More than text.** Open images, Markdown, source files, diffs, live-following logs and full HTML pages over a session.
Click a file path in the terminal and it opens right there, also in a session attached from another computer.
Markdown pages follow their links to adjacent files, and a page can be a session of its own in the sidebar.

**Scriptable from end to end.** `ngtermctl` drives almost everything: create sessions, type into them, ask a question
in a dialog, post a notification, wait for an agent to finish. Install the agent skill, and your agent can arrange its
own workspace. Agents can even send each other messages.

**Built on Ghostty.** Terminal emulation comes from [Ghostty](https://ghostty.org)'s engine, drawn with the GPU. Your
Ghostty config and its full theme catalog work here too.

## Install

Download the latest version from the **[Releases page](https://github.com/nickalie/ngterm/releases/latest)**:

| Platform | Download |
|---|---|
| **Linux** (x86_64, arm64) | `.deb`, `.rpm`, Arch `.pkg.tar.zst`, `.AppImage` or portable `.tar.gz` |
| **Windows** (x86_64) | `.msi` installer (no admin rights needed) or portable `.zip` |
| **macOS 14+** (Apple Silicon, Intel) | `.dmg`, `.pkg`, `.app.zip` or `.tar.gz` |
| **Android 8.0+** | `.apk` |
| **iOS 26+** | `.ipa`, unsigned |

Good to know before you start:

- **Linux** needs Ubuntu 24.04 or newer, or a current Debian, Fedora, Arch or openSUSE, plus a Vulkan graphics driver.
  HTML pages need a web engine: ngterm uses your system's if it is recent enough, and otherwise downloads one (about
  120 MB) the first time you open a page.
- **macOS** needs a Metal-capable Mac. Builds are not notarized yet, so the first launch may need your approval under
  System Settings ▸ Privacy & Security.
- **Windows** installers are not signed yet, so SmartScreen may warn you.
- **Android** asks you to allow installs from the source you downloaded the `.apk` with.
- **iOS** builds on the Releases page have to be re-signed before they install, with a sideloading tool or your own
  Xcode team.

ngterm downloads updates in the background and offers **Install Update** in the title bar, unless you turn that off in
Settings ▸ General ▸ Updates. `.deb`, `.rpm`, Arch package and macOS `.pkg` installs ask for your password when you
press it. The Android app notifies you when a new release is out and installs it from Settings ▸ Updates. To verify a
download, see [release signing](docs/release-signing.md).

## Get started

1. **Learn a few keys.** These are the defaults. The menus show the key of each command.

   | | Linux and Windows | macOS |
   |---|---|---|
   | New session | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> | <kbd>⌘</kbd><kbd>N</kbd> |
   | New workspace | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>W</kbd> | <kbd>⇧</kbd><kbd>⌘</kbd><kbd>N</kbd> |
   | Split the session | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd> | <kbd>⌘</kbd><kbd>D</kbd> |
   | Scratch terminal | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>J</kbd> | <kbd>⌘</kbd><kbd>J</kbd> |
   | Zoom the terminal | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Enter</kbd> | <kbd>⇧</kbd><kbd>⌘</kbd><kbd>↩</kbd> |
   | Dashboard | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> | <kbd>⇧</kbd><kbd>⌘</kbd><kbd>G</kbd> |
   | Jump to a session | <kbd>Ctrl</kbd>+<kbd>P</kbd> | <kbd>⌃</kbd><kbd>P</kbd> |
   | Search the sessions in the sidebar | <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>F</kbd> | no default key |
   | Everything else, in the command palette | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> | <kbd>⌃</kbd><kbd>⇧</kbd><kbd>P</kbd> |

2. **Connect your agents.** On first launch, ngterm offers to install the agent skill and the agent status hooks.
   Accept, then start a new agent, and its status shows up in the sidebar. Both are also in the **Help** menu. With the
   skill installed, you can ask your agent to split panes, show a page or build you a shortcut.
   For **Oh My Pi** (`omp`), start it once before you install the hooks. The hooks and skill installers use
   `~/.omp/agent/extensions/ngterm-status.ts` and `~/.omp/agent/skills/ngterm`. Restart OMP after installation.
3. **Turn on Live sessions.** Set **Settings ▸ General ▸ Restore sessions** to **Live sessions**, then restart ngterm.
4. **Want `ngtermctl` outside ngterm?** It already works in ngterm's own terminals. Linux packages and the Windows
   installer also put it on your `PATH`. Everywhere else, choose **Help ▸ Install Command Line Tool…**.

Keys, hooks and the terminal itself are all configurable, in `keymap.conf`, `hooks.conf` and `ghostty.conf`. You will
find them in `~/.config/ngterm` on Linux and macOS and in `%APPDATA%\ngterm` on Windows.

## Script it

Everything you can do with the mouse, a script or an agent can do with `ngtermctl`:

```sh
id=$(ngtermctl session new --name review --cwd ~/project --command claude)
ngtermctl session wait --target "$id" --until completed
ngtermctl notify --target "$id" --title "Review" "Finished, take a look"
ngtermctl ask open "Deploy to staging?" --button yes --button no
```

Run `ngtermctl --help` for the full list. The [cookbook](cookbook/) has ready-made workflows to copy into your setup, such
as a searchable Go to window over every session and pane.

## Work from another machine

Any computer running ngterm can share its Live sessions over ssh. On your desktop, list the machine in `remotes.conf`
(one `destination [label]` per line, with key-based ssh set up), then choose **File ▸ Attach Remote…**.

ngterm gives ssh 10 seconds to reach a machine. To change that, add a line to `remotes.conf`:
`connect-timeout = 20` for every machine, or `connect-timeout HOST = 30` for one machine (1 to 300 seconds). On an
iPhone or iPad, Settings ▸ Connections sets it for every machine (3 to 60 seconds), and a machine's own form can set a
different one.

On a phone, the app creates an ssh key on first launch and shows the line to add to `~/.ssh/authorized_keys` on each
machine. Then add the machine by host, port and user. On Android, Settings ▸ Connections sets the connection
timeout for every machine (10 seconds by default), and the machine's own form can set a different one.

You can attach to Linux, macOS and Windows machines, from a Linux, macOS or Windows desktop or from the phone app. A
Windows machine needs Windows' OpenSSH server, with key-based ssh set up for your account; a Windows desktop uses the
`ssh` on its `PATH`, Windows' own OpenSSH client by default.

A Mac running [agterm](https://github.com/umputun/agterm) in Live sessions mode works too, from every desktop and the
phone app: ngterm finds out which app answers, and the desktop marks those sessions **agterm** in the title bar. They
lack what is ngterm's own: the agent chat view (the phone app says so when you open one), Kitty clipboard paste, renames
made on that Mac and page companions it opens later. When a Mac runs both apps, you see the sessions of both, agterm's
marked as such; write `agterm:HOST` or `ngterm:HOST` in `remotes.conf` to list one app only. A session keeps the app it
was attached from, after a relaunch too. agterm lists only sessions started in its Live sessions mode: when it is in
another mode, the session picker, `ngtermctl live tree` and the phone apps say so and what to change on that Mac. A
remote window opens on an agterm-server too: `ngtermctl window remote open agterm:HOST`.

### A server without a display

To host sessions on a Linux machine with no screen, install the server there from your desktop:

```sh
ngtermctl server install me@buildbox   # -p PORT, -i KEY, -J JUMP and -F CONFIG pass to ssh
```

It installs the ngterm-headless release of your own ngterm's version under `~/.local/lib/ngterm` on that machine, as a
systemd user service that keeps running after you log out, and sets up the agent skill and status hooks there. The
release download is checked against the checksums signed for that release before anything reaches the host. Run it
again after you update ngterm to upgrade the server; your sessions keep running. `--from FILE` installs a Linux release
archive (`ngterm-VERSION-linux-ARCH.tar.gz`) you already downloaded. It exits 3 when the server is installed but the
agent hooks are not, with the reason above. The host needs systemd with lingering allowed for your user; when it is
not, the command stops and prints what to ask an administrator.

On a macOS or Windows machine, or a Linux one without systemd, install ngterm there and run its windowless version:

```sh
ngterm-headless --detach   # keeps running after you log out
```

Give it a few seconds to start, then create a session to attach to:

```sh
ngtermctl session new --name build
```

To work with the server's sessions, choose **File ▸ Open Remote Window…** on your desktop (or run
`ngtermctl window remote open HOST`). A window opens with the server's sidebar: its workspaces and sessions, their
status, and the dialogs, pickers and pages they open. The sessions run on the server, so they keep running when your
computer sleeps or the network drops; the window reconnects by itself and tells you while it waits. Closing a session
there asks whether to detach it, which only hides it here, or end it on the server. **File ▸ Detached Sessions…**
shows a detached session again.

`ngtermctl` has to be on the `PATH` of ssh logins. The `.deb`, `.rpm`, Arch and Windows `.msi` packages take care of
that, and a portable Windows folder adds itself the first time `ngterm-headless` starts there. With a portable or macOS
install, link `ngtermctl` into `~/.local/bin` or `/usr/local/bin`. On Windows, Task Scheduler can run
`ngterm-headless --detach` at logon so the server comes back after a reboot. ngterm sets up the agent skill and status
hooks on the server each time it starts, so agents you run there report their status too.

## Troubleshooting

### Selected text is not on the clipboard

Selecting text doesn't touch the system clipboard. Middle-click pastes the selection, and
<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> (<kbd>⌘</kbd><kbd>C</kbd> on macOS) copies it. To also copy every
selection to the clipboard, add `copy-on-select = both` to your config.

### WebKit sandbox on Ubuntu (AppArmor)

Ubuntu 23.10 and later refuse HTML pages until ngterm's AppArmor profile is installed. The `.deb` package does this for
you. For an AppImage or a tarball, follow
[these steps](docs/development.md#webkit-sandbox-on-ubuntu-apparmor).

### Something else

Please [open an issue](https://github.com/nickalie/ngterm/issues). The log is `ngterm.log` in ngterm's state directory:
`~/.local/share/ngterm` on Linux and macOS, and `%LOCALAPPDATA%\ngterm` on Windows.

## Build from source and contribute

Build instructions, tests, architecture and internals are in the
[technical reference](docs/development.md).

## Credits

ngterm is a Rust port of [agterm](https://github.com/umputun/agterm) by Umputun, and it stands on
[Ghostty](https://ghostty.org)'s terminal engine, [GPUI](https://gpui.rs) from Zed, and
[herdr](https://github.com/herdrdev/herdr)'s session server. Third-party notices are in [NOTICE](NOTICE).

Released under the [MIT License](LICENSE).
