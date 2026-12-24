//! macOS: a child forked while another thread makes the process's first libnotify use still runs its program, on a PTY
//! or without a terminal.
//! Without libnotify's setup finished before the fork, such a child died of `SIGILL` in libnotify's fork handler
//! (`os_once_t is corrupt`) before its exec, and the spawn still reported success.
//!
//! The race is open only until a process's first libnotify use, and a fork lands in it now and then, so the test runs
//! it in fresh processes: this binary again, for one round each.
#![cfg(target_os = "macos")]

use std::os::unix::process::ExitStatusExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ngterm_pty::{Command, Size, Spawned};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TEST: &str = "a_child_forked_during_the_first_libnotify_use_runs";
/// Set for a process that runs one round, to the kind of its children.
const ROUND: &str = "FORK_NOTIFY_ROUND";
/// Rounds: without the fix a fork caught the first libnotify use in about one round in twenty.
const ROUNDS: usize = 60;
const ON_A_PTY: &str = "pty";
const WITHOUT_A_TERMINAL: &str = "no-terminal";

/// Spawn `true` without a terminal until `stop`; the statuses of the children that a signal ended.
fn spawn_without_a_terminal_until(stop: &AtomicBool) -> std::io::Result<Vec<String>> {
    let mut killed = Vec::new();
    while !stop.load(Ordering::Acquire) {
        let mut command = std::process::Command::new("/usr/bin/true");
        ngterm_pty::leave_terminal(&mut command);
        let status = command.status()?;
        if status.signal().is_some() {
            killed.push(status.to_string());
        }
    }
    Ok(killed)
}

/// Spawn `true` on PTYs until `stop`; the statuses of the children that a signal ended.
fn spawn_on_ptys_until(stop: &AtomicBool) -> std::io::Result<Vec<String>> {
    let mut children = Vec::new();
    while !stop.load(Ordering::Acquire) && children.len() < 500 {
        let Spawned { master, child } = ngterm_pty::spawn(&Command::new("/usr/bin/true"), Size::cells(24, 80))?;
        children.push((master, child));
    }
    let mut killed = Vec::new();
    for (_master, mut child) in children {
        let status = child.wait()?;
        if let Some(signal) = status.signal() {
            killed.push(format!("{status:?} ({signal})"));
        }
    }
    Ok(killed)
}

/// One round: children of `kind` spawned on three threads while this one makes the process's first libnotify use.
fn round(kind: &str) -> TestResult {
    let spawn_until = if kind == ON_A_PTY {
        spawn_on_ptys_until
    } else {
        spawn_without_a_terminal_until
    };
    let stop = Arc::new(AtomicBool::new(false));
    let spawners: Vec<_> = (0..3)
        .map(|_| {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || spawn_until(&stop))
        })
        .collect();
    std::thread::sleep(Duration::from_millis(20));
    // SAFETY: plain `getuid(2)`; no memory is passed.
    let uid = unsafe { libc::getuid() };
    // the first libnotify use, as portable-pty makes it for a command without `HOME`
    // SAFETY: `getpwuid` returns a pointer into libc's static entry, which is not read here.
    unsafe { libc::getpwuid(uid) };
    std::thread::sleep(Duration::from_millis(20));
    stop.store(true, Ordering::Release);
    let mut killed = Vec::new();
    for spawner in spawners {
        killed.extend(spawner.join().map_err(|_| "a spawner panicked")??);
    }
    if killed.is_empty() {
        Ok(())
    } else {
        Err(format!("children killed before their exec: {killed:?}").into())
    }
}

#[test]
fn a_child_forked_during_the_first_libnotify_use_runs() -> TestResult {
    if let Ok(kind) = std::env::var(ROUND) {
        return round(&kind);
    }
    let this = std::env::current_exe()?;
    for kind in [ON_A_PTY, WITHOUT_A_TERMINAL].repeat(ROUNDS) {
        let out = std::process::Command::new(&this)
            .args([TEST, "--exact", "--test-threads=1"])
            .env(ROUND, kind)
            .output()?;
        assert!(
            out.status.success(),
            "a round of {kind} failed: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
    Ok(())
}
