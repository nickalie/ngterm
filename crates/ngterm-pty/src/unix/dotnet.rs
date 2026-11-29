//! .NET's named-mutex directories, made before a PowerShell starts on a PTY.
//!
//! .NET 10.0.13 to 10.0.15 make `.dotnet`, `.dotnet/shm` and, on macOS, `.dotnet/lockfiles` in the user's runtime
//! directory (`XDG_RUNTIME_DIR` on Linux, `TMPDIR` on macOS) as a temporary directory renamed into place. A rename
//! replaces an empty directory, so when two PowerShell processes start at once on a fresh runtime directory (a restore
//! after a login), one can keep a handle to a directory the other replaced, and its line editor then fails on every
//! prompt (dotnet/runtime#136236, fixed in 10.0.16). .NET uses a directory that is already there as it is, so a
//! PowerShell gets them made first, owner-only, as .NET makes them. A runtime directory that does not exist is left
//! to .NET. Windows' named mutexes are kernel objects, with no such directory.

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;

use crate::Command;

#[cfg(target_os = "linux")]
const RUNTIME_DIRECTORY: Option<&str> = Some("XDG_RUNTIME_DIR");
#[cfg(target_os = "macos")]
const RUNTIME_DIRECTORY: Option<&str> = Some("TMPDIR");
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const RUNTIME_DIRECTORY: Option<&str> = None;

const MUTEX_DIRECTORIES: [&str; 3] = [".dotnet", ".dotnet/shm", ".dotnet/lockfiles"];

const OWNER_ONLY: u32 = 0o700;

/// Make .NET's named-mutex directories in the runtime directory of `command` when it runs PowerShell.
pub(crate) fn prepare(command: &Command) {
    if !is_powershell(&command.program) {
        return;
    }
    let Some(runtime) = RUNTIME_DIRECTORY.and_then(|key| variable(command, key)) else {
        return;
    };
    let runtime = Path::new(&runtime);
    if !runtime.is_dir() {
        return;
    }
    for below in MUTEX_DIRECTORIES {
        let path = runtime.join(below);
        if let Err(err) = owner_only_directory(&path) {
            tracing::debug!(path = %path.display(), %err, "no .NET mutex directory before PowerShell");
            return;
        }
    }
}

fn is_powershell(program: &OsStr) -> bool {
    let name = Path::new(program).file_name().unwrap_or(program);
    name.eq_ignore_ascii_case("pwsh") || name.eq_ignore_ascii_case("powershell")
}

/// The value of `key` in the environment `command` starts with, if not empty.
fn variable(command: &Command, key: &str) -> Option<OsString> {
    let value = match command.env.iter().rev().find(|(name, _)| name == key) {
        Some((_, value)) => Some(value.clone()),
        None if command.env_clear || command.env_remove.iter().any(|name| name == key) => None,
        None => std::env::var_os(key),
    };
    value.filter(|value| !value.is_empty())
}

fn owner_only_directory(path: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(OWNER_ONLY).create(path) {
        // the umask can take bits off the mode a directory is made with
        Ok(()) => fs::set_permissions(path, Permissions::from_mode(OWNER_ONLY)),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_given_wins_over_the_inherited_one() {
        let key = "PATH";
        let inherited = std::env::var_os(key).filter(|value| !value.is_empty());
        let given = Command::new("pwsh").env(key, "/first").env(key, "/last");
        assert_eq!(variable(&given, key), Some(OsString::from("/last")));
        assert_eq!(variable(&Command::new("pwsh"), key), inherited);
        assert_eq!(variable(&Command::new("pwsh").env_clear(), key), None);
        assert_eq!(variable(&Command::new("pwsh").env_remove(key), key), None);
        assert_eq!(variable(&Command::new("pwsh").env(key, ""), key), None);
    }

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
}
