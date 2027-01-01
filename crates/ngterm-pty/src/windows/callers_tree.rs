//! A child that is on no PTY, tied to its caller with what it starts: a job ends them once its handle closes, which the
//! system does for a caller that ends in any way. A packaged app and what it starts are outside the job (the module
//! `escapees` says why), and nothing takes them back here.

use std::io;
use std::os::windows::io::{AsRawHandle as _, OwnedHandle};
use std::os::windows::process::CommandExt as _;
use std::process::{Child, Command};

use windows_sys::Win32::Foundation::{HANDLE, NTSTATUS};
use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

use super::{kill_on_close_job, limit_job};

#[link(name = "ntdll")]
unsafe extern "system" {
    /// Resumes every thread of a process; std keeps no handle of the main thread for `ResumeThread`.
    fn NtResumeProcess(process: HANDLE) -> NTSTATUS;
}

/// The job of a child that [`spawn_callers_tree`] started: its processes end when this drops or this process ends.
#[derive(Debug)]
pub struct CallersTree {
    job: OwnedHandle,
}

impl CallersTree {
    /// Lets what is left of the tree outlive this process.
    pub fn release(self) {
        if let Err(err) = limit_job(&self.job, 0) {
            tracing::warn!(%err, "a tree could not be released from its job");
        }
    }
}

/// Starts `command` with `flags` in a job that ends with this process. The child joins the job before it runs, so what
/// it starts is in the job too, except a packaged app and what that starts. If this process ends between the start and
/// the join, the child stays suspended.
///
/// # Errors
///
/// The job could not be made, or the child could not start, join it or resume.
pub fn spawn_callers_tree(command: &mut Command, flags: u32) -> io::Result<(Child, CallersTree)> {
    let job = kill_on_close_job()?;
    let mut child = command.creation_flags(flags | CREATE_SUSPENDED).spawn()?;
    match join_and_run(&job, &child) {
        Ok(()) => Ok((child, CallersTree { job })),
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(err)
        }
    }
}

fn join_and_run(job: &OwnedHandle, child: &Child) -> io::Result<()> {
    // SAFETY: both handles are open for the call.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the process handle is open for the call, with every right, as std created the process.
    let status = unsafe { NtResumeProcess(child.as_raw_handle()) };
    if status < 0 {
        return Err(io::Error::other(format!("NtResumeProcess: {status:#x}")));
    }
    Ok(())
}
