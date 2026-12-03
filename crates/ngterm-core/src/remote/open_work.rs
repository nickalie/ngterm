//! Open work follows the pane lead (upstream's `AppStore+OpenWork.swift`, `OfferlessHolders.swift` and the moves of
//! `AppStore+RemoteAsk.swift` and `SessionPick.swift`, #1023 and #1027): an open ask or pick goes to where its pane is
//! led now, a viewer or this machine, and a viewer that leaves hands its work to the viewer new work would go to, else
//! back here.
//!
//! A pass runs over one session after anything that can change where its work belongs: a lead report, a grant, a lost
//! viewer, a layout change ([`super::hub::HubEvent`]), and each commit, which carries the origin's own lead roles and
//! what its windows can show. Passes are coalesced per session and run after the hub's events, never inside them.
//!
//! A piece whose holder is connected has a place: the viewer newest leading its pane (the primary pane for session-wide
//! work) when it takes held work and, on a desktop origin, the pane follows a remote lead; on a desktop origin, this
//! machine when its pane leads. Otherwise it stays where it is: the presenter role never moves open work. A shown GUI
//! ask or pick moves on a desktop origin only to a viewer that lists `offer.id`, which holds what it cannot show yet.

use std::collections::{BTreeSet, HashMap, HashSet};

use uuid::Uuid;

use super::frames::{Body, PresentationAsk, PresentationAskRef, PresentationPane};
use super::hub::OFFER_ID_KIND;
use super::pick::PresentationPick;
use crate::Core;
use crate::live::lead::LeadRole;
use crate::modal::{AskOwner, Placement};
use crate::model::{AskAnchor, AskStyle, Session};

/// The passes due and the viewers that gave work up without echoing offers.
#[derive(Debug, Default)]
pub(crate) struct OpenWorkState {
    due: BTreeSet<Uuid>,
    /// By session, the ids of the pieces a viewer without `offer.id` gave up while connected, with those viewers
    /// (upstream's `OfferlessHolders`): its reply to the old copy would read as one to a new hand-over, so the piece is
    /// never handed to it again.
    offerless: HashMap<Uuid, HashMap<String, HashSet<i64>>>,
}

impl OpenWorkState {
    /// Asks for a pass over `session` (upstream's `scheduleOpenWork`).
    pub(crate) fn schedule(&mut self, session: Uuid) {
        self.due.insert(session);
    }

    fn take_due(&mut self) -> BTreeSet<Uuid> {
        std::mem::take(&mut self.due)
    }

    fn held(&self, session: Uuid, id: &str, owner: i64) -> bool {
        self.offerless
            .get(&session)
            .and_then(|pieces| pieces.get(id))
            .is_some_and(|owners| owners.contains(&owner))
    }

    fn record(&mut self, session: Uuid, id: &str, owner: i64) {
        self.offerless
            .entry(session)
            .or_default()
            .entry(id.to_owned())
            .or_default()
            .insert(owner);
    }

    /// Records that viewer `owner` refused piece `id` of `session` without echoing offers (upstream's `noteRefusal`).
    pub(crate) fn record_refusal(&mut self, session: Uuid, id: &str, owner: i64) {
        self.record(session, id, owner);
    }

    fn keep_only(&mut self, session: Uuid, live: &[&str]) {
        if let Some(pieces) = self.offerless.get_mut(&session) {
            pieces.retain(|id, _| live.contains(&id.as_str()));
            if pieces.is_empty() {
                self.offerless.remove(&session);
            }
        }
    }
}

/// Where a piece of open work belongs while its holder is connected (upstream's `WorkPlace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkPlace {
    Viewer(i64),
    Origin,
}

impl Core {
    /// Runs the passes asked for since the last call; whether any ran.
    pub(super) fn run_open_work(&mut self) -> bool {
        let due = self.remote.open_work.take_due();
        for session in &due {
            self.reconcile_open_work(*session);
        }
        !due.is_empty()
    }

    /// Moves `session`'s open ask and pick to where they belong now (upstream's `reconcileOpenWork`). A session that
    /// left its window, or has no viewer, keeps its work where it is.
    pub(crate) fn reconcile_open_work(&mut self, session: Uuid) {
        if self.remote.hub.subscriber_count(session) == 0 || self.presented_session(session).is_none() {
            return;
        }
        self.forget_given_up(session);
        self.place_session_ask(session);
        self.place_window_ask(session);
        self.place_pick(session);
        self.sync_modals();
    }

    fn forget_given_up(&mut self, session: Uuid) {
        let ask = self
            .presented_session(session)
            .and_then(Session::ask)
            .map(|pending| pending.ask.id.clone());
        let window_ask = self
            .library()
            .window_holding_session(session)
            .and_then(|window| self.modals.window_ask(window))
            .map(|ask| ask.id.clone());
        let pick = self.modals.session_picks.pick_id(session).map(str::to_owned);
        let live: Vec<&str> = [&ask, &window_ask, &pick]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        self.remote.open_work.keep_only(session, &live);
    }

    /// Where work for `pane` of `session`, or for the session as a whole, belongs now (upstream's `place`): on a desktop
    /// origin this machine when its pane leads; else the viewer newest leading the pane, when the pane follows a remote
    /// lead (always on a headless origin) and that viewer takes held work.
    fn work_place(&self, session: &Session, pane: Option<Uuid>) -> Option<WorkPlace> {
        let pane = pane.unwrap_or(session.pane_identity);
        if !self.presenter_only() {
            match self.live.leads.role(pane) {
                Some(LeadRole::Leader) => return Some(WorkPlace::Origin),
                Some(LeadRole::Follower) => {}
                _ => return None,
            }
        }
        let claimant = self.remote.hub.lead_claimant(session.id(), Some(pane))?;
        self.takes_held_work(claimant).then_some(WorkPlace::Viewer(claimant))
    }

    /// Whether viewer `owner` can be handed work already open, which reaches it in a pending batch and may carry a job
    /// token (upstream's `takesHeldWork`).
    pub(crate) fn takes_held_work(&self, owner: i64) -> bool {
        self.pending_recipient(Some(owner)).is_some()
    }

    // a desktop origin moves a shown GUI ask or pick only to a viewer that holds what it cannot show yet: an older one
    // refuses, and the refused piece can end cancelled; a headless origin's refusal returns it to pending
    fn takes_work_from_holder(&self, owner: i64) -> bool {
        self.presenter_only() || self.remote.hub.supports(OFFER_ID_KIND, owner)
    }

    /// Records that viewer `owner` gave up piece `id` of `session` while connected, when it echoes no offers (upstream's
    /// `noteGivenUp`).
    pub(crate) fn note_given_up(&mut self, session: Uuid, id: &str, owner: i64) {
        let hub = &self.remote.hub;
        if hub.is_connected(owner) && !hub.supports(OFFER_ID_KIND, owner) {
            self.remote.open_work.record(session, id, owner);
        }
    }

    /// Whether piece `id` of `session` can go to viewer `owner`: not one without offers that already gave it up
    /// (upstream's `mayHandOver`).
    pub(crate) fn may_hand_over(&self, session: Uuid, id: &str, owner: i64) -> bool {
        !self.remote.open_work.held(session, id, owner)
    }

    // MARK: asks

    fn place_session_ask(&mut self, session: Uuid) {
        let Some(found) = self.presented_session(session) else {
            return;
        };
        let Some(pending) = found.ask().filter(|pending| pending.replica.is_none()) else {
            return;
        };
        let (pane, owner, gui) = (
            pending.pane_identity,
            pending.remote_owner,
            pending.ask.style == AskStyle::Gui,
        );
        let place = self.work_place(found, pane);
        let Some(owner) = owner else {
            // a headless origin offers what it holds through its own pending offer
            if !self.presenter_only()
                && let Some(WorkPlace::Viewer(next)) = place
            {
                self.offer_ask_to(session, next);
            }
            return;
        };
        if !self.remote.hub.is_connected(owner) {
            // the loss itself placed it ([`Core::place_lost_ask`])
            return;
        }
        match place {
            Some(WorkPlace::Viewer(next)) if next != owner && (!gui || self.takes_work_from_holder(next)) => {
                self.move_remote_ask(session, next);
            }
            Some(WorkPlace::Origin) if gui => {
                self.move_gui_ask_home(session);
            }
            Some(WorkPlace::Origin) => {
                self.take_terminal_ask_home(session);
            }
            _ => {}
        }
    }

    /// Hands `session`'s ask, drawn or held here, to viewer `owner` under a fresh offer (upstream's `offerAsk`); false
    /// when there is none, or that viewer cannot show it and the ask stays where it is.
    pub(crate) fn offer_ask_to(&mut self, session: Uuid, owner: i64) -> bool {
        let Some(pending) = self
            .presented_session(session)
            .and_then(Session::ask)
            .filter(|pending| pending.remote_owner.is_none() && pending.replica.is_none())
        else {
            return false;
        };
        let (ask, pane) = (pending.ask.clone(), pending.pane_identity);
        if !self.takes_held_work(owner) || !self.may_hand_over(session, &ask.id, owner) {
            return false;
        }
        let mut request = PresentationAsk::new(&ask, pane.map(PresentationPane::Identity), owner);
        if !super::handoff::presenter_can_show(&self.remote.hub, &request, owner) {
            return false;
        }
        request.offer = self.remote.hub.new_offer(owner);
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.hand_session_ask_over(session, owner, request.offer);
        }
        self.remote.hub.send_to_owner(Body::AskRequest(request), owner);
        true
    }

    /// Hands `session`'s ask from the viewer presenting it to viewer `owner`, then takes the old copy down (upstream's
    /// `moveRemoteAsk`); false when that viewer cannot show it, and the ask stays with its presenter.
    pub(crate) fn move_remote_ask(&mut self, session: Uuid, owner: i64) -> bool {
        let Some(pending) = self.presented_session(session).and_then(Session::ask) else {
            return false;
        };
        let (ask, pane, previous_offer) = (pending.ask.clone(), pending.pane_identity, pending.offer);
        let Some(previous) = pending.remote_owner.filter(|previous| *previous != owner) else {
            return false;
        };
        if !self.takes_held_work(owner) || !self.may_hand_over(session, &ask.id, owner) {
            return false;
        }
        let mut request = PresentationAsk::new(&ask, pane.map(PresentationPane::Identity), owner);
        if !super::handoff::presenter_can_show(&self.remote.hub, &request, owner) {
            return false;
        }
        request.offer = self.remote.hub.new_offer(owner);
        // the new owner is recorded before either send, so a viewer a stalled send drops finds nothing it owns
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.hand_session_ask_over(session, owner, request.offer);
        }
        self.note_given_up(session, &ask.id, previous);
        self.remote.hub.send_to_owner(Body::AskRequest(request), owner);
        let dismiss = Body::AskDismiss(PresentationAskRef {
            id: ask.id,
            owner: previous,
            offer: previous_offer,
        });
        self.remote.hub.send_to_owner(dismiss, previous);
        true
    }

    /// Draws `session`'s terminal ask here again, and the viewer presenting it takes its copy down (upstream's
    /// `takeTerminalAskHome`).
    fn take_terminal_ask_home(&mut self, session: Uuid) {
        let Some(pending) = self.presented_session(session).and_then(Session::ask) else {
            return;
        };
        let (id, offer) = (pending.ask.id.clone(), pending.offer);
        let Some(owner) = pending.remote_owner else {
            return;
        };
        self.note_given_up(session, &id, owner);
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.take_session_ask_back(session, owner);
        }
        let dismiss = Body::AskDismiss(PresentationAskRef { id, owner, offer });
        self.remote.hub.send_to_owner(dismiss, owner);
    }

    /// Moves `session`'s GUI ask from the viewer presenting it into its window's modal slot here, when it can be seen
    /// there now and the slot is free (upstream's `bringAskHome` and `moveGuiAskHome`); it stays with the viewer
    /// otherwise, and the next pass tries again.
    fn move_gui_ask_home(&mut self, session: Uuid) {
        let Some(window) = self.library().window_holding_session(session) else {
            return;
        };
        let Some(found) = self.presented_session(session) else {
            return;
        };
        let Some(pending) = found.ask() else {
            return;
        };
        let Some(owner) = pending.remote_owner else {
            return;
        };
        let (id, offer) = (pending.ask.id.clone(), pending.offer);
        let local = pending.ask.anchored(Some(AskAnchor {
            session,
            pane: found.ask_target_pane(),
            pane_identity: pending.pane_identity,
        }));
        if !self.gui_ask_fits(found, window) || self.modals.open_window_ask(window, local).is_err() {
            return;
        }
        self.note_given_up(session, &id, owner);
        if let Some(store) = self.library_mut().store_mut(window) {
            store.release_session_ask(session);
        }
        self.modals.reassign_ask(&id, AskOwner::Window(window));
        let dismiss = Body::AskDismiss(PresentationAskRef { id, owner, offer });
        self.remote.hub.send_to_owner(dismiss, owner);
    }

    /// Hands the ask of lost viewer `owner` to the viewer new work for its pane goes to (upstream's `placeSessionAsk` for
    /// a lost owner); false when there is none that can show it, and the caller takes it back here.
    pub(crate) fn place_lost_ask(&mut self, session: Uuid, owner: i64) -> bool {
        let Some(found) = self.presented_session(session) else {
            return false;
        };
        let Some(pending) = found.ask().filter(|pending| pending.remote_owner == Some(owner)) else {
            return false;
        };
        let Some(next) = self.pending_recipient(self.remote_recipient(found, pending.pane_identity)) else {
            return false;
        };
        // the lost viewer's stream is gone, so nothing tells it to take a copy down
        self.move_remote_ask(session, next)
    }

    /// A GUI ask the session's window shows here, anchored to the session, follows the lead once the session's own ask
    /// slot is free (upstream's `placeWindowAsk` and `handGuiAskToViewer`).
    fn place_window_ask(&mut self, session: Uuid) {
        if self.presenter_only() {
            return;
        }
        let Some(window) = self.library().window_holding_session(session) else {
            return;
        };
        let Some(found) = self.presented_session(session).filter(|found| found.ask().is_none()) else {
            return;
        };
        let Some(shown) = self.modals.window_ask(window) else {
            return;
        };
        let Some(anchor) = shown.anchor.clone().filter(|anchor| anchor.session == session) else {
            return;
        };
        let Some(WorkPlace::Viewer(next)) = self.work_place(found, anchor.pane_identity) else {
            return;
        };
        if !self.takes_work_from_holder(next)
            || !self.takes_held_work(next)
            || self.modals.expired(&shown.id)
            || !self.may_hand_over(session, &shown.id, next)
        {
            return;
        }
        let ask = shown.anchored(None);
        let mut request = PresentationAsk::new(&ask, anchor.pane_identity.map(PresentationPane::Identity), next);
        if !super::handoff::presenter_can_show(&self.remote.hub, &request, next) {
            return;
        }
        request.offer = self.remote.hub.new_offer(next);
        if self.modals.take_window_ask(window).is_none() {
            return;
        }
        let opened = self.library_mut().store_mut(window).is_some_and(|store| {
            let opened = store.open_session_ask_owned(session, ask.clone(), anchor.pane_identity, Some(next));
            if opened {
                store.hand_session_ask_over(session, next, request.offer);
            }
            opened
        });
        if !opened {
            return;
        }
        self.modals.reassign_ask(&ask.id, AskOwner::Session { session, window });
        self.remote.hub.send_to_owner(Body::AskRequest(request), next);
    }

    // MARK: picks

    fn place_pick(&mut self, session: Uuid) {
        let Some(placement) = self.modals.session_picks.placement(session) else {
            return;
        };
        let Some(found) = self.presented_session(session) else {
            return;
        };
        let place = self.work_place(found, None);
        match placement {
            Placement::Presenter { owner } if self.remote.hub.is_connected(owner) => match place {
                Some(WorkPlace::Viewer(next)) if next != owner && self.takes_work_from_holder(next) => {
                    self.move_pick(session, next);
                }
                Some(WorkPlace::Origin) => {
                    let Some(window) = self.library().window_holding_session(session) else {
                        return;
                    };
                    if let Some((id, _)) = self.modals.move_session_pick_home(session, owner, window) {
                        self.note_given_up(session, &id, owner);
                    }
                }
                _ => {}
            },
            Placement::Local(_) => {
                if let Some(WorkPlace::Viewer(next)) = place
                    && self.takes_work_from_holder(next)
                {
                    self.move_pick(session, next);
                }
            }
            Placement::Presenter { .. } | Placement::Unpresented => {}
        }
    }

    /// Hands `session`'s pick, drawn in its window here or by another viewer, to viewer `owner` (upstream's
    /// `movePick`); false when that viewer cannot show it, and the pick stays where it is.
    pub(crate) fn move_pick(&mut self, session: Uuid, owner: i64) -> bool {
        if !self.remote.hub.supports("pick.request", owner) || !self.takes_held_work(owner) {
            return false;
        }
        let Some((pick, follow)) = self
            .modals
            .session_picks
            .pick_to_move(session, owner)
            .map(|(pick, follow)| (pick.clone(), follow))
        else {
            return false;
        };
        if !self.may_hand_over(session, &pick.id, owner) {
            return false;
        }
        let mut request = PresentationPick::new(&pick, owner, follow);
        if !request.fits_frame() {
            return false;
        }
        request.offer = self.remote.hub.new_offer(owner);
        let Some(left) = self.modals.reassign_session_pick(session, owner, request.offer) else {
            return false;
        };
        if let Placement::Presenter { owner: previous } = left {
            self.note_given_up(session, &pick.id, previous);
        }
        self.flush_session_picks();
        self.remote.hub.send_to_owner(Body::PickRequest(request), owner);
        true
    }

    /// Hands the pick of lost viewer `owner` to the viewer new session-wide work goes to; false when there is none that
    /// can show it, and the caller takes it back here.
    pub(crate) fn place_lost_pick(&mut self, session: Uuid, owner: i64) -> bool {
        if self.modals.session_picks.placement(session) != Some(Placement::Presenter { owner }) {
            return false;
        }
        let Some(next) = self
            .presented_session(session)
            .and_then(|found| self.pending_recipient(self.remote_recipient(found, None)))
        else {
            return false;
        };
        self.move_pick(session, next)
    }
}
