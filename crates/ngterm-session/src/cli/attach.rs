//! `ngterm-session attach`: the attach contract's client (`super` module docs) as a terminal client of the outer
//! terminal it runs in (`crate::attach_tty`), and the session's reply owner when the server makes it one.
//!
//! One loop owns everything: the outer terminal's input and size changes and the server's stream come to it as events
//! from threads of their own, and it alone queues the outer terminal's output and writes to the server; the output's
//! own thread writes it to the terminal (`crate::attach_tty::output`), and a termination signal leaves the terminal from
//! its own watcher (`crate::attach_tty`). Before it takes the next event, the loop waits for room in the output queue
//! and takes the outer terminal's events and the expiries meanwhile ([`Output::room`]), so the detach key detaches
//! whatever the terminal did not take, and the keys let no more output into the queue. Before it attaches, the loop
//! gives the outer terminal's probe up to [`PROBE_WAIT`] to be answered, so the attach carries its facts; what the user
//! typed meanwhile follows the attach. A viewer's bridge paste waits for the connection's snapshot, since the server
//! takes a paste only in the snapshot's epoch; the keys typed after a waiting paste wait behind it. The server's output
//! reaches the loop within a byte budget ([`OUTPUT_BUDGET`]), so a slow outer terminal holds the stream back and the
//! server resyncs this client, as it would any slow one.
//!
//! A connection that ends without the session's exit (the server stopped, or handed its sessions to a new build and
//! disconnected its clients) is attached again, without creating the session, for up to [`REATTACH_WAIT`]: the outer
//! terminal is reset (`server::snapshot::RESYNC_RESET`) and the new snapshot written, under the lead the client held.
//! The first attach clears the outer terminal first, as zmx's did. Leaving a managed terminal preserves its screen
//! and scrollback while resetting input reports, SGR and colours; an unmanaged terminal gets RIS as well. The
//! session's end sets the close deadline ([`CLOSE_BUDGET`]) as soon as the client learns it: its exit, as the stream's
//! reader reads it ahead of the output still on its way to the terminal; the server's word that the session is gone,
//! asked while the budget holds the reader back from the stream; the server's word that the session was gone for
//! [`REATTACH_WAIT`], asked while the loop still waits on the terminal with the output of a stream that ended without
//! the exit; or a reattach the server refuses as gone, as after the disconnect of a client that did not take its last
//! output in time. The loop then writes the output no longer
//! than [`crate::attach_tty::RESET_SHARE`] before that deadline and ends with the exit status, or as gone when it never
//! read it (`crate::attach_tty` says how the terminal is left).
//! Creation and attachment are one request: there is no ensure/second-attach gap in which an ended command could
//! be replaced with a shell. Reconnects explicitly carry no creation payload (`Loop::reattach`).
//! An attach whose argv is a gone guard (`ngterm_core::live::support::gone_guard_line`: a remote attach's or a pane's
//! reattach) creates nothing ([`Prepared::creation`]): a guard run under a lost session's name would give its exit to
//! the pane that attaches to that session again.
//! A first attach whose connection the server closes before its answer is tried again ([`attach_first`]): the server
//! drops an attach whose request comes past its handshake timeout, as from a client stopped meanwhile.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use ngterm_core::attach_bridge::text::TextChannel;
use ngterm_core::live::shell_integration::{
    DATA_DIRS_VARIABLE, FISH_INTEGRATION_VARIABLE, LoginShell, merged_data_dirs,
};
use ngterm_core::live::support::gone_guard_line;
use ngterm_core::remote::ssh::ATTACH_FAILED;

use super::{Contract, EXIT_OK, default_argv, process_environment, same_variable, variable};
use crate::attach_tty::input::{Held, InputParser, Token};
use crate::attach_tty::owner::{Effects, Outgoing, Relay};
use crate::attach_tty::{CLOSE_BUDGET, Output, Tty, TtyEvent, TtyEvents};
use crate::client::{AttachEvent, AttachReader, AttachWriter, Attachment, Client, ClientError};
use crate::protocol::{
    AttachRefusal, AttachRequest, Clear, ClipboardPaste, ExitStatus, FramingError, Images, LeadRole, Managed,
    SessionSpec,
};
use crate::server::spawn::StartOptions;
use crate::server::{EXIT_FAILED, snapshot};

/// How long the attach waits for the outer terminal to answer the probe.
pub const PROBE_WAIT: Duration = Duration::from_millis(500);

/// How long a cut sequence of the input that may be a key waits for its end before it is taken as typed.
pub const INPUT_QUIET: Duration = Duration::from_millis(50);

/// [`INPUT_QUIET`] while the outer terminal is answering the client: the start of an answer looks like Escape or an Alt
/// chord until its third byte. A key is given up sooner when the next answer comes, as every answer starts with an ESC.
/// A longer pause there types only that start: if the exact rest of an owed answer follows, it is taken as the answer
/// (`attach_tty::input`). What can be that rest waits this long in all, from its first byte, and is then typed.
pub const OWED_KEY_QUIET: Duration = Duration::from_millis(250);

/// How long a cut sequence that may be an answer of the outer terminal waits for its end while one of its shape is due:
/// a pause inside an answer (a slow link) is no key. A cut CSI waits so while the outer terminal is answering the
/// client, as of when the input came, and is then taken as typed; one that starts as the owed cell size does
/// (`ESC [ 6 ;`) waits until that answer is not owed any more. A cut OSC, APC or DCS waits so while any answer is
/// awaited, a clipboard read's too, and is then dropped. A cut CSI with a private prefix waits so at all times, as no
/// key starts so and the terminal reports a new appearance unasked, and is dropped when either holds. Otherwise each
/// waits [`INPUT_QUIET`] and is taken as typed. A framed OSC 52 answer waits for its end however long it takes
/// (`attach_tty::input`).
pub const ANSWER_QUIET: Duration = Duration::from_secs(2);

/// How long a client whose connection ended tries to attach again.
pub const REATTACH_WAIT: Duration = Duration::from_secs(5);

/// How often it tries.
const REATTACH_POLL: Duration = Duration::from_millis(100);

/// The session's output read from the server but not yet written to the outer terminal, past which the reader waits.
pub const OUTPUT_BUDGET: usize = 4 * 1024 * 1024;

/// How often a reader that waits on the output budget asks the server whether the session is gone.
const GONE_POLL: Duration = Duration::from_millis(500);

/// What the first attach writes ahead of its snapshot (zmx's `clear_seq`).
const CLEAR: &[u8] = b"\x1b[2J\x1b[H";

/// What leaving an unmanaged terminal writes (zmx's `restore_seq`): RIS and the default foreground, background and
/// cursor colours.
const RESTORE: &[u8] = b"\x1bc\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\";

/// Upstream zmx patch 0004: leave a managed terminal's output intact, without leaving the program's input reports on.
const MANAGED_RESTORE: &[u8] = b"\x1b[0m\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[?2031l\x1b[?2048l\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\";

fn restore(managed: Option<&Managed>) -> &'static [u8] {
    if managed.is_some() { MANAGED_RESTORE } else { RESTORE }
}

/// `ngterm-session attach <name> [argv]` under `contract`: its exit status.
pub(super) fn run(contract: &Contract, name: &str, argv: Vec<String>, bridge: bool) -> u8 {
    let outcome = Origin::current().and_then(|origin| {
        if bridge {
            prepare_bridge(contract, name, argv, origin)
        } else {
            prepare(contract, name, argv, origin)
        }
    });
    let outcome = outcome.map(|session| {
        let restore = restore(session.managed.as_ref());
        let tty = Tty::open();
        if let Err(error) = tty.leave_on_signal(restore) {
            tracing::warn!(%error, "a termination signal will not restore the terminal");
        }
        let outcome = Loop::new(&tty, session).run();
        let end = tty.output().end();
        // the terminal is left before the message
        tty.leave(end, restore);
        outcome
    });
    let outcome = outcome.unwrap_or_else(|failure| failure);
    if let Some(message) = &outcome.message {
        eprintln!("{ATTACH_FAILED}{message}");
    }
    outcome.code
}

/// How an attach ended: its exit status and complaint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub code: u8,
    pub message: Option<String>,
}

impl Outcome {
    fn ok(code: u8) -> Self {
        Self { code, message: None }
    }

    /// A failed attach's, with status [`EXIT_FAILED`].
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_FAILED,
            message: Some(message.into()),
        }
    }
}

/// The exit status of a client whose session's program ended with `status`.
fn exit_code(status: &ExitStatus) -> u8 {
    match status {
        ExitStatus::Exited { code, .. } => u8::try_from(*code).unwrap_or(EXIT_FAILED),
        ExitStatus::Unknown => EXIT_OK,
    }
}

/// Where an attach runs, which a session it creates is given: its environment and working directory, and the
/// executable started as the server when none runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub env: Vec<(String, String)>,
    pub cwd: Option<PathBuf>,
    pub executable: PathBuf,
}

impl Origin {
    /// This process's (its variables that are not Unicode left out).
    ///
    /// # Errors
    ///
    /// The process's executable cannot be found.
    pub fn current() -> Result<Self, Outcome> {
        Ok(Self {
            env: process_environment(),
            cwd: std::env::current_dir().ok(),
            executable: std::env::current_exe().map_err(|error| Outcome::failed(error.to_string()))?,
        })
    }
}

/// What an attach needs before it touches the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub bridge_nonce: Option<String>,
    /// What a viewer that shows images takes of the session's ([`ngterm_core::attach_bridge::IMAGES_VARIABLE`]).
    pub images: Option<Images>,
    /// The namespace directory, absolute.
    pub directory: PathBuf,
    pub name: String,
    /// What the session is created with when it does not exist.
    pub spec: SessionSpec,
    pub managed: Option<Managed>,
    pub detach_key: bool,
    /// Started as the server when none runs.
    pub executable: PathBuf,
}

impl Prepared {
    /// What the first attach asks the session to be created with: nothing when its argv is a gone guard
    /// ([`gone_guard_line`]).
    #[must_use]
    pub fn creation(&self) -> Option<SessionSpec> {
        gone_guard_line(&self.spec.argv).is_none().then(|| self.spec.clone())
    }
}

/// The explicit private attach refuses an absent, invalid or unsupported launch contract.
///
/// # Errors
/// Invalid bridge negotiation or ordinary attach preparation failure.
pub fn prepare_bridge(contract: &Contract, name: &str, argv: Vec<String>, origin: Origin) -> Result<Prepared, Outcome> {
    let nonce = variable(&origin.env, ngterm_core::attach_bridge::VARIABLE)
        .and_then(ngterm_core::attach_bridge::parse_variable)
        .ok_or_else(|| Outcome {
            code: super::EXIT_USAGE,
            message: Some("attach-bridge requires a supported NGTERM_ATTACH_BRIDGE=<version>:<nonce>".into()),
        })?
        .to_owned();
    let images = variable(&origin.env, ngterm_core::attach_bridge::IMAGES_VARIABLE)
        .filter(|value| *value == ngterm_core::attach_bridge::IMAGES_VALUE)
        .map(|_| Images::Remote);
    let mut prepared = prepare(contract, name, argv, origin)?;
    prepared.bridge_nonce = Some(nonce);
    prepared.images = images;
    Ok(prepared)
}

/// The attach of `<name> [argv]` under `contract` from `origin`, the session created with `origin`'s environment and
/// directory and, without an argv, its `SHELL` ([`default_argv`]). A live fish pane's environment gets the fish
/// integration's root in front of its `XDG_DATA_DIRS` here (`with_fish_data_dirs`): the CLI and the in-process
/// attach both prepare through this, and an attach with a gone guard creates no session ([`Prepared::creation`]).
///
/// # Errors
///
/// The outcome the attach ends with at once: it runs inside a live session, or the contract names no namespace or no
/// valid session.
pub fn prepare(contract: &Contract, name: &str, argv: Vec<String>, origin: Origin) -> Result<Prepared, Outcome> {
    if let Some(inside) = &contract.session {
        return Err(Outcome::failed(format!(
            "this runs inside the live session {inside} (NGTERM_LIVE_SESSION); set it empty to attach from here"
        )));
    }
    let usage = |message: String| Outcome {
        code: crate::server::EXIT_USAGE,
        message: Some(message),
    };
    let directory = contract.directory.clone().ok_or_else(|| {
        usage("NGTERM_LIVE_DIR is not set: it names the live sessions' namespace directory".to_owned())
    })?;
    let directory = std::path::absolute(&directory).map_err(|error| Outcome::failed(error.to_string()))?;
    let name = contract.session_name(name).map_err(usage)?;
    let Origin { env, cwd, executable } = origin;
    let mut env = with_fish_data_dirs(env);
    env.retain(|(key, _)| {
        !same_variable(key, ngterm_core::attach_bridge::VARIABLE)
            && !same_variable(key, ngterm_core::attach_bridge::IMAGES_VARIABLE)
    });
    let argv = if argv.is_empty() {
        default_argv(variable(&env, "SHELL").map(std::ffi::OsStr::new))
    } else {
        argv
    };
    Ok(Prepared {
        bridge_nonce: None,
        images: None,
        directory,
        name,
        spec: SessionSpec {
            argv,
            env,
            cwd: cwd.map(|cwd| cwd.to_string_lossy().into_owned()),
            tracked_env: Vec::new(),
            hold: None,
        },
        managed: contract.managed.clone(),
        detach_key: contract.detach_key,
        executable,
    })
}

/// `env` with the fish integration's root first in its `XDG_DATA_DIRS` ([`merged_data_dirs`]) when it is a live fish
/// pane's: its `SHELL` is fish and it names the root ([`FISH_INTEGRATION_VARIABLE`], which a live pane's wrap sets and
/// Ghostty's integration removes again in the shell it starts). The value merged is the pane's resolved one, a ghostty
/// config `env` entry included, which a surface `XDG_DATA_DIRS` would replace (upstream's attach-line prelude,
/// `ZmxSupport.fishXDGDataDirectoriesScript`). Any other environment is returned as it is.
#[must_use]
pub(super) fn with_fish_data_dirs(mut env: Vec<(String, String)>) -> Vec<(String, String)> {
    let fish = variable(&env, "SHELL").and_then(LoginShell::of) == Some(LoginShell::Fish);
    let Some(root) = variable(&env, FISH_INTEGRATION_VARIABLE).filter(|root| fish && !root.is_empty()) else {
        return env;
    };
    let merged = merged_data_dirs(root, variable(&env, DATA_DIRS_VARIABLE));
    env.retain(|(key, _)| !same_variable(key, DATA_DIRS_VARIABLE));
    env.push((DATA_DIRS_VARIABLE.to_owned(), merged));
    env
}

/// Attaches for the first time through `client`, creating the session when the request carries a spec: a connection
/// that the server closed before its answer is tried again for up to [`REATTACH_WAIT`] after it closed, each try with
/// the request `request` makes; `None` once it makes none (the client left). A create tried again attaches to the
/// session of the first try while it runs; it starts the session again if it ended, or its server died, between the
/// tries.
///
/// # Errors
///
/// The refusal or the failure the last try ended with.
pub fn attach_first(
    client: &Client,
    mut request: impl FnMut() -> Option<AttachRequest>,
) -> Result<Option<Attachment>, ClientError> {
    let mut deadline = None;
    loop {
        let Some(request) = request() else {
            return Ok(None);
        };
        match client.attach(request) {
            Err(error)
                if closed(&error)
                    && Instant::now() < *deadline.get_or_insert_with(|| Instant::now() + REATTACH_WAIT) =>
            {
                tracing::debug!(%error, "the server closed a first attach's connection; trying again");
                thread::sleep(REATTACH_POLL);
            }
            result => return result.map(Some),
        }
    }
}

/// Whether `error` is a connection that the server closed, not its answer or a timeout.
fn closed(error: &ClientError) -> bool {
    match error {
        ClientError::Disconnected | ClientError::Framing(FramingError::Closed | FramingError::UnexpectedEof) => true,
        ClientError::Framing(FramingError::Io(error)) => crate::endpoint::is_peer_gone_error(error),
        _ => false,
    }
}

/// Attaches again to a session of `client`'s server after its connection ended, without creating it (module
/// docs): for up to [`REATTACH_WAIT`], each try with the request `request` makes; `None` once it makes none (the
/// client left).
///
/// # Errors
///
/// [`AttachRefusal::Gone`] at once, or why the last try in that time failed.
pub fn attach_again(
    client: &Client,
    mut request: impl FnMut() -> Option<AttachRequest>,
) -> Result<Option<Attachment>, ClientError> {
    let deadline = Instant::now() + REATTACH_WAIT;
    loop {
        let Some(request) = request() else {
            return Ok(None);
        };
        match client.attach(request) {
            Ok(attachment) => return Ok(Some(attachment)),
            Err(error) if is_gone(&error) || Instant::now() >= deadline => return Err(error),
            Err(_) => thread::sleep(REATTACH_POLL),
        }
    }
}

fn is_gone(error: &ClientError) -> bool {
    matches!(
        error,
        ClientError::Refused {
            reason: AttachRefusal::Gone,
            ..
        }
    )
}

/// The outcome of a client whose [`attach_again`] to the session `name` failed with `error`.
#[must_use]
pub fn reattach_failure(name: &str, error: &ClientError) -> Outcome {
    if is_gone(error) {
        gone(name)
    } else {
        Outcome::failed(format!("lost the connection to the live session server: {error}"))
    }
}

/// The failure of an attach to a session that is gone.
fn gone(name: &str) -> Outcome {
    Outcome::failed(format!("the live session {name} is gone"))
}

/// The names of the sessions `directory`'s server lists, none when no server runs; `None` when it cannot tell.
fn listed_sessions(directory: &Path) -> Option<Vec<String>> {
    match Client::new(directory).api() {
        Ok(None) => Some(Vec::new()),
        Ok(Some(mut api)) => api
            .list()
            .ok()
            .map(|sessions| sessions.into_iter().map(|session| session.name).collect()),
        Err(_) => None,
    }
}

/// The session's end as the client learns it, shared by the stream's reader and the loop: its exit status once read,
/// and the close deadline, which is the output's ([`Output::end_by`]).
#[derive(Debug)]
struct Ending {
    output: Output,
    code: OnceLock<u8>,
    name: String,
}

impl Ending {
    /// The session ended with `status`.
    fn exited(&self, status: &ExitStatus) {
        let _ = self.code.set(exit_code(status));
        self.arm();
    }

    /// The session's end is known from now on: the close deadline is [`CLOSE_BUDGET`] after it (an earlier one stays).
    fn arm(&self) {
        self.output.end_by(Instant::now() + CLOSE_BUDGET);
    }

    /// Whether the writes to the outer terminal are over by `now` ([`Output::writes_end`]).
    fn over(&self, now: Instant) -> bool {
        self.output.writes_end().is_some_and(|end| now >= end)
    }

    /// The reader attached under `attached` is held back: the session's end is known once `listed` names neither
    /// `attached` nor the requested name, since a handoff can rename a stand-in's old name to it.
    fn stalled(&self, attached: &str, listed: impl FnOnce() -> Option<Vec<String>>) {
        if self.output.end().is_none() && self.unlisted(attached, listed) {
            self.arm();
        }
    }

    /// The stream of the reader attached under `attached` ended without the exit, and the loop has not handled that
    /// yet: the session's end is known once `listed` names it under neither of its names for [`REATTACH_WAIT`], the
    /// time a reattach tries. `unlisted` is when that began.
    fn lost(&self, attached: &str, unlisted: &mut Option<Instant>, listed: impl FnOnce() -> Option<Vec<String>>) {
        if self.output.end().is_some() {
            return;
        }
        if !self.unlisted(attached, listed) {
            *unlisted = None;
        } else if unlisted.get_or_insert_with(Instant::now).elapsed() >= REATTACH_WAIT {
            self.arm();
        }
    }

    /// Whether `listed` names the session under neither `attached` nor the requested name, since a handoff can rename
    /// a stand-in's old name to it; not when it cannot tell.
    fn unlisted(&self, attached: &str, listed: impl FnOnce() -> Option<Vec<String>>) -> bool {
        listed().is_some_and(|names| !names.iter().any(|name| name == attached || *name == self.name))
    }

    /// What a reattach that failed with `outcome` ends with: a session found gone ended, as at its exit.
    fn reattach_failed(&self, outcome: Outcome) -> Outcome {
        if outcome != gone(&self.name) {
            return outcome;
        }
        self.arm();
        self.outcome()
    }

    /// The attach's outcome: the exit status once read, else the session gone.
    fn outcome(&self) -> Outcome {
        self.code
            .get()
            .map_or_else(|| gone(&self.name), |code| Outcome::ok(*code))
    }
}

/// What the loop is told.
enum Event {
    /// An event of the outer terminal waits in [`Loop::tty_events`].
    TtyDue,
    /// Writing to the outer terminal failed.
    OutputFailed(std::io::Error),
    /// The server's stream of connection `connection`, and the output bytes the event carries.
    Server {
        connection: u64,
        bytes: usize,
        event: Result<Option<AttachEvent>, ClientError>,
    },
}

/// The output bytes on their way from the server's reader to the outer terminal ([`OUTPUT_BUDGET`]).
#[derive(Debug, Default)]
struct Budget {
    state: Mutex<Spent>,
    freed: Condvar,
}

#[derive(Debug, Default)]
struct Spent {
    used: usize,
    /// When the reader, held back since an earlier take, is next stalled; `None` while the budget has room.
    poll: Option<Instant>,
    /// The last connection whose stream's end the loop handled; [`u64::MAX`] once the loop ended.
    handled: u64,
}

impl Budget {
    /// Takes `bytes` once the budget has room; `stalled` runs at each [`GONE_POLL`] of the time the budget holds the
    /// reader back, over the takes that each wait part of it, however much is freed meanwhile.
    fn take(&self, bytes: usize, mut stalled: impl FnMut()) {
        let mut held = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if bytes == 0 {
            return;
        }
        if held.used <= OUTPUT_BUDGET {
            held.poll = None;
        }
        while held.used > OUTPUT_BUDGET {
            let now = Instant::now();
            let poll = *held.poll.get_or_insert(now + GONE_POLL);
            if now >= poll {
                held.poll = Some(now + GONE_POLL);
                drop(held);
                stalled();
                held = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            held = self
                .freed
                .wait_timeout(held, poll - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        held.used += bytes;
    }

    /// The loop handled the end of `connection`'s stream, or ended ([`u64::MAX`]).
    fn handled(&self, connection: u64) {
        let mut held = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        held.handled = held.handled.max(connection);
        self.freed.notify_all();
    }

    /// Waits until the loop handled the end of `connection`'s stream; `lost` runs at each [`GONE_POLL`] meanwhile.
    fn await_handled(&self, connection: u64, mut lost: impl FnMut()) {
        let mut held = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut poll = Instant::now() + GONE_POLL;
        while held.handled < connection {
            let now = Instant::now();
            if now >= poll {
                drop(held);
                lost();
                poll = Instant::now() + GONE_POLL;
                held = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            held = self
                .freed
                .wait_timeout(held, poll - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn give(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let mut held = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        held.used = held.used.saturating_sub(bytes);
        self.freed.notify_all();
    }
}

/// The attach loop (module docs).
struct Loop<'a> {
    tty: &'a Tty,
    session: Prepared,
    relay: Relay,
    keys: Keys,
    sender: Sender<Event>,
    events: Receiver<Event>,
    /// The outer terminal's events, once its threads run; the loop takes them first.
    tty_events: Option<TtyEvents>,
    budget: Arc<Budget>,
    ending: Arc<Ending>,
    writer: Option<AttachWriter>,
    /// The current connection; events of an earlier one are dropped.
    connection: u64,
    /// The first snapshot of the current connection is still to come.
    first_snapshot: bool,
    /// What waits for the connection, in order (module docs).
    waiting: VecDeque<Waiting>,
    /// The role the server last told this client.
    role: Option<LeadRole>,
}

impl<'a> Loop<'a> {
    fn new(tty: &'a Tty, session: Prepared) -> Self {
        let (sender, events) = mpsc::channel();
        let nonce = session.managed.as_ref().map(|managed| managed.nonce.clone());
        let detach_key = session.detach_key;
        let size = tty.size();
        let mut relay = Relay::new(nonce, size.grid, size.pixels);
        relay.enable_bridge(session.bridge_nonce.clone());
        relay.report_roles_in_bridge(cfg!(windows));
        relay.read_key_records(cfg!(windows));
        let mut keys = Keys::new(detach_key);
        keys.parser
            .read_text_frames(session.bridge_nonce.as_deref().map(TextChannel::new));
        let ending = Arc::new(Ending {
            output: tty.output().clone(),
            code: OnceLock::new(),
            name: session.name.clone(),
        });
        Self {
            tty,
            relay,
            keys,
            session,
            sender,
            events,
            tty_events: None,
            budget: Arc::new(Budget::default()),
            ending,
            writer: None,
            connection: 0,
            first_snapshot: true,
            waiting: VecDeque::new(),
            role: None,
        }
    }

    fn run(mut self) -> Outcome {
        let failed = self.sender.clone();
        self.tty.output().on_failure(move |error| {
            let _ = failed.send(Event::OutputFailed(error));
        });
        let wake = self.sender.clone();
        match self.tty.start_events(move || wake.send(Event::TtyDue).is_ok()) {
            Ok(tty_events) => self.tty_events = Some(tty_events),
            Err(error) => return Outcome::failed(format!("could not read the terminal: {error}")),
        }
        let mut fx = Effects::default();
        self.relay.start(self.tty.is_terminal(), Instant::now(), &mut fx);
        if let Err(outcome) = self.emit(fx) {
            return outcome;
        }
        if let Err(outcome) = self.await_probe() {
            return outcome;
        }
        if let Err(outcome) = self.first_attach() {
            return outcome;
        }
        loop {
            if let Err(outcome) = self.turn() {
                return outcome;
            }
        }
    }

    /// Handles the outer terminal's events until the probe is answered or [`PROBE_WAIT`] is over.
    fn await_probe(&mut self) -> Result<(), Outcome> {
        let deadline = Instant::now() + PROBE_WAIT;
        while self.relay.probing() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            match self.events.recv_timeout(deadline - now) {
                Ok(event) => self.handle(event)?,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return Err(Outcome::failed("the terminal's input ended")),
            }
        }
        Ok(())
    }

    /// The client of the session's server, with the images that the viewer and its terminal show.
    fn client(&self) -> Client {
        Client::new(&self.session.directory).showing(self.session.images)
    }

    fn first_attach(&mut self) -> Result<(), Outcome> {
        let client = self.client().starting(StartOptions::new(&self.session.executable));
        let guard_line = gone_guard_line(&self.session.spec.argv);
        let request = || {
            Some(AttachRequest {
                name: self.session.name.clone(),
                create: self.session.creation(),
                size: self.tty.size().grid,
                managed: self.session.managed.clone(),
                metadata: self.relay.attach_metadata(),
            })
        };
        let attached = attach_first(&client, request);
        if let Some(line) = guard_line
            && attached.as_ref().is_err_and(is_gone)
        {
            return Err(self.guard_gone(line));
        }
        let attachment = attached
            .map_err(|error| Outcome::failed(error.to_string()))?
            .ok_or_else(|| Outcome::failed("the first attach made no request".to_owned()))?;
        self.connect(attachment);
        self.send_waiting();
        Ok(())
    }

    /// Ends as the gone guard does, its `line` on the terminal.
    fn guard_gone(&mut self, line: &str) -> Outcome {
        let mut fx = Effects::default();
        self.relay.output(CLEAR, &mut fx);
        self.relay.output(format!("{line}\r\n").as_bytes(), &mut fx);
        self.emit(fx).err().unwrap_or_else(|| Outcome::ok(EXIT_FAILED))
    }

    /// Takes `attachment` as the current connection: its reader on a thread of its own, its writer here.
    fn connect(&mut self, attachment: Attachment) {
        if let Some(old) = self.writer.take() {
            old.close();
        }
        self.connection += 1;
        self.first_snapshot = true;
        self.relay.server_clears_screen(attachment.writer.clears_screen());
        if let Some(blink) = self.relay.cursor_blink() {
            let _ = attachment.writer.cursor_blink(Some(blink), false);
        }
        self.writer = Some(attachment.writer);
        spawn_reader(
            attachment.reader,
            Connection {
                id: self.connection,
                events: self.sender.clone(),
                budget: Arc::clone(&self.budget),
                ending: Arc::clone(&self.ending),
                directory: self.session.directory.clone(),
                name: attachment.name,
            },
        );
    }

    /// One event, or what is due; the session's outcome once its end left no more time for the output.
    fn turn(&mut self) -> Result<(), Outcome> {
        if self.ending.over(Instant::now()) {
            return Err(self.ending.outcome());
        }
        self.room()?;
        let deadline = [self.due_at(), self.tty.output().writes_end()]
            .into_iter()
            .flatten()
            .min();
        let event = match deadline {
            Some(deadline) => match self
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(event) => Some(event),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Err(Outcome::ok(EXIT_OK)),
            },
            None => Some(self.events.recv().map_err(|_| Outcome::ok(EXIT_OK))?),
        };
        if let Some(event) = event {
            self.handle(event)?;
        }
        self.due(Instant::now())
    }

    /// Waits for room in the output queue ([`Output::room`]) and takes the outer terminal's events and the expiries
    /// meanwhile. The output is not read while it waits, so the wait does not count toward the relay's injection.
    fn room(&mut self) -> Result<(), Outcome> {
        let since = Instant::now();
        loop {
            self.tty_due()?;
            let mut fx = Effects::default();
            let output = self.tty.output();
            let Some(tokens) = wait_for_room(
                &mut self.relay,
                &mut self.keys,
                since,
                |until| output.room(until),
                Instant::now,
                &mut fx,
            ) else {
                return Ok(());
            };
            self.emit(fx)?;
            self.tokens(tokens)?;
        }
    }

    /// When the next of what [`Loop::due`] does is due.
    fn due_at(&self) -> Option<Instant> {
        [self.relay.next_deadline(), self.keys.quiet(&self.relay)]
            .into_iter()
            .flatten()
            .min()
    }

    /// What is due at `now` ([`due`]).
    fn due(&mut self, now: Instant) -> Result<(), Outcome> {
        let mut fx = Effects::default();
        let tokens = due(&mut self.relay, &mut self.keys, now, &mut fx);
        self.emit(fx)?;
        self.tokens(tokens)
    }

    fn handle(&mut self, event: Event) -> Result<(), Outcome> {
        match event {
            Event::TtyDue => self.tty_due(),
            Event::OutputFailed(error) => Err(self.output_failed(&error)),
            Event::Server {
                connection,
                bytes,
                event,
            } => {
                if ends_stream(&event) {
                    self.budget.handled(connection);
                }
                let result = if connection == self.connection {
                    self.server(event)
                } else {
                    Ok(())
                };
                self.budget.give(bytes);
                result
            }
        }
    }

    /// The outer terminal's events that came.
    fn tty_due(&mut self) -> Result<(), Outcome> {
        while let Some(event) = self.tty_events.as_ref().and_then(TtyEvents::next) {
            self.tty_event(event)?;
        }
        Ok(())
    }

    fn tty_event(&mut self, event: TtyEvent) -> Result<(), Outcome> {
        match event {
            TtyEvent::Input(bytes) => {
                let tokens = self.keys.read(&bytes, Instant::now(), &self.relay);
                self.tokens(tokens)
            }
            // zmx detaches at the end of its input
            TtyEvent::InputEnd => Err(self.detach()),
            TtyEvent::Resize => {
                let size = self.tty.size();
                let mut fx = Effects::default();
                let metadata = self.relay.resize(size.grid, size.pixels, Instant::now(), &mut fx);
                if let Some(writer) = &self.writer {
                    let _ = match metadata {
                        Some((metadata, reload)) => writer.resize_with_metadata(size.grid, metadata, reload),
                        None => writer.resize(size.grid),
                    };
                }
                self.emit(fx)
            }
        }
    }

    fn tokens(&mut self, tokens: Vec<Token>) -> Result<(), Outcome> {
        for step in steps(&mut self.relay, tokens, Instant::now()) {
            match step {
                Step::Emit(fx) => self.emit(fx)?,
                Step::Input(bytes) => self.input(&bytes),
                Step::Detach => return Err(self.detach()),
            }
        }
        Ok(())
    }

    fn input(&mut self, bytes: &[u8]) {
        match &self.writer {
            Some(writer) if self.waiting.is_empty() => {
                let _ = writer.input(bytes);
            }
            _ => self.waiting.push_back(Waiting::Input(bytes.to_vec())),
        }
    }

    fn paste(&mut self, paste: ClipboardPaste) {
        self.waiting.push_back(Waiting::Paste(paste));
        self.send_waiting();
    }

    /// Sends what waits, in order, up to the first that cannot go yet: input once attached, a paste once the
    /// connection's snapshot began.
    fn send_waiting(&mut self) {
        let Some(writer) = &self.writer else {
            return;
        };
        while let Some(next) = self.waiting.pop_front() {
            let _ = match next {
                Waiting::Paste(paste) if self.first_snapshot => {
                    self.waiting.push_front(Waiting::Paste(paste));
                    return;
                }
                Waiting::Paste(paste) => writer.clipboard_paste(paste),
                Waiting::Input(bytes) => writer.input(&bytes),
                Waiting::Clear(clear) => writer.clear(clear).map(drop),
            };
        }
    }

    /// Leaves the session running.
    fn detach(&mut self) -> Outcome {
        if let Some(writer) = &self.writer {
            let _ = writer.detach();
        }
        Outcome::ok(EXIT_OK)
    }

    /// One event of the current connection.
    fn server(&mut self, event: Result<Option<AttachEvent>, ClientError>) -> Result<(), Outcome> {
        let mut fx = Effects::default();
        let now = Instant::now();
        match event {
            Ok(Some(AttachEvent::SnapshotBegin { .. })) => {
                self.relay.snapshot_begin();
                if self.first_snapshot {
                    self.first_snapshot = false;
                    let reset = if self.connection == 1 {
                        CLEAR
                    } else {
                        snapshot::RESYNC_RESET
                    };
                    self.relay.output(reset, &mut fx);
                    self.send_waiting();
                }
            }
            Ok(Some(AttachEvent::SnapshotChunk(data))) => self.relay.output(&data, &mut fx),
            Ok(Some(AttachEvent::Output { data, .. })) => self.relay.delegated_output(&data, &mut fx),
            Ok(Some(AttachEvent::Images { epoch, data })) => self.relay.images(epoch, &data, now, &mut fx),
            Ok(Some(AttachEvent::Role { role, generation })) => {
                self.role = Some(role);
                self.relay.role(role, generation, now, &mut fx);
            }
            Ok(Some(AttachEvent::KittyBarrier(barrier))) => self.relay.barrier(barrier, now, &mut fx),
            Ok(Some(AttachEvent::Delegated(request))) => self.relay.delegated(request, now, &mut fx),
            Ok(Some(AttachEvent::Exit(status))) => {
                self.emit(fx)?;
                return Err(Outcome::ok(exit_code(&status)));
            }
            Ok(Some(AttachEvent::ReplyOwner { owner, .. })) => self.relay.reply_owner(owner),
            Ok(Some(AttachEvent::SnapshotEnd)) => self.relay.snapshot_end(now, &mut fx),
            Ok(Some(AttachEvent::Resized { .. })) => {}
            // the client's own detach or close
            Ok(None) => return Err(Outcome::ok(EXIT_OK)),
            Ok(Some(AttachEvent::Shutdown(_))) | Err(ClientError::Disconnected) => {
                self.emit(fx)?;
                return self.reattach();
            }
            Err(error) => {
                self.emit(fx)?;
                return Err(Outcome::failed(error.to_string()));
            }
        }
        self.emit(fx)
    }

    /// Attaches again to the session after its connection ended (module docs); a session found gone ended, as at its
    /// exit.
    fn reattach(&mut self) -> Result<(), Outcome> {
        let attachment = attach_again(&self.client(), || {
            Some(AttachRequest {
                name: self.session.name.clone(),
                create: None,
                size: self.tty.size().grid,
                managed: self.session.managed.as_ref().map(|managed| Managed {
                    nonce: managed.nonce.clone(),
                    claim: self.role == Some(LeadRole::Leader),
                    reclaim: None,
                }),
                metadata: self.relay.attach_metadata(),
            })
        })
        .map_err(|error| {
            self.ending
                .reattach_failed(reattach_failure(&self.session.name, &error))
        })?;
        if let Some(attachment) = attachment {
            self.relay.reattached();
            drop_lazy_pastes(&mut self.waiting);
            self.connect(attachment);
        }
        Ok(())
    }

    /// Leaves the session running, failing because the outer terminal could not be written.
    fn output_failed(&mut self, error: &std::io::Error) -> Outcome {
        let _ = self.detach();
        Outcome::failed(format!("could not write to the terminal: {error}"))
    }

    /// Writes what handling an event produced: bytes to the outer terminal, then messages to the server.
    fn emit(&mut self, fx: Effects) -> Result<(), Outcome> {
        if let Err(error) = self.tty.output().write(&fx.stdout) {
            return Err(self.output_failed(&error));
        }
        for outgoing in fx.outgoing {
            let writer = self.writer.as_ref();
            let _ = match outgoing {
                Outgoing::Paste(paste) => {
                    self.paste(paste);
                    continue;
                }
                Outgoing::Clear(clear) => {
                    self.waiting.push_back(Waiting::Clear(clear));
                    self.send_waiting();
                    continue;
                }
                Outgoing::Answer(request, reply) => writer.map(|writer| writer.answer(request, reply).map(drop)),
                Outgoing::Complete(barrier, data) => writer.map(|writer| writer.complete(barrier, data).map(drop)),
                Outgoing::ImagesTaken(epoch) => writer.map(|writer| writer.images_taken(epoch)),
                Outgoing::Metadata(metadata) => writer.map(|writer| writer.metadata(metadata)),
                Outgoing::ConfigReload(metadata) => writer.map(|writer| writer.config_reloaded(metadata)),
                Outgoing::CursorBlink(blink) => writer.map(|writer| writer.cursor_blink(blink, false)),
            };
        }
        Ok(())
    }
}

impl Drop for Loop<'_> {
    fn drop(&mut self) {
        self.budget.handled(u64::MAX);
    }
}

/// Input, a paste or a clear for the server that waits for the connection ([`Loop::send_waiting`]).
#[derive(Debug, PartialEq, Eq)]
enum Waiting {
    Input(Vec<u8>),
    Paste(ClipboardPaste),
    Clear(Clear),
}

/// Drops the waiting pastes whose data stays with the outer terminal: a reattach invalidates their bridges, so the
/// server could fetch nothing for them.
fn drop_lazy_pastes(waiting: &mut VecDeque<Waiting>) {
    waiting.retain(|next| !matches!(next, Waiting::Paste(paste) if paste.bridge.is_some()));
}

/// One step of handling the outer terminal's tokens ([`steps`]).
#[derive(Debug)]
enum Step {
    Emit(Effects),
    Input(Vec<u8>),
    Detach,
}

/// What `tokens` do, in order: what the answers before a key produced goes before it, so the server has the facts an
/// answer changed (a new appearance) before a query the keys run.
fn steps(relay: &mut Relay, tokens: Vec<Token>, now: Instant) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut fx = Effects::default();
    for token in tokens {
        match token {
            Token::Input(bytes) => {
                steps.push(Step::Emit(std::mem::take(&mut fx)));
                steps.push(Step::Input(bytes));
            }
            Token::Answer(answer) => relay.answer(answer, now, &mut fx),
            Token::Detach => {
                steps.push(Step::Emit(fx));
                steps.push(Step::Detach);
                return steps;
            }
        }
    }
    steps.push(Step::Emit(fx));
    steps
}

/// The outer terminal's input on its way to the session: the parser, and when the input last came, which a cut
/// sequence held waits from.
#[derive(Debug)]
struct Keys {
    parser: InputParser,
    input_at: Option<Instant>,
    /// When the first byte held since nothing was held came.
    held_since: Option<Instant>,
}

impl Keys {
    fn new(detach_key: bool) -> Self {
        Self {
            parser: InputParser::new(detach_key),
            input_at: None,
            held_since: None,
        }
    }

    /// Tokens read at `now`: OSC 52 is framed while a read is asked; native OSC 5522 and private bridge
    /// packets retain framing once their complete prefixes arrive (`attach_tty::input`).
    fn read(&mut self, bytes: &[u8], now: Instant, relay: &Relay) -> Vec<Token> {
        self.input_at = Some(now);
        if !self.parser.holding() {
            self.held_since = Some(now);
        }
        self.parser.set_owed(relay.owed(now));
        self.parser.set_clipboard_due(relay.clipboard_asked());
        self.parser.feed(bytes)
    }

    /// When the cut sequence the input holds is given up after the last input ([`ANSWER_QUIET`], [`OWED_KEY_QUIET`],
    /// [`INPUT_QUIET`]), and whether it is dropped as a cut answer then. `None` with none held, or one that waits for
    /// good (a cut paste end, a framed clipboard answer).
    fn give_up(&self, relay: &Relay) -> Option<(Instant, bool)> {
        let held = self.parser.held()?;
        let input_at = self.input_at?;
        let answering = relay.answering(input_at);
        let (wait, dropped) = match held {
            Held::Key if answering => (OWED_KEY_QUIET, false),
            Held::Csi if answering => (ANSWER_QUIET, false),
            Held::CellSize => {
                let quiet = input_at + ANSWER_QUIET;
                return Some((relay.cell_owed_until().map_or(quiet, |until| until.max(quiet)), false));
            }
            Held::Rest => return Some((self.held_since? + OWED_KEY_QUIET, false)),
            Held::Report => (ANSWER_QUIET, answering || relay.awaiting()),
            Held::Answer if relay.awaiting() => (ANSWER_QUIET, true),
            Held::Key | Held::Typed | Held::Csi | Held::Answer => (INPUT_QUIET, false),
        };
        Some((input_at + wait, dropped))
    }

    fn quiet(&self, relay: &Relay) -> Option<Instant> {
        self.give_up(relay).map(|(quiet, _)| quiet)
    }

    /// The cut sequence held given up at `now` if its quiet is over: taken as typed, or dropped as a cut answer.
    fn due(&mut self, now: Instant, relay: &Relay) -> Vec<Token> {
        match self.give_up(relay) {
            Some((quiet, dropped)) if now >= quiet => self.parser.flush(dropped),
            _ => Vec::new(),
        }
    }
}

/// What is due at `now`, in the attach loop's order: the relay's deadlines (their effects in `fx`), then a cut input
/// sequence given up, whose tokens it returns.
fn due(relay: &mut Relay, keys: &mut Keys, now: Instant, fx: &mut Effects) -> Vec<Token> {
    relay.tick(now, fx);
    keys.due(now, relay)
}

/// [`due`] without the relay's injection, which waits on the output ([`Relay::expire`]).
fn expire(relay: &mut Relay, keys: &mut Keys, now: Instant, fx: &mut Effects) -> Vec<Token> {
    relay.expire(now, fx);
    keys.due(now, relay)
}

/// One wait for room in the output queue, held since `since`: `room` waits up to the next expiry, not the injection,
/// since no output is read meanwhile. `None` once there is room, with the hold taken off the injection's wait
/// ([`Relay::output_held`]); otherwise what expired ([`expire`]).
fn wait_for_room(
    relay: &mut Relay,
    keys: &mut Keys,
    since: Instant,
    room: impl FnOnce(Option<Instant>) -> bool,
    clock: impl Fn() -> Instant,
    fx: &mut Effects,
) -> Option<Vec<Token>> {
    let until = [relay.next_expiry(), keys.quiet(relay)].into_iter().flatten().min();
    if room(until) {
        relay.output_held(since, clock());
        return None;
    }
    Some(expire(relay, keys, clock(), fx))
}

/// What a connection's reader shares with the loop ([`spawn_reader`]).
struct Connection {
    id: u64,
    events: Sender<Event>,
    budget: Arc<Budget>,
    ending: Arc<Ending>,
    /// The server's directory, asked whether the session is gone while the budget holds the reader back.
    directory: PathBuf,
    /// The name the session was attached under, which the server lists it by.
    name: String,
}

/// Whether `event` is the last of its stream.
fn ends_stream(event: &Result<Option<AttachEvent>, ClientError>) -> bool {
    !matches!(
        event,
        Ok(Some(event)) if !matches!(event, AttachEvent::Exit(_) | AttachEvent::Shutdown(_))
    )
}

/// Reads `reader`'s stream on a thread of its own, into the loop's events, within the output budget. The session's
/// exit arms the close deadline as the reader reads it, and so does the server's word that the session is gone while
/// the budget holds the reader back: a stream it does not read cannot tell it the session's end.
fn spawn_reader(mut reader: AttachReader, connection: Connection) {
    let Connection {
        id: connection,
        events,
        budget,
        ending,
        directory,
        name,
    } = connection;
    let spawned = thread::Builder::new().name("attach-server".to_owned()).spawn(move || {
        loop {
            let event = reader.recv();
            if let Ok(Some(AttachEvent::Exit(status))) = &event {
                ending.exited(status);
            }
            let bytes = match &event {
                Ok(Some(
                    AttachEvent::Output { data, .. }
                    | AttachEvent::SnapshotChunk(data)
                    | AttachEvent::Images { data, .. },
                )) => data.len(),
                _ => 0,
            };
            let last = ends_stream(&event);
            let without_exit = matches!(&event, Ok(Some(AttachEvent::Shutdown(_))) | Err(_));
            budget.take(bytes, || ending.stalled(&name, || listed_sessions(&directory)));
            let sent = events.send(Event::Server {
                connection,
                bytes,
                event,
            });
            if sent.is_ok() && without_exit {
                // the loop may wait on a terminal that stopped reading, with no more events to tell it the session ended
                let mut unlisted = None;
                budget.await_handled(connection, || {
                    ending.lost(&name, &mut unlisted, || listed_sessions(&directory));
                });
            }
            if last || sent.is_err() {
                return;
            }
        }
    });
    if let Err(error) = spawned {
        tracing::error!(%error, "the attach stream's reader could not be started");
    }
}

#[cfg(test)]
mod tests;
