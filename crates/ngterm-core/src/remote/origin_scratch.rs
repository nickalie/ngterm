//! The scratch of a row attached from another machine is its origin's (upstream's `applyOriginScratch`,
//! `originScratchRefusal`, `originScratchStopped` and `replaceOriginScratchAttachment`). Once the origin's layout says it
//! can show its scratch here (`scratchShown`), `session.scratch` on the row runs on the origin, and the row follows
//! the layout: a shown scratch attaches the origin's live session, a hidden one keeps its terminal, and a replaced or
//! gone one closes. A row runs no scratch of its own then: the toggle is refused while the row is not connected or when
//! the origin is too old to show its scratch.
//!
//! Each row mints its own key for its attach of that scratch, so two rows of one origin session keep their own scratch
//! token, lead and reconnect. The daemon name and the layout keep the origin's identity.

use ngterm_proto::Args;
use uuid::Uuid;

use super::attached::{AttachedForward, AttachedOrigin};
use super::attached_route::{FollowUp, HeldClaim};
use super::peer;
use super::reconnect::Wait;
use super::ssh::attach_pane_command;
use crate::Core;
use crate::live::lead::LeadAttachment;
use crate::model::{CatalogScratchMark, Session};

/// Why `row` cannot show its origin's scratch; `None` when the request may go to the origin.
pub(super) fn refusal(core: &Core, row: &Session, origin: &AttachedOrigin) -> Option<String> {
    let connected = core.origin_link_speaks(row.id(), "layout");
    // a dropped stream keeps the last layout, which no longer says the origin can show a scratch here
    let layout = row.remote_presentation()?.layout.as_ref().filter(|_| connected);
    match layout {
        None => Some(format!(
            "the session on {} is not connected; the scratch did not change",
            origin.host
        )),
        Some(layout) if layout.scratch_shown.is_none() => Some(peer::too_old(
            origin.endpoint.peer(),
            &origin.host,
            "to show its scratch here",
        )),
        Some(_) => None,
    }
}

/// `session.scratch`'s words for the origin's session, and `--follow`'s select of the row once the origin did it.
pub(super) fn forward(args: &Args, origin: &AttachedOrigin) -> (AttachedForward, FollowUp) {
    let forward = AttachedForward::Scratch {
        session: origin.session.clone(),
        mode: args.mode.clone().unwrap_or_else(|| "toggle".to_owned()),
        command: args.command.clone(),
    };
    let then = if args.follow == Some(true) {
        FollowUp::Select
    } else {
        FollowUp::Reply
    };
    (forward, then)
}

/// The origin and the layout's scratch of an attached row, and whether the origin shows that scratch. `None` for any
/// other row and while the layout carries no `scratchShown` (an older origin); the identity is `None` while the origin
/// runs no scratch.
fn followed(row: &Session) -> Option<(AttachedOrigin, Option<Uuid>, bool)> {
    let origin = AttachedOrigin::of(row)?;
    let layout = row.remote_presentation()?.layout.as_ref()?;
    Some((origin, layout.scratch, layout.scratch_shown?))
}

impl Core {
    fn row_mut(&mut self, id: Uuid) -> Option<&mut Session> {
        self.library_mut().store_for_session_mut(id)?.session_mut(id)
    }

    /// Keeps row `id`'s scratch on its origin's once the origin's layout publishes one (upstream's
    /// `applyOriginScratch`).
    pub(crate) fn apply_origin_scratch(&mut self, id: Uuid) {
        let Some(row) = self.library().held_session(id) else {
            return;
        };
        let Some((origin, identity, shown)) = followed(row) else {
            return;
        };
        let replaced = row.catalog_scratch.map(|mark| mark.identity) != identity
            || (identity.is_none() && row.scratch_surface.is_present());
        if replaced {
            self.drop_origin_scratch(id);
            self.library_mut().schedule_tree_changed_for(id);
        }
        let Some(identity) = identity else {
            return;
        };
        let Some(row) = self.row_mut(id) else {
            return;
        };
        row.catalog_scratch = Some(CatalogScratchMark { identity, shown });
        let client = *row.origin_scratch_client.get_or_insert_with(Uuid::new_v4);
        if shown && !row.scratch_surface.is_present() && row.scratch_command.is_none() {
            let claims = &mut self.remote.viewer.held_claims;
            let held = claims.contains(&HeldClaim::Scratch(id));
            claims.retain(|claim| *claim != HeldClaim::Scratch(id));
            let lead = if held {
                LeadAttachment::new(true)
            } else {
                LeadAttachment::reclaiming(None)
            };
            let command = self.origin_scratch_attach(&origin, identity, client, lead);
            if let Some(row) = self.row_mut(id) {
                row.scratch_command = Some(command);
            }
        }
        if let Some(store) = self.library_mut().store_for_session_mut(id)
            && store.session(id).is_some_and(|row| row.scratch_active != shown)
        {
            store.toggle_scratch(id, true);
        }
    }

    /// Closes row `id`'s origin scratch, parked or running, and ends its wait to reconnect (upstream's
    /// `dropOriginScratch`).
    fn drop_origin_scratch(&mut self, id: Uuid) {
        if let Some(client) = self
            .library()
            .held_session(id)
            .and_then(|row| row.origin_scratch_client)
        {
            self.remote.viewer.reconnects.cancel(client);
            self.live.leads.forget(client);
        }
        let Some(store) = self.library_mut().store_for_session_mut(id) else {
            return;
        };
        // between two attaches there is no terminal to close, and the shown scratch still hides
        if !store.close_scratch(id, true) && store.session(id).is_some_and(|row| row.scratch_active) {
            store.toggle_scratch(id, true);
        }
        if let Some(row) = store.session_mut(id) {
            row.scratch_command = None;
            row.catalog_scratch = None;
            row.origin_scratch_client = None;
        }
    }

    /// The attach of the origin's scratch `identity` under this row's key `client` with `lead` (upstream's
    /// `scratchAttach`). It claims the lead only for a scratch this machine asked the origin to hold the program of,
    /// whose own terminal leads it there; otherwise it takes back only the lead of an attach whose link dropped, as
    /// the origin's own scratch client does.
    fn origin_scratch_attach(
        &mut self,
        origin: &AttachedOrigin,
        identity: Uuid,
        client: Uuid,
        lead: LeadAttachment,
    ) -> String {
        let daemon = origin.scratch_daemon(identity);
        match attach_pane_command(&origin.host, &origin.endpoint, &daemon, Some(&lead)) {
            Ok(command) => {
                self.live.leads.begin(client, lead, false);
                command
            }
            Err(_) => super::catalog::run::unaddressable(&format!(
                "ngterm: {} listed a scratch ngterm cannot address",
                origin.host
            )),
        }
    }

    /// Row `session`'s origin scratch attach ended while the layout still lists that scratch (upstream's
    /// `originScratchStopped`): its screen and shown state stay, and it waits to attach again. False for a row whose
    /// scratch is not its origin's or whose layout no longer has that scratch, which then closes as any scratch does.
    pub(crate) fn origin_scratch_stopped(&mut self, session: Uuid) -> bool {
        let Some(row) = self.library().held_session(session) else {
            return false;
        };
        let Some((_, listed, _)) = followed(row) else {
            return false;
        };
        if row.catalog_scratch.map(|mark| mark.identity) != listed || listed.is_none() {
            return false;
        }
        let (Some(client), Some(host)) = (row.origin_scratch_client, row.remote_host()) else {
            return false;
        };
        if !row.scratch_surface.is_present() {
            return false;
        }
        let host = host.to_owned();
        let now = (self.remote.clock)();
        let wait = Wait {
            cover: false,
            reclaim: self.live.leads.reclaim_after_drop(client),
            lost: true,
        };
        self.remote.viewer.reconnects.wait(client, session, &host, wait, now);
        true
    }

    /// Replaces row `session`'s running origin scratch terminal, which carries `token`, with a fresh attach under
    /// `lead`, covered until its first report (upstream's `reattachScratch` and `PaneReattach.originScratch`): a key
    /// press on its cover claims the lead this way. False once the layout changed that scratch, or while a pending
    /// close holds the row.
    pub(crate) fn reattach_origin_scratch(&mut self, session: Uuid, token: &str, lead: LeadAttachment) -> bool {
        let Some(row) = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
        else {
            return false;
        };
        let Some((origin, listed, _)) = followed(row) else {
            return false;
        };
        let (Some(mark), Some(client)) = (row.catalog_scratch, row.origin_scratch_client) else {
            return false;
        };
        if listed != Some(mark.identity) || !row.scratch_surface.is_present() {
            return false;
        }
        let daemon = origin.scratch_daemon(mark.identity);
        let Ok(command) = attach_pane_command(&origin.host, &origin.endpoint, &daemon, Some(&lead)) else {
            return false;
        };
        let env = crate::attach_bridge::launch_nonce(&origin.endpoint, &lead)
            .map(|nonce| {
                vec![(
                    crate::attach_bridge::VARIABLE.into(),
                    crate::attach_bridge::variable(nonce),
                )]
            })
            .unwrap_or_default();
        let legacy_keys = super::origin::needs_legacy_keys(&origin.endpoint);
        self.begin_replacement_lead(token, client, lead, true);
        self.request_pane_replacement(crate::commands::live::PaneReplacement {
            session,
            token: token.to_owned(),
            command,
            attach: None,
            env,
            cwd: None,
            remote: true,
            legacy_keys,
        });
        true
    }

    /// Whether `pane` is row `session`'s key for its origin's scratch.
    pub(crate) fn is_origin_scratch(&self, session: Uuid, pane: Uuid) -> bool {
        self.library()
            .held_session(session)
            .is_some_and(|row| row.origin_scratch_client == Some(pane) && row.catalog_scratch.is_some())
    }

    /// Swaps row `session`'s stopped origin scratch attach for a fresh one taking back the lead `reclaim` names, the
    /// scratch left shown or hidden as the origin has it (upstream's `replaceOriginScratchAttachment`). False once the
    /// layout changed that scratch.
    pub(crate) fn replace_origin_scratch_attachment(&mut self, session: Uuid, reclaim: Option<String>) -> bool {
        let Some(row) = self.library().held_session(session) else {
            return false;
        };
        let Some((origin, listed, _)) = followed(row) else {
            return false;
        };
        let (Some(mark), Some(client)) = (row.catalog_scratch, row.origin_scratch_client) else {
            return false;
        };
        if listed != Some(mark.identity) || !row.scratch_surface.is_present() {
            return false;
        }
        let command = self.origin_scratch_attach(&origin, mark.identity, client, LeadAttachment::reclaiming(reclaim));
        let Some(store) = self.library_mut().store_for_session_mut(session) else {
            return false;
        };
        store.replace_scratch_surface(session, command);
        true
    }
}
