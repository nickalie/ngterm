//! `ngtermctl agent mail pi --wait | --ack ID...`: the mail of the Pi that runs in the pane, for the Pi extension
//! (`resources/agent-status/pi/ngterm-status.ts`). Pi has no hooks, so the extension starts these commands itself.
//!
//! `--wait` reads the mailbox and removes nothing. When mail waits, it prints one JSON line `{"ids": [...], "text":
//! "..."}` and exits 0. The text has the same form as the mail of Claude Code ([`render`]). The extension gives the
//! text to Pi as a user message. When a model answers that message, the extension runs `--ack` with the ids. Thus a
//! message that Pi refuses, or loses when it stops or changes its session, stays in the mailbox for the next delivery.
//! `--except` names the messages that the session of Pi has and no model answered: the waiter leaves them out.
//!
//! A waiter stops with no output when a newer waiter claims the pane, when the pane or the app is gone, when the other
//! end of its output is closed, and when the process that `--agent-pid` names ends (Pi on each system: on Windows a
//! PowerShell adapter is between the two).

use std::path::Path;
use std::time::Duration;

use ngterm_core::paths::Env;
use ngterm_proto::command::MsgCmd;
use ngterm_proto::{Args, BusMessage, Command, ControlResult, Request};
use serde_json::json;

use super::{Claim, LiveWaiting, Mail, READ_DEADLINE, parent_pid, poll_mail, render};
use crate::Failure;
use crate::client::{self, Reply};
use crate::outlet::Outlet;

/// The agent name of Pi on the command line.
pub(super) const NAME: &str = "pi";

/// The delay before the first read of a Pi waiter. The extension starts a waiter only when no mail is in flight.
const FIRST_READ_DELAY: Duration = Duration::ZERO;

pub(super) fn validate(wait: bool, ack: &[String]) -> Result<(), String> {
    match (wait, ack.is_empty()) {
        (true, true) | (false, false) => Ok(()),
        (false, true) => Err("pi takes mail with --wait or --ack".to_owned()),
        (true, false) => Err("--wait and --ack cannot be used together".to_owned()),
    }
}

pub(super) fn run(mail: &Mail, env: &dyn Env) -> Result<(), Failure> {
    let Some(identity) = mail.identity.resolve(env)? else {
        return Ok(()); // outside a pane: no mailbox to read
    };
    let socket = mail.options.socket_path(env);
    if !mail.ack.is_empty() {
        let reply = client::send_within(&socket, &ack_request(identity, mail.ack.clone()), READ_DEADLINE)?;
        return acked(&reply).map(|_| ());
    }
    if let Some(messages) = wait(&socket, &identity, mail.agent_pid, &mail.except) {
        println!("{}", output(&messages));
    }
    Ok(())
}

/// Waits for mail in the pane's mailbox, holding the pane's claim; `None` when the waiter must stop.
fn wait(socket: &Path, identity: &str, agent: Option<u32>, except: &[String]) -> Option<Vec<BusMessage>> {
    let claim = Claim::take(socket, identity);
    let mut waiting = LiveWaiting {
        socket: socket.to_owned(),
        request: peek_request(identity.to_owned(), except),
        claim: claim.as_ref(),
        parent: parent_pid(),
        agent,
        outlet: Outlet::Stdout,
    };
    let mail = poll_mail(&mut waiting, FIRST_READ_DELAY, peeked);
    if let Some(claim) = &claim {
        claim.release();
    }
    mail
}

/// The line that `--wait` prints: the ids to acknowledge later and the text for Pi.
fn output(messages: &[BusMessage]) -> serde_json::Value {
    let ids: Vec<&str> = messages.iter().map(|message| message.id.as_str()).collect();
    json!({"ids": ids, "text": render(messages)})
}

/// The `msg.read` that reads the pane's mailbox without the messages that `except` names, and removes nothing.
fn peek_request(identity: String, except: &[String]) -> Request {
    Request {
        cmd: Command::Msg(MsgCmd::Read),
        target: None,
        args: Some(Args {
            identity: Some(identity),
            ids: (!except.is_empty()).then(|| except.to_vec()),
            ..Args::default()
        }),
    }
}

/// The `msg.ack` that removes the messages that a model of Pi answered.
fn ack_request(identity: String, ids: Vec<String>) -> Request {
    Request {
        cmd: Command::Msg(MsgCmd::Ack),
        target: None,
        args: Some(Args {
            identity: Some(identity),
            ids: Some(ids),
            ..Args::default()
        }),
    }
}

fn result_of(reply: &Reply) -> Result<ControlResult, Failure> {
    let response = crate::events::typed(reply.response.clone())?;
    if !response.ok {
        return Err(Failure::Local(
            response.error.unwrap_or_else(|| "unknown error".to_owned()),
        ));
    }
    Ok(response.result.unwrap_or_default())
}

/// The messages that a read without removal found.
fn peeked(reply: &Reply) -> Result<Vec<BusMessage>, Failure> {
    Ok(result_of(reply)?.messages.unwrap_or_default())
}

/// The ids that an acknowledgement removed. An id that is already gone is not an error, as for `msg ack`.
fn acked(reply: &Reply) -> Result<Vec<String>, Failure> {
    Ok(result_of(reply)?.acked.unwrap_or_default())
}

#[cfg(test)]
mod tests;
