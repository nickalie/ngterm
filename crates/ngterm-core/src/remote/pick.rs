//! Session-bound picks across machines (upstream's `SessionPick.swift`: `PresentationPick`, its answer and reference,
//! `presentPickRemotely`; `ControlServer+Pick.swift`'s `takeBackRemotePick` and `showReplicaPick`).
//!
//! On the origin, a pick bound to a session that presents remotely goes to the session's presenter when its hello lists
//! `pick.request`; the book ([`crate::modal::SessionPicks`]) keeps it and its outcome here. A presenter that refuses it
//! or goes away hands it back into the session's window. On a viewer, a pick its origin handed over is a replica in the
//! window holding the attached row, and its outcome goes back on the stream.

use ngterm_proto::{ControlPickOutcome, ControlPickResult, PickItem};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::frames::{Body, fits};
use super::handoff::RemoteWork;
use crate::Core;
use crate::modal::PendingPick;
use crate::windows::WindowRequest;

/// A session-bound pick the origin hands to a viewer of the session. `owner` is the token of the viewer it went to, and
/// an answer counts only from the viewer whose token it echoes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationPick {
    pub id: String,
    pub owner: i64,
    pub items: Vec<PickItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_custom: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    /// Raises the presenter's window holding the row, as `--follow` raises the origin's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<bool>,
    /// The hand-over's number under `offer.id` ([`super::hub::OFFER_ID_KIND`]), which every reply about it echoes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<i64>,
}

impl PresentationPick {
    /// `pick` as handed to the viewer whose token is `owner`.
    #[must_use]
    pub fn new(pick: &PendingPick, owner: i64, follow: bool) -> Self {
        Self {
            id: pick.id.clone(),
            owner,
            items: pick.items.clone(),
            prompt: pick.prompt.clone(),
            query: pick.query.clone(),
            allow_custom: pick.allow_custom.then_some(true),
            selection: pick.selection.clone(),
            follow: follow.then_some(true),
            offer: None,
        }
    }

    /// The pick as the presenter's own window shows it, under the origin's id.
    #[must_use]
    pub fn pending(&self) -> PendingPick {
        PendingPick {
            id: self.id.clone(),
            items: self.items.clone(),
            prompt: self.prompt.clone(),
            query: self.query.clone(),
            allow_custom: self.allow_custom == Some(true),
            selection: self.selection.clone(),
        }
    }

    /// Whether the request encodes under the frame cap; a thousand long rows may not.
    #[must_use]
    pub fn fits_frame(&self) -> bool {
        fits(Body::PickRequest(Self {
            offer: Some(i64::MAX),
            ..self.clone()
        }))
    }
}

/// The presenter's outcome: `item` for a picked row, `query` for a custom answer, neither for a cancel. The origin
/// derives the label and index from the items it stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationPickAnswer {
    pub id: String,
    pub owner: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// The number of the hand-over it answers under `offer.id` ([`super::hub::OFFER_ID_KIND`]), which every reply about it echoes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<i64>,
}

impl PresentationPickAnswer {
    /// The answer that stands for `result` on pick `id` under `owner` and its hand-over's `offer`.
    #[must_use]
    pub fn new(id: &str, owner: i64, offer: Option<i64>, result: &ControlPickResult) -> Self {
        let (item, query) = match result.result {
            ControlPickOutcome::Picked => (result.id.clone(), None),
            ControlPickOutcome::Custom => (None, Some(result.query.clone().unwrap_or_default())),
            ControlPickOutcome::Cancelled | ControlPickOutcome::Pending => (None, None),
        };
        Self {
            id: id.to_owned(),
            owner,
            item,
            query,
            offer,
        }
    }
}

/// Names one handed-over pick, for a refusal or a dismissal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationPickRef {
    pub id: String,
    pub owner: i64,
    /// The number of the hand-over it names under `offer.id` ([`super::hub::OFFER_ID_KIND`]), which every reply about it echoes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<i64>,
}

impl PendingPick {
    /// The outcome a presenter's answer stands for; `None` when it names a row this pick does not have or a custom
    /// answer it does not accept (upstream's `validatedResult`).
    #[must_use]
    pub fn validated_result(&self, item: Option<&str>, query: Option<&str>) -> Option<ControlPickResult> {
        match (item, query) {
            (None, None) => Some(ControlPickResult::outcome(ControlPickOutcome::Cancelled)),
            (Some(item), None) => self
                .items
                .iter()
                .position(|candidate| candidate.id == item)
                .and_then(|index| self.picked(index)),
            (None, Some(query)) => self.allow_custom.then(|| Self::custom(query)),
            (Some(_), Some(_)) => None,
        }
    }
}

// MARK: - the origin

impl Core {
    /// Hands a session-bound pick to the viewer it routes to (upstream's `presentPickRemotely`), the one leading the
    /// session's primary pane, else the presenter: only while the session presents remotely and that viewer speaks the
    /// pick frames. `None` leaves it to the caller; `Some(false)` means the session already has a pick.
    pub(crate) fn present_pick_remotely(
        &mut self,
        pick: &PendingPick,
        session: Uuid,
        window: Option<Uuid>,
        follow: bool,
    ) -> Option<bool> {
        let found = self.presented_session(session)?;
        let owner = self.remote_recipient(found, None, RemoteWork::Pick)?;
        if !self.remote.hub.supports("pick.request", owner) {
            return None;
        }
        let mut request = PresentationPick::new(pick, owner, follow);
        if !request.fits_frame() {
            return None;
        }
        request.offer = self.remote.hub.new_offer(owner);
        if !self
            .modals
            .session_picks
            .open_remote(pick.clone(), session, &request, window)
        {
            return Some(false);
        }
        // booked first: a viewer this send drops is taken back as a lost one
        self.remote.hub.send_to_owner(Body::PickRequest(request), owner);
        self.run_hub_events();
        Some(true)
    }

    /// Takes `session`'s pick viewer `owner` holds back into the session's window after that viewer refused it
    /// (`refused`) or went away (upstream's `takeBackRemotePick`); one that cannot be shown there ends cancelled. A
    /// headless origin, which draws nothing, holds it for another viewer instead (upstream's `returnToPending`). A viewer
    /// that refused it without echoing offers is never handed it again.
    pub(crate) fn take_back_remote_pick(&mut self, session: Uuid, owner: i64, refused: Option<&PresentationPickRef>) {
        let taken = if self.presenter_only() {
            self.modals.session_picks.return_to_pending(session, owner, refused)
        } else {
            let window = self.library().window_holding_session(session);
            self.modals.hand_back_session_pick(session, owner, refused, window)
        };
        if let Some((id, offerless)) = taken
            && (refused.is_some() && offerless)
        {
            self.remote.open_work.record_refusal(session, &id, owner);
        }
    }

    /// Hands `session`'s unpresented pick to the viewer it routes to (upstream's `offerPendingPick`), ending it first
    /// when its deadline passed, so an expired pick is never shown. It stays unpresented when no viewer that takes held
    /// work can show it.
    pub(crate) fn offer_held_pick(&mut self, session: Uuid) {
        let Some((pick, follow)) = self
            .modals
            .session_picks
            .unpresented(session)
            .map(|(pick, follow)| (pick.clone(), follow))
        else {
            return;
        };
        if self.modals.expired(&pick.id) {
            drop(crate::commands::pick::cancel(self, &pick.id, None));
            return;
        }
        let Some(owner) = self
            .presented_session(session)
            .and_then(|found| self.pending_recipient(found, None, RemoteWork::Pick))
            .filter(|owner| self.remote.hub.supports("pick.request", *owner))
            .filter(|owner| self.may_hand_over(session, &pick.id, *owner))
        else {
            return;
        };
        let mut request = PresentationPick::new(&pick, owner, follow);
        if !request.fits_frame() {
            return;
        }
        request.offer = self.remote.hub.new_offer(owner);
        self.modals.session_picks.offer(session, owner, request.offer);
        self.remote.hub.send_to_owner(Body::PickRequest(request), owner);
    }

    /// Applies the presenter's answer to a pick it was handed; a stale or invalid one changes nothing.
    pub(crate) fn resolve_remote_pick(&mut self, session: Uuid, answer: &PresentationPickAnswer) {
        self.modals.resolve_remote_pick(answer, session);
    }

    /// Sends what the book queued: each origin pick that ended here is taken down on the viewer that holds it, and each
    /// replica answered here goes back to its origin.
    pub(crate) fn flush_session_picks(&mut self) {
        let (dismissals, answers) = self.modals.session_picks.take_outbox();
        for (_, reference) in dismissals {
            let owner = reference.owner;
            self.remote.hub.send_to_owner(Body::PickDismiss(reference), owner);
        }
        for (session, answer) in answers {
            self.answer_origin(session, Body::PickResolve(answer));
        }
    }

    // MARK: - the viewer

    /// Shows a pick `session`'s origin handed over in the window holding the attached row (upstream's
    /// `showReplicaPick`). A busy window refuses it, unless the origin takes held dialogs
    /// ([`Core::origin_takes_held_dialogs`]): there it waits for the slot. False when it cannot be shown, which the
    /// caller reports as a refusal.
    pub(crate) fn show_replica_pick(&mut self, request: &PresentationPick, session: Uuid) -> bool {
        let Some(window) = self.library().window_holding_session(session) else {
            return false;
        };
        if self
            .presented_session(session)
            .and_then(|found| found.remote_presentation())
            .is_none()
        {
            return false;
        }
        let holds = self.origin_takes_held_dialogs(session);
        if (!holds && self.modal_pending(window)) || !self.modals.open_replica_pick(request, session, window) {
            return false;
        }
        if request.follow == Some(true) {
            self.request_window(WindowRequest::Raise(window));
            self.take_frontmost(window);
        }
        self.sync_modals();
        true
    }

    /// Takes a replica down without answering, once its origin ended the pick.
    pub(crate) fn dismiss_replica_pick(&mut self, reference: &PresentationPickRef, session: Uuid) {
        self.modals.dismiss_replica_pick(reference, session);
        self.sync_modals();
    }
}

#[cfg(test)]
#[path = "pick_tests.rs"]
mod tests;
