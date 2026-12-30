//! `msg.*` validation and app-global addressing (`ControlDispatcher+Messages.swift`, `ControlServer+Messages.swift`).

use std::collections::HashSet;
use std::time::SystemTime;

use ngterm_proto::command::MsgCmd;
use ngterm_proto::{Args, ControlResult, ControlTree, MessageRejection, MessageRejectionReason, Request};
use uuid::Uuid;

use super::live::listing::after_listing;
use super::live::pin;
use super::{Outcome, args_of};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::live::probe::DaemonProbes;
use crate::messages::{MAX_BATCH, MessageAddress, MessagePane, MessagePaneError, MessageRecipient, validate_body};
use crate::model::AppStore;
use crate::pane_env::uuid_string;
use crate::persist::parse_uuid_string;
use crate::projection::{session_nodes, surface_pane_identity};
use crate::resolve::Resolver;

pub(crate) fn dispatch(core: &mut Core, command: MsgCmd, request: &Request) -> Outcome {
    let args = args_of(request);
    answer(core, command, args, args.recipients.as_deref().unwrap_or_default())
}

/// Starts a command that must list the live sessions first; `None` for one that answers now. It then reaches the panes
/// that it named before the wait.
pub(crate) fn begin(core: &mut Core, command: MsgCmd, request: &Request) -> Option<Dispatched> {
    if !lists(core, request) {
        return None;
    }
    let pinned = pin::pinned(core, request);
    let spelled = args_of(request).recipients.clone().unwrap_or_default();
    Some(after_listing(core, move |core, _served| {
        Dispatched::done(answer(core, command, args_of(&pinned), &spelled))
    }))
}

/// `spelled` has the recipients of `args` as the caller wrote them, for the rejections.
fn answer(core: &mut Core, command: MsgCmd, args: &Args, spelled: &[String]) -> Outcome {
    match command {
        MsgCmd::Send => send(core, args, spelled),
        MsgCmd::Read => {
            let reader = require_identity(core, args, "msg.read")?;
            let except = message_ids(args.ids.as_deref().unwrap_or_default())?;
            Ok(core
                .library
                .messages
                .read(reader.pane, MAX_BATCH, args.ack == Some(true), &except))
        }
        MsgCmd::Ack => {
            let reader = require_identity(core, args, "msg.ack")?;
            let raw = args
                .ids
                .as_ref()
                .filter(|ids| !ids.is_empty())
                .ok_or_else(|| ControlError::rejected("msg.ack requires message ids"))?;
            let ids = message_ids(raw)?;
            Ok(ControlResult {
                acked: Some(core.library.messages.ack(reader.pane, &ids)),
                ..ControlResult::default()
            })
        }
    }
}

/// `request` with ids for its workspace, its identity and the panes of its recipients; one that does not resolve stays.
pub(super) fn pinned(core: &Core, request: &Request) -> Request {
    let mut request = request.clone();
    let pinned = request.args.get_or_insert_default();
    let resolver = Resolver::new(core.library());
    if let Some(workspace) = &pinned.workspace
        && let Ok(target) = resolver.workspace(Some(workspace), pinned.window.as_deref())
    {
        pinned.workspace = Some(uuid_string(target.workspace));
        pinned.window = Some(uuid_string(target.window));
    }
    if let Some(address) = pinned
        .identity
        .as_deref()
        .and_then(|text| pinned_address(core, text, true))
    {
        pinned.identity = Some(address);
    }
    for recipient in pinned.recipients.iter_mut().flatten() {
        if let Some(address) = pinned_address(core, recipient, false) {
            *recipient = address;
        }
    }
    request
}

fn pinned_address(core: &Core, text: &str, identity: bool) -> Option<String> {
    let address = MessageAddress::parse(text, identity).ok()?;
    let target = Resolver::new(core.library())
        .session(Some(address.session), None)
        .ok()?;
    let session = core.library().store(target.window)?.session(target.session)?;
    let pane = match address.pane {
        MessagePane::Id(pane) => uuid_string(pane),
        MessagePane::Role(role) => session.pane_id_of(role)?,
    };
    Some(format!("{}:{pane}", uuid_string(target.session)))
}

/// Whether `request` reads the listing of the live sessions: for a pane it names that has no terminal here, or whose
/// mailbox has the leader of its live session on record.
fn lists(core: &Core, request: &Request) -> bool {
    let args = args_of(request);
    let probes = core.daemon_probes().dry();
    if let Some(identity) = args.identity.as_deref() {
        let _ = resolve(core, identity, true, &probes);
    }
    let named = args.recipients.as_deref().unwrap_or_default();
    let _ = recipients(core, args, named, args.all == Some(true), &probes);
    probes.asked()
}

fn message_ids(raw: &[String]) -> Result<Vec<Uuid>, ControlError> {
    raw.iter()
        .map(|id| parse_uuid_string(id).ok_or_else(|| ControlError::rejected(format!("invalid message id: {id}"))))
        .collect()
}

fn resolve(core: &Core, text: &str, identity: bool, probes: &DaemonProbes) -> Result<MessageRecipient, ControlError> {
    Ok(resolve_pane(core, &MessageAddress::parse(text, identity)?, probes)?)
}

/// The recipient `address` names; a failure to find its session is the resolver's error, with no detail.
fn resolve_pane(
    core: &Core,
    address: &MessageAddress<'_>,
    probes: &DaemonProbes,
) -> Result<MessageRecipient, MessagePaneError> {
    let target = Resolver::new(core.library()).session(Some(address.session), None)?;
    match core.library().store(target.window) {
        Some(store) => store.message_pane(target.session, address.pane, probes),
        None => Err(MessagePaneError::not_live(target.session, address.pane)),
    }
}

fn require_identity(core: &Core, args: &Args, command: &str) -> Result<MessageRecipient, ControlError> {
    let text = args
        .identity
        .as_deref()
        .ok_or_else(|| ControlError::rejected(format!("{command} requires an identity: --as SESSION:PANE-ID")))?;
    resolve(core, text, true, &core.daemon_probes())
}

fn send(core: &mut Core, args: &Args, spelled: &[String]) -> Outcome {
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
    let probes = core.daemon_probes();
    let sender = args
        .identity
        .as_deref()
        .map(|identity| resolve(core, identity, true, &probes))
        .transpose()?;
    let (mut targets, mut rejected) = recipients(core, args, spelled, all, &probes)?;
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
                .and_then(|store| store.emit_message_queued(id, from, target))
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
    spelled: &[String],
    all: bool,
    probes: &DaemonProbes,
) -> Result<(Vec<MessageRecipient>, Vec<MessageRejection>), ControlError> {
    if all {
        let targets = if let Some(workspace) = &args.workspace {
            let target = Resolver::new(core.library()).workspace(Some(workspace), args.window.as_deref())?;
            core.library()
                .store(target.window)
                .map(|store| store.message_recipients(Some(target.workspace), probes))
                .unwrap_or_default()
        } else {
            core.library()
                .open_ids()
                .into_iter()
                .filter_map(|window| core.library().store(window))
                .flat_map(|store| store.message_recipients(None, probes))
                .collect()
        };
        return Ok((targets, Vec::new()));
    }
    let mut targets = Vec::new();
    let mut rejected = Vec::new();
    for (text, spelled) in args.recipients.iter().flatten().zip(spelled) {
        let address = MessageAddress::parse(text, false)?;
        match resolve_pane(core, &address, probes) {
            Ok(recipient) => targets.push(recipient),
            Err(error) => rejected.push(MessageRejection {
                address: spelled.clone(),
                reason: MessageRejectionReason::UnknownPane,
                detail: error.detail,
            }),
        }
    }
    Ok((targets, rejected))
}

impl Core {
    /// Whether [`Core::project_mail_panes`] reads the listing of the live sessions for `store`.
    pub(crate) fn mail_probes_daemons(&self, store: &AppStore) -> bool {
        let probes = self.daemon_probes().dry();
        store.sessions().any(|session| {
            let _ = store.mail_panes(session, &probes);
            probes.asked()
        })
    }

    /// Gives the tree's surface with no terminal token the identity of a pane mail reaches (upstream's daemon-based
    /// `paneID` fallback): a split or scratch hidden since a Live relaunch, while its live session runs. The counts are
    /// read after the probe, as it can drop the mail of a live session that ended or was replaced (upstream's
    /// `livePanes(of:)` before its counts).
    pub(crate) fn project_mail_panes(&self, store: &AppStore, tree: &mut ControlTree) {
        let probes = self.daemon_probes();
        for (node, session) in session_nodes(store, tree) {
            let mail = store.mail_panes(session, &probes);
            for surface in node.surfaces.iter_mut().flatten() {
                let pane = surface_pane_identity(session, &surface.kind);
                if surface.pane_id.is_none()
                    && let Some(pane) = pane.filter(|pane| mail.iter().any(|(_, mail)| mail == pane))
                {
                    surface.pane_id = Some(uuid_string(pane));
                }
                surface.pending_messages = store.pending_messages(session, pane, surface.pane_id.as_deref());
            }
            let (_, scratch_pending) = store.scratch_mail(session);
            node.scratch_pending_messages = scratch_pending.and_then(|count| i64::try_from(count).ok());
        }
    }
}
