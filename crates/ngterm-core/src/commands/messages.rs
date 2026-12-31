//! `msg.*` validation and app-global addressing (`ControlDispatcher+Messages.swift`, `ControlServer+Messages.swift`).

use std::collections::HashSet;
use std::time::SystemTime;

use ngterm_proto::command::MsgCmd;
use ngterm_proto::{Args, ControlResult, ControlTree, MessageRejection, MessageRejectionReason, Request};
use uuid::Uuid;

use super::live::listing::{Panes, after_listing};
use super::{Outcome, args_of};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::live::probe::DaemonProbes;
use crate::messages::{
    MAX_BATCH, MessageAddress, MessagePane, MessagePaneError, MessageRecipient, TakenMail, validate_body,
};
use crate::model::AppStore;
use crate::pane_env::uuid_string;
use crate::persist::parse_uuid_string;
use crate::projection::{session_nodes, surface_pane_identity};
use crate::resolve::{Resolver, WorkspaceTarget};

/// What a request names. It is found one time, when the request comes: the selection and the panes can change while it
/// waits for a listing. A part that names nothing keeps its refusal.
struct Named {
    identity: Option<Result<NamedPane, ControlError>>,
    workspace: Option<Result<WorkspaceTarget, ControlError>>,
    /// Each recipient as the caller wrote it, for its rejection; `None` for one whose session does not resolve.
    recipients: Result<Vec<(String, Option<NamedPane>)>, ControlError>,
}

/// A pane of a session. It stays a role if no pane has that role when the request comes, and mail then reaches no pane.
struct NamedPane {
    session: Uuid,
    pane: MessagePane,
}

impl Named {
    fn find(core: &Core, args: &Args) -> Self {
        let pane = |text: &str| NamedPane::find(core, &MessageAddress::parse(text, true)?);
        let recipient = |text: &String| {
            let address = MessageAddress::parse(text, false)?;
            Ok((text.clone(), NamedPane::find(core, &address).ok()))
        };
        let resolver = Resolver::new(core.library());
        Self {
            identity: args.identity.as_deref().map(pane),
            workspace: args
                .workspace
                .as_deref()
                .map(|workspace| resolver.workspace(Some(workspace), args.window.as_deref())),
            recipients: args.recipients.iter().flatten().map(recipient).collect(),
        }
    }

    /// The mailboxes that `command` changes.
    fn mailboxes(&self, command: MsgCmd, all: bool) -> Panes {
        let id = |named: &NamedPane| match named.pane {
            MessagePane::Id(id) => Some(id),
            MessagePane::Role(_) => None,
        };
        if command != MsgCmd::Send {
            return Panes::Named(self.identity.iter().flatten().filter_map(id).collect());
        }
        if all {
            return Panes::All;
        }
        let recipients = self.recipients.iter().flatten();
        Panes::Named(recipients.filter_map(|(_, named)| id(named.as_ref()?)).collect())
    }
}

impl NamedPane {
    fn find(core: &Core, address: &MessageAddress<'_>) -> Result<Self, ControlError> {
        let target = Resolver::new(core.library()).session(Some(address.session), None)?;
        let store = core.library().store(target.window);
        let pane = match address.pane {
            MessagePane::Role(role) => store
                .and_then(|store| store.session(target.session)?.pane_id_of(role))
                .and_then(|pane| parse_uuid_string(&pane))
                .map_or(address.pane, MessagePane::Id),
            MessagePane::Id(_) => address.pane,
        };
        Ok(Self {
            session: target.session,
            pane,
        })
    }

    /// The mailbox of this pane, if mail reaches it now.
    fn reach(&self, core: &Core, probes: &DaemonProbes) -> Result<MessageRecipient, MessagePaneError> {
        let not_live = || MessagePaneError::not_live(self.session, self.pane);
        let store = core.library().store_for_session(self.session).ok_or_else(not_live)?;
        let recipient = store.message_pane(self.session, self.pane, probes)?;
        match self.pane {
            MessagePane::Id(_) => Ok(recipient),
            // its pane opened after the request
            MessagePane::Role(_) => Err(not_live()),
        }
    }
}

pub(crate) fn dispatch(core: &mut Core, command: MsgCmd, request: &Request) -> Outcome {
    let args = args_of(request);
    let named = Named::find(core, args);
    answer(core, command, args, &named)
}

/// Starts a command that must list the live sessions first, or a send behind an older command for the same mailbox;
/// `None` for one that answers now.
pub(crate) fn begin(core: &mut Core, command: MsgCmd, request: &Request) -> Option<Dispatched> {
    let named = Named::find(core, args_of(request));
    let all = args_of(request).all == Some(true);
    let place = core.live.place(request.cmd, named.mailboxes(command, all));
    let held = command == MsgCmd::Send && core.live.listings.holds(&place);
    if !held && !lists(core, &named, all) {
        return None;
    }
    let request = request.clone();
    Some(after_listing(core, place, move |core, _served| {
        Dispatched::done(answer(core, command, args_of(&request), &named))
    }))
}

fn answer(core: &mut Core, command: MsgCmd, args: &Args, named: &Named) -> Outcome {
    match command {
        MsgCmd::Send => send(core, args, named),
        MsgCmd::Read => {
            let reader = require_identity(core, named, "msg.read")?;
            let except = message_ids(args.ids.as_deref().unwrap_or_default())?;
            Ok(core
                .library
                .messages
                .read(reader.pane, MAX_BATCH, args.ack == Some(true), &except))
        }
        MsgCmd::Ack => {
            let reader = require_identity(core, named, "msg.ack")?;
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

/// Whether the answer reads the listing of the live sessions: for a named pane that has no terminal here, or whose
/// mailbox has the leader of its live session on record. The command itself makes no trial, as a read takes the mail out.
fn lists(core: &Core, named: &Named, all: bool) -> bool {
    let trial = core.live.listings.trial();
    let probes = core.daemon_probes();
    let _ = sender(core, named, &probes);
    let _ = recipients(core, named, all, &probes);
    trial.asked()
}

fn message_ids(raw: &[String]) -> Result<Vec<Uuid>, ControlError> {
    raw.iter()
        .map(|id| parse_uuid_string(id).ok_or_else(|| ControlError::rejected(format!("invalid message id: {id}"))))
        .collect()
}

fn sender(core: &Core, named: &Named, probes: &DaemonProbes) -> Result<Option<MessageRecipient>, ControlError> {
    match &named.identity {
        Some(Ok(pane)) => Ok(Some(pane.reach(core, probes)?)),
        Some(Err(error)) => Err(error.clone()),
        None => Ok(None),
    }
}

fn require_identity(core: &Core, named: &Named, command: &str) -> Result<MessageRecipient, ControlError> {
    sender(core, named, &core.daemon_probes())?
        .ok_or_else(|| ControlError::rejected(format!("{command} requires an identity: --as SESSION:PANE-ID")))
}

fn send(core: &mut Core, args: &Args, named: &Named) -> Outcome {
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
    let sender = sender(core, named, &probes)?;
    let (mut targets, mut rejected) = recipients(core, named, all, &probes)?;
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
    named: &Named,
    all: bool,
    probes: &DaemonProbes,
) -> Result<(Vec<MessageRecipient>, Vec<MessageRejection>), ControlError> {
    if all {
        let targets = if let Some(workspace) = &named.workspace {
            let found = workspace.clone()?;
            // refuses a workspace that closed in the wait
            let target = Resolver::new(core.library())
                .workspace(Some(&uuid_string(found.workspace)), Some(&uuid_string(found.window)))?;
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
    for (spelled, pane) in named.recipients.as_ref().map_err(Clone::clone)? {
        let detail = match pane.as_ref().map(|pane| pane.reach(core, probes)) {
            Some(Ok(recipient)) => {
                targets.push(recipient);
                continue;
            }
            Some(Err(error)) => error.detail,
            None => None,
        };
        rejected.push(MessageRejection {
            address: spelled.clone(),
            reason: MessageRejectionReason::UnknownPane,
            detail,
        });
    }
    Ok((targets, rejected))
}

impl Core {
    /// The mail that the last step ([`Core::begin`], [`Core::resume`]) took out, if it took some: the frontend keeps it
    /// until the answer of that step is written.
    pub fn take_taken_mail(&mut self) -> Option<TakenMail> {
        self.library.messages.take_taken()
    }

    /// Undoes a `msg.read` whose answer reached nobody. Commit afterwards: the viewers get the counts again.
    pub fn put_back_mail(&mut self, taken: TakenMail) {
        self.library.messages.put_back(taken);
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
