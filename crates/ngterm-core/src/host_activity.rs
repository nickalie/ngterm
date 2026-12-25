//! Whether this machine is in use, and which panes it shows (upstream's `MacActivity.swift`). A viewer reports both to
//! the origins of its attached rows.

use std::rc::Rc;
use std::time::Duration;

use ngterm_host::{ActivitySource, HostActivity};
use uuid::Uuid;

use crate::Core;
use crate::model::{OverlayPane, Session};
use crate::zoom::ZoomSurface;

/// The minutes without input that a user can choose as the point from which this machine counts as not in use.
pub const IDLE_CHOICES: [i64; 4] = [2, 5, 10, 30];

/// Whether a machine with `activity` is in use (upstream's `inUse(idleMinutes:)`). With no `idle_minutes`, only a dark
/// display or a lock says it is not.
#[must_use]
pub fn in_use(activity: HostActivity, idle_minutes: Option<u64>) -> bool {
    if activity.display_asleep || activity.locked {
        return false;
    }
    match (activity.idle, idle_minutes) {
        (Some(idle), Some(minutes)) => idle < Duration::from_secs(minutes * 60),
        _ => true,
    }
}

impl Core {
    /// Installs how the use of this machine is read. A headless instance installs none.
    pub fn set_activity_source(&mut self, source: Rc<dyn ActivitySource>) {
        self.activity = Some(source);
    }

    /// Whether this machine is in use, by the inactivity time of the settings; `None` for a headless instance.
    #[must_use]
    pub fn machine_in_use(&self) -> Option<bool> {
        let activity = self.activity.as_ref()?.read();
        Some(in_use(activity, self.settings().effective_idle_minutes()))
    }

    /// Whether a window shows pane `pane` of `session` with no lead cover over it (upstream's `paneShown`).
    pub(crate) fn pane_shown(&self, session: &Session, pane: Uuid) -> bool {
        let surface = match session.pane_role_for_identity(pane) {
            Some(OverlayPane::Left) => ZoomSurface::Primary,
            Some(OverlayPane::Right) => ZoomSurface::Split,
            None => return false,
        };
        let id = session.id();
        let Some(window) = self.library().window_holding_session(id) else {
            return false;
        };
        let on_screen = self
            .window_state(window)
            .is_some_and(|state| state.minimized != Some(true));
        if !on_screen || self.live.leads.covered(pane) {
            return false;
        }
        if let Some(target) = self.zoom_target(window) {
            return target.session == id && target.surface == surface;
        }
        if let Some(dashboard) = self.dashboard(window) {
            return dashboard
                .members()
                .iter()
                .any(|member| member.session == id && member.surface == surface);
        }
        let selected = self
            .library()
            .store(window)
            .is_some_and(|store| store.selected_session_id() == Some(id));
        selected && surface.is_visible(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle(seconds: u64) -> HostActivity {
        HostActivity {
            idle: Some(Duration::from_secs(seconds)),
            ..HostActivity::default()
        }
    }

    #[test]
    fn a_dark_or_locked_machine_is_not_in_use() {
        let asleep = HostActivity {
            display_asleep: true,
            ..idle(0)
        };
        let locked = HostActivity {
            locked: true,
            ..idle(0)
        };
        for minutes in [None, Some(5)] {
            assert!(!in_use(asleep, minutes));
            assert!(!in_use(locked, minutes));
        }
    }

    #[test]
    fn the_inactivity_time_counts_only_when_it_is_set_and_known() {
        assert!(in_use(idle(10_000), None));
        assert!(
            in_use(HostActivity::default(), Some(2)),
            "a platform that does not tell"
        );
        assert!(in_use(idle(119), Some(2)));
        assert!(!in_use(idle(120), Some(2)));
    }
}
