//! Each terminal's OSC 9;4 progress report (upstream's `PaneProgress.swift`, `ProgressBook.swift` and
//! `AppStore+Progress.swift`): the published value the sidebar and the tree read, the percent queued behind it, and the
//! deadline that ends a report no newer one renews.
//!
//! Upstream keys one store-wide book by the terminal's token. Here every [`SurfaceSlot`] holds its own terminal's
//! report, so a swap or a promotion moves it with the terminal, and a teardown or a replacement drops it. The clock is
//! the caller's, so the intervals are testable without real time.

use std::time::{Duration, Instant};

use super::overlay::OverlayPane;
use super::session::Session;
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
}

/// One terminal's report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneProgress {
    pub state: ProgressState,
    /// 0–100; `None` for an indeterminate report, and for an error or a pause that carried no number.
    pub percent: Option<u8>,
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

    /// Records `progress` at `now`. A state change publishes at once and drops a queued percent; a percent-only
    /// change publishes at most once each [`PUBLISH_INTERVAL`], the latest queued for [`Self::tick`]. Each report, an
    /// unchanged one too, moves the deadline. Whether the published value changed.
    pub fn report(&mut self, progress: PaneProgress, now: Instant) -> bool {
        let deadline = now + LIFETIME;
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

    /// Runs `change` on every terminal's report; whether one of them answered true.
    pub(crate) fn change_progress(&mut self, mut change: impl FnMut(&mut ProgressTracker) -> bool) -> bool {
        let mut changed = false;
        for slot in [
            &mut self.surface,
            &mut self.split_surface,
            &mut self.scratch_surface,
            &mut self.overlay.surface,
            &mut self.pane_overlays.slot_mut(OverlayPane::Left).surface,
        ] {
            changed |= change(slot.progress_mut());
        }
        changed | change(self.pane_overlays.slot_mut(OverlayPane::Right).surface.progress_mut())
    }
}
