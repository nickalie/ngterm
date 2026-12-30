//! Each terminal's OSC 9;4 progress report (upstream's `PaneProgress.swift`, `ProgressBook.swift` and
//! `AppStore+Progress.swift`): the published value the sidebar and the tree read, the percent queued behind it, and the
//! deadline that ends a report no newer one renews.
//!
//! Upstream keys one store-wide book by the terminal's token. Here every [`SurfaceSlot`] holds its own terminal's
//! report, so a swap or a promotion moves it with the terminal, and a teardown or a replacement drops it. The clock is
//! the caller's, so the intervals are testable without real time.

use std::time::{Duration, Instant};

use ngterm_proto::{EventKind, EventPayload};
use uuid::Uuid;

use super::session::Session;
use super::store::AppStore;
use super::workspace::Workspace;
use crate::zoom::ZoomSurface;

/// The shortest gap between two percent-only publications of one terminal (upstream's `publishInterval`).
pub const PUBLISH_INTERVAL: Duration = Duration::from_millis(100);
/// How long a report stays without a newer one (upstream's `lifetime`, Ghostty's own on macOS).
pub const LIFETIME: Duration = Duration::from_secs(15);

/// The state of a terminal's report; `Set` and `Indeterminate` both mean running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressState {
    Set,
    Error,
    Indeterminate,
    Pause,
}

impl ProgressState {
    /// The wire spelling.
    #[must_use]
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Error => "error",
            Self::Indeterminate => "indeterminate",
            Self::Pause => "pause",
        }
    }

    /// Parses the wire spelling; `None` for anything else.
    #[must_use]
    pub fn from_wire(name: &str) -> Option<Self> {
        [Self::Set, Self::Error, Self::Indeterminate, Self::Pause]
            .into_iter()
            .find(|state| state.wire_name() == name)
    }

    fn is_running(self) -> bool {
        matches!(self, Self::Set | Self::Indeterminate)
    }
}

/// What a `progress` event reports (upstream's `ProgressTransition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProgressTransition {
    Started,
    Resumed,
    Paused,
    Error,
    Cleared,
}

impl ProgressTransition {
    /// The change from `old` to `new`; `None` while the terminal stays in the same kind of state.
    fn between(old: Option<ProgressState>, new: ProgressState) -> Option<Self> {
        match new {
            ProgressState::Error => (old != Some(new)).then_some(Self::Error),
            ProgressState::Pause => (old != Some(new)).then_some(Self::Paused),
            ProgressState::Set | ProgressState::Indeterminate => match old {
                None => Some(Self::Started),
                Some(old) => (!old.is_running()).then_some(Self::Resumed),
            },
        }
    }

    fn wire_name(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Resumed => "resumed",
            Self::Paused => "paused",
            Self::Error => "error",
            Self::Cleared => "cleared",
        }
    }
}

/// Why a terminal's report went away (upstream's `ProgressClearReason`). A full reset of the terminal is a `Remove`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressClearReason {
    Remove,
    Expired,
    Exited,
    Closed,
    Replaced,
    Disabled,
    LinkLost,
}

impl ProgressClearReason {
    /// The wire spelling.
    #[must_use]
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Remove => "remove",
            Self::Expired => "expired",
            Self::Exited => "exited",
            Self::Closed => "closed",
            Self::Replaced => "replaced",
            Self::Disabled => "disabled",
            Self::LinkLost => "link-lost",
        }
    }
}

/// One terminal's report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneProgress {
    pub state: ProgressState,
    /// 0–100; `None` for an indeterminate report, and for an error or a pause that carried no number.
    pub percent: Option<u8>,
}

impl PaneProgress {
    /// An origin's mirrored report (upstream's `init(mirroredState:percent:)`); `None` for a state this build does not
    /// know and for a percent that a `session.progress` write refuses.
    #[must_use]
    pub fn mirrored(state: &str, percent: Option<i64>) -> Option<Self> {
        let state = ProgressState::from_wire(state)?;
        let percent = match percent {
            Some(percent) => Some(u8::try_from(percent).ok().filter(|percent| *percent <= 100)?),
            None => None,
        };
        let readable = match state {
            ProgressState::Set => percent.is_some(),
            ProgressState::Indeterminate => percent.is_none(),
            ProgressState::Pause | ProgressState::Error => true,
        };
        readable.then_some(Self { state, percent })
    }
}

/// The report a session's row shows and the terminal that sent it (upstream's `ShownProgress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShownProgress {
    pub pane: ZoomSurface,
    pub progress: PaneProgress,
}

impl ShownProgress {
    /// The row's hover text and accessibility value: `left: 42%`, `overlay: in progress`.
    #[must_use]
    pub fn label(&self) -> String {
        let percent = self
            .progress
            .percent
            .map(|percent| format!(" {percent}%"))
            .unwrap_or_default();
        let state = match self.progress.state {
            ProgressState::Set => format!("{}%", self.progress.percent.unwrap_or(0)),
            ProgressState::Indeterminate => "in progress".to_owned(),
            ProgressState::Error => format!("error{percent}"),
            ProgressState::Pause => format!("paused{percent}"),
        };
        format!("{}: {state}", self.pane.wire_name())
    }
}

/// The report a terminal holds, with its timing.
#[derive(Debug, Clone, Copy)]
struct Held {
    published: PaneProgress,
    pending: Option<PaneProgress>,
    published_at: Instant,
    deadline: Instant,
}

/// A terminal's report, empty while it reports nothing.
#[derive(Debug, Clone, Default)]
pub struct ProgressTracker(Option<Held>);

impl ProgressTracker {
    /// What the sidebar and the tree show.
    #[must_use]
    pub fn published(&self) -> Option<PaneProgress> {
        self.0.map(|held| held.published)
    }

    /// The newest report, a queued percent included, and when it ends.
    #[must_use]
    pub fn current(&self) -> Option<(PaneProgress, Instant)> {
        self.0
            .map(|held| (held.pending.unwrap_or(held.published), held.deadline))
    }

    /// Records `progress` at `now`. A state change publishes at once and drops a queued percent; a percent-only
    /// change publishes at most once each [`PUBLISH_INTERVAL`], the latest queued for [`Self::tick`]. Each report, an
    /// unchanged one too, moves the deadline to `lifetime` from `now`. Whether the published value changed.
    pub fn report(&mut self, progress: PaneProgress, now: Instant, lifetime: Duration) -> bool {
        let deadline = now + lifetime;
        let Some(held) = self.0.as_mut().filter(|held| held.published.state == progress.state) else {
            self.0 = Some(Held {
                published: progress,
                pending: None,
                published_at: now,
                deadline,
            });
            return true;
        };
        held.deadline = deadline;
        if progress == held.published {
            held.pending = None;
            return false;
        }
        if now.saturating_duration_since(held.published_at) < PUBLISH_INTERVAL {
            held.pending = Some(progress);
            return false;
        }
        held.publish(progress, now);
        true
    }

    /// Drops the report, published and queued. Whether there was one.
    pub fn clear(&mut self) -> bool {
        self.0.take().is_some()
    }

    /// Ends a report past its deadline, else publishes the queued percent once its interval passed. Whether the
    /// published value changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        let Some(held) = self.0.as_mut() else {
            return false;
        };
        if held.deadline <= now {
            return self.clear();
        }
        match held.pending {
            Some(pending) if held.published_at + PUBLISH_INTERVAL <= now => {
                held.publish(pending, now);
                true
            }
            _ => false,
        }
    }

    /// When [`Self::tick`] next has work; `None` with no report.
    #[must_use]
    pub fn next_wake(&self) -> Option<Instant> {
        self.0.map(|held| {
            held.pending.map_or(held.deadline, |_| {
                held.deadline.min(held.published_at + PUBLISH_INTERVAL)
            })
        })
    }
}

impl Held {
    fn publish(&mut self, progress: PaneProgress, now: Instant) {
        self.published = progress;
        self.pending = None;
        self.published_at = now;
    }
}

impl Session {
    /// The terminal whose report the row shows (upstream's `progressSlotOnTop`): a shown program overlay, the scratch,
    /// the focused pane's program overlay, then the focused pane. Under a shown page it is the scratch while that stays
    /// visible beneath the page, else the focused pane. A terminal on top that reports nothing hides the others.
    #[must_use]
    pub fn progress_surface_on_top(&self) -> ZoomSurface {
        let pane = if self.focuses_split() {
            ZoomSurface::Split
        } else {
            ZoomSurface::Primary
        };
        if self.topmost_html_overlay().is_some() {
            return if self.scratch_active && !self.full_overlay_visible() {
                ZoomSurface::Scratch
            } else {
                pane
            };
        }
        if self.program_overlay_visible() {
            return ZoomSurface::Overlay;
        }
        if self.scratch_active {
            return ZoomSurface::Scratch;
        }
        self.focused_overlay_pane().map_or(pane, ZoomSurface::of_overlay_pane)
    }

    /// The report the row shows.
    #[must_use]
    pub fn shown_progress(&self) -> Option<ShownProgress> {
        let pane = self.progress_surface_on_top();
        let progress = pane.slot(self).progress().published()?;
        Some(ShownProgress { pane, progress })
    }

    /// Each terminal's published report, panes then overlays.
    #[must_use]
    pub fn progress_reports(&self) -> Vec<ShownProgress> {
        ZoomSurface::ALL
            .into_iter()
            .filter_map(|pane| {
                let progress = pane.slot(self).progress().published()?;
                Some(ShownProgress { pane, progress })
            })
            .collect()
    }
}

impl AppStore {
    /// Records `progress` as the report of `surface` of session `id` for `lifetime`, and emits the transition it made.
    /// Whether the published value changed.
    pub(crate) fn record_progress(
        &mut self,
        id: Uuid,
        surface: ZoomSurface,
        progress: PaneProgress,
        now: Instant,
        lifetime: Duration,
    ) -> bool {
        let Some(session) = self.session_mut(id) else {
            return false;
        };
        let tracker = surface.slot_mut(session).progress_mut();
        let before = tracker.published().map(|published| published.state);
        let changed = tracker.report(progress, now, lifetime);
        if let Some(transition) = ProgressTransition::between(before, progress.state) {
            self.emit_progress(id, surface, transition, Some(progress), None);
        }
        changed
    }

    /// Drops the report of `surface` of session `id` and emits `cleared` for `reason`, before the terminal leaves its
    /// slot. Whether there was one.
    pub(crate) fn clear_progress(&mut self, id: Uuid, surface: ZoomSurface, reason: ProgressClearReason) -> bool {
        let cleared = self
            .session_mut(id)
            .is_some_and(|session| surface.slot_mut(session).progress_mut().clear());
        if cleared {
            self.emit_progress(id, surface, ProgressTransition::Cleared, None, Some(reason));
        }
        cleared
    }

    /// [`Self::clear_progress`] for the main and the split pane; the scratch runs on its own.
    pub(crate) fn clear_pane_progress(&mut self, id: Uuid, reason: ProgressClearReason) {
        self.clear_progress(id, ZoomSurface::Primary, reason);
        self.clear_progress(id, ZoomSurface::Split, reason);
    }

    /// [`Self::clear_progress`] for every terminal of session `id`.
    pub(crate) fn clear_session_progress(&mut self, id: Uuid, reason: ProgressClearReason) -> bool {
        ZoomSurface::ALL.into_iter().fold(false, |cleared, surface| {
            self.clear_progress(id, surface, reason) | cleared
        })
    }

    /// [`Self::clear_progress`] for every terminal of the window.
    pub(crate) fn clear_all_progress(&mut self, reason: ProgressClearReason) -> bool {
        let ids: Vec<Uuid> = self.sessions().map(Session::id).collect();
        ids.into_iter()
            .fold(false, |cleared, id| self.clear_session_progress(id, reason) | cleared)
    }

    /// Publishes the queued percents that are due and ends the stale reports. Whether what is shown changed.
    pub(crate) fn tick_progress(&mut self, now: Instant) -> bool {
        let mut changed = false;
        let mut expired = Vec::new();
        for session in self.sessions_mut() {
            for surface in ZoomSurface::ALL {
                let tracker = surface.slot_mut(session).progress_mut();
                let ticked = tracker.tick(now);
                changed |= ticked;
                if ticked && tracker.published().is_none() {
                    expired.push((session.id(), surface));
                }
            }
        }
        for (id, surface) in expired {
            let reason = Some(ProgressClearReason::Expired);
            self.emit_progress(id, surface, ProgressTransition::Cleared, None, reason);
        }
        changed
    }

    fn emit_progress(
        &mut self,
        id: Uuid,
        surface: ZoomSurface,
        transition: ProgressTransition,
        progress: Option<PaneProgress>,
        reason: Option<ProgressClearReason>,
    ) {
        let workspace = self.workspace_for_session(id).map(Workspace::id);
        let payload = EventPayload {
            name: self.session(id).map(Session::display_name),
            pane: Some(surface.wire_name().to_owned()),
            state: progress.map(|progress| progress.state.wire_name().to_owned()),
            transition: Some(transition.wire_name().to_owned()),
            percent: progress.and_then(|progress| progress.percent).map(i64::from),
            reason: reason.map(|reason| reason.wire_name().to_owned()),
            ..EventPayload::default()
        };
        self.emit(EventKind::Progress, workspace, Some(id), payload);
    }
}
