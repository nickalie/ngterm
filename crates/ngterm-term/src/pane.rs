//! [`Pane`]: one terminal — a libghostty-vt terminal behind a mutex, a PTY child, and its threads: the PTY actor's
//! (`ngterm-pty`, feature `local`: reads the PTY into the pane's [`Mailbox`] and writes the input and the terminal's
//! replies to it; one polling thread on Unix, a reader and a writer on Windows), the IO worker (feeds the mailbox's
//! output to the VT, stopping at clipboard reads for their answers), and the waiter (reports the child's exit). A live
//! pane has no PTY and no child: its session's attach stream, read and written by threads of `crate::session_io`,
//! takes the actor's and the waiter's places, and the same IO worker feeds its output to the VT. A HUD's painted pane
//! has neither either: the painter's thread (`crate::painted`) takes their places. A stream pane has none of them
//! either: its embedder's channel ([`crate::stream`]) takes the actor's place, and the embedder reports its end.
//!
//! Locks (Technical Details > Threads): `vt` → `capture` → leaves (`armed`, `published`, `divert`), `vt` → `search`,
//! and `vt` → `events` ← the mailbox ([`crate::mailbox`]), never the reverse; `events` is a leaf. The IO thread holds
//! `vt` for one bounded slice of `vt_write` at a time; input ([`crate::input`]), selection and read-back hold it for
//! one encode or format; the search worker ([`crate::search`]) for one feed, and ticks with `search` alone. Painting
//! ([`Pane::frame`]) `try_lock`s `vt` and then `capture`, keeps `vt` only for the begin phase of the capture, and
//! draws the previous frame when either is busy. Effect callbacks run under `vt` and copy into the event queue, except
//! the render-hold callback, which takes `capture` (VT → capture, the one order) and captures the held frame there;
//! nothing may take `vt` while holding `capture`.
//!
//! A synchronized-output hold the program never ends is ended after a second by whichever comes first: a paint, or
//! the IO worker, which waits on its mailbox with that deadline while a hold is on and wakes the frontend.
//!
//! While the worker waits on a clipboard answer, the program's output waits in the mailbox until the mailbox's high
//! mark pauses the actor's reads ([`crate::mailbox`]); the actor keeps writing the program's input.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
#[cfg(feature = "local")]
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ngterm_core::model::CommandLine;
use ngterm_core::overlay_capture;
use ngterm_ghostty_vt::{self as vt, ReadCandidate, Scanner};
#[cfg(feature = "local")]
use ngterm_pty::{Actor, ActorConfig, ActorHandle, Child, Killer, Master, Spawned};
#[cfg(feature = "local")]
use ngterm_session::cli::{Outcome, Prepared};

use crate::effects::{
    ArmedRead, ArmedSlot, ClipboardAnswer, ClipboardLocation, ClipboardReadRequest, ColorScheme, DivertSlot,
    PaneEffects, PaneEvent, SchemeSlot, TerminalColors,
};
use crate::events::EventQueue;
use crate::exit::{ExitPolicy, Layout};
use crate::input::InputState;
use crate::mailbox::{Answer, Mail, Mailbox, ReadPause, Room};
use crate::outlet::ReplyOutlet;
#[cfg(feature = "local")]
use crate::painted::Painted;
#[cfg(feature = "local")]
use crate::pty::{PaneCommand, Tty};
use crate::render::{Capture, CursorDefaults, Frame, MouseShape, ThemeColors};
use crate::search::SearchSlot;
#[cfg(feature = "local")]
use crate::session_io::{self, Live};
use crate::stream::REPLY_CAP;
use crate::stream::{Gate, Outbound, Stream, StreamFeed, StreamOut};
use crate::{KittyImage, KittyImageKey, PaneError, ScrollbackLimits};

/// The most bytes fed to `vt_write` under one hold of the VT lock.
const VT_SLICE: usize = vt::WRITE_SLICE;
/// How long the exit report waits for the PTY's end, so output written before the exit is processed first.
const EXIT_GRACE: Duration = Duration::from_secs(1);
/// The default limit of the write queue (input waiting for the child).
pub const DEFAULT_WRITE_LIMIT: usize = 1024 * 1024;
/// Ghostty's default Kitty image storage per screen (`image-storage-limit = 320000000`).
pub const DEFAULT_KITTY_IMAGE_LIMIT: u64 = 320_000_000;

/// A pane's grid: cells and the pixel size of one cell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u32,
    pub cell_height: u32,
}

/// Called from the pane's threads when it has news (a frame to draw or events to drain); coalesced until the frontend
/// calls [`Pane::frame`] or [`Pane::take_events`].
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// How a pane's terminal takes memory for Kitty images.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImageMemory {
    /// As Ghostty does: the storage limit counts the pixels stored.
    #[default]
    Library,
    /// For a device with little memory. An image that decodes to more than the terminal may take, alone or with the
    /// others of one write, is refused, and the images before it stay. The number of images and placements and the
    /// memory of all that they need are bounded too, and a flood that passes one of these bounds ends with all of the
    /// pane's images gone.
    Bounded,
}

/// How a pane starts.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent choices of the platform and the launch"
)]
#[derive(Clone)]
pub struct PaneConfig {
    /// The expected per-launch nonce, only for viewers of a capability-advertising attach endpoint.
    pub attach_bridge: Option<String>,
    pub size: GridSize,
    pub scrollback: ScrollbackLimits,
    pub colors: ThemeColors,
    /// The cursor the terminal starts with and returns to.
    pub cursor: CursorDefaults,
    /// The most input bytes queued for the child before [`Pane::write`] refuses more.
    pub write_limit: usize,
    /// The Kitty image storage per screen in bytes; zero turns the Kitty graphics protocol off.
    pub kitty_image_limit: u64,
    /// What images may take besides `kitty_image_limit`.
    pub kitty_image_memory: ImageMemory,
    /// What the end of the program leaves on screen.
    pub exit: ExitPolicy,
    /// Where the program's exit status is written when it ends by itself, before its exit is reported: an overlay
    /// program's status file where no wrapper writes it ([`ngterm_core::overlay_capture`]). A program the pane hangs
    /// up as it goes writes none, as a wrapper the hangup ends writes none.
    pub status_file: Option<PathBuf>,
    /// Grapheme clustering (mode 2027) as the terminal's default, which a reset restores: Ghostty's
    /// `grapheme-width-method = unicode`, its default; `false` is `legacy`.
    pub grapheme_clusters: bool,
    /// The desktop's appearance the terminal answers color scheme queries with ([`Pane::set_color_scheme`]).
    pub color_scheme: ColorScheme,
    /// Keys never take the Kitty keyboard protocol's or `modifyOtherKeys`' encodings, whatever the program asks for
    /// ([`vt::KeyEncoder::set_legacy_only`]): on by default on Windows, whose pseudoconsole drops them. A key is then
    /// legacy unless [`PaneConfig::win32_input`] sends it as a record.
    pub legacy_keys: bool,
    /// The keys of a Windows keyboard go as win32-input-mode records while the program's side asks for them (mode
    /// 9001), as Windows' pseudoconsole does: on by default there. A program that reads key records then gets the key
    /// itself, with its modifiers and its release. Text, pastes and [`Pane::send`] stay plain bytes, and so does a key
    /// whose record the pseudoconsole gives to a virtual terminal program as other bytes, or as none (Shift+Enter).
    /// A viewer's keys go as records whatever this says once the origin's attach client asked for them over the bridge
    /// ([`PaneConfig::attach_bridge`]), in a form that the consoles on the way pass. An envelope of the bridge (a paste, a
    /// clipboard reply) goes to the pane's own console host as presses whatever this says, if that one takes them.
    pub win32_input: bool,
    /// The frontend gives each key of the keyboard as Windows reported it ([`KeyInput::win32`]), as Windows' does: a
    /// key without that data is then no key press and never a record. Elsewhere the encoder finds the record of a key
    /// from its position and its text, for an origin that reads records.
    ///
    /// [`KeyInput::win32`]: crate::KeyInput::win32
    pub native_win32_keys: bool,
    /// The pane's input carries an OSC to its program, so a viewer's attach bridge ([`PaneConfig::attach_bridge`]) may
    /// frame its envelopes to the origin as one. Off by default on Windows, whose pseudoconsole drops every OSC from its
    /// input. The bridge frames them as an APC once the origin says it reads one, or as text where a console host is on
    /// the way ([`PaneConfig::legacy_keys`]) and the origin reads that; without any of them, a paste goes as the plain
    /// paste bytes a local program gets.
    pub bridge_osc_input: bool,
    /// Input held until the program reads a bracketed paste: a launch's input for a shell's line editor.
    pub held_input: Option<HeldInput>,
    pub wake: Option<Wake>,
}

/// Input the pane holds for its program until the program turns bracketed paste (mode 2004) on, as a line editor does
/// once it reads its prompt: `pasted` goes in then. Without it for `patience` after the pane starts, `typed` goes in
/// instead. [`Pane::write`] meanwhile keeps its input, which goes in after the held input, and refuses it past the
/// write limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldInput {
    pub pasted: Vec<u8>,
    pub typed: Vec<u8>,
    pub patience: Duration,
}

/// [`HeldInput`] while the pane holds it: when its patience ends, and the input written meanwhile, which goes in after
/// it.
#[derive(Debug)]
struct Held {
    input: HeldInput,
    deadline: Instant,
    typeahead: Vec<u8>,
}

impl HeldInput {
    /// This input held, its patience counted from now.
    fn due(self) -> Held {
        Held {
            deadline: Instant::now() + self.patience,
            input: self,
            typeahead: Vec::new(),
        }
    }
}

impl PaneConfig {
    #[must_use]
    pub fn new(size: GridSize) -> Self {
        Self {
            attach_bridge: None,
            size,
            scrollback: ScrollbackLimits::default(),
            colors: ThemeColors::default(),
            cursor: CursorDefaults::default(),
            write_limit: DEFAULT_WRITE_LIMIT,
            kitty_image_limit: DEFAULT_KITTY_IMAGE_LIMIT,
            kitty_image_memory: ImageMemory::default(),
            exit: ExitPolicy::default(),
            status_file: None,
            grapheme_clusters: true,
            color_scheme: ColorScheme::default(),
            legacy_keys: cfg!(windows),
            win32_input: cfg!(windows),
            native_win32_keys: cfg!(windows),
            bridge_osc_input: !cfg!(windows),
            held_input: None,
            wake: None,
        }
    }
}

impl std::fmt::Debug for PaneConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PaneConfig")
            .field("attach_bridge", &self.attach_bridge)
            .field("size", &self.size)
            .field("scrollback", &self.scrollback)
            .field("colors", &self.colors)
            .field("cursor", &self.cursor)
            .field("write_limit", &self.write_limit)
            .field("kitty_image_limit", &self.kitty_image_limit)
            .field("kitty_image_memory", &self.kitty_image_memory)
            .field("exit", &self.exit)
            .field("status_file", &self.status_file)
            .field("grapheme_clusters", &self.grapheme_clusters)
            .field("color_scheme", &self.color_scheme)
            .field("legacy_keys", &self.legacy_keys)
            .field("win32_input", &self.win32_input)
            .field("native_win32_keys", &self.native_win32_keys)
            .field("bridge_osc_input", &self.bridge_osc_input)
            .field("held_input", &self.held_input)
            .field("wake", &self.wake.is_some())
            .finish()
    }
}

/// What a paint got: the frame to draw, and whether it is older than the terminal because a lock was busy (draw it,
/// and ask for another frame).
#[derive(Debug, Clone)]
pub struct FrameSnapshot {
    pub frame: Arc<Frame>,
    pub stale: bool,
}

/// Counters of the read path, the VT lock and the attach bridge (profiling, the lock-latency check and the bridge's
/// end-to-end checks).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PaneStats {
    /// Bytes fed to the VT.
    pub bytes: u64,
    /// Chunks of output the IO worker took from the mailbox and fed (one wake each at most): one per call of the
    /// actor's read callback, which can cover several `read` calls on the PTY.
    pub batches: u64,
    /// Frontend wakes actually fired (after coalescing).
    pub wakes: u64,
    /// Time spent in `vt_write`.
    pub vt_nanos: u64,
    /// The longest single hold of the VT lock by the IO thread.
    pub max_hold_nanos: u64,
    /// Pastes sent to the origin in an attach bridge envelope, not as plain input.
    pub bridged_pastes: u64,
    /// Clipboard answers of the frontend sent to the origin, each error that replaces one left out.
    pub bridged_replies: u64,
}

#[derive(Debug, Default)]
struct Counters {
    bytes: AtomicU64,
    batches: AtomicU64,
    wakes: AtomicU64,
    vt_nanos: AtomicU64,
    max_hold_nanos: AtomicU64,
}

/// What the VT lock guards.
pub(crate) struct Vt {
    pub(crate) terminal: vt::Terminal,
    /// The state of the shell's prompt, read from the bytes `terminal` gets ([`crate::prompt_click`]).
    pub(crate) prompt: vt::PromptTracker,
    /// The key and mouse encoders.
    pub(crate) input: InputState,
    /// The grid and cell size the terminal was last resized to.
    pub(crate) size: GridSize,
    /// An input path cleared the selection (taken before the lock is let go, to wake the frontend).
    pub(crate) cleared_selection: bool,
    /// The colors last reported with [`PaneEvent::Colors`].
    colors: vt::TerminalColors,
    /// The pointer's selection gesture, created at the first press ([`crate::gesture`]).
    pub(crate) gesture: Option<vt::SelectionGesture>,
    /// The word boundaries of word selections (`selection-word-chars`); `None` is Ghostty's default set.
    pub(crate) word_boundaries: Option<Vec<u32>>,
    /// A `clear_screen` waits for the program's output to reach a ground point ([`crate::actions`]).
    pub(crate) pending_clear: bool,
    /// The placed Kitty images' pixels, copied on the IO thread after the batches (`kitty::Prefetch`).
    pub(crate) kitty: crate::kitty::Prefetch,
    /// The terminal's one forward-only animation clock, shared by all its views.
    kitty_animation: crate::kitty::Animation,
    /// Grows with every change of the program's screen: its output, a resize, a reset, a clear; not with the
    /// viewport's scroll, the selection or a search, which leave the screen as it was. An active-area read carries
    /// the generation it was made at (`ActiveScreen::generation`, with the `screen-read` feature).
    pub(crate) generation: u64,
    /// The VT was resized to a new column or row count and the program has written nothing since: the screen is the
    /// VT's reflow of the last one the program drew (`ActiveScreen::reflowed`). The same grid again, or a new cell
    /// size alone, reflows nothing and leaves it as it was.
    pub(crate) reflowed: bool,
}

impl Vt {
    fn new(terminal: vt::Terminal, input: InputState, size: GridSize) -> Self {
        Self {
            prompt: vt::PromptTracker::default(),
            input,
            size,
            cleared_selection: false,
            colors: terminal.colors(),
            terminal,
            gesture: None,
            word_boundaries: None,
            pending_clear: false,
            kitty: crate::kitty::Prefetch::default(),
            kitty_animation: crate::kitty::Animation::new(Instant::now()),
            generation: 0,
            reflowed: false,
        }
    }

    /// The program's screen changed (or may have).
    pub(crate) fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Hand the program's output to `write` in the parts that [`vt::PromptTracker`] asks for.
    fn follow(&mut self, mut bytes: &[u8], mut write: impl FnMut(&mut Self, &[u8])) {
        while let Some(end) = self.prompt.scan(bytes) {
            write(self, &bytes[..end]);
            self.prompt
                .settle(self.terminal.alternate_screen(), self.terminal.cursor().0);
            bytes = &bytes[end..];
        }
        write(self, bytes);
    }

    /// Whether an input path cleared the selection under this lock (taking the mark).
    pub(crate) fn take_cleared_selection(&mut self) -> bool {
        std::mem::take(&mut self.cleared_selection)
    }

    /// Scroll the viewport to the bottom; whether it moved.
    pub(crate) fn scroll_to_bottom(&mut self) -> bool {
        if self.terminal.viewport_at_bottom() {
            return false;
        }
        self.terminal.scroll_viewport(vt::Scroll::Bottom);
        true
    }
}

/// `vt_write` of one slice of the program's output; a pending `clear_screen` goes in at the slice's first ground
/// point ([`crate::actions`]).
fn write_slice(shared: &Shared, vt: &mut Vt, slice: &[u8]) {
    vt.changed();
    vt.reflowed = false;
    vt.follow(slice, |vt, part| {
        if !vt.pending_clear {
            vt.terminal.vt_write(part);
            return;
        }
        // without a ground point the whole part was in the middle of something: the clear waits for the next one
        if let Some(consumed) = vt.terminal.vt_write_until_ground(part) {
            crate::actions::apply_clear(shared, vt);
            vt.terminal.vt_write(&part[consumed..]);
        }
    });
}

/// State shared by the pane and its threads.
pub(crate) struct Shared {
    pub(crate) bridge: Mutex<crate::bridge::Peer>,
    pub(crate) vt: Mutex<Vt>,
    capture: Arc<Mutex<Capture>>,
    published: Mutex<Arc<Frame>>,
    armed: ArmedSlot,
    writes: Arc<Mutex<vt::DeferredClipboardWrites>>,
    /// Where the terminal's PTY writes go instead of the reply queue while a paste runs.
    pub(crate) divert: DivertSlot,
    /// [`PaneConfig::held_input`] until it goes in.
    held_input: Mutex<Option<Held>>,
    pub(crate) search: Mutex<SearchSlot>,
    /// Wakes the search worker early (a new needle, the pane going away).
    pub(crate) search_wake: Condvar,
    /// Where the terminal's replies to the program go.
    replies: Arc<ReplyOutlet>,
    /// What reaches the IO worker.
    mailbox: Arc<Mailbox>,
    /// What the frontend did not take yet (shared with the effects).
    events: Arc<EventQueue>,
    /// The last command line (shared with the effects).
    command_line: Arc<Mutex<CommandLine>>,
    /// The color scheme the terminal answers queries with (dark when set).
    scheme: SchemeSlot,
    wake: Option<Wake>,
    wake_pending: AtomicBool,
    /// Clipboard requests the frontend is asked about whose reply to the program is not queued yet.
    clipboard_open: AtomicUsize,
    counters: Counters,
    /// The most input bytes the PTY's actor queues for the child.
    write_limit: usize,
    /// How the program's end is handled, and when the program started (an early failure is reported as one).
    exit: ExitPolicy,
    /// [`PaneConfig::status_file`], taken by whichever comes first: the child's own end, which writes it, or the
    /// pane's drop, which hangs the child up and so drops it.
    status_file: Mutex<Option<PathBuf>>,
    started: Instant,
    /// Set once the IO worker fed the last of the output (or stopped); after EOF it still services animation wakes.
    eof: (Mutex<bool>, Condvar),
    #[cfg(any(test, feature = "test-support"))]
    paint_hooks: PaintHooks,
}

/// What a test makes the next paint do.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct PaintHooks {
    /// Runs once at the start of the next paint, before it takes any lock (tests interleave a second view there).
    #[cfg(test)]
    before: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// The next paint finds the terminal busy ([`Pane::stall_next_paint`]).
    stall: AtomicBool,
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `Some` guard, or `None` when another thread holds the lock.
fn try_lock<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match mutex.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

impl Shared {
    /// Tell the frontend there is news, once until it looks.
    pub(crate) fn wake(&self) {
        if !self.wake_pending.swap(true, Ordering::AcqRel)
            && let Some(wake) = &self.wake
        {
            self.counters.wakes.fetch_add(1, Ordering::Relaxed);
            wake();
        }
    }

    pub(crate) fn send(&self, event: PaneEvent) {
        self.events.push(event);
    }

    /// Queue bytes the terminal answers the program with (never refused; see [`ReplyOutlet`]).
    pub(crate) fn push_reply(&self, bytes: &[u8]) {
        self.replies.push_reply(bytes);
    }

    pub(crate) fn bridge_input(&self, bytes: &[u8]) -> Result<(), PaneError> {
        self.replies.envelope(bytes)
    }

    /// [`ReplyOutlet::takes_presses`].
    pub(crate) fn takes_presses(&self) -> bool {
        self.replies.takes_presses()
    }

    /// Queue bytes the pane itself sends the program (never refused): a reply on a PTY, a live pane's input.
    pub(crate) fn push_input(&self, bytes: &[u8]) {
        self.replies.push_input(bytes);
    }

    /// Keep `bytes` after the held input while the pane holds it; whether it did.
    pub(crate) fn hold_typeahead(&self, bytes: &[u8]) -> Result<bool, PaneError> {
        let mut slot = lock(&self.held_input);
        let Some(held) = slot.as_mut() else {
            return Ok(false);
        };
        let queued = held.typeahead.len() + bytes.len();
        if !held.typeahead.is_empty() && queued > self.write_limit {
            return Err(PaneError::Backpressure);
        }
        // the release queues it as a reply, which is dropped past the reply cap
        let replay = held.input.pasted.len().max(held.input.typed.len());
        if queued + replay > REPLY_CAP.max(self.write_limit) {
            return Err(PaneError::Backpressure);
        }
        held.typeahead.extend_from_slice(bytes);
        Ok(true)
    }

    /// A live pane's Kitty graphics answers since the last call.
    #[cfg(feature = "local")]
    pub(crate) fn take_kitty_answers(&self) -> Vec<u8> {
        self.replies.take_kitty_answers()
    }

    pub(crate) fn mailbox(&self) -> &Mailbox {
        &self.mailbox
    }

    /// Make the next paint convert (and re-check every row's selection); the caller holds the VT lock.
    pub(crate) fn touch_capture(&self) {
        lock(&self.capture).touch();
    }

    /// The selection changed: as [`Self::touch_capture`], and `backward` as [`Frame::selection_backward`].
    pub(crate) fn selection_changed(&self, backward: bool) {
        lock(&self.capture).selection_changed(backward);
    }

    /// The frame last published by a paint (the bench's, which runs on Linux).
    #[cfg(test)]
    #[cfg(all(target_os = "linux", feature = "local"))]
    pub(crate) fn published_frame(&self) -> Arc<Frame> {
        Arc::clone(&lock(&self.published))
    }

    fn mark_eof(&self) {
        lock(&self.held_input).take();
        *lock(&self.eof.0) = true;
        self.eof.1.notify_all();
    }

    fn wait_eof(&self, timeout: Duration) {
        let guard = lock(&self.eof.0);
        let _ = self
            .eof
            .1
            .wait_timeout_while(guard, timeout, |eof| !*eof)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// One terminal pane.
pub struct Pane {
    shared: Arc<Shared>,
    io: Io,
    pid: Option<u32>,
    worker: Option<JoinHandle<()>>,
}

/// What a pane's input, grid and end go through.
enum Io {
    #[cfg(feature = "local")]
    Pty {
        /// The PTY's actor: the input queue, the resizes, the end of the PTY.
        actor: ActorHandle,
        tty: Tty,
        killer: Killer,
    },
    /// A live pane's attach to its session.
    #[cfg(feature = "local")]
    Live(Arc<Live>),
    /// A HUD's painter.
    #[cfg(feature = "local")]
    Painted(Arc<Painted>),
    /// The embedder's channel.
    Stream(Stream),
}

impl std::fmt::Debug for Pane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pane").field("pid", &self.pid).finish_non_exhaustive()
    }
}

impl Pane {
    /// Start `command` on a new PTY of `config.size`, with the pane's threads.
    ///
    /// # Errors
    ///
    /// [`PaneError::Spawn`] when no PTY can be opened or the program cannot be started (not found, not executable);
    /// [`PaneError::Pty`] when a thread of the pane cannot start; [`PaneError::Terminal`] when libghostty-vt refuses
    /// the size or cannot allocate.
    #[cfg(feature = "local")]
    pub fn spawn(command: &PaneCommand, config: &PaneConfig) -> Result<Self, PaneError> {
        let Spawned { master, mut child } =
            ngterm_pty::spawn(command, config.size.pty()).map_err(|err| PaneError::Spawn(err.to_string()))?;
        let pid = child.pid();
        #[cfg(test)]
        tests::LAST_CHILD.with(|last| last.set(Some(pid)));
        let killer = child.killer();
        let parts = Parts::new(&master, &child, config);
        let parts = match parts {
            Ok(parts) => parts,
            Err(err) => {
                // nothing started yet: only the child to stop and reap
                stop_child(&killer, &mut child);
                return Err(err);
            }
        };
        let started = parts.start(master, child, &killer)?;
        Ok(Self {
            shared: started.shared,
            io: Io::Pty {
                actor: started.actor,
                tty: started.tty,
                killer,
            },
            pid: Some(pid),
            worker: Some(started.worker),
        })
    }

    /// Attach a pane of `config.size` to its live `session` in process ([`crate::session_io`]): no PTY and no child;
    /// the attach runs on the pane's threads, so this returns at once, and a session that cannot be attached ends the
    /// pane as the attach CLI's failure did.
    ///
    /// # Errors
    ///
    /// [`PaneError::Pty`] when a thread of the pane cannot start; [`PaneError::Terminal`] when libghostty-vt refuses
    /// the size or cannot allocate.
    #[cfg(feature = "local")]
    pub(crate) fn attach_live(session: Result<Prepared, Outcome>, config: &PaneConfig) -> Result<Self, PaneError> {
        let read_pause = ReadPause::new();
        let mailbox = Arc::new(Mailbox::new(read_pause.clone()));
        let shared = Arc::new(shared(config, mailbox)?);
        let live = Arc::new(Live::new(read_pause, config.write_limit, config.kitty_image_limit > 0));
        shared.replies.go_live(Arc::clone(&live));
        live.update_metadata(live.metadata_of(&shared, config.color_scheme));
        let stop = |err: PaneError, worker: Option<JoinHandle<()>>| {
            shared.mailbox.shutdown();
            live.leave();
            shared.replies.close();
            if let Some(worker) = worker {
                let _ = worker.join();
            }
            err
        };
        let worker = Worker {
            shared: Arc::clone(&shared),
            reads: Reads::Live(Arc::clone(&live)),
            bridge_decoder: ngterm_core::attach_bridge::Decoder::default(),
            scanner: Scanner::default(),
            next_read: 0,
            child_exited: false,
            unfetched: 0,
        };
        let worker = match spawn_thread("pane-io", move || worker.run()) {
            Ok(worker) => worker,
            Err(err) => return Err(stop(err, None)),
        };
        let sender = Arc::clone(&live);
        if let Err(err) = spawn_thread("pane-live-out", move || sender.send_loop()) {
            return Err(stop(err, Some(worker)));
        }
        let reader = session_io::Reader::new(Arc::clone(&live), Arc::clone(&shared), session);
        if let Err(err) = spawn_thread("pane-live", move || reader.run()) {
            return Err(stop(err, Some(worker)));
        }
        Ok(Self {
            shared,
            io: Io::Live(live),
            pid: None,
            worker: Some(worker),
        })
    }

    /// A pane of `config.size` painting the HUD body `file` in process ([`crate::painted`]): no PTY and no child; the
    /// painter runs on the pane's thread, so this returns at once.
    ///
    /// # Errors
    ///
    /// [`PaneError::Pty`] when a thread of the pane cannot start; [`PaneError::Terminal`] when libghostty-vt refuses
    /// the size or cannot allocate.
    #[cfg(feature = "local")]
    pub(crate) fn paint(file: PathBuf, config: &PaneConfig) -> Result<Self, PaneError> {
        let mailbox = Arc::new(Mailbox::new(ReadPause::new()));
        // the painter's rows are cut to the cells of whole clusters (`ngterm_core::cells`)
        let config = PaneConfig {
            grapheme_clusters: true,
            ..config.clone()
        };
        let shared = Arc::new(shared(&config, mailbox)?);
        // nothing reads the terminal's replies
        shared.replies.close();
        let painted = Arc::new(Painted::new(file));
        let worker = Worker {
            shared: Arc::clone(&shared),
            reads: Reads::Painted,
            bridge_decoder: ngterm_core::attach_bridge::Decoder::default(),
            scanner: Scanner::default(),
            next_read: 0,
            child_exited: false,
            unfetched: 0,
        };
        let worker = spawn_thread("pane-io", move || worker.run())?;
        let paint_thread = {
            let (painted, shared) = (Arc::clone(&painted), Arc::clone(&shared));
            spawn_thread("pane-paint", move || painted.run(&shared))
        };
        if let Err(err) = paint_thread {
            shared.mailbox.shutdown();
            let _ = worker.join();
            return Err(err);
        }
        Ok(Self {
            shared,
            io: Io::Painted(painted),
            pid: None,
            worker: Some(worker),
        })
    }

    /// A pane of `config.size` fed by its embedder's byte stream (`crate::stream`): no PTY, no child and no thread
    /// of the channel's. The embedder reads its channel into the [`StreamFeed`] and writes what the [`StreamOut`]
    /// gives it to the channel; the pane runs its IO worker, so this returns at once.
    ///
    /// # Errors
    ///
    /// [`PaneError::Pty`] when the pane's IO thread cannot start; [`PaneError::Terminal`] when libghostty-vt refuses
    /// the size or cannot allocate.
    pub fn stream(config: &PaneConfig) -> Result<(Self, StreamFeed, StreamOut), PaneError> {
        let read_pause = ReadPause::new();
        let mailbox = Arc::new(Mailbox::new(read_pause.clone()));
        let shared = Arc::new(shared(config, mailbox)?);
        // a remote program's files, temporary files and shared memory are not this machine's
        lock(&shared.vt)
            .terminal
            .set_kitty_image_media(false, None, false)
            .map_err(PaneError::terminal)?;
        let outbound = Arc::new(Outbound::new(shared.write_limit));
        shared.replies.attach_stream(&outbound);
        let gate = Arc::new(Gate::new(read_pause));
        let worker = Worker {
            shared: Arc::clone(&shared),
            reads: Reads::Stream(Arc::clone(&gate)),
            bridge_decoder: ngterm_core::attach_bridge::Decoder::default(),
            scanner: Scanner::default(),
            next_read: 0,
            child_exited: false,
            unfetched: 0,
        };
        let worker = spawn_thread("pane-io", move || worker.run())?;
        let feed = StreamFeed {
            shared: Arc::clone(&shared),
            gate: Arc::clone(&gate),
            exited: AtomicBool::new(false),
        };
        let out = StreamOut {
            outbound: Arc::clone(&outbound),
        };
        let pane = Self {
            shared,
            io: Io::Stream(Stream { outbound, gate }),
            pid: None,
            worker: Some(worker),
        };
        Ok((pane, feed, out))
    }

    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// The child's process id; `None` for a live pane, whose program runs under the session server, and a painted one.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Waits up to `timeout` for a live pane's first attach to be answered: its session then runs on the session
    /// server (created by this attach or found), or the attach failed: the pane's exit is queued, or it stays and
    /// tries again. Whether it was
    /// answered; true at once for every other pane.
    #[cfg(feature = "local")]
    #[must_use]
    pub fn wait_first_attach(&self, timeout: std::time::Duration) -> bool {
        match &self.io {
            Io::Live(live) => live.wait_first_answer(timeout),
            Io::Pty { .. } | Io::Painted(_) | Io::Stream(_) => true,
        }
    }

    /// Whether a live pane's session was lost (no attach can reach it: the first, or one after its connection ended)
    /// rather than its program ending: read once [`PaneEvent::Exited`] came. False for every other pane.
    #[must_use]
    pub fn session_lost(&self) -> bool {
        match &self.io {
            #[cfg(feature = "local")]
            Io::Live(live) => live.session_lost(),
            #[cfg(feature = "local")]
            Io::Pty { .. } | Io::Painted(_) => false,
            Io::Stream(_) => false,
        }
    }

    /// The terminal's foreground process group (`tcgetpgrp` on the PTY, as libghostty's `foreground_pid` read it): the
    /// pid of the group's leader; `None` once the PTY cannot say (the child side closed). On Windows, whose
    /// pseudoconsole has no foreground process group, the process that stands in for it, read from the program's job
    /// (`Tty::foreground_pid`); `None` once the program ended.
    #[must_use]
    pub fn foreground_pid(&self) -> Option<u32> {
        match &self.io {
            #[cfg(feature = "local")]
            Io::Pty { tty, .. } => tty.foreground_pid(),
            #[cfg(feature = "local")]
            Io::Live(_) | Io::Painted(_) => None,
            Io::Stream(_) => None,
        }
    }

    /// The last command line, as the shell of the pane reports it.
    #[must_use]
    pub fn command_line(&self) -> CommandLine {
        lock(&self.shared.command_line).clone()
    }

    /// Whether the program on the PTY is reading a password: canonical input with echo off, the heuristic Ghostty's
    /// termio applies to the PTY's modes (polling them every 200 ms) to set the terminal's `password_input`, which
    /// libghostty-vt leaves to its embedder. `false` once the PTY cannot say, and always on Windows: the pseudoconsole
    /// gives its parent no handle on the console's input buffer, whose mode holds the echo (a process can read it only
    /// by attaching to that console, and a process has one console at a time).
    #[must_use]
    pub fn password_input(&self) -> bool {
        match &self.io {
            #[cfg(feature = "local")]
            Io::Pty { tty, .. } => tty.password_input(),
            #[cfg(feature = "local")]
            Io::Live(_) | Io::Painted(_) => false,
            Io::Stream(_) => false,
        }
    }

    /// Queue input for the child (keys, pastes). Never blocks.
    ///
    /// # Errors
    ///
    /// [`PaneError::Backpressure`] when the queue is full (the child is not reading, or the input waits behind a
    /// [`HeldInput`]), [`PaneError::Closed`] once the program ended, or the PTY ended or refused a write.
    pub fn write(&self, bytes: &[u8]) -> Result<(), PaneError> {
        if self.shared.hold_typeahead(bytes)? {
            return Ok(());
        }
        #[cfg(feature = "local")]
        if matches!(self.io, Io::Painted(_)) {
            return Ok(());
        }
        self.shared.replies.input(bytes)
    }

    /// Resize the VT (reflowing the primary screen) and then the PTY (the child gets `SIGWINCH`; on Windows the
    /// pseudoconsole resizes its buffer); a live pane sends its grid (the session takes it while the pane leads) and a
    /// cell size that changed. The same size again leaves the program's screen and its generation as they were.
    ///
    /// # Errors
    ///
    /// [`PaneError::Terminal`] for a zero size or a failed reflow.
    pub fn resize(&self, size: GridSize) -> Result<(), PaneError> {
        let mut vt = lock(&self.shared.vt);
        vt.terminal
            .resize(size.cols, size.rows, size.cell_width, size.cell_height)
            .map_err(PaneError::terminal)?;
        let before = std::mem::replace(&mut vt.size, size);
        // the same grid again changes nothing on screen; only a new column or row count reflows it (the program
        // draws for it once its SIGWINCH lands), a new cell size alone leaves every cell where it was
        if before != size {
            vt.changed();
        }
        if (before.cols, before.rows) != (size.cols, size.rows) {
            vt.reflowed = true;
        }
        drop(vt);
        match &self.io {
            #[cfg(feature = "local")]
            Io::Pty { actor, .. } => {
                actor.resize(size.pty());
                #[cfg(test)]
                resize_tests::after_pty_resize();
            }
            #[cfg(feature = "local")]
            Io::Live(live) => {
                live.resize(size, &live.metadata_of(&self.shared, self.color_scheme()));
            }
            #[cfg(feature = "local")]
            Io::Painted(painted) => painted.resized(),
            Io::Stream(stream) => stream.outbound.resize(size),
        }
        self.shared.wake();
        Ok(())
    }

    /// A live pane's facts for the server's replies, sent when they changed.
    #[cfg(feature = "local")]
    fn update_metadata(&self) {
        if let Io::Live(live) = &self.io {
            live.update_metadata(live.metadata_of(&self.shared, self.color_scheme()));
        }
    }

    /// Change the scrollback limits (lowering one prunes history now).
    ///
    /// # Errors
    ///
    /// [`PaneError::Terminal`] when the library refuses a value.
    pub fn set_scrollback(&self, limits: ScrollbackLimits) -> Result<(), PaneError> {
        lock(&self.shared.vt)
            .terminal
            .set_scrollback_limits(limits.engine())
            .map_err(PaneError::terminal)
    }

    /// Change the Kitty image storage per screen (`image-storage-limit` on a config reload, as Ghostty's termio applies
    /// it to a live terminal); a lower limit evicts images now, zero turns the protocol off.
    ///
    /// # Errors
    ///
    /// [`PaneError::Terminal`] when the library refuses the value.
    pub fn set_kitty_image_limit(&self, limit: u64) -> Result<(), PaneError> {
        let mut vt = lock(&self.shared.vt);
        vt.terminal
            .set_kitty_image_storage_limit(limit)
            .map_err(PaneError::terminal)?;
        if limit == 0 {
            self.shared.mailbox.animation_deadline(None);
        }
        drop(vt);
        #[cfg(feature = "local")]
        if let Io::Live(live) = &self.io {
            live.set_kitty_graphics(limit > 0);
            self.update_metadata();
        }
        self.shared.wake();
        Ok(())
    }

    /// Switch the theme (a light/dark change, a config reload); colors programs set stay overridden.
    ///
    /// # Errors
    ///
    /// [`PaneError::Terminal`] when the library refuses a color.
    pub fn set_colors(&self, colors: &ThemeColors) -> Result<(), PaneError> {
        {
            let mut vt = lock(&self.shared.vt);
            colors.apply(&mut vt.terminal).map_err(PaneError::terminal)?;
            // the config's change is no program's: the next batch reports only what the program changes from here
            vt.colors = vt.terminal.colors();
        }
        #[cfg(feature = "local")]
        self.update_metadata();
        self.shared.wake();
        Ok(())
    }

    /// Follow the desktop's appearance: color scheme queries are answered with `scheme` from now on, and a program
    /// that asked for color scheme reports (mode 2031) gets one when the scheme changed, as Ghostty's surface sends
    /// it. Never blocks: the report joins the replies queued for the program. A live pane tells the server, which
    /// answers and reports for the session.
    pub fn set_color_scheme(&self, scheme: ColorScheme) {
        let dark = scheme == ColorScheme::Dark;
        if self.shared.scheme.swap(dark, Ordering::AcqRel) == dark {
            return;
        }
        #[cfg(feature = "local")]
        if matches!(self.io, Io::Live(_)) {
            self.update_metadata();
            return;
        }
        let reports = lock(&self.shared.vt).terminal.mode(vt::Mode::COLOR_SCHEME_REPORT);
        if reports {
            self.shared.push_reply(scheme.engine().report());
        }
    }

    /// Finish applying a config update, reporting its scheme once while mode 2031 is on, even unchanged.
    /// Call after the config's terminal changes. Unlike [`Self::set_color_scheme`], a reload is an event:
    /// Ghostty's `termio/Termio.zig` `changeConfig` (#14834) reports directly on the outbound queue.
    /// A live pane carries the event and its final facts to the server, which alone reports as reply owner.
    pub fn config_reloaded(&self, scheme: ColorScheme) {
        let vt = lock(&self.shared.vt);
        self.shared.scheme.store(scheme == ColorScheme::Dark, Ordering::Release);
        #[cfg(feature = "local")]
        if let Io::Live(live) = &self.io {
            drop(vt);
            live.config_reloaded(live.metadata_of(&self.shared, scheme));
            return;
        }
        // Keep the lock through enqueueing: replies to later output must follow this report.
        if vt.terminal.mode(vt::Mode::COLOR_SCHEME_REPORT) {
            self.shared.push_reply(scheme.engine().report());
        }
    }

    /// The color scheme the terminal answers queries with.
    #[must_use]
    pub fn color_scheme(&self) -> ColorScheme {
        crate::effects::scheme_of(&self.shared.scheme)
    }

    /// Change the cursor the terminal returns to (a config reload); the current cursor follows while no program chose
    /// one.
    ///
    /// # Errors
    ///
    /// [`PaneError::Terminal`] when the library refuses a value.
    pub fn set_cursor_defaults(&self, cursor: CursorDefaults) -> Result<(), PaneError> {
        cursor
            .apply(&mut lock(&self.shared.vt).terminal)
            .map_err(PaneError::terminal)?;
        self.shared.wake();
        Ok(())
    }

    /// The frame to draw now. Captures the terminal when both locks are free (`try_lock`: paint never waits on the
    /// IO thread), otherwise returns the previous frame marked stale. Every view of the pane shares the result.
    #[must_use]
    pub fn frame(&self) -> FrameSnapshot {
        frame(&self.shared)
    }

    /// The image `key` of the frame that [`Self::frame`] returned last, with no new capture; `None` when that frame
    /// does not have it.
    #[must_use]
    pub fn kitty_image(&self, key: KittyImageKey) -> Option<Arc<KittyImage>> {
        lock(&self.shared.published).kitty.image(key).cloned()
    }

    /// Makes the next [`Self::frame`] find a lock busy, as when the IO thread holds one for a moment: it returns the
    /// previous frame marked stale, and nothing wakes the frontend for it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stall_next_paint(&self) {
        self.shared.paint_hooks.stall.store(true, Ordering::Release);
    }

    /// The IO worker waits for new output only: each batch it took is fed to the VT, and its wake was sent. No
    /// synchronized-output hold, animation deadline, end of output or shutdown is pending, so the worker does not
    /// return without new output. A test that waits for this before [`Self::stall_next_paint`], and gives no output
    /// after it, knows that no wake of the worker comes after the stalled paint.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn io_idle(&self) -> bool {
        self.shared.mailbox.idle()
    }

    /// The events reported since the last call, in order, without those that a later one replaced (`crate::events`,
    /// upstream's `TitleAdmission` among them, #911). One call gives a bounded batch; the pane wakes the frontend
    /// again for the rest.
    #[must_use]
    pub fn take_events(&self) -> Vec<PaneEvent> {
        self.take(crate::events::BATCH)
    }

    /// Every event that waits now, as [`Self::take_events`] gives them in batches: for a caller that weighs the
    /// pane's newest state before it acts.
    #[must_use]
    pub fn take_waiting_events(&self) -> Vec<PaneEvent> {
        self.take(usize::MAX)
    }

    fn take(&self, most: usize) -> Vec<PaneEvent> {
        self.shared.wake_pending.store(false, Ordering::Release);
        let (events, more) = self.shared.events.take(most);
        // the worker waits for room only behind a full batch
        if events.len() >= crate::events::BATCH {
            self.shared.mailbox.events_taken();
        }
        if more {
            self.shared.wake();
        }
        events
    }

    /// The live-session clipboard bridge, when this pane is attached to a session.
    #[cfg(feature = "local")]
    pub(crate) fn live_clipboard(&self) -> Option<&crate::session_io::Live> {
        match &self.io {
            Io::Live(live) => Some(live),
            _ => None,
        }
    }

    /// Complete a native clipboard write. The request id can be resolved only once.
    pub fn answer_clipboard_write(&self, id: u64, completion: crate::WriteCompletion) {
        self.answer_clipboard_read(id, ClipboardAnswer::Write(completion));
    }

    /// Answer a clipboard read, or a write with `ClipboardAnswer::Write`; other ids are ignored.
    pub fn answer_clipboard_read(&self, id: u64, answer: ClipboardAnswer) {
        match &self.io {
            #[cfg(feature = "local")]
            Io::Pty { .. } | Io::Painted(_) => self.shared.mailbox.answer(id, answer),
            #[cfg(feature = "local")]
            Io::Live(live) => live.answer(id, answer),
            Io::Stream(_) => self.shared.mailbox.answer(id, answer),
        }
    }

    /// No frontend answers this pane's clipboard requests any more (its embedder detached it): the request that
    /// waits now gets the answer already given for it, if any, and is denied otherwise; each later one is denied at
    /// once.
    pub fn deny_clipboard_requests(&self) {
        self.shared.mailbox.deny_requests();
    }

    /// Whether a clipboard read or write the frontend was asked about has no reply queued for the program yet. An
    /// embedder that closes a stream pane's channel waits until this is `false`, so that the answer it gave as it
    /// stopped still reaches the program. The terminal answers each request in the end: at once after
    /// [`Self::deny_clipboard_requests`], else a denied read or write when the frontend does not answer in time.
    #[must_use]
    pub fn clipboard_open(&self) -> bool {
        self.shared.clipboard_open.load(Ordering::Acquire) > 0
    }

    /// Bytes queued for the child and not written yet.
    #[must_use]
    pub fn queued_input(&self) -> usize {
        match &self.io {
            #[cfg(feature = "local")]
            Io::Pty { actor, .. } => actor.queued(),
            #[cfg(feature = "local")]
            Io::Live(live) => live.queued(),
            #[cfg(feature = "local")]
            Io::Painted(_) => 0,
            Io::Stream(stream) => stream.outbound.queued(),
        }
    }

    #[must_use]
    pub fn stats(&self) -> PaneStats {
        let counters = &self.shared.counters;
        let bridge = lock(&self.shared.bridge);
        PaneStats {
            bytes: counters.bytes.load(Ordering::Relaxed),
            batches: counters.batches.load(Ordering::Relaxed),
            wakes: counters.wakes.load(Ordering::Relaxed),
            vt_nanos: counters.vt_nanos.load(Ordering::Relaxed),
            max_hold_nanos: counters.max_hold_nanos.load(Ordering::Relaxed),
            bridged_pastes: bridge.sent_pastes,
            bridged_replies: bridge.sent_replies,
        }
    }
}

impl Drop for Pane {
    /// Stop the worker (a clipboard wait included), hang up the child's tree (Unix: `SIGHUP` to its process group;
    /// Windows: its job ends), close the PTY (on Unix the kernel hangs up the child's session), join the worker. What
    /// of the foreground job is stopped is continued once the child ended, on a thread the close does not wait for. A
    /// live pane detaches instead, leaving its session running.
    fn drop(&mut self) {
        self.shared.mailbox.shutdown();
        lock(&self.shared.status_file).take();
        match &self.io {
            #[cfg(feature = "local")]
            Io::Pty {
                actor,
                killer,
                #[cfg(unix)]
                tty,
                ..
            } => {
                #[cfg(unix)]
                let sweeper = ngterm_session::job::Sweeper::live();
                // read before the hangup, and only when the child does not hold its own foreground: it reads the
                // whole process table
                #[cfg(unix)]
                let left = self
                    .pid
                    .filter(|pid| tty.foreground_pid().is_some_and(|group| group != *pid))
                    .and_then(|pid| sweeper.hangup(i32::try_from(pid).ok()?));
                if let Err(err) = killer.hang_up() {
                    tracing::debug!(%err, "hanging up the pane's child failed");
                }
                actor.shutdown();
                #[cfg(unix)]
                if let Some(left) = left {
                    sweeper.continue_later(left);
                }
            }
            #[cfg(feature = "local")]
            Io::Live(live) => live.leave(),
            #[cfg(feature = "local")]
            Io::Painted(painted) => painted.stop(),
            Io::Stream(stream) => stream.close(),
        }
        self.shared.replies.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        crate::search::shut_down(&self.shared);
        let mut vt = lock(&self.shared.vt);
        let Vt { terminal, gesture, .. } = &mut *vt;
        if let Some(gesture) = gesture.take() {
            gesture.close(terminal);
        }
    }
}

fn shared(config: &PaneConfig, mailbox: Arc<Mailbox>) -> Result<Shared, PaneError> {
    // the process-global hooks go in before the first terminal seals them
    crate::init();
    let mut terminal = sized_terminal(config).map_err(PaneError::terminal)?;
    terminal
        .set_scrollback_limits(config.scrollback.engine())
        .map_err(PaneError::terminal)?;
    config.colors.apply(&mut terminal).map_err(PaneError::terminal)?;
    config.cursor.apply(&mut terminal).map_err(PaneError::terminal)?;
    terminal
        .set_mode_default(vt::Mode::GRAPHEME_CLUSTER, config.grapheme_clusters)
        .map_err(PaneError::terminal)?;
    kitty_graphics(&mut terminal, config.kitty_image_limit).map_err(PaneError::terminal)?;
    let capture = Arc::new(Mutex::new(Capture::new().map_err(PaneError::terminal)?));
    let armed: ArmedSlot = Arc::default();
    let writes = Arc::default();
    let divert: DivertSlot = Arc::default();
    let replies = Arc::new(ReplyOutlet::default());
    let scheme: SchemeSlot = Arc::new(AtomicBool::new(config.color_scheme == ColorScheme::Dark));
    let (events, command_line) = (Arc::<EventQueue>::default(), Arc::default());
    terminal
        .set_effects(Box::new(PaneEffects {
            events: Arc::clone(&events),
            command_line: Arc::clone(&command_line),
            replies: Arc::clone(&replies),
            capture: Arc::clone(&capture),
            armed: Arc::clone(&armed),
            writes: Arc::clone(&writes),
            divert: Arc::clone(&divert),
            xtversion: format!("ghostty {}", vt::version()),
            scheme: Arc::clone(&scheme),
        }))
        .map_err(PaneError::terminal)?;
    let input = InputState::new(config).map_err(PaneError::terminal)?;
    Ok(Shared {
        bridge: Mutex::new(crate::bridge::Peer::expecting(config)),
        vt: Mutex::new(Vt::new(terminal, input, config.size)),
        capture,
        published: Mutex::new(Arc::new(Frame::default())),
        armed,
        writes,
        divert,
        held_input: Mutex::new(config.held_input.clone().map(HeldInput::due)),
        search: Mutex::new(SearchSlot::default()),
        search_wake: Condvar::new(),
        replies,
        mailbox,
        events,
        command_line,
        scheme,
        wake: config.wake.clone(),
        wake_pending: AtomicBool::new(false),
        clipboard_open: AtomicUsize::new(0),
        counters: Counters::default(),
        write_limit: config.write_limit,
        exit: config.exit.clone(),
        status_file: Mutex::new(config.status_file.clone()),
        started: Instant::now(),
        eof: (Mutex::new(false), Condvar::new()),
        #[cfg(any(test, feature = "test-support"))]
        paint_hooks: PaintHooks::default(),
    })
}

/// Kitty graphics as Ghostty sets them up: `limit` bytes of storage, and images loadable from files, temporary files
/// (in the system's temporary directory) and shared memory besides the escape sequence itself.
fn kitty_graphics(terminal: &mut vt::Terminal, limit: u64) -> Result<(), vt::Error> {
    terminal.set_kitty_image_storage_limit(limit)?;
    let temp = std::env::temp_dir();
    terminal.set_kitty_image_media(true, temp.to_str(), true)
}

fn sized_terminal(config: &PaneConfig) -> Result<vt::Terminal, vt::Error> {
    let size = config.size;
    let limit = config.kitty_image_limit;
    let mut terminal = if config.kitty_image_memory == ImageMemory::Bounded && limit > 0 {
        vt::Terminal::bounded(size.cols, size.rows, limit)
    } else {
        vt::Terminal::new(size.cols, size.rows)
    }?;
    terminal.resize(size.cols, size.rows, size.cell_width, size.cell_height)?;
    Ok(terminal)
}

impl Vt {
    /// Drops every image when a flood of them takes too much ([`vt::Terminal::bound_images`]).
    fn bound_images(&mut self) -> Result<(), vt::Error> {
        if self.terminal.bound_images()? {
            tracing::warn!("too many images: all of them go");
            self.kitty.update(self.terminal.kitty_graphics());
        }
        Ok(())
    }
}

fn spawn_thread(name: &str, body: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>, PaneError> {
    #[cfg(test)]
    #[cfg(feature = "local")]
    if tests::FAIL_THREAD.with(std::cell::Cell::get) == Some(name) {
        return Err(PaneError::Pty(format!("cannot start the {name} thread: injected")));
    }
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)
        .map_err(|err| PaneError::Pty(format!("cannot start the {name} thread: {err}")))
}

/// One paint. The frame it starts from is read, and its successor published, under the capture lock (VT → capture →
/// published): two views painting at once can then never convert against an older frame than the state was last
/// cleaned for, which would publish rows the capture already reported clean.
fn frame(shared: &Shared) -> FrameSnapshot {
    shared.wake_pending.store(false, Ordering::Release);
    #[cfg(test)]
    {
        let hook = lock(&shared.paint_hooks.before).take();
        if let Some(hook) = hook {
            hook();
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    let captured = if shared.paint_hooks.stall.swap(false, Ordering::AcqRel) {
        None
    } else {
        capture(shared)
    };
    #[cfg(not(any(test, feature = "test-support")))]
    let captured = capture(shared);
    match captured {
        Some(frame) => FrameSnapshot { frame, stale: false },
        None => FrameSnapshot {
            frame: Arc::clone(&lock(&shared.published)),
            stale: true,
        },
    }
}

/// The paint-side capture: the frame to draw (new or unchanged), or `None` when a lock was busy.
fn capture(shared: &Shared) -> Option<Arc<Frame>> {
    let mut vt = try_lock(&shared.vt)?;
    // VT → capture; on a busy capture the VT guard drops on return
    let mut capture = try_lock(&shared.capture)?;
    end_expired_hold(&mut vt, &mut capture);
    let mouse_shape = MouseShape::from_engine(vt.terminal.mouse_shape());
    let held = &mut *vt;
    let deadline = match held
        .kitty_animation
        .tick(&mut held.terminal, Instant::now(), capture.held())
    {
        Ok(deadline) => deadline,
        Err(err) => {
            tracing::warn!(%err, "ticking Kitty animations failed");
            None
        }
    };
    shared.mailbox.animation_deadline(deadline);
    if capture.held() {
        drop(vt);
    } else {
        let held = &mut *vt;
        let begun = capture.begin_update(&mut held.terminal, &held.kitty);
        // Image geometry and pixels have been captured from the same begin phase under the VT lock.
        drop(vt);
        let result = begun.and_then(|(pending, kitty)| pending.end().map(|()| kitty));
        match result {
            Ok(kitty) => capture.finish_kitty(kitty),
            Err(err) => tracing::warn!(%err, "capturing the terminal failed"),
        }
    }
    let mut published = lock(&shared.published);
    match capture.convert(&published, mouse_shape) {
        Ok(Some(frame)) => *published = Arc::new(frame),
        Ok(None) => {}
        Err(err) => tracing::warn!(%err, "converting the capture failed"),
    }
    Some(Arc::clone(&published))
}

#[cfg(feature = "screen-read")]
impl Shared {
    /// Whether the program holds its output now (synchronized output, mode 2026), a hold past its timeout ended first
    /// as a paint ends it; the caller holds the VT lock (VT → capture).
    pub(crate) fn holding(&self, vt: &mut Vt) -> bool {
        let mut capture = lock(&self.capture);
        end_expired_hold(vt, &mut capture);
        capture.held()
    }
}

/// End a synchronized-output hold that lasted past its timeout (a program that never ends its hold must not freeze
/// the pane); setting the mode runs no callback. Whether one ended.
fn end_expired_hold(vt: &mut Vt, capture: &mut Capture) -> bool {
    if !capture.hold_expired(Instant::now()) {
        return false;
    }
    if let Err(err) = vt.terminal.set_mode(vt::Mode::SYNC_OUTPUT, false) {
        tracing::warn!(%err, "ending a synchronized-output hold failed");
    }
    capture.end_hold();
    true
}

/// Kill the child's tree and reap the child, for a pane that never finished starting (the kill comes first: on Unix
/// the tree is never signalled once the child is reaped).
#[cfg(feature = "local")]
fn stop_child(killer: &Killer, child: &mut Child) {
    if let Err(err) = killer.kill_tree() {
        tracing::debug!(%err, "killing a pane's child that never finished starting failed");
    }
    let _ = child.wait();
}

/// What a pane needs before its threads start.
#[cfg(feature = "local")]
struct Parts {
    shared: Arc<Shared>,
    tty: Tty,
    read_pause: ReadPause,
}

#[cfg(feature = "local")]
impl Parts {
    fn new(master: &Master, child: &Child, config: &PaneConfig) -> Result<Self, PaneError> {
        let tty = Tty::of(master, child)?;
        let read_pause = ReadPause::new();
        let mailbox = Arc::new(Mailbox::new(read_pause.clone()));
        Ok(Self {
            shared: Arc::new(shared(config, mailbox)?),
            tty,
            read_pause,
        })
    }

    /// Start the PTY's actor, the IO worker and the waiter. On a failure every part already running is stopped (and
    /// the worker joined), and the child's tree is killed and the child reaped, so nothing outlives the error.
    fn start(self, master: Master, mut child: Child, killer: &Killer) -> Result<Started, PaneError> {
        let Self {
            shared,
            tty,
            read_pause,
        } = self;
        let stop = |err: PaneError, actor: Option<&ActorHandle>, worker: Option<JoinHandle<()>>, child: &mut Child| {
            shared.mailbox.shutdown();
            shared.replies.close();
            if let Some(actor) = actor {
                actor.shutdown();
            }
            if let Some(worker) = worker {
                let _ = worker.join();
            }
            stop_child(killer, child);
            err
        };
        let actor = match start_actor(&shared, master, &read_pause) {
            Ok(actor) => actor,
            Err(err) => return Err(stop(err, None, None, &mut child)),
        };
        shared.replies.attach(&actor);
        let worker = Worker {
            shared: Arc::clone(&shared),
            reads: Reads::Actor(actor.clone()),
            bridge_decoder: ngterm_core::attach_bridge::Decoder::default(),
            scanner: Scanner::default(),
            next_read: 0,
            child_exited: false,
            unfetched: 0,
        };
        let worker = match spawn_thread("pane-io", move || worker.run()) {
            Ok(worker) => worker,
            Err(err) => return Err(stop(err, Some(&actor), None, &mut child)),
        };
        // the child goes to the waiter only once it runs, so a failed start still holds it to reap
        let (hand, handed) = mpsc::sync_channel::<Child>(1);
        let waiter = {
            let (shared, actor) = (Arc::clone(&shared), actor.clone());
            spawn_thread("pane-wait", move || {
                if let Ok(child) = handed.recv() {
                    wait_child(child, &shared, &actor);
                }
            })
        };
        if let Err(err) = waiter {
            return Err(stop(err, Some(&actor), Some(worker), &mut child));
        }
        if let Err(mpsc::SendError(mut child)) = hand.send(child) {
            let err = PaneError::Pty("the pane-wait thread is gone".to_owned());
            return Err(stop(err, Some(&actor), Some(worker), &mut child));
        }
        Ok(Started {
            shared,
            actor,
            tty,
            worker,
        })
    }
}

/// The PTY's actor over `master`: every read goes to the pane's mailbox (the callback never waits), the actor's end
/// ends the mailbox's output, and the input queue holds at most the pane's write limit.
#[cfg(feature = "local")]
fn start_actor(shared: &Shared, master: Master, read_pause: &ReadPause) -> Result<ActorHandle, PaneError> {
    #[cfg(test)]
    if tests::FAIL_THREAD.with(std::cell::Cell::get) == Some("pane-pty") {
        return Err(PaneError::Pty("cannot start the pane-pty thread: injected".to_owned()));
    }
    let (reads, ends) = (Arc::clone(&shared.mailbox), Arc::clone(&shared.mailbox));
    let mut config = ActorConfig::new(
        "pane",
        master,
        Box::new(move |bytes| {
            reads.deliver(bytes);
            Vec::new()
        }),
    );
    config.input_limit = shared.write_limit;
    config.read_pause = read_pause.actor();
    config.on_exit = Some(Box::new(move |reason| {
        tracing::debug!(?reason, "the pane's PTY ended");
        ends.end_of_output();
    }));
    Actor::spawn(config).map_err(|err| PaneError::Pty(format!("cannot start the pane's PTY actor: {err}")))
}

/// A pane's running parts.
#[cfg(feature = "local")]
struct Started {
    shared: Arc<Shared>,
    actor: ActorHandle,
    tty: Tty,
    worker: JoinHandle<()>,
}

/// The waiter thread: reap the child, release a clipboard read the IO worker may wait on, end the PTY (Windows'
/// pseudoconsole never ends by itself), give the worker a moment to feed the last output, put the exit message on
/// screen ([`ExitPolicy`]), report the exit.
#[cfg(feature = "local")]
fn wait_child(mut child: Child, shared: &Shared, actor: &ActorHandle) {
    let (code, signal) = match child.wait() {
        Ok(status) => (status.exit_code(), status.signal().map(str::to_owned)),
        Err(err) => {
            tracing::warn!(%err, "waiting for the pane's child failed");
            (1, None)
        }
    };
    record_status(shared, code);
    shared.mailbox.child_exited();
    actor.child_exited();
    report_exit(shared, Some(code), signal);
}

/// Writes the child's exit `code` to the pane's status file, unless the pane's drop took it first.
pub(crate) fn record_status(shared: &Shared, code: u32) {
    let Some(file) = lock(&shared.status_file).take() else {
        return;
    };
    let status = overlay_capture::status_of_exit_code(code);
    if let Err(error) = overlay_capture::write_exit_code(&file, status) {
        tracing::warn!(file = %file.display(), %error, "could not write the program's exit status");
    }
}

/// The program ended with `code` (`None`: unknown, reported as 0) and `signal`: give the IO worker a moment to feed
/// the last output, put the exit message on screen ([`ExitPolicy`]), report the exit.
pub(crate) fn report_exit(shared: &Shared, code: Option<u32>, signal: Option<String>) {
    let runtime = shared.started.elapsed();
    // a job that the program left can still read the PTY: Ghostty's `Exec.queueWrite` drops the same writes
    shared.replies.close();
    lock(&shared.held_input).take();
    shared.wait_eof(EXIT_GRACE);
    let outcome = shared.exit.outcome(code, runtime);
    if outcome.held() {
        let mut vt = lock(&shared.vt);
        let layout = Layout::of(&mut vt.terminal);
        let message = shared.exit.message(outcome, code, runtime, layout);
        vt.follow(&message, |vt, part| vt.terminal.vt_write(part));
    }
    shared.send(PaneEvent::Exited(crate::ExitStatus {
        code: code.unwrap_or(0),
        unknown: code.is_none(),
        signal,
        held: outcome.held(),
    }));
    shared.mailbox.exit_reported();
    shared.wake();
}

/// Feed a read's dispatch byte alone with its answer armed, then disarm whatever the callback left, so an answer the
/// terminal did not take can never serve a later read.
#[cfg(all(test, feature = "local"))]
fn dispatch(shared: &Shared, byte: u8, read: ReadCandidate, answer: ClipboardAnswer) {
    dispatch_token(shared, byte, read, answer, Vec::new());
}
fn dispatch_token(shared: &Shared, byte: u8, read: ReadCandidate, answer: ClipboardAnswer, pw: Vec<u8>) {
    let mut vt = lock(&shared.vt);
    *lock(&shared.armed) = Some(ArmedRead {
        location: ClipboardLocation::from_engine(read.location),
        scope: read.scope,
        answer,
        pw,
    });
    vt.follow(&[byte], |vt, part| vt.terminal.vt_write(part));
    vt.changed();
    if lock(&shared.armed).take().is_some() {
        tracing::debug!("a clipboard read candidate was not dispatched by the terminal; its answer is dropped");
    }
    // the dispatch byte ends a sequence: a clear waiting for ground goes in now, not with the program's next output
    if vt.pending_clear && vt.terminal.at_ground() {
        crate::actions::apply_clear(shared, &mut vt);
    }
    shared.counters.bytes.fetch_add(1, Ordering::Relaxed);
}

/// Whose reads the mailbox pauses and resumes: the PTY's actor, or a live pane's reader; a painter's few bytes a tick
/// need no pause.
enum Reads {
    #[cfg(feature = "local")]
    Actor(ActorHandle),
    #[cfg(feature = "local")]
    Live(Arc<Live>),
    #[cfg(feature = "local")]
    Painted,
    /// A stream pane's embedder, waiting in [`StreamFeed::deliver`].
    Stream(Arc<Gate>),
}

impl Reads {
    fn wake(&self) {
        match self {
            #[cfg(feature = "local")]
            Self::Actor(actor) => actor.wake_reader(),
            #[cfg(feature = "local")]
            Self::Live(live) => live.wake_reader(),
            #[cfg(feature = "local")]
            Self::Painted => {}
            Self::Stream(gate) => gate.wake(),
        }
    }
}

/// A clipboard request the frontend is asked about, counted in [`Pane::clipboard_open`] until it drops, after its
/// reply to the program is queued.
pub(crate) struct OpenRequest(Arc<Shared>);

impl OpenRequest {
    pub(crate) fn new(shared: &Arc<Shared>) -> Self {
        shared.clipboard_open.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(shared))
    }
}

impl Drop for OpenRequest {
    fn drop(&mut self) {
        self.0.clipboard_open.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The IO worker: the program's output from the mailbox into the VT.
pub(crate) struct Worker {
    bridge_decoder: ngterm_core::attach_bridge::Decoder,
    pub(crate) shared: Arc<Shared>,
    /// Woken when the mailbox resumes the reads.
    reads: Reads,
    scanner: Scanner,
    pub(crate) next_read: u64,
    /// Nobody answers any more (the child exited, or the embedder detached the pane): every later read or write is
    /// denied without asking.
    child_exited: bool,
    /// The output fed since the last prefetch of Kitty pixels.
    unfetched: usize,
}

impl Worker {
    fn run(mut self) {
        loop {
            match self.shared.mailbox.next(self.hold_deadline()) {
                Mail::Output(output) => {
                    let fed = self.feed(&output);
                    if self.shared.mailbox.consumed(output.len()) {
                        self.reads.wake();
                    }
                    if !fed {
                        break;
                    }
                    self.release_held_input();
                    self.after_batch(output.len());
                }
                #[cfg(feature = "local")]
                Mail::Live(mail) => {
                    if let Reads::Live(live) = &self.reads {
                        session_io::handle(live, &self.shared, mail);
                    }
                }
                Mail::Idle => {
                    self.expire_deadlines();
                    self.release_held_input();
                }
                Mail::Eof => {
                    self.shared.mark_eof();
                    self.shared.wake();
                }
                Mail::End => break,
            }
        }
        self.shared.mark_eof();
        self.shared.wake();
    }

    /// When a synchronized-output hold expires or the held input's patience ends, whichever is first.
    fn hold_deadline(&self) -> Option<Instant> {
        let hold = lock(&self.shared.capture).hold_deadline();
        let patience = lock(&self.shared.held_input).as_ref().map(|held| held.deadline);
        hold.into_iter().chain(patience).min()
    }

    /// Send the held input once the program reads a bracketed paste, or typed once its patience ended.
    /// The typeahead goes in after it, and the slot stays locked until both are queued, so later writes follow them.
    fn release_held_input(&self) {
        if lock(&self.shared.held_input).is_none() {
            return;
        }
        let vt = lock(&self.shared.vt);
        let mut slot = lock(&self.shared.held_input);
        let pasted = vt.terminal.mode(vt::Mode::dec(2004));
        drop(vt);
        let Some(held) = slot.take_if(|held| pasted || Instant::now() >= held.deadline) else {
            return;
        };
        let replay = if pasted { held.input.pasted } else { held.input.typed };
        self.shared.push_input(&replay);
        if !held.typeahead.is_empty() {
            self.shared.push_input(&held.typeahead);
        }
    }

    /// End an expired hold and wake the frontend. An animation wake only requests a capture: ticking stays under
    /// the VT lock immediately before that capture, never on held frames or repeatedly while a pane is hidden.
    fn expire_deadlines(&self) {
        let mut vt = lock(&self.shared.vt);
        let mut capture = lock(&self.shared.capture);
        end_expired_hold(&mut vt, &mut capture);
        drop(capture);
        drop(vt);
        self.shared.wake();
    }

    /// Feed `bytes` to the VT, stopping at each clipboard read for its answer. `false` when the pane shut down. A live
    /// pane's reads are the server's to delegate: it does not stop at them.
    fn feed(&mut self, bytes: &[u8]) -> bool {
        let enabled = lock(&self.shared.bridge).expected_nonce.is_some();
        if !enabled {
            return self.feed_terminal(bytes);
        }
        for part in self.bridge_decoder.feed(bytes) {
            let ok = match part {
                ngterm_core::attach_bridge::Part::Bytes(bytes) => self.feed_terminal(&bytes),
                ngterm_core::attach_bridge::Part::Envelope(envelope) => self.bridge_envelope(envelope),
            };
            if !ok {
                return false;
            }
        }
        true
    }

    fn feed_terminal(&mut self, bytes: &[u8]) -> bool {
        #[cfg(feature = "local")]
        if matches!(self.reads, Reads::Live(_)) {
            return self.write_vt(bytes);
        }
        let mut start = 0;
        while let Some((offset, read)) = self.scanner.find(&bytes[start..]) {
            let dispatch = start + offset;
            if !self.write_vt(&bytes[start..dispatch]) {
                return false;
            }
            if read.scope == vt::ReadScope::Write {
                if !self.write_vt(&bytes[dispatch..=dispatch]) {
                    return false;
                }
            } else {
                let open = OpenRequest::new(&self.shared);
                let Some(answer) = self.park(read) else {
                    return false;
                };
                self.dispatch(bytes[dispatch], read, answer);
                drop(open);
            }
            start = dispatch + 1;
        }
        self.write_vt(&bytes[start..])
    }

    /// `vt_write` in slices, the VT lock taken per slice so paint and input get in between.
    fn write_vt(&mut self, bytes: &[u8]) -> bool {
        for slice in bytes.chunks(VT_SLICE) {
            if !self.wait_for_frontend() {
                return false;
            }
            let mut vt = lock(&self.shared.vt);
            let started = Instant::now();
            write_slice(&self.shared, &mut vt, slice);
            let held = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
            drop(vt);
            let counters = &self.shared.counters;
            counters.vt_nanos.fetch_add(held, Ordering::Relaxed);
            counters.max_hold_nanos.fetch_max(held, Ordering::Relaxed);
            counters.bytes.fetch_add(slice.len() as u64, Ordering::Relaxed);
            if !self.complete_writes() {
                return false;
            }
        }
        true
    }

    /// Wait while the frontend has a full batch of events to take, so a program that reports in a loop runs at the
    /// frontend's speed. `false` when the pane shut down. The output of an ended program does not wait until its exit
    /// is reported: the report follows that output.
    fn wait_for_frontend(&self) -> bool {
        while self.shared.events.is_full() {
            self.shared.wake();
            match self
                .shared
                .mailbox
                .await_frontend(self.hold_deadline(), || !self.shared.events.is_full())
            {
                Room::Free => break,
                Room::Shutdown => return false,
                Room::Idle => {
                    self.expire_deadlines();
                    self.release_held_input();
                }
            }
        }
        true
    }

    fn complete_writes(&mut self) -> bool {
        let writes = lock(&self.shared.writes).take();
        for write in writes {
            if write.origin == vt::ClipboardOrigin::Kitty && !write.has_acknowledgement() {
                tracing::warn!("Kitty clipboard write has no acknowledgement template");
            }
            #[cfg(feature = "local")]
            let recovery = matches!(self.reads, Reads::Live(_));
            #[cfg(not(feature = "local"))]
            let recovery = false;
            self.next_read += 1;
            let id = self.next_read;
            let _open = OpenRequest::new(&self.shared);
            self.shared.send(PaneEvent::ClipboardWrite(crate::ClipboardWrite {
                id: if recovery { 0 } else { id },
                location: ClipboardLocation::from_engine(write.location),
                contents: write
                    .contents
                    .iter()
                    .map(|content| crate::ClipboardContent {
                        mime: content.mime.clone(),
                        data: content.data.clone(),
                    })
                    .collect(),
                name: write.name.clone(),
                granted: write.granted,
                can_remember: write.can_remember,
                permission_scope: if write.origin == vt::ClipboardOrigin::Kitty {
                    crate::ClipboardPermissionScope::Kitty
                } else {
                    crate::ClipboardPermissionScope::Osc52
                },
            }));
            self.shared.wake();
            if recovery {
                continue;
            }
            let answer = self.wait_answer(id);
            let completion = match answer {
                Some(ClipboardAnswer::Write(completion)) => completion,
                _ => crate::WriteCompletion {
                    status: vt::ClipboardWriteResult::Denied,
                    remember: false,
                },
            };
            let terminal = lock(&self.shared.vt);
            let grants = terminal.terminal.clipboard_grants();
            if let Some(bytes) = write.complete(completion.status, completion.remember, &mut lock(&grants)) {
                self.shared.replies.push_reply(&bytes);
            }
            if answer.is_none() {
                return false;
            }
        }
        true
    }

    /// Ask the frontend about a clipboard read and wait for its answer without the VT lock, ending expired holds
    /// meanwhile; `None` on shutdown. Once nobody answers any more (the child exited, or the embedder detached the
    /// pane), the read gets the answer already given for it, if any, and is denied otherwise; every later read or
    /// write is denied without asking.
    fn park(&mut self, read: ReadCandidate) -> Option<ClipboardAnswer> {
        if self.child_exited {
            return Some(ClipboardAnswer::Denied);
        }
        self.next_read += 1;
        let id = self.next_read;
        let details = self.scanner.read_details();
        let grants = lock(&self.shared.vt).terminal.clipboard_grants();
        let granted =
            read.scope == vt::ReadScope::Data && lock(&grants).peek(&details.pw, vt::ClipboardDirection::Read);
        self.shared.send(PaneEvent::ClipboardRead(ClipboardReadRequest {
            id,
            location: ClipboardLocation::from_engine(read.location),
            scope: read.scope,
            mimes: details.mimes,
            list: details.list,
            name: details.name,
            granted,
            can_remember: !details.pw.is_empty(),
            permission_scope: if self.scanner.kitty_clipboard() {
                crate::ClipboardPermissionScope::Kitty
            } else {
                crate::ClipboardPermissionScope::Osc52
            },
        }));
        self.shared.wake();
        self.wait_answer(id)
    }

    pub(crate) fn wait_answer(&mut self, id: u64) -> Option<ClipboardAnswer> {
        if self.child_exited {
            return Some(ClipboardAnswer::Denied);
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let wake = self.hold_deadline().map_or(deadline, |hold| hold.min(deadline));
            match self.shared.mailbox.await_answer(id, Some(wake)) {
                Answer::Given(answer) => return Some(answer),
                Answer::ChildExited => {
                    // keep processing the output instead of waiting on a prompt
                    self.child_exited = true;
                    return Some(ClipboardAnswer::Denied);
                }
                Answer::Shutdown => return None,
                Answer::Idle => {
                    if Instant::now() >= deadline {
                        return Some(ClipboardAnswer::Denied);
                    }
                    self.expire_deadlines();
                    self.release_held_input();
                }
            }
        }
    }

    fn dispatch(&self, byte: u8, read: ReadCandidate, answer: ClipboardAnswer) {
        dispatch_token(&self.shared, byte, read, answer, self.scanner.read_details().pw);
    }

    /// After a batch: report color changes, count it, wake the frontend.
    fn after_batch(&mut self, filled: usize) {
        if filled > 0 {
            self.unfetched += filled;
            // The prefetch walks all placements, and in a live pane each Kitty command is an output of its own: those
            // that wait together share a walk.
            let prefetch = self.unfetched >= VT_SLICE || !self.shared.mailbox.has_output();
            let mut vt = lock(&self.shared.vt);
            // Prefetch new Kitty pixels for captures; a capture's animation tick or a paint before the prefetch
            // can still copy pixels on the paint thread under the VT lock.
            let held = &mut *vt;
            if prefetch {
                self.unfetched = 0;
                held.kitty.update(held.terminal.kitty_graphics());
            }
            if let Err(err) = held.bound_images() {
                tracing::warn!(%err, "the images of a flood stay");
            }
            let colors = vt.terminal.colors();
            if colors != vt.colors {
                vt.colors = colors.clone();
                drop(vt);
                self.shared
                    .send(PaneEvent::Colors(TerminalColors::from_engine(&colors)));
            }
        }
        self.shared.counters.batches.fetch_add(1, Ordering::Relaxed);
        self.shared.wake();
    }
}

#[cfg(all(test, feature = "local"))]
mod resize_tests;

#[cfg(test)]
mod animation_tests;

#[cfg(all(test, feature = "local"))]
mod prefetch_tests;

#[cfg(test)]
#[cfg(feature = "local")]
mod tests {
    use super::*;
    use ngterm_ghostty_vt::ReadScope;

    const SIZE: GridSize = GridSize {
        cols: 20,
        rows: 4,
        cell_width: 8,
        cell_height: 16,
    };

    thread_local! {
        /// The pid of the last child `Pane::spawn` started on this thread.
        pub(super) static LAST_CHILD: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
        /// A thread name whose start `spawn_thread` (or, for `pane-pty`, the PTY actor's) fails on this thread (fault
        /// injection).
        pub(super) static FAIL_THREAD: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    }

    const fn assert_send_sync<T: Send + Sync>() {}
    const _: () = assert_send_sync::<Pane>();

    #[cfg(unix)]
    fn wait_for(pane: &Pane, text: &str) -> Arc<Frame> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let frame = pane.frame().frame;
            if frame.lines().iter().any(|line| line.contains(text)) {
                return frame;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {text:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A mailbox for a terminal driven without a PTY.
    fn mailbox() -> Arc<Mailbox> {
        Arc::new(Mailbox::new(ReadPause::new()))
    }

    #[cfg(unix)]
    #[test]
    fn a_busy_lock_keeps_the_previous_frame_and_marks_it_stale() {
        let dir = tempfile::tempdir().unwrap();
        let command = PaneCommand::new("/bin/sh")
            .arg("-c")
            .arg("printf first; read _; printf ' second'; exec sleep 5")
            .cwd(dir.path());
        let pane = Pane::spawn(&command, &PaneConfig::new(SIZE)).unwrap();
        let first = wait_for(&pane, "first");
        // the child now waits in `read`: nothing else takes the locks while this test holds them
        {
            let _vt = lock(&pane.shared.vt);
            let snapshot = pane.frame();
            assert!(snapshot.stale);
            assert!(Arc::ptr_eq(&snapshot.frame, &first));
        }
        {
            let _capture = lock(&pane.shared.capture);
            let snapshot = pane.frame();
            assert!(snapshot.stale);
            assert!(Arc::ptr_eq(&snapshot.frame, &first));
        }
        // with both free again a paint is fresh (once the IO thread's post-batch check, if it was waiting on the
        // lock, is done), and new output reaches the screen
        let deadline = Instant::now() + Duration::from_secs(20);
        while pane.frame().stale {
            assert!(Instant::now() < deadline, "paints stayed stale");
            std::thread::sleep(Duration::from_millis(5));
        }
        pane.write(b"\n").unwrap();
        wait_for(&pane, "second");
    }

    #[cfg(unix)]
    #[test]
    fn a_stalled_paint_keeps_the_previous_frame_and_the_next_paint_captures() {
        let dir = tempfile::tempdir().unwrap();
        let command = PaneCommand::new("/bin/sh")
            .arg("-c")
            .arg("printf first; read _; printf ' second'; exec sleep 5")
            .cwd(dir.path());
        let pane = Pane::spawn(&command, &PaneConfig::new(SIZE)).unwrap();
        let first = wait_for(&pane, "first");
        pane.write(b"\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !pane.read_text(crate::TextRegion::All).unwrap().contains("second") {
            assert!(Instant::now() < deadline, "the output never reached the terminal");
            std::thread::sleep(Duration::from_millis(5));
        }
        pane.stall_next_paint();
        let stalled = pane.frame();
        assert!(stalled.stale);
        assert!(Arc::ptr_eq(&stalled.frame, &first));
        wait_for(&pane, "second");
    }

    #[cfg(unix)]
    #[test]
    fn a_view_that_paints_while_another_does_never_publishes_older_rows() {
        let dir = tempfile::tempdir().unwrap();
        let command = PaneCommand::new("/bin/sh")
            .arg("-c")
            .arg("exec sleep 30")
            .cwd(dir.path());
        let pane = Pane::spawn(&command, &PaneConfig::new(SIZE)).unwrap();
        lock(&pane.shared.vt).terminal.vt_write(b"abc");
        // the IO thread may hold a lock for a moment on a loaded machine, and a stale paint is the empty first frame
        let deadline = Instant::now() + Duration::from_secs(20);
        let first = loop {
            let snapshot = pane.frame();
            if !snapshot.stale {
                break snapshot.frame;
            }
            assert!(Instant::now() < deadline, "the first paint never got the terminal");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(first.lines()[0], "abc");
        // view B starts painting; before it looks at the terminal, the row changes in place (the cursor moves too)
        // and view A paints the change completely
        let shared = Arc::clone(&pane.shared);
        *lock(&pane.shared.paint_hooks.before) = Some(Box::new(move || {
            lock(&shared.vt).terminal.vt_write(b"\x1b[1;1HXYZ\x1b[3;5H");
            // view A paints until it gets the terminal (the IO thread may hold a lock for a moment on a loaded machine)
            let deadline = Instant::now() + Duration::from_secs(20);
            let a = loop {
                let a = frame(&shared);
                if !a.stale {
                    break a;
                }
                assert!(Instant::now() < deadline, "view A never got the terminal");
                std::thread::sleep(Duration::from_millis(1));
            };
            assert_eq!(a.frame.lines()[0], "XYZ");
        }));
        let b = pane.frame();
        assert_eq!(b.frame.lines()[0], "XYZ", "view B drew older rows");
        assert_eq!(pane.frame().frame.lines()[0], "XYZ", "older rows were published");
    }

    /// `Pane::spawn` of `command` on a worker thread whose thread `fail` cannot start: the error and the child's pid,
    /// or a panic when the cleanup hangs.
    fn failed_start(command: PaneCommand, fail: &'static str) -> (PaneError, u32) {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            FAIL_THREAD.with(|cell| cell.set(Some(fail)));
            let error = Pane::spawn(&command, &PaneConfig::new(SIZE)).unwrap_err();
            let pid = LAST_CHILD.with(std::cell::Cell::get).unwrap();
            let _ = tx.send((error, pid));
        });
        rx.recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|_| panic!("{fail}: the failed start hung"))
    }

    /// Whether the process `pid` is gone: killed and reaped, not even a zombie left.
    #[cfg(unix)]
    fn gone(pid: u32) -> bool {
        let pid = libc::pid_t::try_from(pid).unwrap();
        // SAFETY: `kill` with signal 0 only checks that the process exists; no memory is passed.
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        !alive && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }

    /// Whether the process `pid` is gone: no process of that id is left to open.
    #[cfg(windows)]
    fn gone(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: opens a handle to the process `pid`, if there is one; no memory is passed.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return true;
        }
        let mut code = 0;
        // SAFETY: `process` is the handle opened above; the code is written into a live local.
        let read = unsafe { GetExitCodeProcess(process, &raw mut code) } != 0;
        // SAFETY: closes the handle opened above, once.
        unsafe { CloseHandle(process) };
        read && code != STILL_ACTIVE.cast_unsigned()
    }

    /// A child that runs for 30 s unless killed, `SIGHUP` ignored too on Unix (so only the tree's kill ends it).
    fn long_child(ignore_hangup: bool) -> PaneCommand {
        if cfg!(windows) {
            PaneCommand::new("cmd.exe").args(["/D", "/C", "ping -n 30 127.0.0.1 >NUL"])
        } else if ignore_hangup {
            PaneCommand::new("/bin/sh").args(["-c", "trap '' HUP; exec sleep 30"])
        } else {
            PaneCommand::new("/bin/sh").args(["-c", "exec sleep 30"])
        }
    }

    #[test]
    fn a_pane_that_fails_to_start_a_thread_stops_its_child_and_workers() {
        for ignore_hangup in [false, true] {
            for thread in ["pane-pty", "pane-io", "pane-wait"] {
                let (error, pid) = failed_start(long_child(ignore_hangup), thread);
                assert!(matches!(error, PaneError::Pty(_)), "{thread}: {error:?}");
                assert!(
                    gone(pid),
                    "{thread} (SIGHUP ignored: {ignore_hangup}): child {pid} is left"
                );
            }
        }
    }

    /// Upstream's `22da20ca` (#1125): a pane's close never waits for its child, so one that ignores its hangup holds
    /// neither the closing thread nor the control socket behind it.
    #[test]
    fn dropping_a_pane_never_waits_for_a_child_that_ignores_its_hangup() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let child = if cfg!(windows) {
            long_child(true)
        } else {
            let script = format!("trap '' HUP; echo > {}; exec sleep 30", ready.display());
            PaneCommand::new("/bin/sh").args(["-c", script.as_str()])
        };
        let pane = Pane::spawn(&child, &PaneConfig::new(SIZE)).unwrap();
        let pid = pane.pid().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while cfg!(unix) && !ready.exists() {
            assert!(Instant::now() < deadline, "the child never set its trap");
            std::thread::sleep(Duration::from_millis(10));
        }
        let closing = Instant::now();
        drop(pane);
        assert!(
            closing.elapsed() < Duration::from_secs(1),
            "the drop waited {:?} for the child",
            closing.elapsed()
        );
        #[cfg(unix)]
        {
            assert!(!gone(pid), "the hangup leaves a child that ignores it running");
            // SAFETY: signals the test's own child, by its id, which the pane's wait thread has not reaped yet.
            unsafe { libc::kill(libc::pid_t::try_from(pid).unwrap(), libc::SIGKILL) };
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while !gone(pid) {
            assert!(Instant::now() < deadline, "child {pid} is left");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Upstream's `a160e735` and `b294b74d`: the hangup reaches a pending child within a second of its pane's close,
    /// as at a quit.
    #[cfg(unix)]
    #[test]
    fn dropping_a_pane_hangs_up_its_child_within_a_second() {
        let dir = tempfile::tempdir().unwrap();
        let (ready, hung_up) = (dir.path().join("ready"), dir.path().join("hup"));
        let script = format!(
            "trap 'echo > {hup}; exit 0' HUP; echo > {ready}; while :; do sleep 0.05; done",
            hup = hung_up.display(),
            ready = ready.display()
        );
        let pane = Pane::spawn(
            &PaneCommand::new("/bin/sh").args(["-c", script.as_str()]),
            &PaneConfig::new(SIZE),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.exists() {
            assert!(Instant::now() < deadline, "the child never set its trap");
            std::thread::sleep(Duration::from_millis(10));
        }
        let closing = Instant::now();
        drop(pane);
        while !hung_up.exists() {
            assert!(closing.elapsed() < Duration::from_secs(1), "no hangup within a second");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Names the job's script to [`orphaned_job_helper_leads_a_terminal`].
    #[cfg(unix)]
    const ORPHANED_JOB: &str = "T_ORPHANED_JOB";

    /// Not a test of its own: the child of the test below. It gives its terminal's foreground to a job whose parent is
    /// gone, which the kernel does not continue as the child ends.
    #[cfg(unix)]
    #[test]
    #[ignore = "the stopped job test's child"]
    fn orphaned_job_helper_leads_a_terminal() {
        use std::os::unix::process::CommandExt as _;

        let Some(script) = std::env::var_os(ORPHANED_JOB) else {
            return;
        };
        let mut parent = std::process::Command::new("/bin/sh")
            .args(["-c", "/bin/sh \"$0\" &"])
            .arg(script)
            .process_group(0)
            .spawn()
            .unwrap();
        let group = libc::pid_t::try_from(parent.id()).unwrap();
        parent.wait().unwrap();
        // SAFETY: `tcsetpgrp` takes no memory; the group is this session's, held by the job.
        assert_eq!(unsafe { libc::tcsetpgrp(0, group) }, 0);
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    /// Ends the job when the test does, however it ends.
    #[cfg(unix)]
    struct Reap(libc::pid_t);

    #[cfg(unix)]
    impl Drop for Reap {
        fn drop(&mut self) {
            // SAFETY: the signal targets only this test's own job.
            unsafe { libc::kill(self.0, libc::SIGKILL) };
        }
    }

    /// Upstream's #1160: a stopped job keeps the close's hangup pending, so it sat stopped and orphaned.
    #[cfg(unix)]
    #[test]
    fn dropping_a_pane_continues_its_stopped_foreground_job() {
        use ngterm_session::job::{Activity, read_table};

        fn until(what: &str, done: impl Fn() -> bool) {
            let deadline = Instant::now() + Duration::from_secs(60);
            while !done() {
                assert!(Instant::now() < deadline, "{what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let (script, ready) = (dir.path().join("job.sh"), dir.path().join("ready"));
        let hung_up = dir.path().join("hup");
        std::fs::write(
            &script,
            format!(
                "trap ': > \"{}\"; exit 0' HUP\necho $$ > \"{}\"\nwhile :; do :; done\n",
                hung_up.display(),
                ready.display()
            ),
        )
        .unwrap();
        let child = PaneCommand::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "pane::tests::orphaned_job_helper_leads_a_terminal",
            ])
            .env(ORPHANED_JOB, &script);
        let pane = Pane::spawn(&child, &PaneConfig::new(SIZE)).unwrap();
        let job = || std::fs::read_to_string(&ready).ok()?.trim().parse::<libc::pid_t>().ok();
        until("the job never set its trap", || job().is_some());
        let job = job().unwrap();
        let reap = Reap(job);
        until("the job never got the foreground", || {
            pane.foreground_pid().is_some_and(|group| Some(group) != pane.pid())
        });
        // SAFETY: signals the test's own job, by its id; no memory is passed.
        assert_eq!(unsafe { libc::kill(job, libc::SIGSTOP) }, 0);
        until("the job never stopped", || {
            read_table()
                .unwrap_or_default()
                .iter()
                .any(|entry| entry.record.pid == job && entry.activity == Activity::Stopped)
        });
        // a PTY that closes before the child ends has Linux continue the job itself: hold it open past the child's end,
        // as a close does whose child ends first
        let Io::Pty { tty, .. } = &pane.io else {
            panic!("a pane on a PTY");
        };
        let _master = tty.master.try_clone().unwrap();
        drop(pane);
        until("the job never acted on the hangup", || hung_up.exists());
        until("the job never ended", || {
            read_table().is_some_and(|table| {
                !table
                    .iter()
                    .any(|entry| entry.record.pid == job && entry.activity != Activity::Ended)
            })
        });
        // its pid may be another process's by now
        std::mem::forget(reap);
    }

    #[test]
    fn the_scrollback_limits_reach_the_terminal() {
        let config = PaneConfig {
            scrollback: ScrollbackLimits {
                max_bytes: None,
                max_lines: Some(100),
            },
            ..PaneConfig::new(SIZE)
        };
        let pane = Pane::spawn(&long_child(false), &config).unwrap();
        let limits = || lock(&pane.shared.vt).terminal.scrollback_limits();
        assert_eq!(
            limits(),
            vt::ScrollbackLimits {
                max_bytes: None,
                max_lines: Some(100),
            }
        );
        pane.set_scrollback(ScrollbackLimits::default()).unwrap();
        assert_eq!(
            limits(),
            vt::ScrollbackLimits {
                max_bytes: Some(50_000_000),
                max_lines: None,
            }
        );
    }

    #[test]
    fn an_answer_the_terminal_does_not_take_is_dropped_and_cannot_serve_the_next_read() {
        let shared = shared(&PaneConfig::new(SIZE), mailbox()).unwrap();
        let read = ReadCandidate {
            location: vt::ClipboardLocation::Standard,
            scope: ReadScope::Data,
        };
        // a BEL outside any OSC: no read callback runs, so the armed answer is left over and must be cleared
        dispatch(&shared, 0x07, read, ClipboardAnswer::Text(Some("secret".to_owned())));
        assert!(lock(&shared.armed).is_none());
        assert_eq!(shared.events.take(usize::MAX).0, [PaneEvent::Bell]);
        // a read nothing armed: denied, the program reads an empty clipboard
        lock(&shared.vt).terminal.vt_write(b"\x1b]52;c;?\x07");
        assert_eq!(shared.replies.queued(), b"\x1b]52;c;\x07".len());
    }

    /// `count` notifications, which never merge, as a program prints them.
    fn notifications(count: usize) -> Vec<u8> {
        b"\x1b]9;n\x07".repeat(count)
    }

    #[test]
    fn a_program_with_a_full_batch_of_events_waits_for_the_frontend() {
        let shared = Arc::new(shared(&PaneConfig::new(SIZE), mailbox()).unwrap());
        let mut worker = Worker {
            shared: Arc::clone(&shared),
            reads: Reads::Painted,
            bridge_decoder: ngterm_core::attach_bridge::Decoder::default(),
            scanner: Scanner::default(),
            next_read: 0,
            child_exited: false,
        };
        assert!(worker.feed(&notifications(crate::events::BATCH)));
        let fed = shared.counters.bytes.load(Ordering::Relaxed);
        let (sleeps, asleep) = mpsc::channel();
        shared.mailbox.signal_wait(sleeps);
        std::thread::scope(|scope| {
            let feeding = scope.spawn(move || worker.feed(b"after"));
            asleep.recv_timeout(Duration::from_secs(20)).unwrap();
            assert_eq!(shared.counters.bytes.load(Ordering::Relaxed), fed);
            assert_eq!(shared.events.take(crate::events::BATCH).0.len(), crate::events::BATCH);
            shared.mailbox.events_taken();
            assert!(feeding.join().unwrap());
        });
        assert_eq!(shared.counters.bytes.load(Ordering::Relaxed), fed + 5);
    }

    #[test]
    fn output_after_the_exit_report_waits_for_the_frontend_again() {
        let shared = shared(&PaneConfig::new(SIZE), mailbox()).unwrap();
        shared.mark_eof();
        shared.mailbox.child_exited();
        assert_eq!(shared.mailbox.await_frontend(None, || false), Room::Free);
        report_exit(&shared, Some(0), None);
        let passed = Some(Instant::now());
        assert_eq!(shared.mailbox.await_frontend(passed, || false), Room::Idle);
    }

    // the program is a POSIX shell script
    #[cfg(unix)]
    #[test]
    fn a_pane_closes_while_its_program_floods_and_nobody_takes_the_events() {
        let flood = "while :; do printf '\\033]9;n\\007%.0s' 1 2 3 4 5 6 7 8 9; done";
        let pane = Pane::spawn(&PaneCommand::new("/bin/sh").args(["-c", flood]), &PaneConfig::new(SIZE)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !pane.shared.events.is_full() {
            assert!(Instant::now() < deadline, "the flood did not fill the queue");
            std::thread::sleep(Duration::from_millis(5));
        }
        let (closed, done) = mpsc::channel();
        std::thread::spawn(move || {
            drop(pane);
            let _ = closed.send(());
        });
        assert!(done.recv_timeout(Duration::from_secs(20)).is_ok(), "the close hung");
    }

    #[test]
    fn the_marks_of_a_shell_tell_its_last_command_line() {
        let shared = shared(&PaneConfig::new(SIZE), mailbox()).unwrap();
        let after = |marks: &[u8]| {
            lock(&shared.vt).terminal.vt_write(marks);
            lock(&shared.command_line).clone()
        };
        assert_eq!(after(b""), CommandLine::default());
        let prompt = after(b"\x1b]133;A\x07");
        assert_eq!((prompt.started, prompt.end.unwrap().code), (None, None));
        let first = after(b"\x1b]133;C\x07");
        assert!(first.started.is_some() && first.end.is_none());
        assert_eq!(after(b"\x1b]133;C\x07"), first, "fish sends a mark of its own too");
        let ended = after(b"\x1b]133;D;143\x07\x1b]133;D\x07\x1b]133;A\x07");
        assert_eq!((ended.started, ended.end.unwrap().code), (first.started, Some(143)));
        let next = after(b"\x1b]133;C;cmdline_url=ls\x07");
        assert!(next.started > first.started && next.end.is_none());
        assert!(next.with_text && !first.with_text);
        assert_eq!(first.first_end, ended.first_end, "a copy from before the end");
        assert_ne!(first.first_end, next.first_end);
    }

    #[test]
    fn an_armed_answer_serves_the_read_it_was_armed_for() {
        let shared = shared(&PaneConfig::new(SIZE), mailbox()).unwrap();
        lock(&shared.vt).terminal.vt_write(b"\x1b]52;c;?");
        let read = ReadCandidate {
            location: vt::ClipboardLocation::Standard,
            scope: ReadScope::Data,
        };
        dispatch(&shared, 0x07, read, ClipboardAnswer::Text(Some("abc".to_owned())));
        assert!(lock(&shared.armed).is_none());
        assert_eq!(shared.replies.queued(), b"\x1b]52;c;YWJj\x07".len());
    }

    #[test]
    fn a_config_and_a_pane_describe_themselves_without_their_callbacks() {
        let config = PaneConfig {
            wake: Some(Arc::new(|| {})),
            ..PaneConfig::new(SIZE)
        };
        let described = format!("{config:?}");
        assert!(
            described.starts_with("PaneConfig { attach_bridge: None, size: GridSize { cols: 20, rows: 4"),
            "{described}"
        );
        assert!(described.contains("write_limit: 1048576"), "{described}");
        assert!(described.ends_with("wake: true }"), "{described}");
        let pane = Pane::spawn(&long_child(false), &config).unwrap();
        assert_eq!(
            format!("{pane:?}"),
            format!("Pane {{ pid: Some({}), .. }}", pane.pid().unwrap())
        );
    }

    // ConPTY refuses a zero size before the terminal is built or a child starts.
    #[cfg(unix)]
    #[test]
    fn a_size_the_terminal_refuses_stops_the_child_it_started() {
        let zero = GridSize {
            cols: 0,
            rows: 0,
            ..SIZE
        };
        let error = Pane::spawn(&long_child(true), &PaneConfig::new(zero)).unwrap_err();
        assert!(matches!(error, PaneError::Terminal(_)), "{error:?}");
        let pid = LAST_CHILD.with(std::cell::Cell::get).unwrap();
        assert!(gone(pid), "child {pid} is left");
    }

    #[cfg(windows)]
    #[test]
    fn a_zero_size_is_refused_before_a_child_starts() {
        LAST_CHILD.with(|last| last.set(None));
        let zero = GridSize {
            cols: 0,
            rows: 0,
            ..SIZE
        };
        let error = Pane::spawn(&long_child(true), &PaneConfig::new(zero)).unwrap_err();
        assert!(matches!(error, PaneError::Spawn(_)), "{error:?}");
        assert_eq!(LAST_CHILD.with(std::cell::Cell::get), None);
    }

    /// Runs `start` on a fresh thread whose thread `fail` cannot start, returning its error.
    fn failed_thread<T: std::fmt::Debug>(
        fail: &'static str,
        start: impl FnOnce() -> Result<T, PaneError> + Send + 'static,
    ) -> PaneError {
        std::thread::spawn(move || {
            FAIL_THREAD.with(|cell| cell.set(Some(fail)));
            start().unwrap_err()
        })
        .join()
        .unwrap()
    }

    #[test]
    fn a_live_pane_that_fails_to_start_a_thread_reports_which() {
        for thread in ["pane-io", "pane-live-out", "pane-live"] {
            let error = failed_thread(thread, || {
                Pane::attach_live(Err(Outcome::failed("never attached")), &PaneConfig::new(SIZE))
            });
            assert_eq!(
                error,
                PaneError::Pty(format!("cannot start the {thread} thread: injected"))
            );
        }
    }

    #[test]
    fn a_painted_pane_that_fails_to_start_a_thread_reports_which() {
        let dir = tempfile::tempdir().unwrap();
        for thread in ["pane-io", "pane-paint"] {
            let file = dir.path().join("body");
            let error = failed_thread(thread, move || Pane::paint(file, &PaneConfig::new(SIZE)));
            assert_eq!(
                error,
                PaneError::Pty(format!("cannot start the {thread} thread: injected"))
            );
        }
    }

    #[test]
    fn a_pane_with_no_pty_has_no_process_group_password_or_queue() {
        let dir = tempfile::tempdir().unwrap();
        let live = Pane::attach_live(Err(Outcome::failed("never attached")), &PaneConfig::new(SIZE)).unwrap();
        let painted = Pane::paint(dir.path().join("body"), &PaneConfig::new(SIZE)).unwrap();
        for pane in [&live, &painted] {
            assert_eq!(pane.pid(), None);
            assert_eq!(pane.foreground_pid(), None);
            assert!(!pane.password_input());
            assert_eq!(pane.queued_input(), 0);
        }
        // a painted pane takes no input
        painted.write(b"typed").unwrap();
        assert_eq!(painted.queued_input(), 0);
        // a stream pane's program runs elsewhere: its embedder's channel says nothing of it
        let (stream, _feed, _out) = Pane::stream(&PaneConfig::new(SIZE)).unwrap();
        assert_eq!(stream.pid(), None);
        assert_eq!(stream.foreground_pid(), None);
        assert!(!stream.password_input());
    }

    #[test]
    fn a_live_panes_facts_follow_its_kitty_limit_and_color_scheme() {
        let pane = Pane::attach_live(Err(Outcome::failed("never attached")), &PaneConfig::new(SIZE)).unwrap();
        let Io::Live(live) = &pane.io else {
            panic!("not live");
        };
        assert!(live.take_posted_metadata().kitty_graphics);
        pane.set_kitty_image_limit(0).unwrap();
        assert!(
            !live.take_posted_metadata().kitty_graphics,
            "zero turns the protocol off"
        );
        pane.set_kitty_image_limit(1_000_000).unwrap();
        assert!(live.take_posted_metadata().kitty_graphics);
        let other = if pane.color_scheme() == ColorScheme::Dark {
            ColorScheme::Light
        } else {
            ColorScheme::Dark
        };
        pane.set_color_scheme(other);
        assert_eq!(pane.color_scheme(), other);
        assert_eq!(
            live.take_posted_metadata().color_scheme,
            Some(match other {
                ColorScheme::Light => ngterm_session::protocol::ColorScheme::Light,
                ColorScheme::Dark => ngterm_session::protocol::ColorScheme::Dark,
            })
        );
        for _ in 0..2 {
            pane.config_reloaded(other);
            assert_eq!(
                live.take_posted_reload().color_scheme,
                Some(match other {
                    ColorScheme::Light => ngterm_session::protocol::ColorScheme::Light,
                    ColorScheme::Dark => ngterm_session::protocol::ColorScheme::Dark,
                })
            );
            assert_eq!(pane.shared.replies.queued(), 0, "the server alone reports");
        }
    }

    #[test]
    fn a_poisoned_terminal_lock_still_paints() {
        let shared = Arc::new(shared(&PaneConfig::new(SIZE), mailbox()).unwrap());
        lock(&shared.vt).terminal.vt_write(b"kept");
        let poisoner = Arc::clone(&shared);
        let panicked = std::thread::spawn(move || {
            let _vt = lock(&poisoner.vt);
            panic!("poisoning the VT lock on purpose");
        })
        .join();
        assert!(panicked.is_err());
        assert!(shared.vt.is_poisoned());
        let snapshot = frame(&shared);
        assert!(!snapshot.stale);
        assert_eq!(snapshot.frame.lines()[0], "kept");
    }

    // the programs are POSIX shell scripts
    #[cfg(unix)]
    fn wait_events(pane: &Pane, mut done: impl FnMut(&[PaneEvent]) -> bool) -> Vec<PaneEvent> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut events = Vec::new();
        loop {
            events.extend(pane.take_events());
            if done(&events) {
                return events;
            }
            assert!(Instant::now() < deadline, "timed out: {events:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    fn exited(events: &[PaneEvent]) -> bool {
        events.iter().any(|event| matches!(event, PaneEvent::Exited(_)))
    }

    #[cfg(unix)]
    fn sh(script: &str, dir: &std::path::Path) -> PaneCommand {
        PaneCommand::new("/bin/sh").arg("-c").arg(script).cwd(dir)
    }

    #[cfg(unix)]
    fn wait_stats(pane: &Pane, bytes: u64) -> PaneStats {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let stats = pane.stats();
            if stats.bytes >= bytes && stats.batches >= 1 {
                return stats;
            }
            assert!(Instant::now() < deadline, "timed out waiting for counters: {stats:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_stats_count_what_the_program_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let pane = Pane::spawn(&sh("printf counted; exec sleep 30", dir.path()), &PaneConfig::new(SIZE)).unwrap();
        wait_for(&pane, "counted");
        let stats = wait_stats(&pane, 7);
        assert!(stats.max_hold_nanos <= stats.vt_nanos, "{stats:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_status_file_that_cannot_be_written_does_not_hold_up_the_exit() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("missing").join("status");
        let config = PaneConfig {
            status_file: Some(file.clone()),
            ..PaneConfig::new(SIZE)
        };
        let pane = Pane::spawn(&sh("exit 3", dir.path()), &config).unwrap();
        let events = wait_events(&pane, exited);
        let code = events.iter().find_map(|event| match event {
            PaneEvent::Exited(status) => Some(status.code),
            _ => None,
        });
        assert_eq!(code, Some(3));
        assert!(!file.exists());
    }

    #[cfg(unix)]
    #[test]
    fn reads_after_the_childs_exit_are_denied_without_asking() {
        let dir = tempfile::tempdir().unwrap();
        // the first read waits for an answer nobody gives until the child is gone; the second is denied at once
        let script = "printf '\\033]52;c;?\\007first \\033]52;c;?\\007second'; exit 0";
        let pane = Pane::spawn(&sh(script, dir.path()), &PaneConfig::new(SIZE)).unwrap();
        let events = wait_events(&pane, exited);
        let asked = events
            .iter()
            .filter(|event| matches!(event, PaneEvent::ClipboardRead(_)))
            .count();
        assert_eq!(asked, 1, "{events:?}");
        wait_for(&pane, "first second");
    }

    #[cfg(unix)]
    #[test]
    fn a_hold_expires_while_a_read_waits_for_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        let script = "printf 'held\\033[?2026h\\033]52;c;?\\007'; exec sleep 30";
        let pane = Pane::spawn(&sh(script, dir.path()), &PaneConfig::new(SIZE)).unwrap();
        let events = wait_events(&pane, |events| {
            events.iter().any(|event| matches!(event, PaneEvent::ClipboardRead(_)))
        });
        assert!(!exited(&events));
        assert!(lock(&pane.shared.capture).held());
        // no paint from here: the IO worker, parked on the read, ends the hold itself once it expired
        let deadline = Instant::now() + Duration::from_secs(20);
        while lock(&pane.shared.capture).held() {
            assert!(Instant::now() < deadline, "the hold never ended");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!lock(&pane.shared.vt).terminal.mode(vt::Mode::SYNC_OUTPUT));
    }

    #[cfg(unix)]
    #[test]
    fn output_past_the_high_mark_waits_for_a_read_and_resumes_after_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        // a read, then more output than the mailbox takes before it pauses the PTY's reads
        let script =
            "printf '\\033]52;c;?\\007'; head -c 3000000 /dev/zero | tr '\\0' x; printf '\\r\\nthe end'; exec sleep 30";
        let pane = Pane::spawn(&sh(script, dir.path()), &PaneConfig::new(SIZE)).unwrap();
        let events = wait_events(&pane, |events| {
            events.iter().any(|event| matches!(event, PaneEvent::ClipboardRead(_)))
        });
        let id = events
            .iter()
            .find_map(|event| match event {
                PaneEvent::ClipboardRead(read) => Some(read.id),
                _ => None,
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while pane.shared.mailbox.pending() < crate::mailbox::HIGH_WATER {
            assert!(Instant::now() < deadline, "the reads never paused");
            std::thread::sleep(Duration::from_millis(5));
        }
        pane.answer_clipboard_read(id, ClipboardAnswer::Denied);
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let frame = pane.frame().frame;
            if frame.lines().iter().any(|line| line == "the end") {
                break;
            }
            assert!(Instant::now() < deadline, "the output never resumed");
            std::thread::sleep(Duration::from_millis(5));
        }
        wait_stats(&pane, 3_000_001);
    }
}
