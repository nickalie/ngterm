//! A live pane's IO: its session on the session server, attached in process through `ngterm-session`'s client
//! library, in place of a PTY and a child. The pane's terminal is fed the session's snapshot and output as it is fed a
//! PTY's (the same mailbox, IO worker and VT slicing); its input, its clears and resets, its
//! grid and its reply facts go to the server.
//!
//! - **What it attaches to** ([`resolve`]): what `ngterm-session attach` would read when the pane ran it as its
//!   command — the attach contract read from the environment the attach would be started in (the app's, under the
//!   launch's variables, `ngterm_session::cli::Contract`), the working directory it would start in, and the session
//!   and creation argv of core's [`LiveAttach`], the data its shell line is made from. A session the attach creates
//!   gets that environment and directory, as the CLI gives it its own.
//! - **Threads**: `pane-live` connects (starting the server when none runs), reads the stream and hands its output to
//!   the pane's mailbox, pausing while the mailbox is past its high mark (the server then resyncs the pane, as any
//!   slow client); the other events that must follow the output fed before them (a snapshot's end, a reply ownership
//!   change, a Kitty barrier, a delegated request, a role report) go through the mailbox too, and the IO worker
//!   handles them ([`handle`]). `pane-live-out` sends the pane's newest grid and facts first, then what it queues
//!   ([`Live::input`] within the pane's write limit, never blocking the caller) in order. A connection that ends without the session's exit (a server
//!   stopping, or handing its sessions to a new build) is attached again as the CLI attaches ([`attach_again`]), under
//!   the lead the pane held, its terminal reset first ([`snapshot::RESYNC_RESET`]).
//! - **Replies**: the server answers the program's queries; the pane's terminal answers none but Kitty graphics
//!   commands, whose answers complete the server's barriers ([`crate::outlet::ReplyOutlet`]). The pane is the reply owner
//!   when the server makes it one: it sends its facts (theme colours, cell size, colour scheme, Kitty graphics) with
//!   the attach and on every change, and the frontend answers a delegated clipboard read as any of the pane's own
//!   ([`crate::PaneEvent::ClipboardRead`]). The clipboard reads in the output are the server's to delegate, so the
//!   pane does not stop at them.
//! - **Lead**: a managed pane's role comes as the attach contract's role title, reported as the pane's title
//!   ([`crate::PaneEvent::Title`]) without touching its terminal's own. The server sends the role before the snapshot,
//!   so the report waits from the start of a connection, and of each snapshot, until that snapshot ended, and then
//!   follows it through the mailbox: a pane uncovered on the report has the session's state, its Kitty keyboard
//!   flags too, as the attach CLI's does.
//! - **End**: the session's exit ends the pane under its [`crate::ExitPolicy`], as the attach CLI's exit with the
//!   program's status did; an attach that can never succeed ([`is_final`]: the session or its server is gone, its
//!   program could not start, a broken attach contract) writes why and ends it with the CLI's status. A first attach
//!   whose connection the server closed before its answer is tried again first, as the CLI's is ([`attach_first`]).
//!   Dropping the pane detaches it, leaving the session running.
//! - **Refused** ([`Reader::connect`]): any other failed attach (a server of another protocol that did not hand its
//!   sessions over, one that does not answer, a broken stream) says nothing about the session, whose program may run
//!   on. The pane stays with the reason on its screen, takes no input, and tries again until it attaches or leaves. An
//!   exit there would close its row, and with it end the session.
//!
//! The snapshot is the server's formatter snapshot, the one the CLI and remote attaches take, not libghostty-vt's
//! binary codec: the codec decodes into a new terminal of the server's settings (the pane's has the frontend's theme,
//! scrollback limits, Kitty storage and effects), and both ends would have to run one pin with a wire choice for it. The
//! images of the session come after that snapshot, as Kitty commands that the server makes ([`AttachEvent::Images`]),
//! when the pane shows images. The IO worker asks for the next part once it fed one to the terminal.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ngterm_core::live::support::LiveAttach;
use ngterm_session::cli::{
    Contract, Origin, Outcome, Prepared, attach_again, attach_first, prepare, process_environment, reattach_failure,
    same_variable, variable,
};
use ngterm_session::client::creating::Creating;
use ngterm_session::client::{
    AttachEvent, AttachReader, AttachWriter, Attachment, Barrier, Client, ClientError, Delegated,
};
use ngterm_session::protocol::{
    self as wire, AttachRefusal, AttachRequest, Clear, DelegatedReply, ExitStatus, Images, LeadRole, Managed,
    ReplyMetadata, SessionSpec,
};
use ngterm_session::server::spawn::{StartError, StartOptions};
use ngterm_session::server::{lead, snapshot};

use crate::effects::{ClipboardAnswer, ClipboardLocation, ColorScheme, PaneEvent};
use crate::mailbox::ReadPause;
use crate::pane::{Shared, lock};
use crate::{GridSize, PaneCommand, PaneError};

/// How long the reader waits on the mailbox's resume before it looks again (a resume wakes it at once).
const PAUSE_POLL: Duration = Duration::from_millis(100);
/// How long a refused pane waits before it attaches again, doubled after each refusal up to [`RETRY_MAX`].
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// The Kitty graphics answers kept for the next barrier at most (the server ends a barrier past 1 MiB held anyway).
const KITTY_ANSWERS_LIMIT: usize = 1024 * 1024;
/// What starts a Kitty graphics answer (`ESC _ G`), the one reply of the pane's terminal a live pane sends.
const KITTY_ANSWER: &[u8] = b"\x1b_G";

/// The session `attach` names under the launch's `command` (its environment over the app's `base`, its working
/// directory, else the app's `current_dir`, a relative one taken from there), prepared as `ngterm-session attach`
/// prepares its command line, environment and directory; a held attach's program waits for a viewer's lead.
pub(crate) fn resolve(
    attach: &LiveAttach,
    command: &PaneCommand,
    base: impl IntoIterator<Item = (String, String)>,
    current_dir: Option<PathBuf>,
) -> Result<Prepared, Outcome> {
    let env = child_environment(command, base);
    let contract = Contract::from_env(|name| variable(&env, name).map(Into::into));
    let cwd = match (&command.cwd, current_dir) {
        (Some(cwd), Some(current_dir)) => Some(current_dir.join(cwd)),
        (cwd, current_dir) => cwd.clone().or(current_dir),
    };
    let origin = Origin {
        env,
        cwd,
        executable: PathBuf::from(&attach.executable),
    };
    let mut prepared = prepare(&contract, &attach.session, attach.argv.clone(), origin)?;
    if attach.hold {
        prepared.spec.hold = Some(ngterm_core::live::support::ATTACH_HOLD);
    }
    Ok(prepared)
}

/// The environment `command`'s child would run in over `base` (the app's, unless it clears it): its removals, then its
/// variables; where names ignore case (Windows) a key stands for every spelling of it ([`same_variable`]).
fn child_environment(command: &PaneCommand, base: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = if command.env_clear {
        Vec::new()
    } else {
        base.into_iter().collect()
    };
    for removed in &command.env_remove {
        let removed = removed.to_string_lossy();
        env.retain(|(key, _)| !same_variable(key, &removed));
    }
    for (key, value) in &command.env {
        let key = key.to_string_lossy();
        env.retain(|(known, _)| !same_variable(known, &key));
        env.push((key.into_owned(), value.to_string_lossy().into_owned()));
    }
    env
}

/// What the IO worker handles in order with the output ([`handle`]); `connection` names the connection a request
/// came on, whose answer no later one takes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LiveMail {
    /// A snapshot ended: its Kitty answers are not the server's.
    SnapshotEnd,
    /// The pane's reply ownership changed: the answers so far are nobody's.
    Owner,
    Barrier {
        barrier: Barrier,
        connection: u64,
    },
    Delegated {
        request: Delegated,
        connection: u64,
    },
    /// The terminal took the images of `epoch`: the next part may come.
    Images {
        epoch: u64,
        connection: u64,
    },
    /// A managed pane's role report, after the snapshot it waited for.
    Role(String),
}

/// A managed pane's role report on its way to the pane, for one connection: it waits from the connection's start, and
/// from each snapshot's start, until that snapshot ended (module docs).
#[derive(Debug)]
struct RoleHold {
    snapshot_due: bool,
    /// The newest report that waits.
    held: Option<String>,
}

impl Default for RoleHold {
    /// The server sends a managed client its role before its first snapshot.
    fn default() -> Self {
        Self {
            snapshot_due: true,
            held: None,
        }
    }
}

impl RoleHold {
    fn snapshot_begin(&mut self) {
        self.snapshot_due = true;
    }

    /// The snapshot ended: the report that waited, to follow it.
    fn snapshot_end(&mut self) -> Option<LiveMail> {
        self.snapshot_due = false;
        self.held.take().map(LiveMail::Role)
    }

    /// A report came: the mail to deliver now, or none while a snapshot is due.
    fn report(&mut self, report: String) -> Option<LiveMail> {
        if self.snapshot_due {
            self.held = Some(report);
            None
        } else {
            Some(LiveMail::Role(report))
        }
    }
}

/// What the pane sends the server: its newest facts first, the rest in order.
#[derive(Debug)]
enum Message {
    Input(Vec<u8>),
    Paste {
        contents: Vec<wire::ClipboardRepresentation>,
        text_source: bool,
        selection: String,
        allow_unsafe: bool,
    },
    Facts(Facts),
    Clear(Clear),
    CursorBlink {
        blink: Option<bool>,
        reload: bool,
    },
    Answer {
        request: Delegated,
        reply: DelegatedReply,
        connection: u64,
    },
    Complete {
        barrier: Barrier,
        data: Vec<u8>,
        connection: u64,
    },
    ImagesTaken {
        epoch: u64,
        connection: u64,
    },
}

/// What the session is still to be told of the pane: its grid and its facts for the replies, where they changed.
#[derive(Debug, Default, PartialEq, Eq)]
struct Facts {
    size: Option<wire::GridSize>,
    metadata: Option<ReplyMetadata>,
    /// A config reload is among the changes: the session reports the colour scheme even when it is unchanged.
    reload: bool,
}

impl Facts {
    fn update(&mut self, newer: Self) {
        self.size = newer.size.or(self.size);
        self.metadata = newer.metadata.or(self.metadata.take());
        self.reload |= newer.reload;
    }

    fn send(self, writer: &AttachWriter) -> Result<(), ClientError> {
        match (self.size, self.metadata) {
            (Some(size), Some(metadata)) => writer.resize_with_metadata(size, metadata, self.reload),
            (Some(size), None) => writer.resize(size),
            (None, Some(metadata)) if self.reload => writer.config_reloaded(metadata),
            (None, Some(metadata)) => writer.metadata(metadata),
            (None, None) => Ok(()),
        }
    }
}

#[derive(Debug, Default)]
struct Outbox {
    /// Only the newest grid and cell size, as each one sent signals the program; sent before the queue, as the resize of
    /// a PTY passes its input.
    facts: Option<Facts>,
    queue: VecDeque<Message>,
    /// Input bytes queued.
    input: usize,
    /// The current connection's writer and its number.
    writer: Option<(u64, AttachWriter)>,
    /// The pane left: nothing more is sent.
    closed: bool,
    /// The last attach was refused: input is refused until the next connection.
    refused: bool,
    /// The last server attached to clears the session's terminal for its clients.
    clears_screen: bool,
}

impl Outbox {
    /// The next message and the current connection, while there is one.
    fn take(&mut self) -> Option<(Message, u64, AttachWriter)> {
        let (connection, writer) = self.writer.clone()?;
        let message = match self.facts.take() {
            Some(facts) => Message::Facts(facts),
            None => self.queue.pop_front()?,
        };
        let bytes = match &message {
            Message::Input(data) => data.len(),
            Message::Paste { contents, .. } => contents.iter().map(|content| content.data.len()).sum(),
            _ => 0,
        };
        self.input = self.input.saturating_sub(bytes);
        Some((message, connection, writer))
    }
}

/// A live pane's attach, shared by the pane, its IO worker and its two threads.
#[derive(Debug)]
pub(crate) struct Live {
    outbox: Mutex<Outbox>,
    outbox_changed: Condvar,
    /// The mailbox's pause of the reader, and the wake of a paused reader.
    pause: ReadPause,
    resumed: (Mutex<()>, Condvar),
    leaving: AtomicBool,
    /// No attach can reach the session (the first, or one after a connection ended without its exit): the session was lost.
    session_lost: AtomicBool,
    /// The most input bytes queued before [`Live::input`] refuses more.
    write_limit: usize,
    /// The delegated requests the frontend has been asked, by their read id.
    pending: Mutex<HashMap<u64, (Delegated, u64)>>,
    next_read: AtomicU64,
    /// The facts last sent, which an attach starts with.
    metadata: Mutex<ReplyMetadata>,
    /// The user's `cursor-style-blink`, which an attach starts with.
    cursor_blink: Mutex<Option<bool>>,
    /// The pane's terminal shows Kitty graphics.
    kitty_graphics: AtomicBool,
    /// The first attach was answered (its session created or found, or the attach failed and the pane's end was
    /// reported), or the pane left.
    first_answer: (Mutex<bool>, Condvar),
}

impl Live {
    pub(crate) fn new(pause: ReadPause, write_limit: usize, kitty_graphics: bool) -> Self {
        Self {
            outbox: Mutex::new(Outbox::default()),
            outbox_changed: Condvar::new(),
            pause,
            resumed: (Mutex::new(()), Condvar::new()),
            leaving: AtomicBool::new(false),
            session_lost: AtomicBool::new(false),
            write_limit,
            pending: Mutex::new(HashMap::new()),
            next_read: AtomicU64::new(0),
            metadata: Mutex::new(ReplyMetadata::default()),
            cursor_blink: Mutex::new(None),
            kitty_graphics: AtomicBool::new(kitty_graphics),
            first_answer: (Mutex::new(false), Condvar::new()),
        }
    }

    /// The first attach was answered, or no attach will come.
    fn first_answered(&self) {
        *lock(&self.first_answer.0) = true;
        self.first_answer.1.notify_all();
    }

    /// Whether the first attach was answered within `timeout` ([`crate::Pane::wait_first_attach`]).
    pub(crate) fn wait_first_answer(&self, timeout: Duration) -> bool {
        let answered = lock(&self.first_answer.0);
        let (answered, _) = self
            .first_answer
            .1
            .wait_timeout_while(answered, timeout, |answered| !*answered)
            .unwrap_or_else(PoisonError::into_inner);
        *answered
    }

    fn post(&self, message: Message) {
        let mut outbox = lock(&self.outbox);
        // a refused pane takes no input, and its answers are for a connection that ended
        if outbox.closed || outbox.refused {
            return;
        }
        outbox.queue.push_back(message);
        drop(outbox);
        self.outbox_changed.notify_all();
    }

    fn tell(&self, newer: Facts) {
        let mut outbox = lock(&self.outbox);
        if outbox.closed {
            return;
        }
        outbox.facts.get_or_insert_default().update(newer);
        drop(outbox);
        self.outbox_changed.notify_all();
    }

    /// Queue input for the session's program; never blocks.
    pub(crate) fn input(&self, data: &[u8]) -> Result<(), PaneError> {
        let mut outbox = lock(&self.outbox);
        if outbox.closed || outbox.refused {
            return Err(PaneError::Closed);
        }
        if outbox.input > 0 && outbox.input + data.len() > self.write_limit {
            return Err(PaneError::Backpressure);
        }
        outbox.input += data.len();
        outbox.queue.push_back(Message::Input(data.to_vec()));
        drop(outbox);
        self.outbox_changed.notify_all();
        Ok(())
    }

    /// Queue bytes the pane itself sends the program (a clear's form feed), past the write limit as the PTY's replies.
    pub(crate) fn program_input(&self, data: &[u8]) {
        self.post(Message::Input(data.to_vec()));
    }

    /// Ask the server to clear the session's terminal, in order with the input; false when the pane is to clear its own
    /// alone: the server cannot, or the pane has no session.
    pub(crate) fn clear(&self, clear: Clear) -> bool {
        let mut outbox = lock(&self.outbox);
        if outbox.closed || outbox.refused || !outbox.clears_screen {
            return false;
        }
        outbox.queue.push_back(Message::Clear(clear));
        drop(outbox);
        self.outbox_changed.notify_all();
        true
    }

    pub(crate) fn paste(
        &self,
        contents: &[crate::ClipboardContent],
        source: crate::PasteSource,
        location: ClipboardLocation,
        allow_unsafe: bool,
    ) -> Result<(), PaneError> {
        let bytes = contents.iter().map(|content| content.data.len()).sum::<usize>();
        let mut outbox = lock(&self.outbox);
        if outbox.closed || outbox.refused {
            return Err(PaneError::Closed);
        }
        if outbox.input != 0 && outbox.input.saturating_add(bytes) > self.write_limit {
            return Err(PaneError::Backpressure);
        }
        outbox.input += bytes;
        outbox.queue.push_back(Message::Paste {
            contents: contents
                .iter()
                .map(|content| wire::ClipboardRepresentation {
                    mime: content.mime.clone(),
                    data: content.data.clone(),
                })
                .collect(),
            text_source: source == crate::PasteSource::Text,
            selection: match location {
                ClipboardLocation::Standard => "c",
                ClipboardLocation::Selection => "s",
                ClipboardLocation::Primary => "p",
            }
            .into(),
            allow_unsafe,
        });
        self.outbox_changed.notify_all();
        Ok(())
    }

    /// Input bytes queued and not sent yet.
    pub(crate) fn queued(&self) -> usize {
        lock(&self.outbox).input
    }

    /// The pane's grid, which the session takes while the pane leads, and its facts when they changed with it (a new
    /// font size): one message, so the program is signalled once.
    pub(crate) fn resize(&self, size: GridSize, metadata: &ReplyMetadata) {
        self.tell(Facts {
            size: Some(grid(size)),
            metadata: self.take_changed(metadata).then(|| metadata.clone()),
            reload: false,
        });
    }

    /// The pane's facts now, sent when they changed.
    pub(crate) fn update_metadata(&self, metadata: ReplyMetadata) {
        if self.take_changed(&metadata) {
            self.tell(Facts {
                metadata: Some(metadata),
                ..Facts::default()
            });
        }
    }

    /// Whether `metadata` differs from the facts last sent, taken as sent.
    fn take_changed(&self, metadata: &ReplyMetadata) -> bool {
        let mut last = lock(&self.metadata);
        let changed = *last != *metadata;
        if changed {
            last.clone_from(metadata);
        }
        changed
    }

    /// A config reload is an event even when its facts are identical. Send both together so a changed scheme
    /// produces one report at the server, and keep the facts for a later reconnect.
    pub(crate) fn config_reloaded(&self, metadata: ReplyMetadata) {
        lock(&self.metadata).clone_from(&metadata);
        self.tell(Facts {
            metadata: Some(metadata),
            reload: true,
            ..Facts::default()
        });
    }

    /// The user's `cursor-style-blink` of a config just applied; a connection to come gets it at its start.
    pub(crate) fn set_cursor_blink(&self, blink: Option<bool>) {
        let mut outbox = lock(&self.outbox);
        *lock(&self.cursor_blink) = blink;
        if outbox.writer.is_some() && !outbox.closed {
            outbox.queue.push_back(Message::CursorBlink { blink, reload: true });
            drop(outbox);
            self.outbox_changed.notify_all();
        }
    }

    pub(crate) fn set_kitty_graphics(&self, shown: bool) {
        self.kitty_graphics.store(shown, Ordering::Release);
    }

    /// The facts of the pane's terminal `shared` for the server's replies.
    pub(crate) fn metadata_of(&self, shared: &Shared, scheme: ColorScheme) -> ReplyMetadata {
        let vt = lock(&shared.vt);
        let colors = vt.terminal.default_colors();
        let rgb = |color: ngterm_ghostty_vt::Rgb| wire::Rgb {
            r: color.r,
            g: color.g,
            b: color.b,
        };
        ReplyMetadata {
            foreground: colors.foreground.map(rgb),
            background: colors.background.map(rgb),
            cursor: colors.cursor.map(rgb),
            palette: colors.palette.iter().copied().map(rgb).collect(),
            cell_width_px: vt.size.cell_width,
            cell_height_px: vt.size.cell_height,
            kitty_graphics: self.kitty_graphics.load(Ordering::Acquire),
            color_scheme: Some(match scheme {
                ColorScheme::Light => wire::ColorScheme::Light,
                ColorScheme::Dark => wire::ColorScheme::Dark,
            }),
        }
    }

    /// The frontend's answer to the clipboard read `id`; one for no read waiting is dropped.
    pub(crate) fn answer(&self, id: u64, answer: ClipboardAnswer) {
        let Some((request, connection)) = lock(&self.pending).remove(&id) else {
            return;
        };
        let reply = crate::bridge::answer_reply(answer);
        self.post(Message::Answer {
            request,
            reply,
            connection,
        });
    }

    /// The mailbox resumed the reader.
    pub(crate) fn wake_reader(&self) {
        let _resumed = lock(&self.resumed.0);
        self.resumed.1.notify_all();
    }

    /// Leave the session running: detach the connection (within the client's `DETACH_WAIT`), drop what is queued, and
    /// let the threads end.
    pub(crate) fn leave(&self) {
        self.leaving.store(true, Ordering::Release);
        self.first_answered();
        let writer = {
            let mut outbox = lock(&self.outbox);
            outbox.closed = true;
            outbox.queue.clear();
            outbox.input = 0;
            outbox.writer.take()
        };
        self.outbox_changed.notify_all();
        self.wake_reader();
        if let Some((_, writer)) = writer
            && let Err(error) = writer.detach()
        {
            tracing::debug!(%error, "detaching the live pane failed");
        }
    }

    fn leaving(&self) -> bool {
        self.leaving.load(Ordering::Acquire)
    }

    /// Whether the session was lost rather than its program ending ([`crate::Pane::session_lost`]).
    pub(crate) fn session_lost(&self) -> bool {
        self.session_lost.load(Ordering::Acquire)
    }

    /// Send on `writer` (connection `connection`) from now on; a pane that left detaches it at once.
    fn install(&self, connection: u64, writer: AttachWriter) {
        let mut outbox = lock(&self.outbox);
        if outbox.closed {
            drop(outbox);
            let _ = writer.detach();
            return;
        }
        outbox.refused = false;
        outbox.clears_screen = writer.clears_screen();
        if let blink @ Some(_) = *lock(&self.cursor_blink) {
            outbox.queue.push_front(Message::CursorBlink { blink, reload: false });
        }
        outbox.writer = Some((connection, writer));
        drop(outbox);
        self.outbox_changed.notify_all();
    }

    /// The connection ended: nothing is sent until the next one, and the requests it delegated are nobody's.
    fn lost(&self) {
        lock(&self.outbox).writer = None;
        lock(&self.pending).clear();
    }

    /// The attach was refused: what was typed for the session is dropped, not kept for whenever it attaches.
    fn refused(&self) {
        let mut outbox = lock(&self.outbox);
        outbox.refused = true;
        outbox.input = 0;
        outbox.queue.clear();
    }

    /// A refused pane's wait before it attaches again; false once the pane left.
    fn wait_retry(&self, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        let mut guard = lock(&self.resumed.0);
        while !self.leaving() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            guard = self
                .resumed
                .1
                .wait_timeout(guard, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        false
    }

    /// The `pane-live-out` thread: the newest facts first, then the queue in order, each message on the connection
    /// current when it is sent; an answer for an earlier connection is dropped.
    pub(crate) fn send_loop(&self) {
        while let Some((message, connection, writer)) = self.next_message() {
            if let Err(error) = send(&writer, connection, message) {
                tracing::debug!(%error, "a live pane's message was not sent");
            }
        }
    }

    /// The next message to send and the connection to send it on, waiting for both; `None` once the pane left.
    fn next_message(&self) -> Option<(Message, u64, AttachWriter)> {
        let mut outbox = lock(&self.outbox);
        loop {
            if outbox.closed {
                return None;
            }
            if let Some(next) = outbox.take() {
                return Some(next);
            }
            outbox = self
                .outbox_changed
                .wait(outbox)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// The reader's wait while the mailbox is past its high mark; false once the pane left.
    fn wait_resumed(&self) -> bool {
        let mut guard = lock(&self.resumed.0);
        while self.pause.is_paused() && !self.leaving() {
            guard = self
                .resumed
                .1
                .wait_timeout(guard, PAUSE_POLL)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        !self.leaving()
    }
}

fn send(writer: &AttachWriter, connection: u64, message: Message) -> Result<(), ClientError> {
    match message {
        Message::Input(data) => writer.input(&data),
        Message::Paste {
            contents,
            text_source,
            selection,
            allow_unsafe,
        } => writer.clipboard_paste(wire::ClipboardPaste {
            bridge: None,
            contents,
            text_source,
            selection,
            allow_unsafe,
        }),
        Message::Facts(facts) => facts.send(writer),
        Message::Clear(clear) => writer.clear(clear).map(drop),
        Message::CursorBlink { blink, reload } => writer.cursor_blink(blink, reload),
        Message::Answer {
            request,
            reply,
            connection: of,
        } if of == connection => writer.answer(request, reply).map(drop),
        Message::Complete {
            barrier,
            data,
            connection: of,
        } if of == connection => writer.complete(barrier, data).map(drop),
        Message::ImagesTaken { epoch, connection: of } if of == connection => writer.images_taken(epoch),
        Message::Answer { .. } | Message::Complete { .. } | Message::ImagesTaken { .. } => Ok(()),
    }
}

fn grid(size: GridSize) -> wire::GridSize {
    wire::GridSize {
        cols: size.cols,
        rows: size.rows,
    }
}

/// The IO worker's side of `mail`, after every output byte before it was fed: a barrier completed with the Kitty
/// answers since the previous one, a delegated read asked of the frontend.
pub(crate) fn handle(live: &Live, shared: &Shared, mail: LiveMail) {
    match mail {
        LiveMail::SnapshotEnd | LiveMail::Owner => drop(shared.take_kitty_answers()),
        LiveMail::Barrier { barrier, connection } => {
            let data = shared.take_kitty_answers();
            live.post(Message::Complete {
                barrier,
                data,
                connection,
            });
        }
        LiveMail::Images { epoch, connection } => live.post(Message::ImagesTaken { epoch, connection }),
        LiveMail::Delegated { request, connection } => {
            let id = live.next_read.fetch_add(1, Ordering::AcqRel) + 1;
            let event = delegated_event(id, &request.request);
            lock(&live.pending).insert(id, (request, connection));
            shared.send(event);
            shared.wake();
        }
        LiveMail::Role(report) => {
            shared.send(PaneEvent::Title(report));
            shared.wake();
        }
    }
}

use crate::bridge::delegated_event;

/// Keep `data`, a reply of the pane's terminal, in `answers` when it is a Kitty graphics answer: the only replies a
/// live pane's terminal sends.
pub(crate) fn keep_kitty_answer(answers: &mut Vec<u8>, data: &[u8]) {
    if data.starts_with(KITTY_ANSWER) && answers.len() + data.len() <= KITTY_ANSWERS_LIMIT {
        answers.extend_from_slice(data);
    }
}

/// Whether an attach claims the lead.
#[derive(Debug, Clone, Copy)]
enum Claim {
    /// As the contract says: a pane's first attach.
    AsAsked,
    /// When the pane led with its role before: a reattach.
    IfLed(Option<LeadRole>),
}

/// How a connection's stream ended.
enum Ended {
    Exit(ExitStatus),
    /// The pane left.
    Left,
    /// The connection ended without the session's exit.
    Lost,
    Failed(String),
}

/// Whether an attach that failed with `error` can never reach the session: it, or the server that ran it, is gone, or
/// its program could not start.
fn is_final(error: &ClientError) -> bool {
    matches!(
        error,
        ClientError::NoServer(_)
            | ClientError::Refused {
                reason: AttachRefusal::Gone | AttachRefusal::CreateFailed,
                ..
            }
    )
}

/// What a pane refused with `error` shows.
fn notice(error: &ClientError) -> String {
    let other_build = match error {
        ClientError::Start(StartError::HandoffFailed { .. }) => true,
        ClientError::Start(StartError::Refused { error, .. }) => error.code == wire::ErrorCode::ProtocolMismatch,
        _ => false,
    };
    if other_build {
        format!(
            "{error}\r\n\r\nThe live session still runs in that server. This pane attaches again when the server is \
             of this build. To end the session and start it again, use Reset Live Sessions… or ngtermctl live reset."
        )
    } else {
        retrying(&error.to_string())
    }
}

fn retrying(reason: &str) -> String {
    format!("{reason}\r\n\r\nThis pane stays open and tries to attach to its live session again.")
}

/// A pane's refused attaches since its last good connection.
#[derive(Debug, Default)]
struct Refusals {
    /// The notice on its screen.
    notice: Option<String>,
    last_wait: Option<Duration>,
}

impl Refusals {
    fn next_wait(&mut self) -> Duration {
        let wait = self.last_wait.map_or(RETRY_MIN, |last| (last * 2).min(RETRY_MAX));
        self.last_wait = Some(wait);
        wait
    }
}

/// The `pane-live` thread's work: attach, read, attach again, end the pane.
pub(crate) struct Reader {
    live: Arc<Live>,
    shared: Arc<Shared>,
    session: Result<Prepared, Outcome>,
    /// The first attach, until it is over: all its tries and the waits between them.
    creating: Option<Creating>,
}

impl Reader {
    /// Make it where the pane opens, before a close of the pane can kill its session ([`Creating::begin`]).
    pub(crate) fn new(live: Arc<Live>, shared: Arc<Shared>, session: Result<Prepared, Outcome>) -> Self {
        let creating = session
            .as_ref()
            .ok()
            .map(|session| Creating::begin(Client::new(&session.directory), &session.name));
        Self {
            live,
            shared,
            session,
            creating,
        }
    }

    pub(crate) fn run(mut self) {
        let session = match &self.session {
            Ok(session) => session.clone(),
            Err(refusal) => {
                self.lose(refusal);
                return self.live.first_answered();
            }
        };
        let mut refusals = Refusals::default();
        let mut role = None;
        let mut claim = Claim::AsAsked;
        let mut connection = 0;
        if let Some(creating) = &self.creating {
            creating.wait_for_earlier();
        }
        loop {
            let attachment = self.connect(&session, claim, &mut refusals);
            if let Some(creating) = self.creating.take() {
                creating.finish();
            }
            let Some(attachment) = attachment else {
                return self.live.first_answered();
            };
            self.live.first_answered();
            connection += 1;
            let Attachment { reader, writer, .. } = attachment;
            self.live.install(connection, writer);
            let fresh = connection == 1 && refusals.notice.is_none();
            refusals = Refusals::default();
            match self.read(reader, &session, connection, fresh, &mut role) {
                Ended::Exit(ExitStatus::Exited { code, signal }) => return self.end(Some(code), signal),
                Ended::Exit(ExitStatus::Unknown) => return self.end(None, None),
                Ended::Left => return,
                Ended::Failed(message) => {
                    self.live.lost();
                    if !self.wait_refused(&mut refusals, retrying(&message)) {
                        return;
                    }
                }
                Ended::Lost => self.live.lost(),
            }
            claim = Claim::IfLed(role);
        }
    }

    /// Attaches to the session: the pane's first attach, or again under the lead it held, as `claim` says. A refusal that is
    /// not final is shown and tried again (module docs); `None` once the pane left or ended.
    fn connect(&self, session: &Prepared, claim: Claim, refusals: &mut Refusals) -> Option<Attachment> {
        loop {
            let error = match self.attach(session, claim) {
                Ok(attachment) => return attachment,
                Err(error) => error,
            };
            if is_final(&error) {
                self.lose(&match claim {
                    Claim::AsAsked => Outcome::failed(error.to_string()),
                    Claim::IfLed(_) => reattach_failure(&session.name, &error),
                });
                return None;
            }
            if !self.wait_refused(refusals, notice(&error)) {
                return None;
            }
        }
    }

    fn attach(&self, session: &Prepared, claim: Claim) -> Result<Option<Attachment>, ClientError> {
        let request = |create| (!self.live.leaving()).then(|| self.request(session, create, claim));
        let images = self
            .live
            .kitty_graphics
            .load(Ordering::Acquire)
            .then_some(Images::Local);
        let client = Client::new(&session.directory).showing(images);
        match claim {
            Claim::AsAsked => {
                let client = client.starting(StartOptions::new(&session.executable));
                attach_first(&client, || request(session.creation()))
            }
            Claim::IfLed(_) => attach_again(&client, || request(None)),
        }
    }

    /// Keeps the pane without its session, `notice` on its screen, until the next try is due; false once the pane left.
    fn wait_refused(&self, refusals: &mut Refusals, notice: String) -> bool {
        self.live.refused();
        self.live.first_answered();
        if refusals.notice.as_ref() != Some(&notice) {
            tracing::warn!(%notice, "a live pane is not attached to its session and tries again");
            self.shared.mailbox().deliver(format!("\r\n{notice}\r\n").as_bytes());
            refusals.notice = Some(notice);
        }
        self.live.wait_retry(refusals.next_wait())
    }

    /// The attach request for `session` at the pane's grid and facts, a managed one claiming the lead as `claim` says.
    fn request(&self, session: &Prepared, create: Option<SessionSpec>, claim: Claim) -> AttachRequest {
        let size = lock(&self.shared.vt).size;
        let managed = session.managed.as_ref().map(|managed| Managed {
            nonce: managed.nonce.clone(),
            claim: match claim {
                Claim::AsAsked => managed.claim,
                Claim::IfLed(role) => role == Some(LeadRole::Leader),
            },
            // a lead lost with the link is taken back once, at the first attach
            reclaim: match claim {
                Claim::AsAsked => managed.reclaim.clone(),
                Claim::IfLed(_) => None,
            },
        });
        AttachRequest {
            name: session.name.clone(),
            create,
            size: grid(size),
            managed,
            metadata: ReplyMetadata {
                // the grid's own, even while a new font size is on its way to `Live::metadata`
                cell_width_px: size.cell_width,
                cell_height_px: size.cell_height,
                ..lock(&self.live.metadata).clone()
            },
        }
    }

    /// Read connection `connection`'s stream into the pane, whose terminal is `fresh` until it shows something, until
    /// it ends.
    fn read(
        &self,
        mut reader: AttachReader,
        session: &Prepared,
        connection: u64,
        fresh: bool,
        role: &mut Option<LeadRole>,
    ) -> Ended {
        let mailbox = self.shared.mailbox();
        // the first snapshot over an earlier connection's screen, or a notice, starts from a reset terminal, as a
        // resync's does
        let mut reset = !fresh;
        let mut role_hold = RoleHold::default();
        let mut output_filter = ngterm_session::attach_tty::filter::OutputFilter::clipboard_only();
        loop {
            let event = match reader.recv() {
                Ok(Some(event)) => event,
                Ok(None) => return Ended::Left,
                Err(_) if self.live.leaving() => return Ended::Left,
                Err(ClientError::Disconnected) => return Ended::Lost,
                Err(error) => return Ended::Failed(error.to_string()),
            };
            match event {
                AttachEvent::SnapshotBegin { .. } => {
                    role_hold.snapshot_begin();
                    let mut filtered = Vec::new();
                    output_filter.delegated_clipboards(false, &mut filtered);
                    if std::mem::take(&mut reset) {
                        output_filter.feed(snapshot::RESYNC_RESET, &mut filtered);
                    }
                    mailbox.deliver(&filtered);
                }
                AttachEvent::Output { data, .. } => {
                    let mut filtered = Vec::new();
                    output_filter.delegated_clipboards(true, &mut filtered);
                    output_filter.feed(&data, &mut filtered);
                    mailbox.deliver(&filtered);
                    if !self.live.wait_resumed() {
                        return Ended::Left;
                    }
                }
                AttachEvent::SnapshotChunk(data) => {
                    // Recovery values pass through without another completion; the filter also follows
                    // the snapshot's parser continuation before ordinary output resumes.
                    let mut filtered = Vec::new();
                    output_filter.delegated_clipboards(false, &mut filtered);
                    output_filter.feed(&data, &mut filtered);
                    mailbox.deliver(&filtered);
                    if !self.live.wait_resumed() {
                        return Ended::Left;
                    }
                }
                AttachEvent::SnapshotEnd => {
                    mailbox.deliver_live(LiveMail::SnapshotEnd);
                    if let Some(mail) = role_hold.snapshot_end() {
                        mailbox.deliver_live(mail);
                    }
                }
                AttachEvent::Images { epoch, data } => {
                    let mut filtered = Vec::new();
                    output_filter.feed(&data, &mut filtered);
                    mailbox.deliver(&filtered);
                    mailbox.deliver_live(LiveMail::Images { epoch, connection });
                }
                AttachEvent::ReplyOwner { .. } => mailbox.deliver_live(LiveMail::Owner),
                AttachEvent::KittyBarrier(barrier) => {
                    mailbox.deliver(output_filter.apc_dispatch_prefix());
                    mailbox.deliver_live(LiveMail::Barrier { barrier, connection });
                }
                AttachEvent::Delegated(request) => mailbox.deliver_live(LiveMail::Delegated { request, connection }),
                AttachEvent::Role { role: told, generation } => {
                    *role = Some(told);
                    if let Some(managed) = &session.managed
                        && let Some(mail) = role_hold.report(lead::role_report(&managed.nonce, told, generation))
                    {
                        mailbox.deliver_live(mail);
                    }
                }
                AttachEvent::Resized { .. } => {}
                AttachEvent::Exit(status) => return Ended::Exit(status),
                AttachEvent::Shutdown(_) => return Ended::Lost,
            }
        }
    }

    /// End the pane with `outcome` as one whose session no attach reached.
    fn lose(&self, outcome: &Outcome) {
        self.live.session_lost.store(true, Ordering::Release);
        self.fail(outcome);
    }

    /// End the pane with `outcome`, its complaint written after the output.
    fn fail(&self, outcome: &Outcome) {
        tracing::warn!(
            code = outcome.code,
            message = outcome.message.as_deref(),
            "a live pane's attach failed"
        );
        if let Some(message) = &outcome.message {
            self.shared.mailbox().deliver(format!("\r\n{message}\r\n").as_bytes());
        }
        self.end(Some(u32::from(outcome.code)), None);
    }

    /// The session's program (or the attach) ended with `code` (`None`: unknown) and `signal`: the pane's end.
    fn end(&self, code: Option<u32>, signal: Option<String>) {
        if self.live.leaving() {
            return;
        }
        let mailbox = self.shared.mailbox();
        mailbox.end_of_output();
        mailbox.child_exited();
        crate::pane::report_exit(&self.shared, code, signal);
    }
}

/// The app's environment as a child inherits it (as the attach CLI reads its own, [`process_environment`]), and its
/// working directory.
pub(crate) fn app_environment() -> (Vec<(String, String)>, Option<PathBuf>) {
    (process_environment(), std::env::current_dir().ok())
}

#[cfg(test)]
mod tests;
