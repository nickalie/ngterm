//! A live session's pane on the server: its program on a PTY ([`ngterm_pty`]), the terminal state that program's
//! output builds ([`ngterm_ghostty_vt::Terminal`]), the clients its output fans out to ([`super::clients`]), and its
//! end; [`Panes`] holds them by session name.
//!
//! herdr: `src/pane.rs` (`PaneRuntime::spawn_command_builder`: the terminal, the PTY spawn, the child watcher and the
//! PTY actor feeding the terminal; `apply_pane_terminal_env`; `shutdown_pane_processes` and its graces),
//! `src/terminal/runtime.rs` (`TerminalRuntime`, the runtime facade) and `src/terminal/runtime_registry.rs`
//! (`TerminalRuntimeRegistry`, the runtimes by id) at `HERDR_REV` (`build/pins.env`), licensed under the Apache
//! License 2.0, modified:
//! - the runtime facade and the pane runtime are one type, [`Pane`], over `ngterm-pty`'s actor and std threads in
//!   place of tokio tasks; agent detection, render signalling, compression and herdr's own terminal identity
//!   (`TERM_PROGRAM`, the host handles it removes) are not ported;
//! - the child's environment is the session's creation input, as zmx gave it ([`child_environment`]), not herdr's
//!   launch environment on top of the server's;
//! - the output is fanned out raw to the attached clients, each part tagged with its offset in the session's
//!   output stream, under the lock that feeds the terminal (the pane's one serialization point);
//! - the shutdown follows upstream's rule, not herdr's, which ends the whole session: on Unix a hangup goes to the
//!   child's process group, through `ngterm-pty`'s [`Killer`], and to its terminal's foreground job, as a closed
//!   terminal sends it. After the pane's grace ([`PaneConfig::kill_grace`]), or when the child, its group and the PTY
//!   ended (herdr's terminate step dropped), a kill goes to the child's group only. Background jobs in groups of their
//!   own (`nohup`, `disown`) get no signal. The child is left unreaped meanwhile, so its id still names its group. On
//!   Windows the child's job ends, its whole tree;
//! - a kill reports whether the program ended, in place of herdr's grace after the kill: its exit seen within
//!   [`TERMINATION_LIMIT`] of the first signal (a plain hangup on Unix, which the program may ignore, within
//!   [`KILL_LIMIT`]), then its end recorded, which waits for the PTY from the exit, so a slow exit (a loaded Windows
//!   takes half a second and more to end a job's tree) takes nothing of that wait;
//! - the registry is keyed by session name and drops a pane once its program ended.
//!
//! # The terminal
//!
//! A read of the PTY goes in slices ([`vt::WRITE_SLICE`]). Each slice is written into the pane's terminal and queued
//! for each client under one hold of the lock, so the terminal's state and the clients' streams agree at every offset;
//! a client attaching later, also between two slices, starts at the offset the terminal had then. The terminal answers
//! the program's queries itself, with the reply owner's facts; a clipboard read stops the stream for the owner's
//! answer, and the owner's terminal answers Kitty graphics commands, the server's later answers waiting behind them
//! ([`super::replies`]). Every answer is queued under that lock and written by one thread ([`run_helper`]), so the
//! program reads them in the order of its queries. The terminal loads no Kitty images from files, temporary files or
//! shared memory: an image shown that way is read once, by the client that shows it, and places nothing on the
//! server's terminal, whose cursor it does not move.
//!
//! # Snapshots
//!
//! That lock is the pane's one serialization point: the parsing, the output offsets, the clients' registration, the
//! lead and its resizes, and the snapshots ([`super::snapshot`]) all happen under it, so a snapshot is the terminal's
//! state at exactly the offset the client's output resumes at. Every client's first event (after its role, when it
//! is managed) is a [`ClientEvent::Snapshot`](super::clients::ClientEvent) opening its first epoch, normally 1 (an
//! overflow before it is sent drops it unsent, and the resync's opens the next): the creator's is empty, an attach's
//! holds the session's state, scrollback included. A snapshot needs a cut, which the terminal's
//! stream continuation gives; while the program stands inside a sequence too long to hand on, the attach waits for
//! one, up to [`PaneConfig::snapshot_wait`], while the PTY keeps being read, and then fails without having changed
//! anything ([`AttachError::Unavailable`]). A client that shows images also waits, in the same time and at most half a
//! second of it, for the end of an image that the program sends in parts; the snapshot is taken without that end too.
//!
//! A client whose queue overflowed ([`ClientEvent::Overflowed`](super::clients::ClientEvent)) is resynced in band
//! by [`Pane::resync`]: a new snapshot, led by [`super::snapshot::RESYNC_RESET`], in place of the output it was not
//! sent, opening its next epoch; it keeps its place in the lead. Past its [`ResyncBudget`], or without a cut in time,
//! it is detached instead, and its connection is closed. One that fell behind and was not resynced when the session
//! ends is sent the session's last snapshot ahead of its exit ([`super::snapshot::Kind::Last`]). Either snapshot
//! gives it back each clipboard's latest write it missed, the program's or printed ([`super::recovery`]).
//!
//! # Leadership
//!
//! Every client attaches with its grid and, when it is managed, its nonce and whether it claims the lead; its input
//! and its resizes go through [`Pane::input`] and [`Pane::resize_client`]. [`super::lead`] decides which of them owns
//! the session's size, and the pane applies the decision under the same lock: the leader's size, in order with the
//! output, then the managed clients' role reports ([`ClientEvent::Role`](super::clients::ClientEvent)). A client
//! detached, or whose subscription was dropped, leaves the lead as well, at once (dropping a subscription takes the
//! pane's lock). The program's end leaves no client attached or leading. [`Pane::write`] (typing on behalf of no
//! client) and [`Pane::resize`] (the server's own) bypass the lead.
//!
//! # On behalf of no client
//!
//! The api ([`super::api`]) reads and writes a session without attaching to it. [`Pane::observe`] reads its terminal
//! together with its revision ([`Pane::revision`]), which counts the changes of the terminal's screen: every read of
//! the PTY, every resize, every [`Pane::print`] and every clear moves it (zmx's `screen_revision`), nothing else does,
//! so two reads with the same revision saw the same screen. [`Pane::write`] queues typing that bypasses the lead, and
//! [`Pane::print`] writes bytes into the session's output as if its program had printed them (zmx's injected output,
//! for `ngtermctl clipboard set`'s OSC 52 write): the terminal and every client take them at the next offset, once the
//! program's output stands outside a sequence they could split. A client's clear of the screen
//! ([`Pane::clear`]) waits for such a point too. It clears the server's terminal alone; at the next offset every
//! client gets what that terminal still shows ([`super::snapshot::repaint`]), whatever its own showed. A client's reset
//! is done inside a sequence too: what the clients get ([`super::snapshot::reset`]) starts that sequence again. Only a
//! sequence longer than [`super::snapshot::CONTINUATION_LIMIT`] makes it wait for the end. After a reset, also one by
//! the program (RIS), the terminal gets the title and the directory that the program last reported back.
//!
//! # The end
//!
//! When the program exits, the pane waits up to [`EXIT_GRACE`] for the PTY's end, so output written before the exit
//! reaches the terminal and every client first, then queues [`ClientEvent::Exit`](super::clients::ClientEvent) with
//! the program's code and signal (what `ngterm-term`'s `ExitPolicy` decides on) for every client and detaches them;
//! a client whose queue overflowed and was not resynced yet is sent the session's last snapshot before it. [`Panes`]
//! then forgets the session.

mod handoff;
pub mod images;

pub use handoff::{Cut, Limits};

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

use ngterm_ghostty_vt as vt;
use ngterm_pty::{
    Actor, ActorConfig, ActorHandle, Child, ExitReason, Gate, Killer, ReadPause, Refused, Size, Spawned, WriteError,
};

use super::clients::{ClientId, Clients, DEFAULT_QUEUE_LIMIT, ResyncBudget, Subscription};
use super::lead::{Change, Lead, RoleNotice};
use super::recovery::Recovery;
use super::replies::{
    Answer, DELEGATION_WAIT, Facts, KITTY_STORAGE_LIMIT, KITTY_WAIT, Outlet, PARK_LOW, Replies, ServerEffects,
};
use super::snapshot::{self, Kind, SnapshotError};
use crate::job::{Hangup, Signal, Sweeper};
use crate::protocol::{Clear, DelegatedReply, ExitStatus, GridSize, LeadRole, Managed, ReplyMetadata, SessionSpec};

/// The variable naming a session in its program's environment.
pub const SESSION_VARIABLE: &str = "NGTERM_LIVE_SESSION";
/// The variable naming the session's namespace directory in its program's environment.
pub const DIRECTORY_VARIABLE: &str = "NGTERM_LIVE_DIR";
/// The explicit-leadership variables of the attach that created the session: a nested attach run from inside it must
/// not opt in on the outer terminal's behalf or learn its nonce, so its program never sees them.
pub const MANAGED_VARIABLES: [&str; 3] = [
    "NGTERM_LIVE_MANAGED",
    "NGTERM_LIVE_MANAGED_CLAIM",
    "NGTERM_LIVE_MANAGED_RECLAIM",
];
/// `TERM` for a program whose environment has none, or `dumb` (zmx's rule).
pub const FALLBACK_TERM: &str = "xterm-256color";
/// The history a session's terminal keeps, thus what an attach, a resync and an update handoff bring along: zmx's lines
/// (`max_scrollback_lines`), whatever `scrollback-limit` its clients have, in at most Ghostty's default
/// `scrollback-limit-bytes`, which bounds the snapshots of rows with a style in each cell.
pub const SCROLLBACK_LIMITS: vt::ScrollbackLimits = vt::ScrollbackLimits {
    max_bytes: Some(50_000_000),
    max_lines: Some(10_000),
};

/// How long the end of a program waits for the PTY's end, so its last output is processed first (a background
/// process holding the PTY keeps it open).
pub const EXIT_GRACE: Duration = Duration::from_secs(1);
/// How long a forced kill waits after the hangup before it kills (herdr's grace).
pub const KILL_GRACE: Duration = Duration::from_millis(250);
/// How long a plain kill on Unix, a hangup the program may handle or ignore, waits for the program's exit to be seen:
/// a program that handles it has that long to end. The end is waited for apart, from the exit ([`Pane::kill`]), so a
/// slow exit takes nothing of the PTY's [`EXIT_GRACE`].
pub const KILL_LIMIT: Duration = Duration::from_millis(1500);
/// How long a kill that ends the program for certain (a forced one, or any on Windows, which terminates the program's
/// job) waits for the program's exit to be seen, from its first signal. The system is ending the tree, which a loaded
/// one takes seconds to do and report (half a second seen on a loaded Windows guest, more under heavier load); only a
/// process the system cannot end (stuck in a driver) takes it all. [`crate::client::KILL_WAIT`] covers it.
pub const TERMINATION_LIMIT: Duration = Duration::from_secs(5);
/// How long an attach or a resync waits for a cut its snapshot can be taken at.
pub const SNAPSHOT_WAIT: Duration = Duration::from_secs(2);
/// How long an attach or a resync of a client that shows images waits for the end of an image that the program sends in
/// parts, and the longest pause between two parts that it waits in. Short, as the text waits too.
const UPLOAD_WAIT: Duration = Duration::from_millis(500);
/// How often a kill's grace looks at what of the program's process group lives on (herdr's poll).
const GROUP_POLL: Duration = Duration::from_millis(20);
/// How long the waiter holds off reaping the program for a kill under way, which holds it for the hangup, at most
/// [`PaneConfig::kill_grace`] and the kill; past it the program is reaped, and the kill then signals nothing.
const REAP_HOLD_LIMIT: Duration = Duration::from_secs(5);
/// How long a kill that saw the program exit waits for its end to be recorded: the most the waiter waits after the
/// exit, for the PTY's end and for a kill's hold on the reaping. Reached only by a waiter that never records the end.
const END_LIMIT: Duration = EXIT_GRACE.saturating_add(REAP_HOLD_LIMIT);
// the client's wait for a kill, which covers a certain kill's limit, covers a plain one's too
const _: () = assert!(KILL_LIMIT.as_millis() <= TERMINATION_LIMIT.as_millis());
/// How long the replies' helper thread sleeps with nothing to do (it is woken for whatever it does).
const HELPER_IDLE: Duration = Duration::from_secs(60);
/// How often a client's input waiting for the replies before it looks whether a handoff froze the helper.
const REPLIES_WRITTEN_POLL: Duration = Duration::from_millis(20);
/// How long input that only the replies in the PTY's queue keep out waits for the program to read them, less the time
/// the program had already read nothing when the input came: one that never reads holds up input only this long after
/// the first reply it left unread, however many replies follow.
const REPLIES_DRAIN_WAIT: Duration = Duration::from_secs(2);

/// The pane ids of this process, for the PTY threads' names and to tell a session from a later one of its name.
static NEXT_PANE: AtomicU64 = AtomicU64::new(1);
/// The client ids of this process.
static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);

/// What a pane is started with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneConfig {
    /// The session's name.
    pub name: String,
    /// The namespace directory the server serves, set in the program's environment.
    pub namespace: PathBuf,
    pub spec: SessionSpec,
    /// The grid the session starts with: its creator's.
    pub size: GridSize,
    /// The creator's explicit leadership; `None` for an unmanaged creator. Either way the creator leads, as no client
    /// does before it.
    pub managed: Option<Managed>,
    /// The output bytes each client's queue holds.
    pub client_queue_limit: usize,
    /// How often a client that falls behind is resynced before it is disconnected.
    pub resync_budget: ResyncBudget,
    /// How long an attach or a resync waits for a cut ([`SNAPSHOT_WAIT`]).
    pub snapshot_wait: Duration,
    /// The longest unfinished sequence a snapshot can hand on ([`snapshot::CONTINUATION_LIMIT`]): the session's
    /// terminal keeps a copy of it while it lasts.
    pub continuation_limit: usize,
    /// The creator's facts for the replies, which it owns ([`super::replies`]).
    pub metadata: ReplyMetadata,
    /// How long a clipboard read waits for the reply owner's answer ([`DELEGATION_WAIT`]).
    pub delegation_wait: Duration,
    /// How long a Kitty barrier waits for the reply owner's completion ([`KITTY_WAIT`]).
    pub kitty_wait: Duration,
    /// How long a forced kill waits after the hangup before it kills ([`KILL_GRACE`]). A grace longer than the 5 s
    /// reap hold lets the program be reaped before the kill, which then does not signal its group.
    pub kill_grace: Duration,
    /// What runs a held program on Unix ([`SessionSpec::hold`]): `<runner> held -- <program> <argument>...` waits on
    /// its gate and then runs the program in its place ([`super::held`]). This executable, the session server; `None`
    /// when its path cannot be read, so a held create fails.
    pub held_runner: Option<PathBuf>,
}

impl PaneConfig {
    #[must_use]
    pub fn new(name: impl Into<String>, namespace: impl Into<PathBuf>, spec: SessionSpec, size: GridSize) -> Self {
        Self {
            name: name.into(),
            namespace: namespace.into(),
            spec,
            size,
            managed: None,
            client_queue_limit: DEFAULT_QUEUE_LIMIT,
            resync_budget: ResyncBudget::default(),
            snapshot_wait: SNAPSHOT_WAIT,
            continuation_limit: snapshot::CONTINUATION_LIMIT,
            metadata: ReplyMetadata::default(),
            delegation_wait: DELEGATION_WAIT,
            kitty_wait: KITTY_WAIT,
            kill_grace: KILL_GRACE,
            held_runner: std::env::current_exe().ok().map(super::held::runner),
        }
    }
}

/// Why a client could not attach.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AttachError {
    /// The session's program ended.
    #[error("the live session ended")]
    Ended,
    /// No snapshot could be taken: no cut came within the wait, or the terminal could not be formatted.
    #[error("{0}")]
    Unavailable(SnapshotError),
}

/// Why [`Pane::print`] wrote nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PrintError {
    /// The session's program ended.
    #[error("the live session ended")]
    Ended,
    /// The program's output stood inside a sequence for the whole wait.
    #[error("the live session's output stands inside an escape sequence")]
    InsideSequence,
}

/// Why a client was not resynced.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResyncError {
    /// It is not attached.
    #[error("the client is not attached")]
    Detached,
    /// The session's program ended; the client's exit is queued.
    #[error("the live session ended")]
    Ended,
    /// It used its resync budget up: it was detached.
    #[error("the client fell behind more often than its resync budget allows")]
    OverBudget,
    /// No snapshot could be taken: it was detached.
    #[error("{0}")]
    Unavailable(SnapshotError),
}

/// A client just attached to a pane.
#[derive(Debug)]
pub struct Attached {
    /// Its events: the session's output from `offset` on.
    pub subscription: Subscription,
    /// The output offset the client starts at: the terminal holds everything before it.
    pub offset: u64,
    /// The session's grid at `offset`.
    pub size: GridSize,
}

/// One live session's pane. Dropping it ends the program unless it already ended.
pub struct Pane {
    id: u64,
    name: String,
    pid: u32,
    /// Whole seconds since the Unix epoch.
    created_at: u64,
    tracked_env: Vec<(String, String)>,
    resync_budget: ResyncBudget,
    snapshot_wait: Duration,
    kill_grace: Duration,
    core: Arc<Core>,
    actor: ActorHandle,
    killer: Killer,
    /// The program's `TERM`, which its terminal names in XTGETTCAP's `TN`; an update handoff carries it.
    term: Option<String>,
    /// The pane passed to another server in an update handoff: dropping it ends nothing.
    handed_over: AtomicBool,
    /// A program an update handoff brought over on Unix, which this server cannot wait for ([`handoff`]).
    #[cfg(unix)]
    adopted: Option<handoff::Adopted>,
    /// The program's process and job, which an update handoff passes on.
    #[cfg(windows)]
    origin: handoff::Origin,
}

impl std::fmt::Debug for Pane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pane")
            .field("name", &self.name)
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

/// What the PTY actor's callbacks, the child's waiter, the replies' helper thread and the pane share.
struct Core {
    /// The pane's one serialization point: its terminal, its clients and its output offset change together.
    state: Mutex<State>,
    /// Notified when the PTY ends, when output is fed and when the program's end is recorded.
    changed: Condvar,
    /// Wakes the replies' helper thread ([`run_helper`]): a read delegated, ended or cancelled, a Kitty barrier
    /// opened, replies to write.
    timer: Arc<Condvar>,
    /// The replies for the program in order (changed only under `state`'s lock, taken only by the helper thread), and
    /// what the terminal's effects answer from.
    outlet: Arc<Outlet>,
    /// Stops the PTY's reads while a waiting clipboard read holds too much output ([`super::replies`]).
    pause: ReadPause,
}

/// A pane's state under its lock.
pub(super) struct State {
    pub(super) terminal: vt::Terminal,
    pub(super) clients: Clients,
    /// Which client owns the session's size.
    pub(super) lead: Lead,
    /// Who owns the session's replies, and the clipboard read waiting for an answer ([`super::replies`]).
    pub(super) replies: Replies,
    /// The session's output bytes so far: the offset of the next read.
    pub(super) offset: u64,
    /// Counts the changes of the terminal's screen: reads, resizes, prints and clears ([`Pane::revision`]).
    pub(super) revision: u64,
    pub(super) size: GridSize,
    /// The grid the terminal was last given ([`State::size_terminal`]).
    pub(super) terminal_grid: GridSize,
    /// The size the PTY has ([`State::apply_size`]).
    pty_size: Size,
    pty: Pty,
    /// The program exited; it is not reaped before [`State::reaping`].
    exited: bool,
    /// The kills under way that need the program unreaped, so its process group can still be signalled.
    reap_holds: u32,
    /// The program is being reaped (or was): its id, and its group's, may be reused, so nothing holds it any more.
    reaping: bool,
    /// The program ended: nothing more is fed or queued.
    exit: Option<ExitStatus>,
    /// Run once the program's end is recorded, each under the key [`Pane::on_end`] gave it.
    on_end: Vec<(u64, Box<dyn FnOnce() + Send>)>,
    /// The key of the next hook [`Pane::on_end`] takes.
    next_hook: u64,
    /// What an update handoff's cut holds ([`handoff`]).
    hold: Hold,
    /// Each clipboard's latest write, which a client that fell behind gets back ([`super::recovery`]).
    pub(super) recovery: Recovery,
    /// The program held before it runs ([`SessionSpec::hold`]) until another client than its creator leads.
    held: Option<Held>,
}

/// What the end of the program still waits for from its PTY.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pty {
    Open,
    /// A forced kill waits for it no longer ([`Core::leave_pty`]).
    Left,
    /// The PTY actor stopped.
    Ended,
}

/// A program held before it runs, and the client whose lead does not let it run: its creator.
#[derive(Debug)]
struct Held {
    gate: Gate,
    creator: ClientId,
}

impl Held {
    fn release(self, name: &str) {
        if let Err(err) = self.gate.release() {
            tracing::warn!(session = name, %err, "a held live program could not be let run");
        }
    }
}

/// An update handoff's hold on a pane ([`handoff`]).
#[derive(Debug, Default)]
struct Hold {
    /// The handoff holds the pane at its cut: the replies' helper takes and writes nothing and ends nothing due, and
    /// the child's waiter publishes no end, until it is thawed (a rollback, or an imported pane's activation); after a
    /// commit it stays frozen for good.
    frozen: bool,
    /// The replies' helper is writing a batch it took: a freeze waits for it, so no reply it took lands behind the cut.
    helper_busy: bool,
    /// The batches the replies' helper wrote: a client's input waits for those taking the replies made before it.
    batches_written: u64,
    /// The child's waiter saw the program end and is publishing it: no handoff takes the pane any more.
    ending: bool,
}

impl State {
    /// The session's grid is now `size`, told to every client; the terminal and the PTY take it with the other changes
    /// ([`State::apply_size`]).
    fn resize(&mut self, size: GridSize) {
        let size = GridSize {
            cols: size.cols.max(1),
            rows: size.rows.max(1),
        };
        if self.exit.is_some() || self.size == size {
            return;
        }
        self.size = size;
        self.revision = self.revision.wrapping_add(1);
        self.clients.resized(self.offset, size);
    }

    /// Apply a leadership change: the leader's size, then the role reports.
    fn apply(&mut self, change: &Change) {
        if let Some(size) = change.resize {
            self.resize(size);
        }
        self.tell(&change.notices);
    }

    /// Give the terminal and the PTY their new size after all changes made under one lock, so the program is told once
    /// of them; the PTY not while a handoff holds the pane.
    fn apply_size(&mut self, actor: &ActorHandle) {
        self.size_terminal();
        let size = pty_size(self.size, self.replies.facts());
        if self.exit.is_none() && !self.hold.frozen && size != self.pty_size {
            self.pty_size = size;
            actor.resize(size);
        }
    }

    /// The hold, taken once a client other than the program's creator leads (its size already applied).
    fn take_led_hold(&mut self) -> Option<Held> {
        let creator = self.held.as_ref()?.creator;
        self.lead.leader().filter(|leader| *leader != creator)?;
        self.held.take()
    }

    /// After a change of the lead: queue each notice for its client, then the change of the reply owner it makes.
    fn tell(&mut self, notices: &[RoleNotice]) {
        for notice in notices {
            self.clients.role(notice.client, notice.role, notice.generation);
        }
        self.refresh_owner();
    }

    /// Forget the clients whose subscription was dropped, and their part in the lead.
    pub(super) fn prune(&mut self) {
        for id in self.clients.prune() {
            self.fell_behind(id);
            let change = self.lead.detach(id);
            self.tell(&change.notices);
        }
    }
}

impl Core {
    fn lock(&self) -> MutexGuard<'_, State> {
        // a panic inside the terminal's callbacks leaves the state as the last full slice made it
        Self::held(self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// `state`, whose lock was just taken. What one hold of it feeds is one write: its images hold the pane up together.
    fn held(state: MutexGuard<'_, State>) -> MutexGuard<'_, State> {
        state.terminal.start_write();
        state
    }

    /// Let go of `state` until `signal`, at most `timeout`; it is then held anew.
    fn wait<'a>(signal: &Condvar, state: MutexGuard<'a, State>, timeout: Duration) -> MutexGuard<'a, State> {
        let (state, _) = signal
            .wait_timeout(state, timeout)
            .unwrap_or_else(PoisonError::into_inner);
        Self::held(state)
    }

    /// Feed a read of the PTY to the terminal and the clients, up to a clipboard read the reply owner is to answer
    /// (held behind it while it waits, [`super::replies`]). Returns no replies: the terminal's are queued in the
    /// outlet, in order with every other reply, and the helper thread writes them.
    ///
    /// The lock is taken for each slice of a viewer's size, so the server has memory for new images as often as a
    /// viewer has.
    fn read(&self, bytes: &[u8]) -> Vec<Vec<u8>> {
        for slice in bytes.chunks(vt::WRITE_SLICE) {
            let mut state = self.lock();
            if state.exit.is_some() {
                return Vec::new();
            }
            state.take_output(slice, &self.pause);
        }
        // a snapshot waiting for a cut looks again
        self.changed.notify_all();
        self.wake_helper();
        Vec::new()
    }

    /// Queue a client's `input` behind the replies that wait for a Kitty barrier ([`Outlet::hold_input`]), under the
    /// pane's lock as every reply is; the caller wakes the helper once it let go of the lock.
    fn hold_input(&self, _locked: &State, input: &[u8]) -> bool {
        self.outlet.hold_input(input)
    }

    /// Have the helper thread write the replies ready (it looks under the pane's lock, so one made ready before this
    /// is never missed).
    fn wake_helper(&self) {
        if self.outlet.ready() {
            self.timer.notify_all();
        }
    }

    /// The count of written batches that takes the replies made ready so far (the batch the helper is writing, and
    /// the next one when replies wait); `None` when none wait. Under the pane's lock, so the helper cannot write them
    /// before they are counted.
    fn replies_target(&self, state: &State) -> Option<u64> {
        let target = state.hold.batches_written + u64::from(state.hold.helper_busy) + u64::from(self.outlet.ready());
        (target > state.hold.batches_written).then_some(target)
    }

    /// Wait until the helper wrote `target` batches ([`Core::replies_target`]), so a client's input queued next reaches
    /// the program after them, as a terminal writes its reports and its user's keys into one stream. Not while a
    /// handoff holds the helper, nor once the program ended.
    fn await_replies_written(&self, target: u64) {
        let mut state = self.lock();
        while state.hold.batches_written < target && !state.hold.frozen && state.exit.is_none() {
            self.timer.notify_all();
            state = Self::wait(&self.changed, state, REPLIES_WRITTEN_POLL);
        }
    }

    /// Whether the PTY's reads, paused for output held behind a waiting read, are to go on now (the pause is
    /// lifted; the caller wakes the actor once it let go of the lock).
    fn unpause(&self, state: &State) -> bool {
        if !self.pause.is_paused() || state.replies.parked() >= PARK_LOW {
            return false;
        }
        self.pause.resume();
        true
    }

    fn pty_ended(&self) {
        self.lock().pty = Pty::Ended;
        self.changed.notify_all();
    }

    /// The program exited: a clipboard read waiting for an answer, and every later one, is denied, so its last output
    /// reaches the terminal and the clients, and the PTY is read to its end.
    fn child_exited(&self, actor: &ActorHandle) {
        let mut state = self.lock();
        state.exited = true;
        state.deny_from_now();
        let wake = self.unpause(&state);
        drop(state);
        self.changed.notify_all();
        self.wake_helper();
        if wake {
            actor.wake_reader();
        }
    }

    /// Keep the program unreaped, its process group signallable, until [`Core::release_reap`]; `false`, holding
    /// nothing, once it is being reaped.
    fn hold_reap(&self) -> bool {
        let mut state = self.lock();
        if state.reaping || state.exit.is_some() {
            return false;
        }
        state.reap_holds += 1;
        true
    }

    /// The grace of a forced kill is over: if the program exited in it, its last output had that time to be read, so
    /// its waiter waits no longer for a PTY that a surviving job holds open. On Windows the kill ends every holder.
    fn leave_pty(&self) {
        let mut state = self.lock();
        if cfg!(unix) && state.exited && state.pty == Pty::Open {
            state.pty = Pty::Left;
        }
        drop(state);
        self.changed.notify_all();
    }

    fn release_reap(&self) {
        let mut state = self.lock();
        state.reap_holds = state.reap_holds.saturating_sub(1);
        drop(state);
        self.changed.notify_all();
    }

    /// The program ended: wait while a handoff holds the pane frozen, then mark it ending, so no handoff takes it from
    /// then on. A pane a handoff committed stays frozen, so its waiter publishes nothing in the old server.
    fn hold_for_handoff(&self) {
        let mut state = self.lock();
        while state.hold.frozen {
            state = Self::wait(&self.changed, state, HELPER_IDLE);
        }
        state.hold.ending = true;
    }

    /// The waiter's turn to reap the program: once no kill holds it (at most [`REAP_HOLD_LIMIT`]), mark it reaping,
    /// so no kill holds it from then on.
    fn begin_reap(&self) {
        let (mut state, _) = self.wait_until(REAP_HOLD_LIMIT, |state| state.reap_holds == 0);
        state.reaping = true;
    }

    /// Wait until `done` holds of the state, at most `timeout`; whether it does.
    fn wait_for(&self, timeout: Duration, done: impl Fn(&State) -> bool) -> bool {
        self.wait_until(timeout, done).1
    }

    /// Wait until `done` holds of the state, at most `timeout`; the state still locked, and whether it does.
    fn wait_until(&self, timeout: Duration, done: impl Fn(&State) -> bool) -> (MutexGuard<'_, State>, bool) {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        while !done(&state) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return (state, false);
            }
            state = Self::wait(&self.changed, state, left);
        }
        (state, true)
    }

    /// Forget the clients whose subscription was dropped now, not at the pane's next event: a leader gone that way
    /// leaves the session unowned and its managed clients are told at once.
    fn prune(&self) {
        self.lock().prune();
    }

    /// Record the program's end and tell every client, a client that fell behind first given the session's last
    /// snapshot ([`last_snapshots`]); no client is attached, or leads, from then on.
    fn end(&self, status: ExitStatus) {
        let mut state = self.lock();
        // output still held behind a read (the PTY ended before the program) goes in before the end
        state.deny_from_now();
        drop(self.outlet.take());
        last_snapshots(&mut state);
        state.clients.exit(&status);
        state.lead = Lead::new();
        state.exit = Some(status);
        state.held = None;
        let on_end = std::mem::take(&mut state.on_end);
        drop(state);
        self.changed.notify_all();
        self.timer.notify_all();
        for (_, hook) in on_end {
            hook();
        }
    }

    /// Wait, at most `wait`, until a snapshot can be taken (the terminal's continuation is known, or the session has
    /// no output yet); the state, still locked. For a client that shows `images`, the first [`UPLOAD_WAIT`] of that wait
    /// is also for the end of an image that the program sends in parts, so that the image comes with its pixels. After
    /// it, the image comes late (`pane/images.rs`).
    ///
    /// # Errors
    ///
    /// [`AttachError::Ended`] once the program ended; [`AttachError::Unavailable`] when no cut came in time.
    fn wait_for_cut(&self, wait: Duration, images: bool) -> Result<MutexGuard<'_, State>, AttachError> {
        let start = Instant::now();
        let cut = |state: &State| state.offset == 0 || snapshot::cut_available(&state.terminal);
        if images {
            // in this order: a look for a cut can copy a long sequence
            let whole = |state: &State| !state.upload_goes_on() && cut(state);
            let (state, done) = self.wait_until(UPLOAD_WAIT.min(wait), |state| state.exit.is_some() || whole(state));
            if done && state.exit.is_none() {
                return Ok(state);
            }
        }
        let left = wait.saturating_sub(start.elapsed());
        let (state, _) = self.wait_until(left, |state| state.exit.is_some() || cut(state));
        if state.exit.is_some() {
            return Err(AttachError::Ended);
        }
        if !cut(&state) {
            return Err(AttachError::Unavailable(SnapshotError::Unavailable));
        }
        Ok(state)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Pane {
    /// Start the session `config` names: its program on a PTY of `config.size`, with the environment
    /// [`child_environment`] makes of its spec, in its spec's working directory (else the home directory of that
    /// environment). The client creating it is attached before the program runs, so it is sent all of its output
    /// from offset zero on, as an attach that creates its session is; it leads the session (told so first when it is
    /// managed).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] for an empty argv; [`io::ErrorKind::NotFound`] for a held create when this
    /// executable's path is unknown ([`PaneConfig::held_runner`]); the terminal could not be created, the PTY opened,
    /// the program started or the PTY's thread started.
    pub fn spawn(config: PaneConfig) -> io::Result<(Self, Attached)> {
        let size = GridSize {
            cols: config.size.cols.max(1),
            rows: config.size.rows.max(1),
        };
        let env = child_environment(&config.spec.env, &config.name, &config.namespace);
        let command = command(&config.spec, &env)?;
        let term = lookup(&env, "TERM").map(str::to_owned);
        let (core, creator) = new_core(&config, size, term.as_deref())?;
        let pty_size = core.lock().pty_size;
        let (Spawned { master, child }, gate) = match config.spec.hold {
            Some(_) => {
                let runner = config.held_runner.as_deref().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "the held program's runner, this executable, is unknown",
                    )
                })?;
                let (spawned, gate) = ngterm_pty::spawn_gated(&held(command, runner), pty_size)?;
                (spawned, Some(gate))
            }
            None => (ngterm_pty::spawn(&command, pty_size)?, None),
        };
        if let Some(gate) = gate {
            core.lock().held = Some(Held {
                gate,
                creator: creator.subscription.id(),
            });
        }
        let id = NEXT_PANE.fetch_add(1, Ordering::Relaxed);
        let killer = child.killer();
        let pid = child.pid();
        #[cfg(windows)]
        let origin = match handoff::Origin::of(&child) {
            Ok(origin) => origin,
            Err(err) => {
                let _ = killer.kill_tree();
                return Err(err);
            }
        };
        let actor = start_threads(id, master, child, &core)?;
        if let Some(bound) = config.spec.hold {
            start_hold_bound(id, &config.name, &core, bound);
        }
        tracing::debug!(session = %config.name, pid, "live session started");
        let pane = Self {
            id,
            pid,
            created_at: unix_seconds(SystemTime::now()),
            tracked_env: tracked(&env, &config.spec.tracked_env),
            resync_budget: config.resync_budget,
            snapshot_wait: config.snapshot_wait,
            kill_grace: config.kill_grace,
            name: config.name,
            core,
            actor,
            killer,
            term,
            handed_over: AtomicBool::new(false),
            #[cfg(unix)]
            adopted: None,
            #[cfg(windows)]
            origin,
        };
        Ok((pane, creator))
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The program's process id.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// When the session was created, in whole seconds since the Unix epoch.
    #[must_use]
    pub fn created_at(&self) -> u64 {
        self.created_at
    }

    /// The values of the spec's tracked variables in the program's environment, in the spec's order; a variable the
    /// environment lacks is left out.
    #[must_use]
    pub fn tracked_env(&self) -> &[(String, String)] {
        &self.tracked_env
    }

    /// Attach a client whose grid is `size`, under explicit leadership when `managed` is given: it is sent a snapshot
    /// of the session at the offset returned, opening its first epoch (normally 1; later when its queue overflows
    /// before that snapshot is sent, which drops it unsent), then the session's output from that offset on. When it
    /// takes the lead ([`super::lead`]), the session takes its size first, so the offset, size and snapshot are the
    /// resized session's; a managed client is told its role before anything else. Waits up to
    /// [`PaneConfig::snapshot_wait`] for a cut, the PTY read meanwhile.
    ///
    /// # Errors
    ///
    /// [`AttachError::Ended`] once the program ended; [`AttachError::Unavailable`] when no snapshot could be taken,
    /// with nothing changed (no cut in time), or with the client attached for a moment and gone again (the formatter
    /// failed after the lead took its size).
    pub fn try_attach(&self, size: GridSize, managed: Option<&Managed>) -> Result<Attached, AttachError> {
        self.attach_with(size, managed, ReplyMetadata::default())
    }

    /// [`Pane::try_attach`] of a client whose facts for the replies are `metadata` ([`Pane::set_metadata`]), which
    /// count from its attach on when it owns the replies. It is told whether it owns them after its role, before its
    /// snapshot.
    ///
    /// # Errors
    ///
    /// As [`Pane::try_attach`].
    pub fn attach_with(
        &self,
        size: GridSize,
        managed: Option<&Managed>,
        metadata: ReplyMetadata,
    ) -> Result<Attached, AttachError> {
        self.attach_showing(size, managed, metadata, false)
    }

    /// [`Pane::attach_with`] of a client that gets the session's images too when it shows `images`: its snapshots have
    /// them transparent, and [`Pane::send_images`] sends the pixels. Such a client also waits, at most half a second of
    /// [`PaneConfig::snapshot_wait`], for the end of an image that the program sends in parts.
    ///
    /// # Errors
    ///
    /// As [`Pane::try_attach`].
    pub fn attach_showing(
        &self,
        size: GridSize,
        managed: Option<&Managed>,
        metadata: ReplyMetadata,
        images: bool,
    ) -> Result<Attached, AttachError> {
        let mut state = self.core.wait_for_cut(self.snapshot_wait, images)?;
        state.prune();
        let id = NEXT_CLIENT.fetch_add(1, Ordering::Relaxed);
        let change = state.lead.attach(id, size, managed);
        state.remember(id, metadata);
        if let Some(size) = change.resize {
            state.resize(size);
        }
        // before the snapshot, which has the new grid
        state.size_terminal();
        let (data, listed) = match capture(&mut state, Kind::Attach, id, images) {
            Ok(captured) => captured,
            Err(err) => {
                let undo = state.lead.detach(id);
                state.tell(&change.notices);
                state.tell(&undo.notices);
                self.release(state);
                return Err(AttachError::Unavailable(err));
            }
        };
        let mut subscription = state.clients.attach(id);
        prune_on_drop(&self.core, &mut subscription);
        state.tell(&change.notices);
        state.introduce(id);
        let (offset, size) = (state.offset, state.size);
        state.clients.snapshot(id, offset, size, data);
        if images {
            state.clients.want_images(id);
            state.clients.images_due(id, listed);
        }
        let attached = Attached {
            subscription,
            offset,
            size,
        };
        self.release(state);
        Ok(attached)
    }

    /// Resync the client `id` after its queue overflowed: a snapshot of the session now, led by the reset
    /// ([`super::snapshot::RESYNC_RESET`]), in place of the output it was not sent, opening its next epoch; its role
    /// is kept. Nothing when it did not overflow. Waits up to [`PaneConfig::snapshot_wait`] for a cut, and for the end of
    /// an image in parts as [`Pane::attach_showing`] does.
    ///
    /// # Errors
    ///
    /// [`ResyncError::Detached`] when it is not attached, [`ResyncError::Ended`] once the program ended, before or
    /// during the wait (the session's last snapshot and its exit are queued instead); [`ResyncError::OverBudget`] past
    /// its [`ResyncBudget`] and [`ResyncError::Unavailable`] without a snapshot, both of which detach it (it leaves the
    /// lead, as a detach does), so its connection is to be closed.
    pub fn resync(&self, id: ClientId) -> Result<(), ResyncError> {
        let mut state = self.core.lock();
        if state.exit.is_some() {
            return Err(ResyncError::Ended);
        }
        match state.clients.overflowed(id) {
            None => return Err(ResyncError::Detached),
            Some(false) => return Ok(()),
            Some(true) => {}
        }
        state.fell_behind(id);
        if !state.clients.spend_resync(id, self.resync_budget, Instant::now()) {
            self.disconnect(state, id);
            return Err(ResyncError::OverBudget);
        }
        let images = state.clients.wants_images(id);
        drop(state);
        let mut state = match self.core.wait_for_cut(self.snapshot_wait, images) {
            Ok(state) => state,
            Err(AttachError::Ended) => return Err(ResyncError::Ended),
            Err(AttachError::Unavailable(err)) => {
                self.disconnect(self.core.lock(), id);
                return Err(ResyncError::Unavailable(err));
            }
        };
        if state.clients.overflowed(id).is_none() {
            return Err(ResyncError::Detached);
        }
        match capture(&mut state, Kind::Resync, id, images) {
            Ok((mut data, listed)) => {
                recover(&state, id, &mut data);
                let (offset, size) = (state.offset, state.size);
                state.clients.snapshot(id, offset, size, data);
                state.clients.images_due(id, listed);
                state.resume_clipboards();
                self.release(state);
                Ok(())
            }
            Err(err) => {
                self.disconnect(state, id);
                Err(ResyncError::Unavailable(err))
            }
        }
    }

    /// Detach the client `id` under the pane's lock, already held, and let go of it.
    fn disconnect(&self, mut state: MutexGuard<'_, State>, id: ClientId) {
        state.clients.detach(id);
        state.fell_behind(id);
        let change = state.lead.detach(id);
        state.tell(&change.notices);
        self.release(state);
    }

    /// Whether an answer the client `id` gave in its epoch `epoch` still counts: the epoch is its current one. An
    /// answer of a superseded epoch (given before a resync) is dropped.
    #[must_use]
    pub fn accepts_reply(&self, id: ClientId, epoch: u64) -> bool {
        self.core.lock().clients.epoch(id) == Some(epoch)
    }

    /// Detach the client `id`; whether it was attached. When it led, the session is left unowned, keeping its size.
    #[must_use]
    pub fn detach(&self, id: ClientId) -> bool {
        let mut state = self.core.lock();
        let attached = state.clients.detach(id);
        state.fell_behind(id);
        let change = state.lead.detach(id);
        state.tell(&change.notices);
        self.release(state);
        attached
    }

    /// The role of the client `id`; `None` when it is not attached.
    #[must_use]
    pub fn role(&self, id: ClientId) -> Option<LeadRole> {
        let mut state = self.core.lock();
        state.prune();
        state.lead.role(id)
    }

    /// The client leading the session.
    #[must_use]
    pub fn leader(&self) -> Option<ClientId> {
        let mut state = self.core.lock();
        state.prune();
        state.lead.leader()
    }

    /// Input the client `id` sent for the program: queued when it leads, or when it takes the lead by typing (an
    /// unmanaged client; the session takes its size first); dropped otherwise. Whether it was queued.
    ///
    /// # Errors
    ///
    /// As [`Pane::write`].
    pub fn input(&self, id: ClientId, data: &[u8]) -> Result<bool, WriteError> {
        let mut state = self.core.lock();
        if state.exit.is_some() {
            return Ok(false);
        }
        state.prune();
        let input = state.lead.input(id, data);
        state.apply(&input.change);
        if !input.forward {
            self.release(state);
            return Ok(false);
        }
        self.send_input(state, data)?;
        Ok(true)
    }

    /// The client `id` cleared the session's terminal; at that offset of the output every client gets what brings its own
    /// to the same state. Whether the client may: it leads, or takes the lead by it as by typing.
    ///
    /// - [`Clear::Screen`] ([`vt::Terminal::clear_screen`]): at a prompt the program is asked to repaint it. While the
    ///   program's output stands inside a sequence, the clear waits for its end. Nothing on the alternate screen.
    /// - [`Clear::Terminal`] ([`vt::Terminal::reset`]): on either screen, and the program is told nothing. At once,
    ///   also inside a sequence, but it waits for the end of one longer than [`snapshot::CONTINUATION_LIMIT`]. The
    ///   title and the directory stay in the session's terminal alone ([`snapshot::reset`]).
    #[must_use]
    pub fn clear(&self, id: ClientId, clear: Clear) -> bool {
        let mut state = self.core.lock();
        if state.exit.is_some() {
            return false;
        }
        state.prune();
        let input = state.lead.cleared(id);
        state.apply(&input.change);
        if input.forward {
            // before the repaint, which the client draws at the new grid
            state.size_terminal();
            state.clear(clear);
        }
        self.release(state);
        input.forward
    }

    /// Queue a client's `data` for the program after every reply made ready before it: behind the replies that wait
    /// for a Kitty barrier, else after the helper wrote those ready, through the PTY's admission rules
    /// ([`Pane::write_after_replies`]). Lets go of the pane's lock.
    fn send_input(&self, state: MutexGuard<'_, State>, data: &[u8]) -> Result<(), WriteError> {
        if self.core.hold_input(&state, data) {
            self.release(state);
            return Ok(());
        }
        let replies = self.core.replies_target(&state);
        self.release(state);
        #[cfg(test)]
        if let Some(hook) = tests::AFTER_RELEASE.with(std::cell::Cell::take) {
            hook(&self.core);
        }
        if let Some(target) = replies {
            self.core.await_replies_written(target);
        }
        self.write_after_replies(data)
    }

    /// Queue `data` through the PTY's admission rules; while only replies keep it out of the input queue, wait for the
    /// program to read them ([`REPLIES_DRAIN_WAIT`]), whenever the helper wrote them.
    fn write_after_replies(&self, data: &[u8]) -> Result<(), WriteError> {
        let came = Instant::now();
        loop {
            let refused = match self.actor.offer_input(data) {
                Ok(()) => return Ok(()),
                Err(refused) => refused,
            };
            if !replies_may_drain(refused, came, Instant::now()) {
                return Err(refused.error);
            }
            #[cfg(test)]
            if let Some(hook) = tests::BEHIND_REPLIES.with(std::cell::Cell::take) {
                hook(&self.core);
            }
            std::thread::sleep(REPLIES_WRITTEN_POLL);
        }
    }

    /// Paste on the authoritative VT for a current client epoch; lazy reads return to that source client.
    ///
    /// # Errors
    /// The actor refused to queue the paste.
    pub fn clipboard_paste(
        &self,
        id: ClientId,
        epoch: u64,
        paste: &crate::protocol::ClipboardPaste,
    ) -> Result<bool, WriteError> {
        let mut state = self.core.lock();
        state.prune();
        if !state.paste_client(id, epoch) || state.exit.is_some() {
            return Ok(false);
        }
        if paste.bridge.as_ref().is_some_and(|bridge| {
            bridge.id.is_empty()
                || bridge.id.len() > 128
                || bridge.available.len() > 16
                || bridge.available.iter().any(|mime| {
                    mime.is_empty() || mime.len() > 256 || mime.bytes().any(|byte| byte.is_ascii_whitespace())
                })
        }) {
            return Ok(false);
        }
        let placeholders: Vec<_> = paste
            .bridge
            .as_ref()
            .map(|bridge| {
                bridge
                    .available
                    .iter()
                    .map(|mime| crate::protocol::ClipboardRepresentation {
                        mime: mime.clone(),
                        data: Vec::new(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let contents: Vec<_> = if paste.bridge.is_some() {
            &placeholders
        } else {
            &paste.contents
        }
        .iter()
        .map(|content| vt::ClipboardContent {
            mime: content.mime.clone(),
            data: content.data.clone(),
        })
        .collect();
        // A contents-only follower cannot service later reads through the owner's clipboard.
        let text_source = paste.text_source || (paste.bridge.is_none() && state.replies.owner() != Some(id));
        let bytes = state.paste_bytes(&contents, text_source, &paste.selection, paste.allow_unsafe);
        let Some(bytes) = bytes else {
            return Ok(false);
        };
        state.lead.pasted(id);
        // registered before the program can read the paste and ask through its bridge
        state.register_paste_bridge(id, epoch, paste.bridge.as_ref(), &bytes);
        let grants = state.terminal.clipboard_grants();
        grants.lock().unwrap_or_else(PoisonError::into_inner).pasted(&bytes);
        if let Err(err) = self.send_input(state, &bytes) {
            self.core.lock().revoke_paste(&bytes);
            return Err(err);
        }
        Ok(true)
    }

    /// The client `id`'s grid is now `size`: the session takes it while the client leads, or once it takes the lead
    /// of an unowned session by resizing (an unmanaged client); otherwise it is only held, for when the client leads.
    pub fn resize_client(&self, id: ClientId, size: GridSize) {
        self.resize_client_with(id, size, None, false);
    }

    /// [`Pane::resize_client`] of a client whose facts for the replies changed with its grid ([`Pane::set_metadata`],
    /// or [`Pane::config_reloaded`] with `reload`): the program is signalled once for both.
    pub fn resize_client_with(&self, id: ClientId, size: GridSize, metadata: Option<ReplyMetadata>, reload: bool) {
        let mut state = self.core.lock();
        if state.exit.is_some() {
            return;
        }
        state.prune();
        let change = state.lead.resize(id, size);
        state.apply(&change);
        match metadata {
            Some(metadata) if reload => state.reload_config(id, metadata),
            Some(metadata) => state.remember(id, metadata),
            None => {}
        }
        self.release(state);
    }

    /// The clients attached.
    #[must_use]
    pub fn clients(&self) -> usize {
        self.core.lock().clients.len()
    }

    /// The session's output bytes so far.
    #[must_use]
    pub fn offset(&self) -> u64 {
        self.core.lock().offset
    }

    /// The session's grid.
    #[must_use]
    pub fn size(&self) -> GridSize {
        self.core.lock().size
    }

    /// Queue `data` as the program's input.
    ///
    /// # Errors
    ///
    /// As [`ActorHandle::write_input`]: the input queue is full, or the PTY takes no more input.
    pub fn write(&self, data: &[u8]) -> Result<(), WriteError> {
        self.actor.write_input(data)
    }

    /// Resize the session's grid: its terminal, its PTY (the program sees the new size before any input queued after
    /// this) and, in order with the output, every client. A zero dimension counts as one; the size it had already
    /// changes nothing. The server's own resize: it bypasses the lead ([`Pane::resize_client`] does not).
    pub fn resize(&self, size: GridSize) {
        let mut state = self.core.lock();
        state.resize(size);
        self.release(state);
    }

    /// Let go of the pane's lock; have the helper thread write the replies made ready under it (a size report the
    /// program asked for, in-band resize notifications, a clipboard read answered, a reply owner's Kitty answers), in
    /// order with every other reply; read the PTY again once the output held behind a clipboard read went through;
    /// and let a held program run once a client other than its creator leads ([`State::take_led_hold`]).
    fn release(&self, mut state: MutexGuard<'_, State>) {
        state.apply_size(&self.actor);
        let wake = self.core.unpause(&state);
        let due = state.take_led_hold();
        drop(state);
        if let Some(held) = due {
            held.release(&self.name);
        }
        self.core.changed.notify_all();
        self.core.wake_helper();
        if wake {
            self.actor.wake_reader();
        }
    }

    /// The client `id`'s facts for the replies are now `metadata` (they replace its earlier ones whole): the session's
    /// terminal answers with them while it owns the replies. Nothing for a client not attached.
    pub fn set_metadata(&self, id: ClientId, metadata: ReplyMetadata) {
        let mut state = self.core.lock();
        if state.exit.is_some() {
            return;
        }
        state.remember(id, metadata);
        self.release(state);
    }

    /// The `cursor-style-blink` of the client `id`'s user is now `blink`: while the client owns the replies, the
    /// session's terminal answers the program as that user's does. Nothing for a client not attached.
    pub fn set_cursor_blink(&self, id: ClientId, blink: Option<bool>, reload: bool) {
        let mut state = self.core.lock();
        if state.exit.is_some() {
            return;
        }
        state.remember_blink(id, blink, reload);
        self.release(state);
    }

    /// Apply the attached client's config facts and send one mode 2031 report when it owns replies.
    pub fn config_reloaded(&self, id: ClientId, metadata: ReplyMetadata) {
        let mut state = self.core.lock();
        if state.exit.is_some() {
            return;
        }
        state.reload_config(id, metadata);
        self.release(state);
    }

    /// The client `id`'s answer to the delegated request `request`, given in its epoch `epoch`: it ends the clipboard
    /// read waiting for it, and the output held behind that read goes on. Whether it was taken: dropped unless that
    /// read was sent to this client in that epoch, still waits (no denial ended it: the owner changing, a deadline)
    /// and the client has not fallen behind since.
    #[must_use]
    pub fn answer(&self, id: ClientId, request: u64, epoch: u64, reply: DelegatedReply) -> bool {
        let mut state = self.core.lock();
        if state.exit.is_some() {
            return false;
        }
        let taken = state.answer(id, request, epoch, Answer::from(reply));
        self.release(state);
        taken
    }

    /// The client `id`'s completion of the Kitty barrier `barrier` it was sent in its epoch `epoch`
    /// ([`ClientEvent::KittyBarrier`](super::clients::ClientEvent)), with what its terminal answered the program's Kitty
    /// graphics commands with since its previous barrier (`answers`, empty for none): they go to the program, whatever
    /// the lead, in the barrier's place among the server's replies. Dropped unless that barrier was sent to this client
    /// in that epoch, still waits and the client has not fallen behind since; answers that are not whole Kitty answers
    /// end the barrier empty. Whether they were taken.
    #[must_use]
    pub fn complete(&self, id: ClientId, barrier: u64, epoch: u64, answers: &[u8]) -> bool {
        let mut state = self.core.lock();
        if state.exit.is_some() {
            return false;
        }
        let taken = state.complete(id, barrier, epoch, answers);
        self.release(state);
        taken
    }

    /// The client owning the session's replies ([`super::replies`]) and the generation of its ownership.
    #[must_use]
    pub fn reply_owner(&self) -> (Option<ClientId>, u32) {
        let mut state = self.core.lock();
        state.prune();
        (state.replies.owner(), state.replies.generation())
    }

    /// Run `read` on the session's terminal, under the pane's lock (no output is fed meanwhile).
    pub fn with_terminal<R>(&self, read: impl FnOnce(&mut vt::Terminal) -> R) -> R {
        read(&mut self.core.lock().terminal)
    }

    /// Run `read` on the session's terminal and its revision ([`Pane::revision`]) together, under the pane's lock;
    /// `None` once the program ended, whose session is gone.
    pub fn observe<R>(&self, read: impl FnOnce(&mut vt::Terminal, u64) -> R) -> Option<R> {
        let mut state = self.core.lock();
        if state.exit.is_some() {
            return None;
        }
        let revision = state.revision;
        Some(read(&mut state.terminal, revision))
    }

    /// Counts the changes of the session's screen: it moves with every read of the PTY, every resize, every
    /// [`Pane::print`] and every clear, and with nothing else (it starts at zero and wraps).
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.core.lock().revision
    }

    /// Write `data` into the session's output as if its program had printed it: the session's terminal and every
    /// client take it at the next offset, in order with the program's output, and the revision moves. Waits up to
    /// [`PaneConfig::snapshot_wait`] for the program's output to stand outside any sequence (the PTY read
    /// meanwhile), so the bytes neither split one of the program's sequences nor are split by it. The terminal's
    /// replies to them are dropped: the program asked for none. Nothing for empty `data`.
    ///
    /// On Windows the pseudoconsole's buffer never holds them, so a later resize of the session, which makes conhost
    /// repaint its viewport from that buffer, paints over what of them the viewport shows
    /// (`docs/backlog/a-windows-resize-repaints-over-printed-text.md`).
    ///
    /// # Errors
    ///
    /// [`PrintError::Ended`] once the program ended; [`PrintError::InsideSequence`] when its output still stood
    /// inside a sequence at the end of the wait, with nothing written.
    pub fn print(&self, data: &[u8]) -> Result<(), PrintError> {
        let (mut state, _) = self.core.wait_until(self.snapshot_wait, |state| {
            state.exit.is_some() || state.terminal.at_ground()
        });
        if state.exit.is_some() {
            return Err(PrintError::Ended);
        }
        if !state.terminal.at_ground() {
            return Err(PrintError::InsideSequence);
        }
        if data.is_empty() {
            return Ok(());
        }
        // the terminal's replies to bytes the program never printed are dropped
        self.core.outlet.discard(true);
        state.feed(data, true);
        self.core.outlet.discard(false);
        // The consent scanner follows printed input without delegating its reads.
        state.replies.observe_print(data);
        state.delegate_printed_writes();
        self.release(state);
        Ok(())
    }

    /// How the program ended; `None` while it runs.
    #[must_use]
    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.core.lock().exit.clone()
    }

    /// Wait at most `timeout` for the program's end to be recorded; how it ended, `None` if it still runs.
    #[must_use]
    pub fn wait_exit(&self, timeout: Duration) -> Option<ExitStatus> {
        self.core.wait_for(timeout, |state| state.exit.is_some());
        self.exit_status()
    }

    /// End the session's program. Without `force`, a hangup to its process group, so a program or a member of its
    /// group that ignores it lives on. With `force`, the hangup and then the kill of [`Pane::end_program`], which end
    /// the group and hang up the terminal's foreground job. No background job of the shell gets a signal. On Windows
    /// either ends the program's job, its whole tree, at once.
    /// Whether the program ended: its exit seen within [`TERMINATION_LIMIT`] of the first signal ([`KILL_LIMIT`] for
    /// a plain kill on Unix, which the program may ignore), and its end recorded after it, once the PTY ended or
    /// [`EXIT_GRACE`] after the exit, however late the exit came. A surviving job that holds the PTY holds up a forced
    /// kill for its grace, or for up to [`EXIT_GRACE`] after the exit when the exit is not seen in the grace.
    ///
    /// # Errors
    ///
    /// A signal could not be sent (on Windows, the job could not be terminated).
    pub fn kill(&self, force: bool) -> io::Result<bool> {
        if self.exit_status().is_some() {
            return Ok(true);
        }
        let certain = force || cfg!(windows);
        let deadline = Instant::now() + if certain { TERMINATION_LIMIT } else { KILL_LIMIT };
        if still_the_program(self) {
            if force {
                self.end_program()?;
            } else {
                self.killer.hang_up()?;
            }
        }
        Ok(self.ends_by(deadline))
    }

    /// herdr's `shutdown_pane_processes` with upstream's reach (module docs): a hangup to the program's process group
    /// and to its terminal's foreground job, up to [`PaneConfig::kill_grace`] for the program, its group and the PTY to
    /// end, then a kill of the group. The foreground job gets only the hangup, so one that ignores it survives: a
    /// restart, which replaces the program, ends it itself. A stopped member of that job is continued after the program
    /// exited. The program is held unreaped for up to [`REAP_HOLD_LIMIT`], so its id still names its group.
    /// Nothing once it is being reaped: its id may be reused by then.
    ///
    /// # Errors
    ///
    /// As [`Pane::kill`]; the kill is sent even when the hangup fails.
    fn end_program(&self) -> io::Result<()> {
        let jobs = Sweeper::live();
        // read before the hangup: the terminal names its foreground group only while the program runs
        let mut left = foreground_left(&jobs, self.pid);
        if !still_the_program(self) || !self.core.hold_reap() {
            return Ok(());
        }
        let program = left.as_ref().map(|left| left.shell);
        let hung_up = self.killer.hang_up();
        if let Some(left) = &left {
            jobs.send(Signal::HangUp, &left.job);
        }
        if hung_up.is_ok() {
            let deadline = Instant::now() + self.kill_grace;
            if self.core.wait_for(self.kill_grace, |state| state.exited) {
                left.take_if(|left| jobs.continue_stopped(left));
            }
            let rest = deadline.saturating_duration_since(Instant::now());
            self.core
                .wait_for(rest, |state| state.exited && state.pty == Pty::Ended);
            // a member that handles the hangup has the grace to, also when it let go of the PTY
            while Instant::now() < deadline && program.is_some_and(|program| jobs.group_outlives(&program)) {
                std::thread::sleep(GROUP_POLL);
            }
        }
        self.core.leave_pty();
        // nothing holds the id of an adopted program that ended, so its group must still be there
        let killed = if program.is_none_or(|program| jobs.is_running(&[program])) {
            self.killer.kill_tree()
        } else {
            Ok(())
        };
        self.core.release_reap();
        if let Some(left) = left {
            jobs.continue_later(left);
        }
        hung_up.and(killed)
    }

    /// Whether the program's exit is seen by `deadline`, and its end then recorded: the waiter records it once the
    /// PTY ended, at most [`EXIT_GRACE`] after the exit, so that wait counts from the exit, not from the kill.
    fn ends_by(&self, deadline: Instant) -> bool {
        let wait = deadline.saturating_duration_since(Instant::now());
        self.core.wait_for(wait, |state| state.exited || state.exit.is_some()) && self.wait_exit(END_LIMIT).is_some()
    }

    /// Run `on_end` once the program's end is recorded (now, if it already is), after the hooks given before it; the
    /// key that [`Pane::forget_end`] takes back, `None` when it ran now.
    pub fn on_end(&self, on_end: Box<dyn FnOnce() + Send>) -> Option<u64> {
        let mut state = self.core.lock();
        if state.exit.is_none() {
            let key = state.next_hook;
            state.next_hook += 1;
            state.on_end.push((key, on_end));
            return Some(key);
        }
        drop(state);
        on_end();
        None
    }

    /// Drops the hook [`Pane::on_end`] gave `key`, which has not run yet: whoever gave it no longer needs it.
    pub fn forget_end(&self, key: u64) {
        self.core.lock().on_end.retain(|(hook, _)| *hook != key);
    }
}

impl Drop for Pane {
    /// A pane let go of while its program runs ends it ([`Pane::end_program`]). The waiter's clone of the
    /// actor keeps reading the PTY until the program's end is recorded, so its last output still reaches the clients.
    fn drop(&mut self) {
        // a pane handed over runs in the new server, or was not the new server's yet (an import that never committed)
        if self.handed_over.load(Ordering::Acquire) {
            return;
        }
        if self.exit_status().is_none()
            && let Err(err) = self.end_program()
        {
            tracing::warn!(session = %self.name, %err, "ending a dropped session's program failed");
        }
    }
}

/// Whether `pane`'s pid still names its program, so its group and its terminal's foreground job may be signalled:
/// always for a child of this server, which holds it unreaped (and on Windows, whose job names the tree); for a program
/// an update handoff brought over on Unix, only while the process of that pid has the program's start time (best
/// effort: nothing holds the pid between this look and the signal).
fn still_the_program(pane: &Pane) -> bool {
    #[cfg(unix)]
    {
        pane.adopted.as_ref().is_none_or(|adopted| adopted.alive(pane.pid))
    }
    #[cfg(windows)]
    {
        let _ = pane;
        true
    }
}

/// The program `pid` with the foreground job of its terminal, which a hangup of the program's group does not reach.
/// `None` when the process table cannot be read, and on Windows, whose job ends the tree at once.
fn foreground_left(jobs: &Sweeper, pid: u32) -> Option<Hangup> {
    if cfg!(windows) {
        return None;
    }
    jobs.hangup(i32::try_from(pid).ok()?)
}

/// The program of `spec` with the environment `env` as its whole environment.
fn command(spec: &SessionSpec, env: &[(String, String)]) -> io::Result<ngterm_pty::Command> {
    // a CMD profile's command text is passed as written (`ShellCommand::argv`): the C runtime's quoting of its quotes
    // would change what cmd runs
    let (program, args) = spec
        .argv
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a session needs a program to run"))?;
    let shell = ngterm_host::command_line::ShellCommand::argv(program, args);
    let mut command = ngterm_pty::Command::new(&shell.program).args(&shell.args).env_clear();
    if let Some(tail) = &shell.raw_tail {
        command = command.raw_arg(tail);
    }
    for (key, value) in env {
        command = command.env(key, value);
    }
    if let Some(cwd) = spec.cwd.as_deref().map(PathBuf::from).or_else(|| home(env)) {
        command = command.cwd(cwd);
    }
    Ok(command)
}

/// `command` run by the held runner `runner` on Unix (`<runner> held -- <program> <argument>...`, [`super::held`]),
/// which waits on its gate first; on Windows the program itself, whose main thread the gate holds.
fn held(command: ngterm_pty::Command, runner: &Path) -> ngterm_pty::Command {
    if cfg!(windows) {
        return command;
    }
    let ngterm_pty::Command {
        program,
        args,
        raw_args,
        ..
    } = command.clone();
    ngterm_pty::Command {
        program: runner.into(),
        args: [super::held::COMMAND.into(), "--".into(), program]
            .into_iter()
            .chain(args)
            .chain(raw_args)
            .collect(),
        raw_args: Vec::new(),
        ..command
    }
}

/// Let a held program run at its `bound` when no other client led by then.
fn start_hold_bound(id: u64, name: &str, core: &Arc<Core>, bound: Duration) {
    keep_hold_bound(name, core, bound, |wait| {
        std::thread::Builder::new()
            .name(format!("live-{id}-hold"))
            .spawn(wait)
            .map(drop)
    });
}

/// [`start_hold_bound`] with the thread that waits for the bound started by `start`; one that cannot start lets the
/// program run at once.
fn keep_hold_bound(
    name: &str,
    core: &Arc<Core>,
    bound: Duration,
    start: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<()>,
) {
    let waiting = Arc::clone(core);
    let owner = name.to_owned();
    let started = start(Box::new(move || {
        let (mut state, _) = waiting.wait_until(bound, |state| state.held.is_none());
        let due = state.held.take();
        drop(state);
        if let Some(held) = due {
            tracing::debug!(session = %owner, "a held live program runs at its bound");
            held.release(&owner);
        }
    }));
    if let Err(err) = started {
        tracing::warn!(%err, "a held live program's bound could not be kept");
        let due = core.lock().held.take();
        if let Some(held) = due {
            held.release(name);
        }
    }
}

/// The home directory of the environment `env`: `HOME`, or `USERPROFILE` on Windows.
fn home(env: &[(String, String)]) -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    lookup(env, name)
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(OsString::from(home)))
}

/// Attach the client creating a session of `size`: it leads, as no client does before it, a managed one is told so
/// before anything else, and its epoch 1 opens with the empty snapshot of a session with no output yet.
fn attach_creator(clients: &mut Clients, lead: &mut Lead, size: GridSize, managed: Option<&Managed>) -> Attached {
    let id = NEXT_CLIENT.fetch_add(1, Ordering::Relaxed);
    // the session starts at the creator's size: the change's resize is the size it has
    let change = lead.attach(id, size, managed);
    let subscription = clients.attach(id);
    for notice in &change.notices {
        clients.role(notice.client, notice.role, notice.generation);
    }
    // the leader owns the replies, in the session's first ownership ([`Replies::new`])
    clients.reply_owner(id, true, 1);
    clients.snapshot(id, 0, size, Vec::new());
    Attached {
        subscription,
        offset: 0,
        size,
    }
}

/// The state of a pane for `config`, its grid `size` and its program's `TERM` `term`, with its creator attached (as
/// [`Pane::spawn`] says), before any program runs.
fn new_core(config: &PaneConfig, size: GridSize, term: Option<&str>) -> io::Result<(Arc<Core>, Attached)> {
    let outlet = Arc::new(Outlet::default());
    let timer = Arc::new(Condvar::new());
    let mut clients = Clients::new(config.client_queue_limit);
    let mut lead = Lead::new();
    let mut creator = attach_creator(&mut clients, &mut lead, size, config.managed.as_ref());
    let replies = Replies::new(
        Arc::clone(&outlet),
        Arc::clone(&timer),
        creator.subscription.id(),
        config.metadata.clone(),
        (config.delegation_wait, config.kitty_wait),
    );
    let terminal = server_terminal(size, config.continuation_limit, &outlet, replies.facts(), term)?;
    let parts = Parts {
        terminal,
        clients,
        lead,
        replies,
        offset: 0,
        revision: 0,
        size,
        frozen: false,
    };
    let core = assemble(parts, timer, outlet);
    prune_on_drop(&core, &mut creator.subscription);
    Ok((core, creator))
}

/// What a pane's state starts from: a new session's, or one an update handoff brought over.
struct Parts {
    terminal: vt::Terminal,
    clients: Clients,
    lead: Lead,
    replies: Replies,
    offset: u64,
    revision: u64,
    size: GridSize,
    frozen: bool,
}

/// A pane's shared state from `parts`, its replies' helper woken by `timer` and its replies queued in `outlet`.
fn assemble(parts: Parts, timer: Arc<Condvar>, outlet: Arc<Outlet>) -> Arc<Core> {
    let pty_size = pty_size(parts.size, parts.replies.facts());
    Arc::new(Core {
        state: Mutex::new(State {
            terminal: parts.terminal,
            clients: parts.clients,
            lead: parts.lead,
            replies: parts.replies,
            offset: parts.offset,
            revision: parts.revision,
            size: parts.size,
            terminal_grid: parts.size,
            pty_size,
            pty: Pty::Open,
            exited: false,
            reap_holds: 0,
            reaping: false,
            exit: None,
            on_end: Vec::new(),
            next_hook: 0,
            hold: Hold {
                frozen: parts.frozen,
                ..Hold::default()
            },
            recovery: Recovery::default(),
            held: None,
        }),
        changed: Condvar::new(),
        timer,
        outlet,
        pause: ReadPause::new(),
    })
}

/// The PTY's size for a session of `grid` that answers with `facts`, so `TIOCGWINSZ` and `CSI 14 t` agree.
fn pty_size(grid: GridSize, facts: &Facts) -> Size {
    let cells = Size::cells(grid.rows, grid.cols);
    if cfg!(windows) {
        // ConPTY has no pixels, and every resize makes conhost repaint
        return cells;
    }
    Size {
        cell_width: facts.cell_width_px,
        cell_height: facts.cell_height_px,
        ..cells
    }
}

/// The snapshot of the session `state` holds ([`snapshot::capture_for`]) of the `kind` given, for the client `id`, and the
/// images it left transparent when the client shows `images`; empty while the session has no output, which its client's
/// terminal already shows.
fn capture(
    state: &mut State,
    kind: Kind,
    id: ClientId,
    images: bool,
) -> Result<(Vec<u8>, snapshot::Listed), SnapshotError> {
    if state.offset == 0 {
        return Ok(Default::default());
    }
    let client = state.lead.size(id).unwrap_or(state.size);
    if images {
        snapshot::capture_with_images(&mut state.terminal, kind, client, state.replies.uploads.unfinished())
    } else {
        let data = snapshot::capture_for(&mut state.terminal, kind, client)?;
        Ok((data, snapshot::Listed::default()))
    }
}

/// Queue the session's last snapshot ([`Kind::Last`]) for each client whose queue overflowed and that was not resynced
/// yet, ahead of its exit, so it ends on the session's final terminal rather than on the output it was sent before it
/// fell behind (a resync of an ended session is none). It needs no cut and is not counted against the client's resync
/// budget.
fn last_snapshots(state: &mut State) {
    for id in state.clients.overflowed_clients() {
        // nothing follows the last snapshot, so it has no images to fill
        match capture(state, Kind::Last, id, false) {
            Ok((mut data, _)) => {
                let (offset, size) = (state.offset, state.size);
                recover(state, id, &mut data);
                state.clients.snapshot(id, offset, size, data);
            }
            Err(err) => {
                tracing::warn!(%err, "a live session's client that fell behind ends without its last snapshot");
            }
        }
    }
}

/// Put into the resync or last `snapshot` of the client `id` the clipboard writes it missed since its copy of the
/// stream stopped ([`super::recovery`]), right after the snapshot's reset.
fn recover(state: &State, id: ClientId, snapshot: &mut Vec<u8>) {
    if let Some(missed_since) = state.clients.missed_since(id) {
        snapshot::insert_after_reset(snapshot, &state.recovery.since(missed_since));
    }
}

/// Have the pane forget the client of `subscription` as soon as it is dropped ([`Core::prune`]), under the pane's
/// lock; nothing once the pane is gone.
fn prune_on_drop(core: &Arc<Core>, subscription: &mut Subscription) {
    let core = Arc::downgrade(core);
    subscription.on_drop(move |_| {
        if let Some(core) = core.upgrade() {
            core.prune();
        }
    });
}

/// The server's terminal for a session of `size`: its replies into `outlet` ([`ServerEffects`]), answering with
/// `facts` and as the terminfo entry `term` (the program's `TERM`, XTGETTCAP's `TN`); Kitty images placed but not
/// loaded from files, temporary files or shared memory, in at most [`KITTY_STORAGE_LIMIT`] and decoded in the bounded
/// memory of [`vt::Terminal::bounded`], since any program may send them to the server of all sessions; a history within
/// [`SCROLLBACK_LIMITS`]; the continuation its snapshots need tracked up to `continuation_limit` bytes.
fn server_terminal(
    size: GridSize,
    continuation_limit: usize,
    outlet: &Arc<Outlet>,
    facts: &Facts,
    term: Option<&str>,
) -> io::Result<vt::Terminal> {
    let mut terminal = vt::Terminal::bounded(size.cols, size.rows, KITTY_STORAGE_LIMIT).map_err(vt_error)?;
    terminal.set_continuation_limit(continuation_limit).map_err(vt_error)?;
    snapshot::mark_default_cursor(&mut terminal).map_err(vt_error)?;
    configure(&mut terminal, size, outlet, facts, term)?;
    Ok(terminal)
}

/// The server's settings of a session's terminal of `size` ([`server_terminal`]) but its continuation tracking and its
/// default cursor, on a new terminal or one an update handoff decoded.
fn configure(
    terminal: &mut vt::Terminal,
    size: GridSize,
    outlet: &Arc<Outlet>,
    facts: &Facts,
    term: Option<&str>,
) -> io::Result<()> {
    terminal.set_scrollback_limits(SCROLLBACK_LIMITS).map_err(vt_error)?;
    terminal
        .set_kitty_image_storage_limit(KITTY_STORAGE_LIMIT)
        .map_err(vt_error)?;
    terminal.set_kitty_image_media(false, None, false).map_err(vt_error)?;
    if let Err(err) = terminal.set_terminfo_name(term.filter(|term| !term.is_empty())) {
        tracing::debug!(%err, ?term, "the session's TERM is no terminfo name; XTGETTCAP TN goes unanswered");
    }
    facts.apply(terminal, None).map_err(vt_error)?;
    let (width, height) = (facts.cell_width_px, facts.cell_height_px);
    if (width, height) != (0, 0) {
        terminal.resize(size.cols, size.rows, width, height).map_err(vt_error)?;
    }
    terminal
        .set_effects(Box::new(ServerEffects::new(Arc::clone(outlet))))
        .map_err(vt_error)?;
    Ok(())
}

fn vt_error(err: vt::Error) -> io::Error {
    io::Error::other(format!("the session's terminal: {err}"))
}

/// The PTY actor: every read into the terminal and the clients, the terminal's replies back to the program; its
/// reads pause on the pane's [`ReadPause`].
fn start_actor(id: u64, master: ngterm_pty::Master, core: &Arc<Core>, quiesced: bool) -> io::Result<ActorHandle> {
    let reading = Arc::clone(core);
    let mut config = ActorConfig::new(format!("live-{id}"), master, Box::new(move |bytes| reading.read(bytes)));
    config.read_pause = core.pause.clone();
    config.initially_quiesced = quiesced;
    let ending = Arc::downgrade(core);
    config.on_exit = Some(Box::new(move |reason: ExitReason| {
        tracing::debug!(?reason, "a live session's PTY actor stopped");
        if let Some(core) = ending.upgrade() {
            core.pty_ended();
        }
    }));
    Actor::spawn(config)
}

/// The child's waiter: its exit, then the PTY's end (within [`EXIT_GRACE`], or a forced kill's grace), then, once no
/// kill holds it, its reaping, then the end recorded for the clients. The child stays unreaped until then, so a kill
/// still reaches the members of its process group that outlived it.
fn start_waiter(id: u64, mut child: Child, core: &Arc<Core>, actor: &ActorHandle) -> io::Result<()> {
    let core = Arc::clone(core);
    // a clone keeps the actor running until the end is recorded, even once the pane is dropped
    let actor = actor.clone();
    std::thread::Builder::new()
        .name(format!("live-{id}-wait"))
        .spawn(move || {
            let reaped = child.wait_exit().and_then(|()| {
                core.hold_for_handoff();
                core.child_exited(&actor);
                actor.child_exited();
                core.wait_for(EXIT_GRACE, |state| state.pty != Pty::Open);
                core.begin_reap();
                child.wait()
            });
            let status = match reaped {
                Ok(status) => ExitStatus::Exited {
                    code: status.exit_code(),
                    signal: status.signal().map(str::to_owned),
                },
                Err(err) => {
                    tracing::warn!(%err, "waiting for a live session's program failed");
                    ExitStatus::Exited { code: 1, signal: None }
                }
            };
            actor.shutdown();
            tracing::debug!(?status, "a live session's program ended");
            core.end(status);
        })
        .map(drop)
}

/// The pane's threads: the PTY actor, the replies' helper and the child's waiter. When one cannot start, the
/// program is ended (it would never get its output read) and so is what started.
fn start_threads(id: u64, master: ngterm_pty::Master, child: Child, core: &Arc<Core>) -> io::Result<ActorHandle> {
    let killer = child.killer();
    let actor = match start_actor(id, master, core, false) {
        Ok(actor) => actor,
        Err(err) => {
            let _ = killer.kill_tree();
            return Err(err);
        }
    };
    if let Err(err) = start_helper(id, core, &actor) {
        let _ = killer.kill_tree();
        actor.shutdown();
        return Err(err);
    }
    if let Err(err) = start_waiter(id, child, core, &actor) {
        let _ = killer.kill_tree();
        actor.shutdown();
        // the helper ends with the session
        core.end(ExitStatus::Exited { code: 1, signal: None });
        return Err(err);
    }
    Ok(actor)
}

/// Whether input that came at `came` and was `refused` still waits at `now` for the program to read the replies.
fn replies_may_drain(refused: Refused, came: Instant, now: Instant) -> bool {
    refused
        .behind_replies
        .is_some_and(|unread_since| now < unread_since.min(came) + REPLIES_DRAIN_WAIT)
}

/// The replies' helper thread ([`run_helper`]), until the session's end.
fn start_helper(id: u64, core: &Arc<Core>, actor: &ActorHandle) -> io::Result<()> {
    let core = Arc::clone(core);
    let actor = actor.clone();
    std::thread::Builder::new()
        .name(format!("live-{id}-replies"))
        .spawn(move || run_helper(&core, &actor))
        .map(drop)
}

/// The one writer of the terminal's replies: it takes the replies ready under the pane's lock and writes each batch
/// before it takes the next, so the program reads them in the order they were made ready, whichever thread made them
/// (a read of the PTY, a client's answer, a resize, a deadline). It also denies a clipboard read whose time is up or
/// that was cancelled, ends the Kitty barriers whose time is up, and lets the PTY be read again once the output held
/// behind a read went through. It sleeps on [`Core::timer`] until the next deadline, and ends once the session ended.
fn run_helper(core: &Core, actor: &ActorHandle) {
    let mut state = core.lock();
    while state.exit.is_none() {
        if state.hold.frozen {
            // a handoff's cut: nothing is written or ended until a thaw wakes it
            state = Core::wait(&core.timer, state, HELPER_IDLE);
            continue;
        }
        let now = Instant::now();
        state.expire(now);
        // a reply owner can change where no caller has the actor: a dropped subscription, a read of the PTY
        state.apply_size(actor);
        let replies = core.outlet.take();
        let wake = core.unpause(&state);
        if !replies.is_empty() || wake {
            state.hold.helper_busy = true;
            drop(state);
            for reply in replies {
                actor.write_reply(&reply);
            }
            if wake {
                actor.wake_reader();
            }
            state = core.lock();
            state.hold.helper_busy = false;
            state.hold.batches_written += 1;
            core.changed.notify_all();
            continue;
        }
        let wait = state
            .replies
            .deadline()
            .map_or(HELPER_IDLE, |deadline| deadline.saturating_duration_since(now));
        state = Core::wait(&core.timer, state, wait);
    }
}

/// The program's environment for the session `name` of the namespace `namespace`: the spec's `env` as given (a later
/// assignment of a name replacing the earlier one in place), without [`MANAGED_VARIABLES`], with
/// [`SESSION_VARIABLE`] and [`DIRECTORY_VARIABLE`] set, and `TERM` set to [`FALLBACK_TERM`] when it is unset or
/// `dumb`. Names compare without case on Windows, as its environment does.
#[must_use]
pub fn child_environment(env: &[(String, String)], name: &str, namespace: &Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::with_capacity(env.len() + 3);
    for (key, value) in env {
        set(&mut out, key, value.clone());
    }
    out.retain(|(key, _)| !MANAGED_VARIABLES.iter().any(|managed| same_name(key, managed)));
    set(&mut out, SESSION_VARIABLE, name.to_owned());
    set(&mut out, DIRECTORY_VARIABLE, namespace.to_string_lossy().into_owned());
    if lookup(&out, "TERM").is_none_or(|term| term == "dumb") {
        set(&mut out, "TERM", FALLBACK_TERM.to_owned());
    }
    out
}

/// Assign `key` in `env`: in place when it is there, else at the end.
fn set(env: &mut Vec<(String, String)>, key: &str, value: String) {
    match env.iter_mut().find(|(existing, _)| same_name(existing, key)) {
        Some((_, existing)) => *existing = value,
        None => env.push((key.to_owned(), value)),
    }
}

fn same_name(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn lookup<'a>(env: &'a [(String, String)], name: &str) -> Option<&'a str> {
    env.iter()
        .find(|(key, _)| same_name(key, name))
        .map(|(_, value)| value.as_str())
}

/// The `names` of `env` with their values, in the order of `names`.
fn tracked(env: &[(String, String)], names: &[String]) -> Vec<(String, String)> {
    names
        .iter()
        .filter_map(|name| lookup(env, name).map(|value| (name.clone(), value.to_owned())))
        .collect()
}

fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Why [`Panes::spawn`] started no session.
#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    /// A session of that name runs.
    #[error("a live session named {0:?} already exists")]
    Exists(String),
    #[error("the live session could not be started: {0}")]
    Io(#[from] io::Error),
}

/// The server's panes by session name. A pane is forgotten once its program ended. Clones share the panes.
#[derive(Debug, Clone, Default)]
pub struct Panes {
    panes: Arc<Mutex<HashMap<String, Arc<Pane>>>>,
}

impl Panes {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Start the session `config` names, its creator attached ([`Pane::spawn`]), and hold it until its program
    /// ends.
    ///
    /// # Errors
    ///
    /// [`SpawnError::Exists`] while a session of that name runs; [`Pane::spawn`]'s errors.
    pub fn spawn(&self, config: PaneConfig) -> Result<(Arc<Pane>, Attached), SpawnError> {
        let mut panes = lock(&self.panes);
        if panes.get(&config.name).is_some_and(|pane| pane.exit_status().is_none()) {
            return Err(SpawnError::Exists(config.name));
        }
        let (pane, creator) = Pane::spawn(config)?;
        let pane = Arc::new(pane);
        panes.insert(pane.name.clone(), Arc::clone(&pane));
        drop(panes);
        self.forget_on_end(&pane);
        Ok((pane, creator))
    }

    /// Hold `pane`, one an update handoff brought over ([`Pane::import`]), until its program ends, as
    /// [`Panes::spawn`] holds a new one; it replaces a pane of its name (a server taking over has none).
    pub fn adopt(&self, pane: Pane) -> Arc<Pane> {
        let pane = Arc::new(pane);
        let replaced = lock(&self.panes).insert(pane.name.clone(), Arc::clone(&pane));
        drop(replaced);
        self.forget_on_end(&pane);
        pane
    }

    /// Every pane held, sorted by name.
    #[must_use]
    pub fn all(&self) -> Vec<Arc<Pane>> {
        let mut panes: Vec<Arc<Pane>> = lock(&self.panes).values().cloned().collect();
        panes.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        panes
    }

    /// Forget `pane` once its program ended, unless a later session of its name took its place.
    fn forget_on_end(&self, pane: &Arc<Pane>) {
        let registry: Weak<Mutex<HashMap<String, Arc<Pane>>>> = Arc::downgrade(&self.panes);
        let (name, id) = (pane.name.clone(), pane.id);
        pane.on_end(Box::new(move || {
            let Some(registry) = registry.upgrade() else {
                return;
            };
            let mut panes = lock(&registry);
            // a later session of the same name stays
            if panes.get(&name).is_some_and(|pane| pane.id == id) {
                let ended = panes.remove(&name);
                drop(panes);
                drop(ended);
            }
        }));
    }

    /// The running session `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<Pane>> {
        lock(&self.panes).get(name).cloned()
    }

    /// Stop holding the session `name`; it ends once the last holder of the pane lets go.
    #[must_use]
    pub fn remove(&self, name: &str) -> Option<Arc<Pane>> {
        lock(&self.panes).remove(name)
    }

    /// The running sessions' names, sorted.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = lock(&self.panes).keys().cloned().collect();
        names.sort_unstable();
        names
    }

    #[must_use]
    pub fn len(&self) -> usize {
        lock(&self.panes).len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::io::Read as _;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt as _;

    use super::*;
    use crate::protocol::ColorScheme;
    use crate::server::clients::ClientEvent;

    /// A pane's state with no program (none is needed to feed it), its creator owning the replies with `metadata`.
    pub(super) fn core(metadata: ReplyMetadata) -> (Arc<Core>, Attached) {
        let spec = SessionSpec {
            argv: vec!["none".to_owned()],
            env: Vec::new(),
            cwd: None,
            tracked_env: Vec::new(),
            hold: None,
        };
        let mut config = PaneConfig::new("unit", "unit", spec, GridSize { cols: 80, rows: 24 });
        config.metadata = metadata;
        new_core(&config, config.size, None).unwrap()
    }

    /// A black PNG of `width` x `height`, one bit for each pixel, in base64.
    pub(super) fn png(width: u32, height: u32) -> String {
        use base64::Engine as _;
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_depth(png::BitDepth::One);
        let pixels = vec![0; width.div_ceil(8) as usize * height as usize];
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        base64::engine::general_purpose::STANDARD.encode(&png)
    }

    #[test]
    fn the_pngs_of_one_read_are_decoded_only_while_they_fit_together() {
        let (core, _creator) = core(ReplyMetadata::default());
        let stored = |core: &Core| {
            let mut state = core.lock();
            let graphics = state.terminal.kitty_graphics().unwrap();
            [1, 2, 3].map(|id| graphics.image(id).is_some())
        };
        // 64 MB of pixels each, the most that is stored, from less than 4 KB
        let png = png(4000, 4000);
        let print = |id: u32| format!("\x1b_Ga=T,q=2,f=100,i={id},c=20,r=2;{png}\x1b\\");
        core.read((print(1) + &print(2)).as_bytes());
        assert_eq!(stored(&core), [true, false, false]);
        assert_eq!(core.lock().terminal.cursor().1, 1, "the one refused moves nothing");
        core.read(print(3).as_bytes());
        assert_eq!(
            stored(&core),
            [false, false, true],
            "the next read may take memory again"
        );
        assert_eq!(core.lock().terminal.cursor().1, 2);
    }

    #[test]
    fn the_pngs_of_a_long_read_are_placed_as_a_viewer_with_the_same_bounds_places_them() {
        let (core, _creator) = core(ReplyMetadata::default());
        let png = png(4000, 4000);
        // the terminal ignores a NUL
        let filler = "\0".repeat(vt::WRITE_SLICE);
        let pictures: Vec<_> = (1..=3)
            .map(|id| format!("\x1b_Ga=T,q=2,f=100,i={id},c=20,r=2;{png}\x1b\\{filler}"))
            .collect();
        let output = pictures.concat();
        let mut viewer = vt::Terminal::bounded(80, 24, vt::SESSION_IMAGE_STORAGE).unwrap();
        for slice in output.as_bytes().chunks(vt::WRITE_SLICE) {
            viewer.vt_write(slice);
        }
        core.read(output.as_bytes());
        let cursor = core.lock().terminal.cursor();
        assert_eq!(cursor.1, 3, "each of the three moved the cursor");
        assert_eq!(cursor, viewer.cursor());
    }

    #[test]
    fn a_picture_printed_after_a_wait_has_the_memory_of_a_write_of_its_own() {
        let (core, _creator) = core(ReplyMetadata::default());
        let png = png(4000, 4000);
        let print = |id: u32| format!("\x1b_Ga=T,q=2,f=100,i={id},c=20,r=2;{png}\x1b\\");
        core.read(b"\x1b[");
        let (looked, waits) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                let (mut state, ground) = core.wait_until(HELD_PATIENCE, |state| {
                    looked.send(()).unwrap();
                    state.terminal.at_ground()
                });
                assert!(ground);
                state.feed(print(2).as_bytes(), true);
            });
            // it looked under the lock, so the read gets the lock only once it waits
            waits.recv().unwrap();
            core.read(format!("m{}", print(1)).as_bytes());
            waiter.join().unwrap();
        });
        let mut state = core.lock();
        assert!(state.terminal.kitty_graphics().unwrap().image(2).is_some());
        assert_eq!(state.terminal.cursor().1, 2);
    }

    #[test]
    fn a_flood_of_images_in_a_session_is_bounded() {
        let (core, _creator) = core(ReplyMetadata::default());
        for read in 0..5_u32 {
            let images: Vec<_> = (1..=1_000)
                .map(|id| format!("\x1b_Ga=t,q=2,i={},s=1,v=1,f=32;AQIDBA==\x1b\\", read * 1_000 + id))
                .collect();
            core.read(images.concat().as_bytes());
        }
        let blocks = core.lock().terminal.allocated().unwrap().blocks;
        assert!(blocks <= vt::MAX_IMAGE_BLOCKS, "{blocks}");
    }

    /// The titles a client's terminal reports to its frontend.
    #[derive(Debug, Clone, Default)]
    struct Titles(Arc<Mutex<Vec<String>>>);

    impl vt::Effects for Titles {
        fn title_changed(&mut self, title: &str) {
            self.0.lock().unwrap().push(title.to_owned());
        }
    }

    #[test]
    fn a_client_after_a_reset_gets_the_title_and_the_directory_that_the_program_last_reported() {
        const REPORT: &str = "\x1b]2;one\x07\x1b]7;file://h/a\x07";
        const EMPTY: &str = "\x1b]2;\x07";
        const ROLE: &str = "\x1b]2;ngterm-live-role;n1:leader:1\x1b\\";
        let link = format!(
            "\x1b]2;{}\x07",
            ngterm_core::remote::reconnect::RemoteLinkNotice::title("n1")
        );
        // what the program writes before the reset and after it, and the title then
        let cases = [
            (REPORT.to_owned(), String::new(), "one"),
            (REPORT.to_owned(), "\x1b]2;two\x07".to_owned(), "two"),
            (REPORT.to_owned(), EMPTY.to_owned(), ""),
            (format!("{REPORT}{EMPTY}"), String::new(), ""),
            (format!("{REPORT}{ROLE}"), String::new(), "one"),
            (REPORT.to_owned(), ROLE.to_owned(), "one"),
            (REPORT.to_owned(), link, "one"),
        ];
        for ((before, after, title), by_the_program) in cases
            .iter()
            .flat_map(|case| [true, false].map(|by_the_program| (case, by_the_program)))
        {
            let case = format!("{before:?} {after:?} {by_the_program}");
            let (core, creator) = core(ReplyMetadata::default());
            if by_the_program {
                core.read(format!("{before}\x1bc{after}").as_bytes());
            } else {
                core.read(before.as_bytes());
                core.lock().clear(Clear::Terminal);
                core.read(after.as_bytes());
            }

            let titles = Titles::default();
            let mut attached = vt::Terminal::new(80, 24).unwrap();
            attached.set_effects(Box::new(titles.clone())).unwrap();
            while let Ok(event) = creator.subscription.recv_timeout(Duration::ZERO) {
                if let ClientEvent::Output { data, .. } = event {
                    attached.vt_write(&data);
                }
            }
            let written = format!("{before}{after}").matches("\x1b]2;").count();
            assert_eq!(
                titles.0.lock().unwrap().len(),
                written,
                "the reset reports no title: {case}"
            );

            for kind in [Kind::Attach, Kind::Resync, Kind::Last] {
                let mut later = vt::Terminal::new(80, 24).unwrap();
                let client = creator.subscription.id();
                later.vt_write(&capture(&mut core.lock(), kind, client, false).unwrap().0);
                assert_eq!(later.title(), *title, "{kind:?} {case}");
                assert_eq!(later.pwd(), "file://h/a", "{kind:?} {case}");
            }
        }
    }

    /// Only on Windows did a console host ask for these modes. Elsewhere a program did, and a reset ends them.
    #[test]
    fn a_reset_keeps_the_modes_of_the_console_host_on_windows_alone() {
        let (core, creator) = core(ReplyMetadata::default());
        core.read(b"\x1b[?9001h\x1b[?1004h");
        core.lock().clear(Clear::Terminal);
        let mut attached = vt::Terminal::new(80, 24).unwrap();
        while let Ok(event) = creator.subscription.recv_timeout(Duration::ZERO) {
            if let ClientEvent::Output { data, .. } = event {
                attached.vt_write(&data);
            }
        }
        for mode in [vt::Mode::WIN32_INPUT, vt::Mode::FOCUS_REPORT] {
            assert_eq!(attached.mode(mode), cfg!(windows), "{mode:?}");
            assert_eq!(core.lock().terminal.mode(mode), cfg!(windows), "{mode:?}");
        }
    }

    /// Each client gets the snapshot of its own grid, not of the grid of the one that leads.
    #[test]
    fn a_client_that_follows_gets_the_whole_history_at_its_own_grid() {
        let (core, creator) = core(ReplyMetadata::default());
        let line = "abcdefghij".repeat(30);
        core.read(format!("{line}{}{line}\r\n$ ", "\r\nrow".repeat(20) + "\r\n").as_bytes());
        let mut state = core.lock();
        let grid = GridSize { cols: 50, rows: 40 };
        let (leader, follower) = (creator.subscription.id(), u64::MAX);
        assert_eq!(state.lead.attach(follower, grid, None).resize, None);
        for kind in [Kind::Attach, Kind::Resync, Kind::Last] {
            for (id, GridSize { cols, rows }) in [(leader, state.size), (follower, grid)] {
                let mut client = vt::Terminal::new(cols, rows).unwrap();
                client.set_scrollback_limits(SCROLLBACK_LIMITS).unwrap();
                client.vt_write(&capture(&mut state, kind, id, false).unwrap().0);
                let options = vt::FormatOptions {
                    unwrap: true,
                    trim: true,
                    ..vt::FormatOptions::default()
                };
                let text = client.format(vt::Region::Screen, options).unwrap().unwrap();
                let text = String::from_utf8(text).unwrap();
                assert_eq!(text.matches(&line).count(), 2, "{kind:?}, {cols} columns: {text:?}");
            }
        }
    }

    const HELD_PATIENCE: Duration = Duration::from_secs(60);
    /// A bound no test waits for.
    pub(super) const NO_BOUND: Duration = Duration::from_secs(3600);

    /// A pane whose program writes `ran` into `dir`'s `marker` once let run, held until another client leads or
    /// `bound` passes. On Unix a script that waits on the gate as `ngterm-session held` does stands in for the runner.
    pub(super) fn held_pane(dir: &Path, bound: Duration) -> (Pane, Attached, PathBuf) {
        let marker = dir.join("marker");
        let argv = if cfg!(windows) {
            vec![
                "cmd.exe".to_owned(),
                "/d".to_owned(),
                "/c".to_owned(),
                format!("echo ran> \"{}\"", marker.display()),
            ]
        } else {
            vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                format!("echo ran > '{}'", marker.display()),
            ]
        };
        let spec = SessionSpec {
            argv,
            env: std::env::vars().filter(|(key, _)| key == "PATH").collect(),
            cwd: None,
            tracked_env: Vec::new(),
            hold: Some(bound),
        };
        let mut config = PaneConfig::new("held", dir, spec, GridSize { cols: 80, rows: 24 });
        config.spec.cwd = Some(dir.display().to_string());
        #[cfg(unix)]
        {
            // `/bin/sh held -- <program>...` reads the script `held` from the working directory: no executable
            // written, which another test's fork could keep busy
            config.held_runner = Some(PathBuf::from("/bin/sh"));
            let runner = format!(
                "shift\nx=$(head -c1 \"/dev/fd/${gate}\" | od -An -c | tr -d ' \\n')\n[ -n \"$x\" ] || exit 1\nexec \"$@\"\n",
                gate = ngterm_pty::GATE_VARIABLE,
            );
            std::fs::write(dir.join(crate::server::held::COMMAND), runner).unwrap();
        }
        // a busy server's gate is past descriptor 9, which dash's `<&` refuses
        #[cfg(unix)]
        let _low_descriptors: Vec<_> = (0..10).map(|_| std::fs::File::open("/dev/null").unwrap()).collect();
        let (pane, creator) = Pane::spawn(config).unwrap();
        (pane, creator, marker)
    }

    /// Whether the program of [`held_pane`] wrote its marker within `within`.
    pub(super) fn held_ran(marker: &Path, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        loop {
            if std::fs::read_to_string(marker).is_ok_and(|text| text.trim_end() == "ran") {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_held_program_runs_at_once_when_its_bound_cannot_be_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (pane, _creator, marker) = held_pane(dir.path(), NO_BOUND);
        assert!(!held_ran(&marker, Duration::from_millis(500)), "ran while held");
        keep_hold_bound("held", &pane.core, NO_BOUND, |_| Err(io::Error::other("no thread")));
        assert!(held_ran(&marker, HELD_PATIENCE), "never ran");
        assert!(pane.kill(true).unwrap());
    }

    #[test]
    fn a_held_create_with_no_runner_fails_and_starts_nothing() {
        let spec = SessionSpec {
            argv: vec!["none".to_owned()],
            env: Vec::new(),
            cwd: None,
            tracked_env: Vec::new(),
            hold: Some(NO_BOUND),
        };
        let mut config = PaneConfig::new("held", "unit", spec, GridSize { cols: 80, rows: 24 });
        config.held_runner = None;
        let Err(error) = Pane::spawn(config) else {
            panic!("a held create with no runner started");
        };
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_reply_made_off_the_ptys_thread_is_not_overtaken_by_a_later_reads() {
        let (core, creator) = core(ReplyMetadata::default());
        let owner = creator.subscription.id();
        // the read callback hands no reply back itself: the helper thread writes them all
        assert!(core.read(b"\x1b[?2031h").is_empty());
        // off the PTY's thread, under the pane's lock: the owner turns dark, a mode 2031 report is made
        let dark = ReplyMetadata {
            color_scheme: Some(ColorScheme::Dark),
            ..ReplyMetadata::default()
        };
        core.lock().remember(owner, dark);
        // a read after it: its answer goes behind the report
        assert!(core.read(b"\x1b[5n").is_empty());
        assert_eq!(core.outlet.take(), [b"\x1b[?997;1n".to_vec(), b"\x1b[0n".to_vec()]);
    }

    #[test]
    fn the_program_reads_back_the_cursor_blink_of_the_reply_owner() {
        let (core, creator) = core(ReplyMetadata::default());
        let owner = creator.subscription.id();
        let asked = |output: &str| {
            let _ = core.read(format!("{output}\x1b[?12$p").as_bytes());
            String::from_utf8(core.outlet.take().concat()).unwrap()
        };
        let (on, off) = ("\x1b[?12;1$y", "\x1b[?12;2$y");
        assert_eq!(asked("\x1b[?12l"), off, "no user set a blink");
        core.lock().remember_blink(owner, Some(true), false);
        assert_eq!(asked(""), on);
        assert_eq!(asked("\x1b[?12l"), on, "a set blink stays");
        assert_eq!(asked("\x1b[2 q"), off, "DECSCUSR has its own blink");
        assert_eq!(asked("\x1b[0 q"), on);
        core.lock().remember_blink(owner, Some(false), true);
        assert_eq!(asked("\x1b[?12h"), off);
        core.lock().remember_blink(owner, None, true);
        assert_eq!(asked(""), on, "a reload gives the default again");
        core.lock().remember_blink(ClientId::MAX, Some(false), false);
        assert_eq!(asked(""), on, "a client that is not attached has no say");

        let follower = u64::MAX;
        let leads = |client| {
            let mut state = core.lock();
            let change = state.lead.input(client, b"a").change;
            state.apply(&change);
        };
        let size = core.lock().size;
        let _ = core.lock().lead.attach(follower, size, None);
        core.lock().remember_blink(owner, Some(true), false);
        for reload in [false, true] {
            core.lock().remember_blink(follower, Some(false), reload);
            assert_eq!(asked(""), on, "a client that only follows has no say, reload: {reload}");
        }
        leads(follower);
        assert_eq!(asked(""), off, "the blink follows the lead");
        leads(owner);
        assert_eq!(asked(""), on);
    }

    #[test]
    fn config_reload_reports_once_under_the_lock_before_later_output() {
        for scheme in [ColorScheme::Dark, ColorScheme::Light] {
            let metadata = ReplyMetadata {
                color_scheme: Some(scheme),
                ..ReplyMetadata::default()
            };
            let (core, creator) = core(metadata.clone());
            let owner = creator.subscription.id();
            core.lock().reload_config(owner, metadata.clone());
            assert!(core.outlet.take().is_empty(), "mode 2031 off");
            assert!(core.read(b"\x1b[?2031h").is_empty());
            let report: &[u8] = if scheme == ColorScheme::Dark {
                b"\x1b[?997;1n"
            } else {
                b"\x1b[?997;2n"
            };
            for _ in 0..2 {
                core.lock().reload_config(owner, metadata.clone());
                assert!(core.read(b"\x1b[5n").is_empty());
                assert_eq!(core.outlet.take(), [report.to_vec(), b"\x1b[0n".to_vec()]);
            }
            let other = if scheme == ColorScheme::Dark {
                ColorScheme::Light
            } else {
                ColorScheme::Dark
            };
            core.lock().reload_config(
                owner,
                ReplyMetadata {
                    color_scheme: Some(other),
                    ..metadata
                },
            );
            let report: &[u8] = if other == ColorScheme::Dark {
                b"\x1b[?997;1n"
            } else {
                b"\x1b[?997;2n"
            };
            assert_eq!(core.outlet.take(), [report.to_vec()], "changed scheme reported once");
        }
    }

    #[test]
    fn the_replies_after_a_kitty_command_wait_for_the_owners_answers() {
        let shows = ReplyMetadata {
            kitty_graphics: true,
            ..ReplyMetadata::default()
        };
        let (core, creator) = core(shows);
        let owner = creator.subscription.id();
        let query = b"\x1b_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\x1b\\";
        assert!(
            core.read(&[b"\x1b[5n".as_slice(), query, b"\x1b[c"].concat())
                .is_empty()
        );
        // the answer before the command goes; DA1's waits
        assert_eq!(core.outlet.take(), [b"\x1b[0n".to_vec()]);
        // the owner was sent the output up to the command's ESC, then the barrier, then the rest
        let mut events = Vec::new();
        while let Ok(event) = creator.subscription.recv_timeout(Duration::ZERO) {
            events.push(event);
        }
        let barrier = events
            .iter()
            .position(|event| matches!(event, ClientEvent::KittyBarrier { .. }))
            .unwrap();
        let ClientEvent::KittyBarrier { id, epoch } = events[barrier].clone() else {
            unreachable!()
        };
        let ClientEvent::Output { data, .. } = &events[barrier - 1] else {
            panic!("{events:?}")
        };
        assert!(data.ends_with(&query[..query.len() - 1]), "{data:?}");
        assert!(matches!(&events[barrier + 1], ClientEvent::Output { data, .. } if data == b"\\\x1b[c"));
        // whole Kitty answers only: anything else ends it empty
        let ok = b"\x1b_Gi=31;OK\x1b\\";
        assert!(core.lock().complete(owner, id, epoch, ok));
        assert!(!core.lock().complete(owner, id, epoch, ok), "a second completion");
        assert_eq!(core.outlet.take(), [ok.to_vec(), b"\x1b[?62;22;52c".to_vec()]);
        assert!(core.read(&[query.as_slice(), b"\x1b[c"].concat()).is_empty());
        let next = id + 1;
        assert!(!core.lock().complete(owner, next, epoch, b"\x1b[c"));
        assert_eq!(core.outlet.take(), [b"\x1b[?62;22;52c".to_vec()]);
    }

    #[test]
    fn cancelled_kitty_commands_never_hold_later_replies_at_any_split() {
        for exit in [0x18, 0x1a, 0x9b, 0x80] {
            let input = [b"\x1b_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA".as_slice(), &[exit], b"\x1b[c"].concat();
            for split in 0..=input.len() {
                let (core, creator) = core(ReplyMetadata {
                    kitty_graphics: true,
                    ..ReplyMetadata::default()
                });
                core.read(&input[..split]);
                core.read(&input[split..]);
                assert_eq!(
                    core.outlet.take().concat(),
                    b"\x1b[?62;22;52c",
                    "exit {exit}, split {split}"
                );
                while let Ok(event) = creator.subscription.recv_timeout(Duration::ZERO) {
                    assert!(!matches!(event, ClientEvent::KittyBarrier { .. }));
                }
            }
        }
    }

    #[test]
    fn printed_kitty_commands_open_discard_barriers_only_when_dispatched() {
        let (core, creator) = core(ReplyMetadata {
            kitty_graphics: true,
            ..ReplyMetadata::default()
        });
        let mut state = core.lock();
        let cancelled = b"\x1b_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\x18";
        state.feed(cancelled, true);
        state.replies.observe_print(cancelled);
        assert_eq!(state.replies.deadline(), None);
        let query = b"\x1b_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\x1b\\";
        state.feed(query, true);
        state.replies.observe_print(query);
        let mut barriers = Vec::new();
        while let Ok(event) = creator.subscription.recv_timeout(Duration::ZERO) {
            if let ClientEvent::KittyBarrier { id, epoch } = event {
                barriers.push((id, epoch));
            }
        }
        assert_eq!(barriers.len(), 1);
        let (id, epoch) = barriers[0];
        assert!(state.complete(creator.subscription.id(), id, epoch, b"\x1b_Gi=31;OK\x1b\\"));
        assert!(core.outlet.take().is_empty(), "printed answers are discarded");
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn the_environment_is_the_specs_with_the_sessions_variables() {
        let env = pairs(&[
            ("PATH", "/bin"),
            ("TERM", "xterm-ghostty"),
            ("NGTERM_LIVE_MANAGED", "nonce"),
            ("NGTERM_LIVE_MANAGED_CLAIM", "1"),
            ("NGTERM_LIVE_MANAGED_RECLAIM", "dropped"),
            ("NGTERM_LIVE_SESSION", "outer"),
            ("PATH", "/usr/bin"),
        ]);
        let out = child_environment(&env, "ngterm-1", Path::new("/tmp/ngterm-live-x"));
        assert_eq!(
            out,
            pairs(&[
                ("PATH", "/usr/bin"),
                ("TERM", "xterm-ghostty"),
                ("NGTERM_LIVE_SESSION", "ngterm-1"),
                ("NGTERM_LIVE_DIR", "/tmp/ngterm-live-x"),
            ])
        );
    }

    #[test]
    fn term_is_set_when_unset_or_dumb() {
        for env in [pairs(&[]), pairs(&[("TERM", "dumb")])] {
            let out = child_environment(&env, "s", Path::new("d"));
            assert_eq!(lookup(&out, "TERM"), Some(FALLBACK_TERM));
        }
        let out = child_environment(&pairs(&[("TERM", "")]), "s", Path::new("d"));
        assert_eq!(lookup(&out, "TERM"), Some(""), "an empty TERM is set, and kept");
    }

    #[test]
    fn names_compare_as_the_os_compares_them() {
        let env = pairs(&[("Path", "a"), ("ngterm_live_managed", "n")]);
        let out = child_environment(&env, "s", Path::new("d"));
        if cfg!(windows) {
            assert_eq!(lookup(&out, "PATH"), Some("a"));
            assert!(lookup(&out, "NGTERM_LIVE_MANAGED").is_none());
        } else {
            assert_eq!(lookup(&out, "PATH"), None);
            assert_eq!(lookup(&out, "ngterm_live_managed"), Some("n"));
        }
    }

    #[test]
    fn tracked_variables_keep_the_specs_order_and_skip_the_missing() {
        let env = pairs(&[("A", "1"), ("B", "2")]);
        let names = ["B".to_owned(), "C".to_owned(), "A".to_owned()];
        assert_eq!(tracked(&env, &names), pairs(&[("B", "2"), ("A", "1")]));
    }

    #[test]
    fn the_working_directory_falls_back_to_the_home_of_the_environment() {
        let home_name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let env = pairs(&[(home_name, "/home/someone")]);
        let spec = |cwd: Option<&str>| SessionSpec {
            argv: vec!["prog".to_owned(), "arg".to_owned()],
            env: Vec::new(),
            cwd: cwd.map(str::to_owned),
            tracked_env: Vec::new(),
            hold: None,
        };
        let given = command(&spec(Some("/work")), &env).unwrap();
        assert_eq!(given.cwd.as_deref(), Some(Path::new("/work")));
        assert_eq!(given.args, [OsString::from("arg")]);
        assert!(given.env_clear);
        let fallback = command(&spec(None), &env).unwrap();
        assert_eq!(fallback.cwd.as_deref(), Some(Path::new("/home/someone")));
        assert_eq!(command(&spec(None), &[]).unwrap().cwd, None);
    }

    #[test]
    fn a_cmd_profiles_command_text_runs_as_written() {
        let line = "echo \"two words\" & echo done";
        let spec = SessionSpec {
            argv: ["C:/Windows/System32/cmd.exe", "/D", "/S", "/K", line]
                .map(str::to_owned)
                .to_vec(),
            env: Vec::new(),
            cwd: None,
            tracked_env: Vec::new(),
            hold: None,
        };
        let command = command(&spec, &[]).unwrap();
        if cfg!(windows) {
            assert_eq!(command.args, ["/D", "/S", "/K"].map(OsString::from));
            assert_eq!(command.raw_args, [OsString::from(format!("\"{line}\""))]);
        } else {
            assert_eq!(command.args.len(), 4);
            assert!(command.raw_args.is_empty());
        }
    }

    #[test]
    fn an_empty_argv_is_refused() {
        let spec = SessionSpec {
            argv: Vec::new(),
            env: Vec::new(),
            cwd: None,
            tracked_env: Vec::new(),
            hold: None,
        };
        let err = command(&spec, &[]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn a_pre_epoch_clock_reads_as_zero() {
        assert_eq!(unix_seconds(SystemTime::UNIX_EPOCH), 0);
        assert_eq!(unix_seconds(SystemTime::UNIX_EPOCH + Duration::from_secs(5)), 5);
    }

    /// A test's hook on a moment of the pane's code.
    type Hook = Box<dyn FnOnce(&Core)>;

    thread_local! {
        /// Runs once in [`Pane::send_input`] on this thread, after it let go of the pane's lock.
        pub(super) static AFTER_RELEASE: std::cell::Cell<Option<Hook>> = const { std::cell::Cell::new(None) };
        /// Runs once in [`Pane::write_after_replies`] on this thread, when input starts to wait for the program to
        /// read the replies.
        pub(super) static BEHIND_REPLIES: std::cell::Cell<Option<Hook>> = const { std::cell::Cell::new(None) };
    }

    #[test]
    fn input_waits_for_the_replies_from_the_last_read_or_from_its_own_arrival() {
        let left_unread = Instant::now();
        let came = left_unread + REPLIES_DRAIN_WAIT;
        let last_moment = came + REPLIES_DRAIN_WAIT.saturating_sub(Duration::from_millis(1));
        let behind = |unread_since| Refused {
            error: WriteError::Backpressure,
            behind_replies: unread_since,
        };
        // the program read just before the input came, or while it waits: the whole wait
        for read in [came, came + REPLIES_DRAIN_WAIT / 2] {
            assert!(replies_may_drain(behind(Some(read)), came, last_moment));
            assert!(!replies_may_drain(behind(Some(read)), came, came + REPLIES_DRAIN_WAIT));
        }
        // the program left them unread for the whole wait before the input came
        assert!(!replies_may_drain(behind(Some(left_unread)), came, came));
        assert!(!replies_may_drain(behind(None), came, came));
    }

    /// Input that fits the PTY's queue alone, not beside a reply.
    #[cfg(unix)]
    const LARGE_INPUT: usize = ngterm_pty::DEFAULT_INPUT_LIMIT;
    /// A reply past the tty's own buffer, so a part of it stays in the PTY's queue until the program reads.
    #[cfg(unix)]
    const LARGE_REPLY: usize = 64 * 1024;

    /// A pane whose program reads nothing: the test reads its terminal in its place, at the moment it chooses.
    #[cfg(unix)]
    struct Unread {
        pane: Pane,
        creator: Attached,
        tty: std::fs::File,
        _dir: tempfile::TempDir,
    }

    #[cfg(unix)]
    impl Unread {
        fn new() -> Self {
            const PATIENCE: Duration = Duration::from_secs(10);
            let dir = tempfile::tempdir().unwrap();
            let script = "stty raw -echo; printf 'armed %s.\\r\\n' \"$(tty)\"; exec sleep 60";
            let spec = SessionSpec {
                argv: ["/bin/sh", "-c", script].map(str::to_owned).to_vec(),
                env: std::env::vars().filter(|(key, _)| key == "PATH").collect(),
                cwd: None,
                tracked_env: Vec::new(),
                hold: None,
            };
            let config = PaneConfig::new("drain", dir.path(), spec, GridSize { cols: 80, rows: 24 });
            let (pane, creator) = Pane::spawn(config).unwrap();
            let deadline = Instant::now() + PATIENCE;
            let mut state = pane.core.lock();
            let path = loop {
                if let Some(path) = tty_of(&mut state) {
                    break path;
                }
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "the program never armed");
                state = pane.core.changed.wait_timeout(state, left).unwrap().0;
            };
            drop(state);
            let tty = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOCTTY)
                .open(path)
                .unwrap();
            Self {
                pane,
                creator,
                tty,
                _dir: dir,
            }
        }

        fn input(&self, data: &[u8]) -> Result<bool, WriteError> {
            self.pane.input(self.creator.subscription.id(), data)
        }

        /// Make a large reply ready and wait until the helper wrote it.
        fn write_reply(&self) {
            let mut state = self.pane.core.lock();
            let written = state.hold.batches_written;
            self.pane.core.outlet.push(&vec![b'R'; LARGE_REPLY]);
            self.pane.core.timer.notify_all();
            while state.hold.batches_written == written {
                state = self.pane.core.changed.wait(state).unwrap();
            }
        }

        /// Have the program read the reply when the input starts to wait for that.
        fn read_reply_when_input_waits(&self) {
            let tty = self.tty.try_clone().unwrap();
            BEHIND_REPLIES.with(|hook| hook.set(Some(Box::new(move |_| expect_bytes(&tty, b'R', LARGE_REPLY)))));
        }
    }

    /// The path of the terminal that the program of [`Unread`] printed.
    #[cfg(unix)]
    fn tty_of(state: &mut State) -> Option<String> {
        let screen = crate::server::api::read_screen(&mut state.terminal, state.revision, true).ok()?;
        let (_, rest) = screen.text.split_once("armed ")?;
        rest.split_once('.').map(|(path, _)| path.to_owned())
    }

    /// The next `count` bytes that the program reads are all `byte`.
    #[cfg(unix)]
    fn expect_bytes(mut tty: &std::fs::File, byte: u8, count: usize) {
        let mut read = vec![0; count];
        tty.read_exact(&mut read).unwrap();
        assert!(read.iter().all(|got| *got == byte), "other bytes among the {byte:#x}");
    }

    /// Input too large to fit beside the replies waits for the program to read them, also when the helper wrote them
    /// before the input came.
    #[cfg(unix)]
    #[test]
    fn input_waits_for_the_replies_the_helper_wrote_before_it_came() {
        let unread = Unread::new();
        unread.write_reply();
        unread.read_reply_when_input_waits();
        assert_eq!(unread.input(&vec![b'P'; LARGE_INPUT]), Ok(true));
        expect_bytes(&unread.tty, b'P', LARGE_INPUT);
    }

    /// The same when the helper writes the replies after the input came and before it looks for them.
    #[cfg(unix)]
    #[test]
    fn input_waits_for_the_replies_the_helper_wrote_before_it_looked() {
        let unread = Unread::new();
        unread.read_reply_when_input_waits();
        let core = &unread.pane.core;
        let state = core.lock();
        core.outlet.push(&vec![b'R'; LARGE_REPLY]);
        let written = state.hold.batches_written;
        AFTER_RELEASE.with(|hook| {
            hook.set(Some(Box::new(move |core: &Core| {
                let mut state = core.lock();
                while state.hold.batches_written == written {
                    core.timer.notify_all();
                    state = core.changed.wait(state).unwrap();
                }
            })));
        });
        assert_eq!(unread.pane.send_input(state, &vec![b'P'; LARGE_INPUT]), Ok(()));
        expect_bytes(&unread.tty, b'P', LARGE_INPUT);
    }

    /// Input that the input before it keeps out is refused at once, also with an unread reply in the queue.
    #[cfg(unix)]
    #[test]
    fn input_behind_unread_input_is_refused_without_a_wait() {
        let unread = Unread::new();
        assert_eq!(unread.input(&vec![b'P'; 2 * LARGE_INPUT]), Ok(true));
        BEHIND_REPLIES.with(|hook| hook.set(Some(Box::new(|_| panic!("the input waited")))));
        assert_eq!(unread.input(b"k"), Err(WriteError::Backpressure));
        unread.write_reply();
        assert_eq!(unread.input(b"k"), Err(WriteError::Backpressure));
    }
}

#[cfg(test)]
#[path = "clipboard_tests.rs"]
mod clipboard_tests;
