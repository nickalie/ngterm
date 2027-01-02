//! Live sessions in the app (upstream's `agterm/Control/ControlServer+Zmx.swift`, `ControlDispatcher+Zmx.swift`, the
//! zmx wiring of `agtermApp.swift`, `Ghostty/ZmxLaunch.swift`, `ZmxForegroundResolver.swift`, `PaneLead.swift` and the
//! Live sessions reset): the frontend installs a [`SessionHost`] over the staged session server and the wrap inputs,
//! and this module owns everything the core decides with them.
//!
//! - the runtime (here): what the frontend installed, the launch reap's findings, the pane finalizer that ends a
//!   removed pane's daemon, and the requests a command leaves for the frontend (a pane replaced in place, a quit);
//! - [`endings`]: the kills of removed panes' daemons, off the main loop;
//! - [`claims`]: every pane expecting a daemon, open, pending-close, closed and unindexed windows alike;
//! - [`inventory`]: `live.list`, `live.prune`, `live.kill`, `live.screen`;
//! - [`lead`]: the lead book fed by the panes' role reports, the covered panes' reads and typing through the daemon,
//!   `session.lead` and the reattach;
//! - [`launch`]: a pane's launch disposition and the live seed, the leader cache behind a live pane's foreground, and
//!   the launch reap;
//! - [`live_reset`]: `live.reset`, its marker at quit and its consumption at the next launch.
//! - [`listing`]: the listings that commands and timers wait for, off the main loop;
//! - [`main_loop_host`]: the installed host, whose main-loop listings no stalled server holds past a restart's reply.
//! - [`pin`]: the ids that a command which waits for a listing keeps for what it named;
//! - [`scratch`]: the server's scratch as a live session of its own, its seed and its end.

mod claims;
pub(crate) mod clock;
mod endings;
mod inventory;
pub(crate) mod launch;
mod lead;
mod lead_saves;
pub(crate) mod listing;
mod live_reset;
pub(crate) mod main_loop_host;
pub(crate) mod pin;
mod scratch;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use ngterm_host::SessionHost;
use ngterm_proto::command::LiveCmd;
use ngterm_proto::{Command, ControlLiveEndpoint};
use uuid::Uuid;

pub(crate) use self::inventory::{begin_kill, begin_prune, control_inventory, dispatch, kill_arguments, pin_refusal};
#[cfg(test)]
pub(crate) use self::lead::DAEMON_END_PROBE_TIMEOUT;
pub use self::lead::LeadCover;
pub(crate) use self::lead::{DaemonRead, LeadBook, PaneSource, Take};
pub use self::live_reset::{LiveQuit, ResetPrompt, ResetRefusal};
use crate::Core;
use crate::error::ControlError;
use crate::live::daemon_name;
use crate::live::lead::{LeadAttachment, LeadState};
use crate::live::reset::{MarkerStore, Outcome, Selection};
use crate::live::support::Inputs;

/// What the frontend hands the core once, before the first terminal: the daemons' host and what a wrap runs with.
pub struct LiveInstall {
    pub host: Arc<dyn SessionHost>,
    /// The session host executable and the namespace every invocation runs in.
    pub endpoint: ControlLiveEndpoint,
    /// The wrap inputs every pane's configuration extends (the pane identity, base environment and lead are filled
    /// per pane); the session host executable, the pane shell and the integration are checked again per pane.
    pub wrap: Inputs,
    /// The state directory the reset marker lives in.
    pub state_dir: PathBuf,
    /// The launch's session host build cutoff (upstream's `ZmxBuildRecord`), whole seconds since the epoch.
    pub outdated_before: Option<u64>,
}

impl fmt::Debug for LiveInstall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveInstall")
            .field("endpoint", &self.endpoint)
            .field("state_dir", &self.state_dir)
            .finish_non_exhaustive()
    }
}

/// A pane's terminal the frontend replaces in place, keeping its pane token: the fresh attach of a lead takeover or a
/// restart (upstream's `PaneReattach` through `PaneLead.replace`). It runs `command` without holding its exit, with
/// `env` over the pane's own environment, in `cwd` (the pane's when `None`). The replaced terminal's exit closes
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneReplacement {
    pub session: Uuid,
    pub token: String,
    pub command: String,
    /// A live pane's attach as data, which the replacement runs in process in place of `command` (its shell line).
    pub attach: Option<crate::live::support::LiveAttach>,
    pub env: Vec<(String, String)>,
    pub cwd: Option<String>,
    /// A remote replica's ssh attach rather than a live-session client: its terminal holds after the command exits,
    /// as the attach pane's own does, so its last line stays readable.
    pub remote: bool,
    /// Keys always take their legacy encodings: a remote replica's attach to a Windows origin
    /// ([`crate::remote::origin::needs_legacy_keys`]).
    pub legacy_keys: bool,
}

/// The installed live-session host and what the core keeps about its daemons.
#[derive(Default)]
pub(crate) struct LiveRuntime {
    host: Option<Arc<dyn SessionHost>>,
    /// The installed host itself, for [`endings`]: `host` hides the daemons whose kill runs.
    daemons: Option<Arc<dyn SessionHost>>,
    endpoint: Option<ControlLiveEndpoint>,
    wrap: Option<Inputs>,
    markers: Option<MarkerStore>,
    /// The launch's session host build cutoff.
    pub(crate) outdated_before: Option<u64>,
    /// Panes whose reset could not be confirmed at this launch: they attach with no replay and no durable command.
    pub(crate) suppressed: HashSet<Uuid>,
    pub(crate) starts: launch::PaneStarts,
    /// Each pane's lead as its session host reports it.
    pub(crate) leads: LeadBook,
    /// The daemons' leader pids behind the live panes' foreground reads.
    pub(crate) leaders: RefCell<launch::LeaderCache>,
    /// The listings that run off the main loop.
    pub(crate) listings: Arc<listing::Listings>,
    /// How long a command waits for its listings.
    pub(crate) listing_wait: listing::ListingWait,
    /// A refresh of `leaders` runs off the main loop.
    leaders_refresh: Arc<AtomicBool>,
    walk_faults: RefCell<claims::WalkFaults>,
    /// The Live sessions reset confirmed this run, and the outcome the launch's consumption left.
    pub(crate) reset: live_reset::ResetState,
    /// A pane whose daemon a command already destroyed: its removal must not ask the host to kill a name that is gone.
    already_finalized: HashSet<Uuid>,
    /// Pane tokens whose shell exit a restart claimed: the dying client must not close the pane it rebuilds.
    pub(crate) claimed_exits: HashSet<String>,
    /// Only while a restart's host kill runs: the first claimed exit, replayed if the kill is not confirmed.
    pub(crate) pending_kill_exits: HashMap<String, Option<(Uuid, Instant)>>,
    /// Restarts holding a pane until their final reply, independently of the old terminal's exit claim, with the time
    /// each reply is due once its new terminal is requested.
    pub(crate) restarting: main_loop_host::Restarting,
    pub(crate) clock: clock::Clock,
    /// The kills of removed panes' daemons under way.
    endings: endings::Endings,
    /// Each pane's restart holds, which list it running in the origin catalog while its shell is replaced.
    pub(crate) restart_holds: super::restart_follow::RestartHolds,
    /// Each pane's restart still looking for its new shell past the reply.
    pub(crate) restart_follows: HashMap<Uuid, super::restart_follow::Follow>,
    /// How long a restart waits for its new shell before the reply and before giving up.
    pub(crate) restart_waits: super::restart_follow::RestartWaits,
    /// Pane terminals commands asked the frontend to replace, in order.
    replacements: Vec<PaneReplacement>,
    /// The lead state each pane in a replacement had before it, by pane token, until the frontend reports the
    /// replacement installed or dropped: a dropped one puts it back, so the pane is not left covered for good.
    superseded: HashMap<String, Option<LeadState>>,
    /// A quit a command asked for once its reply is out.
    quit: Option<LiveQuit>,
}

impl fmt::Debug for LiveRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveRuntime")
            .field("endpoint", &self.endpoint)
            .field("replacements", &self.replacements)
            .finish_non_exhaustive()
    }
}

impl LiveRuntime {
    /// The installed host; `None` when this instance has no session host.
    pub(crate) fn host(&self) -> Option<&Arc<dyn SessionHost>> {
        self.host.as_ref()
    }

    /// How another machine reaches the installed host's daemons; `None` without a host.
    pub(crate) const fn endpoint(&self) -> Option<&ControlLiveEndpoint> {
        self.endpoint.as_ref()
    }

    /// The installed host, or the refusal every `live.*` command gives without one.
    fn require_host(&self) -> Result<Arc<dyn SessionHost>, ControlError> {
        self.host.clone().ok_or_else(|| ControlError::rejected(UNAVAILABLE))
    }

    /// The shell a wrapped pane's daemon runs ([`Inputs::shell`]: ghostty `command`'s, else the login shell); `None`
    /// when this instance wraps no pane or names none.
    pub(crate) fn shell(&self) -> Option<&str> {
        self.wrap.as_ref()?.shell()
    }
}

/// The refusal of a `live.*` command in an instance without a session host (upstream's `ControlZmxError.unavailable`).
pub(crate) const UNAVAILABLE: &str = "live sessions are unavailable in this instance";

impl Core {
    /// Installs the live-session host and the wrap inputs, before the first terminal (upstream's `restoredRuntime`).
    pub fn install_live_sessions(&mut self, install: LiveInstall) {
        self.live.markers = Some(MarkerStore::new(&install.state_dir));
        self.live.daemons = Some(Arc::clone(&install.host));
        self.live.host = Some(Arc::new(main_loop_host::MainLoopHost::new(
            install.host,
            Arc::clone(&self.live.restarting),
            Arc::clone(&self.live.listings),
            self.live.endings.clone(),
            self.live.clock.clone(),
        )));
        self.live.endpoint = Some(install.endpoint);
        self.live.wrap = Some(install.wrap);
        self.live.outdated_before = install.outdated_before;
    }

    /// The session host executable and the namespace this instance's live sessions run in; `None` without a host.
    #[must_use]
    pub const fn live_endpoint(&self) -> Option<&ControlLiveEndpoint> {
        self.live.endpoint()
    }

    /// The probes of this launch's Live sessions, for one command; none in a launch that runs none.
    pub(crate) fn daemon_probes(&self) -> crate::live::probe::DaemonProbes {
        let live = self.restore_launch().active == crate::persist::RestoreMode::Live;
        crate::live::probe::DaemonProbes::new(self.live.host().filter(|_| live).cloned())
    }

    /// The pane terminals commands asked to replace since the last take, in order.
    pub fn take_pane_replacements(&mut self) -> Vec<PaneReplacement> {
        std::mem::take(&mut self.live.replacements)
    }

    /// Whether the frontend is still to replace the terminal of the pane carrying `token`
    /// ([`Core::take_pane_replacements`]).
    #[must_use]
    pub fn awaits_replacement(&self, token: &str) -> bool {
        self.live
            .replacements
            .iter()
            .any(|replacement| replacement.token == token)
    }

    /// The quit a command asked for, once: the frontend quits after the command's reply went out.
    pub fn take_live_quit(&mut self) -> Option<LiveQuit> {
        self.live.quit.take()
    }

    pub(crate) fn request_pane_replacement(&mut self, replacement: PaneReplacement) {
        self.note_pane_replacement(replacement.session, &replacement.token, true);
        self.live.replacements.push(replacement);
    }

    /// Starts the attachment a replacement of the pane carrying `token` runs with, keeping what it replaces until the
    /// frontend reports the replacement ([`Core::pane_replaced`], [`Core::replacement_dropped`]).
    pub(crate) fn begin_replacement_lead(
        &mut self,
        token: &str,
        identity: Uuid,
        attachment: LeadAttachment,
        reattaching: bool,
    ) {
        let previous = self.live.leads.snapshot(identity);
        self.live.superseded.entry(token.to_owned()).or_insert(previous);
        self.live.leads.begin(identity, attachment, reattaching);
    }

    /// The frontend installed `replacement`'s terminal, claiming the replaced one's exit itself: a restart's claim on
    /// the pane token ends here, so the new terminal's own exit closes the pane (upstream claims per surface).
    pub fn pane_replaced(&mut self, replacement: &PaneReplacement) {
        self.live.superseded.remove(&replacement.token);
        self.live.claimed_exits.remove(&replacement.token);
    }

    /// The frontend could not install `replacement`'s terminal (no page holds the pane): the pane keeps the lead state
    /// it had, and a pane whose shell a restart already ended is closed by the exit the restart claimed, as upstream's
    /// `closeEndedPane`. Whether the model changed; commit afterwards.
    pub fn replacement_dropped(&mut self, replacement: &PaneReplacement) -> bool {
        self.note_pane_replacement(replacement.session, &replacement.token, false);
        if let (Some(previous), Ok(identity)) = (
            self.live.superseded.remove(&replacement.token),
            Uuid::parse_str(&replacement.token),
        ) {
            self.live.leads.restore(identity, previous);
        }
        if !self.live.claimed_exits.remove(&replacement.token) {
            return false;
        }
        if let Ok(identity) = Uuid::parse_str(&replacement.token) {
            self.note_already_finalized(identity);
        }
        self.pane_exited(replacement.session, &replacement.token)
    }

    pub(crate) fn request_live_quit(&mut self, quit: LiveQuit) {
        self.live.quit = Some(quit);
    }

    /// Ends the daemons of pane identities the model removed for good (upstream's `paneFinalizer`), with their lead
    /// state and mailbox; a pane a command already finalized is skipped once, and one another window still holds is
    /// left whole. Runs on every commit, and waits for no end ([`endings`]).
    pub(crate) fn finalize_panes(&mut self, mut panes: Vec<Uuid>) {
        if panes.is_empty() {
            return;
        }
        let finalized: HashSet<Uuid> = panes
            .iter()
            .copied()
            .filter(|pane| self.live.already_finalized.remove(pane))
            .collect();
        let held = self.held_panes();
        panes.retain(|pane| !held.panes.contains(pane));
        if panes.is_empty() {
            return;
        }
        for pane in &panes {
            self.live.leads.forget(*pane);
            self.live.starts.ended(*pane);
            self.library.messages.dispose(*pane);
        }
        let names: Vec<String> = panes
            .into_iter()
            .filter(|pane| !finalized.contains(pane))
            .map(daemon_name)
            .collect();
        self.live.leaders.borrow_mut().note_lifecycle_change();
        self.end_daemons(names);
    }

    /// Pane `pane`'s shell respawned under the same identity (a parent's, `crate::model::companions`): the exited
    /// daemon's lead state and finalize mark go, so the new one attaches afresh and is ended when its pane is.
    pub(crate) fn primary_respawned(&mut self, pane: Uuid) {
        self.live.leads.forget(pane);
        self.live.already_finalized.remove(&pane);
        self.live.leaders.borrow_mut().note_lifecycle_change();
        self.restore.capture_generation += 1;
    }

    /// Marks `pane` as finalized by the caller, which destroyed its daemon already.
    pub(crate) fn note_already_finalized(&mut self, pane: Uuid) {
        self.live.already_finalized.insert(pane);
    }
}

/// The commands of the `live.*` group this build routes here; `live.tree`, `live.prune` and `live.kill` start through
/// `deferred`, and `live.attach` comes with the viewer side of remote sessions.
pub(crate) fn answers(cmd: LiveCmd) -> bool {
    matches!(cmd, LiveCmd::List | LiveCmd::Screen | LiveCmd::Reset | LiveCmd::Present)
}

/// The refusal of a `live.*` command this build does not answer yet.
pub(crate) fn not_yet(cmd: LiveCmd) -> ControlError {
    ControlError::NotSupported(Command::Live(cmd))
}

/// The selection a confirmed reset holds and the outcome the launch left, for the tree and `live.list`.
pub(crate) fn readback(pending: Option<&Selection>, last: Option<&Outcome>) -> Option<serde_json::Value> {
    if pending.is_none() && last.is_none() {
        return None;
    }
    let mut object = serde_json::Map::new();
    if let Some(selection) = pending {
        object.insert("pending".to_owned(), serde_json::json!(selection.targets.len()));
    }
    if let Some(outcome) = last {
        object.insert("last".to_owned(), serde_json::to_value(outcome).ok()?);
    }
    Some(serde_json::Value::Object(object))
}
