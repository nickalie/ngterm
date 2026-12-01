//! `msg.*` validation and app-global addressing (`ControlDispatcher+Messages.swift`, `ControlServer+Messages.swift`).

use std::collections::HashSet;
use std::time::SystemTime;

use ngterm_proto::command::MsgCmd;
use ngterm_proto::{Args, ControlResult, MessageRejection, MessageRejectionReason, Request};

use super::{Outcome, args_of};
use crate::Core;
use crate::error::ControlError;
use crate::messages::{MAX_BATCH, MessageAddress, MessagePaneError, MessageRecipient, validate_body};
use crate::persist::parse_uuid_string;
use crate::resolve::Resolver;

pub(crate) fn dispatch(core: &mut Core, command: MsgCmd, request: &Request) -> Outcome {
    let args = args_of(request);
    match command {
        MsgCmd::Send => send(core, args),
        MsgCmd::Read => {
            let reader = require_identity(core, args, "msg.read")?;
            Ok(core
                .library
                .messages
                .read(reader.pane, MAX_BATCH, args.ack == Some(true)))
        }
        MsgCmd::Ack => {
            let reader = require_identity(core, args, "msg.ack")?;
            let raw = args
                .ids
                .as_ref()
                .filter(|ids| !ids.is_empty())
                .ok_or_else(|| ControlError::rejected("msg.ack requires message ids"))?;
            let ids = raw
                .iter()
                .map(|id| {
                    parse_uuid_string(id).ok_or_else(|| ControlError::rejected(format!("invalid message id: {id}")))
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ControlResult {
                acked: Some(core.library.messages.ack(reader.pane, &ids)),
                ..ControlResult::default()
            })
        }
    }
}

fn resolve(core: &Core, text: &str, identity: bool) -> Result<MessageRecipient, ControlError> {
    Ok(resolve_pane(core, &MessageAddress::parse(text, identity)?)?)
}

/// The recipient `address` names; a failure to find its session is the resolver's error, with no detail.
fn resolve_pane(core: &Core, address: &MessageAddress<'_>) -> Result<MessageRecipient, MessagePaneError> {
    let target = Resolver::new(core.library()).session(Some(address.session), None)?;
    match core.library().store(target.window) {
        Some(store) => store.message_pane(target.session, address.pane),
        None => Err(MessagePaneError::not_live(target.session, address.pane)),
    }
}

fn require_identity(core: &Core, args: &Args, command: &str) -> Result<MessageRecipient, ControlError> {
    let text = args
        .identity
        .as_deref()
        .ok_or_else(|| ControlError::rejected(format!("{command} requires an identity: --as SESSION:PANE-ID")))?;
    resolve(core, text, true)
}

fn send(core: &mut Core, args: &Args) -> Outcome {
    let body = args
        .body
        .as_deref()
        .ok_or_else(|| ControlError::rejected("msg.send requires a body"))?;
    let addresses = args.recipients.as_deref().unwrap_or_default();
    let all = args.all == Some(true);
    if all && !addresses.is_empty() {
        return Err(ControlError::rejected("msg.send takes --to or --all, not both"));
    }
    if !all && addresses.is_empty() {
        return Err(ControlError::rejected("msg.send requires --to or --all"));
    }
    if !all && args.workspace.is_some() {
        return Err(ControlError::rejected("msg.send: --workspace narrows --all only"));
    }
    validate_body(body)?;
    let sender = args
        .identity
        .as_deref()
        .map(|identity| resolve(core, identity, true))
        .transpose()?;
    let (mut targets, mut rejected) = recipients(core, args, all)?;
    let mut seen = HashSet::new();
    targets.retain(|target| {
        (!all || sender.as_ref().is_none_or(|sender| target.pane != sender.pane)) && seen.insert(target.pane)
    });
    let from = sender.as_ref().map(|sender| sender.address.as_str());
    let now = crate::projection::epoch_seconds(SystemTime::now());
    let mut result = core.library.messages.send(body, from, &targets, now)?;
    rejected.extend(result.rejected.take().unwrap_or_default());
    result.rejected = Some(rejected);
    let delivered = result.delivered.clone().unwrap_or_default();
    let id = result.message_id.as_deref().unwrap_or_default();
    for target in targets.iter().filter(|target| delivered.contains(&target.address)) {
        let held = core.library.open_ids().into_iter().find_map(|window| {
            core.library
                .store_mut(window)
                .and_then(|store| store.emit_message_queued(id, from, target.pane))
        });
        if let (Some(session), Some(message)) = (held, parse_uuid_string(id)) {
            core.publish_message_queued(session, target.pane, from, message);
        }
    }
    Ok(result)
}

fn recipients(
    core: &Core,
    args: &Args,
    all: bool,
) -> Result<(Vec<MessageRecipient>, Vec<MessageRejection>), ControlError> {
    if all {
        let targets = if let Some(workspace) = &args.workspace {
            let target = Resolver::new(core.library()).workspace(Some(workspace), args.window.as_deref())?;
            core.library()
                .store(target.window)
                .map(|store| store.message_recipients(Some(target.workspace)))
                .unwrap_or_default()
        } else {
            core.library()
                .open_ids()
                .into_iter()
                .filter_map(|window| core.library().store(window))
                .flat_map(|store| store.message_recipients(None))
                .collect()
        };
        return Ok((targets, Vec::new()));
    }
    let mut targets = Vec::new();
    let mut rejected = Vec::new();
    for text in args.recipients.as_deref().unwrap_or_default() {
        let address = MessageAddress::parse(text, false)?;
        match resolve_pane(core, &address) {
            Ok(recipient) => targets.push(recipient),
            Err(error) => rejected.push(MessageRejection {
                address: text.clone(),
                reason: MessageRejectionReason::UnknownPane,
                detail: error.detail,
            }),
        }
    }
    Ok((targets, rejected))
}
