//! Running a probe's command as a terminal would find it (upstream's `LoginShellProbe.swift`): through the user's
//! interactive login shell on Unix, straight from the process's environment on Windows, always with a deadline.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// How long the installers let a version probe run.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// How long a probe that was ended has to go, and a grandchild to close the output pipe.
const GRACE: Duration = Duration::from_millis(500);

/// Runs `"$@"` beside a watcher in the same process group, which ends the whole group when the pipe on stdin closes
/// with no line: its writer timed the probe out or is gone, however it ended. `kill 0` can reach no other group.
#[cfg(not(windows))]
const WATCHED: &str = r#"exec 3<&0 </dev/null
({ read -r line <&3 || kill -KILL 0; } >/dev/null 2>&1 &)
exec 3<&-
exec "$@""#;

/// The process group of a probe: it ends when this drops or this process ends, unless it is released first. A process
/// that left the group (`setsid`, job control in a startup file) stays.
#[cfg(not(windows))]
struct Tree(std::process::ChildStdin);

#[cfg(not(windows))]
impl Tree {
    fn release(mut self) {
        let _ = std::io::Write::write_all(&mut self.0, b"\n");
    }
}

#[cfg(windows)]
use ngterm_pty::CallersTree as Tree;

/// Runs `command` in `$SHELL` (else `/bin/sh`) with a hop through `/bin/sh`, so `command` is POSIX whatever the login
/// shell is: its stdout and exit status as [`output_within`] gives them. It runs in a session of its own, without the
/// caller's terminal, as upstream's app starts it.
#[cfg(not(windows))]
pub(super) fn run(
    command: &str,
    environment: &HashMap<String, String>,
    timeout: Duration,
) -> Option<(String, Option<ExitStatus>)> {
    let (child, tree) = start(command, environment)?;
    output_within(child, tree, timeout)
}

#[cfg(not(windows))]
fn start(command: &str, environment: &HashMap<String, String>) -> Option<(Child, Tree)> {
    let shell = environment
        .get("SHELL")
        .filter(|shell| !shell.is_empty())
        .map_or("/bin/sh", String::as_str);
    let hop = format!("exec /bin/sh -c {}", super::hooks_config::shell_quote(command));
    let mut watched = Command::new("/bin/sh");
    watched
        .args(["-c", WATCHED, "sh", shell, "-ilc", &hop])
        .stdin(Stdio::piped());
    // an interactive bash that is not in the terminal's foreground stops its whole process group, the caller with it
    ngterm_pty::leave_terminal(&mut watched);
    let mut child = capture(&mut watched, environment).spawn().ok()?;
    let tree = Tree(child.stdin.take()?);
    Some((child, tree))
}

/// Runs `cmd.exe args` without a window: its stdout and exit status as [`output_within`] gives them.
#[cfg(windows)]
pub(super) fn run_cmd(
    args: &[&str],
    environment: &HashMap<String, String>,
    timeout: Duration,
) -> Option<(String, Option<ExitStatus>)> {
    let (child, tree) = start(args, environment)?;
    output_within(child, tree, timeout)
}

#[cfg(windows)]
fn start(args: &[&str], environment: &HashMap<String, String>) -> Option<(Child, Tree)> {
    let mut command = Command::new("cmd.exe");
    command.args(args).stdin(Stdio::null());
    let no_window = windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    ngterm_pty::spawn_callers_tree(capture(&mut command, environment), no_window).ok()
}

/// `command` with `environment` for its whole environment, its stdout piped and its stderr dropped.
fn capture<'a>(command: &'a mut Command, environment: &HashMap<String, String>) -> &'a mut Command {
    command
        .env_clear()
        .envs(environment)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
}

/// The stdout of `child` and its exit status; past `timeout` its `tree` ends and the status is `None`.
fn output_within(mut child: Child, tree: Tree, timeout: Duration) -> Option<(String, Option<ExitStatus>)> {
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let status = exit_within(&mut child, timeout);
    if status.is_some() {
        tree.release();
    } else {
        drop(tree);
        if exit_within(&mut child, GRACE).is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    // a grandchild holding the pipe open would block the read: give it a bounded wait
    let bytes = join_with_deadline(reader, Instant::now() + GRACE).unwrap_or_default();
    Some((String::from_utf8_lossy(&bytes).into_owned(), status))
}

fn exit_within(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            exited => return exited.ok().flatten(),
        }
    }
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

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader};
    #[cfg(unix)]
    use std::os::fd::OwnedFd as OwnedPipe;
    #[cfg(windows)]
    use std::os::windows::io::OwnedHandle as OwnedPipe;
    use std::path::Path;
    use std::sync::mpsc;

    use super::*;
    use crate::test_shell::CHILD_DEADLINE;

    /// The whole environment of a probe. With `home` empty, no startup file of the user runs.
    fn environment(home: &Path) -> HashMap<String, String> {
        let root = std::env::var("SystemRoot").unwrap_or_default();
        let path = if cfg!(windows) {
            format!(r"{root}\System32")
        } else {
            "/usr/bin:/bin".to_owned()
        };
        HashMap::from([
            ("HOME".to_owned(), home.display().to_string()),
            ("PATH".to_owned(), path),
            ("SystemRoot".to_owned(), root),
        ])
    }

    /// The limit comes only when both processes run. Each holds the output pipe, which thus closes when both are gone.
    /// The test takes that pipe from the probe, as Windows lets only one thread read it.
    #[test]
    fn the_limit_of_a_probe_ends_each_process_of_it() {
        let home = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let (command, runs) = ("sleep 300 & echo both run; wait", "both run");
        #[cfg(windows)]
        let (command, runs) = (&["/D", "/C", "ping", "-n", "300", "127.0.0.1"], "127.0.0.1");
        let (mut child, tree) = start(command, &environment(home.path())).unwrap();
        let (no_output, _) = std::io::pipe().unwrap();
        let output = child.stdout.replace(OwnedPipe::from(no_output).into()).unwrap();
        let (sender, printed) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let lines = BufReader::new(output).lines().map_while(Result::ok);
            lines
                .inspect(|line| drop(sender.send(line.clone())))
                .flat_map(String::into_bytes)
                .collect()
        });
        while !printed.recv_timeout(CHILD_DEADLINE).unwrap().contains(runs) {}

        let (_, status) = output_within(child, tree, Duration::ZERO).unwrap();
        assert_eq!(status, None);
        assert!(
            join_with_deadline(reader, Instant::now() + CHILD_DEADLINE).is_some(),
            "the limit left a process of the probe"
        );
    }

    /// The processes of process group `group`.
    #[cfg(unix)]
    fn members(group: &str) -> std::io::Result<Vec<String>> {
        let listed = Command::new("ps").args(["-A", "-o", "pgid=,pid="]).output()?;
        assert!(listed.status.success(), "{listed:?}");
        Ok(String::from_utf8_lossy(&listed.stdout)
            .lines()
            .filter_map(|line| line.split_whitespace().collect::<Vec<_>>().try_into().ok())
            .filter(|[of, _]: &[&str; 2]| *of == group)
            .map(|[_, pid]| pid.to_owned())
            .collect())
    }

    #[cfg(unix)]
    #[test]
    fn a_probe_that_ends_in_time_leaves_what_it_started_and_no_watcher() {
        let home = tempfile::tempdir().unwrap();
        let command = "sleep 120 >/dev/null 2>&1 & echo $$ $!";
        let (stdout, status) = run(command, &environment(home.path()), CHILD_DEADLINE).unwrap();
        assert!(status.unwrap().success());
        let ids: Vec<&str> = stdout.split_whitespace().collect();
        let [group, started] = ids[..] else {
            panic!("{stdout}");
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut left = members(group).unwrap();
        while left.len() > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            left = members(group).unwrap();
        }
        assert_eq!(left, [started]);
        assert!(Command::new("kill").arg(started).status().unwrap().success());
    }
}
