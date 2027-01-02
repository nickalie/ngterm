//! The catalog a headless origin (`ngterm-headless`) serves to remote windows (upstream's agterm-server catalog,
//! `ServerCatalog.swift` and `ServerStreams.swift`): every workspace and session of its open windows with their live
//! panes, numbered by revision within this run's epoch.
//!
//! - [`frames`]: the stream's wire; [`diff`]: the changes between two catalogs; [`hub`]: the revisions and the
//!   subscribers; [`operations`]: the receipts of structural commands sent with an operation id; [`root`]: the
//!   catalog's durable id;
//! - `catalog.subscribe` hands its connection to a stream once its `ok` is out: the viewer's hello subscribes it, then
//!   it gets the snapshot and every change, published on each commit; [`receipts`] answers an `opID` and `catalog.op`.
//!
//! A core told to serve it ([`Core::serve_catalog`]) has the one catalog of every window; a desktop app told to serve
//! its windows ([`Core::serve_origin_windows`]) has one catalog per window, made on first use ([`origin`]). Any other
//! core refuses both commands and any `opID` (`commands::catalog`). Sessions attached from another machine are that
//! machine's and stay out.
//!
//! Each catalog has two hubs, one per [`Feed`]: a viewer whose hello asks for `activity` gets each session's context,
//! status and when it took its value from a hub with an epoch of its own, so a status change moves no revision of the
//! other. On a desktop app one stream can also carry every window ([`windows`]).

pub mod diff;
pub mod frames;
pub mod hub;
pub mod operations;
pub mod origin;
pub(crate) mod receipts;
pub mod root;
pub(crate) mod windows;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use ngterm_proto::{CatalogVersions, ControlLiveEndpoint};
use uuid::Uuid;

use self::frames::{
    CatalogFrame, CatalogHello, CatalogPage, CatalogPane, CatalogScratch, CatalogSession, CatalogSessionFields,
    CatalogSnapshot, CatalogStatus, CatalogWorkspace, Lifecycle,
};
use self::hub::{CatalogHub, CatalogSink, CloseReason, SubscribeError, SubscriberId};
use self::operations::CatalogOperationTable;
use crate::Core;
use crate::LineChannel;
use crate::held_questions::HeldQuestions;
use crate::html::HtmlSource;
use crate::messages::MessageBus;
use crate::model::{AgentStatus, Session, SessionContent, StatusShape};
use crate::persist::{AppSettings, writer};

/// How long a subscriber may leave a ping unanswered (upstream's `CatalogHub(staleTimeout: 30)`).
pub const STALE_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the frontend runs [`Core::catalog_heartbeat`] while a stream is up (upstream's `heartbeatSeconds`).
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
/// How long a stream may stay silent before its hello (upstream's `presentationHelloDeadline`).
pub const HELLO_DEADLINE: Duration = Duration::from_secs(10);
/// The write bound of a stream (upstream's `CatalogStream.limits`).
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// The file in the state directory that keeps the operation table.
pub const OPERATIONS_FILE_NAME: &str = "catalog-operations.json";

/// Which catalog: `ngterm-headless`'s one (`None`), or a desktop window's.
pub(crate) type CatalogKey = Option<Uuid>;

/// Which of a catalog's two hubs serves a viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Feed {
    Plain,
    /// With each session's context, status and when it took its value.
    Activity,
}

impl Feed {
    const fn of(hello: &CatalogHello) -> Self {
        if matches!(hello.activity, Some(true)) {
            Self::Activity
        } else {
            Self::Plain
        }
    }
}

/// One viewer's place in a catalog's hub.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Subscription {
    key: CatalogKey,
    feed: Feed,
    id: SubscriberId,
}

/// What an adopted connection became with its hello.
enum StreamRole {
    /// No hello served yet.
    Opening,
    Catalog(Subscription),
    Windows(windows::WindowsViewer),
}

/// One adopted `catalog.subscribe` connection.
struct Stream {
    channel: Rc<dyn LineChannel>,
    role: StreamRole,
}

/// The hub's sink over a stream's connection: each frame one line.
struct ChannelSink(Rc<dyn LineChannel>);

impl CatalogSink for ChannelSink {
    fn offer(&self, frame: &CatalogFrame) -> bool {
        match frames::encode(frame) {
            Ok(mut line) => {
                // the channel adds the newline itself
                line.pop();
                self.0.send(line)
            }
            Err(error) => {
                tracing::error!(%error, "closing a catalog stream on an unsendable frame");
                false
            }
        }
    }

    fn close(&self, reason: CloseReason) {
        tracing::info!(?reason, "closing a catalog stream");
        self.0.shutdown();
    }

    fn offer_final(&self, frame: &CatalogFrame) -> bool {
        tracing::info!("refusing a catalog stream");
        match frames::encode(frame) {
            Ok(mut line) => {
                line.pop();
                let sent = self.0.send_final(line);
                if !sent {
                    self.0.shutdown();
                }
                sent
            }
            Err(error) => {
                tracing::error!(%error, "closing a catalog stream on an unsendable frame");
                self.0.shutdown();
                false
            }
        }
    }
}

/// What a served catalog keeps.
pub(crate) struct Served {
    pub(crate) hub: CatalogHub,
    /// The [`Feed::Activity`] hub, refreshed only while someone watches it.
    pub(crate) activity: CatalogHub,
    catalog_id: Uuid,
    pub(crate) table: CatalogOperationTable,
    /// Where the table is written; `None` keeps it in memory only.
    table_path: Option<PathBuf>,
    /// The last write of the table failed: no entry is handed out as a receipt until one lands.
    pub(crate) unsaved: bool,
    /// The last write of the windows before the table failed: the table waits for them, so a retry writes both.
    pub(crate) windows_unsaved: bool,
    /// The ids of the commands that have not answered yet, running or abandoned: kept out of [`Self::table`], so no
    /// write vouches for one before it lands.
    pub(crate) running: receipts::RunningOperations,
}

/// What the frontend runs before each catalog refresh ([`Core::set_catalog_preparer`]).
pub type CatalogPreparer = Box<dyn FnMut(&mut Core)>;

/// The catalog's runtime: [`Self::served`] on `ngterm-headless`, [`Self::origin`] and its [`Self::windows`] on a
/// desktop app serving its windows, neither elsewhere.
#[derive(Default)]
pub(crate) struct CatalogRuntime {
    pub(crate) served: Option<Served>,
    pub(crate) origin: Option<origin::Origin>,
    /// The desktop windows' catalogs, each kept from first use until quit.
    pub(crate) windows: BTreeMap<Uuid, Served>,
    streams: BTreeMap<u64, Stream>,
    next_serial: u64,
    prepare: Option<CatalogPreparer>,
}

impl std::fmt::Debug for CatalogRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CatalogRuntime")
            .field("served", &self.served.as_ref().map(|served| &served.hub))
            .field("streams", &self.streams.keys().collect::<Vec<_>>())
            .field("next_serial", &self.next_serial)
            .finish_non_exhaustive()
    }
}

impl CatalogRuntime {
    pub(crate) fn get(&self, key: CatalogKey) -> Option<&Served> {
        match key {
            None => self.served.as_ref(),
            Some(window) => self.windows.get(&window),
        }
    }

    pub(crate) fn get_mut(&mut self, key: CatalogKey) -> Option<&mut Served> {
        match key {
            None => self.served.as_mut(),
            Some(window) => self.windows.get_mut(&window),
        }
    }

    /// Subscribes a viewer to the hub of `key`'s catalog that `hello` asks for, `source` being that hub's.
    ///
    /// # Errors
    ///
    /// The viewer speaks no catalog version the hub knows.
    fn subscribe(
        &mut self,
        key: CatalogKey,
        hello: &CatalogHello,
        sink: Box<dyn CatalogSink>,
        versions: CatalogVersions,
        source: CatalogSnapshot,
    ) -> Result<Subscription, SubscribeError> {
        let feed = Feed::of(hello);
        let served = self.get_mut(key).ok_or(SubscribeError::NotServed)?;
        let id = served.hub_of(feed).subscribe(hello, sink, versions, source)?;
        Ok(Subscription { key, feed, id })
    }

    fn receive(&mut self, frame: &CatalogFrame, subscription: Subscription) {
        if let Some(served) = self.get_mut(subscription.key) {
            served.hub_of(subscription.feed).receive(frame, subscription.id);
        }
    }

    fn unsubscribe(&mut self, subscription: Subscription) {
        if let Some(served) = self.get_mut(subscription.key) {
            served.hub_of(subscription.feed).unsubscribe(subscription.id);
        }
    }

    /// Every served catalog's key, `ngterm-headless`'s first.
    pub(crate) fn keys(&self) -> Vec<CatalogKey> {
        self.served
            .as_ref()
            .map(|_| None)
            .into_iter()
            .chain(self.windows.keys().copied().map(Some))
            .collect()
    }
}

impl Served {
    fn new(epoch: String, catalog_id: Uuid, table: CatalogOperationTable, table_path: Option<PathBuf>) -> Self {
        Self {
            activity: CatalogHub::new(format!("{epoch}.activity"), STALE_TIMEOUT, Box::new(Instant::now)),
            hub: CatalogHub::new(epoch, STALE_TIMEOUT, Box::new(Instant::now)),
            catalog_id,
            table,
            table_path,
            unsaved: false,
            windows_unsaved: false,
            running: receipts::RunningOperations::default(),
        }
    }

    const fn hub_of(&mut self, feed: Feed) -> &mut CatalogHub {
        match feed {
            Feed::Plain => &mut self.hub,
            Feed::Activity => &mut self.activity,
        }
    }

    pub(crate) fn activity_watched(&self) -> bool {
        self.activity.subscriber_count() > 0
    }

    fn watched(&self) -> bool {
        self.hub.subscriber_count() > 0 || self.activity_watched()
    }

    /// Writes the table with `write`, a save of [`writer`]; whether it was taken ([`Self::follow`] tells when it is on
    /// the disk). A failed write keeps the table in memory and marks it unsaved.
    pub(crate) fn save(&mut self, write: fn(&Path, Vec<u8>) -> std::io::Result<()>) -> bool {
        let Some(path) = &self.table_path else {
            self.unsaved = false;
            return true;
        };
        let written = serde_json::to_vec(&self.table)
            .map_err(std::io::Error::other)
            .and_then(|bytes| write(path, bytes));
        if let Err(error) = &written {
            tracing::error!(%error, path = %path.display(), "the catalog's operation table was not saved");
        }
        self.unsaved = written.is_err();
        !self.unsaved
    }

    /// Follows the last [`Self::save`] to the disk; `None` when it was not taken.
    pub(crate) fn follow(&self) -> Option<Vec<writer::Landing>> {
        let path = self.table_path.as_deref();
        (!self.unsaved).then(|| path.map(writer::follow).into_iter().collect())
    }

    /// Marks the table when `failures` has it. An unsaved table then waits for its windows: one of them can be there too.
    pub(crate) fn mark_late_failures(&mut self, failures: &writer::Failures) {
        self.unsaved |= self.table_path.as_ref().is_some_and(|path| failures.contains_key(path));
        self.windows_unsaved |= self.unsaved;
    }
}

/// The table `path` holds; a missing, unreadable or malformed one reads as empty and keeps the catalog.
pub(crate) fn load_table(path: &Path) -> CatalogOperationTable {
    match writer::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            tracing::warn!(%error, path = %path.display(), "the catalog's operation table is malformed; starting empty");
            CatalogOperationTable::default()
        }),
        Err(_) => CatalogOperationTable::default(),
    }
}

/// `session`'s status with the glyph its origin draws: the per-call override, else what `settings` configures;
/// `None` while idle.
fn catalog_status(session: &Session, settings: Option<&AppSettings>) -> Option<CatalogStatus> {
    let indicator = &session.agent_indicator;
    let state = indicator.status;
    if state == AgentStatus::Idle {
        return None;
    }
    let configured_color = || settings?.status_color_hex(state).map(str::to_owned);
    let shape = indicator
        .shape
        .or_else(|| settings?.effective_status_shape(state))
        .unwrap_or(StatusShape::Circle);
    Some(CatalogStatus {
        state,
        pane: crate::remote::presentation_status_pane(indicator.status_pane, session),
        color: indicator.color.clone().or_else(configured_color),
        shape: Some(shape.wire_name().to_owned()),
        blink: (indicator.blink && !session.ended).then_some(true),
    })
}

/// Adds to `row` what a [`Feed::Activity`] viewer is sent of `session`. `settings` are a desktop app's, whose glyphs
/// they configure; `ngterm-headless` draws none. `held` has the questions held for the phones.
pub(crate) fn add_activity(
    row: &mut CatalogSession,
    session: &Session,
    settings: Option<&AppSettings>,
    held: Option<&HeldQuestions>,
) {
    row.fields.context.clone_from(&session.context);
    row.fields.status = catalog_status(session, settings);
    row.fields.status_since = session.status_since.map(crate::projection::epoch_seconds);
    row.fields.question = held.and_then(|held| held.catalog_question(session.id()));
}

/// `session`'s catalog entry, its panes reached through `endpoint` and their unacked mail counted on `messages`.
pub(crate) fn catalog_session(
    session: &Session,
    endpoint: &ControlLiveEndpoint,
    messages: &MessageBus,
) -> CatalogSession {
    let mail = |pane: Uuid| Some(messages.pending(pane)).filter(|count| *count > 0);
    let page = (session.content() == SessionContent::Page)
        .then(|| session.overlay.page())
        .flatten()
        .map(|overlay| CatalogPage {
            kind: if matches!(overlay.source, HtmlSource::Url(_)) {
                "url"
            } else {
                "file"
            }
            .to_owned(),
            identity: overlay.identity(),
            endpoint: endpoint.clone(),
        });
    let has_split = session.split.exists && session.split_pane_identity.is_some();
    let (tint, tint_on) = frames::catalog_tint(session.tint);
    let panes = if session.ended || page.is_some() || session.content() == SessionContent::Page {
        Vec::new()
    } else {
        std::iter::once(session.pane_identity)
            .chain(session.split_pane_identity.filter(|_| has_split))
            .map(|identity| CatalogPane {
                identity,
                daemon: crate::live::daemon_name(identity),
                endpoint: endpoint.clone(),
                pending_messages: mail(identity),
                held: None,
            })
            .collect()
    };
    let fields = CatalogSessionFields {
        id: session.id(),
        name: session.display_name(),
        parent: session.parent_id(),
        cwd: session.effective_cwd().to_owned(),
        primary: if session.content() == SessionContent::Page {
            session.id()
        } else {
            session.pane_identity
        },
        axis: has_split.then(|| session.split.axis.wire_name().to_owned()),
        shown: has_split && session.split.shown,
        lifecycle: if session.ended {
            Lifecycle::Ended
        } else {
            Lifecycle::Live
        },
        scratch: session.scratch_identity.map(|identity| CatalogScratch {
            pane: CatalogPane {
                identity,
                daemon: crate::live::scratch_daemon_name(identity),
                endpoint: endpoint.clone(),
                pending_messages: mail(identity),
                held: None,
            },
            shown: session.scratch_active,
        }),
        page,
        custom_name: Some(session.custom_name.clone().unwrap_or_default()),
        flagged: Some(session.flagged),
        tint,
        tint_on,
        context: None,
        status: None,
        status_since: None,
        question: None,
    };
    CatalogSession::new(fields, panes)
}

impl Core {
    /// Serves the catalog from here on, as `ngterm-headless` does: `catalog_id` is the state directory's
    /// ([`root::load`]), and the operation table lives in `directory` (in memory only without one). An operation
    /// that committed in an earlier run is answered at a revision this run's viewers can reach.
    pub fn serve_catalog(&mut self, catalog_id: Uuid, directory: Option<&Path>) {
        let table_path = directory.map(|directory| directory.join(OPERATIONS_FILE_NAME));
        let mut table = table_path.as_deref().map(load_table).unwrap_or_default();
        let epoch = self.remote.respawns.epoch().to_owned();
        table.adopt(&epoch, 0);
        self.catalog.served = Some(Served::new(epoch, catalog_id, table, table_path));
        self.refresh_catalog();
    }

    /// Whether this core serves `ngterm-headless`'s catalog.
    #[must_use]
    pub fn serves_catalog(&self) -> bool {
        self.catalog.served.is_some()
    }

    /// Whether this core serves a catalog of any kind: `ngterm-headless`'s or its desktop windows'.
    #[must_use]
    pub fn serves_any_catalog(&self) -> bool {
        self.catalog.served.is_some() || self.catalog.origin.is_some()
    }

    /// The open windows' workspaces and sessions in order, each live session with its left pane and, while it has a
    /// split, its right one; a page row lists no pane; and the Recent Closed list. Epoch and revision are the hub's to
    /// stamp.
    pub(crate) fn catalog_source(&self, catalog_id: Uuid, feed: Feed) -> CatalogSnapshot {
        let endpoint = self.catalog_endpoint();
        let workspaces = self
            .library
            .open_ids()
            .into_iter()
            .filter_map(|window| self.library.store(window))
            .flat_map(crate::model::AppStore::workspaces)
            .map(|workspace| CatalogWorkspace {
                id: workspace.id(),
                name: workspace.name.clone(),
                tint: frames::catalog_tint(workspace.tint).0,
                tint_on: frames::catalog_tint(workspace.tint).1,
                root: workspace.is_root().then_some(true),
                sessions: workspace
                    .sessions
                    .iter()
                    .filter(|session| session.remote_host().is_none())
                    .map(|session| {
                        let mut row = catalog_session(session, &endpoint, &self.library.messages);
                        if feed == Feed::Activity {
                            add_activity(&mut row, session, None, self.held_questions());
                        }
                        row.fitted()
                    })
                    .collect(),
            })
            .collect();
        CatalogSnapshot {
            epoch: String::new(),
            rev: 0,
            catalog_id,
            versions: self.catalog_versions(),
            workspaces,
            recent: Some(
                self.library
                    .recent_closed_items()
                    .iter()
                    .map(crate::commands::recent::project)
                    .collect(),
            ),
        }
    }

    /// The live endpoint a catalog's panes are reached through; empty without Live sessions.
    pub(crate) fn catalog_endpoint(&self) -> ControlLiveEndpoint {
        self.live.endpoint().cloned().unwrap_or_else(|| ControlLiveEndpoint {
            attach_bridge: None,
            executable: String::new(),
            socket_directory: String::new(),
            peer: None,
        })
    }

    /// Publishes what changed in every served catalog since the last commit.
    pub(crate) fn refresh_catalog(&mut self) {
        self.sync_window_lists();
        self.refresh_server_catalog();
        self.refresh_origin_catalogs();
    }

    /// Publishes what changed in `key`'s catalog.
    pub(crate) fn refresh_catalog_of(&mut self, key: CatalogKey) {
        match key {
            None => self.refresh_server_catalog(),
            Some(window) => self.refresh_origin_catalog(window),
        }
    }

    /// Publishes what changed in `ngterm-headless`'s catalog; nothing without one.
    fn refresh_server_catalog(&mut self) {
        let Some(catalog_id) = self.catalog.served.as_ref().map(|served| served.catalog_id) else {
            return;
        };
        if self.catalog.served.as_ref().is_some_and(Served::watched) {
            self.prepare_catalog();
        }
        let source = self.catalog_source(catalog_id, Feed::Plain);
        if let Some(served) = self.catalog.served.as_mut() {
            served.hub.refresh(source);
        }
        if self.catalog.served.as_ref().is_some_and(Served::activity_watched) {
            let source = self.catalog_source(catalog_id, Feed::Activity);
            if let Some(served) = self.catalog.served.as_mut() {
                served.activity.refresh(source);
            }
        }
    }

    /// Runs `prepare` before each catalog refresh while a viewer subscribes, and before a new subscriber's snapshot.
    /// `ngterm-headless` starts the daemons of the panes the model added there, so no viewer is shown a pane before its
    /// daemon runs, as upstream's server starts it inside the command (`ServerPanes.start`): a viewer's attach that
    /// came first would find no daemon and end as gone, creating nothing.
    pub fn set_catalog_preparer(&mut self, prepare: CatalogPreparer) {
        self.catalog.prepare = Some(prepare);
    }

    /// Runs the frontend's preparer ([`Core::set_catalog_preparer`]), if it has one.
    fn prepare_catalog(&mut self) {
        // the preparer starts the new panes: a held operation's marks must be on them first
        self.apply_attach_intent();
        if let Some(mut prepare) = self.catalog.prepare.take() {
            prepare(self);
            self.catalog.prepare.get_or_insert(prepare);
        }
    }

    /// Takes over a connection whose `catalog.subscribe` was answered `ok` (upstream's `adoptCatalogStream`); the
    /// serial the frontend reports its lines, its close and its hello deadline under.
    pub fn adopt_catalog_stream(&mut self, channel: Box<dyn LineChannel>) -> u64 {
        self.catalog.next_serial += 1;
        let serial = self.catalog.next_serial;
        self.catalog.streams.insert(
            serial,
            Stream {
                channel: Rc::from(channel),
                role: StreamRole::Opening,
            },
        );
        serial
    }

    /// One line from stream `serial` (upstream's `CatalogStream.receive`): the viewer speaks first, its hello
    /// subscribes it, and everything after goes to the hub. A bad frame or a first frame that is not a usable hello
    /// closes the stream.
    pub fn catalog_line(&mut self, serial: u64, line: &[u8]) {
        let Some(stream) = self.catalog.streams.get(&serial) else {
            return;
        };
        let channel = Rc::clone(&stream.channel);
        let frame = match frames::decode(line) {
            Ok(frame) => frame,
            Err(error) => {
                tracing::warn!(%error, "closing a catalog stream on a bad frame");
                channel.shutdown();
                return;
            }
        };
        match self.catalog.streams.get(&serial).map(|stream| &stream.role) {
            Some(StreamRole::Catalog(subscription)) => {
                let subscription = *subscription;
                self.catalog.receive(&frame, subscription);
                return;
            }
            Some(StreamRole::Windows(_)) => {
                self.windowed_frame(serial, &channel, frame);
                return;
            }
            Some(StreamRole::Opening) | None => {}
        }
        let CatalogFrame::Hello(hello) = frame else {
            tracing::warn!("closing a catalog stream that did not open with hello");
            channel.shutdown();
            return;
        };
        if hello.windows == Some(true) {
            self.open_windows(serial, &channel, &hello);
            return;
        }
        if self.catalog.origin.is_some() {
            self.origin_hello(serial, &channel, &hello, None);
            return;
        }
        let Some(catalog_id) = self.catalog.served.as_ref().map(|served| served.catalog_id) else {
            channel.shutdown();
            return;
        };
        self.prepare_catalog();
        let source = self.catalog_source(catalog_id, Feed::of(&hello));
        let versions = self.catalog_versions();
        let sink = Box::new(ChannelSink(Rc::clone(&channel)));
        let subscribed = self.catalog.subscribe(None, &hello, sink, versions, source);
        self.settle_stream(serial, &channel, subscribed);
    }

    /// Makes stream `serial` the viewer its hello `subscribed`, or closes it.
    fn settle_stream(
        &mut self,
        serial: u64,
        channel: &Rc<dyn LineChannel>,
        subscribed: Result<Subscription, SubscribeError>,
    ) {
        match subscribed {
            Ok(subscription) => {
                if let Some(stream) = self.catalog.streams.get_mut(&serial) {
                    stream.role = StreamRole::Catalog(subscription);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "refusing a catalog stream");
                channel.shutdown();
            }
        }
    }

    /// Stream `serial` closed: its subscriber leaves the hub.
    pub fn catalog_closed(&mut self, serial: u64) {
        let Some(stream) = self.catalog.streams.remove(&serial) else {
            return;
        };
        match stream.role {
            StreamRole::Opening => {}
            StreamRole::Catalog(subscription) => self.catalog.unsubscribe(subscription),
            StreamRole::Windows(viewer) => {
                for subscription in viewer.into_subscriptions() {
                    self.catalog.unsubscribe(subscription);
                }
            }
        }
    }

    /// Stream `serial`'s connection, while it is open.
    fn catalog_stream_channel(&self, serial: u64) -> Option<Rc<dyn LineChannel>> {
        self.catalog
            .streams
            .get(&serial)
            .map(|stream| Rc::clone(&stream.channel))
    }

    /// Stream `serial`'s hello deadline passed: one that sent none is closed.
    pub fn catalog_hello_deadline(&mut self, serial: u64) {
        if let Some(stream) = self.catalog.streams.get(&serial)
            && matches!(stream.role, StreamRole::Opening)
        {
            tracing::info!("closing a catalog stream that sent no hello");
            stream.channel.shutdown();
        }
    }

    /// The heartbeat: stale subscribers dropped, the rest pinged; whether any stream is still up, so the frontend
    /// arms the next one.
    pub fn catalog_heartbeat(&mut self) -> bool {
        for key in self.catalog.keys() {
            if let Some(served) = self.catalog.get_mut(key) {
                served.hub.heartbeat();
                served.activity.heartbeat();
            }
        }
        self.beat_window_streams(Instant::now());
        !self.catalog.streams.is_empty()
    }

    /// Closes every catalog stream (the quit path).
    pub fn shutdown_catalog_streams(&mut self) {
        for stream in self.catalog.streams.values() {
            stream.channel.shutdown();
        }
    }
}

#[cfg(test)]
pub(crate) mod fixture;
