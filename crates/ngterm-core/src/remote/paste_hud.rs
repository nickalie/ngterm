//! The panel a paste's copy shows over its pane's row (upstream's `ControlServer+PasteTransfer.swift` `pasteHud`, a
//! `RemoteAttachHud` headed Paste): "copying to HOST" while files go to the origin, closed once they are there, and a
//! timed error panel, else a banner, when a paste inserted nothing. Each copy owns only the panel it opened, and opens
//! none over another HUD but a paste's error panel, as upstream's `RemoteAttachHud.open` does.

use std::collections::HashMap;

use uuid::Uuid;

use super::attach::{ActionPanel, ERROR_SECONDS, PROGRESS_SECONDS};
use crate::dispatch::Core;
use crate::paste_transfer::PasteNotice;

/// What heads the panel and the banner.
const ACTION: &str = "Paste";

/// The panels that pastes opened.
#[derive(Debug, Default)]
pub(crate) struct PasteHuds {
    /// Each running copy's progress panel: its session and the panel's slot generation.
    copies: HashMap<u64, (Uuid, u64)>,
    /// The error panel each session shows for a paste, by its slot generation; a new paste may cover it.
    failed: HashMap<Uuid, u64>,
}

impl Core {
    /// Shows `notice` of the paste `copy` into a pane of `session`; whether the model changed. `copy` tells two
    /// pastes in one session apart, so that one paste's end never closes the other's panel.
    pub fn paste_notice(&mut self, session: Uuid, copy: u64, notice: &PasteNotice) -> bool {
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
                self.forget_closed_paste_huds();
                if !self.paste_may_open(session, None) {
                    return true;
                }
                let text = format!("copying to {host}");
                if let Some(owned) = self.open_action_hud(&panel, &text, PROGRESS_SECONDS, true) {
                    self.remote.paste_huds.copies.insert(copy, (session, owned));
                    self.remote.paste_huds.failed.remove(&session);
                }
            }
            PasteNotice::Done => {
                if let Some((session, owned)) = self.remote.paste_huds.copies.remove(&copy) {
                    self.close_owned_hud(session, owned);
                }
            }
            PasteNotice::Failed(reason) => self.paste_failed(&panel, copy, reason),
        }
        true
    }

    /// The paste `copy` inserted nothing: an error panel in place of its own or over none, else a banner.
    fn paste_failed(&mut self, panel: &ActionPanel<'_>, copy: u64, reason: &str) {
        tracing::info!(reason, "paste failed");
        let session = panel.session;
        let owned = self.remote.paste_huds.copies.remove(&copy).map(|(_, owned)| owned);
        if self.paste_may_open(session, owned)
            && let Some(shown) = self.open_action_hud(panel, reason, ERROR_SECONDS, false)
        {
            self.remote.paste_huds.failed.insert(session, shown);
            return;
        }
        if let Some(owned) = owned {
            self.close_owned_hud(session, owned);
        }
        self.action_failed(ACTION, panel.window, None, reason);
    }

    /// Whether a paste that owns the panel `owned` may open one over `session`: it shows no HUD, its own, or a
    /// paste's error panel.
    fn paste_may_open(&self, session: Uuid, owned: Option<u64>) -> bool {
        let Some(showing) = self.live_hud(session) else {
            return true;
        };
        owned == Some(showing) || self.remote.paste_huds.failed.get(&session) == Some(&showing)
    }

    /// Drops the panels no longer shown, so a copy whose terminal went away keeps no entry.
    fn forget_closed_paste_huds(&mut self) {
        let mut copies = std::mem::take(&mut self.remote.paste_huds.copies);
        copies.retain(|_, (session, owned)| self.live_hud(*session) == Some(*owned));
        self.remote.paste_huds.copies = copies;
        let mut failed = std::mem::take(&mut self.remote.paste_huds.failed);
        failed.retain(|session, shown| self.live_hud(*session) == Some(*shown));
        self.remote.paste_huds.failed = failed;
    }
}
