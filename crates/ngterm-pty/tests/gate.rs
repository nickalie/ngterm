//! A child started held ([`ngterm_pty::spawn_gated`]) runs only once its gate is released, and never when the gate is
//! dropped unreleased. On Unix the child is a shell that waits on the gate's descriptor as a held program's runner
//! does; on Windows it is `cmd.exe`, whose main thread stays suspended.

use std::path::Path;
use std::time::{Duration, Instant};

use ngterm_pty::{Actor, ActorConfig, ActorHandle, Command, Master, Size, Spawned};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PATIENCE: Duration = Duration::from_secs(30);
const HELD: Duration = Duration::from_millis(500);

/// A child that writes `ran` (or, on Unix, `closed` when the gate closes unreleased) into `marker` once its gate lets
/// it run, the live ngterm's variables left out of its environment.
fn marking(marker: &Path) -> Command {
    let marker = marker.display().to_string();
    #[cfg(unix)]
    let command = Command::new("/bin/sh").arg("-c").arg(format!(
        "x=$(head -c1 \"/dev/fd/${gate}\" | od -An -c | tr -d ' \\n'); if [ -n \"$x\" ]; then echo ran > '{marker}'; else \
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

/// [`ngterm_pty::spawn_gated`] with ten more descriptors open, so that on Unix the gate is past descriptor 9, which
/// dash's `<&` refuses.
fn spawn_marking(marker: &Path) -> std::io::Result<(Spawned, ngterm_pty::Gate)> {
    #[cfg(unix)]
    let _low_descriptors = (0..10)
        .map(|_| std::fs::File::open("/dev/null"))
        .collect::<std::io::Result<Vec<_>>>()?;
    ngterm_pty::spawn_gated(&marking(marker), Size::cells(24, 80))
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

/// An actor that reads the terminal's output away, answering the cursor query a pseudoconsole asks before its child
/// runs (`PSEUDOCONSOLE_INHERIT_CURSOR`).
fn serve(master: Master) -> std::io::Result<ActorHandle> {
    let on_read = Box::new(|bytes: &[u8]| {
        if bytes.windows(4).any(|window| window == b"\x1b[6n") {
            vec![b"\x1b[1;1R".to_vec()]
        } else {
            Vec::new()
        }
    });
    Actor::spawn(ActorConfig::new("gate", master, on_read))
}

#[test]
fn a_gated_child_runs_only_once_released() -> TestResult {
    let dir = tempfile::tempdir()?;
    let marker = dir.path().join("marker");
    let (Spawned { master, mut child }, gate) = spawn_marking(&marker)?;
    let terminal = serve(master)?;
    std::thread::sleep(HELD);
    assert!(!marker.exists(), "the child ran before its gate was released");
    gate.release()?;
    assert_eq!(wait_for(&marker).as_deref(), Some("ran"));
    child.wait()?;
    terminal.child_exited();
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_gate_dropped_unreleased_never_lets_the_child_run() -> TestResult {
    let dir = tempfile::tempdir()?;
    let marker = dir.path().join("marker");
    let (Spawned { master, mut child }, gate) = spawn_marking(&marker)?;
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

/// What [`a_held_child_of_this_binary_passes_its_gate`] asks of the child it starts: `pass` or `closed`.
#[cfg(unix)]
const EXPECT: &str = "NGTERM_PTY_GATE_TEST_EXPECT";

/// In a child this binary started held (unset otherwise): pass the gate as a held program's runner does.
#[cfg(unix)]
#[test]
fn gate_child() {
    match std::env::var(EXPECT).as_deref() {
        Ok("pass") => ngterm_pty::pass_gate().unwrap(),
        Ok("closed") => assert_eq!(
            ngterm_pty::pass_gate().unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof
        ),
        _ => {}
    }
}

/// [`ngterm_pty::pass_gate`] in a held child, through the variable [`ngterm_pty::spawn_gated`] sets: a released gate
/// is passed, one dropped unreleased is not.
#[cfg(unix)]
#[test]
fn a_held_child_of_this_binary_passes_its_gate() -> TestResult {
    for expect in ["pass", "closed"] {
        let command = marking(Path::new("unused"));
        let command = Command {
            program: std::env::current_exe()?.into(),
            args: ["--exact", "gate_child", "--test-threads=1"]
                .into_iter()
                .map(Into::into)
                .collect(),
            ..command
        }
        .env(EXPECT, expect);
        let (Spawned { master, mut child }, gate) = ngterm_pty::spawn_gated(&command, Size::cells(24, 80))?;
        if expect == "pass" {
            gate.release()?;
        } else {
            drop(gate);
        }
        assert!(child.wait()?.success(), "the child failed to {expect} its gate");
        drop(master);
    }
    Ok(())
}
