//! What the exit of a shown pane's attach means, by desktop's rules ([`ngterm_core::remote::ended_rows`]): the attach
//! ends when the pane's program ends, but also when the origin restarts the pane, or moves its live sessions to another
//! server while its app restarts. The actor asks the origin (`actor/ends.rs`); here is what each answer does to the pane.
//!
//! - The origin's `live list` decides, never `live tree`, which leaves out a session whose panes do not run.
//! - A respawn that the origin reports only makes the app ask at once, unlike on desktop, where it attaches the pane: it
//!   can be of the program that just ended. An attach that comes before the new program makes a session of the gone guard
//!   under the pane's name, which the origin's own attach then joins and ends with.
//! - An origin whose CLI has no `live list` cannot tell: a reported respawn attaches the pane again, else the attach's
//!   own exit decides at once. Only there `live tree` tells if an attach that found no live session lost its session.
//! - A pane that runs attaches again, attach-only, and takes back the lead it had as after a lost link. When it did so
//!   before and its last attach began less than [`SETTLE`] ago, it waits the next delay of the reconnect schedule
//!   first, unless the origin reported a respawn. It shows no panel then, while its machine is connected: its origin
//!   answers.
//! - A pane that does not run is read a few times before it shows its exit: a restart ends the old program before it
//!   starts the new one.
//! - While the origin tells nothing, the pane shows the "reconnecting" panel, and a retry asks again at once.
//! - A pane shown exited is read once when its session's stream connects again, and changes only when it runs or its
//!   session is gone. After a reported respawn it is read until the origin tells, and shows no panel meanwhile.

use std::rc::Rc;

use ngterm_core::remote::reconnect::{SETTLE, retry_delay};
use ngterm_core::remote::respawn::Entry;
use ngterm_proto::RemotePeer;
use tokio::sync::Notify;
use tokio::task::AbortHandle;
use uuid::Uuid;

use super::{Handled, PaneEnd, PaneNotice, Panes, Phase, Shown};
use crate::api::MobileEvent;
use crate::transport::Connection;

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
    /// The machine has the session, but the attach found no live session of it: exited, with the ended notice. The pane
    /// attaches again when its origin runs it.
    Missing,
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
    /// The app already shows that its program exited.
    pub(crate) shown_exited: bool,
    /// The origin reported a respawn that no attach followed yet, of this program or of the next one.
    pub(crate) respawned: bool,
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

impl<C> Shown<C> {
    /// Asks the origin again now, when the pane waits for an answer.
    pub(super) fn ask_now(&self) {
        if let Some(asking) = &self.asking {
            asking.hurry.notify_one();
        }
    }

    /// Whether its attach exited and its session is not known to be gone: what the origin tells can still change it.
    fn attach_exited(&self) -> bool {
        matches!(self.phase, Phase::Checking | Phase::Exited)
    }

    /// What to ask the origin about its exited attach now, also when it already waits to attach again.
    pub(super) fn check_again(&mut self) -> EndCheck {
        if self.phase == Phase::Waiting {
            if let Some(retry) = self.retry.take() {
                retry.abort();
            }
            self.phase = Phase::Checking;
        }
        self.check()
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
    /// The attach exited: the origin is asked what the exit means, and nothing is reported yet.
    pub(super) fn exited(&mut self, index: usize, exit: Exit) -> Handled {
        let shown = &mut self.shown[index];
        let events = shown.leave();
        self.progress.push((shown.reference.clone(), None));
        shown.phase = Phase::Checking;
        shown.exited_lead = shown.lead.take().and_then(|lead| lead.reclaim_after_drop());
        shown.exit = exit;
        self.book.held(shown.local, shown.session);
        Handled {
            events,
            check: Some(self.shown[index].check()),
        }
    }

    /// What to ask the origin about the pane whose attach was `key`, while it is not attached and not gone.
    pub(crate) fn question(&self, key: u64) -> Option<Question> {
        let shown = &self.shown[self.checked(key)?];
        Some(Question {
            daemon: shown.daemon.clone(),
            peer: shown.endpoint.peer(),
            gone: shown.exit.gone,
            shown_exited: shown.phase == Phase::Exited,
            respawned: self.respawned(shown.local),
        })
    }

    fn respawned(&self, local: Uuid) -> bool {
        self.book.entry(local).is_some_and(Entry::due)
    }

    /// `task` asks the origin about the pane whose attach was `key`, its wait cut short through `hurry`.
    pub(crate) fn asks(&mut self, key: u64, task: AbortHandle, hurry: Rc<Notify>) {
        match self.checked(key) {
            Some(index) => self.shown[index].asking = Some(Asking { task, hurry }),
            None => task.abort(),
        }
    }

    /// The origin told nothing about the pane, for `reason`, or (`None`) answers again. A pane shown exited stays as it
    /// is.
    pub(crate) fn unanswered(&mut self, key: u64, reason: Option<String>) -> Vec<MobileEvent> {
        let Some(index) = self.checked(key) else {
            return Vec::new();
        };
        if self.shown[index].phase == Phase::Exited {
            return Vec::new();
        }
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
        if matches!(outcome, EndOutcome::Exited | EndOutcome::Missing) && shown.phase == Phase::Exited {
            return Vec::new();
        }
        let mut events = shown.leave();
        let Exit { code, signal, .. } = shown.exit.clone();
        let (phase, end) = match outcome {
            EndOutcome::Exited | EndOutcome::Missing => (Phase::Exited, PaneEnd::Exited { code, signal }),
            _ => (Phase::Gone, PaneEnd::Gone),
        };
        shown.phase = phase;
        events.push(shown.event(|pane| MobileEvent::PaneEnded { pane, end }));
        let ended = matches!(outcome, EndOutcome::Gone | EndOutcome::Missing);
        let notice = ended.then_some(PaneNotice::Ended);
        events.extend(shown.set_notice(notice));
        if phase == Phase::Gone {
            let local = shown.local;
            self.book.prune(|kept, _| kept != local);
        }
        events
    }

    /// The stream of `session_id` connected: an origin back from a restart can run the panes shown exited, so each is to
    /// be asked about again, and the questions still open are asked now.
    pub(crate) fn stream_back(&self, machine_id: &str, session_id: &str) -> Vec<EndCheck> {
        let of_session = self.shown.iter().filter(|shown| shown.is(machine_id, session_id));
        of_session
            .inspect(|shown| shown.ask_now())
            .filter(|shown| shown.phase == Phase::Exited)
            .map(Shown::check)
            .collect()
    }

    /// The keys of `session_id`'s panes whose attach exited, which an `ended` of the session makes gone.
    pub(crate) fn exited_panes(&self, machine_id: &str, session_id: &str) -> Vec<u64> {
        self.shown
            .iter()
            .filter(|shown| shown.is(machine_id, session_id) && shown.attach_exited())
            .map(|shown| shown.key)
            .collect()
    }

    fn checked(&self, key: u64) -> Option<usize> {
        self.by_key(key).filter(|index| self.shown[*index].attach_exited())
    }

    /// The origin runs the pane at `index`: it attaches again, at once or on the backoff.
    fn follow(&mut self, index: usize) -> Vec<MobileEvent> {
        let notes = self.notes.clone();
        let respawned = self.respawned(self.shown[index].local);
        let shown = &mut self.shown[index];
        let waits = if !respawned && shown.attached_at.elapsed() < SETTLE {
            shown.follows
        } else {
            0
        };
        shown.follows = waits + 1;
        if waits == 0 {
            let lead = shown.reattachment();
            return self.attach(index, lead, true);
        }
        let mut events = shown.leave();
        shown.phase = Phase::Waiting;
        events.extend(shown.set_notice(None));
        shown.retry_after(retry_delay(waits), notes);
        events
    }
}
