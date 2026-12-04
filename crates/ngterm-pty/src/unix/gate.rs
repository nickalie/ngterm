//! A child held before its program runs: it inherits the read end of a pipe under the descriptor number
//! [`GATE_VARIABLE`] names (portable-pty keeps it open, `build/patches/portable-pty/0010-inherited-fd.patch`), and the
//! program it runs reads one byte from it ([`pass_gate`]) before it runs the program it holds. The [`Gate`] keeps the
//! write end: its release writes the byte, and its drop closes the pipe, which the child reads as the end of the hold
//! with no byte, so the program it holds never runs.

use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};

use portable_pty::CommandBuilder;

use super::fd::set_cloexec;
use crate::{Size, Spawned};

/// The variable naming a held child's gate descriptor.
pub const GATE_VARIABLE: &str = "NGTERM_PTY_GATE";

/// What lets a held child run ([`crate::spawn_gated`]).
#[derive(Debug)]
pub struct Gate {
    write: File,
}

impl Gate {
    /// Let the child run. A child that ended meanwhile is no error.
    ///
    /// # Errors
    ///
    /// The byte could not be written.
    pub fn release(mut self) -> io::Result<()> {
        match self.write.write_all(&[1]) {
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            written => written,
        }
    }
}

pub(crate) fn spawn_gated(mut builder: CommandBuilder, size: Size) -> io::Result<(Spawned, Gate)> {
    let (read, write) = pipe()?;
    builder.inherit_fd(Some(read.as_raw_fd()));
    builder.env(GATE_VARIABLE, read.as_raw_fd().to_string());
    let spawned = super::spawn(builder, size)?;
    drop(read);
    Ok((
        spawned,
        Gate {
            write: File::from(write),
        },
    ))
}

/// A pipe, both ends close-on-exec: (read, write).
fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1 as libc::c_int; 2];
    // SAFETY: `fds` has room for the two descriptors `pipe` writes on success.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor was just created and nothing else owns it.
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    // SAFETY: as above.
    let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    set_cloexec(std::os::fd::AsFd::as_fd(&read))?;
    set_cloexec(std::os::fd::AsFd::as_fd(&write))?;
    Ok((read, write))
}

/// Wait in a held child until its gate is released; the descriptor is closed either way. A caller runs the program it
/// holds next, without [`GATE_VARIABLE`] in its environment.
///
/// # Errors
///
/// [`GATE_VARIABLE`] names no open descriptor; the gate closed unreleased ([`io::ErrorKind::UnexpectedEof`]); the read
/// failed.
pub fn pass_gate() -> io::Result<()> {
    pass(descriptor(std::env::var(GATE_VARIABLE).ok().as_deref())?)
}

/// The gate descriptor [`GATE_VARIABLE`]'s `value` names: a number past the standard streams.
fn descriptor(value: Option<&str>) -> io::Result<RawFd> {
    value
        .and_then(|fd| fd.parse().ok())
        .filter(|fd| *fd > 2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{GATE_VARIABLE} names no descriptor")))
}

/// [`pass_gate`] on the descriptor `fd`.
fn pass(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fcntl` only reads the descriptor's flags; no memory is passed.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is open and this process was given it to own.
    let mut gate = unsafe { File::from_raw_fd(fd) };
    let mut byte = [0u8; 1];
    loop {
        match gate.read(&mut byte) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the gate closed unreleased",
                ));
            }
            Ok(_) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::IntoRawFd as _;

    use super::*;

    #[test]
    fn a_released_gate_is_passed_and_a_closed_one_is_not() {
        let (read, write) = pipe().unwrap();
        Gate {
            write: File::from(write),
        }
        .release()
        .unwrap();
        pass(read.into_raw_fd()).unwrap();

        let (read, write) = pipe().unwrap();
        drop(write);
        assert_eq!(
            pass(read.into_raw_fd()).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn releasing_a_gate_whose_child_ended_is_no_error() {
        let (read, write) = pipe().unwrap();
        drop(read);
        Gate {
            write: File::from(write),
        }
        .release()
        .unwrap();
    }

    #[test]
    fn the_variable_names_a_descriptor_past_the_standard_streams() {
        assert_eq!(descriptor(Some("7")).unwrap(), 7);
        for value in [None, Some(""), Some("seven"), Some("2"), Some("-1")] {
            assert_eq!(
                descriptor(value).unwrap_err().kind(),
                io::ErrorKind::NotFound,
                "{value:?}"
            );
        }
    }

    #[test]
    fn a_gate_that_cannot_be_read_is_not_passed() {
        let (_read, write) = pipe().unwrap();
        let err = pass(write.into_raw_fd()).unwrap_err();
        assert_ne!(err.kind(), io::ErrorKind::UnexpectedEof, "{err}");
    }

    #[test]
    fn a_closed_descriptor_is_no_gate() {
        let (read, _write) = pipe().unwrap();
        let fd = read.into_raw_fd();
        // SAFETY: closes the descriptor this test owns
        unsafe { libc::close(fd) };
        assert!(pass(fd).is_err());
    }
}
