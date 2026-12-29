//! `ngterm-session attach` as a terminal client: the terminal it runs in (the outer terminal) in raw mode while it is
//! attached, its size and size changes, its input, and what passes between the session and it.
//!
//! - [`Tty`]: standard input and output; when both are a terminal, raw mode (Unix: termios' raw mode; Windows: console
//!   VT input, as herdr's `client/input/windows_vti.rs` reads it, with `ENABLE_WINDOW_INPUT` for size changes, and VT
//!   processing of the output in UTF-8), restored when it is dropped; the grid and, where the terminal reports them,
//!   its pixels; a reader thread for the input and a watcher for size changes (Unix: `SIGWINCH`; Windows: the
//!   console's window-size events), which report to the attach loop ([`TtyEvent`]).
//! - [`filter`]: the session's output with the queries the server answers taken out.
//! - [`input`]: the outer terminal's input split into the user's input, its answers, and the detach key.
//! - [`owner`]: the client's own sequences (role titles, its probe, fences) and its part as the session's reply owner.
//! - [`output`]: what is written to the outer terminal, by a thread of its own.
//!
//! How the client leaves the outer terminal (upstream zmx patches 0007 and 0012 at v0.45.0): the terminal has until the
//! close deadline, less [`RESET_SHARE`], to take the output. The close deadline is [`CLOSE_BUDGET`] after the session's
//! exit, or after the leave when the client detached or lost its connection. When the terminal took the output, raw
//! mode is restored with `TCSAFLUSH` and the reset written. What it did not take by then is flushed (`TCSAFLUSH`, and
//! on macOS the exit's close of the tty, would wait for it), raw mode restored at once, and the reset given the rest.
//! On Linux a flush does not wake a write that waits for space, but the change of the mode does. After it, a flush is
//! done again until the write in flight is complete: on macOS one flush frees less space than one write, so a write
//! that stays in flight would fill the terminal again, and stop the reset and each later write of the process. A
//! process that got no processor time can come to the flush after the deadline, so on Unix a least number of flushes
//! (`DISCARD_FLUSHES`) goes past it. A termination signal (`SIGHUP`, `SIGINT`, `SIGTERM`; Unix) flushes, restores at
//! once and gives the reset [`INTERRUPT_BUDGET`], then ends the process by the signal: whoever sent it may have stopped
//! reading the terminal. On Windows the console has no output queue to look at or flush: the deadlines bound the
//! writes, the console's output keeps processing VT sequences until the reset is written or the close deadline passes,
//! and a console's close ends the process itself.
//!
//! herdr: `src/client/terminal_setup.rs` (raw mode, the Windows console's VT input and its restore),
//! `src/client/input/windows_vti.rs` (`console_input_handle`, `windows_console_input_items`: console input records
//! read with `ReadConsoleInputW`) and `src/platform/mod.rs` (`watch_terminal_resize_signal`) at `HERDR_REV`
//! (`build/pins.env`), licensed under the Apache License 2.0, modified: the key records' characters are taken as the
//! VT bytes the console encodes (herdr maps them to its own key events), a window-size record is a size change, and
//! `SIGWINCH` wakes a watcher thread instead of setting a flag a render loop polls.

use std::io;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use crate::protocol::GridSize;

pub mod clipboard;
pub mod filter;
pub mod input;
pub mod output;
pub mod owner;

pub use output::{Output, TtyEvents};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as sys;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

/// The grid taken when the outer terminal reports none (zmx's `getTerminalSize` default is 120x24; ngterm's panes
/// start at 80x24).
pub const DEFAULT_GRID: GridSize = GridSize { cols: 80, rows: 24 };

/// How long after the session's exit the client writes its output and leaves the terminal.
pub const CLOSE_BUDGET: Duration = Duration::from_secs(2);

/// The end of [`CLOSE_BUDGET`] kept for the reset.
pub const RESET_SHARE: Duration = Duration::from_millis(200);

/// How long a client ended by a signal gives its reset.
pub const INTERRUPT_BUDGET: Duration = Duration::from_millis(100);

/// How often a flush of the output the terminal did not take is done again.
const DISCARD_POLL: Duration = Duration::from_millis(5);

/// What the outer terminal's threads report.
#[derive(Debug, PartialEq, Eq)]
pub enum TtyEvent {
    /// Bytes read from it.
    Input(Vec<u8>),
    /// Its input ended (or failed).
    InputEnd,
    /// Its size may have changed.
    Resize,
}

/// The outer terminal's size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TtySize {
    pub grid: GridSize,
    /// The window's pixels, width and height, when the terminal reports them.
    pub pixels: Option<(u32, u32)>,
}

/// Standard input and output, in raw mode while this lives when both are a terminal, until [`Tty::leave`].
#[derive(Debug)]
pub struct Tty {
    raw: Option<sys::RawMode>,
    output: Output,
    /// See [`Tty::read_key_records`].
    key_records: bool,
}

impl Tty {
    /// Standard input and output; raw mode when both are a terminal and it could be set.
    #[must_use]
    pub fn open() -> Self {
        let raw = if sys::is_terminal() {
            sys::RawMode::enter()
                .map_err(|error| tracing::warn!(%error, "the terminal could not be put in raw mode"))
                .ok()
        } else {
            None
        };
        Self {
            raw,
            output: Output::new(sys::write_out),
            key_records: false,
        }
    }

    /// Whether the input holds a viewer's key records, whose noncharacters a Windows console gives in a form of their
    /// own. Set before the threads start.
    pub fn read_key_records(&mut self, on: bool) {
        self.key_records = on;
    }

    /// What is written to the terminal.
    #[must_use]
    pub fn output(&self) -> &Output {
        &self.output
    }

    /// Whether the client runs in a terminal it put in raw mode.
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        self.raw.is_some()
    }

    /// The outer terminal's size; [`DEFAULT_GRID`] when it reports none.
    #[must_use]
    pub fn size(&self) -> TtySize {
        sys::size()
            .filter(|size| size.grid.cols > 0 && size.grid.rows > 0)
            .unwrap_or(TtySize {
                grid: DEFAULT_GRID,
                pixels: None,
            })
    }

    /// Starts the writer of the output, the reader of the input and the watcher of size changes, which report to
    /// `events` until the process ends.
    ///
    /// # Errors
    ///
    /// A thread or the signal watch could not be started.
    pub(crate) fn start_threads<E: From<TtyEvent> + Send + 'static>(&self, events: &Sender<E>) -> io::Result<()> {
        self.output.start()?;
        sys::start_threads(self.raw.as_ref(), self.key_records, events)
    }

    /// Starts the writer of the output, the reader of the input and the watcher of size changes, with the outer
    /// terminal's events ahead of the output ([`Output::ahead`]): `wake` is told of each.
    ///
    /// # Errors
    ///
    /// A thread or the signal watch could not be started.
    pub fn start_events(&self, wake: impl Fn() -> bool + Send + 'static) -> io::Result<TtyEvents> {
        let (sender, events) = mpsc::channel();
        let ahead = self.output.ahead(events, wake)?;
        self.start_threads(&sender)?;
        Ok(ahead)
    }

    /// From now on a termination signal leaves the terminal with `reset` before it ends the process (module docs);
    /// nothing when the client is not in a terminal, or on Windows.
    ///
    /// # Errors
    ///
    /// The signal watch could not be started.
    pub fn leave_on_signal(&self, reset: &'static [u8]) -> io::Result<()> {
        #[cfg(unix)]
        if let Some(raw) = &self.raw {
            return sys::leave_on_signal(raw, &self.output, reset);
        }
        // a console's close ends the process by itself: there is no signal to leave the terminal for
        #[cfg(windows)]
        let _ = reset;
        Ok(())
    }

    /// Leaves the terminal with `reset` (module docs): `end` is the close deadline once the session ended, `None` after
    /// a detach or a lost connection, which leaves by [`CLOSE_BUDGET`] from now. Not in a terminal, the output is only
    /// given until `end`.
    pub fn leave(mut self, end: Option<Instant>, reset: &[u8]) {
        let Some(raw) = self.raw.take() else {
            let _ = self.output.drained_by(end);
            return;
        };
        let deadline = end.unwrap_or_else(|| Instant::now() + CLOSE_BUDGET);
        self.output.end_by(deadline);
        let _reset_mode = if self.taken_by(deadline.checked_sub(RESET_SHARE).unwrap_or(deadline)) {
            raw.restore(true)
        } else {
            cut_and_restore(&self.output, deadline, || raw.restore(false))
        };
        self.output.write_last(reset);
        if !self.taken_by(deadline) {
            discard_by(&self.output, deadline, sys::DISCARD_FLUSHES, sys::flush_output);
        }
    }

    /// Whether the output was written, and the terminal took it, by `deadline`.
    fn taken_by(&self, deadline: Instant) -> bool {
        self.output.drained_by(Some(deadline)) && sys::taken_by(deadline)
    }
}

/// Drops the output the terminal did not take, with the mode restored by `restore` between the first flush and the rest.
fn cut_and_restore<R>(output: &Output, deadline: Instant, restore: impl FnOnce() -> R) -> R {
    output.cut();
    // on Linux only the mode change wakes a write that waits, and a terminal still full puts it back to sleep
    sys::flush_output();
    let restored = restore();
    discard_by(output, deadline, sys::DISCARD_FLUSHES, sys::flush_output);
    restored
}

/// Flushes what the terminal did not take with `flush` until the writer has no write in flight, or `deadline` passed and
/// `least` flushes did not complete it, then flushes once more (module docs); whether the writer was done.
fn discard_by(output: &Output, deadline: Instant, least: usize, flush: impl Fn()) -> bool {
    let mut flushes = 0;
    loop {
        flush();
        flushes += 1;
        let drained = output.drained_by(Some(Instant::now() + DISCARD_POLL));
        if drained || (flushes >= least && Instant::now() >= deadline) {
            flush();
            return drained;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;

    use super::*;

    /// The space of a terminal that does not read, as macOS's pty has it: less than one write of the writer.
    const ROOM: usize = 1024;

    /// An output whose sink is a terminal that does not read: each write takes [`ROOM`] bytes per flush and waits for
    /// the next flush; the bytes it took, and the flush that frees its space.
    fn unread() -> (Output, Arc<Mutex<Vec<u8>>>, impl Fn()) {
        let (free, room) = mpsc::channel::<()>();
        let taken = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&taken);
        let output = Output::new(move |bytes| {
            for part in bytes.chunks(ROOM) {
                room.recv().map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
                record.lock().unwrap().extend_from_slice(part);
            }
            Ok(())
        });
        output.start().unwrap();
        (output, taken, move || {
            let _ = free.send(());
        })
    }

    #[test]
    fn a_discard_flushes_until_a_write_longer_than_the_terminal_space_is_done() {
        let (output, taken, flush) = unread();
        output.write(&vec![b'x'; 8 * ROOM]).unwrap();
        let start = Instant::now();
        while taken.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(5) {
            flush();
            thread::sleep(Duration::from_millis(5));
        }
        output.cut();
        // the deadline is past, as after a stall of the process
        assert!(discard_by(&output, Instant::now(), 200, &flush));
        output.write_last(b"reset");
        flush();
        assert!(output.drained_by(Some(Instant::now() + Duration::from_secs(5))));
        assert!(
            taken.lock().unwrap().ends_with(b"reset"),
            "the reset stayed behind the write in flight"
        );
    }

    #[test]
    fn a_discard_ends_by_its_deadline_when_the_write_stays_in_flight() {
        let (output, _taken, _flush) = unread();
        output.write(b"never taken").unwrap();
        let flushes = AtomicUsize::new(0);
        let deadline = Instant::now() + Duration::from_millis(50);
        assert!(!discard_by(&output, deadline, 0, || {
            flushes.fetch_add(1, Ordering::Relaxed);
        }));
        assert!(Instant::now() < deadline + Duration::from_secs(2));
        assert!(flushes.load(Ordering::Relaxed) >= 2);
    }

    #[test]
    fn a_discard_past_its_deadline_ends_after_its_least_flushes_when_the_write_stays_in_flight() {
        let (output, _taken, _flush) = unread();
        output.write(b"never taken").unwrap();
        let (done, ended) = mpsc::channel();
        let discarding = output.clone();
        thread::spawn(move || {
            let flushes = AtomicUsize::new(0);
            let drained = discard_by(&discarding, Instant::now(), 5, || {
                flushes.fetch_add(1, Ordering::Relaxed);
            });
            let _ = done.send((drained, flushes.into_inner()));
        });
        let (drained, flushes) = ended.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(!drained);
        assert!(flushes >= 5, "{flushes}");
    }
}
