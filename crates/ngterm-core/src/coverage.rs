//! The own coverage profile of an instrumented build's program on Windows (`cargo llvm-cov show-env`, which sets
//! `cfg(coverage)` beside `-C instrument-coverage`).
//!
//! The profile runtime writes the profile from an exit handler. A kill in the middle of that write cuts the file, and
//! llvm-profdata then refuses it ("file header is corrupt"). Under `%m` every process of a program writes into one
//! shared profile, and Windows' process ids are multiples of 4, so `%4m` is one file per program: one cut loses the
//! coverage of every process of that program, and fails the whole merge. On Windows a job that kills on close ends its
//! processes so (`TerminateJobObject`, or the close of its last handle, which no handler sees): a pane's job, an
//! overlay command's job, the conformance harness's job of an instance or of a command that an ssh stand-in holds. So
//! a program in such a job writes a profile of its own ([`own_profile_in_killing_job`]), which every program of the
//! build calls first in `main`. A program outside such a job, as the many `ngtermctl` calls of a test, keeps the
//! shared profile.

/// In an instrumented build on Windows, when the innermost job of this process kills its processes on close: this
/// process writes its profile to a file of its own, `LLVM_PROFILE_FILE`'s pattern with `-%p` before its extension
/// ([`own_pattern`]). A kill in the middle of the write then cuts only the profile of this program's processes with
/// this process id, before or after this one (the pattern keeps `%m`, so the runtime merges them into one file), not
/// the shared one. The variable stays as it is: a child decides for itself. Nothing without the variable, in a build
/// without coverage, or on Unix, where a pane's end is a signal that `ngterm-session` writes the profile before.
pub fn own_profile_in_killing_job() {
    #[cfg(all(coverage, windows))]
    if matches!(crate::job_object::current_job_kills_processes_on_close(), Ok(true))
        && let Some(pattern) = std::env::var("LLVM_PROFILE_FILE")
            .ok()
            .and_then(|pattern| own_pattern(&pattern))
        && let Ok(pattern) = std::ffi::CString::new(pattern)
    {
        // compiler-rt's profile runtime, linked into every `-C instrument-coverage` binary
        unsafe extern "C" {
            fn __llvm_profile_set_filename(pattern: *const std::ffi::c_char);
        }
        // SAFETY: a NUL-terminated pattern that lives through the call; the runtime parses it and keeps a copy.
        unsafe { __llvm_profile_set_filename(pattern.as_ptr()) };
    }
}

/// `pattern` with `-%p` before the extension of its file name: a file for each process. None for an empty pattern or
/// one that already names the process.
#[cfg(any(all(coverage, windows), test))]
fn own_pattern(pattern: &str) -> Option<String> {
    if pattern.is_empty() || pattern.contains("%p") {
        return None;
    }
    let name = pattern.rfind(['/', '\\']).map_or(0, |separator| separator + 1);
    let end = pattern[name..].rfind('.').map_or(pattern.len(), |dot| name + dot);
    Some(format!("{}-%p{}", &pattern[..end], &pattern[end..]))
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_own_pattern_names_the_process_before_the_extension_of_the_file_name() {
        assert_eq!(
            super::own_pattern(r"D:\a.b\target\conformance-%4m.profraw").as_deref(),
            Some(r"D:\a.b\target\conformance-%4m-%p.profraw")
        );
        assert_eq!(super::own_pattern("/t.d/profile").as_deref(), Some("/t.d/profile-%p"));
        assert_eq!(super::own_pattern(".profraw").as_deref(), Some("-%p.profraw"));
    }

    #[test]
    fn a_pattern_that_names_the_process_or_none_is_kept() {
        assert_eq!(super::own_pattern("/t/x-%p-%m.profraw"), None);
        assert_eq!(super::own_pattern(""), None);
    }

    #[test]
    fn taking_an_own_profile_leaves_the_process_running() {
        super::own_profile_in_killing_job();
    }
}
