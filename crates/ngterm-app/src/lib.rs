//! ngterm's frontend-neutral app services: the host pieces every frontend shares that need no window or toolkit, so
//! a frontend keeps only its widget glue over them.
//!
//! - [`coverage`]: the coverage profile of an instrumented build, written before an exit that skips its handlers.
//! - [`documents`]: bounded local image and Markdown reads for document overlays.
//! - [`held_questions`]: the paired phones that a host holds its agents' questions for.
//! - [`hook_runner`]: the [`ngterm_host::ProcessLauncher`] for hooks and custom commands.
//! - [`process_table`]: this OS's [`ngterm_host::ProcessTable`], `ngterm-session`'s.
//! - [`restore_launch`]: the restore decision a launch takes before its first terminal.
//! - [`launch_trace`]: the launch's milestones, each logged once per process.
//! - [`log_follower`]: a log page's follower, which reads its file's end while the page follows it.
//! - [`logging`]: `tracing` to stderr and to the state directory's log file.
//! - [`quick_placement`]: the quick terminal's host and placement decisions.
//! - [`integrations`]: the agent integrations' planners and installers.
//! - [`push_relay`]: the alerts to the paired phones, sent through the push relay.
//! - [`remote`]: the presentation bridge to an attached row's origin as a child process.
//! - [`remotes_watcher`]: the watch on `remotes.conf`, which reads it again on every change.
//! - [`page_channel`]: the helper carrying a handed-over page's channel to its origin as a child process.

pub mod coverage;
pub mod documents;
pub mod held_questions;
pub mod hook_runner;
pub mod integrations;
pub mod launch_trace;
pub mod log_follower;
pub mod logging;
pub mod page_channel;
pub mod process_table;
pub mod push_relay;
pub mod quick_placement;
pub mod remote;
pub mod remotes_watcher;
pub mod restore_launch;
#[cfg(test)]
mod test_shell;
