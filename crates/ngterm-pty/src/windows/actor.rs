//! The PTY actor on Windows: a reader thread blocks on the pseudoconsole's output pipe and hands each read to the
//! read callback; a writer thread writes the outbox into its input pipe; resizes go straight to the console.
//!
//! herdr: `src/pty/actor.rs` (the `windows` module: `PtyIoActor`'s reader, writer and control threads, the response
//! ordering lock) at `HERDR_REV` (`build/pins.env`), licensed under the Apache License 2.0, modified: std threads in
//! place of tokio's input task; the outbox of `crate::actor` in place of herdr's write channel; resizes on the
//! caller's thread under the console's lock in place of a control thread; and the handoff herdr's Windows actor does
//! not have: a quiesce parks the reader (its blocked read cancelled with `CancelSynchronousIo`) and waits for the
//! writer to drain, a read that completed meanwhile is held back and delivered on rollback or handed on by the
//! release, and a release leaves the pseudoconsole open for its new owner; a shutdown drains the output pipe only of
//! a console the actor owns, so an actor over a taken-over console that never rolled back reads nothing of it.
//!
//! The first write after a resize leads with an inert key-up ([`KEY_UP`]), for the MSYS2 and Cygwin runtime (Git
//! Bash and its tools): when its console read meets the resize's `WINDOW_BUFFER_SIZE_EVENT`, it lets go of its
//! input mutex to send `SIGWINCH`, and its console thread can take the event out of the queue meanwhile, so the read
//! then discards the record after it (`fhandler_console::process_input_message`, `send_winch_maybe` and
//! `cons_master_thread` in winsup/cygwin/fhandler/console.cc). The key-up is that record. The console host reads the
//! resize and the input from two pipes on two threads, so a write within [`RESIZE_SETTLE`] of a resize waits out the
//! rest of it, but no longer than [`RESIZE_SETTLE`], for the event to come first. A resize still settling when the
//! write goes out leads the next write too, and the first write over a handed-over console leads with a key-up for a
//! resize its giver did not lead. Only a console host that asked for win32-input-mode gets the key-up, as only it
//! reads the sequence.
//!
//! After the console host parsed one win32-input-mode sequence (the key-up is one, and each key of a pane in that mode,
//! `ngterm_term::PaneConfig::win32_input`), it takes a write that ends inside a possible sequence for one cut in two:
//! it holds the bytes, and the program does not get the key (`StateMachine::ProcessString` in microsoft/terminal,
//! src/terminal/parser). Esc, Alt+[, Alt+O and Alt+Backspace are such ends, also with control characters after them.
//! Thus from the first such sequence on, no write ends in a bare key that the console host can hold: [`free_held_keys`]
//! sends these keys as win32-input-mode. A key with a printable character after it in the same write stays bare, as its
//! bytes are also those of a sequence. If such bytes leave a sequence open, the next Esc loses them in each form, but
//! arrives itself only as win32-input-mode.
//!
//! A program that reads VT input gets the bare bytes. A program that reads key records gets the same character with
//! Alt, but with the key code of the US layout and with no records of the Alt and Shift keys. Alt+Esc goes as two Esc,
//! as the console host drops its win32-input-mode form. A handoff needs no state for this: the new owner's first
//! write leads with a key-up.
//!
//! A program that waits for input can miss a key: the console host finds its input queue empty, releases its lock, and
//! only then registers the wait (`ApiDispatchers::ServerGetConsoleInput` before microsoft/terminal#18816, with
//! `ReadConsoleW` and `ReadFile` the same). A key that comes between the two stays in the queue and wakes nobody until
//! the next input. Thus a key-up follows the last write by [`WAKE_DELAY`]: it wakes the program, which then reads the
//! key. None follows a write that ends inside a sequence or a character ([`Tail`]), as the key-up would cut it. One that
//! is due before the console host asked for win32-input-mode waits for that.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle, RawHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use portable_pty::MasterPty;
use portable_pty::win::conpty::{ConPtyHandoff, ConPtyMasterPty};
use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
use windows_sys::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_OPERATION_ABORTED};
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;

use super::Master;
use crate::Size;
use crate::actor::{
    ActorConfig, ActorHandle, Chunk, ExitCallback, ExitReason, Gate, ReadPause, Released, Shared, lock, write_presses,
};

/// The most output one read hands to the callback.
const READ_BUFFER: usize = 256 * 1024;
/// How often a waiting thread looks again, besides being notified.
const WAIT_SLICE: Duration = Duration::from_millis(10);
/// How long the writer sleeps on an empty outbox before it looks again (a fallback: every queued chunk notifies it).
const IDLE_WAIT: Duration = Duration::from_secs(1);
/// How long after a resize the console host may take to queue its `WINDOW_BUFFER_SIZE_EVENT` (module docs).
const RESIZE_SETTLE: Duration = Duration::from_millis(50);
/// A win32-input-mode key-up with no key and no character, which console programs ignore (module docs).
const KEY_UP: &[u8] = b"\x1b[0;0;0;0;0;1_";
/// How long after the last write a key-up wakes a program that missed it (module docs). Longer than the console host
/// takes to register a wait, also with its thread preempted.
const WAKE_DELAY: Duration = Duration::from_millis(50);
/// The most key-ups one write leads with, however many resizes came before it.
const MAX_KEY_UPS: u8 = 4;
/// The Esc key as win32-input-mode's press and release.
const ESC_KEY: &[u8] = b"\x1b[27;1;27;1;0;1_\x1b[27;1;27;0;0;1_";
/// What a console host that reads win32-input-mode writes as it starts.
const WIN32_INPUT_MODE: &[u8] = b"\x1b[?9001h";
/// The oldest Windows build whose console host is known to keep each character of a press: no older one was measured,
/// and those from before microsoft/terminal#13667 (August 2022) make U+7FFF of each one above it.
const PRESSES_BUILD: u32 = 26100;

/// The build of this Windows, which its console host comes with; 0 if it is not known.
fn windows_build() -> u32 {
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: u32::try_from(size_of::<OSVERSIONINFOW>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: `version` is valid for writes, and its size field says how long it is.
    if unsafe { RtlGetVersion(&raw mut version) } == 0 {
        version.dwBuildNumber
    } else {
        0
    }
}

/// What the reader does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Read and deliver.
    Running,
    /// Read nothing: park until rolled back or released.
    Quiesced,
    /// Stop: another process owns the pseudoconsole now.
    Released,
    /// Shut down as the console's owner: read and drop until the console's pipe ends, so its close never waits on a
    /// full pipe.
    Discarding,
    /// Shut down before owning the console (an actor started quiesced that was never rolled back): read nothing, as
    /// the console's pipe still carries the output of the process that owns it.
    Stopped,
}

/// Whether the actor owns its pseudoconsole. A shutdown closes only an owner's console, so only an owner drains its
/// pipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Console {
    /// Started running, or started quiesced and rolled back.
    Owned,
    /// Started quiesced over a console another process still owns, and not rolled back yet.
    Borrowed,
}

#[derive(Debug)]
struct ReaderState {
    mode: Mode,
    console: Console,
    /// The reader is inside its `ReadFile`: only then may it be cancelled, so no other I/O of the thread is.
    reading: bool,
    /// The reader waits in its park.
    parked: bool,
    /// The reader thread finished.
    exited: bool,
    /// A read that completed while quiescing, not delivered.
    held: Vec<u8>,
}

/// The key-ups the next write owes the resizes before it.
#[derive(Debug)]
struct Resized {
    /// The console's size in cells, rows and columns: a resize to it changes nothing.
    size: (u16, u16),
    /// Key-ups owed to the next write: one for each resize since the last write, and one for a resize that was still
    /// settling when the last write went out.
    pending: u8,
    /// When the last resize went to the console host.
    at: Instant,
}

/// What a write does about the pending resizes now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lead {
    /// Go out now, after this many key-ups.
    Write(u8),
    /// Look again after this long.
    Wait(Duration),
}

impl Resized {
    /// The lead of a write that waits no later than `deadline`. A resize still settling at the deadline leads the
    /// next write too.
    fn take(&mut self, now: Instant, deadline: Instant) -> Lead {
        let keys = self.pending;
        let settled = self.at + RESIZE_SETTLE;
        if settled <= now {
            self.pending = 0;
            return Lead::Write(keys);
        }
        if now >= deadline {
            self.pending = 1;
            return Lead::Write(keys);
        }
        Lead::Wait(settled.min(deadline) - now)
    }
}

/// Looks for [`WIN32_INPUT_MODE`] in the console's output, across reads.
#[derive(Debug, Default)]
struct Win32InputWatch {
    seen: bool,
    tail: Vec<u8>,
}

impl Win32InputWatch {
    /// Look at the next read; whether the request was seen, in it or before.
    fn see(&mut self, bytes: &[u8]) -> bool {
        if self.seen {
            return true;
        }
        self.tail.extend_from_slice(bytes);
        self.seen = self
            .tail
            .windows(WIN32_INPUT_MODE.len())
            .any(|window| window == WIN32_INPUT_MODE);
        let keep = self.tail.len().saturating_sub(WIN32_INPUT_MODE.len() - 1);
        self.tail.drain(..keep);
        self.seen
    }
}

/// The key whose bare bytes are an ESC and `after_esc`, as win32-input-mode's press and release with the control
/// characters after it; `None` for bytes that can be those of a sequence (module docs). Alt and a control character
/// stay bare, as the console host does not hold them. The key codes are the US layout's.
fn held_key(after_esc: &[u8]) -> Option<Vec<u8>> {
    const ALT: u8 = 0x02;
    const ALT_SHIFT: u8 = 0x12;
    const BACKSPACE: u8 = 0x08;
    let Some((&character, controls)) = after_esc.split_first() else {
        return Some(ESC_KEY.to_vec());
    };
    if !controls.iter().all(u8::is_ascii_control) {
        return None;
    }
    let (key, scan, unit, state) = match character {
        b'[' => (0xDB, 26, character, ALT),
        b']' => (0xDD, 27, character, ALT),
        b'O' => (b'O', 24, character, ALT_SHIFT),
        b'P' => (b'P', 25, character, ALT_SHIFT),
        b'X' => (b'X', 45, character, ALT_SHIFT),
        b'^' => (b'6', 7, character, ALT_SHIFT),
        b'_' => (0xBD, 12, character, ALT_SHIFT),
        0x7f => (BACKSPACE, 14, BACKSPACE, ALT),
        0..0x20 => return Some([b"\x1b", after_esc].concat()),
        _ => return None,
    };
    let event = |down: u8| format!("\x1b[{key};{scan};{unit};{down};{state};1_").into_bytes();
    Some([&event(1), &event(0), controls].concat())
}

/// Whether `chunk` holds a win32-input-mode sequence, `CSI Vk ; Sc ; Uc ; Kd ; Cs ; Rc _`.
fn holds_key_record(chunk: &[u8]) -> bool {
    chunk
        .windows(2)
        .enumerate()
        .filter(|(_, start)| *start == b"\x1b[")
        .any(|(at, _)| {
            let mut end = chunk[at + 2..]
                .iter()
                .skip_while(|byte| byte.is_ascii_digit() || **byte == b';');
            end.next() == Some(&b'_')
        })
}

/// `chunk` with each [`held_key`] at its end as win32-input-mode.
fn free_held_keys(chunk: &[u8]) -> Vec<u8> {
    let mut rest = chunk;
    let mut keys = Vec::new();
    while let Some(esc) = rest.iter().rposition(|byte| *byte == 0x1b)
        && let Some(key) = held_key(&rest[esc + 1..])
    {
        keys.push(key);
        rest = &rest[..esc];
    }
    keys.push(rest.to_vec());
    keys.reverse();
    keys.concat()
}

/// Where the bytes written so far end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// After a whole key, sequence or character.
    Whole,
    Esc,
    Csi,
    Ss3,
    /// In an OSC, DCS, SOS, PM or APC.
    Text,
    /// In a UTF-8 character with this many bytes to come.
    Character(u8),
}

impl Tail {
    fn after(self, bytes: &[u8]) -> Self {
        bytes.iter().fold(self, |tail, byte| tail.then(*byte))
    }

    fn then(self, byte: u8) -> Self {
        match (self, byte) {
            (_, 0x1b) => Self::Esc,
            (_, 0x18 | 0x1a) | (Self::Text, 0x07) => Self::Whole,
            (Self::Text, _) | (Self::Esc, b'P' | b']' | b'X' | b'^' | b'_') => Self::Text,
            (Self::Esc, b'[') | (Self::Csi, 0x20..0x40) => Self::Csi,
            (Self::Esc, b'O') => Self::Ss3,
            (Self::Character(left @ 2..), 0x80..0xc0) => Self::Character(left - 1),
            (_, 0xc0..0xe0) => Self::Character(1),
            (_, 0xe0..0xf0) => Self::Character(2),
            (_, 0xf0..) => Self::Character(3),
            _ => Self::Whole,
        }
    }
}

/// What the handles and the two threads share beside the outbox.
struct Inner {
    reader: Mutex<ReaderState>,
    reader_changed: Condvar,
    /// The reader thread, whose handle a quiesce cancels its blocked read through.
    reader_thread: Mutex<Option<JoinHandle<()>>>,
    /// The pseudoconsole: resized here, closed on shutdown, left open (leaked) on release.
    conpty: Mutex<Option<Box<ConPtyMasterPty>>>,
    resized: Mutex<Resized>,
    /// The console host asked for win32-input-mode, so it reads [`KEY_UP`].
    win32_input: AtomicBool,
    /// [`windows_build`].
    build: u32,
    input: File,
    output: File,
}

impl Inner {
    fn takes_presses(&self) -> bool {
        self.win32_input.load(Ordering::Acquire) && self.build >= PRESSES_BUILD
    }

    fn reader(&self) -> MutexGuard<'_, ReaderState> {
        lock(&self.reader)
    }

    fn note_resize(&self, size: Size) {
        let mut resized = lock(&self.resized);
        if resized.size == (size.rows, size.cols) {
            return;
        }
        resized.size = (size.rows, size.cols);
        resized.pending = resized.pending.saturating_add(1).min(MAX_KEY_UPS);
        resized.at = Instant::now();
    }

    /// What the next write leads with: a key-up for each resize since the last write, once [`RESIZE_SETTLE`] has
    /// passed since the last of them, but after no more than [`RESIZE_SETTLE`] of waiting (module docs).
    fn resize_lead(&self) -> Vec<u8> {
        let deadline = Instant::now() + RESIZE_SETTLE;
        loop {
            let mut resized = lock(&self.resized);
            if resized.pending == 0 {
                return Vec::new();
            }
            if !self.win32_input.load(Ordering::Acquire) {
                resized.pending = 0;
                return Vec::new();
            }
            match resized.take(Instant::now(), deadline) {
                Lead::Write(keys) => return KEY_UP.repeat(usize::from(keys)),
                Lead::Wait(wait) => {
                    drop(resized);
                    std::thread::sleep(wait);
                }
            }
        }
    }

    /// Cancel the reader's blocked `ReadFile`, if it is in one; called with the reader's state locked, so the thread
    /// cannot be anywhere else in between.
    fn cancel_read(&self, state: &ReaderState) {
        if !state.reading {
            return;
        }
        if let Some(thread) = lock(&self.reader_thread).as_ref() {
            // SAFETY: cancels the pending synchronous I/O of a thread whose handle the stored JoinHandle keeps open;
            // "nothing to cancel" is a harmless failure.
            unsafe { CancelSynchronousIo(thread.as_raw_handle()) };
        }
    }

    /// Close the pseudoconsole on a thread of its own (`ClosePseudoConsole` may wait for the console host), so the
    /// reader then reads its last output and the end of its pipe.
    fn close_console(&self) {
        if let Some(conpty) = lock(&self.conpty).take() {
            let closing = std::thread::Builder::new()
                .name("pty-close".to_owned())
                .spawn(move || drop(conpty));
            if let Err(err) = closing {
                tracing::debug!(%err, "no thread to close the pseudoconsole on");
            }
        }
    }
}

/// The handles' side of the actor.
pub(crate) struct Control {
    inner: Arc<Inner>,
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the PTY actor stopped")
}

fn timed_out(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("timed out waiting for the PTY actor to {what}"),
    )
}

impl Control {
    pub(crate) fn shutdown(&self, shared: &Shared) {
        shared.outbox().close();
        shared.outbox_changed.notify_all();
        let mut state = self.inner.reader();
        let next = match state.mode {
            Mode::Running => Some(Mode::Discarding),
            Mode::Quiesced if state.console == Console::Owned => Some(Mode::Discarding),
            // the console host and its pipe stay with the process that owns them: a read from here would take its
            // output
            Mode::Quiesced => Some(Mode::Stopped),
            Mode::Released | Mode::Discarding | Mode::Stopped => None,
        };
        if let Some(mode) = next {
            state.mode = mode;
            self.inner.reader_changed.notify_all();
        }
        drop(state);
        self.inner.close_console();
    }
}

impl ActorHandle {
    fn inner(&self) -> &Inner {
        &self.control().inner
    }

    /// Wake the writer to look at what was just queued.
    pub(crate) fn wake(&self) {
        self.shared().outbox_changed.notify_all();
    }

    /// Resize the pseudoconsole (pixel sizes are not passed on: `ConPTY` has none).
    pub fn resize(&self, size: Size) {
        if let Err(err) = self.try_resize(size) {
            tracing::debug!(%err, "resizing the pseudoconsole failed");
        }
    }

    /// [`ActorHandle::resize`], reporting a failure: whether `ResizePseudoConsole` reached the console host. Every
    /// call, to the size it has too, makes the console host repaint its viewport from its own buffer.
    ///
    /// # Errors
    ///
    /// The pseudoconsole is closed or released, or `ResizePseudoConsole` failed.
    pub fn try_resize(&self, size: Size) -> io::Result<()> {
        let conpty = lock(&self.inner().conpty);
        let conpty = conpty.as_ref().ok_or_else(closed)?;
        conpty.resize(size.pty()).map_err(|err| crate::pty_error(&err))?;
        self.inner().note_resize(size);
        Ok(())
    }

    /// Whether the console host asked for win32-input-mode, so a resize leads the next write with a key-up (module
    /// docs); a handoff passes it on to the new owner's [`crate::Master`].
    #[must_use]
    pub fn win32_input_mode(&self) -> bool {
        self.inner().win32_input.load(Ordering::Acquire)
    }

    /// Whether the console host gets the text of [`ActorHandle::write_characters`] as presses, one record each.
    #[must_use]
    pub fn takes_presses(&self) -> bool {
        self.inner().takes_presses()
    }

    /// Make the reader look at its [`crate::ReadPause`] again, after it was turned off.
    pub fn wake_reader(&self) {
        let inner = self.inner();
        let state = inner.reader();
        inner.reader_changed.notify_all();
        drop(state);
    }

    /// The child exited: close the pseudoconsole, which otherwise keeps its output pipe open for good, so the reader
    /// delivers the last output and the actor stops with [`ExitReason::Eof`].
    pub fn child_exited(&self) {
        self.inner().close_console();
    }

    /// Quiesce for a handoff: input is refused from now on, the reader parks (a read it completes meanwhile is held
    /// back), what is queued is written, then nothing is read or written until [`ActorHandle::rollback_handoff`] or
    /// [`ActorHandle::release_after_commit`]. A failure rolls back.
    ///
    /// # Errors
    ///
    /// A handoff is already in progress (`WouldBlock`), the actor stopped, or the reader did not park or the outbox
    /// did not drain within `timeout`.
    pub fn begin_handoff(&self, timeout: Duration) -> io::Result<()> {
        {
            let mut outbox = self.shared().outbox();
            match outbox.gate {
                Gate::Open => outbox.gate = Gate::Draining,
                Gate::Closed => return Err(closed()),
                Gate::Draining | Gate::Paused => {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "a PTY handoff is already in progress",
                    ));
                }
            }
        }
        let deadline = Instant::now() + timeout;
        let result = self.park_reader(deadline).and_then(|()| self.drain(deadline));
        if result.is_err() {
            let _ = self.rollback_handoff();
        }
        result
    }

    fn park_reader(&self, deadline: Instant) -> io::Result<()> {
        let inner = self.inner();
        let mut state = inner.reader();
        if state.mode != Mode::Running {
            return Err(closed());
        }
        state.mode = Mode::Quiesced;
        // a reader waiting out a read pause parks now
        inner.reader_changed.notify_all();
        loop {
            if state.exited {
                return Err(closed());
            }
            if state.parked {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(timed_out("park its reader"));
            }
            inner.cancel_read(&state);
            state = inner
                .reader_changed
                .wait_timeout(state, WAIT_SLICE)
                .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
        }
    }

    fn drain(&self, deadline: Instant) -> io::Result<()> {
        let shared = self.shared();
        let mut outbox = shared.outbox();
        loop {
            if outbox.gate == Gate::Closed {
                return Err(closed());
            }
            if outbox.drained() {
                outbox.gate = Gate::Paused;
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(timed_out("write its queue"));
            }
            outbox = shared.wait_outbox(outbox, WAIT_SLICE);
        }
    }

    /// Hand the output a quiesced actor read but held back (a read that completed while it quiesced) to the read
    /// callback, staying quiesced, so it is in the state the handoff passes on rather than left behind in the actor:
    /// a rollback then has nothing held, and a release nothing pending. Nothing unless quiesced. After
    /// [`ActorHandle::begin_handoff`] returned the reader is parked, so no read is in progress and none starts: what
    /// this delivers is all the actor read.
    pub fn deliver_held(&self) {
        let inner = self.inner();
        let mut state = inner.reader();
        if state.mode != Mode::Quiesced || state.held.is_empty() {
            return;
        }
        let held = std::mem::take(&mut state.held);
        drop(state);
        self.shared().deliver(&held);
    }

    /// Duplicates of the handles the pseudoconsole is made of (its pipes' ends and its three console handles), for
    /// the process taking it over; only while quiesced.
    ///
    /// # Safety
    ///
    /// The console handles are read from behind the HPCON, whose layout is undocumented: the caller has checked that
    /// the `ConPTY` implementation this process runs on keeps them there (the session server's support gate).
    ///
    /// # Errors
    ///
    /// The actor is not quiesced or stopped, or a handle could not be duplicated.
    pub unsafe fn duplicate_for_handoff(&self) -> io::Result<ConPtyHandoff> {
        let inner = self.inner();
        if inner.reader().mode != Mode::Quiesced {
            return Err(io::Error::other(
                "the PTY actor must be quiesced before its handoff duplicate",
            ));
        }
        let input = OwnedHandle::from(inner.input.try_clone()?);
        let output = OwnedHandle::from(inner.output.try_clone()?);
        let conpty = lock(&inner.conpty);
        let conpty = conpty.as_ref().ok_or_else(closed)?;
        // SAFETY: the caller's contract: the console handles are where this implementation keeps them.
        let [signal, reference, process] = unsafe { conpty.console_handles() };
        Ok(ConPtyHandoff {
            input,
            output,
            console: [duplicate(signal)?, duplicate(reference)?, duplicate(process)?],
        })
    }

    /// End a quiesce: what the reader held back is delivered first, then it reads again, the outbox is written and
    /// input is taken (also how an actor started quiesced becomes the console's owner).
    ///
    /// # Errors
    ///
    /// The actor stopped or was released.
    pub fn rollback_handoff(&self) -> io::Result<()> {
        let inner = self.inner();
        loop {
            let mut state = inner.reader();
            if state.exited || matches!(state.mode, Mode::Released | Mode::Discarding | Mode::Stopped) {
                return Err(closed());
            }
            if state.held.is_empty() {
                // running again in the step that found nothing held, so no read still in progress (the reader may not
                // have parked) can complete into `held` after it was taken and stay there
                if state.mode == Mode::Quiesced {
                    state.mode = Mode::Running;
                    state.console = Console::Owned;
                }
                inner.reader_changed.notify_all();
                break;
            }
            let held = std::mem::take(&mut state.held);
            drop(state);
            // still quiesced while the held read goes first: a read completing meanwhile is held, taken next round
            self.shared().deliver(&held);
        }
        let mut outbox = self.shared().outbox();
        if outbox.gate != Gate::Closed {
            outbox.gate = Gate::Open;
        }
        drop(outbox);
        self.shared().outbox_changed.notify_all();
        Ok(())
    }

    /// Let go of the pseudoconsole once another process owns it: the actor stops ([`ExitReason::Released`]) without
    /// reading or writing again, what it queued is dropped, and the console is left open (never closed from here).
    /// Only after [`ActorHandle::begin_handoff`]. The output read meanwhile is in [`Released::pending_output`].
    ///
    /// # Errors
    ///
    /// The actor is not quiesced, or stopped.
    pub fn release_after_commit(&self) -> io::Result<Released> {
        let inner = self.inner();
        let mut state = inner.reader();
        if state.mode != Mode::Quiesced {
            return Err(io::Error::other("the PTY actor must be quiesced before its release"));
        }
        state.mode = Mode::Released;
        let pending_output = std::mem::take(&mut state.held);
        inner.reader_changed.notify_all();
        drop(state);
        self.shared().outbox().close();
        self.shared().outbox_changed.notify_all();
        if let Some(conpty) = lock(&inner.conpty).take() {
            // ClosePseudoConsole would end the console host the new owner now holds
            std::mem::forget(conpty);
        }
        Ok(Released { pending_output })
    }
}

fn duplicate(raw: RawHandle) -> io::Result<OwnedHandle> {
    // SAFETY: `raw` is one of the console handles, open as long as the pseudoconsole the caller holds locked.
    unsafe { BorrowedHandle::borrow_raw(raw) }.try_clone_to_owned()
}

pub(crate) fn spawn_actor(config: ActorConfig) -> io::Result<ActorHandle> {
    spawn_on(windows_build(), WAKE_DELAY, config)
}

/// [`spawn_actor`] on the console host of Windows `build`, with `wake_delay` in place of [`WAKE_DELAY`]; one past the
/// clock's range never wakes.
fn spawn_on(build: u32, wake_delay: Duration, config: ActorConfig) -> io::Result<ActorHandle> {
    let ActorConfig {
        name,
        master,
        initially_quiesced,
        input_limit,
        read_pause,
        on_read,
        on_exit,
    } = config;
    let Master {
        conpty,
        input,
        output,
        win32_input_mode,
    } = master;
    let size = conpty.get_size().map_or((0, 0), |size| (size.rows, size.cols));
    let shared = Arc::new(Shared::new(on_read, input_limit, initially_quiesced, read_pause));
    let inner = Arc::new(Inner {
        reader: Mutex::new(ReaderState {
            mode: if initially_quiesced {
                Mode::Quiesced
            } else {
                Mode::Running
            },
            console: if initially_quiesced {
                Console::Borrowed
            } else {
                Console::Owned
            },
            reading: false,
            parked: false,
            exited: false,
            held: Vec::new(),
        }),
        reader_changed: Condvar::new(),
        reader_thread: Mutex::new(None),
        conpty: Mutex::new(Some(conpty)),
        // the giver may owe a key-up for a resize no write followed; an extra one is inert
        resized: Mutex::new(Resized {
            size,
            pending: u8::from(win32_input_mode),
            at: Instant::now().checked_sub(RESIZE_SETTLE).unwrap_or_else(Instant::now),
        }),
        win32_input: AtomicBool::new(win32_input_mode),
        build,
        input,
        output,
    });
    let control = Control {
        inner: Arc::clone(&inner),
    };
    let writer = {
        let (writer_shared, writer_inner) = (Arc::clone(&shared), Arc::clone(&inner));
        std::thread::Builder::new()
            .name(format!("pty-write-{name}"))
            .spawn(move || write_loop(&writer_shared, &writer_inner, wake_delay))
    };
    if let Err(err) = writer {
        control.shutdown(&shared);
        return Err(err);
    }
    let reader = {
        let (reader_shared, reader_inner) = (Arc::clone(&shared), Arc::clone(&inner));
        std::thread::Builder::new()
            .name(format!("pty-read-{name}"))
            .spawn(move || run_reader(&reader_shared, &reader_inner, on_exit))
    };
    match reader {
        Ok(thread) => *lock(&inner.reader_thread) = Some(thread),
        Err(err) => {
            control.shutdown(&shared);
            return Err(err);
        }
    }
    Ok(ActorHandle::new(shared, control))
}

fn run_reader(shared: &Shared, inner: &Inner, on_exit: Option<ExitCallback>) {
    let reason = read_loop(shared, inner);
    let mut state = inner.reader();
    state.exited = true;
    state.reading = false;
    inner.reader_changed.notify_all();
    drop(state);
    shared.outbox().close();
    shared.outbox_changed.notify_all();
    tracing::debug!(?reason, "the PTY actor stops");
    if let Some(on_exit) = on_exit {
        on_exit(reason);
    }
}

/// Note in `inner` that the console host asked for win32-input-mode, once `watch` finds it in what was read.
fn watch_win32_input(inner: &Inner, watch: &mut Win32InputWatch, read: &[u8]) {
    if watch.see(read) {
        inner.win32_input.store(true, Ordering::Release);
    }
}

/// Read until the pipe ends or the actor is released; returns why it stopped.
fn read_loop(shared: &Shared, inner: &Inner) -> ExitReason {
    let mut buffer = vec![0_u8; READ_BUFFER];
    let mut watch = Win32InputWatch::default();
    loop {
        if let Some(reason) = wait_to_read(inner, &shared.read_pause) {
            return reason;
        }
        let result = (&inner.output).read(&mut buffer);
        let mut state = inner.reader();
        state.reading = false;
        match result {
            Ok(0) => return ended(state.mode),
            Ok(read) => match state.mode {
                Mode::Running => {
                    drop(state);
                    watch_win32_input(inner, &mut watch, &buffer[..read]);
                    shared.deliver(&buffer[..read]);
                }
                Mode::Quiesced | Mode::Released | Mode::Stopped => {
                    watch_win32_input(inner, &mut watch, &buffer[..read]);
                    state.held.extend_from_slice(&buffer[..read]);
                }
                Mode::Discarding => {}
            },
            Err(err) if os_error(&err) == Some(ERROR_OPERATION_ABORTED) => {}
            Err(err) if matches!(os_error(&err), Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA)) => {
                return ended(state.mode);
            }
            Err(err) => {
                tracing::debug!(%err, "reading the pseudoconsole failed; the PTY actor stops");
                return if matches!(state.mode, Mode::Discarding | Mode::Stopped) {
                    ExitReason::Shutdown
                } else {
                    ExitReason::Failed
                };
            }
        }
    }
}

/// Why the reader stopped when the pipe ended in `mode`.
fn ended(mode: Mode) -> ExitReason {
    match mode {
        Mode::Discarding | Mode::Stopped => ExitReason::Shutdown,
        Mode::Released => ExitReason::Released,
        Mode::Running | Mode::Quiesced => ExitReason::Eof,
    }
}

/// Park while quiesced, and wait while reads are paused; `Some` once released or stopped, else mark the reader as
/// reading and return. A shutdown (discarding) reads despite a pause, so the console's close never waits on its pipe.
fn wait_to_read(inner: &Inner, pause: &ReadPause) -> Option<ExitReason> {
    let mut state = inner.reader();
    loop {
        match state.mode {
            Mode::Running if pause.is_paused() => {
                state = inner
                    .reader_changed
                    .wait_timeout(state, IDLE_WAIT)
                    .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
            }
            Mode::Running | Mode::Discarding => {
                state.reading = true;
                return None;
            }
            Mode::Released => return Some(ExitReason::Released),
            Mode::Stopped => return Some(ExitReason::Shutdown),
            Mode::Quiesced => {
                state.parked = true;
                inner.reader_changed.notify_all();
                state = inner
                    .reader_changed
                    .wait_timeout(state, IDLE_WAIT)
                    .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
                state.parked = false;
            }
        }
    }
}

fn os_error(err: &io::Error) -> Option<u32> {
    err.raw_os_error().and_then(|code| u32::try_from(code).ok())
}

/// The next chunk for the writer, which holds it (`busy`) until written: what is queued, or a [`KEY_UP`] when nothing is
/// by `wake_at` and the console host reads it; `None` once the outbox closed.
fn next_chunk(shared: &Shared, inner: &Inner, wake_at: Option<Instant>) -> Option<Chunk> {
    let mut outbox = shared.outbox();
    loop {
        if outbox.gate == Gate::Closed {
            return None;
        }
        if outbox.writable()
            && let Some(chunk) = outbox.take_front()
        {
            outbox.busy = true;
            return Some(chunk);
        }
        let wait = match wake_at {
            Some(at) if outbox.gate == Gate::Open && inner.win32_input.load(Ordering::Acquire) => {
                at.saturating_duration_since(Instant::now())
            }
            _ => IDLE_WAIT,
        };
        if wait.is_zero() {
            outbox.busy = true;
            return Some(Chunk {
                bytes: KEY_UP.to_vec(),
                characters: false,
                reply: false,
            });
        }
        outbox = shared.wait_outbox(outbox, wait.min(IDLE_WAIT));
    }
}

/// Write the outbox into the console's input pipe, a chunk at a time, until it closes or a write fails; a chunk after a
/// resize leads with [`Inner::resize_lead`], and each chunk from the first lead or key record on goes through
/// [`free_held_keys`]. A chunk that does not end inside a sequence is followed by one [`KEY_UP`] when no other chunk comes
/// within `wake_delay`. Characters go as presses if the console host takes them.
fn write_loop(shared: &Shared, inner: &Inner, wake_delay: Duration) {
    let old_wake = std::env::var_os("PROBE_OLD_WAKE").is_some();
    let mut sent_record = false;
    let mut tail = Tail::Whole;
    let mut wake_at = None;
    while let Some(chunk) = next_chunk(shared, inner, wake_at) {
        let mut writer = &inner.input;
        let lead = inner.resize_lead();
        let presses = chunk.characters && inner.takes_presses();
        let record = inner.win32_input.load(Ordering::Acquire) && holds_key_record(&chunk.bytes);
        sent_record = sent_record || presses || record || !lead.is_empty();
        let bytes = if sent_record && !presses {
            free_held_keys(&chunk.bytes)
        } else {
            chunk.bytes
        };
        let result = writer
            .write_all(&lead)
            .and_then(|()| {
                if presses {
                    write_presses(writer, &String::from_utf8_lossy(&bytes))
                } else {
                    writer.write_all(&bytes)
                }
            })
            .and_then(|()| writer.flush());
        // each press is a whole sequence
        tail = if presses {
            Tail::Whole
        } else {
            tail.after(&lead).after(&bytes)
        };
        wake_at = Instant::now()
            .checked_add(wake_delay)
            .filter(|_| (sent_record || !old_wake) && tail == Tail::Whole && bytes != KEY_UP);
        shared.outbox().busy = false;
        shared.outbox_changed.notify_all();
        if let Err(err) = result {
            tracing::debug!(%err, "writing the pseudoconsole failed; the PTY takes no more input");
            shared.outbox().close();
            shared.outbox_changed.notify_all();
            return;
        }
    }
}

/// The actor over real pseudoconsoles with no child: over the console's own pipes, or over pipes of the test's in
/// their place (what the writer wrote is read from one, what the reader reads is written into the other, and a pipe
/// nobody reads holds the writer back), or over an output it cannot read.
#[cfg(test)]
mod tests {
    use std::io::{PipeReader, PipeWriter};
    use std::sync::mpsc::{self, Receiver};

    use portable_pty::PtySystem;
    use portable_pty::win::conpty::ConPtySystem;

    use super::*;
    use crate::WriteError;

    /// How long a test waits for the actor's threads (a CI runner can be slow to start a console host).
    const PATIENCE: Duration = Duration::from_secs(60);
    /// More than a pipe's buffer holds: a write of it blocks until the other end reads.
    const BIG: usize = 4 * 1024 * 1024;
    /// The press of a key as a program's pane sends it.
    const RECORD: &[u8] = b"\x1b[65;30;97;1;0;1_";
    /// What a stopped actor's calls fail with.
    const STOPPED: &str = "the PTY actor stopped";

    #[test]
    fn the_pipe_ending_names_the_reason_of_the_mode() {
        assert_eq!(ended(Mode::Running), ExitReason::Eof);
        assert_eq!(ended(Mode::Quiesced), ExitReason::Eof);
        assert_eq!(ended(Mode::Released), ExitReason::Released);
        assert_eq!(ended(Mode::Discarding), ExitReason::Shutdown);
        assert_eq!(ended(Mode::Stopped), ExitReason::Shutdown);
    }

    /// A pseudoconsole with no child.
    fn console() -> ConPtyMasterPty {
        let pair = ConPtySystem::default()
            .openpty(Size::cells(24, 80).pty())
            .expect("a pseudoconsole");
        drop(pair.slave);
        let master: Box<dyn MasterPty> = pair.master;
        let conpty = master
            .downcast::<ConPtyMasterPty>()
            .map_err(|_| "another kind of master");
        *conpty.expect("a ConPTY master")
    }

    /// A master over a pseudoconsole and its own pipes.
    fn console_master() -> Master {
        Master::new(Box::new(console())).expect("the console's pipes")
    }

    /// The test's ends of the pipes a [`piped_master`] holds in place of the console's.
    struct Pipes {
        /// What the actor's writer wrote.
        input: PipeReader,
        /// What the actor's reader reads.
        output: PipeWriter,
    }

    impl Pipes {
        /// Write `bytes` as the console's output.
        fn feed(&self, bytes: &[u8]) {
            (&self.output).write_all(bytes).expect("the output pipe takes it");
        }

        /// The next `len` bytes the actor wrote as the console's input.
        fn written(&self, len: usize) -> Vec<u8> {
            let mut input = self.input.try_clone().expect("a clone of the input pipe");
            let (sends, read) = mpsc::channel();
            std::thread::spawn(move || {
                let mut bytes = vec![0; len];
                let _ = sends.send(input.read_exact(&mut bytes).map(|()| bytes));
            });
            read.recv_timeout(PATIENCE)
                .expect("the input never came")
                .expect("the input pipe broke")
        }
    }

    /// A master over a pseudoconsole whose pipes are the test's (the console's own stay inside it, unused).
    fn piped_master() -> (Master, Pipes) {
        let (input, writer) = std::io::pipe().expect("an input pipe");
        let (reader, output) = std::io::pipe().expect("an output pipe");
        let master = Master {
            conpty: Box::new(console()),
            input: File::from(OwnedHandle::from(writer)),
            output: File::from(OwnedHandle::from(reader)),
            win32_input_mode: false,
        };
        (master, Pipes { input, output })
    }

    /// A master whose output is a file opened for writing only, so its every read fails, with the test's end of its
    /// input pipe.
    fn unreadable_master(dir: &tempfile::TempDir) -> (Master, PipeReader) {
        let (input, writer) = std::io::pipe().expect("an input pipe");
        let master = Master {
            conpty: Box::new(console()),
            input: File::from(OwnedHandle::from(writer)),
            output: File::create(dir.path().join("output")).expect("a write-only output"),
            win32_input_mode: false,
        };
        (master, input)
    }

    /// A started actor: what it delivered to its read callback, and why it stopped.
    struct Started {
        handle: ActorHandle,
        delivered: Receiver<Vec<u8>>,
        exit: Receiver<ExitReason>,
    }

    impl Started {
        /// What the actor delivered, in order, until `len` bytes came.
        fn received(&self, len: usize) -> Vec<u8> {
            let deadline = Instant::now() + PATIENCE;
            let mut got = Vec::new();
            while got.len() < len {
                let left = deadline.saturating_duration_since(Instant::now());
                let read = self.delivered.recv_timeout(left);
                got.extend(read.unwrap_or_else(|_| panic!("only {got:?} was delivered")));
            }
            got
        }

        fn stopped(&self) -> ExitReason {
            self.exit.recv_timeout(PATIENCE).expect("the actor never stopped")
        }
    }

    /// [`start_waking`] with no key-up after the last write, which would come between the writes of a slow test.
    fn start(master: Master, tune: impl FnOnce(&mut ActorConfig)) -> Started {
        start_on(windows_build(), Duration::MAX, master, tune)
    }

    /// Start an actor over `master` and the console host of Windows `build` that wakes the program `wake_delay` after
    /// the last write, its config changed by `tune`; its read callback answers the cursor query a pseudoconsole starts
    /// with.
    fn start_on(build: u32, wake_delay: Duration, master: Master, tune: impl FnOnce(&mut ActorConfig)) -> Started {
        let (reads, delivered) = mpsc::channel();
        let (exits, exit) = mpsc::channel();
        let on_read = Box::new(move |bytes: &[u8]| {
            let _ = reads.send(bytes.to_vec());
            if bytes.windows(4).any(|window| window == b"\x1b[6n") {
                vec![b"\x1b[1;1R".to_vec()]
            } else {
                Vec::new()
            }
        });
        let mut config = ActorConfig::new("test", master, on_read);
        config.on_exit = Some(Box::new(move |reason| {
            let _ = exits.send(reason);
        }));
        tune(&mut config);
        Started {
            handle: spawn_on(build, wake_delay, config).expect("an actor"),
            delivered,
            exit,
        }
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn assert_error<T>(result: io::Result<T>, kind: io::ErrorKind, message: &str) {
        match result {
            Ok(_) => panic!("succeeded where {message:?} was expected"),
            Err(err) => assert_eq!((err.kind(), err.to_string().as_str()), (kind, message)),
        }
    }

    /// Quiesce the actor as a handoff does while its reader is inside a read, but without cancelling that read: the
    /// race a handoff's quiesce can lose, its read completing before the cancel reaches it, made certain.
    fn quiesce_mid_read(handle: &ActorHandle) {
        let inner = handle.inner();
        // nothing is in the pipe, so the reader stays in its read until the test writes some
        wait_until("the reader reads", || inner.reader().reading);
        handle.shared().outbox().gate = Gate::Paused;
        inner.reader().mode = Mode::Quiesced;
    }

    /// Wait for the reader to hold `len` bytes it read while quiesced, and to park.
    fn wait_for_held(handle: &ActorHandle, len: usize) {
        wait_until("the read is held", || {
            let state = handle.inner().reader();
            state.parked && state.held.len() == len
        });
    }

    #[test]
    fn a_second_handoff_is_refused_while_one_is_in_progress() {
        let actor = start(console_master(), |_| {});
        actor
            .handle
            .begin_handoff(PATIENCE)
            .expect("the first handoff quiesces");
        assert_error(
            actor.handle.begin_handoff(PATIENCE),
            io::ErrorKind::WouldBlock,
            "a PTY handoff is already in progress",
        );
        actor.handle.rollback_handoff().expect("the first handoff rolls back");
        assert_eq!(actor.handle.write_input(b"x"), Ok(()), "running again");
    }

    #[test]
    fn an_actor_started_quiesced_takes_a_handoff_only_once_rolled_back() {
        let actor = start(console_master(), |config| config.initially_quiesced = true);
        assert_error(
            actor.handle.begin_handoff(PATIENCE),
            io::ErrorKind::WouldBlock,
            "a PTY handoff is already in progress",
        );
        actor
            .handle
            .rollback_handoff()
            .expect("the rollback makes it the owner");
        actor.handle.begin_handoff(PATIENCE).expect("the owner quiesces");
        actor.handle.rollback_handoff().expect("and rolls back");
    }

    #[test]
    fn a_stopped_actor_refuses_every_handoff_step() {
        let actor = start(console_master(), |_| {});
        actor.handle.shutdown();
        assert_eq!(actor.stopped(), ExitReason::Shutdown);
        assert_error(actor.handle.begin_handoff(PATIENCE), io::ErrorKind::BrokenPipe, STOPPED);
        assert_error(actor.handle.rollback_handoff(), io::ErrorKind::BrokenPipe, STOPPED);
        assert_error(
            actor.handle.release_after_commit(),
            io::ErrorKind::Other,
            "the PTY actor must be quiesced before its release",
        );
        assert_error(
            // SAFETY: refused before any console handle is read.
            unsafe { actor.handle.duplicate_for_handoff() },
            io::ErrorKind::Other,
            "the PTY actor must be quiesced before its handoff duplicate",
        );
        assert_eq!(actor.handle.write_input(b"x"), Err(WriteError::Closed));
    }

    #[test]
    fn a_closed_console_takes_no_resize() {
        let actor = start(console_master(), |_| {});
        actor.handle.child_exited();
        assert_eq!(actor.stopped(), ExitReason::Eof);
        assert_error(
            actor.handle.try_resize(Size::cells(30, 100)),
            io::ErrorKind::BrokenPipe,
            STOPPED,
        );
        // the same failure, only logged
        actor.handle.resize(Size::cells(30, 100));
    }

    /// A size beyond `i16` is refused with the requested dimensions, and the console keeps its last size.
    #[test]
    fn a_resize_the_console_refuses_is_reported() {
        let actor = start(console_master(), |_| {});
        for (rows, cols) in [(24, 32_768), (32_768, 80), (40_000, 40_000), (u16::MAX, u16::MAX)] {
            let err = actor
                .handle
                .try_resize(Size::cells(rows, cols))
                .expect_err("the console took a size past i16");
            assert_eq!(
                err.to_string(),
                format!("pseudoconsole size {cols}x{rows} exceeds the maximum 32767x32767")
            );
            let console = lock(&actor.handle.inner().conpty);
            let size = console.as_ref().expect("the console").get_size().expect("the size");
            assert_eq!((size.rows, size.cols), (24, 80));
        }
        actor
            .handle
            .try_resize(Size::cells(30, 100))
            .expect("a size the console takes");
    }

    #[test]
    fn handoff_steps_out_of_order_are_refused_and_leave_the_actor_running() {
        let (master, pipes) = piped_master();
        let actor = start(master, |_| {});
        assert_error(
            actor.handle.release_after_commit(),
            io::ErrorKind::Other,
            "the PTY actor must be quiesced before its release",
        );
        assert_error(
            // SAFETY: refused before any console handle is read.
            unsafe { actor.handle.duplicate_for_handoff() },
            io::ErrorKind::Other,
            "the PTY actor must be quiesced before its handoff duplicate",
        );
        // nothing is held while running
        actor.handle.deliver_held();
        pipes.feed(b"still read");
        assert_eq!(actor.received(10), b"still read");
        actor.handle.write_input(b"still written").expect("input is taken");
        assert_eq!(pipes.written(13), b"still written");
    }

    /// A deadline that passes before the reader parks fails the handoff, which rolls back: input is taken and output
    /// delivered again.
    #[test]
    fn a_reader_not_parked_in_time_fails_the_handoff_and_rolls_it_back() {
        let (master, pipes) = piped_master();
        let actor = start(master, |_| {});
        assert_error(
            actor.handle.begin_handoff(Duration::ZERO),
            io::ErrorKind::TimedOut,
            "timed out waiting for the PTY actor to park its reader",
        );
        actor.handle.write_input(b"in").expect("input is taken again");
        assert_eq!(pipes.written(2), b"in");
        pipes.feed(b"out");
        assert_eq!(actor.received(3), b"out");
    }

    /// Input the console does not read holds the writer back past the deadline: the handoff fails and rolls back, and
    /// what was queued is written in order with what comes after.
    #[test]
    fn a_queue_not_written_in_time_fails_the_handoff_and_rolls_it_back() {
        let (master, pipes) = piped_master();
        let actor = start(master, |config| config.input_limit = 2 * BIG);
        actor.handle.write_input(&vec![b'q'; BIG]).expect("the queue takes it");
        assert_error(
            actor.handle.begin_handoff(Duration::from_secs(1)),
            io::ErrorKind::TimedOut,
            "timed out waiting for the PTY actor to write its queue",
        );
        actor.handle.write_input(b"after").expect("input is taken again");
        let written = pipes.written(BIG + 5);
        assert!(
            written[..BIG].iter().all(|&byte| byte == b'q'),
            "the queue was not written whole"
        );
        assert_eq!(&written[BIG..], b"after");
    }

    /// The console's input pipe breaking under the writer while the queue drains fails the handoff: the actor takes
    /// no input any more, and what was queued is dropped.
    #[test]
    fn a_write_failing_while_the_queue_drains_fails_the_handoff() {
        let (master, Pipes { input, output }) = piped_master();
        let actor = start(master, |config| config.input_limit = 2 * BIG);
        actor.handle.write_input(&vec![b'q'; BIG]).expect("the queue takes it");
        // still queued behind the blocked write when it fails
        actor.handle.write_input(b"next").expect("the queue takes it");
        let handle = actor.handle.clone();
        let handoff = std::thread::spawn(move || handle.begin_handoff(PATIENCE));
        wait_until("the handoff refuses input", || {
            actor.handle.write_input(b"") == Err(WriteError::Closed)
        });
        drop(input);
        let result = handoff.join().expect("the handoff thread");
        assert_error(result, io::ErrorKind::BrokenPipe, STOPPED);
        assert_eq!(actor.handle.queued(), 0, "the queue was kept");
        assert_eq!(actor.handle.write_input(b"x"), Err(WriteError::Closed));
        drop(output);
    }

    /// A read that completes while the actor quiesces is held back, not delivered; `deliver_held` hands it on and the
    /// actor stays quiesced, with nothing left for its release.
    #[test]
    fn a_read_completed_while_quiescing_is_held_until_delivered() {
        let (master, pipes) = piped_master();
        let actor = start(master, |_| {});
        quiesce_mid_read(&actor.handle);
        pipes.feed(b"held back");
        wait_for_held(&actor.handle, 9);
        assert!(actor.delivered.try_recv().is_err(), "delivered while quiesced");
        actor.handle.deliver_held();
        assert_eq!(actor.received(9), b"held back");
        assert_eq!(
            actor.handle.write_input(b"x"),
            Err(WriteError::Closed),
            "still quiesced"
        );
        // Keep the original console owner for cleanup: a release otherwise forgets it for the next owner.
        let _console = lock(&actor.handle.inner().conpty).take().expect("the console");
        let released = actor.handle.release_after_commit().expect("the release");
        assert_eq!(released.pending_output, b"", "the delivered read is pending again");
        assert_eq!(actor.stopped(), ExitReason::Released);
    }

    #[test]
    fn a_rollback_delivers_the_held_read_before_it_reads_again() {
        let (master, pipes) = piped_master();
        let actor = start(master, |_| {});
        quiesce_mid_read(&actor.handle);
        pipes.feed(b"first");
        wait_for_held(&actor.handle, 5);
        actor.handle.rollback_handoff().expect("the rollback");
        pipes.feed(b"second");
        assert_eq!(actor.received(11), b"firstsecond");
        actor.handle.write_input(b"in").expect("input is taken again");
        assert_eq!(pipes.written(2), b"in");
    }

    #[test]
    fn a_release_hands_the_held_read_on() {
        let (master, pipes) = piped_master();
        let actor = start(master, |_| {});
        quiesce_mid_read(&actor.handle);
        pipes.feed(b"pending");
        wait_for_held(&actor.handle, 7);
        // Keep the original console owner for cleanup: a release otherwise forgets it for the next owner.
        let _console = lock(&actor.handle.inner().conpty).take().expect("the console");
        let released = actor.handle.release_after_commit().expect("the release");
        assert_eq!(released.pending_output, b"pending");
        assert_eq!(actor.stopped(), ExitReason::Released);
        assert!(actor.delivered.try_recv().is_err(), "the held read was delivered too");
    }

    #[test]
    fn a_failed_read_stops_the_actor_as_failed() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let (master, _input) = unreadable_master(&dir);
        let actor = start(master, |_| {});
        assert_eq!(actor.stopped(), ExitReason::Failed);
        assert_eq!(actor.handle.write_input(b"x"), Err(WriteError::Closed));
        assert_error(actor.handle.begin_handoff(PATIENCE), io::ErrorKind::BrokenPipe, STOPPED);
    }

    /// A shutdown reads despite a read pause, so the console's close never waits on its pipe; a read failing then is
    /// part of the shutdown, not a failure.
    #[test]
    fn a_read_failing_while_it_shuts_down_stops_the_actor_as_shut_down() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let (master, _input) = unreadable_master(&dir);
        let pause = ReadPause::new();
        pause.pause();
        let actor = start(master, |config| config.read_pause = pause.clone());
        assert!(
            actor.exit.recv_timeout(Duration::from_millis(300)).is_err(),
            "read while paused"
        );
        actor.handle.shutdown();
        assert_eq!(actor.stopped(), ExitReason::Shutdown);
    }

    #[test]
    fn the_watch_finds_the_win32_input_mode_request_split_across_reads() {
        let mut watch = Win32InputWatch::default();
        assert!(!watch.see(b"\x1b[?25l\x1b[?90"));
        assert!(watch.see(b"01h\x1b[?1004h"));
        assert!(watch.see(b"later output"));
        let mut other = Win32InputWatch::default();
        assert!(!other.see(b"\x1b[?9001l\x1b[?1001h"));
    }

    /// An actor over test pipes whose console host asked for win32-input-mode.
    fn win32_input_actor() -> (Started, Pipes) {
        waking_win32_input_actor(Duration::MAX)
    }

    /// [`win32_input_actor`] that wakes the program `wake_delay` after the last write.
    fn waking_win32_input_actor(wake_delay: Duration) -> (Started, Pipes) {
        win32_input_actor_on(windows_build(), wake_delay)
    }

    fn win32_input_actor_on(build: u32, wake_delay: Duration) -> (Started, Pipes) {
        let (master, pipes) = piped_master();
        let actor = start_on(build, wake_delay, master, |_| {});
        pipes.feed(WIN32_INPUT_MODE);
        actor.received(WIN32_INPUT_MODE.len());
        (actor, pipes)
    }

    #[test]
    fn the_first_write_after_a_resize_waits_for_it_to_settle_and_leads_with_a_key_up() {
        let (actor, pipes) = win32_input_actor();
        let resized = Instant::now();
        actor.handle.try_resize(Size::cells(30, 100)).expect("a resize");
        actor.handle.write_input(b"a").expect("queued");
        assert_eq!(pipes.written(KEY_UP.len() + 1), [KEY_UP, b"a"].concat());
        assert!(
            resized.elapsed() >= RESIZE_SETTLE,
            "written {:?} after the resize",
            resized.elapsed()
        );
        actor.handle.write_input(b"b").expect("queued");
        assert_eq!(pipes.written(1), b"b");
    }

    #[test]
    fn a_write_long_after_a_resize_leads_with_a_key_up() {
        let (actor, pipes) = win32_input_actor();
        actor.handle.try_resize(Size::cells(30, 100)).expect("a resize");
        std::thread::sleep(RESIZE_SETTLE * 2);
        actor.handle.write_input(b"a").expect("queued");
        assert_eq!(pipes.written(KEY_UP.len() + 1), [KEY_UP, b"a"].concat());
    }

    fn resized(pending: u8, at: Instant) -> Resized {
        Resized {
            size: (24, 80),
            pending,
            at,
        }
    }

    #[test]
    fn a_settled_resize_is_taken_with_no_wait() {
        let at = Instant::now();
        let now = at + RESIZE_SETTLE * 2;
        let mut settled = resized(1, at);
        assert_eq!(settled.take(now, now + RESIZE_SETTLE), Lead::Write(1));
        assert_eq!(settled.pending, 0);
    }

    #[test]
    fn a_settling_resize_is_waited_out_only_until_the_deadline() {
        let at = Instant::now();
        let now = at + RESIZE_SETTLE / 5;
        let mut settling = resized(2, at);
        assert_eq!(
            settling.take(now, now + RESIZE_SETTLE),
            Lead::Wait(RESIZE_SETTLE * 4 / 5)
        );
        assert_eq!(settling.take(at + RESIZE_SETTLE, now + RESIZE_SETTLE), Lead::Write(2));
        assert_eq!(settling.pending, 0);
        let mut past = resized(1, at);
        assert_eq!(past.take(now, now), Lead::Write(1));
        assert_eq!(past.pending, 1, "the next write leads with a key-up too");
    }

    #[test]
    fn a_resize_that_outlasts_the_deadline_leads_the_next_write_too() {
        let at = Instant::now();
        let now = at + RESIZE_SETTLE / 5;
        let deadline = now + RESIZE_SETTLE / 10;
        let mut late = resized(1, at);
        assert_eq!(late.take(now, deadline), Lead::Wait(RESIZE_SETTLE / 10));
        late.pending += 1;
        late.at = at + RESIZE_SETTLE / 4;
        assert_eq!(late.take(deadline, deadline), Lead::Write(2));
        assert_eq!(late.pending, 1);
    }

    /// Resize between 101 and 100 columns every few milliseconds while `resizing` holds, as a drag does, for no
    /// longer than `RESIZE_SETTLE * 20`; the end of the stream clears `resizing`.
    fn resize_while(handle: &ActorHandle, resizing: &AtomicBool) {
        let started = Instant::now();
        for cols in [101, 100].into_iter().cycle() {
            if !resizing.load(Ordering::Acquire) {
                return;
            }
            if started.elapsed() > RESIZE_SETTLE * 20 {
                resizing.store(false, Ordering::Release);
                return;
            }
            handle.try_resize(Size::cells(30, cols)).expect("a resize");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_write_during_a_stream_of_resizes_goes_out_before_the_stream_ends() {
        let (actor, pipes) = win32_input_actor();
        actor.handle.try_resize(Size::cells(30, 100)).expect("a resize");
        let resizing = Arc::new(AtomicBool::new(true));
        let resizer = {
            let (handle, resizing) = (actor.handle.clone(), Arc::clone(&resizing));
            std::thread::spawn(move || resize_while(&handle, &resizing))
        };
        actor.handle.write_input(b"a").expect("queued");
        let mut written = Vec::new();
        while written.last() != Some(&b'a') {
            written.extend(pipes.written(1));
        }
        let streaming = resizing.swap(false, Ordering::AcqRel);
        resizer.join().expect("the resizer");
        assert!(streaming, "the write waited for the resizes to stop");
        let keys = (written.len() - 1) / KEY_UP.len();
        assert!((1..=usize::from(MAX_KEY_UPS)).contains(&keys), "{written:?}");
        assert_eq!(written, [KEY_UP.repeat(keys).as_slice(), b"a"].concat());
    }

    /// The write wakes from its first wait before its deadline, while the second resize still settles, so it waits
    /// again. Only an `a` seen before the second resize settled proves the write went out while it settled.
    #[test]
    fn a_resize_while_a_write_waits_leads_the_next_write_too() {
        let (actor, pipes) = win32_input_actor();
        let first = Instant::now();
        actor.handle.try_resize(Size::cells(30, 100)).expect("a resize");
        std::thread::sleep(RESIZE_SETTLE / 5);
        actor.handle.write_input(b"a").expect("queued");
        std::thread::sleep((first + RESIZE_SETTLE / 2).saturating_duration_since(Instant::now()));
        let second = Instant::now();
        actor.handle.try_resize(Size::cells(30, 101)).expect("a resize");
        let mut written = Vec::new();
        while written.last() != Some(&b'a') {
            written.extend(pipes.written(1));
        }
        let settling = second.elapsed() < RESIZE_SETTLE;
        assert!(written.starts_with(KEY_UP), "{written:?}");
        actor.handle.write_input(b"b").expect("queued");
        if settling {
            assert_eq!(pipes.written(KEY_UP.len() + 1), [KEY_UP, b"b"].concat());
        } else {
            let lead = pipes.written(1);
            let written = if lead == b"b" {
                lead
            } else {
                [lead, pipes.written(KEY_UP.len())].concat()
            };
            assert!(written == b"b" || written == [KEY_UP, b"b"].concat(), "{written:?}");
        }
    }

    #[test]
    fn a_handed_over_console_leads_its_first_write_and_one_after_a_resize_with_a_key_up() {
        let (mut master, pipes) = piped_master();
        master.win32_input_mode = true;
        let actor = start(master, |_| {});
        assert!(actor.handle.win32_input_mode());
        actor.handle.write_input(b"a").expect("queued");
        assert_eq!(pipes.written(KEY_UP.len() + 1), [KEY_UP, b"a"].concat());
        actor.handle.try_resize(Size::cells(30, 100)).expect("a resize");
        actor.handle.write_input(b"b").expect("queued");
        assert_eq!(pipes.written(KEY_UP.len() + 1), [KEY_UP, b"b"].concat());
    }

    #[test]
    fn the_request_read_while_quiesced_counts_for_the_resizes_after() {
        let (master, pipes) = piped_master();
        let actor = start(master, |_| {});
        quiesce_mid_read(&actor.handle);
        pipes.feed(WIN32_INPUT_MODE);
        wait_for_held(&actor.handle, WIN32_INPUT_MODE.len());
        actor.handle.rollback_handoff().expect("the rollback");
        assert_eq!(actor.received(WIN32_INPUT_MODE.len()), WIN32_INPUT_MODE);
        assert!(actor.handle.win32_input_mode());
        actor.handle.try_resize(Size::cells(30, 100)).expect("a resize");
        actor.handle.write_input(b"a").expect("queued");
        assert_eq!(pipes.written(KEY_UP.len() + 1), [KEY_UP, b"a"].concat());
    }

    #[test]
    fn many_resizes_lead_one_write_with_a_bounded_count_of_key_ups() {
        let (actor, pipes) = win32_input_actor();
        for cols in 90..100 {
            actor.handle.try_resize(Size::cells(30, cols)).expect("a resize");
        }
        actor.handle.write_input(b"a").expect("queued");
        let lead = KEY_UP.repeat(usize::from(MAX_KEY_UPS));
        assert_eq!(pipes.written(lead.len() + 1), [lead.as_slice(), b"a"].concat());
    }

    #[test]
    fn a_resize_to_the_same_size_leads_with_nothing() {
        let (actor, pipes) = win32_input_actor();
        actor.handle.try_resize(Size::cells(24, 80)).expect("a resize");
        actor.handle.write_input(b"a").expect("queued");
        assert_eq!(pipes.written(1), b"a");
    }

    #[test]
    fn a_console_host_without_win32_input_mode_gets_no_key_up() {
        let (master, pipes) = piped_master();
        let actor = start(master, |_| {});
        actor.handle.try_resize(Size::cells(30, 100)).expect("a resize");
        actor.handle.write_input(b"a").expect("queued");
        assert_eq!(pipes.written(1), b"a");
    }

    #[test]
    fn an_esc_goes_bare_until_a_resize_and_as_a_win32_key_ever_after() {
        let (actor, pipes) = win32_input_actor();
        actor.handle.write_input(b"\x1b").expect("queued");
        assert_eq!(pipes.written(1), b"\x1b");
        actor.handle.try_resize(Size::cells(30, 100)).expect("a resize");
        for lead in [KEY_UP, b"", b""] {
            actor.handle.write_input(b"\x1b").expect("queued");
            assert_eq!(pipes.written(lead.len() + ESC_KEY.len()), [lead, ESC_KEY].concat());
        }
    }

    #[test]
    fn an_esc_goes_as_a_win32_key_after_the_first_key_record() {
        let (actor, pipes) = win32_input_actor();
        for (chunk, written) in [
            (&b"\x1b[A\x1b"[..], &b"\x1b[A\x1b"[..]),
            (RECORD, RECORD),
            (b"\x1b", ESC_KEY),
            (b"\x1b\x1b", &ESC_KEY.repeat(2)),
        ] {
            actor.handle.write_input(chunk).expect("queued");
            assert_eq!(pipes.written(written.len()), written, "{chunk:?}");
        }
    }

    #[test]
    fn characters_go_as_presses_and_an_esc_after_them_as_a_win32_key() {
        let (actor, pipes) = win32_input_actor_on(PRESSES_BUILD, Duration::MAX);
        assert!(actor.handle.takes_presses());
        actor.handle.write_characters("\u{FDE0}\u{E001}").expect("queued");
        actor.handle.write_input(b"\x1b").expect("queued");
        let written = [b"\x1b[;;64992;1_\x1b[;;57345;1_", ESC_KEY].concat();
        assert_eq!(pipes.written(written.len()), written);
    }

    #[test]
    fn characters_stay_plain_for_a_console_host_that_would_not_keep_them_in_a_press() {
        let never = Duration::MAX;
        let (master, pipes) = piped_master();
        let silent = (start_on(PRESSES_BUILD, never, master, |_| {}), pipes);
        for (actor, pipes) in [
            silent,
            win32_input_actor_on(22631, never),
            win32_input_actor_on(0, never),
        ] {
            assert!(!actor.handle.takes_presses());
            actor.handle.write_characters("\u{FDE0}\u{E001}").expect("queued");
            assert_eq!(pipes.written(6), "\u{FDE0}\u{E001}".as_bytes());
        }
    }

    #[test]
    fn one_key_up_follows_the_last_write() {
        let (actor, pipes) = waking_win32_input_actor(WAKE_DELAY);
        for chunk in [&b"line\r"[..], RECORD, b"a"] {
            let queued = Instant::now();
            actor.handle.write_input(chunk).expect("queued");
            assert_eq!(pipes.written(chunk.len() + KEY_UP.len()), [chunk, KEY_UP].concat());
            assert!(queued.elapsed() >= WAKE_DELAY, "the key-up came too early");
        }
        std::thread::sleep(WAKE_DELAY * 4);
        actor.handle.write_input(b"b").expect("queued");
        assert_eq!(pipes.written(1), b"b", "a key-up followed a key-up");
    }

    #[test]
    fn no_key_up_comes_between_writes_in_a_row() {
        let (actor, pipes) = waking_win32_input_actor(Duration::ZERO);
        // the pause puts all of them in the queue before the first one goes out
        actor.handle.begin_handoff(PATIENCE).expect("a handoff");
        for chunk in [RECORD, b"a", b"b"] {
            actor.handle.write_reply(chunk);
        }
        actor.handle.rollback_handoff().expect("the rollback");
        let written = [RECORD, b"ab", KEY_UP].concat();
        assert_eq!(pipes.written(written.len()), written);
    }

    #[test]
    fn the_key_up_of_an_early_write_waits_until_the_console_host_reads_it() {
        let (master, pipes) = piped_master();
        let actor = start_on(windows_build(), Duration::ZERO, master, |_| {});
        actor.handle.write_input(b"a").expect("queued");
        assert_eq!(pipes.written(1), b"a");
        let key_up = std::thread::scope(|scope| {
            let next = scope.spawn(|| pipes.written(KEY_UP.len()));
            std::thread::sleep(WAKE_DELAY * 4);
            assert!(!next.is_finished(), "a key-up came before the request");
            pipes.feed(WIN32_INPUT_MODE);
            next.join().expect("the reader")
        });
        assert_eq!(key_up, KEY_UP);
    }

    #[test]
    fn an_esc_after_the_key_up_of_plain_text_goes_as_a_win32_key() {
        let (actor, pipes) = waking_win32_input_actor(WAKE_DELAY);
        actor.handle.write_input(b"a").expect("queued");
        assert_eq!(pipes.written(1 + KEY_UP.len()), [b"a", KEY_UP].concat());
        actor.handle.write_input(b"\x1b").expect("queued");
        assert_eq!(pipes.written(ESC_KEY.len()), ESC_KEY);
    }

    #[test]
    fn no_key_up_follows_a_bare_esc() {
        let (actor, pipes) = waking_win32_input_actor(WAKE_DELAY);
        actor.handle.write_input(b"\x1b").expect("queued");
        std::thread::sleep(WAKE_DELAY * 4);
        actor.handle.write_input(b"a").expect("queued");
        assert_eq!(pipes.written(2), b"\x1ba");
    }

    #[test]
    fn no_key_up_cuts_a_sequence_that_comes_in_three_writes() {
        let (actor, pipes) = waking_win32_input_actor(WAKE_DELAY);
        for part in [&[RECORD, b"\x1b[2"].concat()[..], b"0", b"1~"] {
            actor.handle.write_input(part).expect("queued");
            std::thread::sleep(WAKE_DELAY * 4);
        }
        let written = [RECORD, b"\x1b[201~", KEY_UP].concat();
        assert_eq!(pipes.written(written.len()), written);
    }

    #[test]
    fn a_tail_is_whole_only_after_a_whole_sequence_or_character() {
        for unit in [
            &b"a"[..],
            RECORD,
            b"\x1ba",
            b"\x1b\r",
            b"\x1bOP",
            b"\x1b[201~",
            b"\x1b[<0;10;10M",
            b"\x1b[?62;22c",
            b"\x1b]0;a\x07",
            b"\x1bP1$r0m\x1b\\",
            b"\x1b_e30=\x1b\\",
            b"\x1b[5\x18",
            "é".as_bytes(),
            "你".as_bytes(),
            "😀".as_bytes(),
        ] {
            assert_eq!(Tail::Whole.after(unit), Tail::Whole, "{unit:?}");
            for cut in 1..unit.len() {
                assert_ne!(Tail::Whole.after(&unit[..cut]), Tail::Whole, "{unit:?} cut at {cut}");
            }
        }
    }

    #[test]
    fn a_quiesced_actor_sends_its_key_up_only_once_rolled_back() {
        let (actor, pipes) = waking_win32_input_actor(Duration::ZERO);
        let input = [&vec![b'q'; BIG], RECORD].concat();
        actor.handle.write_input(&input).expect("queued");
        std::thread::scope(|scope| {
            // the write blocks until the test reads it, so the handoff starts before the key-up is due
            let handoff = scope.spawn(|| actor.handle.begin_handoff(PATIENCE));
            wait_until("the handoff refuses input", || {
                actor.handle.write_input(b"") == Err(WriteError::Closed)
            });
            assert!(pipes.written(input.len()) == input, "the queue was not written whole");
            handoff.join().expect("the handoff thread").expect("a handoff");
            let key_up = scope.spawn(|| pipes.written(KEY_UP.len()));
            // the writer can wait since before the pause: make it look again
            actor.handle.wake();
            std::thread::sleep(WAKE_DELAY * 4);
            assert!(!key_up.is_finished(), "a quiesced actor wrote");
            actor.handle.rollback_handoff().expect("the rollback");
            assert_eq!(key_up.join().expect("the reader"), KEY_UP);
        });
    }

    #[test]
    fn a_key_record_is_found_anywhere_in_a_chunk() {
        for chunk in [&b"\x1b[65;30;97;1;0;1_"[..], b"a\x1b[A\x1b[0;0;0;0;0;1_b"] {
            assert!(holds_key_record(chunk), "{chunk:?}");
        }
        for chunk in [
            &b""[..],
            b"\x1b[",
            b"\x1b[65;30",
            b"\x1b[?1;2_",
            b"\x1b_e30=\x1b\\",
            b"65;30;97;1;0;1_",
        ] {
            assert!(!holds_key_record(chunk), "{chunk:?}");
        }
    }

    #[test]
    fn an_esc_goes_as_a_win32_key_to_a_handed_over_console() {
        let (mut master, pipes) = piped_master();
        master.win32_input_mode = true;
        let actor = start(master, |_| {});
        actor.handle.write_input(b"\x1b").expect("queued");
        assert_eq!(pipes.written(KEY_UP.len() + ESC_KEY.len()), [KEY_UP, ESC_KEY].concat());
    }

    #[test]
    fn a_console_host_without_win32_input_mode_gets_the_bare_esc() {
        let (master, pipes) = piped_master();
        let actor = start(master, |_| {});
        actor.handle.try_resize(Size::cells(30, 100)).expect("a resize");
        actor.handle.write_input(b"\x1b").expect("queued");
        actor.handle.write_input(b"\x1b[").expect("queued");
        assert_eq!(pipes.written(3), b"\x1b\x1b[");
        actor.handle.write_input(b"\x1b[1;1;1;1;0;1_").expect("queued");
        actor.handle.write_input(b"\x1b").expect("queued");
        assert_eq!(pipes.written(15), b"\x1b[1;1;1;1;0;1_\x1b");
    }

    #[test]
    fn only_the_keys_a_console_host_holds_at_the_end_of_a_write_go_as_win32_keys() {
        let alt_bracket = &b"\x1b[219;26;91;1;2;1_\x1b[219;26;91;0;2;1_"[..];
        let alt_backspace = &b"\x1b[8;14;8;1;2;1_\x1b[8;14;8;0;2;1_"[..];
        let alt_close = &b"\x1b[221;27;93;1;2;1_\x1b[221;27;93;0;2;1_"[..];
        for (chunk, written) in [
            (&b"text\x1b"[..], &[b"text", ESC_KEY][..]),
            (b"\x1b\x1b\x1b", &[ESC_KEY; 3]),
            (b"\x1b[", &[alt_bracket]),
            (b"\x1b]", &[alt_close]),
            (b"\x1bO", &[b"\x1b[79;24;79;1;18;1_\x1b[79;24;79;0;18;1_"]),
            (b"\x1bP", &[b"\x1b[80;25;80;1;18;1_\x1b[80;25;80;0;18;1_"]),
            (b"\x1bX", &[b"\x1b[88;45;88;1;18;1_\x1b[88;45;88;0;18;1_"]),
            (b"\x1b^", &[b"\x1b[54;7;94;1;18;1_\x1b[54;7;94;0;18;1_"]),
            (b"\x1b_", &[b"\x1b[189;12;95;1;18;1_\x1b[189;12;95;0;18;1_"]),
            (b"\x1b\x7f", &[alt_backspace]),
            (b"a\x1b[\x1b\x7f", &[b"a", alt_bracket, alt_backspace]),
            (b"\x1b\x7f\x7f\x1b", &[alt_backspace, b"\x7f", ESC_KEY]),
            (b"\x1b[\r\x1b\x7f\r", &[alt_bracket, b"\r", alt_backspace, b"\r"]),
            (b"\x1b]\x07\x1b[\x18", &[alt_close, b"\x07", alt_bracket, b"\x18"]),
            (b"\x1b\x1b\r", &[ESC_KEY, b"\x1b\r"]),
            (b"\x1b[\x1b\r\x1b", &[alt_bracket, b"\x1b\r", ESC_KEY]),
            (b"\x1b^ifoo\x1b", &[b"\x1b^ifoo", ESC_KEY]),
        ] {
            assert_eq!(free_held_keys(chunk), written.concat(), "{chunk:?}");
        }
        for chunk in [
            &b""[..],
            b"a\x7f",
            b"\x1ba\x7f",
            b"\x1b\r",
            b"\x1b[A\r",
            b"\x1bOP",
            b"\x1b[200~x\x1b[201~",
            b"\x1b_e30=\x1b\\",
        ] {
            assert_eq!(free_held_keys(chunk), chunk, "{chunk:?}");
        }
    }
}
