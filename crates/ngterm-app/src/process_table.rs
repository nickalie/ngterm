//! The process table the quit-time capture, the `tree` and a live restart read a pane's foreground through: this OS's
//! [`ngterm_host::ProcessTable`], [`ngterm_session::process_table`]'s (`/proc` on Linux, `sysctl` and `libproc` on
//! macOS, the command line and the process environment block on Windows), beside the job table the session hosts
//! sweep with.

use ngterm_core::restore::autosave::{ForegroundSamples, SampleJob};
pub use ngterm_session::process_table::ProcTable;

/// Reads the programs of the running commands' autosave on a thread of its own, then hands them to `record` there.
pub fn read_samples(job: SampleJob, record: impl FnOnce(ForegroundSamples) + Send + 'static) {
    let reading = std::thread::Builder::new()
        .name("ngterm.foreground-autosave".to_owned())
        .spawn(move || record(job.read(&ProcTable::new())));
    if let Err(error) = reading {
        tracing::warn!(%error, "the panes' running commands were not saved");
    }
}
