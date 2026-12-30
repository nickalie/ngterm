<h1 align="center"><img src="resources/icons/ngterm-logo.svg" alt="ngterm" width="180"></h1>

<p align="center"><strong>A fast, scriptable terminal for running many coding agents at once.</strong></p>

<p align="center">Linux · Windows · macOS · with companion apps for Android and iOS</p>

<p align="center">
  <a href="https://github.com/nickalie/ngterm/releases/latest"><img src="https://img.shields.io/github/v/release/nickalie/ngterm?label=download" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/nickalie/ngterm" alt="MIT license"></a>
</p>

https://github.com/user-attachments/assets/7669b416-bf05-4db0-9bcd-01520c751ece

<p align="center"><em>The two-minute ngterm film. More at <a href="https://ngterm.com">ngterm.com</a>.</em></p>

Run three or four coding agents and a row of tabs stops helping: which one finished, which one is stuck, which one is
waiting for your answer? ngterm gives every agent a named session, groups sessions into workspaces, and shows who needs
you on the sidebar. Your sessions keep running when you quit or update the app, and you can pick them up from another
computer or your phone.

## What you get

**See who needs you.** Claude Code, Codex, Pi, Oh My Pi, OpenCode, Antigravity CLI (`agy`) and GitHub Copilot CLI
report whether they are working, blocked or done, right on their row in the sidebar. Jump straight to the one that
needs you, or watch several sessions at once in the dashboard.

**Sessions that outlive the app.** With Live sessions on, you can quit, update or relaunch ngterm while your programs
keep running, including an agent in the middle of a task. The next launch brings them back as they were. Works with
bash, zsh, fish and PowerShell.

**Any shell on Windows.** A session can run Git Bash, PowerShell, Command Prompt or an installed WSL distribution:
pick one from the sidebar's **+** menu, or set the default in **Settings ▸ General ▸ Default shell**. Changing the
default leaves existing sessions on their shell, and Live sessions keep these shells running when the window closes.

**Your work on any machine.** A session running on another computer can sit in your own sidebar as a row, with its
status and notifications. A server with no display can host sessions too.

**Your agents on your phone.** The Android and iOS apps connect over ssh to view and drive your sessions. A pane
running Claude Code, Codex or Pi can appear as a chat: send prompts, answer permission requests and attach photos or
files from your phone. On an iPhone or iPad you also see the pages that they open: a report, an image, a log or a web
app that runs on that machine.

**Two ideas to learn.** Workspaces hold sessions, and a session can split in two. A scratch terminal, floating
overlays, and companion sessions pinned under their parent cover the rest.

**More than text.** A session can show images, Markdown, source files, diffs, live-following logs and full HTML pages
on top of the terminal. Click a file path in the terminal and the file opens right there, even in a session attached
from another computer. Markdown pages follow links to neighboring files, and a page can be a session of its own in the
sidebar.

**Scriptable end to end.** `ngtermctl` drives almost everything: create sessions, type into them, ask a question in a
dialog, post a notification, wait for an agent to finish. Install the agent skill, and your agent can arrange its own
workspace. Agents can even send each other messages.

**Built on Ghostty.** Terminal emulation comes from [Ghostty](https://ghostty.org)'s engine, drawn on the GPU. Your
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

What each platform needs:

- **Linux:** Ubuntu 24.04 or newer, or a current Debian, Fedora, Arch or openSUSE, plus a Vulkan graphics driver.
  HTML pages need a web engine. ngterm uses your system's if it is recent enough; otherwise it downloads one, about
  120 MB, the first time you open a page.
- **macOS:** a Metal-capable Mac. Builds are not notarized yet, so the first launch may need your approval under
  System Settings ▸ Privacy & Security.
- **Windows:** installers are not signed yet, so SmartScreen may warn you.
- **Android:** allow installs from the app you downloaded the `.apk` with.
- **iOS:** re-sign the `.ipa` before it installs, with a sideloading tool or your own Xcode team.

ngterm downloads updates in the background and offers **Install Update** in the title bar. To turn that off, use
Settings ▸ General ▸ Updates. With a `.deb`, `.rpm`, Arch package or macOS `.pkg` install, **Install Update** asks for
your password. The Android app tells you when a new release is out and installs it from Settings ▸ Updates. To verify a
download, see [release signing](docs/release-signing.md).

## Get started

1. **Learn a few keys.** These are the defaults; the menus show the key for each command.

   | | Linux and Windows | macOS |
   |---|---|---|
   | New session | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> | <kbd>⌘</kbd><kbd>N</kbd> |
   | New workspace | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>W</kbd> | <kbd>⇧</kbd><kbd>⌘</kbd><kbd>N</kbd> |
   | Split the session | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd> | <kbd>⌘</kbd><kbd>D</kbd> |
   | Move between the panes of a split | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>←</kbd> / <kbd>→</kbd> | <kbd>⌥</kbd><kbd>⌘</kbd><kbd>←</kbd> / <kbd>→</kbd> |
   | Scratch terminal | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>J</kbd> | <kbd>⌘</kbd><kbd>J</kbd> |
   | Zoom the terminal | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Enter</kbd> | <kbd>⇧</kbd><kbd>⌘</kbd><kbd>↩</kbd> |
   | Dashboard | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> | <kbd>⇧</kbd><kbd>⌘</kbd><kbd>G</kbd> |
   | Jump to a session | <kbd>Ctrl</kbd>+<kbd>P</kbd> | <kbd>⌃</kbd><kbd>P</kbd> |
   | Back / forward through the sessions you visited | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>←</kbd> / <kbd>→</kbd> | <kbd>⌘</kbd><kbd>[</kbd> / <kbd>⌘</kbd><kbd>]</kbd> |
   | Search the sessions in the sidebar | <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>F</kbd> | no default key |
   | Everything else, in the command palette | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> | <kbd>⌃</kbd><kbd>⇧</kbd><kbd>P</kbd> |

2. **Connect your agents.** On first launch, ngterm offers to install the agent skill and the agent status hooks.
   Accept, start a new agent, and its status shows up in the sidebar. Both installers are also in the **Help** menu.
   With the skill installed, you can ask your agent to split panes, show a page or build you a shortcut.

   **Oh My Pi** (`omp`) needs two extra steps: start it once before you install the hooks, and restart it afterwards.
   Its hook goes to `~/.omp/agent/extensions/ngterm-status.ts` and its skill to `~/.omp/agent/skills/ngterm`.
   **Antigravity CLI** (`agy`) is the same: start it once, so that `~/.gemini/config` exists, then install the hooks
   and restart it.
   **GitHub Copilot CLI** (`copilot`) too: start it once, so that `~/.copilot` (or your `COPILOT_HOME`) exists, then
   install the hooks and restart it.
3. **Turn on Live sessions.** Set **Settings ▸ General ▸ Restore sessions** to **Live sessions**, then restart ngterm.
   Your programs then stay alive when you quit ngterm. After a reboot, Claude Code and Codex start again in the
   conversations they had. Codex asks you once to trust the hooks for this.
4. **Want `ngtermctl` outside ngterm?** It already works in ngterm's own terminals, and Linux packages and the Windows
   installer put it on your `PATH`. Everywhere else, choose **Help ▸ Install Command Line Tool…**.

Keys, hooks and the terminal itself are configured in `keymap.conf`, `hooks.conf` and `ghostty.conf`. They live in
`~/.config/ngterm` on Linux and macOS and in `%APPDATA%\ngterm` on Windows. To find errors in a changed keymap before
it replaces the live one, run `ngtermctl keymap check FILE`.

## Script it

Everything you can do with the mouse, a script or an agent can do with `ngtermctl`:

```sh
id=$(ngtermctl session new --name review --cwd ~/project --command claude)
ngtermctl session wait --target "$id" --until completed
ngtermctl notify --target "$id" --title "Review" "Finished, take a look"
ngtermctl ask open "Deploy to staging?" --button yes --button no
```

Run `ngtermctl --help` for the full list. The [cookbook](cookbook/) has ready-made workflows to copy into your setup,
such as a searchable Go to window over every session and pane.

## Work from another machine

Any computer running ngterm can share its Live sessions over ssh.

**From a desktop**, choose **File ▸ Edit Remotes…** and list the machine, one `destination [label]` per line, with
key-based ssh set up. Then choose **File ▸ Attach Remote…**. To see only the sessions whose agent waits, works or is
done, choose **File ▸ Attach Remote Attention…** (Ctrl+Alt+Shift+I, or ⌥⇧⌘R on macOS). To start a new session there
instead, choose **File ▸ New Remote Session…** or run `ngtermctl session new --remote HOST`: the session opens in your
current workspace.
The list is `remotes.conf`, and the same file can go on every computer: the menus leave out the one you are on, and
`ngtermctl remote list` marks it.

**A whole window from another desktop:** when that computer's ngterm is in Live sessions mode, choose **File ▸ Open
Remote Window…**, or run `ngtermctl window remote open HOST`. A window opens with that window's sidebar: its
workspaces, sessions and their status. If that computer has several windows, the menu asks which one; with
`ngtermctl`, add `--origin-window W` to name one.

**From a phone**, pair with a code. On the computer, open **Settings ▸ Phones** and choose **Add Phone…**; on a server,
run `ngtermctl phone pair`. In the app, tap **Add machine** and scan the code, or paste it. To remove a phone later, use
the same settings page or `ngtermctl phone remove`.

You can also add a machine by hand. The app creates an ssh key on first launch and shows the line to add to
`~/.ssh/authorized_keys` on each machine. Then enter the machine's host, port and user.

Paste or drop files, folders or a copied image into a session from another machine, and ngterm copies them to that
machine first, then types their paths there. The other machine needs an ngterm with this feature. Files are kept for
24 hours, readable only by your account. An image you paste into a local session is saved as a PNG file, and ngterm
types its path.

A web address that a program on another Linux machine with no browser of its own, such as a server, opens (a login
link, a local dev server) opens in your desktop's browser; a `localhost` address opens through a forward to that
machine. A machine with its own desktop, or a Mac or Windows machine, opens the address there. Only sessions started after the other machine's ngterm got this feature do it. In the other cases, or
in an older session, Ctrl+Shift+click (Cmd+Shift+click on macOS) on the link opens it on your desktop.

You can attach to Linux, macOS and Windows machines, from any desktop or the phone app. A Windows machine needs
Windows' OpenSSH server, with key-based ssh set up for your account. A Windows desktop connects with the `ssh` on its
`PATH`, which is Windows' own OpenSSH client by default.

ngterm gives ssh 10 seconds to reach a machine. On a desktop, change it in `remotes.conf`: `connect-timeout = 20` for
every machine, or `connect-timeout HOST = 30` for one, from 1 to 300 seconds. On a phone, Settings ▸ Connections sets it
for every machine (3 to 60 seconds on iPhone and iPad, 10 seconds by default on Android), and a machine's own form can
set a different one.

### Macs running agterm

A Mac running [agterm](https://github.com/umputun/agterm) in Live sessions mode works too, from every desktop and the
phone app. ngterm detects which app answers, and the desktop marks those sessions **agterm** in the title bar.

These sessions lack what only ngterm has: the agent chat view (the phone app says so when you open one) and Kitty
clipboard paste. An agterm before v0.47.0 also does not send the renames made there, and one before v0.44.0 does not
hand over the page companions it opens later; the desktop's title bar says so for such a session.

When a Mac runs both apps, you see the sessions of both, with agterm's marked. To list only one app, write
`agterm:HOST` or `ngterm:HOST` in `remotes.conf`. A session stays with the app it was attached from, even after a
relaunch.

agterm lists only sessions started in its Live sessions mode. When it is in another mode, the session picker,
`ngtermctl live tree` and the phone apps say so and tell you what to change on that Mac. A remote window opens on
such a Mac too, from agterm v0.43.0 on, and on an agterm-server: `ngtermctl window remote open agterm:HOST`. If the Mac
has more than one window open, name one with `--origin-window W`.

### A server without a display

To host sessions on a Linux machine with no screen, install the server there from your desktop:

```sh
ngtermctl server install me@buildbox   # -p PORT, -i KEY, -J JUMP and -F CONFIG pass to ssh
```

This installs the ngterm-headless release of your ngterm's version into `~/.local/lib/ngterm` on that machine. It runs
as a systemd user service, so it keeps running after you log out, and comes with the agent skill and status hooks.
Before anything reaches the host, the download is checked against the checksums signed for that release.

To upgrade the server after you update ngterm, run the same command again; your sessions keep running. To install a
Linux release archive you already downloaded (`ngterm-VERSION-linux-ARCH.tar.gz`), add `--from FILE`.

The host needs systemd with lingering allowed for your user. Without it, the command stops and prints what to ask an
administrator. If the server installs but the agent hooks don't, the command prints why and exits with code 3.

On a macOS or Windows machine, or a Linux one without systemd, install ngterm there and run its windowless version:

```sh
ngterm-headless --detach   # keeps running after you log out
```

Give it a few seconds to start, then create a session to attach to:

```sh
ngtermctl session new --name build
```

To work with the server's sessions, choose **File ▸ Open Remote Window…** on your desktop, or run
`ngtermctl window remote open HOST`. A window opens with the server's sidebar: its workspaces and sessions, their
status, and the dialogs, pickers and pages they open. The sessions run on the server, so they keep running when your
computer sleeps or the network drops. The window reconnects by itself and tells you while it waits.

Closing a session in that window asks whether to detach it, which only hides it here, or end it on the server.
**File ▸ Detached Sessions…** shows a detached session again.

`ngtermctl` has to be on the `PATH` of ssh logins. The `.deb`, `.rpm`, Arch and Windows `.msi` packages take
care of that, and a portable Windows folder adds itself the first time `ngterm-headless` starts there. With a portable
or macOS install, link `ngtermctl` into `~/.local/bin` or `/usr/local/bin`. On Windows, Task Scheduler can run
`ngterm-headless --detach` at logon so the server comes back after a reboot.

Each time the server starts, it sets up the agent skill and status hooks, so agents you run there report their status
too.

## Troubleshooting

### Selected text is not on the clipboard

Selecting text doesn't touch the system clipboard. Middle-click pastes the selection, and
<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> (<kbd>⌘</kbd><kbd>C</kbd> on macOS) copies it. To copy every selection to
the clipboard as well, add `copy-on-select = both` to your `ghostty.conf`.

### WebKit sandbox on Ubuntu (AppArmor)

Ubuntu 23.10 and later refuse to show HTML pages until ngterm's AppArmor profile is installed. The `.deb` package
installs it. For an AppImage or a tarball, follow [these steps](docs/development.md#webkit-sandbox-on-ubuntu-apparmor).

### Something else

[Open an issue](https://github.com/nickalie/ngterm/issues). ngterm writes its log to `ngterm.log` in its state
directory: `~/.local/share/ngterm` on Linux and macOS, and `%LOCALAPPDATA%\ngterm` on Windows.

## Build from source and contribute

Build instructions, tests, architecture and internals are in the [technical reference](docs/development.md).

## Credits

ngterm is a Rust port of [agterm](https://github.com/umputun/agterm) by Umputun, and it stands on
[Ghostty](https://ghostty.org)'s terminal engine, [GPUI](https://gpui.rs) from Zed, and
[herdr](https://github.com/herdrdev/herdr)'s session server. Third-party notices are in [NOTICE](NOTICE).

Released under the [MIT License](LICENSE).
