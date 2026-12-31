//! The core's side of the running commands' autosave (`crate::restore::autosave`).

use std::sync::Arc;
use std::time::Instant;

use ngterm_host::Surface;
use uuid::Uuid;

use crate::Core;
use crate::live::daemon_name;
use crate::model::{Session, StatusPane};
use crate::persist::RestoreMode;
use crate::restore::autosave::{ForegroundSamples, PaneSample, PaneToSample, Reading, SampleJob, SampleSource};
use crate::restore::capture::{captured_surface, is_captured, waits_for_terminal};
use crate::restore::mode::captures_on_exit;

impl Core {
    /// Starts a pass, which overtakes one that still reads, and lists the panes it reads. In every mode it first makes
    /// a failed window write again. `None` when the mode of the next launch replays no command, which only drops the
    /// samples taken before the mode changed.
    pub fn foreground_sample_job(&mut self) -> Option<SampleJob> {
        if self.library().is_terminating {
            return None;
        }
        self.save_unsaved_windows();
        if !captures_on_exit(self.configured_restore_mode()) {
            self.drop_foreground_samples();
            return None;
        }
        self.restore.capture_generation += 1;
        let live = self.restore_launch().active == RestoreMode::Live;
        let panes = self
            .library()
            .all_open_sessions()
            .into_iter()
            .filter(|session| is_captured(session))
            .flat_map(|session| {
                [StatusPane::Left, StatusPane::Right]
                    .into_iter()
                    .filter_map(move |role| pane_to_sample(session, role, live))
            })
            .collect();
        Some(SampleJob {
            generation: self.restore.capture_generation,
            panes,
            host: self.live.host().filter(|_| live).map(Arc::clone),
            shell: self.restore.shell().map(str::to_owned),
        })
    }

    /// Fills the slots of the panes that `samples` read and writes the windows where one changed. A pass that a newer
    /// one, another capture, a clear or a pane restart overtook changes nothing.
    pub fn record_foreground_samples(&mut self, samples: ForegroundSamples) {
        if self.library().is_terminating
            || samples.generation != self.restore.capture_generation
            || !captures_on_exit(self.configured_restore_mode())
        {
            return;
        }
        let mut changed: Vec<Uuid> = Vec::new();
        for sample in samples.panes {
            if let Some(window) = self.record_sample(sample)
                && !changed.contains(&window)
            {
                changed.push(window);
            }
        }
        for window in changed {
            self.save_window_checked(window);
        }
    }

    fn save_unsaved_windows(&mut self) {
        for window in self.library().open_ids() {
            let unsaved = self
                .persistence
                .as_ref()
                .is_some_and(|persistence| persistence.snapshot_unsaved(window));
            if unsaved {
                self.save_window_checked(window);
            }
        }
    }

    /// The window whose session changed for `sample`.
    fn record_sample(&mut self, sample: PaneSample) -> Option<Uuid> {
        let now = (self.restore.exit_clock.0)();
        for window in self.library().open_ids() {
            let Some(session) = self.library.store_mut(window).and_then(|store| {
                store.sessions_mut().find(|session| {
                    session.pane_identity == sample.pane || session.split_pane_identity == Some(sample.pane)
                })
            }) else {
                continue;
            };
            let role = if session.pane_identity == sample.pane {
                StatusPane::Left
            } else {
                StatusPane::Right
            };
            return fill_slot(session, role, sample, now).then_some(window);
        }
        None
    }

    fn drop_foreground_samples(&mut self) {
        for window in self.library().open_ids() {
            let mut dropped = false;
            if let Some(store) = self.library.store_mut(window) {
                for session in store.sessions_mut() {
                    dropped |= session.drop_foreground_samples();
                }
            }
            if dropped {
                self.save_window_checked(window);
            }
        }
    }
}

fn pane_to_sample(session: &Session, role: StatusPane, live: bool) -> Option<PaneToSample> {
    let pane = match role {
        StatusPane::Left => session.pane_identity,
        StatusPane::Right => session.split_pane_identity.filter(|_| session.split.exists)?,
        StatusPane::Scratch => return None,
    };
    let source = match captured_surface(session, role) {
        _ if waits_for_terminal(session, role) => {
            if live {
                SampleSource::Daemon(daemon_name(pane))
            } else {
                SampleSource::Unread
            }
        }
        None => SampleSource::Hidden,
        Some(surface) if surface.is_live_session() => SampleSource::Daemon(daemon_name(pane)),
        Some(surface) => foreground_group(surface).map_or(SampleSource::Unread, SampleSource::Group),
    };
    Some(PaneToSample {
        pane,
        directory: session.cwd_for(role).to_owned(),
        source,
        line: session
            .pane_slot(role)
            .get()
            .map(Surface::command_line)
            .unwrap_or_default(),
    })
}

fn foreground_group(surface: &dyn Surface) -> Option<i32> {
    surface.foreground_pid().and_then(|pid| i32::try_from(pid).ok())
}

/// Whether the slot of pane `role` changed. A command that a shutdown can have ended just before stays. A pair in doubt
/// gets the later command line, which tells if a shutdown ended the program, and no start, so no end drops it.
fn fill_slot(session: &mut Session, role: StatusPane, sample: PaneSample, now: Instant) -> bool {
    let last = session.pane_slot(role).get().map(Surface::command_line);
    if let Reading::Terminal(Some(_)) | Reading::Live(Some(_)) = sample.reading
        && let Some(restore) = session.pane_restore_mut(role)
    {
        let later = last.filter(|last| sample.in_doubt && last.started != sample.line.started);
        restore.sampled_line = later.unwrap_or(sample.line);
        restore.sampled_start = sample.started.filter(|_| !sample.in_doubt);
    }
    let armed = session
        .pane_restore(role)
        .is_some_and(|restore| restore.pending_foreground.is_some());
    match sample.reading {
        Reading::Failed | Reading::Terminal(None) if armed => session.keep_pending_foreground(role),
        Reading::Failed => false,
        Reading::Terminal(None) | Reading::Live(None) if session.sample_was_stopped(role, now) => false,
        Reading::Live(argv) => session.record_live_foreground(argv, &sample.directory, role),
        Reading::Terminal(argv) => session.record_foreground_sample(argv, &sample.directory, role),
    }
}
