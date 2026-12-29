//! When this host alerts the paired phones that a session waits for the user (upstream's `AppStore.notePhoneWaiting` and
//! the wiring of its `PhonePush` in `ControlServer+HeldQuestions.swift` and `ServerActions+HeldQuestions.swift`).
//!
//! A `session.status` write notes a new block. The commit compares the sessions with the episodes of [`PhonePush`], so
//! each way to end a status or a question counts.
//! Without [`Core::alert_phones`], as in a build with no push relay, nothing here does any work.

use std::time::Duration;

use uuid::Uuid;

use crate::Core;
use crate::held_questions::HeldQuestions;
use crate::model::{AgentStatus, AppStore, Session, SessionContent, StatusPane};
use crate::phones::PhonePush;
use crate::phones::push::{AWAY_CHECK, AlertJob, AlertOutcome, Target, Waits};

impl Core {
    /// Sends `push`'s alerts from here on. It needs [`Core::hold_questions`], which knows if a phone is paired.
    pub fn alert_phones(&mut self, push: PhonePush) {
        self.phone_push = Some(push);
    }

    /// A `session.status` write made `session` blocked.
    pub(crate) fn note_phone_block(&mut self, session: Uuid) {
        if let Some(push) = self.phone_push.as_mut() {
            push.note_block(session);
        }
    }

    /// The commit's part: starts and ends the waiting episodes, and queues the alerts that are due.
    pub(crate) fn settle_phone_alerts(&mut self) {
        if self.phone_push.is_none() {
            return;
        }
        let sessions = self.session_waits();
        let due = self.phone_push.as_mut().map(|push| push.follow(&sessions));
        for session in due.unwrap_or_default() {
            self.try_phone_alert(session);
        }
    }

    fn session_waits(&self) -> Vec<Waits> {
        let library = self.library();
        let held = self.held_questions().map(HeldQuestions::held).unwrap_or_default();
        library
            .open_ids()
            .into_iter()
            .filter_map(|window| library.store(window))
            .flat_map(AppStore::sessions)
            .map(|session| Waits {
                session: session.id(),
                blocked: session.agent_indicator.status == AgentStatus::Blocked,
                blocks_a_pane: blocked_pane(session).is_some(),
                questions: held
                    .iter()
                    .filter(|hold| hold.session == session.id())
                    .map(|hold| hold.id().to_owned())
                    .collect(),
            })
            .collect()
    }

    fn try_phone_alert(&mut self, session: Uuid) {
        let away = self.machines_away();
        let target = away.then(|| self.phone_target(session)).flatten();
        let Some(push) = self.phone_push.as_mut() else {
            return;
        };
        if !away {
            push.hold_back(session);
        } else if let Some(target) = target {
            push.announce(target);
        }
    }

    /// The pane that an alert for `session` opens: that of its held question, else the blocked one. `None` when a phone
    /// has the pane open already, or could not get it.
    fn phone_target(&self, id: Uuid) -> Option<Target> {
        let window = self.library().window_holding_session(id)?;
        let session = self.library().store(window)?.session(id)?;
        let book = self.held_questions()?;
        let hold = book.held().iter().find(|hold| hold.session == id);
        if hold.is_some_and(|hold| hold.asked.expired(book.now())) {
            return None;
        }
        let pane = hold.map(|hold| hold.pane).or_else(|| blocked_pane(session))?;
        let opens = reaches_phones(session) && !book.phone_open(pane) && self.nobody_views(session, pane);
        opens.then(|| Target {
            window,
            session: id,
            pane,
            session_name: session.display_name(),
            question: hold.map(|hold| hold.id().to_owned()),
            expires: hold.and_then(|hold| hold.asked.deadline),
        })
    }

    /// When the frontend must run [`Core::retry_phone_alerts`] next; `None` while no alert waits.
    #[must_use]
    pub fn phone_alert_wake(&self) -> Option<Duration> {
        self.phone_push
            .as_ref()
            .is_some_and(PhonePush::holds_back)
            .then_some(AWAY_CHECK)
    }

    /// Tries the alerts again that wait for the user to leave each machine. Commit afterwards.
    pub fn retry_phone_alerts(&mut self) {
        if !self.machines_away() {
            return;
        }
        let released = self.phone_push.as_mut().map(PhonePush::release);
        for session in released.unwrap_or_default() {
            self.try_phone_alert(session);
        }
    }

    /// The alerts to send, each on a thread that may wait. [`Core::record_phone_alert`] takes the outcome of each one.
    pub fn take_phone_alerts(&mut self) -> Vec<AlertJob> {
        self.phone_push.as_mut().map(PhonePush::take_jobs).unwrap_or_default()
    }

    /// What became of an alert.
    pub fn record_phone_alert(&mut self, outcome: AlertOutcome) {
        if let Some(push) = self.phone_push.as_mut() {
            push.record(outcome);
        }
    }
}

/// Whether a phone that opens `session` gets a live terminal of this host.
fn reaches_phones(session: &Session) -> bool {
    session.content() == SessionContent::Terminal
        && !session.ended
        && session.remote_host().is_none()
        && session.remote_presentation().is_none()
}

/// The pane of `session` that is blocked and that a phone can open; a scratch pane is neither.
fn blocked_pane(session: &Session) -> Option<Uuid> {
    let indicator = &session.agent_indicator;
    if indicator.status != AgentStatus::Blocked || !reaches_phones(session) {
        return None;
    }
    let has_split = session.split.exists;
    match indicator.normalized_pane(has_split).unwrap_or(StatusPane::Left) {
        StatusPane::Left => Some(session.pane_identity),
        StatusPane::Right => session.split_pane_identity.filter(|_| has_split),
        StatusPane::Scratch => None,
    }
}
