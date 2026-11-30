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
//! A command gets them when a word of its program or arguments names PowerShell: the launcher and the live wrap put a
//! pane's PowerShell inside a shell's script (`/bin/sh -c`, a login shell's `eval`, a live pane's replay), and the
//! price of a word that names it without running it is empty owner-only directories. A restored pane can also type
//! its PowerShell into the login shell after it starts, so the caller gives that input to
//! `crate::prepare_typed_powershell` before the start, and a word of it gets them the same way. Windows' named mutexes are kernel objects, with
//! no such directory.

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
    if runs_powershell(command.get_argv()) {
        make_directories(command);
    }
}

/// Make .NET's named-mutex directories for `command` when `typed`, the input typed into the shell it runs, runs
/// PowerShell.
pub(crate) fn prepare_typed(command: &CommandBuilder, typed: &[u8]) {
    if runs_powershell(&[String::from_utf8_lossy(typed).into_owned().into()]) {
        make_directories(command);
    }
}

fn make_directories(command: &CommandBuilder) {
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
    argv.iter().any(|argument| {
        argument
            .to_string_lossy()
            .split(|c: char| c.is_whitespace() || "'\"`;&|(){}<>=$\\".contains(c))
            .any(|word| is_powershell(OsStr::new(word)))
    })
}

fn is_powershell(program: &OsStr) -> bool {
    let name = Path::new(program).file_name().unwrap_or(program);
    ["pwsh", "pwsh-lts", "pwsh-preview", "powershell"]
        .iter()
        .any(|known| name.eq_ignore_ascii_case(known))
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
            "/usr/bin/pwsh-lts",
            "/usr/local/bin/pwsh-preview",
        ] {
            assert!(is_powershell(OsStr::new(program)), "{program}");
        }
        for program in ["sh", "pwsh.sh", "/pwsh/bash", "mypwsh", "pwsh-helper", ""] {
            assert!(!is_powershell(OsStr::new(program)), "{program}");
        }
    }

    #[test]
    fn powershell_runs_when_a_word_of_the_command_names_it() {
        let argv = |words: &[&str]| words.iter().map(Into::into).collect::<Vec<std::ffi::OsString>>();
        for words in [
            &["/usr/bin/pwsh", "-NoLogo"][..],
            &["/bin/sh", "-c", "exec /usr/bin/pwsh"],
            &["/bin/sh", "-c", "A=1 env pwsh -NoLogo"],
            &["/bin/sh", "-c", "exec -a name pwsh"],
            &["/bin/sh", "-c", r"/opt/my\ apps/pwsh"],
            &["/bin/bash", "-c", "'builtin' 'eval' -- '/usr/bin/pwsh -NoLogo'"],
            &[
                "/usr/bin/fish",
                "-c",
                "builtin status job-control full; builtin eval \"pwsh\"",
            ],
            &["/bin/zsh", "-c", "x; 'pwsh'"],
        ] {
            assert!(runs_powershell(&argv(words)), "{words:?}");
        }
        for words in [
            &["/bin/sh", "-c", "bash"][..],
            &["/bin/sh", "-c", "pwsh.sh; mypwsh"],
            &["/usr/bin/vim", "notes-pwsh"],
            &[],
        ] {
            assert!(!runs_powershell(&argv(words)), "{words:?}");
        }
    }
}
