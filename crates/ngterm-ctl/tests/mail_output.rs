//! The commands that take mail out of a mailbox (`msg read --ack` and `agent mail`), built, with a real pipe or socket
//! as their output: a command that nobody can hear takes no mail. The app is an in-process control server with one
//! mailbox.

#[expect(dead_code, reason = "the helpers the other tests use and this one does not")]
mod support;

use std::io::{self, PipeReader, PipeWriter, Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use ngterm_host::fakes::FakeMainLoop;
use ngterm_proto::{Request, Response};
use ngterm_server::Reply;
use serde_json::json;
use support::{NGTERMCTL, Server, TestResult, isolated, serve_on, short_dir};
use tempfile::TempDir;

const PATIENCE: Duration = Duration::from_secs(20);
/// Less than the 5 s after which a hook gives up a request with no answer.
const BEFORE_THE_HOOK_GIVES_UP: Duration = Duration::from_secs(3);
const READ: &[&str] = &["msg", "read", "--ack", "--as", "S:P"];
const WAIT: &[&str] = &["msg", "read", "--ack", "--wait", "--as", "S:P"];
const HOOK: &[&str] = &["agent", "mail", "claude", "--as", "S:P"];
const WAITING_HOOK: &[&str] = &["agent", "mail", "claude", "--wait", "--as", "S:P"];

/// The pane's mailbox, its commands reported to the test. A command whose name is in `held` waits for the test.
struct App {
    server: Server<Vec<&'static str>>,
    commands: Receiver<String>,
    release: Sender<()>,
    dir: TempDir,
}

impl App {
    fn start(mail: Vec<&'static str>, held: &'static [&'static str]) -> TestResult<Self> {
        let dir = short_dir()?;
        let (report, commands) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let released = std::sync::Mutex::new(released);
        let answer = move |mail: &mut Vec<&'static str>, request: Request| -> Reply {
            let name = serde_json::to_value(request.cmd).unwrap_or_default();
            let name = name.as_str().unwrap_or_default().to_owned();
            let holds = held.contains(&name.as_str());
            let _ = report.send(name.clone());
            if holds && let Ok(released) = released.lock() {
                let _ = released.recv_timeout(PATIENCE);
            }
            if name != "msg.read" {
                return Response::with_result(json!({})).into();
            }
            let taken: Vec<_> = std::mem::take(mail);
            let messages: Vec<_> = taken
                .iter()
                .map(|body| json!({"id": body, "to": "S:P", "ts": 1, "body": body}))
                .collect();
            Response::with_result(json!({"messages": messages, "acked": taken, "remaining": 0})).into()
        };
        Ok(Self {
            server: serve_on(&dir.path().join("ngterm.sock"), FakeMainLoop::spawn(mail)?, answer)?,
            commands,
            release,
            dir,
        })
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = isolated(NGTERMCTL, self.dir.path());
        command
            .env("CLAUDE_CODE_ENTRYPOINT", "cli")
            .args(args)
            .arg("--socket")
            .arg(self.socket())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    fn socket(&self) -> PathBuf {
        self.dir.path().join("ngterm.sock")
    }

    fn read_by_a_new_reader(&self) -> TestResult<String> {
        let output = self.command(READ).stdout(Stdio::piped()).output()?;
        Ok(String::from_utf8(output.stdout)?)
    }

    /// The names of the commands that came until now.
    fn seen(&self) -> Vec<String> {
        self.commands.try_iter().collect()
    }
}

/// Starts `command` as an agent starts a hook, with a payload that takes mail. `msg read` does not look at it.
fn start(command: &mut Command) -> TestResult<Child> {
    let mut child = command.spawn()?;
    // a command can end before the payload comes
    let _ = child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(br#"{"hook_event_name":"Stop"}"#);
    Ok(child)
}

/// A pipe with no reader. A child that another test starts can hold a copy of the reader for a short time, so this
/// writes until the pipe refuses it.
fn closed_pipe() -> TestResult<PipeWriter> {
    let (reader, mut writer) = io::pipe()?;
    drop(reader);
    let deadline = Instant::now() + PATIENCE;
    while writer.write(b"x").is_ok() {
        if Instant::now() > deadline {
            return Err("the pipe still has a reader".into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(writer)
}

/// The status of a command that must end without help.
fn ended(mut child: Child) -> TestResult<ExitStatus> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() > deadline {
            child.kill()?;
            child.wait()?;
            return Err("the command did not end".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn read_all(mut pipe: PipeReader) -> TestResult<String> {
    let mut text = String::new();
    pipe.read_to_string(&mut text)?;
    Ok(text)
}

/// The end of each command that prints to a closed standard output.
fn is_broken_pipe(status: ExitStatus) -> bool {
    #[cfg(unix)]
    return std::os::unix::process::ExitStatusExt::signal(&status) == Some(libc::SIGPIPE);
    #[cfg(windows)]
    return status.code() == Some(101);
}

#[test]
fn a_command_whose_output_is_closed_takes_no_mail() -> TestResult {
    for args in [READ, WAIT, HOOK] {
        let app = App::start(vec!["m1"], &[])?;
        let (errors, stderr) = io::pipe()?;
        let status = ended(start(app.command(args).stdout(closed_pipe()?).stderr(stderr))?)?;
        assert!(is_broken_pipe(status), "{args:?}: {status}");
        if cfg!(unix) {
            assert_eq!(read_all(errors)?, "", "{args:?}");
        }
        assert_eq!(app.seen(), [""; 0], "{args:?}");
        assert!(app.read_by_a_new_reader()?.contains("m1"), "{args:?}");
    }
    Ok(())
}

#[test]
fn a_wait_ends_after_its_output_closes() -> TestResult {
    let app = App::start(vec![], &[])?;
    let (reader, writer) = io::pipe()?;
    let child = start(app.command(WAIT).stdout(writer))?;
    assert_eq!(app.commands.recv_timeout(PATIENCE)?, "msg.read");
    drop(reader);
    let status = ended(child)?;
    assert!(is_broken_pipe(status), "{status}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_wait_whose_output_is_a_socket_ends_after_the_other_end_closes() -> TestResult {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    let app = App::start(vec![], &[])?;
    let (ours, theirs) = UnixStream::pair()?;
    // this end can still read what the command prints
    ours.shutdown(std::net::Shutdown::Write)?;
    let child = start(app.command(WAIT).stdout(OwnedFd::from(theirs)))?;
    for _ in 0..2 {
        assert_eq!(app.commands.recv_timeout(PATIENCE)?, "msg.read");
    }
    drop(ours);
    let status = ended(child)?;
    assert!(is_broken_pipe(status), "{status}");
    Ok(())
}

#[test]
fn a_command_hangs_up_when_its_output_closes_before_the_answer() -> TestResult {
    for args in [READ, WAIT, HOOK] {
        let app = App::start(vec![], &["msg.read"])?;
        let (reader, writer) = io::pipe()?;
        let child = start(app.command(args).stdout(writer))?;
        assert_eq!(app.commands.recv_timeout(PATIENCE)?, "msg.read");
        drop(reader);
        let closed = Instant::now();
        let status = ended(child)?;
        assert!(is_broken_pipe(status), "{args:?}: {status}");
        // a hook that gives up ends in the same way
        assert!(
            closed.elapsed() < BEFORE_THE_HOOK_GIVES_UP,
            "{args:?}: {:?}",
            closed.elapsed()
        );
        app.release.send(())?;
    }
    Ok(())
}

#[test]
fn a_waiting_hook_whose_error_output_is_closed_ends_and_takes_no_mail() -> TestResult {
    let app = App::start(vec!["m1"], &[])?;
    let status = ended(start(app.command(WAITING_HOOK).stderr(closed_pipe()?))?)?;
    assert_eq!(status.code(), Some(0));
    assert_eq!(app.seen(), [""; 0]);
    assert!(app.read_by_a_new_reader()?.contains("m1"));
    Ok(())
}

#[test]
fn a_waiting_hook_hands_its_mail_over_before_an_app_that_does_not_answer_takes_the_status() -> TestResult {
    let app = App::start(vec!["m1"], &["session.status"])?;
    let (mut reader, writer) = io::pipe()?;
    let mut command = app.command(WAITING_HOOK);
    command.env("NGTERM_SESSION_ID", "S").stderr(writer);
    let child = start(&mut command)?;
    drop(command);
    assert_eq!(app.commands.recv_timeout(PATIENCE)?, "msg.read");
    assert_eq!(app.commands.recv_timeout(PATIENCE)?, "session.status");
    let mut mail = [0; 256];
    let started = Instant::now();
    let length = reader.read(&mut mail)?;
    assert!(String::from_utf8_lossy(&mail[..length]).contains("ngterm mail:"));
    assert!(started.elapsed() < BEFORE_THE_HOOK_GIVES_UP, "{:?}", started.elapsed());
    app.release.send(())?;
    assert_eq!(ended(child)?.code(), Some(2));
    drop(app.server);
    Ok(())
}

#[test]
fn a_file_and_the_null_device_get_the_mail() -> TestResult {
    let app = App::start(vec!["m1"], &[])?;
    let path = app.dir.path().join("mail");
    let status = ended(start(app.command(WAIT).stdout(std::fs::File::create(&path)?))?)?;
    assert!(status.success(), "{status}");
    assert!(std::fs::read_to_string(&path)?.contains("m1"));

    let app = App::start(vec!["m1"], &[])?;
    let status = ended(start(&mut app.command(WAIT))?)?;
    assert!(status.success(), "{status}");
    assert_eq!(app.read_by_a_new_reader()?, "");
    Ok(())
}
