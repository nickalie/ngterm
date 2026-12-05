//! A session created with a hold ([`SessionSpec::hold`]) on real PTYs: its program runs once a client other than its
//! creator leads, at that client's size, or at the hold's bound with only its creator; a session killed while held
//! never runs it. On Unix the program starts through the binary's held runner.

#[expect(dead_code, reason = "the helpers serve every pane test")]
mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use ngterm_session::protocol::{GridSize, Managed, SessionSpec};
use ngterm_session::server::pane::{Pane, PaneConfig};
use support::{Client, TestResult, config, script};

const HELD: Duration = Duration::from_millis(500);
const LONG_HOLD: Duration = Duration::from_secs(3600);

fn held(name: &str, namespace: &Path, mut spec: SessionSpec, bound: Duration) -> PaneConfig {
    spec.hold = Some(bound);
    let mut config = config(name, namespace, spec);
    config.held_runner = Some(PathBuf::from(support::exe()));
    config
}

/// A script that writes `ran` and, on Unix, the terminal's rows and columns as it sees them.
fn report() -> SessionSpec {
    if cfg!(windows) {
        script("echo ran")
    } else {
        script("echo ran $(stty size)")
    }
}

#[test]
fn a_held_program_runs_once_another_client_leads_at_its_size() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(held("lead", dir.path(), report(), LONG_HOLD))?;
    let mut creator = Client::new(creator);
    let follower = Client::join(&pane, GridSize { cols: 70, rows: 20 }, None)?;
    std::thread::sleep(HELD);
    creator.drain();
    assert!(
        !creator.text().contains("ran"),
        "ran while only the creator led: {:?}",
        creator.text()
    );
    let viewer = Managed {
        nonce: "viewer".to_owned(),
        claim: true,
        reclaim: None,
    };
    let mut leader = Client::join(&pane, GridSize { cols: 90, rows: 25 }, Some(&viewer))?;
    if cfg!(windows) {
        leader.expect("ran");
    } else {
        leader.expect_line("ran 25 90");
    }
    drop(follower);
    Ok(())
}

#[test]
fn a_held_program_runs_at_its_bound_with_only_its_creator() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (_pane, creator) = Pane::spawn(held("bound", dir.path(), script("echo ran"), HELD))?;
    let mut creator = Client::new(creator);
    creator.expect("ran");
    Ok(())
}

#[test]
fn a_session_killed_while_held_never_runs_its_program() -> TestResult {
    let dir = tempfile::tempdir()?;
    let marker = dir.path().join("ran");
    let line = if cfg!(windows) {
        format!("echo ran> \"{}\"", marker.display())
    } else {
        format!("echo ran > '{}'", marker.display())
    };
    let (pane, creator) = Pane::spawn(held("killed", dir.path(), script(&line), LONG_HOLD))?;
    let mut creator = Client::new(creator);
    assert!(pane.kill(true)?, "the held session did not end");
    creator.finish();
    std::thread::sleep(HELD);
    assert!(!marker.exists(), "the program ran");
    Ok(())
}

/// `ngterm-session held -- <program>` started held, its gate released or dropped: its exit status.
#[cfg(unix)]
fn runner_status(program: &[&str], release: bool) -> Result<u32, Box<dyn std::error::Error>> {
    let command = ngterm_pty::Command::new(support::exe())
        .arg("held")
        .arg("--")
        .args(program.iter().copied());
    let (ngterm_pty::Spawned { master, mut child }, gate) =
        ngterm_pty::spawn_gated(&command, ngterm_pty::Size::cells(24, 80))?;
    if release {
        gate.release()?;
    } else {
        drop(gate);
    }
    let status = child.wait()?;
    drop(master);
    Ok(status.exit_code())
}

#[cfg(unix)]
#[test]
fn the_held_runner_reports_a_program_it_cannot_run() -> TestResult {
    assert_eq!(
        runner_status(&["/nonexistent/program"], true)?,
        127,
        "a missing program"
    );
    assert_eq!(runner_status(&["/"], true)?, 126, "a program that cannot run");
    assert_eq!(runner_status(&["/bin/true"], false)?, 1, "a gate closed unreleased");
    let missing = std::process::Command::new(support::exe())
        .args(["held", "--"])
        .status()?;
    assert_eq!(missing.code(), Some(2), "no program");
    Ok(())
}
