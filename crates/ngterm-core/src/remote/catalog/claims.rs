//! The leads a remote window onto a desktop origin owes its user (upstream's lead claims in
//! `RemoteCatalogMirror.swift`): a window attaches again on every reconnect, so its panes never claim on their own,
//! but the rows of a window the user just opened, and the rows this machine created, reopened or brought back by undo,
//! take the lead, as does a split this machine added. A claim waits for what the catalog has not brought yet: a row
//! not listed, a split still starting, a pane its origin does not run yet. A new stream forgets every waiting claim.
//! `ngterm-headless`'s rows claim only what an operation from here asked it to hold the program of (a session or
//! companion with a command, a scratch shown with one): the server's own terminal leads a pane it creates, and only
//! another leader releases the hold. Its other rows never claim: their sessions run on no screen.

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use crate::catalog::frames::{CatalogPane, CatalogSession};
use crate::model::catalog_pane_attachable;

/// One remote window's lead claims.
#[derive(Debug, Default)]
pub(crate) struct LeadClaims {
    /// The user just opened the window: the rows of its first snapshot take the lead.
    open: bool,
    /// The reconcile of that first snapshot is running.
    claiming_all: bool,
    /// Rows this machine acted on whose reply came before the catalog brought them.
    rows: HashSet<Uuid>,
    /// Rows whose split this machine added, until the catalog lists that split running.
    splits: HashSet<Uuid>,
    /// The panes of rows this machine claimed that could not attach yet, by row, until each can.
    panes: HashMap<Uuid, HashSet<Uuid>>,
    /// Rows whose scratch an operation from here asked a headless server to hold the program of: its first attach
    /// claims. A new stream keeps them, as the server still holds the program.
    held_scratches: HashSet<Uuid>,
}

impl LeadClaims {
    pub(crate) fn new(open: bool) -> Self {
        Self {
            open,
            ..Self::default()
        }
    }

    /// A new stream: claims still waiting for their rows are dropped.
    pub(crate) fn subscribing(&mut self) {
        self.rows.clear();
        self.splits.clear();
        self.panes.clear();
    }

    /// A snapshot arrived: its reconcile claims every row when the user just opened the window.
    pub(crate) fn snapshot(&mut self, desktop: bool) {
        self.claiming_all = self.open && desktop;
        self.open = false;
    }

    /// The reconcile ended.
    pub(crate) fn reconciled(&mut self, listed: &HashSet<Uuid>) {
        self.claiming_all = false;
        self.panes.retain(|row, _| listed.contains(row));
    }

    /// Whether a row the reconcile creates takes the lead, and whether it was owed, so its unstarted panes wait for
    /// their claim: only a row this machine acted on does; one present at open leaves a stopped pane to its origin.
    /// On a headless server, only a held operation's row was made to wait ([`LeadClaims::wait_for_row`]).
    pub(crate) fn inserting(&mut self, row: Uuid, desktop: bool) -> (bool, bool) {
        let owed = self.rows.remove(&row);
        (owed || (desktop && self.claiming_all), owed)
    }

    /// Row `row`'s scratch is held on the server for this machine's attach, which claims.
    pub(crate) fn hold_scratch(&mut self, row: Uuid) {
        self.held_scratches.insert(row);
    }

    /// Row `row`'s scratch is no longer owed a claim: its attach claimed, or the server refused the operation.
    pub(crate) fn scratch_claimed(&mut self, row: Uuid) {
        self.held_scratches.remove(&row);
    }

    /// The rows whose scratch attach claims.
    pub(crate) fn held_scratches(&self) -> &HashSet<Uuid> {
        &self.held_scratches
    }

    /// Row `row` this machine acted on is not shown yet: it claims once the catalog brings it.
    pub(crate) fn wait_for_row(&mut self, row: Uuid) {
        self.rows.insert(row);
    }

    /// The panes of `entry` that cannot attach yet wait for their claim.
    pub(crate) fn await_unattached(&mut self, entry: &CatalogSession) {
        let waiting: HashSet<Uuid> = entry
            .panes
            .iter()
            .filter(|pane| !catalog_pane_attachable(pane, &entry.fields))
            .map(|pane| pane.identity)
            .collect();
        if !waiting.is_empty() {
            self.panes.entry(entry.id()).or_default().extend(waiting);
        }
    }

    /// The waiting panes of `entry` that can attach now, no longer waiting.
    pub(crate) fn ready_panes(&mut self, entry: &CatalogSession) -> Vec<CatalogPane> {
        let Some(waiting) = self.panes.get_mut(&entry.id()) else {
            return Vec::new();
        };
        let listed: Vec<&CatalogPane> = entry
            .panes
            .iter()
            .filter(|pane| waiting.contains(&pane.identity))
            .collect();
        let ready: Vec<CatalogPane> = listed
            .iter()
            .filter(|pane| catalog_pane_attachable(pane, &entry.fields))
            .map(|pane| (*pane).clone())
            .collect();
        *waiting = listed
            .iter()
            .filter(|pane| !catalog_pane_attachable(pane, &entry.fields))
            .map(|pane| pane.identity)
            .collect();
        if waiting.is_empty() {
            self.panes.remove(&entry.id());
        }
        ready
    }

    /// Row `row`'s split this machine added takes the lead once listed running.
    pub(crate) fn wait_for_split(&mut self, row: Uuid) {
        self.splits.insert(row);
    }

    pub(crate) fn split_owed(&self, row: Uuid) -> bool {
        self.splits.contains(&row)
    }

    pub(crate) fn split_claimed(&mut self, row: Uuid) {
        self.splits.remove(&row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture::{pane, session_with};
    use crate::catalog::frames::Lifecycle;

    #[test]
    fn only_the_first_snapshot_of_a_window_the_user_opened_claims_every_row() {
        let mut claims = LeadClaims::new(true);
        claims.snapshot(true);
        assert_eq!(claims.inserting(Uuid::new_v4(), true), (true, false));
        claims.reconciled(&HashSet::new());
        claims.snapshot(true);
        assert_eq!(claims.inserting(Uuid::new_v4(), true), (false, false));
    }

    #[test]
    fn a_headless_origins_rows_claim_only_what_a_held_operation_made_wait() {
        let mut claims = LeadClaims::new(true);
        claims.snapshot(false);
        assert_eq!(claims.inserting(Uuid::new_v4(), false), (false, false));
        let held = Uuid::new_v4();
        claims.wait_for_row(held);
        assert_eq!(claims.inserting(held, false), (true, true));
    }

    #[test]
    fn a_held_scratch_is_owed_until_claimed_and_outlives_a_new_stream() {
        let mut claims = LeadClaims::new(false);
        let row = Uuid::new_v4();
        claims.hold_scratch(row);
        claims.subscribing();
        assert!(claims.held_scratches().contains(&row));
        claims.scratch_claimed(row);
        assert!(claims.held_scratches().is_empty());
    }

    #[test]
    fn an_owed_row_claims_once_and_a_new_stream_drops_it() {
        let mut claims = LeadClaims::new(false);
        let (row, dropped) = (Uuid::new_v4(), Uuid::new_v4());
        claims.wait_for_row(row);
        claims.wait_for_row(dropped);
        assert_eq!(claims.inserting(row, true), (true, true));
        assert_eq!(claims.inserting(row, true), (false, false));
        claims.subscribing();
        assert_eq!(claims.inserting(dropped, true), (false, false));
    }

    #[test]
    fn a_pane_still_starting_waits_until_it_can_attach() {
        let mut claims = LeadClaims::new(false);
        let (running, starting) = (pane(), pane());
        let mut held = starting.clone();
        held.held = Some(true);
        let mut entry = session_with(Uuid::new_v4(), "a", vec![running.clone(), held]);
        claims.await_unattached(&entry);
        assert!(claims.ready_panes(&entry).is_empty());
        entry.panes[1] = starting.clone();
        assert_eq!(claims.ready_panes(&entry), vec![starting]);
        assert!(claims.ready_panes(&entry).is_empty());
    }

    #[test]
    fn a_row_that_is_not_live_waits_and_a_row_no_longer_listed_is_forgotten() {
        let mut claims = LeadClaims::new(false);
        let mut entry = session_with(Uuid::new_v4(), "a", vec![pane()]);
        entry.fields.lifecycle = Lifecycle::Ended;
        claims.await_unattached(&entry);
        claims.reconciled(&HashSet::new());
        entry.fields.lifecycle = Lifecycle::Live;
        assert!(claims.ready_panes(&entry).is_empty());
    }
}
