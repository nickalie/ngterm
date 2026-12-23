//! The terminals' progress reports (OSC 9;4) from the frontend to the model, and the one timer that publishes a queued
//! percent and ends a stale report (upstream's `AppStore+Progress.swift` and `armProgressTick`).

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::Core;
use crate::model::progress::{PaneProgress, ProgressTracker};
use crate::model::{AppStore, OverlayPane, SurfaceSlot};

/// What the core keeps about progress beside the slots' own reports.
#[derive(Debug, Default)]
pub(crate) struct ProgressRuntime {
    /// `progress-style = false`: reports are dropped.
    disabled: bool,
    /// When each scheduled tick runs; the frontend's loop cannot cancel one.
    scheduled: BTreeSet<Instant>,
}

/// The next progress tick, for the frontend to schedule; [`Core::fire_progress_tick`] when it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgressTimer {
    pub delay: Duration,
    at: Instant,
}

impl Core {
    /// Lands the report of the pane carrying `token` (`None`: the program removed it). A token no terminal of an open
    /// row carries changes nothing. Whether what is shown changed: settle then, and take
    /// [`Core::take_progress_timer`] either way, since a percent can be queued.
    pub fn report_progress(
        &mut self,
        session: Uuid,
        token: &str,
        progress: Option<PaneProgress>,
        now: Instant,
    ) -> bool {
        let Some(found) = self
            .library
            .store_for_session_mut(session)
            .and_then(|store| store.session_mut(session))
        else {
            return false;
        };
        let Some(role) = found.pane_role_for_token(token) else {
            return false;
        };
        apply(
            found.pane_slot_mut(role),
            progress.filter(|_| !self.progress.disabled),
            now,
        )
    }

    /// [`Core::report_progress`] for a program overlay, named by its generation: `pane`'s own, which a swap or a
    /// promotion can have moved since, or the session-wide one.
    pub fn report_overlay_progress(
        &mut self,
        session: Uuid,
        pane: Option<OverlayPane>,
        generation: u64,
        progress: Option<PaneProgress>,
        now: Instant,
    ) -> bool {
        let Some(found) = self
            .library
            .store_for_session_mut(session)
            .and_then(|store| store.session_mut(session))
        else {
            return false;
        };
        let slot = if pane.is_some() {
            let Some(pane) = found.pane_overlays.pane_of(generation) else {
                return false;
            };
            &mut found.pane_overlays.slot_mut(pane).surface
        } else {
            if !found.overlay.program_active() || found.overlay.generation != generation {
                return false;
            }
            &mut found.overlay.surface
        };
        apply(slot, progress.filter(|_| !self.progress.disabled), now)
    }

    /// Ghostty's `progress-style`: turned off, every report goes and later ones are dropped. Whether what is shown
    /// changed.
    pub fn set_progress_style(&mut self, enabled: bool) -> bool {
        self.progress.disabled = !enabled;
        !enabled && self.change_all_progress(ProgressTracker::clear)
    }

    /// The tick to schedule, when it is due before each one already scheduled. A later need waits for those: the tick
    /// that runs asks again.
    pub fn take_progress_timer(&mut self, now: Instant) -> Option<ProgressTimer> {
        let at = self
            .library
            .open_ids()
            .into_iter()
            .filter_map(|window| self.library.store(window))
            .flat_map(AppStore::sessions)
            .flat_map(|session| crate::zoom::ZoomSurface::ALL.map(|kind| kind.slot(session).progress().next_wake()))
            .flatten()
            .min()?;
        if self.progress.scheduled.first().is_some_and(|first| *first <= at) {
            return None;
        }
        self.progress.scheduled.insert(at);
        Some(ProgressTimer {
            delay: at.saturating_duration_since(now),
            at,
        })
    }

    /// Runs `timer`: queued percents are published and stale reports end. Whether what is shown changed; take
    /// [`Core::take_progress_timer`] again either way.
    pub fn fire_progress_tick(&mut self, timer: ProgressTimer, now: Instant) -> bool {
        self.progress.scheduled.remove(&timer.at);
        self.change_all_progress(|progress| progress.tick(now))
    }

    fn change_all_progress(&mut self, mut change: impl FnMut(&mut ProgressTracker) -> bool) -> bool {
        let mut changed = false;
        for window in self.library.open_ids() {
            let Some(store) = self.library.store_mut(window) else {
                continue;
            };
            for session in store.sessions_mut() {
                changed |= session.change_progress(&mut change);
            }
        }
        changed
    }
}

fn apply(slot: &mut SurfaceSlot, progress: Option<PaneProgress>, now: Instant) -> bool {
    match progress {
        Some(progress) => slot.progress_mut().report(progress, now),
        None => slot.progress_mut().clear(),
    }
}
