//! A session link another app opened (upstream's `AppDelegate.queueSessionLink` and `drainPendingSessionLink`):
//! `ngterm://session/<id>` from a launch's arguments, a forward from another launch or, on macOS, the system's URL
//! open. One link is pending at a time, the newest winning; it is retried every [`RETRY`] until its row and window are
//! there, for at most [`PATIENCE`] after it arrived. A link that came with this process's own launch (a cold one) waits
//! until every open window is shown, so the restored windows' first raises come before its own; a link that replaces a
//! waiting cold one keeps that wait. Once selected, the link's activation raises the window as a forwarded launch's
//! does.

use std::time::{Duration, Instant};

use ngterm_core::app_actions::SessionLinkOpen;
use ngterm_core::link_policy;
use ngterm_core::remote::peer::RemotePeer;
use uuid::Uuid;

use super::{AppState, Poster, post};
use crate::instance::Activation;

/// How often a pending link is tried again.
pub const RETRY: Duration = Duration::from_millis(100);
/// How long a link is kept after it arrived.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// The pending link and its retry.
#[derive(Debug, Default)]
pub(super) struct SessionLinks {
    pending: Option<Pending>,
    retry_armed: bool,
}

#[derive(Debug)]
struct Pending {
    id: Uuid,
    activation: Activation,
    deadline: Instant,
    /// It came with this process's launch, or replaced one that did: the restored windows are still opening.
    cold: bool,
}

impl AppState {
    /// Another app opened `raw`: a session link becomes the pending link, replacing an earlier one; anything else
    /// only raises the frontmost window, as a plain forward does. `cold` when it came with this process's launch.
    pub fn session_link_opened(&mut self, raw: &str, activation: Activation, cold: bool, now: Instant) {
        if self.is_quitting() {
            return;
        }
        let Some(id) = link_policy::session_link(raw, RemotePeer::Ngterm) else {
            tracing::info!("session link: not a session link; the window is raised");
            self.activation_requested(activation);
            return;
        };
        let cold = cold || self.session_links.pending.as_ref().is_some_and(|pending| pending.cold);
        tracing::info!(%id, cold, "session link: opened from another app");
        self.session_links.pending = Some(Pending {
            id,
            activation,
            deadline: now + PATIENCE,
            cold,
        });
    }

    /// Tries the pending link once the windows are in line with the model; `shown` tells whether a window is on
    /// screen. Whether it selected a row, which the caller settles.
    pub fn drain_session_link(&mut self, shown: &dyn Fn(Uuid) -> bool, now: Instant) -> bool {
        let Some(pending) = &self.session_links.pending else {
            return false;
        };
        if now >= pending.deadline || self.is_quitting() {
            tracing::info!(id = %pending.id, "session link: dropped, no row took it in time");
            self.session_links.pending = None;
            return false;
        }
        let restoring = pending.cold && !self.core.library().open_ids().into_iter().all(shown);
        if !restoring {
            match self.core.open_session_link(pending.id, shown) {
                SessionLinkOpen::Selected => {
                    let pending = self.session_links.pending.take().map(|pending| pending.activation);
                    self.activation_requested(pending.unwrap_or_default());
                    return true;
                }
                SessionLinkOpen::Refused => {
                    tracing::info!(id = %pending.id, "session link: refused");
                    self.session_links.pending = None;
                    return false;
                }
                SessionLinkOpen::Waiting => {}
            }
        }
        self.arm_session_link_retry();
        false
    }

    /// Whether a link is pending.
    #[must_use]
    pub fn session_link_pending(&self) -> bool {
        self.session_links.pending.is_some()
    }

    fn arm_session_link_retry(&mut self) {
        if self.session_links.retry_armed {
            return;
        }
        let Some(main_loop) = self.poster().upgrade() else {
            return;
        };
        let task = Box::new(|state: &mut Self| state.session_links.retry_armed = false);
        self.session_links.retry_armed = main_loop.post_after(RETRY, task).is_ok();
    }
}

/// The system opened `urls` with this app (macOS `application:openURLs:`): the batch's last session link is selected;
/// other URLs are not ngterm's. `cold` when the launch has not started the app yet.
pub fn open_urls(poster: &Poster, urls: Vec<String>, cold: bool) {
    if let Some(link) = crate::instance::launch_link(urls.into_iter().map(Into::into)) {
        post(poster, move |state: &mut AppState| {
            state.session_link_opened(&link, Activation::default(), cold, Instant::now());
        });
    }
}

#[cfg(test)]
#[path = "session_link_open_tests.rs"]
mod tests;
