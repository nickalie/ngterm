//! One remote window's connection to its server (upstream's `RemoteCatalogClient` and the window half of
//! `ControlServer+RemoteCatalog.swift`): the `version` probe, the catalog stream, its retries and its watchdog, and
//! the rows the stream's catalog becomes.
//!
//! Event-driven, as the presentation client is: the remote tick moves the probe, the retry and the watchdog on, and
//! the stream's lines and end reach [`Core::viewer_line`] and [`Core::viewer_closed`] under the window's link key.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ngterm_proto::{AppIdentity, CatalogVersions, ControlRemoteWindow, ControlResult, Request, Response};
use uuid::Uuid;

use super::actions::{Prepared, RemoteActions};
use super::claims::LeadClaims;
use super::origin_window::{self, OriginProbe, RemoteOrigin};
use super::page::PageClaim;
use super::pool::{SshConnectionPool, pane_user, run_pooled_off_thread};
use super::stream::{CatalogState, CatalogStream};
use super::view_state::RemoteWindowViewState;
use super::{PROBE_DEADLINE, SILENCE_LIMIT, retry_delay};
use crate::Core;
use crate::catalog::frames::{
    self, CatalogFrame, CatalogHello, CatalogPane, CatalogSession, CatalogSnapshot, CatalogWorkspace,
};
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::live::lead::LeadAttachment;
use crate::model::{
    AppStore, CatalogBinding, CatalogRowCommands, CatalogRowContext, RemoteSource, Session, catalog_pane_attachable,
};
use crate::pane_env::uuid_string;
use crate::remote::client::{LinkKey, PresentationLink, PresentationTransport};
use crate::remote::reconnect::Wait;
use crate::remote::ssh;
use crate::remote::tree::{self, RemoteCommandResult, RemoteCommandRunner};
use crate::remote::viewer::{Answer, run_off_thread, take_answer};
use crate::remote::viewer_run::ViewerRun;
use crate::resolve::trimmed;
use crate::windows::WindowRequest;

/// How often a waiting `window.remote.open` looks whether its window settled.
const OPEN_POLL: Duration = Duration::from_millis(50);
/// How many looks it takes before answering anyway: 20 s, the probe's deadline with room to spare.
const OPEN_POLLS: u32 = 400;

/// The pool user the catalog stream and the `version` probe's master hold.
const CATALOG_USER: &str = "catalog";
/// How long a closing window's `ssh -O exit` may take.
const POOL_EXIT_DEADLINE: Duration = Duration::from_secs(5);

const OPEN_REQUIRES_HOST: &str = "window.remote.open requires a host";
const NOT_A_HOST: &str = "window.remote.open: not a host ssh can be given";

/// What the window reads of its server's `version`: only an ngterm adds the `conformance` block, so an agterm-server's
/// answer is read without it (upstream's optional `ControlResult` fields).
#[derive(Debug, Default, serde::Deserialize)]
struct ProbeAnswer {
    #[serde(default)]
    app: Option<AppIdentity>,
    #[serde(default)]
    versions: Option<CatalogVersions>,
    /// A desktop app's catalog of its windows.
    #[serde(default, rename = "macCatalog")]
    mac_catalog: Option<CatalogVersions>,
}

/// A row this window asked its server for, to select once the catalog brings it, unless the selection moved from
/// `baseline`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PendingSelection {
    pub(crate) created: Uuid,
    pub(crate) baseline: Option<Uuid>,
    /// The person at the window asked for the row, not a control request, so Back returns from it.
    pub(crate) visit: bool,
}

impl PendingSelection {
    pub(crate) fn select(self, store: &mut AppStore) {
        if store.selected_session_id() != self.baseline {
            return;
        }
        store.select_session(Some(self.created));
        if self.visit {
            store.record_visit(self.baseline, self.created);
        }
    }
}

/// One remote window's connection.
pub(crate) struct CatalogRun {
    window: Uuid,
    client: u64,
    pub(crate) stream: CatalogStream,
    view: RemoteWindowViewState,
    launch: u64,
    link: Option<Box<dyn PresentationLink>>,
    attempt: usize,
    retry_at: Option<Instant>,
    probe: Option<Answer>,
    last_frame: Instant,
    pub(crate) actions: RemoteActions,
    /// The window's shared ssh connections; `None` on Windows.
    pub(crate) pool: Option<SshConnectionPool>,
    /// A created row to select once the catalog brings it.
    pub(crate) pending_selection: Option<PendingSelection>,
    /// Whether this machine shows the server's page rows; a viewer without web views is sent none.
    page_rows: bool,
    /// The page rows' claims of a view of their server's page, by row.
    pub(crate) pages: HashMap<Uuid, PageClaim>,
    /// Whether the saved focus set, filter and flagged order were given back, which only the first snapshot does.
    window_view_applied: bool,
    /// Workspaces this window made with `--collapsed` whose rows have not arrived yet.
    pub(crate) pending_collapse: HashSet<Uuid>,
    /// Batches of operations whose next one waits for the reply of the operation id beside it.
    pub(crate) ordered: Vec<(String, VecDeque<Prepared>)>,
    /// The desktop window this window shows; `None` for `ngterm-headless`'s one catalog.
    pub(crate) origin_window: Option<Uuid>,
    /// The leads this window owes its user on a desktop origin.
    pub(crate) claims: LeadClaims,
}

impl std::fmt::Debug for CatalogRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CatalogRun")
            .field("window", &self.window)
            .field("state", self.stream.state())
            .field("launch", &self.launch)
            .finish_non_exhaustive()
    }
}

impl CatalogRun {
    /// The stream client this run was opened with; a run opened again for the same window has another.
    pub(crate) const fn client(&self) -> u64 {
        self.client
    }

    fn new(window: Uuid, client: u64, source: &RemoteSource, view: RemoteWindowViewState, now: Instant) -> Self {
        Self {
            window,
            client,
            stream: CatalogStream::new(&source.host),
            view,
            launch: 0,
            link: None,
            attempt: 0,
            retry_at: None,
            probe: None,
            last_frame: now,
            actions: RemoteActions::with_pool(None),
            pool: None,
            pending_selection: None,
            page_rows: false,
            pages: HashMap::new(),
            window_view_applied: false,
            pending_collapse: HashSet::new(),
            ordered: Vec::new(),
            origin_window: source.origin_window,
            claims: LeadClaims::default(),
        }
    }

    fn with_pool(mut self, pool: Option<SshConnectionPool>) -> Self {
        self.actions = RemoteActions::with_pool(pool.clone());
        self.actions.origin_window = self.origin_window;
        self.pool = pool;
        self
    }

    /// Whether the `version` probe is out.
    pub(crate) const fn probing(&self) -> bool {
        self.probe.is_some()
    }

    /// Whether a page row's claim waits on the server.
    fn claims_busy(&self) -> bool {
        self.pages.values().any(|claim| matches!(claim, PageClaim::Asking(_)))
    }

    /// Asks the server's `version`, unless a probe or a stream is already up or the window was refused.
    fn connect(&mut self, runner: &Arc<dyn RemoteCommandRunner>, now: Instant) {
        self.retry_at = None;
        if self.probe.is_some() || self.link.is_some() || self.stream.state().is_refused() {
            return;
        }
        let Ok(argv) = ssh::control_command(self.stream.host(), self.stream.peer(), &["version"]) else {
            self.stream.refuse(NOT_A_HOST.to_owned());
            return;
        };
        // the stream's master comes up first, so the probe and everything the snapshot attaches share it; without one
        // the attempt fails here rather than connect on its own
        let first: Vec<String> = self.pool.iter().map(|pool| pool.lease(CATALOG_USER)).collect();
        match run_pooled_off_thread(self.pool.as_ref(), &first, runner, argv, PROBE_DEADLINE) {
            Some(answer) => self.probe = Some(answer),
            None => self.lost(self.no_answer(), now),
        }
    }

    fn no_answer(&self) -> String {
        format!("{} did not answer", self.stream.host())
    }

    /// The probe answered: a server that can serve the window gets its stream, one that cannot is refused for good,
    /// and one that did not answer is retried.
    fn probed(&mut self, result: &RemoteCommandResult, transport: Option<&dyn PresentationTransport>, now: Instant) {
        let reply = (result.status == 0)
            .then(|| serde_json::from_str::<Response<ProbeAnswer>>(result.stdout.trim()).ok())
            .flatten()
            .filter(|reply| reply.ok);
        let Some(reply) = reply else {
            self.lost(self.no_answer(), now);
            return;
        };
        let version = reply.result.unwrap_or_default();
        if self.stream.check_versions(
            version.versions.as_ref(),
            version.mac_catalog.as_ref(),
            version.app.as_ref(),
        ) {
            self.open(transport, now);
        }
    }

    /// Subscribes: the stream opens with this window's hello, which asks for page rows when this machine shows them.
    fn open(&mut self, transport: Option<&dyn PresentationTransport>, now: Instant) {
        let (Some(transport), Ok(mut argv)) = (transport, ssh::catalog_command(self.stream.host())) else {
            return;
        };
        if let Some(pool) = &self.pool {
            let path = pool.lease(CATALOG_USER);
            argv = ssh::waiting_for_connection(&ssh::pooled(argv, &path), self.stream.host(), &path);
        }
        self.stream.subscribing();
        self.claims.subscribing();
        self.launch += 1;
        self.last_frame = now;
        let link = transport.open(
            &argv,
            LinkKey {
                session: self.window,
                client: self.client,
                launch: self.launch,
            },
        );
        if let Ok(hello) = frames::encode(&CatalogFrame::Hello(CatalogHello {
            version: frames::VERSION,
            page_rows: self.page_rows.then_some(true),
            window: self.origin_window.map(uuid_string),
            ..CatalogHello::default()
        })) {
            link.send(&hello);
        }
        self.link = Some(link);
    }

    fn resubscribe(&mut self, transport: Option<&dyn PresentationTransport>, now: Instant) {
        self.drop_link();
        self.open(transport, now);
    }

    fn drop_link(&mut self) {
        if let Some(link) = self.link.take() {
            link.stop();
        }
    }

    /// The stream was lost for `reason`: Disconnected, and a retry after the backoff.
    fn lost(&mut self, reason: String, now: Instant) {
        if self.stream.state().is_refused() {
            return;
        }
        tracing::info!(window = %self.window, %reason, "remote window disconnected");
        self.stream.connection_lost(reason);
        self.retry_at = Some(now + retry_delay(self.attempt));
        self.attempt += 1;
    }

    /// Moves the probe, the retry and the watchdog on.
    fn tick(
        &mut self,
        runner: &Arc<dyn RemoteCommandRunner>,
        transport: Option<&dyn PresentationTransport>,
        now: Instant,
    ) {
        if let Some(result) = self.probe.as_ref().and_then(take_answer) {
            self.probe = None;
            self.probed(&result, transport, now);
        }
        if self.retry_at.is_some_and(|at| now >= at) {
            self.connect(runner, now);
        }
        if self.link.is_some() && now.duration_since(self.last_frame) > SILENCE_LIMIT {
            self.drop_link();
            let reason = format!(
                "no word from {} for {} seconds",
                self.stream.host(),
                SILENCE_LIMIT.as_secs()
            );
            self.lost(reason, now);
        }
    }

    /// One line of launch `launch`; a late line of a replaced launch is dropped.
    fn receive(
        &mut self,
        launch: u64,
        line: &[u8],
        transport: Option<&dyn PresentationTransport>,
        now: Instant,
        bind: &mut dyn FnMut(Uuid) -> bool,
    ) -> Option<bool> {
        if launch != self.launch || self.link.is_none() {
            return None;
        }
        self.last_frame = now;
        let Ok(frame) = frames::decode(line) else {
            self.resubscribe(transport, now);
            return None;
        };
        // a desktop's window that closed may open again, so its stream ends and the window waits out the backoff
        if let CatalogFrame::Refused { reason, r#final: false } = &frame {
            let reason = reason.clone();
            self.drop_link();
            self.lost(reason, now);
            return None;
        }
        let received = self.stream.receive(frame, bind);
        if let (Some(reply), Some(link)) = (&received.reply, &self.link)
            && let Ok(line) = frames::encode(reply)
        {
            link.send(&line);
        }
        match self.stream.state() {
            CatalogState::Connected => self.attempt = 0,
            CatalogState::Refused(_) => {
                self.drop_link();
                return received.moved;
            }
            CatalogState::Connecting | CatalogState::Disconnected(_) => {}
        }
        if self.stream.needs_snapshot() {
            self.resubscribe(transport, now);
        }
        received.moved
    }

    /// Launch `launch` ended for `reason`; the end of a replaced launch changes nothing.
    fn closed(&mut self, launch: u64, reason: &str, now: Instant) {
        if launch != self.launch || self.link.is_none() {
            return;
        }
        self.link = None;
        let reason = format!("the catalog stream from {} ended: {reason}", self.stream.host());
        self.lost(reason, now);
    }

    /// Ends the stream and every retry; the window keeps what it shows.
    fn stop(&mut self) {
        self.probe = None;
        self.retry_at = None;
        self.drop_link();
        self.actions.stop();
    }

    /// The leads the window's view saved for its panes, by pane identity, while its first snapshot is reconciled; none
    /// after it.
    fn first_snapshot_reclaims(&self) -> HashMap<Uuid, String> {
        let saved = self.view.sessions.values().flat_map(|session| &session.leads);
        saved
            .filter(|_| !self.window_view_applied)
            .map(|(pane, lead)| (*pane, lead.clone()))
            .collect()
    }

    /// Ends the stream and every retry, and the window's shared connections with them: the window closed.
    fn close(&mut self, runner: &Arc<dyn RemoteCommandRunner>) {
        self.stop();
        for command in self.pool.as_ref().map(SshConnectionPool::close).unwrap_or_default() {
            let _ended = run_off_thread(runner, command, POOL_EXIT_DEADLINE);
        }
    }
}

/// The commands a remote window's panes run, the leads their attaches register, and the running panes whose lead this
/// machine takes.
struct RowCommands<'a> {
    host: &'a str,
    leads: Vec<(Uuid, LeadAttachment)>,
    /// The leads the window saved, by pane identity, which an attach without the claim takes back: on the window's
    /// first snapshot only, so a resnapshot or a reattached row never takes back a lead saved before the open.
    reclaims: HashMap<Uuid, String>,
    /// `(pane, row)` of each running pane to take the lead of.
    running_claims: Vec<(Uuid, Uuid)>,
    pool: Option<&'a SshConnectionPool>,
    /// Rows whose scratch attach claims ([`LeadClaims::held_scratches`]).
    held_scratches: HashSet<Uuid>,
    /// The rows of those whose scratch attach was made.
    claimed_scratches: Vec<Uuid>,
}

impl RowCommands<'_> {
    /// The control path pane `pane`'s attach rides (its lease kept while the catalog lists it).
    fn channel(&self, pane: &CatalogPane) -> Option<String> {
        self.pool.map(|pool| pool.lease(&pane_user(pane.identity)))
    }
}

impl<'a> RowCommands<'a> {
    fn new(host: &'a str, pool: Option<&'a SshConnectionPool>) -> Self {
        Self {
            host,
            leads: Vec::new(),
            reclaims: HashMap::new(),
            running_claims: Vec::new(),
            pool,
            held_scratches: HashSet::new(),
            claimed_scratches: Vec::new(),
        }
    }
}

impl CatalogRowCommands for RowCommands<'_> {
    /// Claims the lead only when the window owes it ([`LeadClaims`]): a remote window attaches again on every
    /// reconnect, and a claim each time would take the pane from another machine at every network blip.
    fn attach(&mut self, pane: &CatalogPane, claim: bool) -> String {
        let lead = if claim {
            LeadAttachment::new(true)
        } else {
            LeadAttachment::reclaiming(self.reclaims.get(&pane.identity).cloned())
        };
        let path = self.channel(pane);
        let attach =
            ssh::pooled_attach_pane_command(self.host, &pane.endpoint, &pane.daemon, Some(&lead), path.as_deref());
        let Ok(command) = attach else {
            tracing::error!(host = %self.host, pane = %pane.identity, "a remote window's server listed a pane ngterm cannot address");
            return unaddressable(&format!("ngterm: {} listed a pane ngterm cannot address", self.host));
        };
        self.leads.push((pane.identity, lead));
        command
    }

    fn claim_running(&mut self, pane: Uuid, session: Uuid) {
        self.running_claims.push((pane, session));
    }

    /// Unmanaged, unless the server holds the scratch's program for this attach, which then claims the lead.
    fn scratch(&mut self, pane: &CatalogPane, session: Uuid) -> String {
        let path = self.channel(pane);
        let lead = self
            .held_scratches
            .contains(&session)
            .then(|| LeadAttachment::new(true));
        let attach =
            ssh::pooled_attach_pane_command(self.host, &pane.endpoint, &pane.daemon, lead.as_ref(), path.as_deref());
        let Ok(command) = attach else {
            return unaddressable(&format!("ngterm: {} listed a scratch ngterm cannot address", self.host));
        };
        if let Some(lead) = lead {
            self.held_scratches.remove(&session);
            self.claimed_scratches.push(session);
            self.leads.push((pane.identity, lead));
        }
        command
    }

    fn ended(&mut self) -> String {
        ssh::ended_command(self.host)
    }
}

/// A pane's command that says `line` and runs nothing else.
pub(crate) fn unaddressable(line: &str) -> String {
    if cfg!(windows) {
        return ViewerRun::Held {
            text: format!("{line}\r\n"),
        }
        .line();
    }
    let script = format!(
        "printf '%s\\n' {}; exit 1",
        crate::command_restore::shell_quoted_line(&[line])
    );
    crate::command_restore::shell_quoted_line(&["/usr/bin/env", "/bin/sh", "-c", script.as_str()])
}

/// `ids` as the wire's sorted list, `None` when empty.
fn wire_ids(ids: &std::collections::BTreeSet<Uuid>) -> Option<Vec<String>> {
    (!ids.is_empty()).then(|| ids.iter().copied().map(uuid_string).collect())
}

/// The first row of `store`'s tree.
fn first_row(store: &AppStore) -> Option<Uuid> {
    store.sessions().next().map(Session::id)
}

impl Core {
    /// Starts a connection for every open remote window that has none, and ends those of windows no longer open:
    /// closing a remote window detaches it, and its server keeps every session.
    pub(crate) fn sync_remote_windows(&mut self) {
        let open = self.library.open_remote_windows();
        let gone: Vec<Uuid> = self
            .remote
            .viewer
            .catalogs
            .keys()
            .filter(|window| !open.contains(window))
            .copied()
            .collect();
        for window in gone {
            if let Some(mut run) = self.remote.viewer.catalogs.remove(&window) {
                run.close(&self.remote.runner);
            }
            self.stop_link_forwards(window);
        }
        for window in open {
            if !self.remote.viewer.catalogs.contains_key(&window) {
                self.start_catalog(window);
            }
        }
    }

    fn start_catalog(&mut self, window: Uuid) {
        let Some(source) = self.library.remote_source(window).cloned() else {
            return;
        };
        let host = source.host.clone();
        let view = self
            .persistence
            .as_ref()
            .map(|persistence| RemoteWindowViewState::load(&persistence.remote_view_path(window)))
            .unwrap_or_default();
        if let Some(store) = self.library.store_mut(window) {
            store.catalog_detached_sessions = view.detached_sessions.iter().copied().collect();
            store.catalog_detached_workspaces = view.detached_workspaces.iter().copied().collect();
        }
        let pool = self.remote_window_pool(window, &host);
        let now = (self.remote.clock)();
        self.remote.viewer.last_client += 1;
        let mut run = CatalogRun::new(window, self.remote.viewer.last_client, &source, view, now).with_pool(pool);
        run.claims = LeadClaims::new(self.library.take_open_claim(window));
        run.page_rows = self.shows_replica_pages();
        run.connect(&self.remote.runner, now);
        self.remote.viewer.catalogs.insert(window, run);
        self.catalog_state_changed(window);
    }

    /// Window `window`'s shared ssh connections, keyed by the state directory and the window so two windows or two
    /// state directories never share a master; `None` without a pool root, or one that cannot be made.
    fn remote_window_pool(&self, window: Uuid, host: &str) -> Option<SshConnectionPool> {
        let root = self.remote.viewer.ssh_pool_root.as_deref()?;
        if !super::pool::prepare_root(root) {
            tracing::warn!(root = %root.display(), "remote window runs without shared ssh connections");
            return None;
        }
        let state = self
            .persistence
            .as_ref()
            .map(|persistence| persistence.directory().display().to_string())
            .unwrap_or_default();
        let key = format!("{state}|{}", uuid_string(window));
        Some(SshConnectionPool::new(
            host,
            root,
            &key,
            Arc::clone(&self.remote.runner),
        ))
    }

    /// A line of a remote window's stream; false when `key` names no remote window's current client.
    pub(crate) fn remote_catalog_line(&mut self, key: LinkKey, line: &[u8]) -> bool {
        let transport = self.remote.viewer.transport.clone();
        let now = (self.remote.clock)();
        let window = key.session;
        let Some(run) = self
            .remote
            .viewer
            .catalogs
            .get_mut(&window)
            .filter(|run| run.client == key.client)
        else {
            return false;
        };
        let before = run.stream.state().clone();
        let library = &mut self.library;
        let mut duplicate = None;
        let mut bind = |catalog: Uuid| match library.bind_catalog(catalog, window) {
            CatalogBinding::Duplicate(other) => {
                duplicate = Some(other);
                false
            }
            CatalogBinding::Bound | CatalogBinding::Rebound { .. } => true,
        };
        let moved = run.receive(key.launch, line, transport.as_deref(), now, &mut bind);
        if moved == Some(true) {
            run.claims.snapshot(run.stream.desktop_origin());
        }
        let changed = run.stream.state() != &before;
        if let Some(snapshot) = moved {
            self.reconcile_catalog(window);
            self.remote_catalog_moved(window, snapshot);
        }
        if changed {
            self.catalog_state_changed(window);
        }
        if let Some(other) = duplicate {
            self.settle_duplicate_window(window, other);
        }
        true
    }

    /// The end of a remote window's stream; false when `key` names no remote window's current client.
    pub(crate) fn remote_catalog_closed(&mut self, key: LinkKey, reason: &str) -> bool {
        let now = (self.remote.clock)();
        let Some(run) = self
            .remote
            .viewer
            .catalogs
            .get_mut(&key.session)
            .filter(|run| run.client == key.client)
        else {
            return false;
        };
        let before = run.stream.state().clone();
        run.closed(key.launch, reason, now);
        if *run.stream.state() != before {
            self.catalog_state_changed(key.session);
        }
        true
    }

    /// Moves every remote window's probe, retry and watchdog on.
    pub(crate) fn tick_catalogs(&mut self, now: Instant) {
        let transport = self.remote.viewer.transport.clone();
        let windows: Vec<Uuid> = self.remote.viewer.catalogs.keys().copied().collect();
        for window in windows {
            let Some(run) = self.remote.viewer.catalogs.get_mut(&window) else {
                continue;
            };
            let before = run.stream.state().clone();
            run.tick(&self.remote.runner, transport.as_deref(), now);
            if run.stream.state() != &before {
                self.catalog_state_changed(window);
            }
            self.poll_remote_actions(window);
            self.tick_catalog_pages(window, now);
        }
    }

    /// Whether a remote window waits on its probe, or holds a connection at all: `(probing, any)`.
    pub(crate) fn catalog_wake(&self) -> (bool, bool) {
        let catalogs = &self.remote.viewer.catalogs;
        let busy = |run: &CatalogRun| run.probing() || run.actions.busy() || run.claims_busy();
        (catalogs.values().any(busy), !catalogs.is_empty())
    }

    /// Ends every remote window's stream (the quit path).
    pub(crate) fn shutdown_catalogs(&mut self) {
        for run in self.remote.viewer.catalogs.values_mut() {
            run.close(&self.remote.runner);
        }
    }

    fn catalog_state_changed(&mut self, window: Uuid) {
        if let Some(run) = self.remote.viewer.catalogs.get(&window) {
            tracing::info!(%window, state = ?run.stream.state(), "remote window connection");
        }
        if let Some(store) = self.library.store_mut(window) {
            store.schedule_tree_changed();
        }
    }

    /// Window `window` turned out to show the catalog window `other` shows: `other` is raised in its place, and
    /// `window` goes.
    fn settle_duplicate_window(&mut self, window: Uuid, other: Uuid) {
        if let Some(mut run) = self.remote.viewer.catalogs.remove(&window) {
            run.close(&self.remote.runner);
        }
        self.stop_link_forwards(window);
        self.open_window(other);
        self.request_window(WindowRequest::Raise(other));
        self.take_frontmost(other);
        match self.persistence.as_mut() {
            Some(persistence) => persistence.remove_window(&mut self.library, window),
            None => self.library.remove_window(window),
        }
    }

    /// Brings window `window`'s rows to its catalog (upstream's `RemoteCatalogMirror.reconcile`), starting and
    /// stopping the presentation streams of rows whose session ended or whose scratch came or went.
    pub(super) fn reconcile_catalog(&mut self, window: Uuid) {
        let Some(run) = self.remote.viewer.catalogs.get(&window) else {
            return;
        };
        let Some(catalog) = run.stream.catalog().cloned() else {
            return;
        };
        let host = run.stream.host().to_owned();
        let desktop = run.stream.desktop_origin();
        let mut view = run.view.clone();
        view.collapsed_workspaces.extend(run.pending_collapse.iter().copied());
        let reclaims = run.first_snapshot_reclaims();
        let held_scratches = run.claims.held_scratches().clone();
        let Some(store) = self.library.store_mut(window) else {
            return;
        };
        let (shown, forgot) = super::detach::shown_catalog(&catalog, store, &view);
        let kept: HashSet<Uuid> = shown
            .iter()
            .flat_map(|workspace| workspace.sessions.iter().map(CatalogSession::id))
            .collect();
        let leaving: Vec<(Uuid, bool)> = store
            .sessions()
            .map(Session::id)
            .filter(|id| !kept.contains(id))
            .map(|id| (id, false))
            .collect();
        // a leaving row's stream ends before the row is torn down (upstream's `catalogRowRemoved`)
        self.follow_remote_rows(leaving);
        let Some(store) = self.library.store_mut(window) else {
            return;
        };
        let presented: HashMap<Uuid, bool> = store
            .sessions()
            .map(|session| (session.id(), session.presents_catalog()))
            .collect();
        let pool = self
            .remote
            .viewer
            .catalogs
            .get(&window)
            .and_then(|run| run.pool.clone());
        let mut commands = RowCommands {
            reclaims,
            held_scratches,
            ..RowCommands::new(&host, pool.as_ref())
        };
        let filtering = store.focus.enabled;
        let Some(claims) = self.remote.viewer.catalogs.get_mut(&window).map(|run| &mut run.claims) else {
            return;
        };
        let rows = Rows {
            catalog: &catalog,
            shown: &shown,
            view: &view,
            desktop,
        };
        let Some(store) = self.library.store_mut(window) else {
            return;
        };
        mirror_rows(store, &rows, &mut commands, claims);
        let view_changed = forgot || store.focus.enabled != filtering;
        let restored = self
            .remote
            .viewer
            .catalogs
            .get_mut(&window)
            .is_some_and(|run| follow_window_view(run, store, &catalog, &shown, &view));
        let streams = changed_presentations(store, &presented);
        self.begin_catalog_leads(commands.leads, &commands.running_claims);
        self.follow_remote_rows(streams);
        // a pane the shown catalog dropped gives its channel back; the attaches above leased the ones it lists
        if let Some(pool) = &pool {
            release_dropped_panes(pool, &shown);
        }
        self.attach_catalog_pages(window);
        if view_changed && !restored {
            self.save_window_checked(window);
        }
    }

    /// Takes the lead of what an operation this machine sent brought into desktop window `window` (upstream's
    /// `claimLead`): `rows` it created, reopened or undid now or once the catalog brings them, and the split it added
    /// to `new_split` once that runs. A headless origin's window claims only the rows of an operation that asked it to
    /// hold their program (`held`): its own terminal leads them there, and only another leader lets the program run.
    pub(crate) fn claim_catalog_rows(&mut self, window: Uuid, rows: &[Uuid], new_split: Option<Uuid>, held: bool) {
        let Some(run) = self.remote.viewer.catalogs.get_mut(&window) else {
            return;
        };
        let desktop = run.stream.desktop_origin();
        if !desktop && !held {
            return;
        }
        let new_split = new_split.filter(|_| desktop);
        let host = run.stream.host().to_owned();
        let pool = run.pool.clone();
        let catalog = run.stream.catalog().cloned();
        let Some(store) = self.library.store_mut(window) else {
            return;
        };
        let mut commands = RowCommands::new(&host, pool.as_ref());
        let mut context = CatalogRowContext {
            host: &host,
            protocol: catalog.as_ref().map_or(0, |catalog| catalog.versions.protocol),
            headless: !desktop,
            commands: &mut commands,
        };
        let claims = &mut run.claims;
        for &row in rows {
            let entry = catalog
                .as_ref()
                .and_then(|catalog| catalog.session(row))
                .filter(|_| store.session(row).is_some());
            let Some(entry) = entry else {
                claims.wait_for_row(row);
                continue;
            };
            let ready: Vec<CatalogPane> = entry
                .panes
                .iter()
                .filter(|pane| catalog_pane_attachable(pane, &entry.fields))
                .cloned()
                .collect();
            store.claim_catalog_lead(row, &ready, &mut context);
            claims.await_unattached(entry);
        }
        if let Some(row) = new_split {
            claims.wait_for_split(row);
            let split = catalog
                .as_ref()
                .and_then(|catalog| catalog.session(row))
                .and_then(|entry| running_split(store, entry));
            if let Some(split) = split {
                claims.split_claimed(row);
                store.claim_catalog_lead(row, &[split], &mut context);
            }
        }
        let (leads, running) = (commands.leads, commands.running_claims);
        if desktop {
            self.begin_catalog_leads(leads, &running);
            return;
        }
        // the held program waits for this claim: a running attach is replaced at once, not on a report to come
        self.begin_catalog_leads(leads, &[]);
        for (pane, session) in running {
            self.reattach_pane(session, &uuid_string(pane), true);
        }
    }

    /// Registers the leads of the attaches a reconcile or a claim set, and takes the lead of the running panes it
    /// claimed.
    fn begin_catalog_leads(&mut self, leads: Vec<(Uuid, LeadAttachment)>, running: &[(Uuid, Uuid)]) {
        for (identity, lead) in leads {
            self.live.leads.begin(identity, lead, false);
        }
        for &(pane, session) in running {
            self.claim_running_pane(session, pane);
        }
    }

    /// Parks row `session`'s remote window scratch whose current attach ended while the catalog still lists it (upstream's
    /// `catalogScratchStopped`), or an attached row's origin scratch while the origin's layout lists it
    /// ([`Core::origin_scratch_stopped`]): its screen and shown state stay, and it attaches again. False for any other
    /// scratch, which keeps its own close.
    pub(crate) fn catalog_scratch_stopped(&mut self, session: Uuid) -> bool {
        let Some(found) = self.library.held_session(session) else {
            return false;
        };
        let Some(mark) = found.catalog_scratch else {
            return false;
        };
        if !found
            .remote_presentation()
            .is_some_and(|state| state.binding.catalog_owned)
        {
            return self.origin_scratch_stopped(session);
        }
        let host = found.remote_host().map(str::to_owned);
        let listed = self.listed_scratch(session).map(|(pane, _)| pane.identity);
        if let Some(host) = host.filter(|_| found.scratch_surface.is_present() && listed == Some(mark.identity)) {
            let now = (self.remote.clock)();
            self.remote
                .viewer
                .reconnects
                // a server window's scratch attaches with no lead
                .wait(mark.identity, session, &host, Wait::default(), now);
        }
        true
    }

    /// Swaps row `session`'s stopped scratch attach for a fresh one of `pane` (upstream's `replaceScratchAttachment`),
    /// the scratch left shown or hidden as the catalog has it. False once the catalog changed that scratch.
    pub(crate) fn replace_scratch_attachment(&mut self, session: Uuid, pane: Uuid) -> bool {
        let Some((listed, host)) = self
            .listed_scratch(session)
            .filter(|(listed, _)| listed.identity == pane)
        else {
            return false;
        };
        let pool = self.catalog_pool(session);
        let Some(store) = self.library.store_for_session_mut(session) else {
            return false;
        };
        let attached = store.session(session).is_some_and(|row| {
            row.scratch_surface.is_present() && row.catalog_scratch.is_some_and(|mark| mark.identity == pane)
        });
        if !attached {
            return false;
        }
        let mut commands = RowCommands::new(&host, pool.as_ref());
        store.replace_scratch_surface(session, commands.scratch(&listed, session));
        true
    }

    /// The shared ssh connections of the remote window holding catalog row `session` (upstream's `catalogPool`);
    /// `None` for any other row.
    pub(crate) fn catalog_pool(&self, session: Uuid) -> Option<SshConnectionPool> {
        let found = self.library.held_session(session)?;
        let catalog_owned = found
            .remote_presentation()
            .is_some_and(|state| state.binding.catalog_owned);
        if !catalog_owned {
            return None;
        }
        let window = self.library.window_id_for_session(session)?;
        self.remote.viewer.catalogs.get(&window)?.pool.clone()
    }

    /// The scratch the catalog of row `session`'s remote window lists for it, with that window's host.
    fn listed_scratch(&self, session: Uuid) -> Option<(CatalogPane, String)> {
        let window = self.library.window_id_for_session(session)?;
        let stream = &self.remote.viewer.catalogs.get(&window)?.stream;
        let scratch = stream.catalog()?.session(session)?.fields.scratch.as_ref()?;
        Some((scratch.pane.clone(), stream.host().to_owned()))
    }

    /// The `remote` node of window `window`, `None` for a local one: its server, catalog and connection, the
    /// connection absent while the window is closed.
    pub(crate) fn remote_window_node(&self, window: Uuid) -> Option<ControlRemoteWindow> {
        let source = self.library.remote_source(window)?;
        let state = self.library.is_open(window).then(|| {
            self.remote
                .viewer
                .catalogs
                .get(&window)
                .map_or(CatalogState::Connecting, |run| run.stream.state().clone())
        });
        let (state, reason) = state.as_ref().map(CatalogState::wire).unzip();
        Some(ControlRemoteWindow {
            host: source.host.clone(),
            catalog_id: source.catalog_id.map(uuid_string),
            state: state.map(str::to_owned),
            reason: reason.flatten().map(str::to_owned),
            detached_sessions: self
                .library
                .store(window)
                .and_then(|store| wire_ids(&store.catalog_detached_sessions)),
            detached_workspaces: self
                .library
                .store(window)
                .and_then(|store| wire_ids(&store.catalog_detached_workspaces)),
            operations: self.remote_operations(window),
            origin: self
                .remote
                .viewer
                .catalogs
                .get(&window)
                .filter(|run| run.stream.desktop_origin())
                .map(|_| "mac".to_owned()),
            origin_window: source.origin_window.map(uuid_string),
        })
    }

    /// The connection of remote window `window`; `None` for a local or closed one.
    #[must_use]
    pub fn remote_window_state(&self, window: Uuid) -> Option<&CatalogState> {
        self.remote.viewer.catalogs.get(&window).map(|run| run.stream.state())
    }

    /// The window remote window `window` turned out to be: the one already showing its server's catalog, `window`
    /// itself once its connection left Connecting or it closed, and `None` while it still connects.
    fn settled_remote_window(&self, window: Uuid) -> Option<Uuid> {
        if let Some(other) = self.library.remote_duplicate_of(window) {
            return Some(other);
        }
        match self.remote_window_state(window) {
            Some(CatalogState::Connecting) => None,
            _ => Some(window),
        }
    }
}

/// Gives back the channels of `pool` held by panes `shown` no longer lists.
fn release_dropped_panes(pool: &SshConnectionPool, shown: &[CatalogWorkspace]) {
    let panes = shown
        .iter()
        .flat_map(|workspace| &workspace.sessions)
        .flat_map(|session| {
            let scratch = session.fields.scratch.as_ref().map(|scratch| &scratch.pane);
            session.panes.iter().chain(scratch)
        })
        .map(|pane| pane_user(pane.identity))
        .collect();
    pool.retain(&panes, "pane:");
}

/// After a reconcile of `run`'s window: selects a created row that arrived, drops the folds owed to workspaces now
/// shown and, on the first snapshot only, gives back the window's focus set, filter and flagged order (upstream's
/// `applyWindow`). Whether it gave them back.
fn follow_window_view(
    run: &mut CatalogRun,
    store: &mut AppStore,
    catalog: &CatalogSnapshot,
    shown: &[CatalogWorkspace],
    view: &RemoteWindowViewState,
) -> bool {
    if let Some(pending) = run
        .pending_selection
        .take_if(|pending| store.session(pending.created).is_some())
    {
        pending.select(store);
    }
    run.pending_collapse
        .retain(|id| shown.iter().all(|workspace| workspace.id != *id));
    if run.window_view_applied {
        return false;
    }
    run.window_view_applied = true;
    view.apply_window(store, &parked_flags(catalog, store));
    true
}

/// The server's flagged sessions with no row here (upstream's `parkedFlags`): those the window detached, and those not
/// shown yet.
fn parked_flags(catalog: &CatalogSnapshot, store: &AppStore) -> HashSet<Uuid> {
    catalog
        .workspaces
        .iter()
        .flat_map(|workspace| &workspace.sessions)
        .filter(|session| session.fields.flagged == Some(true) && store.session(session.id()).is_none())
        .map(CatalogSession::id)
        .collect()
}

/// What one reconcile brings a window's rows to: its catalog, `shown` (the catalog without what the window detached),
/// the window's view, and whether the origin is a desktop app.
struct Rows<'a> {
    catalog: &'a CatalogSnapshot,
    shown: &'a [CatalogWorkspace],
    view: &'a RemoteWindowViewState,
    desktop: bool,
}

/// Brings `store`'s rows to `rows.shown`: a row it creates gets back the view its detach kept, else the window's, and
/// takes the lead `claims` owes it; a selection that still names a row is kept, else the saved one is taken, else the
/// first row.
fn mirror_rows(store: &mut AppStore, rows: &Rows<'_>, commands: &mut RowCommands<'_>, claims: &mut LeadClaims) {
    let view = rows.view;
    let mut collapsed: HashSet<Uuid> = view.collapsed_workspaces.iter().copied().collect();
    for (id, hidden_collapsed) in &store.catalog_hidden_collapsed {
        if *hidden_collapsed {
            collapsed.insert(*id);
        } else {
            collapsed.remove(id);
        }
    }
    let flagged_order = store.flagged_order().to_vec();
    store.prepare_catalog_workspaces(rows.shown, &collapsed);
    store.keep_flagged_slots(&parked_flags(rows.catalog, store), &flagged_order);
    for workspace in rows.shown {
        store.catalog_hidden_collapsed.remove(&workspace.id);
        if store.catalog_hidden_focus.remove(&workspace.id) {
            store.mark_focus_member(workspace.id);
        }
    }
    let mut context = CatalogRowContext {
        host: commands.host,
        protocol: rows.catalog.versions.protocol,
        headless: !rows.desktop,
        commands,
    };
    for workspace in rows.shown {
        for (index, entry) in workspace.sessions.iter().enumerate() {
            if store.session(entry.id()).is_some() {
                store.move_catalog_session(entry.id(), workspace.id, index);
                store.update_catalog_session(entry.id(), entry, &mut context);
                claim_waiting(store, entry, &mut context, claims);
                continue;
            }
            let (claim, owed) = claims.inserting(entry.id(), rows.desktop);
            let Some(id) = store.insert_catalog_session_claiming(entry, workspace.id, index, &mut context, claim)
            else {
                continue;
            };
            if owed {
                claims.await_unattached(entry);
            }
            let kept = store.catalog_hidden_views.remove(&id);
            if let Some(session) = store.session_mut(id) {
                match kept {
                    Some(kept) => kept.apply(session),
                    None => view.apply(session),
                }
            }
        }
    }
    let listed: HashSet<Uuid> = rows
        .shown
        .iter()
        .flat_map(|workspace| workspace.sessions.iter().map(CatalogSession::id))
        .collect();
    claims.reconciled(&listed);
    commands
        .claimed_scratches
        .iter()
        .for_each(|row| claims.scratch_claimed(*row));
    store.finish_catalog_workspaces(rows.shown);
    store.catalog_mirrored = true;
    let selected = store.selected_session_id().filter(|id| store.session(*id).is_some());
    if selected.is_none() {
        let saved = view.selected_session_id.filter(|id| store.session(*id).is_some());
        if let Some(target) = saved.or_else(|| first_row(store)) {
            store.select_session(Some(target));
        }
    }
}

/// Takes the leads row `entry` still waits for: a split this machine added, once listed running, and the panes of a
/// row it claimed that can attach now.
fn claim_waiting(
    store: &mut AppStore,
    entry: &CatalogSession,
    context: &mut CatalogRowContext<'_>,
    claims: &mut LeadClaims,
) {
    let id = entry.id();
    if claims.split_owed(id)
        && let Some(split) = running_split(store, entry)
    {
        claims.split_claimed(id);
        store.claim_catalog_lead(id, &[split], context);
    }
    let ready = claims.ready_panes(entry);
    if !ready.is_empty() {
        store.claim_catalog_lead(id, &ready, context);
    }
}

/// Row `entry`'s split as the catalog lists it, once it runs on a live row this window shows split.
fn running_split(store: &AppStore, entry: &CatalogSession) -> Option<CatalogPane> {
    let row = store.session(entry.id())?;
    let split = entry.panes.get(1)?;
    let shown = row.split.exists && !row.ended && row.split_pane_identity == Some(split.identity);
    (shown && split.held != Some(true)).then(|| split.clone())
}

/// `window.remote.open HOST [--origin-window W]` (upstream's `windowRemoteOpen`): asks `HOST` what it serves remote
/// windows from first, then opens the window showing a desktop's window `W` (its one open window when none is named)
/// or `HOST`'s `ngterm-headless`, or raises the one already showing it. It answers once it knows which window shows
/// that catalog: a host that names a server another window already shows settles on that window.
pub(crate) fn begin_open(core: &mut Core, request: &Request) -> Dispatched {
    let args = request.args.as_ref();
    let host = trimmed(args.and_then(|args| args.host.as_deref())).map(str::to_owned);
    let Some(host) = host else {
        return Dispatched::done(Err(ControlError::rejected(OPEN_REQUIRES_HOST)));
    };
    if tree::validate(&host).is_err() {
        return Dispatched::done(Err(ControlError::rejected(NOT_A_HOST)));
    }
    let requested = trimmed(args.and_then(|args| args.origin_window.as_deref())).map(str::to_owned);
    let probe = OriginProbe::start(&host, core.library.shows_desktop_window(&host), &core.remote.runner);
    poll_origin(probe, requested)
}

fn poll_origin(mut probe: OriginProbe, requested: Option<String>) -> Dispatched {
    Dispatched::Pending {
        after: OPEN_POLL,
        resume: Box::new(move |core: &mut Core| match probe.poll() {
            Some(origin) => open_origin(core, probe.host(), origin, requested.as_deref()),
            None => poll_origin(probe, requested),
        }),
    }
}

/// Opens the window `origin` allows for `host`, or answers why none opens.
fn open_origin(core: &mut Core, host: &str, origin: RemoteOrigin, requested: Option<&str>) -> Dispatched {
    let refused = |error: String| Dispatched::done(Err(ControlError::rejected(error)));
    match origin {
        RemoteOrigin::Failed(reason) => refused(reason),
        RemoteOrigin::Desktop(windows) => match origin_window::choose(host, &windows, requested) {
            Err(refusal) => refused(refusal.message()),
            Ok(window) => match Uuid::parse_str(&window.id) {
                Ok(id) => poll_open(core.show_origin_window(host, Some((id, &window.name))), OPEN_POLLS),
                Err(_) => refused(format!("{host} listed window {}", window.id)),
            },
        },
        RemoteOrigin::Unanswered if requested.is_some() => refused(format!("{host} did not answer")),
        RemoteOrigin::Server if requested.is_some() => refused(origin_window::no_windows_to_name(host)),
        RemoteOrigin::Server | RemoteOrigin::Unanswered => poll_open(core.show_remote_window(host), OPEN_POLLS),
    }
}

impl Core {
    /// Opens the window that shows `host`'s catalog, or raises the one already showing it, and makes it frontmost.
    pub(crate) fn show_remote_window(&mut self, host: &str) -> Uuid {
        self.show_origin_window(host, None)
    }

    /// Opens the window that shows `host`'s catalog, or its desktop window `origin` (id and name), or raises the one
    /// already showing it, and makes it frontmost.
    pub(crate) fn show_origin_window(&mut self, host: &str, origin: Option<(Uuid, &str)>) -> Uuid {
        let (window, created) =
            self.library
                .new_origin_window(host, origin.map(|(id, _)| id), origin.map(|(_, name)| name));
        if !created {
            self.open_window(window);
            self.request_window(WindowRequest::Raise(window));
        }
        self.take_frontmost(window);
        self.sync_remote_windows();
        window
    }
}

fn poll_open(window: Uuid, polls: u32) -> Dispatched {
    Dispatched::Pending {
        after: OPEN_POLL,
        resume: Box::new(move |core: &mut Core| match core.settled_remote_window(window) {
            Some(settled) => answer_open(core, settled),
            None if polls > 1 => poll_open(window, polls - 1),
            None => answer_open(core, window),
        }),
    }
}

fn answer_open(core: &mut Core, settled: Uuid) -> Dispatched {
    // a caller in the background gets no focus handoff, so frontmost is taken here
    core.take_frontmost(settled);
    Dispatched::done(Ok(ControlResult::id(uuid_string(settled))))
}

/// The rows of `store` whose presentation stream starts or stops: those whose `presents_catalog` differs from
/// `presented`, read before the reconcile.
fn changed_presentations(store: &AppStore, presented: &HashMap<Uuid, bool>) -> Vec<(Uuid, bool)> {
    store
        .sessions()
        .filter_map(|session| {
            let now = session.presents_catalog();
            presented
                .get(&session.id())
                .filter(|before| **before != now)
                .map(|_| (session.id(), now))
        })
        .collect()
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
