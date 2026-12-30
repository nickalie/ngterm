//! Remote sessions: what this instance offers another machine attaching one of its live sessions (the origin side),
//! and the sessions it attached from other machines (the viewer side).
//!
//! - [`tree`]: `live.tree`, the attachable sessions here or, over ssh, on another host, and [`not_live`]: why an
//!   agterm there lists none;
//! - [`frames`] and [`hub`]: the `live.present` stream that carries a session's presentation (status, context, info,
//!   name, layout, HUD, notifications) to its viewers, and decides which one viewer is the session's sole presenter;
//!   what each pane runs goes only to a viewer that asks for it ([`agents`]);
//! - [`remotes`]: `remotes.conf`, the hosts offered for an attach and [`connect_timeout`], how long an ssh to each
//!   may take to connect, and [`this_machine`], which of them is this machine; [`origin`]: which shell a host's remote commands
//!   go to, and a Windows origin's form of them;
//! - the viewer side: `live.attach` and File ▸ Attach Remote ([`attach`]), the ssh lines it runs ([`ssh`]), each
//!   attached row's presentation client ([`client`]) and what its frames put on the row ([`viewer`], [`layout`]), and
//!   the panes whose ssh lost the connection ([`reconnect`]), and the rows a launch brings back ([`restored`],
//!   [`relaunch`] for the ones an older build saved);
//! - the presenter's work (upstream's `AppStore+RemoteAsk.swift`, `AppStore+RemoteOverlay.swift` and the server's
//!   `presentAskRemotely`/`takeBackRemoteAsk`/`receivePresenterFrame`): an ask, a program overlay or a page
//!   (`page`, upstream's `AppStore+RemotePage.swift`) opened on a session whose panes follow a remote lead goes to its
//!   presenter instead of being drawn here, and on a presenter-only origin (`ngterm-headless`) an ask or a page goes
//!   to it whatever the lead; a handed-over page's files and bridge calls come back over the channel its presenter's
//!   helper claims ([`page_serve`]);
//! - on the presenter, the pages an origin handed over ([`replica_page`]) and their end of that channel
//!   ([`page_channel`]);
//! - a remote row's companions, which its origin creates and this machine attaches under the row ([`companions`]), a
//!   viewer's new split created on the origin and attached here ([`split`]), a
//!   parent's respawn on the origin carried to its viewers' held panes ([`respawn`]), and the sessions this machine asks
//!   an origin to create or end ([`origin_sessions`]), and `session.remote.new` with File ▸ New Remote Session…,
//!   a session created on a host with no row here yet ([`session_new`], [`session_new_run`]); what an origin answers
//!   to those lines, read with no `Core` ([`origin_replies`]);
//! - `ngtermctl server install`'s host-free rules: the host's architecture and the remote commands that unpack a
//!   release archive there and run its installer ([`server_install`]).
//!
//! The streams are the frontend's: it hands the core each adopted connection as a [`LineChannel`] and reports
//! the lines read from it and its close, arms the hello deadline and the heartbeat, and the core does the rest (upstream's
//! `ControlServer+Presentation.swift`). State frames are published by comparing each watched session with what its
//! viewers last got, on every commit; a notification and a HUD publication are sent when they happen.

mod agents;
pub(crate) mod attach;
mod attach_scope;
pub(crate) mod attach_workspace;
pub mod attached;
mod attached_created;
pub(crate) mod attached_gui;
pub(crate) mod attached_recent;
pub(crate) mod attached_route;
pub mod catalog;
pub mod client;
mod companion_page;
pub(crate) mod companions;
pub mod connect_timeout;
pub mod device;
pub mod ended_rows;
pub(crate) mod follow;
pub mod frames;
/// One parent and its freshly discovered companion group.
pub(crate) mod group_attach;
mod handoff;
mod held;
pub mod hub;
mod layout;
pub mod link_click;
pub mod link_forward;
pub mod not_live;
mod open_work;
pub mod opener_clicks;
pub mod opener_staging;
pub mod origin;
pub mod origin_line;
pub mod origin_rename;
pub mod origin_replies;
pub(crate) mod origin_scratch;
pub(crate) mod origin_sessions;
mod page;
pub mod page_channel;
pub mod page_link;
pub mod page_serve;
pub mod page_tunnel;
pub mod pane_end;
mod paste_hud;
pub mod peer;
mod phone_page;
pub mod pick;
pub mod presentation_link;
mod progress;
pub mod reconnect;
pub(crate) mod relaunch;
pub mod remote_text;
pub mod remotes;
pub mod replica_page;
pub mod respawn;
pub(crate) mod restored;
pub mod server_install;
pub mod session_new;
pub(crate) mod session_new_run;
mod snapshot_offer;
mod split;
pub mod ssh;
pub mod status_clear;
pub mod this_machine;
pub mod tree;
mod viewer;
pub mod viewer_run;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ngterm_proto::{ControlResult, ControlTree, Request, Response};
use uuid::Uuid;

pub use self::client::{LinkKey, PresentationLink, PresentationTransport};
pub use self::companion_page::CompanionPageServing;
use self::frames::{
    Body, PresentationFrame, PresentationHud, PresentationLayout, PresentationNotify, PresentationPane,
    PresentationSnapshot, PresentationStatus,
};
pub use self::handoff::PRESENTATION_LOST;
pub(crate) use self::handoff::{
    AskPlacement, RemoteOverlayOpen, RemoteOverlayResize, RemoteProgram, open_remote_overlay, present_ask_remotely,
};
use self::hub::{CloseReason, HubEvent, PresentationHub, PresentationSink, SubscriberId, Surface};
pub use self::page::PAGE_CLAIM_WINDOW;
pub(crate) use self::page::{
    REMOTE_LOOPBACK, REMOTE_TOO_LARGE, RemotePageCommand, RemotePageOpen, VIEWER_GONE, open_remote_page,
};
use self::tree::{ProcessRemoteRunner, RemoteCommandResult, RemoteCommandRunner, RemoteWindowProjection};
#[cfg(test)]
pub(crate) use self::viewer::refuse_threads;
pub(crate) use self::viewer::row_changes;
use crate::Core;
use crate::commands::Outcome;
use crate::commands::live::listing::{Panes, after_listing};
pub use crate::commands::overlay::LineChannel;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::model::naming::trimmed_or_none;
use crate::model::{AgentStatus, OverlayPane, Session, SessionContent, StatusPane};
use crate::pane_env::uuid_string;
use crate::resolve::{Resolver, trimmed};

/// A viewer that does not answer a ping for longer than this is dropped (upstream's hub `staleTimeout`).
pub const STALE_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the frontend runs [`Core::presentation_heartbeat`] while a stream is up (upstream's
/// `presentationHeartbeatSeconds`).
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
/// How long a stream may stay without a hello before it is closed (upstream's `presentationHelloDeadline`).
pub const HELLO_DEADLINE: Duration = Duration::from_secs(10);
/// Lines a viewer may have waiting for the main loop; the reader stops reading past this, so a fast or faulty peer
/// backs up into its own socket instead of this app's memory (upstream's `presentationInboundLimit`).
pub const INBOUND_LIMIT: usize = 64;
/// How long a stream's blocked write may take before the peer counts as stalled.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a waiting `live.tree HOST` checks for the far side's answer.
const TREE_POLL: Duration = Duration::from_millis(50);

const PRESENT_REQUIRES_SESSION: &str = "live.present requires a session";
const INVALID_SESSION: &str = "invalid session";
const NOT_LIVE: &str = "session is not live-backed, so nothing can be attached to it";

/// The hub's sink over a channel: a frame that cannot be encoded counts as not taken, as reporting it taken would
/// advance the revision over a frame the viewer never got.
struct ChannelSink(Rc<dyn LineChannel>);

impl PresentationSink for ChannelSink {
    fn offer(&mut self, frame: &PresentationFrame) -> bool {
        match frames::encode(frame) {
            Ok(mut line) => {
                line.pop();
                self.0.send(line)
            }
            Err(error) => {
                tracing::error!(%error, "closing a presentation stream on an unsendable frame");
                false
            }
        }
    }

    fn close(&mut self, reason: CloseReason) {
        tracing::info!(?reason, "closing a presentation stream");
        self.0.shutdown();
    }

    fn finish(&mut self, frame: &PresentationFrame) {
        match frames::encode(frame) {
            Ok(mut line) => {
                line.pop();
                if !self.0.send_final(line) {
                    self.0.shutdown();
                }
            }
            Err(error) => {
                tracing::error!(%error, "closing a presentation stream on an unsendable frame");
                self.0.shutdown();
            }
        }
    }
}

/// One viewer's stream: subscribed once its hello arrived.
struct Stream {
    session: Uuid,
    channel: Rc<dyn LineChannel>,
    subscriber: Option<SubscriberId>,
    /// It writes its last frame, `ended`, and closes on its own; a shutdown would cut that frame off.
    finishing: bool,
}

/// What a watched session's viewers last got of its replaceable state.
#[derive(Debug, Default)]
struct Published {
    status: Option<PresentationStatus>,
    context: Option<String>,
    info: Option<frames::PresentationInfo>,
    shown_name: String,
    name: frames::PresentationName,
    /// Each pane's agent frame, as the viewers listing the agent kind last got it.
    agents: agents::AgentFrames,
    /// Whether the left and the right pane were laid out at the last publication: a pane coming into view hands on
    /// the parked pages waiting for it.
    rendered_panes: [bool; 2],
}

/// A session's HUD as published to viewers (upstream's `hudPublishGeneration`, `hudExpiresAt` and `onHudWithdrawn`).
#[derive(Debug, Clone, Copy)]
struct HudPublication {
    /// Counts the publications; kept across a withdrawal, so a later panel's generation still grows.
    generation: i64,
    /// When the origin hides the panel; `None` for a persistent one.
    expires_at: Option<Instant>,
    /// Whether the panel is still up; a withdrawal is published once.
    live: bool,
}

/// The presentation streams and the hub (upstream's `presentationHub`, `presentationStreams`).
pub(crate) struct PresentationRuntime {
    pub(crate) hub: PresentationHub,
    streams: BTreeMap<u64, Stream>,
    next_serial: u64,
    /// The sessions this process removed for good (upstream's `PresentationEnds`): a viewer reconnecting to one is told
    /// it ended rather than refused and left retrying. A session live again under its id wins over its entry.
    ended: HashSet<Uuid>,
    /// The sessions removed for good in this commit, whose streams end once the commit sent what their release
    /// closed (a page's close among them).
    ending: Vec<Uuid>,
    published: HashMap<Uuid, Published>,
    huds: HashMap<Uuid, HudPublication>,
    runner: Arc<dyn RemoteCommandRunner>,
    /// The viewer side: the attached rows' clients and their reconnects.
    pub(crate) viewer: viewer::ViewerRuntime,
    /// `remotes.conf`, the machines File ▸ Attach Remote offers.
    pub(crate) remotes: remotes::RemotesState,
    /// The File menu actions that wait for `remotes`' check for this machine.
    pub(crate) host_menus: Vec<attach::HostMenu>,
    /// The page-serve channels of the pages handed to presenters, and their pending claims.
    pub(crate) page_serve: page_serve::PageServeRuntime,
    /// The origin's respawn counts and the waits for a respawned daemon's new leader.
    pub(crate) respawns: respawn::OriginRespawns,
    /// The clock the remote waits are timed by, companions' and text actions' among them (tests advance it).
    pub(crate) clock: Box<dyn Fn() -> Instant>,
    /// The text actions waiting for their presenter's result.
    pub(crate) text_waits: remote_text::TextWaits,
    /// The paste panels ([`paste_hud`]).
    pub(crate) paste_huds: paste_hud::PasteHuds,
    /// The error panel an action last opened over each session, by its slot generation: a later action's panel may
    /// cover it (upstream's `RemoteAttachHud.failed`).
    pub(crate) failed_huds: HashMap<Uuid, u64>,
    /// The open-work passes due, and who gave work up without echoing offers.
    pub(crate) open_work: open_work::OpenWorkState,
    page_refusals: phone_page::PageRefusals,
    /// The look the terminals here render; `None` for a headless origin, which draws none.
    terminal_look: Option<frames::PresentationAppearance>,
}

impl Default for PresentationRuntime {
    fn default() -> Self {
        Self {
            hub: PresentationHub::new(STALE_TIMEOUT, Box::new(Instant::now)),
            streams: BTreeMap::new(),
            next_serial: 0,
            ended: HashSet::new(),
            ending: Vec::new(),
            published: HashMap::new(),
            huds: HashMap::new(),
            runner: Arc::new(ProcessRemoteRunner),
            viewer: viewer::ViewerRuntime::with_pool_root(catalog::pool::default_root()),
            remotes: remotes::RemotesState::default(),
            host_menus: Vec::new(),
            page_serve: page_serve::PageServeRuntime::default(),
            respawns: respawn::OriginRespawns::default(),
            clock: Box::new(Instant::now),
            text_waits: remote_text::TextWaits::default(),
            paste_huds: paste_hud::PasteHuds::default(),
            failed_huds: HashMap::new(),
            open_work: open_work::OpenWorkState::default(),
            page_refusals: phone_page::PageRefusals::new(),
            terminal_look: None,
        }
    }
}

impl fmt::Debug for PresentationRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PresentationRuntime")
            .field("hub", &self.hub)
            .field("streams", &self.streams.keys().collect::<Vec<_>>())
            .field("huds", &self.huds)
            .field("viewer", &self.viewer)
            .field("remotes", &self.remotes)
            .field("page_serve", &self.page_serve)
            .finish_non_exhaustive()
    }
}

// MARK: - live.present and live.tree

/// `live.present` (upstream's dispatcher arm and `openPresentation`): no `active` default, since a viewer names the
/// session it attached and a guess would stream another. The stream starts once this reply is out.
pub(crate) fn open_presentation(core: &mut Core, target: Option<&str>) -> Outcome {
    let target = trimmed(target).ok_or_else(|| ControlError::rejected(PRESENT_REQUIRES_SESSION))?;
    if !tree::is_plain(target) {
        return Err(ControlError::rejected(INVALID_SESSION));
    }
    // a session in its undo grace keeps its stream, and one removed for good is answered `ended` on it
    if let Some(id) = frames::parse_uuid(target)
        && core.presented_session(id).is_none()
        && (core.library().held_session(id).is_some() || core.remote.ended.contains(&id))
    {
        return Ok(ControlResult::id(uuid_string(id)));
    }
    let resolved = Resolver::new(core.library()).session(Some(target), None)?;
    let session = core
        .library()
        .store(resolved.window)
        .and_then(|store| store.session(resolved.session))
        .ok_or_else(|| ControlError::rejected("no such session"))?;
    // a session whose panes are gone keeps a stream while its server scratch still runs; a page row has no live pane
    // but takes its asks and picks through one
    if !core.session_backed(session) && session.scratch_identity.is_none() && session.content() != SessionContent::Page
    {
        return Err(ControlError::rejected(NOT_LIVE));
    }
    // a dormant session's panes attach now, for the viewer that watches it
    core.wake_session(resolved.session);
    Ok(ControlResult::id(uuid_string(resolved.session)))
}

/// `live.tree [HOST]` (upstream's `remoteTree`): this app's own attachable sessions without a host, another machine's
/// with one, read over ssh off the main thread.
pub(crate) fn begin_tree(core: &mut Core, request: &Request) -> Dispatched {
    let host = request
        .args
        .as_ref()
        .and_then(|args| trimmed(args.host.as_deref()))
        .map(str::to_owned);
    let Some(host) = host else {
        let place = core.live.place(request.cmd, Panes::Named(Vec::new()));
        return after_listing(core, place, |core, _served| Dispatched::done(local_tree(core)));
    };
    match attach::start_listing_read(core, &host) {
        Ok(answer) => poll_tree(answer, host),
        Err(error) => Dispatched::done(Err(error)),
    }
}

/// Waits for the far side's answer without holding the main loop.
fn poll_tree(answer: viewer::Answer, host: String) -> Dispatched {
    Dispatched::Pending {
        after: TREE_POLL,
        resume: Box::new(move |_core: &mut Core| match viewer::take_answer(&answer) {
            Some(result) => Dispatched::Done(remote_tree_answer(&result, &host)),
            None => poll_tree(answer, host),
        }),
    }
}

/// The answer of a finished remote read ([`origin_replies::read_remote_tree`]).
fn remote_tree_answer(result: &RemoteCommandResult, host: &str) -> Response {
    match origin_replies::read_remote_tree(result, host) {
        Ok(remote) => {
            let result = ControlResult {
                remote: Some(remote),
                ..ControlResult::default()
            };
            serde_json::to_value(result).map_or_else(|_| ControlError::Encode.into(), Response::with_result)
        }
        Err(error) => Response::failure(error),
    }
}

/// This app's own attachable sessions across every open window (upstream's `localAttachableSessions`).
fn local_tree(core: &Core) -> Outcome {
    let inventory = crate::commands::live::control_inventory(core)?;
    let windows: Vec<RemoteWindowProjection> = core
        .library()
        .windows()
        .iter()
        .filter(|info| core.library().is_open(info.id))
        .map(|info| RemoteWindowProjection {
            id: uuid_string(info.id),
            name: info.name.clone(),
            tree: core.tree_of(Some(info.id)),
        })
        .collect();
    let mut remote = tree::candidates(&windows, &inventory).map_err(|error| ControlError::rejected(error.message()))?;
    remote.headless = core.presenter_only().then_some(true);
    Ok(ControlResult {
        remote: Some(remote),
        ..ControlResult::default()
    })
}

// MARK: - presentation state

/// The most of a session's name a frame carries, in bytes. `session rename` takes a name of any length and a frame
/// over [`frames::MAX_FRAME_BYTES`] closes the stream, so the name travels cut to what a row can show.
const MAX_PRESENTED_NAME_BYTES: usize = 1024;

/// The session's name for the viewers that list [`hub::NAME_KIND`].
fn origin_name(session: &Session) -> frames::PresentationName {
    let manual = session.custom_name.as_deref().and_then(trimmed_or_none);
    frames::PresentationName {
        automatic: manual.is_none().then(|| presentation_name(session)),
        name: frames::wire_name(manual.as_deref()),
    }
}

/// The name the origin shows for the session, for the other viewers, cut at a character boundary to
/// [`MAX_PRESENTED_NAME_BYTES`].
fn presentation_name(session: &Session) -> String {
    let mut name = session.display_name();
    name.truncate(name.floor_char_boundary(MAX_PRESENTED_NAME_BYTES));
    name
}

/// The session's status as it travels, `None` when idle (upstream's `presentationStatus`).
fn presentation_status(session: &Session) -> Option<PresentationStatus> {
    let indicator = &session.agent_indicator;
    if indicator.status == AgentStatus::Idle {
        return None;
    }
    Some(PresentationStatus {
        status: indicator.status,
        blink: indicator.blink,
        color: indicator.color.clone(),
        shape: indicator.shape,
        pane: Some(presentation_status_pane(indicator.status_pane, session)),
        changed_at: session.status_changed_at.map(crate::projection::epoch_seconds),
        auto_reset: indicator.auto_reset.then_some(true),
        active_panes: Some(
            session
                .pane_activity
                .panes()
                .map(|pane| presentation_status_pane(Some(pane), session))
                .collect(),
        ),
    })
}

/// A status owner as the stable identity a viewer can follow across a swap or promotion on either machine (upstream's
/// `presentationStatusPane`). An unspecified owner is the primary pane, and a swap rewrites it to a role without
/// publishing, so it travels as that pane's identity from the start; the right pane without a split is the primary.
pub(crate) fn presentation_status_pane(pane: Option<StatusPane>, session: &Session) -> PresentationPane {
    match pane {
        None | Some(StatusPane::Left) => PresentationPane::Identity(session.pane_identity),
        Some(StatusPane::Right) => {
            PresentationPane::Identity(session.split_pane_identity.unwrap_or(session.pane_identity))
        }
        Some(StatusPane::Scratch) => PresentationPane::Scratch,
    }
}

/// The session's pane membership and arrangement and its scratch's live session (upstream's `presentationLayout`);
/// `None` for a remote session. A `held` pane is left out while another pane stays, which shows as a session with no
/// split: a session always lists one pane.
pub(crate) fn presentation_layout(session: &Session, held: Option<Uuid>) -> Option<PresentationLayout> {
    if session.remote_host().is_some() {
        return None;
    }
    let mut panes = vec![session.pane_identity];
    if session.split.exists
        && let Some(identity) = session.split_pane_identity
    {
        panes.push(identity);
    }
    let held = held.filter(|pane| panes.len() > 1 && panes.contains(pane));
    panes.retain(|pane| Some(*pane) != held);
    let split = session.split.exists && held.is_none();
    let scratch = session.live_scratch_identity.or(session.scratch_identity);
    Some(PresentationLayout {
        primary: panes[0],
        panes,
        axis: split.then(|| session.split.axis.wire_name().to_owned()),
        shown: held.is_none() && session.split.shown,
        scratch,
        scratch_shown: Some(scratch.is_some() && session.scratch_active),
    })
}

/// Whether `session` lays out its left and its right pane.
fn rendered_panes(session: &Session) -> [bool; 2] {
    [OverlayPane::Left, OverlayPane::Right].map(|pane| session.renders_overlay_pane(pane))
}

impl PresentationRuntime {
    /// The published HUD as it travels, its remaining lifetime sampled at `now` (upstream's `presentationHud`).
    fn hud(&self, session: &Session, now: Instant) -> Option<PresentationHud> {
        let publication = self.huds.get(&session.id()).filter(|publication| publication.live)?;
        if !session.overlay.hud_active() {
            return None;
        }
        let spec = session.overlay.effective_hud_spec()?;
        let pane = session.overlay.hud.as_ref()?.pane_identity;
        Some(PresentationHud {
            spec,
            pane: pane.map(PresentationPane::Identity),
            generation: publication.generation,
            remaining: publication
                .expires_at
                .map(|deadline| deadline.saturating_duration_since(now).as_secs_f64()),
        })
    }

    /// The sessions some subscribed viewer watches.
    fn watched(&self) -> Vec<Uuid> {
        let mut sessions: Vec<Uuid> = self
            .streams
            .values()
            .filter(|stream| stream.subscriber.is_some())
            .map(|stream| stream.session)
            .collect();
        sessions.sort_unstable();
        sessions.dedup();
        sessions
    }
}

impl Core {
    /// The app a command for remote row `row` of `host` goes to: the peer the row (or, for a page row, its parent) was
    /// attached from, so a later listing of `host` that another app answered moves none of its lines; for no bound row,
    /// what `host`'s last listing found ([`peer::peer_of`]).
    pub(crate) fn remote_row_peer(&self, row: Uuid, host: &str) -> peer::RemotePeer {
        self.library()
            .store_for_session(row)
            .and_then(|store| store.session(row).and_then(|found| store.remote_peer_of(found)))
            .unwrap_or_else(|| peer::peer_of(host))
    }

    /// Installs how `live.tree HOST` runs ssh (tests install a fake).
    pub fn set_remote_runner(&mut self, runner: Arc<dyn RemoteCommandRunner>) {
        self.remote.runner = runner;
    }

    /// The session `id` in an open window.
    fn presented_session(&self, id: Uuid) -> Option<&Session> {
        self.library().store_for_session(id).and_then(|store| store.session(id))
    }

    /// The session a stream of `id` presents: in an open window's tree, or in its undo grace, whose viewers stay.
    fn presentation_source(&self, id: Uuid) -> Option<&Session> {
        self.library().held_session(id)
    }

    /// Records the sessions removed for good since the last commit (upstream's `PresentationEnds.record`), but one
    /// another window still holds; their streams stay up until [`Core::end_presentations`].
    fn record_ended_sessions(&mut self) {
        let mut ended = self.library_mut().take_ended_sessions();
        if !ended.is_empty() {
            let held = self.held_panes();
            ended.retain(|session| !held.sessions.contains(session));
        }
        self.remote.ended.extend(ended.iter().copied());
        self.remote.ending.extend(ended);
    }

    /// Whether session `id` was recorded as removed for good, so its viewers hear `ended`.
    #[cfg(test)]
    pub(crate) fn presentation_ended(&self, id: Uuid) -> bool {
        self.remote.ended.contains(&id)
    }

    /// Ends the streams of the sessions this commit removed for good with `ended` (upstream's `endPresentations`),
    /// once what their release closed went out and before the commit ends their panes' daemons, so the frame is
    /// queued ahead of the attach exit that kill causes.
    pub(crate) fn end_presentations(&mut self) {
        let ended = std::mem::take(&mut self.remote.ending);
        if ended.is_empty() {
            return;
        }
        self.remote.hub.end(&ended);
        for stream in self.remote.streams.values_mut() {
            if ended.contains(&stream.session) && stream.subscriber.take().is_some() {
                stream.finishing = true;
            }
        }
        for session in &ended {
            if self.remote.hub.subscriber_count(*session) == 0 {
                self.remote.published.remove(session);
            }
        }
        self.run_hub_events();
    }

    /// The layout `session`'s viewers get: a pane made here stays out of it until its attach here answered. A viewer
    /// attaches a pane it learns of at once, and one that came first would find no live session and end as gone (the
    /// catalog's rule for a row).
    fn published_layout(&self, session: &Session) -> Option<PresentationLayout> {
        presentation_layout(session, self.starting_pane(session))
    }

    /// `session`'s live pane made in this run that no attach answered yet and its viewers were not shown: a pane listed
    /// once stays listed through a restart.
    fn starting_pane(&self, session: &Session) -> Option<Uuid> {
        let pane = session.starting_pane?;
        let role = if pane == session.pane_identity {
            StatusPane::Left
        } else if session.split.exists && session.split_pane_identity == Some(pane) {
            StatusPane::Right
        } else {
            return None;
        };
        (self.live.leads.role(pane).is_none()
            && !self.remote.hub.lists_pane(session.id(), pane)
            && self.pane_backed(session, role))
        .then_some(pane)
    }

    /// The attach of `pane` of `session` answered or stopped, so the pane's live session runs or never will: its
    /// viewers learn of it from now on.
    pub(crate) fn pane_attach_settled(&mut self, session: Uuid, pane: Uuid) {
        let found = self
            .library_mut()
            .store_for_session_mut(session)
            .and_then(|store| store.session_mut(session));
        if let Some(found) = found.filter(|found| found.starting_pane == Some(pane)) {
            found.starting_pane = None;
        }
    }

    /// The replaceable state a viewer of `session` starts from; empty but for the respawn counts for a session gone
    /// (upstream's `presentationSnapshot` and `subscribePresentation`).
    fn presentation_snapshot(&self, session: Uuid, names: bool) -> PresentationSnapshot {
        let respawns = Some(self.remote.respawns.snapshot(session));
        let Some(found) = self.presentation_source(session) else {
            return PresentationSnapshot {
                respawns,
                ..PresentationSnapshot::default()
            };
        };
        let name = if names {
            origin_name(found)
        } else {
            frames::PresentationName::shown(presentation_name(found))
        };
        PresentationSnapshot {
            status: presentation_status(found),
            hud: self.remote.hud(found, Instant::now()),
            context: found.context.clone(),
            info: found.info.as_ref().map(frames::PresentationInfo::from),
            layout: self.published_layout(found),
            name: Some(name.name),
            automatic_name: name.automatic,
            respawns,
            mail: self.presentation_mail(session),
            companions: self.presentation_companions(session),
            progress: Some(progress::presentation_progress(found, Instant::now())),
            // the hub gives these, by what the viewer lists
            lead_devices: None,
            held_panes: None,
            appearance: None,
        }
    }

    /// The `pick` read-back of each session in `tree` with a session-bound pick or a replica of one.
    pub(crate) fn project_session_picks(&self, tree: &mut ControlTree) {
        for node in tree
            .workspaces
            .iter_mut()
            .flat_map(|workspace| workspace.sessions.iter_mut())
        {
            node.pick = frames::parse_uuid(&node.id).and_then(|id| self.modals.session_picks.node(id));
        }
    }

    /// The `presenters` read-back of each session in `tree` some viewer watches (upstream's `presentersNode`).
    pub(crate) fn project_presenters(&self, tree: &mut ControlTree) {
        if self.remote.hub.is_empty() {
            return;
        }
        for node in tree
            .workspaces
            .iter_mut()
            .flat_map(|workspace| workspace.sessions.iter_mut())
        {
            let Some(id) = frames::parse_uuid(&node.id) else {
                continue;
            };
            let viewers = self.remote.hub.subscriber_count(id);
            if viewers == 0 {
                continue;
            }
            let presented = self.remote.hub.has_presenter(id);
            let mirrors = if presented { viewers - 1 } else { viewers };
            node.presenters = Some(ngterm_proto::tree::ControlPresentersNode {
                mirrors: i64::try_from(mirrors).unwrap_or(i64::MAX),
                presenter: presented.then_some(true),
                viewers: Some(i64::try_from(viewers).unwrap_or(i64::MAX)),
            });
        }
    }

    // MARK: - the frontend's stream hooks

    /// Takes over a connection whose `live.present` for `session` (its reply's id) was just answered ok (upstream's
    /// `adoptPresentationStream`). Returns the stream's serial, which the frontend's reports carry; the frontend arms
    /// [`HELLO_DEADLINE`] and, while streams are up, [`HEARTBEAT_INTERVAL`].
    pub fn adopt_presentation_stream(&mut self, session: &str, channel: Box<dyn LineChannel>) -> u64 {
        self.remote.next_serial += 1;
        let serial = self.remote.next_serial;
        let channel: Rc<dyn LineChannel> = Rc::from(channel);
        let Some(session) = frames::parse_uuid(session) else {
            channel.shutdown();
            return serial;
        };
        self.remote.streams.insert(
            serial,
            Stream {
                session,
                channel,
                subscriber: None,
                finishing: false,
            },
        );
        serial
    }

    /// One line from stream `serial` (upstream's `PresentationStream.receive`): the viewer speaks first, its hello
    /// subscribes it, and everything after goes to the hub. A bad frame, a first frame that is not a hello, a session
    /// gone, or a hello with no usable version closes the stream.
    pub fn presentation_line(&mut self, serial: u64, line: &[u8]) {
        let Some(stream) = self.remote.streams.get(&serial).filter(|stream| !stream.finishing) else {
            return;
        };
        let (session, subscriber, channel) = (stream.session, stream.subscriber, Rc::clone(&stream.channel));
        let frame = match frames::decode(line) {
            Ok(frame) => frame,
            Err(error) => {
                tracing::warn!(%error, "closing a presentation stream on a bad frame");
                channel.shutdown();
                return;
            }
        };
        if let Some(subscriber) = subscriber {
            self.remote.hub.receive(frame, subscriber);
            self.run_hub_events();
            return;
        }
        let Body::Hello(hello) = frame.body else {
            tracing::warn!("closing a presentation stream that did not open with hello");
            channel.shutdown();
            return;
        };
        let Some((rendered_panes, shown_name, name)) = self
            .presentation_source(session)
            .map(|found| (rendered_panes(found), presentation_name(found), origin_name(found)))
        else {
            self.answer_gone(serial, session, &hello, &channel);
            return;
        };
        self.remote.ended.remove(&session);
        let names = hello.kinds.iter().any(|kind| kind == hub::NAME_KIND);
        let snapshot = self.presentation_snapshot(session, names);
        self.remote.published.entry(session).or_insert_with(|| Published {
            status: snapshot.status.clone(),
            context: snapshot.context.clone(),
            info: snapshot.info.clone(),
            shown_name,
            name,
            agents: agents::AgentFrames::new(),
            rendered_panes,
        });
        let agents = self.attach_agents(session, &hello.kinds);
        let sink = Box::new(ChannelSink(Rc::clone(&channel)));
        match self.remote.hub.subscribe(session, &hello, sink, move |_| snapshot) {
            Ok(id) => {
                if let Some(stream) = self.remote.streams.get_mut(&serial) {
                    stream.subscriber = Some(id);
                }
                if let Some(frames) = agents {
                    self.send_attached_agents(frames, id);
                }
            }
            Err(error) => {
                tracing::warn!(?error, "refusing a presentation stream");
                channel.shutdown();
            }
        }
        self.run_hub_events();
    }

    /// Answers the hello on stream `serial` of a session no open window holds: hello then `ended` for one removed for
    /// good, a close for any other (never existed, a closed window, not loaded yet), as absence is not removal.
    fn answer_gone(
        &mut self,
        serial: u64,
        session: Uuid,
        hello: &frames::PresentationHello,
        channel: &Rc<dyn LineChannel>,
    ) {
        if !self.remote.ended.contains(&session) {
            tracing::info!("closing a presentation stream whose session is gone");
            channel.shutdown();
            return;
        }
        tracing::info!("answering a presentation stream whose session ended");
        if let Some(stream) = self.remote.streams.get_mut(&serial) {
            stream.finishing = true;
        }
        let sink = Box::new(ChannelSink(Rc::clone(channel)));
        if let Err(error) = self.remote.hub.answer_ended(hello, sink) {
            tracing::warn!(?error, "refusing a presentation stream");
            channel.shutdown();
        }
    }

    /// Stream `serial` closed (upstream's `PresentationStream.closed`).
    pub fn presentation_closed(&mut self, serial: u64) {
        let Some(stream) = self.remote.streams.remove(&serial) else {
            return;
        };
        if let Some(subscriber) = stream.subscriber {
            self.remote.hub.unsubscribe(subscriber);
        }
        if self.remote.hub.subscriber_count(stream.session) == 0 {
            self.remote.published.remove(&stream.session);
        }
        self.run_hub_events();
    }

    /// Stream `serial`'s hello deadline passed: one that sent none is closed, as reads carry no idle timeout and the
    /// hub's heartbeat only knows subscribers.
    pub fn presentation_hello_deadline(&mut self, serial: u64) {
        if let Some(stream) = self.remote.streams.get(&serial)
            && stream.subscriber.is_none()
            && !stream.finishing
        {
            tracing::info!("closing a presentation stream that sent no hello");
            stream.channel.shutdown();
        }
    }

    /// The heartbeat (upstream's `startPresentationHeartbeat` body): streams whose session left every open window are
    /// closed, each pane's agent checked for the viewers that list it ([`agents`]), stale viewers dropped and the rest
    /// pinged. Whether any stream is still up, so the frontend keeps its timer only while one is.
    pub fn presentation_heartbeat(&mut self) -> bool {
        self.drop_orphaned_presentation_streams();
        // an agent that exited back to its shell fires no event, so its pane is checked here as well as on commit
        for session in self.remote.watched() {
            self.publish_agents(session);
        }
        self.remote.hub.heartbeat();
        self.run_hub_events();
        !self.remote.streams.is_empty()
    }

    /// Whether any presentation stream is up.
    #[must_use]
    pub fn has_presentation_streams(&self) -> bool {
        !self.remote.streams.is_empty()
    }

    /// Closes every presentation stream (the quit path).
    pub fn shutdown_presentation_streams(&mut self) {
        for stream in self.remote.streams.values() {
            stream.channel.shutdown();
        }
    }

    /// Ends the streams of sessions no longer in any open window, so a viewer does not keep the last mirrored state
    /// for good on a stream that still answers pings. A stream of a session removed for good that has not said hello
    /// yet stays, as its hello is answered `ended`.
    fn drop_orphaned_presentation_streams(&mut self) {
        let orphaned: Vec<Rc<dyn LineChannel>> = self
            .remote
            .streams
            .values()
            .filter(|stream| {
                !stream.finishing
                    && !self.remote.ending.contains(&stream.session)
                    && (stream.subscriber.is_some() || !self.remote.ended.contains(&stream.session))
                    && self.presentation_source(stream.session).is_none()
            })
            .map(|stream| Rc::clone(&stream.channel))
            .collect();
        for channel in orphaned {
            tracing::info!("closing a presentation stream whose session is gone");
            channel.shutdown();
        }
    }

    /// Acts on what the hub queued: a viewer lost takes back only the work it owned, a surface's holder lost what it
    /// showed, a grant, a lead report or a new holder of pages hands on held work, a viewer's frame is applied.
    fn run_hub_events(&mut self) {
        loop {
            let events = self.remote.hub.take_events();
            if events.is_empty() {
                // a pass runs after the events that asked for it, never inside them
                if self.run_open_work() {
                    continue;
                }
                return;
            }
            for event in events {
                match event {
                    HubEvent::OwnerLost { session, owner } => {
                        self.owner_lost(session, owner);
                        self.remote.open_work.schedule(session);
                    }
                    HubEvent::PresenterGranted(session) | HubEvent::LeadReport(session) => {
                        self.offer_held_work(session);
                        self.remote.open_work.schedule(session);
                    }
                    HubEvent::LayoutChanged(session) => self.remote.open_work.schedule(session),
                    HubEvent::SurfaceLost {
                        session,
                        surface: Surface::Overlays,
                        holder,
                    } => self.overlays_lost(session, holder.generation()),
                    HubEvent::SurfaceLost {
                        session,
                        surface: Surface::Pages,
                        holder,
                    } => self.pages_lost(session, holder.generation()),
                    HubEvent::SurfaceGained(session, Surface::Pages) => self.hand_on_parked_pages(session),
                    HubEvent::SurfaceGained(session, Surface::Overlays) => self.offer_held_jobs(session),
                    HubEvent::PresenterFrame { session, from, body } => {
                        self.receive_presenter_frame(session, from, *body);
                    }
                    HubEvent::Input(session, input) => {
                        self.clear_badge_on_viewer_input(session, input);
                    }
                    HubEvent::HandBack(pane) => {
                        self.hand_back_held_here(pane, "a key in its pane on another machine");
                    }
                }
            }
        }
    }

    /// Viewer `owner` of `session` went away (upstream's `ownerLost`): only the work it owned moves. On a desktop origin
    /// its ask and pick go to the viewer new work would go to, else come back here; a headless origin returns them to
    /// pending and offers them to whoever takes them now.
    fn owner_lost(&mut self, session: Uuid, owner: i64) {
        if self.presenter_only() || !self.place_lost_ask(session, owner) {
            self.take_back_remote_ask(session, owner);
        }
        if self.presenter_only() || !self.place_lost_pick(session, owner) {
            self.take_back_remote_pick(session, owner, None);
        }
        self.overlays_lost(session, owner);
        self.pages_lost(session, owner);
        if self.presenter_only() {
            self.offer_held_work(session);
        }
    }

    // MARK: - publishing

    /// `session`'s mail counts for its viewers, `None` for a session no open window hosts here.
    fn presentation_mail(&self, session: Uuid) -> Option<frames::PresentationMail> {
        self.library()
            .store_for_session(session)
            .and_then(|store| store.presentation_mail(session))
    }

    /// `session`'s companion membership for its viewers, `None` for a session no open window hosts here.
    fn presentation_companions(&self, session: Uuid) -> Option<frames::PresentationCompanions> {
        self.library()
            .store_for_session(session)
            .and_then(|store| store.presentation_companions(session))
    }

    /// Hands mail queued for `pane` of `session` to every viewer of the session, presenter or not (upstream's
    /// `publishMessageQueued`): a live event without the body.
    pub(crate) fn publish_message_queued(&mut self, session: Uuid, pane: Uuid, from: Option<&str>, id: Uuid) {
        let message = frames::PresentationMessage {
            pane,
            from: from.map(str::to_owned),
            message_id: id,
        };
        self.remote.hub.publish(&Body::Message(message), session);
        self.run_hub_events();
    }

    /// Tells the viewers which `panes` of each session hold a question for the phones.
    pub(crate) fn publish_held_questions(&mut self, panes: BTreeMap<Uuid, BTreeSet<Uuid>>) {
        self.remote.hub.publish_held(panes);
        self.run_hub_events();
    }

    /// Publishes a control-origin notification to `session`'s viewers: a live event, never part of a snapshot.
    pub(crate) fn publish_notify(&mut self, session: Uuid, title: String, body: &str) {
        let notify = PresentationNotify {
            title,
            body: body.to_owned(),
            pane: None,
            source: "control".to_owned(),
        };
        self.remote.hub.publish(&Body::Notify(notify), session);
        self.run_hub_events();
    }

    /// Publishes `session`'s HUD once its body is on disk, never before: a refused open or update must not reach a
    /// viewer as a panel this instance is not showing (upstream's `publishHud`). `hide_after` 0 is a persistent panel.
    pub(crate) fn publish_hud(&mut self, session: Uuid, hide_after: f64) {
        let now = Instant::now();
        let expires_at = (hide_after > 0.0)
            .then(|| Duration::try_from_secs_f64(hide_after).ok())
            .flatten()
            .map(|lifetime| now + lifetime);
        let publication = self.remote.huds.entry(session).or_insert(HudPublication {
            generation: 0,
            expires_at: None,
            live: false,
        });
        publication.generation += 1;
        publication.expires_at = expires_at;
        publication.live = true;
        self.send_hud(session, now);
    }

    /// Republishes a published HUD after `overlay.resize` changed its width, keeping its deadline (upstream's
    /// `publishHudResize`).
    pub(crate) fn publish_hud_resize(&mut self, session: Uuid) {
        let Some(publication) = self
            .remote
            .huds
            .get_mut(&session)
            .filter(|publication| publication.live)
        else {
            return;
        };
        publication.generation += 1;
        self.send_hud(session, Instant::now());
    }

    fn send_hud(&mut self, session: Uuid, now: Instant) {
        let hud = self
            .presented_session(session)
            .and_then(|found| self.remote.hud(found, now));
        if let Some(hud) = hud {
            self.remote.hub.publish(&Body::Hud(Some(hud)), session);
            self.run_hub_events();
        }
    }

    /// Brings the viewers in line with the model after a mutation, on every commit: the remote overlays the model
    /// closed and the jobs that ended, a withdrawn HUD, and each watched session's status, context, info, name, layout,
    /// mail counts and (for the viewers that list it) each pane's agent where they changed since its viewers last got
    /// them.
    pub(crate) fn sync_presentation(&mut self) {
        self.record_ended_sessions();
        self.send_queued_origin_frames();
        self.settle_remote_overlays();
        self.drop_orphaned_presentation_streams();
        self.withdraw_huds();
        self.publish_terminal_look();
        for session in self.remote.watched() {
            self.publish_state(session);
            self.publish_agents(session);
            // the origin's own lead roles and what its windows can show now may place work elsewhere
            self.remote.open_work.schedule(session);
        }
        for session in self.sessions_with_homing_pages() {
            self.remote.open_work.schedule(session);
        }
        self.run_hub_events();
    }

    /// Records the look that the terminals here render, for the phones that draw sessions in it. The next commit sends a
    /// change. Whether it changed.
    pub fn set_terminal_look(&mut self, look: &frames::PresentationAppearance) -> bool {
        let changed = self.remote.terminal_look.as_ref() != Some(look);
        if changed {
            self.remote.terminal_look = Some(look.clone());
        }
        changed
    }

    fn publish_terminal_look(&mut self) {
        let Some(look) = &self.remote.terminal_look else {
            return;
        };
        if self.settings().phones_use_theme == Some(true) {
            self.remote.hub.publish_appearance(look);
        } else {
            // an empty look withdraws one sent before
            let none = frames::PresentationAppearance::default();
            self.remote.hub.publish_appearance(&none);
        }
    }

    fn withdraw_huds(&mut self) {
        let withdrawn: Vec<Uuid> = self
            .remote
            .huds
            .iter()
            .filter(|(_, publication)| publication.live)
            .map(|(session, _)| *session)
            .filter(|session| {
                self.library()
                    .store_for_session(*session)
                    .and_then(|store| store.session(*session))
                    .is_none_or(|found| !found.overlay.hud_active())
            })
            .collect();
        for session in withdrawn {
            if let Some(publication) = self.remote.huds.get_mut(&session) {
                publication.live = false;
            }
            self.remote.hub.publish(&Body::Hud(None), session);
        }
        // a session gone for good takes its counter with it
        let library = &self.library;
        self.remote
            .huds
            .retain(|session, publication| publication.live || library.window_holding_session(*session).is_some());
    }

    fn publish_state(&mut self, session: Uuid) {
        let Some(found) = self.presented_session(session) else {
            return;
        };
        let (status, context, info, shown_name, name, layout) = (
            presentation_status(found),
            found.context.clone(),
            found.info.as_ref().map(frames::PresentationInfo::from),
            presentation_name(found),
            origin_name(found),
            self.published_layout(found),
        );
        let rendered_panes = rendered_panes(found);
        let published = self.remote.published.entry(session).or_default();
        let status_changed = published.status != status;
        let context_changed = published.context != context;
        let info_changed = published.info != info;
        let shown_name_changed = published.shown_name != shown_name;
        let name_changed = published.name != name;
        let pane_shown = rendered_panes
            .iter()
            .zip(published.rendered_panes)
            .any(|(now, before)| *now && !before);
        published.rendered_panes = rendered_panes;
        published.status.clone_from(&status);
        published.context.clone_from(&context);
        published.info.clone_from(&info);
        published.shown_name.clone_from(&shown_name);
        published.name.clone_from(&name);
        if status_changed {
            self.remote.hub.publish(&Body::Status(status), session);
        }
        if context_changed {
            self.remote.hub.publish(&Body::Context(context), session);
        }
        if info_changed {
            self.remote.hub.publish(&Body::Info(info), session);
        }
        if shown_name_changed {
            let shown = frames::PresentationName::shown(shown_name);
            self.remote.hub.publish_name(shown, false, session);
        }
        if name_changed {
            self.remote.hub.publish_name(name, true, session);
        }
        if let Some(layout) = layout {
            self.remote.hub.publish_layout(layout, session);
        }
        if let Some(mail) = self.presentation_mail(session) {
            self.remote.hub.publish_mail(&mail, session);
        }
        if let Some(companions) = self.presentation_companions(session) {
            self.remote.hub.publish_companions(&companions, session);
        }
        // after the layout, so the presenter lays the pane out before its page arrives
        if pane_shown {
            self.hand_on_parked_pages(session);
        }
    }
}
