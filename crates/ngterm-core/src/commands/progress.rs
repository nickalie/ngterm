//! The terminals' progress reports, from a program (OSC 9;4) or from `session.progress`, on their way to the model, and
//! the one timer that publishes a queued percent and ends a stale report (upstream's `AppStore+Progress.swift`,
//! `ControlDispatcher+SessionProgress.swift` and `armProgressTick`). A write and a program share the terminal's one
//! report, so the latest of either shows.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use ngterm_proto::{Args, ControlResult, Request};
use uuid::Uuid;

use super::{args_of, session_store, with_id};
use crate::Core;
use crate::error::ControlError;
use crate::live::probe::DaemonProbe;
use crate::model::progress::{LIFETIME, PaneProgress, ProgressClearReason, ProgressState};
use crate::model::{AppStore, OverlayPane, Session, StatusPane};
use crate::resolve::{Resolver, SessionTarget};
use crate::zoom::ZoomSurface;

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

/// A `session.progress` request with its arguments checked (upstream's `ControlProgressWrite`).
#[derive(Debug, PartialEq, Eq)]
struct ProgressWrite<'a> {
    /// `None` clears the report.
    report: Option<PaneProgress>,
    surface: ZoomSurface,
    /// Replaces `surface`, and names a pane or fails: a stale id that fell back would draw on another pane.
    pane_id: Option<&'a str>,
}

impl ProgressWrite<'_> {
    /// The terminal of `session` that this write names.
    fn surface_in(&self, session: &Session) -> Result<ZoomSurface, ControlError> {
        let Some(pane_id) = self.pane_id else {
            return Ok(self.surface);
        };
        session
            .pane_role_for_pane_id(pane_id)
            .map(ZoomSurface::of_pane)
            .ok_or_else(|| ControlError::rejected(format!("unknown pane id: {pane_id}")))
    }
}

/// `session.progress`.
pub(crate) fn dispatch(core: &mut Core, request: &Request) -> Result<ControlResult, ControlError> {
    let args = args_of(request);
    let write = parse(args).map_err(|error| ControlError::rejected(format!("session.progress: {error}")))?;
    if core.progress.disabled {
        // a program's report is dropped silently; a caller can be told
        return Err(ControlError::rejected("progress bars are off (progress-style = false)"));
    }
    let (_, session) = session_store(core, request.target.as_deref(), args.window.as_deref())?;
    let surface = core.write_progress(session, &write, Instant::now())?;
    Ok(ControlResult {
        pane: Some(surface.wire_name().to_owned()),
        ..with_id(session)
    })
}

/// The session and the pane that a `session.progress` writes to; `None` for an overlay, and for a request that is refused.
pub(crate) fn named_pane(core: &Core, request: &Request) -> Option<(SessionTarget, StatusPane)> {
    let args = args_of(request);
    let write = parse(args).ok()?;
    let target = Resolver::new(core.library())
        .session(request.target.as_deref(), args.window.as_deref())
        .ok()?;
    let session = core.library().store(target.window)?.session(target.session)?;
    Some((target, write.surface_in(session).ok()?.pane()?))
}

/// A percent out of range is refused, not clamped as OSC 9;4's is.
fn parse(args: &Args) -> Result<ProgressWrite<'_>, String> {
    let percent = match args.percent {
        Some(percent) => Some(
            u8::try_from(percent)
                .ok()
                .filter(|percent| *percent <= 100)
                .ok_or("percent must be 0...100")?,
        ),
        None => None,
    };
    let mode = args.mode.as_deref().unwrap_or_default();
    let state = match mode {
        "set" if percent.is_none() => return Err("set requires a percent".to_owned()),
        "indeterminate" | "clear" if percent.is_some() => return Err(format!("{mode} takes no percent")),
        "set" => Some(ProgressState::Set),
        "pause" => Some(ProgressState::Pause),
        "error" => Some(ProgressState::Error),
        "indeterminate" => Some(ProgressState::Indeterminate),
        "clear" => None,
        _ => {
            return Err(format!("invalid mode: {mode} (set|pause|error|indeterminate|clear)"));
        }
    };
    let pane = args.pane.as_deref().unwrap_or("left");
    let surface = ZoomSurface::from_control_name(pane)
        .ok_or_else(|| format!("invalid pane: {pane} (left|right|scratch|overlay|overlay-left|overlay-right)"))?;
    Ok(ProgressWrite {
        report: state.map(|state| PaneProgress { state, percent }),
        surface,
        pane_id: args.pane_id.as_deref().filter(|id| !id.is_empty()),
    })
}

impl Core {
    /// Applies `write` to the terminal it addresses and gives that terminal's slot (upstream's `writeProgress`). The
    /// viewers get a pane's report; an overlay that a viewer shows for this machine gets it there alone.
    fn write_progress(
        &mut self,
        id: Uuid,
        write: &ProgressWrite<'_>,
        now: Instant,
    ) -> Result<ZoomSurface, ControlError> {
        let no_session = || ControlError::rejected("no such session");
        let session = self
            .library()
            .store_for_session(id)
            .and_then(|store| store.session(id))
            .ok_or_else(no_session)?;
        let surface = write.surface_in(session)?;
        if let Some(reserved) = remote_overlay(session, surface).cloned() {
            self.send_job_progress(write.report, &reserved, surface)?;
            return Ok(surface);
        }
        if !self.takes_progress(session, surface) {
            return Err(no_terminal(surface));
        }
        let store = self.library.store_for_session_mut(id).ok_or_else(no_session)?;
        match write.report {
            Some(progress) => store.record_progress(id, surface, progress, now, LIFETIME),
            None => store.clear_progress(id, surface, ProgressClearReason::Remove),
        };
        self.publish_progress_write(id, surface, now);
        Ok(surface)
    }

    /// Whether a program runs in `surface` (upstream's `progressWriteToken`): its terminal is up and not held at its
    /// exit, or it is a pane of this machine whose live session runs with no terminal here yet.
    fn takes_progress(&self, session: &Session, surface: ZoomSurface) -> bool {
        if surface == ZoomSurface::Overlay && !session.overlay.program_active() {
            return false;
        }
        let slot = surface.slot(session);
        if slot.get().is_some_and(ngterm_host::Surface::is_realized) {
            return !slot.holds_exit();
        }
        let identity = match surface {
            ZoomSurface::Primary => Some(session.pane_identity),
            ZoomSurface::Split => session.split_pane_identity,
            ZoomSurface::Scratch => session.live_scratch_identity,
            ZoomSurface::Overlay | ZoomSurface::OverlayLeft | ZoomSurface::OverlayRight => None,
        };
        identity.is_some_and(|identity| {
            session.locally_managed_pane_identities().contains(&identity)
                && matches!(self.daemon_probes().probe(identity), Some(DaemonProbe::Running { .. }))
        })
    }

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
        let slot = self.pane_surface(session, token);
        self.land_report(session, slot, progress, now)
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
        let slot = self.overlay_surface(session, pane, generation);
        self.land_report(session, slot, progress, now)
    }

    /// The program of the pane carrying `token` ended and its terminal stays on screen: its report is over, and
    /// `session.progress` refuses the pane until another terminal takes it. Whether there was a report; settle then.
    pub fn pane_exit_held(&mut self, session: Uuid, token: &str) -> bool {
        let slot = self.pane_surface(session, token);
        self.hold_exit(session, slot)
    }

    /// [`Core::pane_exit_held`] for a program overlay, named as [`Core::report_overlay_progress`] names it (upstream's
    /// overlay `onExitHeld`): its report is over before a replica cut off from its stream closes.
    /// Whether anything changed; commit afterwards.
    pub fn overlay_held(&mut self, session: Uuid, pane: Option<OverlayPane>, generation: u64) -> bool {
        let slot = self.overlay_surface(session, pane, generation);
        let cleared = self.hold_exit(session, slot);
        self.replica_overlay_held(session, pane, generation) || cleared
    }

    /// Ends the report of the pane carrying `token`.
    pub(crate) fn end_pane_progress(&mut self, session: Uuid, token: &str, reason: ProgressClearReason) -> bool {
        self.pane_surface(session, token)
            .is_some_and(|surface| self.clear_surface_progress(session, surface, reason))
    }

    pub(crate) fn clear_surface_progress(
        &mut self,
        session: Uuid,
        surface: ZoomSurface,
        reason: ProgressClearReason,
    ) -> bool {
        self.library
            .store_for_session_mut(session)
            .is_some_and(|store| store.clear_progress(session, surface, reason))
    }

    /// The program overlay over `pane` (`None`: the session-wide one) ended: its report is over before its slot closes,
    /// a pending close's too. Whether it closed.
    pub(crate) fn end_overlay(&mut self, session: Uuid, pane: Option<OverlayPane>) -> bool {
        let surface = pane.map_or(ZoomSurface::Overlay, ZoomSurface::of_overlay_pane);
        self.clear_surface_progress(session, surface, ProgressClearReason::Closed);
        let closed = self.library.held_session_mut(session).is_some_and(|found| match pane {
            Some(pane) => found.pane_overlays.slot_mut(pane).close(),
            None => found.overlay.close(),
        });
        if closed {
            self.library.schedule_tree_changed_for(session);
        }
        closed
    }

    /// The slot of the pane carrying `token`.
    fn pane_surface(&self, session: Uuid, token: &str) -> Option<ZoomSurface> {
        let found = self.library.held_session(session)?;
        found.pane_role_for_token(token).map(ZoomSurface::of_pane)
    }

    /// [`Core::pane_surface`] for a program overlay, named as [`Core::report_overlay_progress`] names it.
    fn overlay_surface(&self, session: Uuid, pane: Option<OverlayPane>, generation: u64) -> Option<ZoomSurface> {
        let found = self.library.held_session(session)?;
        if pane.is_some() {
            return found
                .pane_overlays
                .pane_of(generation)
                .map(ZoomSurface::of_overlay_pane);
        }
        (found.overlay.program_active() && found.overlay.generation == generation).then_some(ZoomSurface::Overlay)
    }

    fn land_report(
        &mut self,
        session: Uuid,
        surface: Option<ZoomSurface>,
        progress: Option<PaneProgress>,
        now: Instant,
    ) -> bool {
        let disabled = self.progress.disabled;
        let Some(surface) = surface else {
            return false;
        };
        let Some(store) = self.library.store_for_session_mut(session) else {
            return false;
        };
        // the terminal that reports is on its way out, and the report would pass to its successor
        if store
            .session(session)
            .is_some_and(|found| surface.slot(found).is_replacing())
        {
            return false;
        }
        match progress.filter(|_| !disabled) {
            Some(progress) => store.record_progress(session, surface, progress, now, LIFETIME),
            None => store.clear_progress(session, surface, ProgressClearReason::Remove),
        }
    }

    fn hold_exit(&mut self, session: Uuid, surface: Option<ZoomSurface>) -> bool {
        let Some(surface) = surface else {
            return false;
        };
        let cleared = self.clear_surface_progress(session, surface, ProgressClearReason::Exited);
        if let Some(found) = self.library.held_session_mut(session) {
            surface.slot_mut(found).hold_exit();
        }
        cleared
    }

    /// The frontend was asked to replace the terminal carrying `token` (`true`), or could not (`false`): what is
    /// reported from now on belongs to the new one. A headless origin keeps the report, as its program runs on: a
    /// restart there ends it with what else the pane owned ([`crate::model::AppStore::clear_pane_owned_state`]).
    pub(crate) fn note_pane_replacement(&mut self, session: Uuid, token: &str, asked: bool) {
        if asked && !self.presenter_only() {
            self.end_pane_progress(session, token, ProgressClearReason::Replaced);
        }
        if let Some(found) = self.library.held_session_mut(session)
            && let Some(role) = found.pane_role_for_token(token)
        {
            found.pane_slot_mut(role).set_replacing(asked);
        }
    }

    pub(crate) fn progress_disabled(&self) -> bool {
        self.progress.disabled
    }

    /// Ghostty's `progress-style`: turned off, every report goes and later ones are dropped. Whether what is shown
    /// changed.
    pub fn set_progress_style(&mut self, enabled: bool) -> bool {
        self.progress.disabled = !enabled;
        !enabled && self.change_all_progress(|store| store.clear_all_progress(ProgressClearReason::Disabled))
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
        self.change_all_progress(|store| store.tick_progress(now))
    }

    fn change_all_progress(&mut self, mut change: impl FnMut(&mut AppStore) -> bool) -> bool {
        let mut changed = false;
        for window in self.library.open_ids() {
            if let Some(store) = self.library.store_mut(window) {
                changed |= change(store);
            }
        }
        changed
    }
}

/// The reservation of the overlay slot `surface` that a viewer shows for this machine.
fn remote_overlay(session: &Session, surface: ZoomSurface) -> Option<&crate::model::RemoteOverlaySlot> {
    let overlays = session.remote_overlays();
    match surface {
        ZoomSurface::Overlay => overlays.slot(None),
        _ => overlays.slot(Some(surface.overlay_pane()?)),
    }
}

/// The refusal of a slot in which no program runs.
pub(crate) fn no_terminal(surface: ZoomSurface) -> ControlError {
    ControlError::rejected(format!("no running terminal in {}", surface.wire_name()))
}
