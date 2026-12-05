//! The leads a save keeps and a restore offers back (upstream's `ZmxLeadBook.savedLead` and `arm`, #1082): each save
//! writes the lead a pane held, and a pane's first attach after a launch or a reopened window names it, so the session
//! server gives it back from a leader that only filled the vacancy this machine left and was not used since.

use std::collections::HashMap;

use uuid::Uuid;

use crate::Core;

impl Core {
    /// Hands the window library the lead every known pane keeps, for the next saves to write: a pane waiting to
    /// reconnect, whose state its stop dropped, keeps the lead its reconnect takes back.
    pub(crate) fn refresh_saved_leads(&mut self) {
        let reconnects = &self.remote.viewer.reconnects;
        let leads: HashMap<Uuid, String> = self
            .live
            .leads
            .panes()
            .chain(reconnects.panes())
            .filter_map(|pane| {
                let parked = reconnects.entry(pane).and_then(|entry| entry.reclaim.as_deref());
                Some((pane, self.live.leads.saved_lead(pane, parked)?))
            })
            .collect();
        self.library.set_saved_leads(leads);
    }

    /// Arms the leads the windows just restored saved, for each pane's first attach.
    pub(crate) fn arm_restored_leads(&mut self) {
        let leads = self.library.take_restored_leads();
        self.live.leads.arm(leads);
    }

    /// Ends the waits to reconnect of the sessions no open window holds any more: one removed for good, or a closed
    /// remote window's. A reopen or an undo on the origin reuses the pane ids, and a wait left behind would retry over
    /// the new attach with a stale lead, and save that lead. An undoable close keeps its wait until it is final.
    pub(crate) fn end_released_waits(&mut self) {
        let library = &self.library;
        self.remote
            .viewer
            .reconnects
            .cancel_sessions(|session| library.held_session(session).is_none());
    }
}
