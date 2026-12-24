//! Running a probe's command as a terminal would find it (upstream's `LoginShellProbe.swift`): through the user's
//! interactive login shell on Unix, straight from the process's environment on Windows, always with a deadline.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// How long a probe waits for its command.
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Runs `command` in `$SHELL` (else `/bin/sh`) with a hop through `/bin/sh`, so `command` is POSIX whatever the login
/// shell is: its stdout and exit status as [`run_with_timeout`] gives them.
#[cfg(not(windows))]
pub(super) fn run(
    command: &str,
    environment: &HashMap<String, String>,
    timeout: Duration,
) -> Option<(String, Option<ExitStatus>)> {
    let shell = environment
        .get("SHELL")
        .filter(|shell| !shell.is_empty())
        .map_or("/bin/sh", String::as_str);
    let hop = format!("exec /bin/sh -c {}", super::hooks_config::shell_quote(command));
    run_with_timeout(shell, &["-ilc", &hop], environment, timeout)
}

/// Runs `program args` with `environment`, stdin closed, stderr dropped, killing it past `timeout`: its
/// stdout and its exit status (`None` when it timed out); `None` when it could not start. On Unix it runs in a session
/// of its own, without the caller's terminal, as upstream's app starts it.
pub(super) fn run_with_timeout(
    program: &str,
    args: &[&str],
    environment: &HashMap<String, String>,
    timeout: Duration,
) -> Option<(String, Option<ExitStatus>)> {
    let mut command = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        &mut command,
        windows_sys::Win32::System::Threading::CREATE_NO_WINDOW,
    );
    // an interactive bash that is not in the terminal's foreground stops its whole process group, the caller with it
    #[cfg(unix)]
    // SAFETY: the hook makes one async-signal-safe call and allocates nothing.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut command, own_session);
    }
    let mut child = command
        .args(args)
        .env_clear()
        .envs(environment)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    // a grandchild holding the pipe open past the kill would block the read: give it a bounded wait
    let bytes = join_with_deadline(reader, Instant::now() + Duration::from_millis(500)).unwrap_or_default();
    Some((String::from_utf8_lossy(&bytes).into_owned(), status))
}

/// Moves the forked child into a session of its own, which has no controlling terminal.
#[cfg(unix)]
fn own_session() -> std::io::Result<()> {
    // SAFETY: `setsid` takes no argument and is async-signal-safe.
    if unsafe { libc::setsid() } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn join_with_deadline(handle: std::thread::JoinHandle<Vec<u8>>, deadline: Instant) -> Option<Vec<u8>> {
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    handle.join().ok()
}
