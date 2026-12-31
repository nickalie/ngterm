//! The process table the quit-time capture, the `tree` and a live restart read a pane's foreground through: this OS's
//! [`ngterm_host::ProcessTable`], [`ngterm_session::process_table`]'s (`/proc` on Linux, `sysctl` and `libproc` on
//! macOS, the command line and the process environment block on Windows), beside the job table the session hosts
//! sweep with.

use ngterm_core::restore::autosave::{ForegroundSamples, SETTLE_TIME, SampleJob};
pub use ngterm_session::process_table::ProcTable;

/// Reads the programs of the running commands' autosave on a thread of its own, waits until the panes read the output that
/// was late, then hands them to `record` there.
pub fn read_samples(job: SampleJob, record: impl FnOnce(ForegroundSamples) + Send + 'static) {
    let reading = std::thread::Builder::new()
        .name("ngterm.foreground-autosave".to_owned())
        .spawn(move || {
            let table = ProcTable::new();
            let samples = job.read(&table);
            std::thread::sleep(SETTLE_TIME);
            record(samples.settled(&table));
        });
    if let Err(error) = reading {
        tracing::warn!(%error, "the panes' running commands were not saved");
    }
}
