//! A terminal's foreground job on every OS, and the sweeper that hangs up what a killed session's shell leaves of it
//! running, as closing a terminal would have (upstream's `ProcessSweeper` in `agterm/Ghostty/ProcessTable.swift`,
//! over the host-free policy of [`ngterm_core::live::sweep`]).
//!
//! - [`read_table`] reads every process this user can see as a [`ProcessEntry`]: Linux's `/proc` stat lines
//!   ([`crate::procfs`]), macOS's `sysctl(KERN_PROC_ALL)` (upstream's read), Windows' tool-help snapshot with each
//!   process's creation time and parent read through one handle. `None` when the table cannot be read: a caller waiting for a job to
//!   end must never take that for "no job".
//! - [`foreground_job`] picks a shell's job from a table: on Unix the members of its terminal's foreground process
//!   group when the shell is not in it ([`group_job`]); on Windows, which has no job control, the shell's live
//!   descendants ([`descendant_job`], herdr's process snapshot). Both rules are pure and tested on every OS.
//! - [`signal`] sends a [`Signal`] to a [`ProcessRecord`]: `SIGHUP`, `SIGCONT` or `SIGKILL` to its pid on Unix; on
//!   Windows a hangup and a kill both terminate the process, since a console that goes away ends what it ran as well,
//!   and only once the handle opened to end it names the process the record was taken of (its creation time).
//! - [`Sweeper`] puts them together for the session hosts: the job captured before a kill, signalled after it, and
//!   matched on pid AND start time, so a recycled pid is never signalled. What joined the process group of the job
//!   after that read is of the job too. [`still_running`] is the one rule for that, also for the group a pane's program
//!   leads.
//! - A stopped process that catches `SIGHUP` keeps it pending until it is continued, so once the shell ended, the
//!   job's members still stopped are continued (upstream's `ProcessResume`). Not before: a job continued while its
//!   terminal still lives can be stopped by it again. Windows has no job-control stop, so nothing is continued there.
//!
//! herdr: `src/platform/{linux,macos,windows}.rs` (`foreground_job`, `process_start_token`, `snapshot_processes`,
//! `descendant_entries`, `process_creation_time`, `signal_processes`) at `HERDR_REV` (`build/pins.env`), licensed under
//! the Apache License 2.0, modified: one table read for a whole sweep in place of per-pid reads, the descendant walk
//! guarded by creation times (a child never predates its parent, so a recycled parent pid adopts nothing), and a
//! Windows termination opened with `PROCESS_TERMINATE`.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(windows)]
pub(crate) mod windows;

#[cfg(target_os = "linux")]
use linux as sys;
#[cfg(target_os = "macos")]
use macos as sys;
#[cfg(windows)]
use windows as sys;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ngterm_core::live::sweep;
use ngterm_host::ProcessRecord;

/// How long a hung-up job waits for its shell to end before it is left as it is (upstream's limit).
const RESUME_LIMIT: Duration = Duration::from_secs(3);
/// How often that wait reads the process table (upstream's poll).
const RESUME_POLL: Duration = Duration::from_millis(50);

/// Whether a process of the table runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Activity {
    Running,
    /// Stopped by a signal (Unix job control).
    Stopped,
    /// Ended and not reaped yet (a zombie).
    Ended,
}

/// One process of the table: what a sweep matches it by, its parent, which Windows' job rule walks, and whether it
/// runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProcessEntry {
    /// Its pid, start time, process group and terminal foreground group. On Windows a process stands in for its own
    /// group (herdr's rule; Windows has no job control) and has no terminal foreground (zero).
    pub record: ProcessRecord,
    /// Its parent's pid; zero when it has none.
    pub parent: i32,
    /// Always [`Activity::Running`] on Windows.
    pub activity: Activity,
}

/// A shell's foreground job read before the shell's kill (empty when it has none), with the shell's own record, whose
/// end the job's resumption waits for (upstream's `Hangup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hangup {
    pub shell: ProcessRecord,
    pub job: Vec<ProcessRecord>,
}

/// What [`signal`] sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// A terminal's hangup: `SIGHUP` on Unix; on Windows the process is terminated.
    HangUp,
    /// `SIGCONT` on Unix; nothing on Windows.
    Continue,
    /// `SIGKILL` on Unix; on Windows the process is terminated.
    Kill,
}

/// Every process this user can see; `None` when the table cannot be read.
#[must_use]
pub fn read_table() -> Option<Vec<ProcessEntry>> {
    sys::read_table()
}

/// Sends `signal` to the process of `record`, best effort: a process gone meanwhile, or one this user may not signal,
/// is left alone.
pub fn signal(signal: Signal, record: &ProcessRecord) {
    sys::signal(signal, record);
}

/// The foreground job of the terminal `shell` leads, this OS's rule: [`descendant_job`] on Windows, [`group_job`]
/// elsewhere. Empty when the shell holds its own foreground or is not in `table`.
#[must_use]
pub fn foreground_job(shell: i32, table: &[ProcessEntry]) -> Vec<ProcessRecord> {
    if cfg!(windows) {
        descendant_job(shell, table)
    } else {
        group_job(shell, table)
    }
}

/// The foreground job of `shell` with the shell's record; `None` when it is not in `table`.
#[must_use]
pub fn hangup(shell: i32, table: &[ProcessEntry]) -> Option<Hangup> {
    let record = table.iter().find(|entry| entry.record.pid == shell)?.record;
    Some(Hangup {
        shell: record,
        job: foreground_job(shell, table),
    })
}

/// The members of `hangup`'s job that `table` shows stopped ([`still_running`]); `None` while its shell still runs.
#[must_use]
pub fn stopped_survivors(hangup: &Hangup, table: &[ProcessEntry]) -> Option<Vec<ProcessRecord>> {
    let alive: Vec<ProcessEntry> = table
        .iter()
        .filter(|entry| entry.activity != Activity::Ended)
        .copied()
        .collect();
    if !survivors(&[hangup.shell], &alive).is_empty() {
        return None;
    }
    let mut left = still_running(&hangup.job, table);
    left.retain(|entry| entry.activity == Activity::Stopped);
    Some(left.into_iter().map(|entry| entry.record).collect())
}

/// What of `job` is in `table`: its processes, matched on pid and start time, and what else runs in their process
/// groups, whenever it started, as a child that a member started on the hangup. The system gives no process the id of a
/// group that has a member, so a process with that id that is not of `job` tells that the group is a later one.
#[must_use]
pub fn still_running(job: &[ProcessRecord], table: &[ProcessEntry]) -> Vec<ProcessEntry> {
    let left = survivors(job, table);
    let known = |entry: &ProcessEntry| left.iter().any(|record| record.pid == entry.record.pid);
    let reused = |group: i32| table.iter().any(|entry| entry.record.pid == group && !known(entry));
    let joined = |entry: &ProcessEntry| {
        let group = entry.record.group;
        entry.activity != Activity::Ended
            && group > 1
            && job.iter().any(|record| record.group == group)
            && !reused(group)
    };
    table
        .iter()
        .filter(|entry| known(entry) || joined(entry))
        .copied()
        .collect()
}

/// The Unix rule: the members of the terminal's foreground process group when `shell` is not in it, the job the
/// shell started ([`ngterm_core::live::sweep::foreground_job`]).
#[must_use]
pub fn group_job(shell: i32, table: &[ProcessEntry]) -> Vec<ProcessRecord> {
    let records: Vec<ProcessRecord> = table.iter().map(|entry| entry.record).collect();
    sweep::foreground_job(shell, &records)
}

/// The Windows rule (herdr's process snapshot): every live descendant of `shell`, in breadth-first order. A child
/// that started before its parent was adopted by a recycled pid, so it and its own tree are not the shell's.
#[must_use]
pub fn descendant_job(shell: i32, table: &[ProcessEntry]) -> Vec<ProcessRecord> {
    let Some(root) = table.iter().find(|entry| entry.record.pid == shell) else {
        return Vec::new();
    };
    let mut children: HashMap<i32, Vec<&ProcessEntry>> = HashMap::new();
    for entry in table.iter().filter(|entry| entry.record.pid != entry.parent) {
        children.entry(entry.parent).or_default().push(entry);
    }
    let mut job = Vec::new();
    let mut seen = HashSet::from([shell]);
    let mut queue = VecDeque::from([root]);
    while let Some(parent) = queue.pop_front() {
        let born_after = |child: &&&ProcessEntry| child.record.started >= parent.record.started;
        for child in children
            .get(&parent.record.pid)
            .into_iter()
            .flatten()
            .filter(born_after)
        {
            if seen.insert(child.record.pid) {
                job.push(child.record);
                queue.push_back(child);
            }
        }
    }
    job
}

/// Reads the process table; `None` when it cannot be read.
pub type TableReader = Box<dyn Fn() -> Option<Vec<ProcessEntry>> + Send + Sync>;
/// Sends a signal to the process of a record.
pub type Signaller = Box<dyn Fn(Signal, &ProcessRecord) + Send + Sync>;

/// Reads the process table and signals what is left of a job (upstream's `ProcessSweeper`).
#[derive(Clone)]
pub struct Sweeper {
    table: Arc<TableReader>,
    signal: Arc<Signaller>,
}

impl Sweeper {
    /// The live sweeper over this OS's process table and its signals.
    #[must_use]
    pub fn live() -> Self {
        Self::new(Box::new(read_table), Box::new(signal))
    }

    #[must_use]
    pub fn new(table: TableReader, signal: Signaller) -> Self {
        Self {
            table: Arc::new(table),
            signal: Arc::new(signal),
        }
    }

    /// One shell's foreground job; `None` when the table cannot be read.
    #[must_use]
    pub fn foreground_job(&self, shell: i32) -> Option<Vec<ProcessRecord>> {
        (self.table)().map(|table| foreground_job(shell, &table))
    }

    /// One shell's foreground job with the shell's record, for [`Sweeper::hang_up`]; `None` when the shell is gone or
    /// the table cannot be read.
    #[must_use]
    pub fn hangup(&self, shell: i32) -> Option<Hangup> {
        (self.table)().and_then(|table| hangup(shell, &table))
    }

    /// Hangs up the job a killed shell left, then continues what of it is stopped: at once when the shell is gone,
    /// so a server that stops with its last session still does it, else as [`Sweeper::continue_later`].
    pub fn hang_up(&self, hangup: Hangup) {
        self.send(Signal::HangUp, &hangup.job);
        if !self.continue_stopped(&hangup) {
            self.continue_later(hangup);
        }
    }

    /// Continues the stopped members of `hangup`'s job; `false`, with nothing sent, while its shell still runs or
    /// the table cannot be read.
    #[must_use]
    pub fn continue_stopped(&self, hangup: &Hangup) -> bool {
        let Some(stopped) = (self.table)().and_then(|table| stopped_survivors(hangup, &table)) else {
            return false;
        };
        for record in &stopped {
            (self.signal)(Signal::Continue, record);
        }
        true
    }

    /// [`Sweeper::continue_stopped`] on a thread of its own, once the shell ended within [`RESUME_LIMIT`]; a job whose
    /// shell outlives that is left alone. A process that exits meanwhile takes the wait with it, as upstream's quit.
    pub fn continue_later(&self, hangup: Hangup) {
        if hangup.job.is_empty() {
            return;
        }
        let sweeper = self.clone();
        let started = std::thread::Builder::new()
            .name("ngterm-job-resume".to_owned())
            .spawn(move || sweeper.continue_within(&hangup, RESUME_LIMIT, RESUME_POLL));
        if let Err(error) = started {
            tracing::warn!(%error, "no thread to continue a closed pane's stopped job");
        }
    }

    fn continue_within(&self, hangup: &Hangup, limit: Duration, poll: Duration) {
        let deadline = Instant::now() + limit;
        while !self.continue_stopped(hangup) && Instant::now() < deadline {
            std::thread::sleep(poll);
        }
    }

    /// Whether any process of `job` is [`still_running`]; an unreadable table counts as running. A table is no snapshot:
    /// the system lists the processes, then each one is read. A member that starts a child after the list and ends
    /// before its read leaves neither in the table, so only a second table without a member tells that the job ended.
    #[must_use]
    pub fn is_running(&self, job: &[ProcessRecord]) -> bool {
        let seen = || (self.table)().is_none_or(|table| !still_running(job, &table).is_empty());
        !job.is_empty() && (seen() || seen())
    }

    /// Whether anything but `leader` runs in the process group it leads; an unreadable table shows nothing.
    #[must_use]
    pub fn group_outlives(&self, leader: &ProcessRecord) -> bool {
        let table = (self.table)().unwrap_or_default();
        still_running(&[*leader], &table)
            .iter()
            .any(|entry| entry.record.pid != leader.pid)
    }

    /// Sends `signal` to every process of `job` [`still_running`]; nothing when the table cannot be read.
    pub fn send(&self, signal: Signal, job: &[ProcessRecord]) {
        let Some(table) = (self.table)() else {
            return;
        };
        for entry in still_running(job, &table) {
            (self.signal)(signal, &entry.record);
        }
    }
}

fn survivors(job: &[ProcessRecord], table: &[ProcessEntry]) -> Vec<ProcessRecord> {
    let records: Vec<ProcessRecord> = table.iter().map(|entry| entry.record).collect();
    sweep::survivors(job, &records)
}

#[cfg(test)]
mod tests;
