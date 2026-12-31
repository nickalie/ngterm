//! The control server over its real endpoint (an `AF_UNIX` socket, a named pipe on Windows) named by a path in a temp
//! dir, with the fake main loop standing in for the frontend. What only one OS has is gated to it: Unix's socket file,
//! its mode and path length, and the half-close a pipe lacks; Windows' pipe naming and its guards.

use std::error::Error;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, mpsc};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use ngterm_core::paths::ownership_lock_path;
use ngterm_core::remote::tree::{RemoteCommandResult, RemoteCommandRunner};
use ngterm_core::{Core, CoreConfig, CoreState, Dispatched, Resume, Undelivered, decode_request};
use ngterm_host::MainLoop;
use ngterm_host::fakes::FakeMainLoop;
use ngterm_proto::{AppIdentity, MAX_REQUEST_LINE_BYTES, Request, Response, VersionResult};
#[cfg(unix)]
use ngterm_server::MAX_SOCKET_PATH_BYTES;
use ngterm_server::{Connection, ConnectionDeadlines, ControlServer, Reply, ReplySender, ServerError, StreamOwner};
use serde_json::json;
use tempfile::TempDir;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const CLIENT_TIMEOUT: Duration = Duration::from_secs(20);
const VERSION: &[u8] = br#"{"cmd":"version"}"#;
/// Upstream's answer to a request line that cannot be read.
const UNREADABLE: &str = "request too large or read failed";
/// A response well over what an `AF_UNIX` socket or the control pipe buffers, so writing it blocks on a client that
/// does not read.
const BIG_RESPONSE_BYTES: usize = 4 << 20;

/// A short temp dir: socket paths must stay under 104 bytes whatever `TMPDIR` is (Unix; Windows has no such limit).
fn short_dir() -> io::Result<TempDir> {
    let builder = tempfile::Builder::new().prefix("ngt").clone();
    if cfg!(unix) {
        builder.tempdir_in("/tmp")
    } else {
        builder.tempdir()
    }
}

/// The app's core, which holds its terminals and so stays on the thread that built it: a fake main loop builds it.
fn core() -> Core {
    Core::new(
        CoreConfig {
            app: AppIdentity::from_recorded("0.1.0", Some("abc1234")),
            capabilities: vec!["posix-shell".to_owned()],
        },
        CoreState::default(),
    )
}

fn core_loop() -> io::Result<FakeMainLoop<Core>> {
    FakeMainLoop::spawn_with(core)
}

/// The app's handler: the core answers on the main loop.
fn core_handler() -> impl Fn(&mut Core, Request) -> Reply + Send + Sync + 'static {
    |core: &mut Core, request: Request| core.dispatch(&request).into()
}

/// A running server over a fake main loop owning `state`.
/// Fields drop top to bottom: the server stops (waking and joining its accept thread through the socket) before
/// the temp dir holding that socket is deleted.
struct Fixture<S: 'static> {
    server: ControlServer,
    main_loop: Arc<FakeMainLoop<S>>,
    socket: PathBuf,
    dir: TempDir,
}

fn start<S, H>(state: S, handler: H) -> TestResult<Fixture<S>>
where
    S: Send + 'static,
    H: Fn(&mut S, Request) -> Reply + Send + Sync + 'static,
{
    start_with(state, handler, ConnectionDeadlines::default())
}

fn start_with<S, H>(state: S, handler: H, deadlines: ConnectionDeadlines) -> TestResult<Fixture<S>>
where
    S: Send + 'static,
    H: Fn(&mut S, Request) -> Reply + Send + Sync + 'static,
{
    start_on(FakeMainLoop::spawn(state)?, handler, deadlines)
}

fn start_on<S, H>(main_loop: FakeMainLoop<S>, handler: H, deadlines: ConnectionDeadlines) -> TestResult<Fixture<S>>
where
    S: 'static,
    H: Fn(&mut S, Request) -> Reply + Send + Sync + 'static,
{
    let dir = short_dir()?;
    let socket = dir.path().join("ngterm.sock");
    let main_loop = Arc::new(main_loop);
    let mut server = ControlServer::new(&socket).with_deadlines(deadlines);
    server.start(Arc::clone(&main_loop) as Arc<dyn MainLoop<S>>, handler)?;
    Ok(Fixture {
        server,
        main_loop,
        socket,
        dir,
    })
}

fn start_core() -> TestResult<Fixture<Core>> {
    start_on(core_loop()?, core_handler(), ConnectionDeadlines::default())
}

fn connect(socket: &Path) -> io::Result<Connection> {
    let stream = ngterm_server::connect(socket)?;
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    Ok(stream)
}

/// Reads one response line; `None` when the server closed the connection without one.
fn read_response(stream: &Connection) -> TestResult<Option<Response>> {
    let mut line = String::new();
    match BufReader::new(stream).read_line(&mut line) {
        Ok(0) => Ok(None),
        // a server closing on unread input resets the connection
        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => Ok(None),
        Ok(_) => Ok(Some(serde_json::from_str(&line)?)),
        Err(error) => Err(error.into()),
    }
}

/// Sends `line` plus a newline on a fresh connection and reads the reply.
fn send(socket: &Path, line: &[u8]) -> TestResult<Option<Response>> {
    let mut stream = connect(socket)?;
    stream.write_all(line)?;
    stream.write_all(b"\n")?;
    read_response(&stream)
}

fn answer(socket: &Path, line: &[u8]) -> TestResult<Response> {
    send(socket, line)?.ok_or_else(|| "no response".into())
}

fn assert_version_ok(socket: &Path) -> TestResult {
    let response = answer(socket, VERSION)?;
    assert!(response.ok, "{response:?}");
    let result: VersionResult = serde_json::from_value(response.result.ok_or("no result")?)?;
    assert_eq!(result.app.version, "0.1.0");
    Ok(())
}

#[test]
fn version_round_trips_through_the_main_loop() -> TestResult {
    let fixture = start_core()?;
    let response = answer(&fixture.socket, VERSION)?;
    assert_eq!(
        serde_json::to_value(&response)?,
        json!({"ok": true, "result": {
            "app": {"version": "0.1.0", "commit": "abc1234"},
            "conformance": {"parityLevel": "0.45.0", "capabilities": ["posix-shell"]}
        }})
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&fixture.socket)?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    Ok(())
}

#[test]
fn handler_runs_on_the_main_loop_thread() -> TestResult {
    let fixture = start(Vec::<ThreadId>::new(), |seen: &mut Vec<ThreadId>, _| {
        seen.push(thread::current().id());
        Response::success().into()
    })?;
    for _ in 0..3 {
        assert_eq!(answer(&fixture.socket, VERSION)?, Response::success());
    }
    let seen = fixture.main_loop.shutdown().ok_or("main loop lost")?;
    assert_eq!(seen, vec![fixture.main_loop.thread_id(); 3]);
    Ok(())
}

#[test]
fn concurrent_connections_are_served_independently() -> TestResult {
    let fixture = start_core()?;
    // an idle connection holds only its own thread
    let mut idle = connect(&fixture.socket)?;
    let socket = Arc::new(fixture.socket.clone());
    let clients: Vec<_> = (0..8)
        .map(|_| {
            let socket = Arc::clone(&socket);
            thread::spawn(move || answer(&socket, VERSION).map(|r| r.ok).map_err(|e| e.to_string()))
        })
        .collect();
    for client in clients {
        assert_eq!(client.join().map_err(|_| "client panicked")?, Ok(true));
    }
    idle.write_all(VERSION)?;
    idle.write_all(b"\n")?;
    assert!(read_response(&idle)?.ok_or("idle connection got no reply")?.ok);
    Ok(())
}

#[test]
fn malformed_requests_get_the_decode_error() -> TestResult {
    let fixture = start_core()?;
    for line in [
        &b"not json"[..],
        b"",
        b"[]",
        br#"{"cmd":"no.such.command"}"#,
        br#"{"target":"active"}"#,
        br#"{"cmd":"version","target":5}"#,
        br#"{"cmd":"events.read","args":{"limit":"5"}}"#,
    ] {
        let response = answer(&fixture.socket, line)?;
        let error = decode_request(line).err().ok_or("decoded")?;
        assert_eq!(response, Response::from(error), "{line:?}");
        let text = response.error.ok_or("no error text")?;
        assert!(text.starts_with("invalid request: "), "{text}");
    }
    assert_eq!(
        answer(&fixture.socket, br#"{"cmd":"session.nope"}"#)?,
        Response::failure("invalid request: Cannot initialize Command from invalid String value session.nope")
    );
    assert_version_ok(&fixture.socket)
}

#[test]
fn a_refusal_is_answered_with_its_reason() -> TestResult {
    let fixture = start_core()?;
    let response = answer(&fixture.socket, br#"{"cmd":"live.attach"}"#)?;
    assert_eq!(response, Response::failure("live.attach requires a host"));
    // upstream's name for the group is no command of this build (conformance/docs/rust-build.md, The `live` group)
    assert_eq!(
        answer(&fixture.socket, br#"{"cmd":"zmx.attach"}"#)?,
        Response::failure("invalid request: Cannot initialize Command from invalid String value zmx.attach")
    );
    Ok(())
}

/// Unix only: a pipe has no half-close, so a Windows client cannot end its line and still read the answer.
#[cfg(unix)]
#[test]
fn request_without_trailing_newline_is_answered_at_eof() -> TestResult {
    let fixture = start_core()?;
    let mut stream = connect(&fixture.socket)?;
    stream.write_all(VERSION)?;
    stream.shutdown(Shutdown::Write)?;
    assert!(read_response(&stream)?.ok_or("no reply")?.ok);
    Ok(())
}

#[test]
fn request_line_limit_is_inclusive() -> TestResult {
    let fixture = start_core()?;
    let head = br#"{"cmd":"version","target":""#;
    let tail = br#""}"#;
    let mut line = head.to_vec();
    line.resize(MAX_REQUEST_LINE_BYTES - tail.len(), b'a');
    line.extend_from_slice(tail);
    assert_eq!(line.len(), MAX_REQUEST_LINE_BYTES);
    assert!(answer(&fixture.socket, &line)?.ok);

    let stream = connect(&fixture.socket)?;
    let writer = {
        let mut stream = stream.try_clone()?;
        // the server stops reading at the cap, so this write may fail with a broken pipe
        thread::spawn(move || stream.write_all(&vec![b'a'; MAX_REQUEST_LINE_BYTES + 1]).is_ok())
    };
    assert_eq!(read_response(&stream)?, Some(Response::failure(UNREADABLE)));
    writer.join().map_err(|_| "writer panicked")?;
    stream.shutdown(Shutdown::Both).ok();
    assert_version_ok(&fixture.socket)
}

/// Unix only, as [`request_without_trailing_newline_is_answered_at_eof`].
#[cfg(unix)]
#[test]
fn empty_connection_is_answered_before_it_closes() -> TestResult {
    let fixture = start_core()?;
    let stream = connect(&fixture.socket)?;
    stream.shutdown(Shutdown::Write)?;
    assert_eq!(read_response(&stream)?, Some(Response::failure(UNREADABLE)));
    assert_version_ok(&fixture.socket)
}

#[test]
fn idle_connection_is_answered_at_the_read_timeout() -> TestResult {
    let fixture = start_on(
        core_loop()?,
        core_handler(),
        ConnectionDeadlines {
            read_timeout: Duration::from_millis(100),
            ..ConnectionDeadlines::default()
        },
    )?;
    let started = Instant::now();
    let mut stream = connect(&fixture.socket)?;
    stream.write_all(br#"{"cmd":"#)?;
    assert_eq!(read_response(&stream)?, Some(Response::failure(UNREADABLE)));
    // well before the 10 s overall deadline
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    Ok(())
}

#[test]
fn trickle_past_the_read_deadline_is_answered() -> TestResult {
    // the per-read timeout never trips on a byte every 20 ms; only the overall deadline ends the read
    let fixture = start_on(
        core_loop()?,
        core_handler(),
        ConnectionDeadlines {
            read_timeout: Duration::from_secs(30),
            read_deadline: Duration::from_millis(300),
            ..ConnectionDeadlines::default()
        },
    )?;
    let started = Instant::now();
    let stream = connect(&fixture.socket)?;
    let done = Arc::new(AtomicBool::new(false));
    let trickle = {
        let mut stream = stream.try_clone()?;
        let done = Arc::clone(&done);
        thread::spawn(move || {
            while !done.load(Ordering::SeqCst) && stream.write_all(b" ").is_ok() {
                thread::sleep(Duration::from_millis(20));
            }
        })
    };
    let response = read_response(&stream);
    done.store(true, Ordering::SeqCst);
    trickle.join().map_err(|_| "trickle panicked")?;
    assert_eq!(response?, Some(Response::failure(UNREADABLE)));
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    Ok(())
}

/// A handler whose `ok` reply is too big to fit the socket buffer and claims the connection, so a write that never
/// completes shows as the owner being abandoned.
fn start_big_reply(deadlines: ConnectionDeadlines, abandoned: &Arc<AtomicBool>) -> TestResult<Fixture<()>> {
    let flag = Arc::clone(abandoned);
    start_with(
        (),
        move |(), _: Request| {
            let response = Response::with_result(json!("x".repeat(BIG_RESPONSE_BYTES)));
            Reply::streaming(response, Box::new(Abandoned(Arc::clone(&flag))))
        },
        deadlines,
    )
}

/// Waits until `flag` is set; the time it took.
fn wait_for(flag: &AtomicBool) -> TestResult<Duration> {
    let started = Instant::now();
    while !flag.load(Ordering::SeqCst) {
        if started.elapsed() > CLIENT_TIMEOUT {
            return Err("the flag was never set".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(started.elapsed())
}

#[test]
fn stalled_reader_times_the_response_write_out() -> TestResult {
    let abandoned = Arc::new(AtomicBool::new(false));
    let fixture = start_big_reply(
        ConnectionDeadlines {
            write_timeout: Duration::from_millis(100),
            write_deadline: Duration::from_secs(30),
            ..ConnectionDeadlines::default()
        },
        &abandoned,
    )?;
    let mut stream = connect(&fixture.socket)?;
    stream.write_all(VERSION)?;
    stream.write_all(b"\n")?;
    // the client never reads; one write stalls past its timeout, long before the overall deadline
    let waited = wait_for(&abandoned)?;
    assert!(waited < Duration::from_secs(10), "{waited:?}");
    Ok(())
}

#[test]
fn slow_drip_reader_hits_the_write_deadline() -> TestResult {
    let abandoned = Arc::new(AtomicBool::new(false));
    let fixture = start_big_reply(
        ConnectionDeadlines {
            write_timeout: Duration::from_secs(30),
            write_deadline: Duration::from_millis(300),
            ..ConnectionDeadlines::default()
        },
        &abandoned,
    )?;
    let mut stream = connect(&fixture.socket)?;
    stream.write_all(VERSION)?;
    stream.write_all(b"\n")?;
    // every write makes progress, so only the overall deadline ends the response
    let drip = {
        let mut stream = stream.try_clone()?;
        thread::spawn(move || {
            let mut chunk = [0_u8; 4096];
            let mut total = 0;
            while let Ok(read @ 1..) = stream.read(&mut chunk) {
                total += read;
                thread::sleep(Duration::from_millis(10));
            }
            total
        })
    };
    let waited = wait_for(&abandoned)?;
    assert!(waited < Duration::from_secs(10), "{waited:?}");
    let drained = drip.join().map_err(|_| "drip panicked")?;
    assert!(drained < BIG_RESPONSE_BYTES, "{drained}");
    Ok(())
}

#[cfg(unix)]
fn socket_path_of(dir: &Path, len: usize) -> TestResult<PathBuf> {
    let base = dir.as_os_str().len() + 1;
    let name = "s".repeat(len.checked_sub(base).ok_or("temp dir too long")?);
    Ok(dir.join(name))
}

#[cfg(unix)]
#[test]
fn socket_paths_of_104_bytes_or_more_are_refused() -> TestResult {
    let dir = short_dir()?;
    let main_loop: Arc<dyn MainLoop<Core>> = Arc::new(core_loop()?);

    let too_long = socket_path_of(dir.path(), MAX_SOCKET_PATH_BYTES)?;
    let mut server = ControlServer::new(&too_long);
    let error = server.start(Arc::clone(&main_loop), core_handler()).err();
    assert!(
        matches!(error, Some(ServerError::PathTooLong { len: 104, .. })),
        "{error:?}"
    );
    assert!(!server.is_running());
    assert!(!too_long.exists());

    let longest = socket_path_of(dir.path(), MAX_SOCKET_PATH_BYTES - 1)?;
    let mut server = ControlServer::new(&longest);
    server.start(main_loop, core_handler())?;
    assert_version_ok(&longest)
}

#[test]
fn panicking_handler_answers_and_keeps_serving() -> TestResult {
    let handler = |core: &mut Core, request: Request| -> Reply {
        assert!(request.cmd != ngterm_proto::Command::Tree, "handler blew up");
        core.dispatch(&request).into()
    };
    let fixture = start_on(core_loop()?, handler, ConnectionDeadlines::default())?;
    let response = answer(&fixture.socket, br#"{"cmd":"tree"}"#)?;
    assert_eq!(response, Response::failure("internal error handling tree"));
    assert_version_ok(&fixture.socket)?;
    assert!(fixture.main_loop.close(), "the main loop died with the handler");
    Ok(())
}

#[test]
fn closed_main_loop_answers_shutting_down() -> TestResult {
    let fixture = start_core()?;
    assert!(fixture.main_loop.close(), "main loop lost");
    let response = answer(&fixture.socket, VERSION)?;
    assert_eq!(response, Response::failure("the app is shutting down"));
    Ok(())
}

#[test]
fn second_server_refuses_and_the_first_survives() -> TestResult {
    let fixture = start_core()?;
    let lock = ownership_lock_path(&fixture.socket);
    assert!(!fixture.server.is_refused());
    assert_eq!(fixture.server.advertised_path(), fixture.socket);

    let mut second = ControlServer::new(&fixture.socket);
    assert!(second.is_refused());
    assert_eq!(
        second.advertised_path(),
        dir_join(&fixture.dir, "ngterm.sock.unavailable")
    );
    let main_loop: Arc<dyn MainLoop<Core>> = Arc::new(core_loop()?);
    let error = second.start(main_loop, core_handler()).err();
    assert!(matches!(error, Some(ServerError::Refused(_))), "{error:?}");
    assert!(!second.is_running());
    drop(second);

    #[cfg(unix)]
    assert!(fixture.socket.exists());
    assert!(lock.exists());
    assert_version_ok(&fixture.socket)?;
    assert!(
        ControlServer::new(&fixture.socket).is_refused(),
        "the first server lost its lock"
    );
    Ok(())
}

fn dir_join(dir: &TempDir, name: &str) -> PathBuf {
    dir.path().join(name)
}

#[test]
fn stop_removes_the_socket_and_releases_the_lock() -> TestResult {
    let mut fixture = start_core()?;
    fixture.server.stop();
    assert!(!fixture.server.is_running());
    assert!(!fixture.socket.exists());
    let error = ngterm_server::connect(&fixture.socket)
        .err()
        .ok_or("a stopped server answered")?;
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    assert!(ownership_lock_path(&fixture.socket).exists(), "the lock file must stay");

    let mut next = ControlServer::new(&fixture.socket);
    assert!(!next.is_refused());
    next.start(
        Arc::clone(&fixture.main_loop) as Arc<dyn MainLoop<Core>>,
        core_handler(),
    )?;
    assert_version_ok(&fixture.socket)
}

/// On Windows the file is no endpoint: the pipe is served beside it.
#[test]
fn stale_socket_file_is_replaced() -> TestResult {
    let dir = short_dir()?;
    let socket = dir.path().join("ngterm.sock");
    fs::write(&socket, b"left over by a crashed instance")?;
    let mut server = ControlServer::new(&socket);
    server.start(Arc::new(core_loop()?) as Arc<dyn MainLoop<Core>>, core_handler())?;
    assert_version_ok(&socket)
}

#[test]
fn a_second_start_keeps_serving_on_the_same_socket() -> TestResult {
    let mut fixture = start_core()?;
    assert_eq!(fixture.server.socket_path(), fixture.socket);
    let main_loop = Arc::clone(&fixture.main_loop) as Arc<dyn MainLoop<Core>>;
    // a handler that would fail every request: a running server keeps its own
    fixture.server.start(main_loop, |_: &mut Core, _: Request| {
        Response::failure("replaced").into()
    })?;
    assert!(fixture.server.is_running());
    assert_version_ok(&fixture.socket)
}

#[test]
fn a_stopped_server_starts_again_and_takes_the_lock_back() -> TestResult {
    let mut fixture = start_core()?;
    fixture.server.stop();
    let main_loop = Arc::clone(&fixture.main_loop) as Arc<dyn MainLoop<Core>>;
    fixture.server.start(main_loop, core_handler())?;
    assert!(fixture.server.is_running());
    assert!(!fixture.server.is_refused());
    assert_version_ok(&fixture.socket)?;
    assert!(
        ControlServer::new(&fixture.socket).is_refused(),
        "the restarted server does not hold the lock"
    );
    Ok(())
}

/// A lock that cannot be taken (here its directory cannot be made: a file stands where it should be) is no refusal:
/// the instance advertises the socket itself and its start reports the lock's failure.
#[test]
fn an_unlockable_socket_is_advertised_and_fails_to_start() -> TestResult {
    let dir = short_dir()?;
    let blocker = dir.path().join("file");
    fs::write(&blocker, b"not a directory")?;
    let socket = blocker.join("ngterm.sock");
    let mut server = ControlServer::new(&socket);
    assert!(!server.is_refused());
    assert_eq!(server.advertised_path(), socket);

    let main_loop: Arc<dyn MainLoop<Core>> = Arc::new(core_loop()?);
    let lock = ownership_lock_path(&socket);
    match server.start(main_loop, core_handler()) {
        Err(error @ ServerError::Lock { .. }) => {
            let text = error.to_string();
            let expected = format!("cannot lock {}: ", lock.display());
            assert!(text.starts_with(&expected), "{text}");
            assert!(
                matches!(&error, ServerError::Lock { path, .. } if *path == lock),
                "{error:?}"
            );
        }
        other => return Err(format!("not a lock error: {other:?}").into()),
    }
    assert!(!server.is_running());
    assert!(!server.is_refused());
    Ok(())
}

/// Unix only: a directory at the path is no stale socket to replace, so the bind fails; the lock stays held, so no
/// other instance binds the path this one may advertise.
#[cfg(unix)]
#[test]
fn a_directory_at_the_socket_path_fails_the_bind_and_keeps_the_lock() -> TestResult {
    let dir = short_dir()?;
    let socket = dir.path().join("ngterm.sock");
    fs::create_dir(&socket)?;
    let main_loop: Arc<dyn MainLoop<Core>> = Arc::new(core_loop()?);
    let mut server = ControlServer::new(&socket);
    match server.start(Arc::clone(&main_loop), core_handler()) {
        Err(error @ ServerError::Bind { .. }) => {
            let text = error.to_string();
            let expected = format!("cannot bind {}: ", socket.display());
            assert!(text.starts_with(&expected), "{text}");
        }
        other => return Err(format!("not a bind error: {other:?}").into()),
    }
    assert!(!server.is_running());
    assert!(socket.is_dir(), "the bind removed what it could not replace");
    assert!(
        ControlServer::new(&socket).is_refused(),
        "a failed bind let the lock go"
    );

    fs::remove_dir(&socket)?;
    server.start(main_loop, core_handler())?;
    assert_version_ok(&socket)
}

/// Unix only: a server whose socket was replaced behind its back (here by a directory) cannot wake its accept thread
/// through it; its stop still returns, leaves what stands at the path alone and lets the lock go.
#[cfg(unix)]
#[test]
fn stop_returns_when_the_socket_was_replaced() -> TestResult {
    let mut fixture = start_core()?;
    fs::remove_file(&fixture.socket)?;
    fs::create_dir(&fixture.socket)?;
    let (done_tx, done) = mpsc::channel();
    let stopper = thread::spawn(move || {
        fixture.server.stop();
        done_tx.send(()).ok();
        fixture
    });
    done.recv_timeout(CLIENT_TIMEOUT)
        .map_err(|_| "the stop never returned")?;
    let fixture = stopper.join().map_err(|_| "the stop panicked")?;
    assert!(!fixture.server.is_running());
    assert!(fixture.socket.is_dir());
    assert!(
        !ControlServer::new(&fixture.socket).is_refused(),
        "the stopped server kept the lock"
    );
    Ok(())
}

/// Echoes the line the client sends after the request line, then closes.
struct Echo;

impl StreamOwner for Echo {
    fn adopt(self: Box<Self>, stream: Connection, pending: Vec<u8>) {
        let mut reader = BufReader::new(Read::chain(&pending[..], &stream));
        let mut line = b"echo:".to_vec();
        if reader.read_until(b'\n', &mut line).is_ok() {
            (&stream).write_all(&line).ok();
        }
    }
}

/// Reports the timeouts the stream came with as a first line, then echoes as [`Echo`].
struct TimeoutProbe;

impl StreamOwner for TimeoutProbe {
    fn adopt(self: Box<Self>, mut stream: Connection, pending: Vec<u8>) {
        let timeouts = format!("{:?} {:?}\n", stream.read_timeout().ok(), stream.write_timeout().ok());
        if stream.write_all(timeouts.as_bytes()).is_ok() {
            Box::new(Echo).adopt(stream, pending);
        }
    }
}

#[test]
fn an_adopted_stream_outlives_the_request_timeouts() -> TestResult {
    let short = Duration::from_millis(100);
    let fixture = start_with(
        (),
        |(), _request: Request| Reply::streaming(Response::success(), Box::new(TimeoutProbe)),
        ConnectionDeadlines {
            read_timeout: short,
            read_deadline: Duration::from_secs(1),
            write_timeout: short,
            write_deadline: Duration::from_secs(1),
        },
    )?;

    let mut stream = connect(&fixture.socket)?;
    stream.write_all(VERSION)?;
    stream.write_all(b"\n")?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    assert_eq!(serde_json::from_str::<Response>(&line)?, Response::success());
    line.clear();
    reader.read_line(&mut line)?;
    assert_eq!(line, "Some(None) Some(None)\n");

    // idle well past the request-phase read timeout and deadline before the owner hears more
    thread::sleep(Duration::from_millis(1200));
    stream.write_all(b"late frame\n")?;
    line.clear();
    reader.read_line(&mut line)?;
    assert_eq!(line, "echo:late frame\n");
    Ok(())
}

/// Records that it was told it will never get the connection.
struct Abandoned(Arc<AtomicBool>);

impl StreamOwner for Abandoned {
    fn adopt(self: Box<Self>, _stream: Connection, _pending: Vec<u8>) {}

    fn abandon(self: Box<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[test]
fn stream_owner_takes_only_an_ok_connection() -> TestResult {
    let abandoned = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&abandoned);
    let fixture = start((), move |(), request: Request| {
        if request.cmd == ngterm_proto::Command::Version {
            Reply::streaming(Response::success(), Box::new(Echo))
        } else {
            Reply::streaming(Response::failure("refused"), Box::new(Abandoned(Arc::clone(&flag))))
        }
    })?;

    let mut stream = connect(&fixture.socket)?;
    stream.write_all(VERSION)?;
    stream.write_all(b"\nframe-1 frame-2\n")?;
    let mut reader = BufReader::new(&stream);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    assert_eq!(serde_json::from_str::<Response>(&first)?, Response::success());
    let mut second = String::new();
    reader.read_line(&mut second)?;
    assert_eq!(second, "echo:frame-1 frame-2\n");

    let response = answer(&fixture.socket, br#"{"cmd":"tree"}"#)?;
    assert_eq!(response, Response::failure("refused"));
    // the owner hears of it right after the response is written
    let deadline = std::time::Instant::now() + CLIENT_TIMEOUT;
    while !abandoned.load(Ordering::SeqCst) {
        assert!(std::time::Instant::now() < deadline, "the owner was never abandoned");
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// Hands the connection to the test when it adopts one; it keeps the default `abandon`.
struct Taker(mpsc::Sender<Connection>);

impl StreamOwner for Taker {
    fn adopt(self: Box<Self>, stream: Connection, _pending: Vec<u8>) {
        self.0.send(stream).ok();
    }
}

#[test]
fn an_owner_of_a_failed_reply_never_gets_the_connection() -> TestResult {
    let (taken_tx, taken) = mpsc::channel();
    let fixture = start((), move |(), _: Request| {
        Reply::streaming(Response::failure("refused"), Box::new(Taker(taken_tx.clone())))
    })?;
    let mut stream = connect(&fixture.socket)?;
    stream.write_all(VERSION)?;
    stream.write_all(b"\n")?;
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    assert_eq!(serde_json::from_str::<Response>(&line)?, Response::failure("refused"));
    // the server closes the connection instead of handing it over
    line.clear();
    assert_eq!(reader.read_line(&mut line)?, 0, "{line:?}");
    assert!(taken.try_recv().is_err(), "the owner adopted a failed connection");
    Ok(())
}

/// The handler's state for deferred replies: the senders it holds until a `version` request finishes them.
type Deferred = Vec<ReplySender>;

fn defer_tree_finish_on_version(deferred: &mut Deferred, request: &Request) -> Reply {
    if request.cmd == ngterm_proto::Command::Tree {
        let (reply, sender) = Reply::deferred();
        deferred.push(sender);
        return reply;
    }
    if deferred.is_empty() {
        return Response::failure("nothing deferred yet").into();
    }
    for sender in deferred.drain(..) {
        sender.send(Response::with_result(json!("finished later")));
    }
    Response::success().into()
}

#[test]
fn a_deferred_reply_holds_its_connection_not_the_main_loop() -> TestResult {
    let fixture = start(Deferred::new(), |deferred: &mut Deferred, request: Request| {
        defer_tree_finish_on_version(deferred, &request)
    })?;
    let mut waiting = connect(&fixture.socket)?;
    waiting.write_all(br#"{"cmd":"tree"}"#)?;
    waiting.write_all(b"\n")?;
    // the main loop keeps answering while the deferred connection waits; the first `ok` finished it
    let deadline = Instant::now() + CLIENT_TIMEOUT;
    while answer(&fixture.socket, VERSION)? != Response::success() {
        assert!(
            Instant::now() < deadline,
            "the deferred request never reached the handler"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        read_response(&waiting)?,
        Some(Response::with_result(json!("finished later")))
    );
    Ok(())
}

#[test]
fn a_deferred_reply_dropped_unsent_answers_shutting_down() -> TestResult {
    let fixture = start((), |(), _: Request| Reply::deferred().0)?;
    assert_eq!(
        answer(&fixture.socket, VERSION)?,
        Response::failure("the app is shutting down")
    );
    Ok(())
}

/// A deferred reply may be answered with another deferred one, and the reply that finally settles it may stream.
#[test]
fn a_deferred_reply_may_defer_again_and_then_stream() -> TestResult {
    let fixture = start((), |(), _: Request| {
        let (outer, first) = Reply::deferred();
        let (inner, second) = Reply::deferred();
        first.send(inner);
        second.send(Reply::streaming(Response::success(), Box::new(Echo)));
        outer
    })?;
    let mut stream = connect(&fixture.socket)?;
    stream.write_all(VERSION)?;
    stream.write_all(b"\nframe\n")?;
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    assert_eq!(serde_json::from_str::<Response>(&line)?, Response::success());
    line.clear();
    reader.read_line(&mut line)?;
    assert_eq!(line, "echo:frame\n");
    Ok(())
}

/// What `on_undelivered` did for a reply: `Ok` when its step ran, `Err` when the server let go of it.
fn undelivered(response: Response, client_reads: bool) -> TestResult<Result<(), mpsc::RecvTimeoutError>> {
    let (ran, runs) = mpsc::channel();
    let fixture = start(Some(ran), move |ran: &mut Option<mpsc::Sender<()>>, _: Request| {
        let ran = ran.take();
        Reply::from(response.clone()).on_undelivered(Undelivered::new(move || {
            if let Some(ran) = ran {
                let _ = ran.send(());
            }
        }))
    })?;
    let mut client = connect(&fixture.socket)?;
    client.write_all(VERSION)?;
    client.write_all(b"\n")?;
    if client_reads {
        assert!(read_response(&client)?.ok_or("no reply")?.ok);
    } else {
        // the answer comes, and its rest does not fit
        client.read_exact(&mut [0])?;
        drop(client);
    }
    Ok(runs.recv_timeout(CLIENT_TIMEOUT))
}

#[test]
fn a_reply_that_its_client_did_not_get_in_full_is_undelivered() -> TestResult {
    let big = Response::with_result(json!("x".repeat(BIG_RESPONSE_BYTES)));
    assert_eq!(undelivered(big.clone(), false)?, Ok(()));
    let released = Err(mpsc::RecvTimeoutError::Disconnected);
    assert_eq!(undelivered(big, true)?, released);
    assert_eq!(undelivered(Response::success(), true)?, released);
    Ok(())
}

/// `tree` waits, and `version` answers if the client of the `tree` is gone.
#[test]
fn a_deferred_reply_knows_when_its_client_is_gone() -> TestResult {
    for deferred_twice in [false, true] {
        let fixture = start(None, move |waiting: &mut Option<ReplySender>, request: Request| {
            if request.cmd == ngterm_proto::Command::Tree {
                let (reply, sender) = Reply::deferred();
                *waiting = Some(if deferred_twice {
                    let (inner, second) = Reply::deferred();
                    sender.send(inner);
                    second
                } else {
                    sender
                });
                return reply;
            }
            Response::with_result(json!(waiting.as_ref().map(ReplySender::is_gone))).into()
        })?;
        let until = |expected: Response| -> TestResult {
            let deadline = Instant::now() + CLIENT_TIMEOUT;
            while answer(&fixture.socket, VERSION)? != expected {
                assert!(Instant::now() < deadline, "never {expected:?}");
                thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        };
        let mut client = connect(&fixture.socket)?;
        client.write_all(b"{\"cmd\":\"tree\"}\n")?;
        until(Response::with_result(json!(false)))?;
        drop(client);
        until(Response::with_result(json!(true)))?;
    }
    Ok(())
}

/// The app's state over the core, as a frontend holds it: a request that waits on the network answers later, its next
/// step a delayed main-loop task (`ngterm-gpui`'s and `ngterm-headless`'s `AppState::handle_request`).
struct App {
    core: Core,
    main_loop: std::sync::Weak<FakeMainLoop<App>>,
}

impl App {
    fn handle(&mut self, request: &Request) -> Reply {
        match self.core.begin(request) {
            Dispatched::Done(response) => response.into(),
            Dispatched::Pending { after, resume } => {
                let (reply, sender) = Reply::deferred();
                self.schedule(after, resume, sender);
                reply
            }
        }
    }

    fn schedule(&self, after: Duration, resume: Resume, sender: ReplySender) {
        let Some(main_loop) = self.main_loop.upgrade() else {
            return;
        };
        let _ = main_loop.post_after(
            after,
            Box::new(move |app: &mut App| match resume(&mut app.core) {
                Dispatched::Done(response) => sender.send(response),
                Dispatched::Pending { after, resume } => app.schedule(after, resume, sender),
            }),
        );
    }
}

/// An ssh run that holds until the test releases it, then answers an empty listing.
struct HeldRunner {
    entered: std::sync::Mutex<Option<mpsc::Sender<()>>>,
    release: std::sync::Mutex<mpsc::Receiver<()>>,
}

impl RemoteCommandRunner for HeldRunner {
    fn run(&self, _: &[String], _: Duration) -> RemoteCommandResult {
        if let Some(entered) = self.entered.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = entered.send(());
        }
        let _ = self
            .release
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv_timeout(CLIENT_TIMEOUT);
        let listing = json!({"ok": true, "result": {"remote": {
            "endpoint": {"executable": "/ngterm-session", "socketDirectory": "/private"},
            "presentation": 1,
            "sessions": []
        }}});
        RemoteCommandResult {
            status: 0,
            stdout: listing.to_string(),
            stderr: String::new(),
        }
    }
}

/// Upstream's `testARemoteRenameOverTheSocketLeavesTheAcceptLoopFreeWhileTheServerHoldsIt` (#1109): while another
/// machine holds one client's request, another client's request is still answered.
#[test]
fn a_request_answers_while_another_clients_remote_request_waits_on_its_host() -> TestResult {
    let (entered, reached) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let runner = Arc::new(HeldRunner {
        entered: std::sync::Mutex::new(Some(entered)),
        release: std::sync::Mutex::new(held),
    });
    let main_loop = Arc::new(FakeMainLoop::spawn_with(move || {
        let mut core = core();
        core.set_remote_runner(runner);
        App {
            core,
            main_loop: std::sync::Weak::new(),
        }
    })?);
    let weak = Arc::downgrade(&main_loop);
    main_loop.post(Box::new(move |app: &mut App| app.main_loop = weak))?;
    let dir = short_dir()?;
    let socket = dir.path().join("ngterm.sock");
    let mut server = ControlServer::new(&socket);
    server.start(
        Arc::clone(&main_loop) as Arc<dyn MainLoop<App>>,
        |app: &mut App, request: Request| app.handle(&request),
    )?;

    let mut tree = connect(&socket)?;
    tree.write_all(br#"{"cmd":"live.tree","args":{"host":"origin"}}"#)?;
    tree.write_all(b"\n")?;
    reached.recv_timeout(CLIENT_TIMEOUT)?;

    let asked = Instant::now();
    let list = answer(&socket, br#"{"cmd":"window.list"}"#)?;
    assert!(list.ok, "{list:?}");
    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "the list waited {:?} behind the held request",
        asked.elapsed()
    );

    release.send(())?;
    let listed = read_response(&tree)?.ok_or("no reply to the held request")?;
    assert!(listed.ok, "{listed:?}");
    server.stop();
    Ok(())
}

/// The pipe a socket path names, as a client opens it by hand.
#[cfg(windows)]
fn pipe_path(socket: &Path) -> String {
    format!(r"\\.\pipe\{}", ngterm_core::paths::control_pipe_name(socket))
}

#[cfg(windows)]
type Pipe =
    interprocess::os::windows::named_pipe::DuplexPipeStream<interprocess::os::windows::named_pipe::pipe_mode::Bytes>;

#[cfg(windows)]
#[test]
fn windows_the_socket_path_names_its_pipe_and_no_file() -> TestResult {
    let fixture = start_core()?;
    assert!(!fixture.socket.exists(), "a pipe server creates nothing at the path");
    // every spelling of the path names the server's pipe
    let spelling = PathBuf::from(fixture.socket.to_string_lossy().to_uppercase().replace('\\', "/"));
    assert_version_ok(&spelling)?;
    let raw = Pipe::connect_by_path(pipe_path(&fixture.socket).as_str())?;
    assert_eq!(raw.server_process_id()?, std::process::id());
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_a_long_socket_path_is_served() -> TestResult {
    let dir = short_dir()?;
    let socket = dir.path().join("s".repeat(150));
    let mut server = ControlServer::new(&socket);
    server.start(Arc::new(core_loop()?) as Arc<dyn MainLoop<Core>>, core_handler())?;
    assert_version_ok(&socket)
}

/// A process holding the pipe's name without the socket's lock keeps the owner from binding: a pipe cannot be taken
/// over, as a stale socket file is.
#[cfg(windows)]
#[test]
fn windows_a_pipe_name_held_elsewhere_fails_the_bind() -> TestResult {
    use interprocess::os::windows::named_pipe::{PipeListenerOptions, pipe_mode::Bytes};
    let dir = short_dir()?;
    let socket = dir.path().join("ngterm.sock");
    let squatter = PipeListenerOptions::new()
        .path(pipe_path(&socket).as_str())
        .create_duplex::<Bytes>()?;
    let main_loop: Arc<dyn MainLoop<Core>> = Arc::new(core_loop()?);
    let mut server = ControlServer::new(&socket);
    assert!(!server.is_refused(), "the lock is free");
    match server.start(Arc::clone(&main_loop), core_handler()) {
        Err(ServerError::Bind { source, .. }) => assert_eq!(source.kind(), io::ErrorKind::AddrInUse, "{source}"),
        other => return Err(format!("not a bind error: {other:?}").into()),
    }
    assert!(!server.is_running());
    drop(squatter);
    server.start(main_loop, core_handler())?;
    assert_version_ok(&socket)
}

/// The pipe refuses a client that reaches it through the network redirector, as a remote one would.
#[cfg(windows)]
#[test]
fn windows_a_remote_client_is_refused() -> TestResult {
    let fixture = start_core()?;
    let remote = format!(
        r"\\localhost\pipe\{}",
        ngterm_core::paths::control_pipe_name(&fixture.socket)
    );
    let connected =
        Pipe::connect_by_path_with_wait_mode(remote.as_str(), interprocess::ConnectWaitMode::Timeout(CLIENT_TIMEOUT));
    assert!(connected.is_err(), "a client through the redirector got in");
    assert_version_ok(&fixture.socket)
}

/// Every stop wakes and joins the accept thread, however the waking connection races the accept: a stop that hangs
/// fails the test at its deadline instead of holding the run.
#[test]
fn stop_returns_every_time() -> TestResult {
    let dir = short_dir()?;
    let socket = dir.path().join("ngterm.sock");
    let main_loop: Arc<dyn MainLoop<Core>> = Arc::new(core_loop()?);
    let (done_tx, done) = std::sync::mpsc::channel();
    let cycles = thread::spawn(move || -> Result<(), String> {
        for _ in 0..100 {
            let mut server = ControlServer::new(&socket);
            server
                .start(Arc::clone(&main_loop), core_handler())
                .map_err(|error| error.to_string())?;
            server.stop();
        }
        done_tx.send(()).ok();
        Ok(())
    });
    done.recv_timeout(Duration::from_secs(60))
        .map_err(|_| "a stop never returned")?;
    cycles.join().map_err(|_| "the cycles panicked")??;
    Ok(())
}

/// `shutdown(Both)` holds for good on every duplicate of either end, as a socket's does: a read in flight on a
/// duplicate ends with 0, later reads return 0 and later writes fail with `BrokenPipe`.
#[test]
fn a_shutdown_ends_every_duplicate_for_good() -> TestResult {
    for end in 0..2 {
        let (server, client) = ngterm_server::endpoint::pair()?;
        let (shut, _peer) = if end == 0 { (server, client) } else { (client, server) };
        shut.set_read_timeout(Some(CLIENT_TIMEOUT))?;
        let duplicate = shut.try_clone()?;
        let in_flight = thread::spawn(move || {
            let mut buf = [0_u8; 16];
            let read = (&duplicate).read(&mut buf).map_err(|error| error.to_string());
            (read, duplicate)
        });
        thread::sleep(Duration::from_millis(100));
        shut.shutdown(Shutdown::Both)?;
        let (read, duplicate) = in_flight.join().map_err(|_| "the reader panicked")?;
        assert_eq!(read, Ok(0), "end {end}: the read in flight");
        for (name, conn) in [("the end", &shut), ("its duplicate", &duplicate)] {
            let mut buf = [0_u8; 16];
            assert_eq!((&*conn).read(&mut buf)?, 0, "end {end}: a later read on {name}");
            let write = (&*conn).write(b"x").map_err(|error| error.kind());
            assert_eq!(
                write,
                Err(io::ErrorKind::BrokenPipe),
                "end {end}: a later write on {name}"
            );
        }
    }
    Ok(())
}
