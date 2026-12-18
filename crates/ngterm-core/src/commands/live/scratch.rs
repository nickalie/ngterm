//! The scratch in a live session of its own.
//!
//! - The server's (upstream's `ServerActions+Scratch.swift` and `ServerPanes.swift` scratch parts): on
//!   `ngterm-headless` a session's scratch is a live session of its own name shape ([`scratch_daemon_name`]), which
//!   nothing that adopts, maps or prunes pane daemons claims. It outlives a hide and a viewer's detach, and ends with
//!   its own exit, its session's close, a `session scratch --command` that replaces it, or the next server start.
//! - A desktop Live scratch (upstream's `agtermApp+Scratch.swift`): in Live sessions mode a local scratch runs in a
//!   live session named like a pane's ([`crate::live::daemon_name`]), which the snapshot saves, the claims, the reap
//!   and the Live reset count as a pane's, and the session's close, the scratch's own close or a replacement ends.

use ngterm_host::{KillOutcome, Surface};
use uuid::Uuid;

use crate::Core;
use crate::live::lead::LeadAttachment;
use crate::live::support::{Configuration, Creation, attach_line, live_attach, settled};
use crate::live::{is_scratch_daemon_name, scratch_daemon_name};
use crate::model::SessionContent;
use crate::persist::RestoreMode;
use crate::restore::spawn_plan::LaunchSeed;

impl Core {
    /// Whether a shown server scratch runs as a live session of its own: on a server, which serves the catalog, where
    /// this instance wraps panes.
    #[must_use]
    pub(crate) fn scratch_runs_live(&self) -> bool {
        self.serves_catalog() && self.live.host().is_some() && self.live.wrap.is_some()
    }

    /// Whether `identity` is a scratch the server runs in a live session of its own.
    #[must_use]
    pub(crate) fn is_server_scratch(&self, identity: Uuid) -> bool {
        self.live.host().is_some()
            && self
                .library
                .all_open_sessions()
                .iter()
                .any(|session| session.scratch_identity == Some(identity))
    }

    /// Whether `surface` is a running server scratch whose first attach is unanswered, so its live session may not exist.
    pub(crate) fn server_scratch_attaching(&self, surface: &dyn Surface) -> bool {
        surface.is_live_session()
            && !surface.live_session_answered()
            && Uuid::parse_str(surface.pane_token()).is_ok_and(|identity| self.is_server_scratch(identity))
    }

    /// The seed of the server scratch `identity`: an attach that creates its live session, running `command` once in
    /// place of the login shell, held until a viewer leads it when `hold` ([`super::super::attach_intent`]). `None`
    /// (logged) when this instance cannot wrap a pane, so the scratch runs as an ordinary terminal.
    #[must_use]
    pub fn scratch_seed(&self, identity: Uuid, command: Option<&str>, hold: bool) -> Option<LaunchSeed> {
        let mut configuration = self.wrap_configuration(identity, None)?;
        configuration.daemon_name = scratch_daemon_name(identity);
        Some(scratch_attach_seed(&configuration, command, hold))
    }

    /// The launch of `session`'s desktop scratch (upstream's `liveScratch`): in Live sessions mode an attach to its
    /// live session, which `command` creates when it is gone, under the identity its terminal carries; the session
    /// records it, so a relaunch adopts it. `None` outside Live, where a launch whose known mode is not Live also forgets
    /// a saved scratch, while a requested-Live fallback or an unknown mode keeps it for the next Live launch, and for a
    /// remote row.
    pub fn live_scratch_launch(&mut self, session: Uuid, command: Option<&str>) -> Option<(Uuid, LaunchSeed)> {
        let window = self.library.window_holding_session(session)?;
        let saved = self
            .library
            .store(window)?
            .session(session)
            .filter(|found| found.remote_host().is_none() && found.content() == SessionContent::Terminal)
            .map(|found| found.live_scratch_identity)?;
        if self.restore.decision.active != RestoreMode::Live {
            if self.restore.decision.drops_live_sessions()
                && let Some(store) = self.library.store_mut(window)
            {
                store.forget_saved_scratch(session);
            }
            return None;
        }
        let identity = saved.unwrap_or_else(Uuid::new_v4);
        let attachment = LeadAttachment::reclaiming(self.live.leads.pending_reclaim(identity));
        let configuration = self.wrap_configuration(identity, Some(attachment.clone()))?;
        self.library.store_mut(window)?.record_live_scratch(session, identity);
        self.live.leads.begin(identity, attachment, false);
        self.live.leaders.borrow_mut().note_lifecycle_change();
        Some((identity, scratch_attach_seed(&configuration, command, false)))
    }

    /// Ends the live session of the server scratch `identity`, which its session's close or a replacement dropped.
    /// Whether the session host ended it; a failed kill is logged, and the next server start ends the daemon.
    pub fn end_scratch(&self, identity: Uuid) -> bool {
        let Some(host) = self.live.host() else {
            return false;
        };
        let name = scratch_daemon_name(identity);
        // the batch, as for a closed pane: the scratch is gone also when its attach did not create the session yet
        let ended = host.kill_batch(std::slice::from_ref(&name));
        if !ended {
            tracing::warn!(name, "could not end the scratch's live session");
        }
        ended
    }

    /// Ends every listed scratch daemon (upstream's `endUnownedScratches` at a start): a scratch never outlives the
    /// server that started it, so at a start every one is a previous run's. The names it ended; none when the listing
    /// failed.
    pub fn end_previous_scratches(&self) -> Vec<String> {
        let Some(host) = self.live.host() else {
            return Vec::new();
        };
        let records = match host.list() {
            Ok(records) => records,
            Err(error) => {
                tracing::warn!(%error, "could not list the live sessions to end the scratches of a previous run");
                return Vec::new();
            }
        };
        records
            .into_iter()
            .map(|record| record.name)
            .filter(|name| is_scratch_daemon_name(name))
            .filter(|name| match host.kill(name, true) {
                KillOutcome::Killed | KillOutcome::StaleSocket => true,
                outcome @ KillOutcome::Failed(_) => {
                    tracing::warn!(name, ?outcome, "could not end a previous run's scratch");
                    false
                }
            })
            .collect()
    }
}

/// A scratch's attach to the live session `configuration` names, creating it with `command` run once in place of the
/// login shell.
fn scratch_attach_seed(configuration: &Configuration, command: Option<&str>, hold: bool) -> LaunchSeed {
    let attach =
        live_attach(configuration, None, command.map(Creation::EndingPane), &[] as &[&str]).held(configuration, hold);
    LaunchSeed {
        command: Some(settled(&attach_line(configuration, &attach))),
        env: configuration.environment.clone().into_iter().collect(),
        live: true,
        attach: configuration.in_process(attach),
        ..LaunchSeed::default()
    }
}
