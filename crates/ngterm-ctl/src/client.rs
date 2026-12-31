//! A blocking, one-request-per-connection client for the control socket, ported from `SocketClient.swift`: connect,
//! write the request line, read the single response line, decode it.
//!
//! The connection is ngterm-server's [`Connection`]: the `AF_UNIX` socket at the path on Linux and macOS, the named
//! pipe the path names on Windows. A failed connect reads the same on every OS: the errno's own text on Unix, and
//! on Windows the POSIX text of the same failure (a missing pipe is `No such file or directory`, as a missing socket
//! is), so scripts and upstream's strings match whichever OS answers.

use std::fmt;
use std::io::{self, ErrorKind, Read};
use std::path::Path;
use std::time::{Duration, Instant};

use ngterm_proto::{ControlResult, ControlTree, MAX_REQUEST_LINE_BYTES, Request, Response};
pub use ngterm_server::Connection;

use crate::outlet::Outlet;
use crate::socket;

/// `sizeof(sockaddr_un.sun_path)`: a path must be shorter, its NUL included. Windows has no such limit: the pipe's
/// name is derived from the path ([`ngterm_core::paths::control_pipe_name`]) and always fits.
#[cfg(target_os = "linux")]
const SUN_PATH_CAPACITY: Option<usize> = Some(108);
#[cfg(all(unix, not(target_os = "linux")))]
const SUN_PATH_CAPACITY: Option<usize> = Some(104);
#[cfg(windows)]
const SUN_PATH_CAPACITY: Option<usize> = None;
/// Cap on a response line. A `session.text --all` response carries the whole scrollback and can reach several MiB;
/// the cap only guards against a runaway read.
const MAX_LINE_BYTES: usize = 64 << 20;
const READ_CHUNK: usize = 64 * 1024;

/// A failure talking to the socket (connect, write, read, decode), as opposed to a server-side `{"ok":false}`, which
/// is a valid [`Reply`] (upstream's `SocketClientError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientError {
    /// What follows `Error: ` on stderr.
    pub message: String,
    /// The kind of a failed connect's error (`ENOENT` and a missing pipe are both [`ErrorKind::NotFound`]), `None`
    /// for every other failure.
    pub connect_error: Option<ErrorKind>,
}

impl ClientError {
    /// A failure other than a failed connect.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            connect_error: None,
        }
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// A decoded response beside the bytes it arrived as. `--json` prints `raw` unchanged, so a field this build does
/// not model still reaches the caller.
#[derive(Debug, Clone)]
pub struct Reply {
    pub response: Response,
    /// The response line without its trailing newline.
    pub raw: Vec<u8>,
}

impl Reply {
    /// The line `--json` prints.
    #[must_use]
    pub fn line(&self) -> String {
        String::from_utf8_lossy(&self.raw).into_owned()
    }
}

/// The OS's own text for an I/O error (`strerror`), without the `(os error N)` suffix std appends.
pub fn os_message(error: &io::Error) -> String {
    let text = error.to_string();
    match (error.raw_os_error(), text.rfind(" (os error ")) {
        (Some(_), Some(at)) => text[..at].to_owned(),
        _ => text,
    }
}

/// Standard input, whole.
pub fn read_stdin() -> Result<Vec<u8>, crate::Failure> {
    let mut input = Vec::new();
    io::stdin()
        .read_to_end(&mut input)
        .map_err(|error| crate::Failure::Local(format!("could not read stdin: {}", os_message(&error))))?;
    Ok(input)
}

/// A `--stdin` payload whose contract is text: an invalid byte refuses it whole (upstream's `decodeTypedStdin`).
pub fn decode_typed_stdin(input: Vec<u8>) -> Result<String, crate::Failure> {
    String::from_utf8(input).map_err(|_| crate::Failure::Usage("stdin must be valid UTF-8".to_owned()))
}

/// What a failed connect says after `failed: `: the OS's text on Unix; on Windows the POSIX text of the failures a
/// socket shares with a pipe, so the message is the same whichever OS answers, and the OS's own text otherwise.
fn connect_reason(error: &io::Error) -> String {
    #[cfg(windows)]
    if error.raw_os_error().is_some() {
        match error.kind() {
            ErrorKind::NotFound => return "No such file or directory".to_owned(),
            ErrorKind::ConnectionRefused => return "Connection refused".to_owned(),
            ErrorKind::PermissionDenied => return "Permission denied".to_owned(),
            _ => {}
        }
    }
    os_message(error)
}

/// The sentence after a failed connect. A refusal and a missing socket are the two the ownership lock narrows, and
/// only to an owner being there: the server keeps the lock after a failed bind, so a held lock never says how the
/// socket came to be unreachable.
fn connect_hint(error: &io::Error, path: &Path) -> &'static str {
    if !matches!(error.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) {
        return "is ngterm running?";
    }
    if socket::ownership_lock_held(path) == Some(true) {
        "the socket owner is present but not accepting connections"
    } else {
        "ngterm may be stopped or unable to accept connections"
    }
}

/// Connects to `path`. The length check comes first, as upstream's, so an over-long path reports itself rather than
/// a generic connect failure.
pub fn connect(path: &Path) -> Result<Connection, ClientError> {
    let len = path.as_os_str().as_encoded_bytes().len();
    if SUN_PATH_CAPACITY.is_some_and(|capacity| len >= capacity) {
        return Err(ClientError::new(format!(
            "socket path too long ({len} bytes): {}",
            path.display()
        )));
    }
    ngterm_server::connect(path).map_err(|error| ClientError {
        message: format!(
            "connect({}) failed: {} — {}",
            path.display(),
            connect_reason(&error),
            connect_hint(&error, path)
        ),
        connect_error: Some(error.kind()),
    })
}

/// Reads up to (and excluding) the first newline. `None` on EOF before any byte, a read error, or a line over
/// [`MAX_LINE_BYTES`]; a final line without a newline still counts.
fn read_line(stream: &mut impl Read) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let mut chunk = vec![0; READ_CHUNK];
    loop {
        let n = match stream.read(&mut chunk) {
            Ok(0) => return (!line.is_empty()).then_some(line),
            Ok(n) => n,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        if let Some(end) = chunk[..n].iter().position(|&byte| byte == b'\n') {
            line.extend_from_slice(&chunk[..end]);
            return Some(line);
        }
        line.extend_from_slice(&chunk[..n]);
        if line.len() > MAX_LINE_BYTES {
            return None;
        }
    }
}

/// One line of a streaming connection without its newline, a byte at a time, so nothing behind it (a frame right
/// behind a reply) is consumed before its reader asks. `None` at the end of the connection, on a read error, or past
/// `cap` bytes.
pub fn read_socket_line(socket: &Connection, cap: usize) -> Option<Vec<u8>> {
    read_line_with(cap, |byte| (&*socket).read(byte))
}

/// [`read_socket_line`] over `read`, which fills the one-byte buffer it is given; `Ok(0)` ends the line's source.
pub fn read_line_with(cap: usize, mut read: impl FnMut(&mut [u8]) -> io::Result<usize>) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match read(&mut byte) {
            Ok(1) if byte[0] == b'\n' => return Some(line),
            Ok(1) => line.push(byte[0]),
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            _ => return None,
        }
        if line.len() > cap {
            return None;
        }
    }
}

/// Writes all of `data` to `stream`, looping over short writes: a peer that hung up yields `EPIPE` rather than
/// SIGPIPE, whatever the process's SIGPIPE disposition (upstream's `SO_NOSIGPIPE`): `MSG_NOSIGNAL` on Unix, with
/// the socket option ngterm-server's connect sets on macOS as well; a Windows pipe has no signal, and a write to a
/// gone peer fails with [`ErrorKind::BrokenPipe`].
#[cfg(windows)]
pub fn send_all(mut stream: &Connection, data: &[u8]) -> io::Result<()> {
    io::Write::write_all(&mut stream, data)
}

/// Writes all of `data` to `stream`, looping over short writes: a peer that hung up yields `EPIPE` rather than
/// SIGPIPE, whatever the process's SIGPIPE disposition (upstream's `SO_NOSIGPIPE`): `MSG_NOSIGNAL` on Unix, with
/// the socket option ngterm-server's connect sets on macOS as well.
#[cfg(unix)]
pub fn send_all(stream: &Connection, mut data: &[u8]) -> io::Result<()> {
    use std::os::fd::AsRawFd as _;
    let fd = stream.as_raw_fd();
    while !data.is_empty() {
        let (buf, len) = (data.as_ptr().cast::<libc::c_void>(), data.len());
        // SAFETY: `fd` is the stream's open socket, borrowed for the call; `buf` and `len` describe the live slice
        // `data`, which `send` only reads.
        let sent = unsafe { libc::send(fd, buf, len, libc::MSG_NOSIGNAL) };
        match usize::try_from(sent) {
            Ok(0) => return Err(io::Error::from(ErrorKind::WriteZero)),
            Ok(n) => data = &data[n..],
            Err(_) => {
                let error = io::Error::last_os_error();
                if error.kind() != ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }
    Ok(())
}

/// Sends `request` as one newline-terminated JSON line to `path` and decodes the one response line.
pub fn send(path: &Path, request: &Request) -> Result<Reply, ClientError> {
    exchange(path, request, None, None)
}

/// [`send`], giving up once `limit` has passed since the connection was made: the write and every read of the reply
/// wait at most what is left of it. For a caller that must not hang on an instance whose main loop has stalled (an
/// agent's hook, which the agent waits on), where a lost reply costs less than the wait.
pub fn send_within(path: &Path, request: &Request, limit: Duration) -> Result<Reply, ClientError> {
    exchange(path, request, Some(limit), None)
}

/// Sends a `request` whose reply goes to `outlet` and nowhere else, such as a read of mail with ack. It fails without
/// the request if `outlet` is closed. If `outlet` closes before the reply, it hangs up, so that the app keeps the mail.
/// With a `limit`, it gives up as [`send_within`] does.
pub fn send_heard(
    path: &Path,
    request: &Request,
    limit: Option<Duration>,
    outlet: Outlet,
) -> Result<Reply, ClientError> {
    if outlet.is_closed() {
        return Err(ClientError::new("the output is closed"));
    }
    exchange(path, request, limit, Some(outlet))
}

fn exchange(
    path: &Path,
    request: &Request,
    limit: Option<Duration>,
    outlet: Option<Outlet>,
) -> Result<Reply, ClientError> {
    let mut data =
        serde_json::to_vec(request).map_err(|error| ClientError::new(format!("could not encode request: {error}")))?;
    // the server rejects a line over the shared cap and closes the connection: say so before writing instead of
    // failing the write against the closing peer
    if data.len() > MAX_REQUEST_LINE_BYTES {
        return Err(ClientError::new(format!(
            "request too large ({} bytes, cap {MAX_REQUEST_LINE_BYTES}) — split the input into smaller requests",
            data.len()
        )));
    }
    data.push(b'\n');
    let mut stream = connect(path)?;
    let deadline = limit.map(|limit| Instant::now() + limit);
    if let Some(limit) = limit {
        stream
            .set_write_timeout(Some(limit.max(MIN_WAIT)))
            .map_err(|error| ClientError::new(format!("cannot bound the write: {}", os_message(&error))))?;
    }
    // main restores SIGPIPE's default action for stdout, so the request goes out with MSG_NOSIGNAL: a write to a
    // hung-up peer (one that rejected the line) is an EPIPE error here, not a silent death
    send_all(&stream, &data).map_err(|error| ClientError::new(format!("write failed: {}", os_message(&error))))?;
    let raw = match (outlet, deadline) {
        (Some(outlet), deadline) => read_line(&mut Heard {
            stream: &stream,
            deadline,
            is_closed: &|| outlet.is_closed(),
        }),
        (None, Some(deadline)) => read_line(&mut Bounded {
            stream: &stream,
            deadline,
        }),
        (None, None) => read_line(&mut stream),
    };
    let raw = raw.ok_or_else(|| match (limit, deadline) {
        (Some(limit), Some(deadline)) if Instant::now() >= deadline => ClientError::new(format!(
            "no response from {} within {} ms",
            path.display(),
            limit.as_millis()
        )),
        _ => ClientError::new(format!("no response from {}", path.display())),
    })?;
    let response =
        decode_response(&raw).map_err(|error| ClientError::new(format!("could not decode response: {error}")))?;
    Ok(Reply { response, raw })
}

/// The shortest wait a socket timeout is given: std refuses a zero one.
const MIN_WAIT: Duration = Duration::from_millis(1);

/// A connection read until `deadline`: each read waits at most what is left, and fails as timed out once nothing is.
struct Bounded<'a> {
    stream: &'a Connection,
    deadline: Instant,
}

impl Read for Bounded<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        // macOS refuses a socket option (EINVAL) once the peer has closed, even with its reply still buffered: such
        // a socket's read cannot wait, so it goes ahead unbounded
        if let Err(error) = self.stream.set_read_timeout(Some(left.max(MIN_WAIT)))
            && error.kind() != ErrorKind::InvalidInput
        {
            return Err(error);
        }
        (&*self.stream).read(buf)
    }
}

/// How often a wait for a reply looks at the output that the reply is for.
const LOOK_INTERVAL: Duration = Duration::from_millis(100);

/// A connection read until `deadline`, or until the output that the bytes are for closed.
struct Heard<'a> {
    stream: &'a Connection,
    deadline: Option<Instant>,
    is_closed: &'a dyn Fn() -> bool,
}

impl Read for Heard<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let look = Instant::now() + LOOK_INTERVAL;
            let result = Bounded {
                stream: self.stream,
                deadline: self.deadline.map_or(look, |deadline| deadline.min(look)),
            }
            .read(buf);
            let waits =
                matches!(&result, Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut));
            if !waits || self.deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return result;
            }
            if (self.is_closed)() {
                return Err(ErrorKind::BrokenPipe.into());
            }
        }
    }
}

/// Decodes a response line as upstream's `JSONDecoder().decode(ControlResponse.self, …)`: a result field this build
/// models typed must decode as its type when present (a field it does not model is ignored), so a malformed one fails
/// the whole reply, `--json` included, instead of reading as absent.
fn decode_response(raw: &[u8]) -> serde_json::Result<Response> {
    let response: Response = serde_json::from_slice(raw)?;
    let Some(result) = response.result.as_ref().filter(|result| !result.is_null()) else {
        return Ok(response);
    };
    // the shared result object: `id`, `windows`, `affected` and the fields later commands add to it
    serde_json::from_value::<ControlResult>(result.clone())?;
    if let Some(tree) = result.get("tree").filter(|tree| !tree.is_null()) {
        serde_json::from_value::<ControlTree>(tree.clone())?;
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn a_modelled_result_field_that_does_not_decode_fails_the_reply() {
        let tree =
            br#"{"ok":true,"result":{"tree":{"workspaces":[{"id":"W","name":"w","active":true,"sessions":[]}]}}}"#;
        assert!(decode_response(tree).is_ok());
        assert!(decode_response(br#"{"ok":true,"result":{"tree":null,"other":5}}"#).is_ok());
        assert!(decode_response(br#"{"ok":true,"result":{"tree":{"workspaces":5}}}"#).is_err());
        let unflagged = br#"{"ok":true,"result":{"tree":{"workspaces":[{"id":"W","name":"w","active":true,
            "sessions":[{"id":"S","name":"s","cwd":"/","active":true,"scratch":false}]}]}}}"#;
        assert!(
            decode_response(unflagged).is_err(),
            "a session node without its required flagged"
        );
    }

    #[test]
    fn a_result_field_of_the_wrong_type_fails_the_reply() {
        let windows = br#"{"ok":true,"result":{"windows":[{"id":"W","name":"w","open":true,"active":false}]}}"#;
        assert!(decode_response(windows).is_ok());
        assert!(decode_response(br#"{"ok":true,"result":{"id":"S","affected":2,"unmodelled":[1]}}"#).is_ok());
        assert!(decode_response(br#"{"ok":true,"result":null}"#).is_ok());
        for malformed in [
            &br#"{"ok":true,"result":{"windows":[{"id":"W","name":"w"}]}}"#[..],
            br#"{"ok":true,"result":{"windows":{}}}"#,
            br#"{"ok":true,"result":{"affected":"two"}}"#,
            br#"{"ok":true,"result":{"id":5}}"#,
        ] {
            assert!(
                decode_response(malformed).is_err(),
                "{}",
                String::from_utf8_lossy(malformed)
            );
        }
    }

    #[test]
    fn os_message_drops_the_errno_suffix() {
        let error = io::Error::from_raw_os_error(2);
        #[cfg(unix)]
        assert_eq!(os_message(&error), "No such file or directory");
        assert!(!os_message(&error).contains("os error"), "{}", os_message(&error));
        assert_eq!(os_message(&io::Error::other("plain")), "plain");
    }

    #[test]
    fn read_line_stops_at_the_first_newline() {
        let mut input = Cursor::new(b"{\"ok\":true}\nrest".to_vec());
        assert_eq!(read_line(&mut input), Some(b"{\"ok\":true}".to_vec()));
    }

    #[test]
    fn read_line_takes_a_final_line_without_newline_and_refuses_nothing() {
        assert_eq!(read_line(&mut Cursor::new(b"abc".to_vec())), Some(b"abc".to_vec()));
        assert_eq!(read_line(&mut Cursor::new(Vec::new())), None);
    }

    #[test]
    fn read_line_caps_a_runaway_line() {
        let mut input = Cursor::new(vec![b'x'; MAX_LINE_BYTES + READ_CHUNK + 1]);
        assert_eq!(read_line(&mut input), None);
    }

    /// SIGPIPE in this thread's pending set. A blocked signal is queued even while its action is "ignore", so a
    /// write that raised it shows up here.
    #[cfg(unix)]
    fn sigpipe_pending() -> bool {
        // SAFETY: an all-zero `sigset_t` is a valid (empty) set on Linux, which `sigpending` then overwrites.
        let mut pending: libc::sigset_t = unsafe { std::mem::zeroed() };
        // SAFETY: `pending` is a valid, writable `sigset_t`.
        assert_eq!(unsafe { libc::sigpending(&raw mut pending) }, 0);
        // SAFETY: `pending` was filled by `sigpending`.
        (unsafe { libc::sigismember(&raw const pending, libc::SIGPIPE) }) == 1
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_up_peer_is_an_error_without_sigpipe() {
        let (ours, theirs) = ngterm_server::endpoint::pair().unwrap();
        drop(theirs);
        // SAFETY: an all-zero `sigset_t` is a valid (empty) set on Linux.
        let mut block: libc::sigset_t = unsafe { std::mem::zeroed() };
        // SAFETY: `block` is a valid set and SIGPIPE a valid signal.
        assert_eq!(unsafe { libc::sigaddset(&raw mut block, libc::SIGPIPE) }, 0);
        // SAFETY: changes only this test thread's mask; a null old set is allowed.
        let blocked = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &raw const block, std::ptr::null_mut()) };
        assert_eq!(blocked, 0);
        let result = send_all(&ours, b"{\"cmd\":\"version\"}\n");
        let raised = sigpipe_pending();
        // SAFETY: as above; a SIGPIPE left pending is discarded on unblock, its action being "ignore" under libtest.
        let unblocked = unsafe { libc::pthread_sigmask(libc::SIG_UNBLOCK, &raw const block, std::ptr::null_mut()) };
        assert_eq!(unblocked, 0);
        assert_eq!(result.unwrap_err().kind(), ErrorKind::BrokenPipe);
        assert!(!raised, "the write raised SIGPIPE");
    }

    #[cfg(windows)]
    #[test]
    fn a_hung_up_peer_is_a_broken_pipe() {
        let (ours, theirs) = ngterm_server::endpoint::pair().unwrap();
        drop(theirs);
        let result = send_all(&ours, b"{\"cmd\":\"version\"}\n");
        assert_eq!(result.unwrap_err().kind(), ErrorKind::BrokenPipe);
    }

    #[cfg(unix)]
    #[test]
    fn an_over_long_path_is_refused_before_connecting() {
        let capacity = SUN_PATH_CAPACITY.unwrap();
        let path = format!("/tmp/{}", "x".repeat(capacity - 5));
        let error = connect(Path::new(&path)).unwrap_err();
        assert_eq!(
            error,
            ClientError::new(format!("socket path too long ({capacity} bytes): {path}"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_long_path_names_a_pipe_and_fails_as_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{}.sock", "x".repeat(200)));
        let error = connect(&path).unwrap_err();
        assert_eq!(error.connect_error, Some(ErrorKind::NotFound));
        assert!(
            error.message.starts_with(&format!(
                "connect({}) failed: No such file or directory — ",
                path.display()
            )),
            "{error}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_pipe_reads_as_a_missing_socket() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.sock");
        let error = connect(&missing).unwrap_err();
        assert_eq!(error.connect_error, Some(ErrorKind::NotFound));
        assert_eq!(
            error.message,
            format!(
                "connect({}) failed: No such file or directory — ngterm may be stopped or unable to accept \
                 connections",
                missing.display()
            )
        );
    }

    /// A peer that never answers ends a bounded read at its deadline, on every OS (a pipe's read timeout is a timer).
    #[test]
    fn a_bounded_read_gives_up_at_its_deadline() {
        let (ours, _theirs) = ngterm_server::endpoint::pair().unwrap();
        let started = Instant::now();
        let deadline = started + Duration::from_millis(200);
        let line = read_line(&mut Bounded {
            stream: &ours,
            deadline,
        });
        assert_eq!(line, None);
        assert!(Instant::now() >= deadline);
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    }

    /// An instance that takes the connection but never replies (its main loop stalled) fails a bounded send once its
    /// limit has passed, saying so, rather than holding the caller.
    #[cfg(unix)]
    #[test]
    fn a_bounded_send_to_a_stalled_instance_fails_at_its_limit() {
        let dir = tempfile::Builder::new().prefix("agc").tempdir_in("/tmp").unwrap();
        let path = dir.path().join("stalled.sock");
        // listening, never accepting: the connect lands in the backlog and the request in the socket's buffer
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let request: Request = serde_json::from_str(r#"{"cmd":"version"}"#).unwrap();
        let started = Instant::now();
        let error = send_within(&path, &request, Duration::from_millis(200)).unwrap_err();
        assert_eq!(
            error.message,
            format!("no response from {} within 200 ms", path.display())
        );
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_connect_carries_its_error_kind() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = tempfile::Builder::new().prefix("agc").tempdir_in("/tmp").unwrap();
        let missing = connect(&dir.path().join("missing.sock")).unwrap_err();
        assert_eq!(missing.connect_error, Some(ErrorKind::NotFound));
        // a socket file no socket is bound to refuses. Its socket never listens: a listener bound and dropped stays
        // open in a sibling test's child until its `exec`, which would accept the connect, and `mknod` of a socket
        // file is root's alone on macOS
        let stale = dir.path().join("stale.sock");
        bind_without_listening(stale.as_os_str().as_bytes());
        let refused = connect(&stale).unwrap_err();
        assert_eq!(refused.connect_error, Some(ErrorKind::ConnectionRefused), "{refused}");
        assert!(
            refused
                .message
                .starts_with(&format!("connect({}) failed: ", stale.display()))
        );
    }

    #[test]
    fn a_client_error_reads_as_its_message() {
        let error = ClientError::new("no response from /tmp/ngterm.sock");
        assert_eq!(error.to_string(), "no response from /tmp/ngterm.sock");
    }

    /// A connect that fails for a reason other than a refusal or a missing socket asks whether the app runs, without
    /// consulting the ownership lock (upstream's `hint(forConnect:)`).
    #[cfg(unix)]
    #[test]
    fn a_connect_failing_otherwise_asks_whether_ngterm_is_running() {
        let dir = tempfile::Builder::new().prefix("agc").tempdir_in("/tmp").unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"").unwrap();
        let path = file.join("ngterm.sock");
        let error = connect(&path).unwrap_err();
        assert_eq!(error.connect_error, Some(ErrorKind::NotADirectory));
        assert_eq!(
            error.message,
            format!(
                "connect({}) failed: Not a directory — is ngterm running?",
                path.display()
            )
        );
    }

    /// The size check runs before the connect, so the error names the size rather than a missing socket.
    #[test]
    fn a_request_over_the_line_cap_is_refused_before_connecting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.sock");
        let request: Request = serde_json::from_value(serde_json::json!({
            "cmd": "msg.send",
            "args": {"body": "x".repeat(MAX_REQUEST_LINE_BYTES)},
        }))
        .unwrap();
        let size = serde_json::to_vec(&request).unwrap().len();
        let error = send(&path, &request).unwrap_err();
        assert_eq!(
            error,
            ClientError::new(format!(
                "request too large ({size} bytes, cap {MAX_REQUEST_LINE_BYTES}) — split the input into smaller \
                 requests"
            ))
        );
    }

    /// An instance that reads the request and hangs up without a reply is no response, bounded or not; a bounded
    /// send ended before its limit does not claim the limit passed.
    #[cfg(unix)]
    #[test]
    fn an_instance_that_hangs_up_without_answering_is_no_response() {
        use std::io::BufRead as _;
        let dir = tempfile::Builder::new().prefix("agc").tempdir_in("/tmp").unwrap();
        let path = dir.path().join("silent.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            (0..2)
                .map(|_| {
                    let (stream, _) = listener.accept().unwrap();
                    let mut line = String::new();
                    io::BufReader::new(&stream).read_line(&mut line).unwrap();
                    line
                })
                .collect::<Vec<_>>()
        });
        let request: Request = serde_json::from_str(r#"{"cmd":"version"}"#).unwrap();
        let expected = format!("no response from {}", path.display());
        assert_eq!(send(&path, &request).unwrap_err().message, expected);
        let bounded = send_within(&path, &request, Duration::from_secs(30)).unwrap_err();
        assert_eq!(bounded.message, expected);
        assert_eq!(server.join().unwrap(), ["{\"cmd\":\"version\"}\n"; 2]);
    }

    /// An instance that takes the connection and hangs up without reading fails the write, rather than reading as no
    /// response: the request is larger than the socket's buffer, so the write is still going when the peer leaves.
    #[cfg(unix)]
    #[test]
    fn an_instance_that_hangs_up_before_reading_fails_the_write() {
        let dir = tempfile::Builder::new().prefix("agc").tempdir_in("/tmp").unwrap();
        let path = dir.path().join("closing.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || drop(listener.accept().unwrap()));
        let request: Request = serde_json::from_value(serde_json::json!({
            "cmd": "msg.send",
            "args": {"body": "x".repeat(MAX_REQUEST_LINE_BYTES - 1024)},
        }))
        .unwrap();
        let error = send(&path, &request).unwrap_err();
        assert!(error.message.starts_with("write failed: "), "{error}");
        assert!(!error.message.contains("os error"), "{error}");
        assert_eq!(error.connect_error, None);
        server.join().unwrap();
    }

    /// A peer that replied and hung up before the read was bounded still has its reply read: macOS refuses a socket
    /// option (EINVAL) on a connection whose peer has closed, with the reply still buffered.
    #[cfg(unix)]
    #[test]
    fn a_bounded_read_takes_the_reply_of_a_peer_that_already_hung_up() {
        let (ours, theirs) = ngterm_server::endpoint::pair().unwrap();
        send_all(&theirs, b"ok\n").unwrap();
        drop(theirs);
        let line = read_line(&mut Bounded {
            stream: &ours,
            deadline: Instant::now() + Duration::from_secs(5),
        });
        assert_eq!(line, Some(b"ok".to_vec()));
    }

    #[test]
    fn a_bounded_read_past_its_deadline_times_out_without_reading() {
        let (ours, theirs) = ngterm_server::endpoint::pair().unwrap();
        send_all(&theirs, b"late\n").unwrap();
        let mut bounded = Bounded {
            stream: &ours,
            deadline: Instant::now(),
        };
        let mut buffer = [0_u8; 8];
        assert_eq!(bounded.read(&mut buffer).unwrap_err().kind(), ErrorKind::TimedOut);
        // what was waiting is still there for the next reader
        assert_eq!(read_socket_line(&ours, 16), Some(b"late".to_vec()));
    }

    #[test]
    fn a_read_for_an_output_ends_after_the_output_closed() {
        let (ours, _theirs) = ngterm_server::endpoint::pair().unwrap();
        let looks = std::cell::Cell::new(0);
        let mut heard = Heard {
            stream: &ours,
            deadline: None,
            is_closed: &|| {
                looks.set(looks.get() + 1);
                looks.get() == 3
            },
        };
        assert_eq!(heard.read(&mut [0; 8]).unwrap_err().kind(), ErrorKind::BrokenPipe);
        assert_eq!(looks.get(), 3);
    }

    #[test]
    fn a_read_for_an_open_output_waits_for_a_late_reply() {
        let (ours, theirs) = ngterm_server::endpoint::pair().unwrap();
        // the reply comes at the second look, thus after more than one interval
        let looks = std::cell::Cell::new(0);
        let line = read_line(&mut Heard {
            stream: &ours,
            deadline: None,
            is_closed: &|| {
                looks.set(looks.get() + 1);
                if looks.get() == 2 {
                    send_all(&theirs, b"late\n").unwrap();
                }
                false
            },
        });
        assert_eq!(line, Some(b"late".to_vec()));
    }

    #[test]
    fn a_read_for_an_output_gives_up_at_its_deadline() {
        let (ours, _theirs) = ngterm_server::endpoint::pair().unwrap();
        let deadline = Instant::now() + LOOK_INTERVAL * 3 / 2;
        let line = read_line(&mut Heard {
            stream: &ours,
            deadline: Some(deadline),
            is_closed: &|| false,
        });
        assert_eq!(line, None);
        assert!(Instant::now() >= deadline);
    }

    #[test]
    fn a_streamed_line_retries_an_interrupted_read_and_leaves_what_follows() {
        let mut source = b"ok\nrest".iter();
        let mut interrupted = false;
        let line = read_line_with(16, |byte| {
            if !interrupted {
                interrupted = true;
                return Err(ErrorKind::Interrupted.into());
            }
            Ok(source.next().map_or(0, |next| {
                byte[0] = *next;
                1
            }))
        });
        assert_eq!(line, Some(b"ok".to_vec()));
        assert_eq!(source.as_slice(), b"rest");
    }

    #[test]
    fn a_streamed_line_ends_at_its_cap_its_source_or_a_read_error() {
        let endless = |byte: &mut [u8]| {
            byte[0] = b'x';
            Ok(1)
        };
        assert_eq!(read_line_with(4, endless), None);
        let mut short = b"abc".iter();
        let line = read_line_with(4, |byte| {
            Ok(short.next().map_or(0, |next| {
                byte[0] = *next;
                1
            }))
        });
        assert_eq!(line, None, "a streamed line needs its newline");
        assert_eq!(read_line_with(4, |_| Err(ErrorKind::ConnectionReset.into())), None);
    }

    /// Binds a stream socket at `path` and closes it without ever listening, leaving the socket file behind.
    #[cfg(unix)]
    fn bind_without_listening(path: &[u8]) {
        // SAFETY: an all-zero `sockaddr_un` is a valid address, the family and path written below.
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        address.sun_family = libc::sa_family_t::try_from(libc::AF_UNIX).unwrap();
        assert!(path.len() < address.sun_path.len());
        for (slot, byte) in address.sun_path.iter_mut().zip(path) {
            *slot = libc::c_char::from_ne_bytes([*byte]);
        }
        // SAFETY: `socket` takes plain integers.
        let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
        assert!(fd >= 0);
        let length = libc::socklen_t::try_from(std::mem::size_of::<libc::sockaddr_un>()).unwrap();
        // SAFETY: `address` is a valid, NUL-terminated `sockaddr_un` of `length` bytes that outlives the call.
        let bound = unsafe { libc::bind(fd, (&raw const address).cast(), length) };
        let error = std::io::Error::last_os_error();
        // SAFETY: closes the descriptor `socket` opened above, once.
        unsafe { libc::close(fd) };
        assert_eq!(bound, 0, "{error}");
    }
}
