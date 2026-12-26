//! The questions an agent asked while nobody is at a machine, held for the phone list (upstream's `HeldQuestions.swift`).
//! A hold is drawn nowhere. A phone answers it through `question.answer`, or it goes back to the agent, which then asks
//! in its terminal.
//!
//! A hold lives only while its hook polls: a hook that was killed, or whose cancel never arrived, stops its polls, and
//! the sweep ends the hold [`POLL_GRACE`] later.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::time::{Duration, SystemTime};

use ngterm_proto::{ControlAskOutcome, ControlAskResult};
use uuid::Uuid;

use crate::catalog::frames::CatalogQuestion;
use crate::model::{PendingAsk, Session};
use crate::pane_env::uuid_string;
use crate::remote::frames::{MAX_FRAME_BYTES, PresentationAsk, PresentationPane};

/// How long a hold outlives the last poll of its hook, which polls each half second at most.
pub const POLL_GRACE: Duration = Duration::from_secs(10);
/// How long the lease of an open pane lasts. The phone renews it well before.
pub const LEASE: Duration = Duration::from_secs(30);
/// The most bytes of an agent ask's context (upstream's `maxContextBytes`).
pub const MAX_CONTEXT_BYTES: usize = 4096;
/// How many ended holds keep their outcome.
const RETAINED: usize = 32;
/// The room a catalog row takes in its frame beside its strings: ids, flags, panes.
const ROW_RESERVE: usize = 16 * 1024;

/// Whether `ch` may appear in an agent ask's context (upstream's `isContextScalar`).
#[must_use]
pub fn is_context_char(ch: char) -> bool {
    !ch.is_control() || ch == '\n' || ch == '\t'
}

/// A question as `ask.agent` brings it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAsk {
    pub ask: PendingAsk,
    pub deadline: Option<SystemTime>,
    /// The agent's text that leads to the question.
    pub context: Option<String>,
}

impl AgentAsk {
    #[must_use]
    pub fn expired(&self, now: SystemTime) -> bool {
        self.deadline.is_some_and(|deadline| deadline <= now)
    }
}

/// One question held for the phone list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldQuestion {
    pub asked: AgentAsk,
    pub session: Uuid,
    pub pane: Uuid,
    pub window: Uuid,
    /// Chains the next step of the same agent call to this hold.
    pub token: String,
    polled: SystemTime,
}

impl HeldQuestion {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.asked.ask.id
    }
}

impl CatalogQuestion {
    fn new(asked: &AgentAsk, pane: Uuid) -> Self {
        Self {
            ask: PresentationAsk::new(&asked.ask, Some(PresentationPane::Identity(pane)), 0),
            pane,
            expires: asked.deadline.map(crate::projection::epoch_seconds),
            context: asked.context.clone(),
        }
    }

    /// Whether the row of `session` can list `asked` at all, without its context, beside the strings the row carries.
    #[must_use]
    pub fn fits(asked: &AgentAsk, pane: Uuid, session: &Session) -> bool {
        let question = Self {
            context: None,
            ..Self::new(asked, pane)
        };
        let name = session.display_name();
        let strings = [
            name.as_str(),
            session.custom_name.as_deref().unwrap_or_default(),
            session.effective_cwd(),
            session.context.as_deref().unwrap_or_default(),
        ];
        let size =
            serde_json::to_vec(&question).and_then(|question| Ok(question.len() + serde_json::to_vec(&strings)?.len()));
        size.is_ok_and(|size| size <= MAX_FRAME_BYTES - ROW_RESERVE)
    }
}

/// What became of a phone's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldAnswer {
    Accepted,
    /// The hold ended before the answer.
    Ended,
    /// The answer does not fit the question.
    Invalid,
}

struct Finished {
    id: String,
    result: ControlAskResult,
    window: Uuid,
    token: String,
}

struct Lease {
    pane: Uuid,
    expires: SystemTime,
}

/// The held questions, and the leases of the panes that phones have open, which keep new questions out.
pub struct HeldQuestions {
    held: Vec<HeldQuestion>,
    leases: HashMap<String, Lease>,
    /// A cleared viewer stays dead for the length of a lease, so a renewal that arrives late does not revive it.
    cleared: HashMap<String, SystemTime>,
    finished: VecDeque<Finished>,
    now: Box<dyn Fn() -> SystemTime>,
}

impl fmt::Debug for HeldQuestions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HeldQuestions")
            .field("held", &self.held)
            .field("viewers", &self.leases.len())
            .finish_non_exhaustive()
    }
}

impl Default for HeldQuestions {
    fn default() -> Self {
        Self::new(Box::new(SystemTime::now))
    }
}

impl HeldQuestions {
    /// An empty book that reads the time from `now`.
    #[must_use]
    pub fn new(now: Box<dyn Fn() -> SystemTime>) -> Self {
        Self {
            held: Vec::new(),
            leases: HashMap::new(),
            cleared: HashMap::new(),
            finished: VecDeque::new(),
            now,
        }
    }

    #[must_use]
    pub fn now(&self) -> SystemTime {
        (self.now)()
    }

    #[must_use]
    pub fn held(&self) -> &[HeldQuestion] {
        &self.held
    }

    /// The panes that hold a question, by session.
    #[must_use]
    pub fn panes(&self) -> BTreeMap<Uuid, BTreeSet<Uuid>> {
        let mut panes: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for hold in &self.held {
            panes.entry(hold.session).or_default().insert(hold.pane);
        }
        panes
    }

    /// Whether `pane` holds a question.
    #[must_use]
    pub fn holds(&self, pane: Uuid) -> bool {
        self.held.iter().any(|hold| hold.pane == pane)
    }

    /// Whether a phone has `pane` open under a live lease.
    #[must_use]
    pub fn phone_open(&self, pane: Uuid) -> bool {
        let now = self.now();
        self.leases
            .values()
            .any(|lease| lease.pane == pane && lease.expires > now)
    }

    /// Keeps `asked` for the list. The returned token is what the agent's next step passes back.
    pub fn hold(&mut self, asked: AgentAsk, session: Uuid, pane: Uuid, window: Uuid) -> String {
        let token = uuid_string(Uuid::new_v4());
        tracing::info!(id = asked.ask.id, %session, %pane, "holding a question for the phones");
        self.held.push(HeldQuestion {
            asked,
            session,
            pane,
            window,
            token: token.clone(),
            polled: self.now(),
        });
        token
    }

    /// The question `session` holds, as the phone list shows it.
    #[must_use]
    pub fn catalog_question(&self, session: Uuid) -> Option<CatalogQuestion> {
        let hold = self.held.iter().find(|hold| hold.session == session)?;
        Some(CatalogQuestion::new(&hold.asked, hold.pane))
    }

    /// The hold `id`, `None` once it ended.
    #[must_use]
    pub fn question(&self, id: &str) -> Option<&HeldQuestion> {
        self.held.iter().find(|hold| hold.id() == id)
    }

    /// Whether `token` came from a hold, live or ended.
    #[must_use]
    pub fn issued(&self, token: &str) -> bool {
        self.held.iter().any(|hold| hold.token == token) || self.finished.iter().any(|ended| ended.token == token)
    }

    /// The outcome of `id` for its hook's poll, which marks the hook alive; `None` for an id this book never held.
    pub fn result(&mut self, id: &str) -> Option<ControlAskResult> {
        let now = self.now();
        if let Some(hold) = self.held.iter_mut().find(|hold| hold.id() == id) {
            hold.polled = now;
            return Some(ControlAskResult::outcome(ControlAskOutcome::Pending));
        }
        self.finished
            .iter()
            .find(|ended| ended.id == id)
            .map(|ended| ended.result.clone())
    }

    /// The window that owns `id`, live or ended. This is no poll of the hook.
    #[must_use]
    pub fn window(&self, id: &str) -> Option<Uuid> {
        self.question(id).map(|hold| hold.window).or_else(|| {
            self.finished
                .iter()
                .find(|ended| ended.id == id)
                .map(|ended| ended.window)
        })
    }

    /// Resolves the hold `id` with a phone's pick. A hold whose hook stopped its polls takes none: nobody would read it.
    pub fn answer(&mut self, id: &str, button: &str, text: Option<&str>, selected: Option<&[String]>) -> HeldAnswer {
        let now = self.now();
        let Some(hold) = self.question(id).filter(|hold| !hold.lapsed(now)) else {
            return HeldAnswer::Ended;
        };
        let Some(result) = hold.asked.ask.validated_answer(button, text, selected) else {
            return HeldAnswer::Invalid;
        };
        self.finish(id, result, "a phone answered");
        HeldAnswer::Accepted
    }

    /// Ends the hold `id` for `reason`. Its agent then asks in its terminal. False when it is not held.
    pub fn cancel(&mut self, id: &str, reason: &str) -> bool {
        let held = self.question(id).is_some();
        self.finish(id, ControlAskResult::outcome(ControlAskOutcome::Cancelled), reason);
        held
    }

    /// Ends every hold on `pane` for `reason`.
    pub fn hand_back(&mut self, pane: Uuid, reason: &str) {
        self.cancel_where(reason, |hold| hold.pane == pane);
    }

    /// Ends every hold that `ends` picks, for `reason`.
    pub fn cancel_where(&mut self, reason: &str, ends: impl Fn(&HeldQuestion) -> bool) {
        let ids: Vec<String> = self
            .held
            .iter()
            .filter(|hold| ends(hold))
            .map(|hold| hold.id().to_owned())
            .collect();
        for id in ids {
            self.cancel(&id, reason);
        }
    }

    /// Registers that `viewer` shows `pane`, and hands back what the pane holds. False for a viewer already cleared.
    pub fn open(&mut self, viewer: &str, pane: Uuid) -> bool {
        let now = self.now();
        self.prune(now);
        if self.cleared.contains_key(viewer) {
            return false;
        }
        self.leases.insert(
            viewer.to_owned(),
            Lease {
                pane,
                expires: now + LEASE,
            },
        );
        self.hand_back(pane, "a phone opened the pane");
        true
    }

    /// Ends the lease of `viewer`, which cannot renew it any more.
    pub fn close(&mut self, viewer: &str) {
        let now = self.now();
        self.prune(now);
        self.leases.remove(viewer);
        self.cleared.insert(viewer.to_owned(), now + LEASE);
    }

    /// Ends the holds whose hook stopped its polls or whose deadline passed, and drops the leases that expired.
    pub fn sweep(&mut self) {
        let now = self.now();
        self.cancel_where("its hook stopped its polls or its time ran out", |hold| {
            hold.lapsed(now)
        });
        self.prune(now);
    }

    fn prune(&mut self, now: SystemTime) {
        self.leases.retain(|_, lease| lease.expires > now);
        self.cleared.retain(|_, until| *until > now);
    }

    fn finish(&mut self, id: &str, result: ControlAskResult, reason: &str) {
        let Some(index) = self.held.iter().position(|hold| hold.id() == id) else {
            return;
        };
        let hold = self.held.remove(index);
        tracing::info!(id, pane = %hold.pane, reason, "a held question ended");
        self.finished.push_back(Finished {
            id: id.to_owned(),
            result,
            window: hold.window,
            token: hold.token,
        });
        if self.finished.len() > RETAINED {
            self.finished.pop_front();
        }
    }
}

impl HeldQuestion {
    fn lapsed(&self, now: SystemTime) -> bool {
        self.asked.expired(now) || now.duration_since(self.polled).is_ok_and(|silent| silent > POLL_GRACE)
    }
}

#[cfg(test)]
#[path = "held_questions_tests.rs"]
mod tests;
