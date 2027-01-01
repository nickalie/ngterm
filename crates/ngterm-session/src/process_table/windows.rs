//! The Windows process table: an argv from the process's command line, the parent from its basic information, the
//! console's stand-in foreground ([`super::console_foreground`], over a live pane's shell's descendants here and over
//! an in-app pane's job in [`job_foreground`]) from the console host and the process group of each process, the working directory and the environment's `Path` from the process
//! environment block, and the image path from `QueryFullProcessImageNameW`.
//!
//! herdr: `src/platform/windows.rs` (`read_process_command_line`, `command_line_to_argv`, `process_cwd`,
//! `process_cwd_descriptor`, `read_process_parameters`, `read_process_value`, `read_unicode_string`, the `Peb`,
//! `Peb32`, `ProcessCwdParameters32` and `RtlUserProcessParameters` prefixes) at `HERDR_REV` (`build/pins.env`),
//! licensed under the Apache License 2.0, modified: the command line goes to `CommandLineToArgvW` as the UTF-16 it
//! is, never through a `String`, and each argument is decoded lossily (an unpaired surrogate becomes U+FFFD), so an
//! argv is never dropped for one bad unit; the string's offset comes from its header rather than assumed; the
//! structure prefixes name only the fields read; the working directory loses the trailing separator Windows keeps on
//! it (but a root's).

use std::cell::OnceCell;
use std::ffi::c_void;
use std::mem::{MaybeUninit, size_of};
use std::os::windows::io::{AsRawHandle as _, OwnedHandle};
use std::ptr::null_mut;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ngterm_core::command_restore::command_wrapper_argv;
use ngterm_host::{CommandLine, ProcessStat, ProcessTable};
use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, PROCESSINFOCLASS, ProcessBasicInformation, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::{
    HANDLE, LocalFree, NTSTATUS, STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL, STATUS_INFO_LENGTH_MISMATCH,
    UNICODE_STRING, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::{
    PROCESS_BASIC_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_VM_READ, QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

use super::{ConsoleMember, console_foreground};
use crate::job;
use crate::job::ProcessEntry;
use crate::job::windows::{creation_time, open};

/// The 134774 days from 1601, where a `FILETIME` starts, to 1970.
const EPOCH_AS_FILETIME: Duration = Duration::from_hours(134_774 * 24);

/// `ProcessConsoleHostProcess` of `PROCESSINFOCLASS` (`ntpsapi.h` of System Informer's phnt), which windows-sys does not
/// have: the pid of the process that hosts the console of a process, zero with no console. A process sets it for itself
/// when it attaches to a console (`IOCTL_CONDRV_GET_SERVER_PID`), and any process can read it.
#[expect(non_upper_case_globals, reason = "the name in the Windows headers")]
const ProcessConsoleHostProcess: PROCESSINFOCLASS = 49;

/// The live Windows process table.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcTable;

impl ProcTable {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl ProcessTable for ProcTable {
    fn argv(&self, pid: i32) -> Option<Vec<String>> {
        let process = open(u32::try_from(pid).ok()?, PROCESS_QUERY_LIMITED_INFORMATION)?;
        argv_of(&read_command_line(&process)?)
    }

    /// The process with its parent, while it runs; it stands in for its own group, and leads its session when this
    /// process started it (a pane's program on its pseudoconsole). Read through a handle to that process alone: the
    /// `tree` reads every pane's, and a tool-help walk of every process per pane held the main thread for seconds.
    fn stat(&self, pid: i32) -> Option<ProcessStat> {
        let wanted = u32::try_from(pid).ok()?;
        let process = open(wanted, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE)?;
        if !running(&process) {
            return None;
        }
        let parent = job::windows::parent(&process)?;
        let session = if started_here(wanted, u32::try_from(parent).ok()?) {
            pid
        } else {
            0
        };
        Some(ProcessStat {
            pid,
            ppid: parent,
            pgrp: pid,
            session,
        })
    }

    fn started(&self, pid: i32) -> Option<Instant> {
        let created = creation_time(&open(u32::try_from(pid).ok()?, PROCESS_QUERY_LIMITED_INFORMATION)?)?;
        Clocks::now().instant(created)
    }

    /// The process that stands in for group `pgrp` and its live descendants, while it runs: a shell without job
    /// control (`cmd.exe /D /S /C`) keeps what it runs in its group, but not a program on another console (a hidden
    /// window). It lists every process of the system.
    fn group(&self, pgrp: i32) -> Vec<ProcessStat> {
        let Some(leader) = self.stat(pgrp) else {
            return Vec::new();
        };
        group_in(leader, job::read_table().as_deref())
    }

    /// The stand-in foreground of the console the shell `pid` holds, among the shell's live descendants (a live
    /// pane's: the app holds no handle on its session's job). It lists every process of the system.
    fn terminal_foreground(&self, pid: i32, line: &CommandLine) -> Option<i32> {
        terminal_foreground_in(pid, line, job::read_table().as_deref())
    }

    /// A view that lists every process one time, at its first [`ProcessTable::group`] or
    /// [`ProcessTable::terminal_foreground`], and gives that list to each later one: the `tree` reads every pane's
    /// foreground, and a list for each live or `--command` pane held the main thread for seconds.
    fn shared_listing(&self) -> Option<Box<dyn ProcessTable + '_>> {
        Some(Box::new(SharedListing::default()))
    }

    fn working_directory(&self, pid: i32) -> Option<String> {
        let process = open(
            u32::try_from(pid).ok()?,
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
        )?;
        let (length, address) = current_directory(process.as_raw_handle())?;
        let mut path = read_wide(process.as_raw_handle(), length, address)?;
        if path.len() > 3 && path.ends_with('\\') {
            path.pop();
        }
        Some(path)
    }

    /// `QueryFullProcessImageNameW`, the image's Win32 path.
    fn executable_path(&self, pid: i32) -> Option<String> {
        let process = open(u32::try_from(pid).ok()?, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let mut units = vec![0_u16; 32_768];
        let mut size = u32::try_from(units.len()).ok()?;
        // SAFETY: `units` is writable for `size` units, and `size` is writable.
        let ok = unsafe {
            QueryFullProcessImageNameW(
                process.as_raw_handle(),
                PROCESS_NAME_WIN32,
                units.as_mut_ptr(),
                &raw mut size,
            )
        };
        if ok == 0 {
            return None;
        }
        units.truncate(usize::try_from(size).ok()?);
        String::from_utf16(&units).ok().filter(|path| !path.is_empty())
    }

    /// `Path`, in any case, from the environment block the process parameters name.
    fn search_path(&self, pid: i32) -> Option<String> {
        let process = open(
            u32::try_from(pid).ok()?,
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
        )?;
        let block = read_environment(process.as_raw_handle(), environment_address(process.as_raw_handle())?)?;
        super::search_path_of(&environment_strings(&block), true)
    }
}

/// [`ProcTable`] for one pass over many panes ([`ProcessTable::shared_listing`]): the list of every process, read at
/// the first read that needs it, answers each later [`ProcessTable::group`] and [`ProcessTable::terminal_foreground`].
/// A process that starts after that read is not in the pass's list; the next pass lists it.
#[derive(Default)]
struct SharedListing {
    /// Every process, once listed; the inner `None` when the list could not be read.
    listed: OnceCell<Option<Vec<ProcessEntry>>>,
}

impl SharedListing {
    fn listed(&self) -> Option<&[ProcessEntry]> {
        self.listed.get_or_init(job::read_table).as_deref()
    }
}

impl ProcessTable for SharedListing {
    fn argv(&self, pid: i32) -> Option<Vec<String>> {
        ProcTable.argv(pid)
    }

    fn stat(&self, pid: i32) -> Option<ProcessStat> {
        ProcTable.stat(pid)
    }

    fn started(&self, pid: i32) -> Option<Instant> {
        ProcTable.started(pid)
    }

    fn group(&self, pgrp: i32) -> Vec<ProcessStat> {
        let Some(leader) = ProcTable.stat(pgrp) else {
            return Vec::new();
        };
        group_in(leader, self.listed())
    }

    fn terminal_foreground(&self, pid: i32, line: &CommandLine) -> Option<i32> {
        terminal_foreground_in(pid, line, self.listed())
    }

    fn working_directory(&self, pid: i32) -> Option<String> {
        ProcTable.working_directory(pid)
    }

    fn executable_path(&self, pid: i32) -> Option<String> {
        ProcTable.executable_path(pid)
    }

    fn search_path(&self, pid: i32) -> Option<String> {
        ProcTable.search_path(pid)
    }
}

/// [`ProcessTable::group`] of the running `leader` over `listed`, every process of the system (`None` when it could
/// not be read: the leader alone). The caller reads the leader first, so a group whose leader is gone lists nothing.
fn group_in(leader: ProcessStat, listed: Option<&[ProcessEntry]>) -> Vec<ProcessStat> {
    let pgrp = leader.pgrp;
    let listed = listed.unwrap_or_default();
    let mut descendants = job::descendant_job(pgrp, listed);
    let console = console_of(pgrp);
    descendants.retain(|record| console_of(record.pid) == console);
    let members = listed.iter().filter(|entry| {
        descendants
            .iter()
            .any(|record| record.pid == entry.record.pid && record.started == entry.record.started)
    });
    std::iter::once(leader)
        .chain(members.map(|entry| ProcessStat {
            pid: entry.record.pid,
            ppid: entry.parent,
            pgrp,
            session: leader.session,
        }))
        .collect()
}

/// [`ProcessTable::terminal_foreground`] over `listed`, every process of the system; `None` when it could not be read.
fn terminal_foreground_in(pid: i32, line: &CommandLine, listed: Option<&[ProcessEntry]>) -> Option<i32> {
    let listed = listed?;
    let shell = listed.iter().find(|entry| entry.record.pid == pid)?.record;
    let clocks = Clocks::now();
    let members: Vec<ConsoleMember> = std::iter::once(shell)
        .chain(job::descendant_job(pid, listed))
        .filter_map(|record| member(u32::try_from(record.pid).ok()?, clocks))
        .collect();
    console_foreground(pid, &members, line)
}

/// The two clocks at one moment, to put creation times on the clock of [`Instant`] in their order.
#[derive(Clone, Copy)]
struct Clocks {
    instant: Instant,
    system: SystemTime,
}

impl Clocks {
    fn now() -> Self {
        Self {
            instant: Instant::now(),
            system: SystemTime::now(),
        }
    }

    /// `created`, a creation time as a `FILETIME`, on the clock of [`Instant`].
    fn instant(self, created: u64) -> Option<Instant> {
        let since_epoch = Duration::from_nanos(created.checked_mul(100)?).checked_sub(EPOCH_AS_FILETIME)?;
        let age = self.system.duration_since(UNIX_EPOCH + since_epoch).ok()?;
        self.instant.checked_sub(age)
    }
}

/// The longest environment block read, in UTF-16 units; a block that runs on past it is not read.
const MAX_ENVIRONMENT_UNITS: usize = 1 << 20;

/// The `KEY=value` strings of a UTF-16 environment block, each decoded lossily, up to the empty string ending it.
fn environment_strings(block: &[u16]) -> Vec<(String, String)> {
    super::environment_entries(
        block
            .split(|unit| *unit == 0)
            .take_while(|entry| !entry.is_empty())
            .map(String::from_utf16_lossy),
    )
}

/// The environment block at `address` in `process`, through the empty string that ends it: read a page at a time, so
/// no read runs past the block's last mapped page. `None` when it cannot be read or never ends.
fn read_environment(process: HANDLE, address: usize) -> Option<Vec<u16>> {
    const PAGE: usize = 4096;
    let mut bytes: Vec<u8> = Vec::new();
    let mut at = address;
    while bytes.len() / 2 < MAX_ENVIRONMENT_UNITS {
        let chunk = PAGE - at % PAGE;
        let mut page = vec![0_u8; chunk];
        let mut read = 0_usize;
        // SAFETY: `page` is writable for `chunk` bytes, and `read` is writable.
        let ok = unsafe {
            ReadProcessMemory(
                process,
                std::ptr::without_provenance(at),
                page.as_mut_ptr().cast(),
                chunk,
                &raw mut read,
            )
        };
        if ok == 0 || read != chunk {
            return None;
        }
        bytes.extend_from_slice(&page);
        at += chunk;
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        if let Some(end) = units.windows(2).position(|pair| pair == [0, 0]) {
            return Some(units[..end + 2].to_vec());
        }
    }
    None
}

/// The stand-in foreground ([`console_foreground`]) of an in-app pane whose program `root` runs in a job holding
/// `pids` (`ngterm_pty::JobView::process_ids`): the job is the pane's console, MSYS programs included, whose parent
/// (an MSYS fork) is gone by the time they run. Each process is read through one handle, its creation time and its
/// command line; one gone or protected meanwhile is left out. `None` once `root` is gone (the pane's program ended).
#[must_use]
pub fn job_foreground(root: u32, pids: &[u32], line: &CommandLine) -> Option<u32> {
    let clocks = Clocks::now();
    let members: Vec<ConsoleMember> = pids.iter().filter_map(|pid| member(*pid, clocks)).collect();
    let foreground = console_foreground(i32::try_from(root).ok()?, &members, line)?;
    u32::try_from(foreground).ok()
}

/// Process `pid` as [`console_foreground`] weighs it; `None` when it cannot be opened, or its parent or its creation
/// time cannot be read.
fn member(pid: u32, clocks: Clocks) -> Option<ConsoleMember> {
    let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    Some(ConsoleMember {
        pid: i32::try_from(pid).ok()?,
        parent: job::windows::parent(&process)?,
        started: clocks.instant(creation_time(&process)?)?,
        argv: read_command_line(&process).and_then(|line| argv_of(&line)),
        console: console_host(&process),
        group: open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ)
            .and_then(|process| process_group(process.as_raw_handle())),
    })
}

/// The process that hosts the console of process `pid` ([`console_host`]).
fn console_of(pid: i32) -> Option<usize> {
    console_host(&open(u32::try_from(pid).ok()?, PROCESS_QUERY_LIMITED_INFORMATION)?)
}

/// The pid of the process that hosts the console of `process`, zero when it has no console; `None` when it cannot be
/// read.
fn console_host(process: &OwnedHandle) -> Option<usize> {
    let mut host = 0_usize;
    let size = u32::try_from(size_of::<usize>()).ok()?;
    // SAFETY: the handle is an open process handle with query access, and `host` a writable `ULONG_PTR` of exactly
    // `size` bytes.
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            ProcessConsoleHostProcess,
            (&raw mut host).cast(),
            size,
            null_mut(),
        )
    };
    // a pid is a multiple of four, and the low bits are flags
    (status >= 0).then_some(host & !3)
}

/// Whether `process` has not exited: a handle someone still holds keeps an exited process openable, where a tool-help
/// walk lists it no more.
fn running(process: &OwnedHandle) -> bool {
    // SAFETY: the handle is an open process handle with `SYNCHRONIZE`; a zero timeout only polls its state.
    unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

/// Whether this process started process `pid` whose handle names `parent`: the parent is this process, and `pid`
/// was created after it (so the parent link is not left from an earlier holder of this process's pid).
fn started_here(pid: u32, parent: u32) -> bool {
    let own = std::process::id();
    if parent != own {
        return false;
    }
    let created = |pid| open(pid, PROCESS_QUERY_LIMITED_INFORMATION).and_then(|process| creation_time(&process));
    matches!((created(pid), created(own)), (Some(child), Some(this)) if child >= this)
}

/// Whether a query's status says the buffer was too small for what the process holds (now).
fn too_small(status: NTSTATUS) -> bool {
    [
        STATUS_BUFFER_OVERFLOW,
        STATUS_BUFFER_TOO_SMALL,
        STATUS_INFO_LENGTH_MISMATCH,
    ]
    .contains(&status)
}

/// The command line of `process`, as UTF-16 units; `None` when it cannot be read or is empty. It needs only
/// `PROCESS_QUERY_LIMITED_INFORMATION`, which hardened runtimes grant where they deny reading their memory.
fn read_command_line(process: &OwnedHandle) -> Option<Vec<u16>> {
    let handle = process.as_raw_handle();
    let mut required = 0_u32;
    // SAFETY: a null buffer of length zero only asks for the size, and `required` is writable.
    let status =
        unsafe { NtQueryInformationProcess(handle, ProcessCommandLineInformation, null_mut(), 0, &raw mut required) };
    if !too_small(status) {
        return None;
    }
    let mut buffer = vec![0_u8; usize::try_from(required).ok()?];
    let mut filled = false;
    // the command line may grow between the sizing call and the read: once more with the size then reported
    for _ in 0..2 {
        let length = u32::try_from(buffer.len()).ok()?;
        let target = buffer.as_mut_ptr().cast::<c_void>();
        // SAFETY: `buffer` is writable for `length` bytes, and `required` is writable.
        let status = unsafe {
            NtQueryInformationProcess(handle, ProcessCommandLineInformation, target, length, &raw mut required)
        };
        if too_small(status) {
            buffer = vec![0_u8; usize::try_from(required).ok()?];
            continue;
        }
        filled = status >= 0;
        break;
    }
    if !filled || buffer.len() < size_of::<UNICODE_STRING>() {
        return None;
    }
    // SAFETY: the kernel wrote a `UNICODE_STRING` at the start of `buffer`, which holds at least its size; a byte
    // buffer is not aligned for it, hence the unaligned read.
    let header = unsafe { buffer.as_ptr().cast::<UNICODE_STRING>().read_unaligned() };
    let length = usize::from(header.Length);
    let offset = header.Buffer.addr().checked_sub(buffer.as_ptr().addr())?;
    let units = buffer.get(offset..offset.checked_add(length)?)?;
    if units.is_empty() || !length.is_multiple_of(2) {
        return None;
    }
    Some(
        units
            .as_chunks::<2>()
            .0
            .iter()
            .map(|unit| u16::from_ne_bytes(*unit))
            .collect(),
    )
}

/// Frees what `CommandLineToArgvW` allocated.
struct LocalAllocation(*mut *mut u16);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // SAFETY: the pointer is the allocation `CommandLineToArgvW` returned, freed only here.
        unsafe { LocalFree(self.0.cast()) };
    }
}

/// The argv of `command_line`: a pane's `cmd.exe /D /S /C "<line>"` as the five words it was run with, the line as
/// `cmd` reads it (`ngterm_core::command_restore::command_wrapper_argv`), which the C runtime's split would break at a
/// quoted word's spaces; any other split as the C runtime splits it ([`command_line_to_argv`]).
fn argv_of(command_line: &[u16]) -> Option<Vec<String>> {
    command_wrapper_argv(&String::from_utf16_lossy(command_line)).or_else(|| command_line_to_argv(command_line))
}

/// `command_line` split as the C runtime splits it (`CommandLineToArgvW`), each argument decoded lossily; `None`
/// when it does not split.
fn command_line_to_argv(command_line: &[u16]) -> Option<Vec<String>> {
    let wide: Vec<u16> = command_line.iter().copied().chain(std::iter::once(0)).collect();
    let mut split = 0_i32;
    // SAFETY: `wide` is NUL-terminated, and `split` is writable.
    let pointers = unsafe { CommandLineToArgvW(wide.as_ptr(), &raw mut split) };
    if pointers.is_null() {
        return None;
    }
    let allocation = LocalAllocation(pointers);
    let count = usize::try_from(split).ok().filter(|count| *count > 0)?;
    // SAFETY: `CommandLineToArgvW` returned an array of `count` pointers, alive until `allocation` drops.
    let strings = unsafe { std::slice::from_raw_parts(allocation.0, count) };
    Some(
        strings
            .iter()
            .map(|arg| {
                // SAFETY: each pointer is a NUL-terminated string inside the same allocation.
                String::from_utf16_lossy(unsafe { nul_terminated(*arg) })
            })
            .collect(),
    )
}

/// The units of a NUL-terminated UTF-16 string, without the NUL.
///
/// # Safety
///
/// `string` points to a NUL-terminated UTF-16 string that outlives the result.
unsafe fn nul_terminated<'a>(string: *const u16) -> &'a [u16] {
    let mut length = 0;
    // SAFETY: the string is NUL-terminated, so every unit up to the NUL is readable.
    while unsafe { string.wrapping_add(length).read() } != 0 {
        length += 1;
    }
    // SAFETY: the `length` units before the NUL were just read.
    unsafe { std::slice::from_raw_parts(string, length) }
}

/// The prefix of a native process environment block, through its process parameters: four pointer-sized slots
/// (flags and padding, the mutant, the image base, the loader data), then the parameters' address.
#[repr(C)]
#[derive(Clone, Copy)]
struct Peb {
    _reserved: [*mut c_void; 4],
    process_parameters: *mut c_void,
}

/// The prefix of a native `RTL_USER_PROCESS_PARAMETERS`, through its console process group: the current
/// directory (its DOS path and handle), the DLL path, the image path and the command line come before it.
#[repr(C)]
#[derive(Clone, Copy)]
struct ProcessParameters {
    _lengths_and_flags: [u32; 4],
    _console_handle: HANDLE,
    _console_flags: u32,
    _standard_handles: [HANDLE; 3],
    current_directory: UNICODE_STRING,
    _current_directory_handle: HANDLE,
    _paths_and_command_line: [UNICODE_STRING; 3],
    environment: *mut c_void,
    _window: [u32; 9],
    _window_strings: [UNICODE_STRING; 4],
    _drive_directories: [DriveDirectory; 32],
    _environment_size_and_version: [usize; 2],
    _package_dependencies: *mut c_void,
    process_group: u32,
}

/// A native `RTL_DRIVE_LETTER_CURDIR`.
#[repr(C)]
#[derive(Clone, Copy)]
struct DriveDirectory {
    _flags_and_length: [u16; 2],
    _time_stamp: u32,
    _path: UNICODE_STRING,
}

/// The current directory of `process` (its length in bytes and its address in the process); `None` when it cannot
/// be read.
fn current_directory(process: HANDLE) -> Option<(u16, *const c_void)> {
    #[cfg(target_pointer_width = "64")]
    {
        let peb32 = wow64::peb_address(process)?;
        if peb32 != 0 {
            return wow64::current_directory(process, peb32);
        }
    }
    let directory = process_parameters(process)?.current_directory;
    Some((directory.Length, directory.Buffer.cast_const().cast()))
}

/// The address of `process`'s environment block; `None` when it cannot be read.
fn environment_address(process: HANDLE) -> Option<usize> {
    #[cfg(target_pointer_width = "64")]
    {
        let peb32 = wow64::peb_address(process)?;
        if peb32 != 0 {
            return wow64::environment(process, peb32);
        }
    }
    Some(process_parameters(process)?.environment.addr()).filter(|address| *address != 0)
}

/// The console process group of `process`; `None` when it cannot be read.
fn process_group(process: HANDLE) -> Option<u32> {
    #[cfg(target_pointer_width = "64")]
    {
        let peb32 = wow64::peb_address(process)?;
        if peb32 != 0 {
            return wow64::process_group(process, peb32);
        }
    }
    Some(process_parameters(process)?.process_group)
}

/// The native process parameters of `process`; `None` when they cannot be read.
fn process_parameters(process: HANDLE) -> Option<ProcessParameters> {
    let mut basic = PROCESS_BASIC_INFORMATION::default();
    let size = u32::try_from(size_of::<PROCESS_BASIC_INFORMATION>()).ok()?;
    // SAFETY: `basic` is a writable `PROCESS_BASIC_INFORMATION` of exactly `size` bytes.
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            ProcessBasicInformation,
            (&raw mut basic).cast(),
            size,
            null_mut(),
        )
    };
    if status < 0 {
        return None;
    }
    let peb = read_remote::<Peb>(process, basic.PebBaseAddress.cast_const().cast())?;
    read_remote::<ProcessParameters>(process, peb.process_parameters.cast_const())
}

/// A 32-bit process under `WoW64` keeps its current directory in its own 32-bit environment block (the native one may
/// still say `C:\Windows`).
#[cfg(target_pointer_width = "64")]
mod wow64 {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::null_mut;

    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessWow64Information};
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Kernel::STRING32;

    use super::read_remote;

    /// The prefix of a 32-bit process environment block, through its process parameters.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Peb32 {
        _reserved: [u32; 4],
        process_parameters: u32,
    }

    /// The prefix of a 32-bit `RTL_USER_PROCESS_PARAMETERS`, through its console process group.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ProcessParameters32 {
        _reserved: [u32; 9],
        current_directory: STRING32,
        _current_directory_handle: u32,
        _paths_and_command_line: [STRING32; 3],
        environment: u32,
        _window: [u32; 9],
        _window_strings: [STRING32; 4],
        _drive_directories: [[u32; 4]; 32],
        _environment_and_package: [u32; 3],
        process_group: u32,
    }

    #[test]
    fn the_process_group_is_where_windows_keeps_it() {
        assert_eq!(std::mem::offset_of!(ProcessParameters32, process_group), 0x29c);
        assert_eq!(std::mem::offset_of!(super::ProcessParameters, process_group), 0x408);
    }

    /// The address of the 32-bit environment block of `process`, zero for a native process; `None` when the query
    /// fails.
    pub(super) fn peb_address(process: HANDLE) -> Option<usize> {
        let mut peb32 = 0_usize;
        let size = u32::try_from(size_of::<usize>()).ok()?;
        // SAFETY: `peb32` is a writable `ULONG_PTR` of exactly `size` bytes.
        let status = unsafe {
            NtQueryInformationProcess(
                process,
                ProcessWow64Information,
                (&raw mut peb32).cast(),
                size,
                null_mut(),
            )
        };
        (status >= 0).then_some(peb32)
    }

    fn parameters(process: HANDLE, peb32: usize) -> Option<ProcessParameters32> {
        let peb = read_remote::<Peb32>(process, std::ptr::without_provenance(peb32))?;
        let address = usize::try_from(peb.process_parameters).ok()?;
        read_remote::<ProcessParameters32>(process, std::ptr::without_provenance(address))
    }

    /// The environment block's address in the 32-bit `process` whose environment block is at `peb32`.
    pub(super) fn environment(process: HANDLE, peb32: usize) -> Option<usize> {
        let address = usize::try_from(parameters(process, peb32)?.environment).ok()?;
        (address != 0).then_some(address)
    }

    /// The console process group of the 32-bit `process` whose environment block is at `peb32`.
    pub(super) fn process_group(process: HANDLE, peb32: usize) -> Option<u32> {
        Some(parameters(process, peb32)?.process_group)
    }

    /// The current directory of the 32-bit `process` whose environment block is at `peb32`.
    pub(super) fn current_directory(process: HANDLE, peb32: usize) -> Option<(u16, *const c_void)> {
        let directory = parameters(process, peb32)?.current_directory;
        let buffer = usize::try_from(directory.Buffer).ok()?;
        Some((directory.Length, std::ptr::without_provenance(buffer)))
    }
}

/// A `T` read from `address` in `process`; `None` when the read fails or comes up short.
fn read_remote<T: Copy>(process: HANDLE, address: *const c_void) -> Option<T> {
    if address.is_null() {
        return None;
    }
    let mut value = MaybeUninit::<T>::uninit();
    let mut read = 0_usize;
    // SAFETY: `value` is writable for `size_of::<T>()` bytes, and `read` is writable.
    let ok = unsafe {
        ReadProcessMemory(
            process,
            address,
            value.as_mut_ptr().cast(),
            size_of::<T>(),
            &raw mut read,
        )
    };
    if ok == 0 || read != size_of::<T>() {
        return None;
    }
    // SAFETY: all of `value`'s bytes were just written, and the structures read here are plain old data.
    Some(unsafe { value.assume_init() })
}

/// The UTF-16 string of `length` bytes at `address` in `process`; `None` when it cannot be read or is not valid
/// UTF-16 (a path with an unpaired surrogate names no directory a `String` could).
fn read_wide(process: HANDLE, length: u16, address: *const c_void) -> Option<String> {
    if address.is_null() || length == 0 || !length.is_multiple_of(2) {
        return None;
    }
    let mut units = vec![0_u16; usize::from(length / 2)];
    let mut read = 0_usize;
    // SAFETY: `units` is writable for `length` bytes, and `read` is writable.
    let ok = unsafe {
        ReadProcessMemory(
            process,
            address,
            units.as_mut_ptr().cast(),
            usize::from(length),
            &raw mut read,
        )
    };
    if ok == 0 || read != usize::from(length) {
        return None;
    }
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn a_command_line_splits_as_the_c_runtime_splits_it() {
        assert_eq!(
            command_line_to_argv(&wide(
                r#""C:\Program Files\x.exe" "a b" "it's \"q\"" "back\\\"slash" tail\\ "" un"quo ted""#
            )),
            Some(vec![
                r"C:\Program Files\x.exe".to_owned(),
                "a b".to_owned(),
                r#"it's "q""#.to_owned(),
                r#"back\"slash"#.to_owned(),
                r"tail\\".to_owned(),
                String::new(),
                "unquo ted".to_owned(),
            ])
        );
    }

    #[test]
    fn an_unpaired_surrogate_becomes_the_replacement_character() {
        let mut line = wide("grep caf");
        line.push(0xd800);
        assert_eq!(
            command_line_to_argv(&line),
            Some(vec!["grep".to_owned(), "caf\u{fffd}".to_owned()])
        );
    }

    #[test]
    fn the_live_table_reads_this_test_process() {
        let table = ProcTable::new();
        let pid = i32::try_from(std::process::id()).unwrap();
        let own = table.stat(pid).unwrap();
        assert_eq!(
            (own.pid, own.pgrp, own.session),
            (pid, pid, 0),
            "started by the test runner"
        );
        assert_eq!(table.group(pid).first(), Some(&own));
        let argv = table.argv(pid).unwrap();
        let exe = std::env::current_exe().unwrap();
        assert_eq!(std::path::Path::new(&argv[0]).file_name(), exe.file_name(), "{argv:?}");
        let cwd = std::env::current_dir().unwrap();
        let read = table.working_directory(pid).unwrap();
        assert!(
            read.eq_ignore_ascii_case(cwd.to_str().unwrap().trim_end_matches('\\')),
            "{read} {cwd:?}"
        );
        let image = table.executable_path(pid).unwrap();
        assert!(image.eq_ignore_ascii_case(exe.to_str().unwrap()), "{image} {exe:?}");
        assert!(table.search_path(pid).is_some(), "the test runner has a Path");
        assert_eq!(table.stat(-1), None);
        assert_eq!(table.argv(0), None);
        assert_eq!(table.executable_path(0), None);
    }

    /// The `tree` reads every pane's ids: a tool-help walk of every process for each pane held the app's main thread
    /// for seconds once a window had dozens of panes, and its control socket went unanswered.
    #[test]
    fn reading_a_process_s_ids_walks_no_process_list() {
        let table = ProcTable::new();
        let pid = i32::try_from(std::process::id()).unwrap();
        let walked = job::windows::WALKS.get();
        for _ in 0..50 {
            assert_eq!(table.stat(pid).map(|own| own.pid), Some(pid));
        }
        assert_eq!(job::windows::WALKS.get() - walked, 0, "tool-help walks for 50 reads");
    }

    /// A live pane's foreground and a `--command` pane's descent each need every process: a `tree` that listed them
    /// for each pane held the main thread for seconds, so its pass lists them one time.
    #[test]
    fn a_shared_listing_walks_the_process_list_once_for_many_reads() {
        let table = ProcTable::new();
        let pid = i32::try_from(std::process::id()).unwrap();
        let walked = job::windows::WALKS.get();
        let shared = table.shared_listing().unwrap();
        for _ in 0..20 {
            assert_eq!(shared.group(pid).first().map(|leader| leader.pid), Some(pid));
            // the test's own process has no console: only the walk counts here
            let _ = shared.terminal_foreground(pid, &CommandLine::default());
        }
        assert_eq!(job::windows::WALKS.get() - walked, 1, "tool-help walks for 40 reads");
        let _ = table.terminal_foreground(pid, &CommandLine::default());
        assert_eq!(job::windows::WALKS.get() - walked, 2, "the table's own read walks");
    }

    /// A foreground read whose group leader is gone (it exited a moment before) asks for that group: it lists no
    /// process, as the leader's own handle tells that it is gone.
    #[test]
    fn a_group_whose_leader_is_gone_walks_no_process_list() {
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "exit 0"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        child.wait().unwrap();
        let gone = i32::try_from(child.id()).unwrap();
        let table = ProcTable::new();
        let walked = job::windows::WALKS.get();
        assert_eq!(table.group(gone), Vec::new());
        assert_eq!(table.shared_listing().unwrap().group(gone), Vec::new());
        assert_eq!(
            job::windows::WALKS.get() - walked,
            0,
            "tool-help walks for a gone leader"
        );
    }

    #[test]
    fn an_exited_process_has_no_ids_while_its_handle_is_held() {
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "exit 0"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        child.wait().unwrap();
        // `child` still holds its process handle, so the exited process can be opened
        assert_eq!(ProcTable::new().stat(i32::try_from(child.id()).unwrap()), None);
    }

    #[test]
    fn an_environment_block_ends_at_its_empty_string() {
        let block = wide("=C:=C:\\work\0Path=C:\\bin;C:\\tools\0HOME=x\0\0Path=late\0");
        let entries = environment_strings(&block);
        assert_eq!(
            super::super::search_path_of(&entries, true).as_deref(),
            Some("C:\\bin;C:\\tools")
        );
        assert_eq!(entries.len(), 2, "{entries:?}");
    }

    /// The process `pid` is running, among `parent`'s live descendants, waited for.
    fn descendant(parent: i32, image: &str) -> i32 {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let table = job::read_table().unwrap();
            let found = job::descendant_job(parent, &table).into_iter().find(|record| {
                ProcTable::new()
                    .argv(record.pid)
                    .is_some_and(|argv| argv[0].to_ascii_lowercase().contains(image))
            });
            if let Some(record) = found {
                return record.pid;
            }
            assert!(std::time::Instant::now() < deadline, "{image} never ran under {parent}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// A child this process started leads its session, its tree is its group, and a command line's `cmd.exe /D /S /C`
    /// holds its console's foreground over what it runs, read back as the five words it ran with even when its line
    /// holds quoted words with spaces, while an interactive `cmd.exe` hands it to its program.
    #[test]
    fn a_started_command_leads_its_session_and_holds_its_foreground() {
        use std::os::windows::process::CommandExt as _;

        let logs = std::env::temp_dir().join(format!("ngterm wrapper logs {}", std::process::id()));
        std::fs::create_dir_all(&logs).unwrap();
        let quoted_path = format!(
            r#""C:\Windows\System32\PING.EXE" -n 600 127.0.0.1 > "{}""#,
            logs.join("out.txt").display()
        );
        let cases = [
            (["/D", "/S", "/C"], "ping -n 600 127.0.0.1 >NUL".to_owned(), true),
            (["/D", "/S", "/C"], quoted_path, true),
            (
                ["/D", "/S", "/C"],
                r#"echo "a b" >NUL & ping -n 600 127.0.0.1 >NUL"#.to_owned(),
                true,
            ),
            (["/D", "/S", "/K"], "ping -n 600 127.0.0.1 >NUL".to_owned(), false),
        ];
        let table = ProcTable::new();
        for (switches, line, wrapper) in cases {
            let mut child = std::process::Command::new("cmd.exe")
                .args(switches)
                .raw_arg(format!("\"{line}\""))
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let pid = i32::try_from(child.id()).unwrap();
            let ping = descendant(pid, "ping");
            if wrapper {
                let argv = table.argv(pid).unwrap();
                assert_eq!(
                    &argv[1..],
                    [switches[0], switches[1], switches[2], line.as_str()],
                    "{argv:?}"
                );
                assert!(std::path::Path::new(&argv[0]).ends_with("cmd.exe"), "{argv:?}");
            }
            let own = table.stat(pid).unwrap();
            assert_eq!((own.pgrp, own.session), (pid, pid), "started here");
            assert_eq!(table.stat(ping).map(|stat| stat.session), Some(0), "started by cmd");
            assert!(
                table
                    .group(pid)
                    .iter()
                    .any(|member| member.pid == ping && member.ppid == pid)
            );
            let expected = if wrapper { pid } else { ping };
            let none = CommandLine::default();
            assert_eq!(
                table.terminal_foreground(pid, &none),
                Some(expected),
                "{switches:?} {line}"
            );
            let pids = [child.id(), u32::try_from(ping).unwrap()];
            assert_eq!(job_foreground(child.id(), &pids, &none), u32::try_from(expected).ok());
            assert_eq!(job_foreground(1, &pids, &none), None, "a root not among them");
            let record = job::read_table()
                .unwrap()
                .into_iter()
                .find(|entry| entry.record.pid == ping)
                .unwrap()
                .record;
            job::signal(job::Signal::Kill, &record);
            child.kill().unwrap();
            child.wait().unwrap();
        }
        let _ = std::fs::remove_dir_all(&logs);
    }

    /// The processes on the console of this process, which it takes when it has none.
    fn console_processes() -> Vec<u32> {
        use windows_sys::Win32::System::Console::{AllocConsole, GetConsoleProcessList};

        let mut pids = vec![0_u32; 4096];
        for _ in 0..2 {
            // SAFETY: `pids` is writable for the count given.
            let count = unsafe { GetConsoleProcessList(pids.as_mut_ptr(), 4096) };
            if count > 0 {
                pids.truncate(usize::try_from(count).unwrap());
                return pids;
            }
            // SAFETY: no arguments; it fails when the process has a console.
            unsafe { AllocConsole() };
        }
        panic!("no console");
    }

    /// The facts of [`console_foreground`], against what Microsoft documents: `GetConsoleProcessList` and the creation
    /// flags of a process.
    #[test]
    fn a_process_tells_the_host_of_its_console_and_its_process_group() {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::{
            CREATE_NEW_CONSOLE, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS,
        };

        let _ = console_processes();
        let own = member(std::process::id(), Clocks::now()).unwrap();
        assert!(
            own.console.is_some_and(|host| host != 0) && own.group.is_some(),
            "{own:?}"
        );
        let root = std::env::var_os("SystemRoot").unwrap();
        let cases = [
            (0, true, true),
            (CREATE_NEW_PROCESS_GROUP, true, false),
            (CREATE_NEW_CONSOLE, false, true),
            (CREATE_NO_WINDOW, false, true),
            (DETACHED_PROCESS, false, true),
        ];
        for (directory, (flags, same_console, same_group)) in ["System32", "SysWOW64"]
            .into_iter()
            .flat_map(|directory| cases.map(|case| (directory, case)))
        {
            let program = std::path::Path::new(&root).join(directory).join("PING.EXE");
            let mut child = std::process::Command::new(program)
                .args(["-n", "600", "127.0.0.1"])
                .creation_flags(flags)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let read = settled(child.id(), same_console, flags != DETACHED_PROCESS);
            child.kill().unwrap();
            child.wait().unwrap();
            let (attached, read) = read;
            let what = format!("{directory} {flags:#x} {read:?} {own:?}");
            assert_eq!(attached, same_console, "{what}");
            assert_eq!(read.console == own.console, same_console, "{what}");
            assert!(read.group.is_some(), "{what}");
            assert!(!same_console || (read.group == own.group) == same_group, "{what}");
        }
    }

    /// Whether process `pid` is on the console of this process, and its facts, once both are as expected or 30 seconds
    /// passed: a process attaches to its console after it starts.
    fn settled(pid: u32, on_this_console: bool, on_a_console: bool) -> (bool, ConsoleMember) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let attached = console_processes().contains(&pid);
            let read = member(pid, Clocks::now()).unwrap();
            let expected = attached == on_this_console && read.console.is_some_and(|host| (host != 0) == on_a_console);
            if expected || Instant::now() > deadline {
                return (attached, read);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_process_that_is_not_there_has_no_group() {
        assert_eq!(ProcTable::new().group(-1), Vec::new());
    }

    #[test]
    fn the_system_process_keeps_its_details_to_itself() {
        // pid 4, the System process: no user process may read its memory
        let table = ProcTable::new();
        assert_eq!(table.argv(4), None);
        assert_eq!(table.working_directory(4), None);
        assert_eq!(table.search_path(4), None);
        assert_eq!(table.executable_path(4), None);
    }

    #[test]
    fn an_ended_process_has_nothing_left_to_read() {
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "exit 3"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // the child's handle keeps the ended process, and its pid, until it drops
        child.wait().unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        let table = ProcTable::new();
        assert_eq!(table.argv(pid), None);
        assert_eq!(table.working_directory(pid), None);
        assert_eq!(table.search_path(pid), None);
    }

    /// A 32-bit process keeps its working directory and its environment in its own 32-bit block.
    #[test]
    fn a_32_bit_process_is_read_through_its_own_blocks() {
        let root = std::env::var_os("SystemRoot").unwrap();
        let cmd = std::path::Path::new(&root).join(r"SysWOW64\cmd.exe");
        let directory = tempfile::tempdir().unwrap();
        let path = r"C:\ngterm-test\wow64;C:\ngterm-test\bin";
        let mut child = std::process::Command::new(&cmd)
            .args(["/D", "/Q", "/K"])
            .current_dir(directory.path())
            .env_clear()
            .env("SystemRoot", &root)
            .env("Path", path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        let table = ProcTable::new();
        // the 32-bit block is filled in once the process starts running
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let cwd = loop {
            if let Some(cwd) = table.working_directory(pid) {
                break cwd;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the working directory was never read"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let expected = directory.path().to_str().unwrap().trim_end_matches('\\');
        assert!(cwd.eq_ignore_ascii_case(expected), "{cwd} {expected}");
        assert_eq!(table.search_path(pid).as_deref(), Some(path));
        let image = table.executable_path(pid).unwrap();
        assert!(image.eq_ignore_ascii_case(cmd.to_str().unwrap()), "{image}");
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
