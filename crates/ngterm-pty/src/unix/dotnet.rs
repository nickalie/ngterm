//! .NET's named-mutex directories, made before a PowerShell starts on a PTY.
//!
//! .NET 10.0.13 to 10.0.15 make `.dotnet` and `.dotnet/shm` in the user's runtime directory as a temporary directory
//! renamed into place. A rename replaces an empty directory, so when two PowerShell processes start at once on a fresh
//! runtime directory (a restore after a login), one can keep a handle to a directory the other replaced, and its line
//! editor then fails on every prompt (dotnet/runtime#136236, fixed in 10.0.16). .NET uses a directory that is already
//! there as it is, so a PowerShell gets them made first, owner-only, as .NET makes them, with `.dotnet/lockfiles`:
//! .NET uses it where it has no pthread mutexes (macOS, Linux on Arm), and an empty one does no harm elsewhere.
//!
//! The runtime directory is `XDG_RUNTIME_DIR` on Linux when it is not empty, and `TMPDIR` on macOS when it is set;
//! without it, .NET uses `$HOME/.dotnet/corefx/Runtime/SharedMemory`. A runtime directory or home that does not exist
//! is left to .NET, and so is a directory on the way that is a symlink, another user's, or writable by others.
//! PowerShell is the program, or the program line's first word when `/bin/sh -c` runs it (a plain pane's login shell
//! or command). Windows' named mutexes are kernel objects, with no such directory.

use std::ffi::OsStr;
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use portable_pty::CommandBuilder;

const HOME_FALLBACK: &str = ".dotnet/corefx/Runtime/SharedMemory";

const MUTEX_DIRECTORIES: [&str; 3] = [".dotnet", ".dotnet/shm", ".dotnet/lockfiles"];

const OWNER_ONLY: u32 = 0o700;

/// Make .NET's named-mutex directories for `command` when it runs PowerShell.
pub(super) fn prepare(command: &CommandBuilder) {
    if !runs_powershell(command.get_argv()) {
        return;
    }
    let Some((root, base)) = mutex_root(command) else {
        return;
    };
    if !root.is_dir() {
        return;
    }
    let mutexes = MUTEX_DIRECTORIES.iter().map(|below| Path::new(base).join(below));
    for path in base_directories(base).chain(mutexes).map(|below| root.join(below)) {
        if let Err(err) = owner_only_directory(&path) {
            tracing::debug!(path = %path.display(), %err, "no .NET mutex directory before PowerShell");
            return;
        }
    }
}

/// `base` and each directory on the way to it, outermost first.
fn base_directories(base: &str) -> impl Iterator<Item = PathBuf> + '_ {
    let mut ancestors: Vec<_> = Path::new(base)
        .ancestors()
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    ancestors.reverse();
    ancestors.into_iter().map(Path::to_path_buf)
}

/// The directory that must exist, and the path below it that `.dotnet` goes in.
#[cfg(target_os = "linux")]
fn mutex_root(command: &CommandBuilder) -> Option<(PathBuf, &'static str)> {
    match command.get_env("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) => Some((dir.into(), "")),
        None => home_fallback(command),
    }
}

/// The directory that must exist, and the path below it that `.dotnet` goes in.
#[cfg(target_os = "macos")]
fn mutex_root(command: &CommandBuilder) -> Option<(PathBuf, &'static str)> {
    match command.get_env("TMPDIR") {
        Some(dir) if dir.is_empty() => None,
        Some(dir) => Some((dir.into(), "")),
        None => home_fallback(command),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn mutex_root(_: &CommandBuilder) -> Option<(PathBuf, &'static str)> {
    None
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn home_fallback(command: &CommandBuilder) -> Option<(PathBuf, &'static str)> {
    let home = command.get_env("HOME").filter(|home| !home.is_empty())?;
    Some((home.into(), HOME_FALLBACK))
}

fn runs_powershell(argv: &[std::ffi::OsString]) -> bool {
    match argv {
        [program, ..] if is_powershell(program) => true,
        [shell, flag, line] if Path::new(shell).file_name() == Some(OsStr::new("sh")) && flag == "-c" => line
            .to_str()
            .and_then(line_program)
            .is_some_and(|program| is_powershell(OsStr::new(program))),
        _ => false,
    }
}

fn is_powershell(program: &OsStr) -> bool {
    let name = Path::new(program).file_name().unwrap_or(program);
    name.eq_ignore_ascii_case("pwsh") || name.eq_ignore_ascii_case("powershell")
}

/// The program a `/bin/sh -c` line runs: its first word after variable assignments and `exec`, unquoted.
fn line_program(line: &str) -> Option<&str> {
    let mut rest = line;
    loop {
        let text = rest.trim_start();
        let (word, after) = match text.chars().next()? {
            quote @ ('\'' | '"') => {
                let end = text[1..].find(quote)? + 1;
                (&text[1..end], &text[end + 1..])
            }
            _ => text.split_at(text.find(char::is_whitespace).unwrap_or(text.len())),
        };
        if word != "exec" && !is_assignment(word) {
            return Some(word);
        }
        rest = after;
    }
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn owner_only_directory(path: &Path) -> io::Result<()> {
    let made = match DirBuilder::new().mode(OWNER_ONLY).create(path) {
        Ok(()) => true,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => false,
        Err(err) => return Err(err),
    };
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)?;
    let metadata = directory.metadata()?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "not the user's own directory",
        ));
    }
    if made {
        set_owner_only(&directory)?;
    }
    Ok(())
}

// the umask can take bits off the mode a directory is made with
fn set_owner_only(directory: &File) -> io::Result<()> {
    directory.set_permissions(Permissions::from_mode(OWNER_ONLY))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powershell_is_known_by_its_file_name() {
        for program in [
            "pwsh",
            "/usr/bin/pwsh",
            "/opt/microsoft/powershell/7/pwsh",
            "PowerShell",
        ] {
            assert!(is_powershell(OsStr::new(program)), "{program}");
        }
        for program in ["sh", "/usr/bin/pwsh-preview", "pwsh.sh", "/pwsh/bash", "mypwsh"] {
            assert!(!is_powershell(OsStr::new(program)), "{program}");
        }
    }

    #[test]
    fn a_shell_line_runs_the_program_of_its_first_word() {
        for (line, program) in [
            ("/usr/bin/pwsh", Some("/usr/bin/pwsh")),
            ("  pwsh -NoLogo", Some("pwsh")),
            ("exec pwsh", Some("pwsh")),
            ("A=1 B_2=x pwsh -c 'x=1'", Some("pwsh")),
            ("'/opt/my apps/pwsh' -NoLogo", Some("/opt/my apps/pwsh")),
            ("\"/opt/pwsh\"", Some("/opt/pwsh")),
            ("ls /tmp/pwsh", Some("ls")),
            ("./x=1", Some("./x=1")),
            ("'unclosed pwsh", None),
            ("   ", None),
            ("A=1", None),
        ] {
            assert_eq!(line_program(line), program, "{line}");
        }
    }

    #[test]
    fn powershell_runs_directly_or_as_a_posix_shell_line() {
        let argv = |words: &[&str]| words.iter().map(Into::into).collect::<Vec<std::ffi::OsString>>();
        assert!(runs_powershell(&argv(&["/usr/bin/pwsh", "-NoLogo"])));
        assert!(runs_powershell(&argv(&["/bin/sh", "-c", "/usr/bin/pwsh"])));
        assert!(!runs_powershell(&argv(&["/bin/sh", "-c", "bash"])));
        assert!(!runs_powershell(&argv(&["/bin/bash", "-c", "pwsh"])));
        assert!(!runs_powershell(&argv(&["/bin/sh", "-x", "pwsh"])));
        assert!(!runs_powershell(&argv(&[])));
    }
}
