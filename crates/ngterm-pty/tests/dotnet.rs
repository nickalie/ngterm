//! .NET's named-mutex directories before a PowerShell starts on a PTY, on Linux and macOS: a program named `pwsh` or
//! `powershell` finds `.dotnet`, `.dotnet/shm` and `.dotnet/lockfiles`, owner-only, in the runtime directory its
//! environment names (`XDG_RUNTIME_DIR` on Linux, `TMPDIR` on macOS), so the PowerShell processes a restore starts at
//! once never race to create them. Without that variable they go in `$HOME/.dotnet/corefx/Runtime/SharedMemory`, as
//! .NET puts them there. A shell's script that names PowerShell counts too, as the live wrap's script for a pane's creation
//! command, and so does a PowerShell that a caller types into the shell after it starts
//! (`prepare_typed_powershell`). Any other program, a runtime directory that does not exist, or a directory on the way that is a symlink or
//! writable by others gets nothing made.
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
        .env("XDG_RUNTIME_DIR", runtime)
        .env("TMPDIR", runtime);
    run_command(command)
}

/// Run `command` to its end on a PTY, with no environment but `PATH` and its own.
fn run_command(mut command: Command) -> TestResult {
    command.env.insert(0, ("PATH".into(), "/usr/bin:/bin".into()));
    let Spawned { master, mut child } = ngterm_pty::spawn(&command.env_clear(), Size::cells(24, 80))?;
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

fn assert_owner_only_directories(root: &Path, directories: &[&str], what: &str) -> TestResult {
    for below in directories {
        let metadata = fs::symlink_metadata(root.join(below))?;
        assert!(metadata.is_dir(), "{what}: {below} is no directory");
        assert_eq!(
            metadata.permissions().mode() & 0o7777,
            0o700,
            "{what}: the mode of {below}"
        );
    }
    Ok(())
}

#[test]
fn a_powershell_finds_dotnets_mutex_directories_made_owner_only() -> TestResult {
    for name in ["pwsh", "powershell", "PWSH"] {
        let dir = tempfile::tempdir()?;
        let runtime = runtime_directory(dir.path())?;
        run(&shell_named(dir.path(), name)?, &runtime)?;
        assert_owner_only_directories(&runtime, &MUTEX_DIRECTORIES, name)?;
    }
    Ok(())
}

#[test]
fn a_powershell_that_a_shell_script_runs_finds_them_too() -> TestResult {
    let dir = tempfile::tempdir()?;
    let pwsh = shell_named(dir.path(), "pwsh-lts")?;
    for script in [
        format!("exec '{}' -c 'exit 0'", pwsh.display()),
        format!("eval 'env {} -c \"exit 0\"'", pwsh.display()),
    ] {
        let runtime = dir.path().join("run");
        let _ = fs::remove_dir_all(&runtime);
        let runtime = runtime_directory(dir.path())?;
        let command = Command::new("/bin/sh")
            .args(["-c", &script])
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("TMPDIR", &runtime);
        run_command(command)?;
        assert_owner_only_directories(&runtime, &MUTEX_DIRECTORIES, &script)?;
    }
    Ok(())
}

#[test]
fn a_powershell_typed_into_the_shell_finds_them_before_the_shell_starts() -> TestResult {
    let dir = tempfile::tempdir()?;
    let runtime = runtime_directory(dir.path())?;
    let shell = Command::new("/bin/sh")
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("TMPDIR", &runtime);
    ngterm_pty::prepare_typed_powershell(&shell, b"echo hi\n");
    assert!(!runtime.join(".dotnet").exists(), "a line that runs no PowerShell");
    ngterm_pty::prepare_typed_powershell(&shell, b"/usr/local/bin/pwsh -NoLogo\r");
    assert_owner_only_directories(&runtime, &MUTEX_DIRECTORIES, "a typed PowerShell")?;
    Ok(())
}

#[test]
fn without_a_runtime_directory_they_go_in_the_home_where_dotnet_puts_them() -> TestResult {
    let dir = tempfile::tempdir()?;
    let home = runtime_directory(dir.path())?;
    let command = Command::new(shell_named(dir.path(), "pwsh")?)
        .args(["-c", "exit 0"])
        .env("HOME", &home);
    run_command(command)?;
    let base = ".dotnet/corefx/Runtime/SharedMemory";
    assert_owner_only_directories(
        &home,
        &[".dotnet", ".dotnet/corefx", ".dotnet/corefx/Runtime", base],
        "home",
    )?;
    assert_owner_only_directories(&home.join(base), &MUTEX_DIRECTORIES, "home")
}

#[test]
fn nothing_is_made_through_a_symlink_or_a_directory_others_can_write() -> TestResult {
    let dir = tempfile::tempdir()?;
    let pwsh = shell_named(dir.path(), "pwsh")?;
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir(&elsewhere)?;
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700))?;
    let linked = runtime_directory(dir.path())?;
    symlink(&elsewhere, linked.join(".dotnet"))?;
    run(&pwsh, &linked)?;
    assert_eq!(fs::read_dir(&elsewhere)?.count(), 0);

    let open = dir.path().join("open");
    fs::create_dir_all(open.join(".dotnet"))?;
    fs::set_permissions(open.join(".dotnet"), fs::Permissions::from_mode(0o777))?;
    run(&pwsh, &open)?;
    assert_eq!(fs::read_dir(open.join(".dotnet"))?.count(), 0);
    Ok(())
}

#[test]
fn directories_already_there_keep_what_they_hold() -> TestResult {
    let dir = tempfile::tempdir()?;
    let runtime = runtime_directory(dir.path())?;
    let session = runtime.join(".dotnet/shm/session1");
    fs::create_dir_all(&session)?;
    for below in [".dotnet", ".dotnet/shm"] {
        fs::set_permissions(runtime.join(below), fs::Permissions::from_mode(0o700))?;
    }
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
