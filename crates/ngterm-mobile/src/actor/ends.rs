//! Asks the origin what the exit of a shown pane's attach means ([`crate::pane`]'s `ends.rs` has the rules): first the
//! session's stream, whose `ended` closes the session unseen, then the origin's `live list`.
//!
//! - A pane that runs attaches again.
//! - One listed not running is read [`READS`] times, [`PAUSE`] apart, before it ends: a restart ends the old program
//!   before it starts the new one.
//! - No answer, a refusal (the origin's app restarts) or an inventory that cannot tell ends nothing: the origin is asked
//!   again on the reconnect schedule.
//! - An origin whose CLI has no `live list` never tells, so the attach's own exit decides.
//! - A pane already shown exited is read once: it attaches again, or its session is gone, or it stays as it is.

use std::rc::Rc;

use ngterm_core::remote::ended_rows::{READS, UNANSWERED_PAUSE, live_inventory, runs, session_exists};
use ngterm_core::remote::origin_replies::{PAUSE, reply_of};
use ngterm_core::remote::reconnect::retry_delay;
use ngterm_core::remote::tree::RemoteCommandResult;
use tokio::sync::Notify;

use super::{OnMachine, State, listed, shown_name, with_skipped_app};
use crate::pane::{EndCheck, EndOutcome, Question};
use crate::presentation::CONNECTION_DOWN;
use crate::sessions;
use crate::transport::Transport;

/// What one read of the origin's `live list` tells of a pane.
enum Told {
    Runs,
    /// It does not run; `listed` is whether the origin can still have its session.
    Stopped {
        listed: bool,
    },
    /// Nothing, and why.
    Nothing(String),
    /// The origin's CLI has no such listing.
    Never,
}

/// Finds out what the exit of `check`'s pane means. A session its origin ended ends unseen. An origin that sends `ended`
/// is asked for one first: one queued ahead of its answer ends the session unseen ([`State::presented`]), and its answer
/// leaves it to [`ask`].
pub(super) fn check<T: Transport>(state: &Rc<State<T>>, check: EndCheck) {
    if state.presentations.borrow().ended(&check.machine_id, &check.session_id) {
        decide(state, check.key, EndOutcome::Ended);
        return;
    }
    if state.presentations.borrow_mut().ask_ended(check.clone()) {
        return;
    }
    ask(state, check);
}

/// Reads the origin's `live list` until it tells what the exit of `check`'s pane means.
pub(super) fn ask<T: Transport>(state: &Rc<State<T>>, check: EndCheck) {
    let Some(question) = state.panes.borrow().question(check.key) else {
        return;
    };
    let key = check.key;
    let hurry = Rc::new(Notify::new());
    let task = tokio::task::spawn_local(settle(Rc::clone(state), check, question, Rc::clone(&hurry)));
    state.panes.borrow_mut().asks(key, task.abort_handle(), hurry);
}

async fn settle<T: Transport>(state: Rc<State<T>>, check: EndCheck, question: Question, hurry: Rc<Notify>) {
    let (mut stopped, mut failures) = (0, 0);
    loop {
        match read(&state, &check, &question).await {
            Told::Runs => return decide(&state, check.key, EndOutcome::Runs),
            Told::Stopped { listed: false } => return conclude(&state, &check, true, EndOutcome::Gone).await,
            _ if question.shown_exited => return,
            Told::Never => return conclude(&state, &check, question.gone, EndOutcome::Exited).await,
            Told::Stopped { listed: true } => {
                stopped += 1;
                if stopped >= READS {
                    // not `live tree`, which leaves out a session whose panes do not run
                    let outcome = if question.gone {
                        EndOutcome::Missing
                    } else {
                        EndOutcome::Exited
                    };
                    return decide(&state, check.key, outcome);
                }
                failures = 0;
                unanswered(&state, check.key, None);
                tokio::time::sleep(PAUSE).await;
            }
            Told::Nothing(reason) => {
                stopped = 0;
                failures += 1;
                unanswered(&state, check.key, Some(reason));
                let pause = retry_delay(failures).max(UNANSWERED_PAUSE);
                if tokio::time::timeout(pause, hurry.notified()).await.is_ok() {
                    failures = 0;
                }
            }
        }
    }
}

async fn read<T: Transport>(state: &State<T>, check: &EndCheck, question: &Question) -> Told {
    let connection = state
        .connections
        .borrow()
        .get(&check.machine_id)
        .map(|link| Rc::clone(&link.connection));
    let Some(connection) = connection else {
        return Told::Nothing(CONNECTION_DOWN.to_owned());
    };
    let result = match sessions::live_list(&*connection, question.peer).await {
        Ok(result) => result,
        Err(reason) => return Told::Nothing(reason),
    };
    if result.refused_arguments() {
        return Told::Never;
    }
    let Some(inventory) = live_inventory(&result) else {
        return Told::Nothing(refusal(&result));
    };
    match runs(&inventory, &question.daemon) {
        Some(true) => Told::Runs,
        Some(false) => Told::Stopped {
            listed: session_exists(&inventory, &check.session_id) != Some(false),
        },
        None => Told::Nothing("the live session does not answer".to_owned()),
    }
}

/// Why `result` holds no inventory: the origin's own words, when it has any.
fn refusal(result: &RemoteCommandResult) -> String {
    let said = reply_of(result).and_then(|reply| reply.error);
    let said = said.as_deref().unwrap_or(&result.stderr);
    let line = said.lines().map(str::trim).rfind(|line| !line.is_empty());
    line.unwrap_or("no answer").to_owned()
}

/// Ends the pane. With `list`, the machine's listing is read first: a session it leaves out is gone, and `unread` is
/// what a listing that fails leaves.
async fn conclude<T: Transport>(state: &Rc<State<T>>, check: &EndCheck, list: bool, unread: EndOutcome) {
    let outcome = if list { relist(state, check).await } else { None };
    decide(state, check.key, outcome.unwrap_or(unread));
}

/// Whether the machine's listing still has the session, kept and reported as any other; `None` when it could not be read.
async fn relist<T: Transport>(state: &Rc<State<T>>, check: &EndCheck) -> Option<EndOutcome> {
    let link = state
        .connections
        .borrow()
        .get(&check.machine_id)
        .map(|link| OnMachine {
            connection: Rc::clone(&link.connection),
            host: shown_name(&link.machine),
        })?;
    let listing = state.begin_listing();
    let tree = sessions::list(&*link.connection, &link.host).await.ok()?;
    let tree = with_skipped_app(state, &check.machine_id, tree);
    let found = tree
        .apps()
        .any(|app| app.sessions.iter().any(|session| session.id == check.session_id));
    listed(state, &link, &check.machine_id, tree, listing.began);
    Some(if found { EndOutcome::Exited } else { EndOutcome::Gone })
}

fn unanswered<T: Transport>(state: &State<T>, key: u64, reason: Option<String>) {
    let events = state.panes.borrow_mut().unanswered(key, reason);
    state.emit_all(events);
}

fn decide<T: Transport>(state: &State<T>, key: u64, outcome: EndOutcome) {
    let events = state.panes.borrow_mut().end_checked(key, outcome);
    state.emit_all(events);
}
