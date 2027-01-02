# ngterm technical reference

How ngterm is built, tested, released and put together, and where it differs from upstream
[agterm](https://github.com/umputun/agterm). For what ngterm is and how to install it, see the
[README](../README.md).

## Names, paths and differences from upstream

ngterm: [agterm](https://github.com/umputun/agterm) in Rust, a GPUI terminal over Ghostty's libghostty-vt, driven by
`ngtermctl` over a control socket. Linux, Windows and macOS have native frontends; see [Windows](#windows) and
[macOS](macos.md) for their build and test instructions. The macOS frontend requires a Metal-capable Mac;
the Tahoe VM can test native services and nonvisual behavior but has no Metal GPU. Everything below describes the
Linux build unless it names another OS.

- The Linux build's application id is `com.nickalie.ngterm`, its state dir `$XDG_DATA_HOME/ngterm` (else
  `~/.local/share/ngterm`) with the control socket at `<state dir>/ngterm.sock`, and its config dir `~/.config/ngterm`
  (keymap, hooks, ngterm-scoped ghostty config).
  One instance runs per application id: the first owns the id's name on the session bus and serves `GApplication`'s
  D-Bus protocol there (through `zbus`), and a later launch of this build forwards its activation to it and exits
  before touching the state. The Windows build's dirs, control pipe and registrations are in [Windows](#windows).
- The binaries are `ngterm`, `ngtermctl` and `ngterm-session`, the crates `ngterm-*`, and every variable the app sets
  or reads is `NGTERM_*` (a pane's `NGTERM_SESSION_ID`, `NGTERM_SOCKET`, `NGTERM_PANE_ID`, the attach contract's
  `NGTERM_LIVE_*`; upstream's are `AGTERM_*`). A reinstall of the agent-status hooks or the skill over one made
  before the build took these names (in `~/.config/agterm/agent-status`) moves it onto them, into
  `~/.config/ngterm/agent-status`: the rc and Codex blocks, the Claude hooks, this build's old Pi and OpenCode plugins
  (agterm's own, at the same paths, stay) and the skill's marker. The old
  `agterm-*` wrappers stay in the package: shells started before the update keep reporting through them, and a config
  the merge could not repoint (a hand-written Codex block) finds them but reports nothing from a new pane until it
  names the `ngterm-*` ones.
- The CLI is `ngtermctl` (upstream's is `agtermctl`), and the Help menu's installers use this build's names too:
  Install Command Line Tool… links the bundled `ngtermctl` into `~/.local/bin` (an `agtermctl` there is left alone),
  and Install Agent Skill… installs the `ngterm` skill, which drives the app through `ngtermctl`, into
  `~/.claude/skills/ngterm`, `~/.codex/skills/ngterm`, `~/.pi/agent/skills/ngterm` and `~/.omp/agent/skills/ngterm`
  for the agents present
  (an `agterm` skill there is left alone).
- One extension beyond upstream: Live sessions in bash and PowerShell login shells too (upstream: zsh and fish),
  under the Rust-only capability `live-any-shell`; PowerShell gets ngterm's own shell integration
  (`resources/shell-integration/pwsh`), since Ghostty has none.
- Oh My Pi (`omp`) has a separate managed lifecycle extension, installed when `~/.omp/agent` exists:
  `~/.omp/agent/extensions/ngterm-status.ts`. It reports `active --blink` on `agent_start`, keeps that status on
  `agent_end` while `willContinue` is true (including background work), reports `completed --auto-reset` on the final
  `agent_end`, and clears to `idle` on `session_shutdown`. It uses the shared wrapper, including the PowerShell form
  on Windows, and does nothing outside ngterm. Each wrapper call starts after the previous call ends. On Windows,
  where a cold `powershell.exe` needs some seconds, a call gets 10 s and the turn does not wait for it; the Pi
  extension does the same (`build/patches/agent-status/0004-windows-forms.patch`). Upstream waits up to 1 s. On
  Windows OMP ends its child processes when it exits, and it stops a `session_shutdown` handler after 2 s, so the
  `idle` report at exit does not arrive there. The key or command that quits OMP resets a `completed` status. OMP runs the extension again in each subagent session (task tool,
  `/tan` clones) with the pane of the parent, so it reports only for the top-level session (`ctx.agent.kind`). The
  Claude adapters recognize `omp` as a parent agent, so a Claude worker cannot reset its status. Restart OMP after installation. The installers preserve unmarked user files;
  custom OMP config directories and named profiles need manual installation into their own `extensions/` and
  `skills/` directories. The resource is maintained in `build/patches/agent-status/0012-oh-my-pi.patch`.
- The installers keep more of the user's files than upstream's. A read-only file that needs a change stays, where
  upstream replaces it: for the Claude Code and Codex configs this stops the install, for the others it is a warning,
  and for a plugin from before the rename only a log line. A skill that is or holds a symlink, and a skill whose
  `SKILL.md` the user made read-only, are skipped with a message. A backup replaces no earlier one: the next goes to
  `.bak.1`, and so on. A skill update is made in the folder `.ngterm-update` beside the skill, and the next update
  settles one that a crash stopped.
- Another extension beyond upstream: Install Agent Status Hooks… also wires a restore adapter
  (`resources/agent-status/ngterm-agent-restore.sh`) into Claude Code's `SessionStart`, `UserPromptSubmit` and `SessionEnd` hooks (Codex
  and Pi are in the next items). On every session start it pins the pane's `session restore`
  line to the live conversation (`claude --resume <id> || claude`), so a rerun launch, or a Live launch after a reboot, brings each pane back to the conversation it
  was in last, through /clear, /resume and forks; a deliberate exit clears the pin, an ngterm quit keeps it. A new
  conversation takes the pin of another one only at its first prompt, because the `|| claude` of a pin also runs when a
  signal or a crash ended the resumed Claude Code. It skips
  `claude -p`, SDK runs and subagents. Upstream ships the idea only as its `claude-session-resume` cookbook recipe;
  the script's header holds the details. On POSIX, an ngswap Claude launch uses helper-prepared resume and fresh
  commands instead of bare `claude`, preserving the account and configuration paths. That optional branch needs
  python3 and the ngswap profile recipe; Windows retains the ordinary pin form.
- The Codex adapter (`resources/agent-status/ngterm-codex-status.sh`) keeps the pin of a pane's interactive Codex:
  `codex resume <id> --no-daemon || codex --no-daemon`, without the flag for a Codex that runs without it. A pane with
  PowerShell gets `…; if ($LASTEXITCODE -ne 0) { … }`. ngterm names the shell of each pane in `NGTERM_SHELL` for this,
  and the Claude Code hook on Windows reads it too. The header of the script says who pins, and which pin a prompt
  replaces and the end of Codex clears. The installer adds a `SessionEnd` hook for that clear, which upstream does not
  have. A Codex on the shared daemon gets no pin, for example that of `session new --command codex` or of a shell without
  the shell integration: the daemon runs its hooks, and neither their environment nor their payload names the pane. A
  wrong pin is worse than none. ngterm does not add `--no-daemon` to such a command, because the Codex apps then lose the
  control of that session. `session new --command "codex --no-daemon"` gets a pin.
  Codex runs the `SessionEnd` hook only after the user trusts it. Until then a normal exit keeps the pin. An existing desktop install
  gets this from Help ▸ Install Agent Status Hooks, a server from the next start of `ngterm-headless`.
- Both commands of a Claude Code or Codex pin repeat a fixed list of the options that the agent was started with, for
  example `claude --resume <id> --model opus || claude --model opus`. The hooks get them from `ngtermctl agent options
  AGENT` (`crates/ngterm-ctl/src/agent/options.rs`), which reads the command line of the agent above it and quotes each
  word for the shell of the pane. `agent/options/table.rs` has the list: the model, the permission mode or the sandbox
  and approvals, the options that limit the tools, and the files and directories. A prompt and an option that is not in
  the list are not repeated. A value that can hold a secret is not repeated: `--settings` and `--mcp-config` go only
  with a file path, and `-c` only with a safe key. A file in a temporary directory is left out, because a reboot can
  remove it. A relative path goes into the pin as a full path, because the pane can come back in another directory. It
  counts from `CLAUDE_PROJECT_DIR`. If nothing is there, it is left out. The `--add-dir` of Codex is not repeated, because
  `codex resume` refuses it for a conversation that is not loaded.
  For Claude Code, the permission mode of the last prompt replaces the one of the command line, and so does the model that the hook gets after `/clear` or a compaction. Both stay after a `/clear`, and a new
  process starts with those of its own command line. After a `/resume` the pin has the default mode until the next
  prompt, or plan mode if Claude Code was in it, because the conversation can be in plan mode and the hook gets no mode.
  The pin of a background job has `claude attach <job>` between its two commands: `claude --resume` with options refuses
  a job that still runs. For Codex, the payload tells only if it asks for approvals. If it does and the command line
  turns them off, the pin has the fixed pair of the next item. If the command line cannot be read, the pin has no options. If the pin is too long, the files and directories go first, then the options that limit the agent.
- A restored agent does not come back with more access than before. If an option that can hold a limit is not repeated,
  each mode, sandbox and approval goes too, and one fixed pair takes their place: `--permission-mode default` for Claude
  Code (`plan` if it was in plan mode), `-a on-request -s read-only` for Codex. An option that the table does not have
  counts as one that can hold a limit, and so does `--approve-for-me`, which Codex applies to the first conversation only.
  A Codex with `--yolo` and `-s` or `-a` gets the pair too, on one side of `resume` or on both. To keep the mode of a
  Claude Code with an inline `--settings '{…}'`, put the settings in a file outside a temporary directory. If no limit is
  lost, the options stay as the user typed them.
- A Live launch runs the pin in each pane whose live session is new, thus after a reboot or a lost server, before the
  captured command. Upstream ignores the pin in Live. A live session that survived ignores it too
  (`crates/ngterm-core/src/restore/spawn_plan.rs`). `ngterm-headless` does the same. The program returns to the login
  shell when it ends.
- An agent that the user ended stays ended. Its hook sends `session restore --ended AGENT` (the `ended` mode of
  `session.restore`), which drops the pin, and the saved command if it starts that agent. If the creation command starts
  it, the hook also marks the pane (`PaneRestore::agent_ended`, saved as `agentEnded` and `splitAgentEnded`). A marked
  pane leaves its creation command out at each start, in Live and rerun. A command starts the agent if one of its words
  is the name of the agent, by any path, its npm package, or a script in that package (`command_restore::names_agent`).
  Thus `nix develop` stays.
  A wrapper with a different name is not found, and it starts a new agent after the user ended the old one. A command
  saved later still runs, and so does a pin. `session restore --clear` removes the mark, but not with `--if-pin`, which the hooks use. A command session whose program
  ends closes its row as before.
- A shutdown ends the agents, the session server and the app in any order. An agent that is the command of its session
  closes the row when it ends, and the next launch did not have it. Thus a row that a signal ended (SIGTERM, SIGHUP,
  SIGKILL, also as the exit code 129, 137 or 143 of a creation command), or that ended with the session server, stays in
  the window file for 5 seconds (`SHUTDOWN_LIMIT`, `crates/ngterm-core/src/model/shutdown_rows.rs`). The user sees the
  row close at once. If the app ends in that time, the next launch has the row, with its pin. After that time the file
  loses the row too. A normal exit keeps nothing itself. If it closes a row in which a signal ended a program less than
  5 seconds before, the row stays with only the panes that a signal ended.
  After an update of ngterm on Linux or macOS, the new session server
  cannot tell how a program from before it ended. Such an end counts as one by a signal, thus a row that the user ends
  in the last 5 seconds before a quit comes back. On Windows an exit has no signal, thus only the lost session server
  or one of these exit codes counts there.
- zsh ends with the exit code 1 after SIGHUP, as after an `exit 1` of the user. Its integration (Ghostty patch 0007)
  reports the code 65665 before such an end (`CommandLine::hung_up`), and only then the code 1 keeps the row. No program
  has that code, and a prompt after the report does not cancel it: a zsh that exits can draw its prompt again, for
  example when a background job ends. The proof is the signal handler: zsh exits inside it, and there the system blocks
  SIGHUP. An exit by the user does not block it. It makes no difference what zsh does at that time. These limits stay,
  and there the row closes as after an `exit 1`: zsh with no integration, a restricted zsh (`setopt restricted`), and a
  zsh whose own trap for SIGHUP exits with 1 at the prompt or during a foreground job. In a builtin or a command
  substitution, such a trap runs inside the handler, and the row stays. In three more cases the row closes:
  - A `.zshrc` that sets `zshexit_functions=(...)` removes the hook. `zshexit_functions+=(...)` and `add-zsh-hook` keep
    it.
  - A trap for EXIT or a `zshexit` function of the user that exits with a code other than 1: only the code 1 counts.
  - `exec zsh`: the new zsh has no integration, if `.zshrc` does not load it.

  zsh before 5.9.2 (macOS has 5.9) has a fault: a job with a pipe that ends after the hangup can crash it, before a hook
  can report. Thus an end by a signal of a crash (SIGSEGV, SIGABRT, SIGBUS, SIGTRAP, SIGILL) keeps the row too
  (`ExitStatus::program_end`).
- The quit capture keeps the last saved command of a pane whose terminal does not answer, because a shutdown can end
  the session server before the app. A pane that the 500 ms limit of the capture leaves out keeps it too. That program
  can be one that ended after the last save. But if its shell reported the end 5 seconds (`SHUTDOWN_LIMIT`) or more
  before, the command goes, also from a row that stays in the file. That end counts only if it came after the autosave
  that saw the program: a program from a key binding has no command line of its own.
  Commands after that end do not change this: the autosave keeps its command line, which gets its own end
  (`CommandLine::program_end`). The program must start after the start of its line and before the end of that line
  (`ProcessTable::started`), and the check permits an error of 50 ms (`START_ERROR`). A program that started before the
  line has a shell in it (ssh) that sent the marks, or the line is the `fg` of an older job. The error does not apply to
  a prompt with no exit code before the line, because a shell in the program can draw it (`CommandLine::inner_prompt`).
  The app can read the end of a line late, when the autosave already found the program of the next line. Thus the autosave
  waits 500 ms (`SETTLE_TIME`) after it reads the programs. If a line ended and the program still runs, no end counts for
  that program (`ForegroundSamples::settled`). If a later line started, the autosave keeps that line with the program.

  A lost program costs more than one that comes back. Thus the command stays if its program can still run, and in these
  cases a program that the user ended can come back:
  - The program drew a prompt in the pane, which tells no exit code (ssh to a shell, Oh My Pi, Pi before 1.5.0). A
    PowerShell prompt that Ctrl-C stops before it reads the status has the same effect. So has a program that the user
    typed ahead of a prompt with no exit code.
  - A code of a stop signal (Ctrl-Z) with a later command does not count, because that command can be `fg`. fish reports
    the code 0 for Ctrl-Z. Thus a program that ended with 0 in fish 4.0.1 and later stays too if a later command started.
    ngterm knows these versions by the text of the command line in their mark. fish also reports 0 for `fg` and for
    `prog | cat`, so such a program stays too if it ended with a different code.
  - `fg` continued the program after another command line, for example Ctrl-Z, `git status`, `fg`, or `make &`, `fg`.
  - The program started before the app did, or while an autosave read a live pane.
  - The app read the end of the line before the program late, in an autosave that saw the program.
  - The start of the program is too early against the marks. On Linux and macOS, the computer slept while the program ran.
    On macOS and Windows, the system clock went forward. Or a busy app read the mark of the start more than 50 ms late.

  In these cases a program that still runs is forgotten if the pane does not answer:
  - The shell in the program reports a code at its first prompt (iTerm2's integration for bash).
  - The shell of the pane reports nothing, and the shell in the program got its first command less than 50 ms after the
    program started.
  - Ctrl-Z stops a program in fish before 4.0.1, which does not tell the text. Or it stops one in a longer line
    (`vim notes; git status`), or in a function of bash or zsh that has a command after the program. The marks are the same
    as after a normal end.
  - The app read the end of the line before the program more than 500 ms after an autosave saw the program.
  - On macOS and Windows, the system clock went back while the program (ssh) ran, and a command in its shell ended.
- The quit capture also keeps the last autosaved command of a pane if a shutdown ended that program. Upstream forgets it.
  Only the shell knows how a program ended: its integration reports the exit code of each command line (OSC 133,
  `Surface::command_line`). The command stays if the shell reported the code 129, 137 or 143 less than 5 seconds
  (`SHUTDOWN_LIMIT`) before the quit. It also stays if the command line ends after the quit started. For that, the quit
  waits up to 500 ms (`REPORT_LIMIT`) if a saved program is gone and its shell did not report the end. Each other end,
  for example Ctrl-C or `exit`, clears the command as before, and so does no report. There is one exception: if the
  shell reported the start of the command line and then ends too while the quit waits, the command stays. The script that
  replays a command in a live zsh, bash, fish or PowerShell pane reports its start and its status itself
  (`live/replay.rs`). These limits stay:
  - `sh`, `cmd.exe`, the bash of macOS, a Windows pane without a session server and a PowerShell without PSReadLine
    report no start of a line. Neither does a shell that the user starts in the shell or in its place (`exec zsh`),
    except fish 4, which sends the marks itself. If the user ends a saved program in such a shell, and a shutdown ends that shell before the
    next autosave, the program can come back: what the first shell reported is about the inner shell.
  - An app that starts while the live session already runs the program got no report of the start. If the shell ends
    before it reports while that app quits, the program is forgotten.
  - The marks of a shell in the program (`docker exec -it box fish`) count as those of the pane's shell, and Ctrl-Z and
    `fg` start a new command line. If a shutdown ends such a program before the quit, it can be forgotten.
  - A program that handles the signal and exits with a different code before the quit is forgotten. On Windows an exit
    has no signal, thus most programs that end before the quit are forgotten there.
- The Pi extension (`resources/agent-status/pi/ngterm-status.ts`) goes beyond upstream's, which reports a turn's start
  and end. It reports `blocked` while an extension's dialog holds a turn and `idle` when the interactive Pi ends. It
  also runs the restore adapter for the pane's own interactive Pi: at a session's start (`pi start`) the pane is
  pinned to `pi --session '<session file>' || pi` (on Windows to `pi --session "<session file>"`, which PowerShell,
  Git Bash and Command Prompt all take; a path with a character that double quotes expand, as `%` or `$`, goes into
  single quotes, which Command Prompt does not take), each turn (`pi prompt`) tells the agent record again, and the
  session's end (`pi end`) clears the pin only for the user's own quit. A Pi that starts with a new session takes the
  pin of another one only at its first prompt, as a new Claude Code does: the `|| pi` of a pin also runs when a signal
  or a crash ended the resumed Pi. The extension knows a new session by the reason of the start and by its session file,
  which Pi writes at the first message. Pi gives the reason `quit` also when a signal
  or a lost terminal ends it, so the extension listens for those and reports `killed`. Both commands of the pin repeat
  the flags Pi was started with that limit or change its tools, resources and instructions (`--no-tools`, `-e FILE`,
  an extension's own flags) or name its directories, also when `PI_OFFLINE` or `PI_CODING_AGENT_DIR` set them; with a
  flag that no shell quoting holds, the pane is not pinned. A Pi that another agent started in the pane changes
  neither the pin nor the record, except on Windows, where Pi runs as `node` and the ancestor walk does not count it.
  An ephemeral session (`--no-session`) gets neither pin nor record. The chat needs the session file at
  `<dir>/sessions/<project>/<file>.jsonl`, so a custom `--session-dir` of another layout gets the pin and no chat. An
  extension's question (`ask_user_question`) shows as a tool call, as only the terminal can answer it. The chat shows
  every branch of a session's tree, and its command list has no commands of Pi's extensions and packages.
- Another extension beyond upstream: the Codex status hook reports only for the pane's own interactive Codex. A
  Codex another agent started inside the pane inherits the pane's `NGTERM_*`, so the hook stays silent with a second
  agent above its Codex (the walk of `resources/agent-status/agent-owner.sh`, which upstream also runs for Codex since
  v0.45.0, ending at ngterm's pane boundary) and, beyond upstream, for a run without the TUI (`codex exec`, `codex
  review`); `resources/agent-status/ngterm-codex-status.sh` holds the details. On Windows, where
  the hook runs under Git Bash with no process table, only the `codex exec` rule applies. The shared status wrapper
  runs the same walk for what reports through it alone (the Pi and Oh My Pi extensions, the OpenCode plugins), in its
  POSIX form only.
- Another extension beyond upstream: a viewer makes and ends another machine's sessions, where upstream's only attaches
  and detaches. Attach Remote's picker offers New Session, also when the machine has nothing to attach, and
  an attached row's menu has New Session on HOST and End Session on HOST… (`crates/ngterm-core/src/remote/origin_sessions.rs`).
  End Session sends `session close --terminate` to an origin that serves it, so a session that origin attached from
  a third machine ends there too.
  File ▸ New Remote Session… and `session new --remote HOST` (upstream's #1034,
  `crates/ngterm-core/src/remote/session_new_run.rs`) take upstream's path onto the same origin commands: the host's
  `version` decides between a desktop and `ngterm-headless`. The phone apps keep their own New Session.
- Another extension beyond upstream, in an order that is the user's choice (2026-11-19): Attach Remote's picker
  starts with Attach All, then New Session, then the sessions, so Enter on an untouched picker attaches all. Attach All
  shows whenever the machine lists a session; with all of them attached here it attaches nothing and shows no error.
  Attach All attaches terminal sessions only: pick a top-level page session to attach it with its group (#930).
  A typed session name still selects that session (`session_items` in `crates/ngterm-core/src/remote/attach.rs`).
  In both pickers, the top-level sessions of a window come before its workspace sessions (upstream's #1228). Attach
  Remote Attention (upstream's #1143, `attach_remote_attention`, Ctrl+Alt+Shift+I on Linux and Windows) has no action
  rows: it lists only the sessions that report a status, blocked, active, then completed.
- File ▸ Edit Remotes… (upstream's #1169) opens `remotes.conf` in the editor overlay, and writes a starter first when
  the file is missing. The starter also shows ngterm's own `connect-timeout` lines. The Edit items are off in a window
  with no active session and on a page session, because the editor has no terminal to open over.
- Another extension beyond upstream, which has no sidebar search: a search field over the sidebar, in the title bar
  (atop the sidebar's column while the toolbar is hidden), keeps the sessions whose shown name holds its text,
  case-insensitive. Matches stay under their workspace rows, a workspace with none hides, and a matching companion
  brings its parent along, dimmed, as context. A workspace name does not match: a short text would keep whole
  workspaces. The search narrows what the focus filter and the flagged view keep. It never moves the selection, and
  navigation does not follow it (the session steps, `session go`, Ctrl-Tab): text typed in the GUI does not change what
  a script reaches. The field's Up and Down move its cursor among the matches instead. `focus_sidebar_search`
  (Ctrl+Alt+Shift+F on Linux and Windows, no default key on macOS; Search Sessions… in the palette and the View menu) gives the field the keyboard and shows a
  hidden sidebar. Return opens the cursor's match and gives its terminal the keyboard, the text kept. Escape empties
  the field and gives the terminal the keyboard back. The text survives a hidden sidebar but not a restart. The tree
  reads it back as `sidebarSearch`, Rust-only capability `sidebar-search` (`crates/ngterm-core/src/model/sidebar_search.rs`).
- Another extension beyond upstream, whose row menus close only the clicked row or the selection: Close All Sessions on
  the workspace row menu, which keeps the workspace, and a Close Sessions submenu on the session row menu (Close Other
  Sessions, Close Sessions Above, Close Sessions Below, Close All Sessions). The submenu acts on the clicked row's
  workspace, not on the selection, and includes rows that a search, a fold or the flagged view hides. Thus these items
  always ask first, as Delete Workspace does, except in a connected remote window, where rows with nothing left running
  on the server close with no question. The flat flagged lists have their own order, so Above and Below are
  disabled there. The parent of a clicked companion stays open, except for Close All Sessions.
- Attached rows show at once after a relaunch, as upstream's do (#999). Each window's file keeps the row itself, so the
  row is back under its id, in its place, before its machine answers
  (`crates/ngterm-core/src/model/saved_remote_rows.rs`). One check for each machine then settles the rows
  (`crates/ngterm-core/src/remote/restored.rs`). A terminal row attaches without the lead claim, and each pane names the
  lead it saved, so it takes back a lead that another attach filled and did not use (#1082).
  - This build adds two things to the check. A listed row takes the name that its machine lists. Each row takes the
    endpoint that its machine answers from, and each pane that did not get through on the old endpoint attaches on the
    new one. The listing that an attach by hand reads moves the row too, so the attach does not add a second row. An
    attached page fills the row that still waits for it.
  - A file from an older build has no rows to show. Those rows wait for the listing of their machine, for up to a week,
    and a banner names one that cannot attach (`crates/ngterm-core/src/remote/relaunch.rs`).
- Another extension beyond upstream, which forgets it: a split's focused pane survives a relaunch (`splitFocused` in
  the session snapshot), so a hidden split shows the same pane after a relaunch. A hidden split's focused pane gets
  its terminal at once and shows, also on a `session.focus` to a pane that has no terminal yet, where upstream keeps
  the left pane on screen (`crates/ngterm-core/src/model/snapshot.rs`, `crates/ngterm-gpui/src/split.rs`).
- Another extension beyond upstream, which has no mobile app: Android and iOS apps that view and drive another
  machine's live sessions over ssh ([Android](#android), [iOS](#ios)); both also have a chat view of a pane running
  Claude Code, Codex or Pi. The origin serves the chat through the Rust-only `agent.*` commands (`ngtermctl
  agent`, capability `agent-chat`) and an opt-in `agent` kind on the presentation stream, with no desktop UI. Each key
  typed on a phone, and each key of a chat action that went (each counted as the same key typed there), reach the
  origin as `pane.input`, this build's presentation kind, sent only to an origin that lists it; the origin clears
  the session's unseen badge by its own Badge reset rule, as for a key typed there. A desktop presenter sends
  upstream's `status.clear` and `status.seen` instead; the phones keep `pane.input`.
- Another extension beyond upstream, where every overlay is ephemeral: an HTML page overlay (`--html`, `--url`,
  `--image`, `--markdown`, session-wide or `--pane`, and link-click pages) lives until it is closed. A restart of the
  app or the headless server brings back each page in the slot it held
  (`crates/ngterm-core/src/model/page_snapshot.rs`).
  On a session another machine presents, losing that viewer (a detach, a lost link, its row closing, a restart of
  either side) parks the page on the origin, read back as `parked: true`, and the next viewer that attaches is handed
  it again (`crates/ngterm-core/src/remote/page.rs`); a viewer tells the page's close (`page.closed`) from its own
  helper's end (`page.detached`, this build's presentation kind, sent only to an origin that lists it). Closing the
  page (its X, ⌘W/Ctrl+W, `session overlay close`, `window.close()`, a submit, the session's close) ends it for good.
  A page session (top-level or a companion) is saved and restored with its page, as upstream's are (#930), through the
  same page entry; a page already open on a desktop origin before a viewer attached stays there;
  a page comes back from its original source, without its in-page state. Rust-only capability `pages-survive`.
- Another difference from upstream: a page without a read grant that loads itself again (`location.reload()`, a link or
  a form to itself, a refresh) shows its file as the file is now, as after `session overlay reload`, and keeps the query
  and the fragment of its address. Upstream builds such a page from text at `about:blank`, which holds nothing, so there
  it becomes empty. Here such a page has an address of its own (`ngterm-text`) that the app answers with the file, read
  again for each load. The engine does each load, and the app does not tell the page's own loads from its own.
- No bundled theme of its own: upstream ships its `agterm` theme and starts a fresh install on it; this build ships
  Ghostty's theme catalog only, so a fresh install starts on Ghostty's built-in colors (the "default ghostty" row),
  and a settings file that still names `agterm` (a build from before the rename seeded it) loads on them too.
- A restart waits up to 5 s for the end of an old program that it killed, where upstream waits 0.5 s and then closes
  the pane: a program with some GB of memory needs longer to end ([Live sessions](#live-sessions)). A close ends
  its live sessions on a thread of its own, where upstream runs `zmx kill` on the main thread.
- One behavior differs from upstream by choice: restore is lazy. A launch (or a window reopened from its
  file) spawns only each window's selected session and the rows attached from other machines, which attach at once as
  upstream's do; every other restored session starts its shell, re-runs its
  command or attaches to its live session once it is first shown (selected, zoomed, in the dashboard) or a command
  needs its terminal (`session.type`, `paste`, `selectall`, `font.*`, `session.search`, `session.restart`,
  `live.present`). Until then the tree reports it `realized: false` and reads (`session.text`, `copy`) answer
  `session not realized`. The exception is a Live launch whose session server lists the pane's live session
  running and whose pane profile runs live (a pane that starts an ordinary shell once shown does not): the main
  pane (or a shown split) then takes `session.type` through that live session without starting, and `session.text`
  and `surface.cursor` read its screen. `copy` still answers `session not realized`; `paste`, `selectall`,
  `font.*` and `restart` start the terminal and answer `session not realized` on that call; `search` waits for
  the terminal. Its pin stays saved, its captured command carries over to the next launch, after a crash too once
  the running commands were saved (below), and its live session keeps
  running in the session server, so the tree still reports it `backedByLive`. Sessions made at runtime start at
  once, shown or not. With no other unshown session that spawns, upstream's launch spawn pacer has nothing to pace,
  and the build has none.
- Some texts differ from upstream by choice, so that a small pane and an error of more than one line stay readable:
  - A plain HUD wraps at the width of the widest panel that its pane permits, at most 60 columns, as a markdown HUD does
    (capability `hud-fits-pane`). Upstream always wraps it at 60, and a narrower panel breaks the rows inside a word. A
    resized pane wraps the message again.
  - A HUD counts the cells that its text takes in a terminal (`ngterm-core`'s `cells`): two for a Chinese or Japanese
    character or an emoji, none for a combining mark. Upstream counts Unicode scalars (`HudLayout.cellCount`), and the
    terminal breaks a row of such a text again. A row ends between two characters. A wide
    character is "…" in a panel of one column, and in a panel with no room for it beside the mark or the indent of its
    markdown line. The terminal of a panel always measures whole clusters, whatever `grapheme-width-method` is. The
    limit on the length of a text still counts scalars.
  - A panel is at most 80% of its pane high. A plain HUD with more rows shows the first ones, and the last line
    counts the others ("… 3 more"), as upstream does for a markdown HUD only. Upstream writes the other rows of a
    plain one over each other on the last line.
  - A markdown HUD shows at least one column and one row of its text. Upstream's is blank in a panel with no room beside
    its padding.
  - A line break or a tab inside the reason of a failure (`CommandFailure.cleaned`) is one space, so two lines of ssh do
    not join ("peerConnection reset"). Upstream drops both. `ngterm-core`'s `terminal_text::one_line` does this for a
    reason inside a sentence and for the text of an app banner. The strip of a pane that waits for its host shows the last line of ssh as upstream does.
    `ngtermctl` prints a whole answer of ssh with its lines.
- In the restore modes that capture commands (`rerun` and `live`), the app saves each pane's running command every 5
  minutes as well as at the quit, so a crash or a power loss keeps it (upstream v0.47,
  `crates/ngterm-core/src/restore/autosave.rs`). It reads the processes on a thread of its own and writes only a
  change. A command is saved only while it runs in its pane's directory, and a launch drops it when that directory is
  gone. A pane that did not start since the launch keeps the command it waits with. In every restore mode, the same pass
  writes a window again when its last write failed. `ngterm-headless` does the same, where upstream's
  `agterm-server` saves none: a reboot ends its live sessions too.
- Behavior is checked by the black-box suite in [conformance/](../conformance/README.md), held by a ratchet.

## Downloads and releases

[GitHub Releases](https://github.com/nickalie/ngterm/releases) receive these assets when a `vMAJOR.MINOR.PATCH`
tag matching the workspace version in `Cargo.toml` is pushed:

| Platform | Architectures | Downloads |
|---|---|---|
| Linux | x86_64, aarch64 | `.deb`, `.rpm`, Arch `.pkg.tar.zst`, `.AppImage`, portable `.tar.gz` |
| Windows | x86_64 | per-user `.msi` installer, portable `.zip` |
| macOS 14+ | Intel x86_64, Apple Silicon arm64 | `.pkg` installer, drag-to-Applications `.dmg`, `.app.zip`, binary `.tar.gz` |
| iOS | arm64 | unsigned `.ipa` |
| Android 8.0+ | arm64-v8a, x86_64 | signed `.apk` |

The archives include `ngterm`, `ngtermctl`, `ngterm-session`, `ngterm-headless`, themes, terminfo, shell and agent
integrations, license notices and, on Linux, the HTML overlays' worker `ngterm-web`. Extract the entire archive
together. A package holds only portable file names: printable ASCII with none of `<>:"\|?*`. An installed ngterm unpacks
the `.zip` of its update with Windows' `tar.exe`, which fails on a name that the code page of the machine lacks, and the
versions in use cannot get another command. `scripts/stage.sh`, `scripts/package-release.sh` and
`scripts/build-msi.sh` stop at a name that is not portable (`verify_portable_names` in `scripts/lib/native.sh`).
Linux archives start through `ngterm/AppRun`;
Windows binaries are under `ngterm/bin`; the macOS binary archive has `bin` and `share`. Native Linux packages install
under `/opt/ngterm` and put all four commands on `PATH`. Root's ncurses ignores `TERMINFO`, so the packages also
give the system terminfo the `xterm-ghostty` entry, for `sudo -i` in a pane. The x86_64 Arch package depends on
Arch's `ghostty-terminfo`. Arch Linux ARM has no Ghostty package, and pacman refuses a file that no package owns, so
the aarch64 Arch package gives root no entry. The `.deb` and `.rpm` copy the entry to `/usr/share/terminfo/x/` only if
the file is missing (`packaging/linux/system-terminfo.sh`), and remove only their own copy: openSUSE's
`terminfo-ghostty` owns that path, so a packaged file would conflict. `scripts/check-linux-package-terminfo.sh`
installs each package in a container to check this. The macOS PKG installs `ngterm.app` into `/Applications`;
the app's Help menu can install the CLI. Windows ZIPs include the same app-local VC++ runtime as the MSI.

Every official release checks GitHub for stable updates at launch and every six hours. Updates download in the background and are verified against the release's
`SHA256SUMS`, whose minisign signature must match the key the running build was released with
(`crates/ngterm-update/trust/minisign.pub`). Choose **Install Update** in the titlebar, or **Help → Check for Updates…**, to install after the
normal quit save and reopen ngterm. Ready updates also install on an ordinary quit, without reopening the app.
Live sessions reconnect; other shells close and follow the configured restore
mode. If the live sessions cannot continue in the release, its alert says so and why, the titlebar button opens that
alert, and an ordinary quit does not install it (`crates/ngterm-session/src/handover.rs`). The release states its
session protocol in a comment line of `SHA256SUMS` (`scripts/release-artifacts.py session-facts`). The line with a
libghostty-vt pin is for the apps v0.2.17 and v0.2.18. It names the pin that a new server reports to their servers.
A failed archive replacement restores the previous installation. Windows MSI updates use Windows Installer without
forcing other ngterm processes to close; busy files can require closing those processes and retrying.
Interrupted downloads are cleaned up on a later launch or check. Backups needed for recovery are retained.
Installations the system owns (`.deb`, `.rpm`, Arch packages and a root-owned `/Applications/ngterm.app` from the PKG)
download the matching package into the state directory and install it through apt, dnf, zypper, rpm, pacman or
`installer`, with the app still open. Rights come from polkit (`pkexec`) or the macOS administrator dialog; a Linux
desktop with no polkit agent runs `sudo` in a new ngterm session instead. Dismissing the prompt changes nothing.
These installs happen only from the button, since a quit can't ask for a password. Each package's
`share/ngterm/update-format` marker names its format; builds packaged by others have none and don't self-update.

Release metadata is requested anonymously, with no GitHub token and no `gh`, as upstream does. A primary GitHub API
limit (`403` or `429` with `X-RateLimit-Remaining: 0`) is a rate limit, and the check does not ask again. A secondary
limit (a `403` with `Retry-After` or a message that names a secondary rate limit) is also a rate limit, and so is any
`429`. The wait is `Retry-After` (seconds or an HTTP date against the answer's `Date`). Without it, a primary limit
waits until `X-RateLimit-Reset` against `Date` (the local clock only without one), and a secondary limit or a `429`
with neither header waits one minute. No wait
is longer than an hour. A background check keeps a rate limit, a lost connection or a server error quiet: no alert and
no titlebar button. After a rate limit with a wait, on a background check or on Check for Updates, the next background
check runs 30 seconds after that wait and the six-hour interval continues from it. Each rate limit in a row doubles
that delay, up to six hours; any other result, or turning automatic checks back on, starts again from the wait that
GitHub gives. Only Check for Updates reports the limit, with the wait and the Release Downloads button.

Disable background checks and downloads in **Settings → General → Updates** (`autoUpdate: false` in `settings.json`);
manual checks remain available. **Settings → Interface → Update available** hides the titlebar button; an update a
background check finds while it is hidden opens its alert. `ngtermctl update check` checks from a script with no alert:
it answers what the check found, and brings up an update only when one is found or already waits; `ngtermctl version`
prints whether checks are automatic and when the last one ran. A development build refuses the command. Archive installs must stay together in a dedicated directory named `ngterm`, with
its parent writable by your user. For the macOS binary tarball, create that directory and extract `bin` and `share`
inside it. Shared prefixes and source builds are updated manually. Keep your state and configuration directories outside the installation. AppImages update their
original file; manually extracted AppImages are updated manually.

Linux packages target glibc 2.39+ and libstdc++ 13+ (Ubuntu 24.04 or newer and current Debian, Fedora, Arch, and
openSUSE releases).
A Vulkan-capable graphics driver, `bubblewrap`, and `xdg-dbus-proxy` are required on the host, along with the desktop
libraries `packaging/linux/runtime-libraries.txt` lists: the packages bundle no library, so the app shares the copy the
compositor and the GPU drivers use; the native packages declare all of these dependencies in
`packaging/linux/nfpm.yaml`. Alpine/musl and older glibc
releases need a source build. AppImage users also need FUSE, or can use `--appimage-extract-and-run`. On hosts with
restricted AppArmor user namespaces, native packages load a profile for their fixed install path; a portable install
needs a profile for its extracted `usr/bin/ngterm`; see [WebKit sandbox on Ubuntu](#webkit-sandbox-on-ubuntu-apparmor).
An AppImage on such a host must first be extracted to a permanent directory (`./ngterm-*.AppImage --appimage-extract`),
because its ordinary mount path changes on every launch. For an extracted AppImage, install the bundled profile with:

```sh
binary="$(realpath squashfs-root/usr/bin/ngterm)"
sed "s|@NGTERM_BIN@|$binary|" squashfs-root/usr/share/doc/ngterm/apparmor.profile.in | sudo tee /etc/apparmor.d/ngterm >/dev/null
sudo apparmor_parser -r /etc/apparmor.d/ngterm
./squashfs-root/AppRun
```

For a tarball, use the same commands with its extracted `ngterm` directory in place of `squashfs-root`.

Linux packages carry no web engine. HTML overlays need WPE WebKit 2.54 or newer of the 2.x series, and the app looks
for it when the first page opens: the system's if `ngterm-web --probe` loads a new enough one, then a runtime it already
downloaded, and only then a download.

| Install | Where the engine comes from |
|---|---|
| Arch package | the system's: the package depends on `wpewebkit` and the GStreamer plugins |
| `.deb`, `.rpm` | the system's where the distribution has 2.54+ (Debian testing, openSUSE Tumbleweed): the package recommends it and the playback plugins; otherwise a download (Ubuntu, Debian 13, Fedora, openSUSE Leap 16.1), since a recommendation nothing provides is skipped |
| `.tar.gz`, `.AppImage` | the system's if one is installed, otherwise a download |

A download needs network access once: about 120 MB, shown on the waiting page, verified against the size and SHA-256
compiled into the app, unpacked into `web-engine/<key>/` in the state directory. It is per user and later app versions
share it until the runtime itself changes; a runtime another running version still uses is kept. Builds without release
pins (development and distribution rebuilds) never download and need the system's package.

To install without network access on the machine, fetch the archive from the runtime's `web-engine-<key>` release
(the app release's `SHA256SUMS` names it, `ngterm-web-engine-<key>-linux-<arch>.tar.zst`) and run
`ngterm --install-web-engine <archive>`; the same checks apply. To download from a mirror instead, set
`NGTERM_WEB_ENGINE_URL` when starting the app: it replaces the URL only, and the size and SHA-256 stay pinned.

What is signed: the Android `.apk` with ngterm's own key (which the Google Play release will carry too, so either
install updates the other; its certificate's SHA-256 is in `packaging/android/apk-certificate.sha256`), and every
asset through `SHA256SUMS`, its minisign signature `SHA256SUMS.minisig` and a GitHub build provenance attestation.
Not yet: macOS bundles are ad-hoc signed, not Developer ID signed or notarized, so a download can need a manual
Gatekeeper approval; Windows installers are unsigned; the iOS `.ipa` is unsigned and installs only once re-signed (with
a sideloading tool or your own Xcode team), while the signed app comes through TestFlight and the App Store.
[docs/release-signing.md](release-signing.md) has the details and how to verify a download
(`minisign -Vm SHA256SUMS`, `gh attestation verify <file> --repo nickalie/ngterm`).

To install the Android app, download the `.apk` on the device (or `adb install ngterm-<version>-android.apk`) and
allow installs from that source when Android asks. Later releases install over it: the app notifies you of a new
release and installs it from Settings > Updates, after checking it against the release's signed `SHA256SUMS` and the
installed app's signing key; Android asks you to allow installs from ngterm the first time.

To release, set the workspace version and lockfile, commit, and push the matching tag (for example `v0.1.0`); the
`release` workflow builds, signs, verifies and publishes every platform, with no approval step. It publishes only when
the full iOS test suite is green on the tag's commit and each leg of each build, sign, verify and iOS UI test job passed
(a cancelled leg also stops it). If a push, a run by hand or the nightly run on main of `ios.yml` already passed the full
suite on exactly that commit, the `ios-proof` job (`scripts/ios-proof.py`) names that run and the release reuses it.
If not, its `ios-tests` job runs the suite (`ios.yml` with `suite: full`, see [CI](#ci)) beside the builds. Thus, to
save the time of a second run, tag a commit after its full run, by hand or nightly, is green. A dispatch with
**rehearse** on a tag signs with the real keys and publishes nothing; one without it is a dry run on any ref.
[docs/release-signing.md](release-signing.md) covers the runs, the keys and the signing mode.
Tag/version mismatches fail before any builds. Packaging tool versions, checksums, and the WPE source checksum live
in `packaging/release/pins.env`; update the WPE source checksum and relocation patch when changing `WPE_VERSION`.

Each Linux architecture's web engine runtime has its own GitHub release, `web-engine-<key>`: a prerelease that is never
"latest", so the update check keeps seeing the app. The workflow reuses the release while the key is unchanged, and
publishes a new one before the app release leaves draft. Shipped apps pin these files, so never delete a `web-engine-*`
release a shipped version pins ([docs/release-signing.md](release-signing.md)).

## Parity

The build claims upstream v0.45.0 behavior, reported by `version` as `conformance.parityLevel`
([rust-build.md](../conformance/docs/rust-build.md) defines the claim). What upstream brought from v0.37.0 up to that release,
and how this build does it where the OS matters:

- Commands: `recent list|open|clear` (File ▸ Open Recent: the last 20 closed sessions and workspaces), `session wait
  --until STATUS... [--timeout SEC]` (exit 124 on the timeout), `workspace flag on|off|toggle` (Flag All Sessions /
  Unflag All Sessions), `session overlay hide|show|toggle` (hidden overlays keep running; bound to ⇧⌘J on macOS,
  Ctrl+Alt+Shift+J on Linux and Windows), point-sized floating overlays (`session overlay
  open|resize --width/--height`, read back as `overlayWidth`/`overlayHeight`), `--url --chromeless` for loopback hosts,
  `session scratch --follow` (showing a scratch no longer selects its session unless `--follow` is given), forms in
  `ask` (input fields, choices with an Other answer, hotkeys resolved by keyboard layout), Mark for Attention on a
  session's row menu, agent status in the session pickers and in `pick` items.
- Default keys: macOS ships upstream's ⌘ table, in the menus too. Linux and Windows ship a Ctrl+Shift table, because
  desktop shells take Super there (`ngterm-core` `keymap::ShippedDefaults::for_os`). A `keymap.conf` line overrides
  either table. On macOS, each default whose chord differs from the one the earlier Ctrl+Shift table gave that action
  gives way to an existing binding of that chord, as a new default does. A menu chord on a shifted symbol fires as `AppKit` matches it: ⌘+ also
  from Shift+⌘= on a US layout.
- `version` reports the installed build beside the running one (`result.installed`, an `installed:` line when they
  differ): the staged `share/ngterm/app-BUILD`, or the `Info.plist` inside a macOS app bundle.
- Events: `app.launched` once the control server is up, `tree.changed` when an overlay, page, HUD or remote slot opens
  or closes, `pane.focused` when a session's split-pane selection settles.
- A second instance on a state dir another one owns exits 1 before touching it ([Build and run](#build-and-run)).
- Remote presenters: an HTML page opened in a session shown on another machine opens there, its files and bridge
  calls served back from the origin over a page-serve channel (`ngtermctl session overlay page-serve`, which the
  presenter runs over ssh) and loaded under the `ngterm-page` scheme; a page on the origin's loopback (a dev server,
  a status page) loads through an ssh port forward the presenter opens, where upstream refuses it
  (`crates/ngterm-core/src/remote/page_tunnel.rs`); `ask` forms show and status sounds play on the
  viewer too. As upstream does, new work for a pane goes to the viewer that leads it (the primary pane for
  session-wide work), else to the presenter (`PresentationHub::route`). Beyond upstream, pages and program overlays go
  to the leading viewer only when it shows them, else to the viewer that shows the session's pages and overlays: when
  the presenter shows no pages (a phone took the role first, or a desktop without web views), a viewer of the session
  that shows them, and for program overlays also when the presenter refuses them (a phone)
  (`PresentationHub::route_surface`). A status sound on
  Linux, which has none of macOS's named sounds, rings the display's bell (Wayland's `xdg_system_bell_v1`, X11's core
  bell).
- Settings ▸ Key Mapping ▸ "Layout in ngterm" selects a keyboard layout while an ngterm window has the keyboard,
  whatever holds it inside the window, and only while ngterm is the active app, and restores the previous one when the
  keyboard goes to another app. Its Mode (v0.46) is Lock, which undoes a layout switch made in ngterm at once, or Switch
  on focus, which keeps that switch until the keyboard leaves ngterm. The interfaces are macOS Text Input Source Services,
  Windows' keyboard layouts, and on Linux XKB's group lock on X11 or, on Wayland, the compositor's own control (sway,
  Hyprland, niri, KDE Plasma); on GNOME, weston and any other compositor both controls are disabled with the reason
  shown (`crates/ngterm-gpui/src/input_source.rs`).
- The keyboard reaches each control of the Settings popup. Tab and Shift+Tab move through the close button, the row of
  tabs and the controls of the shown page, in reading order and round at the end. Left and Right change the tab from the
  row of tabs. Space presses a switch, a button or a color well and opens a menu, and Enter does too. The arrows move a
  slider. A ring shows the control that has the keyboard after a key moved it there, not after a click. On macOS, the
  popup obeys "Keyboard navigation" in System Settings ▸ Keyboard: while it is off, Tab reaches only the text fields
  (`crates/ngterm-gpui/src/settings/keyboard.rs`). A new row of an existing kind (`settings/draw.rs`) is a stop. A new
  button calls `in_tab_order` and `focus_ring`. A new kind of control gets its focus in `sync_stops`
  (`settings/keyboard.rs`), or in `first_stops` (`settings.rs`) if its widget has a focus of its own.
- A held key stays with what had the keyboard when it went down, where upstream gives its repeats to what has the
  keyboard now. A key that closes a dialog, a menu or a page does not reach the terminal behind it, and a key held in a
  terminal answers no dialog that opens, but a letter types into a field
  (`crates/ngterm-gpui/src/keymap_dispatch.rs`). A terminal that loses the keyboard tells its program that the key went
  up, as Ghostty does. When it has the keyboard back while the key is still down, the program gets nothing more of the
  key until its next press. A key that went down in another program types into the terminal that gets the keyboard, if
  the system marks its repeats (macOS and Windows). On macOS and Windows, a page that gets the keyboard back also gets
  the repeats and the release.
  A chord of the app fires once for each press, as upstream's custom commands do, so a held Command Palette chord
  opens the palette and leaves it open. The repeats go to nothing else, also after its modifiers go up or after another
  program had the keyboard. Only the last key of a `--repeat` line fires again. The keys that move through a list, and
  the terminal's own bindings, repeat.
  On X11, where the server repeats a held key into the window that gets the focus, the key stays held if that window
  is ngterm's too (`held_key` in `vendor/gpui-pre-linux/src/linux/x11/client.rs`).
- A pane or an overlay that shows "Press any key to close" runs a binding of the terminal and stays, as in Ghostty. It
  closes at a key that has input for a program, also at an autorepeat (`KeyHold` in
  `crates/ngterm-gpui/src/terminal.rs`). A program that ended gets no more input, also if a job that it left still has
  the terminal open. A cover and the "any key or click retries now" panel take each key before the bindings, but a
  covered pane refuses a paste chord and stays covered. The key that a cover takes is not sent, and its autorepeats
  are not sent. The input after a key that asks for the lead waits for the lead. If the pane does not get the lead, that
  input is dropped, and the next key asks again.
- Input for a pane that is not ready waits in order and goes to its program when the pane is ready (`Early` in
  `crates/ngterm-gpui/src/terminal/keyboard.rs`). A pane is not ready until its program starts, or while another
  machine leads it. Find opens its bar at once, and a chord bound to `goto_split` does not wait. A key sequence waits,
  and the input after one that ends in `goto_split` is dropped, as is the input after a chord that starts a search. If
  the pane loses the keyboard, the input is dropped. All of it is also dropped above 1024 inputs, or if the first one
  waited 10 seconds.
- `notify` banners get a notification slot of their own per session, replaced and cleared as upstream's
  (freedesktop `replaces_id` and `CloseNotification` on Linux, a toast's group and tag on Windows).
- Live sessions: a fish login shell claims `live-sessions` as zsh does, with the shell integration's root merged into
  the pane's `XDG_DATA_DIRS`; a `session new --command` pane closes when its command exits, as outside Live, and
  `--wait` holds its final output (v0.39 reversed v0.38's return to the login shell), while a captured command
  replayed after a clean quit and a `session restart --command` still return to the login shell's prompt; the
  session server touches its namespace lock hourly, so a temp-dir cleaner never ages it out.
- A custom command in a session whose directory is gone runs in `HOME`.
- Companion sessions (v0.39): `session new --parent` nests a companion under its parent's row, `session
  collapse|expand` folds the group, a companion moves among its siblings or, with `session move --parent P [--index
  N]` (v0.43), under another top-level session of the window (a row attached from another host only under one from
  the same origin; a drop on another group's row and the row menu's Move Under do the same), and `--parent` also takes
  a top-level session there with its companions (v0.44; a drop on the middle of another top-level row does the same).
  A companion becomes top-level again with `session move --top-level [WORKSPACE | --after S | --before S]` (v0.44; a
  drop on a workspace row or before a top-level row and the companion's Move to do the same). A drag of several
  selected top-level sessions, or of several companions, onto a top-level row makes them its first companions in
  sidebar order, and several companions dropped on a workspace row or before a top-level row become top-level there in
  that order (v0.47). A drop on a row that mixes the two kinds is refused. Rows of a remote window or attached from
  another host go one at a time, each after the reply for the one before it, and the first refusal stops the rest. A
  companion closes with
  its parent's group and comes back with it from close undo and Open Recent, and a parent whose shell exits restarts
  it while it has companions; New Companion and Duplicate as Companion sit on the row menu, in the File menu and in the palette, and
  flat lists label a companion `parent › child`. Convert to Companion (v0.42): `session convert --companion` nests a
  running session and its companions under a fresh login shell in its slot; it is on the row menu, the File menu and
  the palette, with the keyless `convert_companion` action. `session overlay open --companion` opens a page as a companion row
  (WPE WebKit on Linux, WKWebView on macOS, WebView2 on Windows). `session duplicate --companion` re-runs the source pane's foreground
  program, read from the process table: `/proc/<pid>/exe` and `environ` on Linux, `proc_pidpath` and `KERN_PROCARGS2`
  on macOS, `QueryFullProcessImageNameW` and the process's environment block on Windows. Recognized identity
  arguments in a duplicated command are rebound to its new session and panes. A companion of a session
  attached from another machine is made on that machine over ssh (a Windows machine is never that far side).
- Row tints (v0.39): `session tint`/`workspace tint` and `--tint`/`--tint-on` on both `new`s color a row's icon
  and/or name (tree `tint`/`tintOn`), with a Tint submenu on the row menu and Tint Session rows in the palette; the
  colors are AppKit's system ones on every OS, their dark variants on a dark sidebar.
- The flagged view keeps a saved order (tree `flaggedOrder`): rows drag in every flagged layout, `session flag move
  --before|--after` reorders them, and navigation follows it. Edit Flagged Sessions… and Edit Focused Workspaces…
  (View menu, palette, the empty flagged view's Add Sessions… link) toggle membership in a palette that stays open.
- `session close --undoable` (and the `undoable` result field); the tree's per-session `lastSelectedAt`.
- New settings: `attentionIncludesActive` (the attention steps stop on active sessions too),
  `attentionNavigationAcrossWindows` (they reach the other windows, raised through GPUI's window activation),
  `ignoreReduceTransparency` (Appearance ▸ Window: the window stays translucent when the system asks for less
  transparency: macOS reads the Reduce Transparency accessibility preference; Windows reads the transparency
  effects switch, `UISettings.AdvancedEffectsEnabled`; Linux has no such rule), the `linkOpenMode` values `overlay95`, `overlay75` and
  `overlay50` (a link in an overlay of that size, Ctrl+Shift-click sending one to the browser instead where upstream
  has ⌘⇧-click), and the Ghostty config key `split-divider-color` for the split divider.
- Pane messages (v0.40): `ngtermctl msg send|read|ack` delivers to stable `SESSION:PANE-ID` addresses or role
  aliases, or broadcasts with `--all` and optional `--workspace`. Only local panes receive mail: a realized pane, or a hidden split whose live session runs (v0.45).
  `--as` overrides the pane's complete
  `NGTERM_SESSION_ID`/`NGTERM_PANE_ID` pair. Mail stays with its pane through swaps, is not saved, and is discarded
  when that pane closes or restarts. `delivered` says that the mailbox took the message, not that a program read it.
  Reads repeat until acknowledged; `read --ack` consumes one bounded batch. It takes mail only for a client that is
  still there, and puts it back in its old place, also into a full mailbox, if the answer cannot be written (upstream
  loses that mail). `msg read` and the hooks of agent mail look at their own output before each read, and while they wait
  for the answer. If the other end of that output is gone, they end and take nothing. So mail stays in the mailbox after
  ssh to a reader without a terminal ends (upstream loses it). The hook of Codex is an exception: its adapter reads the
  output of `agent mail codex`, so that command does not see the end of Codex, and mail that it takes then is lost.
  `read --wait --timeout SEC` exits 124 on timeout. The tree reports nonzero `pendingMessages`; `message` events omit
  bodies.
  Across machines (v0.43): attached and remote-window rows show the origin's unread counts, and a session node
  reports `scratchPaneID` and `scratchPendingMessages` for its server scratch. A send from this machine to the panes
  of a remote row is refused with the detail `remote session`.
- The Live scratch (v0.43): in Live sessions mode a local scratch runs in a live session of its own, named like a
  pane's. The window saves it, and a relaunch brings it back hidden and attaches it again on its next show. The claims,
  the launch reap and Live reset count it as a pane's (`live list` reads it back as pane `scratch`), and `session lead
  --pane scratch` takes its lead back. Its shell's exit, its session's close and `session scratch --command` end it.
  A requested Live launch that fell back, or one that could not read its restore mode, runs a plain scratch shell and
  keeps the saved one for the next Live launch; any other launch outside Live forgets it. The presentation layout (`scratch`, `scratchShown`) and the tree
  (`scratchPaneID`) name it; an attached row reads its origin's scratch mail through it. The Android and iOS apps show
  the primary and the split only and ignore the layout's scratch.
- Agent mail (this build's own): with the agent-status hooks installed, mail sent to a pane running Claude Code,
  Codex or Pi reaches the agent by itself (`ngtermctl agent mail`, run by the hooks and the Pi extension): after each
  tool call, at the end of a turn (which then goes on), with Codex's next prompt, and an idle Claude Code is woken by
  an `asyncRewake` waiter. The Pi extension waits for mail with `agent mail pi --wait`, gives it to Pi as a steer
  (in a turn after the tool calls, and an idle Pi starts a turn with it) and removes it with `--ack` only after a
  model answers it. If the user leaves the session before an answer, the next session gets the mail. The recorded message
  holds the ids of its mail (`ngtermMail`), so a Pi that continues that session, or a branch or copy of it that has the
  message, gets no second copy. Only the pane's interactive agent takes it, never a subagent, a `claude -p` worker, a
  `codex exec` run, a Pi in print, JSON or RPC mode, or a Pi that a Pi of the pane started. An agent weighs mail like
  any text it did not get from the user, so tell it whose mail to follow.
- Session info (v0.40): `ngtermctl session info TEXT [--markdown] [--hide-after SEC]` draws an activity line below
  the sidebar row; `--clear` removes it. Inline bold, italic, code, `^[text](color: "green")` and
  `^[text](dim: true)` are supported. A positive expiry restarts on every successful set, even with identical text;
  omitting `--hide-after` cancels an earlier expiry. The line is never saved or duplicated. Attached sessions mirror
  the origin's line unless a local line overrides it. Settings ▸ Interface ▸ Session info chooses Always, Flagged or
  Off without clearing the value; Workspace Icons and Session Icons independently control the two row icon kinds.
- Progress bars (v0.46): a program that reports progress (OSC 9;4) gets a thin bar under its session's name, for the
  terminal on top: the focused pane, the scratch or a program overlay. The `tree` command lists the report of each
  terminal under `progress`. A report ends when its program removes it or ends, or 15 seconds after the last one.
  `ngtermctl session progress set|pause|error|indeterminate|clear` writes the same report from a script, with the same
  15 seconds; the `progress` event names each change and why a report was cleared. An attached session's viewer mirrors
  what is written on the origin, and a write to an overlay shown there goes to that viewer alone.
  Settings ▸ Interface ▸ Session progress hides the bar, and `progress-style = false` in the ghostty config drops the
  reports.
- Local document pages (v0.40): `session overlay open --image FILE` embeds PNG, JPEG, GIF or WebP with natural
  aspect sizing; `--markdown FILE` renders Markdown with highlighted code, task lists and heading anchors. Markdown
  embeds eligible pictures from its own folder and fetches nothing from the network; raw HTML displays as text.
  These pages have no bridge, refuse companion placement and stay local. Ctrl-clicking a document path opens the
  same page on Linux and Windows (⌘-click on macOS); other files are revealed by the platform's file manager.
- Remote groups (v0.40): `ngtermctl live attach HOST ID --companions` attaches a parent with its companions in
  origin order, retaining successful attachments and reporting individual failures in `remoteGroup`; Attach Remote
  offers the same group action. Attaching one companion joins its already attached parent. Remote program overlays
  and HTML pages retain origin-requested `--width`/`--height` on presenters advertising `overlay.points`; an older
  presenter receives percent sizes. Point resizing is requested on the origin, rather than its replica.
- Managed Live attach exit (v0.40) preserves the final screen and scrollback while resetting terminal input modes,
  styles and colors. A completed creation command is not restarted as a replacement login shell; `--wait` keeps
  its output visible.
- Text pages (v0.41): Ctrl-clicking a source, config, text or log file, or a `path:line` location, opens a read-only
  highlighted page at that line on Linux and Windows (⌘-click on macOS; `session overlay open --text FILE [--line
  N]`, tree `htmlOverlays[].text`). A path that ends a sentence (`/tmp/review.md.`) opens without the punctuation; on
  Windows, which drops a name's trailing dots on open, the dotted spelling is not tried when the undotted one exists.
  A relative path names a file in the directory that the shell of the pane reported (OSC 7). If the shell reported none,
  the first pane uses its start directory. A split then uses the directory that it had before a relaunch, or else the
  directory of the first pane. The quick terminal, HUDs and program overlays ignore a relative path.
  Revealing a path in the file manager moved to a chord of its own: Ctrl+Alt-click or Super+Alt-click on Linux and
  Windows (a Linux desktop may take one of the two for its window moves; AltGr counts as Ctrl+Alt on Windows
  layouts), ⌘⌥-click on macOS, with Shift added under mouse capture. A click over a hidden page an earlier click
  opened replaces it (`htmlOverlays[].clicked`).
- Clicked HTML files (v0.41.1) open as a document page with no script, no bridge and no network
  (`htmlOverlays[].document`). Each engine blocks every network load before the page's first one: WPE's user content
  filter, WebView2's request filter, WKWebView's content rule list. WebView2 has no per-page switch for link hints,
  so on Windows every `<link>` of the page is made inert and DNS prefetch is off, and no preconnect leaves it.
- PDF pages (v0.46): a clicked `.pdf` file, or `session overlay open --pdf FILE` (tree `htmlOverlays[].pdf`), opens in the
  engine's own PDF viewer. The file has a limit of 64 MB and must start with `%PDF-`. The page has no bridge, no grant
  and no network, loads only its own address, and gives a clicked web link to the system browser. The viewer's margins
  follow the theme's dark or light side. WPE WebKit shows the file in its built-in PDF.js, which `pdf-viewer.js` keeps from
  the file's scripts and from its print, save and edit buttons. The script also makes the page zoom change the file, and
  reports a damaged file, which fails the page. WebView2 hides its print and save buttons, and its
  viewer needs scripts on, so the file's own run there, with no way to the network. WKWebView uses PDFKit. A remote viewer
  gets the file through the page channel when its hello lists `page.pdf`.
- Log pages (v0.41): a clicked `.log` or `.out` file, or `session overlay open --text FILE --tail N
  [--follow-file]`, shows the file's last lines and follows its appends, rotation and truncation (`session overlay
  follow on|off|toggle`; scrolling up pauses it). Each read compares the file's stamp: the device and inode, size and
  nanosecond modification time (`fstat`) on Linux and macOS; the volume serial number, file index, size and last-write
  time (`GetFileInformationByHandle`) on Windows, where the file is opened with the default sharing so its writer can
  still rotate it.
- Search in text pages (v0.41): `session overlay search TEXT|--next|--prev|--close`, and Find (Ctrl+Shift+F on Linux
  and Windows, ⌘F on macOS) goes to what is on top of the focused pane: over a text page it focuses the page's own
  search field, otherwise the terminal's Find bar. The chord reaches the app while a page has the keyboard: WPE's host
  routes the keymap's chords ahead of the page's on Linux, and WebView2's view hands it to the window on Windows.
  A click from before the search field or a diff page's file list opened can reach a busy page late: after the app's
  call that opened the field, and on macOS after a key. It does not take the keyboard from the field, and it does not
  act on the controls of the two (`resources/html/text-late-press.js`).
  When a page is rebuilt (a reload or a theme change) while its search field has the keyboard, the new document takes
  the keyboard and the caret back before it counts as loaded (`resources/html/text-caret.js`).
- Diff pages (v0.41.1) step between changes (`session overlay changes --next|--prev`, tree `text.changes`) and color
  each file's code by its language over the row bands.
- Diff page file jumps (v0.43): the bar's file button or `f` opens a filterable list of the diff's files, `session
  overlay files --go N|PATH` jumps to one, and tree `text.files` reports the file in view. While the list is open,
  Ctrl-N and Ctrl-P move in it, ahead of the keymap's Ctrl-P on Linux and Windows: the page tells the app when the
  list gets the keyboard (`resources/html/text-file-list.js`).
- Text, log and diff pages wrap long lines (v0.42): the bar's Wrap button, `w`, or `session overlay wrap
  on|off|toggle`; per page, off at open and never saved, read back as tree `text.wrap`.
- JSON Lines pages (v0.43): a `.jsonl` or `.ndjson` file opens as a text page highlighted as JSON. On a static page
  the bar's Expand button, `e`, or `session overlay expand on|off|toggle` lays each record out over indented rows
  (`ngterm-core` `html::json_lines`), the gutter still numbered by file line, and the page reopens at the file line
  under its bar; per page, off at open and never saved, read back as tree `text.expand`. A log page shows its records
  as written. A rebuild of a text or log page gives the search field back its focus and caret.
- On a session presented on another machine (v0.41), image, Markdown and text pages open on the presenter, its
  viewer listing `page.content`. A log page (v0.42.1) opens there too when the viewer lists `page.text`, and follows
  its file over the page's channel; the origin's `session overlay follow|wrap|expand|search|changes|files` on such a
  page run on the presenter; a file jump goes there only when the viewer also lists `page.files`, an expand only when
  it lists `page.expand`. For a presenter that does not list `page.text`, a log page stays a local one.
- Pages on a phone (v0.47): a phone (a viewer that lists `asks.only`) that leads a pane and lists the page kinds gets the
  pane's pages, also one that was open before (`ngterm-core` `remote::phone_page`). A page that it cannot show opens on
  a desktop origin itself, and a headless origin gives it to the next viewer that can show it, or keeps it parked
  until one comes. The page outlives the phone. A page that the phone loses two times before it loads ends, but one that
  was open before goes back. A page that moves and that its next viewer refuses stays open too. Tree `remoteOverlays`
  names the phone in `device`.
- Forwarded clicks (v0.42): a Ctrl/Super-click on a bare, relative or `file://` path in a pane attached from another
  machine goes to that machine as `link.click` while this one presents the session; the origin resolves it with the
  pane's directory and opens only a page, here. A refusal (`link.refused`, or a reason found here) shows a HUD that
  hides after 5 s, or plays the alert sound when a HUD, a cover, a zoomed terminal or this machine's own hidden page is
  in the way. The reveal chord is refused. The Android and iOS apps send no such click, so they do not list the kind.
- Status shapes (v0.41): triangle-down, play, seal, bolt and bell, drawn as outlines traced after SF Symbols on Linux,
  Windows and Android; a viewer that does not list `status.shapes` gets only the six shapes it decodes.
- The checkmark status shape (v0.42): `session status --shape checkmark`, pick items and Settings; drawn as a heavy
  stroke traced after SF Symbols' `checkmark` on Linux, Windows and Android, and as the SF Symbol `checkmark` at heavy
  weight on iOS. A viewer that does not list `status.checkmark` gets its status without it and draws its own Settings
  shape; the Android and iOS apps list it.
- Row tints (v0.41): teal, pink, brown, indigo and mint, and `#rrggbb` hex tints from the CLI, with a "Custom
  #rrggbb" entry on the Tint menu of a hex-tinted row; a new tint starts on the last Show On pick.
- Sidebar (v0.41): a compact density (`sidebar density default|compact|toggle`, tree `sidebarDensity`, Settings ▸
  Appearance ▸ Sidebar density); a Workspace chevrons setting, with Collapse/Expand Workspace on the workspace row menu;
  the palette's Move Session rows act on the live selection.
- Workspace name weight (v0.47.1): `sidebar workspace-weight light|regular|medium|semibold|bold`, tree
  `sidebarWorkspaceWeight` and Settings ▸ Appearance ▸ Workspace name weight set how heavy each window's sidebar draws
  its workspace names. Medium is the default, and regular is the weight of the session names. A font without the weight
  shows its nearest one. A variable font, such as Adwaita Sans, has each weight of its axis.
- Live panes (v0.41) start the shell the ghostty config's `command` names in place of the login shell: zsh and fish
  as upstream, bash and PowerShell too (`pwsh.exe` or `powershell.exe` on Windows). The quit-time capture of what Live
  panes run gives a slow session server 300 ms.
- `tree.snapshotUnsaved` (v0.41) reports a window whose state saves keep failing. Not in upstream: while the
  file of a window on the disk lacks a pane, because such a save failed or still waits for the disk,
  `<window id>.unsaved` in the state dir records it. The record goes when the file lists each pane again. If a launch
  finds that record, the launch reap and `live prune` end nothing until that window is deleted. A launch also lists each
  file in `windows/` that `windows.json` does not name as a closed window, because a crash can come between the two. A
  pane admits one queued title at a time, and the OS window title changes at most twice a second (v0.41.1).
- `session go --to N` (v0.42) selects the Nth session in sidebar order, the order that next and previous use.
- Back and forward (v0.46.1): each window keeps the last 50 sessions that the person at the window selected, in memory
  only. Back and Forward step through them: the Navigate menu, the palette, `session_back` and `session_forward`,
  `session go --to back|forward`, and a title-bar pair that Settings ▸ Interface ▸ Back and forward shows. The keys are
  ⌘[ and ⌘] on macOS, and Alt+Shift+Left and Alt+Shift+Right on Linux and Windows, where Ctrl+[ is Escape in a
  terminal. An existing binding of such a chord keeps it. As upstream does, a control command, a restore and
  auto-follow record nothing. A reopen or an undo from the window records one step. A step skips closed sessions and
  sessions that the sidebar hides. A narrower filter does not erase Forward. `tree` reports `canGoBack` and
  `canGoForward`, which `ngterm-headless` leaves out (`crates/ngterm-core/src/visits.rs`,
  `crates/ngterm-core/src/model/navigation_history.rs`).
- Agent status (v0.42): Claude's row stays active while background subagents or workflows run, and the tool activity
  of a subagent does not overwrite a status that the main agent set; `session status --if-idle` sets a status only on
  an idle row. Install the hooks again from Help ▸ Install Agent Status Hooks to get this. The installers put Codex
  skills and hooks under `CODEX_HOME` when it is set, keep the file mode of a shell rc file that they change, and make
  the hook wrappers executable.
- Session links (v0.42): an `ngterm://session/<id>` terminal link selects that session on a Ctrl-click on Linux and
  Windows (⌘-click on macOS). In a pane attached from another machine the id is that machine's and
  selects the matching attached row; a pane attached from an agterm origin reads `agterm://session/<id>` too. An
  unknown id does nothing. The Android and iOS apps open session links of their sessions.
- Session links from other apps (v0.44): a notification tool, a browser or `ngterm ngterm://session/<id>` selects that
  session and raises its window, starting ngterm when needed. The id must name exactly one open row of this instance;
  the gates of the terminal link apply, and a link no row takes within 10 s is dropped. A link that starts ngterm waits
  until every restored window is shown. The release packages register the scheme: the Linux `.desktop` file
  (`x-scheme-handler/ngterm`), the macOS bundle's `CFBundleURLTypes` and the MSI's `HKCU\Software\Classes\ngterm`;
  a running ngterm takes the link from the launch the handler starts (D-Bus `Open`, the instance socket or pipe), and
  on macOS from the system's URL open. A plain-text `ngterm://session/<id>` in pane output (Codex prints a Markdown
  link as `label (url)`) is a link too (v0.43), and so is `agterm://session/<id>`, which only a pane attached from an
  agterm origin follows.
- Badge reset (v0.42): typing in a session clears its unseen badge. Settings ▸ Notifications ▸ Badge reset selects On
  first key (default), On Enter or Disabled. `session type` input never clears it.
- `remoteSessionID` (v0.42): `tree` and the `remote.opened` and `remote.closed` events give the origin's id of an
  attached row, so a hook can attach the same sessions again after a relaunch.
- With "Current session's directory" (v0.42), a new session made from the row of another workspace takes the folder of
  that workspace's most recent session.
- The scratch terminal's directory (v0.42.1): a custom command run from the scratch terminal gets the scratch shell's
  directory in `AGT_SESSION_PWD`; relative links in a local scratch resolve against it, and `tree` reads it back as
  `scratchCwd`.
- The color scheme report (v0.42): the color scheme query (`CSI ? 996 n`) and mode 2031 follow the system appearance
  with any theme, also with one theme for both appearances or with theme sync off. A program in mode 2031 gets one
  report for each change. Through an attach (a phone, another machine, `ngterm-session attach`) it gets one for the new
  side at once, and one when the server has the new colors. The Android and iOS apps report the app's appearance, or
  the side of the ground (light or dark) in a session that shows the look of its machine.
- Text and log pages (v0.42) show a log's terminal color codes as colors and remove the other escape sequences.
- Markdown pages (v0.42) follow relative links to adjacent `.md` and `.markdown` files, with back and forward to the
  previous file at its scroll position (`session overlay open --markdown FILE --navigation`). Links stay inside the
  folder of the first file, and a file directly in `/` or in the home folder keeps its links as text. A page shown for
  another machine follows its links too, when that viewer lists `page.links`.
- Page sessions (v0.42): `session overlay open --html FILE --page` (or `--url`) makes a top-level page row that holds
  companions as a session does. Page rows are saved and restored in each restore mode, Open Recent brings back a page
  group whole, and another machine attaches a page row with its companions. A page row that another machine serves is
  saved with the attached rows, and asks its machine for the page again after a relaunch.
- Markdown files as page rows (v0.47.1): `session overlay open --markdown FILE --page` or `--companion` makes a page
  session or a page companion of a rendered Markdown file. It takes `--navigation` and `--background-color` and no other
  page option. The row is saved with its path, and a restore finds again which links it can follow. As with `--html`,
  the page reads its file again on a reload (`session overlay reload`), not on each change of the file. On an attached
  row, `--companion` makes the row on the origin, and FILE is a path there. `--page` on an attached row opens the FILE
  of this machine and makes no row on the origin. In a remote window, the origin makes the row for both options, and
  FILE is a path there. An origin whose CLI is too old gives one refusal that names the option.
- Session-bound picks (v0.42): `pick --session S` binds a picker to a session, so it shows where that session is
  presented, on another machine or a phone too. `pick --timeout SEC` and `ask open --timeout SEC` cancel a picker or
  a dialog that nobody answered.
- Re-run (v0.42) sends the same bytes to fish for doubled or trailing backslashes, and escapes an apostrophe before a
  combining mark or an emoji modifier. A command that holds `!` for a csh or tcsh pane starts a plain shell, since
  those shells expand history inside single quotes.
- The device-attributes answer (v0.42): a new pane's prompt shows no stray `62;22c`, since the session server answers
  a terminal query once during attach.
- Locks (v0.42): a new instance is not refused the control socket or the state dir while a process that the earlier
  instance started holds a copy of its lock: the build releases each lock before it closes.
- A split session attached from another machine (v0.42) opens with its left pane focused.
- Idle `ngtermctl events`, `session wait` and `msg read --wait` followers (v0.42) use much less CPU.
- Sidebar (v0.42): a click on a workspace row's icon folds or unfolds it at once; a rename does not stop the app; in
  the flat and plain flagged lists the row icon stays inside the selection highlight. A switch to or from a left/right
  split with the compact toolbar keeps the size of both panes (v0.42.3).
- An unnamed session on an `ngterm-headless` server (v0.42.3) follows its terminal title in a remote window.
- Remote windows (v0.42): a window that shows the sessions of an `ngterm-headless` server
  ([A server without a display](#a-server-without-a-display)), and `ngtermctl server install HOST`, which installs
  that server on a Linux host.
- Remote session parity (v0.43): on a row attached from another machine, End Session (`session close --terminate`),
  restart, `live kill` (also one pane with `--pane-id`), restore, Convert to Companion, Duplicate, Split, Close Split
  and the scratch run once on the origin, never here; a panel over the row says while the origin is asked. A click in
  an origin scratch goes to the origin, and a `localhost` web link clicked in a program on another machine opens at
  the local end of an ssh forward, one ssh per forward on every OS (Windows' OpenSSH shares no connections).
  `ngterm-headless` keeps a session's flag and tint, an undo grace and Recent Closed (`session undo --target UNDO_ID`,
  `undoID` and `recentID` on the close result); a remote window saves its view state, and its Undo, Open Recent and
  Reopen Last Closed use the server's list. A row attached here and closed comes back from File ▸ Open Recent ▸
  Remote Sessions.
- Remote windows onto a desktop (v0.43): a desktop ngterm in Live sessions mode serves each of its windows as a remote
  window, on all three OSes (`version`'s `macCatalog`, `catalogViewers` in `tree`). File ▸ Open Remote Window… asks
  which window when there are several; `ngtermctl window remote open HOST --origin-window W` names one. File ▸ New
  Remote Session… and `session new --remote HOST` start a session there and attach it into the current workspace. The
  Android and iOS apps list a desktop's sessions and have no window picker.
- The catalog stream for phones (v0.46): a hello with `windows` gets the desktop's window list, sent again when a
  window opens, closes or gets a new name, and the rows of each window that it asks for in a `catalog.window` wrapper.
  A hello with `activity` also gets the context, the status with the shape, color and blink that the host shows, and
  `statusSince` of each row, from a catalog with its own epoch: a status change moves no revision of a remote window.
  `ngterm-headless` serves `activity` and refuses `windows`. No app reads these fields yet.
- Leads and presenters (v0.43 to v0.45): each viewer reports the panes it leads, and new and open asks and picks, pages,
  overlays and status sounds go to the viewer that leads their pane (`tree` `surfaces[].remote`, `presenters.viewers`,
  the CLI's "viewed by"). When the presenter leaves, the other viewers take its role. An attach after a dropped link, a
  relaunch or a reopened window takes back the lead it had, if nobody used the pane in the meantime; the cover reads
  "Reconnecting…" while it waits, and a key, a click or `session lead` takes the lead at once. `session lead --pane-id`
  names the pane by its identity. A `session restart` from an attached row (v0.46.1) makes this machine the leader of
  the new shell, if the window lays the pane out when the origin confirms the restart. `tree` reports `originPaneID` on
  each left and right pane of such a row: the live session of the pane on its origin is `ngterm-` (`agterm-` on an
  agterm origin) and that id in lowercase without hyphens. The Android and iOS apps
  report their leads and take them back the same way, also after a restart of the pane or of the origin's app. An open page stays with the viewer that shows it (an open gap:
  upstream moves it with the lead).
- Ended sessions (v0.43): a session that its origin ends for good closes its attached row with no message, also after
  a relaunch. A lost link or an ended pane shows one panel at the bottom of the pane; a click on "Reconnecting…" tries
  again at once. `tree` reports `attachEnded`. When the attach of a desktop pane ends, the viewer first reads the
  origin's `live list`. A pane that the origin still runs, such as one that `session restart` restarted, attaches
  again. If its attaches keep ending, it waits longer each time. It shows no panel and no `reconnect` in `tree` while
  the origin answers, and "Reconnecting…" after a probe fails. A pane that does not run there after a few seconds
  shows the ended panel, and a key closes it. An origin that gives no answer, for example while its app restarts,
  proves nothing, and neither does one that lists the pane as `unreadable`: the pane shows "Reconnecting…", and the
  viewer asks until the origin can tell, less often each time. A key then asks at once, starts
  the pauses over and closes nothing. A row that comes back from an undo keeps this state. When the row's stream comes back, the viewer asks about a pane with the ended
  panel again; the panel stays during that read, and a key still closes it. Upstream shows the ended panel at once.
  The Android and iOS apps close such a session and show the same panels, with a tap to retry. They ask the origin by
  the same rules when the attach of a pane ends (`crates/ngterm-mobile/src/pane/ends.rs`). A pane that does not run
  shows "The program exited", or the ended panel if its attach found no live session.
- Top-level sessions (v0.44): sessions can sit in no workspace, above the first workspace row (File ▸ New Top-Level
  Session, a drop above the first workspace, Move to ▸ Top-Level Sessions). `tree` shows them in a workspace node with
  `root: true`; `--workspace root` addresses them; the last named workspace can be deleted. The Android and iOS apps
  list them first, under "Top-level sessions".
- Followed companions (v0.44): an attached top-level row attaches each companion that its origin adds later under
  itself (`tree` `followsCompanions`), and remembers the ones it closed or that failed across a relaunch.
  `ngtermctl live attach` takes `--workspace`, `--workspace-name` and `--create-workspace`.
- Paste and drop files (v0.44): the paste key, Edit ▸ Paste, `session paste` and a
  drop insert files and folders as quoted paths, else text, else a clipboard image saved as a PNG file. Into a pane of
  another machine, the files go to its `ngtermctl paste receive` first. The clipboard's file list is `text/uri-list` on
  Linux (Wayland and X11), `CF_HDROP` on Windows and the file names pasteboard type on macOS. `session paste --stdin`
  (v0.45) pastes text from standard input into a pane without the clipboard.
- Pages that accept files (v0.46): a page that `session overlay open --html FILE --js --accept-files` opened gets the
  paths of the files that the user drops or pastes on it. No other page gets a path. The page hears one `ngterm:files`
  event on `window` for each drop or paste, and its `detail` is `{paths, kind, x, y}`: `kind` is `drop` or `paste`, and
  a drop has its point in CSS pixels. An image alone becomes a PNG file. A page of another machine gets the paths there:
  the files go to its `ngtermctl paste receive` first, with the same limits. Such a page opens only on a viewer that
  lists `page.accept`, and tree `acceptFiles` reads the option back. conformance/docs/rust-build.md lists what differs
  from upstream and what an OS does not cover (`ngterm-gpui` `html_overlay::files`).
- Live panes (v0.44 and v0.45): a session restart that its new shell confirms after the 10 s reply still reaches
  every viewer; the attach client writes a session's last output before it stops; a split hidden after a relaunch
  keeps its mail while its live session runs, and its pane becomes the primary when the primary exits; a pane that
  another window holds stays alive when one window closes it, and that window shows it as a mirror.
- A split session stays active while either pane works (v0.43, `tree` `activePanes`); the Android and iOS apps show it
  so too. A folded parent's marker takes the color of its most urgent hidden companion.
- Open rules (v0.44): a `keymap.conf` line `open *.md,*.markdown COMMAND` runs a command for a clicked file in place of
  its page, with the file in `$AGT_PATH` (`keymap list` prints `openers:`, the `opener.run` event). `$AGT_LINE` (v0.47)
  holds the line that a click on `src/app.go:42` names, and it is empty when the click names none. In `cmd.exe`, test
  it with `if defined AGT_LINE`, because `cmd.exe` does not expand an empty variable. A file clicked in a
  pane of another machine is copied here first, kept for an hour. The command runs in the shell custom commands use on
  each OS.
- Links (v0.43): with links set to an overlay, plain http opens there only for a local name or a loopback, private or
  link-local address. Holding the link modifier (Ctrl on Linux and Windows, ⌘ on macOS) over a link shows its target
  at the pane's bottom left; ghostty.conf's `link-previews` decides which links show it.
- Pages (v0.44 and v0.45): Esc closes a picture, Markdown, text, log, diff or JSON Lines page, after it closes the
  file list or the search; web pages keep their Esc. More source file types open as text pages; `session overlay open`
  refuses a `/dev/fd/N` path; an image page loads its picture through the page scheme, also when it is large.
- Pages at names under `localhost` (v0.47): plain http to `app.localhost` loads in a page, and a clicked link to one
  opens in the overlay. WPE and WebView2 resolve these names on each system. macOS does it from macOS 26; before it, a
  clicked link goes to the browser. On macOS a name with a last dot goes there too, because App Transport Security
  blocks it. For a session on another machine, the name stays in the address and the ssh forward uses `localhost` at both
  ends. An origin hands such a page only to a viewer whose hello lists `page.tunnel.names`. `--chromeless` still takes
  only 127.0.0.1, ::1 and localhost.
- What a web page can reach: the navigation policy decides where a page and its frames go. It does not decide where the
  page's images, scripts and other parts come from. Cookies are not bound to a port. Thus a page of a forwarded server
  can send them to another port of the same host name through an image, and this is so on each engine. A forwarded page
  keeps its cookies in a store of its own, which no other page reads.
- Loads ahead of a navigation: a redirect of a prefetch or a prerender must not take the cookies of a page past the
  navigation policy. WPE WebKit and WKWebView load ahead only from the origin of the page, and only through HTTPS. They
  do not follow a redirect to another origin. WebView2 does follow it, so nothing loads ahead on Windows. ngterm refuses
  each request with a `Sec-Purpose` or `Purpose` header. It sets "Preload pages" to off in each profile, which stops
  speculation rules, and a browser switch stops `<link rel=prerender>`. A click on such a link opens it as before.
- A page that failed to load (v0.46.1) keeps the keyboard. The app's chords operate, Esc or Ctrl+. (⌘. on macOS) closes a
  viewer page, and the document under the failure gets no key.
- `ngtermctl update check` (v0.43) asks the updater to check now ([Downloads and releases](#downloads-and-releases)).
- Quit confirmation (v0.45): the quit alert's "Don't ask again" and Settings ▸ General ▸ Confirm before quitting
  (`confirmQuit`). A theme preview stays out of a setting saved while it shows, and File ▸ Edit Keymap…, Edit Hooks…
  and Edit ghostty.conf… show a hidden overlay that holds their slot.
- Split focus from `ghostty.conf`, beyond upstream: a `goto_split:DIRECTION` keybind moves the focus between the panes
  of a split, as `keymap.conf`'s `focus_left_pane` and `focus_right_pane` do. Every OS gets Ghostty's Linux default
  binds for it (Ctrl+Alt+arrows, Ctrl+Super+[ and ]); its macOS defaults (⌘[, ⌘], ⌥⌘arrows) are not bound to it. On
  macOS the keymap takes Ctrl+⌥+Up and Down for attention navigation first, so there only Ctrl+⌥+Left and Right and
  Ctrl+⌘+[ and ] reach `goto_split`. As in Ghostty, a direction with no pane wraps around on Linux and Windows and does
  nothing on macOS. With a hidden split, the keys switch which pane shows; with no split, they go to the program.
- App Nap (v0.45): on macOS the app stays out of App Nap while its control socket is bound; Linux and Windows have no
  such throttle ([docs/macos.md](macos.md)).
- Selecting text stays off the system clipboard ([The selection clipboard](#the-selection-clipboard)).
- Agent status hooks (v0.45): a Claude Code background shell (`run_in_background`) keeps the session active, as a
  background subagent or workflow does; `NGTERM_CLAUDE_IGNORE_SHELLS=1`, exported in the shell that starts Claude
  Code, leaves shells out (both forms of the Claude adapter). Claude Code and Codex give each status hook the
  installer generates 5 s, and 10 s for the PowerShell form of the Claude adapter, whose cold `powershell.exe` start
  takes 3 to 4 s (they otherwise wait 600 s on a stalled control socket); a reinstall adds the timeout to the
  Claude Code entries it generated, byte for byte, keeps a timeout the user set, and rewrites the Codex block. On
  Linux the adapters read hook payloads with python3, else jq, never a GNUstep `plutil`.
- Antigravity CLI (agy) status hooks (v0.45): when `~/.gemini/config` exists, the installer merges the named hook
  `ngterm-status` into its `hooks.json` (upstream's name is `agterm-status`; an `agterm-status` block is not ngterm's
  and stays). On Windows the hooks start `ngterm-agy-status.ps1` through `powershell.exe` with the 10 s timeout of
  the PowerShell form; the PowerShell adapters share the ancestor walk in `agent-owner.ps1`, which counts `agy`
  (`build/patches/agent-status/0015-agy-windows.patch`). `NGTERM_AGY_IGNORE_BACKGROUND=1` completes a turn that
  background work would keep active. agy has no hook for an approval prompt or for its exit, so an approval shows
  as active, and an agy that quits while background work holds the session leaves it active until Esc, Ctrl-C or
  a status clear.
- Agent status hooks (v0.46): Claude Code's `Interrupt` event sets the pane to idle, also for a cancel that no key in
  the pane made. The event exists from Claude Code 2.1.335. Claude Code 2.1.100 and older ignore a whole
  `settings.json` that names an unknown event, so the installer adds the hook only when `claude --version` says 2.1.101
  or later. It reads the version in the login shell, or through `cmd.exe` on Windows, which finds `claude.cmd`
  (`crates/ngterm-app/src/integrations/claude_version.rs`). A probe that hangs ends at its 3 s limit, or when
  the installer ends, for example by Ctrl+C. What it started ends with it: a watcher ends its process group on Unix,
  and a job ends its processes on Windows (`integrations/login_shell.rs`). A process that left the group (`setsid`, or
  job control in a startup file) stays, and so do a packaged app and what it starts on Windows. A probe that ends in
  time leaves what it started, for example a daemon of a startup file. The report says when the hook was not
  added: install again after an upgrade of Claude Code. An entry of an earlier install stays. An agy event with an
  empty `lastUserInput` comes from a subagent: its `active` changes only an idle row, but its finish still shows
  completed. The package also holds the adapter of the held questions ([Held questions](#held-questions)).
- GitHub Copilot CLI status hooks (v0.45): when the Copilot root exists (`COPILOT_HOME`, from the process or the
  login-shell probe, else `~/.copilot`; a missing `COPILOT_HOME` gets no fallback), the installer writes the hooks
  file `hooks/ngterm-status.json` there (upstream's name is `agterm-status.json`). It rewrites that file only while
  each hook in it runs the adapter with one action. An unchanged copy of the cookbook recipe's
  `hooks/copilot-status-hooks.json` that calls ngterm's status wrapper moves to a `.bak` file; a changed or
  read-only one stays and is reported. On Windows the file's commands are `powershell` ones that start
  `ngterm-copilot-status.ps1` with the 10 s timeout of the PowerShell form, and that adapter shares the ancestor walk in `agent-owner.ps1`
  (`build/patches/agent-status/0016-copilot-windows.patch`). As upstream, a Copilot question (`elicitation_dialog`)
  is not mapped, so it shows as active.

## Prerequisites

- Rust 1.98.1 with clippy and rustfmt, pinned by `rust-toolchain.toml` (`rustup toolchain install` reads it).
- Zig 0.17.0 for libghostty-vt (`LIBGHOSTTY_VT_ZIG_VERSION` in `build/pins.env`). `scripts/build-ghostty-vt.sh`
  takes `NGTERM_GHOSTTY_VT_ZIG`, a zig 0.17.0 on `PATH`, else it downloads the pinned ziglang.org archive
  of the host's OS and arch and checks its sha256. A Mac or a Windows machine needs a little more
  ([macOS and Windows](#macos-and-windows)).
- pkg-config, and the development files GPUI links: Wayland, xkbcommon, xcb, fontconfig and freetype.
- WPE WebKit 2.54+ with its WPEPlatform API for the HTML overlays (feature `html`, the default; see
  [WPE WebKit](#wpe-webkit)).
- For the native builds: curl, tar, xz, zstd, patch, sha256sum (or `shasum` on macOS) and ncurses' `tic`/`infocmp`;
  for `scripts/build-weston.sh` also meson, ninja, python3, a C++ compiler and weston's own development files (the Ubuntu
  list below); for regenerating the libghostty-vt bindings `bindgen` (`cargo install bindgen-cli`).
- A Vulkan loader and driver: GPUI renders through wgpu on Vulkan (Mesa's drivers, lavapipe for every headless app
  instance).
- For the app's tests: Xvfb's `xvfb-run` and dbus' `dbus-run-session`, so they get a display and a session bus of
  their own instead of the desktop's.
- For the HTML page harness (`cargo test -p ngterm-gpui --test html_overlay`): first build its worker with
  `cargo build -p ngterm-wpe --bin ngterm-web`. The process tests that load pages (`--test privileges`,
  `--test quit`) need that worker too. The HTML harness also needs GStreamer's base and good plugins,
  whose absence fails its audio case (it is not skipped).
- For the app's process tests (`crates/ngterm-gpui/tests`): dbus-daemon, a private bus per test; the ones with a
  display also need weston, Xvfb and Mesa's lavapipe (`mesa-vulkan-drivers`, an unpacked one under the vendor dir, or
  `NGTERM_LAVAPIPE_ICD`), the keyboard layout tests `setxkbmap` (`x11-xkb-utils`). A missing one skips the test
  (`SKIPPED:`, shown with `--nocapture`) unless `NGTERM_REQUIRE_DISPLAY_TESTS` is set, as CI sets it, which fails it
  instead. The nested-niri checks (niri inside a headless weston: the activation check, the keyboard-layout lock's niri
  backend) are `#[ignore]`d, since CI has no niri: `cargo test -p ngterm-gpui --test instance --test input_source --
  --ignored`. The external texture
  test (`--test external_texture`, dmabufs drawn by GPUI's headless renderer) runs on lavapipe and on the first render
  node a Mesa Vulkan driver runs; its synthetic dmabufs need read-write access to `/dev/udmabuf` (a kernel built with
  `CONFIG_UDMABUF=y`, never a module; systemd's udev rules give the device to the `kvm` group; skipped without, failed
  under `NGTERM_REQUIRE_DISPLAY_TESTS`), its hardware case GBM and EGL.
- For the OpenCode plugin's tests (`crates/ngterm-app/tests/opencode_status.rs`): Node.js 22.7+ (or 20.19+ on the 20.x
  line), which imports the plugin's bare ES module. A missing or older one skips them (`SKIPPED:`) unless
  `NGTERM_REQUIRE_NODE_TESTS` is set, as CI sets it, which fails them instead.
- For the Oh My Pi and Pi extensions' tests (`crates/ngterm-app/tests/omp_status.rs`, `pi_status.rs`, `pi_mail.rs`):
  Node.js 22.6+ with TypeScript stripping. The Pi cases of `conformance/tests/behaviors/test_agent_restore.py` need the
  same, and the ratchet needs those cases. Each test loads the real extension. It checks the lifecycle status reports,
  the POSIX/Windows command forms and timeouts, the order of slow calls, and that a Windows turn does not wait for a
  call. `pi_status.rs` also checks what Pi tells the restore adapter: the session, the flags of the pin, and a quit or a
  killed Pi. `pi_mail.rs` checks the delivery, the acknowledgement and the stops of Pi's mail.
  `TestRealPi` (the mail) and `TestRealPiSession` (the restore pin and the agent record) in
  `conformance/tests/cli/test_agent_mail.py` run the installed extension in the real `pi` with a local model. pytest
  collects them only where `pi` is on `PATH`, which CI does not have: run both after a change of the extension.
  A Node capability probe checks the required flags. A missing or incompatible Node skips the test unless
  `NGTERM_REQUIRE_NODE_TESTS` is set, which makes it fail instead.
- For the iOS script tests (`crates/ngterm-mobile/tests/ios_sim_runner.rs`): `jq` and `python3`, both in `/usr/bin` or
  `/bin`. They run `scripts/setup-ios.sh` and `scripts/ios-sim-runner.sh` against a stand-in Xcode, on Linux too.
  Without `jq` they fail, and the output of the script names it; they never skip.
- For native OMP end-to-end tests (`crates/ngterm-gpui/tests/omp.rs`): the real `omp` executable (a release binary,
  or the Bun install's script with `bun` on `PATH`), Python 3, Xvfb, lavapipe and a local OpenAI-compatible chat
  endpoint. The pane's `PATH` gets the directories of `omp` and of its script interpreter. These tests use a private home, display, buses and ngterm socket.
  They do not read the user's OMP credentials. Set `NGTERM_REQUIRE_OMP_E2E=1` to fail instead of skipping missing prerequisites.
- For the conformance suite: Python 3.11+ with venv, weston and dbus-daemon (each instance gets its own headless
  weston and bus); zsh or fish as the login shell for the Live tests of that shell. Its ui layer also needs Xvfb (an
  X11 display per ui instance), at-spi2-core (`at-spi-bus-launcher` and `at-spi2-registryd`, found in the
  distributions' libexec directories too), the `Atspi-2.0` typelib (Arch's `at-spi2-core`, Debian and Ubuntu's
  `gir1.2-atspi-2.0`) and the suite's `linux-ui` extra (PyGObject and python-xlib; pip builds PyGObject against the
  gobject-introspection (`libgirepository-2.0-dev`), cairo and Python development files with a C compiler). A missing
  one fails a run that selects the ui layer (exit 2, naming it).
- For the suite's code coverage (`run-linux.sh --coverage`): cargo-llvm-cov (`cargo install cargo-llvm-cov`) and the
  toolchain's `llvm-tools` component (`rustup component add llvm-tools`).

On Ubuntu 26.04, the `linux` CI job's packages (the last two lines, with meson and ninja, build weston 15, which
the GPUI runs need and 26.04 lacks; fish and zsh run the replay scripts' tests in their shells) plus `zstd`, `jq` and
`python3-venv`. Ubuntu has no WPE WebKit, so the app builds there without its HTML overlays ([WPE WebKit](#wpe-webkit)):

```sh
sudo apt-get install pkg-config libfontconfig-dev libfreetype-dev \
  meson ninja-build libwayland-dev wayland-protocols libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev \
  curl xz-utils zstd patch ncurses-bin fish zsh fontconfig fonts-dejavu-core \
  dbus-daemon weston xvfb x11-xkb-utils libgl1-mesa-dri libegl-mesa0 mesa-vulkan-drivers python3-venv jq \
  g++ libpixman-1-dev libinput-dev libevdev-dev libudev-dev libdrm-dev libegl-dev libgles-dev libgbm-dev \
  libcairo2-dev libpango1.0-dev libpng-dev hwdata
```

On Arch, the `conformance` CI container's packages but git and rustup (WPE WebKit and lavapipe from the distribution;
zsh and fish for the Live tests of those login shells; at-spi2-core and gobject-introspection for the ui layer) plus
`jq`:

```sh
sudo pacman -S --needed wpewebkit bubblewrap meson ninja wayland wayland-protocols libxkbcommon libxcb \
  curl xz zstd patch ncurses fontconfig ttf-dejavu procps-ng weston dbus xorg-server-xvfb mesa vulkan-swrast \
  pixman libinput libevdev libdrm cairo pango libpng hwdata seatd lcms2 python zsh fish \
  at-spi2-core gobject-introspection jq
```

Run-time dependencies of every `ngterm` binary:

- a Vulkan driver (GPUI renders through wgpu), Wayland or X11;
- WPE WebKit for HTML overlays (`ngterm-gpui`'s default `html` feature), linked by the `ngterm-web` worker beside the
  app and not by `ngterm` itself. Without the feature (`--no-default-features`) the app refuses every page. On Ubuntu
  23.10+ see
  [WebKit sandbox on Ubuntu (AppArmor)](#webkit-sandbox-on-ubuntu-apparmor). A page's audio and video play through
  GStreamer's plugins, which WPE WebKit leaves optional: base for any media (playbin, Ogg, Opus, Vorbis), good, bad
  and libav for the other formats;
- for Live sessions, `ngterm-session`, the live-session server the workspace builds, staged next to the binaries with
  its build id. libghostty-vt is linked statically; the quick terminal's layer-shell panel is GPUI's own Wayland
  surface, a window where the compositor offers no layer-shell.

### WebKit sandbox on Ubuntu (AppArmor)

WebKit runs the web process of every HTML overlay inside a bubblewrap sandbox, which needs an unprivileged user
namespace. Ubuntu 23.10 and later (`kernel.apparmor_restrict_unprivileged_userns=1`) grant one only to a program whose
AppArmor profile allows `userns`, as the profiles Ubuntu ships for its own WebKit apps (epiphany, devhelp) do.
Without one, `bwrap` fails (`setting up uid map: Permission denied`) and WebKit would abort the whole app, so ngterm
refuses every HTML page instead and names this fix in the error. The sandbox stays on either way.

The fix is ngterm's profile, [packaging/linux/apparmor/ngterm](../packaging/linux/apparmor/ngterm): Ubuntu's shape,
unconfined plus `userns`, attached to the `ngterm` binary by its real path (the `ngterm-web` worker it starts and that
worker's `bwrap` inherit it, so neither needs a profile of its own):

```sh
scripts/install-apparmor-profile.sh /path/to/bin/ngterm   # writes /etc/apparmor.d/ngterm (sudo) and loads it
scripts/install-apparmor-profile.sh --uninstall           # unloads and removes it
scripts/install-apparmor-profile.sh --print [BINARY]      # shows the profile, changes nothing
```

Without a path it covers the conformance stage's `target/conformance-stage/bin/ngterm`. A moved binary needs the profile installed again for its new path. On
a host without AppArmor, or one that does not restrict user namespaces, the script installs nothing.

## Native dependencies

The native dependencies are fetched, prepared or built outside cargo, each into its own vendored prefix
`${NGTERM_VENDOR:-~/.cache/ngterm/vendor}/<name>-<key>/`. The key hashes the build's pins in `build/pins.env` and
its patches in `build/patches/`, so a complete prefix is reused as is and a pin of one build never rebuilds another.

```sh
scripts/build-ghostty-vt.sh    # the pinned, patched libghostty-vt source (Ghostty's vt C API) with its Zig packages,
                               # and Ghostty's themes, shell integration and terminfo at the same pin
scripts/fetch-wpe.sh           # the pinned WPE WebKit binary package, only where the system has none (below)
scripts/fetch-fonts.sh         # the fonts Ghostty embeds, which the GPUI frontend embeds too (below)
scripts/fetch-lavapipe.sh      # Mesa's lavapipe for headless GPUI runs: the system's, else the pinned Arch package
scripts/build-weston.sh        # weston 15 for headless GPUI runs where the system's is older (Ubuntu 26.04: 14)
```

The app's headless instances (the conformance suite's, `ngterm-gpui`'s window tests') render on Mesa's software
Vulkan driver lavapipe only, never on the machine's GPU. The render-path harnesses also render offscreen on a hardware
render node, each GPU in a child process of its own: `ngterm-gpui`'s `external_texture` and `html_overlay` tests (on
lavapipe and on the first render node a Mesa Vulkan driver runs) and `ngterm-wpe`'s engine tests (on the first DRM
render node and in shared memory, [WPE WebKit](#wpe-webkit)).
`scripts/fetch-lavapipe.sh` prints its ICD
manifest: `NGTERM_LAVAPIPE_ICD` when set, else the distribution's (Ubuntu/Debian/Fedora `mesa-vulkan-drivers`, Arch
`vulkan-swrast`), else it verifies the pinned Arch `vulkan-swrast` package (`LAVAPIPE_*` in `build/pins.env`) and
unpacks it into the vendored prefix, refusing a host whose libLLVM or glibc it cannot load (`--print-icd` finds without
fetching); a manifest whose driver is missing is never used. Both the suite and the process tests ask it
(`tests/support/lavapipe.rs`), so they share one rule.
They also need a headless weston with a seat, which only `--fake-seat` gives (weston 15.0 and later): where the system's
is older, `scripts/build-weston.sh` builds the pinned weston (`WESTON_*`, with the wayland-protocols and
libdisplay-info it needs as subprojects) into the vendored prefix; `run-linux.sh` takes it when
the weston on PATH has no `--fake-seat`, and the process tests take the first weston on PATH that has it (put the
prefix's `bin/` first, as CI does).

Each script also takes `--print-prefix` and `--verify`. No cargo build reaches the network.
If the prefix is absent, `ngterm-ghostty-vt-sys` fails with "run scripts/build-ghostty-vt.sh".
If the fonts are absent, `ngterm-gpui` fails with "run scripts/fetch-fonts.sh".
`NGTERM_GHOSTTY_VT_PREFIX` names a prepared prefix and skips the script on each OS.

The build script keeps complete Zig installs in `<vendor>/ghostty-vt-lib-<key>/`, beside the prepared prefix.
The SHA-256 key covers the Ghostty revision and patch digest, prefix name, full stamp, Zig target, and build arguments.
It excludes the install path, object cache path, and job count from the arguments.
It also covers the host SDK identity:

- Android: the selected NDK path and its `source.properties`, which records the NDK revision.
- Apple: the SDK path, version, build version, and `SDKSettings.json` that `xcrun` selects.
- Windows: the installed MSVC versions, default tool versions, and Windows SDK versions.

The key also covers SDK selection variables, such as `DEVELOPER_DIR`, `SDKROOT`, `LIB`, and `INCLUDE`.
If the script cannot identify a host SDK, it disables the store for that build.
An explicit `ZIG_LIBC` also disables the store, because its paths do not identify SDK versions.
Android builds use `ANDROID_NDK_HOME` or cargo-ndk's sysroot to identify the NDK.
A build that lets Ghostty select an unknown NDK uses Zig each time.
A non-Apple host uses Zig's bundled headers for an Apple target, so no Apple host SDK enters that key.

On a store hit, the script copies the complete install into `OUT_DIR/zig-out` and runs no Zig command.
The log says `libghostty-vt store hit: ... (Zig skipped)`.
On a miss, it checks the pinned Zig version and runs `zig build -Demit-lib-vt` over the prepared source tree.
It copies the install into a temporary directory, writes the completion marker, then atomically renames the directory into the store.
A partial store never supplies a library.
The log says `libghostty-vt store miss: ...`, then `libghostty-vt store saved: ...` after a successful build.

Zig's object cache remains in `<vendor>/zig-cache-<version>` for repeated builds inside one job and on a developer host.
Zig 0.17 hashes file inodes, so its object cache misses after an Actions restore creates new inodes.
The finished install store supplies the library across CI runs and across fresh Cargo output directories.
libghostty-vt builds the same way on macOS and Windows ([macOS and Windows](#macos-and-windows)).
The patches `scripts/build-ghostty-vt.sh` applies to the pinned source (`build/patches/ghostty-vt/`, in name order,
with no fuzz) are recorded in [that directory's README](../build/patches/ghostty-vt/README.md): 0005 and 0008 expose
data the library stores as C API the app needs, 0006 changes only its build, 0007 changes only the zsh integration, and
the others change its logic for a fix or a parity behavior Rust cannot reach from outside, each with its reason,
upstream status, remove-when condition and verification. A pin bump rebases them all and re-runs every verification, and drops
a patch only once the pinned source has its behavior.
The pin is Ghostty's `vt-1.1.0` tag (`LIBGHOSTTY_VT_REV` holds its commit), built with Zig 0.17.0, whose
optimize names changed (the build passes `-Doptimize=fast`, Zig 0.16's `ReleaseFast`) and whose `zig build` takes
the vendored global cache from `ZIG_GLOBAL_CACHE_DIR` only. Its patches: 0002 (hosted Wuffs builds, the
allocator-stub half), 0003 (the cursor hyperlink across a page replacement), 0004 (skipped cells unstyled, HTML only:
the VT formatter steps over gaps itself), 0005 (clipboard callback metadata), 0006 (an explicit libc description
for Wuffs), 0007 (the hangup report of the zsh integration) and 0008 (the number of Kitty placements); 0001, the
placement getters, is retired by the render-state image API. What the library gives the app: Kitty
placements, placeholders included, are drawn from that render-state API; animations run on the library's
`ghostty_kitty_graphics_animation_tick`; the session server cuts its Kitty reply barriers at `vt_write_until`
boundaries, and cancelled or aborted APCs leave none; binary terminal snapshots carry Kitty images, placements and
pixels, so an update handoff by snapshot keeps them (the session server still loads no
file/temp/shm media); and the Kitty clipboard protocol (OSC 5522) runs at full fidelity
([The selection clipboard](#the-selection-clipboard), [Live sessions](#live-sessions)).
`LIBGHOSTTY_VT_*` is the one Ghostty pin (the source archive's sha256 and the theme package's included). It follows
the newest `vt-*` tag, which is a release of the library with a stable C ABI. It does not follow the latest release of
the Ghostty app, nor upstream agterm's `GHOSTTY_REV`, whose vt API lacks what the app needs. The revision is on
Ghostty's main between the app releases v1.4.0 and 1.5.0. Each resource comes from the same revision:

- terminfo: the capabilities of v1.4.0, with the description `Ghostty terminal emulator`.
- themes: the package that `build.zig.zon` names there, 1243 files. `Zenbones Light` is gone, and 20 themes have new
  colors. 78 names are not portable as file names (`Monet — Nymphéas`, `Paper Crane: Midnight Ink`).
  `scripts/build-ghostty-vt.sh` gives these files other names (each byte that is not portable becomes a `_`) and writes
  the index `themes/.ngterm-theme-names` with a line `FILE<tab>THEME` for each. `ngterm-core`'s `theme_files` reads the
  index, so the lists, `theme set` and a `theme =` line take Ghostty's names. A Ghostty that starts in a pane of
  ngterm gets ngterm's resources through `GHOSTTY_RESOURCES_DIR` and does not know the index: there, it does not find
  these 78 themes. Ghostty reads a `:` in a `theme =` line as a `light:…,dark:…` pair, so the settings write such a
  name as both sides of a pair, and so must a user.
- shell integration: the scripts of v1.4.0, with the nushell fix for an unset `GHOSTTY_SHELL_FEATURES` (#15495). Patch
  0007 adds the hangup report to the zsh script.
- config keys: those of v1.4.0, and the keys that no Ghostty app release has yet (`window-close-tab-focus`, since
  1.5.0).

libghostty-vt is linked statically; staging takes the prefix's `share/` (the resources) only. `.cargo/config.toml` makes
`scripts/pkg-config.sh` the pkg-config of every cargo build (it picks the WPE WebKit, below).
`scripts/gen-ghostty-vt-bindings.sh` regenerates the bindings of `ngterm-ghostty-vt-sys` (with bindgen's layout
assertions; `--check` compares a regeneration with the checked-in file) after a `LIBGHOSTTY_VT_REV`
or ghostty-vt patch change, `scripts/gen-ghostty-config-keys.sh` ngterm-core's ghostty config key table after a
`LIBGHOSTTY_VT_REV` bump, `scripts/gen-wpe-bindings.sh` the gir crates `ngterm-wpe-sys`, `ngterm-wpe-platform-sys` and
`ngterm-wpe-javascriptcore-sys` after a `WPE_*` or `GIR_*` bump.

After any `cargo update`, run `scripts/check-lock-edges.py --fix` before the commit (a Dependabot cargo PR gets it from
`dependabot-lock-edges.yml`, [CI](#ci)). `cargo update -p CRATE` unlocks CRATE and its whole dependency subtree; a crate
outside it whose requirement spans several versions (`windows-sys = ">=0.52, <0.62"`) and whose edge pointed into that
subtree is then locked to the lowest other version of the dependency still in `Cargo.lock`. `--locked` accepts the
result, but it is a different build: with gpu-allocator on an older `windows` than wgpu-hal's, the Windows dx12 code
does not compile. No manifest setting prevents it while the lock holds two versions inside one such range, so the script
holds every edge to the highest locked version its requirement allows (what a resolve from the manifests picks) and CI's
Linux job fails on a lock that differs.

The GPUI frontend's terminal embeds the fonts Ghostty embeds, from the package deps of the Ghostty at
`LIBGHOSTTY_VT_REV` (`FONTS_*` in `build/pins.env`, each archive's sha256 pinned): JetBrains Mono 2.304 (its static
faces; SIL Open Font License 1.1), the face when `font-family` is unset, and Symbols Nerd Font Mono 3.4.0 (MIT), every
family's symbol fallback. Their licenses are in the prefix's `share/doc/fonts/`; a package of the binary ships them. The terminal's procedural sprites (box drawing, blocks, powerline, braille, legacy computing) are a port of
Ghostty's sprite font through qwertty-term (both MIT); `crates/ngterm-gpui/tests/golden/` holds Ghostty's sprite test
images with Ghostty's license.

Some GPUI dependencies are patched in the tree rather than built: `vendor/calloop` and
`vendor/gpui-pre{,-wgpu,-linux,-windows,-macos}` (GPUI's dmabuf external surfaces for the HTML overlays, the font metrics
accessors and the coverage masks the terminal's sprites paint with, the native key behind each key event on Linux and
Windows, a file drag that counts as mouse input and its position and list on X11, a line cut or wrapped only between grapheme clusters, per-MIME clipboard access, the retry while another
program holds the Windows clipboard, the color font of an emoji cluster, the fallback fonts without letters and the weights of a variable font on Linux, xdg-output geometry and X11 window state, a press of assistive technology that acts on its own control, the changes drawn before text that comes with no key event) are verified crates.io sources plus `build/patches/<crate>`, recreated by
`scripts/vendor-calloop.sh` and `scripts/vendor-gpui.sh` (`--check` compares, as CI does; `vendor-gpui.sh --diff`
turns edits under `vendor/` back into the patch files). `vendor/portable-pty` (the PTY and child under `ngterm-pty`:
ConPTY from kernel32 only, herdr's fixes for malformed Windows environments and directories on `PATH`, the child
started suspended so it joins its job before it runs, a ConPTY session's handles exported and imported for the
session server's update handoff) is
the same, through `scripts/vendor-portable-pty.sh` (`--check`, `--diff`), and so is
`vendor/accesskit_atspi_common` (AccessKit's AT-SPI mapping: a disabled control without Enabled, a menu button's
role), through `scripts/vendor-accesskit-atspi.sh`, and `vendor/accesskit_windows` (AccessKit's UI Automation
mapping: a highlighted menu item keeps its Invoke pattern), through `scripts/vendor-accesskit-windows.sh`, and
`vendor/gpui-component` (gpui-kit's widgets: a disabled menu item reports its disabled state to assistive
technology, a color swatch shows that it has the keyboard, an open context menu stays when its row moves), through
`scripts/vendor-gpui-component.sh`.

A press of assistive technology (AT-SPI, UIA, VoiceOver) differs from GPUI's (`build/patches/gpui-pre/0011`). GPUI
presses the pointer at the center of the control, also when the control is out of view or something covers it, so the
press can reach another control. Here `on_click` hears the press itself, as a click of the keyboard: it has no position
and no modifiers. Before it, `on_mouse_down_out` hears a press at a place where the pointer can press the control, so an
open menu closes, unless it holds the control. A control with a `Click` action of its own, such as a menu button, runs
only that action: no `on_mouse_down_out` hears it, so another open menu stays. A control that is only scrolled out of
view acts. A control that announces itself disabled does not, nor does one whose shown part is all under an element that
takes the pointer (`occlude`), as every dialog's layer does. Thus a new control needs no `Click` action of its own, and
a new dialog needs only the layer. The role and the listener must be on the same element: a listener around the control,
or in it, announces no press. A sidebar row's pointer clicks stay on the whole row, so its name has a listener that acts
only on a click of the keyboard (`ClickEvent::is_keyboard`). An element that acts when the pointer goes down ("Dismiss"
behind the picker and the palette, a pane's lead cover, a dashboard cell) has the same listener beside its
`on_mouse_down`: with `on_mouse_down` alone it announces no press. A press that a layer holds back does not close
Settings, the picker or the palette, though a click outside them does. Only the titlebar's popovers close on it: their layer
registers `on_a11y_press_behind`, which GPUI calls on the frontmost layer that holds the press back.

### macOS and Windows

The `cross-platform.yml` workflow builds and tests the terminal/session libraries and services on all three OSes,
and the native frontend with and without HTML overlays on macOS and Windows. [macOS](macos.md) covers the app
bundle and native services; [Windows](#windows) covers its installer and tests. Prepare the pinned Zig source and
then run Cargo:
```sh
scripts/build-ghostty-vt.sh    # stock bash 3.2 on macOS, Git Bash on Windows
cargo test -p ngterm-session -p ngterm-proto -p ngterm-host -p ngterm-core -p ngterm-ghostty-vt-sys \
  -p ngterm-ghostty-vt -p ngterm-pty -p ngterm-term -p ngterm-server -p ngterm-ctl -p ngterm-app \
  -p ngterm-headless -p ngterm-mobile
```

A Mac, a Windows machine or a VM of either needs, besides Rust from rustup (`rust-toolchain.toml`):

- macOS: Xcode's command-line tools (`xcode-select --install`), the C toolchain and SDK that rustc links with and
  Zig's macOS build of libghostty-vt reads (highway's `apple_sdk`). curl, tar, patch, `shasum` and `tic`/`infocmp`
  are stock.
- Windows: Visual Studio Build Tools with the C++ workload (MSVC and the Windows SDK): rustc's `*-pc-windows-msvc`
  targets link through it, and Zig builds libghostty-vt for `windows-msvc` only against it. Git for Windows: its Git
  Bash runs the script and brings curl, tar, patch, `sha256sum`, `tic`/`infocmp` and `cygpath`; Windows's own
  `System32\tar.exe` unpacks Zig's zip archive. PowerShell 7 (`pwsh`): `ngterm-session`'s PowerShell session tests
  require it on Windows and run elsewhere wherever one is installed. The app, its installer and the suite need a little
  more ([Windows](#windows)).

The script picks the pinned Zig of the host's OS and arch (`LIBGHOSTTY_VT_ZIG_SHA256_<OS>_<ARCH>`). On Windows the sys
crate's build script runs it with Git for Windows's `bin\bash.exe`, found beside `git.exe` or under the install
locations (never `bash` from `PATH`, which can be WSL's), takes the MSYS path it prints through `cygpath -m`, and
links `ghostty-vt-static` through MSVC; on macOS it links the static archive from a directory of its own, built for
the deployment target rustc links for. `tic` on macOS and Windows writes the terminfo in its hashed layout
(`share/terminfo/78/`), which every reader takes beside `x/`; the terminfo source (`share/terminfo/ghostty.terminfo`)
is staged everywhere. Targets no machine runs natively are cross-built with `cargo build -p ngterm-ghostty-vt-sys
--target …`, as CI does: aarch64 Linux and x86_64 macOS from Linux, aarch64 Windows from Windows (Zig finds no MSVC
headers from Linux).

The live-session server works the same on all three ([Live sessions](#live-sessions)), each OS with its own detach and
endpoint. A live session on Windows runs the pane's selected Git Bash, PowerShell, CMD or WSL profile. With no profile,
it uses a supported `command` from `ghostty.conf`, then PowerShell (`pwsh.exe` from `PATH`, else Windows
PowerShell's `powershell.exe`). PowerShell uses ngterm's integration; Git Bash uses Ghostty's Bash integration,
loaded through ngterm's shim (`resources/shell-integration/git-bash`) so that its directory reports carry Windows paths.
A plain pane on Windows loads no integration. Thus the foreground of a plain Git Bash comes from the process groups of
MSYS (`crates/ngterm-session/src/process_table/msys.rs`).

### Windows shell profiles

Settings ▸ General ▸ Default shell selects the profile for new local sessions and windows. The sidebar's **+**
menu selects a profile for one new session. Discovery checks `PATH`, standard installation directories and Git for
Windows' registry entries, without executing discovered programs. It offers PowerShell 7, Windows PowerShell,
Git Bash and Command Prompt when their executables exist. Registered WSL distributions are read from the user's
Lxss registry keys and offered separately; discovery never starts a distribution.

`%LOCALAPPDATA%\ngterm\settings.json` accepts `shellProfiles` for portable or custom installations. Each entry has a
stable `id`, display `name`, absolute `executable`, separate `args`, optional `env` and optional `startingDirectory`:

```json
{
  "shellProfiles": [{
    "id": "portable-git",
    "name": "Portable Git Bash",
    "executable": "D:/Tools/PortableGit/bin/bash.exe",
    "args": ["--login", "-i"],
    "env": {"CHERE_INVOKING": "1", "MSYSTEM": "MINGW64"},
    "startingDirectory": "D:/Projects"
  }]
}
```

Merge these keys into the existing settings file while the app is closed. Custom entries override detected ones
with the same id. Installed shells are detected once per app launch. The settings picker saves the complete selected object as `defaultShellProfile`; `null` selects
Config / system default. The optional starting directory applies to sessions created from the sidebar and New
Session action; an explicit CLI directory, a split's directory or a restored session's directory remains its own.

Each primary/split pane saves a copy of its profile in its session snapshot (`shellProfile`/`splitShellProfile`).
Splitting and duplicating preserve it; changing the default affects only new sessions. Removing a catalog entry or
an executable does not silently switch existing panes to another shell: a pane whose profile's executable is gone
shows why it could not start above Ghostty's "failed to launch" report, and closes on a key. Old snapshots without profiles retain the
config/system behavior. A malformed profile in a snapshot or `settings.json` (a relative `executable`, an `env` name
holding `=`) is dropped when read, and the pane starts the config/system shell. A `cmd.exe` profile whose `args`
end in `/C <line>` or `/K <line>` passes that line to `cmd` as written, with or without `/S`. The line is one `args`
element, for example Windows Terminal's VsDevCmd line: `"args": ["/k", "\"C:\\…\\VsDevCmd.bat\" -arch=x64"]`.

An explicit creation command (`ngtermctl session new --command`) runs through a CMD or WSL profile, with or without
Live: `cmd <args> /S /C "<line>"` with the line as written, or `/bin/sh -lc <line>` inside the distribution. With
any other profile it keeps the platform's command shell (`cmd /D /S /C` on Windows, `/bin/sh -c` elsewhere) without
Live, and the profile's own shell under Live, as with no profile. A profile's `env` applies whenever its program
runs, not to a command the platform's command shell runs instead.

Live uses the same executable and environment as the selected profile. Git Bash and PowerShell use injected
integration and accept login/interactive flags (plus PowerShell's banner/stay-open flags). Git Bash integration
paths use forward slashes, including paths containing spaces; `CHERE_INVOKING=1` keeps the pane's directory. Its
directory reports name the directory as `cygpath -m` does (`C:/Users/me`, never MSYS's `/c/Users/me`), so a split,
a duplicate or a restarted shell opens in it.

CMD and WSL run directly in the Windows session server's ConPTY. Reattaching preserves the running process,
its directory and variables, including WSL's Linux shell. CMD preserves startup switches such as `/D`, `/Q`
and `/V:OFF`. Any CMD profile whose switches before `/C`/`/K` turn on delayed expansion (`/V:ON`, also with `/K <line>`),
with or without Live, replays no captured command (after a rerun relaunch or a lost server), and one Live can run
directly does not re-run a Duplicate as Companion copy's program: the pane starts the plain profile shell, because
delayed expansion would read a `!NAME!` in their arguments as a variable. Other CMD profiles run a copy through the
platform's command shell. WSL preserves `--distribution`/`-d`, `--user`/`-u` and `--cd` argument pairs. WSL's `--cd` controls
its Linux starting directory; otherwise WSL translates the Windows launch directory normally. Profiles with
one-shot commands or management options (for example CMD `/C` or WSL `--shutdown`) open ordinary sessions,
as the menu/settings indicate, rather than silently dropping their options.

A local Windows pane sends its keys as win32-input-mode records while the console host asks for them (mode 9001): `CSI
Vk ; Sc ; Uc ; Kd ; Cs ; Rc _` for each press, repeat and release (`PaneConfig::win32_input`). A program that reads key
records (PowerShell, cmd, Far) gets the key itself, with its modifiers and its release. The virtual key, the scan code
and the character are those of the Windows message, so each keyboard layout gives its own keys, and AltGr is the right
Alt.

A key-up with no key (`CSI 0;0;0;0;0;1_`) follows the last input by 50 ms. The console host can lose the wake-up of a
program that starts to wait at the moment a key comes (microsoft/terminal#18816), and this record wakes the program.
Console programs ignore it.

This is a choice of ngterm, and Windows Terminal does the same. Ghostty's app does not turn records on, and libghostty's
header says why: mode 9001 does not show if the program reads virtual terminal input. The console host sets the mode for
each program, and ngterm cannot read the console flags of the program. For a program that reads virtual terminal input,
the console host turns each record back into bytes. Where those bytes lose a key that the legacy bytes give, the key
keeps its legacy bytes (`stays_legacy` in `crates/ngterm-term/src/input.rs`):

| key | legacy bytes | bytes from the record |
|---|---|---|
| Shift, Ctrl or Ctrl+Alt with Enter, Shift+Alt+Enter | `CSI 27;2;13~` for Shift | CR or LF, or nothing with Ctrl+Alt |
| Ctrl or Shift+Alt with Tab | `CSI 27;5;9~` for Ctrl | Tab |
| Shift, Ctrl or Alt with Esc | `CSI 27;2;27~` for Shift, `ESC ESC` for Alt | Esc for Shift, else nothing |
| Ctrl+Shift+letter, Ctrl+I, Ctrl+M | `CSI 97;6u` for Ctrl+Shift+A | the byte of Ctrl+letter |
| Ctrl with `[ - = ; ' , .` or a backquote, Ctrl+Shift with most digits and symbols | `CSI 45;5u` for Ctrl+- | another control character, or nothing |
| Ctrl+Alt with Space, a digit or a symbol | `ESC 1` for Ctrl+Alt+1 | nothing |
| Ctrl+0 | `0` | `0x10` |
| Ctrl with a key of the keypad | the character of the key | a control character, or nothing |
| Alt with a digit of the keypad, the keypad's 5 without Num Lock | the digit | nothing |
| F3 with Shift, Ctrl or Alt | `CSI 13;5~` for Ctrl | `CSI 1;5R`, the form of a cursor position report |
| F13 to F24, Menu | `CSI 25~` for F13 | nothing |
| Pause | nothing | `0x1A`, which is Ctrl+Z |
| Ctrl+Pause (Break) | nothing | nothing in the vim of MSYS2, not measured for another program |

The cost is that a program that reads key records gets these keys as before: most of them not at all. Three groups are
different and go as records, because their legacy bytes are the wrong key: AltGr (the legacy bytes of AltGr+Q, `@` on a
German keyboard, are a NUL), the keypad's arrows and editing keys without Num Lock (the legacy bytes are the digits),
and Alt with an operator or the Enter of the keypad (the legacy bytes have no Alt). Ctrl+Pause sends nothing from a
local pane, so it does not interrupt a console program. Ctrl+C does.

Measured on Windows Server 2025 (10.0.26100), US layout: each key with each set of Shift, Ctrl and Alt for a native
program, and the common keys for a raw terminal and vim, both in MSYS2 and in WSL 1. All other keys give the same bytes
from records as from the legacy encoding: Esc, Shift+Tab, Ctrl+letter, Alt+letter, the arrows, the editing keys and F1
to F12, the arrows also in the application cursor key mode.

- A modifier key alone (Ctrl, Shift, Alt) sends no record: GPUI reports it as a change of the modifiers, without the
  key.
- Text without a key of its own stays plain text: `session type`, a paste, a `text:` or `esc:` binding, and the text of
  an input method.
- The release of a key goes as a record only after its last press went as a record. A key that a binding took sends
  nothing, so it keeps the selection and the scroll position.
- The pane has the one record of the keys that its program saw go down, for each keyboard mode (`Pane::holds_key`). A
  key in it goes up for the program one time, also in read-only mode and when the app's keymap, a binding or a held
  question takes the key. Any other release does not go to the program.
- A half-typed sequence keeps its keys and their releases. When it breaks, an autorepeat or a release goes only if the
  program holds the key at that time.
- A held key repeats and goes up as the key that its program saw go down, also when a layout set since names it as
  another key. The next press has the name from the new layout.
- A key goes up without its real release (`Pane::release_held`) when the pane loses the keyboard, and before a new press
  of the key, because its last release then never came. This is no typing: it keeps the selection and the scroll
  position.
- Ghostty's `reset` action keeps mode 9001 and the focus reports (mode 1004), because the console host does not see the
  reset and asks only at its start.
- A key that the app takes ends a pending dead key. GPUI does not give such a key to `TranslateMessage`, which ends it
  for the other keys (`drop_pending_accent` in `vendor/gpui-pre-windows/src/native_key.rs`). A key that types text gives
  the accent with it. A key that types none (Enter, Tab, Esc) discards the accent, as on macOS.
- After the first record, the console host holds a bare Esc, or an Alt+[ in its legacy bytes, at the end of a write. The
  PTY writer sends such input as key records from then on (`free_held_keys` in
  `crates/ngterm-pty/src/windows/actor.rs`).
- A console host that does not set mode 9001 gets the legacy bytes for all keys.

The legacy encoding also applies when the program pushes the Kitty keyboard flags or `modifyOtherKeys` (Claude Code
pushes the flags). ConPTY turns the input into console key events, and a program that reads them never gets the `CSI u`
and `CSI 27` keys, so Escape, Shift+Tab, Ctrl+C and Alt+<key> would not reach it (`PaneConfig::legacy_keys`). The pane
still reports the pushed flags to a program that queries them. A viewer's pane of a session on a Windows origin does the
same (`ngterm_core::remote::origin::needs_legacy_keys`), as the origin's OpenSSH server runs the attach in a ConPTY too.

A viewer on any OS (a desktop, Android, iOS) sends its keys as key records to a Windows origin, so a program there gets
each key with its modifiers and its release. Two console hosts are on the way: the one of sshd, in front of the attach
client (`ngtermctl live attach-bridge`), and the one of the session, in front of the program. A Windows desktop has a
third one, in front of its ssh.

- The console host of the session sets mode 9001. The attach client keeps this mode from the outer terminal
  (`attach_tty/filter.rs`), and tells the viewer over the bridge, after its Hello (`Message::KeyRecords`). Only a client
  on Windows does this. The snapshot of a session that already runs has the mode, so a viewer that attaches later knows
  it too, at the end of the snapshot. Over a reattach, the viewer keeps the last answer until the new snapshot ended.
- The viewer then sends each key as a frame of text (`ngterm_core::attach_bridge::{text, keys}`). The attach client gives
  the session the win32-input-mode sequence of the key (`attach_tty/input.rs`). An older viewer drops the message, an
  older origin never sends it, and `ngtermctl live attach` in another terminal has no bridge. All of them keep the legacy
  bytes.
- The rules of the local keys above stay: the keys that keep their legacy bytes, and a release only after a press that
  went as a record.
- A viewer on macOS, Linux or a phone has no Windows key code. The encoder derives the record from the position of the
  key and its text (`PaneConfig::native_win32_keys` is false). Alt (Option on an Apple device, AltGr on an Android
  keyboard) is AltGr in a record only if it made the character of the key: the right Alt with the left Ctrl, as Windows
  reports it. With each other key it is Alt. A key with Super (Command) keeps its legacy bytes, because a record cannot
  carry Super.
- The job of a replica overlay gets the legacy bytes: ssh runs it without the attach client, so nothing reads a frame.

Measured on Windows Server 2025 (10.0.26100) with a pseudoconsole alone, with ssh in a console (a Windows desktop) and
with piped ssh (a Unix desktop or a phone). The three gave the same results, but 240 KB took 41 s through ssh in a console
and 0.5 s through the other two:

| Way | Result |
|---|---|
| A plain record, the client reads VT input | The client gets only the character of the press. After it, the console host holds a bare Esc |
| The client sets mode 9001 on its own console | Records pass, but each other character is a record of 17 bytes or more: a paste of 156 KB is 5.5 million characters |
| The client makes records from console events | Records pass, but the answers of the terminal, the envelopes, the paste marks and `CSI u` keys are lost |
| An APC, a `CSI ?` or a `CSI >` sequence | Passes, unless a read of the console host cuts it |
| Text of noncharacters | Passes complete at each cut, and in a burst of 240 KB |

The console host reads 4096 bytes at a time (2048 behind piped ssh). If a read ends in an escape sequence, it drops the
first part and gives the client the rest as text. So a frame is plain text: a start mark, the tag of the connection, the
kind, the payload and an end mark, all Unicode noncharacters (`U+FDD0` to `U+FDE1`). The tag comes from the nonce of the
bridge, so noncharacters in the user's own text stay text. The client collects a frame that comes in parts, up to the
limit of its kind, and drops a frame that breaks off.

The console host gives a character that no key of its layout types on the release of Alt: an emoji, a symbol, a
noncharacter. A pair of surrogates comes as two such releases. The client on Windows takes the character of each release
of Alt one time (`attach_tty/windows.rs`), so typed text of any viewer comes complete, and so does an Alt+digits entry
at a console. A client of 0.2.18 or older ignores the releases and loses these characters.

The envelopes of the bridge (a paste, a clipboard reply) go to the attach client in one of four forms
(`crates/ngterm-term/src/bridge/framing.rs`). A console host drops each OSC from its input, and it breaks an APC that one
of its reads cuts, also a short one that shares the read with other input. The Kitty replies and the OSC 52 replies are
envelopes too, so the same rules hold for them.

| Form | The viewer sends it |
|---|---|
| Compressed text | A console host is on the way (`PaneConfig::legacy_keys`) and the client said `Message::CompressedInput` |
| Text | A console host is on the way and the client said only `Message::TextInput` |
| APC | No console host is on the way, and the client said `Message::ApcInput` |
| OSC | No console host is on the way, and the client said neither |

- The two text forms are frames of a kind of their own (`text::Payload`). The payload has two private use characters
  (`U+E000` to `U+EFFF`) for three bytes (`crates/ngterm-core/src/attach_bridge/text/body.rs`), up to 48 MiB. In the text
  form these bytes are the JSON of the envelope, which has the data as base64. In the compressed form they are one zlib
  stream with the JSON on one line and the raw data after it (`attach_bridge/compressed.rs`). The stream always goes
  through zlib: a part that does not get smaller goes as it is, and the checksum finds damage. The limit of 48 MiB holds
  for the decompressed size too, and the decompression stops there. The first other input
  ends a frame that never ends. The client then drops what it read of the frame and writes a warning to its log.
- `CompressedInput` follows `TextInput`. If the viewer or the client does not know it, the envelope goes in the text form.
- A viewer on Windows gives a frame to its own console as win32-input-mode presses without a release
  (`CSI ;; Uc ; 1 _`), if that console host asked for mode 9001 and the Windows build is 26100 or newer. ssh.exe gets the
  same characters, but the console host makes one record of each and not two. The bytes that ssh sends are the same.
  The writer of the PTY makes the presses (`ActorHandle::write_characters`), so the input queue counts the characters
  themselves. A console host from before microsoft/terminal#13667 (August 2022) makes `U+7FFF` of each character of a
  frame. No older build than 26100 was measured, so the frame goes there as plain characters.
- `TextInput` is a message of its own, not a part of `KeyRecords`. A client on each OS says it at once after its Hello,
  because the ConPTY of a Windows viewer cuts an APC to a Unix origin too. `KeyRecords` is the state of one session on
  Windows, and it comes only with the snapshot.
- An envelope goes whole or not at all. An older client (0.2.11 to 0.2.18) says no `TextInput`. Behind a console host, the
  viewer then sends an envelope as an APC only up to 2000 bytes, which is about 1 KB of text. It refuses a longer paste
  and says why (`PaneError::OlderOrigin`). It does not send such a paste as plain bytes, because these are not safe: an
  older client on Windows loses the symbols and at times a bracket mark, and ssh takes a `~` at the start of a line. A
  longer clipboard reply becomes an error reply, so the program does not wait for 30 s.
- A client before 0.2.11 reads only the OSC. A viewer on Windows cannot send it, and pastes the plain paste bytes
  (`PaneConfig::bridge_osc_input`).
- Past a console host, a paste always carries its text and goes in as text, also for a program with Kitty paste events
  (mode 5522). The console host of a Windows session drops such an event, and ssh in a console can be too slow for the
  read that follows it.
- The origin gives a clipboard request up 30 s after it. ssh in a console is slow, so a viewer on Windows sends an error
  reply at once if the reply cannot arrive before that (`Framing::in_time`, 2000 console records each second). The limit
  is about 90 KB of clipboard data after the compression, half of it without the presses, and less if the user
  answers the permission question late.

Measured on a CI runner (Windows Server 2025, OpenSSH 9.5p2, debug builds), the middle one of three runs, until the
program has the whole paste:

| 200 KB of | ssh in a console: text form | compressed | compressed, as presses | Piped ssh: text form | compressed |
|---|---|---|---|---|---|
| Source code | 76.9 s | 16.5 s | 8.9 s | 1.6 s | 1.0 s |
| Log lines | 77.1 s | 12.9 s | 7.0 s | 1.6 s | 0.9 s |
| Random base64 | 77.6 s | 45.1 s | 25.5 s | 1.7 s | 1.4 s |
| Random Cyrillic letters | 75.0 s | 24.2 s | 12.7 s | 1.1 s | 0.7 s |

20 KB of source code take 1.0 s through ssh in a console, and took 7.5 s in the text form.

ssh.exe is the limit there. It reads at most 16 console records in one step, and makes a new thread for each step. The
runners pass 2100 to 4700 records each second. These had no effect on the speed: the size of the writes into the console,
a wait after them, and the ssh option `ObscureKeystrokeTiming`. A character outside the basic plane costs two characters.
15 bits in a CJK character would save a fifth, but the user can type these characters, so a frame that never ends could
take typed text. By its source, OpenSSH for Windows 9.8.2 and newer reads many more records in one step.

`crates/ngterm-term/tests/windows_origin` sends keys, typed text, pastes and a clipboard reply on each way that the machine
has. `NGTERM_TEST_SSH` gives the ssh command line to this machine, its words separated by `|`. On a CI runner,
`scripts/ci-windows-sshd.ps1` starts sshd and prints that line. The tests of an older origin run only with `--ignored`:
`NGTERM_TEST_APC_CLIENT` names an `ngterm-session` of a version from 0.2.11 to 0.2.18 for them. CI does not run them.

Live CMD adds an OSC 7 directory report to `PROMPT`, preserving the inherited or profile-defined prompt text.
Replacing `PROMPT` inside CMD replaces that integration too. This reports the directory at each prompt; it does
not add command start/end markers. CMD has no equivalent of Bash/Zsh's command hooks, so complete command
tracking would need a separate mechanism.

Live WSL loads the bundled Ghostty integration into the distribution user's Bash or Zsh. Resource paths are
translated with `wslpath` inside that distribution, without assuming `/mnt/c`, and are passed as separate argv
values. Startup files, custom prompts, `ENV`, `ZDOTDIR`, and history settings remain in effect. Additional local
OSC 7 reports identify Linux directories even when the distribution hostname differs from Windows. The last
reported Linux directory is restored inside WSL when a fresh shell starts; an unavailable restored directory
does not prevent startup. Other Linux shells, or missing/inaccessible integration resources, start normally
without injected markers. No user startup files are edited and no helper is installed in the distribution.

WSL foreground Linux processes are not captured by the Windows process table for replay after the server ends.
Live preserves processes while the server and distribution remain running; it does not survive a Windows reboot
or `wsl --shutdown`. Reopening after a lost server starts a fresh shell, without its old variables or process
memory. Explicit WSL creation commands run through `/bin/sh -lc` in the selected distribution; explicit restart
commands run in a login `/bin/sh -lc` (reading the profile's `PATH`) before entering the integrated shell. A surviving daemon always reattaches to
its original process.

`python conformance/tools/check_windows_shell_profiles.py STAGE --shell cmd` (or `--shell wsl --distribution Ubuntu`)
checks real ConPTY sessions, reported cwd, host reattachment, Ctrl+C, quoted restart commands, and fresh-shell
recovery after stopping only its private server. `python conformance/tools/check_wsl_integration.py GHOSTTY_RESOURCES`
checks Bash command markers, exit codes, startup files, history, prompt preservation and fallback in a WSL PTY;
pass `--shell /bin/zsh` to check Zsh. Both use private test state; neither shuts down a distribution.

Focused checks: `cargo test -p ngterm-core --lib profile`, `cargo test -p ngterm-core --lib live`, and
`cargo test -p ngterm-term --lib profile_tests`. Windows GUI smoke tests belong on CI or a throwaway VM: choose
Git Bash, split/duplicate, change the default to PowerShell, then quit/reopen with Live enabled and verify that the
existing Bash process and directory survive. Repeat with CMD and WSL, checking the session leader PID and a shell
variable across host restarts; in WSL also check the Linux PID and distribution. Include a custom path with spaces.

A portable MSVC/SDK layout can be used without registering it system-wide: put its compiler and SDK tools on the
build process's `PATH`, set `INCLUDE`/`LIB`, and set `ZIG_LIBC` to an absolute Zig libc description file naming its
headers and libraries. Start from the pinned Zig's `zig libc` output so all required fields are present (Zig 0.17
requires `darwin_sdk_dir=`, even when empty on Windows). The Ghostty build forwards the file as both `--libc` for
compilation and `-Dlibc-file` for Wuffs' C translation, so both use the same SDK. Unset or empty `ZIG_LIBC` adds
no extra build arguments. Cargo tracks changes to the variable and the referenced file. No native-library
overrides or stubs are needed.

### WPE WebKit

The GPUI frontend's HTML overlays run WPE WebKit offscreen (WPEPlatform API). Its bindings are generated by gtk-rs
`gir` from the `.gir` files of the pinned package (`WPE_*` and `GIR_*` in `build/pins.env`, WPE WebKit 2.54.1) and
need WPE WebKit 2.54 or newer (`WPE_API_VERSION`) at build time, found through pkg-config (`wpe-webkit-2.0`):

- Arch: the distribution's `wpewebkit` (`sudo pacman -S wpewebkit`). A distribution build has its helper processes'
  path compiled in (`/usr/lib/wpe-webkit-2.0`), so the worker depends on that package; a system `wpe-webkit-2.0` of the
  bound API wins over anything vendored.
- No root, Arch-compatible userland (glibc 2.44+ and the package's libraries): `scripts/fetch-wpe.sh` verifies the
  pinned Arch package (`WPE_ARCH_PACKAGE_*`) and unpacks it into the vendored prefix, which `scripts/pkg-config.sh`
  offers when the system has no WPE WebKit of the bound API. Building and linking need nothing more; running pages
  from that prefix needs the helper path overlaid (`bwrap --ro-overlay /usr/lib` with the prefix's `lib/` on top),
  since nothing relocates it. That overlay is a user namespace with `PR_SET_NO_NEW_PRIVS`, inherited by everything
  started in it (no `sudo` or setuid program, root's files shown as `nobody`'s), so the app never enters it: the
  engine runs in the sibling `ngterm-web` worker under it, driven over a socket by `ngterm-wpe-client`, and the app, its
  terminals, their live sessions and everything they start keep the user's privileges (`cargo test -p ngterm-gpui --test
  privileges`). `ngterm-wpe`'s engine tests (`cargo test -p ngterm-wpe`) run every case through a worker and again in
  process inside the overlay (`ngterm_wpe::launcher::command`). Pick the distribution package whenever you can.
- Ubuntu packages no `wpewebkit` at all (none since 22.04's 2.36, 26.04 included), and 24.04 cannot load the Arch
  package (glibc 2.39): Ubuntu builds the workspace without what links WPE (`WORKSPACE_WITHOUT_WPE` in
  `scripts/lib/native.sh`: the WPE crates and the GPUI frontend) and the GPUI frontend without its HTML overlays
  (`GPUI_WITHOUT_HTML`: `--no-default-features`, the core then refuses every page). The app with its pages (feature
  `html`, the default) needs a WPE WebKit: `run-linux.sh` and `scripts/run-gpui-dev.sh` build it so, and fail
  naming this section where there is none.
- CI: the `wpe` job installs `wpewebkit` from a date-pinned Arch Linux Archive snapshot in a digest-pinned `archlinux`
  container, checks the WPE crates there and that the checked-in bindings equal a regeneration, then the GPUI
  frontend with its HTML overlays (clippy, unit tests, the headless page harness on lavapipe); the `conformance` jobs
  run in the same container.

`ngterm-wpe-client` is the frontend's socket client, with no WebKit link or build dependency. Build
`cargo build -p ngterm-wpe --bin ngterm-web` alongside the frontend; staging keeps the worker beside `ngterm`.
The client pins its image at app startup and verifies its version and recorded commit during the handshake.

Release builds link a relocatable WPE WebKit built from source on Ubuntu 24.04 (`scripts/build-release-wpe.sh`) and
ship none of it. `scripts/package-web-engine.sh` packs that prefix, the GStreamer plugins in
`packaging/linux/gstreamer-plugins.txt`, the GIO modules and their library closure into the runtime archive;
`--print-key` prints the key, which changes with the engine, the packaging scripts, the architecture or a copied
Ubuntu package. The release workflow compiles the runtime's `NGTERM_WEB_ENGINE_URL`, `_SIZE`, `_SHA256` and `_KEY` into
`ngterm-update`. At run time the app picks the source as [Downloads and releases](#downloads-and-releases) describes,
and only the worker's command gets a runtime's library, GIO, GStreamer and injected-bundle paths: the app, its panes
and its session servers never see them.

`ngterm-wpe` is the engine worker over those bindings: WPE WebKit on an engine thread with its own `GMainContext`, a
`WPEDisplay`/`WPEView` subclass rendering on the render node the GPUI side names with the formats it imports, frames
out as dmabufs (SHM as a last-resort fallback), and the WebKit surface the HTML overlay uses: stores, scripts and the
bridge, policies, schemes, the clipboard, `<select>` popups, the context menu's hit test and input methods; in this
process or in a worker (`Host::start_worker` asks for one with the system's package too, as the engine tests do). The
app runs its engine in a worker with either package, whose environment alone its web processes inherit: it names a
least `PulseAudio` request size (`PULSE_PROP`) that keeps a page's Web Audio playing on a Bluetooth sink, and no
terminal sees it.

`WebKit` queues pointer events and keys apart and sends editing commands past both queues, so a key can overtake the
click before it. The engine keeps the user's order (`engine::order`): it holds what follows a click until the page
answered the click, and a click or a paste until the page answered the keys before it. A key with no click before it
goes at once. A page that hangs gets the held input in order when it goes on, a new document gets what still waits, and
the end of the web process drops it. The desktop's text for a paste goes on the engine's clipboard only with that paste,
and a paste waits until the page answered the one before it, so two pastes in a row keep their own texts. This wait is
for each page, but all pages share the clipboard: a paste into another page can replace a text that a busy page did not
read yet. It does not wait for that page, as a page that hangs would then block the pastes of all others.

A paste gets the last copy that the user made before it, and no later one (`engine::copies`). The engine keeps one order
of the copy shortcuts, the copy commands and the pastes of all pages:

- A copy waits until the other pages answered the copies before it, but only until 500 ms after each of them.
- A paste waits for all copies before it, until 1 s after each of them.
- Neither waits for a copy that is older than one that is made.
- If no copy before a paste gives a text, the paste brings the text of the desktop.
- When a page that hangs makes its copy after a newer one, the app gets that copy, and then the newer one again.
- The text of a paste stays on the clipboard of the engine until the page answered the paste. A copy in that time goes to
  the app only.
- Each copy goes to the app, which puts it on the desktop's clipboard and tells the engine (`copy_taken`). A text that
  the app read before that is too old: the engine pastes the copy instead. It pastes the text only.
- The primary selection of a middle click waits for no copy, and no copy replaces it.

The engine does not know when another program copied: its copy can lose to the late copy of a busy page, on the desktop
too. `WebKit` also does not say which page changed the clipboard. The engine takes a change for the copy whose page
answers next, so a busy page with nothing to copy can take the change of a script of another page for its own.

`WebKit` scrolls a page for the wheel on a thread that does not wait for the page's scripts. So a wheel turn with a
button down waits until the page answered the press, as the press would else hit what the scroll put below the pointer. A
turn with no button down goes at once, also on a page that hangs.

The page answers a pointer move with no button down only at the end of a rendering update, or at the next button event.
A key whose click still waits in `WebKit` behind such a move can thus need a rendering update first: usually while the
button is still down, but also after two quick clicks on a slow page. The engine waits at most 1 s for each update, as a
page whose frames nobody takes has none.

The engine tests render headless on this machine's first DRM render node (Mesa; `WPE_TEST_RENDER_NODE` picks another)
and in shared memory, each frame mode on each backend in a child process of its own. The GPUI side
(`ngterm-gpui`'s `html_overlay`) has a headless harness of its own (build `ngterm-web` first, then
`cargo test -p ngterm-gpui --test html_overlay`): the real engine on the GPU GPUI's headless renderer opened, its frames
read back through the external texture element, on lavapipe (SHM) and on a Mesa render node (dmabufs).

Cargo does not notice the provider changing: after installing or removing either, run
`cargo clean -p ngterm-wpe -p ngterm-wpe-sys -p ngterm-wpe-platform-sys -p ngterm-wpe-javascriptcore-sys`.

### Android toolchain

The Android app needs JDK 21, the Android SDK and NDK, the Rust Android targets and cargo-ndk, at the `ANDROID_*` and
`CARGO_NDK_VERSION` pins of `build/pins.env`. `scripts/setup-android.sh` (Linux and macOS) installs them into
`ANDROID_HOME` (else `~/Android/Sdk`): the command-line tools, platform, build-tools, NDK, platform-tools, emulator,
an x86_64 system image with a phone and a tablet AVD, `rustup target add` and `cargo install cargo-ndk`. It
doesn't install JDK 21 or `sshd` (the mobile e2e test), which are system packages: a missing one is reported with the
command that installs it, and the script exits 1. It is idempotent, reports what it did
and could not do, and prints the `JAVA_HOME`, `ANDROID_HOME` and `ANDROID_NDK_HOME` lines to export.

### iOS toolchain

The iOS app needs a Mac with the `IOS_*` and `SWIFTLINT_*` pins of `build/pins.env`: Xcode, the iOS simulator runtime
(Apple Silicon only, no x86_64 slice), the Rust iOS targets and SwiftLint. `scripts/setup-ios.sh` (macOS only) finds
the pinned Xcode and exports it as `DEVELOPER_DIR` (the selected one stays as it was), adds `aarch64-apple-ios` and
`aarch64-apple-ios-sim`, downloads the runtime when it is missing (about 8 GB), creates the `ngterm-phone` and
`ngterm-tablet` simulators on it, installs SwiftLint into the vendor root and checks for the libghostty-vt build's
pinned Zig. It doesn't install Xcode, which needs an Apple ID. It is idempotent, reports what it did and could not do
(exit 1), and prints the `DEVELOPER_DIR` and `PATH` lines to export; `--check` changes nothing and fails when a
piece is missing. Before it looks at the runtime, it waits until no runtime disk image is in a transition (mounting,
verifying, ...): a CI Mac mounts them for minutes after it starts, and until then the runtime and its simulators can
disappear. An image that stays unusable does not stop it. `--simulator <name>`
does the same right before a test run: it creates the simulator again if it is gone, boots it, prints how long the
boot took and prints its UDID (`build-ios.sh`, `ios-sim-runner.sh` and `test-ios-e2e.sh` call it). The simulator boots
without its services that no test uses (widgets, mail, Siri, Health, iCloud: `scripts/lib/ios-quiet-services.txt`),
which can stand a CI Mac still for up to an hour: the script disables them in the simulator's launchd overrides before
the boot, and stops those that run all the same after it. A new test that needs one takes it off that list. Before a boot, it turns off PosterBoard's wallpaper
work in the shut-down simulator: a new simulator renders about 400 MB of wallpaper snapshots in its first minutes, which
took a CI Mac's render server to 5 GB of its 7 GB. PosterBoard skips that work while its `KEYNOTE_MODE` switch is on,
and its first start would delete the switch unless the state it stashes (build, device type, file protections) is there
already, so the script writes all of them into the simulator's preferences. After a boot that it made, it waits until
the Mac's CPUs are idle (`IOS_SIM_IDLE_PERCENT`, default 10, for `IOS_SIM_IDLE_QUIET_SECONDS`, default 15, at most
`IOS_SIM_IDLE_SECONDS`, default 300) before it prints the UDID, so the tests do not start in the boot's own work; it
prints each sample's idle percentage. It skips the wait when `top` gives no idle percentage at the start (not macOS's
top); a later sample that it can't read counts as busy. `scripts/test-setup-ios.sh` tests both on a fake simctl and
top, and `scripts/lint.sh` runs it. The wait for a boot has 15 minutes, after the boot call; the boot time that it prints includes both. A boot that fails or runs out
of time prints the simulators' state and the Mac's load, and the simulator is made again and booted once more. The
simctl calls that prepare or free a simulator (create, boot, delete, shutdown, uninstall, keychain reset, the
keyboard's `defaults` spawn and the services' `launchctl` spawns) have 2 minutes each; the spawn of a test binary in
`ios-sim-runner.sh` has no limit of its own. The header of `setup-ios.sh` has the notes for a Mac reached over ssh (rustup's
`PATH`, a host that can't reach `ziglang.org`).

## Build and run

```sh
cargo build --workspace --release      # without WPE WebKit: "${WORKSPACE_WITHOUT_WPE[@]}" and "${GPUI_WITHOUT_HTML[@]}"
scripts/stage.sh /tmp/ngterm-stage     # bin/{ngterm,ngtermctl,ngterm-session}, share/{ghostty,terminfo,ngterm}
scripts/run-gpui-dev.sh [--release] [--state DIR] [-- NGTERM_ARGS...]   # an isolated dev instance
```

`stage.sh` (into a new or empty directory; `--profile debug` for a debug build) assembles the layout the suite, the
dev script and an install run from.
`run-gpui-dev.sh` (`scripts/lib/dev-instance.sh`; on Windows from Git Bash, [Windows](#windows)) builds and stages
the app into a fresh `/tmp/ngterm-dev-*` root and launches an isolated instance: a unique `NGTERM_APP_ID`, its own
`NGTERM_STATE_DIR` and `NGTERM_CONTROL_SOCKET`, and `NGTERM_*`/`AGTERM_*` inherited from a live terminal
session dropped (all but `NGTERM_LOG`). It prints the `ngtermctl <command> --socket ...` line that drives the instance
and the instance's pid, by which to stop it.

The build uses the installed build's app id, state dir and socket: while an installed ngterm runs, launch a checkout's
build only through `run-gpui-dev.sh`. A plain launch is forwarded to the running instance over the session bus (the
D-Bus name above). One that is not forwarded (no bus between them, or another `NGTERM_APP_ID`) and finds its state
dir owned by a running instance (an exclusive lock on `ngterm.lock` there, held for the owner's life) exits 1 before
it reads or writes the state dir (it only appends its refusal to `ngterm.log` there), with "ngterm: another instance
is already running on <dir>; control it with ngtermctl" on stderr. The control socket's own lock (`<socket>.lock`) stays for instances on different state dirs
that share one socket.

`NGTERM_LOG` sets the log level (`tracing` filter syntax); the log is `ngterm.log` in the state dir. At `trace` too,
the log leaves out ureq's wire dump (`ureq_proto`), which holds the headers of each request unredacted.
Each launch logs its milestones once under the `launch` target (`ngterm_app::launch_trace`): init entry and exit,
the toolkit's launch entry and exit, the control socket's bind and the first window, so the log of a launch that
opened no window shows the stage it never reached.

### The selection clipboard

Selecting text with the mouse copies it to a private selection clipboard, which a middle-click pastes, and leaves the
system clipboard alone; Ctrl+Shift+C (⌘C on macOS) puts the selection on the system clipboard. To have every selection
land on the system clipboard as well, set `copy-on-select = both`; `clipboard` puts it on the system clipboard only,
leaving the selection clipboard (and so a middle-click's paste) as it was, and `false` copies nothing on select. Per OS
(`crates/ngterm-gpui/src/terminal/selection_clipboard.rs`):

- Linux: the selection clipboard is the primary selection (Wayland's primary selection, X11's PRIMARY), which other
  apps share.
- macOS: a private pasteboard named for the app id (`<app id>.selection`), as upstream's is for its bundle id.
- Windows, which has no selection clipboard: an app-wide buffer inside ngterm, so a middle-click pastes the last
  selection made in any of its terminals.

Ghostty's own default is `copy-on-select = primary` on Linux and macOS. On Windows it copies nothing on select, and
ngterm's built-in defaults set `primary` there, for the same behavior on every OS. A program's OSC 52 write to the
primary selection (`p`) goes to the system clipboard on macOS, as upstream's, and to the selection clipboard on Linux
and Windows.

A copy is Ghostty's (`copySelectionToClipboards`; `crates/ngterm-ghostty-vt/src/copy.rs`, whose module doc has the
small differences):

- `copy-on-select`, `right-click-action` and `copy_to_clipboard` without a format make a `mixed` copy: the text, and beside it
  the same text as HTML. Each store above holds both parts. A paste in a terminal, `paste_from_selection` and an OSC 52
  read take the text alone. A selection without text copies nothing.
- A copy by a key or the mouse is on its clipboard before the app takes the next input (`run_urgent` in
  `keyboard.rs`). Thus a paste directly after it gets the copied text, also in a page or another pane.
- The HTML of a long text with many colors takes time to make and is several times as large as the text. Above 1 MiB of
  text, `copy-on-select` copies the text alone. `copy_to_clipboard` and `right-click-action` make the HTML for each
  size. X11 gets the text alone if the HTML is above its limit for one request.
- On X11, a text has the targets `UTF8_STRING`, `text/plain;charset=utf-8`, `text/plain;charset=UTF-8`, `text/plain`,
  `STRING` and `TEXT`. The last two are Latin-1, with `?` for each other character. Each name in `TARGETS` that names
  data gives it (`offers` in `vendor/gpui-pre-linux/src/linux/x11/clipboard.rs`).
- VT text and HTML have the colors of the terminal at the time of the copy. Each palette color is RGB. VT text starts
  with OSC 10 and OSC 11, and HTML has the same two colors as its style, but not in a `mixed` copy.
- `clipboard-codepoint-map` applies to each format of `copy_to_clipboard`, to `right-click-action` and to
  `copy-on-select`. The last entry for a codepoint counts, and an empty value removes all entries.
- The files of `write_screen_file`, `write_scrollback_file` and `write_selection_file` have the same colors, but the map
  does not apply to them. It also does not apply to the control API (`session.text`, `session.copy`), the search, the
  selection that a custom command gets, a copied URL, or a clipboard write of a program.

A program using the Kitty clipboard protocol (OSC 5522) reaches the same clipboards per MIME type: text, HTML, images
and any other type it writes land as themselves (the Wayland/X11 offer, `NSPasteboard` types, Win32 clipboard formats),
and its reads get each requested type the clipboard holds. X11 rejects writes whose representations exceed its
server's single-request payload limit, preserving the current selection; outgoing INCR transfers are not yet
implemented. Under `clipboard-read`/`clipboard-write = ask` its prompt
previews what would be disclosed or written (one page per type on Linux and Windows, the text and first image on
macOS) and offers a grant for the program's password in that terminal; OSC 52's "Don't ask again this session" stays
OSC 52's.

A clipboard prompt takes only the input that the user makes after the prompt is on the screen (`modal/guard.rs` in
`ngterm-gpui`). Until the older input is gone, the keyboard stays where it was. Thus an older key, paste or text goes
there in its order, and an older click does nothing. Then the prompt types an open composition as it is, where it
started, and takes the keyboard. Windows and macOS tell the age of an input by its time stamp. On Linux the prompt takes
input in the turn of the loop after its first frame, when the loop read the input once more.
`crates/ngterm-gpui/tests/prompt_keys.rs` measures keys, pastes, text and clicks in a real window on Windows and macOS.

The Android and iOS apps take a program's reads and writes the same way, per MIME type, on the device's one clipboard:
it keeps text, HTML and images (Android's clip with its image behind the app's content URI, iOS's pasteboard item),
the read's prompt previews what would be disclosed (a page per type on Android, the text and first image on iOS) and
offers the same grant, and a write completes only once the clipboard took it. A clip marked sensitive (Android's
`EXTRA_IS_SENSITIVE`; on iOS, which has no mark of its own, the `org.nspasteboard.ConcealedType` pasteboard type, a
convention the copying app must follow) always asks, for that one read, whatever was allowed before: the rule is the
core's `clipboard_read_consent`. A sensitive copy without the mark reads as an ordinary clip. The user's Deny counts for
the clip that the prompt showed, in that terminal: the apps (`ClipboardReads`) refuse later reads of it there with no
question, until the clipboard holds a new clip or the terminal's connection ends. They know the clip by the system's
sign of a change (the timestamp of Android's clip description, `UIPasteboard.changeCount`), never by its content. Each
app's design system has the details (`mobile/android/DESIGN.md`, `mobile/ios/DESIGN.md`).

The values mean what they mean in Ghostty at `LIBGHOSTTY_VT_REV`, not in the older libghostty upstream links, so one
differs from upstream's: upstream's docs give `copy-on-select = clipboard` for "as well", which there meant both
clipboards and here means the system clipboard only (`both` is the "as well"). Ghostty's compatibility handler takes an
explicit `copy-on-select = true`: it is the selection clipboard on Linux and macOS, as upstream's selection pasteboard,
and the system clipboard only on Windows (`primary` is the selection clipboard there).

### A click that moves the cursor at a prompt

With `cursor-click-to-move = true`, a plain click at a shell prompt moves the shell's cursor to the click, as in Ghostty.
Ghostty's default is `true`. ngterm's built-in defaults set `false`, as upstream's do, so that a double-click on a word of
the command line does not move the cursor.

- The shell must say how its prompt takes a click, in the options of its prompt mark (OSC 133, `A` or `N`).
  `click_events=1` and `click_events=2` get one mouse press, `cl=line`, `m`, `v` and `w` get arrow keys.
- libghostty-vt keeps this state, but its C API does not give it. `PromptTracker`
  (`crates/ngterm-ghostty-vt/src/scan/prompt.rs`) reads it from the bytes that the terminal gets.
  `crates/ngterm-term/src/prompt_click.rs` makes the keys.
- A click that gives the terminal the keyboard, or that activates the window, does not move the cursor. The next click
  does.
- A session snapshot does not have the state. After an attach to a live session, a click does nothing until the shell
  writes its next prompt.

### The terminal's text for screen readers

While assistive technology reads the window, the accessibility node of each shown pane that takes input holds the text
on screen: one line for each row, the caret and the selection. `AccessibleText` (`ngterm-term`) makes the text of a
frame as Ghostty's `src/a11y/text.zig` does, and `crates/ngterm-gpui/src/terminal/accessible.rs` makes AccessKit's text
runs from it. Concealed text (SGR 8) and the placeholder cells of a Kitty image give spaces there. With no reader, the
app builds no text. A dashboard cell, a HUD and a pane below the lead cover have no text here.

## Live sessions

Under the restore mode `live` (Settings, or `ngtermctl restore mode`) each main and split pane runs its program in a
live session that outlives the app, held by the session server `ngterm-session` (`crates/ngterm-session`, taken from
[herdr](https://github.com/herdrdev/herdr)'s background session server at `HERDR_REV` in `build/pins.env`). Plain
panes keep a PTY of their own, and an instance with live sessions off starts no server.

- One server per instance. Its namespace is a directory named by the FNV-1a 64 hash of the state dir's resolved path:
  `/tmp/ngterm-live-<hash>` on Linux and macOS, created owner-only, holding the server's socket (`server.sock`) and
  the lock (`server.lock`) the server holds while it listens; `%LOCALAPPDATA%\ngterm\live\<hash>` on Windows, whose
  server listens on a named pipe named after that directory, owner-only and closed to remote clients, and a client
  refuses a pipe whose server runs as another user. A private state dir gives a private namespace, and with it a
  private server.
- The PTY of a session has the pixels of its cells (`TIOCGWINSZ`), but ConPTY has none. They and the answer to
  `CSI 14 t` use one cell size, in device pixels as in Ghostty: the last one that an owner of the replies gave. The pixels
  are zero until a client gives a cell size, also after an update from an older server that does not send it. A new font
  size is one message with the grid and the cell size, thus one `SIGWINCH` and one report to a program with mode 2048.
  It is two from an older client, and from `ngterm-session attach` in a terminal that gives no window pixels, which must
  ask for the cell size.
- Started on demand: the first attach that finds no server (a live pane's, or `ngterm-session attach`'s) runs
  `ngterm-session server <namespace>` detached from itself and waits for it to answer; clients that race to start one
  end up on the same server. Detached per OS: a session of its own on Linux; on macOS also made responsible for
  itself, so it and its sessions keep their own privacy permissions rather than the app's; on Windows a detached
  process outside every job of the launcher's, run from a private copy of the binary in the namespace directory, so
  a new build can be staged over the running one.
- macOS 27 and later: the client starts the server as a one-shot launchd job of the user's GUI domain
  (`server <namespace> --launchd-job <label>`, `server::spawn::job`), which gives the server and its sessions a
  coalition of their own. A program in a session that is switched off in Allow in the Background is then force-quit
  alone; in the app's coalition, its force-quit closed the sessions with it (upstream's #985). The job ends with
  the GUI login. A job that fails to load falls back to the spawn; one whose `launchctl` times out starts nothing
  more. The server removes its job when it stops, and refuses a label of another namespace. A server killed with
  SIGKILL cannot remove its job, so the job stays loaded with no process; the next server of the namespace removes
  such jobs when it holds the endpoint. That server lists only the jobs of its own launchd domain, so one started
  outside the GUI login (over ssh) does not remove those of the GUI domain.
- Stopped by itself: never while a session lives, and a few seconds after it holds no session and no client.
  Sessions end with their programs, or through `ngtermctl live kill` and `live reset`.
- What the end of a session ends (`Pane::kill` in `crates/ngterm-session/src/server/pane.rs`), as upstream: on macOS and
  Linux the process group of the shell gets SIGHUP. A forced end (a close, `session restart`, `live kill`, `live reset`)
  sends that group SIGKILL after a grace of 250 ms. `live prune` and `ngterm-session kill` without `--force` do not: a
  shell that ignores the hangup survives them, and they report it as not killed. The foreground job of the terminal gets
  SIGHUP only, and SIGCONT after the shell ended if it is stopped. Thus a foreground program that ignores the hangup
  survives a close. `session restart` replaces the program, so it waits one second and ends what is left of that job
  with SIGKILL before the new shell starts (`ngterm-core`'s `restart_live`), also what a member started after the
  hangup in the same process group. It then waits up to 5 s for the end of the job, because the kernel first frees the
  memory of a killed program (upstream waits 0.5 s). Background, `nohup` and `disown`ed jobs in groups of their own
  get no signal. A shell that hangs up its own jobs at its exit, as interactive bash, zsh and fish do, still does so.
  A job that holds the PTY delays the end for a short time only: for the grace of a forced end, or for up to one
  second after the exit of the shell if the end is not forced or the exit was not seen in the grace. Then the server
  closes its side of the PTY. On Windows the job object of the pane ends every program in it. A pane with no live
  session does the same, but with no SIGKILL: it sends the hangup and closes its PTY.
- The main loop does not wait for that end: the kill of a closed pane has a thread of its own (`ngterm-core`'s
  `commands::live::endings`). The answer of a control request waits for the kills that the request started, and
  then up to one second for the foreground programs of the closed panes, which a kill only hangs up. If these
  programs cannot be read, the answer waits for the full second. Thus a script can use the port of a closed server
  after the answer. Only a program that ignores the hangup, or needs longer to end, can still hold its port. Other
  requests get their answers in that time. A close from the UI, and the end of an undo time, wait for nothing. While
  the kill runs, no listing shows the pane. A quit waits for it and for each answer that waits, and a pane that starts
  again under the same name waits for the kill.
- A session server that does not answer (a stopped process, a host that hangs) loses no end that the app decided. The
  kill thread lists the sessions first. If that listing gets no answer in 3 s, no kill goes out, the command answers as
  usual, and the app records the end as owed. The thread keeps one listing open, which the server answers when it goes
  on. Then the main loop decides, and a thread makes the kill as for each close, but no answer waits for it. The session
  stays if it is in use again: a pane has it, for example after a reopen, it is newer than the close, or a client is
  still attached after one second. It also stays if the file of a window cannot be read, because that window can have
  the pane. A pane that opens again in the stall takes its end back. A kill that the server answers with a failure gets
  one more try. The kills of the launch reap and of the scratches of a previous run follow the same rule. As in the
  reap, a launch with live sessions off ends a session although a pane has its name. The record is only in memory: a
  quit does not wait for a server that does not answer, and the next launch treats the session as each other orphan. It
  ends the session, or keeps it if a Recent Closed entry can open it again. `live prune` and `live kill` with no answer
  decide nothing and report an error.
  Upstream logs a kill that got no answer and leaves the session to the reap of the next launch.
- The app's live panes attach in process through the server's client library: the session's snapshot, then its raw
  output, into the pane's own libghostty-vt terminal. `ngterm-session attach` is the attach contract's terminal
  client (the `NGTERM_LIVE_*` variables), which the remote path and a terminal outside the app run;
  `ngtermctl clipboard set` writes through `ngterm-session print`. `ngterm-session --help` lists the rest (`list`,
  `kill`, `screen`, `type`, `version`).
- A live session keeps its last 10,000 lines of history, or 50 MB of them when that is less (`SCROLLBACK_LIMITS` in
  `crates/ngterm-session/src/server/pane.rs`), so an attach, a relaunch, an update and a resync (the new snapshot of a
  pane that fell behind the output) bring that much back. The number of lines is zmx's. The 50 MB, Ghostty's default,
  bound the time and the size of a snapshot when each cell has a style of its own. The server prunes in blocks, so some
  hundred lines can be missing. `scrollback-limit` does not reach the server: it limits only what the app's pane shows,
  which can be more than 10,000 lines until the next attach or resync.
- A snapshot writes the lines of the history and of the screen with their soft wraps joined, so a client wraps them again
  at each new width, also a line that is partly above the screen. The server examines the result: rows that would not
  come back as the session has them are written as laid out and keep their breaks. Examples are a wrapped line whose end
  was erased, and a background that would fill the row after a wrap. In the history that is the one line, on the screen
  all of its rows. A client that follows another one keeps its own grid. It gets each row of the history, but a line that
  is partly above the screen has a break there. So has such a line for each client, if an emoji in it has another width
  with grapheme clusters (mode 2027), which the app has on and the server has off. zmx writes each row of the
  history with a break. A client of an older version shows the wraps too, because its own terminal makes them.
- The images of a session come back at an attach. An image here is one of the Kitty graphics protocol that the server
  holds (64 MiB for each screen). The snapshot has each of them as a transparent image of the same size, with the same
  ids and placements, at its cells. The client's terminal thus moves, clips and deletes it as the output says. The
  pixels follow after the text, in parts (`crates/ngterm-session/src/server/pane/images.rs`):
  - A client asks for them in its hello: `attach.images.v1` on the server's machine, `attach.images.remote.v1` behind a
    link. A pane whose `image-storage-limit` is 0 does not ask. All other clients, and each older client or server, have
    the text only, as before.
  - A viewer of another machine asks through `NGTERM_ATTACH_IMAGES=1` in the launch of `attach-bridge`. An agterm origin
    and a Windows origin do not get this variable.
  - The next part goes only when the client's terminal has taken the last one and no output waits. Thus the text, new
    output and a key never wait for more than one part. The server adapts the size of a part to the time that the last
    one took.
  - The images on the visible rows come first, the newest first, then those of the history. A client behind a link gets at
    most 16 MiB for one attach. An image that does not fit is deleted on the client.
  - Each part draws over an image that is there. If the program deleted the image, the part does nothing, so no image
    comes back. If the program changed the pixels, the server reads them again.
  - Some images are left out, because their cells or their data are not certain: all of them for a client that has
    another grid than the session, one in the history whose row is the rest of a wrapped line, one placed relative to
    another image, and one with no placement. Also left out are the last images in the order, when the transparent ones
    (4 bytes for each pixel) would pass 64 MiB for a screen. The pixels of the shell's screen come when the full-screen
    program ends. An animation comes as the frame that shows.
  - When the program is in the middle of an image that it sends in parts, the attach waits for the end of that image, at
    most half a second. After that, the client gets only the last parts. Its terminal has a stand-in for the first ones,
    so it takes each later command as the terminal of the session does. When the last part comes, the client gets the
    image at once: transparent, with the keys that the program placed it with. Thus the rows below it are right. The
    pixels follow as above. The attach does not wait for an image that never ends. An image that the program sends again
    under the same id stays until the last part comes, as in the session.
- A snapshot under a full-screen program holds the screen of the shell too, with its scrollback, so the end of the
  program shows it on each client. The server writes that screen first, in synchronized output (DECSET 2026). A terminal
  that knows this mode paints only the program. The pane ends such a hold after one second, or when its grid changes.
  Thus the screen of the shell can show briefly on a link that needs longer for the snapshot, or if the pane is resized
  while the snapshot arrives. Upstream sends the screen of the program alone.
- The shape of the cursor and its blink come back too, when the program set them (DECSCUSR, `CSI ?12l`). If it set none,
  each client shows the `cursor-style` of its own user. The server has no config of its viewers, so the default cursor
  of its terminals is a hollow block that blinks, which no program can ask for. A snapshot writes each other shape as
  the choice of the program. A program that asks for the shape (DECRQSS) and has set none gets a block with the
  blink of the reply owner's user. The block blinks if that user set none.
- A user who sets `cursor-style-blink` keeps that blink when a program changes DEC mode 12 (`CSI ?12h`, `CSI ?12l`), as
  in Ghostty, and the program reads it back (DECRQM). DECSCUSR still has its own blink. So the two choices of a program
  stay apart (`ProgramBlink` of `ngterm-ghostty-vt`), and a snapshot carries both. Each client tells the server its
  value (`AttachClientMessage::CursorBlink`, to a server that lists `attach.cursor-blink.v1`), and the server answers a
  program with the value of the reply owner. The attach client of a remote viewer finds the value of that viewer's
  terminal with a probe of mode 12. It asks again when the viewer applies a config, if the viewer then reports its
  colour scheme (mode 2031).
- A clear of the screen (`clear_screen`) in a pane of a live session is done by the session server: it clears its own
  terminal and puts a repaint of the rows that stay into the output of the session. Thus each window and each viewer
  clears at the same point of the output, whatever its grid, and no cleared row comes back at a reattach. A pane asks a
  server that lists `clear.screen.v1`, and a desktop viewer asks an origin that says so in the attach bridge
  (`Message::ClearsScreen`). With an older server or origin, the pane clears only its own screen, as upstream does.
- A reset of the terminal (`reset`) goes the same way, in the same message. The server resets its own terminal as Ghostty
  does (`fullReset`) and puts a RIS into the output, which does the same in each client. It does not wait for the end of a
  sequence: after the RIS it sends the start of that sequence again. Only a sequence longer than 65 MiB, whose start the
  server does not keep, delays the reset until its end. The program reads nothing for a reset, so a shell
  shows its prompt again only after the next key, and a full-screen program must paint again itself (often Ctrl+L). The
  row in the sidebar keeps its title and its directory. A progress report ends.
- The server keeps the last title and the last directory that the program reported. A reset, also a RIS from the program,
  empties both in the terminal, so the server puts them back there. Thus a later attach, a relaunch, a new viewer and
  the update handoff give them too. The reset itself reports no title.
- The update handoff: a launch that finds a server of another build than the staged one asks it to hand every
  session over to the staged binary. A build's id is the one in `share/ngterm/session-BUILD`, which `scripts/stage.sh`
  writes for the binary's size and modification time. Without that file it is the id the binary was built with: its
  version, protocol and recorded commit (`ngterm_session::build_id::built`). The release packages and installers
  carry no such file, because an install keeps no modification time to the nanosecond. Thus a release's id comes
  from its build, and an update from any earlier release hands the sessions over. The programs keep running
  with their terminals: the PTYs pass to the new server (descriptors on Linux and macOS; on Windows the ConPTY handles,
  only on the Windows builds the handoff was proven on). A session with a full-screen program crosses with its two
  screens. A failed handoff rolls back, the sessions stay with the old server, and the app offers the Live sessions
  reset. When that server holds no session, as after the reset, the next start retires it, so the panes start on a
  server of the new build.
- A new try of a failed handoff: the server remembers the failure for its lifetime and answers each later request for
  that build with it. Thus the panes that ask disconnect nobody. When the app starts and no session has a client, it
  asks one more time (`Client::update`), because the cause can be gone. The request names the build with a mark of its
  own, so a server of any release runs it. A replacement that does not start, or that is of another build, fails the
  handoff before a client is disconnected. If the replacement ends before it connects, the handoff fails at once. A
  server up to v0.2.18 waits 30 seconds then.
- A refused attach: a server of another protocol that keeps its sessions refuses the panes of the new build. Their
  programs run on, so the rows stay. Each pane shows the reason, takes no input, and tries again (after 2 s, then at
  longer intervals up to 30 s) until it attaches. The same applies to a server that does not answer, and to one that
  cannot start. A pane ends only when its session is gone, its server is gone after the pane was attached, or its
  program cannot start. The app lists and ends the sessions of a server back to protocol 5 (`LIST_AND_KILL_SINCE`), so
  `live list`, `live prune`, the launch reap and the reset work on them. The listing marks every session of a server
  that answers at an older protocol as outdated (`LiveSessionRecord::outdated_server`). Thus the reset ends each
  session that such a server refuses, also when the session was made in the second of the new build's first launch
  (the build record holds whole seconds), and also when no build is expected (a staged id written for another binary)
  and there is no cutoff. A server of another build at this protocol takes the panes, and new sessions
  while it still holds one, so only the build record dates its sessions: a mark there would offer the reset again for
  the new ones.
- Broken settings and the reap: when `settings.json` exists but cannot be read or decoded, or names an unknown restore
  mode, the launch opens fresh shells, ends no live session and logs the reason. The next Live launch attaches them
  again. A settings change keeps the mode unknown: it writes the unknown name back, or `unknown` for a file that gave
  none. Only a choice of a restore mode ends that state. If the file could not be read or decoded, a settings change
  replaces its other settings with the defaults.
- Recent Closed and the reap: a close ends the live sessions of its row. If one still runs, its program outlived the
  row (a kill that failed, a row that an earlier update lost). The launch reap and `live prune` keep it while a Recent
  Closed entry can reopen it, and end it after the entry goes. If the list cannot be read, they end nothing. The reset
  ends the outdated ones too and its dialog says so, because one of them alone keeps an old session server up. Upstream
  has no such claim: there each session is a process of its own, which no update can refuse.
- An earlier login (macOS): a forced logout ends the app but can leave its detached server, whose new sessions then
  fail in the dead login (upstream's #971). Each welcome carries the audit session id of the GUI login the server
  runs in; a client of another GUI login asks a server that holds no session to retire, and starts its own. A process
  outside a GUI login (an ssh login) reports none, so an attach over ssh never retires the app's server. A server that
  still holds sessions stays until they end: the tree reports their panes `liveHostStale`, and the Live sessions reset
  ends them as `staleHost`. When the earlier server then holds no other session, the next start retires it and the
  panes reopen under the current login; until then, new panes join it. Linux and Windows have no such failure, and
  report no login.
- Versions: a connection opens with a JSON control frame whose operations are stable (a new field is optional, unknown
  ones are ignored), then speaks postcard messages of one protocol version (`PROTOCOL_VERSION` in
  `crates/ngterm-session/src/protocol.rs`, which lists each bump: 5 since the Kitty clipboard's lazy attach paste
  bridge). A bump that changes the list or the kill request raises `LIST_AND_KILL_SINCE` too. API and attach
  connections need the exact version and refuse any other with `protocol_mismatch`, so a viewer or `ngterm-session
  attach` of another build upgrades to the server's; a control connection is taken at any version, which is how a new
  build asks an older server for the handoff.
- Terminals across a pin change: the handoff sends libghostty-vt's binary snapshot when the new server reads the pin of
  the old one (`READS` in `crates/ngterm-session/src/server/handoff/mod.rs`), else the formatter's VT replay. The replay
  has the two screens with their wraps, the modes, and the cursor with its shape. It does not have the images or a
  cursor that the program saved with `ESC 7`. The snapshot format has no guarantee across pins. For each other pin in `READS`, a
  snapshot from a server of that pin is in `crates/ngterm-session/testdata/handoff`, and a test reads it.
- An update from v0.2.4 to v0.2.18: the code of these servers cannot change. They send a binary snapshot only to a
  server that reports their own pin, and they refuse the replay of a full-screen program. All of them have one pin, and
  this build reads their snapshots. Thus a new server reports that pin to them (`RELEASED_PIN`), and all sessions cross.
  When a pin bump makes that snapshot unreadable, remove the pin from `READS` and report `PIN`, in
  `scripts/release-artifacts.py session-facts` too.
- Across the rename: a server from before the build took the name ngterm runs as `agterm-session`, its sessions named
  `agterm-<id>`; the handoff to `ngterm-session` renames them `ngterm-<id>`, so the panes find them. Their programs
  keep the environment they started with (`AGTERM_*`), and the shells among them keep reporting agent status
  through the old wrappers a reinstall leaves in place. A one-time migration
  (`ngterm_core::live::LEGACY_NAME_PREFIX`).

### A server without a display

File ▸ Attach Remote attaches the live sessions of another machine running ngterm. On a machine with no display (a
server reached over ssh) that is `ngterm-headless` (`crates/ngterm-headless`), staged beside `ngtermctl` and
`ngterm-session`: the core, the control socket and the session server of the app, with no window and no GPUI, Wayland
or Vulkan. It runs every session pane of its state dir in a live session (restore mode `live` whatever the settings
hold, which keep the user's own mode for an app on the same state dir; it refuses to start where the live probe
rejects the host), each in a terminal nobody draws, so every session is attachable. `ngtermctl` drives it as it drives the app; the agents' hooks and the skill work in its panes.
It also serves its catalog to remote windows: `catalog.subscribe` streams every workspace, session and live pane, and a
structural command sent with `--op-id` runs once and answers a receipt that `ngtermctl catalog op` reads back. The
catalog's id (`catalog-id`) and the receipts (`catalog-operations.json`) live in the state dir; a start refuses a
`catalog-id` that is not a UUID rather than give its viewers another catalog. Upstream keeps the receipts in the
window snapshot, so one write lands both; here a receipt is written only after the windows it vouches for, and a
failed window write keeps it unsaved, as a failed receipt write does. Upstream answers a repeat or a `catalog.op` of
an id whose command still runs with the in-flight `applied` marker; here the id has no receipt until its command
answers, so both get "operation ID is still running" instead. A command that is dropped before it answers (a
panicked handler, a step that was never resumed) leaves its id `unknown`, written before the next window write;
the quit save does the same for a command that still waits.
A pending close (`session.close --undoable`, or a `--targets` batch of two or more, while close-grace undo is on)
is journaled in `pending-closes.json` in the
state dir for its grace; a start finishes the closes a crash left there, and refuses to start when that file does not
read (it is left untouched) or when the windows or the emptied journal cannot be written. While a window's last write
failed the journal is not rewritten, so a new close is final at once, and a `session.undo` or `recent.open` whose
windows or journal cannot be written answers "the change is open here but was not saved; Recent Closed keeps the
sessions".
Its page sessions (`session.page`, `session.companion.page`, made with no web view there) are the catalog's page rows,
sent only to a viewer whose hello asks for them: a remote window on a machine with web views shows each one through a
view it claims with `page-attach`, over the window's shared ssh connections, and claims again when the view's channel
ends. A page on the server's own loopback is refused as a page row, since no viewer would reach it.

```sh
# on the server: the staged layout (scripts/stage.sh), ngtermctl on PATH (~/.local/bin or /usr/local/bin)
ngterm-headless --detach [--grid 120x40]   # one per state dir, as the app; returns once the process is started (the
# server takes a few seconds to answer, and its own failures go to its log); installs or
# updates the agent skill and status hooks first (--skip-agent-setup leaves them alone)
# SIGTERM, SIGINT or SIGHUP saves and ends it (on Windows the console's Ctrl+C, Ctrl+Break or close); SIGINT or SIGHUP
# ignored at its start stays ignored, so under nohup it outlives the ssh session that started it. --detach starts it
# outside the session and job that ran it (a Windows ssh session takes every other process it started down with it);
# a detached server on Windows has no console to get Ctrl events, so `taskkill` ends it, without the quit save
ngtermctl session new --name build      # sessions to attach; they outlive ngterm-headless, the next start re-attaches
# on the desktop: the server in remotes.conf (one `destination [label]` per line), key-based ssh to it, then
# File ▸ Attach Remote (Attach All takes every session not attached here yet, New Session creates one there), or
ngtermctl live tree SERVER && ngtermctl live attach SERVER SESSION-ID
```

A remote window (upstream's #949, `crates/ngterm-core/src/remote/catalog`, `crates/ngterm-gpui/src/remote`) shows
such a server's catalog on a desktop: File ▸ Open Remote Window… (`open_remote_window`, no default chord) or `ngtermctl
window remote open HOST`, which answers the window that already shows that host. The window asks the server's
`version` first and refuses for good an app that cannot serve a remote window; a desktop ngterm in Live sessions mode
serves one of its windows, chosen with `--origin-window W` or the menu's picker. Other failures retry after 1,
2, 5, 10 and 30 s, with the connection strip (`remote-connection`) over the terminal area. Its rows keep the server's
ids and mirror the catalog; status, HUD, asks, pickers and pages draw on the desktop over the rows' presentation
streams, and the window's ssh channels share pooled connections. A row action is sent to the server with an operation
id; a reply that is lost counts as an action with an unknown outcome in the strip (`remote-unknown`) until its
Dismiss. Closing rows asks Detach (default), Terminate or Cancel: `session detach|reattach` and `workspace
detach|reattach` hide rows on this machine only, and File ▸ Detached Sessions… shows them again. A session whose live
session is lost stays as an ended row ("Ended on HOST"); the server's scratch runs as a live session of its own. A
remote window writes no window snapshot: the window index keeps its host and catalog id, and its view state goes to
`remote/<id>.view.json` in the state dir. `tree` and `window.list` give its `remote` node (host, catalog id, state,
reason). The desktop's Attach Remote stays beside it, and a remote window's rows are never saved as attached rows. A
remote window onto an agterm-server or an agterm app takes an `agterm:HOST` pin ([An agterm origin](#an-agterm-origin)).

`ngtermctl server install [-p port] [-i identity] [-J jump] [-F config] [--from FILE] HOST` (`crates/ngterm-ctl/src/server.rs`,
upstream's `ServerCommands.swift`) installs or upgrades the server on a Linux host from a desktop of any OS: three ssh
connections, run as `terminfo install` runs its one (in the terminal's foreground group, a prompt answered there).
It reads this build's release version (an install its packaging marked, or an AppImage, which carries no marker; a
development build has none, refused), asks the host's `uname -m`, takes that release's Linux archive (`ngterm-VERSION-linux-ARCH.tar.gz`, downloaded, or
`--from`, through a private snapshot) and refuses it unless its sha256 is the one the release's `SHA256SUMS` names,
verified with the build's release key as an update verifies it (`ngterm-update`'s `release_asset.rs`), before any
byte goes to the host. The host unpacks it beside `~/.local/lib/ngterm` and swaps it in by rename (a running server
keeps its open binaries), then runs the archive's `usr/share/ngterm/server-install.sh` (`scripts/server-host-install.sh`,
placed by `scripts/package-release.sh`): links in `~/.local/bin`, the `ngterm-headless` systemd user unit written only
when absent (`KillMode=process`, so a stop or restart leaves the session server and every session running), lingering
(a refusal stops before anything starts, printing the administrator's command), start or restart, the running
server's answer to `ngtermctl version` in its own environment (then the unit must still be active with the same main
process: another server on the socket answers too), and `ngterm-headless --install-agent-hooks` in a login
shell. Exit 0, 3 with the hooks incomplete, 1 for any failure. Upstream seals the checksums into its app bundle at
release time; here the signed `SHA256SUMS` already binds each asset to its release, so the release workflow builds as
before. macOS and Windows hosts keep the manual install above: neither has a systemd user manager to keep the server
running after logout, and launchd and Task Scheduler need their own installers (left open).

Agent status indicators need the hooks installed on the machine running the agents; installing them on the viewer
alone does not install them on the server. So each start of a staged `ngterm-headless` (a package, a release archive,
`scripts/stage.sh`) runs the desktop's Help installers before any pane's shell starts: the agent skill into each coding
agent's skills directory and the agent-status hooks with every agent's and shell's wiring, installing them the first
time and bringing them up to this build's bundle after an upgrade. Both preserve user settings and leave a
same-named skill or plugin the user wrote alone; the results, and any config they could not safely merge, go to the
log (`ngterm.log` in the state dir). `--skip-agent-setup` starts without touching the configs (a relaunch for a Live
sessions reset keeps it and `--opencode-version`), and a build run straight from cargo's target directory never runs
them, so a dev run leaves the real home's hooks on the installed `ngtermctl`. `--install-agent-hooks` runs the same two installers
and exits without starting or contacting an instance, printing their results, so it also works while the service is
running. If OpenCode's version cannot be detected, its hooks are skipped; pass `--opencode-version v1` or `v2` (to a
start or to `--install-agent-hooks`) to choose it explicitly. After installation, start a new agent process; shells
that were already running need to source `~/.config/ngterm/agent-status/shell/integration.sh` (fish:
`source ~/.config/ngterm/agent-status/shell/integration.fish`) or start a new shell to load the shell integration.

The attached row is as one from a desktop instance: each pane an ssh into its live session (the viewer claims the pty
size), the status, context, split, HUD and notifications streamed over `ngtermctl live present`, asks, program
overlays and pages shown on the viewer. What would be drawn on the server (banners, sounds) has no display there:
banners go to its log. An ask, a pick or a program overlay opened while no viewer presents its session waits, listed
in the session's `interactions` in `live tree`, until the next viewer takes the session. Commands that drive a window,
a `--wait`, and a GUI ask or pick with no session are refused by name. A session closes when its program ends, as in
the app.
It builds and runs on macOS and Windows too. On a Unix origin a viewer's remote commands go through `/bin/sh -c`.
A Windows origin (Windows' OpenSSH server, whichever of `cmd.exe` and PowerShell it runs) has neither `/bin/sh` nor one
quoting both shells read, so there each is `ngtermctl origin-run WORD`, with what to run base64-encoded in the word,
carried out by the origin's `ngtermctl` (`crates/ngterm-core/src/remote/origin.rs`). A viewer tells the two apart once
per host: a `live tree` in the POSIX form refused by a Windows shell, then a shell-neutral probe; the endpoint's paths
say the same to an attach. `ngtermctl` must be on the PATH of that account's ssh logins: the MSI adds it, and a staged
`ngterm-headless` adds its own folder to the user's PATH (not with a private `NGTERM_STATE_DIR`). A full-screen program
reaches a viewer through the origin's ConPTY, which re-renders what it draws, as on any ssh login there. The keys go
through that ConPTY too, as key records in frames of text (`PaneConfig::win32_input`), and so do the pastes and the
clipboard replies.

### An agterm origin

A viewer attaches the live sessions of a Mac running upstream agterm too (`crates/ngterm-core/src/remote/peer.rs`). That
Mac speaks the protocol this remote layer was ported from under its own names, so the viewer forms each remote command
for the app that answers: `agtermctl zmx tree|present|list`, `agtermctl session …`, and for each pane that Mac's bundled
zmx under zmx's attach and lead variables, its role reports read under zmx's title prefix. Nothing of agterm runs on the
viewer: a Unix desktop's pane runs ssh from its `/bin/sh` script, a Windows desktop's through `ngtermctl viewer-run`, the
mobile core over its own ssh channels, and each only sends that Mac the command strings.

- Which app: a listing asks each app installed on the far side, its `ngtermctl live tree` and its
  `agtermctl zmx tree` under a marker line, in one ssh call. The viewer stamps the answer on the endpoint
  (`endpoint.peer`, in `live tree HOST --json` too). A Mac that runs both answers with both: ngterm's sessions, and
  agterm's beside them with their own endpoint (`beside` in `live tree HOST --json`), so the picker, Attach All,
  `live attach HOST ID` and the mobile core's listing offer the sessions of both, each attached, streamed and ended
  through the app that listed it. An app that fails or stalls beside one that answers is left out and named
  (`skipped` in `live tree HOST --json`, a last line in its text form): its sessions are not listed, and nothing says
  they ended, so the mobile core keeps them as last listed. A row keeps the app its endpoint names: its later lines, the
  listings its own flows wait on (split, companion, New/Duplicate Session) and its relaunch go to that app only, so an
  app that starts or stops on that Mac later moves none of them, and a saved row records its app (`peer` in
  `remoteSessions`) for a relaunch listing pinned to it. A line for no row (New Session from the picker) follows what
  the host's last listing found, ngterm on a Mac that runs both. A destination may pin the app, `agterm:HOST` or `ngterm:HOST` (`remotes.conf`,
  `live tree`, `live attach`); the pin stays in the row's host, and ssh gets only `HOST`. The mobile core lists a fresh
  connection's machine before its first control line, so that line is never guessed at the app. A listing a host's
  sessions are shown from (the picker, `live tree HOST`, the mobile core's sessions screen; not the listings flows read
  or wait on) asks an agterm that lists no session, read-only, `agtermctl restore mode --json`
  (`crates/ngterm-core/src/remote/not_live.rs`): a second ssh call on desktop, the same connection on mobile. Its answer
  goes on that app's part as `restore` in `live tree HOST --json`; outside Live sessions mode the text form, the picker
  and the phone apps add a line saying why nothing is listed and what to change on that Mac.
- A remote window reaches an agterm-server or the agterm app only through the pin (`window.remote.open agterm:HOST`,
  `crates/ngterm-core/src/remote/catalog/`): its `version` probe, catalog stream, row actions and the commands of its
  pages run `agtermctl`, every endpoint of its catalog is stamped `agterm`, so each pane attaches through its zmx and
  each row's stream reaches `agtermctl zmx present`. `--origin-window` names the window of an app with more than one; an
  app that serves none (before v0.43.0) is refused in upstream's own words. Toward an agterm origin a viewer that shows
  pages also lists `page.forward`, agterm's name for the loopback forward, and shows a `forwarded` page through
  `remote/page_tunnel.rs`.
- A page of an agterm origin gets the names that agterm gives its pages, and no ngterm name: `window.agterm.request`
  with `--js`, the `data-agterm` attributes without it, the `agterm:files` event with `--accept-files`, and the theme
  variables `--agterm-*`, also after a change of the theme. The peer that serves the page decides (`HtmlOverlay.app` in
  `crates/ngterm-core/src/html/`), never the text of the page, in an attached row, in a remote window and in the phone
  apps. A local page and a page of an ngterm origin have only ngterm's names. The scripts have one source for the two
  sets (`html/bridge.rs`, `html/theme.rs`), and the rules on what a page can send are the same. A page on a phone gets
  no files, thus no such event. A Markdown or text page of an agterm origin keeps the variables `--ngterm-*`, because
  this machine builds it from ngterm's own templates (`resources/markdown`). As in agterm, the answer to
  `session.overlay.submit` does not reach a page of an origin: the origin closes the channel of the page first, and the
  request ends with `page channel closed`.
- ssh's `ConnectTimeout` (`crates/ngterm-core/src/remote/connect_timeout.rs`): 10 s, or what `remotes.conf` sets, which
  upstream's file has not: `connect-timeout = SECONDS` for every machine, `connect-timeout DESTINATION = SECONDS` for one
  (keyed by the ssh destination, past a pin). A line that starts with the word `connect-timeout` is the setting, with or
  without blanks around `=`; every other line is a remote, as upstream reads it. A bad value or a setting line without
  `=` is a diagnostic of the file (its banner and a warning in the log), and the line is skipped, so the value stays
  10 s or the file-wide one. Each read of the file replaces the process-wide table every ssh line reads, and the GPUI
  frontend and `ngterm-headless` both watch the file (`ngterm-app`'s `remotes_watcher`), so an edit reaches the next
  ssh call. A deadline around an ssh call is the
  connect timeout plus the far side's own time (`after_connect`, `tree_deadline`); a presentation client takes the
  current value at each launch and waits that much longer for its first frame. The mobile core has its own: an
  app-wide `MobileCore::set_connect_timeout_secs` (10 s until set) and `Machine.connect_timeout_secs`, which bound the
  russh connect's network deadline. The Android app sets the first from Settings ▸ Connections (3 to 60 s, kept in
  `SettingsStore`) and the second from each machine's form (empty takes Settings').
- Which entry is this machine (`crates/ngterm-core/src/remote/this_machine.rs`): the File menu's host pickers leave it
  out and `remote list` marks it, as upstream does. An entry is this machine when `ssh -G` gives a port that the
  system's sshd listens on (`sshd -G`, or 22 when it tells none) and a host that is loopback, this machine's host name
  or an address a socket binds to here. A forwarded loopback port stays a remote. Where the check finds no sshd at the
  system's paths (`sshd_paths`; it looks each time), each loopback host does too, and the other hosts match on port 22.
  Two more kinds do, beyond upstream: an entry behind a `ProxyJump` or `ProxyCommand`, whose host name the proxy
  resolves, and an `agterm:HOST` pin, which names another app's sessions. The GPUI frontend runs the check off its main
  thread at launch, on each edit and when the links retry (`Core::set_self_check`); a picker and `remote list` wait for
  a check that runs, 5 s at most. `ngterm-headless` runs none, as it has no pickers and refuses `remote.list`.
- What agterm lacks (`peer::Capabilities`): the agent chat view (the mobile core refuses its calls), the Kitty clipboard
  bridge (no `attachBridge`). The stream of an older agterm lacks more (`peer::StreamLacks`): the page companions opened
  later before v0.44.0, and the renames (the `name` kind) before v0.47.0. A remote window gets its page companions from
  the catalog, so the note of its rows does not name them. The title bar shows an `agterm` badge beside the host, with
  that list as its tooltip; `live tree HOST` prints it as a header; the mobile core gives each listed session its `peer`
  and `peer_capabilities` the apps' line. What only an older agterm lacks shows in the tooltip alone, as a listing opens
  no stream.
- agterm sends the manual name of a session (`name`), empty for none, and only to a viewer that lists the kind. This
  build adds `automaticName` for a session with none, as a pane ignores a working directory that another host reports,
  and sends the name that it shows to a viewer that does not list the kind (an older ngterm, a phone). Thus the phones
  list it toward agterm alone. On an empty name the apps show the name of the listing, and list the machine again if the
  stream gave a name before, as the last listing can still have it.
- Pairing codes do not work across the apps. agterm's code has the fields of ngterm's, but its scheme is `agterm`, its
  login runs `agtermctl phone redeem` and agterm installs P-256 keys alone. The mobile core gives the apps a sentence
  that says so (`agterm_code_note`), and their pairing pages show it for a scanned or pasted code of agterm.
- Checked against agterm v0.41.1's bundled zmx on a Mac (an attach through these lines reports `zmx-role;<nonce>:leader:<generation>`
  and runs what is typed); the listing and stream are pinned by upstream's own fixtures, as a locked Mac's agterm
  answers no control socket.

### Phones

`ngtermctl phone` gives a phone an ssh login to this host. It is local: it edits the `authorized_keys` file of the user
and opens no control socket. The code is in `crates/ngterm-core/src/phones/` and `crates/ngterm-ctl/src/phone/`. The
Android app (`mobile/android`, `ui/pairing`) and the iOS app (`mobile/ios`, `Pairing/`) read the code. An older app does
not: then add the key that the app shows to `authorized_keys` by hand. `phone pair` prints the app version that it
needs.

- `phone pair` makes a new key and adds a line for it to `authorized_keys`. The line lets that key run only
  `ngtermctl phone redeem ID`, and sshd refuses it after five minutes. The QR code holds the key, the address, the port,
  the user and the fingerprints of the host keys. The command names only host keys that the sshd at that address showed.
- The phone logs in with that key and sends its own public key. This removes the first line, so a code works one time.
  The host and the phone show the same six digits, and the host adds the phone only after `y`. The user has two minutes.
- The line of a phone starts with `restrict,pty` and lets the phone forward ports of the host itself only. `phone upgrade
  --key KEY` gives these options to the line of an older version. The phone app runs it.
- A change keeps each byte of the lines that ngterm did not write. All writers take a lock (`authorized_keys.ngterm-lock`)
  and replace the file by a rename. If another program changed the file after the read, the change is refused. The last
  check is just before the rename: a line that another program writes between the two is lost, because other programs do
  not take the lock. A key that is also on the line of another program is refused.
- No code shows if sshd reports another keys file, a `ForceCommand` or permitted tunnels, or does not report the settings
  of the user. If only root can open a drop-in directory such as `sshd_config.d`, the report leaves out its files and does
  not say so. Then a code shows, also if a `ForceCommand` or `PermitTunnel yes` is in one of them. sshd also skips a
  `Match LocalAddress` rule without a word if the address is a name, as the default address usually is. Thus such a rule
  counts only if `--address` is its IP address. Upstream does the same in both cases. The report takes OpenSSH 9.3
  (`sshd -G`). `--sshd`, `--sshd-config`, `--address` and `--port` name an sshd that is not the system's.
- The user must also be able to read sshd's config. Fedora, RHEL and openSUSE Tumbleweed let only root read it, so
  `phone pair` refuses there and prints the `sshd -G -T -C …` command to run as root. Write its output to a file and
  give that file to `--sshd-config`. The file holds the settings for one user, address and port, with the `Match` rules
  applied. Thus give the same `--sshd`, `--address` and `--port` in both runs. Without `--port`, the command has no
  `lport`, and the second run takes the port from the file. sshd refuses that command if a `Match LocalPort` rule is in
  the config: then give `--port`. Make a new file for another address or port, and after each change of sshd's config. An
  empty file is refused. sshd prints a value with a space without its quotes (`SetEnv A="b c"`) and cannot read it again:
  put double quotes around the value in the file. sshd also leaves `AuthorizedKeysFile none` out of its report. Then a
  code shows, but the phone cannot log in. If the config has that line, no phone can pair with that sshd.
- On Windows the logins of an administrator read `%ProgramData%\ssh\administrators_authorized_keys`, so the command edits
  that file and must run elevated. It gives the file to SYSTEM and the administrators alone, as sshd demands. sshd runs
  the redeem command through `cmd.exe` or PowerShell, and the two quote in different ways. Thus the line holds the path of
  `ngtermctl` with no quotes, in its short (8.3) form if it has a space. With no short form there is no code. Bash as
  the `DefaultShell` of sshd does not work.
- `NGTERM_SSH_FIXTURE=DIR` gives the commands and the Settings page `DIR` in place of the home and of sshd's directory. A
  relative `DIR` is under the working directory. It is for tests:
  `conformance/tests/cli/test_phone_cli.py` pairs a phone with a private sshd there.
- The phone's side is `crates/ngterm-mobile/src/pairing.rs` (`MobileCore::pair`). It logs in with the key of the code,
  sends its own key, reports the digits, and then logs in with its own key. Only after that login does it pin the host
  key. The code can only make the check of the host key stronger: a key that the code does not list stops the pairing,
  and a key that it lists still waits for the user, as at each first connection. The code is a credential, so no log and
  no error text has it. The Android app scans it with CameraX and ZXing, which use no Google Play services, or takes it
  from the clipboard.
- Settings > Phones lists and removes phones. Add Phone shows a code that adds one phone in one scan: unlike
  `phone pair`, it asks for no digits, as upstream. The page is `crates/ngterm-gpui/src/settings/phones.rs`. What it does
  on the host is `PhoneDesk` in `crates/ngterm-core/src/phones/desk.rs`.
- The dialog removes its code when it closes. If that fails, the app tries again each second until the code expires, also
  after Settings closes, and the quit tries one more time. Until then the note of the page says so, also in the next
  Settings popup. A crash leaves the line in `authorized_keys`, which sshd refuses after five minutes.
- The page can pair through another sshd (`pairingSshd` in `settings.json`: program, config and port). `phone pair` does
  not read this setting. The code runs the `ngtermctl` beside the app, so a build with none gives no code.
- Copy Code marks the text for clipboard managers, so that they keep no copy: `org.nspasteboard.ConcealedType` on macOS,
  the clipboard history formats on Windows, `x-kde-passwordManagerHint` on Linux. Not each manager obeys the mark.

### Held questions

When nobody can answer a question of Claude Code in its terminal, the host holds the question for the list of a paired
phone (v0.46). The apps show it with the machines ("Needs you") and in the list of the machine. The rules are in
`crates/ngterm-core/src/commands/question.rs`.

- The installer adds a `PreToolUse` hook for `AskUserQuestion` with a time limit of 3600 s. The hook runs
  `ngterm-claude-question.sh`, or on Windows `ngterm-claude-question.ps1`
  (`build/patches/agent-status/0023-claude-question-windows.patch`). The adapter stops at once if no phone is paired.
  Then it runs `ngtermctl agent-question` (`crates/ngterm-ctl/src/agent/question.rs`), a hidden command.
- The command sends each question of the call as an `ask.agent` and reads its answer with `ask.result`. It prints the
  answer as the decision of the hook. With no output, Claude Code asks in its terminal. The command always ends with
  status 0 and gives up after 3500 s.
- The host holds no question while no phone is paired, while this machine or one that shows its sessions is in use,
  while a connected machine reports that it shows the pane, or while a phone has the pane open. `ask.agent` then answers
  `not presented`, and the log gives the reason. `ngterm-headless` knows no user at its machine: it holds a question
  only while no terminal is attached to the pane.
- The host checks these rules again every 2 s. A question also goes back when somebody presses a key in its pane, when
  its session or its program ends, at its deadline, and 10 s after the last read of the hook. That first key does not go
  to the agent. Text of an input method or an XKB dead key gives the question back too, at its first preedit or, with no
  preedit, at its commit. That text goes to the agent in full, because the terminal cannot take the first key out of it.
  On macOS the terminal gets the key before the input method while the pane holds a question, so there only text with no
  key of its own, or a composition that is already open, goes to the agent.
- Some keys do their action and leave the question: a chord of the keymap, a chord with Command, and a binding of the
  terminal that sends the program no bytes, for example copy and paste. The pasted text goes to the agent. A binding
  that sends text or an escape sequence gives the question back, as each other key. A key that stays down after such an
  action gives the question back at its first repeat with input for the program, but a chord with Command never does.
- An open key sequence leaves the question, and so does one that completes an action with no input for the program. If
  the sequence breaks off, or a binding in another pane ends it, its queued keys give the question back and do not reach
  the agent. Queued keys that are all chords with Command leave the question.
- The terminal asks the core at a key with input for the program, and consumes it only if a question went back. If the
  phone answered first, the key goes to the agent. A viewer decides from the last list of the origin, as upstream.
- A phone gets the question in the `question` field of the `activity` catalog, and answers with `question answer`. It
  sends `question presence` while it shows the pane, because each ssh command of a phone is a new connection.
- The core of the apps (`crates/ngterm-mobile/src/questions.rs` and `actor/presence.rs`) reads the field and answers
  through `MobileCore::answer_question`. It marks each shown pane, also one whose chat is open, and renews the mark each
  10 s: the host drops a mark after 30 s. It clears the mark when the pane is hidden and before the app suspends.
- The list of the phone follows the `activity` catalog of a headless machine. `MobileCore::follow_windows` also follows
  the catalogs of all windows of a desktop that serves them. The apps turn it on when they start, and a desktop that
  does not serve them keeps its plain listing.
- A subagent, a worker agent and a background job of Claude Code always ask in the terminal.

### Phone alerts

A host can alert its paired phones when a session waits for the user (v0.46). **The alerts are off in each build of
today**: ngterm has no Apple push key, no signed iPhone app and no relay. Without the address of a relay a host sends
nothing, and `phone push` says `phone alerts are not available in this build`.

- `NGTERM_PUSH_RELAY=https://…` in the environment of the build gives the address (`relay_address` in
  `crates/ngterm-core/src/phones/push.rs`). It must be HTTPS. The apps and `ngtermctl` read it at compile time, never at
  run time. No workflow sets it.
- The phone app gets a registration from the relay and files it with `ngtermctl phone push --key KEY`, on standard input.
  `--clear` drops it. `phone list --json` shows in `push` if a phone has one.
- The registrations are in `phone-push.json` in the state directory. Who has one can alert the phone, so the file is
  private to the user, on Windows through its DACL. Its writers share the lock `phone-push.json.lock` and replace the
  file by a rename. Before each alert the host drops the registrations of the phones that are no longer paired.
- An episode of a session starts with its first held question or its first `blocked`, and ends when it holds no question
  and is not blocked. A block of the scratch pane starts no episode and does not extend that of a question. But an
  episode with a block of another pane lasts until the session leaves `blocked`, also when the scratch pane takes
  the block, as upstream. The undo of a close starts no episode. One episode gives one alert. For 10 minutes after an
  alert that the relay took, only a new held question alerts again.
- No alert goes out while this machine or one that shows its sessions is in use. The host tries again every 5 s while the
  episode runs. `ngterm-headless` knows only the machines that are connected to it.
- A pane that a connected machine shows or that a phone has open gives no alert, and neither does a scratch pane, a page
  or a session of another machine.
- The rules are in `crates/ngterm-core/src/phones/push.rs` and `commands/phone_alerts.rs`, the HTTP client is
  `crates/ngterm-app/src/push_relay.rs`. The client follows no redirect and waits 15 s at most.
- The relay is `push-relay/`, a Cloudflare Worker ported from upstream's, whose relay accepts only upstream's app. Its
  README has the routes and the secrets. Nothing deploys it. Its tests need Node: `npm ci --ignore-scripts && npm test`
  in `push-relay/`, as `push-relay.yml` runs them.

## Android

`mobile/android` is a native Android app (Kotlin, Jetpack Compose, phones and tablets) over the Rust core
`crates/ngterm-mobile`, which Kotlin reaches through UniFFI. It is remote-only: it runs no sessions of its own, and
reaches machines running ngterm (`ngterm-headless` on a server, or a desktop instance) over ssh, as File ▸ Attach Remote
does, and Macs running upstream agterm ([An agterm origin](#an-agterm-origin)): their machine card, sessions screen and
session bar carry an "agterm" badge (on the sessions screen and the session bar a tap says what agterm lacks), and their sessions offer no chat view. It lists a machine's live sessions (an `ngterm-headless` machine's list follows its catalog live, its ended sessions marked and never attached, and its page rows open their pages ([Pages on a phone](#pages-on-a-phone)); the machine's list and the attached list search their sessions and collapse a session's companions, a choice kept across restarts), makes, duplicates, renames and ends them, and attaches them: their panes (one at a time on a
phone, the origin's split on a tablet), status, context, HUD and notifications. Asks show as dialogs, or as
notification actions while the app is in the background; a foreground service keeps attached sessions connected. A
pick bound to a session (`pick --session`) shows as a sheet over that session, and one that a headless machine held
for the next viewer shows when the phone presents the session. A tap on an ended row whose server scratch runs opens
that scratch. The app draws the checkmark status shape, opens `ngterm://session/<id>` links to sessions of the same
machine, reports its light or dark appearance to programs that ask for the color scheme, and each key typed there
clears the session's unseen badge by the origin's Badge reset rule. Since v0.45 (the core `ngterm-mobile`, so the
iOS app too) it reports the panes it leads, takes a lead back after a lost link or a restart, and holds an ask or pick that it
cannot show yet; a session that its machine ends for good closes with no message; a lost link or an ended pane shows
a panel at the bottom of the pane, and a tap on it or on a waiting pane's cover tries again at once; top-level
sessions come first, under "Top-level sessions"; and a split session stays active while either pane works. Its
design system is `mobile/android/DESIGN.md`.

```sh
scripts/setup-android.sh [--check]    # the pinned toolchain (Android toolchain), then export the lines it prints
scripts/build-android.sh [--profile release|debug] [--no-gradle] [GRADLE_TASK...]   # default: assembleDebug
scripts/build-android.sh check assembleDebug   # lint, JVM/screenshot tests and coverage floors, as CI runs it
scripts/build-android.sh :app:koverHtmlReportDebugJvm :app:koverXmlReportDebugJvm # one module's debug JVM coverage
scripts/build-android.sh :koverHtmlReportDebugJvm :koverXmlReportDebugJvm   # both modules, aggregated
scripts/build-android.sh installGithubDebug    # onto the device or emulator adb sees
scripts/test-mobile-e2e.sh            # the mobile core against a real ngterm-headless behind a private sshd, typing into a session of conformance's stand-in agterm Mac, and one machine that runs both, which a second ngterm-headless lists and attaches (Linux; python3 runs its fake agent and the stand-in)
scripts/test-mobile-e2e.sh --coverage DIR   # the headless app's e2e line coverage into DIR, as CI's headless-e2e job (cargo-llvm-cov)
scripts/test-android-e2e.sh [TEST...]  # the app on the device adb sees, against a real ngterm-headless behind a private sshd (with the mobile e2e's stand-in Claude Code on its PATH), conformance's stand-in agterm Mac on a second port, on a third one host that runs both, on a fourth a Mac whose agterm is not in Live sessions mode, and beside them a machine that pairs phones by a code (scripts/lib/pairing_desk.py) (Linux); `e2e-look light|dark|none` in a session's shell gives the machine a look to send (scripts/lib/look_relay.py); it puts the phone AVD in a phone's shape first (no hardware keyboard, the display's own density)
```

`build-android.sh` builds `libngterm_mobile.so` for arm64-v8a and x86_64 through cargo-ndk, generates the Kotlin
bindings from it (corrected so that half of a surrogate pair goes to the core as U+FFFD, where UniFFI's own converter
throws) and runs Gradle; everything it generates stays under `mobile/android/core/build/`. The debug APK is
`mobile/android/app/build/outputs/apk/github/debug/app-github-debug.apk`.

The app comes in two distributions (product flavors): `github`, the APK GitHub releases carry and the one every debug
task builds, and `play`, Google Play's, which has only a release build (`assemblePlayRelease`, `bundlePlayRelease`).
The GitHub build updates itself from GitHub's releases (`app/src/github/`): at each launch and every twelve hours in
the background (WorkManager, on a network connection, battery not low) it looks for the newest release above the
installed version, skipping drafts, and prereleases unless the installed build is one, and notifies once per version
unless the user said Not now to it or turned Settings > Notifications > App updates off (the checks still run; a
version not announced yet posts at the next automatic check once the switch is on again). Install downloads the APK with the release's `SHA256SUMS` and
`SHA256SUMS.minisig`, and hands it to Android's installer (a `PackageInstaller` session) only once the signature
verifies with the key desktop builds trust (the mobile core's `release_checksum`, over
`crates/ngterm-update/trust/minisign.pub`), the APK matches its checksum, and it is this app, newer and signed with the
installed app's key. Settings > Updates checks by hand and turns the automatic checks off. Google Play forbids an app
updating itself, so the Play build has none of it: no code, no `REQUEST_INSTALL_PACKAGES`, no WorkManager; `check`
fails if its merged manifest holds any of them.

`check` verifies each module's Kover line, instruction and branch coverage floors and writes HTML/XML reports for
the debug JVM tests (including Robolectric screenshots), per module and aggregated at the root. Reports are under
`mobile/android/{app,core}/build/reports/kover/` and `mobile/android/build/reports/kover/`; CI uploads both as
`android-coverage`. Use the coverage command above for per-class and per-file results, replacing `:app:` with `:core:`
for the bindings module. Only generated code is excluded; handwritten UI, including lambda bodies in Compose's
`ComposableSingletons` classes, stays in the denominator. The whole-percent floors in
`mobile/android/build.gradle.kts` only rise as tests are added, toward 90% for each metric.

On its first run the app creates an ed25519 key, sealed by the Android Keystore, or imports an OpenSSH or PEM key. It
shows the key's `authorized_keys` line (Copy, Share) and the command that appends it: add that line to
`~/.ssh/authorized_keys` of the user the app signs in as, on each machine. A machine needs the staged layout with
`ngtermctl` on `PATH`, where `~/.local/bin` or `/usr/local/bin` will do
([A server without a display](#a-server-without-a-display)).
A machine is a host, port, user and key; its host key is pinned on first use, and a changed one stops the connection
with both fingerprints shown.

Settings ▸ Keys ▸ Export private key writes a key out for another install of the app (a reinstall deletes the app's
data, and the Keystore's key with it; the app is in no backup): after the screen lock (a device without one exports
nothing), as an OpenSSH private key file encrypted with a passphrase of at least eight characters (aes256-ctr under
bcrypt-pbkdf, what `ssh-keygen` writes and reads; the mobile core's `export_key`, which enforces the length, counted
as its `export_passphrase_too_short` counts it for the screen), or unencrypted only on an explicit, confirmed choice,
into a file the user makes with the system's document screen or onto the clipboard, which the app clears of its own
copy when the export screen is closed. Import a key reads it back with the passphrase, of any length; it refuses any
key (OpenSSH, PKCS#8, PuTTY) whose passphrase protection asks for more work or memory than the core's `keys` module
caps, before doing any of it.

Settings > Logs shows the app's diagnostic log, which the mobile core keeps (`crates/ngterm-mobile`'s `applog`
module, whose docs hold the format, the rotation and the privacy rules) and the app adds its own lines to
(`data/Diagnostics.kt`): the newest lines first, Copy, Share (the whole log as a file through the system's share
sheet) and Clear logs. The log lives in the app's no-backup files and holds no typed text, terminal output, chat
messages, keys, passphrases or host key fingerprints.

Both apps draw the images that a program prints in a pane (the Kitty graphics protocol), and each tells the core so at
its start (`MobileCore::show_images`). The core keeps up to 64 MiB of them for each screen, as the session's server
does, and bounds what it decodes (`crates/ngterm-mobile`'s `images` module); a frame lists them and where they are, and
the app asks for the pixels of each one once. An app holds the pixels of at most 64 MiB and 1024 images for each pane,
those on the screen first. A pane that attaches (shown again, back after a lost link, or after Take control) gets the
images of its session after the text, up to 16 MiB of them ([Live sessions](#live-sessions)). A machine with an older
ngterm, an agterm machine and a Windows machine send the text only. A program that hands an image over as a file or as
shared memory reaches the viewer on its own machine only.

Not in v1: program overlays (refused, as a viewer that can't show them refuses them), passwords and jump hosts
(public-key auth to the machine itself only), Nerd Font symbols, a GPU renderer (the terminal is drawn on a Compose
canvas), editing the layout from the phone, and Play Store publishing. A Windows machine can't be reached, as from
Attach Remote.

### Pages on a phone

The core `ngterm-mobile` presents the pages of a machine as a desktop viewer does, and both apps show them. An app that
does not call `show_pages` refuses each page, as before.

- The core has each rule of a page: `src/pages/` makes the setup of its web view (JavaScript, scripts, worlds,
  handlers, content rules), answers its file reads and its bridge requests over the page-serve channel, and decides
  each navigation. The app makes a web view with that setup alone, does the commands of the core and reports what the
  web view did. `src/pages/setup.rs` `named` is the one place that depends on the app of the origin.
- A page on the loopback of its origin loads through a forward of the core, which carries only the one address and port
  of the page and ends with it. The docs of `src/pages/forward.rs` say what keeps another page and another app out of
  it, and which pages it refuses. When the phone's key does not permit the forward, the core runs `ngtermctl phone
  upgrade --key` on the origin and tries one time more. A page session on the loopback is refused, as on a desktop.
- A page of an HTML file's text (a clicked HTML file) can load itself again by a refresh, a link or a form. As on a
  desktop, it then shows its file as the file is now. `PageSetup.text` names the one address where the web view loads
  the text, and each load there is a new read of the core. The policy of each answer there is a CSP `sandbox`, which
  leaves the page no origin, no store and no cookies. The core refuses the text address of each other page, and a frame
  at the page's own. Upstream's way, the text at `about:blank`, stays for Markdown, text, log and image pages, whose
  markup is the app's.
- The web data of a page goes with the page: iOS keeps it in memory, and Android keeps it on the disk while the page is
  open. The log gets no address, content or request of a page.
- A phone gives a page no files (`--accept-files`), no camera or microphone, no new window and no download.

Android's web view has no content rules, no script worlds and no scheme of its own for a page. The package `page/` of
the app keeps each limit in another way. `PageLimitsDeviceTest`, `PageAheadDeviceTest` and `PageStoreDeviceTest` prove
them with pages that try to pass them:

- The files of a page have an `https` origin that no name server knows (`PageAddresses`), because the web view gives all
  pages of a custom scheme one origin.
- The text of an HTML file keeps the address that the core gives it (`ngterm-text`). Measured in a web view: the app
  answers each load of such an address (script, link, refresh, form with GET or POST, a step back), and no speculation
  rule loads it ahead. Without the `sandbox` its pages have the one origin of the scheme and a store, with it they have
  neither (`PageTextDeviceTest`).
- The app reads the content rules of the core itself (`ContentRules`), and it refuses rules that it does not know. It
  checks each request that the web view shows it. A Content-Security-Policy (`PagePolicy`) stops what the web view
  does not show: redirects, web sockets, workers and beacons. The policy cannot name one host to leave out. Thus a
  page behind a forward reaches its own server, and other servers over TLS only.
- The app refuses each request that the web view makes before a navigation (`PageAccess`): a prefetch, a prerender, a
  speculation rule in the page or in a header, a link hint with a fetch. The web view follows a redirect of such a
  request and asks neither the app nor the policy, thus the cookie of a forward would go to another port. The browser
  marks each such request with `Sec-Purpose`, and the app reads no value of it. The navigation itself loads as before.
- Two things pass both checks on a page whose own scripts run, as in the web views of iOS, macOS and Windows: a link hint
  (`preconnect`) opens a connection and sends nothing on it, and a WebRTC connection sends its own packets. Neither
  carries the cookie of a forward. A document cannot do either: its scripts are off, and the core removes its links.
- The system plays an HLS playlist outside the page and its policy. Its parts can be on another port of the phone, and
  the requests for them can carry the cookie of the forward. Thus the app asks the server of a forward for each of its
  media files first, and permits only a file that it saw to be no playlist (`Playlists`). It asks the listener of the
  forward directly, with no name server and no proxy of the phone. Two lists still come to the player:
  - a list of the page's own server, if that server gives the player another answer than the app, or sends the request
    through another server and back;
  - a list of another server, also after a redirect to `https`. The app does not look at it, because the player sends
    the cookies of that other server.
- The policy also stops the scripts of a page whose JavaScript is off, because the scripts of the app must run.
- The bridge is a message listener for the origin of the page only, and the app takes a message from the main frame
  only (`PageMessages`). The page can find that listener, but only a page with its JavaScript on can use it, and such a
  page may call the bridge.
- Each page has a profile of its own, on the disk, because a web view has none in memory. The app removes its data when
  the page closes. The data of a page whose app process ended stays until the next start of the app, which removes the
  profiles that are left (`PageStores`). A new profile can have the directory of an earlier one: Chromium writes the
  name of a profile to the disk some seconds late, and an app that ended before that loses the name. Thus the app
  empties the store of a new page, and loads nothing before the web view says that the store is empty.
- The cookie of a forward is `SameSite=None`, because a web view else sends it with no POST from another site, and a
  sign-in that ends with one gets the 403 of the forward.
- A web view asks no one before it gives a page the motion sensors. The app itself uses none, so
  `NgtermApplication.getSystemService` gives out no sensor service, and the web view finds no sensors.
- A web view without these functions shows no page, and the page says why.
- A process of the web view that ends in the first moments of its start gives no `onRenderProcessGone`. If Android had
  no connection to it, the one sign is `onRenderProcessUnresponsive`, about 30 seconds after the load. If Chromium did
  not know its pid, the one sign is a progress of 100 with no word of how the load ended. While no document shows, the
  app takes each sign for an ended process. After the first sign the web view goes at once: a web view that stays gives
  its ended process to the next one. A first load that is a download can give the second sign before `onDownloadStart`.
  Thus the web view stays after that sign, and what it says later takes the place of "The page stopped unexpectedly"
  (`WebPageBrowser.over`). If it says nothing more, the next load gets a new web view.
- The system's `PdfRenderer` draws the pages of a PDF file as pictures, in a process with no permissions
  (`PdfService`). Each file has a process of its own. Before Android 10 the open files share one, and a
  page still draws its own file only. The PDF.js of the desktop is a part of WPE WebKit, so the core cannot serve it.
- A page can be on `http`, so the app permits clear text (`network_security_config.xml`). The updater refuses an
  address that is not `https`.

The device tests of `page/` need no machine:

```sh
scripts/build-android.sh :app:connectedGithubDebugAndroidTest \
  -Pandroid.testInstrumentationRunnerArguments.package=com.nickalie.ngterm.android.page
```

### Agent chat view

A pane running Claude Code, Codex or Pi shows as a chat instead of its terminal (Settings ▸ Agents ▸ Agent chat view, on
by default; while it is on, a session's More ▸ Chat view sets its own, and while it is off no session has a chat).
The agent stays a regular TUI in its pane, which the origin and every other viewer see as before; the chat is a
second view of it, read from the agent's transcript on the origin (`ngtermctl agent chat` on an exec channel, open
only while the pane shows as a chat):

- prompts, Markdown replies, tool calls with their output and diffs, subagents folded under their task, and older
  messages paged in as the list scrolls up;
- a composer: Send pastes the prompt into the pane and enters it, Stop sends Esc while a turn runs, and `/` opens a
  dropdown of the agent's slash commands and skills (built-ins, user and project skills and commands, enabled
  plugins'; `ngtermctl agent commands`), narrowed as you type with the desktop palettes' ranking; the paperclip
  attaches a photo, a video or any file (the system's pickers, no storage permission): it goes to the origin over the
  same ssh link (`ngtermctl agent upload`, at most 32 MiB, kept a week under the state directory's `uploads/`) with
  its progress and Cancel shown, and its stored path goes into the prompt for the agent to read;
- a permission prompt, Claude's `AskUserQuestion` or a Codex Plan-mode question, as a card pinned above the composer
  and answered with its buttons; once an approval's dialog is seen gone the app tells the origin (`ngtermctl agent
  answered`), so the session reads Working, with Stop, while the approved command runs. Interim redraws are waited
  out, and closing the chat cannot drop the notification. If the answer cannot be reported, the app shows it as
  unconfirmed. Stop also tells the origin (`ngtermctl agent interrupted`) to clear that pane's active status, as
  Escape in its own window does;
- the account the agent is signed in with and how much of its weekly limit is used, over the rows: Claude Code's
  email from its global config and its limit from the usage endpoint its `/usage` asks, with its own sign-in
  (`.credentials.json`, or the macOS Keychain); Codex's from its `auth.json` and the rate limits its rollout records.
  Pi signs in per provider, so its chat shows none. What the origin can't read is left out;
- the session bar's Show terminal / Show chat switch for the focused pane: picking the terminal holds for that pane
  until its agent's next conversation (or until the chat is picked again, there or with More ▸ Chat view), and the
  agent ending returns it to the terminal. A prompt being written stays with the pane through the switch. A notification about the pane
  opens its chat at the newest message.

**Answering takes control.** A chat action (a prompt, Stop, an approval, an answer) from a device that does not lead
the pane first takes the lead, as Take control does, waits for the agent to redraw at the phone's grid, and checks
with the agent's screen matcher that the pane shows what the action answers; only then do the keys go. Opening or
reading a chat claims and resizes nothing. An approval goes only to the dialog that shows the card's call: its
command or URL, or a file tool's path relative to the agent's working directory. A card the pane can't confirm (one
answered elsewhere, or an MCP tool's, whose dialog shows nothing the card names) sends nothing and stays up with
Answer in terminal until the agent moves on. A prompt the pane can't take (its prompt isn't on screen as the matcher
knows it, or holds a draft typed at the terminal) sends nothing either and stays in the composer. The matchers read
Claude Code's screens with and without a session name (`-n`, `/rename`), which it draws into the rule over its prompt
and under its dialogs. Two calls a dialog shows alike (the same command twice) can't be told
apart on screen (`docs/backlog/a-phone-approval-can-answer-a-later-dialog-that-shows-the-same-call.md`).

**The origin** needs this build's `ngtermctl` and its agent-status hooks reinstalled (Help ▸ Install Agent Status
Hooks… on a desktop; on a server, a start of this build's `ngterm-headless` updates them), then a new agent process: the hooks'
`ngtermctl agent hook` call tells the origin which agent a pane runs and where its transcript is. An origin restarted
under a running agent learns it again at the agent's next prompt. An origin without these pieces shows the terminal,
as before, with no error. A Windows origin can't be reached at all yet, as above.

## iOS

`mobile/ios` is a native iOS app (SwiftUI over local Swift packages, with a UIKit terminal view; iPhone and iPad, iOS
26 and later) over the same Rust core, which Swift reaches through UniFFI. It does what the Android app does (see
[Android](#android) for the machines, the key and what isn't in v1), with these differences:

- Add machine scans a [pairing code](#phones) with VisionKit's scanner, or takes it from the clipboard
  (`Pairing/` in its features package). A simulator has no camera, so there the page has no Scan; the UI tests pair on
  the fake core (`FakePairingWorld`).
- Its [agent chat view](#agent-chat-view) is the same, in the session's toolbar (Show terminal / Show chat) and its More
  menu (Chat view); the paperclip offers the photo picker and the document picker, and a hardware keyboard sends with
  ⌘Return.
- It reaches Macs running upstream agterm too ([An agterm origin](#an-agterm-origin)): their machine row, sessions
  screen and session title carry an "agterm" badge, the sessions list's footer says what agterm lacks, and their
  sessions offer no chat view. Its UI tests reach one on the fake core (`FakeAgtermWorld`), as it runs no sshd.
- It is connected only while it is in the foreground: iOS can't keep the ssh links up, so there is no counterpart of
  Android's foreground service. Leaving the foreground, it disconnects after a short grace, and its open asks go back
  to the machine; coming back, it reconnects. Asks show as sheets, or as notifications with answer actions until the
  grace ends.
- Settings ▸ Connections sets the core's app-wide connect timeout (3 to 60 s, 10 by default, kept in
  `settings.json`; `AppGraph` hands it to the core at start and after each change, and to a background refresh's own
  core), and a machine's form sets its own (`StoredMachine.connectTimeout`, empty takes Settings'). An edit of a
  machine's timeout alone keeps its connection, and its next reconnect or resume takes the new value.
- Background App Refresh lists each machine's sessions and notifies the agents that turned waiting or done, without
  attaching.
- On an iPad each session opens in a window of its own.
- A pick bound to a session shows in the sheet over that session; the terminal reports the color scheme that SwiftUI
  gives it.
- Its Settings > Logs is Android's (`Logs/` in its features package): the log is in Application Support, kept out of
  backups, and each Share writes one file of its own for the system's share sheet. An Objective-C exception is logged
  as it ends the process; any other crash (a Swift trap, a signal) is logged at the next start, from the report the
  system delivers then (MetricKit): its exception type, signal and top frame, never its reason.
- Its key is kept in the Keychain. Settings ▸ Keys ▸ Export private key writes it out for another install, as
  Android's does and in the same file format ([Android](#android)): after the owner unlocks (LocalAuthentication:
  Face ID or Touch ID, or the passcode; a device without a passcode exports nothing), under a passphrase or, on an
  explicit, confirmed choice, unencrypted, into a file the system's file screen places or onto the clipboard, as a
  local-only pasteboard item that expires and that the app clears when the export screen is left. Import a key
  reads it back.
- Its design system is `mobile/ios/DESIGN.md`; it ships through TestFlight to the
  App Store ([docs/ios-release.md](ios-release.md)).

```sh
scripts/setup-ios.sh [--check]    # the pinned toolchain (iOS toolchain); build-ios.sh takes its exports itself
scripts/setup-ios.sh --simulator ngterm-phone   # the phone simulator made again if gone, booted; prints its UDID
scripts/build-ios.sh [--profile release|debug] [--no-xcode] [lint|build|test|coverage|unit|ui|smoke|archive...]   # default: build
scripts/build-ios.sh lint test    # the lint gate, then the Unit and UI test plans on both simulators, as CI checks them
scripts/build-ios.sh coverage     # the Unit plan alone, its line coverage summary and floor check, as test measures it
scripts/build-ios.sh --device tablet unit   # the Unit plan alone on one simulator, no summary (CI's unit-* jobs)
scripts/build-ios.sh --device tablet --ui-shard 1/2 ui   # the UI plan alone: one simulator, a share of its classes
scripts/build-ios.sh --device phone --only LogsTests ui   # only these UI tests (a class or Class/method; repeat --only)
scripts/build-ios.sh smoke        # the smoke set of the UI plan (build-ios.sh's UI_SMOKE_TESTS), as CI runs it per push
eval "$(scripts/setup-ios.sh --check)"   # then, after test or coverage, a source file's lines no Unit test ran:
scripts/ios-coverage.py uncovered mobile/ios/Packages/NgtermCore/Sources/NgtermCore/CoreInfo.swift
scripts/build-ios.sh archive      # a Release archive for devices (unsigned without the release secrets), checked
eval "$(scripts/setup-ios.sh --check)"   # then the core's tests in the phone simulator, as CI's core-tests job runs them:
CARGO_TARGET_AARCH64_APPLE_IOS_SIM_RUNNER="$PWD/scripts/ios-sim-runner.sh" \
  cargo test -p ngterm-mobile --lib --target aarch64-apple-ios-sim
scripts/test-ios-e2e.sh [--profile release|debug] [--device phone|tablet] [--evidence DIR] [--seed-pages] [TEST...]   # the UI tests that take a machine (the *OnAMachineTests; default LogsOnAMachineTests; a class runs as each of its methods), the app on its real core from a fresh install for each method, against a real ngterm-headless behind a private sshd on the Mac's 127.0.0.1 (with the mobile e2e's stand-in Claude Code and an OSC 52 clipboard reader on its PATH, the app allowed to read another app's copy in the simulator); the UI plan skips them without it
```

- `build-ios.sh` builds `libngterm_mobile.a` for the device and the simulator, generates the Swift bindings, wraps
  them in `NgtermCoreFFI.xcframework` and runs its actions. Everything it generates stays under the packages'
  gitignored `Generated/` and `mobile/ios/build/` (derived data, the `.xcresult` bundles, the archive). It holds a
  per-user lock, so one `xcodebuild` runs at a time on a Mac, and strips `NGTERM_*` from everything Xcode starts.
- `lint` is SwiftLint (`--strict`, with its analyzer rules), `swift format lint --strict` and a check that every
  `swiftlint:disable:next` gives its reason; the compiler adds Swift 6 with complete concurrency checking and
  warnings as errors. A finding is fixed in the code: there are no baselines.
- `test` builds each plan once (`build-for-testing`), with no simulator booted, then runs it on the pinned
  `ngterm-phone` and `ngterm-tablet` simulators, one after the other (`test-without-building`): each boots right
  before its run and shuts down before the next one boots, so a CI Mac (3 CPUs, 7 GB) never has two booted, nor a
  build beside a simulator that has just booted. It prints how long the build and each run took. A plan whose build
  fails boots no simulator and counts no tests. Before a simulator boots, a wallpaper cache over
  `BUILD_IOS_SIM_CACHE_MB` (default 1024) is removed while that simulator is shut down (`scripts/lib/ios-sim-cache.sh`):
  the fallback for a boot where `setup-ios.sh` could not turn off PosterBoard's wallpaper work. Such a boot of the
  iOS 27 simulator adds up to about 350 MB, which the simulator never removes; a boot with that work off adds about
  4 MB. Before each boot,
  `build-ios.sh` and `test-ios-e2e.sh` also remove what the simulator kept of a hardware keyboard
  (`ios_sim_forget_hardware_keyboard` in `scripts/lib/native.sh`): after a test that typed a hardware key, the iOS
  simulator otherwise keeps the soft keyboard below the screen from its next boot on. The UI
  tests drive the app on a fake core (Debug builds only; `archive` checks the Release build doesn't hold it). The
  app they launch has its UIKit view animations off (`-ngterm-no-animations`, Debug builds only): before each action
  XCTest waits until the app's view animations end, and on the iPad simulator a system animation sometimes never
  reports its end, so each action then waited 2 x 60 s. The app also lays its windows out in the notification of a
  text size change (`-ngterm-text-size-at-once`, Debug builds only). A Dynamic Type audit reads each text size when
  the main thread is idle, about 0.1 s after the change. Without it, a late frame on a loaded host left the page at
  the last size, and the audit called each text "partially unsupported". `FakeApp` keeps the iPad on its side between
  tests.
  If the app starts with an upright window, `FakeApp` makes one turn to landscape after the app starts.
  It waits until the window is wider than it is tall. A second turn while the first still moved left a
  SpringBoard rotation that never ended, and every later test waited at each action. A UI
  test that fails runs once more, for XCTest gives up on the app now and then on CI's virtual Macs ("Failed to
  terminate", "does not have a process ID", "Timed out while evaluating UI query", "Timed out while acquiring
  background assertion"). A test that passed on its retry
  is named after the run with what failed it, red runs included: as a warning when its first attempt failed on those
  alone, and otherwise as a flaky test that fails the run. A crash of the app is a warning only if its crash report
  shows that Apple's `AXBinaryMonitor` crashed on its own queue, with no frame of the app on that thread, and if each
  other failure followed from the crash. Accessibility, which XCTest turns on, starts this monitor in the app. CI keeps
  the result bundles and attachments (the crash reports among them) of any run that retried a test.
- CI runs the plans as parallel jobs over one build of the core (`.github/workflows/ios.yml`): `--prebuilt-core`
  takes the XCFramework and bindings a `--no-xcode` run left in `Generated/`, `--device phone|tablet` keeps a plan
  to one simulator, and `--ui-shard K/N` to the K-th of N shares of the UI test classes (the last share skips what
  the others run, so the shares are the whole plan). Each plan's run ends with its tests counted per simulator and
  its slowest test classes' times, which is how a split run is checked against a whole one. A push and a pull
  request run only the smoke set of the UI plan (`smoke`); the whole UI plan runs nightly, by hand and before a
  release ([CI](#ci), `ios.yml`).
- The smoke set (`UI_SMOKE_TESTS` in `build-ios.sh`) is a small number of UI tests over the main paths of the app:
  the app starts and opens Settings, the first run, a first connect to a machine, and typing in a session that a
  tap on its row opens. Each test adds about a minute on each simulator of a CI run, so keep the set short. A name
  in the set that is not a UI test stops the run.
- The Unit plan measures line coverage of the app's own code: the app target and the packages' library targets
  (`Unit.xctestplan`'s code coverage targets), not the tests, the fake core or the generated bindings; the UI plan
  is not measured. `test` and `coverage` write its summary per target and per file, least covered first, beside the
  result bundle (`mobile/ios/build/Unit.coverage.txt`, and `.json` for scripts), and fail when a target is below its
  floor in `mobile/ios/coverage-floors.txt`. `scripts/ios-coverage.py` measures with Xcode's `llvm-cov` over both
  simulators' profiles and each target's objects (its header says why not `xccov`). Floors only rise, toward 90%.
- A Unit test that runs longer than 5 minutes fails: `Unit.xctestplan` turns on Xcode's test timeouts, which also
  stop a Swift Testing test ("Time limit was exceeded") and start the runner again, so a hang costs minutes, not the
  job. A Swift Testing test does not have to have a `.timeLimit` trait: Xcode gives the plan's allowance to Swift
  Testing as its time limit. On Xcode 27.2 a suite with no trait stopped at the allowance, for a lost resume and for
  a blocked thread too. A shorter `.timeLimit` trait wins. The tests' own waits (`AppWindow.until`, and
  `AppWindow.value` for a call) fail in about 10 s.
- A UI test that runs longer than 30 minutes fails: `UI.xctestplan` turns on the same timeouts. A UI test's waits
  are counts of reads, and a simulator that answers each query a minute late makes them take hours. The tests with
  an owner check on a real machine (`ExportKeyOnAMachineTests`, `KeyPassphraseOnAMachineTests`) set a shorter
  `executionTimeAllowance`.
- `scripts/ios-ui-idle-watch.py` watches each run of the UI plan for XCTest's idle waits that time out ("App
  animations complete notification not received", a minute each): they still happen on the iPad simulator now and
  then, and a test with them passes minutes late or runs to its allowance with nothing else to say why. The watcher
  ends nothing and fails nothing. When one timed out, the plan's run says how many did and in which tests (a
  warning on CI), and `mobile/ios/build/ui-idle/` holds what the app held at the first one of each app process: a
  sample of the app and of the test runner, and, read through `lldb`, whether view animations are on, the state of
  UIKit's in-process animations and the animations on the app's layers (an animation on a layer with speed 0 never
  ends; `lldb` stops the app for some seconds while it reads them). It
  examines only the apps of the simulator under test. CI keeps that directory as `ios-ui-idle-<leg>`, on a job that
  passed too.
- Snapshot goldens live in each package's `Tests/*/__Snapshots__/`, one per simulator (`-on-phone`, `-on-tablet`),
  recorded on the pinned runtime, which CI verifies them on. A missing golden is recorded by the run that first
  meets it, which fails; the next run checks it. To re-record the ones that fail, run
  `TEST_RUNNER_SNAPSHOT_TESTING_RECORD=failed scripts/build-ios.sh test` (that run fails too), check the new images
  and run `test` again. A failed snapshot's image is in `mobile/ios/build/snapshot-failures/`, its diff in the
  result bundle.

### The shared Mac

`scripts/ios-mac-run.sh` runs one command for the iOS app on a Mac from a Linux host. Use it for all iOS work on a
Mac that other people or agents also use. Its header has the full contract. A run does these steps:

1. It copies the whole working tree (uncommitted changes and untracked files that git does not ignore) into a
   scratch directory of the run's name on the Mac, `~/.cache/ngterm/run/<name>/tree`. The default name is the
   branch. Build output in the scratch stays, so the next run of that name builds only what changed.
2. It compares a checksum of each file on the two sides. It copies a file that differs again, and it stops when the
   trees still differ. Thus the Mac never tests a tree that is not yours. If a copy does not complete, the next copy
   removes the files that it brought and that the tree does not have.
   The launch claims the scratch from the copy until it has the results, so the runner refuses a second launch of
   the same name. If a launch stops without a cleanup, its claim holds for one hour after its last call, or until
   `cancel`.
3. It waits for the iOS build lock. Then it runs the command under that lock, with `BUILD_IOS_LOCK_HELD` set, so
   `build-ios.sh` and `test-ios-e2e.sh` take no second lock. Do not put a `lockf` around them yourself.
4. It runs the command for at most `--timeout` seconds (default 2 hours). After that time it stops the command's
   whole process group. The lock wait has its own limit, `--queue-timeout` (default 3 hours).
5. It shows the command's output while the command runs. It copies the log, and each `--fetch` path, into
   `target/ios-mac-run/<name>/`. Its exit status is the command's, or one of these:
   - 124: the time ran out. 75: the lock wait ran out.
   - 143: the run was cancelled. 130: the runner stopped on a signal and cancelled the run.
   - 1: the runner failed (its messages start with `ios-mac-run.sh:`). 2: a usage error.
   - `cancel`, `clean` and `list` give the status of the Mac: 3 when a run or a different launch holds the scratch,
     255 when ssh failed.

The run continues on the Mac when the ssh connection stops or the runner is killed (SIGKILL). `wait` waits for it
again, with the limits of the run, and `cancel` stops it. A runner that gets INT (Ctrl-C), TERM or HUP cancels the
run, so the Mac is not busy for a run that nobody waits for. The command gets these values:

- `BUILD_IOS_TREE_STAMP`, the checksum of the tree. `build-ios.sh` builds a test plan once for each tree. The run
  on the second simulator and a repeat run with no change only test that build (`test-without-building`). A
  different build into the same products (the other plan, `build`, `lint`, `test-ios-e2e.sh`) makes it build again.
  A change in `Generated/` (for example a core with a different `RUSTFLAGS`) also makes it build again.
- `BUILD_IOS_CORE_CACHE`, a cache of prebuilt Rust cores on the Mac (`scripts/lib/ios-core-cache.sh`). The key
  covers the inputs of the core: the files of the local crates that `ngterm-mobile` builds from, the files that
  their sources include from outside them (`include_str!`, `include_bytes!`), the lock file, the pins, the build
  scripts, the profile and the toolchain versions. Thus all workers with the same core inputs use one build of the
  core. The cache keeps to 2 GiB and removes the core that was not used for the longest time. It
  stores no core when less than 8 GiB of the disk would stay free.
- `BUILD_IOS_BUILD_NUMBER`, the commit count of your checkout. The scratch copy has no Git history, and the
  `archive` action uses this value as the build number.

```sh
scripts/ios-mac-run.sh run -- scripts/build-ios.sh --device phone --only LogsTests ui   # one UI test class
scripts/ios-mac-run.sh run -- scripts/build-ios.sh coverage   # the full coverage plan: one time for each task
scripts/ios-mac-run.sh run --fetch mobile/ios/build/UI.xcresult -- scripts/build-ios.sh ui   # and its result bundle
scripts/ios-mac-run.sh wait      # wait again for the last run of this branch; cancel stops it
scripts/ios-mac-run.sh list      # the Mac's scratch directories, the core cache and the free disk
scripts/ios-mac-run.sh clean     # remove this branch's scratch when its Mac work is done (or add --clean to a run)
```

- The Mac is the ssh destination in `IOS_MAC_HOST`. Alternatively, write the line `IOS_MAC_HOST=<destination>` in
  `scripts/ios-mac-run.local.env` in the main checkout. Git ignores that file. Do not write the destination in a
  tracked file.
- Run the full coverage plan (`coverage`, or `test`) one time for each task. A fix round runs only the tests that
  are related to the fix: `--only <Class>` for UI tests.
- `test-ios-e2e.sh` puts its control socket below its scratch directory, and a socket path has a length limit. When
  cargo's target dir is too deep for the socket, the script makes the scratch directory in `$TMPDIR` or `/tmp`. Only
  a `MOBILE_E2E_WORK_ROOT` that is too long stops the run, before the builds: give it a shorter path.
- `test-ios-e2e.sh CatalogOnAMachineTests` runs alone and starts its instance with `--seed-pages`, which the script
  sets for it: the test needs the seeded page sessions, and it stops the instance and ends its session server.
- A scratch directory with its build output takes some GB. Remove yours when the task's Mac work is done. The
  runner does not start when the Mac has less than `IOS_MAC_MIN_FREE_GB` (default 8) GB free.
- `scripts/test-ios-mac-run.sh` tests the runner, the build lock, the core cache and the wallpaper cache bound on
  Linux against a local stand-in Mac. `scripts/lint.sh` runs it.

## Windows

The same app, CLI and session server, built with MSVC: GPUI renders through DirectX, the HTML overlays are WebView2
pages through `wry` (`crates/ngterm-gpui/src/html_overlay/webview2.rs`) in place of WPE WebKit, notifications are
toasts. The application id is `com.nickalie.ngterm` here too, and so are the binaries' and variables' names; what
differs is where things are kept and how they are reached:

- The state dir is `%LOCALAPPDATA%\ngterm` and the config dir `%APPDATA%\ngterm` (the local and roaming application
  data known folders, never the XDG variables; `<state dir>\config` when `NGTERM_STATE_DIR` is set, as on Linux), the
  home `HOME`, else the profile folder (`crates/ngterm-core/src/paths.rs`).
- The control socket's path stays the identity (`<state dir>\ngterm.sock`, `NGTERM_CONTROL_SOCKET`, `NGTERM_SOCKET`,
  `ngtermctl --socket`), and the app serves the named pipe that path names, `\\.\pipe\ngterm-control-<hash>` (the
  FNV-1a 64 hash of the absolute path, case-folded with `\` separators: `ngterm_core::paths::control_pipe_name`),
  owner-only and closed to remote clients; nothing is created at the path itself. `ngtermctl` derives the same name
  and refuses a pipe another user's process serves.
- One instance per application id and state dir: the first serves a named pipe of its own (`ngterm-instance-…`), and
  a later launch forwards its activation over it, lets the primary raise its window and exits before GPUI starts or
  the state is read (`crates/ngterm-gpui/src/instance/windows.rs`); the state dir's `ngterm.lock` refuses a second
  instance on one state dir as on Linux. The quit SIGTERM runs on Linux comes from the console's Ctrl events and the
  session's end (`WM_QUERYENDSESSION`, `WM_ENDSESSION`).
- Toasts go out under the AppUserModelID, which is the application id: every launch sets it on the process and
  registers it (`HKCU\Software\Classes\AppUserModelId\<app id>`, the name and icon the toasts show), and the
  installer's Start-menu shortcut carries it.
- The window hides the system title bar: ngterm's own bar carries minimize, maximize and close, moves the window and
  opens its system menu, as on a client-decorated Linux window (`crates/ngterm-gpui/src/titlebar.rs`). `ngterm.exe`
  embeds the app icon (`resources/icons/ngterm.ico`), which the windows, the taskbar and Alt+Tab show.
- The pages run in two WebView2 browsers, each started by its first page: web pages in the one with Edge's tracking
  prevention (`<state dir>\browser\webview2`, with the saved logins), the app's own pages and files in one without it
  (`<state dir>\browser\webview2-local`). With it, a browser that reads the tracker lists from a cold disk waits for
  them up to five seconds before its first page. A user who opens both types has both browsers, about 56 MB and five
  processes more.
- The live-session namespace is `%LOCALAPPDATA%\ngterm\live\<hash>` ([Live sessions](#live-sessions)).
- Attach Remote runs `ssh` by name, without a console window, where Unix goes through `/usr/bin/env`. A remote pane's
  attach and a remote overlay's job, a `/bin/sh` line on Unix, are `ngtermctl viewer-run WORD` here (the pane's
  command line goes through `cmd.exe`): the `ngtermctl` beside the app, named by its path, runs the same steps, the
  keep-alive probe and the lost-link wait included (`crates/ngterm-core/src/remote/viewer_run.rs`).
- Install Command Line Tool… links nothing: it puts the bundled `ngtermctl.exe`'s folder on the user's `PATH`
  (`HKCU\Environment`) unless it is there already (the installer's is). Install Agent Skill… installs into the home's
  `.claude\skills\ngterm` and `.codex\skills\ngterm`.

Besides the toolchain [macOS and Windows](#macos-and-windows) lists (Visual Studio Build Tools, Rust, Git for Windows,
PowerShell 7):

- the terminal fonts, `scripts/fetch-fonts.sh` from Git Bash, as on Linux;
- the Microsoft Edge WebView2 Runtime for the HTML overlays (part of Windows 11; Windows 10 may lack it): the app
  checks for it at start, and without it refuses every page with a reason that says where to get it;
- for the installer, a .NET SDK, through which `scripts/build-msi.sh` installs the pinned WiX Toolset (`WIX_VERSION`
  in `build/pins.env`, whose comment says why that version) into the vendor root on first use (`NGTERM_WIX` names a
  `wix` of that version instead), and the Visual C++ redistributable files of the Visual Studio the build links with,
  which it puts beside the executables;
- for the suite, Python 3.11 or later with venv (CI runs 3.14); its ui layer's UI Automation bindings (comtypes) come
  with the suite's install; its `--coverage` run needs cargo-llvm-cov and the `llvm-tools` component, as on Linux.

Build and stage, from Git Bash (`stage.sh` takes a destination in either form and stages
`bin\{ngterm,ngtermctl,ngterm-session,ngterm-headless}.exe` beside `share\`, the layout the suite, the installer and
an install run from):

```sh
scripts/build-ghostty-vt.sh && scripts/fetch-fonts.sh
# ngterm-gpui's default `html`: WebView2
cargo build --release -p ngterm-gpui -p ngterm-ctl -p ngterm-session -p ngterm-headless
scripts/stage.sh 'C:\ngterm-stage'
```

A dev build beside an installed ngterm runs through `scripts/run-gpui-dev.sh` from Git Bash, as on Linux
([Build and run](#build-and-run)): it builds and stages the debug app (`--release` the release one) into a fresh
`%TEMP%\ngterm-dev-*` root and launches it with `NGTERM_*` and `AGTERM_*` stripped from the environment, a
unique `NGTERM_APP_ID` (its own instance pipe, so the launch is not forwarded to the installed app) and a private
`NGTERM_STATE_DIR` (its config dir, its live-session namespace and its control socket, `<state dir>\ngterm.sock`,
follow it). It prints the `ngtermctl <command> --socket <state dir>\ngterm.sock` line that drives the instance and the
app's Windows pid, by which to stop it (`taskkill /F /PID <pid>`), and waits for the app. The smoke checks below and
the suite's harness launch their instances the same way. Its window opens on the desktop it runs on.

The installer is a per-user MSI from `packaging/windows/ngterm.wxs`, whose header says what it installs and why per
user:

```sh
scripts/build-msi.sh dist/ngterm-x64.msi [--staged DIR] [--version X.Y.Z]   # builds and stages first without --staged
msiexec /i dist\ngterm-x64.msi                                               # from cmd or PowerShell; no elevation
```

It installs into `%LOCALAPPDATA%\Programs\ngterm` with the staged layout and the licenses under `share\doc`, puts `bin\`
on the user's `PATH`, and adds a Start-menu shortcut carrying the application id and ngterm.exe's icon. The version is
the staged `ngterm`'s Cargo version unless `--version` gives one; an install of a higher version replaces the installed
one (a major upgrade, installed over it, so that a taskbar pin keeps its target and its icon), in the folder it is
installed in unless `INSTALLFOLDER` names another. An upgrade that moves the app to another folder removes the earlier
folder's `PATH` entry. The uninstall removes its files, shortcut, `PATH` entry and the
application id's registration, and leaves the state and config dirs. The session server's staged build id
(`share\ngterm\session-BUILD`) is not installed (the .wxs header says why). Thus the installed session server reports
the id it was built with, and an upgrade hands its sessions over to the new build ([Live sessions](#live-sessions)).
`scripts/check-msi.ps1` installs an MSI for the current user, checks what it installed, upgrades and uninstalls it, on
a throwaway machine or account only, as CI does.

Tests, from Git Bash. The crates as CI runs them ([CI](#ci)), then the suite, which builds the release app, stages it
into `target/conformance-stage` and runs the protocol, cli, behaviors and ui layers against it (the ui layer drives the
app's windows on this desktop through UI Automation and `SendInput`: a CI runner or a throwaway VM only), held by its
own ratchet,
`conformance/rust-passing-windows.txt` (`check_ratchet.py --list` names it; see
[conformance/README.md](../conformance/README.md), Rust runner and ratchet):

```sh
cargo test -p ngterm-session -p ngterm-proto -p ngterm-host -p ngterm-core -p ngterm-ghostty-vt-sys \
  -p ngterm-ghostty-vt -p ngterm-pty -p ngterm-term -p ngterm-server -p ngterm-ctl -p ngterm-app \
  -p ngterm-headless -p ngterm-mobile --all-features
cargo test -p ngterm-gpui --no-default-features && cargo test -p ngterm-gpui   # without and with the HTML overlays
python -m venv .venv && .venv/Scripts/python.exe -m pip install -e conformance
.venv/Scripts/python.exe -m pytest conformance/selftests/test_transport.py conformance/selftests/test_client.py \
  conformance/selftests/test_windows_launch.py conformance/selftests/test_uia.py \
  conformance/selftests/test_read_written.py conformance/selftests/test_ssh_stand_in.py \
  conformance/selftests/test_clock.py conformance/selftests/test_llvm_profiles.py \
  conformance/selftests/test_update_fixtures.py conformance/selftests/test_clipboard.py
  # pipe, launch, UIA mappings, renamed-file reads, the ssh.exe stand-in, the deadline clock, the process table that
  # the coverage report's wait for the profile writers reads, the update fixtures
conformance/tools/run-windows.sh [--ratchet-only] [--stage DIR] [--coverage] [-- PYTEST_ARGS...]
```

- `ngterm-gpui`'s tests that need Xvfb, weston, lavapipe, a D-Bus bus or WPE WebKit are Linux-only, and those whose
  panes run POSIX `sh` scripts are ignored on Windows with that reason.
- Windows has no headless desktop: the suite's instances (each on a private root, `NGTERM_*` and `AGTERM_*`
  stripped, its processes ended by pid) open their windows on the desktop it runs on, and `session.reveal` or a
  clicked link reaches the system's handlers. Run it on a CI runner or a throwaway VM only, never beside a live
  ngterm. Its panes run Git for Windows' `sh.exe`; the conformance README's Safety guards have the rest.
- `scripts/smoke-windows-app.ps1` (the app, its panes, quick terminal, single instance, quit, hotkey, toasts and
  layout lock) and `scripts/smoke-windows-pages.ps1` (the HTML overlays) check a debug build on a desktop with a
  private state dir, through `ngtermctl --socket`; their headers say how to run them in a VM.

## Test

The gates' checks. CI runs them on the whole workspace, with the full suite, on every PR and push to main or a `ci/**`
branch that changes more than Markdown nothing builds or tests (docs, plans, READMEs). Locally, a change runs them only
on the part
it changes (these are Linux's; Windows' are in [Windows](#windows), and its and
macOS' gate is [CI](#ci)'s run on a `ci/**` branch or a PR):

- `cargo fmt`, `cargo metadata --locked` and `scripts/lint-report.sh` (a source scan, seconds) stay on the whole tree.
- clippy (both lines) takes `-p` for each crate the change touches and each workspace crate
  that depends on one (`cargo tree -i CRATE --workspace -e normal,build,dev --prefix none` lists them). The
  `--no-default-features` line runs only when `ngterm-gpui` is among them.
- `cargo test` takes `-p` for the touched crates only.
- the tracing-features check and the lock-edges check run for a change to dependencies or `Cargo.lock`; a vendor script's `--check` runs for a
  change to its `vendor/` tree or `build/patches/`; a bindings check runs for the pin changes named below.
- the selftests run for a change under `conformance/`.
- `run-linux.sh` runs partially (`-- -k EXPR`, see [conformance/README.md](../conformance/README.md); paths and node ids
  after `--` replace the layers), on the ids that cover the behavior the change touches, and not at all for a change with no app behavior (docs, CI, the
  suite's selftests). It still builds the whole release workspace, since the staged app needs it.

```sh
cargo fmt --all --check
cargo metadata --locked --format-version 1 >/dev/null   # Cargo.lock is current
scripts/check-lock-edges.py                 # no `cargo update` moved an edge to an older locked version (--fix)
scripts/check-tracing-features.sh           # no dependency turns on tracing's `log` fallback
scripts/vendor-calloop.sh --check           # vendor/ equals its crates.io sources plus build/patches/
scripts/vendor-gpui.sh --check
scripts/vendor-portable-pty.sh --check
scripts/vendor-accesskit-atspi.sh --check
scripts/vendor-accesskit-windows.sh --check
scripts/vendor-gpui-component.sh --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo clippy -p ngterm-gpui --no-default-features --all-targets -- -D warnings   # the app without HTML overlays
scripts/lint-report.sh                      # complexity #[expect]s with their reasons; refuses inner #![allow]
GDK_BACKEND=x11 xvfb-run -a dbus-run-session cargo test --workspace
xvfb-run -a cargo test -p gpui-pre-linux --lib -- --include-ignored   # the vendored GPUI platform, with its X11 clipboard
.venv/bin/python -m pytest conformance/selftests   # the suite's own tests, host-free
conformance/tools/run-linux.sh [--ratchet-only] [--stage DIR] [--coverage] [-- PYTEST_ARGS...]   # --shard I/N: CI's
```

Run the native OMP checks against a local model server after building ngterm and ngtermctl:

```sh
NGTERM_REQUIRE_OMP_E2E=1 \
NGTERM_OMP_E2E_BIN="$(command -v omp)" \
NGTERM_OMP_E2E_BASE_URL=http://127.0.0.1:19451/v1 \
NGTERM_OMP_E2E_MODEL=qwen3:0.6b \
cargo test -p ngterm-gpui --test omp -- --nocapture
```

The endpoint must serve the named model. Use a test server and model that you control; the tests send real inference
requests. They check primary and split panes, skill discovery, queued turns, abort/recovery, completion reset, shutdown,
and isolation from sibling sessions. The Help installers' OMP window tests run separately with
`cargo test -p ngterm-gpui --lib integrations::tests:: -- --nocapture` on a private display.

The native tests forward real model responses through a loopback proxy. The proxy holds each response until the test
has checked the busy state or sent an abort, so fast inference cannot make those checks race. The proxy publishes its
URL by an atomic rename, so the readiness probe cannot read an incomplete address.

A change to the WPE or gir pins also runs `scripts/gen-wpe-bindings.sh --check`, as the `wpe` CI job does; one to
the `LIBGHOSTTY_VT_*` pins or their patches, `scripts/gen-ghostty-vt-bindings.sh --check` (it needs `bindgen-cli`).

- The app's window tests need a display and a session bus; under `xvfb-run` and `dbus-run-session` they get their
  own and never touch the desktop's. The process tests (`crates/ngterm-gpui/tests`) start their own private weston,
  Xvfb and bus besides, from an environment built from scratch, and render on lavapipe
  (`tests/support/lavapipe.rs`).
- The selftests, and the pytest runs some of them start, import the harness the venv's editable install points at: a
  venv installed from another checkout (a worktree sharing the main checkout's) needs this checkout's `conformance/`
  first on `PYTHONPATH` (`run-linux.sh` puts it there itself).
- `--workspace` includes the WPE crates (`ngterm-wpe` and its -sys crates) and the GPUI frontend's HTML overlays,
  which need WPE WebKit ([WPE WebKit](#wpe-webkit)); without it, pass `"${WORKSPACE_WITHOUT_WPE[@]}"` and then
  `"${GPUI_WITHOUT_HTML[@]}"` (from `scripts/lib/native.sh`) instead, as the Ubuntu CI jobs do.
- `run-linux.sh` builds the release workspace, stages it into `target/conformance-stage`, runs the protocol, cli,
  behaviors and ui layers with `--impl rust` and exits with the ratchet's status. It runs the suite with `$PYTHON`,
  else `.venv/bin/python`, else `python3`, with the suite installed:
  `python3 -m venv .venv && .venv/bin/pip install -e "conformance[linux-ui]"`. See
  [conformance/README.md](../conformance/README.md) and [conformance/docs/rust-build.md](../conformance/docs/rust-build.md).
  It renders on lavapipe from `scripts/fetch-lavapipe.sh`; the ui layer's instances run on X11, each on a private
  Xvfb, their accessibility trees on an a11y bus of the run's own, never the desktop's. A failed test leaves a trace
  (`--trace-mode`) under the report's `traces/`.
- `run-linux.sh --coverage` runs the suite on an instrumented build and writes the desktop app's e2e line coverage
  report (`coverage/lcov.info`, `summary.md`: the total and its distance to 90%, per crate, the excluded share), which
  `conformance/tools/check_coverage.py` holds against `conformance/coverage/e2e-floor-desktop-linux.txt`
  (conformance/README.md > Code coverage). It is CI's job; run it locally only
  for a change to the coverage tooling.
- `scripts/test-mobile-e2e.sh --coverage DIR` does the same for the headless app: `ngterm-headless`, `ngtermctl` and
  `ngterm-session` built instrumented and staged, the mobile e2e, `ngterm-headless`'s integration tests and
  `ngterm-session`'s e2e test run on that build (the tests themselves uninstrumented, the two crates' tests taking the
  build's programs through `E2E_BIN_DIR`), the report in `DIR`. CI joins it with the conformance suite's headless
  origins before the floor check (conformance/README.md > Code coverage). The report waits until no process the tests
  left (a session server in its idle grace) still runs and would write its profile into the pool: one read mid-write
  is corrupt and fails the merge. Also CI's job.
- `scripts/unit-coverage.sh OUT_DIR [-p CRATE]... [-- TEST_ARGS...]` measures what `cargo test` covers: one
  instrumented build and run of the workspace's tests (the -sys crates left out, and `ngterm-wpe` too outside Linux;
  default features), or of the `-p` crates' alone, with test code out of the denominator (`#[cfg(test)]` and `#[test]`
  items, the module files they declare and test files by name, read from the sources by
  `conformance/agterm_conformance/rust_test_code.py`) and `vendor/` too.
  It writes `OUT_DIR/summary.md` (lines, regions and functions % per crate), `OUT_DIR/summary-files.md` (lines,
  functions, regions and uncovered lines per file) and `OUT_DIR/lcov.info` (the uncovered lines by number), holding
  only the `-p` crates' files when given; it exits 1 when a test fails, with the report still written. Arguments after
  `--` go to every test binary's harness (for example, `-- --test-threads=1`); the build still includes every selected
  test. The `harness = false` binaries read a bare argument as a name filter and take no `--skip`: a `--skip` there runs
  only the cases its name matches, so their code reads as uncovered.
  The report needs Python 3.11+ (for `tomllib`): `$PYTHON` when set, else the first of `python3`, `python`,
  `python3.13`, `python3.12` and `python3.11` that can import it; the script checks this before the build and exits 2
  when `$PYTHON` cannot import it or no candidate can. It also exits 2 before the build when cargo-llvm-cov
  (`cargo install cargo-llvm-cov`) or the toolchain's `llvm-tools` component (`rustup component add llvm-tools`) is
  missing.
  `check_coverage.py` holds the summary against `scripts/unit-coverage-floor-linux.txt` (`crate lines functions
  regions`, the same 0.5 pt tolerance; floors only rise, toward 90 per crate). The gate is CI's job (linux.yml's
  `unit-coverage`, about an hour); locally, run it to see what a crate's tests leave uncovered while writing them, or
  for a change to the tooling:

  ```sh
  GDK_BACKEND=x11 xvfb-run -a dbus-run-session scripts/unit-coverage.sh target/unit-coverage -p ngterm-core
  ```

  Raise the floors from the job's own reports, never a local run (a desktop runs what the runner skips, such as the
  paths that need a DRM render node): the `rust-linux-unit-coverage` artifacts of two CI runs of one commit, then

  ```sh
  .venv/bin/python conformance/tools/check_coverage.py --floor scripts/unit-coverage-floor-linux.txt --add \
    --summary A/summary.md --summary B/summary.md
  ```
- Lint rules: `[workspace.lints]` in `Cargo.toml` (clippy `all` + `pedantic`, the complexity and robustness lints
  denied) with the thresholds in `clippy.toml`; the only exception is a reasoned outer `#[expect]` on one item.

### Git hooks

`.githooks/` holds the repository's Git hooks; `git config core.hooksPath .githooks` turns them on once per clone, for
every worktree of it. The pre-commit hook refuses a commit whose staged Rust `cargo fmt` would change, prints the diff
and the fix, and leaves everything else alone; its header says what it checks, and `scripts/test-pre-commit-hook.sh`
(run by `scripts/lint.sh`) tests it.

## CI

Every workflow that runs on a push to main runs on a push to a `ci/**` branch too, under the same path filters, so a
`ci/<task>` run is the check main's run will be. Main keeps what a run leaves behind: only its runs publish
(`zig-packages.yml`, `release-wpe-cache.yml`) and save the cargo and vendor caches, which a branch's
and a PR's runs only read, as theirs would crowd main's out of the repository's cache space. A push cancels the older
run of the same workflow on the same `ci/**` branch and no other branch's. A branch made at a commit another branch
already holds changes no file, so the path-filtered workflows don't start on it.

- `release.yml`: tag-triggered and manual release packaging, with Linux x86_64/aarch64, Windows x86_64, and macOS
  Intel/Apple Silicon builds; see [Downloads and releases](#downloads-and-releases).
- `zig-packages.yml` (pushes that change libghostty-vt's pins, patches or preparation, and by hand on main): keeps a
  mirror of the Zig packages libghostty-vt's build needs and of Ghostty's theme archive, as a `zig-packages-<key>`
  prerelease, so preparing libghostty-vt doesn't depend on those upstream hosts being up. It builds with no write
  access; a separate job, which runs nothing it built, publishes, on main only (a `ci/**` run stops after the
  build). `scripts/build-ghostty-vt.sh` reads the mirror first
  and checks each package's hash; a key with no mirror falls back to the upstreams. Nothing pins these releases, so
  deleting one is safe.
- `release-wpe-cache.yml` (pushes that change the WPE build's inputs or its store, and by hand on main): keeps
  `release.yml`'s portable WPE WebKit prefix, for both Linux arches, in the public GHCR package
  `ghcr.io/<owner>/ngterm-release-wpe`, one tarball per runner image and `scripts/build-release-wpe.sh --print-key`
  (`scripts/release-wpe-store.sh`). It builds only a missing one, with no write access to the package; a separate job
  pushes it, attests its provenance and only then tags it, and never rewrites a tag; a `ci/**` run stops after the
  build, so a key that is new there is built again on main. `release.yml`'s `linux` job
  unpacks it only after `gh attestation verify` ties it to this workflow on main (a failed check fails the release);
  with none for its key, or a store it can't read (a failed login, an auth or registry error), it warns and builds
  WPE from source (hours). A package version outlives an actions/cache
  entry, which a tag couldn't read anyway.
- `linux.yml`: `linux` (format, clippy, the lint report into the job summary, `cargo test` with node for the
  OpenCode plugin's tests, all on the workspace without the WPE crates and the app without its HTML overlays), `wpe`
  (clippy, tests and the bindings' regeneration check of the WPE crates on Arch's `wpewebkit`, then the app with its
  overlays, see [WPE WebKit](#wpe-webkit)), then the staged build (HTML overlays on) under the suite in the `wpe`
  job's Arch container, on its lavapipe, held by `rust-passing.txt`, once per login shell (`conformance`, a matrix:
  bash, fish and zsh), each with `--must-pass live-any-shell`, `--must-pass agent-chat` and `--must-pass agterm-peer`
  (OpenSSH in the container for its loopback `sshd`), the zsh and fish ones
  with `--must-pass live-sessions` and `--must-pass pages-survive`
  too, and a `coverage` entry that runs the suite on
  an instrumented build (`conformance-cov`), judged in `conformance-report-cov` by
  `conformance/coverage/e2e-floor-desktop-linux.txt` only
  ([Sharded suite](#sharded-suite) below: `conformance-build`, `conformance`, `conformance-report`, and the
  instrumented build's `-cov` jobs); `process-tests`,
  the app's process tests with the overlays on; `unit-coverage`, the workspace's
  `cargo test` under cargo-llvm-cov in the `wpe` job's Arch container (`scripts/unit-coverage.sh`), judged by
  `scripts/unit-coverage-floor-linux.txt`; and `headless-e2e`, the headless app's e2e on an instrumented build
  (`scripts/test-mobile-e2e.sh --coverage`, behind the runner's `sshd`). `conformance-report-cov` joins its report
  with the suite's headless origins and judges `conformance/coverage/e2e-floor-headless-linux.txt`.
- `cross-platform.yml`: the crates that build on all three OSes (`ngterm-session`, `ngterm-proto`, `ngterm-host`,
  `ngterm-core`, `ngterm-ghostty-vt-sys`, `ngterm-ghostty-vt`, `ngterm-pty`, `ngterm-term`, `ngterm-server`,
  `ngterm-ctl`, `ngterm-app`, `ngterm-headless`, `ngterm-mobile` and `ngterm-update` so far), on Ubuntu, macOS and Windows runners: the libghostty-vt
  prefix with each runner's pinned Zig (cached with Zig's global cache), format,
  clippy and `cargo test` (`crates`, a matrix), then the sys crate cross-built for the Zig targets no runner runs
  natively (aarch64 Linux and x86_64 macOS on Ubuntu, aarch64 Windows on Windows). The macOS leg also checks the frontend with and without WKWebView HTML overlays. The Windows leg also runs the
  vendored portable-pty's Windows patch tests and builds the app: `ngterm-gpui`'s clippy and tests without and with
  its HTML overlays (WebView2, which the runner image carries). Beside it, `windows-build` (the harness's Windows
  self-tests, then the staged release build) and `windows-build-cov` (the instrumented one), `windows`: the suite against the staged
  release build (`conformance/tools/run-windows.sh`, with `--must-pass
  live-any-shell`, as the runner's login shell is Windows PowerShell, `--must-pass agent-chat` and `--must-pass
  agterm-peer`), held by `rust-passing-windows.txt`; the report
  and the stage are kept as artifacts; `coverage-windows`, the suite on the instrumented build; and `windows-report`
  and `windows-report-cov`, which join the two, the second judging the instrumented run by
  `conformance/coverage/e2e-floor-desktop-windows.txt` only ([Sharded suite](#sharded-suite)); `windows-origin-1` to
  `-3` and `windows-origin-report`: Attach Remote from a Windows viewer ([Windows viewer](#windows-viewer)); and `msi`: the MSI
  built with the pinned WiX from `windows-build`'s release stage (the suite's, with the feature `e2e-feed`, which a shipped build never has), and
  one of the next patch version, then `scripts/check-msi.ps1` installs, checks, upgrades and uninstalls it on the
  runner; the MSI is kept as the `ngterm-msi-e2e` artifact, for tests only.
- `android.yml` (path-filtered to the mobile core, the crates under it, `mobile/android/` and the Android scripts and
  pins): `app` sets up the pinned toolchain (`scripts/setup-android.sh`), runs
  `scripts/build-android.sh check assembleDebug` (Spotless, detekt, Android Lint, the JVM unit and Roborazzi screenshot
  tests) and keeps the debug APK as the `ngterm-android-debug` artifact (the mobile core's e2e runs in `linux.yml`'s
  `headless-e2e`); `emulator` runs the instrumented tests on the phone and tablet AVDs (KVM) through
  `scripts/android-emulator-tests.sh`, which stops each emulator in bounded time and keeps the tests' status. The app's
  e2e tests (`e2e` package, `scripts/test-android-e2e.sh`) skip there: they have no machine, and the one that needs
  none (a key's export and import) still needs the app process of its own that the script gives each class.
- `ios.yml` (path-filtered to the mobile core, the crates under it, `mobile/ios/`, the shared fonts and the iOS
  scripts and pins), on the `xcode-27` image: `core` builds the core's XCFramework and
  bindings once (main caches them by their inputs) and `core-tests` runs the core's Rust tests in the phone simulator; then,
  side by side over that core, `unit-phone` and `unit-tablet` (`build-ios.sh --device <simulator> unit`: the Unit plan
  on one simulator, each on its own Mac, because a second simulator boot on one Mac stalled it until GitHub cancelled
  the job) and the UI legs of the suite; after the unit jobs, `lint` does on one Mac the coverage floors
  (`ios-coverage.py summarize --simulators 2` and `check` over both jobs' profiles), `build-ios.sh lint` and
  `build-ios.sh archive` (unsigned). Each job waits for a Mac of its own and GitHub's are few, so a run asks for few:
  a push run asks for 7 Macs, at most 5 at the same time. On a push the lint's analyzer reads only the Swift sources
  that changed since the newest green ios run of the branch, and on a pull request those that changed since its base
  (`build-ios.sh --analyze-since`), with the rules that check one file at a time. The nightly run, a run by hand and
  the release analyze every source with every rule. When the only
  failed jobs of a run's first attempt are jobs that no runner acquired, `ios-rerun.yml` runs them once more
  (`scripts/ios-rerun.py`); `results` gathers the result bundles and the failed snapshots' images of the test jobs that failed;
  `passed` (`scripts/ios-legs.py`) is the run's one verdict: it checks that every job and every UI leg of the suite
  passed and writes the `passed` output that `release.yml`'s publish checks.
  The trigger selects the suite of the UI legs:

  | Trigger | Suite | UI legs |
  |---|---|---|
  | a push to main or `ci/**`, a pull request (path-filtered) | smoke | `ui-smoke-phone` and `ui-smoke-tablet` (`build-ios.sh smoke`: the smoke set, a job per simulator) |
  | each night on main (03:17 UTC), a run by hand, a release whose commit has no green full run | full | `ui-phone-1`, `ui-phone-2`, `ui-tablet-1` and `ui-tablet-2` (`build-ios.sh ui`: the UI plan per simulator, each in two shares of its test classes) |

  The two suites have the same other jobs and the same gate: a UI test that passes only on its retry fails its
  leg. Only the scope of the lint's analyzer follows the trigger, as above. The coverage floors come from the Unit
  plan alone, so each push checks them. A run of one suite does not cancel a run of the other suite, and a full run
  by hand and the nightly run do not cancel each other. With free Macs, a push with no changed Swift source takes
  about 35 min, and the analysis of the changed sources adds to it. A full run takes about 100 to 130 min: `lint`
  (about 40 min, the full analysis included) starts after the unit jobs and waits for a Mac while the UI legs run.
  The wait for Macs, shared with all other runs, adds to each time.

  ```sh
  gh workflow run ios --ref main                      # the full suite by hand, on main's head (-f suite=smoke: the smoke set)
  gh run list --workflow ios.yml --event schedule -L 5   # the nightly runs and their result
  ```

  A red nightly run is a bug on main: fix it at once, as a red push run.
- `ios-release.yml`: a release tag's signed iOS build, uploaded to TestFlight, and dry runs by hand or from `ci/**`
  pushes ([docs/ios-release.md](ios-release.md)).
- `lint.yml` (path-filtered to the workflows, the scripts, the Git hooks, their linters' settings,
  `packaging/release/pins.env`, `build/patches/` and the cookbook): `scripts/lint.sh`, which runs actionlint over the
  workflows and shellcheck over `scripts/*.sh`, `scripts/lib/*.sh`, `.githooks/*`, the cookbook's scripts and every
  `run:` block, both pinned and checksum-verified, then `scripts/check-empty-arrays.py` (no bash script expands an empty
  array in a way that macOS's bash 3.2 refuses), a parse of each patch in `build/patches/`, the cookbook's layout check
  (`scripts/check-cookbook.sh`) and node runs, the scripts' self-tests and the pre-commit hook's test. Run it locally the
  same way.
- `push-relay.yml` (path-filtered to `push-relay/`): the tests of the push relay under Node. It deploys nothing.
- `conformance-gate.yml`: the suite's self-tests and catalog coverage gate.
- `dependabot-lock-edges.yml` (Dependabot's cargo pull requests, which it opens for security updates): puts back the
  `Cargo.lock` edges the update moved, with no person involved. It runs the base branch's
  `scripts/repair-dependabot-lock.py`, never anything of the pull request, whose commit is data: one that changes more
  than `Cargo.lock` and `Cargo.toml` files is left alone, and cargo only resolves it. A read-only job repairs the lock
  and a second one, which runs no cargo, commits it to the branch. A push with the workflow's token starts no
  workflow, so that job then dispatches the workflows a `Cargo.lock` change starts (the script's `WORKFLOWS`, which
  its self-test holds to the workflows' triggers) on the branch, and cancels the runs of Dependabot's own commit once
  every dispatch is in. The repair commit carries `[dependabot skip]`, so Dependabot still rebases the pull request,
  and each rebase is repaired again. A dispatched run builds what the update pulled in with the rights its workflow
  asks for, not with the read-only token of Dependabot's own run, so those workflows stay read-only and free of
  secrets and environments; the script's self-test holds them, and the two Dependabot workflows' own safeguards, to
  that. GitHub blocks `pull_request_target` in public repositories unless an Actions event policy of the repository
  allows it: the repair needs one that allows this workflow file.
- `dependabot-lock-checks.yml` (the runs the workflow above dispatches): GitHub shows no dispatched run's checks on a
  pull request, so this reports each of those runs on the repaired commit as a commit status named after its workflow
  (`linux`, `android`, ...), pending and then the run's result, with a link to the run. The status is the state of
  the newest dispatched run of that workflow on the commit, so a re-run or a second dispatch turns it pending again.
  Those statuses are the repaired pull request's checks: there is one per workflow, not one per job, and a required
  check on such a pull request has to name a workflow. A dispatched run builds the branch as pushed, not its merge
  with `main`.
- `reference-macos.yml` (PRs that change `conformance/`, and by hand): the suite against upstream's macOS release.
  The protocol, cli and behaviors layers run in shards and the ui layer in its own job ([Sharded suite](#sharded-suite));
  by hand, the `layer` input runs only some layers and `tests` only the test paths or node ids it names, in one job.

### CI caches

The repository has 10 GB of Actions cache. Above that, GitHub removes the entries used least recently, and a job
whose cargo cache is gone builds its dependencies again, 5 to 15 minutes more. All the caches one main push uses must
fit at once, so one job saves each cache. The table uses November 2026 measurements for Cargo and Gradle.
The vendor sizes estimate the budget after the Zig object files leave the cache:

| cache | saved by | read by | size |
|---|---|---|---|
| cargo `linux` | `linux.yml` `linux` | `cross-platform.yml`'s Ubuntu leg | 1.7 GB |
| cargo `crates` | `cross-platform.yml` `crates`, macOS and Windows | | 1.5 and 1.65 GB |
| cargo `conformance-windows` | `cross-platform.yml` `windows build (release)` | `release.yml`'s Windows build | 0.7 GB |
| cargo `android` | `android.yml` `app` | `emulator`, `release.yml`'s Android build | 0.7 GB |
| cargo `ios` | `ios.yml` `core` | `core-tests`, `ios-release.yml`, `release.yml`'s iOS build | 0.6 GB |
| vendor `ubuntu-26.04` | `linux.yml` `linux` | `headless-e2e`, `cross-platform.yml`'s Ubuntu leg and `origin-build` | about 0.17 GB |
| vendor `arch` | `linux.yml` `wpe` | the other jobs in its container | about 0.17 GB |
| pacman `arch-packages` | `linux.yml` `wpe`, on every ref | the other jobs in its container | about 0.26 GB |
| the WPE bindings' inputs | `linux.yml` `wpe`, on every ref | | about 0.01 GB |
| vendor `windows-2025` | `cross-platform.yml` `crates` | `windows build`, `release.yml`'s Windows build | about 0.18 GB |
| vendor `macos-26` | `cross-platform.yml` `crates` | | about 0.15 GB |
| vendor `android` | `android.yml` `app` | `emulator`, `release.yml`'s Android build | about 0.23 GB |
| vendor `xcode-27` | `ios.yml` `core` | the other `ios.yml` jobs, `ios-release.yml`, `release.yml` | about 0.20 GB |
| Gradle | `android.yml` `app` (setup-gradle) | `emulator`, `release.yml`'s Android build | 0.15 GB |
| the upstream reference | `reference-macos.yml` run by hand on main | its PR runs | one upstream release |
| the iOS core | `ios.yml` `core` | | 0.05 GB for each |

The new budget is about 8.6 GB, including the finished libraries.
The exclusions remove about 0.5 GB of Zig object files.
The first main run supplies the measured vendor sizes.

The pacman cache holds the package files and sync dbs that the Arch container jobs install from the Arch Linux
Archive snapshot. Its key is the snapshot, the image's packages and the package list, so a job does not need the
archive while they do not change. A miss downloads from the archive, then from its official mirror. A branch run also
saves the entry, but only on a miss: it reads main's entry first, so it saves only when main has none for its key.

The cache of the WPE bindings' inputs holds what `scripts/gen-wpe-bindings.sh` keeps in the vendor root. Its key is the
script's `--print-key`, which a change of other pins does not move. While the key does not change, the bindings check
uses no host.

A workflow step installs Ubuntu packages with `scripts/apt-install.sh`, not with `apt-get`. The script reads only
Ubuntu's own repositories, tries again after a failure, and does nothing for a package that the image has. Thus an
outage of the other repositories on the runner image (Microsoft's, for example) does not fail the job.

The saved cargo caches are those that save the most time on each workflow's longest path; the other
jobs build their dependencies in each run (`conformance build (release)` then takes about as long as the `linux` job its
shards also wait for). Each job that uses a cargo cache runs `scripts/ci-rust-toolchain.sh` before it. The script
keeps only the toolchain that `rust-toolchain.toml` pins: rust-cache puts the rustc of each installed toolchain into
its key. Without the script, a runner image with a newer stable gives a second key, a cache miss, and a second entry
of the same size.

A vendor cache holds the prepared prefixes, pinned Zig, package archives (`zig-cache-*/p/`), and complete library installs.
The path list selects the vendor children, excludes `zig-cache-*`, then selects `zig-cache-*/p` separately.
It does not select the vendor root, because tar archives a selected directory recursively.
It excludes Zig's `o/`, `h/`, `z/`, and `tmp/` directories.
Zig's object cache helps only inside one job and on a developer host.
The library store supplies cross-run reuse ([Native dependencies](#native-dependencies)).
An explicit `ZIG_LIBC` disables the store because its SDK identity is unknown.
The build still uses that libc file and compiles with Zig.
The vendor key hashes the store code, SDK probe, build plan, and `.cargo/config.toml`.
When these inputs change, the first main run saves a new vendor entry with the new library installs.
The vendor key does not include the host SDK identity.
If a runner image changes the default Xcode, MSVC, or Windows SDK, the library store correctly misses.
Actions cannot replace the entry under its existing primary key, so later runs can repeat the Zig build.
A change to a hashed input gives a new vendor key and restores reuse across runs.
This limit affects build time, not the correctness of the library.
A job that reads another job's vendor cache builds its other targets again in each run:
`cross-platform.yml`'s Ubuntu leg cross-builds aarch64 Linux and x86_64 macOS from the x86_64 Linux entry of `linux`,
1.5 to 2.5 minutes each. `release.yml`
and `ios-release.yml` save no cache: a tag's caches serve only that tag. Before a job saves another cache, make sure
that it fits: `gh api 'repos/{owner}/{repo}/actions/cache/usage'` after a main run gives the total, `gh api
'repos/{owner}/{repo}/actions/caches'` each entry.

### Windows viewer

The suite's `posix-origin` tests attach a Windows viewer to a Linux origin: `ngterm-headless` of the same commit, built
by `origin-build`, behind an `sshd` in WSL 2 (`conformance/tools/setup-wsl-origin.ps1`). The harness's side is in
conformance/README.md.

The setup of WSL 2 fails or hangs on some runners, so the job has up to three attempts, each on a fresh runner:

- An attempt marks that it began after the setup and before the first test. The next one starts only when no earlier
  attempt began. So a failed setup gets another runner, and a failed test, a hung test or a lost report never does.
- `windows-origin-report` judges the first attempt that began (`conformance/tools/origin_attempt.py`). It is red when
  that attempt left no report, when `run-windows.sh` failed in it, or when no attempt began. After a partial re-run of
  the workflow, it judges the last run attempt that began tests.
- The attempts are `continue-on-error`: look at `windows-origin-report` for the verdict.

The tests run on the instrumented stage, and `windows-report-cov` joins their coverage to the shards'.

### Sharded suite

CI builds each stage once and runs the suite on it in shards, side by side: a build job (`conformance-build` in
`linux.yml`, `windows-build` in `cross-platform.yml`) stages the release build and another (`conformance-build-cov`,
`windows-build-cov`) the instrumented one (`run-linux.sh --build-only`, `run-windows.sh --build-only`), each kept as
an artifact; every leg (a login shell on Linux, the coverage run, Windows) then runs as the shards of its matrix
(`--stage DIR --shard I/N`), which build nothing; and a report job (`conformance-report`, `windows-report`) joins a
leg's shards with `conformance/tools/merge_shards.py`. The instrumented build's shards and report are jobs of their
own (`conformance-cov`, `conformance-report-cov`, `coverage-windows`, `windows-report-cov`): a build that fails
takes only its own stage's shards and report with it, and the ratchet's report does not wait for the coverage run.
`reference-macos.yml` builds nothing: its `reference` matrix runs the protocol, cli and behaviors layers in shards
beside the ui layer's job, and its `report` job joins the shards and holds `--must-pass live-sessions` over them.

- A stage travels as a tar made by `conformance/tools/stage-archive.sh`, which keeps the programs' mode bits and
  their modification times whole: the live sessions' server takes its staged build id only for a binary of the
  time, to the nanosecond, the id was written for. `stage-archive.sh unpack` refuses a stage whose id no longer
  names its binary, so a shard never runs a build that verifies no id.

- The split is by test file, made by every shard itself from the whole collection
  (`conformance/agterm_conformance/shards.py`): no list of files exists, so a new test file lands in a shard by
  itself. A file's tests stay together and in order, so tests that share a module's instance or rely on the test
  before them in their file run as in a whole run. No test may rely on another file's.
- The files are balanced by their recorded seconds: `conformance/shard-weights-linux.txt`, `shard-weights-windows.txt`,
  and `shard-weights-macos.txt` for the reference (no ui layer). All legs of a platform use its one table. The split
  gives the heaviest file first, each to the shard with the least seconds.
- A new file has no weight. The split then uses its number of tests times the mean seconds per test of the files with a
  weight. This is only a guess: one file whose tests are slow can move a shard by 10 minutes or more. No test is
  lost, but a shard can run into its time limit.
- `conformance/selftests/test_shards.py` fails when more than 10% of the test files have no weight. Measure again when
  it fails, when you add a file that runs for some minutes, or when the table in a joined report shows shards that are
  far apart. Take a run of the whole suite, and give the reports of all its legs. The tool uses the mean of the
  reports, so more runs give a better table:

  ```bash
  gh run download RUN -p 'rust-linux*-conformance' -D DIR          # linux.yml
  conformance/tools/shard_durations.py DIR/*/nodeids.jsonl --write conformance/shard-weights-linux.txt
  gh run download RUN -p 'rust-windows*-conformance' -D DIR        # cross-platform.yml
  gh run download RUN -p 'reference-macos-*.[0-9]' -D DIR          # reference-macos.yml, a run of all layers
  ```

- Keep each shard at least 20% below the `timeout-minutes` of its job. The sum of the test seconds divided by the number
  of shards is the best possible time. Add a shard only when that time, plus about 2 minutes for the steps before the
  tests, is above this value.
- A shard judges the listed ids it ran, so a red one fails that shard's job, with its log, traces and report
  (`<leg>-conformance-shard-<I>` artifact, kept three days). The report job judges the ratchet on the joined report,
  whole: it fails when a shard left no report, when the shards are not every part of one split, or when a test is in
  two of them, so no listed id goes unjudged. A `--must-pass` capability is held over all the shards: each holds its
  own tests, the report job the capability no test requires or none passed for.
- The joined report keeps the unsharded job's artifact name (`rust-linux-conformance`, `rust-linux-zsh-conformance`,
  `rust-linux-fish-conformance`, `rust-linux-coverage-conformance`, `rust-windows-conformance`,
  `rust-windows-coverage-conformance`): `report.md`, `nodeids.jsonl`, `junit.xml` (a test suite per shard),
  `pytest.log`, `traces/`, on Windows `instances/`, and each shard's own files under `shards/<I>/`.
- A coverage leg's shards each write their lcov; the report job joins them (a line run in any shard counts as run)
  into the same `coverage/` and `e2e-coverage-desktop-<platform>` artifact and holds the same floors.
- To change the number of shards, change a job's `shard` list and the `/N` of its run steps together; a mismatch
  fails the report job.

The local runners run the whole suite unsharded, as before.

## Layout

- `crates/`: the Cargo workspace (crate map in [AGENTS.md](../AGENTS.md)).
- `conformance/`: the suite, its catalog of upstream's commands, the ratchet lists `rust-passing.txt` and
  `rust-passing-windows.txt`; `coverage/`: the apps' programs for the e2e coverage report (`apps.toml`) and their
  e2e floors (`e2e-floor-<app>-<platform>.txt`).
- `build/`: `pins.env`, the ghostty-vt, gir, calloop, GPUI and portable-pty patches, the bundled skill's patches over
  upstream's.
- `vendor/`: the patched GPUI, calloop and portable-pty crates, recreated by the vendor scripts (an edit there goes back into its
  patch).
- `.githooks/`: the repository's Git hooks ([Git hooks](#git-hooks)).
- `scripts/`: native builds, staging, `run-gpui-dev.sh`, the lint report, the Linux web engine runtime's packaging, the
  AppArmor profile installer, the Windows installer's build and check, the Windows smoke checks.
- `cookbook/`: installable `ngtermctl` recipes, one directory each, indexed in its README; its CONTRIBUTING.md has the
  rules `scripts/check-cookbook.sh` enforces.
- `push-relay/`: the relay of the phone alerts ([Phone alerts](#phone-alerts)), a Cloudflare Worker.
- `mobile/android`, `mobile/ios`: the mobile apps over `crates/ngterm-mobile`, each with its `DESIGN.md`.
- `packaging/linux/apparmor/`: ngterm's AppArmor profile (WebKit's sandbox on Ubuntu).
- `packaging/windows/`: the Windows installer's WiX source.
- `resources/`: the agent-status hooks and agent skill the app installs (the skill at `resources/skills/ngterm`,
  upstream's `plugins/agterm/skills/agterm` plus `build/patches/skill-ngterm`), and ngterm's PowerShell integration
  (`shell-integration/pwsh`), which live sessions load; the app icon in every form (`icons/`, its README says where
  each goes).
- `docs/plans/`: implementation plans.
- `.upstream/agterm`, `.upstream/herdr`: read-only reference clones, git-ignored through `.git/info/exclude`. When
  missing: `git clone --depth 1 --branch v0.47.2 https://github.com/umputun/agterm .upstream/agterm` (the parity tag;
  the sync skill moves it), and `HERDR_REPO` checked out at `HERDR_REV` from `build/pins.env`.
