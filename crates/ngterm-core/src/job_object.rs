//! The Windows job object this process runs in: whether there is one, and whether it kills its processes on close.
//!
//! herdr: `src/platform/windows.rs` (`current_process_is_in_job`, `current_job_kills_processes_on_close`) at
//! `HERDR_REV` (`build/pins.env`), licensed under the Apache License 2.0, modified: the errors are `io::Error`s.

use std::ffi::c_void;
use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::System::JobObjects::{
    IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, QueryInformationJobObject,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Whether this process is in any job.
///
/// # Errors
///
/// `IsProcessInJob` failed.
pub fn current_process_is_in_job() -> io::Result<bool> {
    let mut in_job = 0;
    // SAFETY: GetCurrentProcess returns a pseudo-handle that is always valid and needs no closing.
    let current = unsafe { GetCurrentProcess() };
    // SAFETY: the process handle is valid, a null job asks about any job, and `in_job` is writable.
    if unsafe { IsProcessInJob(current, null_mut(), &raw mut in_job) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(in_job != 0)
}

/// Whether this process's innermost job kills its processes when the job closes. An enclosing job's limits are not
/// visible to the process.
///
/// # Errors
///
/// `IsProcessInJob` or `QueryInformationJobObject` failed.
pub fn current_job_kills_processes_on_close() -> io::Result<bool> {
    if !current_process_is_in_job()? {
        return Ok(false);
    }
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    let size = u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).map_err(io::Error::other)?;
    // SAFETY: a null job is the calling process's own; `limits` is writable and `size` its exact size.
    let queried = unsafe {
        QueryInformationJobObject(
            null_mut(),
            JobObjectExtendedLimitInformation,
            (&raw mut limits).cast::<c_void>(),
            size,
            null_mut(),
        )
    };
    if queried == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE != 0)
}
