//! A child started held ([`ngterm_pty::spawn_gated`]) runs only once its gate is released, and never when the gate is
//! dropped unreleased. On Unix the child is a shell that waits on the gate's descriptor as a held program's runner
//! does; on Windows it is `cmd.exe`, whose main thread stays suspended.

use std::path::Path;
use std::time::{Duration, Instant};

use ngterm_pty::{Command, Size, Spawned};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PATIENCE: Duration = Duration::from_secs(30);
const HELD: Duration = Duration::from_millis(500);

/// A child that writes `ran` (or, on Unix, `closed` when the gate closes unreleased) into `marker` once its gate lets
/// it run, the live ngterm's variables left out of its environment.
fn marking(marker: &Path) -> Command {
    let marker = marker.display().to_string();
    #[cfg(unix)]
    let command = Command::new("/bin/sh").arg("-c").arg(format!(
        "x=$(head -c1 <&\"${gate}\" | od -An -c | tr -d ' \\n'); if [ -n \"$x\" ]; then echo ran > '{marker}'; else \
         echo closed > '{marker}'; fi",
        gate = ngterm_pty::GATE_VARIABLE,
    ));
    #[cfg(windows)]
    let command = Command::new("cmd.exe")
        .arg("/d")
        .arg("/c")
        .raw_arg(format!("echo ran> \"{marker}\""));
    std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| key.to_str().is_some_and(|key| key.starts_with("NGTERM_")))
        .fold(command, Command::env_remove)
}

fn wait_for(marker: &Path) -> Option<String> {
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(marker)
            && text.ends_with('\n')
        {
            return Some(text.trim().to_owned());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[test]
fn a_gated_child_runs_only_once_released() -> TestResult {
    let dir = tempfile::tempdir()?;
    let marker = dir.path().join("marker");
    let (Spawned { master, mut child }, gate) = ngterm_pty::spawn_gated(&marking(&marker), Size::cells(24, 80))?;
    std::thread::sleep(HELD);
    assert!(!marker.exists(), "the child ran before its gate was released");
    gate.release()?;
    assert_eq!(wait_for(&marker).as_deref(), Some("ran"));
    child.wait()?;
    drop(master);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_gate_dropped_unreleased_never_lets_the_child_run() -> TestResult {
    let dir = tempfile::tempdir()?;
    let marker = dir.path().join("marker");
    let (Spawned { master, mut child }, gate) = ngterm_pty::spawn_gated(&marking(&marker), Size::cells(24, 80))?;
    drop(gate);
    assert_eq!(wait_for(&marker).as_deref(), Some("closed"));
    child.wait()?;
    drop(master);
    Ok(())
}

#[cfg(unix)]
#[test]
fn passing_a_gate_needs_its_descriptor() {
    // the test process has no gate: the variable is unset or names nothing it was given
    if std::env::var_os(ngterm_pty::GATE_VARIABLE).is_none() {
        let err = ngterm_pty::pass_gate().expect_err("no gate to pass");
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }
}
