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
//! How the client leaves the outer terminal (upstream zmx patches 0007 and 0012 at v0.45.0): after a detach, or a
//! connection lost, the reset is written and raw mode restored with `TCSAFLUSH`, as before. After the session's end
//! the terminal has until [`CLOSE_BUDGET`] after the exit, less [`RESET_SHARE`], to take the output; what it did not
//! take by then is flushed (`TCSAFLUSH`, and on macOS the exit's close of the tty, would wait for it), raw mode restored
//! at once, and the reset given the rest. A termination signal (`SIGHUP`, `SIGINT`, `SIGTERM`; Unix) flushes, restores
//! at once and gives the reset [`INTERRUPT_BUDGET`], then ends the process by the signal: whoever sent it may have
//! stopped reading the terminal. On Windows the console has no output queue to look at or flush: the deadlines bound
//! the writes, the console's output keeps processing VT sequences until the reset is written or the close deadline
//! passes, and a console's close ends the process itself.
//!
//! herdr: `src/client/terminal_setup.rs` (raw mode, the Windows console's VT input and its restore),
//! `src/client/input/windows_vti.rs` (`console_input_handle`, `windows_console_input_items`: console input records
//! read with `ReadConsoleInputW`) and `src/platform/mod.rs` (`watch_terminal_resize_signal`) at `HERDR_REV`
//! (`build/pins.env`), licensed under the Apache License 2.0, modified: the key records' characters are taken as the
//! VT bytes the console encodes (herdr maps them to its own key events), a window-size record is a size change, and
//! `SIGWINCH` wakes a watcher thread instead of setting a flag a render loop polls.

use std::io;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::protocol::GridSize;

pub mod clipboard;
pub mod filter;
pub mod input;
pub mod output;
pub mod owner;

pub use output::Output;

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
        }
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
    pub fn start_threads<E: From<TtyEvent> + Send + 'static>(&self, events: &Sender<E>) -> io::Result<()> {
        self.output.start()?;
        sys::start_threads(self.raw.as_ref(), events)
    }

    /// From now on a termination signal leaves the terminal with `reset` before it ends the process (module docs);
    /// nothing when the client is not in a terminal, or on Windows.
    ///
    /// # Errors
    ///
    /// The signal watch could not be started.
    pub fn leave_on_signal(&self, reset: &'static [u8]) -> io::Result<()> {
        match &self.raw {
            Some(raw) => sys::leave_on_signal(raw, &self.output, reset),
            None => Ok(()),
        }
    }

    /// Leaves the terminal with `reset` (module docs): `end` is the close deadline once the session ended, `None` after
    /// a detach or a lost connection. Not in a terminal, the output is only given until `end`.
    pub fn leave(mut self, end: Option<Instant>, reset: &[u8]) {
        let Some(raw) = self.raw.take() else {
            let _ = self.output.drained_by(end);
            return;
        };
        let Some(deadline) = end else {
            let _ = self.output.write(reset);
            let _ = self.output.drained_by(None);
            let _reset_mode = raw.restore(true);
            return;
        };
        let taken = self.taken_by(deadline.checked_sub(RESET_SHARE).unwrap_or(deadline));
        if !taken {
            self.output.cut();
            sys::flush_output();
        }
        let _reset_mode = raw.restore(taken);
        self.output.write_last(reset);
        if !self.taken_by(deadline) {
            sys::flush_output();
        }
    }

    /// Whether the output was written, and the terminal took it, by `deadline`.
    fn taken_by(&self, deadline: Instant) -> bool {
        self.output.drained_by(Some(deadline)) && sys::taken_by(deadline)
    }
}
