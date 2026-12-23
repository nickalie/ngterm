//! The Windows readers: the command line and the parent through a handle to that process alone, which needs only
//! `PROCESS_QUERY_LIMITED_INFORMATION` (as `ngterm-session`'s process table reads them).

use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::ptr::null_mut;

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::{FALSE, FILETIME, LocalFree, UNICODE_STRING};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_BASIC_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

pub(in crate::agent) fn argv_of(pid: u32) -> Option<Vec<String>> {
    split(&command_line(&open(pid)?)?)
}

/// The parent of `pid`; `None` when it is gone, also when a newer process has its id.
pub(in crate::agent) fn parent_of(pid: u32) -> Option<u32> {
    let process = open(pid)?;
    let mut basic = PROCESS_BASIC_INFORMATION::default();
    let size = u32::try_from(size_of::<PROCESS_BASIC_INFORMATION>()).ok()?;
    // SAFETY: the handle is open with query access, and `basic` is writable for exactly `size` bytes.
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            ProcessBasicInformation,
            (&raw mut basic).cast(),
            size,
            null_mut(),
        )
    };
    if status < 0 {
        return None;
    }
    let parent = u32::try_from(basic.InheritedFromUniqueProcessId).ok()?;
    (created(&open(parent)?)? <= created(&process)?).then_some(parent)
}

fn open(pid: u32) -> Option<OwnedHandle> {
    // SAFETY: plain arguments; a process that is gone or denied fails the call.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    // SAFETY: a handle that is not null was just opened, and nothing else owns it.
    (!raw.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn created(process: &OwnedHandle) -> Option<u64> {
    let [mut creation, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the handle is open with query access, and the four times are writable.
    let read = unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &raw mut creation,
            &raw mut exit,
            &raw mut kernel,
            &raw mut user,
        )
    };
    (read != 0).then(|| u64::from(creation.dwHighDateTime) << 32 | u64::from(creation.dwLowDateTime))
}

/// The command line as UTF-16 units and a NUL.
fn command_line(process: &OwnedHandle) -> Option<Vec<u16>> {
    let handle = process.as_raw_handle();
    let mut size = 0_u32;
    // SAFETY: a null buffer of length zero only asks for the size, and `size` is writable.
    unsafe { NtQueryInformationProcess(handle, ProcessCommandLineInformation, null_mut(), 0, &raw mut size) };
    let mut buffer = vec![0_u8; usize::try_from(size).ok()?];
    let target = buffer.as_mut_ptr().cast::<c_void>();
    // SAFETY: `buffer` is writable for `size` bytes.
    let status =
        unsafe { NtQueryInformationProcess(handle, ProcessCommandLineInformation, target, size, &raw mut size) };
    if status < 0 || buffer.len() < size_of::<UNICODE_STRING>() {
        return None;
    }
    // SAFETY: the kernel wrote a `UNICODE_STRING` at the start of `buffer`, which holds at least its size; the bytes
    // are not aligned for it, hence the unaligned read.
    let header = unsafe { buffer.as_ptr().cast::<UNICODE_STRING>().read_unaligned() };
    let offset = header.Buffer.addr().checked_sub(buffer.as_ptr().addr())?;
    let units = buffer.get(offset..offset.checked_add(usize::from(header.Length))?)?;
    // `CommandLineToArgvW` answers an empty line with this program's own path
    if units.is_empty() {
        return None;
    }
    let (units, _) = units.as_chunks::<2>();
    Some(units.iter().map(|unit| u16::from_ne_bytes(*unit)).chain([0]).collect())
}

/// `line`, which ends in a NUL, split as the C runtime splits it.
fn split(line: &[u16]) -> Option<Vec<String>> {
    let mut count = 0_i32;
    // SAFETY: `line` is NUL-terminated, and `count` is writable.
    let words = unsafe { CommandLineToArgvW(line.as_ptr(), &raw mut count) };
    if words.is_null() {
        return None;
    }
    let argv = (0..usize::try_from(count).unwrap_or(0))
        .map(|index| {
            // SAFETY: the array has `count` pointers.
            let word = unsafe { words.wrapping_add(index).read() };
            // SAFETY: each points to a NUL-terminated string in the same allocation.
            let unit = |at: usize| unsafe { word.wrapping_add(at).read() };
            let units: Vec<u16> = (0..line.len()).map(unit).take_while(|unit| *unit != 0).collect();
            String::from_utf16_lossy(&units)
        })
        .collect();
    // SAFETY: `CommandLineToArgvW` allocated `words`, and no copy of the pointer is left.
    unsafe { LocalFree(words.cast()) };
    Some(argv)
}
