//! `session.progress` across machines (upstream's `AppStore+ProgressMirror.swift`, `sendJobProgress` and
//! `applyRemoteJobProgress`): an origin sends each write to a pane to its viewers and the write to a remote overlay to
//! the viewer that shows it. A program's own report (OSC 9;4) gets no frame, as its bytes reach the viewer's terminal,
//! but a snapshot lists it.

use std::time::{Duration, Instant};

use uuid::Uuid;

use super::frames::{Body, PresentationJobProgress, PresentationProgress};
use super::hub::JOB_PROGRESS_KIND;
use super::page::VIEWER_GONE;
use crate::Core;
use crate::commands::progress::no_terminal;
use crate::error::ControlError;
use crate::model::progress::{LIFETIME, PaneProgress, ProgressClearReason};
use crate::model::{RemoteOverlaySlot, Session};
use crate::overlay_jobs::OverlayJobState;
use crate::zoom::ZoomSurface;

/// What a pane's and a job's frame say of the report alike.
struct Sent<'a> {
    state: Option<&'a str>,
    percent: Option<i64>,
    remaining: f64,
}

/// The report that a frame carries, with the time it has left here; `None` for one that ended on its way or that this
/// build cannot read.
fn mirrored(state: &str, sent: &Sent<'_>) -> Option<(PaneProgress, Duration)> {
    let lifetime = Duration::try_from_secs_f64(sent.remaining.min(LIFETIME.as_secs_f64())).ok()?;
    let progress = PaneProgress::mirrored(state, sent.percent)?;
    (!lifetime.is_zero()).then_some((progress, lifetime))
}

/// The identity by which a viewer knows the terminal in `surface`; `None` for one that stays on this machine, as an
/// overlay or a plain scratch beside a saved live one does.
fn mirrored_identity(session: &Session, surface: ZoomSurface) -> Option<Uuid> {
    if session.remote_host().is_some() {
        return None;
    }
    let identity = match surface {
        ZoomSurface::Primary => session.pane_identity,
        ZoomSurface::Split => session.split_pane_identity.filter(|_| session.split.exists)?,
        ZoomSurface::Scratch => session.live_scratch_identity.or(session.scratch_identity)?,
        ZoomSurface::Overlay | ZoomSurface::OverlayLeft | ZoomSurface::OverlayRight => return None,
    };
    let own = surface
        .slot(session)
        .get()
        .is_none_or(|terminal| Uuid::parse_str(terminal.pane_token()).ok() == Some(identity));
    own.then_some(identity)
}

/// The report of the terminal in `surface` under `pane`, a queued percent included.
fn presented(session: &Session, surface: ZoomSurface, pane: Uuid, now: Instant) -> Option<PresentationProgress> {
    let (progress, deadline) = surface.slot(session).progress().current()?;
    Some(PresentationProgress {
        pane,
        state: Some(progress.state.wire_name().to_owned()),
        percent: progress.percent.map(i64::from),
        remaining: deadline.saturating_duration_since(now).as_secs_f64(),
    })
}

/// Every pane of `session` that holds a report, whoever made it, for a viewer's snapshot.
pub(super) fn presentation_progress(session: &Session, now: Instant) -> Vec<PresentationProgress> {
    [ZoomSurface::Primary, ZoomSurface::Split, ZoomSurface::Scratch]
        .into_iter()
        .filter_map(|surface| presented(session, surface, mirrored_identity(session, surface)?, now))
        .collect()
}

/// The slot that shows the origin's `pane` now: the binding keeps the mapping of a pane closed here.
fn mirrored_surface(session: &Session, pane: Uuid) -> Option<ZoomSurface> {
    if session.host_scratch_identity() == Some(pane) {
        return Some(ZoomSurface::Scratch);
    }
    let local = session.remote_presentation()?.binding.local_pane(pane)?;
    if local == session.pane_identity {
        return Some(ZoomSurface::Primary);
    }
    (session.split.exists && session.split_pane_identity == Some(local)).then_some(ZoomSurface::Split)
}

impl Core {
    /// Sends the report of `surface` as a write left it, a clear included.
    pub(crate) fn publish_progress_write(&mut self, id: Uuid, surface: ZoomSurface, now: Instant) {
        let Some(session) = self.library().store_for_session(id).and_then(|store| store.session(id)) else {
            return;
        };
        let Some(pane) = mirrored_identity(session, surface) else {
            return;
        };
        let progress = presented(session, surface, pane, now).unwrap_or(PresentationProgress {
            pane,
            state: None,
            percent: None,
            remaining: 0.0,
        });
        self.remote.hub.publish(&Body::Progress(progress), id);
    }

    /// Sends a write for the program that `reserved` holds to the viewer that shows it; nothing is recorded here.
    pub(crate) fn send_job_progress(
        &mut self,
        report: Option<PaneProgress>,
        reserved: &RemoteOverlaySlot,
        surface: ZoomSurface,
    ) -> Result<(), ControlError> {
        if reserved.page.is_some() || reserved.ended {
            return Err(no_terminal(surface));
        }
        let gone = || ControlError::rejected(VIEWER_GONE);
        let hub = &mut self.remote.hub;
        if !hub.is_connected(reserved.owner) {
            return Err(gone());
        }
        if !hub.supports(JOB_PROGRESS_KIND, reserved.owner) {
            return Err(ControlError::rejected(
                "the machine showing this overlay is too old for this",
            ));
        }
        // a helper's claim is the first sign here that the viewer has a terminal for the job
        let runs = self
            .jobs
            .jobs
            .job(&reserved.job)
            .is_some_and(|job| matches!(job.state, OverlayJobState::Claimed { .. } | OverlayJobState::Running));
        if !runs {
            return Err(no_terminal(surface));
        }
        let progress = PresentationJobProgress {
            job: reserved.job.clone(),
            state: report.map(|report| report.state.wire_name().to_owned()),
            percent: report.and_then(|report| report.percent).map(i64::from),
            remaining: report.map_or(0.0, |_| LIFETIME.as_secs_f64()),
        };
        // a connected viewer whose stream is backed up drops the frame
        if self
            .remote
            .hub
            .send_to_owner(Body::JobProgress(progress), reserved.owner)
        {
            Ok(())
        } else {
            Err(gone())
        }
    }

    /// Applies an origin's write or snapshot entry to the pane that shows it, before its terminal exists too.
    pub(super) fn apply_remote_progress(&mut self, progress: &PresentationProgress, id: Uuid, now: Instant) {
        let surface = self
            .library()
            .store_for_session(id)
            .and_then(|store| store.session(id))
            .and_then(|session| mirrored_surface(session, progress.pane));
        if let Some(surface) = surface {
            self.mirror_progress(
                id,
                surface,
                &Sent {
                    state: progress.state.as_deref(),
                    percent: progress.percent,
                    remaining: progress.remaining,
                },
                now,
            );
        }
    }

    /// Applies an origin's write for a job to the overlay that shows it, in the slot it has now, once its terminal is
    /// up.
    pub(super) fn apply_remote_job_progress(&mut self, progress: &PresentationJobProgress, id: Uuid, now: Instant) {
        let up = |session: &Session, surface: ZoomSurface| {
            surface
                .slot(session)
                .get()
                .is_some_and(ngterm_host::Surface::is_realized)
        };
        let Some(surface) = self.replica_surface(&progress.job, id).filter(|surface| {
            self.library()
                .held_session(id)
                .is_some_and(|session| up(session, *surface))
        }) else {
            return;
        };
        self.mirror_progress(
            id,
            surface,
            &Sent {
                state: progress.state.as_deref(),
                percent: progress.percent,
                remaining: progress.remaining,
            },
            now,
        );
    }

    fn mirror_progress(&mut self, id: Uuid, surface: ZoomSurface, sent: &Sent<'_>, now: Instant) {
        // `progress-style = false` drops it as it drops a program's report
        if self.progress_disabled() {
            return;
        }
        let Some(state) = sent.state else {
            self.clear_surface_progress(id, surface, ProgressClearReason::Remove);
            return;
        };
        let Some((progress, lifetime)) = mirrored(state, sent) else {
            return;
        };
        if let Some(store) = self.library_mut().store_for_session_mut(id)
            && store
                .session(id)
                .is_some_and(|session| !surface.slot(session).holds_exit())
        {
            store.record_progress(id, surface, progress, now, lifetime);
        }
    }
}
