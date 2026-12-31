//! The outer terminal on Unix: termios' raw mode on standard input (zmx's `cfmakeraw`, restored with `TCSAFLUSH`, or
//! at once when the terminal does not take its output: the parent module's docs), the window size (`TIOCGWINSZ`, pixels
//! included where the terminal sets them), the output the terminal has not taken yet (`TIOCOUTQ`), a reader thread on
//! standard input, a `SIGWINCH` watcher and a watcher of the termination signals.
//!
//! herdr: `src/client/terminal_setup.rs` and `src/platform/mod.rs` at `HERDR_REV` (`build/pins.env`), licensed under
//! the Apache License 2.0, modified as the parent module's docs say.

use std::io::{self, IsTerminal as _, Read as _};
use std::os::fd::AsFd as _;
use std::sync::mpsc::Sender;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::termios::{OptionalActions, QueueSelector, Termios, tcflush, tcgetattr, tcgetwinsize, tcsetattr};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGWINCH};
use signal_hook::iterator::Signals;

use super::{INTERRUPT_BUDGET, Output, TtyEvent, TtySize};
use crate::protocol::GridSize;

/// How often a wait for the terminal to take its output looks again.
const TAKEN_POLL: Duration = Duration::from_millis(5);

/// The least flushes of a discard, about a second of them. A count, as a stall of the process would use up a time.
pub(super) const DISCARD_FLUSHES: usize = 200;

/// The signals that end the client by their default action, which it first leaves the terminal for.
const TERMINATION: [i32; 3] = [SIGHUP, SIGINT, SIGTERM];

/// `TIOCOUTQ` on macOS, `_IOR('t', 115, int)`, which the libc crate leaves out there.
#[cfg(target_os = "macos")]
const TIOCOUTQ: libc::c_ulong = 0x4004_7473;
#[cfg(not(target_os = "macos"))]
const TIOCOUTQ: libc::Ioctl = libc::TIOCOUTQ;

/// The size of one read of the input.
const READ_SIZE: usize = 16 * 1024;

pub(super) fn is_terminal() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// Standard input in raw mode; dropped, its mode is restored and its unread input discarded.
#[derive(Debug)]
pub(super) struct RawMode {
    saved: Termios,
}

impl RawMode {
    pub(super) fn enter() -> io::Result<Self> {
        let stdin = io::stdin();
        let saved = tcgetattr(&stdin)?;
        let mut raw = saved.clone();
        raw.make_raw();
        tcsetattr(&stdin, OptionalActions::Now, &raw)?;
        Ok(Self { saved })
    }
}

impl RawMode {
    /// Restores the mode: with `TCSAFLUSH` when `flushing`, otherwise the unread input discarded and the mode set at
    /// once, without waiting for the output to drain. Nothing is left for the reset to need.
    pub(super) fn restore(self, flushing: bool) -> ResetMode {
        restore(&self.saved, flushing);
        std::mem::forget(self);
        ResetMode
    }
}

/// What the reset needs of raw mode: on Unix, nothing.
pub(super) struct ResetMode;

impl Drop for RawMode {
    fn drop(&mut self) {
        restore(&self.saved, true);
    }
}

fn restore(saved: &Termios, flushing: bool) {
    let stdin = io::stdin();
    if flushing {
        let _ = tcsetattr(&stdin, OptionalActions::Flush, saved);
    } else {
        let _ = tcflush(&stdin, QueueSelector::IFlush);
        let _ = tcsetattr(&stdin, OptionalActions::Now, saved);
    }
}

/// The output standard output's terminal has not taken yet; none when it cannot tell.
fn output_queued() -> usize {
    let mut queued: libc::c_int = 0;
    // SAFETY: TIOCOUTQ writes one int into `queued`, which outlives the call; standard output stays open.
    let read = unsafe { libc::ioctl(libc::STDOUT_FILENO, TIOCOUTQ, &raw mut queued) };
    if read == 0 {
        usize::try_from(queued).unwrap_or(0)
    } else {
        0
    }
}

/// Whether standard output's terminal took all its output by `deadline`.
pub(super) fn taken_by(deadline: Instant) -> bool {
    loop {
        if output_queued() == 0 {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(TAKEN_POLL);
    }
}

/// Discards the output standard output's terminal has not taken.
pub(super) fn flush_output() {
    let _ = tcflush(io::stdout(), QueueSelector::OFlush);
}

/// What a termination signal leaves the terminal with ([`leave_on_signal`]).
struct Interrupt {
    output: Output,
    saved: Termios,
    reset: &'static [u8],
}

static INTERRUPT: Mutex<Option<Interrupt>> = Mutex::new(None);

pub(super) fn leave_on_signal(raw: &RawMode, output: &Output, reset: &'static [u8]) -> io::Result<()> {
    *INTERRUPT.lock().unwrap_or_else(PoisonError::into_inner) = Some(Interrupt {
        output: output.clone(),
        saved: raw.saved.clone(),
        reset,
    });
    // an instrumented build's own termination watcher runs it before it writes the profile
    if crate::coverage::hand_termination_to(interrupted) {
        return Ok(());
    }
    let handled: Vec<i32> = TERMINATION
        .into_iter()
        .filter(|signal| !crate::coverage::ignored(*signal))
        .collect();
    if handled.is_empty() {
        return Ok(());
    }
    let (to_thread, from_caller) = std::sync::mpsc::channel::<Signals>();
    thread::Builder::new()
        .name("attach-termination".to_owned())
        .spawn(move || {
            let Ok(mut signals) = from_caller.recv() else {
                return;
            };
            if let Some(signal) = signals.forever().next() {
                interrupted();
                // an instrumented build's profile, which the signal's end would lose
                crate::coverage::write_profile();
                // resets the signal to its default action and raises it again: the process ends as it would have
                let _ = signal_hook::low_level::emulate_default_handler(signal);
            }
        })?;
    let _ = to_thread.send(Signals::new(&handled)?);
    Ok(())
}

/// Leaves the terminal for a termination signal: the output it has not taken flushed, the mode restored at once, and
/// [`INTERRUPT_BUDGET`] for the reset. Once only.
fn interrupted() {
    let Some(interrupt) = INTERRUPT.lock().unwrap_or_else(PoisonError::into_inner).take() else {
        return;
    };
    let deadline = Instant::now() + INTERRUPT_BUDGET;
    super::cut_and_restore(&interrupt.output, deadline, || restore(&interrupt.saved, false));
    interrupt.output.write_last(interrupt.reset);
    if !(interrupt.output.drained_by(Some(deadline)) && taken_by(deadline)) {
        super::discard_by(&interrupt.output, deadline, DISCARD_FLUSHES, flush_output);
    }
}

pub(super) fn size() -> Option<TtySize> {
    let size = tcgetwinsize(io::stdout()).or_else(|_| tcgetwinsize(io::stdin())).ok()?;
    let pixels =
        (size.ws_xpixel > 0 && size.ws_ypixel > 0).then(|| (u32::from(size.ws_xpixel), u32::from(size.ws_ypixel)));
    Some(TtySize {
        grid: GridSize {
            cols: size.ws_col,
            rows: size.ws_row,
        },
        pixels,
    })
}

pub(super) fn start_threads<E: From<TtyEvent> + Send + 'static>(
    raw: Option<&RawMode>,
    events: &Sender<E>,
) -> io::Result<()> {
    let input = events.clone();
    thread::Builder::new()
        .name("attach-input".to_owned())
        .spawn(move || read_input(&input))?;
    if raw.is_some() {
        let mut signals = Signals::new([SIGWINCH])?;
        let resize = events.clone();
        thread::Builder::new().name("attach-resize".to_owned()).spawn(move || {
            for _ in signals.forever() {
                if resize.send(TtyEvent::Resize.into()).is_err() {
                    return;
                }
            }
        })?;
    }
    Ok(())
}

/// Standard input's bytes as they come, until its end.
fn read_input<E: From<TtyEvent>>(events: &Sender<E>) {
    let mut stdin = io::stdin().lock();
    let mut buf = vec![0_u8; READ_SIZE];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) => break,
            Ok(read) => {
                let mut buf = &buf[..read];
                let cell = buf.windows(4).position(|bytes| bytes == b"\x1b[6;");
                if let Some(at) = cell.filter(|_| std::path::Path::new("/home/origin/cut-pause").exists()) {
                    crate::cli::attach::diag("FORCED a pause of 600 ms after the ESC");
                    if events.send(TtyEvent::Input(buf[..=at].to_vec()).into()).is_err() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(600));
                    buf = &buf[at + 1..];
                }
                if events.send(TtyEvent::Input(buf.to_vec()).into()).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let _ = events.send(TtyEvent::InputEnd.into());
}

/// Writes `bytes` to standard output whole, past its buffer and its lock: the writer may wait on the terminal for good.
pub(super) fn write_out(mut bytes: &[u8]) -> io::Result<()> {
    let stdout = io::stdout();
    while !bytes.is_empty() {
        match rustix::io::write(stdout.as_fd(), bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => bytes = &bytes[written..],
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::os::fd::{FromRawFd as _, OwnedFd};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;
    use crate::attach_tty::{CLOSE_BUDGET, DEFAULT_GRID, Tty};

    /// The test binary is the terminal client; only its standard descriptors and signal handlers are changed.
    fn child(case: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "attach_tty::unix::tests::terminal_child", "--nocapture"]);
        for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("NGTERM_")) {
            command.env_remove(name);
        }
        command.env("SESSION_TTY_CASE", case);
        command
    }

    fn pty() -> (OwnedFd, OwnedFd) {
        let (mut master, mut slave) = (-1, -1);
        let result =
            // SAFETY: both out pointers are valid; null name, termios and winsize request the defaults.
            unsafe {
                libc::openpty(
                    &raw mut master,
                    &raw mut slave,
                    std::ptr::null_mut(),
                    // `*mut` for Apple's declaration; Linux's `*const` takes it too
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
        assert_eq!(result, 0);
        // SAFETY: openpty returned a fresh master descriptor owned by this test.
        let master = unsafe { OwnedFd::from_raw_fd(master) };
        // SAFETY: openpty returned a fresh slave descriptor owned by this test.
        let slave = unsafe { OwnedFd::from_raw_fd(slave) };
        (master, slave)
    }

    /// Runs `case` in a child on a fresh terminal and fails if it fails or outlives its deadline. The terminal's output
    /// is read as it comes: macOS's `TCSAFLUSH` waits for it to drain, so an unread terminal blocks raw mode's restore.
    fn run_on_terminal(case: &str) {
        let (master, slave) = pty();
        let mut process = child(case)
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The reader ends when the child's end of the terminal closes; a terminal still open stays with it.
        thread::spawn(move || io::copy(&mut std::fs::File::from(master), &mut io::sink()));
        wait_within_deadline(&mut process, case);
        let output = process.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    /// Waits for `process` to exit, killing it and failing the test once the deadline passes.
    fn wait_within_deadline(process: &mut std::process::Child, what: &str) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while process.try_wait().unwrap().is_none() {
            if std::time::Instant::now() >= deadline {
                process.kill().unwrap();
                panic!("{what}: the child outlived its deadline");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_terminal_client_restores_raw_mode_and_reports_pixels_and_resize() {
        run_on_terminal("terminal");
    }

    /// Runs `case` in a child on a fresh terminal that the test never reads; its status, and whether the terminal is
    /// in line mode after it.
    fn run_on_unread_terminal(case: &str) -> (std::process::ExitStatus, bool) {
        let (_master, slave) = pty();
        let mut process = child(case)
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        wait_within_deadline(&mut process, case);
        let status = process.wait().unwrap();
        let line = tcgetattr(&slave)
            .unwrap()
            .local_modes
            .contains(rustix::termios::LocalModes::ICANON);
        (status, line)
    }

    #[test]
    fn a_session_end_leaves_a_terminal_that_takes_its_output_at_once() {
        run_on_terminal("ended");
    }

    #[test]
    fn a_session_end_leaves_a_terminal_that_stopped_reading_by_the_deadline() {
        let (status, line) = run_on_unread_terminal("unread");
        assert!(status.success(), "{status}");
        assert!(line);
    }

    #[test]
    fn a_leave_after_its_deadline_leaves_a_terminal_that_stopped_reading() {
        let (status, line) = run_on_unread_terminal("late");
        assert!(status.success(), "{status}");
        assert!(line);
    }

    #[test]
    fn a_discard_completes_a_write_that_waits_on_a_terminal_that_stopped_reading() {
        let (status, line) = run_on_unread_terminal("waiting");
        assert!(status.success(), "{status}");
        assert!(line);
    }

    #[test]
    fn a_lost_connection_leaves_a_terminal_that_stopped_reading_by_the_close_budget() {
        let (status, line) = run_on_unread_terminal("lost");
        assert!(status.success(), "{status}");
        assert!(line);
    }

    #[test]
    fn a_termination_signal_restores_the_terminal_and_ends_the_process_by_it() {
        use std::os::unix::process::ExitStatusExt as _;
        let (status, line) = run_on_unread_terminal("signalled");
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
        assert!(line, "the signal left the terminal in raw mode");
        // with the termination writer of an instrumented build, which runs the leave first
        let (status, line) = run_on_unread_terminal("watched");
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
        assert!(
            line,
            "the signal left the terminal in raw mode under the termination writer"
        );
    }

    #[test]
    fn piped_input_is_delivered_whole_then_ends_and_output_is_flushed() {
        let mut process = child("pipe")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        process.stdin.take().unwrap().write_all(b"typed bytes").unwrap();
        let output = process.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(
            output
                .stdout
                .windows(b"flushed bytes".len())
                .any(|bytes| bytes == b"flushed bytes")
        );
    }

    #[test]
    fn a_vanished_input_receiver_stops_the_reader() {
        let mut process = child("dropped")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Input stays open, so only the failed send can end the reader before the deadline.
        let mut stdin = process.stdin.take().unwrap();
        stdin.write_all(b"unused").unwrap();
        stdin.flush().unwrap();
        wait_within_deadline(&mut process, "the reader kept reading after its receiver vanished");
        let output = process.wait_with_output().unwrap();
        drop(stdin);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn terminal_child() {
        match std::env::var("SESSION_TTY_CASE").as_deref() {
            Ok("terminal") => terminal_case(),
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            Ok("refused") => refuse_terminal_writes(),
            Ok("pipe") => pipe_case(),
            Ok("ended") => ended_case(),
            Ok("unread") => unread_case(),
            Ok("late") => late_case(),
            Ok("waiting") => waiting_case(),
            Ok("lost") => lost_case(),
            Ok("signalled") => signalled_case(),
            Ok("watched") => {
                crate::coverage::write_profile_on_termination();
                signalled_case();
            }
            Ok("dropped") => {
                let (send, recv) = mpsc::channel::<TtyEvent>();
                drop(recv);
                read_input(&send);
            }
            _ => {}
        }
    }

    fn terminal_case() {
        assert!(is_terminal());
        let before = tcgetattr(io::stdin()).unwrap();
        let tty = Tty::open();
        assert!(tty.is_terminal());
        let raw = tcgetattr(io::stdin()).unwrap();
        assert!(!raw.local_modes.contains(rustix::termios::LocalModes::ICANON));
        rustix::termios::tcsetwinsize(
            io::stdout(),
            rustix::termios::Winsize {
                ws_col: 91,
                ws_row: 32,
                ws_xpixel: 910,
                ws_ypixel: 640,
            },
        )
        .unwrap();
        assert_eq!(
            tty.size(),
            TtySize {
                grid: GridSize { cols: 91, rows: 32 },
                pixels: Some((910, 640))
            }
        );
        let (send, recv) = mpsc::channel::<TtyEvent>();
        tty.start_threads(&send).unwrap();
        resize_signal();
        assert_eq!(recv.recv_timeout(Duration::from_secs(5)).unwrap(), TtyEvent::Resize);
        drop(tty);
        let restored = tcgetattr(io::stdin()).unwrap();
        assert_eq!(restored.local_modes, before.local_modes);
        assert_eq!(restored.input_modes, before.input_modes);
        assert_eq!(restored.output_modes, before.output_modes);
        assert_eq!(restored.control_modes, before.control_modes);
        rustix::termios::tcsetwinsize(
            io::stdout(),
            rustix::termios::Winsize {
                ws_col: 0,
                ws_row: 0,
                ws_xpixel: 0,
                ws_ypixel: 0,
            },
        )
        .unwrap();
        assert_eq!(
            Tty::open().size(),
            TtySize {
                grid: DEFAULT_GRID,
                pixels: None
            }
        );
        drop(recv);
        // Wake the watcher so it observes the vanished receiver and ends.
        resize_signal();
    }

    /// A terminal that takes the output: it is written, then raw mode restored with the reset after it.
    fn ended_case() {
        let tty = Tty::open();
        let (send, _recv) = mpsc::channel::<TtyEvent>();
        tty.start_threads(&send).unwrap();
        tty.output().write(b"the last output").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        tty.leave(Some(deadline), b"reset");
        assert!(
            Instant::now() < deadline,
            "the terminal took its output, yet the leave waited out the deadline"
        );
        assert!(
            tcgetattr(io::stdin())
                .unwrap()
                .local_modes
                .contains(rustix::termios::LocalModes::ICANON)
        );
    }

    /// A terminal that stopped reading: the leave ends by its deadline, raw mode restored all the same.
    fn unread_case() {
        let tty = Tty::open();
        let (send, _recv) = mpsc::channel::<TtyEvent>();
        tty.start_threads(&send).unwrap();
        let deadline = Instant::now() + Duration::from_millis(500);
        tty.output().end_by(deadline);
        tty.output().write(&vec![b'x'; 4 * 1024 * 1024]).unwrap();
        tty.leave(Some(deadline), b"reset");
        assert!(
            Instant::now() < deadline + Duration::from_secs(2),
            "the leave waited on a terminal that stopped reading"
        );
        assert!(
            tcgetattr(io::stdin())
                .unwrap()
                .local_modes
                .contains(rustix::termios::LocalModes::ICANON)
        );
    }

    /// A client that comes to the leave when the close deadline is past, as after a stall of the process: nothing it
    /// wrote keeps the terminal from the next write, here the test harness's own.
    fn late_case() {
        let tty = Tty::open();
        let (send, _recv) = mpsc::channel::<TtyEvent>();
        tty.start_threads(&send).unwrap();
        tty.output().write(&vec![b'x'; 4 * 1024 * 1024]).unwrap();
        thread::sleep(Duration::from_millis(200));
        tty.leave(Some(Instant::now()), b"reset");
    }

    /// Writes to the terminal until it stays full: Linux takes some of the output later, and does not wake a writer then.
    fn fill_terminal() {
        rustix::io::ioctl_fionbio(io::stdout(), true).unwrap();
        let mut refused = 0;
        while refused < 5 {
            match rustix::io::write(io::stdout(), &[b'x'; 4 * 1024]) {
                Ok(_) => refused = 0,
                Err(rustix::io::Errno::AGAIN) => {
                    refused += 1;
                    thread::sleep(Duration::from_millis(30));
                }
                Err(error) => panic!("{error}"),
            }
        }
        rustix::io::ioctl_fionbio(io::stdout(), false).unwrap();
    }

    /// A write that waits on a full terminal and looks at it again before the discard goes on: it completes all the same.
    fn waiting_case() {
        let mut tty = Tty::open();
        fill_terminal();
        let (send, _recv) = mpsc::channel::<TtyEvent>();
        tty.start_threads(&send).unwrap();
        tty.output().write(&[b'x'; 4 * 1024]).unwrap();
        let waited = Instant::now() + Duration::from_millis(200);
        assert!(!tty.output().drained_by(Some(waited)), "the terminal was not full");
        let raw = tty.raw.take().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        crate::attach_tty::cut_and_restore(tty.output(), deadline, || {
            raw.restore(false);
            thread::sleep(Duration::from_millis(100));
        });
        assert!(Instant::now() < deadline, "the write stayed in flight");
    }

    /// A lost connection while the terminal reads nothing: the leave has no session end, yet ends by the close budget.
    fn lost_case() {
        let tty = Tty::open();
        let (send, _recv) = mpsc::channel::<TtyEvent>();
        tty.start_threads(&send).unwrap();
        let writer = tty.output().clone();
        thread::spawn(move || writer.write(&vec![b'x'; 4 * 1024 * 1024]));
        thread::sleep(Duration::from_millis(200));
        let left = Instant::now();
        tty.leave(None, b"reset");
        assert!(
            left.elapsed() < CLOSE_BUDGET + Duration::from_secs(2),
            "the leave waited on a terminal that stopped reading"
        );
        assert!(
            tcgetattr(io::stdin())
                .unwrap()
                .local_modes
                .contains(rustix::termios::LocalModes::ICANON)
        );
    }

    /// A termination signal while the terminal reads nothing: raw mode restored, then the end by the signal.
    fn signalled_case() {
        let tty = Tty::open();
        let (send, _recv) = mpsc::channel::<TtyEvent>();
        tty.start_threads(&send).unwrap();
        tty.leave_on_signal(b"reset").unwrap();
        let writer = tty.output().clone();
        thread::spawn(move || writer.write(&vec![b'x'; 4 * 1024 * 1024]));
        thread::sleep(Duration::from_millis(200));
        let pid = i32::try_from(std::process::id()).unwrap();
        // SAFETY: the signal targets this test child alone, after its watcher was registered.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
        thread::sleep(Duration::from_secs(10));
        panic!("the signal did not end the process");
    }

    fn pipe_case() {
        assert!(!is_terminal());
        assert!(RawMode::enter().is_err());
        let tty = Tty::open();
        assert!(!tty.is_terminal());
        assert_eq!(
            tty.size(),
            TtySize {
                grid: DEFAULT_GRID,
                pixels: None
            }
        );
        let (send, recv) = mpsc::channel::<TtyEvent>();
        tty.start_threads(&send).unwrap();
        let mut bytes = Vec::new();
        loop {
            match recv.recv_timeout(Duration::from_secs(5)).unwrap() {
                TtyEvent::Input(data) => bytes.extend(data),
                TtyEvent::InputEnd => break,
                TtyEvent::Resize => panic!("a pipe has no resize watcher"),
            }
        }
        assert_eq!(bytes, b"typed bytes");
        write_out(b"flushed bytes").unwrap();
    }

    fn resize_signal() {
        let pid = i32::try_from(std::process::id()).unwrap();
        // SAFETY: the signal targets this test child alone, after its watcher was registered.
        let result = unsafe { libc::kill(pid, SIGWINCH) };
        assert_eq!(result, 0);
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn a_terminal_that_refuses_raw_mode_remains_usable_without_it() {
        run_on_terminal("refused");
    }

    /// Refuse terminal writes at the OS boundary, on this child test's thread alone; terminal detection still works.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn refuse_terminal_writes() {
        let instruction = |code: u32, k, jt, jf| libc::sock_filter {
            code: u16::try_from(code).unwrap(),
            jt,
            jf,
            k,
        };
        // On Linux x86_64, seccomp_data holds the syscall number at byte 0 and the second argument at byte 24.
        let mut filter = [
            instruction(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, 0),
            instruction(
                libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K,
                u32::try_from(libc::SYS_ioctl).unwrap(),
                0,
                4,
            ),
            instruction(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 24, 0, 0),
            instruction(
                libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K,
                u32::try_from(libc::TCGETS).unwrap(),
                2,
                0,
            ),
            instruction(
                libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K,
                u32::try_from(libc::TCGETS2).unwrap(),
                1,
                0,
            ),
            instruction(
                libc::BPF_RET | libc::BPF_K,
                libc::SECCOMP_RET_ERRNO | u32::try_from(libc::EPERM).unwrap(),
                0,
                0,
            ),
            instruction(libc::BPF_RET | libc::BPF_K, libc::SECCOMP_RET_ALLOW, 0, 0),
        ];
        let program = libc::sock_fprog {
            len: u16::try_from(filter.len()).unwrap(),
            filter: filter.as_mut_ptr(),
        };
        // SAFETY: prctl's no-new-privileges operation takes integer arguments only and affects this child thread.
        let result = unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
        assert_eq!(result, 0);
        // SAFETY: the program and its instruction array are live for the call; the kernel copies them.
        let result = unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &raw const program) };
        assert_eq!(result, 0);
        assert!(is_terminal());
        let before = tcgetattr(io::stdin()).unwrap();
        assert!(!Tty::open().is_terminal());
        assert_eq!(RawMode::enter().unwrap_err().raw_os_error(), Some(libc::EPERM));
        assert_eq!(tcgetattr(io::stdin()).unwrap().local_modes, before.local_modes);
    }
}
