//! Remote sessions, viewer side (upstream's `ControlServer+RemotePresentation.swift`,
//! `ControlServer+RemoteReconnect.swift`, the app half of `AppStore+RemotePresentation.swift` and the remote half of
//! `Ghostty/PaneLead.swift`): the presentation client of every attached row, what its frames put on the row (status,
//! context, info, name, HUD, notifications, the replicas of asks and overlays the origin hands over, the layout), and the
//! panes whose ssh lost the connection waiting to be attached again.
//!
//! The frontend installs the [`PresentationTransport`] that runs each bridge and reports its lines and its end, and
//! runs [`Core::remote_tick`] whenever [`Core::remote_wake`] asks; everything else happens here.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ngterm_proto::EventKind;
use uuid::Uuid;

use super::catalog::pool::{PooledTransport, SshConnectionPool, pane_user, present_user, run_pooled_off_thread};
use super::client::{ClientEffect, LinkKey, PresentationClient, PresentationTransport};
use super::frames::{
    Body, PresentationAsk, PresentationAskAnswer, PresentationAskRef, PresentationHud, PresentationNotify,
    PresentationOverlay, PresentationOverlayChange, PresentationPickRef, PresentationSound,
};
use super::origin_line::OriginLine;
use super::reconnect::{ReconnectBook, RemoteLinkNotice, Wait};
use super::tree::{RemoteCommandResult, RemoteCommandRunner};
use crate::Core;
use crate::commands::hud::Placement;
use crate::live::lead::LeadAttachment;
use crate::model::{
    AskStyle, EndedAsk, OverlayPane, OverlayProgram, PendingAsk, RemoteConnection, Session, StatusPane, WindowEvent,
};
use crate::pane_env::uuid_string;
use crate::zoom::ZoomSurface;

/// How long a reconnect probe may take once connected (upstream's `reconnectProbeDeadline`).
const PROBE_DEADLINE: Duration = Duration::from_secs(10);
/// How often the clients and the reconnect book are ticked while anything is up (upstream's one-second remote tick).
const TICK: Duration = Duration::from_secs(1);
/// How often a running probe or attach is polled for its answer.
const POLL: Duration = Duration::from_millis(100);
/// How long the quit lets the bridges deliver what was sent last, such as the cancel of each pick they show.
const QUIT_DRAIN: Duration = Duration::from_millis(500);

/// The answer slot of a command run off the main thread.
pub(crate) type Answer = Arc<Mutex<Option<RemoteCommandResult>>>;

/// The transport row `session`'s stream rides over `pool`.
fn row_transport<'a>(
    pool: &'a SshConnectionPool,
    session: Uuid,
    inner: &'a dyn PresentationTransport,
) -> PooledTransport<'a> {
    PooledTransport {
        pool,
        user: present_user(session),
        inner,
    }
}

#[cfg(test)]
type Refuse = fn(&[String]) -> bool;

// unit tests run in parallel in one process, so each test thread refuses only its own threads
#[cfg(test)]
thread_local! {
    static REFUSED: std::cell::Cell<Option<Refuse>> = const { std::cell::Cell::new(None) };
}

/// Makes [`run_off_thread`] on the calling thread start no thread for an `argv` that `refuse` matches.
#[cfg(test)]
pub(crate) fn refuse_threads(refuse: Option<Refuse>) {
    REFUSED.with(|refused| refused.set(refuse));
}

/// Runs `line` on a thread of its own through `runner` ([`OriginLine::run`]); the slot fills when it is done. `None`
/// when no thread starts.
pub(crate) fn run_off_thread(
    runner: &Arc<dyn RemoteCommandRunner>,
    line: impl Into<OriginLine>,
    deadline: Duration,
) -> Option<Answer> {
    let line = line.into();
    #[cfg(test)]
    if REFUSED
        .with(std::cell::Cell::get)
        .is_some_and(|refuse| refuse(line.first()))
    {
        return None;
    }
    let answer: Answer = Arc::new(Mutex::new(None));
    let (runner, slot) = (Arc::clone(runner), Arc::clone(&answer));
    std::thread::Builder::new()
        .name("ngterm.remote-command".to_owned())
        .spawn(move || {
            let result = line.run(|argv| runner.run(argv, deadline));
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        })
        .ok()?;
    Some(answer)
}

/// Runs `host`'s `live tree` on a thread of its own through `runner` ([`tree::run_tree`]); the slot fills when it is
/// done. `None` when no thread starts.
pub(crate) fn run_tree_off_thread(
    runner: &Arc<dyn RemoteCommandRunner>,
    host: &str,
    deadline: Duration,
) -> Option<Answer> {
    read_off_thread(runner, host, deadline, super::tree::run_tree)
}

/// [`run_tree_off_thread`] for a place that shows `host`'s sessions ([`super::not_live::run_listing`]).
pub(crate) fn run_listing_off_thread(
    runner: &Arc<dyn RemoteCommandRunner>,
    host: &str,
    deadline: Duration,
) -> Option<Answer> {
    read_off_thread(runner, host, deadline, super::not_live::run_listing)
}

fn read_off_thread(
    runner: &Arc<dyn RemoteCommandRunner>,
    host: &str,
    deadline: Duration,
    read: fn(&dyn RemoteCommandRunner, &str, Duration) -> RemoteCommandResult,
) -> Option<Answer> {
    let answer: Answer = Arc::new(Mutex::new(None));
    let (runner, slot, host) = (Arc::clone(runner), Arc::clone(&answer), host.to_owned());
    let timeouts = super::connect_timeout::inherited();
    std::thread::Builder::new()
        .name("ngterm.remote-tree".to_owned())
        .spawn(move || {
            timeouts.adopt();
            let result = read(&*runner, &host, deadline);
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        })
        .ok()?;
    Some(answer)
}

/// Takes a finished command's result out of its slot.
pub(crate) fn take_answer(answer: &Answer) -> Option<RemoteCommandResult> {
    answer.lock().unwrap_or_else(PoisonError::into_inner).take()
}

/// An overlay the origin handed over, shown here in an overlay slot (upstream's `OverlayReplica`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReplicaOverlay {
    job: String,
    /// The pane identity a pane overlay covers; `None` for the session-wide slot.
    pane: Option<Uuid>,
    /// The slot generation the replica occupies; a slot holding another one means the replica closed.
    generation: u64,
    /// The job's ssh ended and `--wait` holds the surface.
    ended: bool,
    /// The stream left `connected`: nothing could close the replica later, so it closes when its ssh ends.
    orphaned: bool,
}

/// A reconnect probe in flight.
struct Probe {
    pane: Uuid,
    answer: Answer,
}

/// Every attached row's presentation client and what the viewer side keeps beside them.
#[derive(Default)]
pub(crate) struct ViewerRuntime {
    clients: HashMap<Uuid, PresentationClient>,
    pub(super) transport: Option<Rc<dyn PresentationTransport>>,
    /// Where remote windows' shared ssh connections keep their sockets; `None` runs them without a pool.
    pub(crate) ssh_pool_root: Option<std::path::PathBuf>,
    pub(crate) reconnects: ReconnectBook,
    probes: Vec<Probe>,
    replicas: HashMap<Uuid, Vec<ReplicaOverlay>>,
    /// The File ▸ Attach Remote flows in progress ([`super::attach`]).
    pub(crate) attach_flows: Vec<super::attach::AttachFlow>,
    /// File ▸ Open Remote Window… and File ▸ Detached Sessions… waiting on their picker ([`super::catalog::menu`]).
    pub(crate) catalog_picks: Vec<super::catalog::menu::CatalogPick>,
    /// File ▸ Open Remote Window… asking its host what it serves remote windows from.
    pub(crate) origin_opens: Vec<super::catalog::menu::OriginOpen>,
    /// The pages origins handed to this machine ([`super::replica_page`]).
    pub(crate) pages: super::replica_page::ReplicaPages,
    /// The forwards loopback links clicked in programs on other hosts open through ([`super::link_forward`]).
    pub(crate) link_forwards: super::link_forward::LinkForwards,
    /// Each remote pane's held exit joined with its origin's respawns ([`super::respawn`]).
    pub(crate) respawns: super::respawn::RemoteRespawnBook,
    /// The panes whose attach claims the lead their origin holds a program for, one entry for each request
    /// ([`super::attached_route`]).
    pub(crate) held_claims: Vec<super::attached_route::HeldClaim>,
    /// The GUI's remote companions being created ([`super::companions`]).
    pub(crate) companion_flows: Vec<super::companions::GuiCompanion>,
    /// Attached rows' undos and the menus' reopens of their entries ([`super::attached_recent`]).
    pub(crate) attached_recent: super::attached_recent::AttachedRecentRuntime,
    /// The End Sessions waiting for their origin ([`super::origin_sessions`]).
    pub(crate) end_flows: Vec<super::origin_sessions::EndRun>,
    /// The GUI's actions on attached rows waiting for their origin ([`super::attached_gui`]).
    pub(crate) attached_forwards: Vec<super::attached_gui::GuiForward>,
    /// Page companions their origin handed over, being attached ([`super::companions`]).
    pub(crate) handed_companions: Vec<super::companions::PageAttach>,
    /// Page companions whose page ended on their origin, waiting for its outcome before their rows close.
    pub(crate) page_endings: Vec<super::companions::PageEnding>,
    /// The remote panes whose attach ended, and the notice each shows ([`super::pane_end`]).
    pub(crate) pane_ends: super::pane_end::PaneEndBook,
    /// Remote rows with a pane held, waiting for their origin's listing ([`super::ended_rows`]).
    pub(crate) ended_rows: Vec<super::ended_rows::EndedCheck>,
    /// The machines whose rows saved by an older build wait to attach again ([`super::relaunch`]).
    pub(crate) relaunch_reads: Vec<super::relaunch::RelaunchRead>,
    /// The machines whose restored rows wait for their answer ([`super::restored`]).
    pub(crate) origin_checks: Vec<super::restored::OriginCheck>,
    /// Newly bound panes whose cached layouts must be reconsidered after realization (pane → session).
    pub(super) split_layouts: HashMap<Uuid, Uuid>,
    /// Sessions swapped here while a layout of the session was still pending: its reconcile keeps their order.
    pub(super) swapped_here: HashSet<Uuid>,
    /// The HUD slot generation of the refusal panel a forwarded click opened, by session ([`super::link_click`]).
    pub(crate) link_refusal_huds: HashMap<Uuid, u64>,
    /// The clicks waiting for a file to run an `open` rule on ([`super::opener_clicks`]).
    pub(crate) openers: super::opener_clicks::RemoteOpeners,
    /// The remote windows' connections, by window ([`super::catalog`]).
    pub(crate) catalogs: HashMap<Uuid, super::catalog::run::CatalogRun>,
    /// The server of each page a remote window made there, for the app's lifetime: its outcome is that server's.
    pub(crate) forwarded_pages: HashMap<Uuid, String>,
    /// Rows showing a session of an origin that a terminate or End Session is waiting on, with how many hold each:
    /// their `ended` waits for the last answer ([`super::attached_route`]).
    pub(super) terminating: HashMap<Uuid, usize>,
    /// Terminating rows whose `ended` came before the terminate's reply.
    pub(super) held_ends: HashSet<Uuid>,
    /// The id of the last client made, so a row's recreated client never reuses an earlier one's link keys.
    pub(super) last_client: u64,
    /// What each top-level attached row follows of its origin's companions ([`super::follow`]).
    pub(crate) follows: super::follow::FollowBook,
}

impl ViewerRuntime {
    pub(super) fn with_pool_root(ssh_pool_root: Option<std::path::PathBuf>) -> Self {
        Self {
            ssh_pool_root,
            ..Self::default()
        }
    }
}

impl std::fmt::Debug for ViewerRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewerRuntime")
            .field("clients", &self.clients.keys().collect::<Vec<_>>())
            .field("reconnects", &self.reconnects)
            .field("replicas", &self.replicas)
            .field("pages", &self.pages)
            .finish_non_exhaustive()
    }
}

impl ViewerRuntime {
    /// Whether session `session`'s row has a presentation client, running or not supported by its origin.
    pub(crate) fn streams(&self, session: Uuid) -> bool {
        self.clients.contains_key(&session)
    }

    /// Session `session`'s presentation client, running or not.
    pub(crate) fn client(&self, session: Uuid) -> Option<&PresentationClient> {
        self.clients.get(&session)
    }

    pub(super) fn client_mut(&mut self, session: Uuid) -> Option<&mut PresentationClient> {
        self.clients.get_mut(&session)
    }
}

/// What a frame puts on the row itself: its status, info, context, name and mode, an origin's message event and its
/// mail counts.
fn apply_to_row(store: &mut crate::model::AppStore, effect: ClientEffect, session: Uuid) {
    match effect {
        ClientEffect::Status(status) => store.apply_remote_status(status.as_ref(), session),
        ClientEffect::SnapshotStatus(status) => store.apply_remote_snapshot_status(status.as_ref(), session),
        ClientEffect::Info(info) => store.apply_remote_info(info.as_ref(), session),
        ClientEffect::Context(context) => store.apply_remote_context(context.as_deref(), session),
        ClientEffect::Name(name) => store.apply_remote_name(&name, session),
        ClientEffect::OriginName(name) => store.apply_origin_name(&name, session),
        ClientEffect::Renamed(name) => store.apply_accepted_rename(&name, session),
        ClientEffect::Mode(mode) => store.set_remote_mode(mode, session),
        ClientEffect::Message(message) => store.emit_remote_message(&message, session),
        ClientEffect::Mail(mail) => store.apply_remote_mail(mail, session),
        ClientEffect::LeadDevices(devices) => store.apply_lead_devices(devices.devices(), session),
        _ => {}
    }
}

#[cfg(test)]
impl ViewerRuntime {
    /// Whether no reconnect probe is running.
    pub(crate) fn probes_idle(&self) -> bool {
        self.probes.is_empty()
    }
}

/// The rows a commit's events showed or hid, in order: `remote.opened` is `true`.
pub(crate) fn row_changes(events: &[WindowEvent]) -> Vec<(Uuid, bool)> {
    events
        .iter()
        .filter_map(|event| {
            let shown = match event.event.kind {
                EventKind::RemoteOpened => true,
                EventKind::RemoteClosed => false,
                _ => return None,
            };
            event.event.session.map(|session| (session, shown))
        })
        .collect()
}

impl Core {
    // MARK: - the frontend's side

    /// Installs how a presentation bridge is run (the app's child process; tests a fake).
    pub fn set_presentation_transport(&mut self, transport: Rc<dyn PresentationTransport>) {
        self.remote.viewer.transport = Some(transport);
    }

    /// One line, without its newline, a bridge read; commit afterwards.
    pub fn viewer_line(&mut self, key: LinkKey, line: &[u8]) {
        if self.remote_catalog_line(key, line) {
            return;
        }
        let Some(client) = self
            .remote
            .viewer
            .clients
            .get_mut(&key.session)
            .filter(|client| client.id() == key.client)
        else {
            return;
        };
        let effects = client.receive(key.launch, line, Instant::now());
        self.apply_client_effects(key.session, effects);
    }

    /// A bridge ended with `reason`: a row with a pane held checks whether its origin still has the session
    /// ([`super::ended_rows`]). Commit afterwards.
    pub fn viewer_closed(&mut self, key: LinkKey, reason: &str) {
        if self.remote_catalog_closed(key, reason) {
            return;
        }
        let Some(client) = self
            .remote
            .viewer
            .clients
            .get_mut(&key.session)
            .filter(|client| client.id() == key.client)
        else {
            return;
        };
        let effects = client.link_closed(key.launch, reason, Instant::now());
        self.apply_client_effects(key.session, effects);
        self.check_ended_stream(key.session);
    }

    /// The remote tick (upstream's `startRemoteTick` body): every client reconnects or goes stale on its schedule, the
    /// due reconnect probes start and the finished ones attach their pane again, and the attach flows move on. Commit
    /// afterwards.
    pub fn remote_tick(&mut self, now: Instant) {
        let sessions: Vec<Uuid> = self.remote.viewer.clients.keys().copied().collect();
        for session in sessions {
            let Some(transport) = self.remote.viewer.transport.clone() else {
                break;
            };
            let pool = self.catalog_pool(session);
            let Some(client) = self.remote.viewer.clients.get_mut(&session) else {
                continue;
            };
            let effects = match &pool {
                Some(pool) => client.tick(&row_transport(pool, session, transport.as_ref()), now),
                None => client.tick(transport.as_ref(), now),
            };
            self.apply_client_effects(session, effects);
        }
        self.report_origin_views(now);
        self.tick_catalogs(now);
        self.prune_respawn_book();
        self.prune_pane_ends();
        self.tick_respawn_watches();
        self.tick_restart_follows();
        self.tick_reconnects(now);
        self.advance_host_menus();
        self.visiting(Self::advance_attach_flows);
        self.advance_catalog_picks();
        self.advance_origin_opens();
        self.tick_relaunch(now);
        self.tick_origin_checks(now);
        self.visiting(|core| core.advance_companion_flows(now));
        self.advance_handed_companions();
        self.advance_end_flows();
        self.visiting(|core| core.advance_attached_forwards(now));
        self.reconcile_split_layouts();
        self.settle_page_endings();
        self.advance_ended_rows(now);
        self.advance_attached_recent();
        self.advance_companion_follows(now);
        self.tick_opener_clicks(now);
    }

    /// When the frontend should run [`Core::remote_tick`] next, `None` while nothing remote is up.
    #[must_use]
    pub fn remote_wake(&self) -> Option<Duration> {
        let viewer = &self.remote.viewer;
        let (catalog_probing, catalogs) = self.catalog_wake();
        if catalog_probing
            || self.remote.remotes.checking()
            || !viewer.probes.is_empty()
            || !viewer.attach_flows.is_empty()
            || !viewer.catalog_picks.is_empty()
            || !viewer.origin_opens.is_empty()
            || !viewer.companion_flows.is_empty()
            || !viewer.handed_companions.is_empty()
            || !viewer.end_flows.is_empty()
            || !viewer.attached_forwards.is_empty()
            || !viewer.split_layouts.is_empty()
            || !viewer.page_endings.is_empty()
            || viewer.ended_rows.iter().any(super::ended_rows::EndedCheck::active)
            || !viewer.attached_recent.is_idle()
            || !viewer.follows.is_idle()
            || self.remote.respawns.waiting()
            || self.restart_follows_waiting()
            || self.relaunch_pending() == Some(true)
            || self.origin_checks_pending() == Some(true)
        {
            return Some(POLL);
        }
        // respawn entries keep it alive so the last row's own prune still runs after that row is gone
        let waiting = self.relaunch_pending().is_some() || self.origin_checks_pending().is_some();
        (waiting
            || catalogs
            || !viewer.clients.is_empty()
            || !viewer.reconnects.is_empty()
            || !viewer.ended_rows.is_empty()
            || !viewer.respawns.is_empty()
            || !viewer.openers.is_idle())
        .then_some(TICK)
    }

    /// Every waiting pane and dropped stream retries now, not on its backoff (upstream's `retryRemoteLinksNow`).
    pub fn retry_remote_links_now(&mut self, now: Instant) {
        self.remote.viewer.reconnects.retry_all_now(now);
        self.remote.remotes.recheck();
        self.retry_relaunch_now(now);
        self.remote.viewer.pane_ends.retry(None);
        self.retry_ended_rows_now(now);
        self.retry_origin_checks_now(now);
        for client in self.remote.viewer.clients.values_mut() {
            client.retry_now(now);
        }
        self.remote_tick(now);
    }

    /// Ends every presentation stream of an attached row, the channels of the pages its origin handed over, every
    /// snapshot transfer and every loopback link's forward (the quit path).
    pub fn shutdown_remote_presentations(&mut self) {
        self.shutdown_replica_channels();
        self.end_all_opener_connections();
        self.stop_all_link_forwards();
        self.shutdown_catalogs();
        // every bridge drains in the same window, so one slow origin does not take the others' time
        for client in self.remote.viewer.clients.values() {
            client.close_input();
        }
        let until = Instant::now() + QUIT_DRAIN;
        for client in self.remote.viewer.clients.values_mut() {
            client.finish(until);
        }
        self.remote.viewer.clients.clear();
        if let Some(transport) = &self.remote.viewer.transport {
            transport.shutdown();
        }
    }

    /// Whether the pane carrying `token` waits to be attached again, or for its origin to tell if it still runs: a key
    /// press on it retries ([`Core::retry_pane_reconnect`]) rather than reaching the terminal.
    #[must_use]
    pub fn reconnect_waiting(&self, token: &str) -> bool {
        let viewer = &self.remote.viewer;
        Uuid::parse_str(token)
            .is_ok_and(|pane| viewer.reconnects.waiting(pane) || viewer.pane_ends.waiting(pane).is_some())
    }

    /// The reconnect strip of the pane carrying `token` at `now` (upstream's `RemoteReconnectNote`, with the failed
    /// probes and the next one's countdown): see [`ReconnectBook::note`].
    #[must_use]
    pub fn pane_reconnect_note(&self, token: &str, now: Instant) -> Option<String> {
        let pane = Uuid::parse_str(token).ok()?;
        self.remote.viewer.reconnects.note(pane, now)
    }

    /// The `reconnect` read-back of the pane `pane`.
    pub(crate) fn reconnect_readback(&self, pane: Uuid) -> Option<ngterm_proto::tree::ControlReconnect> {
        let waiting = self.remote.viewer.reconnects.readback(pane);
        waiting.or_else(|| self.end_readback(pane))
    }

    /// The terminal of session `session`'s overlay at generation `generation`, over `pane` (`None` for the
    /// session-wide slot), finished its program while `--wait` holds it (upstream's `replicaOverlayHeld`): a replica
    /// cut off from its stream closes now, since nothing could close it later; otherwise it stays for the user. The
    /// session-wide and the pane overlays count their generations apart, so the replica is matched by its slot too; a
    /// pane overlay's pane is found from its generation, since the role the frontend captured at mount names the other
    /// pane after a swap or none after a promotion (as `pane_overlay_exited`). Whether anything changed; commit
    /// afterwards.
    pub(crate) fn replica_overlay_held(&mut self, session: Uuid, pane: Option<OverlayPane>, generation: u64) -> bool {
        let Some(index) = self.replica_overlay_at(session, pane, generation) else {
            return false;
        };
        let Some(replica) = self
            .remote
            .viewer
            .replicas
            .get_mut(&session)
            .and_then(|replicas| replicas.get_mut(index))
        else {
            return false;
        };
        if replica.orphaned {
            let job = replica.job.clone();
            self.close_replica_overlay(&job, session);
        } else {
            replica.ended = true;
        }
        true
    }

    // MARK: - row visibility

    /// Starts and stops the clients of the rows a commit showed or hid: a soft close hides a row whose panes live on
    /// for undo, and an undo brings it back without an attach, so the client follows the row (upstream's
    /// `remoteRowVisibilityChanged`).
    pub(crate) fn follow_remote_rows(&mut self, rows: Vec<(Uuid, bool)>) {
        // an undo can bring back a restored row that closed before its origin answered
        if rows.iter().any(|(_, shown)| *shown) {
            self.resume_restored_rows();
        }
        for (session, shown) in rows {
            if shown {
                self.start_remote_presentation(session);
            } else {
                self.release_leaving_row(session);
                self.stop_remote_presentation(session);
            }
        }
    }

    /// Where among `session`'s replicas the overlay at `generation` is: the session-wide slot's, or a pane overlay's
    /// when `pane` is set, its pane found from its generation, since the role the frontend captured at mount names the
    /// other pane after a swap or none after a promotion.
    fn replica_overlay_at(&self, session: Uuid, pane: Option<OverlayPane>, generation: u64) -> Option<usize> {
        let identity = match pane {
            Some(_) => Some(self.library().held_session(session).and_then(|found| {
                found
                    .pane_overlays
                    .pane_of(generation)
                    .and_then(|role| found.overlay_pane_identity(role))
            })?),
            None => None,
        };
        self.remote
            .viewer
            .replicas
            .get(&session)?
            .iter()
            .position(|replica| replica.generation == generation && replica.pane == identity)
    }

    /// Whether the overlay terminal at `generation` of `session` (a pane overlay's when `pane` is set) runs a job of
    /// the session's origin (upstream's `overlayRunsOnOrigin`), so a loopback address it prints names that host.
    #[must_use]
    pub fn overlay_runs_on_origin(&self, session: Uuid, pane: Option<OverlayPane>, generation: u64) -> bool {
        self.replica_overlay_at(session, pane, generation).is_some()
    }

    /// A row leaving (soft close, close, window removal) closes every replica overlay and page its origin handed over,
    /// and the origin hears `overlay.closed` while the stream is still up, so an undo brings none of them back (the
    /// replica half of upstream's `releaseLeavingSession`; its replica ask is cancelled with the session's ask). Its
    /// pages are no close of theirs: an origin that speaks `page.detached` hears nothing and parks them when the
    /// stream ends, handing them to the next presenter; an older one hears `page.closed` while the stream is still up.
    pub(super) fn release_leaving_row(&mut self, session: Uuid) {
        self.close_replica_pages(session);
        self.release_link_forwards(session);
        self.sync_pages();
        let jobs: Vec<String> = self
            .remote
            .viewer
            .replicas
            .get(&session)
            .map(|replicas| replicas.iter().map(|replica| replica.job.clone()).collect())
            .unwrap_or_default();
        if jobs.is_empty() {
            return;
        }
        for job in &jobs {
            self.close_replica_overlay(job, session);
        }
        self.sync_replica_overlays();
    }

    /// Opens `session`'s presentation stream (upstream's `startRemotePresentation`); a row not attached, or whose
    /// stream is up, is left alone, and a failure here never touches the terminal attach.
    pub(crate) fn start_remote_presentation(&mut self, session: Uuid) {
        if self.remote.viewer.clients.contains_key(&session) {
            return;
        }
        let Some(found) = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
        else {
            return;
        };
        let (Some(host), Some(state)) = (found.remote_host(), found.remote_presentation()) else {
            return;
        };
        // the server refuses a stream for a session that ended with no scratch running
        if state.binding.catalog_owned && !found.presents_catalog() {
            return;
        }
        let binding = &state.binding;
        let peer = self.remote_row_peer(session, host);
        let Ok(argv) = super::ssh::present_command(host, peer, &binding.remote_session_id) else {
            tracing::error!(%session, "no presentation stream: the origin's session id cannot be sent");
            return;
        };
        // a desktop origin's page root has no stream of its own, so its version is unset; the hello is the check
        let observer = super::follow::observes_membership_only(found);
        let version = if observer {
            Some(super::frames::VERSION)
        } else {
            binding.presentation_version
        };
        let takes_names = found.mirrors_origin_name();
        let host = host.to_owned();
        self.remote.viewer.last_client += 1;
        let mut client =
            PresentationClient::new(session, self.remote.viewer.last_client, argv, version).over_ssh_to(&host);
        client.set_observer(observer);
        client.set_shows_pages(self.shows_replica_pages());
        client.set_peer(peer);
        client.set_shows_picks(true);
        client.set_takes_held(true);
        client.set_echoes_offers(true);
        client.set_shows_progress(true);
        client.set_desktop(true);
        client.set_takes_names(takes_names);
        // a headless viewer has no browser to open one in
        client.set_opens_urls(!self.presenter_only());
        let Some(transport) = self.remote.viewer.transport.clone() else {
            tracing::debug!(%session, "no presentation transport installed");
            return;
        };
        // a catalog row's stream rides its window's shared connections (upstream's `PooledTransport`)
        let effects = match self.catalog_pool(session) {
            Some(pool) => client.start(&row_transport(&pool, session, transport.as_ref()), Instant::now()),
            None => client.start(transport.as_ref(), Instant::now()),
        };
        self.remote.viewer.clients.insert(session, client);
        self.renew_opener_connection(session);
        // a row back from Undo keeps the flag its old stream set; a new stream follows nothing before its snapshot
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.set_follows_companions(false, session);
        }
        self.apply_client_effects(session, effects);
    }

    /// Whether `session` has a stream running as a membership observer.
    pub(super) fn stream_observes(&self, session: Uuid) -> bool {
        self.remote
            .viewer
            .clients
            .get(&session)
            .is_some_and(PresentationClient::observes)
    }

    pub(crate) fn stop_remote_presentation(&mut self, session: Uuid) {
        self.forget_companion_follow(session);
        if let Some(mut client) = self.remote.viewer.clients.remove(&session) {
            client.stop();
        }
        self.end_opener_connection(session);
        if let Some(pool) = self.catalog_pool(session) {
            pool.release(&present_user(session));
        }
        self.modals.drop_replica_picks(session);
    }

    // MARK: - effects

    fn apply_client_effects(&mut self, session: Uuid, effects: Vec<ClientEffect>) {
        let observer = self.stream_observes(session);
        for effect in effects {
            if observer {
                self.apply_observer_effect(session, effect);
                continue;
            }
            self.apply_client_effect(session, effect);
        }
    }

    fn apply_client_effect(&mut self, session: Uuid, effect: ClientEffect) {
        match effect {
            effect @ (ClientEffect::Status(_)
            | ClientEffect::SnapshotStatus(_)
            | ClientEffect::Info(_)
            | ClientEffect::Context(_)
            | ClientEffect::Name(_)
            | ClientEffect::OriginName(_)
            | ClientEffect::Renamed(_)
            | ClientEffect::Mode(_)
            | ClientEffect::Message(_)
            | ClientEffect::Mail(_)
            | ClientEffect::LeadDevices(_)) => {
                if let Some(store) = self.library_mut().store_for_session_mut(session) {
                    apply_to_row(store, effect, session);
                }
            }
            ClientEffect::Connection(connection) => {
                if matches!(connection, RemoteConnection::Failed(_)) {
                    self.renew_opener_connection(session);
                }
                let connected = connection == RemoteConnection::Connected;
                self.companion_stream_changed(&connection, session);
                self.set_remote_connection(session, connection);
                if connected {
                    self.remote.viewer.pane_ends.retry(Some(session));
                    self.check_held_panes(session);
                    self.retry_restored_row_now(session);
                }
            }
            ClientEffect::Ended => self.remote_origin_ended(session),
            ClientEffect::Hud(hud) => self.show_remote_hud(hud.as_ref(), session),
            ClientEffect::Notify(notify) => self.mirror_notification(session, &notify),
            ClientEffect::Sound(sound) => self.play_remote_sound(session, sound),
            ClientEffect::Progress(progress) => self.apply_remote_progress(&progress, session, Instant::now()),
            ClientEffect::JobProgress(progress) => self.apply_remote_job_progress(&progress, session, Instant::now()),
            ClientEffect::OpenUrl(url) => self.open_presented_url(session, &url),
            ClientEffect::Layout(layout) => self.apply_remote_layout(&layout, session),
            effect @ (ClientEffect::AskRequest(_)
            | ClientEffect::AskDismiss(_)
            | ClientEffect::PickRequest(_)
            | ClientEffect::PickDismiss(_)) => self.apply_dialog_effect(session, effect),
            ClientEffect::OverlayRequest(overlay) => {
                if !self.show_replica_overlay(&overlay, session) {
                    self.answer_origin(
                        session,
                        Body::OverlayRejected(PresentationOverlayChange::job(overlay.job)),
                    );
                }
            }
            ClientEffect::OverlayClose(change) => {
                self.close_replica_overlay(&change.job, session);
            }
            ClientEffect::OverlayResize(change) => self.resize_replica_overlay(&change, session),
            ClientEffect::PageRequest(page) => {
                if let Err(reason) = self.show_replica_page(&page, session) {
                    self.reject_page(session, page, reason);
                }
            }
            ClientEffect::PageClose(change) => self.close_replica_page(&change, session),
            ClientEffect::PageCommand(command) => self.apply_replica_page_command(&command, session),
            ClientEffect::Respawns(respawns, seed) => self.apply_remote_respawns(&respawns, seed, session),
            ClientEffect::CompanionPage(companion) => self.attach_handed_companion(session, &companion),
            ClientEffect::LinkRefused(reason, click) => {
                if let Some(click) = click {
                    self.retire_refused_opener(click);
                }
                self.refuse_remote_link_click(session, reason);
            }
            ClientEffect::LinkSnapshot(snapshot) => self.receive_link_snapshot(session, &snapshot),
            ClientEffect::Warn(reason) => tracing::warn!(%session, %reason, "presentation stream"),
            // desktop shows no agent chat, so its hello never lists the kind
            // `Acked` and `Look`: only the mobile core pings, and takes a look
            ClientEffect::Acked | ClientEffect::Agent(_) | ClientEffect::Look(_) => {}
            ClientEffect::Companions(list) => self.apply_origin_companions(list, session),
        }
    }

    /// A membership observer's effect: its state never reaches the row, so the page channel keeps the row's lifetime,
    /// notice and read-back.
    fn apply_observer_effect(&mut self, session: Uuid, effect: ClientEffect) {
        match effect {
            ClientEffect::Connection(connection) => self.companion_stream_changed(&connection, session),
            ClientEffect::Companions(list) => self.apply_origin_companions(list, session),
            ClientEffect::Ended => self.forget_companion_follow(session),
            ClientEffect::Warn(reason) => tracing::info!(%session, %reason, "membership stream"),
            _ => {}
        }
    }

    /// Sends what this machine answered to `session`'s origin; dropped with no stream.
    pub(crate) fn answer_origin(&self, session: Uuid, body: Body) {
        if let Some(client) = self.remote.viewer.clients.get(&session) {
            client.answer(body);
        }
    }

    /// The origin panes this machine leads in row `session` (upstream's `originLeads`), the claim its presentation
    /// stream reports: its primary and split panes that lead here, by their origin twins; a pane with no twin claims
    /// nothing.
    pub(crate) fn origin_leads(&self, session: Uuid) -> BTreeSet<Uuid> {
        let Some(found) = self.presented_session(session) else {
            return BTreeSet::new();
        };
        let Some(state) = found.remote_presentation() else {
            return BTreeSet::new();
        };
        std::iter::once(found.pane_identity)
            .chain(found.split_pane_identity)
            .filter(|pane| self.live.leads.role(*pane) == Some(crate::live::lead::LeadRole::Leader))
            .filter_map(|pane| state.binding.remote_pane(pane))
            .collect()
    }

    /// Reports to each attached row's origin the panes this machine leads there now, when the set changed since that
    /// link last heard it: run on every commit, so a hello answer, a layout, a lead change or a rewritten binding is
    /// reported once it lands (upstream's `refreshLeads` on those events and the tick).
    pub(crate) fn report_origin_leads(&mut self) {
        let sessions: Vec<Uuid> = self.remote.viewer.clients.keys().copied().collect();
        for session in sessions {
            let leads = self.origin_leads(session);
            if let Some(client) = self.remote.viewer.clients.get_mut(&session) {
                client.report_leads(leads);
            }
        }
    }

    /// The origin panes this machine shows in row `session` while it is in use (upstream's `viewed`), by their origin
    /// twins.
    fn origin_views(&self, session: Uuid) -> BTreeSet<Uuid> {
        let Some(found) = self.presented_session(session) else {
            return BTreeSet::new();
        };
        let Some(state) = found.remote_presentation() else {
            return BTreeSet::new();
        };
        std::iter::once(found.pane_identity)
            .chain(found.split_pane_identity)
            .filter(|pane| self.pane_shown(found, *pane))
            .filter_map(|pane| state.binding.remote_pane(pane))
            .collect()
    }

    /// Reports to each attached row's origin what this machine shows of it and whether the machine is in use: on every
    /// commit, and on the tick, which repeats a report before it gets old there.
    pub(crate) fn report_origin_views(&mut self, now: Instant) {
        let sessions: Vec<Uuid> = (self.remote.viewer.clients.iter())
            .filter(|(_, client)| client.link_speaks(super::hub::VIEW_REPORT_KIND))
            .map(|(session, _)| *session)
            .collect();
        if sessions.is_empty() {
            return;
        }
        let in_use = self.machine_in_use();
        for session in sessions {
            let views = if in_use == Some(true) {
                self.origin_views(session)
            } else {
                BTreeSet::new()
            };
            if let Some(client) = self.remote.viewer.clients.get_mut(&session) {
                client.report_views(views, in_use, now);
            }
        }
    }

    /// Asks the origin of row `session` to hand back the question that it holds for the twin of `pane`. Whether it holds
    /// one.
    pub(crate) fn hand_back_to_origin(&mut self, session: Uuid, pane: Uuid) -> bool {
        let twin = self.origin_twin(session, pane);
        let client = self.remote.viewer.clients.get_mut(&session);
        twin.zip(client).is_some_and(|(twin, client)| client.hand_back(twin))
    }

    /// Whether the origin of row `session` holds a question for the twin of `pane`.
    pub(crate) fn origin_holds_question(&self, session: Uuid, pane: Uuid) -> bool {
        self.origin_twin(session, pane)
            .zip(self.remote.viewer.clients.get(&session))
            .is_some_and(|(twin, client)| client.holds_question(twin))
    }

    /// The origin's pane that `pane` of row `session` shows.
    fn origin_twin(&self, session: Uuid, pane: Uuid) -> Option<Uuid> {
        self.presented_session(session)?
            .remote_presentation()?
            .binding
            .remote_pane(pane)
    }

    /// Whether `session`'s origin knows this machine leads one of its panes ([`PresentationClient::claims_lead`]).
    pub(crate) fn claims_origin_lead(&self, session: Uuid) -> bool {
        self.remote
            .viewer
            .clients
            .get(&session)
            .is_some_and(PresentationClient::claims_lead)
    }

    /// Whether `session`'s origin listed `kind` in its last hello answer; false with no stream client.
    pub(crate) fn origin_speaks(&self, session: Uuid, kind: &str) -> bool {
        self.remote
            .viewer
            .clients
            .get(&session)
            .is_some_and(|client| client.origin_speaks(kind))
    }

    /// What the streams of `session` and of its group's root left out of their hello answers; nothing with no stream
    /// client or no answer yet. The root's stream carries the group's page companions. Each terminal row has its own
    /// names, and the stream of a page root asks for none.
    pub(crate) fn group_stream_lacks(&self, session: Uuid) -> super::peer::StreamLacks {
        let root = self
            .library()
            .store_for_session(session)
            .map_or(session, |store| store.group_root(session));
        let lacks = |row: Uuid| {
            let client = self.remote.viewer.clients.get(&row);
            client.map(PresentationClient::lacks).unwrap_or_default()
        };
        let group = lacks(root);
        super::peer::StreamLacks {
            names: group.names || lacks(session).names,
            ..group
        }
    }

    /// Whether `session`'s origin speaks `kind` on a link that is up now; false with no stream client.
    pub(crate) fn origin_link_speaks(&self, session: Uuid, kind: &str) -> bool {
        self.remote
            .viewer
            .clients
            .get(&session)
            .is_some_and(|client| client.link_speaks(kind))
    }

    /// Moves the stream's state; leaving `connected` orphans the replica overlays: a held surface closes now, and a
    /// running one keeps its program and closes when its ssh ends, since no later stream adopts it.
    pub(super) fn set_remote_connection(&mut self, session: Uuid, connection: RemoteConnection) {
        let left = self
            .library_mut()
            .store_for_session_mut(session)
            .is_some_and(|store| store.set_remote_connection(connection, session));
        if !left {
            return;
        }
        // the origin parks a handed-over page when the stream goes (an older one ends it), and nothing could reach it
        // from here
        self.close_replica_pages(session);
        self.modals.drop_replica_picks(session);
        let replicas = self.remote.viewer.replicas.get(&session).cloned().unwrap_or_default();
        for replica in replicas {
            if replica.ended {
                self.close_replica_overlay(&replica.job, session);
            } else if let Some(kept) = self
                .remote
                .viewer
                .replicas
                .get_mut(&session)
                .and_then(|replicas| replicas.iter_mut().find(|kept| kept.job == replica.job))
            {
                kept.orphaned = true;
            }
        }
    }

    /// A notification the origin sent, delivered as this machine's own and never relayed onward.
    fn mirror_notification(&mut self, session: Uuid, notify: &PresentationNotify) {
        let Some(window) = self.library().window_holding_session(session) else {
            return;
        };
        // the origin's `notify`, which takes the control slot here too (upstream's `send(toSession:)`)
        let slot = crate::commands::notify::BannerSlot::Control;
        self.deliver_notification(window, session, slot, &notify.title, &notify.body);
    }

    /// Plays a status sound `session`'s origin handed over instead of playing it (upstream's `playRemoteSound`): the
    /// frame's name, or for the blocked marker this machine's own blocked sound, none or empty playing nothing. The
    /// origin checked the name against its own sounds and stayed silent, so one unknown here plays the alert sound.
    fn play_remote_sound(&mut self, session: Uuid, sound: PresentationSound) {
        if self.presented_session(session).is_none() {
            return;
        }
        let Some(name) = sound
            .name
            .or_else(|| self.settings().blocked_status_sound_name.clone())
            .filter(|name| !name.is_empty())
        else {
            return;
        };
        if crate::model::is_known_sound(&name) {
            self.play_status_sound(name);
        } else {
            tracing::info!(%session, sound = %name, "a status sound from the origin is unknown here, playing the alert");
            self.play_status_sound("default".to_owned());
        }
    }

    /// Shows, updates or removes the HUD mirrored from `session`'s origin (upstream's `showRemoteHud`): only a panel the
    /// bridge opened is ever replaced or closed, and a panel this machine's own program put up is left alone. This
    /// machine counts down what is left of the origin's interval, not the configured one again.
    fn show_remote_hud(&mut self, hud: Option<&PresentationHud>, session: Uuid) {
        let Some(found) = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .filter(|found| found.remote_presentation().is_some())
        else {
            return;
        };
        let Some(hud) = hud.filter(|hud| hud.remaining != Some(0.0)) else {
            if let Some(store) = self.library_mut().store_for_session_mut(session) {
                store.close_bridged_hud(session);
            }
            return;
        };
        let bridged = found.hud_bridged();
        // a refusal panel gives way, since nothing would show this HUD again once it hides
        if !bridged && found.overlay.hud_active() && !self.shows_remote_link_refusal(session) {
            return;
        }
        let mut spec = hud.spec.clone();
        spec.hide_after = hud.remaining;
        let pane = found
            .local_pane(hud.pane.as_ref())
            .filter(|pane| found.renders_overlay_pane(*pane));
        let placement = Placement { pane, pane_id: None };
        let target = uuid_string(session);
        let shown = if bridged {
            crate::commands::hud::update(self, Some(&target), None, &spec, &placement)
        } else {
            crate::commands::hud::open(self, Some(&target), None, spec, &placement)
        };
        match shown {
            Ok(_) => {
                if let Some(store) = self.library_mut().store_for_session_mut(session) {
                    store.mark_hud_bridged(session);
                }
            }
            Err(error) => tracing::info!(%session, %error, "mirrored HUD not shown"),
        }
    }

    // MARK: - replica asks

    /// Shows an ask the origin handed over (upstream's `showReplicaAsk` and `presentReplicaAsk`): over the mapped pane or
    /// the session, a GUI one only on a target shown on screen and a pane one only over a pane laid out, as the local
    /// rule, unless the origin takes held dialogs ([`Core::origin_takes_held_dialogs`], for a pane only one that lists
    /// `offer.id`): there it waits hidden until its row or pane shows. It carries its form and cancel role and a draft
    /// of its own here. False when it cannot be shown, which the caller reports as a refusal.
    fn show_replica_ask(&mut self, ask: &PresentationAsk, session: Uuid) -> bool {
        let Some(window) = self.library().window_holding_session(session) else {
            return false;
        };
        let Some(store) = self.library().store(window) else {
            return false;
        };
        let Some(found) = store
            .session(session)
            .filter(|found| found.remote_presentation().is_some())
        else {
            return false;
        };
        // a pane not laid out here waits only for an origin that numbers hand-overs; the GUI rule also takes a headless
        // one (upstream's `originSupports(offerIdentityKind)` and `originHoldsWork`)
        let pane_waits = self.origin_speaks(session, super::hub::OFFER_ID_KIND);
        let holds = self.origin_takes_held_dialogs(session);
        let mut pane_identity = None;
        if ask.pane.is_some() {
            let Some(role) = found
                .local_pane(ask.pane.as_ref())
                .filter(|role| pane_waits || found.renders_overlay_pane(*role))
            else {
                return false;
            };
            pane_identity = found.overlay_pane_identity(role);
        }
        // a GUI one keeps the local rule of refusing a target not on screen (upstream's `guiTargetShown`): the row
        // selected, and neither a terminal zoom nor the dashboard covering the window
        let shown = store.selected_session_id() == Some(session)
            && self.zoom_target(window).is_none()
            && self.dashboard(window).is_none();
        if ask.style == AskStyle::Gui && !shown && !holds {
            return false;
        }
        let pending = PendingAsk {
            id: ask.id.clone(),
            title: ask.title.clone(),
            message: ask.message.clone(),
            buttons: ask.buttons.clone(),
            default_id: ask.default_id.clone(),
            destructive_id: ask.destructive_id.clone(),
            style: ask.style,
            align: ask.align,
            width: ask.width,
            anchor: None,
            form: ask.form(),
            cancel_id: ask.cancel_id.clone(),
        };
        self.library_mut()
            .store_mut(window)
            .is_some_and(|store| store.open_replica_ask(session, pending, pane_identity, ask.owner, ask.offer))
    }

    /// Shows an ask or a pick the origin handed over, or refuses it so the origin takes it back; takes one down that
    /// the origin ended.
    fn apply_dialog_effect(&mut self, session: Uuid, effect: ClientEffect) {
        match effect {
            ClientEffect::AskRequest(ask) if !self.show_replica_ask(&ask, session) => {
                let reference = PresentationAskRef {
                    id: ask.id,
                    owner: ask.owner,
                    offer: ask.offer,
                };
                self.answer_origin(session, Body::AskRejected(reference));
            }
            ClientEffect::AskDismiss(reference) => self.dismiss_replica_ask(&reference, session),
            ClientEffect::PickRequest(pick) if !self.show_replica_pick(&pick, session) => {
                let reference = PresentationPickRef {
                    id: pick.id,
                    owner: pick.owner,
                    offer: pick.offer,
                };
                self.answer_origin(session, Body::PickRejected(reference));
            }
            ClientEffect::PickDismiss(reference) => self.dismiss_replica_pick(&reference, session),
            _ => {}
        }
    }

    /// Whether `session`'s origin hands over dialogs this machine holds until it can show them, instead of refusing
    /// them: a headless one, which has no screen to take them back to, and one that lists `offer.id` (upstream's
    /// `originHoldsDialogs`).
    pub(crate) fn origin_takes_held_dialogs(&self, session: Uuid) -> bool {
        let headless = self
            .presented_session(session)
            .and_then(Session::remote_presentation)
            .is_some_and(|state| state.binding.origin_headless);
        headless || self.origin_speaks(session, super::hub::OFFER_ID_KIND)
    }

    /// Takes a replica down without answering it, once its origin ended the ask or moved it (upstream's
    /// `dismissReplicaAsk`). Like upstream's, a dismissal names no hand-over.
    fn dismiss_replica_ask(&mut self, reference: &PresentationAskRef, session: Uuid) {
        let Some(store) = self.library_mut().store_for_session_mut(session) else {
            return;
        };
        let replica = store
            .session(session)
            .and_then(Session::ask)
            .is_some_and(|pending| pending.replica == Some(reference.owner) && pending.ask.id == reference.id);
        if replica {
            store.release_session_ask(session);
        }
    }

    /// Sends each ended replica's outcome to its origin (upstream's `onReplicaResolved`): the button id with the form's
    /// payload (the field text, or the selection and the free-form row's text), none for Escape or the cancel button,
    /// and a refusal for a cancel here, so the origin takes it back.
    pub(crate) fn answer_replica_asks(&mut self, ended: &[EndedAsk]) {
        use ngterm_proto::ControlAskOutcome;
        for ask in ended {
            let Some(owner) = ask.replica else {
                continue;
            };
            let body = match ask.result.result {
                ControlAskOutcome::Answered => Body::AskResolve(PresentationAskAnswer {
                    id: ask.id.clone(),
                    owner,
                    button: ask.result.id.clone(),
                    text: ask.result.text.clone(),
                    selected: ask.result.selected.clone(),
                    offer: ask.offer,
                }),
                ControlAskOutcome::Escaped => Body::AskResolve(PresentationAskAnswer {
                    id: ask.id.clone(),
                    owner,
                    button: None,
                    text: None,
                    selected: None,
                    offer: ask.offer,
                }),
                ControlAskOutcome::Cancelled | ControlAskOutcome::Pending => Body::AskRejected(PresentationAskRef {
                    id: ask.id.clone(),
                    owner,
                    offer: ask.offer,
                }),
            };
            self.answer_origin(ask.session, body);
        }
    }

    // MARK: - replica overlays

    /// Shows an overlay the origin handed over (upstream's `showReplicaOverlay` and `presentReplicaOverlay`): a local
    /// overlay running the job's helper on the origin over ssh, in the mapped pane or the session-wide slot. False when
    /// the slot is taken or the pane is not shown here, which the caller reports as a refusal.
    fn show_replica_overlay(&mut self, overlay: &PresentationOverlay, session: Uuid) -> bool {
        let Some(store) = self.library_mut().store_for_session_mut(session) else {
            return false;
        };
        let Some(found) = store
            .session(session)
            .filter(|found| found.remote_presentation().is_some())
        else {
            return false;
        };
        let peer = store.remote_peer_of(found);
        let Some(Ok(argv)) = found.remote_host().map(|host| {
            let peer = peer.unwrap_or_else(|| super::peer::peer_of(host));
            super::ssh::run_job_command(host, peer, &overlay.job, overlay.token.as_deref())
        }) else {
            return false;
        };
        let program = OverlayProgram {
            command: super::viewer_run::program_line(&argv),
            wait: overlay.wait,
            size_percent: overlay.size_percent,
            points: overlay.points(),
            background_color: overlay.background_color.clone(),
            legacy_keys: found.remote_origin_needs_legacy_keys(),
            ..OverlayProgram::default()
        };
        let (pane, generation) = if overlay.pane.is_some() {
            let Some(role) = found.local_pane(overlay.pane.as_ref()) else {
                return false;
            };
            let identity = found.overlay_pane_identity(role);
            if store.open_pane_overlay(session, role, program).is_err() {
                return false;
            }
            let generation = store
                .session(session)
                .and_then(|found| found.pane_overlay(role))
                .map(|open| open.generation);
            (identity, generation)
        } else {
            let occupied = found.overlay.active && !found.overlay.hud_active();
            if occupied || !store.open_overlay(session, program) {
                return false;
            }
            (None, store.session(session).map(|found| found.overlay.generation))
        };
        let Some(generation) = generation else {
            return false;
        };
        if overlay.follow {
            store.select_session(Some(session));
            tracing::info!(%session, job = %overlay.job, "origin follow: selected the row of a replica overlay");
        }
        self.remote
            .viewer
            .replicas
            .entry(session)
            .or_default()
            .push(ReplicaOverlay {
                job: overlay.job.clone(),
                pane,
                generation,
                ended: false,
                orphaned: false,
            });
        true
    }

    /// The slot whose terminal shows the origin's `job` now: a pane overlay moves with its pane.
    pub(crate) fn replica_surface(&self, job: &str, session: Uuid) -> Option<ZoomSurface> {
        let replicas = self.remote.viewer.replicas.get(&session)?;
        let replica = replicas.iter().find(|replica| replica.job == job)?;
        let found = self.library().held_session(session)?;
        let Some(identity) = replica.pane else {
            return (found.overlay.generation == replica.generation).then_some(ZoomSurface::Overlay);
        };
        let role = found.pane_role_for_identity(identity)?;
        let open = found.pane_overlay(role)?;
        (open.generation == replica.generation).then_some(ZoomSurface::of_overlay_pane(role))
    }

    /// Takes down the overlay showing `job`, once its origin closed it (upstream's `closeReplicaOverlay`), while its
    /// slot still holds the replica's generation: an overlay that replaced it before the record was pruned stays.
    fn close_replica_overlay(&mut self, job: &str, session: Uuid) -> bool {
        self.replica_surface(job, session)
            .is_some_and(|surface| self.end_overlay(session, surface.overlay_pane()))
    }

    /// Resizes the session-wide replica showing the change's job (upstream's `resizeReplicaOverlay`).
    fn resize_replica_overlay(&mut self, change: &PresentationOverlayChange, session: Uuid) {
        let generation = self
            .remote
            .viewer
            .replicas
            .get(&session)
            .and_then(|replicas| {
                replicas
                    .iter()
                    .find(|replica| replica.job == change.job && replica.pane.is_none())
            })
            .map(|replica| replica.generation);
        let Some(store) = self.library_mut().store_for_session_mut(session) else {
            return;
        };
        if generation.is_some() && store.session(session).map(|found| found.overlay.generation) == generation {
            store.resize_overlay_with_points(session, change.size_percent, change.points());
        }
    }

    /// Tells each origin about the replicas whose surface went here, whatever closed it (upstream's
    /// `onReplicaOverlayClosed`): a replica whose slot no longer holds its generation is gone. Runs on every commit.
    pub(crate) fn sync_replica_overlays(&mut self) {
        let sessions: Vec<Uuid> = self.remote.viewer.replicas.keys().copied().collect();
        for session in sessions {
            let replicas = self.remote.viewer.replicas.remove(&session).unwrap_or_default();
            let (kept, gone): (Vec<ReplicaOverlay>, Vec<ReplicaOverlay>) = replicas
                .into_iter()
                .partition(|replica| self.replica_shown(session, replica));
            for replica in gone {
                self.answer_origin(
                    session,
                    Body::OverlayClosed(PresentationOverlayChange::job(replica.job)),
                );
            }
            if !kept.is_empty() {
                self.remote.viewer.replicas.insert(session, kept);
            }
        }
    }

    /// Whether session `session`'s session-wide slot shows an overlay its origin handed over (upstream's
    /// `overlayReplica`), which takes no point sizes: the origin sizes it by a percent.
    pub(crate) fn shows_replica_overlay(&self, session: Uuid) -> bool {
        self.remote.viewer.replicas.get(&session).is_some_and(|replicas| {
            replicas
                .iter()
                .any(|replica| replica.pane.is_none() && self.replica_shown(session, replica))
        })
    }

    /// Whether `replica`'s slot still holds it.
    fn replica_shown(&self, session: Uuid, replica: &ReplicaOverlay) -> bool {
        let library = self.library();
        let Some(found) = library.held_session(session) else {
            return false;
        };
        match replica.pane {
            None => found.overlay.program_active() && found.overlay.generation == replica.generation,
            Some(identity) => found
                .pane_role_for_identity(identity)
                .and_then(|role| found.pane_overlay(role))
                .is_some_and(|open| open.generation == replica.generation),
        }
    }

    // MARK: - reconnecting panes

    /// The attach wrapper reported that ssh lost the connection (upstream's `PaneLead.linkLost` and
    /// `waitToReconnect`): only the pane's current attachment is believed, and only an origin that reported a role
    /// before (or a reconnect still waiting for its first report) covers the fresh attach. Whether it was taken.
    pub(crate) fn remote_link_lost(&mut self, session: Uuid, token: &str, notice: &RemoteLinkNotice) -> bool {
        let scratch = self
            .library()
            .held_session(session)
            .is_some_and(|found| found.pane_role_for_token(token) == Some(StatusPane::Scratch));
        if scratch && self.catalog_scratch_stopped(session) {
            return true;
        }
        let Ok(pane) = Uuid::parse_str(token) else {
            return false;
        };
        if self.live.leads.nonce(pane) != Some(notice.nonce.as_str()) {
            return false;
        }
        let wait = Wait {
            cover: self.live.leads.role(pane).is_some() || self.live.leads.reattaching(pane),
            reclaim: self.live.leads.reclaim_after_drop(pane),
            lost: true,
        };
        let library = self.library();
        let Some(found) = library.held_session(session) else {
            return false;
        };
        let Some(host) = found.remote_host().map(str::to_owned) else {
            return false;
        };
        if !matches!(
            found.pane_role_for_token(token),
            Some(StatusPane::Left | StatusPane::Right)
        ) {
            return false;
        }
        self.remote
            .viewer
            .reconnects
            .wait(pane, session, &host, wait, Instant::now());
        true
    }

    /// The pane `pane` retries now, its backoff over.
    pub(crate) fn retry_reconnect(&mut self, pane: Uuid, now: Instant) {
        self.remote.viewer.reconnects.retry_now(pane, now);
    }

    /// Runs the due probes and attaches each pane whose host answered (upstream's `tickReconnects`).
    fn tick_reconnects(&mut self, now: Instant) {
        for pane in self.remote.viewer.reconnects.due(now) {
            let argv = self
                .remote
                .viewer
                .reconnects
                .entry(pane)
                .filter(|entry| self.waiting_surface(pane, entry.session))
                .and_then(|entry| {
                    let argv = super::ssh::probe_command(&entry.host).ok()?;
                    let deadline = super::connect_timeout::after_connect(&entry.host, PROBE_DEADLINE);
                    Some((argv, deadline, entry.session))
                });
            // a catalog pane reconnects through its pool, whose master comes back once for all its panes
            let answer = argv.and_then(|(argv, deadline, session)| {
                let pool = self.catalog_pool(session);
                run_pooled_off_thread(pool.as_ref(), &[], &self.remote.runner, argv, deadline)
            });
            match answer {
                Some(answer) => self.remote.viewer.probes.push(Probe { pane, answer }),
                None => self.remote.viewer.reconnects.cancel(pane),
            }
        }
        let probes = std::mem::take(&mut self.remote.viewer.probes);
        for probe in probes {
            let Some(result) = take_answer(&probe.answer) else {
                self.remote.viewer.probes.push(probe);
                continue;
            };
            self.probe_finished(probe.pane, &result, now);
        }
    }

    fn probe_finished(&mut self, pane: Uuid, result: &RemoteCommandResult, now: Instant) {
        let Some(entry) = self
            .remote
            .viewer
            .reconnects
            .finished(pane, result.status == 0, &result.stderr, now)
        else {
            return;
        };
        if !self.waiting_surface(pane, entry.session) {
            return;
        }
        if self.is_catalog_scratch(entry.session, pane) {
            self.replace_scratch_attachment(entry.session, pane);
            return;
        }
        if self.is_origin_scratch(entry.session, pane) {
            self.replace_origin_scratch_attachment(entry.session, entry.reclaim);
            return;
        }
        // a row hidden for undo keeps waiting; finalizing its close lets the next due probe drop it
        let shown = self.library().store_for_session(entry.session).is_some();
        let lead = LeadAttachment::reclaiming(entry.reclaim.clone());
        if shown && self.reattach_remote_pane(entry.session, pane, lead, entry.cover) {
            return;
        }
        let wait = Wait {
            cover: entry.cover,
            reclaim: entry.reclaim,
            lost: entry.lost,
        };
        self.remote
            .viewer
            .reconnects
            .wait(pane, entry.session, &entry.host, wait, now);
    }

    /// Whether the pane `pane` of session `session` still has its terminal, its row in a window or a pending close.
    fn waiting_surface(&self, pane: Uuid, session: Uuid) -> bool {
        let library = self.library();
        if self.is_catalog_scratch(session, pane) || self.is_origin_scratch(session, pane) {
            return library
                .held_session(session)
                .is_some_and(|found| found.scratch_surface.is_present());
        }
        library
            .held_session(session)
            .and_then(|found| found.pane_role_for_identity(pane).map(|role| (found, role)))
            .is_some_and(|(found, role)| found.overlay_pane_slot(role).is_present())
    }

    /// Whether `pane` is the server scratch of remote window row `session`.
    fn is_catalog_scratch(&self, session: Uuid, pane: Uuid) -> bool {
        self.library()
            .held_session(session)
            .and_then(|found| found.catalog_scratch)
            .is_some_and(|mark| mark.identity == pane)
    }

    /// Replaces the remote replica `pane` of session `session` with a fresh ssh attach of its daemon under `lead`
    /// (upstream's `PaneReattach.launch` remote half), covered until its first report when `cover`. False when the
    /// binding cannot attach the pane again.
    pub(crate) fn reattach_remote_pane(
        &mut self,
        session: Uuid,
        pane: Uuid,
        lead: LeadAttachment,
        cover: bool,
    ) -> bool {
        // only a row in a window's tree: the frontend installs no replacement in a pending close, and a rotated nonce
        // would then drop every later report of the terminal an undo brings back
        let Some(found) = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
        else {
            return false;
        };
        let Some(role) = found.pane_role_for_identity(pane) else {
            return false;
        };
        let Some(token) = found
            .overlay_pane_slot(role)
            .get()
            .map(|surface| surface.pane_token().to_owned())
        else {
            return false;
        };
        let Some(state) = found.remote_presentation() else {
            return false;
        };
        let (Some(origin), Some(daemon)) = (state.binding.origin.as_ref(), state.binding.daemon(pane)) else {
            return false;
        };
        // a catalog pane's attach rides its window's pool (upstream's `PaneLead.catalogChannel`)
        let channel = self.catalog_pool(session).map(|pool| pool.lease(&pane_user(pane)));
        let attach = super::ssh::pooled_attach_pane_command(
            &origin.host,
            &origin.endpoint,
            daemon,
            Some(&lead),
            channel.as_deref(),
        );
        let Ok(command) = attach else {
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
        // An absent decision removes the inherited variable in Host::prepare before applying these variables.
        // kept until the frontend reports the replacement installed or dropped, as a live pane's reattach
        self.begin_replacement_lead(&token, pane, lead, cover);
        self.remote.viewer.respawns.attach_started(pane, session);
        self.request_pane_replacement(crate::commands::live::PaneReplacement {
            session,
            token,
            command,
            attach: None,
            env,
            cwd: None,
            remote: true,
            legacy_keys,
        });
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.remote_pane_resumed(pane, session);
        }
        self.remote.viewer.pane_ends.clear_pane(pane);
        // a stream stopped because the session was gone from its origin follows the pane back
        self.start_remote_presentation(session);
        true
    }

    /// Whether `identity` names a pane of a session attached from another machine.
    pub(crate) fn pane_is_remote(&self, identity: Uuid) -> bool {
        let library = self.library();
        library
            .open_ids()
            .into_iter()
            .filter_map(|window| library.store(window))
            .any(|store| {
                store.sessions().any(|session| {
                    session.remote_host().is_some() && session.pane_role_for_identity(identity).is_some()
                })
            })
    }
}

#[cfg(test)]
#[path = "viewer_tests.rs"]
mod tests;
