//! Starting a namespace's server on demand: a client that finds no server starts one detached from itself and waits
//! for its endpoint; of clients that race to start one, every one ends up connected to the same server.
//!
//! herdr: `src/server/autodetect.rs` (`is_server_listening_at`, `spawn_server_daemon`, `build_server_daemon_command`,
//! `wait_for_server_socket`, `auto_detect_launch`) and `src/platform/mod.rs` (`detach_server_daemon_command`,
//! `current_process_is_detached_server_daemon`) at `HERDR_REV` (`build/pins.env`), licensed under the Apache License
//! 2.0, modified. Kept: probe the endpoint, spawn `<exe> server` with stdio on the null device and detached per OS,
//! then poll the endpoint until it answers within a deadline; a stale endpoint counts as no server; the second of two
//! racing servers loses the bind and exits. Changed: the probe is a full handshake on the connection the caller then
//! keeps, so a server that stops between the probe and the caller's first request cannot be hit (herdr probes, then
//! reconnects); the server's argv names its namespace directory (`<exe> server <directory>`), so a namespace's server
//! is told from any other by its command line; a server this call started that exits before it is ready is started
//! again only when it lost the namespace to another server ([`super::EXIT_TAKEN`]) or stopped by itself, and reported
//! otherwise; once ready, the server this call started must report itself detached ([`super::CAPABILITY_DETACHED`]) or
//! it is stopped and the start fails, since it would end with its launcher; the child's environment drops the variables
//! of the live session the launcher may run in (`NGTERM_*`; an outer upstream agterm's `AGTERM_*` and its zmx's
//! `ZMX_*`; the isolation rule of AGENTS.md > Never touch the user's running ngterm); and the spawn itself is per OS
//! (the `linux`, `macos` and `windows` modules).
//!
//! # Builds
//!
//! A client expects the build staged beside the executable it would start, else the one it was built with itself
//! ([`StartOptions::build`], [`crate::build_id`]). A server of another build found, the client asks it once, on a
//! control connection, to hand its sessions over to that executable ([`crate::server::handoff`]), then connects again;
//! [`Connected::handoff`] says how that went, and a failed attempt is what the caller's reset offer stands on
//! (`ngterm-core`'s `build_record`). A server whose protocol refuses the client's role is asked the same; when that
//! fails the call fails ([`StartError::HandoffFailed`]). Once means once per process for that server and that expected
//! build: a failed attempt is remembered, and later calls report it without asking again, since an attempt can
//! disconnect the server's clients (`attempts.rs`). Another client process asking again is answered at once by the
//! server, which does not run a handoff it failed again and disconnects nobody for it ([`crate::server::handoff`]).
//! Only an app that starts asks for it again ([`StartOptions::again`], [`crate::client::Client::update`]).
//!
//! # Servers to retire
//!
//! A server that holds no session is asked, on a control connection, to retire, and the client starts its own, when
//! the server is of an earlier login than the client's ([`crate::login`], macOS only: sessions it would create there
//! fail), or of another build whose handoff failed: the session a reset ended comes back on the expected build. One
//! that holds sessions is connected to as it is, asked once per call; the sessions of one of an earlier login read as
//! on an earlier host (`crate::host`).
//!
//! # A launchd job on macOS 27 and later
//!
//! There a client starts the server as a launchd job of the user's GUI domain ([`job`]) and falls back to the spawn
//! when the job fails to load; the server it connects to is the one it started when the welcome names its job.
//!
//! # Private images on Windows
//!
//! A running executable cannot be replaced on Windows, so a server never runs from the staged binary there: each start
//! (and each handoff's replacement) runs a private copy in the namespace directory (`run\<binary's size, mtime and id>\
//! bin\ngterm-session.exe`, with the staged id beside it when it is the binary's), reused while the staged binary is
//! unchanged, and swept once no server runs it. Staging a new build then never meets a file in use.

#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(all(unix, not(target_os = "macos")))]
use linux as sys;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as sys;
#[cfg(target_os = "macos")]
pub use macos::responsible_pid;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

mod attempts;
pub mod job;

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::thread;
#[cfg(any(windows, test))]
use std::time::SystemTime;
use std::time::{Duration, Instant};

use crate::endpoint::{Endpoint, Stream, is_connection_closed_error};
use crate::protocol::{
    CAPABILITY_HANDOFF_REQUEST, Control, ControlError, ErrorCode, FramingError, HandoffRequest, HandoffResult, Hello,
    PROTOCOL_VERSION, RetireResult, Role, Welcome, read_frame, write_control, write_control_at,
};

use super::{CAPABILITY_DETACHED, EXIT_STOPPED, EXIT_TAKEN, HANDSHAKE_TIMEOUT};
use attempts::{ATTEMPTS, AttemptKey, Claim, Ticket};

/// How long a client waits for a server to become ready (herdr's `SERVER_READY_TIMEOUT`).
pub const READY_TIMEOUT: Duration = Duration::from_secs(15);

/// How often the endpoint is probed while a server starts (herdr's `SOCKET_POLL_INTERVAL`).
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// How long one probe waits for a busy endpoint (every Windows pipe instance taken).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

/// The least a probe waits to connect or for a welcome, however close its deadline: a zero wait would mean no
/// timeout at all to a Unix socket's receive timeout, and the pipe's default one to Windows' `WaitNamedPipe`.
const MIN_PROBE_WAIT: Duration = Duration::from_millis(10);

/// The prefixes of the variables a server's environment drops: the attach contract's and the session variables of
/// whatever live session the launcher runs in (ngterm's, or an outer upstream agterm's and the zmx session upstream
/// wraps its pane in), which mean nothing to the server and must not reach its sessions.
const STRIPPED_PREFIXES: [&str; 3] = ["NGTERM_", "AGTERM_", "ZMX_"];

/// How to start a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartOptions {
    /// The `ngterm-session` executable.
    pub executable: PathBuf,
    /// How long to wait for a server to become ready.
    pub timeout: Duration,
    /// The build a server must be, or be asked to hand its sessions over to `executable` ([`crate::build_id`]);
    /// `None` takes any server.
    pub build: Option<String>,
    /// How long a handoff's answer is waited for.
    pub handoff_timeout: Duration,
    /// The client's login session ([`crate::login::current`]): a server of an earlier one is retired when it holds no
    /// session.
    pub login: Option<i64>,
    /// Whether a server may start as a launchd job where this OS starts one ([`job::supported`]); `false` keeps the
    /// spawn.
    pub launchd: bool,
    /// Whether a server that remembers a failed handoff to `build` is asked one more time
    /// ([`super::handoff::asked_again`]), which disconnects its clients if the handoff fails again.
    pub again: bool,
}

impl StartOptions {
    /// Start `executable`, waiting up to [`READY_TIMEOUT`], expecting the build staged beside it
    /// ([`crate::build_id::expected`]: the built id for an executable with no staged id).
    #[must_use]
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        let executable = executable.into();
        Self {
            build: crate::build_id::expected(&executable),
            executable,
            timeout: READY_TIMEOUT,
            handoff_timeout: HANDOFF_TIMEOUT,
            login: crate::login::current(),
            launchd: true,
            again: false,
        }
    }
}

/// How long a client waits for a handoff's answer: what the server takes at most to answer
/// ([`super::handoff::ANSWER_WITHIN`]), and a margin for the request to reach it.
pub const HANDOFF_TIMEOUT: Duration = super::handoff::ANSWER_WITHIN.saturating_add(Duration::from_secs(30));

/// A handoff a call asked a server of another build for. The call's connection is to the server it found last: a later
/// server's when the one asked retired after the handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffAttempt {
    /// The server of build `from` handed its sessions over to a replacement of the expected build.
    Committed { from: String },
    /// It did not (it takes no handoff requests, the handoff failed before its commit, or its outcome is unknown):
    /// the old server kept its sessions, which predate the expected build.
    Failed { from: String, reason: String },
}

/// How a server was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnPath {
    /// A plain detached child (`setsid` on Unix; on Windows, outside any job).
    Detached,
    /// On Windows, inside a job: a child breaking away from it.
    Breakaway,
    /// On Windows, inside a job that refuses breakaway: created by WMI's `Win32_Process.Create`, outside the job.
    Wmi,
    /// On macOS 27 and later, a launchd job of the user's GUI domain ([`job`]).
    LaunchdJob,
}

impl fmt::Display for SpawnPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Detached => "detached",
            Self::Breakaway => "breakaway from the launcher's job",
            Self::Wmi => "WMI Win32_Process.Create",
            Self::LaunchdJob => "launchd job",
        })
    }
}

/// A server a call started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Started {
    pub pid: u32,
    pub path: SpawnPath,
}

/// A connection to a namespace's server, past its handshake.
#[derive(Debug)]
pub struct Connected {
    /// The connection, in the role its hello asked for.
    pub stream: Stream,
    pub welcome: Welcome,
    /// Every server this call started, in order: the one connected to among them when [`Connected::started_here`],
    /// the others lost the namespace to it or to a server another client started.
    pub spawned: Vec<Started>,
    /// The handoff this call asked for, having found a server of another build than [`StartOptions::build`].
    pub handoff: Option<HandoffAttempt>,
}

impl Connected {
    /// The server connected to, when this call started it.
    #[must_use]
    pub fn started_here(&self) -> Option<Started> {
        self.spawned
            .iter()
            .copied()
            .find(|started| started.pid == self.welcome.pid)
    }
}

/// Why no connection to a server could be made.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// Connecting failed for a reason other than no server listening (another user's server, an elevated one).
    #[error("could not connect to the ngterm-session server at {endpoint}: {source}")]
    Connect { endpoint: String, source: io::Error },
    /// The server answered something other than a welcome, or the connection broke in a way no stopping server causes.
    #[error("the ngterm-session server at {endpoint} broke the handshake: {source}")]
    Handshake { endpoint: String, source: FramingError },
    /// The server refused the hello (another protocol for a role that needs it equal, a role it does not serve).
    #[error("the ngterm-session server at {endpoint} (build {}, pid {}) refused the connection: {error}", .welcome.build, .welcome.pid)]
    Refused {
        endpoint: String,
        error: ControlError,
        welcome: Box<Welcome>,
        /// The server's protocol.
        protocol: u32,
    },
    /// The executable could not be started.
    #[error("could not start the ngterm-session server {executable}: {source}")]
    Spawn { executable: String, source: io::Error },
    /// The server this call started exited before it was ready, and not because another server holds the namespace.
    #[error(
        "the ngterm-session server started for {endpoint} exited before it was ready ({status}); \
         run `ngterm-session server <directory>` to see why"
    )]
    Exited { endpoint: String, status: String },
    /// The server this call started does not run detached from it, so it would end with its launcher; it was stopped.
    #[error(
        "the ngterm-session server started for {endpoint} (pid {pid}, {path}) is not detached from its launcher and \
         would end with it; it was stopped"
    )]
    NotDetached {
        endpoint: String,
        pid: u32,
        path: SpawnPath,
    },
    /// The server refused the client's protocol and could not hand its sessions over to the client's build: its
    /// sessions stay with it, and predate the client's build.
    #[error(
        "the ngterm-session server at {endpoint} (build {from}) speaks another protocol and could not hand its \
         sessions over to {build}: {reason}"
    )]
    HandoffFailed {
        endpoint: String,
        from: String,
        build: String,
        reason: String,
    },
    /// No server became ready in time.
    #[error("no ngterm-session server became ready at {endpoint} within {}s{last}", .timeout.as_secs_f32())]
    NotReady {
        endpoint: String,
        timeout: Duration,
        /// What the last probe found, as `: <reason>`, or empty.
        last: String,
    },
}

/// Connects to the server of `endpoint`'s namespace with `hello`, starting one when none answers, and waits up to
/// the options' timeout for it. Each probe's connect and handshake are cut to the time left before the deadline (but
/// never under 10 ms), so a server that accepts and stays silent ends the wait at the deadline; on Windows a handshake
/// cut short also waits for its pending read to be cancelled, at once in practice and for 1 s at most.
///
/// # Errors
///
/// Every [`StartError`]; a [`StartError::Refused`] carries the server's welcome.
pub fn connect_or_start(endpoint: &Endpoint, hello: &Hello, options: &StartOptions) -> Result<Connected, StartError> {
    // one name for all looks of the call: a look after the retire request finds the failed attempt and does not ask
    let asked = options.build.as_deref().map(|build| {
        if options.again {
            super::handoff::asked_again(build)
        } else {
            build.to_owned()
        }
    });
    past_retired(
        options.login,
        || of_any_build(endpoint, hello, options, asked.as_deref()),
        |pid| match request_retire(endpoint, options, pid) {
            Ok(()) => tracing::info!(
                pid,
                "retired a live session server of an earlier login or another build"
            ),
            Err(reason) => {
                tracing::warn!(pid, %reason, "a live session server of an earlier login or another build stays");
            }
        },
    )
}

/// The connection `look` makes once a server [`stays`], having asked each other one to `retire` on the way; a committed
/// handoff and the servers started on a pass left behind are the returned call's too.
fn past_retired(
    own: Option<i64>,
    mut look: impl FnMut() -> Result<Connected, StartError>,
    mut retire: impl FnMut(u32),
) -> Result<Connected, StartError> {
    let mut retired = None;
    let mut spawned = Vec::new();
    let mut handoff = None;
    loop {
        let mut connected = look()?;
        let pid = connected.welcome.pid;
        if stays(&connected, retired, own) {
            connected.spawned = spawned.into_iter().chain(connected.spawned).collect();
            connected.handoff = connected.handoff.or(handoff);
            return Ok(connected);
        }
        spawned.append(&mut connected.spawned);
        // a failed one is the next look's to report, when its server stays
        handoff = handoff.or(connected
            .handoff
            .take()
            .filter(|attempt| matches!(attempt, HandoffAttempt::Committed { .. })));
        // a retired server takes no connection after its decision, so a later look finds the next server; one that
        // refused is taken as it is
        drop(connected.stream);
        retire(pid);
        retired = Some(pid);
    }
}

/// Whether the server of `connected` is kept rather than asked to retire: it was asked once already (`retired`), this
/// call started it (a launchd job may do so in another login than `own`), or it is of this login and its handoff did
/// not fail.
fn stays(connected: &Connected, retired: Option<u32>, own: Option<i64>) -> bool {
    let replaceable = crate::login::is_earlier(connected.welcome.login, own)
        || matches!(connected.handoff, Some(HandoffAttempt::Failed { .. }));
    retired == Some(connected.welcome.pid) || connected.started_here().is_some() || !replaceable
}

/// [`connect_or_start`] without the login check, a handoff to the build of `options` asked for as `asked`.
fn of_any_build(
    endpoint: &Endpoint,
    hello: &Hello,
    options: &StartOptions,
    asked: Option<&str>,
) -> Result<Connected, StartError> {
    let (Some(build), Some(asked)) = (options.build.as_deref(), asked) else {
        return start(endpoint, hello, options);
    };
    let mut spawned = Vec::new();
    loop {
        if let Some(mut connected) = of_build(endpoint, hello, options, (build, asked), &mut spawned)? {
            connected.spawned = spawned.into_iter().chain(connected.spawned).collect();
            return Ok(connected);
        }
    }
}

/// One look at the server for a client expecting `build`: the connection when the server is of that build, once a
/// handoff was asked of it, or once an earlier attempt of this process on it failed (`attempts.rs`); `None` when
/// another caller's attempt on it ran meanwhile, and the caller looks again. The servers started on the way are added
/// to `spawned`. The handoff to `build` goes under the name `asked` ([`StartOptions::again`]).
fn of_build(
    endpoint: &Endpoint,
    hello: &Hello,
    options: &StartOptions,
    (build, asked): (&str, &str),
    spawned: &mut Vec<Started>,
) -> Result<Option<Connected>, StartError> {
    match start(endpoint, hello, options) {
        Ok(connected) if connected.welcome.build == build => Ok(Some(connected)),
        Ok(mut connected) => match ATTEMPTS.claim(attempt_key(endpoint, &connected.welcome, asked)) {
            Claim::Failed(reason) => {
                let from = connected.welcome.build.clone();
                connected.handoff = Some(HandoffAttempt::Failed { from, reason });
                Ok(Some(connected))
            }
            claim => {
                spawned.append(&mut connected.spawned);
                // the old server disconnects its clients for the handoff anyway
                drop(connected.stream);
                match claim {
                    Claim::Ask(ticket) => {
                        hand_over(endpoint, hello, options, (build, asked), &connected.welcome, ticket).map(Some)
                    }
                    _ => Ok(None),
                }
            }
        },
        Err(StartError::Refused {
            endpoint: at,
            error,
            welcome,
            ..
        }) if error.code == ErrorCode::ProtocolMismatch && welcome.build != build => {
            match ATTEMPTS.claim(attempt_key(endpoint, &welcome, asked)) {
                Claim::Ask(ticket) => hand_over(endpoint, hello, options, (build, asked), &welcome, ticket).map(Some),
                Claim::Failed(reason) => Err(StartError::HandoffFailed {
                    endpoint: at,
                    from: welcome.build,
                    build: build.to_owned(),
                    reason,
                }),
                Claim::Waited => Ok(None),
            }
        }
        Err(error) => Err(error),
    }
}

/// How many callers of [`connect_or_start`] in this process wait for another one's handoff attempt on the server at
/// `endpoint` to settle: a test racing an attempt holds its server's answer until a caller waits on it.
#[doc(hidden)]
#[must_use]
pub fn handoff_waiters(endpoint: &Endpoint) -> usize {
    ATTEMPTS.waiting(&endpoint.to_string())
}

/// The attempt to have the server of `welcome` at `endpoint` hand over to the build named `asked`.
fn attempt_key(endpoint: &Endpoint, welcome: &Welcome, asked: &str) -> AttemptKey {
    AttemptKey {
        endpoint: endpoint.to_string(),
        pid: welcome.pid,
        build: welcome.build.clone(),
        expected: asked.to_owned(),
    }
}

/// Asks the server of `old` for the handoff `ticket` reserved, then connects again: the attempt is judged by the
/// server serving then ([`attempt`]), and settles the ticket under the key of `old`. A server still refusing the
/// protocol fails the call ([`StartError::HandoffFailed`]); any other error leaves the attempt failed with the
/// request's reason, or its outcome unknown.
fn hand_over(
    endpoint: &Endpoint,
    hello: &Hello,
    options: &StartOptions,
    (build, asked): (&str, &str),
    old: &Welcome,
    mut ticket: Ticket<'_>,
) -> Result<Connected, StartError> {
    let requested = if takes_handoff(old) {
        request_handoff(endpoint, options, (build, asked))
    } else {
        Err(no_handoff())
    };
    if let Err(reason) = &requested {
        ticket.fail(reason.clone());
    }
    match start(endpoint, hello, options) {
        Ok(mut again) => {
            let attempt = attempt(old.build.clone(), build, &again.welcome, requested);
            ticket.settle(&attempt);
            again.handoff = Some(attempt);
            Ok(again)
        }
        Err(StartError::Refused {
            endpoint: at,
            error,
            welcome,
            ..
        }) if error.code == ErrorCode::ProtocolMismatch && welcome.build != build => {
            let reason = requested.err().unwrap_or_else(|| still_reports(&welcome.build));
            ticket.fail(reason.clone());
            Err(StartError::HandoffFailed {
                endpoint: at,
                from: old.build.clone(),
                build: build.to_owned(),
                reason,
            })
        }
        Err(error) => Err(error),
    }
}

/// Whether the server of `welcome` takes handoff requests.
pub(crate) fn takes_handoff(welcome: &Welcome) -> bool {
    welcome
        .capabilities
        .iter()
        .any(|capability| capability == CAPABILITY_HANDOFF_REQUEST)
}

fn no_handoff() -> String {
    format!("the server takes no handoff requests (no {CAPABILITY_HANDOFF_REQUEST})")
}

/// The attempt a handoff from the server of build `from` to `build` came to, by the server connected to after it
/// (`now`): the expected build serving means it committed, whatever the answer said (a connection lost before the
/// answer leaves it unknown, and the build read afterwards tells).
fn attempt(from: String, build: &str, now: &Welcome, requested: Result<(), String>) -> HandoffAttempt {
    if now.build == build {
        return HandoffAttempt::Committed { from };
    }
    let reason = requested.err().unwrap_or_else(|| still_reports(&now.build));
    HandoffAttempt::Failed { from, reason }
}

/// Why a handoff the server answered `ok` failed after all: `build` serves still.
fn still_reports(build: &str) -> String {
    format!("the server still reports build {build} after its handoff")
}

/// Ask the server of `endpoint`, on a control connection, to hand its sessions over to `options.executable` of
/// `build`, named `asked` in the request, and wait up to [`StartOptions::handoff_timeout`] for its answer.
///
/// # Errors
///
/// The handoff failed before its commit, or its answer did not come (the outcome is unknown), with the reason.
fn request_handoff(endpoint: &Endpoint, options: &StartOptions, (build, asked): (&str, &str)) -> Result<(), String> {
    let hello = Hello {
        role: Role::Control,
        build: build.to_owned(),
        capabilities: Vec::new(),
    };
    let deadline = Instant::now() + options.timeout;
    let mut stream = loop {
        match probe(endpoint, &hello, deadline) {
            Probe::Ready(stream, _) => break stream,
            Probe::Busy(_) if Instant::now() < deadline => thread::sleep(POLL_INTERVAL),
            Probe::Busy(reason) | Probe::Absent(reason) => return Err(format!("no server to ask: {reason}")),
            Probe::Failed(error) => return Err(error.to_string()),
        }
    };
    let request = HandoffRequest {
        import_exe: options.executable.to_string_lossy().into_owned(),
        expected_build: asked.to_owned(),
        expected_protocol: PROTOCOL_VERSION,
    };
    write_control(&mut stream, &Control::HandoffRequest(request))
        .map_err(|err| format!("the handoff request could not be sent: {err}"))?;
    let answer = exchange_within(stream, options.handoff_timeout, |stream| read_frame(stream)?.control())
        .map_err(|err| format!("the handoff's outcome is unknown: {err}"))?
        .1;
    match answer {
        Control::HandoffResult(HandoffResult(result)) => result.map_err(|error| error.message),
        other => Err(format!("the server answered the handoff request with {other:?}")),
    }
}

/// Ask the server of `endpoint`, on a control connection, to retire when it is still the one of `pid`: it stops when
/// it holds no session.
///
/// # Errors
///
/// It holds a session, predates the request (it closes the connection), another server serves now, or it could not be
/// asked, with the reason.
fn request_retire(endpoint: &Endpoint, options: &StartOptions, pid: u32) -> Result<(), String> {
    let hello = Hello {
        role: Role::Control,
        build: options.build.clone().unwrap_or_default(),
        capabilities: Vec::new(),
    };
    let deadline = Instant::now() + options.timeout;
    let mut stream = match probe(endpoint, &hello, deadline) {
        Probe::Ready(stream, welcome) if welcome.pid == pid => stream,
        Probe::Ready(_, welcome) => return Err(format!("another server serves now (pid {})", welcome.pid)),
        Probe::Busy(reason) | Probe::Absent(reason) => return Err(format!("no server to ask: {reason}")),
        Probe::Failed(error) => return Err(error.to_string()),
    };
    write_control(&mut stream, &Control::RetireRequest)
        .map_err(|err| format!("the retire request could not be sent: {err}"))?;
    let answer = exchange_within(stream, HANDSHAKE_TIMEOUT, |stream| read_frame(stream)?.control())
        .map_err(|err| format!("the server did not answer the retire request: {err}"))?
        .1;
    match answer {
        Control::RetireResult(RetireResult(result)) => result.map_err(|error| error.message),
        other => Err(format!("the server answered the retire request with {other:?}")),
    }
}

/// The server connection for `hello`, started when none answers (the [`connect_or_start`] without its build check).
fn start(endpoint: &Endpoint, hello: &Hello, options: &StartOptions) -> Result<Connected, StartError> {
    start_with(endpoint, hello, options, &Native)
}

/// What starts a server for [`start_with`]: [`Native`], or a test's.
trait Starter {
    /// Whether a server starts as a launchd job here ([`job::supported`]).
    fn launchd_supported(&self) -> bool;
    fn bootstrap(&self, job: &job::Job, directory: &Path, deadline: Instant) -> job::Outcome;
    fn spawn(&self, executable: &Path, directory: &Path) -> io::Result<Spawned>;
}

/// This system's start.
struct Native;

impl Starter for Native {
    fn launchd_supported(&self) -> bool {
        job::supported()
    }

    fn bootstrap(&self, job: &job::Job, directory: &Path, deadline: Instant) -> job::Outcome {
        job.bootstrap(directory, deadline)
    }

    fn spawn(&self, executable: &Path, directory: &Path) -> io::Result<Spawned> {
        spawn_server(executable, directory)
    }
}

/// How one [`start_with`] call started servers.
#[derive(Default)]
struct Starts {
    spawned: Vec<Started>,
    child: Option<Spawned>,
    /// The label of the job this call loaded, or may have loaded.
    job: Option<String>,
    job_tried: bool,
}

impl Starts {
    /// Starts a server for a namespace nobody serves, unless one this call started may still come: a job first where
    /// one is supported, then the spawn when that job failed to load.
    fn start(
        &mut self,
        endpoint: &Endpoint,
        options: &StartOptions,
        starter: &dyn Starter,
        deadline: Instant,
    ) -> Result<(), StartError> {
        if self.job.is_some() || !needs_start(endpoint, self.child.as_mut())? {
            return Ok(());
        }
        if !self.job_tried && options.launchd && starter.launchd_supported() {
            self.job_tried = true;
            self.job = submit_job(starter, &options.executable, endpoint, deadline);
            if self.job.is_some() {
                return Ok(());
            }
        }
        let child = starter
            .spawn(&options.executable, endpoint.directory())
            .map_err(|source| StartError::Spawn {
                executable: options.executable.display().to_string(),
                source,
            })?;
        self.spawned.push(Started {
            pid: child.pid(),
            path: child.path(),
        });
        self.child = Some(child);
        Ok(())
    }
}

/// Loads a job that starts the server of `endpoint`; its label when it loaded or may have loaded. The job's plist goes
/// in the namespace directory, made here as the server makes it. `launchctl` gets [`job::LAUNCHCTL_BUDGET`], cut to
/// the time left before `deadline`.
fn submit_job(starter: &dyn Starter, executable: &Path, endpoint: &Endpoint, deadline: Instant) -> Option<String> {
    let directory = endpoint.directory();
    let job = job::Job::new(executable, directory, job::current_umask());
    if let Err(error) = endpoint.prepare_directory() {
        tracing::error!(label = %job.label, %error, "no namespace directory for the live session server's launchd job; spawning the server");
        return None;
    }
    let budget = deadline.min(Instant::now() + job::LAUNCHCTL_BUDGET);
    match starter.bootstrap(&job, directory, budget) {
        job::Outcome::Succeeded => Some(job.label),
        job::Outcome::Uncertain => {
            tracing::error!(label = %job.label, "the live session server's launchd job did not load in time; waiting for it");
            Some(job.label)
        }
        job::Outcome::Failed(reason) => {
            tracing::error!(label = %job.label, %reason, "the live session server's launchd job failed; spawning the server");
            None
        }
    }
}

/// [`start`] with the servers started by `starter`.
fn start_with(
    endpoint: &Endpoint,
    hello: &Hello,
    options: &StartOptions,
    starter: &dyn Starter,
) -> Result<Connected, StartError> {
    let deadline = Instant::now() + options.timeout;
    let mut starts = Starts::default();
    loop {
        let last = match probe(endpoint, hello, deadline) {
            Probe::Ready(stream, welcome) => {
                return ready(endpoint, stream, *welcome, starts);
            }
            Probe::Absent(reason) => {
                starts.start(endpoint, options, starter, deadline)?;
                reason
            }
            Probe::Busy(reason) => reason,
            Probe::Failed(error) => return Err(*error),
        };
        if Instant::now() >= deadline {
            return Err(StartError::NotReady {
                endpoint: endpoint.to_string(),
                timeout: options.timeout,
                last: format!(": {last}"),
            });
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Connects to the server of `endpoint`'s namespace with `hello` if one runs, without starting one; `None` when none
/// answers.
///
/// # Errors
///
/// As [`connect_or_start`], but never a start's error; [`StartError::NotReady`] when the server stays busy (stopping,
/// silent, or every pipe instance taken) past `timeout`, which bounds the wait as [`connect_or_start`]'s does.
pub fn connect_existing(
    endpoint: &Endpoint,
    hello: &Hello,
    timeout: Duration,
) -> Result<Option<Connected>, StartError> {
    connect_existing_at(endpoint, hello, PROTOCOL_VERSION, timeout)
}

/// [`connect_existing`] with the hello in a frame of `protocol`, which the caller then speaks on the connection.
///
/// # Errors
///
/// As [`connect_existing`].
pub(crate) fn connect_existing_at(
    endpoint: &Endpoint,
    hello: &Hello,
    protocol: u32,
    timeout: Duration,
) -> Result<Option<Connected>, StartError> {
    let deadline = Instant::now() + timeout;
    loop {
        match probe_at(endpoint, hello, protocol, deadline) {
            Probe::Ready(stream, welcome) => {
                return Ok(Some(Connected {
                    stream,
                    welcome: *welcome,
                    spawned: Vec::new(),
                    handoff: None,
                }));
            }
            Probe::Absent(_) => return Ok(None),
            Probe::Failed(error) => return Err(*error),
            Probe::Busy(last) if Instant::now() >= deadline => {
                return Err(StartError::NotReady {
                    endpoint: endpoint.to_string(),
                    timeout,
                    last: format!(": {last}"),
                });
            }
            Probe::Busy(_) => thread::sleep(POLL_INTERVAL),
        }
    }
}

/// The connection found: checks that a server this call spawned outlives it, and counts the job's server among the
/// started ones when it is the one found.
fn ready(endpoint: &Endpoint, stream: Stream, welcome: Welcome, starts: Starts) -> Result<Connected, StartError> {
    let Starts {
        mut spawned,
        child,
        job,
        ..
    } = starts;
    spawned.extend(job_started(job.as_deref(), &welcome));
    let connected = Connected {
        stream,
        welcome,
        spawned,
        handoff: None,
    };
    if let Some(mut child) = child.filter(|child| child.pid() == connected.welcome.pid)
        && !connected
            .welcome
            .capabilities
            .iter()
            .any(|capability| capability == CAPABILITY_DETACHED)
    {
        child.terminate();
        return Err(StartError::NotDetached {
            endpoint: endpoint.to_string(),
            pid: child.pid(),
            path: child.path(),
        });
    }
    Ok(connected)
}

/// The server of `welcome` as started by this call, when it runs as the job this call loaded (`job`).
fn job_started(job: Option<&str>, welcome: &Welcome) -> Option<Started> {
    (job.is_some() && welcome.job.as_deref() == job).then_some(Started {
        pid: welcome.pid,
        path: SpawnPath::LaunchdJob,
    })
}

/// Whether a server must be started: none was yet, or the last one exited after losing the namespace to another
/// server (or stopping by itself before anyone connected).
///
/// # Errors
///
/// The last one exited for any other reason.
fn needs_start(endpoint: &Endpoint, child: Option<&mut Spawned>) -> Result<bool, StartError> {
    let Some(child) = child else {
        return Ok(true);
    };
    match child.try_exit() {
        None => Ok(false),
        Some(Exit::Status(status)) if restartable(status) => Ok(true),
        Some(Exit::Unknown) => Ok(true),
        Some(Exit::Status(status)) => Err(StartError::Exited {
            endpoint: endpoint.to_string(),
            status: status.to_string(),
        }),
    }
}

/// An exit after which another start may succeed: the namespace was taken, or the server stopped unused.
fn restartable(status: ExitStatus) -> bool {
    status
        .code()
        .is_some_and(|code| code == i32::from(EXIT_TAKEN) || code == i32::from(EXIT_STOPPED))
}

/// What one probe of the endpoint found.
enum Probe {
    /// A server answered with a welcome without error.
    Ready(Stream, Box<Welcome>),
    /// No server listens: nothing at the endpoint, or a stale socket.
    Absent(String),
    /// A server is there but did not answer: it is stopping, or busy.
    Busy(String),
    Failed(Box<StartError>),
}

/// Connects and exchanges the hello, each step cut to the time left before `deadline` ([`probe_wait`]).
fn probe(endpoint: &Endpoint, hello: &Hello, deadline: Instant) -> Probe {
    probe_at(endpoint, hello, PROTOCOL_VERSION, deadline)
}

/// [`probe`] with the hello in a frame of `protocol`.
fn probe_at(endpoint: &Endpoint, hello: &Hello, protocol: u32, deadline: Instant) -> Probe {
    let stream = match endpoint.connect_timeout(probe_wait(deadline, CONNECT_TIMEOUT)) {
        Ok(stream) => stream,
        Err(error) if is_absent(&error) => return Probe::Absent(error.to_string()),
        Err(error) if is_busy(&error) => return Probe::Busy(error.to_string()),
        Err(source) => {
            return Probe::Failed(Box::new(StartError::Connect {
                endpoint: endpoint.to_string(),
                source,
            }));
        }
    };
    match handshake(stream, hello, protocol, probe_wait(deadline, HANDSHAKE_TIMEOUT)) {
        Ok((stream, (welcome, protocol))) => match welcome.error.clone() {
            None => Probe::Ready(stream, Box::new(welcome)),
            Some(error) => Probe::Failed(Box::new(StartError::Refused {
                endpoint: endpoint.to_string(),
                error,
                welcome: Box::new(welcome),
                protocol,
            })),
        },
        Err(error) if is_stopping(&error) => Probe::Busy(format!("the server closed the connection: {error}")),
        Err(source) => Probe::Failed(Box::new(StartError::Handshake {
            endpoint: endpoint.to_string(),
            source,
        })),
    }
}

/// How long a probe's step waits: the time left before `deadline`, at most `cap` and at least [`MIN_PROBE_WAIT`].
fn probe_wait(deadline: Instant, cap: Duration) -> Duration {
    deadline
        .saturating_duration_since(Instant::now())
        .clamp(MIN_PROBE_WAIT, cap)
}

/// Sends `hello` in a frame of `protocol` and reads the welcome and the server's protocol, giving up after `timeout` (a hung server, or another process holding the
/// endpoint) with an I/O error a stopping server's also gives ([`is_stopping`]), with [`exchange_within`]'s late
/// window on Unix.
fn handshake(
    stream: Stream,
    hello: &Hello,
    protocol: u32,
    timeout: Duration,
) -> Result<(Stream, (Welcome, u32)), FramingError> {
    let hello = hello.clone();
    exchange_within(stream, timeout, move |stream| exchange_hello(stream, &hello, protocol))
}

/// Runs `exchange` on `stream` within `timeout`, the whole exchange together however many reads and writes it makes:
/// on Unix each of them waits only for the time left (the socket's send and receive timeouts, [`Deadlined`], cleared
/// again after a completed exchange), and past the deadline still takes what the socket gives at once for one more
/// `timeout`, so the exchange ends within about twice `timeout`; on Windows, whose pipes take no timeout, the exchange's pending I/O is cancelled
/// once the time is up (`windows::exchange_within`). The stream comes back only from a completed exchange; one that
/// failed or timed out is dropped, since a frame may be cut in it. The client library's api calls and attach run under
/// it too (`crate::client`).
///
/// # Errors
///
/// The exchange's own, or [`FramingError::Io`] when the timeout ran out.
pub(crate) fn exchange_within<T: Send + 'static>(
    stream: Stream,
    timeout: Duration,
    exchange: impl FnOnce(&mut Exchanging) -> Result<T, FramingError> + Send + 'static,
) -> Result<(Stream, T), FramingError> {
    #[cfg(unix)]
    {
        use interprocess::local_socket::traits::Stream as _;
        let mut deadlined = Deadlined {
            stream,
            deadline: Instant::now() + timeout,
            timeout,
            late_since: None,
        };
        let value = exchange(&mut deadlined)?;
        let Deadlined { stream, .. } = deadlined;
        super::set_recv_timeout(&stream, None);
        let _ = stream.set_send_timeout(None);
        Ok((stream, value))
    }
    #[cfg(windows)]
    {
        sys::exchange_within(stream, timeout, exchange)
    }
}

/// What an exchange ([`exchange_within`]) reads and writes: on Unix the stream held to the exchange's deadline, on
/// Windows the stream itself, whose exchange is cancelled at the deadline.
#[cfg(unix)]
pub(crate) type Exchanging = Deadlined;
#[cfg(windows)]
pub(crate) type Exchanging = Stream;

/// A Unix stream whose every read and write waits at most for the time left before one deadline, so a peer that
/// answers slowly, or a byte at a time, cannot stretch an exchange much past it. Past the deadline a read or write
/// still takes what the socket gives at once, for one more timeout from the first late one: a caller that was paused
/// (a stopped process) reads the answer that came in time.
#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct Deadlined {
    stream: Stream,
    deadline: Instant,
    /// The whole exchange's, for the error, and the length of the late window.
    timeout: Duration,
    /// When the first read or write after the deadline began.
    late_since: Option<Instant>,
}

#[cfg(unix)]
impl Deadlined {
    /// The time left before the deadline, at least a millisecond (a zero socket timeout would be none); a
    /// [`io::ErrorKind::TimedOut`] error once the late reads and writes have had their own timeout.
    fn left(&mut self) -> io::Result<Duration> {
        let now = Instant::now();
        if now >= self.deadline && now - *self.late_since.get_or_insert(now) >= self.timeout {
            return Err(self.timed_out());
        }
        Ok(self
            .deadline
            .saturating_duration_since(now)
            .max(Duration::from_millis(1)))
    }

    fn timed_out(&self) -> io::Error {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("the peer did not answer within {}s", self.timeout.as_secs_f32()),
        )
    }

    /// `result`, with a socket timeout reported as the peer's silence for the whole exchange.
    fn within<T>(&self, result: io::Result<T>) -> io::Result<T> {
        result.map_err(|error| {
            if matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) {
                self.timed_out()
            } else {
                error
            }
        })
    }
}

#[cfg(unix)]
impl io::Read for Deadlined {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.left()?;
        super::set_recv_timeout(&self.stream, Some(left));
        let read = self.stream.read(buf);
        self.within(read)
    }
}

#[cfg(unix)]
impl io::Write for Deadlined {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        use interprocess::local_socket::traits::Stream as _;
        let left = self.left()?;
        let _ = self.stream.set_send_timeout(Some(left));
        let written = self.stream.write(buf);
        self.within(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Sends `hello` in a frame of `protocol` and reads the welcome and the server's protocol.
fn exchange_hello(stream: &mut Exchanging, hello: &Hello, protocol: u32) -> Result<(Welcome, u32), FramingError> {
    write_control_at(stream, &Control::Hello(hello.clone()), protocol)?;
    let frame = read_frame(stream)?;
    match frame.control()? {
        Control::Welcome(welcome) => Ok((welcome, frame.protocol)),
        other => Err(FramingError::Malformed(format!("expected welcome.v1, got {other:?}"))),
    }
}

fn is_absent(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
}

fn is_busy(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) || is_connection_closed_error(error)
}

/// A handshake that broke the way a server stopping under it breaks it: closed, reset, or silent.
fn is_stopping(error: &FramingError) -> bool {
    match error {
        FramingError::Closed | FramingError::UnexpectedEof => true,
        FramingError::Io(error) => is_busy(error),
        _ => false,
    }
}

/// How a started server ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Status(ExitStatus),
    /// It ended, but its status could not be read: its parent cannot wait for it (as with `SIGCHLD` ignored), or on
    /// Windows a WMI start ended before its handle could be had.
    Unknown,
}

/// A server process this client started. Dropping it neither stops nor waits for the server: on Unix a thread
/// reaps it whenever it exits, so it never lingers as a zombie of a long-running launcher.
#[derive(Debug)]
pub struct Spawned {
    pid: u32,
    path: SpawnPath,
    process: sys::Process,
}

impl Spawned {
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    #[must_use]
    pub fn path(&self) -> SpawnPath {
        self.path
    }

    /// How the server ended, `None` while it runs.
    pub fn try_exit(&mut self) -> Option<Exit> {
        self.process.try_exit()
    }

    /// Stops the server at once.
    pub fn terminate(&mut self) {
        self.process.terminate(self.pid);
    }

    /// The server's process handle, when its start gave one: what an update handoff duplicates the sessions' handles
    /// into.
    #[cfg(windows)]
    #[must_use]
    pub fn process_handle(&self) -> Option<std::os::windows::io::BorrowedHandle<'_>> {
        self.process.handle()
    }
}

/// Starts `executable` with `args`, this process's environment and working directory, as a process of its own that
/// outlives this one and whatever session or job started it: a session of its own on Unix, detached and out of any
/// job on Windows (`CREATE_BREAKAWAY_FROM_JOB`, or WMI where a job refuses that), its stdio on the null device. Its pid.
///
/// # Errors
///
/// The process could not be started.
pub fn spawn_detached(executable: &Path, args: &[OsString]) -> io::Result<u32> {
    let command = ServerCommand {
        executable: executable.to_path_buf(),
        args: args.to_vec(),
        env: std::env::vars_os().collect(),
        cwd: None,
    };
    let (pid, _path, _process) = sys::spawn(&command)?;
    Ok(pid)
}

/// Starts `<executable> server <directory>` detached from this process, with stdio on the null device and the
/// environment of [`server_environment`]; no other descriptor or handle of this process reaches it. On Windows the
/// server runs a private copy of `executable` (module docs).
///
/// # Errors
///
/// The executable could not be started (on Windows: also when it could not be copied, or when breakaway from this
/// process's job is refused and WMI cannot start it either).
pub fn spawn_server(executable: &Path, directory: &Path) -> io::Result<Spawned> {
    #[cfg(windows)]
    let image = private_image(executable, directory)?;
    #[cfg(not(windows))]
    let image = executable.to_path_buf();
    let command = ServerCommand::new(&image, directory);
    let (pid, path, process) = sys::spawn(&command)?;
    Ok(Spawned { pid, path, process })
}

/// Starts an update handoff's replacement server from `executable` for the namespace `directory`, detached as
/// [`spawn_server`] starts a server: `<executable> server <directory> --handoff-import <channel> <token>`.
///
/// # Errors
///
/// As [`spawn_server`].
pub fn spawn_import(executable: &Path, directory: &Path, channel: &Path, token: &str) -> io::Result<Spawned> {
    #[cfg(windows)]
    let image = private_image(executable, directory)?;
    #[cfg(not(windows))]
    let image = executable.to_path_buf();
    let mut command = ServerCommand::new(&image, directory);
    command.args.extend([
        OsString::from(super::handoff::IMPORT_FLAG),
        channel.as_os_str().to_owned(),
        OsString::from(token),
    ]);
    let (pid, path, process) = sys::spawn(&command)?;
    Ok(Spawned { pid, path, process })
}

/// The directory of a namespace's private server images.
#[cfg(any(windows, test))]
const IMAGES: &str = "run";

/// A private copy of `executable` in the namespace `directory` (module docs): `run\<size>-<mtime>-<id hash>\bin\
/// <file>`, with the staged id beside it, written for the copy, when that id is the executable's own. A copy without
/// one reports the id it was built with. This process can be of another build (the old server of a handoff), so it
/// never writes an id of its own there.
/// An existing copy of the same binary is reused; copies no server runs any more are removed first. A copy is made
/// under a temporary name and renamed into place, so racing starts each end up with a whole one; one made while the
/// executable changed (between the stat taken before its id was read and the one after the copy) is thrown away and
/// made again.
///
/// # Errors
///
/// The executable could not be read or copied (or kept changing).
#[cfg(any(windows, test))]
fn private_image(executable: &Path, directory: &Path) -> io::Result<PathBuf> {
    use crate::build_id::{Staged, Stat};

    let images = directory.join(IMAGES);
    let file = executable
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the server executable names no file"))?;
    for _ in 0..3 {
        // the stat first: the id read, the copy made and the stat after all fall in one window where the binary
        // stayed the same, so the id written beside the copy is the copied binary's
        let before = Stat::of(executable)?;
        let id = Staged::beside(executable).and_then(|staged| staged.id_of(before));
        let key = format!(
            "{}-{}-{}",
            before.size,
            before.modified,
            ngterm_core::live::fnv1a64(id.as_deref().unwrap_or_default().as_bytes())
        );
        sweep_images(&images, &key, SystemTime::now());
        let root = images.join(&key);
        let image = root.join("bin").join(file);
        if image.is_file() {
            return Ok(image);
        }
        let building = images.join(format!(".{}", uuid::Uuid::new_v4().simple()));
        let copied = copy_image(executable, &building, file, id.as_deref());
        if copied.is_ok() && Stat::of(executable)? == before {
            match std::fs::rename(&building, &root) {
                Ok(()) => return Ok(image),
                // a racing start put its copy in place first
                Err(_) if image.is_file() => {
                    let _ = std::fs::remove_dir_all(&building);
                    return Ok(image);
                }
                Err(err) => {
                    let _ = std::fs::remove_dir_all(&building);
                    return Err(err);
                }
            }
        }
        let _ = std::fs::remove_dir_all(&building);
        copied?;
    }
    Err(io::Error::other(format!(
        "{} kept changing while it was copied",
        executable.display()
    )))
}

/// `executable` copied into `root/bin/<file>`, with `id` staged beside the copy for the copy.
#[cfg(any(windows, test))]
fn copy_image(executable: &Path, root: &Path, file: &OsStr, id: Option<&str>) -> io::Result<()> {
    let image = root.join("bin").join(file);
    std::fs::create_dir_all(root.join("bin"))?;
    std::fs::copy(executable, &image)?;
    if let Some(id) = id {
        crate::build_id::Staged::write_beside(&image, id)?;
    }
    Ok(())
}

/// Remove the images in `images` no server runs (their executable can be deleted) but the one of `current` (the
/// binary being started, which a racing start may be about to run), and copies left unfinished over a minute before
/// `now`.
#[cfg(any(windows, test))]
fn sweep_images(images: &Path, current: &str, now: SystemTime) {
    /// How old an unfinished copy is before it counts as abandoned rather than a racing start's.
    const ABANDONED: Duration = Duration::from_secs(60);
    let Ok(entries) = std::fs::read_dir(images) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        if name == current {
            continue;
        }
        let root = entry.path();
        if name.to_string_lossy().starts_with('.') {
            let age = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|modified| now.duration_since(modified).ok());
            if age.is_some_and(|age| age > ABANDONED) {
                let _ = std::fs::remove_dir_all(&root);
            }
            continue;
        }
        let binaries = std::fs::read_dir(root.join("bin"))
            .into_iter()
            .flatten()
            .filter_map(Result::ok);
        // a running image cannot be deleted on Windows: such an image stays, whole
        if binaries
            .into_iter()
            .all(|binary| std::fs::remove_file(binary.path()).is_ok())
        {
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}

/// Whether this process runs detached from whoever started it, so that it outlives its launcher: on Unix it leads
/// its own session (and on macOS is responsible for itself); on Windows it has no console and no job that kills it
/// when the job closes (herdr's `current_process_is_detached_server_daemon`).
#[must_use]
pub fn current_process_is_detached() -> bool {
    sys::current_process_is_detached()
}

/// What starts a server.
#[derive(Debug, Clone)]
struct ServerCommand {
    executable: PathBuf,
    args: Vec<OsString>,
    /// The whole environment, in order.
    env: Vec<(OsString, OsString)>,
    /// `None`: this process's own.
    #[cfg_attr(
        not(windows),
        expect(dead_code, reason = "a server's working directory is set per OS only on Windows")
    )]
    cwd: Option<PathBuf>,
}

impl ServerCommand {
    fn new(executable: &Path, directory: &Path) -> Self {
        Self {
            executable: executable.to_path_buf(),
            args: vec![OsString::from("server"), directory.as_os_str().to_owned()],
            env: server_environment(std::env::vars_os()),
            cwd: None,
        }
    }
}

/// `inherited` without the variables of [`STRIPPED_PREFIXES`] (compared ignoring case on Windows, where names do).
fn server_environment(inherited: impl Iterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    inherited
        .filter(|(name, _)| !is_stripped(name, cfg!(windows)))
        .collect()
}

fn is_stripped(name: &OsStr, ignore_case: bool) -> bool {
    let name = name.to_string_lossy();
    STRIPPED_PREFIXES.iter().any(|prefix| {
        name.get(..prefix.len()).is_some_and(|start| {
            if ignore_case {
                start.eq_ignore_ascii_case(prefix)
            } else {
                start == *prefix
            }
        })
    })
}

/// The Unix form of [`Spawned`]'s process: a thread waits for the child and hands its status over.
#[cfg(unix)]
mod reaper {
    use std::io;
    use std::process::ExitStatus;
    use std::sync::mpsc::{self, Receiver, TryRecvError};
    use std::thread;

    use super::Exit;

    #[derive(Debug)]
    pub(super) struct Process {
        exit: Receiver<io::Result<ExitStatus>>,
        ended: Option<Exit>,
    }

    impl Process {
        /// Reaps the child `wait` waits for on a thread of its own.
        pub(super) fn reap(wait: impl FnOnce() -> io::Result<ExitStatus> + Send + 'static) -> io::Result<Self> {
            let (send, exit) = mpsc::channel();
            thread::Builder::new()
                .name("ngterm-session-reaper".to_owned())
                .spawn(move || {
                    let _ = send.send(wait());
                })?;
            Ok(Self { exit, ended: None })
        }

        pub(super) fn try_exit(&mut self) -> Option<Exit> {
            if self.ended.is_none() {
                self.ended = match self.exit.try_recv() {
                    Ok(Ok(status)) => Some(Exit::Status(status)),
                    Ok(Err(_)) | Err(TryRecvError::Disconnected) => Some(Exit::Unknown),
                    Err(TryRecvError::Empty) => None,
                };
            }
            self.ended
        }

        pub(super) fn terminate(&mut self, pid: u32) {
            // a child already reaped may have given its pid to another process
            if self.try_exit().is_some() {
                return;
            }
            if let Ok(pid) = i32::try_from(pid) {
                // SAFETY: kill takes no pointers; the pid is our child's, which the reaper has not reaped yet
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }
}

/// What a breakaway start gave: the process, out of every job; or a process an enclosing job kept (it refuses
/// breakaway, while the jobs inside it allow it, so `CreateProcess` succeeds), which the caller has ended.
#[cfg(any(windows, test))]
#[derive(Debug)]
enum Breakaway<T> {
    Left(T),
    Kept,
}

/// Starting from inside a job on Windows (`windows.rs`), as a decision over the two ways to create the process, so
/// it is tested on every OS: breakaway first; where a job refuses it (`ERROR_ACCESS_DENIED` from the innermost one, or
/// the process still in a job, kept by an enclosing one), WMI; when that fails too, an error naming both. Never a
/// plain start inside the job, which would leave the server to die with it (`docs/spikes/20261018-session-server.md`).
#[cfg(any(windows, test))]
fn start_in_job<T>(
    breakaway: impl FnOnce() -> io::Result<Breakaway<T>>,
    wmi: impl FnOnce() -> io::Result<T>,
) -> io::Result<(T, SpawnPath)> {
    /// `ERROR_ACCESS_DENIED`: what `CreateProcess` gives for a breakaway the innermost job does not allow.
    const ERROR_ACCESS_DENIED: i32 = 5;
    let refused = match breakaway() {
        Ok(Breakaway::Left(process)) => return Ok((process, SpawnPath::Breakaway)),
        Ok(Breakaway::Kept) => "an enclosing job kept the process in it".to_owned(),
        Err(refused) if refused.raw_os_error() == Some(ERROR_ACCESS_DENIED) => refused.to_string(),
        Err(error) => return Err(error),
    };
    match wmi() {
        Ok(process) => Ok((process, SpawnPath::Wmi)),
        Err(failed) => Err(io::Error::new(
            failed.kind(),
            format!(
                "this process's job refuses breakaway ({refused}), and starting the server through WMI failed: {failed}"
            ),
        )),
    }
}

/// herdr's `quote_windows_command_line_arg` (`src/platform/mod.rs`): `value` quoted for `CommandLineToArgvW` (and the
/// C runtime), which reads it back unchanged. Defined on every OS so it is tested everywhere.
#[cfg(any(windows, test))]
fn quote_windows_arg(value: &str) -> String {
    if !value.is_empty() && !value.chars().any(|ch| matches!(ch, ' ' | '\t' | '\n' | '\x0b' | '"')) {
        return value.to_owned();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for ch in value.chars() {
        if ch == '\\' {
            backslashes += 1;
            continue;
        }
        let escaped = if ch == '"' { backslashes * 2 + 1 } else { backslashes };
        quoted.extend(std::iter::repeat_n('\\', escaped));
        backslashes = 0;
        quoted.push(ch);
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod start_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn os(value: &str) -> OsString {
        OsString::from(value)
    }

    #[test]
    fn the_server_environment_drops_the_live_session_variables() {
        let inherited = [
            ("PATH", "/usr/bin"),
            ("NGTERM_LIVE_DIR", "/tmp/ngterm-live-x"),
            ("NGTERM_SESSION_ID", "1"),
            ("AGTERM_SOCKET", "/live/agterm.sock"),
            ("ZMX_SESSION", "s"),
            ("HOME", "/home/u"),
            ("XAGTERM_KEEP", "1"),
        ];
        let kept = server_environment(inherited.iter().map(|(name, value)| (os(name), os(value))));
        assert_eq!(
            kept,
            [
                (os("PATH"), os("/usr/bin")),
                (os("HOME"), os("/home/u")),
                (os("XAGTERM_KEEP"), os("1"))
            ]
        );
    }

    #[test]
    fn variable_names_are_matched_ignoring_case_where_the_os_does() {
        assert!(is_stripped(OsStr::new("ngterm_live_dir"), true));
        assert!(is_stripped(OsStr::new("Zmx_Dir"), true));
        assert!(is_stripped(OsStr::new("agterm_socket"), true));
        assert!(!is_stripped(OsStr::new("agterm_socket"), false));
        assert!(is_stripped(OsStr::new("AGTERM_SOCKET"), false));
        assert!(!is_stripped(OsStr::new("ngterm_live_dir"), false));
        assert!(is_stripped(OsStr::new("NGTERM_LIVE_DIR"), false));
        assert!(!is_stripped(OsStr::new("NGTERM"), true));
        assert!(!is_stripped(OsStr::new(""), false));
    }

    #[test]
    fn a_server_is_started_again_only_after_losing_the_namespace_or_stopping_unused() {
        #[cfg(unix)]
        let status = |code: i32| <ExitStatus as std::os::unix::process::ExitStatusExt>::from_raw(code << 8);
        #[cfg(windows)]
        let status =
            |code: i32| <ExitStatus as std::os::windows::process::ExitStatusExt>::from_raw(code.cast_unsigned());
        assert!(restartable(status(i32::from(EXIT_TAKEN))));
        assert!(restartable(status(i32::from(EXIT_STOPPED))));
        assert!(!restartable(status(i32::from(super::super::EXIT_FAILED))));
        assert!(!restartable(status(i32::from(super::super::EXIT_USAGE))));
    }

    #[test]
    fn a_job_that_allows_breakaway_takes_it() {
        let (value, path) = start_in_job(
            || Ok(Breakaway::Left(1)),
            || -> io::Result<i32> { panic!("WMI is not tried") },
        )
        .unwrap();
        assert_eq!((value, path), (1, SpawnPath::Breakaway));
    }

    #[test]
    fn a_refused_breakaway_goes_through_wmi() {
        let (value, path) = start_in_job(|| Err(io::Error::from_raw_os_error(5)), || Ok(2)).unwrap();
        assert_eq!((value, path), (2, SpawnPath::Wmi));
    }

    #[test]
    fn a_process_an_enclosing_job_kept_goes_through_wmi() {
        let (value, path) = start_in_job(|| Ok(Breakaway::Kept), || Ok(3)).unwrap();
        assert_eq!((value, path), (3, SpawnPath::Wmi));
        let error = start_in_job::<()>(|| Ok(Breakaway::Kept), || Err(io::Error::other("no WMI"))).unwrap_err();
        assert_eq!(
            error.to_string(),
            "this process's job refuses breakaway (an enclosing job kept the process in it), and starting the server \
             through WMI failed: no WMI"
        );
    }

    #[test]
    fn a_wmi_failure_after_a_refused_breakaway_is_reported_with_both_reasons() {
        let error = start_in_job::<()>(
            || Err(io::Error::from_raw_os_error(5)),
            || Err(io::Error::other("WMI Win32_Process.Create returned error 9")),
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(
            message.starts_with("this process's job refuses breakaway ("),
            "{message}"
        );
        assert!(
            message.ends_with("starting the server through WMI failed: WMI Win32_Process.Create returned error 9"),
            "{message}"
        );
    }

    #[test]
    fn another_create_failure_is_not_retried() {
        let error = start_in_job::<()>(
            || Err(io::Error::from(io::ErrorKind::NotFound)),
            || -> io::Result<()> { panic!("WMI is not tried") },
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn windows_arguments_are_quoted_as_command_line_to_argv_reads_them() {
        let cases = [
            ("plain", "plain"),
            ("", "\"\""),
            ("two words", "\"two words\""),
            ("q\"uote", "\"q\\\"uote\""),
            (r"C:\dir\", r"C:\dir\"),
            (r"C:\with space\", r#""C:\with space\\""#),
            (r#"back\"slash"#, r#""back\\\"slash""#),
            ("tab\there", "\"tab\there\""),
        ];
        for (value, quoted) in cases {
            assert_eq!(quote_windows_arg(value), quoted, "{value:?}");
        }
    }

    #[test]
    fn probe_errors_are_classified() {
        assert!(is_absent(&io::Error::from(io::ErrorKind::NotFound)));
        assert!(is_absent(&io::Error::from(io::ErrorKind::ConnectionRefused)));
        assert!(!is_absent(&io::Error::from(io::ErrorKind::PermissionDenied)));
        assert!(is_busy(&io::Error::from(io::ErrorKind::TimedOut)));
        assert!(is_busy(&io::Error::from(io::ErrorKind::ConnectionReset)));
        assert!(!is_busy(&io::Error::from(io::ErrorKind::PermissionDenied)));
        assert!(is_stopping(&FramingError::Closed));
        assert!(is_stopping(&FramingError::UnexpectedEof));
        assert!(is_stopping(&FramingError::Io(io::Error::from(
            io::ErrorKind::WouldBlock
        ))));
        assert!(!is_stopping(&FramingError::BadMagic(*b"HTTP")));
    }

    #[test]
    fn a_probe_waits_the_time_left_within_its_bounds() {
        let now = Instant::now();
        assert_eq!(probe_wait(now, CONNECT_TIMEOUT), MIN_PROBE_WAIT);
        let past = now.checked_sub(Duration::from_secs(1)).unwrap();
        assert_eq!(probe_wait(past, CONNECT_TIMEOUT), MIN_PROBE_WAIT);
        let far = now + Duration::from_secs(60);
        assert_eq!(probe_wait(far, HANDSHAKE_TIMEOUT), HANDSHAKE_TIMEOUT);
        let left = probe_wait(now + Duration::from_millis(500), HANDSHAKE_TIMEOUT);
        assert!(left > MIN_PROBE_WAIT && left <= Duration::from_millis(500), "{left:?}");
    }

    /// A staged root holding a binary of `contents`, with the id `id` staged for it when given.
    fn staged_root(contents: &[u8], id: Option<&str>) -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("bin").join("ngterm-session");
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, contents).unwrap();
        if let Some(id) = id {
            crate::build_id::Staged::write_beside(&executable, id).unwrap();
        }
        (root, executable)
    }

    #[test]
    fn a_private_image_is_a_copy_with_its_staged_id_and_is_reused_while_the_binary_stays() {
        let (_root, executable) = staged_root(b"build a", Some("a"));
        let namespace = tempfile::tempdir().unwrap();
        let image = private_image(&executable, namespace.path()).unwrap();
        assert!(image.starts_with(namespace.path().join(IMAGES)), "{}", image.display());
        assert_eq!(std::fs::read(&image).unwrap(), b"build a");
        // the copy carries the staged id, verified for the copy itself
        assert_eq!(crate::build_id::expected(&image), Some("a".to_owned()));
        assert_eq!(private_image(&executable, namespace.path()).unwrap(), image, "reused");
        // a new binary staged: a new image, and the old one (no server runs it) swept
        std::fs::write(&executable, b"build b, longer").unwrap();
        crate::build_id::Staged::write_beside(&executable, "b").unwrap();
        let next = private_image(&executable, namespace.path()).unwrap();
        assert_ne!(next, image);
        assert_eq!(crate::build_id::expected(&next), Some("b".to_owned()));
        assert!(!image.exists(), "the image no server runs was swept");
    }

    #[test]
    fn an_image_of_an_unverified_or_unstaged_binary_carries_no_id() {
        let (_root, executable) = staged_root(b"build a", Some("a"));
        // the binary replaced, its id not
        std::fs::write(&executable, b"build b, longer").unwrap();
        let namespace = tempfile::tempdir().unwrap();
        let image = private_image(&executable, namespace.path()).unwrap();
        assert_eq!(
            crate::build_id::Staged::beside(&image),
            None,
            "the stale id is not carried"
        );
        let (_unstaged, plain) = staged_root(b"plain", None);
        let image = private_image(&plain, namespace.path()).unwrap();
        assert_eq!(
            crate::build_id::Staged::beside(&image),
            None,
            "the id of this process is not written for a binary of another build"
        );
    }

    #[test]
    fn a_racing_starts_unfinished_copy_is_left_and_an_abandoned_one_swept() {
        let namespace = tempfile::tempdir().unwrap();
        let images = namespace.path().join(IMAGES);
        let current = images.join("current").join("bin");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::write(current.join("ngterm-session"), b"x").unwrap();
        let abandoned = images.join(".abandoned");
        std::fs::create_dir_all(&abandoned).unwrap();
        // two minutes on, the unfinished copy is abandoned
        sweep_images(&images, "current", SystemTime::now() + Duration::from_secs(120));
        assert!(!abandoned.exists(), "an abandoned copy is swept");
        assert!(current.join("ngterm-session").exists(), "the image being started stays");
        let fresh = images.join(".racing");
        std::fs::create_dir_all(&fresh).unwrap();
        sweep_images(&images, "current", SystemTime::now());
        assert!(fresh.exists(), "a racing start's copy stays");
        assert!(current.join("ngterm-session").exists(), "the image being started stays");
    }

    #[test]
    fn a_handoff_attempt_is_judged_by_the_build_served_after_it() {
        let welcome = |build: &str| Welcome {
            build: build.to_owned(),
            capabilities: Vec::new(),
            pid: 1,
            error: None,
            login: None,
            job: None,
        };
        assert_eq!(
            attempt("old".to_owned(), "new", &welcome("new"), Err("lost".to_owned())),
            HandoffAttempt::Committed { from: "old".to_owned() },
            "the answer was lost, but the new build serves"
        );
        assert_eq!(
            attempt("old".to_owned(), "new", &welcome("old"), Err("refused".to_owned())),
            HandoffAttempt::Failed {
                from: "old".to_owned(),
                reason: "refused".to_owned()
            }
        );
        let HandoffAttempt::Failed { reason, .. } = attempt("old".to_owned(), "new", &welcome("other"), Ok(())) else {
            panic!("another build serves");
        };
        assert!(reason.contains("still reports build other"), "{reason}");
        assert!(takes_handoff(&Welcome {
            capabilities: vec![CAPABILITY_HANDOFF_REQUEST.to_owned()],
            ..welcome("x")
        }));
        assert!(!takes_handoff(&welcome("x")));
    }

    #[test]
    fn the_path_reads_as_a_phrase() {
        assert_eq!(SpawnPath::Detached.to_string(), "detached");
        assert_eq!(SpawnPath::Breakaway.to_string(), "breakaway from the launcher's job");
        assert_eq!(SpawnPath::Wmi.to_string(), "WMI Win32_Process.Create");
        assert_eq!(SpawnPath::LaunchdJob.to_string(), "launchd job");
    }

    #[test]
    fn an_executable_that_names_no_file_or_cannot_be_copied_has_no_image() {
        let namespace = tempfile::tempdir().unwrap();
        let error = private_image(Path::new("/"), namespace.path()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(error.to_string(), "the server executable names no file");
        // a directory is no binary: the copy fails, and what it made is gone
        let (root, executable) = staged_root(b"build a", None);
        let directory = root.path().join("bin").join("ngterm-session.d");
        std::fs::create_dir(&directory).unwrap();
        assert!(private_image(&directory, namespace.path()).is_err());
        let left: Vec<_> = std::fs::read_dir(namespace.path().join(IMAGES))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(left.is_empty(), "{left:?}");
        assert!(private_image(&executable, namespace.path()).is_ok());
    }

    /// Polls `process` until it ended.
    #[cfg(unix)]
    fn ended(process: &mut reaper::Process) -> Exit {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(exit) = process.try_exit() {
                return exit;
            }
            assert!(Instant::now() < deadline, "the reaper never told the end");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_reaper_tells_the_status_or_an_end_whose_status_was_lost() {
        use std::os::unix::process::ExitStatusExt as _;
        let status = ExitStatus::from_raw(3 << 8);
        let mut reaped = reaper::Process::reap(move || Ok(status)).unwrap();
        assert_eq!(ended(&mut reaped), Exit::Status(status));
        assert_eq!(reaped.try_exit(), Some(Exit::Status(status)), "kept once read");
        let mut lost = reaper::Process::reap(|| Err(io::Error::from_raw_os_error(libc::ECHILD))).unwrap();
        assert_eq!(ended(&mut lost), Exit::Unknown);
    }

    /// A server the reaper saw end may have given its pid to another process: stopping it signals nothing.
    #[cfg(unix)]
    #[test]
    fn stopping_a_server_that_ended_signals_nothing() {
        use rustix::process::{Pid, Signal, kill_process};
        use std::os::unix::process::ExitStatusExt as _;

        let mut other = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let mut gone = reaper::Process::reap(|| Err(io::Error::from_raw_os_error(libc::ECHILD))).unwrap();
        assert_eq!(ended(&mut gone), Exit::Unknown);
        gone.terminate(other.id());
        kill_process(Pid::from_raw(i32::try_from(other.id()).unwrap()).unwrap(), Signal::TERM).unwrap();
        assert_eq!(other.wait().unwrap().signal(), Some(libc::SIGTERM));
    }

    #[cfg(unix)]
    fn connected_pair() -> (tempfile::TempDir, Stream, Stream) {
        let directory = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::new(directory.path().join("exchange"));
        let listener = endpoint.bind().unwrap();
        let accepting = thread::spawn(move || listener.accept().unwrap());
        let client = endpoint.connect().unwrap();
        (directory, client, accepting.join().unwrap())
    }

    /// A caller paused past its deadline (a stopped process) still reads the answer its peer sent in time.
    #[cfg(unix)]
    #[test]
    fn an_answer_that_came_in_time_is_read_after_the_caller_was_paused_past_the_deadline() {
        use std::io::{Read as _, Write as _};

        let (_directory, client, mut peer) = connected_pair();
        peer.write_all(b"answer").unwrap();
        let (_stream, answer) = exchange_within(client, Duration::from_millis(50), |stream| {
            thread::sleep(Duration::from_millis(200));
            let mut answer = [0_u8; 6];
            stream.read_exact(&mut answer).map_err(FramingError::Io)?;
            Ok(answer)
        })
        .unwrap();
        assert_eq!(&answer, b"answer");
    }

    #[cfg(unix)]
    #[test]
    fn a_peer_that_never_answers_times_out_at_the_deadline() {
        use std::io::Read as _;

        let (_directory, client, _peer) = connected_pair();
        let started = Instant::now();
        let error = exchange_within(client, Duration::from_millis(50), |stream| {
            let mut answer = [0_u8; 6];
            stream.read_exact(&mut answer).map_err(FramingError::Io)?;
            Ok(answer)
        })
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        assert!(error.to_string().contains("did not answer within 0.05s"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_peer_that_never_stops_sending_cannot_stretch_the_exchange() {
        use std::io::{Read as _, Write as _};

        let (_directory, client, mut peer) = connected_pair();
        let sending = thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(3);
            while Instant::now() < until && peer.write_all(&[b'x'; 4096]).is_ok() {}
        });
        let started = Instant::now();
        let error = exchange_within(
            client,
            Duration::from_millis(50),
            |stream| -> Result<(), FramingError> {
                let mut chunk = [0_u8; 64];
                loop {
                    stream.read_exact(&mut chunk).map_err(FramingError::Io)?;
                }
            },
        )
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        assert!(error.to_string().contains("did not answer within 0.05s"), "{error}");
        sending.join().unwrap();
    }
}
