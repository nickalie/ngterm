//! The process table a pane's foreground is read through ([`ngterm_host::ProcessTable`]) on every OS, standing in for
//! upstream's `sysctl` reads in `Ghostty/ForegroundProcess.swift`: the quit-time restore capture, the `tree`'s
//! foreground fields and a live restart's working directory.
//!
//! - Linux ([`linux`]): `/proc/<pid>/cmdline` for an argv, `/proc/<pid>/stat` for the ids and the terminal's
//!   foreground group ([`crate::procfs`]), a scan of every stat line for a group's members, `/proc/<pid>/cwd`.
//! - macOS: `sysctl(KERN_PROCARGS2)` for an argv ([`parse_procargs`], upstream's), `sysctl(KERN_PROC_PID)`'s
//!   `kinfo_proc` for the ids and the terminal's foreground group, `sysctl(KERN_PROC_PGRP)` for a group's members
//!   (upstream's `processGroup`), `getsid` for the session, `proc_pidinfo(PROC_PIDVNODEPATHINFO)` for the working
//!   directory (upstream's `workingDirectory`).
//! - Windows: `NtQueryInformationProcess(ProcessCommandLineInformation)` split with `CommandLineToArgvW` for an argv
//!   (herdr's; a pane's `cmd.exe /D /S /C "<line>"` read whole instead, its line as `cmd` reads it,
//!   `ngterm_core::command_restore::command_wrapper_argv`), its basic information for the parent, the process environment block's current directory for the
//!   working directory (herdr's). Windows has neither process groups nor sessions, so they are modelled for core's
//!   foreground reads (`ngterm_core::restore::capture`): a process stands in for its own group, as in herdr, which
//!   holds it and those live descendants that are not in the background ([`ConsoleMember::is_apart_from`]: a shell
//!   without job control keeps its children in its group); a process this
//!   one started (the app's pane program on its pseudoconsole) leads its session, as a terminal's spawned child does
//!   on Unix, and any other's session is zero. A console has no foreground group either; [`console_foreground`]
//!   stands in for it, over an in-app pane's job ([`job_foreground`]) or a live pane's shell's descendants
//!   ([`ProcessTable::terminal_foreground`](ngterm_host::ProcessTable::terminal_foreground)). It reads the host of a
//!   process's console (`NtQueryInformationProcess(ProcessConsoleHostProcess)`), because `GetConsoleProcessList` answers
//!   only a process on that console, and its console process group from its process parameters. Microsoft documents
//!   neither, so a shell that does not give both keeps the foreground.
//!
//! A process's image path and its own `PATH` (Duplicate as Companion's lookup, upstream's `executablePath` and
//! `parseProcEnvironment`): Linux's `/proc/<pid>/exe` link (a ` (deleted)` suffix means the image is gone) and
//! `/proc/<pid>/environ`; macOS's `proc_pidpath` and the environment after argv in the same `KERN_PROCARGS2` blob
//! ([`parse_proc_environment`]; a platform binary's is withheld); Windows' `QueryFullProcessImageNameW` and the
//! environment block its process parameters name, read as the working directory is (`Path` in any case).
//!
//! The start of a process, as an `Instant`: the start time in Linux's stat line (ticks since boot), in macOS's
//! `kinfo_proc` and of Windows' `GetProcessTimes` (both on the wall clock).
//!
//! An argv is decoded lossily everywhere, so an undecodable byte (or an unpaired UTF-16 surrogate) becomes U+FFFD,
//! which the restore then refuses to replay, as upstream's lossy decode does.

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod msys;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::ProcTable;
#[cfg(target_os = "macos")]
pub use macos::ProcTable;
#[cfg(windows)]
pub use windows::{ProcTable, job_foreground};

use std::time::SystemTime;

use ngterm_core::command_restore::{is_command_wrapper, is_idle_shell};
use ngterm_core::shell_dialect::ShellDialect;
use ngterm_host::CommandLine;

/// Upstream's cap on a `KERN_PROCARGS2` argc (`CommandRestore.maxArgCount`): anything above is a corrupt blob.
const MAX_ARG_COUNT: i32 = 4096;

/// The argv in a macOS `KERN_PROCARGS2` blob (upstream's `CommandRestore.parseProcArgs`): a host-order `i32` argc,
/// the NUL-terminated executable path, zero or more NUL padding bytes, then `argc` NUL-terminated arguments (the
/// environment follows, [`parse_proc_environment`]), each decoded lossily. `None` for a truncated or implausible blob.
#[must_use]
pub fn parse_procargs(bytes: &[u8]) -> Option<Vec<String>> {
    procargs_fields(bytes).map(|(argv, _)| argv)
}

/// The environment in a `KERN_PROCARGS2` blob (upstream's `CommandRestore.parseProcEnvironment`): the `KEY=value`
/// strings after argv up to the first empty one, which separates them from the kernel's own `key=value` strings; the
/// first of a repeated key wins. `None` when argv is unreadable.
#[must_use]
pub fn parse_proc_environment(bytes: &[u8]) -> Option<Vec<(String, String)>> {
    let (_, rest) = procargs_fields(bytes)?;
    let strings = rest
        .split(|byte| *byte == 0)
        .take_while(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned());
    Some(environment_entries(strings))
}

/// `KEY=value` strings as pairs, in order, the first of a repeated key kept; a string whose first `=` is missing or
/// comes first (an empty key, as in Windows' hidden `=C:=C:\work` drive entries) is skipped.
#[must_use]
pub fn environment_entries(strings: impl IntoIterator<Item = String>) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = Vec::new();
    for entry in strings {
        let Some((key, value)) = entry.split_once('=').filter(|(key, _)| !key.is_empty()) else {
            continue;
        };
        if !entries.iter().any(|(known, _)| known == key) {
            entries.push((key.to_owned(), value.to_owned()));
        }
    }
    entries
}

/// The value of `PATH` among `entries`; `any_case` reads Windows' `Path` too.
#[must_use]
pub fn search_path_of(entries: &[(String, String)], any_case: bool) -> Option<String> {
    entries
        .iter()
        .find(|(key, _)| key == "PATH" || (any_case && key.eq_ignore_ascii_case("PATH")))
        .map(|(_, value)| value.clone())
}

/// A `KERN_PROCARGS2` blob's argv and the bytes after it.
fn procargs_fields(bytes: &[u8]) -> Option<(Vec<String>, &[u8])> {
    if bytes.len() <= 4 {
        return None;
    }
    let count = i32::from_ne_bytes(bytes[..4].try_into().ok()?);
    if count <= 0 || count >= MAX_ARG_COUNT {
        return None;
    }
    let count = usize::try_from(count).ok()?;
    let mut rest = &bytes[4..];
    // skip the executable path up to its NUL, then the NUL padding before argv[0]
    let path_end = rest.iter().position(|byte| *byte == 0).unwrap_or(rest.len());
    rest = &rest[path_end..];
    let padding = rest.iter().position(|byte| *byte != 0).unwrap_or(rest.len());
    rest = &rest[padding..];
    let mut argv = Vec::with_capacity(count);
    while argv.len() < count && !rest.is_empty() {
        let end = rest.iter().position(|byte| *byte == 0).unwrap_or(rest.len());
        argv.push(String::from_utf8_lossy(&rest[..end]).into_owned());
        rest = rest.get(end + 1..).unwrap_or_default();
    }
    (argv.len() == count).then_some((argv, rest))
}

/// What MSYS or Cygwin knows of a process on a console: one of its own, or a native program that one of its own started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MsysProcess {
    /// Its MSYS pid, not the one of Windows.
    pub pid: u32,
    /// The MSYS pid of its parent, which is 1 when a native program started it or the parent ended.
    pub parent: u32,
    pub group: u32,
    /// Whether `group` is the foreground process group of its terminal.
    pub has_foreground: bool,
}

/// One process of a pane, as [`console_foreground`] weighs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleMember {
    pub pid: i32,
    /// The pid of the process that started it, which can be gone.
    pub parent: i32,
    /// On the system clock, as [`ngterm_host::OwnReport::Line`].
    pub started: SystemTime,
    /// Its argv; `None` when it cannot be read (gone, or protected).
    pub argv: Option<Vec<String>>,
    /// The process that hosts its console, zero with no console; `None` when it cannot be read.
    pub console: Option<usize>,
    /// Its console process group, which gets Ctrl+Break as one; `None` when it cannot be read.
    pub group: Option<u32>,
    /// `None` when MSYS and Cygwin do not know it, or it cannot be read.
    pub msys: Option<MsysProcess>,
}

impl ConsoleMember {
    fn is_idle_shell(&self) -> bool {
        self.argv.as_deref().is_some_and(|argv| is_idle_shell(argv, None))
    }

    /// Whether its program is a POSIX shell or fish, the shells that MSYS and Cygwin bring to Windows.
    fn is_msys_shell(&self) -> bool {
        let program = self.argv.as_deref().and_then(<[String]>::first);
        program.is_some_and(|program| {
            matches!(
                ShellDialect::of_program(program),
                ShellDialect::Posix | ShellDialect::Fish
            )
        })
    }

    /// Its parent among `members`, which a process that got the pid of the parent later is not.
    fn parent_in<'a>(&self, members: &'a [Self]) -> Option<&'a Self> {
        members
            .iter()
            .find(|parent| parent.pid == self.parent && parent.started <= self.started)
    }

    fn has_msys_foreground(&self) -> bool {
        self.msys.is_some_and(|msys| msys.has_foreground)
    }

    /// Whether it is the fork of a live MSYS shell, which can lead the group of a typed job (`(make; ls)`). A shell that
    /// a native program started below an MSYS shell is none, and the parent of a typed shell is gone.
    fn is_fork_of_a_shell(&self, members: &[Self]) -> bool {
        let parent = self.parent_in(members).filter(|parent| parent.is_msys_shell());
        let of_msys = parent.and_then(|parent| parent.msys).zip(self.msys);
        of_msys.is_some_and(|(parent, fork)| parent.pid == fork.parent)
    }

    /// Whether it is in the process group of the MSYS shell that started it, which gives each typed job another one.
    fn is_in_the_group_of_its_shell(&self, members: &[Self]) -> bool {
        let Some(own) = self.msys else { return false };
        // two members with one start time can name each other as parent
        std::iter::successors(self.parent_in(members), |process| process.parent_in(members))
            .take(members.len())
            .filter(|process| process.is_msys_shell() && !process.is_fork_of_a_shell(members))
            .filter_map(|shell| shell.msys)
            .any(|shell| shell.group == own.group)
    }

    /// Whether it is known to be on another console than `shell`, or in another console process group.
    fn is_apart_from(&self, shell: &Self) -> bool {
        let console = self.console.zip(shell.console);
        let group = self.group.zip(shell.group);
        console.is_some_and(|(its, shells)| its != shells) || group.is_some_and(|(its, shells)| its != shells)
    }
}

/// What stands in on Windows for the foreground group of the console that `shell` holds, among `members` (the
/// processes of an in-app pane's job, or the descendants of a live pane's shell), `shell` included. `line` is the last
/// command line that the shell reported. Windows does not tell the foreground program, so the answer is the one program
/// that these facts leave, else `shell`:
///
/// - A `shell` that is a command wrapper (`cmd.exe /D /S /C`, [`is_command_wrapper`]) holds the foreground over what
///   it runs, as `/bin/sh -c` leads the group of every child on Unix.
/// - Only a program that the shell started counts, not what that program starts: `git log` and not its pager, an agent
///   and not its tools. An idle shell ([`is_idle_shell`]) is no program, and what it starts counts as the shell's: a
///   launcher's shell (Git for Windows' `bin\sh.exe` runs `usr\bin\bash.exe`), a fork of an MSYS shell, a shell
///   that the user typed.
/// - A program on another console, or on none, is not in the foreground: `Start-Process`, with a hidden window too, a
///   `Start-Job` worker, a GUI program.
/// - A program in another process group than the shell's is in the background: `start /b` of `cmd.exe` and `&` of an
///   MSYS shell start a native program with `CREATE_NEW_PROCESS_GROUP`.
/// - A program that `line` does not let hold the foreground ([`CommandLine::can_hold_foreground`]) is in the background:
///   `Start-Process -NoNewWindow`, a prompt helper. This needs a shell that signs its reports, the PowerShell of a live
///   pane.
///
/// The parent of an MSYS program is an MSYS fork that is gone, so nothing tells who started it. It counts only when no
/// program is known to be the shell's, and only after the start of an MSYS shell in the foreground: `shell`, or one that
/// the user typed in it. Each other shell is the parent of what it runs, so a program with no parent there is what an
/// ended program left. `&` of an MSYS shell gives such a program no process group of Windows, so it also counts only in
/// the foreground process group of its terminal, as MSYS keeps it ([`MsysProcess::has_foreground`]).
///
/// A program in the process group of an MSYS shell is no typed job: it is a process substitution, or comes from `&` with
/// no job control (a startup file, `set +m`). So a program whose parents lead to an MSYS shell does not count in the group
/// of that shell, and one with no parent does not count while any shell is in the foreground group. After `set +m`, a
/// typed program shares the group too, so the shell keeps the foreground.
///
/// `None` when `shell` is not among `members`.
#[must_use]
pub fn console_foreground(shell: i32, members: &[ConsoleMember], line: &CommandLine) -> Option<i32> {
    let root = members.iter().find(|member| member.pid == shell)?;
    Some(foreground_program(root, members, line).map_or(shell, |program| program.pid))
}

fn foreground_program<'a>(
    root: &ConsoleMember,
    members: &'a [ConsoleMember],
    line: &CommandLine,
) -> Option<&'a ConsoleMember> {
    let argv = root.argv.as_deref()?;
    let on_a_console = root.console.is_some_and(|console| console != 0);
    if !on_a_console || root.group.is_none() || is_command_wrapper(argv) {
        return None;
    }
    let origins: Vec<Origin<'a>> = members
        .iter()
        .filter_map(|member| Origin::of(member, root, members))
        .collect();
    let msys_shells = origins.iter().filter(|origin| {
        origin.program.is_none()
            && origin.is_known(root)
            && origin.member.is_msys_shell()
            && !origin.member.is_apart_from(root)
    });
    let forks_since = msys_shells
        .map(|origin| origin.member.started)
        .chain(root.is_msys_shell().then_some(root.started))
        .min()
        .filter(|_| msys_shells_wait_for_a_job(root, members));

    let mut known: Vec<&'a ConsoleMember> = Vec::new();
    let mut forked: Vec<&'a ConsoleMember> = Vec::new();
    for origin in &origins {
        let Some(program) = origin.program else { continue };
        let found = if origin.is_known(root) {
            &mut known
        } else if program.has_msys_foreground() && forks_since.is_some_and(|since| since <= origin.top.started) {
            &mut forked
        } else {
            continue;
        };
        let is_new = found.iter().all(|other| other.pid != program.pid);
        let is_in_the_background = program.is_apart_from(root) || program.is_in_the_group_of_its_shell(members);
        if is_new && !is_in_the_background && line.can_hold_foreground(program.started) {
            found.push(program);
        }
    }
    let programs = if known.is_empty() { forked } else { known };
    let [only] = programs.as_slice() else {
        return None;
    };
    let readable = only.argv.as_ref().is_some_and(|argv| !argv.is_empty());
    (readable && only.console.is_some() && only.group.is_some()).then_some(only)
}

/// Whether the MSYS shells on the console of `root` are known to be out of the foreground process group of the terminal.
fn msys_shells_wait_for_a_job(root: &ConsoleMember, members: &[ConsoleMember]) -> bool {
    let is_shell = |member: &&ConsoleMember| {
        let is_idle = member.pid == root.pid || member.is_idle_shell();
        is_idle && !member.is_fork_of_a_shell(members) && !member.is_apart_from(root)
    };
    let mut shells = members
        .iter()
        .filter(is_shell)
        .filter_map(|shell| shell.msys)
        .peekable();
    shells.peek().is_some() && shells.all(|shell| !shell.has_foreground)
}

/// Where a process below the shell of a pane comes from, as far as its parents still show it.
struct Origin<'a> {
    member: &'a ConsoleMember,
    /// The program that `member` belongs to: of it and the processes above it, the highest that is no idle shell.
    program: Option<&'a ConsoleMember>,
    /// The highest process above `member`, or `member` itself.
    top: &'a ConsoleMember,
}

impl<'a> Origin<'a> {
    /// `None` for `root`, and for a process older than `root`, whose pid the parent of `root` once had.
    fn of(member: &'a ConsoleMember, root: &ConsoleMember, members: &'a [ConsoleMember]) -> Option<Self> {
        let is_below = |process: &&ConsoleMember| process.pid != root.pid && process.started >= root.started;
        let mut top = Some(member).filter(is_below)?;
        let mut program = None;
        // two members with one start time can name each other as parent
        for _ in 0..members.len() {
            if !top.is_idle_shell() {
                program = Some(top);
            }
            let Some(parent) = top.parent_in(members).filter(is_below) else {
                break;
            };
            top = parent;
        }
        Some(Self { member, program, top })
    }

    /// Whether its processes still show that the shell `root` started it.
    fn is_known(&self, root: &ConsoleMember) -> bool {
        self.top.parent == root.pid
    }
}

#[cfg(test)]
mod tests;
