//! The endpoint on a real socket or pipe, in a private temporary namespace: a server and a client exchange frames,
//! one endpoint has one server, what is left behind is cleaned up or refused, and a server keeps its lock file current.
//!
//! herdr: the tests of `src/ipc.rs` and `src/server/socket_paths.rs` at `HERDR_REV` (`build/pins.env`), licensed
//! under the Apache License 2.0, modified: ngterm's namespace and its checks.

use std::io;
use std::thread;
use std::time::Duration;

use ngterm_session::endpoint::{Endpoint, Stream, is_connection_closed_error, peer_closed};
use ngterm_session::protocol::{
    AttachClientMessage, Control, FramingError, Hello, PROTOCOL_VERSION, Role, read_frame, write_control, write_message,
};
use tempfile::TempDir;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A namespace directory, not created yet, inside a private temporary directory.
fn namespace() -> TestResult<(TempDir, Endpoint)> {
    let root = tempfile::tempdir()?;
    let endpoint = Endpoint::new(root.path().join("live"));
    Ok((root, endpoint))
}

/// A connected pair: the client's stream and the server's accepted one.
fn connected(endpoint: &Endpoint) -> TestResult<(Stream, Stream)> {
    let listener = endpoint.bind()?;
    let accept = thread::spawn(move || listener.accept());
    let client = endpoint.connect()?;
    let server = accept.join().map_err(|_| "the accepting thread panicked")??;
    Ok((client, server))
}

#[test]
fn a_client_and_the_server_exchange_frames() {
    let (_root, endpoint) = namespace().unwrap();
    let listener = endpoint.bind().unwrap();
    let server = thread::spawn(move || {
        let mut stream = listener.accept().unwrap();
        let hello = read_frame(&mut stream).unwrap().control().unwrap();
        let input = read_frame(&mut stream)
            .unwrap()
            .message::<AttachClientMessage>(PROTOCOL_VERSION)
            .unwrap();
        write_message(&mut stream, &AttachClientMessage::Detach).unwrap();
        (hello, input)
    });
    let mut client = endpoint.connect().unwrap();
    let hello = Control::Hello(Hello {
        role: Role::Attach,
        build: "test".into(),
        capabilities: Vec::new(),
    });
    write_control(&mut client, &hello).unwrap();
    let input = AttachClientMessage::Input { data: b"ls\r".to_vec() };
    write_message(&mut client, &input).unwrap();
    let reply = read_frame(&mut client).unwrap();
    assert_eq!(
        reply.message::<AttachClientMessage>(PROTOCOL_VERSION).unwrap(),
        AttachClientMessage::Detach
    );
    assert_eq!(server.join().unwrap(), (hello, input));
    assert!(matches!(read_frame(&mut client), Err(FramingError::Closed)));
}

#[test]
fn a_timed_connect_reaches_the_server() {
    let (_root, endpoint) = namespace().unwrap();
    let listener = endpoint.bind().unwrap();
    let accept = thread::spawn(move || listener.accept().map(drop));
    // held until the accept returns: a Windows listener discards a connection that ended before it was accepted and
    // waits for the next one
    let _client = endpoint.connect_timeout(Duration::from_secs(5)).unwrap();
    accept.join().unwrap().unwrap();
}

#[test]
fn nothing_listening_is_not_found() {
    let (_root, endpoint) = namespace().unwrap();
    let error = endpoint.connect().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    let error = endpoint.connect_timeout(Duration::from_millis(200)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
}

#[test]
fn a_second_server_under_a_taken_name_is_refused() {
    let (_root, endpoint) = namespace().unwrap();
    let first = endpoint.bind().unwrap();
    let error = Endpoint::new(endpoint.directory()).bind().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AddrInUse, "{error}");
    assert!(error.to_string().contains("already running"), "{error}");
    drop(first);
    // the name is free again once its server is gone
    let again = endpoint.bind().unwrap();
    let accept = thread::spawn(move || again.accept().map(drop));
    let _client = endpoint.connect().unwrap();
    accept.join().unwrap().unwrap();
}

#[test]
fn an_idle_peer_is_open_and_a_dropped_one_closed() {
    let (_root, endpoint) = namespace().unwrap();
    let (client, mut server) = connected(&endpoint).unwrap();
    assert!(!peer_closed(&mut server).unwrap());
    drop(client);
    // a child that a concurrent test forks holds a copy of the client's descriptor until its exec
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !peer_closed(&mut server).unwrap() {
        assert!(
            std::time::Instant::now() < deadline,
            "the dropped peer still reads as open"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn closed_connection_errors_are_recognized() {
    for kind in [
        io::ErrorKind::BrokenPipe,
        io::ErrorKind::ConnectionAborted,
        io::ErrorKind::ConnectionReset,
        io::ErrorKind::NotConnected,
        io::ErrorKind::UnexpectedEof,
        io::ErrorKind::WriteZero,
    ] {
        assert!(is_connection_closed_error(&io::Error::from(kind)), "{kind:?}");
    }
    assert!(!is_connection_closed_error(&io::Error::from(io::ErrorKind::TimedOut)));
}

#[cfg(unix)]
mod unix {
    use std::fs;
    use std::io::{Read as _, Write as _};
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
    use std::os::unix::process::CommandExt as _;
    use std::sync::{Arc, Barrier};
    use std::time::{Instant, SystemTime};

    use ngterm_session::endpoint::LOCK_FILE_NAME;
    use ngterm_session::server::lifecycle::{Graces, StopReason};
    use ngterm_session::server::{self, ServerConfig};

    use super::*;

    /// A socket file whose server is gone: bound and never listening, so a copy of its descriptor in a child that a
    /// concurrent test forks cannot accept a connection.
    fn leave_stale_socket(path: &std::path::Path) -> TestResult {
        use rustix::net::{AddressFamily, SocketAddrUnix, SocketType, bind, socket};
        let socket = socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
        bind(&socket, &SocketAddrUnix::new(path)?)?;
        Ok(())
    }

    #[test]
    fn the_socket_lives_in_an_owner_only_directory() {
        let (_root, endpoint) = namespace().unwrap();
        let _listener = endpoint.bind().unwrap();
        assert_eq!(endpoint.socket_path(), endpoint.directory().join("server.sock"));
        assert_eq!(endpoint.to_string(), endpoint.socket_path().display().to_string());
        let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(endpoint.directory()), 0o700);
        assert_eq!(mode(endpoint.socket_path()), 0o600);
        assert_eq!(mode(&endpoint.directory().join(LOCK_FILE_NAME)), 0o600);
    }

    #[test]
    fn a_directory_others_reach_is_closed_to_them() {
        let (_root, endpoint) = namespace().unwrap();
        fs::create_dir(endpoint.directory()).unwrap();
        fs::set_permissions(endpoint.directory(), fs::Permissions::from_mode(0o755)).unwrap();
        let _listener = endpoint.bind().unwrap();
        let mode = fs::metadata(endpoint.directory()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn a_symlinked_namespace_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("elsewhere");
        fs::create_dir(&target).unwrap();
        let link = root.path().join("live");
        symlink(&target, &link).unwrap();
        let error = Endpoint::new(&link).bind().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert!(!target.join("server.sock").exists());
    }

    #[test]
    fn an_over_long_socket_path_is_refused_before_anything_is_created() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("d".repeat(120));
        let error = Endpoint::new(&directory).bind().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        assert!(error.to_string().contains("longer than the"), "{error}");
        assert!(!directory.exists());
    }

    #[test]
    fn a_stale_socket_is_replaced() {
        let (_root, endpoint) = namespace().unwrap();
        fs::create_dir(endpoint.directory()).unwrap();
        leave_stale_socket(endpoint.socket_path()).unwrap();
        assert!(endpoint.socket_path().exists());
        let listener = endpoint.bind().unwrap();
        let accept = thread::spawn(move || listener.accept().map(drop));
        let _client = endpoint.connect().unwrap();
        accept.join().unwrap().unwrap();
    }

    #[test]
    fn a_server_that_holds_the_lock_keeps_the_namespace() {
        // a racing server between its lock and its listen: its socket is not there or not listening yet, so the
        // probe alone would find a stale socket and remove it
        let (_root, endpoint) = namespace().unwrap();
        fs::create_dir(endpoint.directory()).unwrap();
        leave_stale_socket(endpoint.socket_path()).unwrap();
        let lock = fs::File::create(endpoint.directory().join(LOCK_FILE_NAME)).unwrap();
        lock.try_lock().unwrap();
        let error = endpoint.bind().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AddrInUse, "{error}");
        assert!(error.to_string().contains("already running"), "{error}");
        assert!(endpoint.socket_path().exists(), "the lock holder's socket was removed");
        // as a server's listener releases it: a child that a concurrent test forks can share the open file
        lock.unlock().unwrap();
        drop(lock);
        let _listener = endpoint.bind().unwrap();
    }

    #[test]
    fn racing_servers_over_a_stale_socket_leave_one_listening() {
        const SERVERS: usize = 8;
        let (_root, endpoint) = namespace().unwrap();
        fs::create_dir(endpoint.directory()).unwrap();
        leave_stale_socket(endpoint.socket_path()).unwrap();
        let start = Arc::new(Barrier::new(SERVERS));
        let racers: Vec<_> = (0..SERVERS)
            .map(|_| {
                let endpoint = endpoint.clone();
                let start = Arc::clone(&start);
                thread::spawn(move || {
                    start.wait();
                    endpoint.bind()
                })
            })
            .collect();
        let mut listeners = Vec::new();
        for racer in racers {
            match racer.join().unwrap() {
                Ok(listener) => listeners.push(listener),
                Err(error) => assert_eq!(error.kind(), io::ErrorKind::AddrInUse, "{error}"),
            }
        }
        assert_eq!(listeners.len(), 1, "every racer but one is refused");
        let listener = listeners.pop().unwrap();
        let accept = thread::spawn(move || listener.accept().map(drop));
        let _client = endpoint.connect().unwrap();
        accept.join().unwrap().unwrap();
    }

    #[test]
    fn the_server_removes_only_the_socket_it_bound() {
        let (_root, endpoint) = namespace().unwrap();
        drop(endpoint.bind().unwrap());
        assert!(!endpoint.socket_path().exists());

        let listener = endpoint.bind().unwrap();
        fs::remove_file(endpoint.socket_path()).unwrap();
        fs::write(endpoint.socket_path(), b"a replacement's").unwrap();
        drop(listener);
        assert_eq!(fs::read(endpoint.socket_path()).unwrap(), b"a replacement's");
    }

    /// A child that another thread forks holds a copy of each descriptor until its exec, the lock's too: a server
    /// that stops in that time frees the namespace all the same.
    #[test]
    fn a_child_before_its_exec_does_not_keep_a_stopped_server_s_namespace() {
        let (_root, endpoint) = namespace().unwrap();
        let listener = endpoint.bind().unwrap();
        let (mut forked, forked_end) = io::pipe().unwrap();
        let (release_end, mut release) = io::pipe().unwrap();
        let (forked_fd, release_fd) = (forked_end.as_raw_fd(), release_end.as_raw_fd());
        let mut command = std::process::Command::new("true");
        let hold_until_released = move || {
            let mut byte = 0_u8;
            // SAFETY: write is async-signal-safe, and the byte outlives the call.
            unsafe { libc::write(forked_fd, (&raw const byte).cast(), 1) };
            // SAFETY: read is async-signal-safe, and the byte outlives the call.
            unsafe { libc::read(release_fd, (&raw mut byte).cast(), 1) };
            Ok(())
        };
        // SAFETY: the hook makes only async-signal-safe calls and allocates nothing.
        unsafe { command.pre_exec(hold_until_released) };
        let child = thread::spawn(move || {
            let status = command.status();
            drop((forked_end, release_end));
            status
        });
        forked.read_exact(&mut [0]).unwrap();

        drop(listener);
        let rebound = endpoint.bind();

        release.write_all(&[0]).unwrap();
        assert!(child.join().unwrap().unwrap().success());
        let error = rebound.err();
        assert!(
            error.is_none(),
            "the stopped server's namespace stays locked: {error:?}"
        );
    }

    fn is_locked(endpoint: &Endpoint) -> TestResult<bool> {
        let lock = fs::File::open(endpoint.directory().join(LOCK_FILE_NAME))?;
        let locked = lock.try_lock().is_err();
        let _ = lock.unlock();
        Ok(locked)
    }

    /// The listener that handed the endpoint over stops, and the server that took it over keeps the namespace.
    #[test]
    fn a_server_that_handed_the_endpoint_over_leaves_the_lock_to_its_replacement() {
        let (_root, endpoint) = namespace().unwrap();
        let original = endpoint.bind().unwrap();
        let [socket, lock] = original.handoff_fds().unwrap();
        let replacement = endpoint.adopt(socket, lock).unwrap();
        original.relinquish();
        replacement.claim();

        drop(original);

        assert!(is_locked(&endpoint).unwrap(), "the replacement's lock was released");
        let error = endpoint.bind().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AddrInUse, "{error}");
        let accept = thread::spawn(move || replacement.accept().map(drop));
        let _client = endpoint.connect().unwrap();
        accept.join().unwrap().unwrap();
    }

    /// A replacement that stops before its commit (a handoff's rollback) leaves the namespace to the server that
    /// still serves it.
    #[test]
    fn an_unclaimed_replacement_leaves_the_lock_to_the_serving_server() {
        let (_root, endpoint) = namespace().unwrap();
        let original = endpoint.bind().unwrap();
        let [socket, lock] = original.handoff_fds().unwrap();
        drop(endpoint.adopt(socket, lock).unwrap());

        assert!(is_locked(&endpoint).unwrap(), "the serving server's lock was released");
        assert!(
            endpoint.socket_path().exists(),
            "the serving server's socket was removed"
        );
        let accept = thread::spawn(move || original.accept().map(drop));
        let _client = endpoint.connect().unwrap();
        accept.join().unwrap().unwrap();
    }

    /// Four days back: past macOS's three-day `/tmp` cleaner.
    const AGED: Duration = Duration::from_hours(4 * 24);

    fn age(path: &std::path::Path) -> TestResult {
        let then = SystemTime::now().checked_sub(AGED).ok_or("no time four days back")?;
        fs::File::open(path)?.set_times(fs::FileTimes::new().set_accessed(then).set_modified(then))?;
        Ok(())
    }

    /// Whether `path` was modified within the last minute.
    fn is_fresh(path: &std::path::Path) -> TestResult<bool> {
        let modified = fs::metadata(path)?.modified()?;
        Ok(SystemTime::now()
            .duration_since(modified)
            .is_ok_and(|age| age < Duration::from_secs(60)))
    }

    fn inode(path: &std::path::Path) -> TestResult<u64> {
        Ok(fs::metadata(path)?.ino())
    }

    #[test]
    fn the_lock_is_kept_current_through_the_held_descriptor() {
        let (_root, endpoint) = namespace().unwrap();
        let listener = endpoint.bind().unwrap();
        let lock = endpoint.directory().join(LOCK_FILE_NAME);
        let held = inode(&lock).unwrap();
        age(&lock).unwrap();
        assert!(!is_fresh(&lock).unwrap());

        listener.keep_current().unwrap();

        assert!(is_fresh(&lock).unwrap());
        let accessed = fs::metadata(&lock).unwrap().accessed().unwrap();
        assert!(SystemTime::now().duration_since(accessed).unwrap_or_default() < Duration::from_secs(60));
        assert_eq!(inode(&lock).unwrap(), held, "the lock file was replaced");
        let second = fs::File::open(&lock).unwrap();
        assert!(second.try_lock().is_err(), "the listener no longer holds the lock");
        let accept = thread::spawn(move || listener.accept().map(drop));
        let _client = endpoint.connect().unwrap();
        accept.join().unwrap().unwrap();
    }

    #[test]
    fn a_deleted_lock_is_not_brought_back() {
        let (_root, endpoint) = namespace().unwrap();
        let listener = endpoint.bind().unwrap();
        let lock = endpoint.directory().join(LOCK_FILE_NAME);
        fs::remove_file(&lock).unwrap();

        listener.keep_current().unwrap();

        assert!(!lock.exists());
    }

    /// A server that reuses a lock file left days ago touches it at its start, through the descriptor it locked, while
    /// it listens.
    #[test]
    fn a_server_touches_a_reused_stale_lock_as_it_starts() {
        let (_root, endpoint) = namespace().unwrap();
        fs::DirBuilder::new().mode(0o700).create(endpoint.directory()).unwrap();
        let lock = endpoint.directory().join(LOCK_FILE_NAME);
        fs::write(&lock, b"").unwrap();
        age(&lock).unwrap();
        let left = inode(&lock).unwrap();
        let directory = endpoint.directory().to_path_buf();
        let config = ServerConfig {
            graces: Graces {
                startup: Duration::from_secs(2),
                idle: Duration::from_millis(100),
            },
            ..ServerConfig::default()
        };
        let server = thread::spawn(move || server::run(&directory, &config));

        let deadline = Instant::now() + Duration::from_secs(5);
        while !is_fresh(&lock).unwrap() {
            assert!(Instant::now() < deadline, "the server never touched its lock");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(inode(&lock).unwrap(), left, "the lock file was replaced");
        assert!(
            fs::File::open(&lock).unwrap().try_lock().is_err(),
            "the server does not hold the lock"
        );
        assert_eq!(server.join().unwrap().unwrap(), StopReason::Idle);
    }
}

#[cfg(windows)]
mod windows {
    use interprocess::os::windows::named_pipe::{PipeListenerOptions, pipe_mode};
    use ngterm_session::endpoint::{PIPE_PREFIX, pipe_name};

    use super::*;

    #[test]
    fn the_pipe_is_named_after_the_namespace_directory() {
        let (_root, endpoint) = namespace().unwrap();
        assert_eq!(endpoint.pipe_name(), pipe_name(endpoint.directory()));
        assert!(endpoint.pipe_name().starts_with(PIPE_PREFIX));
        assert_eq!(endpoint.to_string(), format!(r"\\.\pipe\{}", endpoint.pipe_name()));
        let _listener = endpoint.bind().unwrap();
        assert!(endpoint.directory().is_dir());
    }

    #[test]
    fn a_pipe_another_listener_holds_is_refused() {
        let (_root, endpoint) = namespace().unwrap();
        let path = format!(r"\\.\pipe\{}", endpoint.pipe_name());
        let _squatter = PipeListenerOptions::new()
            .path(path.as_str())
            .create_duplex::<pipe_mode::Bytes>()
            .unwrap();
        let error = endpoint.bind().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AddrInUse, "{error}");
    }

    /// No lock file to keep current: the namespace's directory holds nothing the server touches.
    #[test]
    fn keeping_the_endpoint_current_is_a_no_op() {
        let (_root, endpoint) = namespace().unwrap();
        let listener = endpoint.bind().unwrap();
        listener.keep_current().unwrap();
        assert_eq!(std::fs::read_dir(endpoint.directory()).unwrap().count(), 0);
    }
}
