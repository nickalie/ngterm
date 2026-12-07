//! Live pane addressing, message events and mailbox disposal (`AppStore+Messages.swift`).

use std::collections::HashMap;

use ngterm_proto::{EventKind, EventPayload};
use uuid::Uuid;

use super::{AppStore, Session, SessionContent, StatusPane};
use crate::catalog::frames::CatalogSession;
use crate::live::probe::{DaemonProbe, DaemonProbes};
use crate::messages::{MessagePane, MessagePaneError, MessageRecipient};
use crate::pane_env::uuid_string;
use crate::persist::parse_uuid_string;
use crate::remote::frames::{PresentationMail, PresentationMessage};

impl AppStore {
    /// [`AppStore::message_recipient`] with the reason it fails. A remote row is refused by name: its panes live in
    /// another host's bus, which no message from this one reaches.
    pub(crate) fn message_pane(
        &self,
        session: Uuid,
        pane: MessagePane,
        probes: &DaemonProbes,
    ) -> Result<MessageRecipient, MessagePaneError> {
        if self.session(session).is_some_and(|found| found.remote_host().is_some()) {
            return Err(MessagePaneError::remote(session));
        }
        self.message_recipient(session, pane, probes)
            .ok_or_else(|| MessagePaneError::not_live(session, pane))
    }

    pub(crate) fn message_recipient(
        &self,
        session: Uuid,
        pane: MessagePane,
        probes: &DaemonProbes,
    ) -> Option<MessageRecipient> {
        let session = self.session(session)?;
        self.mail_panes(session, probes).into_iter().find_map(|(role, id)| {
            let found = match pane {
                MessagePane::Id(pane) => pane == id,
                MessagePane::Role(pane) => pane == role,
            };
            found.then(|| MessageRecipient::new(session.id(), id))
        })
    }

    pub(crate) fn message_recipients(&self, workspace: Option<Uuid>, probes: &DaemonProbes) -> Vec<MessageRecipient> {
        self.workspaces()
            .iter()
            .filter(|item| workspace.is_none_or(|id| id == item.id()))
            .flat_map(|workspace| {
                workspace.sessions.iter().flat_map(|session| {
                    self.mail_panes(session, probes)
                        .into_iter()
                        .map(|(_, pane)| MessageRecipient::new(session.id(), pane))
                })
            })
            .collect()
    }

    /// Emits the `message` event when this store holds the recipient's pane; the session holding it, so the caller
    /// hands the message to its viewers.
    pub(crate) fn emit_message_queued(
        &mut self,
        id: &str,
        from: Option<&str>,
        recipient: &MessageRecipient,
    ) -> Option<Uuid> {
        let session = self.session_holding(recipient)?;
        self.emit_message_event(session, recipient.pane, from, id);
        Some(session)
    }

    // read from the address the recipient was resolved with, never by probing again: the mail is already queued, and
    // a generation check here could drop the message it reports
    fn session_holding(&self, recipient: &MessageRecipient) -> Option<Uuid> {
        let id = recipient.address.split(':').next().and_then(parse_uuid_string)?;
        let session = self.session(id)?;
        let tokens = [StatusPane::Left, StatusPane::Right, StatusPane::Scratch]
            .into_iter()
            .filter_map(|role| Uuid::parse_str(session.pane_slot(role).get()?.pane_token()).ok());
        let holds = session
            .locally_managed_pane_identities()
            .into_iter()
            .chain(tokens)
            .any(|pane| pane == recipient.pane);
        holds.then_some(id)
    }

    /// Drops the mail of a pane whose live session a confirmed kill ended while no terminal showed it (upstream's
    /// `daemonKilled`); a pane with a terminal loses its mail through that terminal's exit.
    pub(crate) fn daemon_killed(&self, pane: Uuid) {
        self.messages.dispose(pane);
    }

    /// The session's panes a message can reach (upstream's `livePanes`): a realized terminal carrying a pane token, or
    /// a pane this instance's live sessions own with no realized terminal while its live session runs. Such a pane's
    /// leader is recorded, and checked on every later access, a realized terminal's included, since its attach can
    /// still replace the live session under the same identity.
    pub(crate) fn mail_panes(&self, session: &Session, probes: &DaemonProbes) -> Vec<(StatusPane, Uuid)> {
        if session.remote_host().is_some() {
            return Vec::new();
        }
        let owned = session.locally_managed_pane_identities();
        let slots = [
            (StatusPane::Left, Some(session.pane_identity)),
            (StatusPane::Right, session.split_pane_identity),
            (StatusPane::Scratch, session.live_scratch_identity),
        ];
        slots
            .into_iter()
            .filter_map(|(role, daemon)| {
                let surface = session.pane_slot(role).get();
                let realized = surface
                    .filter(|surface| surface.is_realized())
                    .and_then(|surface| Uuid::parse_str(surface.pane_token()).ok());
                let Some(daemon) = daemon.filter(|daemon| {
                    owned.contains(daemon) && (realized.is_none() || self.messages.generation(*daemon).is_some())
                }) else {
                    return realized.map(|pane| (role, pane));
                };
                if realized.is_some() && surface.is_some_and(|surface| !surface.is_live_session()) {
                    self.messages.dispose(daemon);
                    return realized.map(|pane| (role, pane));
                }
                self.daemon_runs(daemon, probes).then_some((role, daemon))
            })
            .collect()
    }

    // an absent live session took its mail with it, but the record stays so a realized terminal keeps being probed;
    // an unknown one refuses mail and drops none
    fn daemon_runs(&self, pane: Uuid, probes: &DaemonProbes) -> bool {
        let probe = probes.probe(pane);
        let recorded = self.messages.generation(pane);
        if probe == Some(DaemonProbe::Absent) && recorded.is_some() {
            self.messages.drop_mail(pane);
        }
        let Some(DaemonProbe::Running { leader }) = probe else {
            return false;
        };
        if recorded.is_some_and(|recorded| recorded != leader) {
            self.messages.drop_mail(pane);
        }
        self.messages.record_generation(pane, leader);
        true
    }

    /// Emits the `message` event for mail the row's origin queued (upstream's `emitRemoteMessage`); the pane is the
    /// origin's.
    pub(crate) fn emit_remote_message(&mut self, message: &PresentationMessage, session: Uuid) {
        if self.session(session).is_some() {
            let id = uuid_string(message.message_id);
            self.emit_message_event(session, message.pane, message.from.as_deref(), &id);
        }
    }

    fn emit_message_event(&mut self, session: Uuid, pane: Uuid, from: Option<&str>, id: &str) {
        let Some(found) = self.session(session) else { return };
        let workspace = self.workspace_for_session(session).map(super::Workspace::id);
        let payload = EventPayload {
            name: Some(found.display_name()),
            pane_id: Some(uuid_string(pane)),
            from: from.map(str::to_owned),
            message_id: Some(id.to_owned()),
            ..EventPayload::default()
        };
        self.emit(EventKind::Message, workspace, Some(session), payload);
    }

    /// The unacked mail of `session`'s main, split and server or Live scratch panes for its viewers, keyed by the
    /// identities its layout names (upstream's `presentationMail`); `None` for a session this store does not host or
    /// that runs no terminal: a remote row's mail is its origin's.
    pub(crate) fn presentation_mail(&self, session: Uuid) -> Option<PresentationMail> {
        let session = self.session(session)?;
        if session.remote_host().is_some() || session.content() != SessionContent::Terminal {
            return None;
        }
        let panes = [
            Some(session.pane_identity),
            session.split_pane_identity,
            session.scratch_identity.or(session.live_scratch_identity),
        ];
        Some(PresentationMail::counted(
            panes
                .into_iter()
                .flatten()
                .map(|pane| (pane, self.messages.pending(pane))),
        ))
    }

    /// The tree read-back of `pane`, one of `session`'s panes whose terminal carries `token`, `None` at none: a local
    /// pane's from this bus, a remote window row's from its server's catalog, any other attached row's from its
    /// presentation stream, mapped to the origin's pane. The two remote sources never share a cache.
    pub(crate) fn pending_messages(&self, session: &Session, pane: Option<Uuid>, token: Option<&str>) -> Option<usize> {
        let count = if session.remote_host().is_none() {
            token
                .and_then(|token| Uuid::parse_str(token).ok())
                .map_or(0, |pane| self.messages.pending(pane))
        } else {
            let pane = pane?;
            match session.remote_presentation() {
                Some(state) if !state.binding.catalog_owned => {
                    let scratch = session.origin_scratch().filter(|scratch| *scratch == pane);
                    scratch
                        .or_else(|| state.binding.remote_pane(pane))
                        .and_then(|origin| state.mail.as_ref()?.count(origin))
                        .unwrap_or_default()
                }
                _ => session.catalog_mail.get(&pane).copied().unwrap_or_default(),
            }
        };
        (count > 0).then_some(count)
    }

    /// The mail address and unacked count of a scratch in a live session of its own (upstream's `scratchPaneID`,
    /// `scratchPendingMessages`): this instance's own, a remote window row's server's, or an attached row's origin's.
    pub(crate) fn scratch_mail(&self, session: &Session) -> (Option<String>, Option<usize>) {
        let scratch = session.mail_scratch_identity();
        let token = scratch.map(uuid_string);
        let count = self.pending_messages(session, scratch, token.as_deref());
        (token, count)
    }

    /// Keeps a remote window row's mail counts on what its server's catalog lists (upstream's `applyCatalogMail`).
    pub(crate) fn apply_catalog_mail(&mut self, id: Uuid, entry: &CatalogSession) {
        let panes = entry
            .panes
            .iter()
            .chain(entry.fields.scratch.as_ref().map(|scratch| &scratch.pane));
        let mail: HashMap<Uuid, usize> = panes
            .filter_map(|pane| pane.pending_messages.map(|count| (pane.identity, count)))
            .collect();
        if let Some(session) = self.session_mut(id)
            && session.catalog_mail != mail
        {
            session.catalog_mail = mail;
            self.schedule_tree_changed();
        }
    }

    /// Records the origin's mail counts for the row's tree read-back (upstream's `applyRemoteMail`); `None` means it
    /// sends none.
    pub(crate) fn apply_remote_mail(&mut self, mail: Option<PresentationMail>, id: Uuid) {
        if let Some(state) = self
            .session_mut(id)
            .and_then(|session| session.remote_presentation.as_mut())
            && state.mail != mail
        {
            state.mail = mail;
            self.schedule_tree_changed();
        }
    }

    /// Leaving a visible tree drops mail even when a soft-close undo keeps the surfaces alive.
    pub(crate) fn dispose_session_mailboxes(&self, id: Uuid) {
        for role in [StatusPane::Left, StatusPane::Right, StatusPane::Scratch] {
            self.dispose_pane_mailbox(id, role);
        }
    }

    pub(crate) fn dispose_pane_mailbox(&self, id: Uuid, role: StatusPane) {
        if let Some(session) = self.session(id) {
            if let Some(surface) = session.pane_slot(role).get()
                && let Ok(pane) = Uuid::parse_str(surface.pane_token())
            {
                self.messages.dispose(pane);
            }
            let pane = match role {
                StatusPane::Left => Some(session.pane_identity),
                StatusPane::Right => session.split_pane_identity,
                StatusPane::Scratch => session.scratch_identity.or(session.live_scratch_identity),
            };
            if let Some(pane) = pane {
                self.messages.dispose(pane);
            }
        }
    }
}
