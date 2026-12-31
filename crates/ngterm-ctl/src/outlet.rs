//! If anybody can still get what a command prints. A read of mail with ack takes the mail out of the mailbox, so a
//! command that does such a read must first know that its output has another end: sshd does not end the command of a
//! client that is gone, if the command has no terminal.
//!
//! - A pipe or a socket is closed after its other end closed. A socket whose peer ended only its own writes is open.
//! - A terminal is closed after it hung up.
//! - A file and the null device are never closed.
//!
//! An output that the system cannot tell about counts as open. That is a Unix socket whose peer ended only its reads,
//! and a TCP socket whose peer closed and did not reset the connection.

use std::io;

use crate::Failure;
use crate::client::ClientError;

/// The standard stream that a command prints its mail to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outlet {
    Stdout,
    Stderr,
}

impl Outlet {
    /// If nobody can get what this process writes here.
    pub fn is_closed(self) -> bool {
        match self {
            Self::Stdout => sys::is_closed(&io::stdout()),
            Self::Stderr => sys::is_closed(&io::stderr()),
        }
    }
}

/// The failure of a read of mail that prints to standard output. If that output is closed, the process ends here as
/// each command does that writes to it. On Unix, SIGPIPE ends it if the write gives EPIPE, as for a pipe with no reader.
/// After each other error (EIO of a terminal that hung up), and on Windows, the panic of `println!` ends it.
pub fn failure(error: ClientError) -> Failure {
    if Outlet::Stdout.is_closed() {
        println!();
    }
    error.into()
}

#[cfg(unix)]
mod sys {
    use std::os::fd::{AsFd, AsRawFd as _};

    /// `POLLOUT` is asked for macOS alone: it reports a closed end only for an event that was asked for. `POLLNVAL` is
    /// no closed end: macOS gives it for a device that it cannot poll.
    pub(super) fn is_closed(output: &impl AsFd) -> bool {
        let mut probe = libc::pollfd {
            fd: output.as_fd().as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        // SAFETY: `probe` is one live `pollfd`, and its descriptor is borrowed for the call, which does not block.
        let ready = unsafe { libc::poll(&raw mut probe, 1, 0) };
        ready > 0 && probe.revents & (libc::POLLHUP | libc::POLLERR) != 0
    }
}

#[cfg(windows)]
mod sys {
    use std::os::windows::io::{AsHandle, AsRawHandle as _};

    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_PIPE_CLOSING_STATE, FILE_PIPE_DISCONNECTED_STATE, FILE_PIPE_LOCAL_INFORMATION, FilePipeLocalInformation,
        NtQueryInformationFile,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    /// Asks for the state of the pipe, because `PeekNamedPipe` refuses an end that can only write. The query fails for
    /// a console, a file, the null device and an absent handle.
    pub(super) fn is_closed(output: &impl AsHandle) -> bool {
        let mut status = IO_STATUS_BLOCK::default();
        let mut pipe = FILE_PIPE_LOCAL_INFORMATION::default();
        let Ok(length) = u32::try_from(size_of_val(&pipe)) else {
            return false;
        };
        // SAFETY: the handle is borrowed for the call; both outputs are live and of the types that this class fills.
        let answer = unsafe {
            NtQueryInformationFile(
                output.as_handle().as_raw_handle(),
                &raw mut status,
                (&raw mut pipe).cast(),
                length,
                FilePipeLocalInformation,
            )
        };
        answer >= 0
            && matches!(
                pipe.NamedPipeState,
                FILE_PIPE_CLOSING_STATE | FILE_PIPE_DISCONNECTED_STATE
            )
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::time::{Duration, Instant};

    use super::*;

    /// Waits for `is_closed` after a test dropped the other end: a child that another test starts can hold a copy of it.
    fn closes(is_closed: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !is_closed() {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    #[test]
    fn a_pipe_is_closed_only_after_its_reader_is_gone() {
        let (reader, mut writer) = io::pipe().unwrap();
        assert!(!sys::is_closed(&writer));
        writer.write_all(b"unread").unwrap();
        assert!(!sys::is_closed(&writer), "unread bytes");
        drop(reader);
        assert!(closes(|| sys::is_closed(&writer)));
    }

    #[test]
    fn a_file_and_the_null_device_are_never_closed() {
        assert!(!sys::is_closed(&tempfile::tempfile().unwrap()));
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        assert!(!sys::is_closed(
            &std::fs::OpenOptions::new().write(true).open(null).unwrap()
        ));
    }

    #[test]
    fn a_failure_with_an_open_output_is_the_error() {
        assert!(!Outlet::Stdout.is_closed());
        assert!(!Outlet::Stderr.is_closed());
        assert!(matches!(failure(ClientError::new("gone")), Failure::Local(message) if message == "gone"));
    }

    #[cfg(unix)]
    #[test]
    fn a_full_pipe_with_a_reader_is_open() {
        use std::os::fd::AsRawFd as _;

        let (_reader, mut writer) = io::pipe().unwrap();
        // SAFETY: the descriptor is the open pipe end `writer` owns, and the flags are plain integers.
        let set = unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        assert_eq!(set, 0);
        while writer.write(&[0; 4096]).is_ok() {}
        assert!(!sys::is_closed(&writer));
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_is_closed_after_its_peer_closed_and_not_after_a_half_close() {
        use std::net::Shutdown;
        use std::os::unix::net::UnixStream;

        let (ours, theirs) = UnixStream::pair().unwrap();
        assert!(!sys::is_closed(&ours));
        theirs.shutdown(Shutdown::Write).unwrap();
        assert!(!sys::is_closed(&ours), "the peer ended only its writes");
        drop(theirs);
        assert!(closes(|| sys::is_closed(&ours)));
    }

    #[cfg(unix)]
    #[test]
    fn a_terminal_is_open_until_it_hangs_up() {
        use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

        let (mut master, mut terminal) = (-1, -1);
        // SAFETY: both descriptors are live outputs, and the optional name, attributes and size are left out.
        let opened = unsafe {
            libc::openpty(
                &raw mut master,
                &raw mut terminal,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(opened, 0);
        // SAFETY: `openpty` succeeded, so the descriptor is open and nothing else owns it.
        let master = unsafe { OwnedFd::from_raw_fd(master) };
        // SAFETY: as above.
        let terminal = unsafe { OwnedFd::from_raw_fd(terminal) };
        // `openpty` does not set it, and a child of another test would hold the master until it ends
        // SAFETY: the descriptor is the open one that `master` owns, and the flag is a plain integer.
        let set = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        assert_eq!(set, 0);
        assert!(!sys::is_closed(&terminal));
        drop(master);
        assert!(closes(|| sys::is_closed(&terminal)));
    }
}
