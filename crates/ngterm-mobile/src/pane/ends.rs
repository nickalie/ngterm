//! What the exit of a shown pane's attach means, by desktop's rules ([`ngterm_core::remote::ended_rows`]): the attach
//! ends when the pane's program ends, but also when the origin restarts the pane, or moves its live sessions to another
//! server while its app restarts. The actor asks the origin (`actor/ends.rs`); here is what each answer does to the pane.
//!
//! - A pane its origin runs attaches again, attach-only. When it did so less than [`SETTLE`] ago, it waits the next delay
//!   of the reconnect schedule first. It shows no panel then: its origin answers.
//! - While the origin tells nothing, the pane shows the "reconnecting" panel, and a retry asks again at once.
//! - Only the origin's word ends the pane. One shown exited is asked about again when its session's stream connects again.

use std::rc::Rc;
use std::time::Duration;

use ngterm_core::live::lead::LeadAttachment;
use ngterm_core::remote::reconnect::retry_delay;
use ngterm_proto::RemotePeer;
use tokio::sync::Notify;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::{Handled, Note, PaneEnd, PaneNotice, Panes, Phase, Shown};
use crate::api::MobileEvent;
use crate::transport::Connection;

/// A pane that exits again this soon after its origin listed it running waits before it attaches (desktop's).
const SETTLE: Duration = Duration::from_secs(60);

/// A shown pane whose attach exited, which the actor asks its origin about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EndCheck {
    pub(crate) key: u64,
    pub(crate) machine_id: String,
    pub(crate) session_id: String,
}

/// What the origin told of a pane whose attach exited ([`Panes::end_checked`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndOutcome {
    /// Its program runs: the attach ended with a restart.
    Runs,
    /// Its program exited.
    Exited,
    /// The session's origin ended it for this app (its stream's `ended`): gone, and the app closes the session
    /// without a notice.
    Ended,
    /// The machine no longer has the session: gone, with the ended notice.
    Gone,
}

/// What to ask the origin about a pane whose attach exited ([`Panes::question`]).
#[derive(Debug, Clone)]
pub(crate) struct Question {
    pub(crate) daemon: String,
    /// The app that lists its session.
    pub(crate) peer: RemotePeer,
    /// See [`Exit::gone`].
    pub(crate) gone: bool,
}

/// How an attach exited.
#[derive(Debug, Clone, Default)]
pub(super) struct Exit {
    pub(super) code: Option<u32>,
    pub(super) signal: Option<String>,
    /// Its output ended with the gone guard's line or the attach client's own failure line.
    pub(super) gone: bool,
}

/// The task that asks a pane's origin; dropping it stops the task.
pub(super) struct Asking {
    task: AbortHandle,
    hurry: Rc<Notify>,
}

impl Drop for Asking {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// When a pane last attached again as its origin lists it running, and the waits in a row before that.
#[derive(Debug, Clone, Copy)]
pub(super) struct Followed {
    at: Instant,
    failures: u32,
}

impl<C> Shown<C> {
    /// Asks the origin again now, when the pane waits for an answer.
    pub(super) fn ask_now(&self) {
        if let Some(asking) = &self.asking {
            asking.hurry.notify_one();
        }
    }

    fn check(&self) -> EndCheck {
        EndCheck {
            key: self.key,
            machine_id: self.reference.machine_id.clone(),
            session_id: self.reference.session_id.clone(),
        }
    }
}

impl<C: Connection> Panes<C> {
    /// The attach exited: it attaches again at once when the origin already reported a respawn, else the origin is asked
    /// what the exit means, and nothing is reported yet.
    pub(super) fn exited(&mut self, index: usize, exit: Exit) -> Handled {
        let shown = &mut self.shown[index];
        let events = shown.leave();
        shown.phase = Phase::Checking;
        shown.lead = None;
        shown.exit = exit;
        if self.book.held(shown.local, shown.session) {
            let mut events = events;
            events.extend(self.attach(index, LeadAttachment::new(false), true));
            return events.into();
        }
        Handled {
            events,
            check: Some(self.shown[index].check()),
        }
    }

    /// What to ask the origin about the pane whose attach was `key`, while that is open.
    pub(crate) fn question(&self, key: u64) -> Option<Question> {
        let shown = &self.shown[self.checked(key)?];
        Some(Question {
            daemon: shown.daemon.clone(),
            peer: shown.endpoint.peer(),
            gone: shown.exit.gone,
        })
    }

    /// `task` asks the origin about the pane whose attach was `key`, its wait cut short through `hurry`.
    pub(crate) fn asks(&mut self, key: u64, task: AbortHandle, hurry: Rc<Notify>) {
        match self.checked(key) {
            Some(index) => self.shown[index].asking = Some(Asking { task, hurry }),
            None => task.abort(),
        }
    }

    /// The origin told nothing about the pane, for `reason`, or (`None`) answers again.
    pub(crate) fn unanswered(&mut self, key: u64, reason: Option<String>) -> Vec<MobileEvent> {
        let Some(index) = self.checked(key) else {
            return Vec::new();
        };
        let notice = reason.map(|reason| PaneNotice::Reconnecting { reason });
        self.shown[index].set_notice(notice).into_iter().collect()
    }

    /// What the origin told of the pane whose attach was `key`.
    pub(crate) fn end_checked(&mut self, key: u64, outcome: EndOutcome) -> Vec<MobileEvent> {
        let Some(index) = self.checked(key) else {
            return Vec::new();
        };
        if outcome == EndOutcome::Runs {
            return self.follow(index);
        }
        let shown = &mut self.shown[index];
        let mut events = shown.leave();
        let Exit { code, signal, .. } = shown.exit.clone();
        let (phase, end) = match outcome {
            EndOutcome::Exited => (Phase::Exited, PaneEnd::Exited { code, signal }),
            _ => (Phase::Gone, PaneEnd::Gone),
        };
        shown.phase = phase;
        events.push(shown.event(|pane| MobileEvent::PaneEnded { pane, end }));
        let notice = (outcome == EndOutcome::Gone).then_some(PaneNotice::Ended);
        events.extend(shown.set_notice(notice));
        if phase == Phase::Gone {
            let local = shown.local;
            self.book.prune(|kept, _| kept != local);
        }
        events
    }

    /// The stream of `session_id` connected: an origin back from a restart can run the panes shown exited, so each is to
    /// be asked about again, and the questions still open are asked now.
    pub(crate) fn stream_back(&mut self, machine_id: &str, session_id: &str) -> Vec<EndCheck> {
        let mut again = Vec::new();
        for shown in &mut self.shown {
            if !shown.is(machine_id, session_id) {
                continue;
            }
            shown.ask_now();
            if shown.phase == Phase::Exited {
                shown.phase = Phase::Checking;
                again.push(shown.check());
            }
        }
        again
    }

    fn checked(&self, key: u64) -> Option<usize> {
        self.by_key(key)
            .filter(|index| self.shown[*index].phase == Phase::Checking)
    }

    /// The origin runs the pane at `index`: it attaches again, at once or on the backoff.
    fn follow(&mut self, index: usize) -> Vec<MobileEvent> {
        let now = Instant::now();
        let notes = self.notes.clone();
        let shown = &mut self.shown[index];
        let lately = shown
            .followed
            .filter(|followed| now.saturating_duration_since(followed.at) < SETTLE);
        let Some(followed) = lately else {
            shown.followed = Some(Followed { at: now, failures: 0 });
            return self.attach(index, LeadAttachment::new(false), true);
        };
        let mut events = shown.leave();
        shown.phase = Phase::Waiting;
        events.extend(shown.set_notice(None));
        let failures = followed.failures + 1;
        let (delay, key) = (retry_delay(failures), shown.key);
        shown.followed = Some(Followed {
            at: now + delay,
            failures,
        });
        let retry = tokio::task::spawn_local(async move {
            tokio::time::sleep(delay).await;
            let _ = notes.send(Note::Retry(key));
        });
        shown.retry = Some(retry.abort_handle());
        events
    }
}
