//! Pages an origin handed to this machine, on the presenter (upstream's `AppStore+ReplicaPage.swift` and the app's
//! `ControlServer+RemotePage.swift`): a page the origin's placement rule sent here is shown in the mapped pane or the
//! session-wide slot under a page id of this machine's own, with `replica_of` naming the origin's.
//!
//! - A URL page loads directly, on this machine's browser store; one on the origin's loopback loads through a forward
//!   of this machine's own ([`super::page_tunnel`]), placed once the forward is up. A file page loads from
//!   `ngterm-page://<local id>/<origin path>` ([`crate::html::REPLICA_SCHEME`]): the frontend's scheme handler asks
//!   [`Core::replica_fetch`] for each file, and the page's bridge relays through [`Core::replica_bridge`], both over the
//!   page's channel ([`super::page_channel`]) to the origin, carried by a helper (`ssh … ngtermctl session overlay
//!   page-serve TOKEN`) the frontend's [`PageHelperLauncher`] starts. An image, Markdown, text or clicked HTML page
//!   (#891, #917) is a replica of its kind ([`crate::html::ReplicaContent`]) that the frontend builds from the bytes
//!   [`Core::replica_read`] fetches over its own channel, each read under its kind's cap; it is never bridged, and a
//!   session-wide picture the origin gave no size is fitted to this machine's screen. A text page runs the frontend's
//!   text page bridge as a local one does, its text read the same way and a log's end through
//!   [`Core::replica_log_tail`] (#978); one handed on again opens with the following, query and wrap it had.
//! - The origin's commands act on the page here (hide and show its slot only, reload, history, browser, resize), and
//!   what the page shows goes back as `page.state` with the last command's sequence number, once per commit at most,
//!   a text page's text state with it. The origin's text actions (follow, search, wrap, changes) run here as the local
//!   commands, one after another per page, each answered with a `page.result` and the page's text state.
//! - Every way a replica leaves its slot closes its channel, and the origin hears of it once. A close of the page
//!   (here, or the origin's own close echoed back) sends `page.closed`, which ends it there; a page the origin took
//!   back while it stays open there is echoed with that reason, and every report names the hand-over it is about
//!   (`offer`). A departure that leaves the page open (an extension beyond upstream, where each of them sends
//!   `page.closed` too) tells an origin whose hello answer lists [`PAGE_DETACHED_KIND`] less: the helper's end sends
//!   `page.detached`, so the origin parks the page while the stream lives on, and the stream's loss, the row leaving
//!   and the quit send nothing, as the stream's end parks it there. An older origin hears `page.closed`, with
//!   the `channel-lost` reason for the helper's end and plain for the row leaving (`page.rejected` for a loopback page
//!   whose forward is not up yet); on the stream's loss and the quit no link is left to carry it.
//!
//! The viewer's hello lists the page kinds only when this build can show a page (the web views are built in and can
//! run), where upstream's hello lists them always: an origin then keeps its own refusal instead of handing over a page
//! refused at once. Everything here is toolkit-neutral; the scheme handler is the frontend's. On Linux it is WPE
//! `WebKit`'s, answering each read whole (`ngterm_wpe::SchemeResponse::Bytes`), as `WebKit`'s `GLib` ports tell a scheme
//! handler nothing of a read stopped before its answer; a read for a load the page left is withdrawn here instead
//! ([`super::page_channel::ReplicaChannel::revision_moved`]). The macOS form is a `WKURLSchemeHandler` for
//! `ngterm-page` (upstream's `HtmlPageSchemeHandler`), the Windows form `WebView2`'s custom scheme registration with a
//! deferred `WebResourceRequested`; both belong to the web-view ports of those frontends.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Command, Response};

use uuid::Uuid;

use super::catalog::pool::SshConnectionPool;
use super::frames::{
    self, Body, PageShown, PresentationPage, PresentationPageAction, PresentationPageChange, PresentationPageCommand,
    PresentationPageResult, PresentationPageSource, PresentationPageState,
};
use super::hub::PAGE_DETACHED_KIND;
use super::page_channel::{
    ChannelEvent, ChannelFailure, ChannelLink, NOT_A_LOG, Permits, Pull, ReplicaChannel, RequestId,
};
use super::page_tunnel::{READY_LINE, TunnelPlan, forward_port};
use super::remote_text::{self, TextPageAction};
use crate::bounded_file::{FileStamp, TailRead};
use crate::commands::overlay_text::local_text_action;
use crate::dispatch::{Dispatched, Resume};
use crate::html::image_page::{self, ImagePixels};
use crate::html::{HtmlNavigation, HtmlOverlay, HtmlPageFlags, HtmlReloadTarget, HtmlSource, ReplicaContent, errors};
use crate::model::{HtmlPageSlot, OverlayPane};
use crate::pane_env::uuid_string;
use crate::{ControlError, Core};

#[cfg(test)]
#[path = "replica_page_tests.rs"]
mod tests;

/// Why a file page cannot be shown: the session names no host, or the token cannot travel (upstream's refusal).
pub const ORIGIN_UNREACHABLE: &str = "the origin cannot be reached for this page";
/// The page was placed and is gone already (upstream's refusal).
const NOT_SHOWN: &str = "page not shown";
/// A text action whose fields do not make one (upstream's refusal).
const INVALID_TEXT_ACTION: &str = "invalid text page action";
const NO_SESSION: &str = "no such session";
const INVALID_PAGE: &str = "invalid page id";
const INVALID_URL: &str = "invalid url";
const NO_HELPER: &str = "no page helper";
/// A loopback page whose row here left before its forward was up, told to an origin that predates `page.detached`.
const ROW_LEFT: &str = "the session's row on the presenting machine closed";
/// The MIME type of an answer that named none.
const OCTET_STREAM: &str = "application/octet-stream";
/// The most a log tail's answer carries: the tail window and the byte before it.
const MAX_LOG_TAIL: usize = crate::html::text_page::MAX_TAIL_BYTES + 1;

/// How a page another machine opened is shown here (upstream's `replicaSource`): a file page from its replica scheme,
/// an image, Markdown, text or document page as a replica of its kind built from its fetched bytes, a URL page
/// directly; `None` for an address that is no web URL and for a forwarded page, which the viewer's own forward
/// rewrites to a URL first.
pub(crate) fn replica_source(source: &PresentationPageSource) -> Option<HtmlSource> {
    let replica = |path: &str, content: ReplicaContent| HtmlSource::Replica {
        path: path.to_owned(),
        content,
    };
    match source {
        PresentationPageSource::File { path, .. } => Some(replica(path, ReplicaContent::Html)),
        PresentationPageSource::Url { address } => crate::html::web_url(address).map(HtmlSource::Url),
        PresentationPageSource::Forwarded { .. } => None,
        PresentationPageSource::Image { path, width, height } => Some(replica(
            path,
            ReplicaContent::Image {
                width: *width,
                height: *height,
            },
        )),
        PresentationPageSource::Markdown { path } => Some(replica(path, ReplicaContent::Markdown)),
        PresentationPageSource::Text { path, line } => Some(replica(path, ReplicaContent::Text { line: *line })),
        PresentationPageSource::Document { path } => Some(replica(path, ReplicaContent::Document)),
    }
}

/// The page flags `page` carries from its origin.
pub(crate) fn replica_flags(page: &PresentationPage) -> HtmlPageFlags {
    HtmlPageFlags {
        navigation: page.navigation,
        javascript: page.javascript,
        chromeless: page.chromeless,
        persistent: page.persistent,
        browse: page.browse,
    }
}

/// The origin's page id of handed-over `page`, and the overlay that shows it here under a new id; `None` for a page id
/// or an address that this machine cannot show.
pub(crate) fn handed_over_overlay(page: &PresentationPage) -> Option<(Uuid, HtmlOverlay)> {
    let origin = frames::parse_uuid(&page.page)?;
    let source = replica_source(&page.source)?;
    let overlay = HtmlOverlay {
        replica_of: Some(origin),
        ..HtmlOverlay::new(source, replica_flags(page))
    };
    Some((origin, overlay))
}

/// Refuses `page` when it is on the loopback of its origin `host`, which this machine cannot reach.
pub(crate) fn refuse_origin_loopback(host: &str, page: &PresentationPage) -> Result<(), String> {
    match &page.source {
        PresentationPageSource::Url { address } | PresentationPageSource::Forwarded { address }
            if crate::html::is_loopback(address) =>
        {
            Err(format!("a page on {host}'s loopback cannot be shown on this Mac"))
        }
        _ => Ok(()),
    }
}

/// Refuses persistent `page` when `web` has no usable saved store: the origin's browser profile says nothing about
/// this machine's.
pub(crate) fn refuse_unusable_store(web: &dyn crate::html::HtmlHost, page: &PresentationPage) -> Result<(), String> {
    if page.persistent
        && let Some(failure) = web.persistent_store_failure()
    {
        return Err(failure);
    }
    Ok(())
}

/// One launch of a page's helper, as its reports name it: a report from an earlier helper of the same page is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HelperKey {
    pub page: Uuid,
    pub launch: u64,
}

/// Starts the helper that carries a file page's channel (upstream's `RemotePageLauncher`). The frontend reports each
/// line it reads through [`Core::page_helper_line`], after taking one of `permits` (and stops reading once it gets
/// none), and its end through [`Core::page_helper_closed`], both under `key`.
pub trait PageHelperLauncher {
    /// Starts `argv`.
    ///
    /// # Errors
    ///
    /// Why the helper did not start, which closes the page.
    fn launch(&self, argv: &[String], key: HelperKey, permits: Arc<Permits>) -> Result<Box<dyn ChannelLink>, String>;
}

/// A file the origin served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageResource {
    pub mime_type: String,
    pub body: Vec<u8>,
}

/// Where a replica's file read is answered: called once, on the main loop.
pub type FetchAnswer = Box<dyn FnOnce(Result<PageResource, String>)>;
/// Where a content replica's bounded read is answered: the bytes, or the failure worded for the page.
pub type ContentAnswer = Box<dyn FnOnce(Result<Vec<u8>, String>)>;

/// How a content replica's bounded read words its failures as the local probe of its kind would (upstream's
/// `fetchReplica`'s `local`); an origin's refusal keeps the origin's own reason instead, with the path.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContentFailures {
    pub too_large: String,
    pub unreadable: String,
}

/// A bounded read: its cap and how its failures are worded.
struct Bounded {
    limit: usize,
    path: String,
    failures: ContentFailures,
}

/// Who a read in flight answers.
enum Reply {
    Whole(FetchAnswer),
    Bounded(Bounded, ContentAnswer),
}

impl Reply {
    /// Answers with what the read got: the whole body, or the failure, worded for a bounded read.
    fn answer(self, result: Result<PageResource, ChannelFailure>) {
        match self {
            Self::Whole(answer) => answer(result.map_err(|failure| failure.to_string())),
            Self::Bounded(bounded, answer) => answer(match result {
                Ok(resource) => Ok(resource.body),
                Err(ChannelFailure::Refused(reason)) => Err(format!("{reason}: {}", bounded.path)),
                Err(ChannelFailure::TooLarge) => Err(bounded.failures.too_large),
                Err(_) => Err(bounded.failures.unreadable),
            }),
        }
    }

    fn limit(&self) -> Option<usize> {
        match self {
            Self::Whole(_) => None,
            Self::Bounded(bounded, _) => Some(bounded.limit),
        }
    }
}
/// Where a replica's bridge request is answered: the result the page's promise resolves with, or its rejection.
pub type BridgeAnswer = Box<dyn FnOnce(Result<serde_json::Value, String>)>;
/// Where a log page's tail read is answered: its file's end, `None` while the file keeps the stamp it named, or why
/// the read failed.
pub type LogTailAnswer = Box<dyn FnOnce(Result<Option<TailRead>, ChannelFailure>)>;

/// A log tail read in flight: the head once it came, the bytes so far.
struct LogFetch {
    head: Option<(FileStamp, u64)>,
    unchanged: bool,
    body: Vec<u8>,
    answer: LogTailAnswer,
}

impl LogFetch {
    fn result(self, result: Result<(), ChannelFailure>) -> (LogTailAnswer, Result<Option<TailRead>, ChannelFailure>) {
        let Self {
            head,
            unchanged,
            body,
            answer,
        } = self;
        let read = result.and_then(|()| match head {
            _ if unchanged => Ok(None),
            Some((stamp, offset)) => Ok(Some(TailRead {
                data: body,
                offset,
                stamp,
            })),
            None => Err(ChannelFailure::Refused(NOT_A_LOG.to_owned())),
        });
        (answer, read)
    }
}

/// A read in flight.
struct Fetch {
    mime_type: Option<String>,
    body: Vec<u8>,
    reply: Reply,
}

/// A file page's channel and the calls waiting on it.
struct PageLink {
    key: HelperKey,
    channel: ReplicaChannel,
    /// The page load the channel's requests are made for.
    revision: u64,
    fetches: HashMap<RequestId, Fetch>,
    logs: HashMap<RequestId, LogFetch>,
    bridges: HashMap<RequestId, BridgeAnswer>,
}

/// The forward a loopback page loads through, and the helper holding it open.
struct Tunnel {
    key: HelperKey,
    link: Box<dyn ChannelLink>,
    permits: Arc<Permits>,
    plan: TunnelPlan,
}

impl Tunnel {
    fn stop(&self) {
        self.link.stop();
        self.permits.close();
    }
}

/// A loopback page waiting for its forward before it is placed, and the origin's commands for it meanwhile.
struct PendingTunnel {
    tunnel: Tunnel,
    page: PresentationPage,
    session: Uuid,
    host: String,
    commands: Vec<PresentationPageCommand>,
}

/// Why a replica leaves its slot when the page itself is not closed: the origin keeps the page then, for this
/// presenter or the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Departure {
    /// Its helper (the page channel's or its forward's) ended or did not start, while the stream may live on.
    Detached,
    /// Its row, its stream or this app went, which the origin learns from the stream's end.
    Gone,
    /// The origin took it back and still holds it.
    TakenBack,
}

/// A page shown here for an origin (upstream's `ReplicaPageRecord`).
struct ReplicaRecord {
    session: Uuid,
    origin: Uuid,
    /// The hand-over's number, which every report of the page's state or end echoes.
    offer: Option<i64>,
    link: Option<PageLink>,
    /// The last origin command applied.
    applied_seq: i64,
    /// The state the origin last got.
    reported: Option<PresentationPageState>,
    /// The origin's host when the page is a page companion's row here: the page ending there reads its outcome from
    /// that host before the row closes ([`super::companions`]).
    companion: Option<String>,
    /// The forward a loopback page loads through.
    tunnel: Option<Tunnel>,
    /// The remote window's ssh channel a page row's channel rides, held while the page is shown.
    lease: Option<(SshConnectionPool, String)>,
    /// Why the page is leaving its slot, set before it goes when that is no close of the page; the first reason holds.
    departure: Option<Departure>,
    /// The origin's text actions waiting for the one that runs, each run after the one before it.
    text_actions: VecDeque<PresentationPageCommand>,
    /// Whether an origin text action runs on the page now.
    text_running: bool,
}

/// The pages shown here for origins, by local page id, and how their helpers start.
#[derive(Default)]
pub(crate) struct ReplicaPages {
    records: HashMap<Uuid, ReplicaRecord>,
    /// Loopback pages whose forward is not up yet, by the forward's own id.
    pending: HashMap<Uuid, PendingTunnel>,
    launcher: Option<Rc<dyn PageHelperLauncher>>,
    launches: u64,
    /// The steps of origin text actions that wait on the page's renderer, for the frontend's main loop.
    text_steps: Vec<(Duration, Resume)>,
    /// Makes the first part of the next origin text action panic, for the tests of its answer.
    #[cfg(test)]
    pub(crate) panic_next_text_action: bool,
}

impl ReplicaPages {
    /// The ports this machine's page forwards listen on, pending ones included: their ssh may not have bound yet.
    pub(super) fn forward_ports(&self) -> Vec<u16> {
        let pending = self.pending.values().map(|pending| &pending.tunnel);
        let live = self.records.values().filter_map(|record| record.tunnel.as_ref());
        pending.chain(live).map(|tunnel| tunnel.plan.local_port).collect()
    }
}

/// A helper started for no page's channel (a forward): its key, its link and the permits its lines take.
pub(super) struct StartedHelper {
    pub(super) key: HelperKey,
    pub(super) link: Box<dyn ChannelLink>,
    pub(super) permits: Arc<Permits>,
}

impl ReplicaPages {
    /// Starts a helper that is no page's channel (a forward), under a key of its own.
    pub(super) fn launch_helper(&mut self, argv: &[String]) -> Result<StartedHelper, String> {
        let launcher = self.launcher.clone().ok_or(NO_HELPER)?;
        self.launches += 1;
        let key = HelperKey {
            page: Uuid::new_v4(),
            launch: self.launches,
        };
        let permits = ReplicaChannel::permits();
        let link = launcher.launch(argv, key, Arc::clone(&permits))?;
        Ok(StartedHelper { key, link, permits })
    }
}

impl fmt::Debug for ReplicaPages {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplicaPages")
            .field("records", &self.records.keys().collect::<Vec<_>>())
            .field("pending", &self.pending.keys().collect::<Vec<_>>())
            .field("launcher", &self.launcher.is_some())
            .finish_non_exhaustive()
    }
}

/// What a channel's events leave to do once the record is let go: the answers to call, the reads past their cap to
/// withdraw, and whether the page closes.
#[derive(Default)]
struct Settled {
    fetches: Vec<(Reply, Result<PageResource, ChannelFailure>)>,
    logs: Vec<(LogTailAnswer, Result<Option<TailRead>, ChannelFailure>)>,
    bridges: Vec<(BridgeAnswer, Result<serde_json::Value, String>)>,
    overgrown: Vec<RequestId>,
    closed: bool,
}

impl Settled {
    fn run(self) {
        for (reply, result) in self.fetches {
            reply.answer(result);
        }
        for (answer, result) in self.logs {
            answer(result);
        }
        for (answer, result) in self.bridges {
            answer(result);
        }
    }
}

impl PageLink {
    /// Applies `events` to the calls waiting here.
    fn settle(&mut self, events: Vec<ChannelEvent>, settled: &mut Settled) {
        for event in events {
            match event {
                ChannelEvent::Head { id, mime_type } => {
                    if let Some(fetch) = self.fetches.get_mut(&id) {
                        fetch.mime_type = Some(mime_type);
                    }
                }
                ChannelEvent::LogHead { id, stamp, offset } => {
                    if let Some(log) = self.logs.get_mut(&id) {
                        log.head = Some((stamp, offset));
                    }
                }
                ChannelEvent::LogUnchanged { id } => {
                    if let Some(log) = self.logs.get_mut(&id) {
                        log.unchanged = true;
                    }
                }
                ChannelEvent::Data { id } => self.drain(id, settled),
                ChannelEvent::Finished { id, result } => self.finish(id, result, settled),
                ChannelEvent::Reply { id, result } => {
                    if let Some(answer) = self.bridges.remove(&id) {
                        let result = result
                            .map_err(|error| error.to_string())
                            .and_then(|raw| crate::html::bridge::shape_raw_reply(&raw));
                        settled.bridges.push((answer, result));
                    }
                }
                ChannelEvent::Closed { .. } => settled.closed = true,
            }
        }
    }

    /// Takes every chunk of read `id` that waits: the page consumes them at once into the answer it builds. A bounded
    /// read stops once its bytes pass the cap: it fails as too large, and the read is withdrawn on the origin.
    fn drain(&mut self, id: RequestId, settled: &mut Settled) {
        loop {
            match self.channel.pull(id) {
                Pull::Chunk(chunk) => {
                    if self.overgrown_log(id, chunk.as_slice()) {
                        self.finish(id, Err(ChannelFailure::TooLarge), settled);
                        settled.overgrown.push(id);
                        return;
                    }
                    let Some(fetch) = self.fetches.get_mut(&id) else {
                        continue;
                    };
                    fetch.body.extend(chunk);
                    if fetch.reply.limit().is_some_and(|limit| fetch.body.len() > limit) {
                        self.finish(id, Err(ChannelFailure::TooLarge), settled);
                        settled.overgrown.push(id);
                        return;
                    }
                }
                Pull::Done(result) => {
                    self.finish(id, result, settled);
                    return;
                }
                Pull::Wait => return,
            }
        }
    }

    /// Takes `chunk` into log tail `id`'s bytes, when `id` is a log tail: whether they now pass what an answer carries.
    fn overgrown_log(&mut self, id: RequestId, chunk: &[u8]) -> bool {
        let Some(log) = self.logs.get_mut(&id) else {
            return false;
        };
        log.body.extend_from_slice(chunk);
        log.body.len() > MAX_LOG_TAIL
    }

    fn finish(&mut self, id: RequestId, result: Result<(), ChannelFailure>, settled: &mut Settled) {
        if let Some(log) = self.logs.remove(&id) {
            settled.logs.push(log.result(result));
            return;
        }
        let Some(fetch) = self.fetches.remove(&id) else {
            return;
        };
        let result = result.map(|()| PageResource {
            mime_type: fetch.mime_type.unwrap_or_else(|| OCTET_STREAM.to_owned()),
            body: fetch.body,
        });
        settled.fetches.push((fetch.reply, result));
    }
}

impl Core {
    /// Installs how a file page's helper starts (the app's child process; tests a fake).
    pub fn set_page_helper_launcher(&mut self, launcher: Rc<dyn PageHelperLauncher>) {
        self.remote.viewer.pages.launcher = Some(launcher);
    }

    /// Whether this machine shows handed-over pages: its web views are built in and can run. The viewer's hello lists
    /// the page kinds only then.
    pub(crate) fn shows_replica_pages(&self) -> bool {
        self.html_host()
            .is_some_and(|host| host.web_views_unavailable().is_none())
    }

    /// Shows `page`, which session `session`'s origin handed over (upstream's `showReplicaPage`): a file page needs the
    /// session's host to start its helper, a persistent URL page the saved store.
    ///
    /// # Errors
    ///
    /// The reason the origin hears in `page.rejected`.
    pub(crate) fn show_replica_page(&mut self, page: &PresentationPage, session: Uuid) -> Result<(), String> {
        let Some(host) = self.html_host().filter(|host| host.web_views_unavailable().is_none()) else {
            return Err(super::client::PAGES_UNSUPPORTED.to_owned());
        };
        let found = self.presented_session(session).ok_or(NO_SESSION)?;
        let argv = match &page.source {
            PresentationPageSource::Url { address } => {
                // a forwarded page loads in a store of its own, so the persistent store is never asked for
                if crate::html::is_loopback(address) {
                    let origin_host = found.remote_host().ok_or(ORIGIN_UNREACHABLE)?.to_owned();
                    return self.start_tunnel(page, session, origin_host, address);
                }
                if page.persistent
                    && let Some(failure) = host.persistent_store_failure()
                {
                    return Err(failure);
                }
                None
            }
            PresentationPageSource::Forwarded { address } => {
                if !crate::html::is_loopback(address) {
                    return Err(INVALID_URL.to_owned());
                }
                let origin_host = found.remote_host().ok_or(ORIGIN_UNREACHABLE)?.to_owned();
                return self.start_tunnel(page, session, origin_host, address);
            }
            // every other page fetches its files over a channel of its own
            _ => Some(
                found
                    .remote_host()
                    .and_then(|host| {
                        let peer = self.remote_row_peer(session, host);
                        super::ssh::page_serve_command(host, peer, &page.token).ok()
                    })
                    .ok_or(ORIGIN_UNREACHABLE)?,
            ),
        };
        let sized = self.size_replica_picture(page, session);
        let local = self.place_replica_page(sized.as_ref().unwrap_or(page), session)?;
        if let Some(argv) = argv {
            self.start_page_helper(local, &argv);
        }
        Ok(())
    }

    /// `page` sized for this machine's screen when it is a session-wide picture the origin gave no size (upstream's
    /// `showReplicaPage`): a floating panel at the base percent, its points fitted to the picture's pixels at the
    /// density of the screen the session's window is on and to its detail area, as the origin sizes its own pictures.
    /// `None` leaves `page` as it came.
    fn size_replica_picture(&self, page: &PresentationPage, session: Uuid) -> Option<PresentationPage> {
        let PresentationPageSource::Image { width, height, .. } = page.source else {
            return None;
        };
        if page.pane.is_some() || page.size_percent.is_some() || !page.points().is_empty() {
            return None;
        }
        let host = self.html_host()?;
        let window = self.library().window_id_for_session(session);
        let scale = window.map_or(1.0, |window| host.display_scale(window));
        let bounds = self
            .presented_session(session)
            .and_then(|found| found.hud_frames.detail);
        let natural = ImagePixels { width, height }.natural(scale);
        let points = image_page::points(natural, host.page_zoom(), bounds);
        Some(PresentationPage {
            size_percent: Some(image_page::BASE_PERCENT),
            width: points.width,
            height: points.height,
            ..page.clone()
        })
    }

    /// Places `page` and follows it; its local id.
    fn place_replica_page(&mut self, page: &PresentationPage, session: Uuid) -> Result<Uuid, String> {
        let local = self.present_replica_page(page, session)?;
        let origin = self
            .replica_page_slot(local)
            .and_then(|(_, overlay)| overlay.replica_of)
            .ok_or(NOT_SHOWN)?;
        self.follow_replica(local, session, origin, None);
        if let Some(record) = self.remote.viewer.pages.records.get_mut(&local) {
            record.offer = page.offer;
        }
        Ok(local)
    }

    /// Follows page `local`, which session `session` shows for page `origin`; `companion` is the origin's host for a
    /// page companion's own page.
    fn follow_replica(&mut self, local: Uuid, session: Uuid, origin: Uuid, companion: Option<String>) {
        self.track_page(local);
        self.remote.viewer.pages.records.insert(
            local,
            ReplicaRecord {
                session,
                origin,
                offer: None,
                link: None,
                applied_seq: 0,
                reported: None,
                companion,
                tunnel: None,
                lease: None,
                departure: None,
                text_actions: VecDeque::new(),
                text_running: false,
            },
        );
        // the state the page starts in is what the origin assumed: only a change is reported
        let initial = self.replica_page_state(local, 0);
        if let Some(record) = self.remote.viewer.pages.records.get_mut(&local) {
            record.reported = initial;
        }
    }

    /// Follows page `local`, the row `row` shows for `host`'s page companion page `origin`, and starts its channel
    /// (upstream's `attachRemotePage` record): the channel runs for a URL page too, as its end there ends the row.
    pub(crate) fn follow_companion_replica(
        &mut self,
        local: Uuid,
        row: Uuid,
        origin: Uuid,
        host: &str,
        serve: &[String],
    ) {
        self.follow_replica(local, row, origin, Some(host.to_owned()));
        self.start_page_helper(local, serve);
    }

    /// Follows page `local`, the view remote window row `row` shows of its server's page `origin`, and starts its
    /// channel, which holds its lease of the window's ssh connections while the page is shown (upstream's
    /// `showCatalogPage` record).
    pub(crate) fn follow_catalog_replica(
        &mut self,
        local: Uuid,
        row: Uuid,
        origin: Uuid,
        serve: super::catalog::page::ServeCommand,
    ) {
        self.follow_replica(local, row, origin, None);
        if let Some(record) = self.remote.viewer.pages.records.get_mut(&local) {
            record.lease = serve.lease;
        }
        self.start_page_helper(local, &serve.argv);
    }

    /// Places `page` in the mapped pane or the session-wide slot under a new id (upstream's `presentReplicaPage`): no
    /// outcome is registered, since the origin's ledger alone takes the page's answer. The page's local id.
    fn present_replica_page(&mut self, request: &PresentationPage, session: Uuid) -> Result<Uuid, String> {
        let origin = frames::parse_uuid(&request.page).ok_or(INVALID_PAGE)?;
        let source = replica_source(&request.source).ok_or(INVALID_URL)?;
        if let Some(pane) = &request.pane {
            self.ensure_replica_page_pane(session, pane)?;
        }
        let store = self.library_mut().store_for_session_mut(session).ok_or(NO_SESSION)?;
        let found = store
            .session(session)
            .filter(|found| found.remote_presentation().is_some())
            .ok_or(NO_SESSION)?;
        let pane = match &request.pane {
            None => None,
            Some(remote) => Some(
                found
                    .local_pane(Some(remote))
                    .filter(|role| found.renders_overlay_pane(*role))
                    .ok_or(crate::commands::hud::PANE_NOT_VISIBLE)?,
            ),
        };
        let flags = replica_flags(request);
        let text_log = request.text_log.filter(|_| remote_text::is_text(&source));
        // the origin's grant keeps a Markdown page's navigation; without one it has none
        let mut overlay = HtmlOverlay::linked(source, flags, request.markdown_links.clone()).with_text_log(text_log);
        overlay.replica_of = Some(origin);
        remote_text::seed(&mut overlay, request.text_seed.as_ref());
        let local = overlay.id;
        store
            .open_html_overlay_sized(
                session,
                pane,
                overlay,
                crate::model::OverlaySize {
                    percent: request.size_percent,
                    points: request.points(),
                },
                request.background_color.clone(),
            )
            .map_err(|failure| crate::commands::overlay_page::open_failure(failure, pane))?;
        if request.follow {
            store.select_session(Some(session));
            tracing::info!(%session, page = %origin, "origin follow: selected the row of a replica page");
        }
        Ok(local)
    }

    /// Starts the forward loopback page `page` loads through; the page is placed once the forward is up
    /// ([`Core::tunnel_ready`]).
    fn start_tunnel(
        &mut self,
        page: &PresentationPage,
        session: Uuid,
        host: String,
        address: &str,
    ) -> Result<(), String> {
        let target = url::Url::parse(address)
            .ok()
            .and_then(|url| url.port_or_known_default())
            .ok_or(INVALID_URL)?;
        let held = self.held_forward_ports();
        let port = forward_port(target, held).map_err(|error| format!("no port for the page's forward: {error}"))?;
        let plan = TunnelPlan::new(address, port).ok_or(INVALID_URL)?;
        let argv = super::ssh::tunnel_command(&host, &plan).map_err(|_| ORIGIN_UNREACHABLE.to_owned())?;
        let StartedHelper { key, link, permits } = self.remote.viewer.pages.launch_helper(&argv)?;
        let tunnel = Tunnel {
            key,
            link,
            permits,
            plan,
        };
        self.remote.viewer.pages.pending.insert(
            key.page,
            PendingTunnel {
                tunnel,
                page: page.clone(),
                session,
                host,
                commands: Vec::new(),
            },
        );
        Ok(())
    }

    /// A line from a forward's helper: the ready line places its page. Whether `key` names a forward.
    fn tunnel_line(&mut self, key: HelperKey, line: &[u8]) -> bool {
        let pages = &mut self.remote.viewer.pages;
        let permits = match pages.pending.get(&key.page) {
            Some(pending) if pending.tunnel.key == key => Arc::clone(&pending.tunnel.permits),
            _ => match pages
                .records
                .values()
                .filter_map(|record| record.tunnel.as_ref())
                .find(|tunnel| tunnel.key == key)
            {
                Some(tunnel) => Arc::clone(&tunnel.permits),
                None => return false,
            },
        };
        permits.give();
        if line.trim_ascii() == READY_LINE.as_bytes()
            && let Some(pending) = self.remote.viewer.pages.pending.remove(&key.page)
        {
            self.tunnel_ready(pending);
        }
        true
    }

    /// The forward is up: the page is placed at its forwarded address, in a store of its own (the saved store keys
    /// cookies by host alone, and every forwarded page's host is 127.0.0.1), and the origin's commands that arrived
    /// meanwhile apply in order; or the page is refused to the origin.
    fn tunnel_ready(&mut self, pending: PendingTunnel) {
        let PendingTunnel {
            tunnel,
            page,
            session,
            commands,
            ..
        } = pending;
        let forwarded = PresentationPage {
            source: PresentationPageSource::Url {
                address: tunnel.plan.local_url.as_str().to_owned(),
            },
            persistent: false,
            ..page.clone()
        };
        match self.place_replica_page(&forwarded, session) {
            Ok(local) => {
                if let Some(record) = self.remote.viewer.pages.records.get_mut(&local) {
                    record.tunnel = Some(tunnel);
                }
                for command in &commands {
                    self.apply_replica_page_command(command, session);
                }
            }
            Err(reason) => {
                tunnel.stop();
                self.reject_page(session, page, reason);
            }
        }
    }

    /// A forward's helper ended: a page waiting for it is let go (detached from an origin that speaks `page.detached`,
    /// refused to an older one), a page loading through it closes. Whether `key` names a forward.
    fn tunnel_closed(&mut self, key: HelperKey, reason: &str) -> bool {
        let pages = &mut self.remote.viewer.pages;
        if pages
            .pending
            .get(&key.page)
            .is_some_and(|pending| pending.tunnel.key == key)
        {
            if let Some(pending) = pages.pending.remove(&key.page) {
                pending.tunnel.stop();
                if self.origin_speaks(pending.session, PAGE_DETACHED_KIND) {
                    let change = PresentationPageChange {
                        offer: pending.page.offer,
                        ..PresentationPageChange::page(pending.page.page)
                    };
                    self.answer_origin(pending.session, Body::PageDetached(change));
                } else {
                    let reason = format!("the forward to {} ended: {reason}", pending.host);
                    self.reject_page(pending.session, pending.page, reason);
                }
            }
            return true;
        }
        let local = pages
            .records
            .iter()
            .find(|(_, record)| record.tunnel.as_ref().is_some_and(|tunnel| tunnel.key == key))
            .map(|(local, _)| *local);
        let Some(local) = local else {
            return false;
        };
        tracing::info!(%reason, "a page's forward ended; closing the page");
        self.depart_replica(local, Departure::Detached);
        self.library_mut().close_html_overlay(local);
        true
    }

    fn reject_page(&mut self, session: Uuid, page: PresentationPage, reason: String) {
        self.answer_origin(
            session,
            Body::PageRejected(PresentationPageChange {
                page: page.page,
                reason: Some(reason),
                offer: page.offer,
            }),
        );
    }

    /// Drops the forwards waiting for `session`'s pages, or for its page `origin` alone. With `refusal`, the origin
    /// hears each page refused for it, as it would a page placed here and then closed; without, the origin closed them.
    /// Whether any was dropped.
    fn cancel_pending_tunnels(&mut self, session: Option<Uuid>, origin: Option<&str>, refusal: Option<&str>) -> bool {
        let pages = &mut self.remote.viewer.pages;
        let cancelled: Vec<Uuid> = pages
            .pending
            .iter()
            .filter(|(_, pending)| session.is_none_or(|session| pending.session == session))
            .filter(|(_, pending)| origin.is_none_or(|origin| pending.page.page == origin))
            .map(|(id, _)| *id)
            .collect();
        let stopped: Vec<PendingTunnel> = cancelled
            .into_iter()
            .filter_map(|id| pages.pending.remove(&id))
            .collect();
        let any = !stopped.is_empty();
        for pending in stopped {
            pending.tunnel.stop();
            if let Some(refusal) = refusal {
                self.reject_page(pending.session, pending.page, refusal.to_owned());
            }
        }
        any
    }

    /// Whether page `local` still has its channel: a helper that did not start closed it before the reply.
    pub(crate) fn page_channel_open(&self, local: Uuid) -> bool {
        self.remote
            .viewer
            .pages
            .records
            .get(&local)
            .is_some_and(|record| record.link.is_some())
    }

    /// Starts the helper of file page `local`; one that cannot start closes the page at once.
    fn start_page_helper(&mut self, local: Uuid, argv: &[String]) {
        let pages = &mut self.remote.viewer.pages;
        pages.launches += 1;
        let key = HelperKey {
            page: local,
            launch: pages.launches,
        };
        let permits = ReplicaChannel::permits();
        let launched = match pages.launcher.clone() {
            Some(launcher) => launcher.launch(argv, key, Arc::clone(&permits)),
            None => Err(NO_HELPER.to_owned()),
        };
        match launched {
            Ok(link) => {
                let revision = self
                    .replica_page_slot(local)
                    .map_or(0, |(_, page)| page.reload_revision);
                if let Some(record) = self.remote.viewer.pages.records.get_mut(&local) {
                    record.link = Some(PageLink {
                        key,
                        channel: ReplicaChannel::new(link, permits),
                        revision,
                        fetches: HashMap::new(),
                        logs: HashMap::new(),
                        bridges: HashMap::new(),
                    });
                }
            }
            Err(reason) => {
                tracing::warn!(%reason, "a page's helper did not start; closing the page");
                self.depart_replica(local, Departure::Detached);
                if !self.catalog_page_channel_ended(local) {
                    self.library_mut().close_html_overlay(local);
                }
            }
        }
    }

    /// Where page `local` sits and the page, in a visible session of an open window.
    fn replica_page_slot(&self, local: Uuid) -> Option<(HtmlPageSlot, &HtmlOverlay)> {
        let slot = self.library().html_overlay_slot(local)?;
        let session = self.library().store(slot.window)?.session(slot.session)?;
        let page = match slot.pane {
            Some(pane) => session.pane_overlay(pane)?.html.as_ref()?,
            None => session.overlay.page()?,
        };
        Some((slot, page))
    }

    /// The local id of the page session `session` shows for origin page `origin` (upstream's `replicaPage`).
    fn replica_local(&self, origin: &str, session: Uuid) -> Option<(Option<OverlayPane>, Uuid)> {
        let origin = frames::parse_uuid(origin)?;
        self.presented_session(session)?
            .html_overlays()
            .into_iter()
            .find(|(_, page)| page.replica_of == Some(origin))
            .map(|(pane, page)| (pane, page.id))
    }

    /// Takes down the page `close` names, once its origin closed it or took it back (upstream's `closeOriginPage`); the
    /// origin still hears `page.closed`, its close echoed back with the reason of a page it took back.
    pub(crate) fn close_replica_page(&mut self, close: &PresentationPageChange, session: Uuid) {
        let origin = close.page.as_str();
        let taken_back = close.reason.as_deref() == Some(PresentationPageChange::CHANNEL_LOST);
        let waiting = self.remote.viewer.pages.pending.values();
        let offer = waiting
            .filter(|pending| pending.session == session && pending.page.page == origin)
            .find_map(|pending| pending.page.offer);
        let waited = self.cancel_pending_tunnels(Some(session), Some(origin), None);
        let Some((pane, local)) = self.replica_local(origin, session) else {
            if waited {
                let reason = taken_back.then(|| PresentationPageChange::CHANNEL_LOST.to_owned());
                let page = origin.to_owned();
                self.answer_origin(
                    session,
                    Body::PageClosed(PresentationPageChange { page, reason, offer }),
                );
            }
            return;
        };
        if taken_back {
            self.depart_replica(local, Departure::TakenBack);
        }
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            match pane {
                Some(pane) => store.close_pane_overlay(session, pane),
                None => store.close_overlay(session),
            };
        }
    }

    /// Takes down every page `session` shows for its origin (upstream's `closeReplicaPages`), as its stream or its row
    /// goes: none of them is closed, so an origin that speaks `page.detached` keeps them for the next presenter, a
    /// loopback page still waiting for its forward included (an older origin hears that one refused). A session an
    /// undoable close holds included.
    pub(crate) fn close_replica_pages(&mut self, session: Uuid) {
        let refusal = (!self.origin_speaks(session, PAGE_DETACHED_KIND)).then_some(ROW_LEFT);
        self.cancel_pending_tunnels(Some(session), None, refusal);
        let Some(found) = self.library_mut().held_session_mut(session) else {
            return;
        };
        // a page companion's own page is the row: its close released it, and closing it again closes the row again
        let row = found.content() == crate::model::SessionContent::Page;
        let pages: Vec<(Option<OverlayPane>, Uuid)> = found
            .html_overlays()
            .into_iter()
            .filter(|(pane, page)| page.replica_of.is_some() && !(row && pane.is_none()))
            .map(|(pane, page)| (pane, page.id))
            .collect();
        if pages.is_empty() {
            return;
        }
        for (_, local) in &pages {
            self.depart_replica(*local, Departure::Gone);
        }
        let Some(found) = self.library_mut().held_session_mut(session) else {
            return;
        };
        for (pane, _) in pages {
            match pane {
                Some(pane) => {
                    found.pane_overlays.slot_mut(pane).close();
                }
                None => {
                    found.overlay.close();
                }
            }
        }
        self.library_mut().schedule_tree_changed_for(session);
    }

    /// Runs one origin request on the page shown for it (upstream's `applyReplicaPageCommand`): a refusal is logged,
    /// and the next state report carries the request's sequence number.
    pub(crate) fn apply_replica_page_command(&mut self, command: &PresentationPageCommand, session: Uuid) {
        let Some((pane, local)) = self.replica_local(&command.page, session) else {
            if command.action.answers_with_result() {
                return self.refuse_text_action(command, session, NOT_SHOWN);
            }
            // a loopback page still waiting for its forward takes the command once it is placed
            if let Some(pending) = self
                .remote
                .viewer
                .pages
                .pending
                .values_mut()
                .find(|pending| pending.session == session && pending.page.page == command.page)
            {
                pending.commands.push(command.clone());
            }
            return;
        };
        if command.action.answers_with_result() {
            return self.queue_text_action(command, session, local);
        }
        let refusal = match command.action {
            PresentationPageAction::Hide | PresentationPageAction::Show => {
                self.set_replica_page_hidden(local, command.action == PresentationPageAction::Hide);
                None
            }
            PresentationPageAction::ReloadOriginal | PresentationPageAction::ReloadCurrent => {
                let target = if command.action == PresentationPageAction::ReloadCurrent {
                    HtmlReloadTarget::Current
                } else {
                    HtmlReloadTarget::Original
                };
                (!self.library_mut().reload_html_overlay_by_id(local, target)).then(|| errors::NOT_REALIZED.to_owned())
            }
            PresentationPageAction::Back => self.navigate_replica(local, HtmlNavigation::Back).err(),
            PresentationPageAction::Forward => self.navigate_replica(local, HtmlNavigation::Forward).err(),
            PresentationPageAction::Browser => self.navigate_replica(local, HtmlNavigation::Browser).err(),
            PresentationPageAction::Resize => {
                // a pane page is always full-pane; a merging resize keeps the axis it does not name, the one this
                // machine fitted a picture to (upstream's `resizeReplicaPage`)
                if pane.is_none()
                    && let Some(store) = self.library_mut().store_for_session_mut(session)
                {
                    let points = match (command.merge, store.session(session)) {
                        (Some(true), Some(found)) => found.overlay.points.merging(command.points()),
                        _ => command.points(),
                    };
                    store.resize_overlay_with_points(session, command.size_percent, points);
                }
                None
            }
            PresentationPageAction::Follow
            | PresentationPageAction::Search
            | PresentationPageAction::Wrap
            | PresentationPageAction::Expand
            | PresentationPageAction::Changes
            | PresentationPageAction::Files => return,
        };
        if let Some(refusal) = refusal {
            tracing::info!(action = ?command.action, %refusal, "an origin request was not applied");
        }
        if let Some(record) = self.remote.viewer.pages.records.get_mut(&local) {
            record.applied_seq = record.applied_seq.max(command.seq);
        }
    }

    /// Queues an origin text action on page `local` after the ones before it (upstream's `queueTextAction`); each
    /// answers with the page's text state once it ran.
    fn queue_text_action(&mut self, command: &PresentationPageCommand, session: Uuid, local: Uuid) {
        if TextPageAction::of(command).is_none() {
            return self.refuse_text_action(command, session, INVALID_TEXT_ACTION);
        }
        let Some(record) = self.remote.viewer.pages.records.get_mut(&local) else {
            return self.refuse_text_action(command, session, NOT_SHOWN);
        };
        record.text_actions.push_back(command.clone());
        if !record.text_running {
            self.run_text_actions(local);
        }
    }

    /// Runs page `local`'s queued text actions until one waits on the page's renderer, whose last step runs the rest.
    /// An action whose page was closed or replaced meanwhile is refused, never run on its successor.
    fn run_text_actions(&mut self, local: Uuid) {
        loop {
            let Some(record) = self.remote.viewer.pages.records.get_mut(&local) else {
                return;
            };
            let Some(command) = record.text_actions.pop_front() else {
                record.text_running = false;
                return;
            };
            record.text_running = true;
            let session = record.session;
            let shown = self
                .replica_local(&command.page, session)
                .filter(|(_, shown)| *shown == local);
            let (Some((pane, _)), Some(action)) = (shown, TextPageAction::of(&command)) else {
                self.refuse_text_action(&command, session, NOT_SHOWN);
                continue;
            };
            let cmd = text_action_command(&action);
            let first = || {
                #[cfg(test)]
                if std::mem::take(&mut self.remote.viewer.pages.panic_next_text_action) {
                    panic::resume_unwind(Box::new(()));
                }
                local_text_action(self, session, pane, action)
            };
            match guarded(cmd, first) {
                Dispatched::Done(response) => self.answer_text_action(local, session, &command, &response),
                Dispatched::Pending { after, resume } => {
                    let step = text_step(local, session, command, cmd, after, resume);
                    self.remote.viewer.pages.text_steps.push(step);
                    return;
                }
            }
        }
    }

    /// Answers `command` with what running it here answered and the page's text state after it.
    fn answer_text_action(&self, local: Uuid, session: Uuid, command: &PresentationPageCommand, response: &Response) {
        let outcome = if response.ok {
            Ok(response
                .result
                .as_ref()
                .and_then(|result| result.get("text"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned))
        } else {
            Err(response.error.clone().unwrap_or_default())
        };
        let state = self
            .replica_page_slot(local)
            .and_then(|(_, page)| remote_text::text_state(page));
        let record = self.remote.viewer.pages.records.get(&local);
        let result = PresentationPageResult {
            offer: record.and_then(|record| record.offer),
            ..PresentationPageResult::new(command, outcome, state)
        };
        self.answer_origin(session, Body::PageResult(result));
    }

    /// The steps of origin text actions waiting on a page's renderer, each for the main loop after its delay.
    pub fn take_replica_text_steps(&mut self) -> Vec<(Duration, Resume)> {
        std::mem::take(&mut self.remote.viewer.pages.text_steps)
    }

    /// Answers a text action with a failed `page.result` by its sequence, leaving `appliedSeq` alone (upstream's
    /// `answerTextAction`).
    fn refuse_text_action(&self, command: &PresentationPageCommand, session: Uuid, error: &str) {
        tracing::info!(action = ?command.action, error, "an origin text action was not applied");
        let result = PresentationPageResult::new(command, Err(error.to_owned()), None);
        self.answer_origin(session, Body::PageResult(result));
    }

    /// Hides or shows only the slot holding page `local`, never its neighbours (upstream's `setReplicaPageHidden`).
    fn set_replica_page_hidden(&mut self, local: Uuid, hidden: bool) {
        let Some(slot) = self.library().html_overlay_slot(local) else {
            return;
        };
        let Some(store) = self.library_mut().store_mut(slot.window) else {
            return;
        };
        let Some(found) = store.session_mut(slot.session) else {
            return;
        };
        if found.overlay_hidden(slot.pane) == hidden {
            return;
        }
        found.set_overlay_hidden(hidden, slot.pane);
        store.schedule_tree_changed();
    }

    /// A history step or hand-off on replica `local`: a file page's file is on the origin, so neither the browser nor
    /// the file manager reaches it from here (upstream's `navigate` on a `.replica` source).
    fn navigate_replica(&self, local: Uuid, navigation: HtmlNavigation) -> Result<(), String> {
        if let Some(refusal) = self
            .replica_page_slot(local)
            .and_then(|(_, page)| replica_navigation_refusal(page, navigation))
        {
            return Err(refusal.to_owned());
        }
        let host = self.html_host().ok_or_else(|| errors::NOT_REALIZED.to_owned())?;
        host.navigate(local, navigation)
    }

    /// What page `local` shows now, as its origin reads it back (upstream's `replicaPageState`); `None` once it left
    /// its slot or for a page of this machine's own.
    fn replica_page_state(&self, local: Uuid, applied_seq: i64) -> Option<PresentationPageState> {
        let (slot, page) = self.replica_page_slot(local)?;
        let origin = page.replica_of?;
        let hidden = self
            .library()
            .store(slot.window)?
            .session(slot.session)?
            .overlay_hidden(slot.pane);
        let current = page.current.as_ref();
        let tunnel = self
            .remote
            .viewer
            .pages
            .records
            .get(&local)
            .and_then(|record| record.tunnel.as_ref());
        let shown = PageShown {
            title: current.and_then(|current| current.title.clone()),
            address: current.map(|current| match tunnel {
                Some(tunnel) => tunnel.plan.origin_address(&current.page),
                None => current.page.clone(),
            }),
            load: page.load_state,
            error: page.load_error.clone(),
            can_go_back: current.is_some_and(|current| current.can_go_back),
            can_go_forward: current.is_some_and(|current| current.can_go_forward),
        };
        Some(PresentationPageState {
            text: remote_text::text_state(page),
            ..PresentationPageState::new(uuid_string(origin), shown, hidden, applied_seq)
        })
    }

    /// Records why replica `local` is about to leave its slot, unless a reason is recorded already.
    fn depart_replica(&mut self, local: Uuid, departure: Departure) {
        if let Some(record) = self.remote.viewer.pages.records.get_mut(&local) {
            record.departure.get_or_insert(departure);
        }
    }

    /// Page `local` left every slot (upstream's `replicaPageReleased`): its origin hears of it once and its channel
    /// closes, failing what still waits on it. Runs from the commit's page sweep, whatever emptied the slot; a page
    /// whose row is no longer in a window's tree (closed, or held by an undoable close) left with its row, which the
    /// sweep sees before the row's own release ([`Core::close_replica_pages`]) runs.
    pub(crate) fn replica_page_released(&mut self, local: Uuid) {
        let Some(mut record) = self.remote.viewer.pages.records.remove(&local) else {
            return;
        };
        let row_shown = self
            .library()
            .store_for_session(record.session)
            .is_some_and(|store| store.session(record.session).is_some());
        if !row_shown {
            record.departure.get_or_insert(Departure::Gone);
        }
        if let Some(notice) = self.replica_release_notice(&record) {
            self.answer_origin(record.session, notice);
        }
        for command in std::mem::take(&mut record.text_actions) {
            self.refuse_text_action(&command, record.session, NOT_SHOWN);
        }
        if let Some(tunnel) = &record.tunnel {
            tunnel.stop();
        }
        if let Some((pool, user)) = &record.lease {
            pool.release(user);
        }
        if let Some(mut link) = record.link {
            let events = link.channel.close("page closed");
            let mut settled = Settled::default();
            link.settle(events, &mut settled);
            settled.run();
        }
    }

    /// What the origin of `record` hears as it leaves: `page.closed` for a close of the page, and with the
    /// `channel-lost` reason for a page the origin took back, whatever the origin speaks. The helper's end sends
    /// `page.detached`, and the row, the stream or the app going sends nothing. An origin that predates `page.detached`
    /// (or a page companion's own page) hears `page.closed` for these two as from upstream's viewer: with the
    /// `channel-lost` reason for the helper's end, plain when the row went.
    fn replica_release_notice(&self, record: &ReplicaRecord) -> Option<Body> {
        let mut change = PresentationPageChange {
            offer: record.offer,
            ..PresentationPageChange::page(uuid_string(record.origin))
        };
        let detaching = record.companion.is_none() && self.origin_speaks(record.session, PAGE_DETACHED_KIND);
        match record.departure {
            Some(Departure::Detached) if detaching => return Some(Body::PageDetached(change)),
            Some(Departure::Gone) if detaching => return None,
            Some(Departure::Detached | Departure::TakenBack) => {
                change.reason = Some(PresentationPageChange::CHANNEL_LOST.to_owned());
            }
            Some(Departure::Gone) | None => {}
        }
        Some(Body::PageClosed(change))
    }

    /// Brings every replica in line after a commit: requests made for a load the page left are withdrawn, and each
    /// page whose state changed since its origin last heard reports it, once per commit at most (upstream's
    /// `replicaPageChanged` coalescing).
    pub(crate) fn sync_replica_pages(&mut self) {
        let locals: Vec<Uuid> = self.remote.viewer.pages.records.keys().copied().collect();
        for local in locals {
            let revision = self.replica_page_slot(local).map(|(_, page)| page.reload_revision);
            let Some(record) = self.remote.viewer.pages.records.get_mut(&local) else {
                continue;
            };
            let applied_seq = record.applied_seq;
            if let (Some(revision), Some(link)) = (revision, record.link.as_mut())
                && revision > link.revision
            {
                link.revision = revision;
                let events = link.channel.revision_moved(revision);
                self.settle_channel(local, events);
            }
            let Some(state) = self.replica_page_state(local, applied_seq) else {
                continue;
            };
            let Some(record) = self.remote.viewer.pages.records.get_mut(&local) else {
                continue;
            };
            if record.reported.as_ref() == Some(&state) {
                continue;
            }
            record.reported = Some(state.clone());
            let (session, offer) = (record.session, record.offer);
            self.answer_origin(session, Body::PageState(PresentationPageState { offer, ..state }));
        }
    }

    /// Closes every replica's channel and stops its helper (the quit path); what still waits on one fails. No page is
    /// closed by it, so an origin that speaks `page.detached` keeps each for the next presenter.
    pub(crate) fn shutdown_replica_channels(&mut self) {
        self.cancel_pending_tunnels(None, None, None);
        for record in self.remote.viewer.pages.records.values_mut() {
            record.departure.get_or_insert(Departure::Gone);
            if let Some(tunnel) = record.tunnel.take() {
                tunnel.stop();
            }
        }
        let locals: Vec<Uuid> = self.remote.viewer.pages.records.keys().copied().collect();
        for local in locals {
            let Some(mut link) = self
                .remote
                .viewer
                .pages
                .records
                .get_mut(&local)
                .and_then(|record| record.link.take())
            else {
                continue;
            };
            let events = link.channel.close("the app is quitting");
            let mut settled = Settled::default();
            link.settle(events, &mut settled);
            settled.run();
        }
    }

    /// Whether page `id` is a file page shown here for another machine, whose files and bridge requests go to that
    /// machine over its channel: the tests' read of the link.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn linked_replica(&self, id: Uuid) -> bool {
        self.remote
            .viewer
            .pages
            .records
            .get(&id)
            .is_some_and(|record| record.link.is_some())
    }

    // MARK: - the frontend's side

    /// Asks the origin of replica `id` for its file at `path` (its scheme URL's path, which is the origin path);
    /// `answer` runs once with the file or the failure, on the main loop.
    pub fn replica_fetch(&mut self, id: Uuid, path: &str, answer: FetchAnswer) {
        self.fetch_replica(id, path, Reply::Whole(answer));
    }

    /// Asks the origin of content replica `id` for its file at `path` under `limit` bytes (upstream's `fetchReplica`):
    /// reading stops once the bytes pass it, which fails the read as `failures.too_large` and withdraws it on the
    /// origin. The origin's refusal answers as its reason with the path, every other failure as
    /// `failures.unreadable`. `answer` runs once, on the main loop.
    pub fn replica_read(
        &mut self,
        id: Uuid,
        path: &str,
        limit: usize,
        failures: ContentFailures,
        answer: ContentAnswer,
    ) {
        let bounded = Bounded {
            limit,
            path: path.to_owned(),
            failures,
        };
        self.fetch_replica(id, path, Reply::Bounded(bounded, answer));
    }

    fn fetch_replica(&mut self, id: Uuid, path: &str, reply: Reply) {
        let revision = self.replica_page_slot(id).map_or(0, |(_, page)| page.reload_revision);
        let Some(link) = self.page_link(id) else {
            // a page with no channel reads nothing: a whole read says so, a bounded one is unreadable
            let failure = match reply {
                Reply::Whole(_) => ChannelFailure::Refused(errors::REMOTE_FILE.to_owned()),
                Reply::Bounded(..) => ChannelFailure::Closed,
            };
            reply.answer(Err(failure));
            return;
        };
        match link.channel.fetch(path, revision) {
            Ok((request, events)) => {
                link.fetches.insert(
                    request,
                    Fetch {
                        mime_type: None,
                        body: Vec::new(),
                        reply,
                    },
                );
                self.settle_channel(id, events);
            }
            Err(failure) => reply.answer(Err(failure)),
        }
    }

    /// Asks the origin of log replica `id` for its file's end, unless the file still has `stamp` (upstream's
    /// `logTail`); `answer` runs once, on the main loop. A page with no channel answers [`ChannelFailure::Closed`].
    pub fn replica_log_tail(&mut self, id: Uuid, stamp: Option<FileStamp>, answer: LogTailAnswer) {
        let Some(link) = self.page_link(id) else {
            answer(Err(ChannelFailure::Closed));
            return;
        };
        match link.channel.log_tail(stamp) {
            Ok((request, events)) => {
                link.logs.insert(
                    request,
                    LogFetch {
                        head: None,
                        unchanged: false,
                        body: Vec::new(),
                        answer,
                    },
                );
                self.settle_channel(id, events);
            }
            Err(failure) => answer(Err(failure)),
        }
    }

    /// Relays the request replica `id`'s page sent, as the raw JSON it sent, to its origin, which fills the defaults
    /// and acts there (upstream's linked `handleBridgeRequest`); `answer` runs once with the shaped reply.
    pub fn replica_bridge(&mut self, id: Uuid, body: &str, answer: BridgeAnswer) {
        let Some(link) = self.page_link(id) else {
            answer(Err("page closed".to_owned()));
            return;
        };
        match link.channel.bridge(body) {
            Ok((request, events)) => {
                link.bridges.insert(request, answer);
                self.settle_channel(id, events);
            }
            Err(failure) => answer(Err(failure.to_string())),
        }
    }

    /// One line the helper `key` read, holding the permit its reader took; commit afterwards.
    pub fn page_helper_line(&mut self, key: HelperKey, line: &[u8]) {
        if self.tunnel_line(key, line) || self.link_forward_line(key, line) || self.opener_helper_line(key, line) {
            return;
        }
        let Some(helper) = self.page_link(key.page).filter(|helper| helper.key == key) else {
            return;
        };
        let events = helper.channel.receive(line);
        self.settle_channel(key.page, events);
    }

    /// The helper `key` ended with `reason`: the channel closes, and the page with it; commit afterwards.
    pub fn page_helper_closed(&mut self, key: HelperKey, reason: &str) {
        if self.tunnel_closed(key, reason)
            || self.link_forward_closed(key, reason)
            || self.opener_helper_closed(key, reason)
        {
            return;
        }
        let Some(link) = self.page_link(key.page).filter(|link| link.key == key) else {
            return;
        };
        let events = link.channel.close(reason);
        self.settle_channel(key.page, events);
    }

    fn page_link(&mut self, id: Uuid) -> Option<&mut PageLink> {
        self.remote
            .viewer
            .pages
            .records
            .get_mut(&id)
            .and_then(|record| record.link.as_mut())
    }

    /// Answers what channel `id`'s events settled; a channel that ended closes its page, whose release tells the origin.
    fn settle_channel(&mut self, id: Uuid, events: Vec<ChannelEvent>) {
        if events.is_empty() {
            return;
        }
        let mut settled = Settled::default();
        let mut closing = Vec::new();
        if let Some(link) = self.page_link(id) {
            link.settle(events, &mut settled);
            for overgrown in std::mem::take(&mut settled.overgrown) {
                closing.extend(link.channel.cancel(overgrown));
            }
        }
        let closed = settled.closed;
        settled.run();
        // a cancel the helper refused closes the channel, which settles as any close does
        if !closing.is_empty() {
            self.settle_channel(id, closing);
            return;
        }
        if !closed || self.catalog_page_channel_ended(id) {
            return;
        }
        let companion = self.remote.viewer.pages.records.get(&id).and_then(|record| {
            let host = record.companion.clone()?;
            Some((record.session, record.origin, host))
        });
        if let Some((row, origin, host)) = companion {
            self.page_companion_ended(id, row, origin, &host);
        } else {
            self.depart_replica(id, Departure::Detached);
            self.library_mut().close_html_overlay(id);
        }
    }
}

/// One step of origin text action `command` (control command `cmd`) on page `local`, which answers the origin once the
/// action answers here and then runs the page's next queued action.
pub(crate) fn text_step(
    local: Uuid,
    session: Uuid,
    command: PresentationPageCommand,
    cmd: Command,
    after: Duration,
    resume: Resume,
) -> (Duration, Resume) {
    let step: Resume = Box::new(move |core: &mut Core| {
        let response = match guarded(cmd, || resume(core)) {
            Dispatched::Pending { after, resume } => {
                let (after, resume) = text_step(local, session, command, cmd, after, resume);
                return Dispatched::Pending { after, resume };
            }
            Dispatched::Done(response) => response,
        };
        core.answer_text_action(local, session, &command, &response);
        core.run_text_actions(local);
        Dispatched::Done(response)
    });
    (after, step)
}

/// Runs one part of an origin text action whose control command is `cmd`; a panic in it answers `ok:false` as a
/// handler's panic does, so the origin gets its answer and the page's queue goes on.
pub(crate) fn guarded(cmd: Command, part: impl FnOnce() -> Dispatched) -> Dispatched {
    panic::catch_unwind(AssertUnwindSafe(part)).unwrap_or_else(|_| {
        tracing::error!(%cmd, "an origin text action panicked");
        Dispatched::Done(Response::from(ControlError::HandlerPanicked(cmd)))
    })
}

/// The control command an origin text action runs here.
pub(crate) fn text_action_command(action: &TextPageAction) -> Command {
    Command::Session(match action {
        TextPageAction::Follow(_) => SessionCmd::OverlayFollow,
        TextPageAction::Wrap(_) => SessionCmd::OverlayWrap,
        TextPageAction::Expand(_) => SessionCmd::OverlayExpand,
        TextPageAction::Search(_) => SessionCmd::OverlaySearch,
        TextPageAction::Changes { .. } => SessionCmd::OverlayChanges,
        TextPageAction::Files(_) => SessionCmd::OverlayFiles,
    })
}

/// Why `navigation` cannot run on `page`, `None` when it can: a file page shown for another machine has no file here
/// to open in the browser or reveal (upstream's `OverlayHtmlError.remoteFile`).
#[must_use]
pub fn replica_navigation_refusal(page: &HtmlOverlay, navigation: HtmlNavigation) -> Option<&'static str> {
    let file = matches!(page.source, HtmlSource::Replica { .. });
    (file && matches!(navigation, HtmlNavigation::Browser | HtmlNavigation::Finder)).then_some(errors::REMOTE_FILE)
}
