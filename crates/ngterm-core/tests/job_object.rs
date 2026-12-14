//! Windows: what `ngterm_core::job_object` reads of the job this process runs in. The test puts its own process into a
//! new job, so it runs in a test binary of its own.

#![cfg(windows)]

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::ptr::null;

use ngterm_core::job_object::{current_job_kills_processes_on_close, current_process_is_in_job};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

fn set_limits(job: &OwnedHandle, flags: u32) -> std::io::Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = flags;
    let size = u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).map_err(std::io::Error::other)?;
    // SAFETY: an open job handle with all access; `limits` is readable and `size` its exact size.
    let set = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast::<c_void>(),
            size,
        )
    };
    if set == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// A process in a job that does not kill on close reads as in a job that does not; once the same job kills on close,
/// it reads so. The job's handle stays open to the end of the process: its close would end this process.
#[test]
fn the_innermost_job_of_this_process_tells_whether_it_kills_on_close() {
    // SAFETY: no security attributes and no name: an anonymous job with all access.
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    assert!(!raw.is_null(), "CreateJobObjectW: {}", std::io::Error::last_os_error());
    // SAFETY: a fresh handle that nothing else owns.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: GetCurrentProcess returns a pseudo-handle that is always valid and needs no closing.
    let current = unsafe { GetCurrentProcess() };
    // SAFETY: an open job handle with all access, and a valid process handle.
    let joined = unsafe { AssignProcessToJobObject(job.as_raw_handle(), current) };
    assert_ne!(
        joined,
        0,
        "AssignProcessToJobObject: {}",
        std::io::Error::last_os_error()
    );

    assert!(current_process_is_in_job().expect("IsProcessInJob"));
    assert!(!current_job_kills_processes_on_close().expect("the job's limits"));

    set_limits(&job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE).expect("SetInformationJobObject");
    assert!(current_job_kills_processes_on_close().expect("the job's limits"));
    std::mem::forget(job);
}
