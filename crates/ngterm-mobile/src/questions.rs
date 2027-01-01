//! The agents' questions that a machine holds for its phones (upstream's `ios/App/Asks` and
//! `ios/App/Terminal/QuestionPresence.swift`). A question arrives with its session's row
//! ([`crate::sessions::RemoteSession::question`]).
//!
//! - **The answer** goes through `ngtermctl question answer`, on its standard input. The machine takes one answer.
//! - **The presence** (`ngtermctl question presence`) tells the machine which panes the phone shows: a question there
//!   stays in the terminal, and one already held goes back to it. The machine keeps such a mark for 30 seconds, so the
//!   core renews it while the pane is shown, and clears it after.

#[cfg(test)]
pub(crate) mod tests;

use std::time::Duration;

use ngterm_core::catalog::frames::CatalogQuestion;
use ngterm_core::pane_env::uuid_string;
use ngterm_core::remote::frames::PresentationAskAnswer;
use ngterm_core::remote::origin::OriginForm;
use ngterm_core::remote::ssh::control_tail;
use ngterm_core::remote::tree::RemoteCommandResult;
use ngterm_proto::Response;
use serde_json::Value;

use crate::presentation::{AskReply, RemoteAsk};

/// How long an answer or a presence call may take.
pub const DEADLINE: Duration = Duration::from_secs(8);

/// How often a pane's presence is renewed.
pub const RENEWAL: Duration = Duration::from_secs(10);

/// The next try after a presence call that the machine did not acknowledge.
pub const RETRY: Duration = Duration::from_secs(2);

/// How long a suspend waits for the presence clears.
pub const CLEAR_LIMIT: Duration = Duration::from_secs(2);

/// A question that a machine holds for the phones.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HeldQuestion {
    /// Its id is what [`crate::MobileCore::answer_question`] names it by.
    pub ask: RemoteAsk,
    /// The pane whose agent asked.
    pub pane_id: String,
    /// When the machine gives it back to the terminal, in milliseconds since the epoch.
    pub expires_ms: Option<i64>,
    /// The text around the question.
    pub context: Option<String>,
}

impl From<&CatalogQuestion> for HeldQuestion {
    fn from(question: &CatalogQuestion) -> Self {
        Self {
            ask: question.ask.clone().into(),
            pane_id: uuid_string(question.pane),
            expires_ms: question.expires.map(milliseconds),
            context: question.context.clone().filter(|text| !text.is_empty()),
        }
    }
}

/// `seconds` since the epoch, in milliseconds.
#[must_use]
#[expect(clippy::cast_possible_truncation, reason = "the cast saturates")]
pub fn milliseconds(seconds: f64) -> i64 {
    (seconds * 1000.0).round() as i64
}

/// What a machine said of an answer.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum QuestionOutcome {
    Accepted,
    /// It was answered elsewhere, went back to the terminal, or expired.
    Ended,
    /// No reply came: the answer may have arrived.
    Unanswered,
    Failed {
        reason: String,
    },
}

impl QuestionOutcome {
    /// The outcome's name, for the log.
    #[must_use]
    pub fn class(&self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Ended => "ended",
            Self::Unanswered => "unanswered",
            Self::Failed { .. } => "failed",
        }
    }
}

/// The line that answers the question of `pane_id`; the answer goes on its standard input.
#[must_use]
pub fn answer_line(form: OriginForm, pane_id: &str) -> String {
    control_tail(form, &["question", "answer", "--pane-id", pane_id])
}

/// The answer `reply` to `question`, as the machine reads it.
#[must_use]
pub fn answer_body(question: &CatalogQuestion, reply: AskReply) -> Vec<u8> {
    let answer = PresentationAskAnswer {
        id: question.ask.id.clone(),
        owner: question.ask.owner,
        button: reply.button,
        text: reply.text,
        selected: reply.selected,
        offer: question.ask.offer,
    };
    serde_json::to_vec(&answer).unwrap_or_default()
}

/// What `result`, an answer's run, says. A reply counts also when the exit status was lost after it.
#[must_use]
pub fn answered(result: &RemoteCommandResult) -> QuestionOutcome {
    match reply(result) {
        Some(reply) if reply.ok => QuestionOutcome::Accepted,
        Some(Response { error: Some(error), .. }) if error == "question ended" => QuestionOutcome::Ended,
        _ if result.status < 0 => QuestionOutcome::Unanswered,
        reply => QuestionOutcome::Failed {
            reason: reply
                .and_then(|reply| reply.error)
                .unwrap_or_else(|| "the machine refused the answer".to_owned()),
        },
    }
}

/// The line that marks `pane_id` shown by `viewer`, or clears that mark.
#[must_use]
pub fn presence_line(form: OriginForm, pane_id: &str, viewer: &str, close: bool) -> String {
    let mut words = vec!["question", "presence", "--pane-id", pane_id, "--viewer", viewer];
    if close {
        words.push("--close");
    }
    control_tail(form, &words)
}

/// Whether the machine keeps the pane's questions in the terminal: it says so, or it holds no questions at all. An
/// exit status alone proves nothing, as an older CLI there refuses the command before the app sees it.
#[must_use]
pub fn kept(result: &RemoteCommandResult) -> bool {
    let Some(reply) = reply(result).filter(|_| result.status >= 0) else {
        return false;
    };
    reply.ok
        || reply.error.is_some_and(|error| {
            error == "question.presence is not served by this ngterm"
                || (error.starts_with("invalid request") && error.contains("question.presence"))
        })
}

fn reply(result: &RemoteCommandResult) -> Option<Response<Value>> {
    let line = result.stdout.lines().rfind(|line| !line.trim().is_empty())?;
    serde_json::from_str(line).ok()
}
