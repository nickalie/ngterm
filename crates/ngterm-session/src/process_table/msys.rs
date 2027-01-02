//! Which MSYS and Cygwin programs are in the foreground process group of their console. Windows does not know these
//! groups: `bash` gives each job one, and tells the terminal which of them has the foreground (`tcsetpgrp`).
//!
//! The runtime (`msys-2.0.dll`, `cygwin1.dll`) keeps both facts in memory that its processes share, under names in the
//! object directories of Windows. No document describes them. Evidence: `winsup/cygwin` of `msys2-runtime`, which has
//! one layout from 3.4 to 3.6:
//!
//! - `<key>-cons0x<window>.0`, in the directory of the login session: the state of a console, which starts with a
//!   `tty_min` (`local_includes/tty.h`). `<key>` stands for the installation of the runtime;
//! - `<runtime>-<key>`, a global directory: in it the link `winpid.<pid>` gives the MSYS pid of a Windows pid, and
//!   `cygpid.<MSYS pid>` is the `_pinfo` of that process (`local_includes/pinfo.h`).
//!
//! A process whose record does not name that process itself has no known group, so another layout gives no wrong answer.

use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle as _, OwnedHandle};
use std::ptr::{null, null_mut};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    NtOpenDirectoryObject, NtOpenSymbolicLinkObject, NtQueryDirectoryObject, NtQuerySymbolicLinkObject,
};
use windows_sys::Wdk::System::Memory::NtOpenSection;
use windows_sys::Win32::Foundation::{HANDLE, NTSTATUS, UNICODE_STRING};
use windows_sys::Win32::System::Memory::{FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, UnmapViewOfFile};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;

/// `CYGWIN_VERSION_DLL_IDENTIFIER` and the version of the shared data.
const RUNTIMES: [&str; 2] = ["msys-2.0S5", "cygwin1S5"];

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
    pub const WINDOWS_PID: usize = 20;
    pub const GROUP: usize = 24 + 2 * 32_256 + 8;
    pub const SESSION: usize = GROUP + 4;
    pub const TERMINAL: usize = GROUP + 8;
    pub const SIZE: usize = GROUP + 12;
}

/// The consoles that MSYS and Cygwin programs use now.
pub struct Consoles(Vec<Console>);

struct Console {
    /// The global directories of its installation.
    processes: Vec<OwnedHandle>,
    session: u32,
    foreground: u32,
    device: u32,
}

impl Consoles {
    /// Those of the login session of this process, none when they cannot be read.
    pub fn read() -> Self {
        Self(read_consoles().unwrap_or_default())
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
        let (msys_pid, record) = self.processes.iter().find_map(|directory| {
            let msys_pid: u32 = link_target(directory, &format!("winpid.{pid}"))?.parse().ok()?;
            let record = View::open(directory, &format!("cygpid.{msys_pid}"), process::SIZE)?;
            Some((msys_pid, record))
        })?;
        let is_its_own = record.field(process::PID) == msys_pid && record.field(process::WINDOWS_PID) == pid;
        let is_here = record.field(process::TERMINAL) == self.device && record.field(process::SESSION) == self.session;
        Some(is_its_own && is_here && record.field(process::GROUP) == self.foreground)
    }
}

fn read_consoles() -> Option<Vec<Console>> {
    let mut login_session = 0_u32;
    // SAFETY: `login_session` is writable.
    if unsafe { ProcessIdToSessionId(std::process::id(), &raw mut login_session) } == 0 {
        return None;
    }
    let path = match login_session {
        0 => r"\BaseNamedObjects".to_owned(),
        session => format!(r"\Sessions\{session}\BaseNamedObjects"),
    };
    let objects = open_directory(&path)?;
    let consoles = names(&objects).into_iter().filter_map(|name| {
        let (key, _) = name.split_once("-cons0x")?;
        let state = View::open(&objects, &name, terminal::SIZE)?;
        let directories = RUNTIMES.map(|runtime| open_directory(&format!(r"\BaseNamedObjects\{runtime}-{key}")));
        Some(Console {
            processes: directories.into_iter().flatten().collect(),
            session: state.field(terminal::SESSION),
            foreground: state.field(terminal::FOREGROUND),
            device: state.field(terminal::DEVICE),
        })
    });
    Some(consoles.collect())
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

fn open_directory(path: &str) -> Option<OwnedHandle> {
    open(NtOpenDirectoryObject, DIRECTORY_ACCESS, None, path)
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
    let link = open(NtOpenSymbolicLinkObject, SYMBOLIC_LINK_QUERY, Some(directory), name)?;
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
        let section = open(NtOpenSection, FILE_MAP_READ, Some(directory), name)?;
        // SAFETY: `section` is an open section with read access. The view stays after its handle is closed.
        let address = unsafe { MapViewOfFile(section.as_raw_handle(), FILE_MAP_READ, 0, 0, size) };
        (!address.Value.is_null()).then_some(Self { address, size })
    }

    fn field(&self, offset: usize) -> u32 {
        assert!(offset + size_of::<u32>() <= self.size && offset.is_multiple_of(size_of::<u32>()));
        let field = self.address.Value.cast_const().wrapping_byte_add(offset).cast::<u32>();
        // SAFETY: the view is readable for `size` bytes from a page boundary, and holds the aligned field. Another
        // process can write it at any time, hence the volatile read.
        unsafe { field.read_volatile() }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: the address is that of the view, which only this value ends.
        unsafe { UnmapViewOfFile(self.address) };
    }
}

#[allow(missing_docs, clippy::all, clippy::pedantic)]
impl Consoles {
    pub fn probe(&self) -> String {
        self.0
            .iter()
            .map(|c| format!("[dirs {} sid {} fg {} dev {:#x}]", c.processes.len(), c.session, c.foreground, c.device))
            .collect()
    }

    pub fn probe_pid(&self, pid: u32) -> String {
        let mut text = format!("in_foreground {}", self.is_in_foreground(pid));
        for console in &self.0 {
            for directory in &console.processes {
                let Some(target) = link_target(directory, &format!("winpid.{pid}")) else { continue };
                let Some(view) = View::open(directory, &format!("cygpid.{target}"), process::SIZE) else {
                    text += &format!(" link {target} but no record");
                    continue;
                };
                text += &format!(
                    " [msys {target}: pid {} state {:#x} ppid {} winpid {} pgid {} sid {} ctty {:#x}]",
                    view.field(0),
                    view.field(4),
                    view.field(8),
                    view.field(process::WINDOWS_PID),
                    view.field(process::GROUP),
                    view.field(process::SESSION),
                    view.field(process::TERMINAL)
                );
            }
        }
        text
    }
}
