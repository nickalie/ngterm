//! The picks bound to a session rather than to a window (upstream's `SessionPickBook` in `SessionPick.swift`).
//!
//! On an origin each one is drawn by the session's presenter or in the modal slot of the session's own window, and its
//! outcome stays readable after it ends. On a viewer the book maps the replicas this machine draws for an origin back
//! to their stream. What must reach a presenter or an origin waits in the book's outbox until the core sends it
//! ([`crate::Core::flush_session_picks`]).

use std::collections::{HashMap, VecDeque};

use ngterm_proto::tree::ControlSessionPick;
use ngterm_proto::{ControlPickOutcome, ControlPickResult};
use uuid::Uuid;

use super::{Modals, PendingPick};
use crate::remote::frames::{PresentationPick, PresentationPickAnswer, PresentationPickRef};

/// Session pick results kept after they ended, as the window picks' app-wide cap.
const RETAINED_LIMIT: usize = 32;

/// `pick already pending`: the session, or the window slot a pick needs, holds one.
pub const PICK_ALREADY_PENDING: &str = "pick already pending";

/// Where a session's pick in flight is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// By a viewer of the session, handed over under that viewer's token.
    Presenter { owner: i64 },
    /// In this window's modal slot.
    Local(Uuid),
    /// Held by a headless origin until a presenter can show it.
    Unpresented,
}

#[derive(Debug)]
struct Entry {
    session: Uuid,
    pick: PendingPick,
    placement: Placement,
    window: Option<Uuid>,
    /// `--follow`, which each presenter it is offered to is asked again.
    follow: bool,
    /// The current hand-over's number, which every reply from its presenter echoes.
    offer: Option<i64>,
}

impl Entry {
    /// Whether a refusal, when there is one, names this pick's current hand-over to `owner`.
    fn accepts(&self, refused: Option<&PresentationPickRef>, owner: i64) -> bool {
        refused.is_none_or(|reference| {
            reference.id == self.pick.id && reference.owner == owner && reference.offer == self.offer
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct Replica {
    session: Uuid,
    owner: i64,
    offer: Option<i64>,
    window: Uuid,
}

#[derive(Debug)]
struct Retained {
    id: String,
    result: ControlPickResult,
    window: Option<Uuid>,
}

/// What the core sends once a change settled: presenters' dismissals and origins' answers, each by session.
pub type Outbox = (Vec<(Uuid, PresentationPickRef)>, Vec<(Uuid, PresentationPickAnswer)>);

/// The session-bound picks, their retained outcomes and the replicas shown for origins.
#[derive(Debug, Default)]
pub struct SessionPicks {
    entries: HashMap<String, Entry>,
    retained: VecDeque<Retained>,
    replicas: HashMap<String, Replica>,
    /// Replicas waiting, oldest first, for their window's modal slot.
    queued: Vec<(PresentationPick, Replica)>,
    dismissals: Vec<(Uuid, PresentationPickRef)>,
    answers: Vec<(Uuid, PresentationPickAnswer)>,
}

impl SessionPicks {
    fn entry_of(&self, session: Uuid) -> Option<(&String, &Entry)> {
        self.entries.iter().find(|(_, entry)| entry.session == session)
    }

    fn queued(&self, id: &str) -> Option<&Replica> {
        self.queued
            .iter()
            .find(|(request, _)| request.id == id)
            .map(|(_, replica)| replica)
    }

    /// Where `session`'s pick in flight is drawn; `None` when it has none.
    #[must_use]
    pub fn placement(&self, session: Uuid) -> Option<Placement> {
        self.entry_of(session).map(|(_, entry)| entry.placement)
    }

    /// Books `pick` as drawn by the viewer whose token is `request.owner` under its hand-over `request.offer`, keeping
    /// its `--follow` for a later offer; false when the session already has one.
    pub(crate) fn open_remote(
        &mut self,
        pick: PendingPick,
        session: Uuid,
        request: &PresentationPick,
        window: Option<Uuid>,
    ) -> bool {
        if self.placement(session).is_some() {
            return false;
        }
        let entry = Entry {
            session,
            pick,
            placement: Placement::Presenter { owner: request.owner },
            window,
            follow: request.follow == Some(true),
            offer: request.offer,
        };
        self.entries.insert(entry.pick.id.clone(), entry);
        true
    }

    /// Books `pick` for `session` on a headless origin, which holds it until a presenter can show it (upstream's
    /// `openUnpresented`); false when the session already has one.
    pub(crate) fn open_unpresented(&mut self, pick: PendingPick, session: Uuid, follow: bool) -> bool {
        if self.placement(session).is_some() {
            return false;
        }
        let entry = Entry {
            session,
            pick,
            placement: Placement::Unpresented,
            window: None,
            follow,
            offer: None,
        };
        self.entries.insert(entry.pick.id.clone(), entry);
        true
    }

    /// The id of `session`'s pick in flight (upstream's `pickID`).
    pub(crate) fn pick_id(&self, session: Uuid) -> Option<&str> {
        self.entry_of(session).map(|(id, _)| id.as_str())
    }

    /// `session`'s unpresented pick and its `--follow`.
    #[must_use]
    pub(crate) fn unpresented(&self, session: Uuid) -> Option<(&PendingPick, bool)> {
        self.entry_of(session)
            .filter(|(_, entry)| entry.placement == Placement::Unpresented)
            .map(|(_, entry)| (&entry.pick, entry.follow))
    }

    /// Marks `session`'s unpresented pick as handed to its presenter under `owner` and the hand-over `offer` (upstream's
    /// `offer`).
    pub(crate) fn offer(&mut self, session: Uuid, owner: i64, offer: Option<i64>) {
        if let Some(entry) = self
            .entries
            .values_mut()
            .find(|entry| entry.session == session && entry.placement == Placement::Unpresented)
        {
            entry.placement = Placement::Presenter { owner };
            entry.offer = offer;
        }
    }

    /// Takes `session`'s pick viewer `owner` holds back as unpresented after that viewer was lost or refused it
    /// (`refused`, which must name its current hand-over); an answer from that viewer is then stale (upstream's
    /// `returnToPending`). A pick another viewer holds stays with it. The pick's id and whether its holder echoed no
    /// offers, when it was taken back.
    pub(crate) fn return_to_pending(
        &mut self,
        session: Uuid,
        owner: i64,
        refused: Option<&PresentationPickRef>,
    ) -> Option<(String, bool)> {
        let entry = self.entries.values_mut().find(|entry| entry.session == session)?;
        if entry.placement != (Placement::Presenter { owner }) || !entry.accepts(refused, owner) {
            return None;
        }
        entry.placement = Placement::Unpresented;
        let offerless = entry.offer.is_none();
        entry.offer = None;
        Some((entry.pick.id.clone(), offerless))
    }

    /// `session`'s pick drawn in a window here or by a viewer other than `owner`, with its `--follow`, for a move to
    /// `owner` (upstream's `pickToMove`).
    pub(crate) fn pick_to_move(&self, session: Uuid, owner: i64) -> Option<(&PendingPick, bool)> {
        let (_, entry) = self.entry_of(session)?;
        match entry.placement {
            Placement::Local(_) => Some((&entry.pick, entry.follow)),
            Placement::Presenter { owner: previous } if previous != owner => Some((&entry.pick, entry.follow)),
            Placement::Presenter { .. } | Placement::Unpresented => None,
        }
    }

    /// `session`'s pick id and whether a presenter holds it, while a presenter holds it or one is awaited; `None` for
    /// none or one drawn in a window here (upstream's `interaction`).
    pub(crate) fn interaction(&self, session: Uuid) -> Option<(&str, bool)> {
        let (id, entry) = self.entry_of(session)?;
        match entry.placement {
            Placement::Presenter { .. } => Some((id, true)),
            Placement::Unpresented => Some((id, false)),
            Placement::Local(_) => None,
        }
    }

    /// Pick `id`'s outcome: pending while booked or queued, then the retained answer.
    #[must_use]
    pub fn result(&self, id: &str) -> Option<ControlPickResult> {
        if self.entries.contains_key(id) || self.queued(id).is_some() {
            return Some(ControlPickResult::outcome(ControlPickOutcome::Pending));
        }
        self.retained
            .iter()
            .rev()
            .find(|retained| retained.id == id)
            .map(|retained| retained.result.clone())
    }

    /// The window pick `id` was opened for, booked or retained; `None` for an unknown id or one with no window.
    #[must_use]
    pub fn window_of(&self, id: &str) -> Option<Uuid> {
        if let Some(waiting) = self.queued(id) {
            return Some(waiting.window);
        }
        match self.entries.get(id) {
            Some(entry) => entry.window,
            None => self
                .retained
                .iter()
                .rev()
                .find(|retained| retained.id == id)
                .and_then(|retained| retained.window),
        }
    }

    /// `session`'s pick read-back: its own pick, or the replica this machine draws for its origin.
    #[must_use]
    pub fn node(&self, session: Uuid) -> Option<ControlSessionPick> {
        if let Some((id, entry)) = self.entry_of(session) {
            let remote = matches!(entry.placement, Placement::Presenter { .. });
            return Some(ControlSessionPick {
                id: id.clone(),
                remote: remote.then_some(true),
                replica: None,
            });
        }
        self.replicas
            .iter()
            .find(|(_, replica)| replica.session == session)
            .map(|(id, _)| id)
            .or_else(|| {
                self.queued
                    .iter()
                    .find(|(_, replica)| replica.session == session)
                    .map(|(request, _)| &request.id)
            })
            .map(|id| ControlSessionPick {
                id: id.clone(),
                remote: None,
                replica: Some(true),
            })
    }

    /// The sessions the book holds a pick or a replica for.
    pub(crate) fn sessions(&self) -> Vec<Uuid> {
        let mut sessions: Vec<Uuid> = self
            .entries
            .values()
            .map(|entry| entry.session)
            .chain(self.replicas.values().map(|replica| replica.session))
            .chain(self.queued.iter().map(|(_, replica)| replica.session))
            .collect();
        sessions.sort_unstable();
        sessions.dedup();
        sessions
    }

    /// Takes what waits to be sent.
    pub(crate) fn take_outbox(&mut self) -> Outbox {
        (std::mem::take(&mut self.dismissals), std::mem::take(&mut self.answers))
    }

    /// A window's slot let pick `id` go (an answer, Esc, a cancel, the window's teardown): it settles the booked pick
    /// or the replica shown there.
    fn controller_resolved(&mut self, id: &str, result: &ControlPickResult) {
        if let Some(replica) = self.replicas.remove(id) {
            self.answers.push((
                replica.session,
                PresentationPickAnswer::new(id, replica.owner, replica.offer, result),
            ));
        }
        if self
            .entries
            .get(id)
            .is_some_and(|entry| matches!(entry.placement, Placement::Local(_)))
        {
            self.finish(id, result.clone());
        }
    }

    /// Detaches the replicas shown or queued in `window` without answering, before its slot is cancelled: the origin
    /// takes them back when the window's streams end.
    fn window_closing(&mut self, window: Uuid) {
        self.queued.retain(|(_, replica)| replica.window != window);
        self.replicas.retain(|_, replica| replica.window != window);
    }

    fn finish(&mut self, id: &str, result: ControlPickResult) {
        let window = self.entries.remove(id).and_then(|entry| entry.window);
        self.retain(id, result, window);
    }

    fn retain(&mut self, id: &str, result: ControlPickResult, window: Option<Uuid>) {
        self.retained.retain(|retained| retained.id != id);
        self.retained.push_back(Retained {
            id: id.to_owned(),
            result,
            window,
        });
        while self.retained.len() > RETAINED_LIMIT {
            self.retained.pop_front();
        }
    }
}

impl Modals {
    /// Shows `pick` in window `window`'s slot and books it to `session`; refused with what holds the session or the
    /// slot.
    pub(crate) fn open_session_pick_local(
        &mut self,
        pick: PendingPick,
        session: Uuid,
        window: Uuid,
    ) -> Result<(), &'static str> {
        if self.session_picks.placement(session).is_some() {
            return Err(PICK_ALREADY_PENDING);
        }
        let id = pick.id.clone();
        self.open_pick(window, pick.clone())?;
        self.session_picks.entries.insert(
            id,
            Entry {
                session,
                pick,
                placement: Placement::Local(window),
                window: Some(window),
                follow: false,
                offer: None,
            },
        );
        Ok(())
    }

    /// Ends pick `id` from this machine: its presenter is told to take it down, a local one is cancelled in its window.
    /// False for an id the book never held; a retained one is a successful no-op.
    pub(crate) fn cancel_session_pick(&mut self, id: &str) -> bool {
        if let Some(index) = self
            .session_picks
            .queued
            .iter()
            .position(|(request, _)| request.id == id)
        {
            let (_, waiting) = self.session_picks.queued.remove(index);
            let cancelled = ControlPickResult::outcome(ControlPickOutcome::Cancelled);
            self.session_picks.retain(id, cancelled.clone(), Some(waiting.window));
            self.session_picks.answers.push((
                waiting.session,
                PresentationPickAnswer::new(id, waiting.owner, waiting.offer, &cancelled),
            ));
            return true;
        }
        let Some(entry) = self.session_picks.entries.get(id) else {
            return self.session_picks.result(id).is_some();
        };
        let cancelled = ControlPickResult::outcome(ControlPickOutcome::Cancelled);
        match entry.placement {
            Placement::Local(window) if self.slot_pick_is(window, id) => self.resolve_pick(window, cancelled),
            Placement::Local(_) | Placement::Unpresented => self.session_picks.finish(id, cancelled),
            Placement::Presenter { owner } => {
                let (session, offer) = (entry.session, entry.offer);
                self.session_picks.finish(id, cancelled);
                self.session_picks.dismissals.push((
                    session,
                    PresentationPickRef {
                        id: id.to_owned(),
                        owner,
                        offer,
                    },
                ));
            }
        }
        true
    }

    /// Applies a presenter's answer; ignored unless it is for the pick `session`'s presenter holds under that owner and
    /// names a row or a custom answer the pick allows. One past the pick's deadline resolves cancelled.
    pub(crate) fn resolve_remote_pick(&mut self, answer: &PresentationPickAnswer, session: Uuid) {
        let Some(entry) = self.session_picks.entries.get(&answer.id) else {
            return;
        };
        if entry.session != session
            || entry.placement != (Placement::Presenter { owner: answer.owner })
            || entry.offer != answer.offer
        {
            return;
        }
        let Some(result) = entry
            .pick
            .validated_result(answer.item.as_deref(), answer.query.as_deref())
        else {
            return;
        };
        let result = if self.expired(&answer.id) {
            ControlPickResult::outcome(ControlPickOutcome::Cancelled)
        } else {
            result
        };
        self.session_picks.finish(&answer.id, result);
    }

    /// Moves `session`'s pick viewer `owner` holds into window `window`'s slot after that viewer refused it
    /// (`refused`, which must name its current hand-over) or went away (`None`). With no window, or a slot that holds
    /// another pick or ask, the pick ends cancelled and stays readable, and the other modal is left alone. A pick
    /// another viewer holds stays with it. The pick's id and whether its holder echoed no offers, when it was taken
    /// back.
    pub(crate) fn hand_back_session_pick(
        &mut self,
        session: Uuid,
        owner: i64,
        refused: Option<&PresentationPickRef>,
        window: Option<Uuid>,
    ) -> Option<(String, bool)> {
        let (id, entry) = self.session_picks.entry_of(session)?;
        if entry.placement != (Placement::Presenter { owner }) || !entry.accepts(refused, owner) {
            return None;
        }
        let (id, pick, offerless) = (id.clone(), entry.pick.clone(), entry.offer.is_none());
        let shown = window.filter(|window| self.open_pick(*window, pick).is_ok());
        match (shown, self.session_picks.entries.get_mut(&id)) {
            (Some(window), Some(entry)) => {
                entry.placement = Placement::Local(window);
                entry.window = Some(window);
                entry.offer = None;
            }
            _ => self
                .session_picks
                .finish(&id, ControlPickResult::outcome(ControlPickOutcome::Cancelled)),
        }
        Some((id, offerless))
    }

    /// Hands `session`'s pick to viewer `owner` under the hand-over `offer` (upstream's `reassign`): taken from its
    /// window's slot here without an outcome, or from the viewer showing it, which is told to take its copy down. Where it
    /// was drawn before; `None` when there is none to move, or its window's slot no longer shows it.
    pub(crate) fn reassign_session_pick(&mut self, session: Uuid, owner: i64, offer: Option<i64>) -> Option<Placement> {
        let (id, entry) = self.session_picks.entry_of(session)?;
        let (id, before) = (id.clone(), entry.placement);
        let left = match entry.placement {
            Placement::Local(window) => {
                if !self.slot_pick_is(window, &id) || self.take_pick(window).is_none() {
                    return None;
                }
                None
            }
            Placement::Presenter { owner: previous } if previous != owner => Some((previous, entry.offer)),
            Placement::Presenter { .. } | Placement::Unpresented => return None,
        };
        let entry = self.session_picks.entries.get_mut(&id)?;
        entry.placement = Placement::Presenter { owner };
        entry.offer = offer;
        if let Some((previous, offer)) = left {
            self.session_picks.dismissals.push((
                session,
                PresentationPickRef {
                    id,
                    owner: previous,
                    offer,
                },
            ));
        }
        Some(before)
    }

    /// Moves `session`'s pick viewer `owner` shows into window `window`'s slot here, and that viewer is told to take
    /// its copy down (upstream's `moveHome`). The pick's id and whether the viewer echoed no offers; `None` when the
    /// slot is taken and the pick stays with the viewer.
    pub(crate) fn move_session_pick_home(&mut self, session: Uuid, owner: i64, window: Uuid) -> Option<(String, bool)> {
        let (id, entry) = self.session_picks.entry_of(session)?;
        if entry.placement != (Placement::Presenter { owner }) {
            return None;
        }
        let (id, pick, offer) = (id.clone(), entry.pick.clone(), entry.offer);
        self.open_pick(window, pick).ok()?;
        let entry = self.session_picks.entries.get_mut(&id)?;
        entry.placement = Placement::Local(window);
        entry.window = Some(window);
        entry.offer = None;
        self.session_picks.dismissals.push((
            session,
            PresentationPickRef {
                id: id.clone(),
                owner,
                offer,
            },
        ));
        Some((id, offer.is_none()))
    }

    /// Settles everything bound to `session` once it left its store: its own pick is cancelled, and a replica is taken
    /// down without answering, since its origin takes the pick back when the stream ends.
    pub(crate) fn session_ended(&mut self, session: Uuid) {
        let ids: Vec<String> = self
            .session_picks
            .entries
            .iter()
            .filter(|(_, entry)| entry.session == session)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.cancel_session_pick(&id);
        }
        self.drop_replica_picks(session);
    }

    /// Shows the pick an origin handed over in window `window`'s slot, or queues it there until the slot frees
    /// (upstream's `openReplica`); false only for an id this machine already holds.
    pub(crate) fn open_replica_pick(&mut self, request: &PresentationPick, session: Uuid, window: Uuid) -> bool {
        if self.session_picks.replicas.contains_key(&request.id) || self.session_picks.queued(&request.id).is_some() {
            return false;
        }
        let replica = Replica {
            session,
            owner: request.owner,
            offer: request.offer,
            window,
        };
        if self.open_pick(window, request.pending()).is_err() {
            self.session_picks.queued.push((request.clone(), replica));
            return true;
        }
        self.session_picks.replicas.insert(request.id.clone(), replica);
        true
    }

    /// Shows the oldest replica queued for window `window` once its modal slot is free (upstream's `drain`).
    pub(super) fn drain_replica_picks(&mut self, window: Uuid) {
        let Some(index) = self
            .session_picks
            .queued
            .iter()
            .position(|(_, replica)| replica.window == window)
        else {
            return;
        };
        if self
            .open_pick(window, self.session_picks.queued[index].0.pending())
            .is_err()
        {
            return;
        }
        let (request, replica) = self.session_picks.queued.remove(index);
        self.session_picks.replicas.insert(request.id, replica);
    }

    /// Takes the replica `reference` names down without answering, once its origin ended the pick. One under another
    /// owner, or no longer shown, changes nothing.
    pub(crate) fn dismiss_replica_pick(&mut self, reference: &PresentationPickRef, session: Uuid) {
        let named = |replica: &Replica| {
            replica.session == session && replica.owner == reference.owner && replica.offer == reference.offer
        };
        self.session_picks
            .queued
            .retain(|(request, replica)| request.id != reference.id || !named(replica));
        let matches = self
            .session_picks
            .replicas
            .get(&reference.id)
            .filter(|replica| named(replica))
            .copied();
        if let Some(replica) = matches {
            self.close_replica_pick(&reference.id, replica.window);
        }
    }

    /// Takes down `session`'s replicas without answering: its stream is gone, and the origin takes the pick back.
    pub(crate) fn drop_replica_picks(&mut self, session: Uuid) {
        self.session_picks
            .queued
            .retain(|(_, replica)| replica.session != session);
        let shown: Vec<(String, Uuid)> = self
            .session_picks
            .replicas
            .iter()
            .filter(|(_, replica)| replica.session == session)
            .map(|(id, replica)| (id.clone(), replica.window))
            .collect();
        for (id, window) in shown {
            self.close_replica_pick(&id, window);
        }
    }

    fn close_replica_pick(&mut self, id: &str, window: Uuid) {
        self.session_picks.replicas.remove(id);
        if self.slot_pick_is(window, id) {
            self.resolve_pick(window, ControlPickResult::outcome(ControlPickOutcome::Cancelled));
        }
    }

    fn slot_pick_is(&self, window: Uuid, id: &str) -> bool {
        self.controller(window)
            .and_then(super::PickController::pending)
            .is_some_and(|pick| pick.id == id)
    }

    /// The book's side of a window slot that let pick `id` go.
    pub(super) fn session_pick_resolved(&mut self, id: &str, result: &ControlPickResult) {
        self.session_picks.controller_resolved(id, result);
    }

    /// The book's side of window `window` closing.
    pub(super) fn session_picks_window_closing(&mut self, window: Uuid) {
        self.session_picks.window_closing(window);
    }
}

#[cfg(test)]
#[path = "session_pick_tests.rs"]
mod tests;
