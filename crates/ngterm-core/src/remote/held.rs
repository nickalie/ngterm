//! What a session holds for a viewer (upstream's `AppStore+Interactions.swift` and agterm-server's `offerPending`): its
//! ask, pick, pages and overlay jobs, read back as the session node's `interactions`, and on a headless origin handed
//! to the viewer each one routes to once that viewer can show it.
//!
//! A headless origin has no screen, so what opens while no viewer takes it waits there, unpresented. On a grant, a lead
//! report and after a viewer left, each piece goes to the viewer it routes to ([`Core::remote_recipient`]) when that
//! viewer lists [`super::hub::HELD_KINDS`]: each viewer's share goes as one batch of pending chunks and a commit of its
//! own ([`super::hub::PresentationHub::commit_batch`]), which it applies together or not at all. An older viewer gets
//! no held ask, pick or overlay job. A page with no viewer is parked as before (`pages-survive`) and handed on by its
//! own rules to a viewer that shows pages: inside the batch when that viewer lists the held kinds, else as plain
//! frames.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ngterm_proto::{ControlInteraction, ControlTree};
use uuid::Uuid;

use super::frames::{self, Body, PresentationAsk, PresentationPane};
use crate::Core;
use crate::html::HtmlSource;
use crate::model::{RemoteOverlaySlot, Session};
use crate::overlay_jobs::OverlayJobState;

/// An interaction's state while a headless origin holds it for a presenter (upstream's `ControlInteraction.unpresented`).
const INTERACTION_UNPRESENTED: &str = "unpresented";
/// An interaction's state while it is handed to a presenter (upstream's `ControlInteraction.offered`).
const INTERACTION_OFFERED: &str = "offered";
/// An interaction's state once its helper or channel holds it (upstream's `ControlInteraction.claimed`).
const INTERACTION_CLAIMED: &str = "claimed";

/// `instant` as epoch seconds, read against `now` on the monotonic clock.
fn epoch_seconds(instant: Instant, now: Instant) -> f64 {
    let wall = SystemTime::now();
    let at = match instant.checked_duration_since(now) {
        Some(ahead) => wall + ahead,
        None => wall - now.saturating_duration_since(instant),
    };
    at.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs_f64()
}

fn interaction(kind: &str, id: &str, state: &str, deadline: Option<f64>) -> ControlInteraction {
    ControlInteraction {
        kind: kind.to_owned(),
        id: id.to_owned(),
        state: state.to_owned(),
        deadline,
    }
}

impl Core {
    /// `session`'s `interactions` read-back (upstream's `interactionNodes`): its ask while a presenter holds it or, on a
    /// headless origin, while one is awaited; its pick likewise; and every page and overlay job in its slots. `None`
    /// when it holds nothing.
    pub(crate) fn interactions(&self, session: &Session) -> Option<Vec<ControlInteraction>> {
        let now = Instant::now();
        let deadline = |id: &str| self.modals.deadline(id).map(|at| epoch_seconds(at, self.modals.now()));
        let mut nodes = Vec::new();
        if let Some(pending) = session.ask().filter(|pending| pending.replica.is_none())
            && (pending.remote_owner.is_some() || self.presenter_only())
        {
            let state = if pending.remote_owner.is_some() {
                INTERACTION_OFFERED
            } else {
                INTERACTION_UNPRESENTED
            };
            nodes.push(interaction("ask", &pending.ask.id, state, deadline(&pending.ask.id)));
        }
        if let Some((id, offered)) = self.modals.session_picks.interaction(session.id()) {
            let state = if offered {
                INTERACTION_OFFERED
            } else {
                INTERACTION_UNPRESENTED
            };
            nodes.push(interaction("pick", id, state, deadline(id)));
        }
        for slot in session.remote_overlays().slots() {
            nodes.extend(self.slot_interaction(slot, now));
        }
        (!nodes.is_empty()).then_some(nodes)
    }

    fn slot_interaction(&self, slot: &RemoteOverlaySlot, now: Instant) -> Option<ControlInteraction> {
        if let Some(page) = &slot.page {
            let (state, deadline) = if page.parked {
                (INTERACTION_UNPRESENTED, None)
            } else if page.claimed {
                (INTERACTION_CLAIMED, None)
            } else {
                // a url page loads with no channel, so only a channel page has a claim to wait for
                let channel = !matches!(page.overlay.source, HtmlSource::Url(_));
                (
                    INTERACTION_OFFERED,
                    channel.then(|| epoch_seconds(page.claim_deadline, now)),
                )
            };
            return Some(interaction("page", &slot.job, state, deadline));
        }
        let (state, deadline) = match self.jobs.jobs.job(&slot.job)?.state {
            OverlayJobState::Unpresented => (INTERACTION_UNPRESENTED, None),
            OverlayJobState::Unclaimed { deadline } => (INTERACTION_OFFERED, Some(epoch_seconds(deadline, now))),
            OverlayJobState::Claimed { deadline } => (INTERACTION_CLAIMED, Some(epoch_seconds(deadline, now))),
            OverlayJobState::Running => (INTERACTION_CLAIMED, None),
            OverlayJobState::Finished(_) => return None,
        };
        Some(interaction("job", &slot.job, state, deadline))
    }

    /// The `interactions` read-back of each session in `tree`.
    pub(crate) fn project_interactions(&self, tree: &mut ControlTree) {
        for node in tree
            .workspaces
            .iter_mut()
            .flat_map(|workspace| workspace.sessions.iter_mut())
        {
            node.interactions = frames::parse_uuid(&node.id)
                .and_then(|id| self.presented_session(id))
                .and_then(|found| self.interactions(found));
        }
    }

    /// A grant, a lead report or a lost viewer may have changed who takes `session`'s held work (upstream's
    /// `offerPending`): a headless origin hands each held piece to the viewer it routes to, each viewer that lists
    /// [`super::hub::HELD_KINDS`] its share in a batch of its own; any origin hands on its parked pages.
    pub(crate) fn offer_held_work(&mut self, session: Uuid) {
        if !self.presenter_only() {
            self.hand_on_parked_pages(session);
            return;
        }
        self.remote.hub.open_batch(session);
        self.offer_held_ask(session);
        self.offer_held_pick(session);
        self.hand_on_parked_pages(session);
        self.offer_held_jobs(session);
        self.remote.hub.commit_batch(session);
    }

    /// Hands `session`'s unpresented ask to the viewer it routes to (upstream's `offerPendingAsk`), ending it first when
    /// its deadline passed, so an expired ask is never shown. It stays unpresented when no viewer that takes held work
    /// can show it.
    fn offer_held_ask(&mut self, session: Uuid) {
        let Some(pending) = self
            .presented_session(session)
            .and_then(Session::ask)
            .filter(|pending| pending.remote_owner.is_none() && pending.replica.is_none())
        else {
            return;
        };
        let (ask, pane) = (pending.ask.clone(), pending.pane_identity);
        if self.modals.expired(&ask.id) {
            drop(crate::commands::ask::cancel(self, &ask.id, None));
            return;
        }
        let Some(owner) = self
            .presented_session(session)
            .and_then(|found| self.pending_recipient(self.remote_recipient(found, pane)))
        else {
            return;
        };
        let request = PresentationAsk::new(&ask, pane.map(PresentationPane::Identity), owner);
        if !super::handoff::presenter_can_show(&self.remote.hub, &request, owner) {
            return;
        }
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.hand_session_ask_over(session, owner);
        }
        self.remote.hub.send_to_owner(Body::AskRequest(request), owner);
    }
}
