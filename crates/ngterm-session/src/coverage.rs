//! The LLVM coverage profile of an instrumented build (`cargo llvm-cov show-env`, which sets `cfg(coverage)` beside
//! `-C instrument-coverage`; the e2e coverage runs: the conformance runners' `--coverage`, scripts/test-mobile-e2e.sh
//! `--coverage`). The profile runtime writes it from an exit handler, which a process ending past its exit handlers
//! never runs. The exit paths of ngterm's programs that skip them, and what writes the profile first:
//!
//! - the desktop app's `exit_now` (`_exit`, or `TerminateProcess` of itself): [`write_profile`];
//! - `ngterm-headless`'s relaunch by `exec`: [`write_profile`];
//! - a termination signal's default action, which ends the process at once: [`write_profile_on_termination`], which
//!   `ngterm-session` installs (an attach client on an ssh login's pty ends by the hangup when the viewer goes);
//! - a kill (`SIGKILL`, `TerminateProcess` by another process): nothing can; the e2e runners count those they cause.
//!
//! A kill can also come in the middle of the exit handlers' write, which cuts the profile. On Windows a pane's job ends
//! an attach client so (`TerminateJobObject`, which no handler sees), also as the client writes its profile after its
//! session ended. Under `%m` every process of a program writes into one shared profile, and Windows' process ids are
//! multiples of 4, so `%4m` is one file per program: one cut loses the coverage of every process of that program. So
//! an attach client on Windows writes a profile of its own ([`own_profile_on_windows`]).
//!
//! One writer at a time in a process: the runtime locks the profile with a POSIX record lock, which every thread of the
//! process holds alike, so two writers at once (a termination signal's write beside the exit handler's) both write, and
//! the signal's default action can end the process in the middle of the other's write, leaving a profile whose header
//! promises more than the file holds (llvm-profdata: "file header is corrupt"), which then fails every later merge.
//!
//! `ngterm_app::coverage` re-exports [`write_profile`] for the programs above the session crate.

/// Writes this process's coverage profile now (to `LLVM_PROFILE_FILE`, merged into what is there under `%m`) and
/// zeroes the counters, so a process that goes on and later exits normally does not count the same run twice. Nothing
/// in a build without coverage.
pub fn write_profile() {
    #[cfg(coverage)]
    {
        let _writing = writing();
        write_unguarded();
    }
}

/// In an instrumented build on Windows: this process writes its profile to a file of its own, `LLVM_PROFILE_FILE`'s
/// pattern with `-%p` before its extension ([`own_pattern`]), so a kill in the middle of the write cuts only what that
/// kill lost anyway (module docs). The variable stays as it is, so a server this process starts keeps the shared
/// profile. Nothing without the variable, in a build without coverage, or on Unix, where the termination writer
/// covers a pane's end.
pub fn own_profile_on_windows() {
    #[cfg(all(coverage, windows))]
    if let Some(pattern) = std::env::var("LLVM_PROFILE_FILE")
        .ok()
        .and_then(|pattern| own_pattern(&pattern))
        && let Ok(pattern) = std::ffi::CString::new(pattern)
    {
        // compiler-rt's profile runtime, linked into every `-C instrument-coverage` binary
        unsafe extern "C" {
            fn __llvm_profile_set_filename(pattern: *const std::ffi::c_char);
        }
        // the runtime keeps the pointer, so the pattern lives as long as the process
        let pattern: &'static std::ffi::CStr = Box::leak(pattern.into_boxed_c_str());
        // SAFETY: a NUL-terminated pattern that is never freed; the runtime only parses it and keeps it.
        unsafe { __llvm_profile_set_filename(pattern.as_ptr()) };
    }
}

/// `pattern` with `-%p` before the extension of its file name: a file for each process. None for an empty pattern or
/// one that already names the process.
#[cfg(any(all(coverage, windows), test))]
fn own_pattern(pattern: &str) -> Option<String> {
    if pattern.is_empty() || pattern.contains("%p") {
        return None;
    }
    let name = pattern.rfind(['/', '\\']).map_or(0, |separator| separator + 1);
    let end = pattern[name..].rfind('.').map_or(pattern.len(), |dot| name + dot);
    Some(format!("{}-%p{}", &pattern[..end], &pattern[end..]))
}

/// Held by whoever writes the profile (module docs: one writer at a time), and, once the termination writer is
/// installed, from the start of the exit handlers to the end of the process.
#[cfg(any(coverage, all(unix, test)))]
static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(any(coverage, all(unix, test)))]
fn writing() -> std::sync::MutexGuard<'static, ()> {
    WRITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// [`write_profile`] without taking [`WRITING`], for a caller that holds it.
#[cfg(coverage)]
fn write_unguarded() {
    // compiler-rt's profile runtime, linked into every `-C instrument-coverage` binary
    unsafe extern "C" {
        fn __llvm_profile_write_file() -> std::ffi::c_int;
        fn __llvm_profile_reset_counters();
    }
    // SAFETY: the runtime's own writer, the one its exit handler calls; it touches only the runtime's state and may run
    // at any point. A write that fails reports on stderr; nothing more to do.
    unsafe { __llvm_profile_write_file() };
    // SAFETY: zeroes the runtime's own counters only.
    unsafe { __llvm_profile_reset_counters() };
}

/// In an instrumented build on Unix: a termination signal (`SIGHUP`, `SIGINT`, `SIGTERM`) that would end the process
/// by its default action writes the profile first (the write [`write_profile`] does, but without taking its lock: the
/// signal path already holds it, and `write_profile` here would wait on itself), then ends it by that default action,
/// so the process's status and its parent's view stay what they were. A signal the process started with ignored stays
/// ignored. Only for a program that handles none of these signals itself: a signal-hook registration of its own runs
/// beside this one, which then ends the process before that program's handling is done (only a raw `sigaction`
/// replaces it). A signal and an exit that meet write once: a signal handled first holds the exit back until the
/// signal ends the process, and one handled after the exit began waits for the exit to end it. Nothing in a build
/// without coverage, or on Windows.
pub fn write_profile_on_termination() {
    #[cfg(all(coverage, unix))]
    if let Err(error) = before_termination(write_unguarded) {
        // the session binary installs no tracing subscriber
        eprintln!("ngterm-session: coverage: the profile is not written before a termination signal: {error}");
    }
}

/// The termination signals a default action ends the process by.
#[cfg(all(unix, any(coverage, test)))]
const TERMINATION: [i32; 3] = [libc::SIGHUP, libc::SIGINT, libc::SIGTERM];

/// Runs `action` on a termination signal, then ends the process by the signal's default action; a signal ignored now
/// is left ignored. `action` runs holding [`WRITING`], which the exit handlers take first ([`hold_writing_at_exit`]):
/// an exit begun while it runs waits for the signal to end the process, and a signal handled after the exit began
/// never runs it.
///
/// # Errors
///
/// The handlers or their thread could not be set up. A thread that could not start leaves the signals as they were.
#[cfg(all(unix, any(coverage, test)))]
fn before_termination(action: fn()) -> std::io::Result<()> {
    use signal_hook::iterator::Signals;

    let handled: Vec<i32> = TERMINATION.into_iter().filter(|signal| !ignored(*signal)).collect();
    if handled.is_empty() {
        return Ok(());
    }
    hold_writing_at_exit()?;
    // the thread first: signal-hook keeps its handler once registered, and with no action left ignores the signal
    let (to_thread, from_caller) = std::sync::mpsc::channel::<Signals>();
    std::thread::Builder::new()
        .name("coverage-termination".to_owned())
        .spawn(move || {
            let Ok(mut signals) = from_caller.recv() else {
                return;
            };
            if let Some(signal) = signals.forever().next() {
                if let Some(hook) = BEFORE_TERMINATION.get() {
                    hook();
                }
                // kept to the end: the process ends by the signal below while holding it
                let _writing = writing();
                action();
                // resets the signal to its default action and raises it again: the process ends as it would have
                let _ = signal_hook::low_level::emulate_default_handler(signal);
            }
        })?;
    let _ = to_thread.send(Signals::new(&handled)?);
    TERMINATION_WATCHED.store(true, std::sync::atomic::Ordering::Release);
    Ok(())
}

/// Whether [`before_termination`]'s watcher runs in this process.
#[cfg(all(unix, any(coverage, test)))]
static TERMINATION_WATCHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the termination watcher runs first, before its own action: the attach client's leave of its terminal.
#[cfg(all(unix, any(coverage, test)))]
static BEFORE_TERMINATION: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Hands `hook` to the termination watcher when it runs in this process, which then runs it on a termination signal
/// before it writes the profile; whether it took it. A program with handling of its own needs this: a signal-hook
/// registration beside the watcher's would race its default action (module docs of [`write_profile_on_termination`]).
#[cfg(unix)]
pub(crate) fn hand_termination_to(hook: fn()) -> bool {
    #[cfg(any(coverage, test))]
    if TERMINATION_WATCHED.load(std::sync::atomic::Ordering::Acquire) {
        // one attach per process: a second hook would be the same
        let _ = BEFORE_TERMINATION.set(hook);
        return true;
    }
    let _ = hook;
    false
}

/// From the start of the exit handlers on, [`WRITING`] is held to the end of the process. Registered after the
/// runtime's own exit writer (set up before `main`), this handler runs before it, so the runtime writes alone.
///
/// # Errors
///
/// `atexit` refused the handler.
#[cfg(all(unix, any(coverage, test)))]
fn hold_writing_at_exit() -> std::io::Result<()> {
    extern "C" fn hold() {
        std::mem::forget(writing());
    }
    static REGISTERED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: registers a handler that takes a lock and returns; registered once, so it never waits on itself.
    if *REGISTERED.get_or_init(|| unsafe { libc::atexit(hold) } == 0) {
        Ok(())
    } else {
        Err(std::io::Error::other("atexit refused the exit handler"))
    }
}

/// Whether `signal` is ignored, as it is when the process started with it ignored, before any handler is installed.
#[cfg(unix)]
pub(crate) fn ignored(signal: i32) -> bool {
    let mut current = std::mem::MaybeUninit::<libc::sigaction>::zeroed();
    // SAFETY: with no new action, sigaction only writes the current one into `current`, a whole `sigaction`.
    let read = unsafe { libc::sigaction(signal, std::ptr::null(), current.as_mut_ptr()) };
    // SAFETY: an all-zero `sigaction` is valid, and a successful call filled it.
    let current = unsafe { current.assume_init() };
    read == 0 && current.sa_sigaction == libc::SIG_IGN
}

#[cfg(test)]
#[path = "coverage_tests.rs"]
mod tests;
