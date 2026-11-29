//! .NET's named-mutex directories before a PowerShell starts on a PTY, on Linux and macOS: a program named `pwsh` or
//! `powershell` finds `.dotnet`, `.dotnet/shm` and `.dotnet/lockfiles`, owner-only, in the runtime directory its
//! environment names (`XDG_RUNTIME_DIR` on Linux, `TMPDIR` on macOS), so the PowerShell processes a restore starts at
//! once never race to create them. Any other program, or a runtime directory that does not exist, gets nothing made.
//!
//! The PowerShell is `/bin/sh` under that name: what is made is made before the program runs.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use ngterm_pty::{Command, Size, Spawned};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MUTEX_DIRECTORIES: [&str; 3] = [".dotnet", ".dotnet/shm", ".dotnet/lockfiles"];

/// Run `program` to its end on a PTY, with only `runtime` as its runtime directory in its environment.
fn run(program: &Path, runtime: &Path) -> TestResult {
    let command = Command::new(program)
        .args(["-c", "exit 0"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("XDG_RUNTIME_DIR", runtime)
        .env("TMPDIR", runtime);
    let Spawned { master, mut child } = ngterm_pty::spawn(&command, Size::cells(24, 80))?;
    assert!(child.wait()?.success());
    drop(master);
    Ok(())
}

/// `/bin/sh` under the name `name`, in `dir`.
fn shell_named(dir: &Path, name: &str) -> TestResult<std::path::PathBuf> {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin)?;
    let program = bin.join(name);
    symlink("/bin/sh", &program)?;
    Ok(program)
}

fn runtime_directory(dir: &Path) -> TestResult<std::path::PathBuf> {
    let runtime = dir.join("run");
    fs::create_dir(&runtime)?;
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700))?;
    Ok(runtime)
}

#[test]
fn a_powershell_finds_dotnets_mutex_directories_made_owner_only() -> TestResult {
    for name in ["pwsh", "powershell", "PWSH"] {
        let dir = tempfile::tempdir()?;
        let runtime = runtime_directory(dir.path())?;
        run(&shell_named(dir.path(), name)?, &runtime)?;
        for below in MUTEX_DIRECTORIES {
            let metadata = fs::symlink_metadata(runtime.join(below))?;
            assert!(metadata.is_dir(), "{name}: {below} is no directory");
            assert_eq!(
                metadata.permissions().mode() & 0o7777,
                0o700,
                "{name}: the mode of {below}"
            );
        }
    }
    Ok(())
}

#[test]
fn directories_already_there_keep_what_they_hold() -> TestResult {
    let dir = tempfile::tempdir()?;
    let runtime = runtime_directory(dir.path())?;
    let session = runtime.join(".dotnet/shm/session1");
    fs::create_dir_all(&session)?;
    run(&shell_named(dir.path(), "pwsh")?, &runtime)?;
    assert!(session.is_dir());
    assert!(runtime.join(".dotnet/lockfiles").is_dir());
    Ok(())
}

#[test]
fn another_program_gets_nothing_made() -> TestResult {
    let dir = tempfile::tempdir()?;
    let runtime = runtime_directory(dir.path())?;
    for name in ["sh", "pwsh-helper", "mypwsh"] {
        run(&shell_named(dir.path(), name)?, &runtime)?;
    }
    assert_eq!(fs::read_dir(&runtime)?.count(), 0);
    Ok(())
}

#[test]
fn a_runtime_directory_that_does_not_exist_is_not_made() -> TestResult {
    let dir = tempfile::tempdir()?;
    let missing = dir.path().join("gone");
    run(&shell_named(dir.path(), "pwsh")?, &missing)?;
    assert!(!missing.exists());
    Ok(())
}
