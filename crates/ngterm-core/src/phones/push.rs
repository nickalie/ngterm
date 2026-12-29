//! One alert to the paired phones for each waiting episode of a session (upstream's `PhonePush`): from its first held
//! question or its first `blocked` until it holds no question and is not blocked. While a machine is in use the alert
//! waits, and it goes out when none is, if the episode still runs. For [`REPEAT_QUIET`] after an alert of a session, only
//! a new held question alerts again.
//!
//! A block counts from the write of the status, and only in a pane that a phone can open. Thus the undo of a close
//! starts no episode, and a block of the scratch pane neither starts one nor extends that of a question. An episode with
//! a block that counts lasts until the session leaves `blocked`, also when the scratch pane takes the block.
//!
//! [`PhonePush`] is the book of the episodes. `crate::commands::phone_alerts` tells it what the sessions do, and a
//! frontend runs the [`AlertJob`]s off its main thread, because each one waits for the push relay.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::Serialize;
use unicode_segmentation::UnicodeSegmentation as _;
use uuid::Uuid;

use super::{AuthorizedPhones, PushBook};

/// How long the alert of a blocked session stays deliverable, in seconds.
const BLOCKED_LIFE: u64 = 600;
/// The most seconds that the relay keeps an alert deliverable.
const MAX_LIFE: u64 = 3600;
/// How long after an alert the next episode of its session stays quiet without a new question.
pub const REPEAT_QUIET: Duration = Duration::from_mins(10);
/// The most UTF-16 units of a name that the relay takes.
const NAME_LIMIT: usize = 64;
/// The most alerts sent at one time. An episode that comes past it stays quiet; one held back waits.
pub(crate) const IN_FLIGHT_LIMIT: usize = 8;
/// How often the alerts that wait for the user to leave each machine are tried again.
pub(crate) const AWAY_CHECK: Duration = Duration::from_secs(5);

/// The address of the push relay that this build sends alerts to; `None` in a build with none, which sends nothing.
/// `NGTERM_PUSH_RELAY` gives it when the build runs, for example `https://push.example.com`.
#[must_use]
pub fn relay_address() -> Option<&'static str> {
    usable_address(option_env!("NGTERM_PUSH_RELAY"))
}

fn usable_address(built: Option<&str>) -> Option<&str> {
    let address = built?.trim().trim_end_matches('/');
    address
        .strip_prefix("https://")
        .is_some_and(|host| !host.is_empty())
        .then_some(address)
}

/// What the relay takes for one registration (its `POST /push`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Alert {
    pub registration: String,
    pub host_name: String,
    pub session_name: String,
    pub window: Uuid,
    pub session: Uuid,
    pub pane: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    pub expires_in: u64,
}

/// What the relay said about one alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Sent,
    /// The phone will never take this registration again.
    Unregistered,
    Failed,
}

/// Sends one alert to the relay, and waits for its answer.
pub trait AlertSender: Send + Sync {
    fn send(&self, alert: &Alert) -> Answer;
}

/// Where the registrations and the paired phones are, and how an alert goes out.
#[derive(Clone)]
pub struct Delivery {
    pub book: PushBook,
    pub phones: AuthorizedPhones,
    pub sender: Arc<dyn AlertSender>,
}

/// An alert for each phone that has a registration.
#[derive(Clone)]
pub struct AlertJob {
    id: u64,
    alert: Alert,
    delivery: Delivery,
}

/// What became of an [`AlertJob`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlertOutcome {
    id: u64,
    sent: bool,
}

impl AlertJob {
    /// Sends the alert to each phone, one after the other, and drops the registrations that the relay refuses for good.
    #[must_use]
    pub fn run(self) -> AlertOutcome {
        AlertOutcome {
            id: self.id,
            sent: self.deliver(),
        }
    }

    /// Whether the relay took the alert for a phone.
    fn deliver(&self) -> bool {
        let Delivery { book, phones, sender } = &self.delivery;
        let reconciled = || {
            book.reconciled(phones)
                .inspect_err(|error| tracing::warn!(%error, "a phone alert has no registrations"))
                .unwrap_or_default()
        };
        let mut sent = false;
        for key in reconciled().into_keys() {
            // read again: a phone can go, or register again, while an earlier send waits
            let Some(registration) = reconciled().remove(&key) else {
                continue;
            };
            let alert = Alert {
                registration,
                ..self.alert.clone()
            };
            match sender.send(&alert) {
                Answer::Sent => sent = true,
                Answer::Unregistered => {
                    if let Err(error) = book.clear(&key, Some(&alert.registration)) {
                        tracing::warn!(%error, "a refused phone registration stays");
                    }
                }
                Answer::Failed => {}
            }
        }
        sent
    }
}

/// The pane that an alert opens on the phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) window: Uuid,
    pub(crate) session: Uuid,
    pub(crate) pane: Uuid,
    pub(crate) session_name: String,
    /// The question that the session holds for the phone list.
    pub(crate) question: Option<String>,
    pub(crate) expires: Option<SystemTime>,
}

/// What one session waits for now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Waits {
    pub(crate) session: Uuid,
    pub(crate) blocked: bool,
    /// Whether a phone can open the blocked pane.
    pub(crate) blocks_a_pane: bool,
    /// The ids of its held questions.
    pub(crate) questions: Vec<String>,
}

struct Episode {
    order: u64,
    /// A block that a phone could open started it or came during it, and the session is still blocked.
    blocked: bool,
    questions: Vec<String>,
    /// [`REPEAT_QUIET`] silenced it; a question that comes during it tries again.
    muted: bool,
    held_back: bool,
}

struct Sending {
    at: SystemTime,
    session: Uuid,
    question: Option<String>,
    /// Its session went away, so its outcome counts for no episode.
    forgotten: bool,
}

struct LastAlert {
    at: SystemTime,
    question: Option<String>,
}

/// See the module docs.
pub struct PhonePush {
    delivery: Delivery,
    host_name: String,
    now: Box<dyn Fn() -> SystemTime>,
    episodes: HashMap<Uuid, Episode>,
    /// The sessions that got the status `blocked` since the last [`PhonePush::follow`].
    new_blocks: HashSet<Uuid>,
    /// The last alert of each session that the relay took.
    last: HashMap<Uuid, LastAlert>,
    sending: HashMap<u64, Sending>,
    jobs: Vec<AlertJob>,
    counter: u64,
}

impl fmt::Debug for PhonePush {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PhonePush")
            .field("episodes", &self.episodes.len())
            .field("sending", &self.sending.len())
            .finish_non_exhaustive()
    }
}

impl PhonePush {
    /// A book with no episode. The phones show `host_name`, and `now` gives the time.
    #[must_use]
    pub fn new(delivery: Delivery, host_name: &str, now: Box<dyn Fn() -> SystemTime>) -> Self {
        Self {
            delivery,
            host_name: clipped(host_name),
            now,
            episodes: HashMap::new(),
            new_blocks: HashSet::new(),
            last: HashMap::new(),
            sending: HashMap::new(),
            jobs: Vec::new(),
            counter: 0,
        }
    }

    /// `session` got the status `blocked`. The next [`PhonePush::follow`] decides if that starts an episode.
    pub(crate) fn note_block(&mut self, session: Uuid) {
        self.new_blocks.insert(session);
    }

    /// Brings the episodes in line with `sessions`, all that the open windows have. Returns the sessions whose alert is
    /// due: a new episode, or a new question in a muted one. A session that is gone starts again without a quiet time.
    pub(crate) fn follow(&mut self, sessions: &[Waits]) -> Vec<Uuid> {
        let present: HashSet<Uuid> = sessions.iter().map(|waits| waits.session).collect();
        self.episodes.retain(|session, _| present.contains(session));
        self.last.retain(|session, _| present.contains(session));
        for sending in self.sending.values_mut() {
            sending.forgotten |= !present.contains(&sending.session);
        }
        let new_blocks = std::mem::take(&mut self.new_blocks);
        let due = sessions.iter().filter(|waits| {
            let newly_blocked = waits.blocks_a_pane && new_blocks.contains(&waits.session);
            self.follow_one(waits, newly_blocked)
        });
        due.map(|waits| waits.session).collect::<Vec<_>>()
    }

    fn follow_one(&mut self, waits: &Waits, newly_blocked: bool) -> bool {
        let Some(episode) = self.episodes.get_mut(&waits.session) else {
            let starts = newly_blocked || !waits.questions.is_empty();
            if starts {
                self.counter += 1;
                let episode = Episode {
                    order: self.counter,
                    blocked: newly_blocked,
                    questions: waits.questions.clone(),
                    muted: false,
                    held_back: false,
                };
                self.episodes.insert(waits.session, episode);
            }
            return starts;
        };
        episode.blocked = waits.blocked && (episode.blocked || newly_blocked);
        if !episode.blocked && waits.questions.is_empty() {
            self.episodes.remove(&waits.session);
            return false;
        }
        let asked = waits.questions.iter().any(|id| !episode.questions.contains(id));
        episode.questions.clone_from(&waits.questions);
        asked && std::mem::take(&mut episode.muted)
    }

    /// Keeps the alert of `session` until no machine is in use.
    pub(crate) fn hold_back(&mut self, session: Uuid) {
        if let Some(episode) = self.episodes.get_mut(&session) {
            episode.held_back = true;
        }
    }

    /// Whether an alert waits for the user to leave each machine.
    pub(crate) fn holds_back(&self) -> bool {
        self.episodes.values().any(|episode| episode.held_back)
    }

    /// Takes the oldest alerts held back, as many as can be sent now.
    pub(crate) fn release(&mut self) -> Vec<Uuid> {
        let room = IN_FLIGHT_LIMIT.saturating_sub(self.sending.len());
        let mut waiting: Vec<(&Uuid, &mut Episode)> = self
            .episodes
            .iter_mut()
            .filter(|(_, episode)| episode.held_back)
            .collect();
        waiting.sort_by_key(|(_, episode)| episode.order);
        waiting
            .into_iter()
            .take(room)
            .map(|(session, episode)| {
                episode.held_back = false;
                *session
            })
            .collect()
    }

    /// Queues the alert for `target`, unless it repeats a recent one or too many are on their way.
    pub(crate) fn announce(&mut self, target: Target) {
        if self.sending.len() >= IN_FLIGHT_LIMIT {
            return;
        }
        let now = (self.now)();
        if self.repeats(&target, now) {
            if let Some(episode) = self.episodes.get_mut(&target.session) {
                episode.muted = true;
            }
            return;
        }
        let left = |expires: SystemTime| expires.duration_since(now).unwrap_or_default().as_secs();
        self.counter += 1;
        let id = self.counter;
        self.jobs.push(AlertJob {
            id,
            alert: Alert {
                registration: String::new(),
                host_name: self.host_name.clone(),
                session_name: clipped(&target.session_name),
                window: target.window,
                session: target.session,
                pane: target.pane,
                question: target.question.clone(),
                expires_in: target.expires.map_or(BLOCKED_LIFE, left).clamp(1, MAX_LIFE),
            },
            delivery: self.delivery.clone(),
        });
        self.sending.insert(
            id,
            Sending {
                at: now,
                session: target.session,
                question: target.question,
                forgotten: false,
            },
        );
    }

    fn repeats(&self, target: &Target, now: SystemTime) -> bool {
        let covers = |question: &Option<String>| target.question.is_none() || target.question == *question;
        let on_its_way = self
            .sending
            .values()
            .any(|sending| !sending.forgotten && sending.session == target.session && covers(&sending.question));
        on_its_way
            || self
                .last
                .get(&target.session)
                .is_some_and(|last| is_recent(last.at, now) && covers(&last.question))
    }

    /// The alerts to send now.
    pub(crate) fn take_jobs(&mut self) -> Vec<AlertJob> {
        std::mem::take(&mut self.jobs)
    }

    /// Records what became of a job. Only an alert that the relay took starts the quiet time of its session.
    pub(crate) fn record(&mut self, outcome: AlertOutcome) {
        let Some(sending) = self.sending.remove(&outcome.id) else {
            return;
        };
        let newer = self.last.get(&sending.session).is_some_and(|last| last.at > sending.at);
        if outcome.sent && !sending.forgotten && !newer {
            let alert = LastAlert {
                at: sending.at,
                question: sending.question,
            };
            self.last.insert(sending.session, alert);
        }
    }
}

/// Whether an alert of `at` still keeps its session quiet. A clock that went back ends the quiet time.
fn is_recent(at: SystemTime, now: SystemTime) -> bool {
    now.duration_since(at).is_ok_and(|age| age < REPEAT_QUIET)
}

/// `name` as the relay takes it: a space for each control character, cut between characters to [`NAME_LIMIT`].
fn clipped(name: &str) -> String {
    let mut out = String::new();
    let mut units = 0;
    for cluster in name.graphemes(true) {
        let clean = if cluster.chars().any(char::is_control) {
            " "
        } else {
            cluster
        };
        units += clean.encode_utf16().count();
        if units > NAME_LIMIT {
            break;
        }
        out.push_str(clean);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() { "ngterm" } else { trimmed }.to_owned()
}

#[cfg(test)]
#[path = "push_tests.rs"]
mod tests;
