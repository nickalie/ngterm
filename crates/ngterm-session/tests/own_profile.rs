//! Under coverage on Windows (the instrumented stage's build job runs it): a program in a job that kills on close
//! writes its profile to a file of its own (`ngterm_core::coverage::own_profile_in_killing_job`). The test puts its
//! own process into a new job, so it runs in a test binary of its own.

#![cfg(all(coverage, windows))]

#[expect(dead_code, reason = "the helpers serve the other session tests too")]
mod support;

#[expect(dead_code, reason = "the helpers serve the cli and e2e tests too")]
mod binary;

use binary::Namespace;
use support::TestResult;

/// A program in a job that kills on close writes its profile to a file of its own, the shared pattern's name with its
/// process id before the extension, as that job can end it by a kill in the middle of the write; in a job that does
/// not, it writes the shared profile. The test's own process goes into the job, so its children start there; the
/// job's handle stays open to the end of the process, as its close would end the test.
#[test]
fn a_program_in_a_job_that_kills_on_close_writes_a_profile_of_its_own() -> TestResult {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: no security attributes and no name: an anonymous job with all access.
    let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw.is_null() {
        return Err(format!("CreateJobObjectW: {}", std::io::Error::last_os_error()).into());
    }
    // SAFETY: a fresh handle that nothing else owns.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: GetCurrentProcess returns a pseudo-handle that is always valid and needs no closing.
    let current = unsafe { GetCurrentProcess() };
    // SAFETY: an open job handle with all access, and a valid process handle.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), current) } == 0 {
        return Err(format!("AssignProcessToJobObject: {}", std::io::Error::last_os_error()).into());
    }
    let namespace = Namespace::new()?;
    assert!(
        !profile_is_own(&namespace, &["version"])?,
        "outside a job that kills on close"
    );

    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let size = u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())?;
    // SAFETY: an open job handle with all access; `limits` is readable and `size` its exact size.
    let set = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast::<std::ffi::c_void>(),
            size,
        )
    };
    if set == 0 {
        return Err(format!("SetInformationJobObject: {}", std::io::Error::last_os_error()).into());
    }
    std::mem::forget(job);
    for args in [&["version"][..], &["attach", "nested"][..]] {
        assert!(
            profile_is_own(&namespace, args)?,
            "{args:?} in a job that kills on close"
        );
    }
    Ok(())
}

/// Whether `ngterm-session args` wrote the one profile of a fresh directory to a file of its own.
fn profile_is_own(namespace: &Namespace, args: &[&str]) -> TestResult<bool> {
    let profiles = tempfile::tempdir()?;
    let pattern = profiles.path().join("shared-%m.profraw");
    let pattern = pattern.to_str().ok_or("a UTF-8 temporary directory")?;
    let extra = [("NGTERM_LIVE_SESSION", "outer"), ("LLVM_PROFILE_FILE", pattern)];
    namespace.run(args, b"", &extra)?;
    let names: Vec<String> = std::fs::read_dir(profiles.path())?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<_>>()?;
    let [name] = names.as_slice() else {
        return Err(format!("{args:?}: not one profile: {names:?}").into());
    };
    // `%m` expands to `<signature>_<pool>`, so only a process id is all digits after the last `-`
    let stem = name.strip_suffix(".profraw").unwrap_or_default();
    Ok(stem
        .rsplit_once('-')
        .is_some_and(|(_, id)| id.bytes().all(|byte| byte.is_ascii_digit())))
}
