//! `ngtermctl agent mail pi --wait | --ack ID...`: the mail of the Pi that runs in the pane, for the Pi extension
//! (`resources/agent-status/pi/ngterm-status.ts`). Pi has no hooks, so the extension starts these commands itself.
//!
//! `--wait` reads the mailbox and removes nothing. When mail waits, it prints one JSON line `{"ids": [...], "text":
//! "..."}` and exits 0. The text has the same form as the mail of Claude Code ([`render`]). The extension gives the
//! text to Pi as a user message. When Pi records that message, the extension runs `--ack` with the ids. Thus a message
//! that Pi refuses, or loses when it stops, stays in the mailbox for the next delivery.
//!
//! A waiter stops with no output when a newer waiter claims the pane, when the pane or the app is gone, and when the
//! process that `--agent-pid` names ends (Pi on each system: on Windows a PowerShell adapter is between the two).

use std::path::Path;
use std::time::Duration;

use ngterm_core::paths::Env;
use ngterm_proto::command::MsgCmd;
use ngterm_proto::{Args, BusMessage, Command, ControlResult, Request};
use serde_json::json;

use super::{Claim, LiveWaiting, Mail, READ_DEADLINE, parent_pid, poll_mail, render};
use crate::Failure;
use crate::client::{self, Reply};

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
    if let Some(messages) = wait(&socket, &identity, mail.agent_pid) {
        println!("{}", output(&messages));
    }
    Ok(())
}

/// Waits for mail in the pane's mailbox, holding the pane's claim; `None` when the waiter must stop.
fn wait(socket: &Path, identity: &str, agent: Option<u32>) -> Option<Vec<BusMessage>> {
    let claim = Claim::take(socket, identity);
    let mut waiting = LiveWaiting {
        socket: socket.to_owned(),
        request: peek_request(identity.to_owned()),
        claim: claim.as_ref(),
        parent: parent_pid(),
        agent,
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

/// The `msg.read` that reads the pane's mailbox and removes nothing.
fn peek_request(identity: String) -> Request {
    Request {
        cmd: Command::Msg(MsgCmd::Read),
        target: None,
        args: Some(Args {
            identity: Some(identity),
            ..Args::default()
        }),
    }
}

/// The `msg.ack` that removes the messages Pi took.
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

/// Whether the process `pid` still runs.
#[cfg(unix)]
pub(super) fn process_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 only checks that the process exists and that this process may signal it.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether the process `pid` still runs.
#[cfg(windows)]
pub(super) fn process_alive(pid: u32) -> bool {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::Foundation::{FALSE, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    // SAFETY: plain arguments; a process that is gone fails the call.
    let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, FALSE, pid) };
    if raw.is_null() {
        return false;
    }
    // SAFETY: `raw` is the process handle just opened, owned by nothing else.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: the handle is open with the access a wait needs; a zero timeout only polls.
    (unsafe { WaitForSingleObject(process.as_raw_handle(), 0) }) == WAIT_TIMEOUT
}

#[cfg(test)]
mod tests;
