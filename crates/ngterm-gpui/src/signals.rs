//! The system's request to end the app quits it without a prompt (`conformance/docs/rust-build.md`: within 10 s): the
//! quit is posted to the main loop, whose consumer runs the orderly shutdown (the quit save, the control channel
//! stopped) and GPUI's quit. Installed only once this process is the primary: a launch that forwards to a running
//! ngterm keeps the defaults.
//!
//! The launch runs on the main thread, and its first saves wait for the disk, because their results decide what it
//! restores. A launch that is not over [`QUIT_LIMIT`] after the request ends there, as a kill would end it: the user
//! changed nothing yet, and each state file is whole.
//!
//! - Unix: SIGTERM, waited for on a thread of its own. A second SIGTERM gets the default action, as in the GTK build.
//! - Windows ([`windows`]): the console's Ctrl+C and Ctrl+Break (a second one gets the default action, as a second
//!   SIGTERM does) and its closing, and the session's end (`WM_QUERYENDSESSION`/`WM_ENDSESSION`, which Windows sends
//!   a GUI process instead of the console's logoff and shutdown events) to a hidden window of its own.

#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::sync::atomic::AtomicBool;
#[cfg(unix)]
use std::sync::{Arc, mpsc};
#[cfg(unix)]
use std::thread;

use ngterm_core::persist::writer::QUIT_LIMIT;
#[cfg(unix)]
use signal_hook::consts::SIGTERM;
#[cfg(unix)]
use signal_hook::iterator::Signals;

use crate::state::{AppState, Poster, post};

/// Gives a launch that still runs [`QUIT_LIMIT`] to end, then ends the process. Neither this nor its caller logs: the log
/// file can be on the dead disk too.
fn end_a_stuck_launch() {
    std::thread::sleep(QUIT_LIMIT);
    if crate::app::is_launching() {
        ngterm_app::coverage::write_profile();
        end_process(0);
    }
}

fn post_quit(poster: &Poster, why: &'static str) {
    post(poster, move |state: &mut AppState| {
        tracing::info!("{why}: quitting");
        state.request_quit();
    });
}

/// Ends the process at once, without the exit handlers (`main.rs`, `exit_now`).
pub fn end_process(status: i32) -> ! {
    #[cfg(unix)]
    // SAFETY: `_exit` only ends the process; nothing of this process runs after it, so no invariant can break.
    unsafe {
        libc::_exit(status)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // the exit code Windows records is the status's bits
        let code = u32::from_ne_bytes(status.to_ne_bytes());
        // SAFETY: a pseudo-handle that needs no closing and is always valid.
        let process = unsafe { GetCurrentProcess() };
        // SAFETY: the current process's pseudo-handle; nothing of this process runs after the call returns.
        unsafe { TerminateProcess(process, code) };
        // TerminateProcess of the current process does not return; should it, the ordinary exit ends it
        std::process::exit(status)
    }
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::quit_on_termination;

#[cfg(test)]
#[cfg(any(target_os = "linux", windows))]
mod dead_log;
#[cfg(test)]
#[cfg(target_os = "linux")]
pub(crate) mod tests;

/// Quits through the main loop behind `poster` when the system asks the app to end (see the module docs).
///
/// # Errors
///
/// The handler could not be installed; the system's request then ends the app without the quit save.
#[cfg(unix)]
pub fn quit_on_termination(poster: Poster) -> io::Result<()> {
    quit_on_sigterm(poster)
}

/// Handles the next SIGTERM through the main loop behind `poster`; a second one terminates the process.
///
/// # Errors
///
/// The handler could not be registered or its thread not started; nothing of it stays installed then, so SIGTERM
/// keeps its default action.
#[cfg(unix)]
pub fn quit_on_sigterm(poster: Poster) -> io::Result<()> {
    // The thread starts first and is handed the iterator once it is registered: a registration cannot be undone,
    // since signal-hook keeps its handler once installed and, with no action left, ignores SIGTERM. The iterator's
    // registration installs that handler or fails with nothing installed, and the flags' then only add to it.
    let (hand, handed) = mpsc::channel::<Signals>();
    thread::Builder::new()
        .name("ngterm-sigterm".to_owned())
        .spawn(move || {
            let Ok(mut signals) = handed.recv() else {
                return;
            };
            if signals.forever().next().is_some() {
                post_quit(&poster, "SIGTERM");
                end_a_stuck_launch();
            }
        })?;
    let signals = Signals::new([SIGTERM])?;
    second_sigterm_terminates()?;
    // the session's end signals the web worker too: the mark goes in at delivery, before any thread runs
    // SAFETY: the action is an atomic store, which is async-signal-safe.
    unsafe { signal_hook::low_level::register(SIGTERM, crate::html_overlay::mark_quitting) }?;
    // the thread waits on its receiver until it has the iterator
    let _ = hand.send(signals);
    Ok(())
}

/// The first SIGTERM sets a flag, and a SIGTERM finding it set gets the default action. The conditional default is
/// registered first, so it sees the flag the next registration sets on the first signal.
#[cfg(unix)]
fn second_sigterm_terminates() -> io::Result<()> {
    let seen = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register_conditional_default(SIGTERM, Arc::clone(&seen))?;
    signal_hook::flag::register(SIGTERM, seen)?;
    Ok(())
}
