//! The origin's presentation hub (upstream's `PresentationHub.swift` and `PresenterGrant.swift`): it fans a session's
//! presentation state out to the viewers subscribed to it, routes each piece of new work to the viewer leading its
//! pane ([`PresentationHub::route`], from each viewer's `lead.report`), else to the session's fallback presenter, tells
//! the mirrors that list `presenter.vacant` when that presenter's stream ends, and keeps every subscriber alive with
//! pings or drops it.
//!
//! Work handed out is owned by the viewer it went to, by that viewer's token ([`SubscriberId::generation`]), which every
//! answer echoes: follow-ups go to that owner ([`PresentationHub::send_to_owner`]), never through routing again, so a
//! lead change moves no work already open.
//!
//! Where upstream's hub calls back into the server (`onOwnerLost`, `onPresenterFrame`), this one queues [`HubEvent`]s
//! its owner takes after each call, so the hub never needs to reach the model it serves.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::device::{PresentationDevice, PresentationLeadDevices};
use super::frames::{
    self, Body, PresentationAppearance, PresentationCompanions, PresentationFrame, PresentationHeldPanes,
    PresentationHello, PresentationInput, PresentationLayout, PresentationMail, PresentationMode, PresentationName,
    PresentationPageChange, PresentationRenameResult, PresentationSnapshot, PresentationStatus, negotiated_version,
};
use super::origin_rename::NOT_PRESENTER;

/// Where the hub hands a subscriber's frames. The bounded queue and the socket live behind it; the hub only learns
/// whether a frame was taken.
pub trait PresentationSink {
    /// False when the consumer cannot take the frame (its queue is full, or it is gone), which the hub treats as a
    /// stalled subscriber.
    fn offer(&mut self, frame: &PresentationFrame) -> bool;
    /// The hub dropped the subscriber.
    fn close(&mut self, reason: CloseReason);
    /// Hands `frame` as the stream's last line, and closes the stream once it is written.
    fn finish(&mut self, frame: &PresentationFrame) {
        self.offer(frame);
        self.close(CloseReason::Ended);
    }
}

/// Why the hub dropped a subscriber.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    /// It could not take a frame.
    Stalled,
    /// It acknowledged no ping within the stale timeout.
    Stale,
    /// Its session was removed for good: after the `ended` frame, or with nothing sent when its hello did not list
    /// [`ENDED_KIND`].
    Ended,
}

/// Why a viewer could not subscribe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscribeError {
    /// The viewer's hello carries no version both sides speak.
    UnsupportedVersion(i64),
}

/// One subscription, by the generation its stream was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubscriberId(i64);

impl SubscriberId {
    /// The connection generation every frame to this subscriber carries, unique in its hub: the token of the work it
    /// owns.
    #[must_use]
    pub fn generation(self) -> i64 {
        self.0
    }
}

/// What the hub's owner acts on after a call.
#[derive(Debug, Clone, PartialEq)]
pub enum HubEvent {
    /// A viewer of `session` whose token is `owner` went away, after any role it held was released: the work it owned
    /// has nobody left to answer it (upstream's `onOwnerLost`).
    OwnerLost { session: Uuid, owner: i64 },
    /// A viewer of the session replaced the set of panes it leads (upstream's `onLeadReport`).
    LeadReport(Uuid),
    /// The session's layout reached its viewers changed (upstream's `scheduleOpenWork` in `publishLayout`).
    LayoutChanged(Uuid),
    /// `holder`, which showed the session's `surface` ([`PresentationHub::surface_holder`]), went away or gave it
    /// up; what it held is the owner's to take back, and to close there while `holder` stays attached.
    SurfaceLost {
        session: Uuid,
        surface: Surface,
        holder: SubscriberId,
    },
    /// A viewer just became the one showing the session's `surface`, after any answer it was due went out (this
    /// build's addition: the owner hands it the pages parked, or the overlay jobs a headless origin held, since the
    /// last one).
    SurfaceGained(Uuid, Surface),
    /// A viewer just took the session's presenter role and was told so (upstream's `onPresenterGranted`).
    PresenterGranted(Uuid),
    /// What viewer `from` (its token) sent about work. An answer echoing another viewer's owner, and a clear, seen or
    /// click from a viewer neither holding the role nor leading a pane, are dropped before they get here; the owner
    /// checks that `from` owns the overlay or page a frame names.
    PresenterFrame { session: Uuid, from: i64, body: Box<Body> },
    /// A key any viewer of the session typed into one of its panes.
    Input(Uuid, PresentationInput),
    /// A viewer's first key in a pane of its session that holds a question (upstream's `onHandBack`).
    HandBack(Uuid),
}

/// What the origin hands a session's viewer to show besides the presenter's asks and sounds (this build's extension):
/// each goes to the presenter unless it shows none, then to another viewer of the session that shows it
/// ([`PresentationHub::surface_holder`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Surface {
    /// Program overlays; the presenter keeps them unless its hello lists [`NO_OVERLAYS_KIND`].
    Overlays,
    /// Pages; the presenter keeps them when its hello lists every [`PAGE_KINDS`].
    Pages,
}

struct Subscriber {
    session: Uuid,
    sink: Box<dyn PresentationSink>,
    /// The [`SUPPORTED_KINDS`] and [`OPT_IN_KINDS`] its hello listed. Work handed to it as its owner
    /// ([`PresentationHub::send_to_owner`]) is refused when its kind is listed there but missing here; published state
    /// goes to every viewer whatever its hello listed, but for an opt-in kind.
    kinds: Vec<String>,
    revision: i64,
    /// The first ping still unanswered: a late heartbeat sends a ping before it can call the viewer stale.
    pinged_at: Option<Instant>,
    /// Deltas published while the snapshot is being taken, held so they land after it.
    held: Option<Vec<Body>>,
    presents: bool,
    /// The closes of pages it was told to drop while they stay open here that it has not answered yet, by page.
    dropped_pages: HashMap<String, u32>,
    /// The mail counts it last took, from its snapshot or a mail frame.
    mail: Option<PresentationMail>,
    /// The companion membership it last took, from its snapshot or a companions frame.
    companions: Option<PresentationCompanions>,
    /// The origin panes it last reported leading, and that report's place among every viewer's reports.
    leads: HashSet<Uuid>,
    leads_at: u64,
    device: Option<PresentationDevice>,
    /// Its hello named a device, known here or not, so it is no desktop.
    names_device: bool,
    /// The lead devices it last took, from its snapshot or a `lead.device` frame.
    lead_devices: PresentationLeadDevices,
    /// The origin panes it last reported showing, and whether it reported its machine in use.
    views: HashSet<Uuid>,
    in_use: bool,
    views_at: Option<Instant>,
}

impl Subscriber {
    /// `body` as this viewer decodes it (upstream's `Subscriber.decodable`): a status, alone or in a snapshot, loses a
    /// shape this viewer's kinds do not name ([`decodes_shape`]).
    fn decodable(&self, body: Body) -> Body {
        let kinds = &self.kinds;
        if crate::model::StatusShape::ALL
            .into_iter()
            .all(|shape| decodes_shape(kinds, shape))
        {
            return body;
        }
        let decoded = |mut status: PresentationStatus| {
            if status.shape.is_some_and(|shape| !decodes_shape(kinds, shape)) {
                status.shape = None;
            }
            status
        };
        match body {
            Body::Status(status) => Body::Status(status.map(decoded)),
            Body::Snapshot(mut snapshot) => {
                snapshot.status = snapshot.status.map(decoded);
                Body::Snapshot(snapshot)
            }
            body => body,
        }
    }

    /// Whether `body` answers a close of a replica it was told to drop, each close answered once; what it sends about
    /// the page after its last answer is about the page handed to it again. One that names its offer goes on to
    /// the page, which judges it by that offer.
    fn answers_dropped_page(&mut self, body: &Body) -> bool {
        let (Body::PageRejected(change) | Body::PageClosed(change) | Body::PageDetached(change)) = body else {
            return false;
        };
        let Some(unanswered) = self.dropped_pages.get_mut(&change.page) else {
            return false;
        };
        *unanswered -= 1;
        if *unanswered == 0 {
            self.dropped_pages.remove(&change.page);
        }
        change.offer.is_none()
    }
}

/// Whether a viewer whose hello listed `kinds` decodes `shape` (upstream's `PresentationHub.acceptedShapes`): the
/// [`ORIGINAL`](crate::model::StatusShape::ORIGINAL) six always, the rest of
/// [`EXPANDED`](crate::model::StatusShape::EXPANDED) with [`STATUS_SHAPES_KIND`], the checkmark with
/// [`STATUS_CHECKMARK_KIND`]. The hub clears a shape such a viewer does not decode, and the viewer draws its own settings
/// shape instead.
fn decodes_shape(kinds: &[String], shape: crate::model::StatusShape) -> bool {
    let lists = |kind: &str| kinds.iter().any(|listed| listed == kind);
    shape.is_original()
        || (crate::model::StatusShape::EXPANDED.contains(&shape) && lists(STATUS_SHAPES_KIND))
        || (shape == crate::model::StatusShape::Checkmark && lists(STATUS_CHECKMARK_KIND))
}

/// Decides which viewer connection is a session's fallback presenter, the one that takes new work for a pane no viewer
/// reports leading (upstream's `PresenterGrant`). The first acquire wins and keeps the role until its connection goes;
/// nothing preempts it and nothing hands it back early.
#[derive(Debug, Default)]
struct PresenterGrant {
    holders: HashMap<Uuid, SubscriberId>,
}

impl PresenterGrant {
    /// Grants `session` to `subscriber` when nobody holds it. True when `subscriber` holds it afterwards.
    fn acquire(&mut self, session: Uuid, subscriber: SubscriberId) -> bool {
        if let Some(holder) = self.holders.get(&session) {
            return *holder == subscriber;
        }
        self.holders.insert(session, subscriber);
        true
    }

    /// Takes the role back from a connection that went away; the sessions it held.
    fn release(&mut self, subscriber: SubscriberId) -> Vec<Uuid> {
        let mut held: Vec<Uuid> = self
            .holders
            .iter()
            .filter(|(_, holder)| **holder == subscriber)
            .map(|(session, _)| *session)
            .collect();
        held.sort_unstable();
        for session in &held {
            self.holders.remove(session);
        }
        held
    }

    fn holder(&self, session: Uuid) -> Option<SubscriberId> {
        self.holders.get(&session).copied()
    }
}

/// Unlike [`PresenterGrant`], a surface moves to whoever shows it best as viewers come and go.
#[derive(Debug, Default)]
struct SurfaceHolders {
    holders: HashMap<(Uuid, Surface), SubscriberId>,
}

impl SurfaceHolders {
    fn holder(&self, session: Uuid, surface: Surface) -> Option<SubscriberId> {
        self.holders.get(&(session, surface)).copied()
    }

    fn hand(&mut self, session: Uuid, surface: Surface, holder: Option<SubscriberId>) -> bool {
        if self.holder(session, surface) == holder {
            return false;
        }
        match holder {
            Some(holder) => self.holders.insert((session, surface), holder),
            None => self.holders.remove(&(session, surface)),
        };
        true
    }
}

/// A presenter accepts optional overlay width and height axes (upstream's `overlayPointsKind`).
pub const OVERLAY_POINTS_KIND: &str = "overlay.points";

/// A presenter builds image, Markdown and text pages from the bytes it fetches (upstream's `pageContentKind`): the
/// [`super::frames::PresentationPageSource`] content cases go only to one listing it. It names no frame body.
pub const PAGE_CONTENT_KIND: &str = "page.content";

/// A presenter shows a clicked HTML file as a document page (upstream's `pageDocumentKind`), besides
/// [`PAGE_CONTENT_KIND`]. It names no frame body.
pub const PAGE_DOCUMENT_KIND: &str = "page.document";

/// A presenter shows a PDF file as a page (upstream's `pagePdfKind`), besides [`PAGE_CONTENT_KIND`]. It names no frame
/// body.
pub const PAGE_PDF_KIND: &str = "page.pdf";

/// A presenter follows a Markdown page's links under the grant its `page.request` carries (upstream's `pageLinksKind`,
/// [`super::frames::PresentationPage::markdown_links`]). An older presenter would fetch the original spelling and
/// `.md` pictures, so it is handed the page without links or navigation. It names no frame body.
pub const PAGE_LINKS_KIND: &str = "page.links";

/// Live text pages (upstream's `pageTextKind`): log pages ([`super::frames::PresentationPage::text_log`]), the text
/// page actions with their [`super::frames::Body::PageResult`] answers, the text state in `page.state` and the log tail
/// on the page channel. A log page and a text action go only to a presenter listing it.
pub const PAGE_TEXT_KIND: &str = "page.text";

/// The diff page file jump (upstream's `pageFilesKind`): a text page action
/// ([`super::frames::PresentationPageAction::Files`]) an older [`PAGE_TEXT_KIND`] presenter cannot decode, and the file
/// in view in the text state. A jump goes only to a presenter listing it.
pub const PAGE_FILES_KIND: &str = "page.files";

/// The JSON Lines expand toggle (upstream's `pageExpandKind`): a text page action
/// ([`super::frames::PresentationPageAction::Expand`]) an older [`PAGE_TEXT_KIND`] presenter cannot decode. An expand
/// goes only to a presenter listing it.
pub const PAGE_EXPAND_KIND: &str = "page.expand";

/// A page that gets the paths of dropped and pasted files (upstream's `pageAcceptKind`): an older presenter would give
/// the files to its web engine, so such a page goes only to a presenter listing it. It names no frame body.
pub const PAGE_ACCEPT_KIND: &str = "page.accept";

/// A viewer draws the [`EXPANDED`](crate::model::StatusShape::EXPANDED) shapes (upstream's `statusShapesKind`).
/// Without this kind, the hub clears shapes outside [`ORIGINAL`](crate::model::StatusShape::ORIGINAL), except the
/// checkmark if the viewer lists [`STATUS_CHECKMARK_KIND`]. The viewer draws its own settings shape instead.
/// This kind names no frame body.
pub const STATUS_SHAPES_KIND: &str = "status.shapes";

/// A viewer draws [`StatusShape::Checkmark`](crate::model::StatusShape::Checkmark) (upstream's `statusCheckmarkKind`),
/// the shape added after [`STATUS_SHAPES_KIND`] shipped. One that lists `status.shapes` without it decodes only
/// [`EXPANDED`](crate::model::StatusShape::EXPANDED), so the hub clears a checkmark from what it sends that viewer,
/// which draws its own settings shape instead. It names no frame body.
pub const STATUS_CHECKMARK_KIND: &str = "status.checkmark";

/// A viewer forwards a path clicked in an attached pane for the origin to open, and takes the refusal that answers
/// one (upstream's `linkClickKind`; [`super::link_click`]). A viewer lists it only with the page kinds.
pub const LINK_CLICK_KIND: &str = "link.click";
/// Snapshots (upstream's `linkSnapshotKind`): a forwarded click carrying an id and `open` selectors may be answered with
/// the file in place of a page.
pub const LINK_SNAPSHOT_KIND: &str = "link.snapshot";

/// A presenter attaches the page companions a headless origin creates under the session it presents
/// ([`super::frames::Body::CompanionPage`]). This build's addition, listed with the page kinds.
pub const COMPANION_PAGE_KIND: &str = "companion.page";

/// A presenter tells a page it let go without closing it ([`super::frames::Body::PageDetached`]): its helper ended, so
/// the origin parks the page for the next viewer showing pages instead of ending it. This build's addition, listed
/// with the page kinds; a presenter sends it only to an origin whose hello answer lists it, and `page.closed`
/// otherwise.
pub const PAGE_DETACHED_KIND: &str = "page.detached";

/// A viewer tells of a key typed into one of the session's panes ([`super::frames::Body::Input`]), and the origin clears
/// the session's unseen badge by its Badge reset rule. This build's addition; a viewer sends it only to an origin
/// whose hello answer lists it.
pub const PANE_INPUT_KIND: &str = "pane.input";

/// A viewer asks for the presenter role again when the origin reports it vacant ([`Body::PresenterVacant`]), upstream's
/// `presenterVacantKind`. A viewer that does not list it stays a mirror until its own reconnect.
pub const PRESENTER_VACANT_KIND: &str = "presenter.vacant";

/// A viewer reports the panes it leads ([`Body::LeadReport`]), so new work for them goes to it (upstream's
/// `leadReportKind`). A viewer that does not list it takes work only as the fallback presenter.
pub const LEAD_REPORT_KIND: &str = "lead.report";

/// Every hand-over of work carries an `offer` number that each reply about it echoes, so a reply to an earlier offer
/// of the same work to the same viewer is told apart (upstream's `offerIdentityKind`). A viewer holds what an origin
/// listing it hands over and it cannot show yet, instead of refusing it.
pub const OFFER_ID_KIND: &str = "offer.id";

/// A viewer takes the devices that lead the session's panes ([`Body::LeadDevices`], upstream's `leadDeviceKind`).
pub const LEAD_DEVICE_KIND: &str = "lead.device";

/// A viewer reports the panes it shows on a machine in use ([`Body::ViewReport`], upstream's `viewReportKind`).
pub const VIEW_REPORT_KIND: &str = "view.report";

/// A viewer takes the panes whose question is held for the phones ([`Body::HeldPanes`]), and its first key in one hands
/// that question back ([`Body::HandBack`], upstream's `heldQuestionKind`).
pub const HELD_QUESTION_KIND: &str = "question.held";

/// The kinds that only a desktop viewer adds to its hello.
pub const DESKTOP_KINDS: [&str; 3] = [LEAD_DEVICE_KIND, VIEW_REPORT_KIND, HELD_QUESTION_KIND];

/// How long a view report counts (upstream's `viewLife`). A viewer that still shows panes repeats it sooner, so one
/// that slept or lost its link does not count any more.
pub const VIEW_LIFE: Duration = Duration::from_secs(15);

/// The frame kinds this origin produces, in upstream's order; a hello's kinds are filtered through it. Work handed to a
/// viewer ([`PresentationHub::send_to_owner`]) is refused when its kind is listed here but missing from that viewer's
/// hello, so an older viewer leaves that work on the origin. Published state ([`PresentationHub::publish`])
/// goes to every viewer whatever its hello listed, as upstream's; this build's [`OPT_IN_KINDS`] are the exception.
pub const SUPPORTED_KINDS: [&str; 54] = [
    "status",
    "hud",
    "notify",
    "message",
    "mail",
    "context",
    "info",
    "layout",
    "sound",
    ASK_FORM_KIND,
    ASK_OTHER_KIND,
    OVERLAY_POINTS_KIND,
    PAGE_CONTENT_KIND,
    PAGE_DOCUMENT_KIND,
    PAGE_PDF_KIND,
    PAGE_LINKS_KIND,
    STATUS_SHAPES_KIND,
    STATUS_CHECKMARK_KIND,
    LINK_CLICK_KIND,
    LINK_SNAPSHOT_KIND,
    PENDING_SNAPSHOT_KIND,
    JOB_TOKEN_KIND,
    super::page_tunnel::TUNNEL_KIND,
    super::page_tunnel::TUNNEL_NAMES_KIND,
    COMPANION_PAGE_KIND,
    PAGE_DETACHED_KIND,
    PAGE_TEXT_KIND,
    PAGE_FILES_KIND,
    PAGE_EXPAND_KIND,
    PAGE_ACCEPT_KIND,
    super::status_clear::STATUS_CLEAR_KIND,
    super::attached_route::RESTART_RESPAWN_KIND,
    PANE_INPUT_KIND,
    PRESENTER_VACANT_KIND,
    LEAD_REPORT_KIND,
    OFFER_ID_KIND,
    ENDED_KIND,
    COMPANIONS_KIND,
    PROGRESS_KIND,
    JOB_PROGRESS_KIND,
    LEAD_DEVICE_KIND,
    VIEW_REPORT_KIND,
    HELD_QUESTION_KIND,
    NAME_KIND,
    PAGE_KINDS[0],
    PAGE_KINDS[1],
    PAGE_KINDS[2],
    PAGE_KINDS[3],
    PAGE_KINDS[4],
    PAGE_KINDS[5],
    PICK_KINDS[0],
    PICK_KINDS[1],
    PICK_KINDS[2],
    PICK_KINDS[3],
];

/// A viewer's capability of taking [`Body::Ended`], the origin's word that the session is gone for good (upstream's
/// `endedKind`).
pub const ENDED_KIND: &str = "ended";

/// A viewer's capability of following the session's companion membership ([`Body::Companions`], upstream's
/// `companionsKind`).
pub const COMPANIONS_KIND: &str = "companions";

/// A viewer's capability of taking `session.progress` writes to the session's panes ([`Body::Progress`], upstream's
/// `progressKind`).
pub const PROGRESS_KIND: &str = "progress";
/// A presenter's capability of taking `session.progress` writes to an overlay job it shows ([`Body::JobProgress`],
/// upstream's `jobProgressKind`).
pub const JOB_PROGRESS_KIND: &str = "job.progress";
/// The kinds that a viewer which shows progress adds to its hello.
pub const PROGRESS_KINDS: [&str; 2] = [PROGRESS_KIND, JOB_PROGRESS_KIND];

/// A presenter's capability of taking a headless origin's pending interactions as one batch (upstream's
/// `pendingSnapshotKind`): the chunks and the commit of [`PresentationHub::commit_batch`].
pub const PENDING_SNAPSHOT_KIND: &str = "pending.snapshot";
/// A presenter's capability of passing an overlay job's offer token to its helper (upstream's `jobTokenKind`).
pub const JOB_TOKEN_KIND: &str = "job.token";
/// A viewer takes the session's manual name ([`Body::Name`]) and sends `rename`, answered by `rename.result` (upstream's
/// `nameKind`). One that does not list it gets the name the origin shows, which this build sent before the kind.
pub const NAME_KIND: &str = "name";
/// What a presenter lists to be handed what a headless origin held for it ([`PENDING_SNAPSHOT_KIND`],
/// [`JOB_TOKEN_KIND`]); an older one sees only what opens while it holds the session.
pub const HELD_KINDS: [&str; 2] = [PENDING_SNAPSHOT_KIND, JOB_TOKEN_KIND];

/// The kinds a presenter must speak to be handed a session-bound pick (upstream's `pickKinds`), the last of
/// [`SUPPORTED_KINDS`].
pub const PICK_KINDS: [&str; 4] = ["pick.request", "pick.resolve", "pick.rejected", "pick.dismiss"];

/// The kinds a presenter must speak to be handed a page (upstream's `pageKinds`), before [`PICK_KINDS`] in
/// [`SUPPORTED_KINDS`].
pub const PAGE_KINDS: [&str; 6] = [
    "page.request",
    "page.rejected",
    "page.close",
    "page.closed",
    "page.command",
    "page.state",
];

/// What each pane runs ([`Body::Agent`]), this build's addition for the Android chat view.
pub const AGENT_KIND: &str = "agent";

/// A viewer refuses every program overlay (a phone), this build's addition. It names no frame body; a presenter
/// listing it keeps its asks and sounds while program overlays go to a viewer beside it that shows them. Opt-in, as a
/// viewer that predates it shows overlays.
pub const NO_OVERLAYS_KIND: &str = "overlay.none";

/// A viewer opens a web address a program on the origin asked for in its own browser ([`Body::UrlOpen`]), this build's
/// addition. Opt-in: a viewer that cannot open one (a phone, upstream's) leaves the address on the origin.
pub const URL_OPEN_KIND: &str = "url.open";

/// A viewer that lists [`URL_OPEN_KIND`] also reaches the origin's servers at names under `localhost`; an older one
/// would open its own server. It names no frame body.
pub const URL_OPEN_NAMES_KIND: &str = "url.open.names";

/// A viewer takes no overlay and no pick (a phone, upstream's `asksOnlyKind`). It still takes asks, status sounds and
/// the pages that its kinds show. It names no frame body.
pub const ASKS_ONLY_KIND: &str = "asks.only";

/// A viewer draws the origin's terminal look ([`Body::Appearance`], upstream's `appearanceKind`). Only a phone lists it:
/// a desktop keeps its own look.
pub const APPEARANCE_KIND: &str = "appearance";

/// The kinds this build adds that a viewer's hello lists beside [`SUPPORTED_KINDS`], and the hub's answer echoes back
/// when both sides speak them. A frame kind goes only to a viewer whose hello lists it, published state included, so a
/// viewer that predates it (upstream's, an older desktop) gets the stream it always got; a frameless one
/// ([`NO_OVERLAYS_KIND`], [`URL_OPEN_NAMES_KIND`]) only says what the viewer refuses or can do. The last two are
/// upstream's, which only a phone lists.
pub const OPT_IN_KINDS: [&str; 6] = [
    AGENT_KIND,
    NO_OVERLAYS_KIND,
    URL_OPEN_KIND,
    URL_OPEN_NAMES_KIND,
    ASKS_ONLY_KIND,
    APPEARANCE_KIND,
];

/// Whether a hello's kinds decide whether `kind` reaches that viewer.
fn negotiated(kind: &str) -> bool {
    SUPPORTED_KINDS.contains(&kind) || OPT_IN_KINDS.contains(&kind)
}

/// The capability of drawing an ask's text field, choice list and cancel role (upstream's `askFormKind`). It names no
/// frame body: an ask needing it travels as an ordinary `ask.request`, sent only to a presenter listing it.
pub const ASK_FORM_KIND: &str = "ask.form";
/// The capability of drawing a choice list's free-form row (upstream's `askOtherKind`); a presenter with only
/// [`ASK_FORM_KIND`] would drop the row, so such an ask needs both.
pub const ASK_OTHER_KIND: &str = "ask.other";

/// Fans each session's presentation state out to its viewers.
pub struct PresentationHub {
    stale_timeout: Duration,
    now: Box<dyn Fn() -> Instant>,
    subscribers: BTreeMap<SubscriberId, Subscriber>,
    last_generation: i64,
    layouts: HashMap<Uuid, PresentationLayout>,
    grant: PresenterGrant,
    surfaces: SurfaceHolders,
    events: Vec<HubEvent>,
    /// What is handed to each viewer of a session while its batch is open ([`PresentationHub::open_batch`]).
    batches: HashMap<SubscriberId, Vec<Body>>,
    last_lead_report: u64,
    last_offer: i64,
    appearance: Option<PresentationAppearance>,
    /// The panes that hold a question for the phones, by session.
    held_panes: BTreeMap<Uuid, BTreeSet<Uuid>>,
}

impl fmt::Debug for PresentationHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PresentationHub")
            .field("stale_timeout", &self.stale_timeout)
            .field("subscribers", &self.subscribers.keys().collect::<Vec<_>>())
            .field("grant", &self.grant)
            .finish_non_exhaustive()
    }
}

impl PresentationHub {
    /// A hub dropping a subscriber that does not answer a ping for longer than `stale_timeout`, reading the time from
    /// `now`.
    #[must_use]
    pub fn new(stale_timeout: Duration, now: Box<dyn Fn() -> Instant>) -> Self {
        Self {
            stale_timeout,
            now,
            subscribers: BTreeMap::new(),
            last_generation: 0,
            layouts: HashMap::new(),
            grant: PresenterGrant::default(),
            surfaces: SurfaceHolders::default(),
            events: Vec::new(),
            batches: HashMap::new(),
            last_lead_report: 0,
            last_offer: 0,
            appearance: None,
            held_panes: BTreeMap::new(),
        }
    }

    /// Registers a viewer and sends it hello, then the snapshot, then whatever was published meanwhile.
    ///
    /// The subscriber is registered before `snapshot` runs (it gets the hub), so a change published while the
    /// snapshot is taken is held and delivered after it, and nothing falls between the two.
    ///
    /// # Errors
    ///
    /// The viewer's hello carries no usable version; nothing is sent.
    pub fn subscribe(
        &mut self,
        session: Uuid,
        hello: &PresentationHello,
        sink: Box<dyn PresentationSink>,
        snapshot: impl FnOnce(&mut Self) -> PresentationSnapshot,
    ) -> Result<SubscriberId, SubscribeError> {
        let answer = answer_hello(hello)?;
        self.last_generation += 1;
        let id = SubscriberId(self.last_generation);
        self.subscribers.insert(
            id,
            Subscriber {
                session,
                sink,
                kinds: answer.kinds.clone(),
                revision: 0,
                pinged_at: None,
                held: Some(Vec::new()),
                presents: hello.mode == PresentationMode::Presenter,
                dropped_pages: HashMap::new(),
                mail: None,
                companions: None,
                leads: HashSet::new(),
                leads_at: 0,
                device: hello.device.as_deref().and_then(PresentationDevice::from_wire),
                names_device: hello.device.is_some(),
                lead_devices: PresentationLeadDevices::default(),
                views: HashSet::new(),
                in_use: false,
                views_at: None,
            },
        );
        let mut state = snapshot(self);
        state.lead_devices = self
            .holder_supports(id, LEAD_DEVICE_KIND)
            .then(|| self.lead_devices(session))
            .filter(|devices| !devices.panes.is_empty())
            .map(Box::new);
        state.appearance = self
            .appearance
            .clone()
            .filter(|_| self.holder_supports(id, APPEARANCE_KIND))
            .map(Box::new);
        state.held_panes = self
            .held_panes
            .get(&session)
            .filter(|_| self.holder_supports(id, HELD_QUESTION_KIND))
            .map(held_frame)
            .map(Box::new);
        if let Some(layout) = &state.layout {
            self.layouts.entry(session).or_insert_with(|| layout.clone());
        }
        let held = self
            .subscribers
            .get_mut(&id)
            .and_then(|subscriber| subscriber.held.take())
            .unwrap_or_default();
        for body in [Body::Hello(answer), Body::Snapshot(state)].into_iter().chain(held) {
            // a held membership is judged at replay, once the hello settled the kinds and the snapshot the last list
            if !self.takes_companions(&body, id) {
                continue;
            }
            if !self.send(body, id) {
                break;
            }
        }
        self.reroute_surfaces(session);
        Ok(id)
    }

    /// Tells every viewer of `sessions` that its session is gone for good and drops it (upstream's `end(sessions:)`):
    /// [`Body::Ended`] as the stream's last frame, or a plain close for a viewer whose hello did not list
    /// [`ENDED_KIND`].
    pub fn end(&mut self, sessions: &[Uuid]) {
        let ending: Vec<SubscriberId> = self
            .subscribers
            .iter()
            .filter(|(_, subscriber)| sessions.contains(&subscriber.session))
            .map(|(id, _)| *id)
            .collect();
        for id in ending {
            let Some(mut subscriber) = self.subscribers.remove(&id) else {
                continue;
            };
            if subscriber.kinds.iter().any(|kind| kind == ENDED_KIND) {
                subscriber.sink.finish(&PresentationFrame {
                    generation: id.0,
                    rev: subscriber.revision,
                    body: Body::Ended,
                });
            } else {
                subscriber.sink.close(CloseReason::Ended);
            }
            self.release(id, subscriber.session);
        }
        for session in sessions {
            self.forget_layout_if_unwatched(*session);
            self.held_panes.remove(session);
        }
    }

    /// Answers a viewer's hello for a session already gone for good (upstream's `answerEnded`): a hello, so the viewer
    /// has a generation, then [`Body::Ended`] as the last frame. A viewer whose hello does not list [`ENDED_KIND`] is
    /// closed with nothing sent.
    ///
    /// # Errors
    ///
    /// The viewer's hello carries no usable version; nothing is sent.
    pub fn answer_ended(
        &mut self,
        hello: &PresentationHello,
        mut sink: Box<dyn PresentationSink>,
    ) -> Result<(), SubscribeError> {
        let answer = answer_hello(hello)?;
        if !answer.kinds.iter().any(|kind| kind == ENDED_KIND) {
            sink.close(CloseReason::Ended);
            return Ok(());
        }
        self.last_generation += 1;
        let generation = self.last_generation;
        let hello = PresentationFrame {
            generation,
            rev: 0,
            body: Body::Hello(answer),
        };
        if !sink.offer(&hello) {
            sink.close(CloseReason::Stalled);
            return Ok(());
        }
        sink.finish(&PresentationFrame {
            generation,
            rev: 1,
            body: Body::Ended,
        });
        Ok(())
    }

    /// Ends a subscription whose stream went away.
    pub fn unsubscribe(&mut self, id: SubscriberId) {
        if let Some(subscriber) = self.subscribers.remove(&id) {
            self.forget_layout_if_unwatched(subscriber.session);
            self.release(id, subscriber.session);
        }
    }

    /// The token of the viewer that takes new work for `pane` of `session`, or for the session as a whole when `pane` is
    /// `None` (upstream's `route`): the viewer leading that pane (the layout's primary for session-wide work), else the
    /// session's presenter; `None` when neither exists.
    #[must_use]
    pub fn route(&self, session: Uuid, pane: Option<Uuid>) -> Option<i64> {
        self.claimant(session, pane)
            .or_else(|| self.grant.holder(session))
            .map(SubscriberId::generation)
    }

    /// [`PresentationHub::route`] for work shown on `surface` (this build's extension): the viewer leading the pane when
    /// it shows that surface, else the session's [`PresentationHub::surface_holder`], so a phone leading a pane leaves
    /// its pages and overlays to the desktop beside it.
    #[must_use]
    pub fn route_surface(&self, surface: Surface, session: Uuid, pane: Option<Uuid>) -> Option<i64> {
        let shows = |id: &SubscriberId| self.can_show(*id, surface);
        match self.claimant(session, pane).filter(|claimant| !shows(claimant)) {
            Some(claimant) if surface == Surface::Overlays && self.holder_supports(claimant, ASKS_ONLY_KIND) => {
                self.newest_claimant(session, pane, shows)
            }
            Some(_) => None,
            None => self.claimant(session, pane),
        }
        .or_else(|| self.surfaces.holder(session, surface))
        .filter(|id| surface != Surface::Overlays || !self.holder_supports(*id, ASKS_ONLY_KIND))
        .map(SubscriberId::generation)
    }

    /// [`PresentationHub::route`] among the viewers `accept` takes, by token.
    #[must_use]
    pub fn route_among(&self, session: Uuid, pane: Option<Uuid>, accept: impl Fn(i64) -> bool) -> Option<i64> {
        self.lead_claimant_among(session, pane, &accept)
            .or_else(|| self.presenter(session).filter(|owner| accept(*owner)))
    }

    /// [`PresentationHub::lead_claimant`] among the viewers `accept` takes, by token.
    #[must_use]
    pub fn lead_claimant_among(&self, session: Uuid, pane: Option<Uuid>, accept: impl Fn(i64) -> bool) -> Option<i64> {
        self.newest_claimant(session, pane, |id| accept(id.0))
            .map(SubscriberId::generation)
    }

    /// The token of the viewer newest leading `pane` of `session`, its primary pane when `None` (upstream's
    /// `leadClaimant`); unlike [`PresentationHub::route`] it never falls back to the presenter.
    #[must_use]
    pub fn lead_claimant(&self, session: Uuid, pane: Option<Uuid>) -> Option<i64> {
        self.claimant(session, pane).map(SubscriberId::generation)
    }

    /// Numbers a hand-over to viewer `owner` (upstream's `newOffer`), `None` when its hello did not list
    /// [`OFFER_ID_KIND`] and its replies are matched by owner alone.
    pub fn new_offer(&mut self, owner: i64) -> Option<i64> {
        if !self.holder_supports(SubscriberId(owner), OFFER_ID_KIND) {
            return None;
        }
        self.last_offer += 1;
        Some(self.last_offer)
    }

    // the newest report still naming the pane wins, so withdrawing a claim hands the pane back to an older claimant
    fn claimant(&self, session: Uuid, pane: Option<Uuid>) -> Option<SubscriberId> {
        self.newest_claimant(session, pane, |_| true)
    }

    fn newest_claimant(
        &self,
        session: Uuid,
        pane: Option<Uuid>,
        accept: impl Fn(&SubscriberId) -> bool,
    ) -> Option<SubscriberId> {
        let pane = pane.or_else(|| self.layouts.get(&session).map(|layout| layout.primary))?;
        self.subscribers
            .iter()
            .filter(|(_, subscriber)| subscriber.session == session && subscriber.leads.contains(&pane))
            .filter(|(id, _)| accept(id))
            .max_by_key(|(_, subscriber)| subscriber.leads_at)
            .map(|(id, _)| *id)
    }

    /// The device of the viewer that leads `pane` of `session`; `None` for a desktop, and for a pane no viewer leads.
    #[must_use]
    pub fn lead_device(&self, session: Uuid, pane: Uuid) -> Option<PresentationDevice> {
        self.claimant(session, Some(pane))
            .and_then(|id| self.subscribers.get(&id))
            .and_then(|subscriber| subscriber.device)
    }

    /// The device that viewer `owner` named in its hello; `None` for a desktop and for a viewer that is gone.
    #[must_use]
    pub fn device(&self, owner: i64) -> Option<PresentationDevice> {
        self.subscribers.get(&SubscriberId(owner))?.device
    }

    /// The place of viewer `owner`'s last lead report among all reports.
    pub(crate) fn led_at(&self, owner: i64) -> u64 {
        self.subscribers
            .get(&SubscriberId(owner))
            .map_or(0, |subscriber| subscriber.leads_at)
    }

    fn lead_devices(&self, session: Uuid) -> PresentationLeadDevices {
        let devices = self
            .subscribers
            .values()
            .filter(|subscriber| subscriber.session == session)
            .flat_map(|subscriber| &subscriber.leads)
            .filter_map(|pane| Some((*pane, self.lead_device(session, *pane)?)))
            .collect();
        PresentationLeadDevices::new(&devices)
    }

    fn publish_lead_devices(&mut self, session: Uuid) {
        for id in self.viewers(session) {
            // a send can drop a stalled viewer and its claims, so each viewer gets the map as it is now
            let devices = self.lead_devices(session);
            let differs = self
                .subscribers
                .get(&id)
                .is_some_and(|subscriber| subscriber.held.is_none() && subscriber.lead_devices != devices);
            if differs && self.holder_supports(id, LEAD_DEVICE_KIND) {
                self.send(Body::LeadDevices(devices), id);
            }
        }
    }

    /// Replaces the origin's terminal look, and sends a change to every viewer that lists [`APPEARANCE_KIND`] (upstream's
    /// `publishAppearance`).
    pub fn publish_appearance(&mut self, appearance: &PresentationAppearance) {
        if self.appearance.as_ref() == Some(appearance) {
            return;
        }
        self.appearance = Some(appearance.clone());
        let ids = self
            .subscribers
            .keys()
            .copied()
            .filter(|id| self.holder_supports(*id, APPEARANCE_KIND))
            .collect();
        self.deliver(&Body::Appearance(appearance.clone()), ids);
    }

    /// Replaces the panes that hold a question for the phones, and tells the viewers of each session whose panes changed
    /// (upstream's `publishHeld`).
    pub fn publish_held(&mut self, panes: BTreeMap<Uuid, BTreeSet<Uuid>>) {
        let previous = std::mem::replace(&mut self.held_panes, panes);
        let sessions: BTreeSet<Uuid> = previous.keys().chain(self.held_panes.keys()).copied().collect();
        for session in sessions {
            let held = self.held_panes.get(&session);
            if held != previous.get(&session) {
                let body = Body::HeldPanes(held.map(held_frame).unwrap_or_default());
                self.publish(&body, session);
            }
        }
    }

    /// Whether a viewer of `session` reported that it shows `pane` within [`VIEW_LIFE`] (upstream's `viewed`). A desktop
    /// that leads the pane and sends no view reports counts as one that shows it.
    #[must_use]
    pub fn viewed(&self, session: Uuid, pane: Uuid) -> bool {
        let leader = self
            .claimant(session, Some(pane))
            .and_then(|id| self.subscribers.get(&id));
        if leader
            .is_some_and(|leader| !leader.names_device && !leader.kinds.iter().any(|kind| kind == VIEW_REPORT_KIND))
        {
            return true;
        }
        self.subscribers.values().any(|subscriber| {
            subscriber.session == session && subscriber.views.contains(&pane) && self.is_fresh(subscriber.views_at)
        })
    }

    /// Whether a desktop that views any session reported itself in use within [`VIEW_LIFE`] (upstream's
    /// `viewerInUse`).
    #[must_use]
    pub fn viewer_in_use(&self) -> bool {
        self.subscribers
            .values()
            .any(|subscriber| subscriber.in_use && self.is_fresh(subscriber.views_at))
    }

    fn is_fresh(&self, at: Option<Instant>) -> bool {
        at.is_some_and(|at| (self.now)().saturating_duration_since(at) < VIEW_LIFE)
    }

    /// Whether viewer `owner` is connected and its hello listed `kind` (upstream's `supports`). A hello's kinds are
    /// filtered through [`SUPPORTED_KINDS`] and [`OPT_IN_KINDS`], so a kind outside them always answers false.
    #[must_use]
    pub fn supports(&self, kind: &str, owner: i64) -> bool {
        self.holder_supports(SubscriberId(owner), kind)
    }

    /// Whether the stream of viewer `owner` is still up, so work it owns can still be answered (upstream's
    /// `isConnected`).
    #[must_use]
    pub fn is_connected(&self, owner: i64) -> bool {
        self.subscribers.contains_key(&SubscriberId(owner))
    }

    /// Hands `body` to viewer `owner` (upstream's `send(_:toOwner:)`), into its open batch when it has one. False when
    /// it is gone, it stalled and was dropped, or `body` is a negotiated kind ([`SUPPORTED_KINDS`], [`OPT_IN_KINDS`])
    /// its hello did not list, which an older viewer would skip.
    pub fn send_to_owner(&mut self, body: Body, owner: i64) -> bool {
        let id = SubscriberId(owner);
        if !self.subscribers.contains_key(&id) || (negotiated(body.kind()) && !self.holder_supports(id, body.kind())) {
            return false;
        }
        self.hand(body, id)
    }

    /// Who shows `session`'s `surface` when no viewer leading the pane does (this build's extension): the presenter,
    /// unless it shows none (a phone) and another viewer of the session that asked to present does, so a page or a
    /// program overlay is not refused while a desktop beside the phone could show it.
    #[must_use]
    pub fn surface_holder(&self, surface: Surface, session: Uuid) -> Option<SubscriberId> {
        self.surfaces.holder(session, surface)
    }

    /// Sends `body` to subscriber `id` alone, unless it is an opt-in kind ([`OPT_IN_KINDS`]) its hello did not list.
    /// False when it was not sent, or the subscriber stalled and was dropped.
    pub fn send_to(&mut self, body: Body, id: SubscriberId) -> bool {
        self.takes(id, body.kind()) && self.hand(body, id)
    }

    /// Starts gathering what is handed to each viewer of `session` that lists [`PENDING_SNAPSHOT_KIND`] (upstream's
    /// `batch(session:)`), until [`PresentationHub::commit_batch`]; an older viewer cannot apply a batch, so it gets
    /// its frames as they come.
    pub fn open_batch(&mut self, session: Uuid) {
        for id in self.viewers(session) {
            if self.holder_supports(id, PENDING_SNAPSHOT_KIND) {
                self.batches.insert(id, Vec::new());
            }
        }
    }

    /// Sends what was handed to each viewer of `session` since [`PresentationHub::open_batch`] as pending chunks and a
    /// commit of its own, so each applies its share together or, when its stream ends first, none of it. An empty
    /// share sends nothing.
    pub fn commit_batch(&mut self, session: Uuid) {
        for id in self.viewers(session) {
            let bodies = self.batches.remove(&id).unwrap_or_default();
            if bodies.is_empty() {
                continue;
            }
            let Ok(chunks) = frames::PendingBatch::chunks(&bodies) else {
                continue;
            };
            let sent = chunks.into_iter().all(|chunk| self.send(Body::PendingChunk(chunk), id));
            if sent {
                self.send(Body::PendingCommit, id);
            }
        }
    }

    fn viewers(&self, session: Uuid) -> Vec<SubscriberId> {
        self.subscribers
            .iter()
            .filter(|(_, subscriber)| subscriber.session == session)
            .map(|(id, _)| *id)
            .collect()
    }

    /// Hands work to subscriber `id`, into its open batch when it has one.
    fn hand(&mut self, body: Body, id: SubscriberId) -> bool {
        if let Some(batch) = self.batches.get_mut(&id) {
            batch.push(body);
            return true;
        }
        self.send(body, id)
    }

    /// Tells viewer `owner` to drop its replica of `page`, which stays open here to be handed on. Its answer to
    /// this close never reaches the page, which may be handed back to it before that answer arrives, unless it names its
    /// offer: its `channel-lost` reason then tells it from a close of the page.
    pub fn drop_page_replica(&mut self, page: String, owner: i64) -> bool {
        let id = SubscriberId(owner);
        let close = Body::PageClose(PresentationPageChange {
            reason: Some(PresentationPageChange::CHANNEL_LOST.to_owned()),
            ..PresentationPageChange::page(page.clone())
        });
        let sent = self.send_to(close, id);
        if sent && let Some(subscriber) = self.subscribers.get_mut(&id) {
            *subscriber.dropped_pages.entry(page).or_default() += 1;
        }
        sent
    }

    /// Whether some viewer of `session` listed `kind` in its hello.
    #[must_use]
    pub fn watched_for(&self, kind: &str, session: Uuid) -> bool {
        self.subscribers
            .values()
            .any(|subscriber| subscriber.session == session && subscriber.kinds.iter().any(|listed| listed == kind))
    }

    /// Whether subscriber `id` takes a frame of `kind`: every kind but an opt-in one, a progress one or the held
    /// questions that its hello did not list.
    fn takes(&self, id: SubscriberId, kind: &str) -> bool {
        !(OPT_IN_KINDS.contains(&kind) || PROGRESS_KINDS.contains(&kind) || kind == HELD_QUESTION_KIND)
            || self.holder_supports(id, kind)
    }

    fn holder_supports(&self, holder: SubscriberId, kind: &str) -> bool {
        self.subscribers
            .get(&holder)
            .is_some_and(|subscriber| subscriber.kinds.iter().any(|listed| listed == kind))
    }

    /// Whether the last layout `session`'s viewers got lists `pane`.
    pub(crate) fn lists_pane(&self, session: Uuid, pane: Uuid) -> bool {
        self.layouts
            .get(&session)
            .is_some_and(|layout| layout.panes.contains(&pane))
    }

    /// Publishes `layout` to `session`'s viewers when it differs from the last one they got.
    pub fn publish_layout(&mut self, layout: PresentationLayout, session: Uuid) {
        if self.subscriber_count(session) == 0 || self.layouts.get(&session) == Some(&layout) {
            return;
        }
        self.layouts.insert(session, layout.clone());
        self.publish(&Body::Layout(layout), session);
        // a swapped primary pane moves session-wide work
        self.events.push(HubEvent::LayoutChanged(session));
    }

    /// Sends `session`'s mail counts to each viewer whose last counts differ (upstream's `publishMail`), so every viewer
    /// converges on the current map whatever it saw in between; one still taking its snapshot gets them after.
    pub fn publish_mail(&mut self, mail: &PresentationMail, session: Uuid) {
        let ids: Vec<SubscriberId> = self
            .subscribers
            .iter()
            .filter(|(_, subscriber)| subscriber.session == session)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let Some(subscriber) = self.subscribers.get_mut(&id) else {
                continue;
            };
            if let Some(held) = subscriber.held.as_mut() {
                held.push(Body::Mail(mail.clone()));
            } else if subscriber.mail.as_ref() != Some(mail) {
                self.send(Body::Mail(mail.clone()), id);
            }
        }
    }

    /// Sends `session`'s companion membership to each viewer listing [`COMPANIONS_KIND`] whose last membership differs
    /// (upstream's `publishCompanions`); one still taking its snapshot gets it after, judged then.
    pub fn publish_companions(&mut self, companions: &PresentationCompanions, session: Uuid) {
        let body = Body::Companions(companions.clone());
        let ids: Vec<SubscriberId> = self
            .subscribers
            .iter()
            .filter(|(_, subscriber)| subscriber.session == session)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(held) = self
                .subscribers
                .get_mut(&id)
                .and_then(|subscriber| subscriber.held.as_mut())
            {
                held.push(body.clone());
            } else if self.takes_companions(&body, id) {
                self.send(body.clone(), id);
            }
        }
    }

    /// Whether subscriber `id` takes `body`: anything but a membership, which only a viewer listing the kind takes,
    /// and only when it differs from its last.
    fn takes_companions(&self, body: &Body, id: SubscriberId) -> bool {
        let Body::Companions(companions) = body else {
            return true;
        };
        self.subscribers.get(&id).is_some_and(|subscriber| {
            subscriber.kinds.iter().any(|kind| kind == COMPANIONS_KIND)
                && subscriber.companions.as_ref() != Some(companions)
        })
    }

    /// Sends `body` to every viewer of `session`, or of an opt-in kind ([`OPT_IN_KINDS`]), a progress one or
    /// [`HELD_QUESTION_KIND`] to those whose hello listed it; one still taking its snapshot gets it after.
    pub fn publish(&mut self, body: &Body, session: Uuid) {
        let ids = self
            .viewers(session)
            .into_iter()
            .filter(|id| self.takes(*id, body.kind()))
            .collect();
        self.deliver(body, ids);
    }

    /// Sends `name` to the viewers of `session` that list [`NAME_KIND`] (`listed`), or to those that do not.
    pub fn publish_name(&mut self, name: PresentationName, listed: bool, session: Uuid) {
        let ids = self
            .viewers(session)
            .into_iter()
            .filter(|id| self.holder_supports(*id, NAME_KIND) == listed)
            .collect();
        self.deliver(&Body::Name(name), ids);
    }

    fn deliver(&mut self, body: &Body, ids: Vec<SubscriberId>) {
        for id in ids {
            if let Some(held) = self
                .subscribers
                .get_mut(&id)
                .and_then(|subscriber| subscriber.held.as_mut())
            {
                held.push(body.clone());
                continue;
            }
            self.send(body.clone(), id);
        }
    }

    /// Handles a frame a viewer sent. One from another generation is left over from an earlier connection.
    pub fn receive(&mut self, frame: PresentationFrame, from: SubscriberId) {
        let Some(subscriber) = self.subscribers.get_mut(&from) else {
            return;
        };
        if frame.generation != from.0 || subscriber.answers_dropped_page(&frame.body) {
            return;
        }
        let session = subscriber.session;
        match frame.body {
            Body::Ack => subscriber.pinged_at = None,
            Body::Ping => {
                self.send(Body::Ack, from);
            }
            Body::PresenterAcquire => {
                let taken = self.grant.holder(session) != Some(from);
                let granted = self.grant.acquire(session, from);
                let answer = if granted {
                    Body::PresenterGranted
                } else {
                    Body::PresenterRefused
                };
                // the answer can drop a stalled viewer, which releases the role it was just given
                if self.send(answer, from) {
                    if granted && taken {
                        self.events.push(HubEvent::PresenterGranted(session));
                    }
                    self.reroute_surfaces(session);
                }
            }
            Body::LeadReport(report) => {
                if subscriber.kinds.iter().any(|kind| kind == LEAD_REPORT_KIND) {
                    self.last_lead_report += 1;
                    subscriber.leads = report.leaders.into_iter().collect();
                    subscriber.leads_at = self.last_lead_report;
                    self.events.push(HubEvent::LeadReport(session));
                    self.publish_lead_devices(session);
                }
            }
            Body::ViewReport(report) => {
                if subscriber.kinds.iter().any(|kind| kind == VIEW_REPORT_KIND) {
                    subscriber.views = report.panes.into_iter().collect();
                    subscriber.in_use = !subscriber.names_device && report.in_use == Some(true);
                    subscriber.views_at = Some((self.now)());
                }
            }
            Body::Input(input) => self.events.push(HubEvent::Input(session, input)),
            Body::HandBack(reference) => self.take_hand_back(session, from, reference.pane),
            Body::Rename(rename) => {
                if !subscriber.kinds.iter().any(|kind| kind == NAME_KIND) {
                    return;
                }
                if subscriber.leads.is_empty() && self.grant.holder(session) != Some(from) {
                    let refusal = PresentationRenameResult {
                        id: rename.id,
                        error: Some(NOT_PRESENTER.to_owned()),
                        ..PresentationRenameResult::default()
                    };
                    self.send(Body::RenameResult(refusal), from);
                    return;
                }
                self.events.push(HubEvent::PresenterFrame {
                    session,
                    from: from.0,
                    body: Box::new(Body::Rename(rename)),
                });
            }
            body => {
                let leads = !subscriber.leads.is_empty();
                if self.takes_work_frame(&body, from, leads, session) {
                    self.events.push(HubEvent::PresenterFrame {
                        session,
                        from: from.0,
                        body: Box::new(body),
                    });
                }
            }
        }
    }

    /// Passes on a hand-back of the question held for `pane`, from a viewer that was told about it.
    fn take_hand_back(&mut self, session: Uuid, from: SubscriberId, pane: Uuid) {
        let told = self
            .subscribers
            .get(&from)
            .is_some_and(|subscriber| subscriber.kinds.iter().any(|kind| kind == HELD_QUESTION_KIND));
        if told && self.held_panes.get(&session).is_some_and(|panes| panes.contains(&pane)) {
            self.events.push(HubEvent::HandBack(pane));
        }
    }

    /// Whether a work frame from viewer `from` (`leads` when it leads a pane of the session) reaches the owner: an
    /// answer only when it echoes `from`'s own token, a click, clear or seen only from the presenter or a viewer leading
    /// a pane, an overlay or page report always, as the owner checks the sender owns what it names.
    fn takes_work_frame(&self, body: &Body, from: SubscriberId, leads: bool, session: Uuid) -> bool {
        match body {
            Body::AskResolve(answer) => answer.owner == from.0,
            Body::AskRejected(reference) => reference.owner == from.0,
            Body::PickResolve(answer) => answer.owner == from.0,
            Body::PickRejected(reference) => reference.owner == from.0,
            Body::LinkClick(_) | Body::StatusClear(_) | Body::StatusSeen(_) => {
                leads || self.grant.holder(session) == Some(from)
            }
            Body::OverlayRejected(_)
            | Body::OverlayClosed(_)
            | Body::PageRejected(_)
            | Body::PageClosed(_)
            | Body::PageDetached(_)
            | Body::PageState(_)
            | Body::PageResult(_) => true,
            _ => false,
        }
    }

    /// Drops every subscriber that left a ping unanswered past the stale timeout and pings the rest. The owner of
    /// the streams calls this on its own timer.
    pub fn heartbeat(&mut self) {
        let now = (self.now)();
        let ids: Vec<SubscriberId> = self.subscribers.keys().copied().collect();
        for id in ids {
            let Some(subscriber) = self.subscribers.get_mut(&id) else {
                continue;
            };
            match subscriber.pinged_at {
                Some(pinged_at) if now.saturating_duration_since(pinged_at) > self.stale_timeout => {
                    self.drop_subscriber(id, CloseReason::Stale);
                    continue;
                }
                Some(_) => {}
                None => subscriber.pinged_at = Some(now),
            }
            self.send(Body::Ping, id);
        }
    }

    /// How many viewers `session` has.
    #[must_use]
    pub fn subscriber_count(&self, session: Uuid) -> usize {
        self.subscribers
            .values()
            .filter(|subscriber| subscriber.session == session)
            .count()
    }

    /// Whether any viewer is subscribed at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.subscribers.is_empty()
    }

    /// Whether a viewer holds `session`'s presenter role, the fallback for work no viewer leading a pane takes.
    #[must_use]
    pub fn has_presenter(&self, session: Uuid) -> bool {
        self.grant.holder(session).is_some()
    }

    /// The token of the viewer holding `session`'s presenter role (upstream's `presenter(of:)`).
    #[must_use]
    pub fn presenter(&self, session: Uuid) -> Option<i64> {
        self.grant.holder(session).map(SubscriberId::generation)
    }

    /// What the hub's owner has to act on since the last take, in order.
    pub fn take_events(&mut self) -> Vec<HubEvent> {
        std::mem::take(&mut self.events)
    }

    fn send(&mut self, body: Body, id: SubscriberId) -> bool {
        let Some(subscriber) = self.subscribers.get_mut(&id) else {
            return false;
        };
        let frame = PresentationFrame {
            generation: id.0,
            rev: subscriber.revision,
            body: subscriber.decodable(body),
        };
        if !subscriber.sink.offer(&frame) {
            self.drop_subscriber(id, CloseReason::Stalled);
            return false;
        }
        subscriber.revision += 1;
        match frame.body {
            Body::Snapshot(snapshot) => {
                subscriber.mail = snapshot.mail;
                subscriber.companions = snapshot.companions;
                subscriber.lead_devices = snapshot.lead_devices.map(|devices| *devices).unwrap_or_default();
            }
            Body::Mail(mail) => subscriber.mail = Some(mail),
            Body::Companions(companions) => subscriber.companions = Some(companions),
            Body::LeadDevices(devices) => subscriber.lead_devices = devices,
            _ => {}
        }
        true
    }

    fn drop_subscriber(&mut self, id: SubscriberId, reason: CloseReason) {
        let Some(mut subscriber) = self.subscribers.remove(&id) else {
            return;
        };
        self.forget_layout_if_unwatched(subscriber.session);
        subscriber.sink.close(reason);
        self.release(id, subscriber.session);
    }

    fn forget_layout_if_unwatched(&mut self, session: Uuid) {
        if self.subscriber_count(session) == 0 {
            self.layouts.remove(&session);
        }
    }

    fn release(&mut self, id: SubscriberId, session: Uuid) {
        self.batches.remove(&id);
        let vacated = self.grant.release(id);
        self.events.push(HubEvent::OwnerLost { session, owner: id.0 });
        for session in vacated {
            self.announce_vacancy(session);
        }
        self.reroute_surfaces(session);
        self.publish_lead_devices(session);
    }

    // a refused mirror asks once per stream, so without this the role stays empty until a viewer reconnects
    fn announce_vacancy(&mut self, session: Uuid) {
        let mirrors: Vec<SubscriberId> = self
            .subscribers
            .iter()
            // one still taking its snapshot asks for the role after its hello anyway
            .filter(|(_, subscriber)| subscriber.session == session && subscriber.held.is_none())
            .filter(|(_, subscriber)| subscriber.kinds.iter().any(|kind| kind == PRESENTER_VACANT_KIND))
            .map(|(id, _)| *id)
            .collect();
        for id in mirrors {
            self.send(Body::PresenterVacant, id);
        }
    }

    fn shows(&self, id: SubscriberId, surface: Surface) -> bool {
        self.subscribers.get(&id).is_some_and(|subscriber| subscriber.presents) && self.can_show(id, surface)
    }

    fn can_show(&self, id: SubscriberId, surface: Surface) -> bool {
        match surface {
            Surface::Overlays => {
                !self.holder_supports(id, NO_OVERLAYS_KIND) && !self.holder_supports(id, ASKS_ONLY_KIND)
            }
            Surface::Pages => PAGE_KINDS.iter().all(|kind| self.holder_supports(id, kind)),
        }
    }

    fn wanted_holder(&self, session: Uuid, surface: Surface) -> Option<SubscriberId> {
        let presenter = self.grant.holder(session)?;
        if self.shows(presenter, surface) {
            return Some(presenter);
        }
        let eligible = |id: &SubscriberId| {
            self.subscribers
                .get(id)
                .is_some_and(|subscriber| subscriber.session == session)
                && self.shows(*id, surface)
        };
        // the current holder first, so a surface doesn't bounce between desktops as viewers come
        self.surfaces
            .holder(session, surface)
            .filter(eligible)
            .or_else(|| self.subscribers.keys().copied().find(eligible))
            .or(Some(presenter))
    }

    fn reroute_surfaces(&mut self, session: Uuid) {
        for surface in [Surface::Overlays, Surface::Pages] {
            let previous = self.surfaces.holder(session, surface);
            let wanted = self.wanted_holder(session, surface);
            if !self.surfaces.hand(session, surface, wanted) {
                continue;
            }
            if let Some(holder) = previous {
                self.events.push(HubEvent::SurfaceLost {
                    session,
                    surface,
                    holder,
                });
            }
            if wanted.is_some() {
                self.events.push(HubEvent::SurfaceGained(session, surface));
            }
        }
    }
}

fn held_frame(panes: &BTreeSet<Uuid>) -> PresentationHeldPanes {
    PresentationHeldPanes {
        panes: panes.iter().copied().collect(),
    }
}

/// The hello that answers a viewer's `hello`: the negotiated version, the kinds both sides speak, and the mode it asked
/// for, as presenter is offered only to a viewer that asked for it, so an older viewer stays a mirror.
fn answer_hello(hello: &PresentationHello) -> Result<PresentationHello, SubscribeError> {
    let version =
        negotiated_version(frames::VERSION, hello.version).ok_or(SubscribeError::UnsupportedVersion(hello.version))?;
    let kinds = SUPPORTED_KINDS
        .iter()
        .chain(OPT_IN_KINDS.iter())
        .filter(|kind| hello.kinds.iter().any(|theirs| theirs == *kind))
        .map(|kind| (*kind).to_owned())
        .collect();
    Ok(PresentationHello {
        version,
        kinds,
        mode: hello.mode,
        device: None,
    })
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::*;
    use crate::model::{AgentStatus, StatusShape};

    /// What a test sink saw, shared with the test.
    #[derive(Default)]
    struct Seen {
        frames: Vec<PresentationFrame>,
        closed: Option<CloseReason>,
        capacity: Option<usize>,
        finished: bool,
    }

    struct Sink(Rc<RefCell<Seen>>);

    impl PresentationSink for Sink {
        fn offer(&mut self, frame: &PresentationFrame) -> bool {
            let mut seen = self.0.borrow_mut();
            if seen.capacity.is_some_and(|capacity| seen.frames.len() >= capacity) {
                return false;
            }
            seen.frames.push(frame.clone());
            true
        }

        fn close(&mut self, reason: CloseReason) {
            self.0.borrow_mut().closed = Some(reason);
        }

        fn finish(&mut self, frame: &PresentationFrame) {
            let mut seen = self.0.borrow_mut();
            seen.frames.push(frame.clone());
            seen.finished = true;
        }
    }

    fn sink() -> (Box<dyn PresentationSink>, Rc<RefCell<Seen>>) {
        let seen = Rc::new(RefCell::new(Seen::default()));
        (Box::new(Sink(Rc::clone(&seen))), seen)
    }

    fn bodies(seen: &Rc<RefCell<Seen>>) -> Vec<Body> {
        seen.borrow().frames.iter().map(|frame| frame.body.clone()).collect()
    }

    fn hello(mode: PresentationMode) -> PresentationHello {
        PresentationHello {
            version: 1,
            kinds: vec!["status".to_owned(), "hud".to_owned(), "notify".to_owned()],
            mode,
            device: None,
        }
    }

    fn blocked() -> PresentationStatus {
        PresentationStatus {
            status: AgentStatus::Blocked,
            blink: false,
            color: None,
            shape: None,
            pane: None,
            changed_at: None,
            auto_reset: None,
            active_panes: None,
        }
    }

    fn hub() -> (PresentationHub, Rc<Cell<Instant>>) {
        let clock = Rc::new(Cell::new(Instant::now()));
        let reading = Rc::clone(&clock);
        (
            PresentationHub::new(Duration::from_secs(30), Box::new(move || reading.get())),
            clock,
        )
    }

    fn advance(clock: &Cell<Instant>, seconds: u64) {
        clock.set(clock.get() + Duration::from_secs(seconds));
    }

    fn subscribe(
        hub: &mut PresentationHub,
        session: Uuid,
        mode: PresentationMode,
    ) -> (SubscriberId, Rc<RefCell<Seen>>) {
        let (sink, seen) = sink();
        let id = hub
            .subscribe(session, &hello(mode), sink, |_| PresentationSnapshot::default())
            .unwrap();
        (id, seen)
    }

    fn gained(session: Uuid, surfaces: &[Surface]) -> Vec<HubEvent> {
        surfaces
            .iter()
            .map(|surface| HubEvent::SurfaceGained(session, *surface))
            .collect()
    }

    /// What a grant announces: the new presenter, then both surfaces it shows.
    fn granted(session: Uuid) -> Vec<HubEvent> {
        [vec![HubEvent::PresenterGranted(session)], gained(session, &BOTH)].concat()
    }

    fn lost(session: Uuid, surfaces: &[Surface], holder: SubscriberId) -> Vec<HubEvent> {
        surfaces
            .iter()
            .map(|surface| HubEvent::SurfaceLost {
                session,
                surface: *surface,
                holder,
            })
            .collect()
    }

    const BOTH: [Surface; 2] = [Surface::Overlays, Surface::Pages];

    fn owner_lost(session: Uuid, viewer: SubscriberId) -> HubEvent {
        HubEvent::OwnerLost {
            session,
            owner: viewer.generation(),
        }
    }

    fn work(session: Uuid, from: SubscriberId, body: Body) -> HubEvent {
        HubEvent::PresenterFrame {
            session,
            from: from.generation(),
            body: Box::new(body),
        }
    }

    fn ended_hello(mode: PresentationMode) -> PresentationHello {
        let mut hello = hello(mode);
        hello.kinds.push(ENDED_KIND.to_owned());
        hello
    }

    #[test]
    fn ending_a_session_finishes_its_viewers_with_ended_and_closes_an_older_one() {
        let (mut hub, _) = hub();
        let (session, other) = (Uuid::new_v4(), Uuid::new_v4());
        let (taker, taker_seen) = sink();
        let taker = hub
            .subscribe(session, &ended_hello(PresentationMode::Presenter), taker, |_| {
                PresentationSnapshot::default()
            })
            .unwrap();
        let (_, older_seen) = subscribe(&mut hub, session, PresentationMode::Mirror);
        let (_, bystander_seen) = subscribe(&mut hub, other, PresentationMode::Mirror);
        hub.receive(frame(taker, Body::PresenterAcquire), taker);
        hub.take_events();

        hub.end(&[session]);

        let last = taker_seen.borrow().frames.last().cloned().unwrap();
        assert_eq!(last.body, Body::Ended);
        assert_eq!(
            (last.generation, last.rev),
            (taker.generation(), 3),
            "after hello, snapshot and the grant"
        );
        assert!(taker_seen.borrow().finished && taker_seen.borrow().closed.is_none());
        assert_eq!(older_seen.borrow().closed, Some(CloseReason::Ended));
        assert!(!bodies(&older_seen).contains(&Body::Ended));
        assert_eq!(hub.subscriber_count(session), 0);
        assert!(!hub.has_presenter(session));
        assert!(hub.take_events().contains(&HubEvent::OwnerLost {
            session,
            owner: taker.generation()
        }));
        assert_eq!(hub.subscriber_count(other), 1);
        assert!(bystander_seen.borrow().closed.is_none());
    }

    #[test]
    fn a_hello_for_a_session_gone_is_answered_hello_then_ended_or_closed_bare() {
        let (mut hub, _) = hub();
        let (taker, seen) = sink();
        hub.answer_ended(&ended_hello(PresentationMode::Presenter), taker)
            .unwrap();
        let frames = seen.borrow().frames.clone();
        let [answer, ended] = frames.as_slice() else {
            panic!("hello then ended: {frames:?}");
        };
        let Body::Hello(answered) = &answer.body else {
            panic!("a hello first: {answer:?}");
        };
        assert!(answered.kinds.iter().any(|kind| kind == ENDED_KIND));
        assert_eq!((answer.rev, ended.rev, ended.generation), (0, 1, answer.generation));
        assert_eq!(ended.body, Body::Ended);
        assert!(seen.borrow().finished);

        let (older, seen) = sink();
        hub.answer_ended(&hello(PresentationMode::Presenter), older).unwrap();
        assert!(seen.borrow().frames.is_empty());
        assert_eq!(seen.borrow().closed, Some(CloseReason::Ended));

        let (unsupported, seen) = sink();
        let mut future = ended_hello(PresentationMode::Mirror);
        future.version = 0;
        assert!(hub.answer_ended(&future, unsupported).is_err());
        assert!(seen.borrow().frames.is_empty());
        assert!(hub.is_empty());
    }

    struct OfferOnlySink(Rc<RefCell<Seen>>);

    impl PresentationSink for OfferOnlySink {
        fn offer(&mut self, frame: &PresentationFrame) -> bool {
            self.0.borrow_mut().frames.push(frame.clone());
            true
        }

        fn close(&mut self, reason: CloseReason) {
            self.0.borrow_mut().closed = Some(reason);
        }
    }

    #[test]
    fn the_default_finish_offers_the_ended_frame_then_closes_the_stream() {
        let (mut hub, _) = hub();
        let seen = Rc::new(RefCell::new(Seen::default()));
        hub.answer_ended(
            &ended_hello(PresentationMode::Mirror),
            Box::new(OfferOnlySink(Rc::clone(&seen))),
        )
        .unwrap();
        assert_eq!(bodies(&seen).last(), Some(&Body::Ended));
        assert_eq!(seen.borrow().closed, Some(CloseReason::Ended));
    }

    fn frame(id: SubscriberId, body: Body) -> PresentationFrame {
        PresentationFrame {
            generation: id.generation(),
            rev: 0,
            body,
        }
    }

    #[test]
    fn subscribe_answers_hello_then_the_snapshot_before_any_delta() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (sink, seen) = sink();
        let snapshot = PresentationSnapshot {
            status: Some(blocked()),
            ..PresentationSnapshot::default()
        };
        let state = snapshot.clone();
        hub.subscribe(session, &hello(PresentationMode::Mirror), sink, move |_| state)
            .unwrap();
        hub.publish(&Body::Status(None), session);
        assert_eq!(
            bodies(&seen),
            vec![
                Body::Hello(hello(PresentationMode::Mirror)),
                Body::Snapshot(snapshot),
                Body::Status(None)
            ]
        );
    }

    #[test]
    fn a_change_made_while_the_snapshot_is_taken_lands_after_it() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (sink, seen) = sink();
        hub.subscribe(session, &hello(PresentationMode::Mirror), sink, |hub| {
            hub.publish(&Body::Status(Some(blocked())), session);
            PresentationSnapshot::default()
        })
        .unwrap();
        assert_eq!(
            bodies(&seen),
            vec![
                Body::Hello(hello(PresentationMode::Mirror)),
                Body::Snapshot(PresentationSnapshot::default()),
                Body::Status(Some(blocked()))
            ]
        );
    }

    #[test]
    fn revisions_are_monotonic_within_one_generation() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (_, seen) = subscribe(&mut hub, session, PresentationMode::Mirror);
        hub.publish(&Body::Status(Some(blocked())), session);
        hub.publish(&Body::Hud(None), session);
        let frames = &seen.borrow().frames;
        assert!(frames.iter().all(|frame| frame.generation == frames[0].generation));
        assert_eq!(
            frames.iter().map(|frame| frame.rev).collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
    }

    #[test]
    fn a_second_subscriber_to_one_session_gets_its_own_generation() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (_, first) = subscribe(&mut hub, session, PresentationMode::Mirror);
        let (_, second) = subscribe(&mut hub, session, PresentationMode::Mirror);
        hub.publish(&Body::Status(Some(blocked())), session);
        assert_ne!(
            first.borrow().frames[0].generation,
            second.borrow().frames[0].generation
        );
        assert_eq!(bodies(&first).last(), Some(&Body::Status(Some(blocked()))));
        assert_eq!(bodies(&second).last(), Some(&Body::Status(Some(blocked()))));
        assert_eq!(hub.subscriber_count(session), 2);
    }

    #[test]
    fn a_publish_for_another_session_reaches_nobody() {
        let (mut hub, _) = hub();
        let (_, seen) = subscribe(&mut hub, Uuid::new_v4(), PresentationMode::Mirror);
        hub.publish(&Body::Status(Some(blocked())), Uuid::new_v4());
        assert_eq!(seen.borrow().frames.len(), 2);
    }

    #[test]
    fn a_full_queue_disconnects_that_subscriber_only() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (stalled_sink, stalled) = sink();
        stalled.borrow_mut().capacity = Some(2);
        hub.subscribe(session, &hello(PresentationMode::Mirror), stalled_sink, |_| {
            PresentationSnapshot::default()
        })
        .unwrap();
        let (_, healthy) = subscribe(&mut hub, session, PresentationMode::Mirror);
        hub.publish(&Body::Status(Some(blocked())), session);
        assert_eq!(stalled.borrow().closed, Some(CloseReason::Stalled));
        assert_eq!(healthy.borrow().closed, None);
        assert_eq!(bodies(&healthy).last(), Some(&Body::Status(Some(blocked()))));
        assert_eq!(hub.subscriber_count(session), 1);
    }

    #[test]
    fn unsubscribe_releases_the_subscriber() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (id, seen) = subscribe(&mut hub, session, PresentationMode::Mirror);
        hub.unsubscribe(id);
        hub.publish(&Body::Status(Some(blocked())), session);
        assert_eq!(seen.borrow().frames.len(), 2);
        assert_eq!(seen.borrow().closed, None);
        assert_eq!(hub.subscriber_count(session), 0);
    }

    #[test]
    fn a_new_subscriber_receives_a_return_to_the_previous_layout() {
        for stale_heartbeat in [false, true] {
            let (mut hub, clock) = hub();
            let session = Uuid::new_v4();
            let primary = Uuid::new_v4();
            let initial = PresentationLayout {
                panes: vec![primary],
                primary,
                axis: None,
                shown: false,
                scratch: None,
                scratch_shown: None,
            };
            let changed = PresentationLayout {
                panes: vec![primary, Uuid::new_v4()],
                primary,
                axis: Some("vertical".to_owned()),
                shown: true,
                scratch: None,
                scratch_shown: None,
            };
            let (first_sink, first) = sink();
            let layout = initial.clone();
            let id = hub
                .subscribe(session, &hello(PresentationMode::Mirror), first_sink, move |_| {
                    PresentationSnapshot {
                        layout: Some(layout),
                        ..PresentationSnapshot::default()
                    }
                })
                .unwrap();
            if stale_heartbeat {
                hub.heartbeat();
                advance(&clock, 31);
                hub.heartbeat();
                assert_eq!(first.borrow().closed, Some(CloseReason::Stale));
            } else {
                hub.unsubscribe(id);
            }
            assert_eq!(hub.subscriber_count(session), 0);
            hub.publish_layout(changed.clone(), session);
            let (next_sink, next) = sink();
            let snapshot = PresentationSnapshot {
                layout: Some(changed),
                ..PresentationSnapshot::default()
            };
            let state = snapshot.clone();
            hub.subscribe(session, &hello(PresentationMode::Mirror), next_sink, move |_| state)
                .unwrap();
            assert_eq!(bodies(&next).last(), Some(&Body::Snapshot(snapshot)));
            hub.publish_layout(initial.clone(), session);
            assert_eq!(bodies(&next).last(), Some(&Body::Layout(initial)));
            assert_eq!(next.borrow().frames.len(), 3);
        }
    }

    #[test]
    fn the_answer_advertises_only_kinds_both_sides_speak() {
        let (mut hub, _) = hub();
        let (sink, seen) = sink();
        let asked = PresentationHello {
            version: 1,
            kinds: vec!["notify".to_owned(), "overlay.request".to_owned(), "status".to_owned()],
            mode: PresentationMode::Presenter,
            device: None,
        };
        hub.subscribe(Uuid::new_v4(), &asked, sink, |_| PresentationSnapshot::default())
            .unwrap();
        assert_eq!(
            bodies(&seen).first(),
            Some(&Body::Hello(PresentationHello {
                version: 1,
                kinds: vec!["status".to_owned(), "notify".to_owned()],
                mode: PresentationMode::Presenter,
                device: None,
            }))
        );
    }

    fn shapes_hello() -> PresentationHello {
        let mut hello = hello(PresentationMode::Mirror);
        hello.kinds.push(STATUS_SHAPES_KIND.to_owned());
        hello
    }

    fn shaped(shape: Option<StatusShape>) -> PresentationStatus {
        PresentationStatus {
            blink: true,
            color: Some("#ff8800".to_owned()),
            shape,
            pane: Some(frames::PresentationPane::Scratch),
            auto_reset: None,
            changed_at: Some(42.0),
            ..blocked()
        }
    }

    fn checkmark_hello() -> PresentationHello {
        let mut hello = shapes_hello();
        hello.kinds.push(STATUS_CHECKMARK_KIND.to_owned());
        hello
    }

    /// Upstream's `oneStatusReachesEachViewerWithOnlyAShapeItDecodes`, over every shape: a viewer with neither kind
    /// gets the original six, one with `status.shapes` the expanded set, one with both kinds every shape.
    #[test]
    fn one_status_reaches_each_viewer_with_only_a_shape_it_decodes() {
        for shape in StatusShape::ALL {
            let (mut hub, _) = hub();
            let session = Uuid::new_v4();
            let (legacy, older) = sink();
            let (shapes, expanded) = sink();
            let (current, newest) = sink();
            hub.subscribe(session, &hello(PresentationMode::Mirror), legacy, |_| {
                PresentationSnapshot::default()
            })
            .unwrap();
            hub.subscribe(session, &shapes_hello(), shapes, |_| PresentationSnapshot::default())
                .unwrap();
            hub.subscribe(session, &checkmark_hello(), current, |_| {
                PresentationSnapshot::default()
            })
            .unwrap();
            hub.publish(&Body::Status(Some(shaped(Some(shape)))), session);

            let in_expanded = StatusShape::EXPANDED.contains(&shape);
            assert_eq!(bodies(&newest).last(), Some(&Body::Status(Some(shaped(Some(shape))))));
            assert_eq!(
                bodies(&expanded).last(),
                Some(&Body::Status(Some(shaped(in_expanded.then_some(shape))))),
                "{shape:?}"
            );
            assert_eq!(
                bodies(&older).last(),
                Some(&Body::Status(Some(shaped(shape.is_original().then_some(shape))))),
                "{shape:?}"
            );
            let line = frames::encode(older.borrow().frames.last().unwrap()).unwrap();
            let line = String::from_utf8(line).unwrap();
            assert_eq!(
                line.contains(&format!("\"{}\"", shape.wire_name())),
                shape.is_original(),
                "{line}"
            );
            let line = frames::encode(expanded.borrow().frames.last().unwrap()).unwrap();
            let line = String::from_utf8(line).unwrap();
            assert_eq!(
                line.contains(&format!("\"{}\"", shape.wire_name())),
                in_expanded,
                "{line}"
            );
        }
    }

    /// Upstream's `aViewerWithoutTheCheckmarkKindGetsTheSnapshotAndAHeldDeltaWithoutTheCheckmark`.
    #[test]
    fn a_viewer_without_the_checkmark_kind_gets_the_snapshot_and_a_held_delta_without_the_checkmark() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (sink, seen) = sink();
        let snapshot = PresentationSnapshot {
            status: Some(shaped(Some(StatusShape::Checkmark))),
            context: Some("build".to_owned()),
            ..PresentationSnapshot::default()
        };
        hub.subscribe(session, &shapes_hello(), sink, |hub| {
            hub.publish(&Body::Status(Some(shaped(Some(StatusShape::Bolt)))), session);
            snapshot
        })
        .unwrap();
        let expected = PresentationSnapshot {
            status: Some(shaped(None)),
            context: Some("build".to_owned()),
            ..PresentationSnapshot::default()
        };
        assert_eq!(
            bodies(&seen),
            vec![
                Body::Hello(shapes_hello()),
                Body::Snapshot(expected),
                Body::Status(Some(shaped(Some(StatusShape::Bolt))))
            ]
        );
    }

    /// Upstream's `aViewerAdvertisingTheCheckmarkKindGetsTheSnapshotUnchanged`.
    #[test]
    fn a_viewer_advertising_the_checkmark_kind_gets_the_snapshot_unchanged() {
        let (mut hub, _) = hub();
        let (sink, seen) = sink();
        let snapshot = PresentationSnapshot {
            status: Some(shaped(Some(StatusShape::Checkmark))),
            ..PresentationSnapshot::default()
        };
        let state = snapshot.clone();
        hub.subscribe(Uuid::new_v4(), &checkmark_hello(), sink, move |_| state)
            .unwrap();
        assert_eq!(
            bodies(&seen),
            vec![Body::Hello(checkmark_hello()), Body::Snapshot(snapshot)]
        );
        assert!(SUPPORTED_KINDS.contains(&STATUS_CHECKMARK_KIND));
    }

    /// The checkmark kind alone names the checkmark and no shape beyond the original six (upstream's
    /// `acceptedShapes`, a union over the kinds).
    #[test]
    fn the_checkmark_kind_alone_adds_only_the_checkmark() {
        let kinds = [STATUS_CHECKMARK_KIND.to_owned()];
        let decoded: Vec<StatusShape> = StatusShape::ALL
            .into_iter()
            .filter(|shape| decodes_shape(&kinds, *shape))
            .collect();
        let mut expected = StatusShape::ORIGINAL.to_vec();
        expected.push(StatusShape::Checkmark);
        assert_eq!(decoded, expected);
    }

    /// Upstream's `aViewerWithoutTheShapesKindGetsTheSnapshotAndAHeldDeltaWithoutANewShape`.
    #[test]
    fn a_viewer_without_the_shapes_kind_gets_the_snapshot_and_a_held_delta_without_a_new_shape() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (sink, seen) = sink();
        let snapshot = PresentationSnapshot {
            status: Some(shaped(Some(StatusShape::Bolt))),
            context: Some("build".to_owned()),
            ..PresentationSnapshot::default()
        };
        hub.subscribe(session, &hello(PresentationMode::Mirror), sink, |hub| {
            hub.publish(&Body::Status(Some(shaped(Some(StatusShape::Seal)))), session);
            snapshot
        })
        .unwrap();
        let expected = PresentationSnapshot {
            status: Some(shaped(None)),
            context: Some("build".to_owned()),
            ..PresentationSnapshot::default()
        };
        assert_eq!(
            bodies(&seen),
            vec![
                Body::Hello(hello(PresentationMode::Mirror)),
                Body::Snapshot(expected),
                Body::Status(Some(shaped(None)))
            ]
        );
    }

    /// Upstream's `aViewerAdvertisingTheShapesKindGetsTheSnapshotUnchanged`.
    #[test]
    fn a_viewer_advertising_the_shapes_kind_gets_the_snapshot_unchanged() {
        let (mut hub, _) = hub();
        let (sink, seen) = sink();
        let snapshot = PresentationSnapshot {
            status: Some(shaped(Some(StatusShape::TriangleDown))),
            ..PresentationSnapshot::default()
        };
        let state = snapshot.clone();
        hub.subscribe(Uuid::new_v4(), &shapes_hello(), sink, move |_| state)
            .unwrap();
        assert_eq!(
            bodies(&seen),
            vec![Body::Hello(shapes_hello()), Body::Snapshot(snapshot)]
        );
        assert!(SUPPORTED_KINDS.contains(&STATUS_SHAPES_KIND));
    }

    /// Upstream's `aNegotiatedKindReachesOnlyAPresenterThatAdvertisedIt`.
    #[test]
    fn a_negotiated_kind_reaches_only_a_presenter_that_advertised_it() {
        for advertised in [true, false] {
            let (mut hub, _) = hub();
            let session = Uuid::new_v4();
            let (sink, seen) = sink();
            let mut kinds = vec!["status".to_owned()];
            if advertised {
                kinds.push("sound".to_owned());
            }
            let asked = PresentationHello {
                version: 1,
                kinds,
                mode: PresentationMode::Presenter,
                device: None,
            };
            let id = hub
                .subscribe(session, &asked, sink, |_| PresentationSnapshot::default())
                .unwrap();
            hub.receive(frame(id, Body::PresenterAcquire), id);
            let owner = hub.presenter(session).unwrap();
            let sound = Body::Sound(crate::remote::frames::PresentationSound {
                name: Some("Glass".to_owned()),
            });
            // an ask kind is not negotiated, so every presenter is sent it, though none advertised it
            let ask = Body::AskDismiss(crate::remote::frames::PresentationAskRef {
                id: "a1".to_owned(),
                owner: 1,
                offer: None,
            });
            assert_eq!(hub.supports("sound", owner), advertised);
            assert!(
                !hub.supports("ask.dismiss", owner),
                "a kind outside the supported list is never advertised"
            );
            assert_eq!(hub.send_to_owner(sound.clone(), owner), advertised);
            assert!(hub.send_to_owner(ask.clone(), owner));
            assert_eq!(bodies(&seen).contains(&sound), advertised);
            assert_eq!(bodies(&seen).last(), Some(&ask));
            assert!(
                seen.borrow().closed.is_none(),
                "a refused kind does not drop the presenter"
            );
        }
    }

    /// Upstream's `supportReflectsTheViewersOwnHello`: each viewer's support is its own hello's, a presenter or not.
    #[test]
    fn support_reflects_the_viewers_own_hello() {
        for advertised in [true, false] {
            let (mut hub, _) = hub();
            let session = Uuid::new_v4();
            let (own_sink, seen) = sink();
            let kinds: Vec<String> = if advertised {
                vec!["status".to_owned(), ASK_FORM_KIND.to_owned()]
            } else {
                vec!["status".to_owned()]
            };
            let asked = PresentationHello {
                version: 1,
                kinds: kinds.clone(),
                mode: PresentationMode::Presenter,
                device: None,
            };
            let id = hub
                .subscribe(session, &asked, own_sink, |_| PresentationSnapshot::default())
                .unwrap();
            let (other_sink, _) = sink();
            let other_hello = PresentationHello {
                version: 1,
                kinds: vec!["status".to_owned(), ASK_FORM_KIND.to_owned()],
                mode: PresentationMode::Presenter,
                device: None,
            };
            let other = hub
                .subscribe(session, &other_hello, other_sink, |_| PresentationSnapshot::default())
                .unwrap();

            assert_eq!(hub.supports(ASK_FORM_KIND, id.generation()), advertised);
            assert!(hub.supports(ASK_FORM_KIND, other.generation()));
            assert_eq!(
                bodies(&seen).first(),
                Some(&Body::Hello(PresentationHello {
                    version: 1,
                    kinds,
                    mode: PresentationMode::Presenter,
                    device: None,
                }))
            );
        }
    }

    fn companions_hello() -> PresentationHello {
        PresentationHello {
            version: 1,
            kinds: vec!["status".to_owned(), COMPANIONS_KIND.to_owned()],
            mode: PresentationMode::Mirror,
            device: None,
        }
    }

    fn companions(ids: &[Uuid]) -> PresentationCompanions {
        PresentationCompanions {
            members: ids
                .iter()
                .map(|id| frames::PresentationCompanionMember {
                    id: *id,
                    kind: frames::CompanionMemberKind::Terminal,
                })
                .collect(),
        }
    }

    fn companions_snapshot(ids: &[Uuid]) -> PresentationSnapshot {
        PresentationSnapshot {
            companions: Some(companions(ids)),
            ..PresentationSnapshot::default()
        }
    }

    /// Upstream's `companionsGoOnlyToAViewerListingTheKind`.
    #[test]
    fn companions_go_only_to_a_viewer_listing_the_kind() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (following, followed) = sink();
        let (older, old) = sink();
        hub.subscribe(session, &companions_hello(), following, |_| companions_snapshot(&[]))
            .unwrap();
        hub.subscribe(session, &hello(PresentationMode::Mirror), older, |_| {
            companions_snapshot(&[])
        })
        .unwrap();
        let child = Uuid::new_v4();

        hub.publish_companions(&companions(&[child]), session);

        assert_eq!(bodies(&followed).last(), Some(&Body::Companions(companions(&[child]))));
        assert_eq!(bodies(&old).len(), 2);
    }

    /// Upstream's `companionsPublishedWhileTheSnapshotIsTakenLandOnlyForAViewerListingTheKind`.
    #[test]
    fn companions_published_while_the_snapshot_is_taken_land_only_for_a_viewer_listing_the_kind() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let child = Uuid::new_v4();
        let (following, followed) = sink();
        let (older, old) = sink();
        hub.subscribe(session, &companions_hello(), following, |hub| {
            hub.publish_companions(&companions(&[child]), session);
            companions_snapshot(&[])
        })
        .unwrap();
        hub.subscribe(session, &hello(PresentationMode::Mirror), older, |hub| {
            hub.publish_companions(&companions(&[child]), session);
            companions_snapshot(&[])
        })
        .unwrap();

        assert_eq!(
            bodies(&followed)[1..],
            [
                Body::Snapshot(companions_snapshot(&[])),
                Body::Companions(companions(&[child]))
            ]
        );
        assert_eq!(bodies(&old).len(), 2);
    }

    /// Upstream's `aCompanionListAViewerAlreadyHasSendsNothing`.
    #[test]
    fn a_companion_list_a_viewer_already_has_sends_nothing() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let child = Uuid::new_v4();
        let (own, seen) = sink();
        hub.subscribe(session, &companions_hello(), own, |hub| {
            hub.publish_companions(&companions(&[child]), session);
            companions_snapshot(&[child])
        })
        .unwrap();
        hub.publish_companions(&companions(&[child]), session);
        assert_eq!(bodies(&seen).len(), 2);

        hub.publish_companions(&companions(&[]), session);
        hub.publish_companions(&companions(&[]), session);

        assert_eq!(bodies(&seen)[2..], [Body::Companions(companions(&[]))]);
    }

    /// Upstream's `anObserversHelloIsAgreedAndItIsFinishedWithEnded`.
    #[test]
    fn an_observers_hello_is_agreed_and_it_is_finished_with_ended() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (own, seen) = sink();
        let observer = PresentationHello {
            version: 1,
            kinds: crate::remote::client::OBSERVER_KINDS.map(str::to_owned).to_vec(),
            mode: PresentationMode::Mirror,
            device: None,
        };
        hub.subscribe(session, &observer, own, |_| PresentationSnapshot::default())
            .unwrap();

        hub.end(&[session]);

        let Some(Body::Hello(answer)) = bodies(&seen).first().cloned() else {
            panic!("no hello")
        };
        let agreed: HashSet<&String> = answer.kinds.iter().collect();
        assert_eq!(agreed, observer.kinds.iter().collect());
        assert_eq!(answer.mode, PresentationMode::Mirror);
        assert_eq!(bodies(&seen).last(), Some(&Body::Ended));
        assert!(seen.borrow().finished);
    }

    fn mail(count: usize, pane: Uuid) -> PresentationMail {
        PresentationMail::counted([(pane, count)])
    }

    fn mails(seen: &Rc<RefCell<Seen>>) -> Vec<Option<PresentationMail>> {
        bodies(seen)
            .into_iter()
            .filter_map(|body| match body {
                Body::Mail(mail) => Some(Some(mail)),
                Body::Snapshot(snapshot) => Some(snapshot.mail),
                _ => None,
            })
            .collect()
    }

    /// Upstream's `anUnchangedMailMapSendsNothing` and `everyViewerConvergesWhenOneSubscribesBetweenAnAckAndANewSend`.
    #[test]
    fn each_viewer_gets_only_counts_that_differ_from_its_last() {
        let (mut hub, _) = hub();
        let (session, pane) = (Uuid::new_v4(), Uuid::new_v4());
        let (_, early) = subscribe(&mut hub, session, PresentationMode::Mirror);
        hub.publish_mail(&mail(1, pane), session);
        hub.publish_mail(&mail(1, pane), session);
        let (late_sink, late) = sink();
        hub.subscribe(session, &hello(PresentationMode::Mirror), late_sink, |_| {
            PresentationSnapshot {
                mail: Some(mail(0, pane)),
                ..PresentationSnapshot::default()
            }
        })
        .unwrap();
        hub.publish_mail(&mail(2, pane), session);
        hub.publish_mail(&mail(0, pane), session);
        hub.publish_mail(&mail(0, pane), Uuid::new_v4());
        assert_eq!(
            mails(&early),
            [None, Some(mail(1, pane)), Some(mail(2, pane)), Some(mail(0, pane))]
        );
        assert_eq!(
            mails(&late),
            [Some(mail(0, pane)), Some(mail(2, pane)), Some(mail(0, pane))]
        );
    }

    /// Upstream's `mailPublishedWhileTheSnapshotIsTakenLandsAfterIt`.
    #[test]
    fn mail_published_while_the_snapshot_is_taken_lands_after_it() {
        let (mut hub, _) = hub();
        let (session, pane) = (Uuid::new_v4(), Uuid::new_v4());
        let (sink, seen) = sink();
        hub.subscribe(session, &hello(PresentationMode::Mirror), sink, |hub| {
            hub.publish_mail(&mail(4, pane), session);
            PresentationSnapshot::default()
        })
        .unwrap();
        let kinds: Vec<String> = bodies(&seen).iter().map(|body| body.kind().to_owned()).collect();
        assert_eq!(kinds, ["hello", "snapshot", "mail"]);
        assert_eq!(mails(&seen), [None, Some(mail(4, pane))]);
    }

    #[test]
    fn the_kinds_follow_upstreams_order() {
        // upstream's, with this build's loopback forward, companion pages, page detach, typed keys, the vacancy, the end
        // and the name before the page kinds, and the pick kinds closing the list
        assert_eq!(
            SUPPORTED_KINDS,
            [
                "status",
                "hud",
                "notify",
                "message",
                "mail",
                "context",
                "info",
                "layout",
                "sound",
                "ask.form",
                "ask.other",
                "overlay.points",
                "page.content",
                "page.document",
                "page.pdf",
                "page.links",
                "status.shapes",
                "status.checkmark",
                "link.click",
                "link.snapshot",
                "pending.snapshot",
                "job.token",
                "page.tunnel",
                "page.tunnel.names",
                "companion.page",
                "page.detached",
                "page.text",
                "page.files",
                "page.expand",
                "page.accept",
                "status.clear",
                "restart.respawn",
                "pane.input",
                "presenter.vacant",
                "lead.report",
                "offer.id",
                "ended",
                "companions",
                "progress",
                "job.progress",
                "lead.device",
                "view.report",
                "question.held",
                "name",
                "page.request",
                "page.rejected",
                "page.close",
                "page.closed",
                "page.command",
                "page.state",
                "pick.request",
                "pick.resolve",
                "pick.rejected",
                "pick.dismiss"
            ]
        );
    }

    #[test]
    fn progress_published_while_the_snapshot_is_taken_reaches_only_a_viewer_listing_the_kind() {
        let progress = Body::Progress(crate::remote::frames::PresentationProgress {
            pane: Uuid::nil(),
            state: None,
            percent: None,
            remaining: 0.0,
        });
        let listing = |kinds: &[&str]| PresentationHello {
            kinds: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
            ..hello(PresentationMode::Mirror)
        };
        for (kinds, expected) in [(&["status"][..], 2), (&["status", PROGRESS_KIND][..], 3)] {
            let (mut hub, _) = hub();
            let session = Uuid::new_v4();
            let (sink, seen) = sink();
            hub.subscribe(session, &listing(kinds), sink, |hub| {
                hub.publish(&progress, session);
                PresentationSnapshot::default()
            })
            .unwrap();
            assert_eq!(bodies(&seen).len(), expected, "{kinds:?}");
        }
    }

    /// An opt-in kind is published, held and sent only to a viewer whose hello listed it, and the answer echoes it.
    #[test]
    fn an_opt_in_kind_reaches_only_a_viewer_that_listed_it() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (older, older_seen) = subscribe(&mut hub, session, PresentationMode::Mirror);
        assert!(!hub.watched_for(AGENT_KIND, session));
        let agent = Body::Agent(crate::remote::frames::PresentationAgent {
            pane: crate::remote::frames::PresentationPane::Scratch,
            agent: None,
            conversation_id: None,
        });
        let (sink, seen) = sink();
        let asked = PresentationHello {
            version: 1,
            kinds: vec![AGENT_KIND.to_owned(), "status".to_owned()],
            mode: PresentationMode::Mirror,
            device: None,
        };
        let published = agent.clone();
        let id = hub
            .subscribe(session, &asked, sink, move |hub| {
                // published while the snapshot is taken: held for the viewer that listed it alone
                hub.publish(&published, session);
                PresentationSnapshot::default()
            })
            .unwrap();
        assert!(hub.watched_for(AGENT_KIND, session));
        assert!(!hub.watched_for(AGENT_KIND, Uuid::new_v4()));
        assert_eq!(
            bodies(&seen),
            vec![
                Body::Hello(PresentationHello {
                    kinds: vec!["status".to_owned(), AGENT_KIND.to_owned()],
                    ..asked
                }),
                Body::Snapshot(PresentationSnapshot::default()),
                agent.clone(),
            ]
        );
        hub.publish(&agent, session);
        assert!(hub.send_to(agent.clone(), id));
        assert!(!hub.send_to(agent.clone(), older), "not listed");
        assert!(hub.send_to(Body::Status(None), older), "a kind that is not opt-in");
        assert_eq!(bodies(&seen).len(), 5);
        assert_eq!(
            bodies(&older_seen).iter().map(Body::kind).collect::<Vec<_>>(),
            ["hello", "snapshot", "status"]
        );
    }

    #[test]
    fn a_peer_with_no_usable_version_is_refused() {
        let (mut hub, _) = hub();
        let (sink, seen) = sink();
        let old = PresentationHello {
            version: 0,
            kinds: Vec::new(),
            mode: PresentationMode::Mirror,
            device: None,
        };
        assert_eq!(
            hub.subscribe(Uuid::new_v4(), &old, sink, |_| PresentationSnapshot::default()),
            Err(SubscribeError::UnsupportedVersion(0))
        );
        assert!(seen.borrow().frames.is_empty());
    }

    #[test]
    fn a_heartbeat_pings_and_an_ack_keeps_the_subscriber_alive() {
        let (mut hub, clock) = hub();
        let (id, seen) = subscribe(&mut hub, Uuid::new_v4(), PresentationMode::Mirror);
        advance(&clock, 20);
        hub.heartbeat();
        hub.receive(frame(id, Body::Ack), id);
        advance(&clock, 20);
        hub.heartbeat();
        assert_eq!(bodies(&seen).iter().filter(|body| **body == Body::Ping).count(), 2);
        assert_eq!(seen.borrow().closed, None);
    }

    #[test]
    fn a_missed_ack_past_the_stale_timeout_closes_the_subscriber() {
        let (mut hub, clock) = hub();
        let session = Uuid::new_v4();
        let (_, seen) = subscribe(&mut hub, session, PresentationMode::Mirror);
        advance(&clock, 20);
        hub.heartbeat();
        advance(&clock, 20);
        hub.heartbeat();
        assert_eq!(seen.borrow().closed, None);
        advance(&clock, 11);
        hub.heartbeat();
        assert_eq!(seen.borrow().closed, Some(CloseReason::Stale));
        assert_eq!(hub.subscriber_count(session), 0);
    }

    // regression: a heartbeat late past the stale timeout dropped viewers it had never given a ping to answer
    #[test]
    fn a_long_gap_between_heartbeats_leaves_the_viewer_a_ping_to_answer() {
        let (mut hub, clock) = hub();
        let (id, seen) = subscribe(&mut hub, Uuid::new_v4(), PresentationMode::Mirror);
        advance(&clock, 60);
        hub.heartbeat();
        assert_eq!(seen.borrow().closed, None);
        hub.receive(frame(id, Body::Ack), id);
        advance(&clock, 60);
        hub.heartbeat();
        assert_eq!(seen.borrow().closed, None);
        assert_eq!(bodies(&seen).iter().filter(|body| **body == Body::Ping).count(), 2);
    }

    #[test]
    fn a_ping_from_the_viewer_is_answered_and_another_generation_ignored() {
        let (mut hub, _) = hub();
        let (id, seen) = subscribe(&mut hub, Uuid::new_v4(), PresentationMode::Mirror);
        let mut stale = frame(id, Body::Ping);
        stale.generation += 1;
        hub.receive(stale, id);
        assert_eq!(seen.borrow().frames.len(), 2);
        hub.receive(frame(id, Body::Ping), id);
        assert_eq!(bodies(&seen).last(), Some(&Body::Ack));
    }

    // MARK: - the presenter grant (upstream's `PresenterGrantTests`)

    #[test]
    fn the_first_acquire_is_granted_and_a_second_viewer_is_refused_and_keeps_mirroring() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (first, first_seen) = subscribe(&mut hub, session, PresentationMode::Presenter);
        let (second, second_seen) = subscribe(&mut hub, session, PresentationMode::Presenter);
        assert_eq!(hub.presenter(session), None);
        hub.receive(frame(first, Body::PresenterAcquire), first);
        hub.receive(frame(second, Body::PresenterAcquire), second);
        assert_eq!(bodies(&first_seen).last(), Some(&Body::PresenterGranted));
        assert_eq!(bodies(&second_seen).last(), Some(&Body::PresenterRefused));
        assert!(hub.has_presenter(session));
        assert_eq!(hub.presenter(session), Some(first.generation()));
        assert_eq!(hub.take_events(), granted(session), "only the new holder is announced");
        hub.publish(&Body::Status(None), session);
        assert_eq!(bodies(&second_seen).last(), Some(&Body::Status(None)), "still mirrors");
        // a repeated acquire never preempts the holder, and the holder's own repeat is granted again
        hub.receive(frame(second, Body::PresenterAcquire), second);
        hub.receive(frame(first, Body::PresenterAcquire), first);
        assert_eq!(bodies(&second_seen).last(), Some(&Body::PresenterRefused));
        assert_eq!(bodies(&first_seen).last(), Some(&Body::PresenterGranted));
        assert_eq!(hub.presenter(session), Some(first.generation()));
        assert!(hub.take_events().is_empty(), "a repeat grants nothing new");
        // the role freed, the next acquire is a new holder again
        hub.unsubscribe(first);
        hub.receive(frame(second, Body::PresenterAcquire), second);
        assert_eq!(
            hub.take_events(),
            [
                vec![owner_lost(session, first)],
                lost(session, &BOTH, first),
                granted(session)
            ]
            .concat()
        );
        assert_eq!(hub.presenter(session), Some(second.generation()));
    }

    fn vacancy_hello() -> PresentationHello {
        PresentationHello {
            version: 1,
            kinds: vec!["status".to_owned(), PRESENTER_VACANT_KIND.to_owned()],
            mode: PresentationMode::Presenter,
            device: None,
        }
    }

    fn subscribe_vacancy(hub: &mut PresentationHub, session: Uuid) -> (SubscriberId, Rc<RefCell<Seen>>) {
        let (sink, seen) = sink();
        let id = hub
            .subscribe(session, &vacancy_hello(), sink, |_| PresentationSnapshot::default())
            .unwrap();
        (id, seen)
    }

    #[test]
    fn a_closed_stream_tells_the_mirrors_that_speak_it_the_role_is_vacant() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (presenter, _) = subscribe_vacancy(&mut hub, session);
        let (mirror, mirror_seen) = subscribe_vacancy(&mut hub, session);
        let (_, older_seen) = subscribe(&mut hub, session, PresentationMode::Presenter);
        let (_, elsewhere_seen) = subscribe_vacancy(&mut hub, Uuid::new_v4());
        hub.receive(frame(presenter, Body::PresenterAcquire), presenter);
        hub.receive(frame(mirror, Body::PresenterAcquire), mirror);

        hub.unsubscribe(presenter);
        hub.receive(frame(mirror, Body::PresenterAcquire), mirror);

        assert_eq!(
            bodies(&mirror_seen)[bodies(&mirror_seen).len() - 3..],
            [Body::PresenterRefused, Body::PresenterVacant, Body::PresenterGranted]
        );
        assert!(
            !bodies(&older_seen).contains(&Body::PresenterVacant),
            "an older mirror waits for its reconnect"
        );
        assert!(!bodies(&elsewhere_seen).contains(&Body::PresenterVacant));
        assert_eq!(hub.grant.holder(session), Some(mirror));
    }

    #[test]
    fn the_first_mirror_to_ask_after_a_vacancy_wins() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (presenter, _) = subscribe_vacancy(&mut hub, session);
        let (first, first_seen) = subscribe_vacancy(&mut hub, session);
        let (second, second_seen) = subscribe_vacancy(&mut hub, session);
        for id in [presenter, first, second] {
            hub.receive(frame(id, Body::PresenterAcquire), id);
        }
        hub.unsubscribe(presenter);
        hub.take_events();

        hub.receive(frame(second, Body::PresenterAcquire), second);
        hub.receive(frame(first, Body::PresenterAcquire), first);

        assert_eq!(bodies(&second_seen).last(), Some(&Body::PresenterGranted));
        assert_eq!(bodies(&first_seen).last(), Some(&Body::PresenterRefused));
        assert_eq!(hub.take_events()[0], HubEvent::PresenterGranted(session));
    }

    #[test]
    fn a_mirror_leaving_announces_no_vacancy() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (presenter, presenter_seen) = subscribe_vacancy(&mut hub, session);
        let (mirror, _) = subscribe_vacancy(&mut hub, session);
        hub.receive(frame(presenter, Body::PresenterAcquire), presenter);

        hub.unsubscribe(mirror);

        assert!(!bodies(&presenter_seen).contains(&Body::PresenterVacant));
    }

    #[test]
    fn a_stalled_presenter_is_dropped_and_the_mirrors_are_told_the_role_is_vacant() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (presenter, presenter_seen) = subscribe_vacancy(&mut hub, session);
        let (_, mirror_seen) = subscribe_vacancy(&mut hub, session);
        hub.receive(frame(presenter, Body::PresenterAcquire), presenter);
        let sent = presenter_seen.borrow().frames.len();
        presenter_seen.borrow_mut().capacity = Some(sent);

        hub.send_to_owner(Body::Status(None), presenter.generation());

        assert_eq!(presenter_seen.borrow().closed, Some(CloseReason::Stalled));
        assert!(!hub.has_presenter(session));
        assert_eq!(bodies(&mirror_seen).last(), Some(&Body::PresenterVacant));
    }

    #[test]
    fn a_viewer_still_taking_its_snapshot_gets_no_vacancy_before_its_hello() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (presenter, _) = subscribe_vacancy(&mut hub, session);
        hub.receive(frame(presenter, Body::PresenterAcquire), presenter);
        let (sink, seen) = sink();
        hub.subscribe(session, &vacancy_hello(), sink, |hub| {
            hub.unsubscribe(presenter);
            PresentationSnapshot::default()
        })
        .unwrap();

        assert!(matches!(bodies(&seen)[0], Body::Hello(_)));
        assert!(!bodies(&seen).contains(&Body::PresenterVacant));
    }

    /// A grant whose answer stalls the viewer drops it at once: the role is lost, never announced as gained.
    #[test]
    fn a_grant_the_viewer_cannot_take_is_not_announced() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (id, seen) = subscribe(&mut hub, session, PresentationMode::Presenter);
        let sent = seen.borrow().frames.len();
        seen.borrow_mut().capacity = Some(sent);
        hub.receive(frame(id, Body::PresenterAcquire), id);
        assert_eq!(hub.take_events(), vec![owner_lost(session, id)]);
        assert!(!hub.has_presenter(session));
    }

    #[test]
    fn a_closed_stream_or_a_missed_heartbeat_revokes_the_role() {
        for stale in [false, true] {
            let (mut hub, clock) = hub();
            let session = Uuid::new_v4();
            let (id, _) = subscribe(&mut hub, session, PresentationMode::Presenter);
            hub.receive(frame(id, Body::PresenterAcquire), id);
            assert_eq!(hub.take_events(), granted(session));
            if stale {
                hub.heartbeat();
                advance(&clock, 31);
                hub.heartbeat();
            } else {
                hub.unsubscribe(id);
            }
            assert!(!hub.has_presenter(session));
            assert!(!hub.is_connected(id.generation()));
            assert_eq!(
                hub.take_events(),
                [vec![owner_lost(session, id)], lost(session, &BOTH, id)].concat()
            );
        }
    }

    #[test]
    fn each_session_has_its_own_presenter() {
        let (mut hub, _) = hub();
        let (one, two) = (Uuid::new_v4(), Uuid::new_v4());
        let (first, first_seen) = subscribe(&mut hub, one, PresentationMode::Presenter);
        let (second, second_seen) = subscribe(&mut hub, two, PresentationMode::Presenter);
        hub.receive(frame(first, Body::PresenterAcquire), first);
        hub.receive(frame(second, Body::PresenterAcquire), second);
        assert_eq!(bodies(&first_seen).last(), Some(&Body::PresenterGranted));
        assert_eq!(bodies(&second_seen).last(), Some(&Body::PresenterGranted));
        assert!(hub.send_to_owner(Body::Ping, hub.presenter(one).unwrap()));
        assert_eq!(bodies(&first_seen).last(), Some(&Body::Ping));
        assert_eq!(bodies(&second_seen).last(), Some(&Body::PresenterGranted));
    }

    /// Upstream's `anAnswerEchoingAnotherViewersOwnerIsDropped`: an ask or pick answer reaches the owner only from the
    /// viewer whose token it echoes, with that token.
    #[test]
    fn an_answer_echoing_another_viewers_owner_is_dropped() {
        use crate::remote::frames::{PresentationAskRef, PresentationPickRef};
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (owner, _) = subscribe(&mut hub, session, PresentationMode::Presenter);
        let (other, _) = subscribe(&mut hub, session, PresentationMode::Mirror);
        hub.take_events();
        let rejected = Body::AskRejected(PresentationAskRef {
            id: "a".to_owned(),
            owner: owner.generation(),
            offer: None,
        });
        let picked = Body::PickRejected(PresentationPickRef {
            id: "k".to_owned(),
            owner: owner.generation(),
            offer: None,
        });
        for body in [&rejected, &picked] {
            hub.receive(frame(other, body.clone()), other);
            hub.receive(frame(owner, body.clone()), owner);
        }
        assert_eq!(
            hub.take_events(),
            vec![work(session, owner, rejected), work(session, owner, picked)]
        );
    }

    /// Upstream's `anOverlayOrPageAnswerArrivesWithItsSender` and `aPageResultReachesTheHostWithItsSender`: the owner
    /// decides whether the sender holds the overlay or page a report names, so every report arrives with its sender.
    #[test]
    fn an_overlay_or_page_answer_arrives_with_its_sender() {
        use crate::remote::frames::{PresentationOverlayChange, PresentationPageChange};
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (presenter, _) = subscribe(&mut hub, session, PresentationMode::Presenter);
        let (mirror, _) = subscribe(&mut hub, session, PresentationMode::Mirror);
        hub.receive(frame(presenter, Body::PresenterAcquire), presenter);
        hub.take_events();
        let closed = Body::OverlayClosed(PresentationOverlayChange::job("j1"));
        // this build's detach goes the same way
        let detached = Body::PageDetached(PresentationPageChange::page("p1"));
        let page_closed = Body::PageClosed(PresentationPageChange::page("p1"));
        hub.receive(frame(mirror, closed.clone()), mirror);
        hub.receive(frame(mirror, detached.clone()), mirror);
        hub.receive(frame(presenter, page_closed.clone()), presenter);
        assert_eq!(
            hub.take_events(),
            vec![
                work(session, mirror, closed),
                work(session, mirror, detached),
                work(session, presenter, page_closed)
            ]
        );
    }

    /// Upstream's `clearsSeenAndClicksComeFromTheHolderOrALeader`: a click, a clear and a seen reach the owner from the
    /// presenter or a viewer leading a pane, never from a bystander.
    #[test]
    fn clears_seen_and_clicks_come_from_the_holder_or_a_leader() {
        use crate::remote::frames::PresentationLinkClick;
        use crate::remote::status_clear::{PresentationClearReason, PresentationSeen, PresentationStatusClear};
        let (mut hub, _) = hub();
        let (holder, _) = viewer(&mut hub, &lead_hello());
        let (leader, _) = viewer(&mut hub, &lead_hello());
        let (bystander, _) = viewer(&mut hub, &lead_hello());
        hub.receive(frame(holder, Body::PresenterAcquire), holder);
        report(&mut hub, leader, &[RIGHT]);
        hub.take_events();
        let bodies = [
            Body::StatusSeen(PresentationSeen {
                reason: Some(PresentationClearReason::Select),
            }),
            Body::StatusClear(PresentationStatusClear {
                reason: Some(PresentationClearReason::Manual),
                pane: None,
            }),
            Body::LinkClick(PresentationLinkClick::new(
                "a.md",
                RIGHT,
                crate::persist::settings::LinkOpenMode::Overlay,
            )),
        ];
        let mut expected = Vec::new();
        for body in bodies {
            for viewer in [holder, leader, bystander] {
                hub.receive(frame(viewer, body.clone()), viewer);
            }
            expected.push(work(LEAD_SESSION, holder, body.clone()));
            expected.push(work(LEAD_SESSION, leader, body));
        }
        assert_eq!(hub.take_events(), expected);
    }

    /// A page frame is a negotiated kind: only a presenter listing it is sent one.
    #[test]
    fn a_page_request_reaches_only_a_presenter_listing_the_page_kinds() {
        use crate::remote::frames::PresentationPageChange;
        for listed in [true, false] {
            let (mut hub, _) = hub();
            let session = Uuid::new_v4();
            let (sink, _) = sink();
            let mut kinds = vec!["status".to_owned()];
            if listed {
                kinds.extend(PAGE_KINDS.iter().map(|kind| (*kind).to_owned()));
            }
            let asked = PresentationHello {
                version: 1,
                kinds,
                mode: PresentationMode::Presenter,
                device: None,
            };
            let id = hub
                .subscribe(session, &asked, sink, |_| PresentationSnapshot::default())
                .unwrap();
            hub.receive(frame(id, Body::PresenterAcquire), id);
            let owner = id.generation();
            assert_eq!(PAGE_KINDS.iter().all(|kind| hub.supports(kind, owner)), listed);
            let close = Body::PageClose(PresentationPageChange::page("p1"));
            assert_eq!(hub.send_to_owner(close, owner), listed);
        }
    }

    // MARK: - who shows a session's overlays and pages (this build's extension)

    #[derive(Clone, Copy)]
    enum Shows {
        Nothing,
        Overlays,
        Both,
    }

    fn attach(
        hub: &mut PresentationHub,
        session: Uuid,
        mode: PresentationMode,
        shows: Shows,
    ) -> (SubscriberId, Rc<RefCell<Seen>>) {
        let (sink, seen) = sink();
        let mut kinds = vec!["status".to_owned()];
        match shows {
            Shows::Nothing => kinds.push(NO_OVERLAYS_KIND.to_owned()),
            Shows::Overlays => {}
            Shows::Both => kinds.extend(PAGE_KINDS.iter().map(|kind| (*kind).to_owned())),
        }
        let asked = PresentationHello {
            version: 1,
            kinds,
            mode,
            device: None,
        };
        let id = hub
            .subscribe(session, &asked, sink, |_| PresentationSnapshot::default())
            .unwrap();
        hub.receive(frame(id, Body::PresenterAcquire), id);
        (id, seen)
    }

    fn holders(hub: &PresentationHub, session: Uuid) -> [Option<SubscriberId>; 2] {
        BOTH.map(|surface| hub.surface_holder(surface, session))
    }

    fn moved(session: Uuid, from: SubscriberId) -> Vec<HubEvent> {
        BOTH.iter()
            .flat_map(|surface| [lost(session, &[*surface], from), gained(session, &[*surface])].concat())
            .collect()
    }

    struct Beside {
        hub: PresentationHub,
        session: Uuid,
        phone: SubscriberId,
        desktop: SubscriberId,
        desktop_seen: Rc<RefCell<Seen>>,
        later: SubscriberId,
    }

    fn beside() -> Beside {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (phone, _) = attach(&mut hub, session, PresentationMode::Presenter, Shows::Nothing);
        attach(&mut hub, session, PresentationMode::Mirror, Shows::Both);
        let (desktop, desktop_seen) = attach(&mut hub, session, PresentationMode::Presenter, Shows::Both);
        let (later, _) = attach(&mut hub, session, PresentationMode::Presenter, Shows::Both);
        hub.take_events();
        Beside {
            hub,
            session,
            phone,
            desktop,
            desktop_seen,
            later,
        }
    }

    #[test]
    fn a_phone_presenter_keeps_the_role_and_leaves_overlays_and_pages_to_a_desktop_beside_it() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (phone, _) = attach(&mut hub, session, PresentationMode::Presenter, Shows::Nothing);
        assert_eq!(holders(&hub, session), [Some(phone); 2]);
        attach(&mut hub, session, PresentationMode::Mirror, Shows::Both);
        assert_eq!(
            holders(&hub, session),
            [Some(phone); 2],
            "a viewer that asked to mirror is handed nothing"
        );
        assert_eq!(hub.take_events(), granted(session));
        let (desktop, desktop_seen) = attach(&mut hub, session, PresentationMode::Presenter, Shows::Both);
        assert_eq!(bodies(&desktop_seen).last(), Some(&Body::PresenterRefused));
        assert!(hub.supports("status", phone.generation()));
        assert!(!hub.supports(PAGE_KINDS[0], phone.generation()));
        assert_eq!(holders(&hub, session), [Some(desktop); 2]);
        assert!(hub.supports(PAGE_KINDS[0], desktop.generation()));
        assert_eq!(hub.take_events(), moved(session, phone));
    }

    /// Upstream keeps a desktop presenter's program overlays on it, web views or not; only its pages, which it would
    /// refuse, go to a desktop beside it that shows them.
    #[test]
    fn a_desktop_presenter_without_web_views_keeps_its_overlays() {
        use crate::remote::frames::PresentationOverlayChange;
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (bare, bare_seen) = attach(&mut hub, session, PresentationMode::Presenter, Shows::Overlays);
        assert_eq!(holders(&hub, session), [Some(bare); 2]);
        assert!(!hub.supports(PAGE_KINDS[0], bare.generation()));
        hub.take_events();
        let (desktop, desktop_seen) = attach(&mut hub, session, PresentationMode::Presenter, Shows::Both);
        assert_eq!(holders(&hub, session), [Some(bare), Some(desktop)]);
        assert_eq!(
            hub.take_events(),
            [
                lost(session, &[Surface::Pages], bare),
                gained(session, &[Surface::Pages])
            ]
            .concat()
        );
        assert_eq!(
            hub.route_surface(Surface::Overlays, session, None),
            Some(bare.generation())
        );
        assert_eq!(
            hub.route_surface(Surface::Pages, session, None),
            Some(desktop.generation())
        );
        let close = Body::OverlayClose(PresentationOverlayChange::job("j1"));
        assert!(hub.send_to_owner(close.clone(), bare.generation()));
        assert_eq!(bodies(&bare_seen).last(), Some(&close));
        assert_ne!(bodies(&desktop_seen).last(), Some(&close));
    }

    /// With no viewer leading the pane, page work routes to the viewer showing pages and asks to the presenter.
    #[test]
    fn page_work_goes_to_the_surface_holder_and_asks_to_the_presenter() {
        let Beside {
            hub,
            session,
            phone,
            desktop,
            ..
        } = beside();
        assert_eq!(
            hub.route_surface(Surface::Pages, session, None),
            Some(desktop.generation())
        );
        assert_eq!(hub.route(session, None), Some(phone.generation()));
    }

    /// The overlays and pages move on when their viewer goes, back to the presenter after the last, and go with it;
    /// each loss names the viewer that held them.
    #[test]
    fn the_surfaces_move_on_when_their_viewer_goes() {
        let Beside {
            mut hub,
            session,
            phone,
            desktop,
            later,
            ..
        } = beside();
        hub.unsubscribe(desktop);
        assert_eq!(holders(&hub, session), [Some(later); 2]);
        assert_eq!(
            hub.take_events(),
            [vec![owner_lost(session, desktop)], moved(session, desktop)].concat()
        );
        hub.unsubscribe(later);
        assert_eq!(holders(&hub, session), [Some(phone); 2]);
        assert_eq!(
            hub.take_events(),
            [vec![owner_lost(session, later)], moved(session, later)].concat()
        );
        hub.unsubscribe(phone);
        assert_eq!(holders(&hub, session), [None; 2]);
        assert_eq!(
            hub.take_events(),
            [vec![owner_lost(session, phone)], lost(session, &BOTH, phone)].concat()
        );
    }

    /// The phone leaving takes the role, so the desktop that stays loses what it showed, and the loss names it.
    #[test]
    fn the_presenter_leaving_takes_the_surfaces_from_a_desktop_that_stays() {
        let Beside {
            mut hub,
            session,
            phone,
            desktop,
            ..
        } = beside();
        hub.unsubscribe(phone);
        assert_eq!(holders(&hub, session), [None; 2]);
        assert_eq!(
            hub.take_events(),
            [vec![owner_lost(session, phone)], lost(session, &BOTH, desktop)].concat()
        );
    }

    /// A desktop's answer to the close of a page it was told to drop is taken, also while it holds no pages, so it never
    /// ends that page handed back to it; its next close of the page counts.
    #[test]
    fn the_answer_to_a_dropped_page_never_reaches_the_page_handed_back() {
        use crate::remote::frames::PresentationPageChange;
        let Beside {
            mut hub,
            session,
            phone,
            desktop,
            desktop_seen,
            ..
        } = beside();
        assert!(hub.drop_page_replica("p1".to_owned(), desktop.generation()));
        assert_eq!(
            bodies(&desktop_seen).last(),
            Some(&Body::PageClose(PresentationPageChange {
                reason: Some(PresentationPageChange::CHANNEL_LOST.to_owned()),
                ..PresentationPageChange::page("p1")
            }))
        );
        hub.unsubscribe(phone);
        let closed = Body::PageClosed(PresentationPageChange::page("p1"));
        hub.receive(frame(desktop, closed.clone()), desktop);
        attach(&mut hub, session, PresentationMode::Presenter, Shows::Nothing);
        assert_eq!(hub.surface_holder(Surface::Pages, session), Some(desktop));
        hub.take_events();

        hub.receive(frame(desktop, closed.clone()), desktop);
        assert_eq!(hub.take_events(), vec![work(session, desktop, closed)]);
    }

    /// A presenter that shows pages keeps them whoever attaches after it.
    #[test]
    fn a_presenter_showing_pages_keeps_them() {
        let (mut hub, _) = hub();
        let session = Uuid::new_v4();
        let (desktop, _) = attach(&mut hub, session, PresentationMode::Presenter, Shows::Both);
        attach(&mut hub, session, PresentationMode::Presenter, Shows::Both);
        attach(&mut hub, session, PresentationMode::Presenter, Shows::Nothing);
        assert_eq!(holders(&hub, session), [Some(desktop); 2]);
        assert_eq!(hub.take_events(), granted(session));
    }

    // MARK: - routing by the pane lead (upstream's #1012 `PresentationHubTests`)

    const LEAD_SESSION: Uuid = Uuid::from_u128(0x5E55);
    const LEFT: Uuid = Uuid::from_u128(0x1EF7);
    const RIGHT: Uuid = Uuid::from_u128(0x219E);

    fn lead_hello() -> PresentationHello {
        PresentationHello {
            version: 1,
            kinds: vec!["status".to_owned(), "sound".to_owned(), LEAD_REPORT_KIND.to_owned()],
            mode: PresentationMode::Presenter,
            device: None,
        }
    }

    fn split_snapshot() -> PresentationSnapshot {
        PresentationSnapshot {
            layout: Some(PresentationLayout {
                panes: vec![LEFT, RIGHT],
                primary: LEFT,
                axis: Some("horizontal".to_owned()),
                shown: true,
                scratch: None,
                scratch_shown: None,
            }),
            ..PresentationSnapshot::default()
        }
    }

    fn viewer(hub: &mut PresentationHub, hello: &PresentationHello) -> (SubscriberId, Rc<RefCell<Seen>>) {
        viewer_of(hub, LEAD_SESSION, hello)
    }

    fn viewer_of(
        hub: &mut PresentationHub,
        session: Uuid,
        hello: &PresentationHello,
    ) -> (SubscriberId, Rc<RefCell<Seen>>) {
        let (sink, seen) = sink();
        let id = hub.subscribe(session, hello, sink, |_| split_snapshot()).unwrap();
        (id, seen)
    }

    fn report(hub: &mut PresentationHub, viewer: SubscriberId, leaders: &[Uuid]) {
        let report = crate::remote::frames::PresentationLeadReport {
            leaders: leaders.to_vec(),
        };
        hub.receive(frame(viewer, Body::LeadReport(report)), viewer);
    }

    #[test]
    fn a_pane_routes_to_the_viewer_leading_it() {
        let (mut hub, _) = hub();
        let (first, _) = viewer(&mut hub, &lead_hello());
        let (second, _) = viewer(&mut hub, &lead_hello());
        report(&mut hub, first, &[LEFT]);
        report(&mut hub, second, &[RIGHT]);
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), Some(first.generation()));
        assert_eq!(hub.route(LEAD_SESSION, Some(RIGHT)), Some(second.generation()));
        assert_eq!(
            hub.take_events(),
            vec![HubEvent::LeadReport(LEAD_SESSION), HubEvent::LeadReport(LEAD_SESSION)]
        );
    }

    #[test]
    fn session_wide_work_routes_to_the_primary_panes_leader() {
        let (mut hub, _) = hub();
        let (first, _) = viewer(&mut hub, &lead_hello());
        let (second, _) = viewer(&mut hub, &lead_hello());
        report(&mut hub, second, &[LEFT]);
        report(&mut hub, first, &[RIGHT]);
        assert_eq!(hub.route(LEAD_SESSION, None), Some(second.generation()));
    }

    #[test]
    fn an_unclaimed_pane_falls_to_the_grant_holder() {
        let (mut hub, _) = hub();
        let (holder, _) = viewer(&mut hub, &lead_hello());
        let (leader, _) = viewer(&mut hub, &lead_hello());
        hub.receive(frame(holder, Body::PresenterAcquire), holder);
        report(&mut hub, leader, &[RIGHT]);
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), Some(holder.generation()));
        assert_eq!(hub.route(LEAD_SESSION, None), Some(holder.generation()));
        assert_eq!(hub.route(LEAD_SESSION, Some(RIGHT)), Some(leader.generation()));
    }

    #[test]
    fn nothing_routes_without_a_claim_or_a_grant() {
        let (mut hub, _) = hub();
        viewer(&mut hub, &lead_hello());
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), None);
        assert_eq!(hub.route(LEAD_SESSION, None), None);
    }

    #[test]
    fn a_report_from_a_viewer_that_did_not_negotiate_the_kind_is_ignored() {
        let (mut hub, _) = hub();
        let (older, _) = viewer(&mut hub, &hello(PresentationMode::Presenter));
        report(&mut hub, older, &[LEFT]);
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), None);
        assert!(hub.take_events().is_empty());
    }

    #[test]
    fn an_empty_report_clears_the_viewers_claims() {
        let (mut hub, _) = hub();
        let (first, _) = viewer(&mut hub, &lead_hello());
        report(&mut hub, first, &[LEFT, RIGHT]);
        report(&mut hub, first, &[]);
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), None);
        assert_eq!(hub.route(LEAD_SESSION, Some(RIGHT)), None);
    }

    #[test]
    fn a_dropped_viewers_claims_vanish() {
        let (mut hub, _) = hub();
        let (first, _) = viewer(&mut hub, &lead_hello());
        report(&mut hub, first, &[LEFT]);
        hub.unsubscribe(first);
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), None);
    }

    #[test]
    fn a_withdrawn_claim_leaves_the_pane_with_the_older_claimant() {
        let (mut hub, _) = hub();
        let (first, _) = viewer(&mut hub, &lead_hello());
        let (second, _) = viewer(&mut hub, &lead_hello());
        report(&mut hub, second, &[LEFT]);
        report(&mut hub, first, &[LEFT]);
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), Some(first.generation()));
        report(&mut hub, first, &[]);
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), Some(second.generation()));
    }

    #[test]
    fn claims_stay_within_their_session() {
        let (mut hub, _) = hub();
        let other = Uuid::new_v4();
        let (id, _) = viewer_of(&mut hub, other, &lead_hello());
        report(&mut hub, id, &[LEFT]);
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), None);
        assert_eq!(hub.route(other, Some(LEFT)), Some(id.generation()));
    }

    /// This build's surfaces: a viewer leading the pane takes its pages and overlays only when it shows them, and a
    /// phone leading one leaves them to the viewer showing the session's.
    #[test]
    fn surface_work_routes_to_the_leader_only_when_it_shows_that_surface() {
        let (mut hub, _) = hub();
        let mut desktop_hello = lead_hello();
        desktop_hello
            .kinds
            .extend(PAGE_KINDS.iter().map(|kind| (*kind).to_owned()));
        let mut phone_hello = lead_hello();
        phone_hello.kinds.push(NO_OVERLAYS_KIND.to_owned());
        let (desktop, _) = viewer(&mut hub, &desktop_hello);
        let (phone, _) = viewer(&mut hub, &phone_hello);
        let (leader, _) = viewer(&mut hub, &desktop_hello);
        hub.receive(frame(desktop, Body::PresenterAcquire), desktop);
        report(&mut hub, phone, &[LEFT]);
        report(&mut hub, leader, &[RIGHT]);
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), Some(phone.generation()));
        for surface in BOTH {
            assert_eq!(
                hub.route_surface(surface, LEAD_SESSION, Some(LEFT)),
                Some(desktop.generation())
            );
            assert_eq!(
                hub.route_surface(surface, LEAD_SESSION, Some(RIGHT)),
                Some(leader.generation())
            );
        }
    }

    /// A claim is the viewer's own report, so a mirror leading a pane takes its overlays and pages as upstream's
    /// `route` gives it its work; a mirror that leads nothing never holds a surface.
    #[test]
    fn a_mirror_leading_a_pane_takes_its_surface_work() {
        let (mut hub, _) = hub();
        let mut mirror_hello = lead_hello();
        mirror_hello.mode = PresentationMode::Mirror;
        mirror_hello
            .kinds
            .extend(PAGE_KINDS.iter().map(|kind| (*kind).to_owned()));
        let (presenter, _) = viewer(&mut hub, &lead_hello());
        let (mirror, _) = viewer(&mut hub, &mirror_hello);
        hub.receive(frame(presenter, Body::PresenterAcquire), presenter);
        assert_eq!(
            hub.route_surface(Surface::Overlays, LEAD_SESSION, Some(LEFT)),
            Some(presenter.generation())
        );
        report(&mut hub, mirror, &[LEFT]);
        for surface in BOTH {
            assert_eq!(
                hub.route_surface(surface, LEAD_SESSION, Some(LEFT)),
                Some(mirror.generation()),
                "{surface:?}"
            );
        }
    }

    #[test]
    fn a_send_to_an_owner_reaches_that_viewer_alone() {
        let (mut hub, _) = hub();
        let (first, first_seen) = viewer(&mut hub, &lead_hello());
        let (_, second_seen) = viewer(&mut hub, &lead_hello());
        let sound = Body::Sound(crate::remote::frames::PresentationSound { name: None });
        assert!(hub.send_to_owner(sound.clone(), first.generation()));
        assert_eq!(bodies(&first_seen).last(), Some(&sound));
        assert!(!bodies(&second_seen).contains(&sound));
    }

    #[test]
    fn a_send_to_a_gone_owner_or_of_an_unlisted_kind_is_refused() {
        let (mut hub, _) = hub();
        let (gone, _) = viewer(&mut hub, &lead_hello());
        let (older, _) = viewer(&mut hub, &hello(PresentationMode::Presenter));
        hub.unsubscribe(gone);
        let sound = Body::Sound(crate::remote::frames::PresentationSound { name: None });
        assert!(!hub.send_to_owner(sound.clone(), gone.generation()));
        assert!(!hub.send_to_owner(sound, older.generation()));
        assert!(!hub.is_connected(gone.generation()));
        assert!(hub.is_connected(older.generation()));
        assert!(hub.supports("status", older.generation()));
        assert!(!hub.supports("sound", older.generation()));
    }

    #[test]
    fn every_dropped_viewer_reports_the_loss_of_its_own_work() {
        let (mut hub, _) = hub();
        let (holder, _) = viewer(&mut hub, &lead_hello());
        let (other, _) = viewer(&mut hub, &lead_hello());
        hub.receive(frame(holder, Body::PresenterAcquire), holder);
        hub.take_events();
        hub.unsubscribe(other);
        hub.unsubscribe(holder);
        let lost: Vec<HubEvent> = hub
            .take_events()
            .into_iter()
            .filter(|event| matches!(event, HubEvent::OwnerLost { .. }))
            .collect();
        assert_eq!(
            lost,
            vec![owner_lost(LEAD_SESSION, other), owner_lost(LEAD_SESSION, holder)]
        );
    }

    #[test]
    fn a_session_batch_commits_each_viewers_share_on_its_own() {
        let (mut hub, _) = hub();
        let mut held_hello = lead_hello();
        held_hello.kinds.extend(HELD_KINDS.map(str::to_owned));
        let (first, first_seen) = viewer(&mut hub, &held_hello);
        let (second, second_seen) = viewer(&mut hub, &held_hello);
        let (older, older_seen) = viewer(&mut hub, &lead_hello());
        let (_, idle_seen) = viewer(&mut hub, &held_hello);
        let (elsewhere, elsewhere_seen) = viewer_of(&mut hub, Uuid::new_v4(), &held_hello);
        let sound = Body::Sound(crate::remote::frames::PresentationSound { name: None });
        let glass = Body::Sound(crate::remote::frames::PresentationSound {
            name: Some("Glass".to_owned()),
        });
        let idle_before = idle_seen.borrow().frames.len();
        hub.open_batch(LEAD_SESSION);
        hub.send_to_owner(sound.clone(), first.generation());
        hub.send_to_owner(glass.clone(), second.generation());
        hub.send_to_owner(sound.clone(), elsewhere.generation());
        hub.send_to_owner(sound.clone(), older.generation());
        assert!(!bodies(&first_seen).contains(&sound));
        assert_eq!(bodies(&older_seen).last(), Some(&sound));
        hub.commit_batch(LEAD_SESSION);
        assert_eq!(committed(&first_seen), std::slice::from_ref(&sound));
        assert_eq!(committed(&second_seen), [glass]);
        assert_eq!(idle_seen.borrow().frames.len(), idle_before);
        assert_eq!(bodies(&elsewhere_seen).last(), Some(&sound));
        assert_eq!(bodies(&older_seen).last(), Some(&sound));
    }

    fn committed(seen: &Rc<RefCell<Seen>>) -> Vec<Body> {
        let bodies = bodies(seen);
        assert_eq!(bodies.last(), Some(&Body::PendingCommit));
        let mut batch = frames::PendingBatch::default();
        for body in &bodies {
            if let Body::PendingChunk(chunk) = body {
                batch.add(chunk);
            }
        }
        batch.commit().unwrap()
    }

    // MARK: - devices, view reports and the terminal look (upstream's `PresentationDeviceTests` and
    // `PresentationHubTests`, #1179, #1186, #1250 and #1251)

    fn device_hello(device: Option<&str>, kinds: &[&str]) -> PresentationHello {
        let mut hello = lead_hello();
        hello.device = device.map(str::to_owned);
        hello.kinds.extend(kinds.iter().map(|kind| (*kind).to_owned()));
        hello
    }

    fn device_maps(seen: &Rc<RefCell<Seen>>) -> Vec<Vec<(Uuid, PresentationDevice)>> {
        bodies(seen)
            .into_iter()
            .filter_map(|body| match body {
                Body::LeadDevices(devices) => Some(devices.devices().into_iter().collect()),
                _ => None,
            })
            .collect()
    }

    fn snapshot_of(seen: &Rc<RefCell<Seen>>) -> PresentationSnapshot {
        bodies(seen)
            .into_iter()
            .find_map(|body| match body {
                Body::Snapshot(snapshot) => Some(snapshot),
                _ => None,
            })
            .unwrap()
    }

    const IPHONE: PresentationDevice = PresentationDevice::Iphone;
    const ANDROID: PresentationDevice = PresentationDevice::Android;

    #[test]
    fn a_report_names_the_device_one_time_to_the_viewers_that_list_the_kind() {
        let (mut hub, _) = hub();
        let (_, watcher) = viewer(&mut hub, &device_hello(None, &[LEAD_DEVICE_KIND]));
        let (_, older) = viewer(&mut hub, &lead_hello());
        let (phone, _) = viewer(&mut hub, &device_hello(Some("iphone"), &[]));
        report(&mut hub, phone, &[LEFT]);
        report(&mut hub, phone, &[LEFT]);
        assert_eq!(hub.lead_device(LEAD_SESSION, LEFT), Some(IPHONE));
        assert_eq!(hub.lead_device(LEAD_SESSION, RIGHT), None);
        assert_eq!(device_maps(&watcher), [vec![(LEFT, IPHONE)]]);
        assert!(device_maps(&older).is_empty());

        let (_, joining) = viewer(&mut hub, &device_hello(None, &[LEAD_DEVICE_KIND]));
        let devices = snapshot_of(&joining).lead_devices.unwrap().devices();
        assert_eq!(devices.into_iter().collect::<Vec<_>>(), [(LEFT, IPHONE)]);
        assert!(device_maps(&joining).is_empty(), "the snapshot had it");
        let (_, late) = viewer(&mut hub, &lead_hello());
        assert_eq!(snapshot_of(&late).lead_devices, None);

        report(&mut hub, phone, &[]);
        assert_eq!(device_maps(&watcher), [vec![(LEFT, IPHONE)], vec![]]);
        assert_eq!(device_maps(&joining), [vec![]]);
    }

    #[test]
    fn each_pane_names_its_newest_leaders_device_until_that_viewer_goes() {
        let (mut hub, _) = hub();
        let (desktop, watcher) = viewer(&mut hub, &device_hello(None, &[LEAD_DEVICE_KIND]));
        let (iphone, _) = viewer(&mut hub, &device_hello(Some("iphone"), &[]));
        let (android, _) = viewer(&mut hub, &device_hello(Some("android"), &[]));
        report(&mut hub, iphone, &[LEFT]);
        report(&mut hub, android, &[RIGHT]);
        report(&mut hub, desktop, &[LEFT]);
        report(&mut hub, desktop, &[]);
        hub.unsubscribe(iphone);
        assert_eq!(
            device_maps(&watcher),
            [
                vec![(LEFT, IPHONE)],
                vec![(LEFT, IPHONE), (RIGHT, ANDROID)],
                vec![(RIGHT, ANDROID)],
                vec![(LEFT, IPHONE), (RIGHT, ANDROID)],
                vec![(RIGHT, ANDROID)],
            ]
        );
    }

    #[test]
    fn a_stalled_viewer_dropped_by_the_map_leaves_the_others_on_the_final_one() {
        let (mut hub, _) = hub();
        let (stalled, stalled_seen) = viewer(&mut hub, &device_hello(Some("iphone"), &[LEAD_DEVICE_KIND]));
        let (_, watcher) = viewer(&mut hub, &device_hello(None, &[LEAD_DEVICE_KIND]));
        let (android, _) = viewer(&mut hub, &device_hello(Some("android"), &[]));
        report(&mut hub, stalled, &[LEFT]);
        let taken = stalled_seen.borrow().frames.len();
        stalled_seen.borrow_mut().capacity = Some(taken);
        report(&mut hub, android, &[RIGHT]);
        assert_eq!(stalled_seen.borrow().closed, Some(CloseReason::Stalled));
        assert_eq!(device_maps(&watcher).last(), Some(&vec![(RIGHT, ANDROID)]));
    }

    #[test]
    fn an_unknown_device_and_a_desktop_name_none() {
        let (mut hub, _) = hub();
        let (_, watcher) = viewer(&mut hub, &device_hello(None, &[LEAD_DEVICE_KIND]));
        for device in [None, Some("toaster")] {
            let (id, _) = viewer(&mut hub, &device_hello(device, &[]));
            report(&mut hub, id, &[LEFT]);
            assert_eq!(hub.lead_device(LEAD_SESSION, LEFT), None);
        }
        assert!(device_maps(&watcher).is_empty());
    }

    fn view(hub: &mut PresentationHub, viewer: SubscriberId, panes: &[Uuid], in_use: Option<bool>) {
        let report = crate::remote::frames::PresentationViewReport {
            panes: panes.to_vec(),
            in_use,
        };
        hub.receive(frame(viewer, Body::ViewReport(report)), viewer);
    }

    #[test]
    fn a_view_report_counts_until_it_is_replaced_or_old() {
        let (mut hub, clock) = hub();
        let (id, _) = viewer(&mut hub, &device_hello(None, &[VIEW_REPORT_KIND]));
        view(&mut hub, id, &[LEFT], Some(true));
        assert!(hub.viewed(LEAD_SESSION, LEFT) && hub.viewer_in_use());
        assert!(!hub.viewed(LEAD_SESSION, RIGHT) && !hub.viewed(Uuid::new_v4(), LEFT));
        view(&mut hub, id, &[RIGHT], Some(false));
        assert!(!hub.viewed(LEAD_SESSION, LEFT) && hub.viewed(LEAD_SESSION, RIGHT));
        assert!(!hub.viewer_in_use());
        view(&mut hub, id, &[RIGHT], Some(true));
        advance(&clock, 14);
        assert!(hub.viewed(LEAD_SESSION, RIGHT) && hub.viewer_in_use());
        advance(&clock, 1);
        assert!(!hub.viewed(LEAD_SESSION, RIGHT) && !hub.viewer_in_use());
        view(&mut hub, id, &[], Some(true));
        assert!(hub.viewer_in_use());
        hub.unsubscribe(id);
        assert!(!hub.viewer_in_use());
    }

    #[test]
    fn a_view_report_of_a_viewer_that_did_not_list_the_kind_counts_for_nothing() {
        let (mut hub, _) = hub();
        let (id, _) = viewer(&mut hub, &lead_hello());
        view(&mut hub, id, &[LEFT], Some(true));
        assert!(!hub.viewed(LEAD_SESSION, LEFT) && !hub.viewer_in_use());
    }

    #[test]
    fn a_device_never_reports_a_machine_in_use() {
        let (mut hub, _) = hub();
        for device in ["iphone", "android", "toaster"] {
            let (id, _) = viewer(&mut hub, &device_hello(Some(device), &[VIEW_REPORT_KIND]));
            view(&mut hub, id, &[LEFT], Some(true));
            assert!(!hub.viewer_in_use(), "{device}");
            assert!(hub.viewed(LEAD_SESSION, LEFT), "{device}");
            hub.unsubscribe(id);
        }
    }

    #[test]
    fn a_lead_counts_as_a_view_only_for_a_desktop_that_sends_no_view_reports() {
        for (hello, counts) in [
            (device_hello(None, &[]), true),
            (device_hello(None, &[VIEW_REPORT_KIND]), false),
            (device_hello(Some("iphone"), &[]), false),
        ] {
            let (mut hub, _) = hub();
            let (id, _) = viewer(&mut hub, &hello);
            report(&mut hub, id, &[LEFT]);
            assert_eq!(hub.viewed(LEAD_SESSION, LEFT), counts, "{hello:?}");
        }
    }

    /// Upstream's `onlyAPhoneGetsTheOriginsLookFirstWithTheSnapshotAndThenOnEachChange`.
    #[test]
    fn only_a_phone_gets_the_origins_look_with_the_snapshot_and_then_on_each_change() {
        let look = |background: &str| PresentationAppearance {
            background: Some(background.to_owned()),
            ..PresentationAppearance::default()
        };
        let (mut hub, _) = hub();
        hub.publish_appearance(&look("#111111"));
        let (_, phone) = viewer(&mut hub, &device_hello(Some("iphone"), &[APPEARANCE_KIND]));
        let (_, desktop) = viewer(&mut hub, &lead_hello());
        assert_eq!(snapshot_of(&phone).appearance, Some(Box::new(look("#111111"))));
        assert_eq!(snapshot_of(&desktop).appearance, None);
        hub.publish_appearance(&look("#111111"));
        hub.publish_appearance(&look("#222222"));
        let sent = |seen| {
            bodies(seen)
                .into_iter()
                .filter(|body| matches!(body, Body::Appearance(_)))
                .collect::<Vec<_>>()
        };
        assert_eq!(sent(&phone), [Body::Appearance(look("#222222"))]);
        assert!(sent(&desktop).is_empty());
    }

    #[test]
    fn a_viewer_that_takes_only_asks_shows_no_overlay_and_an_older_leader_stands_in() {
        let (mut hub, _) = hub();
        let (phone, _) = viewer(&mut hub, &device_hello(Some("iphone"), &[ASKS_ONLY_KIND]));
        hub.receive(frame(phone, Body::PresenterAcquire), phone);
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), Some(phone.generation()));
        assert_eq!(hub.route_surface(Surface::Overlays, LEAD_SESSION, Some(LEFT)), None);

        let (older, _) = viewer(&mut hub, &lead_hello());
        report(&mut hub, older, &[LEFT]);
        report(&mut hub, phone, &[LEFT]);
        assert_eq!(hub.route(LEAD_SESSION, Some(LEFT)), Some(phone.generation()));
        assert_eq!(
            hub.route_surface(Surface::Overlays, LEAD_SESSION, Some(LEFT)),
            Some(older.generation())
        );
    }
}
