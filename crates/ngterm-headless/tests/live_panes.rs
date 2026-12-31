//! Live panes of a headless instance on a real `ngterm-session`, the one built beside `ngterm-headless` (cargo's own
//! build, or the one `E2E_BIN_DIR` names), each run in its own home, state, control socket and live-session namespace:
//!
//! - upstream #1025: closing a session hangs up the program its `--command` runs in a process group of its own, which
//!   a hangup of the shell's own group does not reach. A program that ignores the hangup survives a close, and only a
//!   restart ends it; the background jobs of the shell survive both;
//! - upstream #1043 and #1101: with another session's shell and program stopped (SIGSTOP), the tree's foreground,
//!   Duplicate as Companion, a restart, a close's hangup and the quit capture still read a session's program, since
//!   the session server keeps each pane's child itself and no listing waits on a stopped one;
//! - the update of a release install: a server of a release before the built id (`ngterm-session 0.2.14`) hands its
//!   sessions over to a relaunch on a session binary in the release layout, with no staged id. The debug build's
//!   `NGTERM_SESSION_PATH` names each build's copy.
//!
//! Unix only: Windows has no process groups or SIGSTOP, and a pane's console ends with its job object.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ngterm_server::endpoint::{self, Connection};
use serde_json::{Value, json};

mod support;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PATIENCE: Duration = Duration::from_secs(30);

struct Fixture {
    root: tempfile::TempDir,
    server: Option<Child>,
    /// The `ngterm-session` the debug build's override names, else the one beside `ngterm-headless`.
    session: Option<PathBuf>,
}

/// The `ngterm-session` built beside `ngterm-headless`.
fn built_session() -> PathBuf {
    let session = support::binary().with_file_name("ngterm-session");
    assert!(
        session.is_file(),
        "no {} beside ngterm-headless (build it with `cargo build -p ngterm-session`, or test with the workspace)",
        session.display()
    );
    session
}

impl Fixture {
    /// A headless instance serving its private socket, its live panes on the `ngterm-session` beside it.
    fn start() -> TestResult<Self> {
        built_session();
        let mut fixture = Self::prepare()?;
        fixture.launch()?;
        Ok(fixture)
    }

    /// The private root of an instance, not started yet.
    fn prepare() -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        let integration = root.path().join("ghostty/shell-integration");
        for file in [
            "bash/ghostty.bash",
            "zsh/.zshenv",
            "fish/vendor_conf.d/ghostty-shell-integration.fish",
        ] {
            let path = integration.join(file);
            std::fs::create_dir_all(path.parent().ok_or("no parent")?)?;
            std::fs::write(path, "")?;
        }
        std::fs::create_dir_all(root.path().join("home"))?;
        Ok(Self {
            root,
            server: None,
            session: None,
        })
    }

    /// Starts the instance and waits until it serves its control socket.
    fn launch(&mut self) -> TestResult {
        let root = &self.root;
        let home = root.path().join("home");
        let mut command = Command::new(support::binary());
        command
            .arg("--skip-agent-setup")
            .env_clear()
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("NGTERM_STATE_DIR", root.path().join("state"))
            .env("NGTERM_CONTROL_SOCKET", root.path().join("control.sock"))
            .env("GHOSTTY_RESOURCES_DIR", root.path().join("ghostty"))
            .env("PATH", "/usr/bin:/bin")
            .env("SHELL", "/bin/sh")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // child profiles belong to the same measurement as this test's profile
        command.envs(std::env::var_os("LLVM_PROFILE_FILE").map(|profile| ("LLVM_PROFILE_FILE", profile)));
        command.envs(
            self.session
                .as_ref()
                .map(|session| (ngterm_session::launch::EXECUTABLE_OVERRIDE, session)),
        );
        self.server = Some(command.spawn()?);
        let deadline = Instant::now() + PATIENCE;
        while endpoint::connect(&self.socket()).is_err() {
            let exited = self.server.as_mut().map(Child::try_wait).transpose()?.flatten();
            assert!(exited.is_none(), "headless exited before serving: {}", self.log());
            assert!(
                Instant::now() < deadline,
                "the control socket never opened: {}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    fn socket(&self) -> PathBuf {
        self.root.path().join("control.sock")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.root.path().join("state/ngterm.log")).unwrap_or_default()
    }

    fn namespace(&self) -> PathBuf {
        PathBuf::from(ngterm_core::live::socket_directory(&self.root.path().join("state")))
    }

    fn control(&self, request: &Value) -> TestResult<Value> {
        answer_on(self.send(request)?)
    }

    /// Sends `request` on a connection of its own, which the answer comes on.
    fn send(&self, request: &Value) -> TestResult<Connection> {
        let mut stream = endpoint::connect(&self.socket())?;
        stream.set_read_timeout(Some(PATIENCE))?;
        let mut bytes = serde_json::to_vec(request)?;
        bytes.push(b'\n');
        stream.write_all(&bytes)?;
        Ok(stream)
    }

    /// `request`'s result; a refusal fails the test.
    fn ok(&self, request: &Value) -> TestResult<Value> {
        let response = self.control(request)?;
        assert_eq!(response["ok"], true, "{request}: {response}");
        Ok(response["result"].clone())
    }

    /// A session whose `--command` is a script that writes its pid to a file, then becomes `sleep <seconds>`: its id
    /// and that pid.
    fn job_session(&self, name: &str, seconds: u32) -> TestResult<(String, i32)> {
        self.job_session_with(name, seconds, "")
    }

    /// [`Fixture::job_session`], the script running `prelude` first.
    fn job_session_with(&self, name: &str, seconds: u32, prelude: &str) -> TestResult<(String, i32)> {
        let pid_file = self.root.path().join(format!("{name}.pid"));
        let script = self.root.path().join(format!("{name}.sh"));
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n{prelude}\necho $$ > '{}'\nexec sleep {seconds}\n",
                pid_file.display()
            ),
        )?;
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        let created = self.ok(&json!({"cmd": "session.new",
                                       "args": {"name": name, "command": script.to_string_lossy()}}))?;
        let id = created["id"].as_str().ok_or("no session id")?.to_owned();
        let pid = eventually("the job's pid", || {
            std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse().ok())
        });
        Ok((id, pid))
    }

    /// Waits until the session `id`'s foreground argv in the tree is `expected`.
    fn await_foreground(&self, id: &str, expected: &[String], what: &str) {
        self.await_foreground_as(id, expected, what, |argv| argv);
    }

    /// [`Fixture::await_foreground`], each read passed through `shape` first.
    fn await_foreground_as(
        &self,
        id: &str,
        expected: &[String],
        what: &str,
        shape: impl Fn(Vec<String>) -> Vec<String>,
    ) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let read = self.ok(&json!({"cmd": "tree"})).ok().and_then(|tree| {
                let session = sessions(&tree).into_iter().find(|session| session["id"] == id)?;
                serde_json::from_value::<Vec<String>>(session["foreground"].clone()).ok()
            });
            let read = read.map(&shape);
            if read.as_deref() == Some(expected) {
                return;
            }
            assert!(Instant::now() < deadline, "{what}: the last read was {read:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// SIGTERM, as the system ends it, and the wait for its exit.
    fn quit(&mut self) -> TestResult {
        let mut server = self.server.take().ok_or("already quit")?;
        signal(i32::try_from(server.id())?, libc::SIGTERM);
        let deadline = Instant::now() + PATIENCE;
        while server.try_wait()?.is_none() {
            assert!(Instant::now() < deadline, "headless never quit");
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    /// The sessions the state directory saved, from every window.
    fn saved_sessions(&self) -> TestResult<Vec<Value>> {
        let mut saved = Vec::new();
        for entry in std::fs::read_dir(self.root.path().join("state/windows"))? {
            let file = entry?.path();
            if file.extension().is_some_and(|extension| extension == "json") {
                let window: Value = serde_json::from_str(&std::fs::read_to_string(file)?)?;
                saved.extend(sessions(&window));
            }
        }
        Ok(saved)
    }
}

impl Drop for Fixture {
    /// Ends the server and every live session of the namespace through that namespace's own server, then removes it.
    fn drop(&mut self) {
        if let Some(mut server) = self.server.take() {
            let _ = server.kill();
            let _ = server.wait();
        }
        let namespace = self.namespace();
        let client = ngterm_session::client::Client::new(&namespace);
        if let Ok(Some(mut api)) = client.api()
            && let Ok(records) = api.list()
        {
            let names: Vec<String> = records.into_iter().map(|record| record.name).collect();
            let _ = api.kill(&names, true);
        }
        remove_once_free(&namespace);
    }
}

/// Removes the namespace once its server, which stops by itself within its idle grace after its last session went,
/// let go of its lock: a lock file removed under a listening server would let a second one bind.
fn remove_once_free(namespace: &Path) {
    let deadline = Instant::now() + ngterm_session::server::lifecycle::IDLE_GRACE + PATIENCE;
    let lock = namespace.join(ngterm_session::endpoint::LOCK_FILE_NAME);
    loop {
        let free = match std::fs::File::open(&lock) {
            Ok(file) => file.try_lock().is_ok(),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        };
        if free {
            let _ = std::fs::remove_dir_all(namespace);
            return;
        }
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Every object with an `id` and a `cwd` under `value`: the sessions of a tree or of a saved window.
fn sessions(value: &Value) -> Vec<Value> {
    match value {
        Value::Object(map) if map.contains_key("id") && map.contains_key("cwd") => vec![value.clone()],
        Value::Object(map) => map.values().flat_map(sessions).collect(),
        Value::Array(items) => items.iter().flat_map(sessions).collect(),
        _ => Vec::new(),
    }
}

fn answer_on(stream: Connection) -> TestResult<Value> {
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

fn eventually<T>(what: &str, mut read: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(value) = read() {
            return value;
        }
        assert!(Instant::now() < deadline, "never came: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn signal(pid: i32, signal: i32) {
    // SAFETY: the signal targets only a process this test started.
    assert_eq!(unsafe { libc::kill(pid, signal) }, 0, "signal {signal} to {pid}");
}

/// Whether `pid` still runs: a zombie, which waits only for its parent's wait, has ended.
fn runs(pid: i32) -> bool {
    // SAFETY: a signal 0 only checks the pid.
    if unsafe { libc::kill(pid, 0) } != 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    if let Ok(stat) = std::fs::read(format!("/proc/{pid}/stat"))
        && let Some(close) = stat.iter().rposition(|byte| *byte == b')')
    {
        return stat.get(close + 2) != Some(&b'Z');
    }
    true
}

fn ended(pid: i32) {
    eventually(&format!("the end of {pid}"), || (!runs(pid)).then_some(()));
}

fn group_of(pid: i32) -> i32 {
    // SAFETY: getpgid only reads the process table.
    unsafe { libc::getpgid(pid) }
}

/// The pid of the live session `token`'s shell, from the namespace's own server.
fn shell_of(fixture: &Fixture, token: &str) -> TestResult<i32> {
    let (mut api, name) = live_session(fixture, token)?;
    let record = api
        .list()?
        .into_iter()
        .find(|record| record.name == name)
        .ok_or("the session is not listed")?;
    Ok(record.leader_pid.ok_or("no shell")?)
}

/// The namespace's session server and the name of the live session behind pane `token`.
fn live_session(fixture: &Fixture, token: &str) -> TestResult<(ngterm_session::client::Api, String)> {
    let name = ngterm_core::live::daemon_name(uuid::Uuid::parse_str(token)?);
    let api = ngterm_session::client::Client::new(fixture.namespace())
        .api()?
        .ok_or("no live session server")?;
    Ok((api, name))
}

/// Session `id`'s screen as its live session server holds it.
fn server_screen(fixture: &Fixture, id: &str) -> TestResult<ngterm_session::protocol::Screen> {
    let (mut api, name) = live_session(fixture, &pane_token(fixture, id)?)?;
    Ok(api.screen(&name, false)?)
}

fn pane_token(fixture: &Fixture, id: &str) -> TestResult<String> {
    let tree = fixture.ok(&json!({"cmd": "tree"}))?;
    let session = sessions(&tree)
        .into_iter()
        .find(|session| session["id"] == id)
        .ok_or("no such session")?;
    Ok(session["surfaces"][0]["paneID"].as_str().ok_or("no pane")?.to_owned())
}

#[test]
fn closing_a_session_hangs_up_the_command_program_in_its_own_group() -> TestResult {
    let fixture = Fixture::start()?;
    let (id, job) = fixture.job_session("closing", 6101)?;
    let shell = shell_of(&fixture, &pane_token(&fixture, &id)?)?;
    assert_ne!(group_of(job), group_of(shell), "the program runs in a group of its own");
    fixture.ok(&json!({"cmd": "session.close", "target": id}))?;
    ended(job);
    Ok(())
}

/// The rule of a closed terminal, as upstream: a close only hangs the program up.
#[test]
fn closing_a_session_leaves_a_command_program_that_ignores_the_hangup() -> TestResult {
    let fixture = Fixture::start()?;
    let (id, job) = fixture.job_session_with("ignoring", 6102, "trap '' HUP")?;
    let job = Survivor(job);
    let (api, name) = live_session(&fixture, &pane_token(&fixture, &id)?)?;
    fixture.ok(&json!({"cmd": "session.close", "target": id}))?;
    unlisted(api, &name);
    job.assert_lives_on();
    Ok(())
}

/// A restart replaces the program: what ignores the hangup is killed, and only then the new shell starts, which looks
/// for the old program first. The background job of the old shell gets no signal.
#[test]
fn a_restart_ends_the_program_before_the_new_shell_starts_and_keeps_a_background_job() -> TestResult {
    let fixture = Fixture::start()?;
    let background = fixture.root.path().join("background.pid");
    let prelude = format!(
        "set -m\nnohup sh -c 'echo $$ > \"$0\"; exec sleep 6112' '{}' </dev/null >/dev/null 2>&1 &\ntrap '' HUP",
        background.display()
    );
    let (id, program) = fixture.job_session_with("restarted", 6111, &prelude)?;
    let program = Survivor(program);
    let job = Survivor(eventually("the background job's pid", || {
        std::fs::read_to_string(&background).ok()?.trim().parse().ok()
    }));
    assert_ne!(
        group_of(job.0),
        group_of(program.0),
        "the job runs in a group of its own"
    );
    let seen = fixture.root.path().join("seen");
    // the login shell of the host runs the line, which is not always a POSIX one
    let line = format!(
        "sh -c 'if kill -0 {} 2>/dev/null; then echo runs; else echo gone; fi >\"{}\"'",
        program.0,
        seen.display()
    );

    fixture.ok(&json!({"cmd": "session.restart", "target": id, "args": {"pane": "left", "command": line}}))?;

    let state = eventually("what the new shell saw", || {
        std::fs::read_to_string(&seen).ok().filter(|text| text.ends_with('\n'))
    });
    assert_eq!(state, "gone\n", "the new shell met the old program");
    job.assert_lives_on();
    Ok(())
}

/// A process of a test that a pane's end leaves, ended when the test ends, however it ends.
struct Survivor(i32);

impl Survivor {
    /// It runs, and goes on to run for a while: a signal sent before this call has ended its process by then.
    fn assert_lives_on(&self) {
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            assert!(runs(self.0), "{} was ended", self.0);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Survivor {
    fn drop(&mut self) {
        if runs(self.0) {
            // SAFETY: the signal targets only a process this test started, which still runs.
            unsafe { libc::kill(self.0, libc::SIGKILL) };
        }
    }
}

/// Waits until the server of `api` lists no session `name`: its end is recorded.
fn unlisted(mut api: ngterm_session::client::Api, name: &str) {
    eventually(&format!("the end of the live session {name}"), || {
        let records = api.list().ok()?;
        records.iter().all(|record| record.name != name).then_some(())
    });
}

#[test]
fn a_stopped_session_leaves_another_sessions_program_readable() -> TestResult {
    let mut fixture = Fixture::start()?;
    // a raw terminal that no process reads keeps all typed input, as a canonical one does not on Linux
    let (stopped, stopped_job) = fixture.job_session_with("stopped", 6201, "stty raw -echo")?;
    let stopped_shell = shell_of(&fixture, &pane_token(&fixture, &stopped)?)?;
    let (running, job) = fixture.job_session("running", 6202)?;
    let program = vec!["sleep".to_owned(), "6202".to_owned()];
    // the shell first, so it cannot see its job stop and set the terminal back to canonical
    signal(stopped_shell, libc::SIGSTOP);
    signal(stopped_job, libc::SIGSTOP);
    // a raw terminal holds a few KiB; less than the session's input queue (1 MiB), so the rest stays queued
    fixture.ok(&json!({"cmd": "session.type", "target": stopped, "args": {"text": "x".repeat(256 * 1024)}}))?;

    fixture.await_foreground(&running, &program, "the tree's foreground");

    let copy = fixture.ok(&json!({"cmd": "session.companion.duplicate", "target": running}))?;
    let copy = copy["id"].as_str().ok_or("no companion id")?.to_owned();
    // the copy runs the program by its resolved path
    let by_name = |mut argv: Vec<String>| {
        if let Some(name) = argv
            .first()
            .and_then(|path| Path::new(path).file_name()?.to_str().map(str::to_owned))
        {
            argv[0] = name;
        }
        argv
    };
    fixture.await_foreground_as(&copy, &program, "the companion runs a copy", by_name);
    fixture.ok(&json!({"cmd": "session.close", "target": copy}))?;

    let (closing, closing_job) = fixture.job_session("closing", 6203)?;
    fixture.ok(&json!({"cmd": "session.close", "target": closing}))?;
    ended(closing_job);

    let restarted = fixture.ok(&json!({"cmd": "session.restart", "target": running, "args": {"pane": "left"}}))?;
    assert_eq!(restarted["restart"]["replayedArgv"], json!(program), "{restarted}");
    ended(job);
    fixture.await_foreground(&running, &program, "the restart runs the program again");

    fixture.quit()?;
    let saved = fixture.saved_sessions()?;
    let saved = saved
        .iter()
        .find(|session| {
            session["id"]
                .as_str()
                .is_some_and(|id| id.eq_ignore_ascii_case(&running))
        })
        .ok_or("the running session was not saved")?;
    assert_eq!(saved["foregroundCommand"], json!(program), "the quit capture: {saved}");
    Ok(())
}

/// A stopped process, which goes on when this is dropped.
struct Stopped(i32);

impl Stopped {
    fn new(pid: i32) -> Self {
        signal(pid, libc::SIGSTOP);
        Self(pid)
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        signal(self.0, libc::SIGCONT);
    }
}

fn parent_of(pid: i32) -> TestResult<i32> {
    let output = Command::new("ps")
        .args(["-o", "ppid=", "-p", &pid.to_string()])
        .output()?;
    Ok(String::from_utf8(output.stdout)?.trim().parse()?)
}

/// The session server is stopped while the scratch opens, so the first text comes before the scratch has a live session.
#[test]
fn text_typed_before_a_scratch_has_its_live_session_comes_before_later_text() -> TestResult {
    let fixture = Fixture::start()?;
    let (id, _) = fixture.job_session("scratched", 6103)?;
    let server = parent_of(shell_of(&fixture, &pane_token(&fixture, &id)?)?)?;
    let typed = fixture.root.path().join("typed");
    let line = |word: &str| {
        json!({"cmd": "session.type", "target": id,
               "args": {"pane": "scratch", "text": format!("echo {word} >> '{}'\n", typed.display())}})
    };
    let stopped = Stopped::new(server);
    fixture.ok(&json!({"cmd": "session.scratch", "target": id, "args": {"mode": "on"}}))?;
    let mut first = fixture.send(&line("first"))?;
    first.set_read_timeout(Some(Duration::from_millis(300)))?;
    assert!(
        first.read(&mut [0]).is_err(),
        "the command answered before the scratch had a shell to type into"
    );
    drop(stopped);
    first.set_read_timeout(Some(PATIENCE))?;
    let answer = answer_on(first)?;
    assert_eq!(answer["ok"], true, "{answer}");
    fixture.ok(&line("second"))?;
    let lines = eventually("both typed commands' lines", || {
        std::fs::read_to_string(&typed)
            .ok()
            .filter(|text| text.lines().count() == 2)
    });
    assert_eq!(lines, "first\nsecond\n");
    Ok(())
}

/// The session server of `fixture`, stopped, once each session of `ids` runs in it.
fn stop_server(fixture: &Fixture, ids: &[&str]) -> TestResult<Stopped> {
    let mut server = Err("no session".into());
    for id in ids {
        server = parent_of(shell_of(fixture, &pane_token(fixture, id)?)?);
    }
    Ok(Stopped::new(server?))
}

/// No kill reaches a server that does not answer, so the ends wait until it does. One that is in use again by then
/// stays: here a pane that was opened again on its own live session.
#[test]
fn sessions_closed_while_the_session_server_is_stopped_end_when_it_goes_on() -> TestResult {
    let fixture = Fixture::start()?;
    let (closed, closed_job) = fixture.job_session("closed", 6121)?;
    let (reopened, reopened_job) = fixture.job_session("reopened", 6122)?;
    let (kept, kept_job) = fixture.job_session("kept", 6123)?;
    let stopped = stop_server(&fixture, &[&closed, &reopened, &kept])?;
    fixture.ok(&json!({"cmd": "session.close", "target": reopened}))?;
    fixture.ok(&json!({"cmd": "recent.open"}))?;
    fixture.ok(&json!({"cmd": "session.close", "target": closed}))?;
    assert!(runs(closed_job), "a stopped server ended a session");
    drop(stopped);
    ended(closed_job);
    for job in [reopened_job, kept_job] {
        assert!(runs(job), "{job} was ended");
    }
    let (mut api, name) = live_session(&fixture, &pane_token(&fixture, &reopened)?)?;
    assert!(api.list()?.iter().any(|record| record.name == name));
    Ok(())
}

/// The state files hold no end that waits: the next start finds the session as an orphan, which it leaves for Recent
/// Closed.
#[test]
fn a_session_closed_while_the_server_is_stopped_is_an_orphan_after_a_quit() -> TestResult {
    let mut fixture = Fixture::start()?;
    let (closed, job) = fixture.job_session("closed", 6131)?;
    let name = live_session(&fixture, &pane_token(&fixture, &closed)?)?.1;
    let stopped = stop_server(&fixture, &[&closed])?;
    fixture.ok(&json!({"cmd": "session.close", "target": closed}))?;
    fixture.quit()?;
    drop(stopped);
    fixture.launch()?;
    let listed = fixture.ok(&json!({"cmd": "live.list"}))?;
    let entries = listed["live"]["entries"].as_array().ok_or("no entries")?;
    let row = entries
        .iter()
        .find(|row| row["daemon"] == json!(name))
        .ok_or("not listed")?;
    assert_eq!(row["state"], "orphan", "{row}");
    assert!(runs(job));
    fixture.ok(&json!({"cmd": "recent.open"}))?;
    let shell = shell_of(&fixture, &pane_token(&fixture, &closed)?)?;
    assert_eq!(json!(shell), row["leaderPID"], "it opens on the live session it had");
    Ok(())
}

/// A copy of `session` as `<root>/<name>/bin/ngterm-session`, renamed into place, with `id` staged beside it as
/// `scripts/stage.sh` stages it, or none, as the release packages carry none; the copy. A child writes it, so no child
/// another test forks meanwhile holds it open for writing (`fakes::copy_executable`).
fn copy_build(root: &Path, name: &str, session: &Path, id: Option<&str>) -> TestResult<PathBuf> {
    let copy = root.join(name).join("bin/ngterm-session");
    std::fs::create_dir_all(copy.parent().ok_or("no parent")?)?;
    let temporary = copy.with_extension("new");
    ngterm_host::fakes::copy_executable(session, &temporary)?;
    std::fs::rename(&temporary, &copy)?;
    if let Some(id) = id {
        ngterm_session::build_id::Staged::write_beside(&copy, id)?;
    }
    Ok(copy)
}

/// The pid and build of the namespace's running server.
fn serving(fixture: &Fixture) -> TestResult<(u32, String)> {
    let api = ngterm_session::client::Client::new(fixture.namespace())
        .api()?
        .ok_or("no live session server")?;
    Ok((api.welcome.pid, api.welcome.build))
}

/// Waits until session `id`'s screen holds `needle`.
fn screen_shows(fixture: &Fixture, id: &str, needle: &str) {
    eventually(&format!("{needle:?} on the screen of {id}"), || {
        let text = fixture.ok(&json!({"cmd": "session.text", "target": id})).ok()?;
        text["text"].as_str()?.contains(needle).then_some(())
    });
}

#[test]
fn an_update_to_a_release_install_hands_the_live_sessions_over_with_the_alternate_screen() -> TestResult {
    const OLD_RELEASE: &str = "ngterm-session 0.2.14";
    if !cfg!(debug_assertions) {
        eprintln!("skipped: only a debug build reads NGTERM_SESSION_PATH");
        return Ok(());
    }
    let mut fixture = Fixture::prepare()?;
    let builds = fixture.root.path().to_owned();
    fixture.session = Some(copy_build(&builds, "old", &built_session(), Some(OLD_RELEASE))?);
    let new = copy_build(&builds, "release", &built_session(), None)?;
    fixture.launch()?;
    let pid_file = builds.join("kept.pid");
    let script = builds.join("kept.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nMARK=kept-over\necho $$ > '{}'\nprintf '\\033[?1049h\\033[Hon-the-alternate-screen\\n'\n\
             read line\necho \"got:$MARK:$line\"\nexec sleep 600\n",
            pid_file.display()
        ),
    )?;
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    let created =
        fixture.ok(&json!({"cmd": "session.new", "args": {"name": "kept", "command": script.to_string_lossy()}}))?;
    let id = created["id"].as_str().ok_or("no session id")?.to_owned();
    let program: i32 = eventually("the program's pid", || {
        std::fs::read_to_string(&pid_file).ok()?.trim().parse().ok()
    });
    screen_shows(&fixture, &id, "on-the-alternate-screen");
    assert!(
        server_screen(&fixture, &id)?.alternate,
        "the program runs on the alternate screen"
    );
    let (old_server, build) = serving(&fixture)?;
    assert_eq!(build, OLD_RELEASE);
    fixture.quit()?;

    fixture.session = Some(new);
    fixture.launch()?;
    let handed = eventually("the handoff in the log", || {
        fixture
            .log()
            .lines()
            .find(|line| line.contains("live sessions handed over to this build"))
            .map(str::to_owned)
    });
    assert!(handed.contains(&format!("from={OLD_RELEASE}")), "{handed}");
    let (new_server, build) = serving(&fixture)?;
    assert_ne!(new_server, old_server, "a server of the new build runs the sessions");
    assert_eq!(build, ngterm_session::build_id::built());
    assert!(runs(program), "the program runs on");
    let record: Value = serde_json::from_slice(&std::fs::read(fixture.root.path().join("state/session-build.json"))?)?;
    assert_eq!(
        (&record["id"], &record["handedOver"]),
        (&json!(ngterm_session::build_id::built()), &json!(true))
    );
    screen_shows(&fixture, &id, "on-the-alternate-screen");
    assert!(
        server_screen(&fixture, &id)?.alternate,
        "the handoff keeps the alternate screen"
    );
    fixture.ok(&json!({"cmd": "session.type", "target": id, "args": {"text": "typed\r"}}))?;
    screen_shows(&fixture, &id, "got:kept-over:typed");
    Ok(())
}
