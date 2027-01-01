//! Host seams of ngterm: what the platform-neutral core and control server need from a frontend.
//!
//! - [`MainLoop`]: posts work to the thread that owns the app state (the GPUI main thread in `ngterm-gpui`).
//! - [`Surface`]: one live terminal (libghostty-vt in the frontend's terminal element), owned on the main thread.
//! - [`SessionHost`]: the daemons that keep live sessions alive across app restarts (the session server's).
//! - [`ProcessLauncher`]: starts helper processes (overlay programs, hooks, custom commands).
//! - [`ShellCommand`]: the shell a user's command line runs through, per OS ([`command_line`]).
//! - [`ActivitySource`]: reads whether someone uses this machine (its display, its lock, its last input).
//! - [`ProcessTable`]: reads the process table (a pane's foreground program for the tree and the restore capture).
//!
//! In-memory fakes of each live in [`fakes`] behind the `fakes` feature.

use std::fmt;
use std::io;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub mod command_line;
#[cfg(any(test, feature = "fakes"))]
pub mod fakes;

pub use command_line::ShellCommand;

/// A unit of work for the main thread, run with the state the main loop owns.
pub type MainTask<S> = Box<dyn FnOnce(&mut S) + Send + 'static>;

/// The main loop is gone: the task was dropped without running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MainLoopClosed;

impl fmt::Display for MainLoopClosed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the main loop has shut down")
    }
}

impl std::error::Error for MainLoopClosed {}

/// The thread that owns the app state `S`. Any thread may post; tasks run one at a time, in posting order, on the
/// owning thread. A task accepted by [`MainLoop::post`] may still be dropped unrun if the loop shuts down first, so a
/// caller waiting on a task's answer must treat a dropped reply channel as "closed".
pub trait MainLoop<S>: Send + Sync {
    /// Queues `task` for the main thread.
    ///
    /// # Errors
    ///
    /// [`MainLoopClosed`] when the loop no longer accepts work; `task` is dropped unrun.
    fn post(&self, task: MainTask<S>) -> Result<(), MainLoopClosed>;

    /// Queues `task` for the main thread once `delay` has passed: a timer on the loop, for debounced work (snapshot
    /// writes, `tree.changed`). A loop that shuts down first drops the task unrun.
    ///
    /// # Errors
    ///
    /// [`MainLoopClosed`] when the loop no longer accepts work; `task` is dropped unrun.
    fn post_after(&self, delay: Duration, task: MainTask<S>) -> Result<(), MainLoopClosed>;
}

/// The last command line of a terminal, as its shell reports it (OSC 133).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandLine {
    /// `None` for one that started before the first report.
    pub started: Option<Instant>,
    /// `None` while it runs, and in a shell that reports nothing.
    pub end: Option<CommandEnd>,
    /// The shell reported [`HANGUP_REPORT`], and no start and no exit code came after it.
    pub hung_up: bool,
    /// The earliest start of a program of this line: `started`, or that of the first of the lines directly before that
    /// Ctrl-Z can have ended, because this line can be the `fg` of their program.
    pub program_since: Option<Instant>,
    /// When the reports began to be read. A program that is older ran before, so no start of its line was seen. `None` if
    /// each report was read.
    pub read_since: Option<Instant>,
    /// The lines before that a prompt with no exit code ended, oldest first.
    pub outer_lines: Vec<OuterLines>,
    /// The line directly before is the last of `outer_lines`.
    pub follows_outer: bool,
    /// The start came with the text of the line, as from fish 4.0.1 and later, which report the code 0 for Ctrl-Z.
    pub with_text: bool,
    pub first_end: FirstEnd,
}

/// Lines in a row that a prompt with no exit code ended. A shell in a program can draw that prompt, so a program that
/// started in them can still run, and can have sent each later line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OuterLines {
    pub since: Instant,
    pub last_prompt: Instant,
}

/// The output of a program can hold any number of marks.
const MAX_OUTER_LINES: usize = 64;

/// [`CommandLine::end`] as each copy of the line gets it, also one from before that end, and after later lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FirstEnd(Arc<OnceLock<CommandEnd>>);

/// The code that zsh reports before a hangup ends it (Ghostty patch 0007): 65536 + [`HANGUP_CODE`]. No program has it.
pub const HANGUP_REPORT: i32 = 65_536 + HANGUP_CODE;

/// 128 and the number of SIGHUP.
const HANGUP_CODE: i32 = 129;

/// 128 and the numbers of the signals that stop a program and let it go on, on Linux and on macOS. None of them ends one.
const STOP_CODES: RangeInclusive<i32> = 145..=150;

/// More than a program can seem to start too early against the marks: a process table tells the start in steps of up to
/// 16 ms, and a mark gets its time when the app reads it.
const START_ERROR: Duration = Duration::from_millis(50);

/// More than the report of a start can come late: a program that started this much before it can still be of that line.
/// The shell sends it first, but the app can read it after the program runs.
const REPORT_DELAY: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandEnd {
    pub at: Instant,
    /// The exit code, if the shell told one.
    pub code: Option<i32>,
}

impl CommandLine {
    /// The shell reports a start, `with_text` if it told the text of the line. fish 4 with an integration reports a second
    /// start, with no text, for one command line.
    pub fn start(&mut self, at: Instant, with_text: bool) {
        if self.started.is_some() && self.end.is_none() {
            return;
        }
        let stopped = self.end.filter(|end| self.can_be_stop(*end)).and(self.program_since);
        let follows_outer = self.keep_outer_line();
        *self = Self {
            started: Some(at),
            program_since: Some(stopped.unwrap_or(at)),
            read_since: self.read_since,
            outer_lines: std::mem::take(&mut self.outer_lines),
            follows_outer,
            with_text,
            ..Self::default()
        };
    }

    /// Adds this line to `outer_lines` if a prompt with no exit code ended it.
    fn keep_outer_line(&mut self) -> bool {
        let prompt = self.end.filter(|end| end.code.is_none());
        let (Some(since), Some(prompt)) = (self.program_since, prompt) else {
            return false;
        };
        if let Some(lines) = self.outer_lines.last_mut().filter(|_| self.follows_outer) {
            lines.last_prompt = prompt.at;
            return true;
        }
        if self.outer_lines.len() == MAX_OUTER_LINES {
            self.outer_lines.remove(0);
        }
        self.outer_lines.push(OuterLines {
            since,
            last_prompt: prompt.at,
        });
        true
    }

    /// The shell reports an end or draws a prompt. Only the first report has the exit code of the command line.
    pub fn finish(&mut self, mut end: CommandEnd) {
        match end.code {
            Some(HANGUP_REPORT) => {
                self.hung_up = true;
                end.code = Some(HANGUP_CODE);
            }
            Some(_) => self.hung_up = false,
            // a zsh that exits can draw its prompt again
            None => {}
        }
        let end = *self.end.get_or_insert(end);
        let _ = self.first_end.0.set(end);
    }

    /// Whether this line ended, also after this copy was made.
    #[must_use]
    pub fn has_ended(&self) -> bool {
        self.first_end.0.get().is_some()
    }

    /// The end of the program that started at `program` and ran when this copy was made, if the marks prove one. The end of
    /// this line is that of its own program only. One that started before the line, or in `outer_lines`, has a shell
    /// in it that sent this line, or this line is the `fg` of an older job. One that started at the end or after it is of a
    /// later line. A program can still run after an end with no code, which is the prompt of a shell in it, and after Ctrl-Z
    /// if a later line `followed`, which can be `fg`.
    #[must_use]
    pub fn program_end(&self, program: Instant, followed: bool) -> Option<CommandEnd> {
        let end = *self.first_end.0.get()?;
        let latest = program + START_ERROR;
        let own = self.program_since? <= latest && latest <= end.at;
        let outer = self
            .outer_lines
            .last()
            .is_some_and(|lines| program <= lines.last_prompt);
        (own && !outer && end.code.is_some() && !(followed && self.can_be_stop(end))).then_some(end)
    }

    /// Whether a program that started at `program` can have the foreground now. Only a program of the line that runs can,
    /// and one of `outer_lines`, which has a shell in it. The reports tell nothing before the first start, because a shell
    /// can report its prompts only, and nothing about a program that started before they were read.
    #[must_use]
    pub fn can_hold_foreground(&self, program: Instant) -> bool {
        let Some(since) = self.program_since.filter(|_| self.saw_start(program)) else {
            return true;
        };
        let latest = program + REPORT_DELAY;
        let own = since <= latest
            && self
                .first_end
                .0
                .get()
                .is_none_or(|end| end.code.is_none() && program <= end.at);
        let outer = |lines: &OuterLines| lines.since <= latest && program <= lines.last_prompt;
        own || self.outer_lines.iter().any(outer)
    }

    /// Whether the reports were read when a program started at `program`.
    #[must_use]
    pub fn saw_start(&self, program: Instant) -> bool {
        self.read_since.is_none_or(|since| since <= program)
    }

    fn can_be_stop(&self, end: CommandEnd) -> bool {
        end.code
            .is_some_and(|code| STOP_CODES.contains(&code) || (self.with_text && code == 0))
    }
}

/// How much of a terminal's text [`Surface::read_text`] returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextScope {
    /// The visible screen (the viewport).
    Screen,
    /// Scrollback plus the screen.
    All,
}

/// How a paste started by [`Surface::paste_clipboard`] stands (upstream's `PasteOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteOutcome {
    /// Not ended: the paste waits for the frontend, or files or an image are still copying.
    Running,
    /// The paste inserted its text, or nothing when the clipboard held nothing usable.
    Pasted,
    /// The paste inserted nothing, for this reason.
    Refused(String),
}

/// One live terminal: a libghostty surface with its shell, owned by a session pane on the main thread (upstream's
/// `TerminalSurface` plus the `GhosttySurfaceView` I/O the control commands reach).
pub trait Surface {
    /// The stable per-surface identity baked into the shell as `NGTERM_PANE_ID`; empty for a surface spawned with
    /// no pane identity (overlay, quick terminal).
    fn pane_token(&self) -> &str;

    /// Whether the terminal exists (the libghostty surface was created and its program spawned), as opposed to the
    /// widget merely occupying a pane slot while creation waits for a nonzero size.
    fn is_realized(&self) -> bool;

    /// Whether the pane is attached through a [`SessionHost`] daemon rather than owning its shell.
    fn is_live_session(&self) -> bool;

    /// Whether the daemon of a live pane answered the pane's first attach: until then the daemon may not exist.
    /// An attach that failed is answered too. False for a pane that is not live.
    fn live_session_answered(&self) -> bool;

    /// Reassigns a split survivor to the primary role, so its pwd and title reports reach the session's main fields.
    fn promote_to_primary(&mut self);

    /// Types `text` into the terminal as keystrokes through the keyboard's own path, never as a paste (upstream's
    /// `inject(text:)`): each printable run as key text, each line ending (`\n`, `\r`, `\r\n`) as one Return
    /// keypress, and a final Return after text sent only after `ngterm_core::keystrokes::SUBMIT_GAP`. False when the
    /// terminal is not realized, so nothing was queued.
    fn type_text(&mut self, text: &str) -> bool;

    /// The terminal's text for `scope`, trailing blank rows included; an empty string for a blank screen. `None` only
    /// when the surface is not realized or the read failed.
    fn read_text(&self, scope: TextScope) -> Option<String>;

    /// The current selection's text; `None` with no or an empty selection, or no realized terminal.
    fn read_selection(&self) -> Option<String>;

    /// The cursor's zero-based column; `None` when the terminal is not realized or the geometry cannot be trusted
    /// (upstream's `readCursorColumn`).
    fn cursor_column(&self) -> Option<u32>;

    /// Runs a libghostty binding action on this terminal (`paste_from_clipboard`, `select_all`, `start_search`,
    /// `search:<needle>`, `navigate_search:next`, `end_search`, `increase_font_size:1`, ...). False when the terminal
    /// is not realized, so nothing ran.
    fn binding_action(&mut self, action: &str) -> bool;

    /// Pastes the standard clipboard as Ctrl+V does (`session.paste`): the ticket whose end
    /// [`Surface::paste_outcome`] reports, `None` when the terminal is not realized, so nothing ran.
    fn paste_clipboard(&mut self) -> Option<u64>;

    /// How the paste of `ticket` stands; `Refused("session not realized")` for a ticket this surface never issued: a
    /// replaced pane keeps its token, so its new surface gets the old surface's ticket.
    fn paste_outcome(&mut self, ticket: u64) -> PasteOutcome;

    /// Pastes `text` as a paste and never reads the clipboard (`session.paste.text`, upstream's `insertPasted`): the
    /// terminal's paste encoder frames it when the program set bracketed paste, and replaces ESC and the other
    /// control bytes, so the text cannot end the frame early. `Err` with the reason when the pane takes no paste
    /// now: `session not realized`, another machine leads it, or an earlier paste still copies.
    ///
    /// # Errors
    ///
    /// The reason the pane took no paste; nothing was written then.
    fn paste_text(&mut self, text: &str) -> Result<(), String>;

    /// The pid of the terminal's foreground process; `None` when not realized or unknown.
    fn foreground_pid(&self) -> Option<u32>;

    /// The last command line of the terminal, read past the main loop: a report counts as soon as it arrives.
    fn command_line(&self) -> CommandLine;

    /// The terminal's live font size in points; `None` when not realized (upstream's `currentFontSize`).
    fn font_size(&self) -> Option<f64>;

    /// The cell the terminal draws, width and height in the frontend's logical pixels (upstream's points); `None` when
    /// not realized or unknown (upstream's `cellSize()`, which sizes a HUD panel).
    fn cell_size(&self) -> Option<(f64, f64)>;

    /// Frees the libghostty surface and its shell. Taking the box makes a second teardown impossible.
    fn teardown(self: Box<Self>);
}

/// A failure of a [`SessionHost`] operation, with the host's own message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostError(pub String);

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HostError {}

/// One live-session daemon as the host lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSessionRecord {
    /// The daemon's name (derived from the pane identity).
    pub name: String,
    /// Attached clients; `None` when the host reported none.
    pub clients: Option<u32>,
    /// The pid of the shell the daemon runs; `None` once that shell has ended.
    pub leader_pid: Option<i32>,
    /// When the daemon started, in whole seconds since the Unix epoch.
    pub created_at: Option<u64>,
    /// The daemon runs under a session host of an earlier login than this process's (upstream's `staleHost`
    /// placement): new sessions there fail on macOS, and a reset moves it to the current one.
    pub earlier_host: bool,
    /// The daemon runs under a session server of an older protocol, which refuses this host's attach: it predates the
    /// session server change whatever its creation time, so a reset offers it as outdated.
    pub outdated_server: bool,
}

/// A daemon's own terminal as the host reads it (upstream's `ZmxScreen`): its grid, the cursor and the text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveScreen {
    /// Counts the daemon's screen changes.
    pub revision: u64,
    pub columns: u32,
    pub rows: u32,
    /// Zero-based, in the active screen.
    pub cursor_column: u32,
    /// Zero-based, in the active screen.
    pub cursor_row: u32,
    /// The alternate screen is active.
    pub alternate: bool,
    /// The screen's text, verbatim: one line per row, trailing blank rows included.
    pub text: String,
}

/// What a kill actually did. Only [`KillOutcome::Killed`] means the shell is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillOutcome {
    /// The daemon and its shell were killed.
    Killed,
    /// Only a stale socket was removed; no daemon answered on it.
    StaleSocket,
    /// The kill failed, with the host's first line of output.
    Failed(String),
}

/// One process of a terminal's foreground job, as a sweep matches it again later: by pid AND start time, so a pid the
/// kernel recycled meanwhile is never signalled (upstream's `ProcessRecord`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProcessRecord {
    pub pid: i32,
    /// When the process started, in the platform's own clock (Linux: clock ticks since boot; macOS: microseconds since
    /// the epoch; Windows: its creation `FILETIME`).
    pub started: u64,
    /// Its process group; on Windows, which has none, the process itself.
    pub group: i32,
    /// The foreground process group of its controlling terminal; zero or negative without one (always on Windows).
    pub foreground: i32,
}

/// The daemons that keep live sessions running while no app is attached (the session server's). Called from the main
/// thread and from worker threads, hence `Send + Sync`.
///
/// A confirmed [`SessionHost::kill`] or [`SessionHost::kill_batch`] also hangs up the foreground job the killed
/// daemon's shell leaves running, as closing a terminal would have (upstream's `ProcessSweeper`): the daemon signals
/// only the shell's own process group, and a pane's program runs in another. A member of that job that is stopped is
/// then continued, so it acts on the hangup (upstream's `ProcessResume`).
pub trait SessionHost: Send + Sync {
    /// Whether the host binary is staged and usable.
    fn is_available(&self) -> bool;

    /// Every daemon in this instance's namespace.
    ///
    /// # Errors
    ///
    /// The listing could not be read or parsed. That is not an empty namespace: a caller must not act on it as one.
    fn list(&self) -> Result<Vec<LiveSessionRecord>, HostError>;

    /// [`SessionHost::list`] within `timeout` rather than the host's own call timeout, for a caller on a deadline
    /// (the quit capture).
    ///
    /// # Errors
    ///
    /// As [`SessionHost::list`]; a listing that outran `timeout` is one that could not be read.
    fn list_within(&self, timeout: Duration) -> Result<Vec<LiveSessionRecord>, HostError>;

    /// Kills the daemon `name`; `force` also removes a stale socket.
    fn kill(&self, name: &str, force: bool) -> KillOutcome;

    /// The daemon's own screen for `name`, with scrollback when `all`. It always has the leader's layout, so a caller
    /// must not fall back to a pane's own surface when the read fails while the daemon may still run: that layout is
    /// the thing in doubt. Only a leader whose daemon has ended (gone from [`SessionHost::list`], or listed with no
    /// leader) reads its own surface.
    ///
    /// # Errors
    ///
    /// The read failed for any reason, an unknown name and a host without the query included; never a blank screen.
    fn screen(&self, name: &str, all: bool) -> Result<LiveScreen, HostError>;

    /// Queues `bytes` as typed input to `name` without taking the lead. Never retried by the host: a second attempt
    /// after an unclear failure would type twice.
    ///
    /// # Errors
    ///
    /// The daemon did not queue the bytes.
    fn type_input(&self, name: &str, bytes: &[u8]) -> Result<(), HostError>;

    /// Kills every daemon of `names` in one forced batch (the pane finalizer and the reset's launch kill). The result
    /// is diagnostic only: a batch failing part-way has already reached some daemons.
    fn kill_batch(&self, names: &[String]) -> bool;

    /// Gives the daemons of `names` up with no call to them: an attach of this process that has yet to create one ends
    /// it. For panes that are gone while the host does not answer.
    fn disown(&self, _names: &[String]) {}

    /// The foreground job of the terminal the shell `shell` leads, for a caller that waits for it to end; empty when
    /// the shell holds its own foreground. `None` when the process table cannot be read: a caller waiting for the job
    /// must not take that for "no job".
    fn foreground_job(&self, shell: i32) -> Option<Vec<ProcessRecord>>;

    /// Whether any process of `job` still runs, or one that joined its process group later, as a child that a member
    /// started; an unreadable table counts as running.
    fn job_running(&self, job: &[ProcessRecord]) -> bool;

    /// Kills what is left of `job` (SIGKILL), with what joined its process group later, for a restart whose old program
    /// ignored the hangup.
    fn end_job(&self, job: &[ProcessRecord]);
}

/// A helper process to start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchSpec {
    /// The executable, a path or a name looked up in `PATH`.
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Appended to the command line as written after `args` on Windows (`CommandExt::raw_arg`: `cmd`'s quoted command
    /// text, [`ShellCommand::raw_tail`]); one more argument on Unix.
    pub raw_tail: Option<String>,
    /// Variables set on top of the app's own environment.
    pub env: Vec<(String, String)>,
    /// The working directory; the app's own when `None`.
    pub cwd: Option<PathBuf>,
    /// Bytes written to the process's stdin, which is then closed; stdin is null when `None`.
    pub stdin: Option<Vec<u8>>,
    /// Capture the tail of what the process writes to stderr (to a temp file, never a pipe, so a descendant outliving
    /// the app is not killed by a broken pipe) and hand it back on exit; stderr is null otherwise.
    pub capture_stderr: bool,
}

impl LaunchSpec {
    /// A spec running the user's command line `line` through this OS's shell ([`ShellCommand::new`]), with the
    /// rest left empty.
    #[must_use]
    pub fn command_line(line: &str) -> Self {
        let shell = ShellCommand::new(line);
        Self {
            program: shell.program,
            args: shell.args,
            raw_tail: shell.raw_tail,
            ..Self::default()
        }
    }
}

/// A started helper process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchedProcess {
    pub pid: u32,
}

/// How a launched process ended, delivered once, after its stdin was written and closed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessExit {
    /// The exit status, or the number of the signal that ended the process.
    pub status: i32,
    /// The last [`STDERR_TAIL_LIMIT`] bytes the process wrote to stderr, when captured.
    pub stderr_tail: Vec<u8>,
    /// Why writing `stdin` failed, other than the process leaving without reading it (a broken pipe).
    pub stdin_failure: Option<String>,
}

/// How much of a captured stderr comes back (upstream's `CommandFailure.tailLimit`).
pub const STDERR_TAIL_LIMIT: usize = 16 * 1024;

/// Receives a launched process's [`ProcessExit`], on a thread of the launcher's.
pub type ExitHandler = Box<dyn FnOnce(ProcessExit) + Send + 'static>;

/// Starts helper processes (overlay programs, hooks, custom commands) and reaps them.
pub trait ProcessLauncher: Send + Sync {
    /// Starts `spec` detached; the launcher reaps it and calls `on_exit` exactly once. Never calls `on_exit` when the
    /// launch fails.
    ///
    /// # Errors
    ///
    /// The process could not be started.
    fn launch(&self, spec: &LaunchSpec, on_exit: ExitHandler) -> io::Result<LaunchedProcess>;
}

/// What an [`ActivitySource`] knows of the use of this machine. The default, with nothing known, reads as in use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostActivity {
    pub display_asleep: bool,
    pub locked: bool,
    /// The time since the last keyboard or mouse input; `None` when the platform does not tell.
    pub idle: Option<Duration>,
}

/// Reads the use of this machine. The core reads it on the main thread at each commit, so a read must not block.
pub trait ActivitySource: fmt::Debug {
    fn read(&self) -> HostActivity;
}

/// One process as the process table reports it: its id, its parent's, its process group's and its session's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessStat {
    pub pid: i32,
    pub ppid: i32,
    /// The process group id; on Windows, which has no process groups, the process's own pid.
    pub pgrp: i32,
    /// The session id: the pid of the session leader (a terminal's spawned child); zero on Windows, which has no
    /// such sessions.
    pub session: i32,
}

/// Reads the process table for a pane's foreground process (upstream's `sysctl` reads in
/// `Ghostty/ForegroundProcess.swift`). Only ever asked about processes of this app's own terminals.
pub trait ProcessTable {
    /// The argv of process `pid`, each argument decoded lossily (an undecodable byte becomes U+FFFD); `None` when the
    /// process is gone, has no argv (a zombie, a kernel thread) or cannot be read.
    fn argv(&self, pid: i32) -> Option<Vec<String>>;

    /// The ids of process `pid`; `None` when it is gone or cannot be read.
    fn stat(&self, pid: i32) -> Option<ProcessStat>;

    /// When process `pid` started, up to one step of the system's clock (16 ms) too early. `None` when it is gone or cannot
    /// be read. On Linux and macOS, sleep of the system since then makes it too early: [`Instant`] does not count sleep
    /// there. On macOS and Windows, a change of the system clock since then moves it by that change.
    fn started(&self, pid: i32) -> Option<Instant>;

    /// Every live member of process group `pgrp`; empty when none can be read.
    fn group(&self, pgrp: i32) -> Vec<ProcessStat>;

    /// The foreground process group of the terminal process `pid` controls (`tpgid`): how a live pane's foreground is
    /// read through its daemon's shell, whose terminal the pane's own surface does not hold. `None` when the process
    /// is gone, has no controlling terminal, or cannot be read. Windows has no such group: `line`, the last command line
    /// that the shell reported, helps its table to tell the foreground program from one in the background. The others
    /// do not read it.
    fn terminal_foreground(&self, pid: i32, line: &CommandLine) -> Option<i32>;

    /// The working directory of process `pid`; `None` when it cannot be read (another user's process).
    fn working_directory(&self, pid: i32) -> Option<String>;

    /// The absolute path of process `pid`'s image; `None` when it cannot be read or the file is gone (an upgrade
    /// removed it).
    fn executable_path(&self, pid: i32) -> Option<String>;

    /// Process `pid`'s own `PATH` (`Path` on Windows, any case); `None` when its environment cannot be read or has
    /// none.
    fn search_path(&self, pid: i32) -> Option<String>;

    /// A view of this table for one pass over many panes (the `tree`, a restore capture), which the pass reads in
    /// place of this table. A table that lists every process of the system to answer [`ProcessTable::group`] or
    /// [`ProcessTable::terminal_foreground`] (Windows) gives a view that lists them one time for the pass, not one
    /// time for each pane. `None`, the default, when this table's own reads are the pass's.
    fn shared_listing(&self) -> Option<Box<dyn ProcessTable + '_>> {
        None
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
