//! The pairings on the actor ([`crate::pairing`]), one for each machine id. A suspend stops a pairing and the resume
//! starts it again; a cancel, or another pairing with the same id, ends it, and nothing is pinned after that.

use std::collections::HashMap;
use std::rc::Rc;

use ngterm_core::phones::PairingCode;
use tokio::sync::oneshot;
use tokio::task::AbortHandle;

use super::State;
use crate::api::{MobileError, MobileEvent};
use crate::applog::tag;
use crate::note;
use crate::pairing::{self, Attempt, PairingOutcome, PairingRequest};
use crate::transport::Transport;

pub(super) type Reply = oneshot::Sender<Result<PairingOutcome, MobileError>>;

#[derive(Default)]
pub(super) struct Pairings {
    runs: HashMap<String, Run>,
    /// The host key that each machine id's first login verified, with the code of that login: a retry holds to it.
    verified: HashMap<String, (PairingCode, String)>,
    last: u64,
}

struct Run {
    number: u64,
    request: PairingRequest,
    code: PairingCode,
    /// Taken by the answer.
    reply: Option<Reply>,
    /// `None` while the core is suspended.
    task: Option<AbortHandle>,
}

impl Run {
    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts the pairing that `request` asks for, unless its answer is known at once.
pub(super) fn pair<T: Transport>(state: &Rc<State<T>>, request: PairingRequest, reply: Reply) {
    let id = request.machine_id.clone();
    note!(INFO, tag::LINK, "pairing asked", machine = id.as_str());
    end(state, &id);
    let Some(code) = PairingCode::parse(&request.code) else {
        return answer(&id, reply, PairingOutcome::NotACode);
    };
    if let Some(label) = pairing::duplicate(&request.machines, &code) {
        return answer(&id, reply, PairingOutcome::Duplicate { label });
    }
    {
        let mut pairings = state.pairings.borrow_mut();
        if pairings.verified.get(&id).is_some_and(|(earlier, _)| *earlier != code) {
            pairings.verified.remove(&id);
        }
        let run = Run {
            number: 0,
            request,
            code,
            reply: Some(reply),
            task: None,
        };
        pairings.runs.insert(id.clone(), run);
    }
    start(state, &id);
}

/// Cancels the pairing of `machine_id`, and forgets the host key that it verified.
pub(super) fn cancel<T: Transport>(state: &State<T>, machine_id: &str) {
    note!(INFO, tag::LINK, "pairing cancelled", machine = machine_id);
    end(state, machine_id);
    state.pairings.borrow_mut().verified.remove(machine_id);
}

pub(super) fn suspend<T: Transport>(state: &State<T>) {
    for run in state.pairings.borrow_mut().runs.values_mut() {
        run.stop();
    }
}

pub(super) fn resume<T: Transport>(state: &Rc<State<T>>) {
    let stopped: Vec<String> = state
        .pairings
        .borrow()
        .runs
        .iter()
        .filter(|(_, run)| run.task.is_none())
        .map(|(id, _)| id.clone())
        .collect();
    for machine_id in stopped {
        start(state, &machine_id);
    }
}

fn end<T: Transport>(state: &State<T>, machine_id: &str) {
    let run = state.pairings.borrow_mut().runs.remove(machine_id);
    if let Some(reply) = run.and_then(|mut run| run.reply.take()) {
        // a caller that stopped waiting has nothing to be told
        let _ = reply.send(Err(MobileError::Cancelled));
    }
}

fn answer(machine_id: &str, reply: Reply, outcome: PairingOutcome) {
    note!(
        INFO,
        tag::LINK,
        "pairing ended",
        machine = machine_id,
        outcome = outcome.class()
    );
    let _ = reply.send(Ok(outcome));
}

fn start<T: Transport>(state: &Rc<State<T>>, machine_id: &str) {
    let mut pairings = state.pairings.borrow_mut();
    pairings.last += 1;
    let number = pairings.last;
    if let Some(run) = pairings.runs.get_mut(machine_id) {
        run.number = number;
        let work = attempt(Rc::clone(state), run.request.clone(), run.code.clone(), number);
        run.task = Some(tokio::task::spawn_local(work).abort_handle());
    }
}

async fn attempt<T: Transport>(state: Rc<State<T>>, request: PairingRequest, code: PairingCode, number: u64) {
    let id = request.machine_id.as_str();
    let known = state.pairings.borrow().verified.get(id).map(|(_, key)| key.clone());
    let known = known.or_else(|| state.transport.pinned_host_key(id));
    let step = |step| {
        state.emit(MobileEvent::Pairing {
            machine_id: id.to_owned(),
            step,
        });
    };
    let verified = |host_key: &str| {
        let mut pairings = state.pairings.borrow_mut();
        pairings
            .verified
            .insert(id.to_owned(), (code.clone(), host_key.to_owned()));
    };
    let attempt = Attempt {
        transport: &state.transport,
        request: &request,
        code: &code,
        timing: pairing::Timing::default(),
        step: &step,
        verified: &verified,
    };
    let paired = attempt.run(known).await;
    let reply = {
        let mut pairings = state.pairings.borrow_mut();
        let run = pairings.runs.get_mut(id).filter(|run| run.number == number);
        let reply = run.and_then(|run| {
            // this task ends by itself
            run.task = None;
            run.reply.take()
        });
        if reply.is_some() {
            pairings.runs.remove(id);
        }
        reply
    };
    // nothing is pinned for a caller that stopped waiting
    let Some(reply) = reply.filter(|reply| !reply.is_closed()) else {
        return;
    };
    let outcome = match paired {
        Ok(host_key) => {
            state.transport.pin_host_key(id, &host_key);
            state.pairings.borrow_mut().verified.remove(id);
            PairingOutcome::Paired {
                machine: pairing::paired_machine(&request, &code),
            }
        }
        Err(outcome) => *outcome,
    };
    answer(id, reply, outcome);
}
