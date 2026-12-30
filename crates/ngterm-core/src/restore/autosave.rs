//! The programs of the panes saved while the app runs, for the exit that reaches no quit capture: a crash, a force quit,
//! a power loss (upstream's `Ghostty/ForegroundAutosave.swift`).
//!
//! A pass has three steps, so the process reads stay off the main thread. [`Core::foreground_sample_job`] lists what to
//! read, [`SampleJob::read`] reads it on any thread, and [`Core::record_foreground_samples`] fills the slots and writes
//! the windows that changed.
//!
//! Nobody asks for a sample, so it takes less than the other captures: only a program that runs in the directory where
//! the next launch starts its pane. A pane that a lazy restore did not start yet keeps the command it waits with.
//!
//! [`Core::foreground_sample_job`]: crate::Core::foreground_sample_job
//! [`Core::record_foreground_samples`]: crate::Core::record_foreground_samples

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use ngterm_host::{CommandLine, ProcessTable, SessionHost};
use uuid::Uuid;

use super::capture::ForegroundReader;
use crate::live::lifecycle::leaders;

/// The time between two passes.
pub const AUTOSAVE_INTERVAL: Duration = Duration::from_mins(5);

/// The variable with which a UI test shortens [`AUTOSAVE_INTERVAL`], in seconds.
pub const UI_TEST_SECONDS: &str = "NGTERM_UITEST_AUTOSAVE_SECONDS";

/// The time between two passes, for the value of [`UI_TEST_SECONDS`].
#[must_use]
pub fn autosave_interval(seconds: Option<&str>) -> Duration {
    seconds
        .and_then(|seconds| seconds.parse().ok())
        .filter(|seconds| *seconds > 0)
        .map_or(AUTOSAVE_INTERVAL, Duration::from_secs)
}

/// Where a pane's foreground group is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SampleSource {
    /// Its terminal reported this group.
    Group(i32),
    /// The live session of this name.
    Daemon(String),
    /// Nowhere: a hidden split, which the quit capture leaves out too.
    Hidden,
    /// Nowhere now: its terminal did not answer.
    Unread,
}

#[derive(Debug, Clone)]
pub(crate) struct PaneToSample {
    pub(crate) pane: Uuid,
    /// Where the next launch starts the pane.
    pub(crate) directory: String,
    pub(crate) source: SampleSource,
    /// Its last command line.
    pub(crate) line: CommandLine,
}

/// The panes of one pass, to read off the main thread.
pub struct SampleJob {
    pub(crate) generation: u64,
    pub(crate) panes: Vec<PaneToSample>,
    pub(crate) host: Option<Arc<dyn SessionHost>>,
    pub(crate) shell: Option<String>,
}

impl fmt::Debug for SampleJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SampleJob")
            .field("generation", &self.generation)
            .field("panes", &self.panes)
            .finish_non_exhaustive()
    }
}

/// What a pass read of a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reading {
    /// The lookup failed, which says nothing about what the pane runs.
    Failed,
    /// The pane's terminal runs this program, `None` for a shell or a program in another directory.
    Terminal(Option<Vec<String>>),
    /// The pane's live session runs this program, `None` as for a terminal.
    Live(Option<Vec<String>>),
}

#[derive(Debug, Clone)]
pub(crate) struct PaneSample {
    pub(crate) pane: Uuid,
    pub(crate) directory: String,
    pub(crate) reading: Reading,
    /// A shell holds the terminal, so no program that started before still does.
    pub(crate) at_shell: bool,
    pub(crate) line: CommandLine,
}

/// What a pass read.
#[derive(Debug)]
pub struct ForegroundSamples {
    pub(crate) generation: u64,
    pub(crate) panes: Vec<PaneSample>,
}

impl SampleJob {
    /// Reads the panes' programs through `table`, all of them against one listing of the live sessions.
    #[must_use]
    pub fn read(self, table: &dyn ProcessTable) -> ForegroundSamples {
        let shared = table.shared_listing();
        let table = shared.as_deref().unwrap_or(table);
        let reader = ForegroundReader::new(table, self.shell.as_deref());
        let leaders = self.leaders();
        let panes = self
            .panes
            .into_iter()
            .map(
                |PaneToSample {
                     pane,
                     directory,
                     source,
                     line,
                 }| {
                    let group = match &source {
                        SampleSource::Group(group) => Some(*group),
                        SampleSource::Daemon(name) => leaders
                            .get(name)
                            .and_then(|leader| table.terminal_foreground(*leader))
                            .filter(|group| *group > 0),
                        SampleSource::Hidden | SampleSource::Unread => None,
                    };
                    let argv = group.and_then(|group| reader.command_running_in(group, &directory));
                    let at_shell = argv.is_none() && group.is_some_and(|group| reader.is_shell(group));
                    let reading = match source {
                        SampleSource::Group(_) | SampleSource::Hidden => Reading::Terminal(argv),
                        SampleSource::Daemon(_) if group.is_some() => Reading::Live(argv),
                        SampleSource::Daemon(_) | SampleSource::Unread => Reading::Failed,
                    };
                    PaneSample {
                        pane,
                        directory,
                        reading,
                        at_shell,
                        line,
                    }
                },
            )
            .collect();
        ForegroundSamples {
            generation: self.generation,
            panes,
        }
    }

    fn leaders(&self) -> BTreeMap<String, i32> {
        let live = self
            .panes
            .iter()
            .any(|pane| matches!(pane.source, SampleSource::Daemon(_)));
        let Some(host) = self.host.as_ref().filter(|_| live) else {
            return BTreeMap::new();
        };
        match host.list() {
            Ok(records) => leaders(&records),
            Err(error) => {
                tracing::debug!(%error, "the live panes keep their last samples");
                BTreeMap::new()
            }
        }
    }
}
