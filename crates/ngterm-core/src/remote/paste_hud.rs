//! The panel a paste's copy shows over its pane's row (upstream's `ControlServer+PasteTransfer.swift` `pasteHud`, a
//! `RemoteAttachHud` headed Paste): "copying to HOST" while files go to the origin, closed once they are there, and a
//! timed error panel, else a banner, when a paste inserted nothing.

use uuid::Uuid;

use super::attach::{ActionPanel, ERROR_SECONDS};
use crate::dispatch::Core;
use crate::paste_transfer::PasteNotice;

/// What heads the panel and the banner.
const ACTION: &str = "Paste";
/// How long the copy's panel may stay up: past the longest copy's deadline, and closed when the copy ends.
const COPY_SECONDS: f64 = 3600.0;

impl Core {
    /// Shows `notice` of a paste into a pane of `session`; whether the model changed.
    pub fn paste_notice(&mut self, session: Uuid, notice: &PasteNotice) -> bool {
        let Some(window) = self.library().window_id_for_session(session) else {
            return false;
        };
        let panel = ActionPanel {
            action: ACTION,
            window,
            session,
        };
        match notice {
            PasteNotice::Copying { host } => {
                let text = format!("copying to {host}");
                match self.open_action_hud(&panel, &text, COPY_SECONDS, true) {
                    Some(owned) => self.remote.paste_huds.insert(session, owned),
                    None => self.remote.paste_huds.remove(&session),
                };
            }
            PasteNotice::Done => {
                if let Some(owned) = self.remote.paste_huds.remove(&session) {
                    self.close_owned_hud(session, owned);
                }
            }
            PasteNotice::Failed(reason) => {
                tracing::info!(reason, "paste failed");
                self.remote.paste_huds.remove(&session);
                if self.open_action_hud(&panel, reason, ERROR_SECONDS, false).is_none() {
                    self.action_failed(ACTION, window, None, reason);
                }
            }
        }
        true
    }
}
