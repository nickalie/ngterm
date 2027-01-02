//! Which MSYS and Cygwin programs are in the foreground process group of their console. Windows does not know these
//! groups: `bash` gives each job one, and tells the terminal which of them has the foreground (`tcsetpgrp`).
//!
//! The runtime (`msys-2.0.dll`, `cygwin1.dll`) keeps both facts in memory that its processes share. Each installation of
//! it has an object directory of Windows, `\BaseNamedObjects\<runtime>-<key>`, and in it:
//!
//! - `<key>-cons0x<window>.0`: the state of a console, which starts with a `tty_min` (`local_includes/tty.h`);
//! - `winpid.<pid>`: a link that gives the MSYS pid of a Windows pid;
//! - `cygpid.<MSYS pid>`: the `_pinfo` of that process (`local_includes/pinfo.h`).
//!
//! No document describes them. Evidence: `winsup/cygwin` of `msys2-runtime`, which has one layout from 3.4 to 3.6, and
//! the memory of 3.6.12.
//!
//! A record counts only if it has the MSYS pid, the terminal and the session at their offsets, so another layout gives
//! no wrong answer. Each user can make objects in these directories, so an object counts only if the current user owns
//! it, as the runtime makes its own.
//!
//! The group of the shell that leads the session has the foreground at the prompt. What is in it is no typed job, which
//! has a group of its own: a process substitution, or `&` with no job control (a startup file, `set +m`). Nothing here
//! tells the same programs in a shell that an MSYS shell started, such as `bash` typed in `bash`.

use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle as _, OwnedHandle};
use std::ptr::{null, null_mut};
use std::rc::Rc;

use ngterm_core::pipe_security::is_owned_by_current_user;
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    NtOpenDirectoryObject, NtOpenSymbolicLinkObject, NtQueryDirectoryObject, NtQuerySymbolicLinkObject,
};
use windows_sys::Wdk::System::Memory::NtOpenSection;
use windows_sys::Win32::Foundation::{HANDLE, NTSTATUS, UNICODE_STRING};
use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, UnmapViewOfFile};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// `CYGWIN_VERSION_DLL_IDENTIFIER` and the version of the shared data, as the name of a directory starts.
const RUNTIMES: [&str; 2] = ["msys-2.0S5-", "cygwin1S5-"];

/// `DIRECTORY_QUERY | DIRECTORY_TRAVERSE`.
const DIRECTORY_ACCESS: u32 = 3;
const SYMBOLIC_LINK_QUERY: u32 = 1;

/// The fields of `tty_min`, as offsets in bytes.
mod terminal {
    pub const SESSION: usize = 0;
    pub const FOREGROUND: usize = 8;
    pub const DEVICE: usize = 16;
    pub const SIZE: usize = 20;
}

/// The fields of `_pinfo`, as offsets in bytes: those after the name of the program follow its 32256 UTF-16 units.
mod process {
    pub const PID: usize = 0;
    pub const GROUP: usize = 24 + 2 * 32_256 + 8;
    pub const SESSION: usize = GROUP + 4;
    pub const TERMINAL: usize = GROUP + 8;
    pub const SIZE: usize = GROUP + 12;
}

/// The consoles that MSYS and Cygwin programs use now.
pub struct Consoles(Vec<Console>);

struct Console {
    /// The directory of its installation.
    objects: Rc<OwnedHandle>,
    session: u32,
    foreground: u32,
    device: u32,
}

impl Consoles {
    /// None when they cannot be read.
    pub fn read() -> Self {
        let root = open_directory(None, r"\BaseNamedObjects");
        let installations = root.iter().flat_map(|root| {
            let mut names = names(root);
            names.retain(|name| RUNTIMES.iter().any(|runtime| name.starts_with(runtime)));
            names.into_iter().filter_map(|name| open_directory(Some(root), &name))
        });
        Self(installations.flat_map(consoles_of).collect())
    }

    /// Whether the Windows process `pid` is an MSYS or Cygwin one in the foreground process group of its console.
    pub fn is_in_foreground(&self, pid: u32) -> bool {
        self.0
            .iter()
            .any(|console| console.foreground_has(pid).unwrap_or(false))
    }
}

impl Console {
    fn foreground_has(&self, pid: u32) -> Option<bool> {
        let msys_pid: u32 = link_target(&self.objects, &format!("winpid.{pid}"))?.parse().ok()?;
        let record = View::open(&self.objects, &format!("cygpid.{msys_pid}"), process::SIZE)?;
        // a program that `nohup` or `env` replaced with a native one has two Windows pids, and the record has the last
        let is_read = record.field(process::PID)? == msys_pid;
        let is_here =
            record.field(process::TERMINAL)? == self.device && record.field(process::SESSION)? == self.session;
        let group = record.field(process::GROUP)?;
        Some(is_read && is_here && group == self.foreground && group != self.session)
    }
}

/// The consoles of the installation whose directory is `objects`.
fn consoles_of(objects: OwnedHandle) -> Vec<Console> {
    let objects = Rc::new(objects);
    let mut names = names(&objects);
    names.retain(|name| name.contains("-cons0x"));
    let console = |name: &String| {
        let state = View::open(&objects, name, terminal::SIZE)?;
        Some(Console {
            objects: Rc::clone(&objects),
            session: state.field(terminal::SESSION)?,
            foreground: state.field(terminal::FOREGROUND)?,
            device: state.field(terminal::DEVICE)?,
        })
    };
    names.iter().filter_map(console).collect()
}

/// A function of `ntdll.dll` that opens an object of Windows by its name.
type Open = unsafe extern "system" fn(*mut HANDLE, u32, *const OBJECT_ATTRIBUTES) -> NTSTATUS;

fn open(function: Open, access: u32, directory: Option<&OwnedHandle>, name: &str) -> Option<OwnedHandle> {
    let mut units: Vec<u16> = name.encode_utf16().collect();
    let length = u16::try_from(units.len() * 2).ok()?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: units.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: u32::try_from(size_of::<OBJECT_ATTRIBUTES>()).ok()?,
        RootDirectory: directory.map_or(null_mut(), AsRawHandle::as_raw_handle),
        ObjectName: &raw const name,
        Attributes: 0,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let mut handle: HANDLE = null_mut();
    // SAFETY: `handle` is writable, and `attributes` names `name`, whose buffer `units` holds; both outlive the call.
    let status = unsafe { function(&raw mut handle, access, &raw const attributes) };
    // SAFETY: the call succeeded, so `handle` is an open handle that only this value closes.
    (status >= 0).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// As [`open`], but `None` also for an object that another user owns.
fn open_own(function: Open, access: u32, directory: &OwnedHandle, name: &str) -> Option<OwnedHandle> {
    let object = open(function, access | READ_CONTROL, Some(directory), name)?;
    is_owned_by_current_user(&object).unwrap_or(false).then_some(object)
}

fn open_directory(parent: Option<&OwnedHandle>, name: &str) -> Option<OwnedHandle> {
    open(NtOpenDirectoryObject, DIRECTORY_ACCESS, parent, name)
}

/// The names of the objects in `directory`.
fn names(directory: &OwnedHandle) -> Vec<String> {
    const ENTRY: usize = size_of::<[UNICODE_STRING; 2]>();

    let mut buffer = vec![0_u8; 1 << 16];
    let length = 1_u32 << 16;
    let (mut context, mut names) = (0_u32, Vec::new());
    loop {
        // SAFETY: `buffer` is writable for `length` bytes, `context` is writable, and no length is asked for.
        let status = unsafe {
            NtQueryDirectoryObject(
                directory.as_raw_handle(),
                buffer.as_mut_ptr().cast(),
                length,
                false,
                context == 0,
                &raw mut context,
                null_mut(),
            )
        };
        if status < 0 {
            return names;
        }
        let before = names.len();
        // each entry is a name and a type, and an empty one ends them
        for entry in buffer.as_chunks::<ENTRY>().0 {
            // SAFETY: an entry starts with a `UNICODE_STRING`; the read is unaligned, as the buffer is one of bytes.
            let name = unsafe { entry.as_ptr().cast::<UNICODE_STRING>().read_unaligned() };
            let Some(start) = name.Buffer.addr().checked_sub(buffer.as_ptr().addr()) else {
                break;
            };
            let Some(text) = buffer.get(start..start + usize::from(name.Length)) else {
                break;
            };
            names.push(utf16(text));
        }
        if names.len() == before {
            return names;
        }
    }
}

fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|unit| u16::from_le_bytes(*unit))
        .collect();
    String::from_utf16_lossy(&units)
}

/// The target of the link `name` in `directory`.
fn link_target(directory: &OwnedHandle, name: &str) -> Option<String> {
    let link = open_own(NtOpenSymbolicLinkObject, SYMBOLIC_LINK_QUERY, directory, name)?;
    let mut units = [0_u16; 24];
    let mut target = UNICODE_STRING {
        Length: 0,
        MaximumLength: u16::try_from(size_of_val(&units)).ok()?,
        Buffer: units.as_mut_ptr(),
    };
    // SAFETY: `target` is writable, and names a buffer that is writable for the length given.
    let status = unsafe { NtQuerySymbolicLinkObject(link.as_raw_handle(), &raw mut target, null_mut()) };
    let written = units.get(..usize::from(target.Length / 2))?;
    (status >= 0).then(|| String::from_utf16_lossy(written))
}

/// Memory that the processes of the runtime share, which this one only reads.
struct View {
    address: MEMORY_MAPPED_VIEW_ADDRESS,
    size: usize,
}

impl View {
    /// `None` also when the memory `name` in `directory` has fewer than `size` bytes.
    fn open(directory: &OwnedHandle, name: &str, size: usize) -> Option<Self> {
        Self::of(&open_own(NtOpenSection, FILE_MAP_READ, directory, name)?, size)
    }

    fn of(section: &OwnedHandle, size: usize) -> Option<Self> {
        // SAFETY: `section` is an open section with read access. The view stays after its handle is closed.
        let address = unsafe { MapViewOfFile(section.as_raw_handle(), FILE_MAP_READ, 0, 0, size) };
        (!address.Value.is_null()).then_some(Self { address, size })
    }

    /// `None` when the page of the field has no memory: a read of it through a pointer would end this process.
    fn field(&self, offset: usize) -> Option<u32> {
        assert!(offset + size_of::<u32>() <= self.size);
        let address = self.address.Value.cast_const().wrapping_byte_add(offset);
        let mut field = 0_u32;
        // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no closing and is always valid.
        let current = unsafe { GetCurrentProcess() };
        // SAFETY: `field` is writable for its size, and the system examines `address` itself. The count of the bytes is
        // not asked for, as the call fails on a partial read.
        let ok = unsafe { ReadProcessMemory(current, address, (&raw mut field).cast(), size_of::<u32>(), null_mut()) };
        (ok != 0).then_some(field)
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: the address is that of the view, which only this value ends.
        unsafe { UnmapViewOfFile(self.address) };
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, PAGE_READWRITE, SEC_COMMIT, SEC_RESERVE};

    use super::*;

    fn section(pages: u32) -> OwnedHandle {
        // SAFETY: the section has no file, no attributes and no name, so the call takes no pointer.
        let handle =
            unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, null(), PAGE_READWRITE | pages, 0, 1 << 12, null()) };
        assert!(!handle.is_null());
        // SAFETY: the call succeeded, so `handle` is an open handle that only this value closes.
        unsafe { OwnedHandle::from_raw_handle(handle) }
    }

    #[test]
    fn a_field_with_no_memory_is_no_answer_and_no_crash() {
        let field = |pages| {
            View::of(&section(pages), terminal::SIZE)
                .unwrap()
                .field(terminal::DEVICE)
        };
        assert_eq!(field(SEC_COMMIT), Some(0));
        assert_eq!(field(SEC_RESERVE), None);
    }

    #[test]
    fn an_object_of_another_user_does_not_count() {
        let directory = open_directory(None, r"\KnownDlls").unwrap();
        let name = "ntdll.dll";
        assert!(open(NtOpenSection, FILE_MAP_READ | READ_CONTROL, Some(&directory), name).is_some());
        assert!(open_own(NtOpenSection, FILE_MAP_READ, &directory, name).is_none());
    }
}
