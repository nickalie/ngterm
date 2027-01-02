//! A desktop app's windows served as remote windows (upstream's `ControlServer+MacCatalog.swift`, `OriginCatalog.swift`,
//! `OriginCatalogScope.swift` and `WindowLibrary+OriginCatalog.swift`): in Live sessions mode, one catalog per window
//! that a viewer's hello or an operation's `--window` names, made on first use and kept until quit.
//!
//! - A terminal row is listed once a pane or its scratch runs or a pane shows a held exit, then keeps every pane, a
//!   stopped one `held`, until it leaves the window; a companion is listed only with its parent. Which panes run is
//!   read from the session host off the main loop ([`Core::request_origin_read`]) only when the window's panes may have
//!   changed, never on each publish.
//! - An operation runs in its window: what it names must be that window's, creation does not select, and undo, Recent
//!   Closed and `workspace.new` keep the origin's selection.
//! - Closing a window ends its streams with a refusal the viewer retries; its receipts stay in memory and are written
//!   once it is open again. Deleting it removes its receipts file.

#[path = "origin_read.rs"]
mod read;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use ngterm_proto::command::{RecentCmd, SessionCmd, WorkspaceCmd};
use ngterm_proto::{CatalogVersions, Command, ControlRecentOpen, ControlResult, Request, Response};
use uuid::Uuid;

use super::frames::{
    CatalogFrame, CatalogHello, CatalogPane, CatalogSession, CatalogSnapshot, CatalogWorkspace, Lifecycle,
};
use super::hub::CatalogSink;
use super::windows::{WindowSink, refuse_window};
use super::{ChannelSink, Feed, Served};
use crate::Core;
use crate::LineChannel;
use crate::dispatch::Dispatched;
use crate::model::{AppStore, Session, SessionContent};
use crate::pane_env::uuid_string;

/// How long a read of the live sessions may take (upstream's `originInventoryTimeout`).
pub const INVENTORY_TIMEOUT: Duration = Duration::from_secs(2);

/// What a desktop app serving its windows keeps beside the windows' catalogs.
#[derive(Debug, Default)]
pub(crate) struct Origin {
    /// This machine's name, as the refusals say it.
    host: String,
    /// Where the windows' receipts are written; in memory only without one.
    directory: Option<PathBuf>,
    /// The panes whose live sessions ran at the last read.
    running: BTreeSet<Uuid>,
    /// The panes a restart confirmed while a read ran: that read may have started before their new shells.
    confirmed: BTreeSet<Uuid>,
    /// Per window, the rows listed so far: a listed row keeps its panes, held, once none runs.
    listed: BTreeMap<Uuid, BTreeSet<Uuid>>,
    /// Per window, its panes and whether each holds an attachment when a read was last asked for: a change asks for
    /// another.
    signatures: BTreeMap<Uuid, BTreeSet<(Uuid, bool)>>,
    /// A read runs on a worker.
    reading: bool,
    /// A read was asked for while one ran.
    rereads: bool,
    /// How many reads have landed.
    landed: u64,
    /// Whether the last read that landed listed the sessions.
    read_ok: bool,
    /// The hellos that wait for a read.
    parked: Vec<read::ParkedHello>,
}

/// Why a desktop app does not serve a window's catalog (upstream's `OriginCatalogRefusal`). Only a closed window may
/// open again, so it is the one a viewer keeps retrying.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OriginRefusal {
    NotLive,
    NoWindow,
    Unknown(String),
    Remote(String),
    Closed(String),
}

impl OriginRefusal {
    /// Whether the viewer stops retrying.
    #[must_use]
    pub fn is_final(&self) -> bool {
        !matches!(self, Self::Closed(_))
    }

    /// The refusal as `host` says it.
    #[must_use]
    pub fn message(&self, host: &str) -> String {
        match self {
            Self::NotLive => format!("{host} does not run Live sessions, which a remote window needs"),
            Self::NoWindow => format!("the request names no window on {host}"),
            Self::Unknown(window) => format!("{host} has no window {window}"),
            Self::Remote(name) => format!("window {name} on {host} is a remote window itself"),
            Self::Closed(name) => format!("window {name} is closed on {host}"),
        }
    }
}

/// The commands a catalog operation runs without a target: an omitted one would resolve the origin's selection.
const UNSCOPED: [Command; 4] = [
    Command::Session(SessionCmd::Undo),
    Command::Recent(RecentCmd::Open),
    Command::Recent(RecentCmd::Clear),
    Command::Workspace(WorkspaceCmd::New),
];

const WORKSPACE_TARGETED: [Command; 5] = [
    Command::Workspace(WorkspaceCmd::Rename),
    Command::Workspace(WorkspaceCmd::Delete),
    Command::Workspace(WorkspaceCmd::Move),
    Command::Workspace(WorkspaceCmd::Flag),
    Command::Workspace(WorkspaceCmd::Tint),
];

/// The creations that run without selecting and wait a bounded time for the new row's pane to run.
const CREATIONS: [Command; 3] = [
    Command::Session(SessionCmd::New),
    Command::Session(SessionCmd::CompanionNew),
    Command::Session(SessionCmd::CompanionDuplicate),
];

/// Why `request` reaches outside `store`, the window it names (upstream's `OriginCatalogScope.refusal`): every row and
/// workspace it names must be that window's, by full id, and a row attached from another host, which the catalog does
/// not show, is never a target or an anchor.
#[must_use]
pub fn scope_refusal(request: &Request, store: &AppStore) -> Option<String> {
    if UNSCOPED.contains(&request.cmd) {
        return None;
    }
    let args = request.args.clone().unwrap_or_default();
    // an omitted target resolves the origin's own selection, which can be a row the catalog does not show
    let rowless = request.cmd == Command::Session(SessionCmd::New)
        || (request.cmd == Command::Session(SessionCmd::Flag) && args.mode.as_deref() == Some("clear"));
    if request.target.is_none() && !rowless {
        return Some(format!("{} from a remote window names its target", request.cmd));
    }
    if WORKSPACE_TARGETED.contains(&request.cmd)
        && let Some(target) = request.target.as_deref()
    {
        return workspace_refusal(target, store).or_else(|| delete_refusal(request, target, store));
    }
    // a rowless command's target is the CLI's unused default, never a row
    let target = if rowless { None } else { request.target.clone() };
    let rows = target
        .into_iter()
        .chain(args.targets.clone().unwrap_or_default())
        .chain(
            [args.after.clone(), args.before.clone(), args.parent.clone()]
                .into_iter()
                .flatten(),
        );
    for row in rows {
        if let Some(refusal) = session_refusal(&row, store) {
            return Some(refusal);
        }
    }
    args.workspace
        .as_deref()
        .and_then(|workspace| workspace_refusal(workspace, store))
}

fn session_refusal(reference: &str, store: &AppStore) -> Option<String> {
    let Some(session) = Uuid::try_parse(reference).ok().and_then(|id| store.session(id)) else {
        return Some(format!("no session {reference} in this window"));
    };
    let host = session.remote_host()?;
    Some(format!(
        "session {reference} is attached from {host} and is not part of this window's catalog"
    ))
}

fn workspace_refusal(reference: &str, store: &AppStore) -> Option<String> {
    let id = Uuid::try_parse(reference).ok();
    let known = store.workspaces().iter().any(|workspace| Some(workspace.id()) == id);
    (!known).then(|| format!("no workspace {reference} in this window"))
}

fn delete_refusal(request: &Request, target: &str, store: &AppStore) -> Option<String> {
    if request.cmd != Command::Workspace(WorkspaceCmd::Delete) {
        return None;
    }
    let id = Uuid::try_parse(target).ok()?;
    let workspace = store.workspaces().iter().find(|workspace| workspace.id() == id)?;
    let hidden = workspace
        .sessions
        .iter()
        .filter(|session| session.remote_host().is_some())
        .count();
    if hidden == 0 {
        return None;
    }
    let rows = if hidden == 1 {
        "1 session".to_owned()
    } else {
        format!("{hidden} sessions")
    };
    Some(format!(
        "workspace {} holds {rows} attached from other hosts, which a remote window does not show; \
         delete it on this machine",
        workspace.name
    ))
}

/// `session`'s panes, primary first, then the split's while it exists.
fn identities(session: &Session) -> Vec<Uuid> {
    std::iter::once(session.pane_identity)
        .chain(session.split_pane_identity.filter(|_| session.split.exists))
        .collect()
}

impl Origin {
    /// `session`'s row in window `window`'s catalog (upstream's `OriginCatalogProjection.row`); `None` while it is
    /// left out: attached from another host, or a terminal row none of whose panes has run or shows a held exit yet.
    fn row(
        &mut self,
        window: Uuid,
        session: &Session,
        base: CatalogSession,
        endpoint: &ngterm_proto::ControlLiveEndpoint,
    ) -> Option<CatalogSession> {
        if session.remote_host().is_some() {
            return None;
        }
        let mut row = base;
        let scratch = session
            .live_scratch_identity
            .filter(|identity| self.running.contains(identity));
        row.fields.scratch = scratch.map(|identity| super::frames::CatalogScratch {
            pane: CatalogPane {
                identity,
                daemon: crate::live::daemon_name(identity),
                endpoint: endpoint.clone(),
                pending_messages: None,
                held: None,
            },
            shown: session.scratch_active,
        });
        if session.content() != SessionContent::Terminal {
            return Some(row);
        }
        let panes = identities(session);
        let listed = self.listed.entry(window).or_default();
        let runs = |pane: &Uuid| self.running.contains(pane);
        let exited = session.surface.holds_exit() || session.split_surface.holds_exit();
        if !listed.contains(&session.id()) && !panes.iter().any(runs) && scratch.is_none() && !exited {
            return None;
        }
        listed.insert(session.id());
        for pane in &mut row.panes {
            if !self.running.contains(&pane.identity) {
                pane.held = Some(true);
            }
        }
        if session.ended || row.panes.iter().all(|pane| pane.held == Some(true)) {
            row.fields.lifecycle = Lifecycle::Ended;
            if let Some(status) = row.fields.status.as_mut() {
                status.blink = None;
            }
        }
        Some(row)
    }
}

impl Core {
    /// Serves this desktop app's windows as remote windows from here on (upstream's `ControlServer+MacCatalog`):
    /// `host` names this machine in the refusals, and each window's receipts live in `directory` (in memory only
    /// without one). It answers only while Live sessions run.
    pub fn serve_origin_windows(&mut self, host: String, directory: Option<&Path>) {
        self.catalog.origin = Some(Origin {
            host,
            directory: directory.map(Path::to_path_buf),
            ..Origin::default()
        });
    }

    /// Whether this core serves its windows as remote windows.
    #[must_use]
    pub fn serves_origin_windows(&self) -> bool {
        self.catalog.origin.is_some()
    }

    /// Whether this launch runs Live sessions, which serving a window needs.
    #[must_use]
    pub fn origin_live_active(&self) -> bool {
        self.restore_launch().active == crate::persist::RestoreMode::Live && self.live.host().is_some()
    }

    /// What a desktop app serving its windows advertises on `version` (`macCatalog`) and in their snapshots.
    pub(crate) fn origin_versions(&self) -> Option<CatalogVersions> {
        self.catalog.origin.as_ref().map(|_| CatalogVersions {
            live: Some(self.origin_live_active()),
            windows: Some(true),
            ..self.catalog_versions()
        })
    }

    /// How many viewers mirror window `window`, `None` at none (upstream's `originViewers`).
    #[must_use]
    pub fn origin_viewers(&self, window: Uuid) -> Option<i64> {
        self.catalog
            .windows
            .get(&window)
            .map(|served| served.hub.subscriber_count())
            .filter(|count| *count > 0)
            .and_then(|count| i64::try_from(count).ok())
    }

    /// Whether `pane`'s live session ran at the last read.
    pub(crate) fn origin_runs(&self, pane: Uuid) -> bool {
        self.catalog
            .origin
            .as_ref()
            .is_some_and(|origin| origin.running.contains(&pane))
    }

    fn origin_host(&self) -> String {
        self.catalog
            .origin
            .as_ref()
            .map_or_else(String::new, |origin| origin.host.clone())
    }

    /// The open local window `window` names by full id (upstream's `originCatalogStore`).
    pub(crate) fn origin_window(&self, window: Option<&str>) -> Result<Uuid, OriginRefusal> {
        if !self.origin_live_active() {
            return Err(OriginRefusal::NotLive);
        }
        let window = window.ok_or(OriginRefusal::NoWindow)?;
        let info = Uuid::try_parse(window)
            .ok()
            .and_then(|id| self.library.windows().iter().find(|info| info.id == id))
            .ok_or_else(|| OriginRefusal::Unknown(window.to_owned()))?;
        if self.library.is_remote_window(info.id) {
            return Err(OriginRefusal::Remote(info.name.clone()));
        }
        if !self.library.is_open(info.id) {
            return Err(OriginRefusal::Closed(info.name.clone()));
        }
        Ok(info.id)
    }

    /// `refusal` as this machine says it.
    pub(crate) fn origin_refusal(&self, refusal: &OriginRefusal) -> String {
        refusal.message(&self.origin_host())
    }

    /// Window `window`'s catalog, made on first use with the receipts saved for it adopted into this run's epoch.
    fn ensure_origin_catalog(&mut self, window: Uuid) {
        if self.catalog.windows.contains_key(&window) {
            return;
        }
        let path = self.origin_table_path(window);
        let mut table = path.as_deref().map(super::load_table).unwrap_or_default();
        let epoch = self.remote.respawns.epoch().to_owned();
        table.adopt(&epoch, 0);
        self.catalog
            .windows
            .insert(window, Served::new(epoch, window, table, path));
        self.refresh_origin_catalog(window);
    }

    /// Where window `window`'s receipts are written, whether or not a viewer named it in this run.
    fn origin_table_path(&self, window: Uuid) -> Option<PathBuf> {
        let directory = self.catalog.origin.as_ref()?.directory.as_deref()?;
        Some(directory.join(format!("catalog-operations-{}.json", uuid_string(window))))
    }

    /// A pane attached, stopped or ended its restart, which changes what a served window's catalog lists (upstream's
    /// `paneSignature` holding each pane's attachment, `releaseOriginRestart`): the next refresh rereads the panes.
    pub(crate) fn origin_panes_changed(&mut self) {
        if let Some(origin) = self.catalog.origin.as_mut() {
            origin.signatures.clear();
        }
    }

    /// A restart saw `daemon`'s new shell: its pane is listed running ahead of the next read (upstream's
    /// `originPaneConfirmed`).
    pub(crate) fn origin_pane_confirmed(&mut self, daemon: &str) {
        let Some(pane) = crate::live::pane_identity(daemon) else {
            return;
        };
        if let Some(origin) = self.catalog.origin.as_mut() {
            origin.running.insert(pane);
            if origin.reading {
                origin.confirmed.insert(pane);
            }
        }
    }

    /// Each served window's panes, scratches included, with whether each holds an attachment.
    fn origin_signatures(&self) -> BTreeMap<Uuid, BTreeSet<(Uuid, bool)>> {
        self.catalog
            .windows
            .keys()
            .filter_map(|window| self.library.store(*window).map(|store| (*window, store)))
            .map(|(window, store)| {
                let panes = store
                    .sessions()
                    .filter(|session| session.remote_host().is_none() && session.content() == SessionContent::Terminal)
                    .flat_map(|session| identities(session).into_iter().chain(session.live_scratch_identity))
                    .map(|pane| (pane, self.live.leads.role(pane).is_some()))
                    .collect();
                (window, panes)
            })
            .collect()
    }

    /// Window `window`'s catalog as of now, as `feed`'s viewers are sent it; `None` while the window is closed.
    pub(crate) fn origin_source(&mut self, window: Uuid, feed: Feed) -> Option<CatalogSnapshot> {
        let endpoint = self.catalog_endpoint();
        let versions = self.origin_versions()?;
        let store = self.library.store(window)?;
        let origin = self.catalog.origin.as_mut()?;
        let present: BTreeSet<Uuid> = store.sessions().map(Session::id).collect();
        origin
            .listed
            .entry(window)
            .or_default()
            .retain(|id| present.contains(id));
        let messages = &self.library.messages;
        let settings = &self.settings;
        let held = self.questions.as_ref().map(|holding| &holding.book);
        let rows: Vec<(&crate::model::Workspace, Vec<CatalogSession>)> = store
            .workspaces()
            .iter()
            .map(|workspace| {
                let sessions = workspace
                    .sessions
                    .iter()
                    .filter_map(|session| {
                        let mut base = super::catalog_session(session, &endpoint, messages);
                        if feed == Feed::Activity {
                            super::add_activity(&mut base, session, Some(settings), held);
                        }
                        let base = origin_panes(session, base, &endpoint, messages);
                        origin.row(window, session, base, &endpoint).map(CatalogSession::fitted)
                    })
                    .collect();
                (workspace, sessions)
            })
            .collect();
        let shown: BTreeSet<Uuid> = rows
            .iter()
            .flat_map(|(_, sessions)| sessions.iter().map(|row| row.fields.id))
            .collect();
        let workspaces = rows
            .into_iter()
            .map(|(workspace, sessions)| CatalogWorkspace {
                id: workspace.id(),
                name: workspace.name.clone(),
                tint: super::frames::catalog_tint(workspace.tint).0,
                tint_on: super::frames::catalog_tint(workspace.tint).1,
                root: workspace.is_root().then_some(true),
                sessions: sessions
                    .into_iter()
                    .filter(|row| row.fields.parent.is_none_or(|parent| shown.contains(&parent)))
                    .collect(),
            })
            .collect();
        let recent = self
            .library
            .recent_closed_items()
            .iter()
            .filter(|item| item.window == Some(window))
            .map(crate::commands::recent::project)
            .collect();
        Some(CatalogSnapshot {
            epoch: String::new(),
            rev: 0,
            catalog_id: window,
            versions,
            workspaces,
            recent: Some(recent),
        })
    }

    /// Publishes what changed in every window's catalog, asking for a read of which panes run when a window's panes
    /// changed (upstream's `originEvent`): the signature is kept before the read, so a failed read is not retried on
    /// each commit.
    pub(crate) fn refresh_origin_catalogs(&mut self) {
        if self.catalog.windows.is_empty() {
            return;
        }
        let signatures = self.origin_signatures();
        let changed = self.catalog.origin.as_mut().is_some_and(|origin| {
            let changed = origin.signatures != signatures;
            origin.signatures = signatures;
            changed
        });
        if changed {
            self.request_origin_read();
        }
        let windows: Vec<Uuid> = self.catalog.windows.keys().copied().collect();
        for window in windows {
            self.refresh_origin_catalog(window);
        }
    }

    /// Window `window`, named `name`, was deleted (upstream keeps its receipts in the window's snapshot): its streams
    /// end with the refusal the viewer retries, and its catalog and receipts file go with it.
    pub(crate) fn forget_origin_window(&mut self, window: Uuid, name: String) {
        if let Some(path) = self.origin_table_path(window) {
            // best effort: a table never written has no file
            let _ = crate::persist::writer::remove(&path);
        }
        let Some(mut served) = self.catalog.windows.remove(&window) else {
            return;
        };
        let reason = self.origin_refusal(&OriginRefusal::Closed(name));
        served.hub.refuse_all(&reason, false);
        served.activity.refuse_all(&reason, false);
        if let Some(origin) = self.catalog.origin.as_mut() {
            origin.listed.remove(&window);
            origin.signatures.remove(&window);
        }
    }

    /// Publishes what changed in window `window`'s catalog; a closed window ends its streams with a refusal the viewer
    /// retries.
    pub(crate) fn refresh_origin_catalog(&mut self, window: Uuid) {
        let Some(source) = self.origin_source(window, Feed::Plain) else {
            let name = self
                .library
                .windows()
                .iter()
                .find(|info| info.id == window)
                .map_or_else(|| uuid_string(window), |info| info.name.clone());
            let reason = self.origin_refusal(&OriginRefusal::Closed(name));
            if let Some(served) = self.catalog.windows.get_mut(&window) {
                served.hub.refuse_all(&reason, false);
                served.activity.refuse_all(&reason, false);
            }
            return;
        };
        let Some(served) = self.catalog.windows.get_mut(&window) else {
            return;
        };
        served.hub.refresh(source);
        if served.activity_watched()
            && let Some(source) = self.origin_source(window, Feed::Activity)
            && let Some(served) = self.catalog.windows.get_mut(&window)
        {
            served.activity.refresh(source);
        }
    }

    /// A viewer's opening hello on a desktop app: the window it names subscribes it once a read of which panes run
    /// lands, so its snapshot lists every running row (upstream's `catalogSubscribe`, which reads before the stream
    /// opens); else the stream ends with the refusal. `wrapped` is the window an all-windows stream's viewer asked for,
    /// whose answer or refusal travels in its wrapper.
    pub(super) fn origin_hello(
        &mut self,
        serial: u64,
        channel: &Rc<dyn LineChannel>,
        hello: &CatalogHello,
        wrapped: Option<Uuid>,
    ) {
        if self.origin_window(hello.window.as_deref()).is_ok() {
            let wanted = self.request_origin_read();
            if !self.origin_read_landed_by(wanted) {
                self.park_origin_hello(serial, wanted, hello.clone(), wrapped);
                return;
            }
        }
        self.serve_origin_hello(serial, channel, hello, wrapped);
    }

    /// Answers stream `serial`'s hello after a read: subscribed to the window it names, or refused, for the viewer to
    /// retry when the read failed. Either answer ends what `wrapped` was served before.
    pub(super) fn serve_origin_hello(
        &mut self,
        serial: u64,
        channel: &Rc<dyn LineChannel>,
        hello: &CatalogHello,
        wrapped: Option<Uuid>,
    ) {
        if let Some(window) = wrapped {
            self.drop_window(serial, window);
        }
        let window = match self.origin_window(hello.window.as_deref()) {
            Ok(window) => window,
            Err(refusal) => {
                refuse_hello(channel, wrapped, &self.origin_refusal(&refusal), refusal.is_final());
                return;
            }
        };
        if !self.origin_read_ok() {
            let reason = format!("{} could not list its sessions", self.origin_host());
            refuse_hello(channel, wrapped, &reason, false);
            return;
        }
        self.ensure_origin_catalog(window);
        let Some(source) = self.origin_source(window, Feed::of(hello)) else {
            channel.shutdown();
            return;
        };
        let Some(versions) = self.origin_versions() else {
            return;
        };
        if wrapped.is_none() {
            let sink = Box::new(ChannelSink(Rc::clone(channel)));
            let subscribed = self.catalog.subscribe(Some(window), hello, sink, versions, source);
            self.settle_stream(serial, channel, subscribed);
            return;
        }
        let sink = Box::new(WindowSink {
            window,
            channel: Rc::clone(channel),
        });
        match self.catalog.subscribe(Some(window), hello, sink, versions, source) {
            Ok(subscription) => self.keep_window(serial, window, subscription),
            Err(error) => refuse_window(channel, window, &error.to_string(), true),
        }
    }

    /// A command sent with `op_id` to a desktop app: run in the window its `--window` names, refused before anything
    /// runs when the command takes no operation id or that window cannot be served.
    pub(crate) fn begin_origin_operation(&mut self, request: &Request, op_id: &str) -> Dispatched {
        if let Some(refusal) = super::receipts::operation_id_refusal(request.cmd) {
            return Dispatched::Done(refusal);
        }
        let window = request.args.as_ref().and_then(|args| args.window.as_deref());
        let window = match self.origin_window(window) {
            Ok(window) => window,
            Err(refusal) => return Dispatched::Done(Response::failure(self.origin_refusal(&refusal))),
        };
        self.ensure_origin_catalog(window);
        let (request, op_id) = (request.clone(), op_id.to_owned());
        let wanted = self.request_origin_read();
        read::after_origin_read(self, wanted, move |core| {
            let dispatched = core.begin_operation(&request, &op_id, Some(window));
            read::then(core, dispatched, move |core, response| {
                let wanted = core.request_origin_read();
                read::after_origin_read(core, wanted, move |core| {
                    core.refresh_origin_catalog(window);
                    Dispatched::Done(response)
                })
            })
        })
    }

    /// `catalog.op` on a desktop app: the receipt in the catalog of the window `window` names.
    pub(crate) fn origin_catalog_operation(
        &mut self,
        op_id: &str,
        sent: Option<&super::operations::CatalogPosition>,
        window: Option<&str>,
    ) -> Dispatched {
        let window = match self.origin_window(window) {
            Ok(window) => window,
            Err(refusal) => return Dispatched::Done(Response::failure(self.origin_refusal(&refusal))),
        };
        self.ensure_origin_catalog(window);
        self.catalog_operation(op_id, sent, Some(window))
    }

    /// The refusal of an operation in window `window` decided on what it reaches outside the window.
    pub(crate) fn origin_operation_refusal(&self, request: &Request, window: Uuid) -> Option<String> {
        scope_refusal(request, self.library.store(window)?)
    }

    /// Runs one operation's command in window `window` (upstream's `runOriginOperation`): without its receipt fields,
    /// creation without selecting, undo and Recent Closed limited to that window's own entries, and nothing that moves
    /// the origin's selection or focus.
    pub(crate) fn run_origin_command(&mut self, request: &Request, window: Uuid) -> Dispatched {
        let mut plain = request.clone();
        let mut args = plain.args.take().unwrap_or_default();
        args.op_id = None;
        args.epoch = None;
        args.rev = None;
        args.panes = None;
        args.scratch = None;
        args.window = Some(uuid_string(window));
        let creation = CREATIONS.contains(&request.cmd);
        if creation {
            args.no_select = Some(true);
        }
        plain.args = Some(args);
        if creation {
            let dispatched = self.begin_plain(&plain);
            return read::then(self, dispatched, move |core, response| {
                read::wait_origin_eligible(core, window, response)
            });
        }
        match request.cmd {
            Command::Session(SessionCmd::Undo) => Dispatched::Done(self.origin_undo(&plain, window)),
            Command::Recent(RecentCmd::Open) => Dispatched::Done(self.origin_recent_open(&plain, window)),
            Command::Recent(RecentCmd::Clear) => Dispatched::Done(self.origin_recent_clear(window)),
            Command::Workspace(WorkspaceCmd::New) | Command::Session(SessionCmd::CompanionConvert) => {
                self.preserving_window_selection(window, |core| core.begin_plain(&plain))
            }
            Command::Session(SessionCmd::Split) => self.origin_split(&plain, window),
            _ => self.begin_plain(&plain),
        }
    }

    /// Runs `body`, whose answer comes at once, without moving window `window`'s selection or asking for pane focus.
    fn preserving_window_selection(&mut self, window: Uuid, body: impl FnOnce(&mut Self) -> Dispatched) -> Dispatched {
        let Some(mark) = self.library.store_mut(window).map(AppStore::selection_mark) else {
            return body(self);
        };
        let focus = self.pane_focus_requests_mark();
        let dispatched = body(self).finish_now(self);
        self.restore_pane_focus_requests(focus);
        if let Some(store) = self.library.store_mut(window) {
            store.restore_selection(mark);
        }
        Dispatched::Done(dispatched)
    }

    /// A split added from a viewer takes no focus on the origin.
    fn origin_split(&mut self, request: &Request, window: Uuid) -> Dispatched {
        let target = request
            .target
            .as_deref()
            .and_then(|target| Uuid::try_parse(target).ok());
        let before = target
            .and_then(|id| self.library.store(window)?.session(id))
            .map(|session| (session.split.exists, session.split.focused));
        let dispatched = self.begin_plain(request);
        if let (Some(id), Some((false, focused))) = (target, before)
            && let Some(store) = self.library.store_mut(window)
            && store.session(id).is_some_and(|session| session.split.exists)
        {
            store.set_split_focus(id, focused);
        }
        dispatched
    }

    /// `session.undo` from a viewer: the window's own pending close, without moving its selection.
    fn origin_undo(&mut self, request: &Request, window: Uuid) -> Response {
        let record = request
            .target
            .as_deref()
            .and_then(|target| Uuid::try_parse(target.trim()).ok());
        let undone = record.is_some_and(|record| {
            self.library
                .store_mut(window)
                .is_some_and(|store| store.preserving_selection(|store| store.undo_pending_close(Some(record))))
        });
        let Some(record) = record.filter(|_| undone) else {
            return Response::failure(crate::commands::recent::CLOSE_NO_LONGER_UNDOABLE);
        };
        result_response(&ControlResult {
            id: Some(uuid_string(record)),
            ..ControlResult::default()
        })
    }

    /// `recent.open` from a viewer: one of the window's own entries reopened into it, refused when the restore rule
    /// would send it to another window; the reply lists every row the open brought back.
    fn origin_recent_open(&mut self, request: &Request, window: Uuid) -> Response {
        let items: Vec<_> = self
            .library
            .recent_closed_items()
            .into_iter()
            .filter(|item| item.window == Some(window))
            .collect();
        let id = match crate::commands::recent::resolve_recent_target(request.target.as_deref(), &items) {
            Ok(id) => id,
            Err(error) => return error.into(),
        };
        if self.library.recent_closed_item_lacks_parent(id) {
            return Response::failure(crate::commands::recent::COMPANION_WITHOUT_PARENT);
        }
        if self.library.recent_closed_reopens_elsewhere(id, window) {
            return Response::failure(
                "the entry's workspace or parent session is in another window; reopen it from that window",
            );
        }
        let rows = |core: &Self| -> BTreeSet<Uuid> {
            core.library
                .store(window)
                .map_or_else(BTreeSet::new, |store| store.sessions().map(Session::id).collect())
        };
        let before = rows(self);
        let mark = self.library.store_mut(window).map(AppStore::selection_mark);
        let outcome = self.reopen_recent_closed_outcome(id, window);
        if let (Some(mark), Some(store)) = (mark, self.library.store_mut(window)) {
            store.restore_selection(mark);
        }
        let (Some(outcome), Some(item)) = (outcome, items.iter().find(|item| item.id == id)) else {
            return Response::failure("could not reopen the entry");
        };
        let restored = rows(self).difference(&before).copied().map(uuid_string).collect();
        result_response(&ControlResult {
            recent_open: Some(ControlRecentOpen {
                item: crate::commands::recent::project(item),
                window: uuid_string(outcome.window),
                complete: outcome.complete,
                restored: Some(restored),
            }),
            ..ControlResult::default()
        })
    }

    /// `recent.clear` from a viewer: the window's own entries only.
    fn origin_recent_clear(&mut self, window: Uuid) -> Response {
        self.library.clear_recent_closed_items_in(window);
        self.sync_recent_closed();
        if self
            .library
            .recent_closed_items()
            .iter()
            .any(|item| item.window == Some(window))
        {
            return Response::failure("could not clear recent items");
        }
        Response::success()
    }
}

/// Ends a viewer's stream with `reason`, for good when `r#final`.
pub(super) fn refuse_stream(channel: &Rc<dyn LineChannel>, reason: &str, r#final: bool) {
    let frame = CatalogFrame::Refused {
        reason: reason.to_owned(),
        r#final,
    };
    ChannelSink(Rc::clone(channel)).offer_final(&frame);
}

/// Refuses a hello: the whole stream, or only the window an all-windows viewer asked for.
fn refuse_hello(channel: &Rc<dyn LineChannel>, wrapped: Option<Uuid>, reason: &str, r#final: bool) {
    match wrapped {
        Some(window) => refuse_window(channel, window, reason, r#final),
        None => refuse_stream(channel, reason, r#final),
    }
}

fn result_response(result: &ControlResult) -> Response {
    Response::with_result(serde_json::to_value(result).unwrap_or_default())
}

/// `base`'s panes as a desktop origin lists them: every pane the row has, primary first, ended or not, before the
/// projection marks the stopped ones held.
fn origin_panes(
    session: &Session,
    mut base: CatalogSession,
    endpoint: &ngterm_proto::ControlLiveEndpoint,
    messages: &crate::messages::MessageBus,
) -> CatalogSession {
    if session.content() != SessionContent::Terminal {
        return base;
    }
    base.panes = identities(session)
        .into_iter()
        .map(|identity| CatalogPane {
            identity,
            daemon: crate::live::daemon_name(identity),
            endpoint: endpoint.clone(),
            pending_messages: Some(messages.pending(identity)).filter(|count| *count > 0),
            held: None,
        })
        .collect();
    base
}

#[cfg(test)]
#[path = "origin_tests.rs"]
mod tests;
