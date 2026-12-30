//! A viewer's presentation stream to one attached session's origin (upstream's `RemotePresentationClient.swift`): it
//! opens the bridge (`ssh HOST ngtermctl live present SESSION`), applies the snapshot and the
//! deltas behind it, asks for the presenter role the origin offers, answers pings, and reconnects with backoff when the
//! link ends or goes quiet.
//!
//! Event-driven, with no timer or callbacks of its own: the owner passes `now` into every call and runs [`tick`] on
//! its clock, and each call hands back what the owner must apply as [`ClientEffect`]s. The link's lines and its end
//! reach [`PresentationClient::receive`] and [`PresentationClient::link_closed`] tagged with the launch they belong to,
//! so a late report from an earlier launch is dropped.
//!
//! [`tick`]: PresentationClient::tick

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::device::PresentationDevice;
use super::frames::{
    self, Body, PendingBatch, PresentationAgent, PresentationAppearance, PresentationAsk, PresentationAskRef,
    PresentationCompanion, PresentationFrame, PresentationHandBack, PresentationHello, PresentationHud,
    PresentationInput, PresentationLayout, PresentationLeadReport, PresentationMode, PresentationName,
    PresentationNotify, PresentationOverlay, PresentationOverlayChange, PresentationPage, PresentationPageChange,
    PresentationPageCommand, PresentationPane, PresentationRename, PresentationRenameResult, PresentationRespawns,
    PresentationSound, PresentationStatus, PresentationViewReport,
};
use super::hub::{
    AGENT_KIND, APPEARANCE_KIND, COMPANION_PAGE_KIND, DESKTOP_KINDS, HELD_KINDS, HELD_QUESTION_KIND, LEAD_REPORT_KIND,
    LINK_CLICK_KIND, LINK_SNAPSHOT_KIND, NAME_KIND, NO_OVERLAYS_KIND, OFFER_ID_KIND, OPT_IN_KINDS, PAGE_ACCEPT_KIND,
    PAGE_CONTENT_KIND, PAGE_DETACHED_KIND, PAGE_DOCUMENT_KIND, PAGE_EXPAND_KIND, PAGE_FILES_KIND, PAGE_KINDS,
    PAGE_LINKS_KIND, PAGE_PDF_KIND, PAGE_TEXT_KIND, PANE_INPUT_KIND, PICK_KINDS, PROGRESS_KINDS, SUPPORTED_KINDS,
    URL_OPEN_KIND, URL_OPEN_NAMES_KIND, VIEW_REPORT_KIND,
};
use super::origin_rename::{NOT_CONNECTED, NOT_PRESENTER, OriginRename, PendingRenames, TOO_LONG};
use super::peer::agterm::PAGE_FORWARD_KIND;
use super::peer::{RemotePeer, StreamLacks};
use super::reconnect::retry_delay;
use crate::model::naming::{sanitized, trimmed_or_none};
use crate::model::{RemoteConnection, StatusKeystroke};

/// The origin pings every ten seconds, so three missed is a dead link and not a quiet one.
pub const STALE_AFTER: Duration = Duration::from_secs(30);

/// How often a view report that names a pane or a machine in use is repeated (upstream's `viewRefresh`), inside the
/// origin's [`super::hub::VIEW_LIFE`].
pub const VIEW_REFRESH: Duration = Duration::from_secs(5);

/// The reason a viewer that shows no handed-over pages refuses one with (upstream's `pagesUnsupported`). An agterm
/// origin reads it too, so it keeps upstream's words.
pub const PAGES_UNSUPPORTED: &str = "pages are not shown on this Mac";

/// The kinds this viewer's hello lists: every kind the build speaks, the page kinds only when it can show a handed-over
/// page (`pages`: the web views are built in and can run), and with them the content, document and PDF pages
/// ([`PAGE_CONTENT_KIND`], [`PAGE_DOCUMENT_KIND`], [`PAGE_PDF_KIND`]), the loopback forward
/// ([`super::page_tunnel::TUNNEL_KIND`], [`super::page_tunnel::TUNNEL_NAMES_KIND`]), a
/// headless origin's page companions ([`COMPANION_PAGE_KIND`]) and the page detach ([`PAGE_DETACHED_KIND`]), the last
/// three extensions of this build, forwarded clicks ([`LINK_CLICK_KIND`]), whose pages come back as handed-over ones,
/// with the snapshots that answer a click an `open` rule may take ([`LINK_SNAPSHOT_KIND`]), and a Markdown page's links ([`PAGE_LINKS_KIND`]). Upstream's hello lists them all; an origin a viewer leaves them
/// out for hands it no page and keeps its own refusal, rather than handing over a page that is refused at once.
/// `status.shapes` ([`super::hub::STATUS_SHAPES_KIND`]) is always listed: desktop and both mobile apps draw every shape
/// it names. `status.checkmark` ([`super::hub::STATUS_CHECKMARK_KIND`]) is always listed too: desktop and both mobile
/// apps draw the checkmark. `presenter.vacant` is always listed: a refused viewer asks for the role again when the
/// origin reports it vacant. Live text pages ([`PAGE_TEXT_KIND`]), the diff file jump ([`PAGE_FILES_KIND`]) and the
/// JSON Lines expand ([`PAGE_EXPAND_KIND`]) go with
/// the page kinds: such a viewer follows a log page and runs the origin's text actions. So does the page that accepts
/// files ([`PAGE_ACCEPT_KIND`]). The pick kinds ([`PICK_KINDS`])
/// and the held kinds ([`HELD_KINDS`]) are left out: a viewer that shows handed-over picks or takes what a headless
/// origin held adds them ([`PresentationClient::set_shows_picks`], [`PresentationClient::set_takes_held`]); so is
/// `offer.id` ([`OFFER_ID_KIND`]), which a viewer that echoes offers adds ([`PresentationClient::set_echoes_offers`]),
/// the progress kinds ([`PROGRESS_KINDS`]), which a viewer that shows progress adds
/// ([`PresentationClient::set_shows_progress`]), the kinds of a desktop ([`DESKTOP_KINDS`],
/// [`PresentationClient::set_desktop`]), and `name` ([`NAME_KIND`]), which a viewer that tells a manual name from
/// an automatic one adds ([`PresentationClient::set_takes_names`]).
#[must_use]
pub fn viewer_kinds(pages: bool) -> Vec<String> {
    SUPPORTED_KINDS
        .iter()
        .filter(|kind| !PICK_KINDS.contains(kind) && !HELD_KINDS.contains(kind) && !PROGRESS_KINDS.contains(kind))
        .filter(|kind| ![OFFER_ID_KIND, NAME_KIND].contains(kind) && !DESKTOP_KINDS.contains(kind))
        .filter(|kind| {
            pages
                || !(PAGE_KINDS.contains(kind)
                    || [
                        PAGE_CONTENT_KIND,
                        PAGE_DOCUMENT_KIND,
                        PAGE_PDF_KIND,
                        super::page_tunnel::TUNNEL_KIND,
                        super::page_tunnel::TUNNEL_NAMES_KIND,
                        COMPANION_PAGE_KIND,
                        PAGE_DETACHED_KIND,
                        LINK_CLICK_KIND,
                        LINK_SNAPSHOT_KIND,
                        PAGE_LINKS_KIND,
                        PAGE_TEXT_KIND,
                        PAGE_FILES_KIND,
                        PAGE_EXPAND_KIND,
                        PAGE_ACCEPT_KIND,
                    ]
                    .contains(kind))
        })
        .map(|kind| (*kind).to_owned())
        .collect()
}

/// The pages of an origin that a viewer shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerPages {
    None,
    /// The pages over their session's own panes only: a phone, which opens no row for a page companion or a link click.
    InPlace,
    /// Those, and the page companions and link clicks that open rows of the viewer's own.
    WithRows,
}

/// The page kinds whose frames only a viewer with rows of its own can follow: a page companion's row, and a forwarded
/// click with the file or refusal it answers.
const ROW_KINDS: [&str; 3] = [COMPANION_PAGE_KIND, LINK_CLICK_KIND, LINK_SNAPSHOT_KIND];

/// One launch of the bridge, as the transport's reports name it: the row, the client (a row's client is recreated
/// when the row comes back, and a late report from the previous one's bridge must not reach the new one) and the
/// client's launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LinkKey {
    pub session: Uuid,
    pub client: u64,
    pub launch: u64,
}

/// One running bridge to an origin (upstream's `RemotePresentationLink`).
pub trait PresentationLink {
    /// Sends one line, its newline included.
    fn send(&self, line: &[u8]);
    /// Ends the bridge; nothing it reports afterwards is read.
    fn stop(&self);
    /// Closes the bridge's input on the quit path, so it can end on its own before [`PresentationLink::finish`].
    fn close_input(&self) {}
    /// Ends the bridge on the quit path: its input closes first, so the lines already sent can reach the origin before
    /// the end, which comes by `until` at the latest.
    fn finish(&self, _until: Instant) {
        self.stop();
    }
}

/// Launches the bridge process (upstream's `RemotePresentationTransport`). The owner reports each line it reads and its
/// end under `key`, through [`crate::Core::viewer_line`] and [`crate::Core::viewer_closed`].
pub trait PresentationTransport {
    fn open(&self, argv: &[String], key: LinkKey) -> Box<dyn PresentationLink>;

    /// The quit path ended every stream: write what is still pending, as the process can exit without a drop.
    fn shutdown(&self) {}
}

/// What the owner does with what arrives (upstream's `RemotePresentationEffects`).
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEffect {
    Status(Option<PresentationStatus>),
    /// The status a snapshot carries: no change on the origin, as one arrives with every reconnect.
    SnapshotStatus(Option<PresentationStatus>),
    Hud(Option<PresentationHud>),
    Notify(PresentationNotify),
    /// Mail queued on the origin for one of the session's panes, to every viewer alike.
    Message(super::frames::PresentationMessage),
    /// Replaces the origin's unacked counts per origin pane; `None` from a snapshot of an origin that sends none.
    Mail(Option<super::frames::PresentationMail>),
    /// The origin's companion membership of the session; `None` from a snapshot that carries none.
    Companions(Option<super::frames::PresentationCompanions>),
    /// Replaces the devices that lead the session's panes, by origin pane; a snapshot without any clears them.
    LeadDevices(super::device::PresentationLeadDevices),
    /// One of the origin's panes as a `session.progress` write left it; a snapshot reports each pane that holds one.
    Progress(super::frames::PresentationProgress),
    /// A `session.progress` write to an overlay job that this viewer shows.
    JobProgress(super::frames::PresentationJobProgress),
    /// A status sound the origin handed over instead of playing it; nothing is sent back.
    Sound(PresentationSound),
    /// A web address a program on the origin asked to open, for this machine's browser; nothing is sent back.
    OpenUrl(String),
    Connection(RemoteConnection),
    Context(Option<String>),
    Info(Option<super::frames::PresentationInfo>),
    /// The name the origin shows for the session, from one that sends no manual name ([`NAME_KIND`]).
    Name(String),
    /// The origin's manual name for the session ([`NAME_KIND`]).
    OriginName(PresentationName),
    /// The origin accepted this machine's rename: its name after it, which replaces any local one.
    Renamed(PresentationName),
    Layout(PresentationLayout),
    Mode(PresentationMode),
    /// Shows an ask the origin handed over; the owner sends `ask.rejected` when it cannot.
    AskRequest(PresentationAsk),
    AskDismiss(PresentationAskRef),
    /// Shows a session-bound pick the origin handed over; the owner sends `pick.rejected` when it cannot.
    PickRequest(super::frames::PresentationPick),
    PickDismiss(super::frames::PresentationPickRef),
    /// Shows an overlay the origin handed over; the owner sends `overlay.rejected` when it cannot.
    OverlayRequest(PresentationOverlay),
    OverlayClose(PresentationOverlayChange),
    OverlayResize(PresentationOverlayChange),
    /// Shows a page the origin handed over; the owner sends `page.rejected` with its reason when it cannot.
    PageRequest(PresentationPage),
    PageClose(PresentationPageChange),
    PageCommand(PresentationPageCommand),
    /// Attaches a page companion the origin created under the session.
    CompanionPage(PresentationCompanion),
    /// The origin refused a click this machine forwarded ([`super::link_click`]), naming that click when it carried an
    /// id.
    LinkRefused(super::link_click::RemoteLinkRefusal, Option<Uuid>),
    /// The origin offers the file a forwarded click resolved to, for an `open` rule here ([`LINK_SNAPSHOT_KIND`]).
    LinkSnapshot(super::frames::PresentationLinkSnapshot),
    /// The origin's respawn counts; `true` for a snapshot's, which a first attach takes as its baseline.
    Respawns(PresentationRespawns, bool),
    /// What one pane runs ([`AGENT_KIND`]), only for a client that asked for it
    /// ([`PresentationClient::set_shows_agents`]).
    Agent(PresentationAgent),
    /// The origin's terminal look, only for a client that asked for it ([`PresentationClient::set_takes_look`]); `None`
    /// from an origin that sent none.
    Look(Option<Box<PresentationAppearance>>),
    /// The origin removed the session for good; the client has stopped and never reconnects.
    Ended,
    /// The origin answered [`PresentationClient::ping`], behind every frame it queued before.
    Acked,
    Warn(String),
}

impl ClientEffect {
    fn look(look: PresentationAppearance) -> Self {
        Self::Look(Some(Box::new(look)))
    }
}

/// Keeps one attached session's presentation stream up (upstream's `RemotePresentationClient`).
pub struct PresentationClient {
    session: Uuid,
    /// Unique among the clients this instance made, so their links' reports cannot be mixed up.
    id: u64,
    argv: Vec<String>,
    presentation_version: Option<i64>,
    link: Option<Box<dyn PresentationLink>>,
    /// Counts launches; a report carries the count it was made under, and one from an earlier launch is dropped.
    launch_count: u64,
    running: bool,
    generation: Option<i64>,
    revision: i64,
    last_frame_at: Option<Instant>,
    /// The machine `argv` reaches over ssh, whose connect timeout each launch follows; `None` for a line over a
    /// connection that is already up.
    host: Option<String>,
    retry_at: Option<Instant>,
    failures: u32,
    warned_reason: Option<String>,
    connection: Option<RemoteConnection>,
    /// `None` until reported, so a new client's first report reaches the row whatever an earlier client left on it.
    mode: Option<PresentationMode>,
    /// The page kinds that the hello lists ([`viewer_kinds`]).
    pages: ViewerPages,
    /// The app the stream reaches, whose own name for a capability the hello lists ([`PresentationClient::set_peer`]).
    peer: RemotePeer,
    /// [`PICK_KINDS`] while the hello lists them ([`PresentationClient::set_shows_picks`]), else empty.
    pick_kinds: &'static [&'static str],
    /// [`HELD_KINDS`] while the hello lists them ([`PresentationClient::set_takes_held`]), else empty.
    held_kinds: &'static [&'static str],
    /// [`PROGRESS_KINDS`] when this viewer shows an origin's progress, else none.
    progress_kinds: &'static [&'static str],
    /// The hello lists [`OFFER_ID_KIND`] ([`PresentationClient::set_echoes_offers`]).
    echoes_offers: bool,
    /// The renames sent on the current link and not answered yet; `None` while the hello leaves out [`NAME_KIND`]
    /// ([`PresentationClient::set_takes_names`]).
    renames: Option<PendingRenames>,
    /// The chunks of a headless origin's pending batch since the last commit.
    pending: PendingBatch,
    /// The [`OPT_IN_KINDS`] the hello lists; [`AGENT_KIND`]'s frames are reported only when it is one.
    opt_in: Vec<&'static str>,
    /// See [`PresentationClient::set_device`].
    device: Option<PresentationDevice>,
    /// The kinds the origin's last hello answer listed, kept after its link goes so what is said about that link's
    /// work still follows them ([`PresentationClient::origin_speaks`]); `None` before any answer.
    origin_kinds: Option<Vec<String>>,
    /// The lead set last reported on the current link, `None` until its first report.
    sent_leads: Option<BTreeSet<Uuid>>,
    /// [`DESKTOP_KINDS`] while the hello lists them ([`PresentationClient::set_desktop`]), else empty.
    desktop_kinds: &'static [&'static str],
    /// The view report last sent on the current link.
    sent_views: SentViews,
    /// The origin panes whose question is held for the phones, as the current link last said.
    held_panes: BTreeSet<Uuid>,
    role: StreamRole,
}

#[derive(Debug, Default)]
struct SentViews {
    panes: BTreeSet<Uuid>,
    in_use: Option<bool>,
    at: Option<Instant>,
}

/// What a client takes from its stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamRole {
    Full,
    /// Only the origin's companion membership ([`OBSERVER_KINDS`]), for a row whose origin shows its asks and pages
    /// itself: it never asks for the presenter role and answers nothing but pings.
    MembershipObserver,
}

/// All an observer's hello lists: the origin's companion membership, the session's end, and the view report that says
/// whether this machine is in use (upstream's `observerKinds`).
pub const OBSERVER_KINDS: [&str; 3] = [super::hub::COMPANIONS_KIND, super::hub::ENDED_KIND, VIEW_REPORT_KIND];

impl std::fmt::Debug for PresentationClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PresentationClient")
            .field("session", &self.session)
            .field("argv", &self.argv)
            .field("launch_count", &self.launch_count)
            .field("running", &self.running)
            .field("connection", &self.connection)
            .finish_non_exhaustive()
    }
}

impl PresentationClient {
    /// A stopped client of row `session`; `id` must be unique among the instance's clients.
    #[must_use]
    pub fn new(session: Uuid, id: u64, argv: Vec<String>, presentation_version: Option<i64>) -> Self {
        Self {
            session,
            id,
            argv,
            presentation_version,
            link: None,
            launch_count: 0,
            running: false,
            generation: None,
            revision: -1,
            last_frame_at: None,
            host: None,
            retry_at: None,
            failures: 0,
            warned_reason: None,
            connection: None,
            mode: None,
            pages: ViewerPages::None,
            peer: RemotePeer::Ngterm,
            pick_kinds: &[],
            held_kinds: &[],
            progress_kinds: &[],
            echoes_offers: false,
            renames: None,
            pending: PendingBatch::default(),
            opt_in: Vec::new(),
            device: None,
            origin_kinds: None,
            sent_leads: None,
            desktop_kinds: &[],
            sent_views: SentViews::default(),
            held_panes: BTreeSet::new(),
            role: StreamRole::Full,
        }
    }

    /// The client of a line that reaches `host` over a new ssh connection at each launch: each launch takes `host`'s
    /// current connect timeout, and its first frame may come that much later.
    #[must_use]
    pub fn over_ssh_to(mut self, host: &str) -> Self {
        self.host = Some(host.to_owned());
        self
    }

    /// Whether this machine shows handed-over pages, which the next hello says.
    pub fn set_shows_pages(&mut self, shows_pages: bool) {
        self.set_pages(if shows_pages {
            ViewerPages::WithRows
        } else {
            ViewerPages::None
        });
    }

    /// Which pages this viewer shows, which the next hello says.
    pub fn set_pages(&mut self, pages: ViewerPages) {
        self.pages = pages;
    }

    /// The app the stream reaches: toward agterm, a hello that lists the page kinds also lists [`PAGE_FORWARD_KIND`],
    /// agterm's name for the loopback forward this viewer opens, so an agterm-server hands over its loopback pages.
    pub fn set_peer(&mut self, peer: RemotePeer) {
        self.peer = peer;
    }

    /// Whether this viewer shows the session-bound picks an origin hands over, which the next hello says
    /// ([`PICK_KINDS`]); off by default, so a viewer that draws none is never handed one.
    pub fn set_shows_picks(&mut self, shows_picks: bool) {
        self.pick_kinds = if shows_picks { &PICK_KINDS } else { &[] };
    }

    /// Whether this viewer takes what a headless origin held for its next presenter, which the next hello says
    /// ([`HELD_KINDS`]): the pending batch, and the offer token it passes to an overlay job's helper. Off by default, so
    /// a viewer that does neither sees only what opens while it presents.
    pub fn set_takes_held(&mut self, takes_held: bool) {
        self.held_kinds = if takes_held { &HELD_KINDS } else { &[] };
    }

    /// Whether this viewer echoes each hand-over's `offer` in every reply about it and holds what it cannot show yet,
    /// which the next hello says ([`OFFER_ID_KIND`]). Off by default, so a viewer that does neither is matched by its
    /// token alone and keeps refusing.
    pub fn set_echoes_offers(&mut self, echoes_offers: bool) {
        self.echoes_offers = echoes_offers;
    }

    /// Whether this viewer shows the progress of an origin's panes and jobs, which the next hello says
    /// ([`PROGRESS_KINDS`]). Off by default.
    pub fn set_shows_progress(&mut self, shows_progress: bool) {
        self.progress_kinds = if shows_progress { &PROGRESS_KINDS } else { &[] };
    }

    /// Whether this viewer is a desktop, which shows the device that leads a pane, reports the panes it shows and hands
    /// back a held question. The next hello says so ([`DESKTOP_KINDS`]). Off by default.
    pub fn set_desktop(&mut self, desktop: bool) {
        self.desktop_kinds = if desktop { &DESKTOP_KINDS } else { &[] };
    }

    /// Whether this viewer takes the origin's manual name and renames the session there, which the next hello says
    /// ([`NAME_KIND`]). Off by default: ngterm then sends the name that it shows, and agterm sends none.
    pub fn set_takes_names(&mut self, takes_names: bool) {
        self.renames = takes_names.then(PendingRenames::default);
    }

    /// Whether this viewer shows what each pane runs (the Android chat view): the next hello lists [`AGENT_KIND`], an
    /// opt-in kind of this build that desktop never lists, and its frames are reported as [`ClientEffect::Agent`].
    pub fn set_shows_agents(&mut self, shows_agents: bool) {
        self.set_opt_in(AGENT_KIND, shows_agents);
    }

    /// Whether this viewer refuses every program overlay (the mobile apps): the next hello lists [`NO_OVERLAYS_KIND`],
    /// so an origin hands them to a viewer beside it that shows them.
    pub fn set_refuses_overlays(&mut self, refuses_overlays: bool) {
        self.set_opt_in(NO_OVERLAYS_KIND, refuses_overlays);
    }

    /// Whether this viewer takes the origin's terminal look (the mobile apps): the next hello lists
    /// [`APPEARANCE_KIND`], and the look is reported as [`ClientEffect::Look`].
    pub fn set_takes_look(&mut self, takes_look: bool) {
        self.set_opt_in(APPEARANCE_KIND, takes_look);
    }

    /// The device that the next hello names (the mobile apps); a desktop names none.
    pub fn set_device(&mut self, device: Option<PresentationDevice>) {
        self.device = device;
    }

    /// Whether this viewer opens in its own browser the web addresses programs on the origin ask for (desktop): the
    /// next hello lists [`URL_OPEN_KIND`] and [`URL_OPEN_NAMES_KIND`], and its frames are reported as
    /// [`ClientEffect::OpenUrl`].
    pub fn set_opens_urls(&mut self, opens_urls: bool) {
        self.set_opt_in(URL_OPEN_KIND, opens_urls);
        self.set_opt_in(URL_OPEN_NAMES_KIND, opens_urls);
    }

    fn set_opt_in(&mut self, kind: &'static str, listed: bool) {
        self.opt_in.retain(|known| *known != kind);
        if listed {
            self.opt_in.push(kind);
        }
    }

    /// Whether the origin's last hello answer listed `kind`: both sides speak it. False before any answer.
    #[must_use]
    pub fn origin_speaks(&self, kind: &str) -> bool {
        self.origin_kinds.iter().flatten().any(|listed| listed == kind)
    }

    /// Whether the origin's last hello answer left `kind` out. False before any answer.
    #[must_use]
    pub fn origin_lacks(&self, kind: &str) -> bool {
        self.origin_kinds.is_some() && !self.origin_speaks(kind)
    }

    /// The kinds that this viewer's hello asked for and the origin's last answer left out.
    #[must_use]
    pub fn lacks(&self) -> StreamLacks {
        let asked = self.hello_kinds();
        let lacks = |kind: &str| asked.iter().any(|asked| asked == kind) && self.origin_lacks(kind);
        StreamLacks {
            companions: lacks(super::hub::COMPANIONS_KIND),
            names: lacks(NAME_KIND),
        }
    }

    /// [`Self::origin_speaks`] on a link that is up now (upstream's `originSupports`): a frame sent with none is
    /// dropped.
    #[must_use]
    pub fn link_speaks(&self, kind: &str) -> bool {
        self.link.is_some() && self.origin_speaks(kind)
    }

    /// Makes the client a membership observer ([`OBSERVER_KINDS`]) from its next launch.
    pub fn set_observer(&mut self, observer: bool) {
        self.role = if observer {
            StreamRole::MembershipObserver
        } else {
            StreamRole::Full
        };
    }

    /// Whether the client is a membership observer.
    #[must_use]
    pub fn observes(&self) -> bool {
        self.role == StreamRole::MembershipObserver
    }

    /// The kinds the next hello lists.
    fn hello_kinds(&self) -> Vec<String> {
        if self.observes() {
            return OBSERVER_KINDS.map(str::to_owned).to_vec();
        }
        let shows_pages = self.pages != ViewerPages::None;
        let mut kinds = viewer_kinds(shows_pages);
        if self.pages == ViewerPages::InPlace {
            kinds.retain(|kind| !ROW_KINDS.contains(&kind.as_str()));
        }
        if shows_pages && self.peer == RemotePeer::Agterm {
            kinds.push(PAGE_FORWARD_KIND.to_owned());
        }
        kinds.extend(self.pick_kinds.iter().map(|kind| (*kind).to_owned()));
        kinds.extend(self.held_kinds.iter().map(|kind| (*kind).to_owned()));
        if self.echoes_offers {
            kinds.push(OFFER_ID_KIND.to_owned());
        }
        kinds.extend(self.progress_kinds.iter().map(|kind| (*kind).to_owned()));
        kinds.extend(self.desktop_kinds.iter().map(|kind| (*kind).to_owned()));
        if self.renames.is_some() {
            kinds.push(NAME_KIND.to_owned());
        }
        kinds.extend(
            OPT_IN_KINDS
                .iter()
                .filter(|kind| self.opt_in.contains(kind))
                .map(|kind| (*kind).to_owned()),
        );
        kinds
    }

    /// The client's unique id, which its links' keys carry.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Opens the stream; an origin that predates the protocol is never launched at all.
    pub fn start(&mut self, transport: &dyn PresentationTransport, now: Instant) -> Vec<ClientEffect> {
        let mut effects = Vec::new();
        if self.running {
            return effects;
        }
        if self.presentation_version.is_none() {
            self.report(RemoteConnection::Unsupported, &mut effects);
            return effects;
        }
        self.running = true;
        self.report_mode(PresentationMode::Mirror, &mut effects);
        self.launch(transport, now, &mut effects);
        effects
    }

    /// Ends the stream for good, until [`PresentationClient::start`] again. Reports nothing: the row is leaving, or
    /// its caller sets the final state.
    pub fn stop(&mut self) {
        self.running = false;
        self.retry_at = None;
        self.drop_link();
    }

    /// Closes the link's input on the quit path ([`PresentationLink::close_input`]).
    pub fn close_input(&self) {
        if let Some(link) = self.link.as_deref() {
            link.close_input();
        }
    }

    /// Stops for good on the quit path, the link given until `until` to take what was sent ([`PresentationLink::finish`]).
    pub fn finish(&mut self, until: Instant) {
        self.running = false;
        self.retry_at = None;
        self.drop_renames();
        if let Some(link) = self.link.take() {
            link.finish(until);
        }
    }

    /// A pending retry is due now with the backoff over; a launch still connecting is not started twice.
    pub fn retry_now(&mut self, now: Instant) {
        self.failures = 0;
        if self.retry_at.is_some() {
            self.retry_at = Some(now);
        }
    }

    /// Sends what this machine answered about work the origin handed over. Dropped with no link: the origin takes that
    /// work back when the stream goes.
    pub fn answer(&self, body: Body) {
        if self.observes() {
            return;
        }
        if let Some(link) = self.link.as_deref() {
            self.send(body, link);
        }
    }

    /// Asks the origin for an `ack` (upstream's `ping`), which comes back as [`ClientEffect::Acked`] behind every frame
    /// the origin queued before it. False with no link.
    #[must_use]
    pub fn ping(&self) -> bool {
        let Some(link) = self.link.as_deref() else {
            return false;
        };
        self.send(Body::Ping, link);
        true
    }

    /// Tells the origin of a key the user typed into `pane` ([`PANE_INPUT_KIND`]), for its Badge reset rule; whether it
    /// went: only on a link up now to an origin that speaks it.
    #[must_use]
    pub fn typed(&self, pane: Uuid, key: StatusKeystroke) -> bool {
        let sends = self.link_speaks(PANE_INPUT_KIND);
        if sends {
            self.answer(Body::Input(PresentationInput {
                pane: PresentationPane::Identity(pane),
                key,
            }));
        }
        sends
    }

    /// Whether the origin said on the current link that it holds a question for `pane`.
    #[must_use]
    pub fn holds_question(&self, pane: Uuid) -> bool {
        self.link_speaks(HELD_QUESTION_KIND) && self.held_panes.contains(&pane)
    }

    /// Asks the origin to hand back the question that it holds for `pane` (upstream's `handBack`). False when the origin
    /// did not say on the current link that the pane holds one.
    pub fn hand_back(&mut self, pane: Uuid) -> bool {
        if !self.holds_question(pane) {
            return false;
        }
        self.held_panes.remove(&pane);
        self.answer(Body::HandBack(PresentationHandBack { pane }));
        true
    }

    /// Reports `leads`, the origin panes this machine leads, to an origin that takes lead reports when they differ from
    /// what the current link last reported (upstream's `refreshLeads`); nothing before the origin's hello answer.
    pub fn report_leads(&mut self, leads: BTreeSet<Uuid>) {
        let Some(link) = self.link.as_deref().filter(|_| !self.observes()) else {
            return;
        };
        if self.generation.is_none()
            || !self.origin_speaks(LEAD_REPORT_KIND)
            || self.sent_leads.as_ref() == Some(&leads)
        {
            return;
        }
        let report = PresentationLeadReport {
            leaders: leads.iter().copied().collect(),
        };
        self.send(Body::LeadReport(report), link);
        self.sent_leads = Some(leads);
    }

    /// Reports the origin panes this machine shows, and whether it is in use, to an origin that takes view reports
    /// (upstream's `refreshViews`): on a change, and again each [`VIEW_REFRESH`] while it shows a pane or is in use. An
    /// observer shows no pane of the session, so it reports only the use.
    pub fn report_views(&mut self, panes: BTreeSet<Uuid>, in_use: Option<bool>, now: Instant) {
        let panes = if self.observes() { BTreeSet::new() } else { panes };
        let Some(link) = self.link.as_deref().filter(|_| self.generation.is_some()) else {
            return;
        };
        if !self.origin_speaks(VIEW_REPORT_KIND) {
            return;
        }
        let sent = &self.sent_views;
        let due = sent
            .at
            .is_none_or(|at| now.saturating_duration_since(at) >= VIEW_REFRESH);
        let repeats = (!panes.is_empty() || in_use == Some(true)) && due;
        if panes == sent.panes && in_use == sent.in_use && !repeats {
            return;
        }
        let report = PresentationViewReport {
            panes: panes.iter().copied().collect(),
            in_use,
        };
        self.send(Body::ViewReport(report), link);
        self.sent_views = SentViews {
            panes,
            in_use,
            at: Some(now),
        };
    }

    /// Whether the origin knows this machine leads one of its panes (upstream's `claimsLead`), which lets a mirror send
    /// clicks and status clears as the presenter does.
    #[must_use]
    pub fn claims_lead(&self) -> bool {
        self.link_speaks(LEAD_REPORT_KIND) && self.sent_leads.as_ref().is_some_and(|leads| !leads.is_empty())
    }

    /// Asks the origin to set its manual name for the session to `name` (upstream's `rename`): local when the origin
    /// takes no renames, refused while the stream is not up or another machine presents the session.
    pub fn rename(&mut self, name: &str, now: Instant) -> OriginRename {
        if self.presentation_version.is_none() || self.renames.is_none() || self.origin_lacks(NAME_KIND) {
            return OriginRename::Local;
        }
        let Some(link) = self
            .link
            .as_deref()
            .filter(|_| self.connection == Some(RemoteConnection::Connected))
        else {
            return OriginRename::Refused(NOT_CONNECTED);
        };
        if self.mode != Some(PresentationMode::Presenter) && !self.claims_lead() {
            return OriginRename::Refused(NOT_PRESENTER);
        }
        let name = trimmed_or_none(&sanitized(name)).unwrap_or_default();
        if name.chars().count() > frames::MAX_NAME_SCALARS {
            return OriginRename::Refused(TOO_LONG);
        }
        let Some((id, answer)) = self.renames.as_mut().map(|renames| renames.ask(now)) else {
            return OriginRename::Local;
        };
        self.send(Body::Rename(PresentationRename { id, name }), link);
        OriginRename::Asked(answer)
    }

    /// Reports the renames the origin left unanswered too long as not confirmed.
    pub(super) fn expire_renames(&mut self, now: Instant) {
        if let Some(renames) = self.renames.as_mut() {
            renames.expire(Some(now));
        }
    }

    /// Reconnects when a retry is due and drops a link that has gone quiet.
    pub fn tick(&mut self, transport: &dyn PresentationTransport, now: Instant) -> Vec<ClientEffect> {
        self.expire_renames(now);
        let mut effects = Vec::new();
        if !self.running {
            return effects;
        }
        if self.link.is_some()
            && self
                .last_frame_at
                .is_some_and(|at| now.saturating_duration_since(at) > STALE_AFTER)
        {
            self.fail(
                &format!("no frames for {} seconds", STALE_AFTER.as_secs()),
                now,
                &mut effects,
            );
            return effects;
        }
        if self.link.is_none() && self.retry_at.is_some_and(|at| now >= at) {
            self.launch(transport, now, &mut effects);
        }
        effects
    }

    /// One line, without its newline, from the link opened by launch `launch`; one from an earlier launch is dropped.
    pub fn receive(&mut self, launch: u64, line: &[u8], now: Instant) -> Vec<ClientEffect> {
        let mut effects = Vec::new();
        if !self.running || self.link.is_none() || launch != self.launch_count {
            return effects;
        }
        let Ok(frame) = frames::decode(line) else {
            self.fail("bad frame", now, &mut effects);
            return effects;
        };
        if !self.accept(&frame) {
            return effects;
        }
        self.last_frame_at = Some(now);
        self.apply(frame.body, &mut effects);
        effects
    }

    /// The link opened by launch `launch` ended; one from an earlier launch says nothing about this one.
    pub fn link_closed(&mut self, launch: u64, reason: &str, now: Instant) -> Vec<ClientEffect> {
        let mut effects = Vec::new();
        if self.running && self.link.is_some() && launch == self.launch_count {
            self.fail(reason, now, &mut effects);
        }
        effects
    }

    /// Whether `frame` is next in order: the first hello fixes the generation, everything else must match it and
    /// advance the revision, which drops what an earlier connection left in flight.
    fn accept(&mut self, frame: &PresentationFrame) -> bool {
        let Some(generation) = self.generation else {
            if !matches!(frame.body, Body::Hello(_)) {
                return false;
            }
            self.generation = Some(frame.generation);
            self.revision = frame.rev;
            return true;
        };
        if frame.generation != generation || frame.rev <= self.revision {
            return false;
        }
        self.revision = frame.rev;
        true
    }

    fn apply_snapshot(&mut self, snapshot: super::frames::PresentationSnapshot, effects: &mut Vec<ClientEffect>) {
        self.failures = 0;
        self.warned_reason = None;
        self.report(RemoteConnection::Connected, effects);
        self.held_panes = snapshot.held_panes.into_iter().flat_map(|held| held.panes).collect();
        if let Some(layout) = snapshot.layout {
            apply_layout(layout, effects);
        }
        effects.push(ClientEffect::SnapshotStatus(snapshot.status));
        effects.push(ClientEffect::Hud(snapshot.hud));
        effects.push(ClientEffect::Context(snapshot.context));
        effects.push(ClientEffect::Info(snapshot.info));
        effects.push(ClientEffect::Mail(snapshot.mail));
        effects.push(ClientEffect::Companions(snapshot.companions));
        effects.push(ClientEffect::LeadDevices(
            snapshot.lead_devices.map(|devices| *devices).unwrap_or_default(),
        ));
        if let Some(name) = snapshot.name {
            effects.push(self.named(PresentationName {
                name,
                automatic: snapshot.automatic_name,
            }));
        }
        if let Some(respawns) = snapshot.respawns {
            effects.push(ClientEffect::Respawns(respawns, true));
        }
        if self.opt_in.contains(&APPEARANCE_KIND) {
            effects.push(ClientEffect::Look(snapshot.appearance));
        }
        // after the respawns, which replace a terminal held at its exit: such a terminal takes no report
        effects.extend(snapshot.progress.into_iter().flatten().map(ClientEffect::Progress));
    }

    fn apply(&mut self, body: Body, effects: &mut Vec<ClientEffect>) {
        match self.role {
            StreamRole::MembershipObserver => self.observe(body, effects),
            StreamRole::Full => self.apply_full(body, effects),
        }
    }

    fn apply_pending(&mut self, effects: &mut Vec<ClientEffect>) {
        let Ok(entries) = self.pending.commit() else {
            effects.push(ClientEffect::Warn("malformed pending batch".to_owned()));
            return;
        };
        for entry in entries {
            if !matches!(entry, Body::PendingChunk(_) | Body::PendingCommit) {
                self.apply(entry, effects);
            }
        }
    }

    fn apply_full(&mut self, body: Body, effects: &mut Vec<ClientEffect>) {
        match body {
            Body::Snapshot(snapshot) => self.apply_snapshot(snapshot, effects),
            Body::Status(status) => effects.push(ClientEffect::Status(status)),
            Body::Context(context) => effects.push(ClientEffect::Context(context)),
            Body::Info(info) => effects.push(ClientEffect::Info(info)),
            Body::Name(name) => effects.push(self.named(name)),
            Body::RenameResult(result) => self.finish_rename(result, effects),
            Body::Layout(layout) => apply_layout(layout, effects),
            Body::Hud(hud) => effects.push(ClientEffect::Hud(hud)),
            Body::Notify(notify) => effects.push(ClientEffect::Notify(notify)),
            Body::Message(message) => effects.push(ClientEffect::Message(message)),
            Body::Mail(mail) => effects.push(ClientEffect::Mail(Some(mail))),
            Body::Companions(companions) => effects.push(ClientEffect::Companions(Some(companions))),
            Body::LeadDevices(devices) => effects.push(ClientEffect::LeadDevices(devices)),
            Body::HeldPanes(held) => self.held_panes = held.panes.into_iter().collect(),
            Body::Progress(progress) => effects.push(ClientEffect::Progress(progress)),
            Body::JobProgress(progress) => effects.push(ClientEffect::JobProgress(progress)),
            Body::Sound(sound) => effects.push(ClientEffect::Sound(sound)),
            Body::Ping => self.answer(Body::Ack),
            Body::Hello(answer) => {
                self.origin_kinds = Some(answer.kinds);
                // an origin that predates the role answers mirror, and nothing is asked of it
                if answer.mode == PresentationMode::Presenter {
                    self.answer(Body::PresenterAcquire);
                }
            }
            Body::PresenterGranted => self.report_mode(PresentationMode::Presenter, effects),
            Body::PresenterRefused => self.report_mode(PresentationMode::Mirror, effects),
            Body::PresenterVacant if self.mode != Some(PresentationMode::Presenter) => {
                self.answer(Body::PresenterAcquire);
            }
            Body::Ended => {
                self.stop();
                effects.push(ClientEffect::Ended);
            }
            Body::Ack => effects.push(ClientEffect::Acked),
            Body::AskRequest(ask) => effects.push(ClientEffect::AskRequest(ask)),
            Body::AskDismiss(reference) => effects.push(ClientEffect::AskDismiss(reference)),
            Body::PickRequest(pick) => effects.push(ClientEffect::PickRequest(pick)),
            Body::PickDismiss(reference) => effects.push(ClientEffect::PickDismiss(reference)),
            Body::OverlayRequest(overlay) => effects.push(ClientEffect::OverlayRequest(overlay)),
            Body::OverlayClose(change) => effects.push(ClientEffect::OverlayClose(change)),
            Body::OverlayResize(change) => effects.push(ClientEffect::OverlayResize(change)),
            Body::PageRequest(page) => effects.push(ClientEffect::PageRequest(page)),
            Body::PageClose(change) => effects.push(ClientEffect::PageClose(change)),
            Body::PageCommand(command) => effects.push(ClientEffect::PageCommand(command)),
            Body::Respawn(respawns) => effects.push(ClientEffect::Respawns(respawns, false)),
            Body::CompanionPage(companion) => effects.push(ClientEffect::CompanionPage(companion)),
            Body::LinkRefused(refusal) => effects.push(ClientEffect::LinkRefused(refusal.reason, refusal.click)),
            Body::LinkSnapshot(snapshot) => effects.push(ClientEffect::LinkSnapshot(snapshot)),
            Body::Agent(agent) if self.opt_in.contains(&AGENT_KIND) => effects.push(ClientEffect::Agent(agent)),
            Body::UrlOpen(open) if self.opt_in.contains(&URL_OPEN_KIND) => effects.push(ClientEffect::OpenUrl(open.url)),
            Body::Appearance(look) if self.opt_in.contains(&APPEARANCE_KIND) => effects.push(ClientEffect::look(look)),
            Body::PendingChunk(chunk) => self.pending.add(&chunk),
            Body::PendingCommit => self.apply_pending(effects),
            Body::PresenterAcquire
            | Body::PresenterVacant
            | Body::Rename(_)
            | Body::LeadReport(_)
            | Body::ViewReport(_)
            | Body::HandBack(_)
            | Body::LinkClick(_)
            | Body::StatusClear(_)
            | Body::StatusSeen(_)
            | Body::Input(_)
            | Body::AskResolve(_)
            | Body::AskRejected(_)
            | Body::PickResolve(_)
            | Body::PickRejected(_)
            | Body::OverlayRejected(_)
            | Body::OverlayClosed(_)
            | Body::PageRejected(_)
            | Body::PageClosed(_)
            | Body::PageDetached(_)
            | Body::PageState(_)
            | Body::PageResult(_)
            // listed only when this viewer takes them, so never sent to another
            | Body::Agent(_)
            | Body::UrlOpen(_)
            | Body::Appearance(_)
            | Body::Unknown(_) => {}
        }
    }

    fn finish_rename(&mut self, result: PresentationRenameResult, effects: &mut Vec<ClientEffect>) {
        let renamed = self.renames.as_mut().and_then(|renames| renames.finish(result));
        effects.extend(renamed.map(ClientEffect::Renamed));
    }

    fn drop_renames(&mut self) {
        if let Some(renames) = self.renames.as_mut() {
            renames.expire(None);
        }
    }

    fn named(&self, name: PresentationName) -> ClientEffect {
        if self.renames.is_some() && self.origin_speaks(NAME_KIND) {
            ClientEffect::OriginName(name)
        } else {
            ClientEffect::Name(name.name)
        }
    }

    /// An observer's frame (upstream's `observe`): the membership, the snapshot that connects it, pings and the end; an
    /// origin whose hello leaves out the membership ends it for good.
    fn observe(&mut self, body: Body, effects: &mut Vec<ClientEffect>) {
        match body {
            Body::Hello(answer) => {
                self.origin_kinds = Some(answer.kinds);
                if !self.origin_speaks(super::hub::COMPANIONS_KIND) {
                    self.stop();
                    effects.push(ClientEffect::Ended);
                }
            }
            Body::Snapshot(snapshot) => {
                self.failures = 0;
                self.warned_reason = None;
                self.report(RemoteConnection::Connected, effects);
                effects.push(ClientEffect::Companions(snapshot.companions));
            }
            Body::Companions(companions) => effects.push(ClientEffect::Companions(Some(companions))),
            Body::Ping => {
                if let Some(link) = self.link.as_deref() {
                    self.send(Body::Ack, link);
                }
            }
            Body::Ended => {
                self.stop();
                effects.push(ClientEffect::Ended);
            }
            _ => {}
        }
    }

    fn launch(&mut self, transport: &dyn PresentationTransport, now: Instant, effects: &mut Vec<ClientEffect>) {
        self.retry_at = None;
        self.generation = None;
        self.revision = -1;
        self.pending = PendingBatch::default();
        self.sent_leads = None;
        self.sent_views = SentViews::default();
        // A launch's first frame may also wait for ssh to connect.
        let connecting = self.host.as_deref().map_or(Duration::ZERO, |host| {
            super::tree::renew_connect_timeout(&mut self.argv, host);
            Duration::from_secs(super::connect_timeout::seconds(host).into())
        });
        self.last_frame_at = Some(now + connecting);
        self.report(RemoteConnection::Connecting, effects);
        self.launch_count += 1;
        let key = LinkKey {
            session: self.session,
            client: self.id,
            launch: self.launch_count,
        };
        let link = transport.open(&self.argv, key);
        let hello = PresentationHello {
            version: frames::VERSION,
            kinds: self.hello_kinds(),
            mode: if self.observes() {
                PresentationMode::Mirror
            } else {
                PresentationMode::Presenter
            },
            device: self.device.map(|device| device.wire_name().to_owned()),
        };
        self.send(Body::Hello(hello), link.as_ref());
        self.link = Some(link);
    }

    fn fail(&mut self, reason: &str, now: Instant, effects: &mut Vec<ClientEffect>) {
        self.drop_link();
        self.failures += 1;
        if self.warned_reason.as_deref() != Some(reason) {
            self.warned_reason = Some(reason.to_owned());
            effects.push(ClientEffect::Warn(reason.to_owned()));
        }
        self.report(RemoteConnection::Failed(reason.to_owned()), effects);
        // the role goes with the link it was granted to
        self.report_mode(PresentationMode::Mirror, effects);
        self.retry_at = Some(now + retry_delay(self.failures));
    }

    fn drop_link(&mut self) {
        self.held_panes.clear();
        self.sent_leads = None;
        self.sent_views = SentViews::default();
        self.drop_renames();
        if let Some(link) = self.link.take() {
            link.stop();
        }
    }

    fn send(&self, body: Body, link: &dyn PresentationLink) {
        let frame = PresentationFrame {
            generation: self.generation.unwrap_or(0),
            rev: 0,
            body,
        };
        match frames::encode(&frame) {
            Ok(encoded) => link.send(&encoded),
            Err(error) => tracing::warn!(?error, "a presentation frame could not be encoded"),
        }
    }

    fn report(&mut self, next: RemoteConnection, effects: &mut Vec<ClientEffect>) {
        if self.connection.as_ref() == Some(&next) {
            return;
        }
        self.connection = Some(next.clone());
        effects.push(ClientEffect::Connection(next));
    }

    fn report_mode(&mut self, next: PresentationMode, effects: &mut Vec<ClientEffect>) {
        if self.mode == Some(next) {
            return;
        }
        self.mode = Some(next);
        effects.push(ClientEffect::Mode(next));
    }
}

fn apply_layout(layout: PresentationLayout, effects: &mut Vec<ClientEffect>) {
    if layout.is_valid() {
        effects.push(ClientEffect::Layout(layout));
    } else {
        effects.push(ClientEffect::Warn("invalid layout".to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::model::AgentStatus;
    use crate::remote::frames::{PresentationAskAnswer, PresentationSnapshot};
    use crate::remote::hub::{ENDED_KIND, STATUS_CHECKMARK_KIND, STATUS_SHAPES_KIND};

    #[derive(Default)]
    struct LinkState {
        sent: Vec<PresentationFrame>,
        stopped: bool,
    }

    #[derive(Clone, Default)]
    struct Link(Rc<RefCell<LinkState>>);

    impl PresentationLink for Link {
        fn send(&self, line: &[u8]) {
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            if let Ok(frame) = frames::decode(line) {
                self.0.borrow_mut().sent.push(frame);
            }
        }

        fn stop(&self) {
            self.0.borrow_mut().stopped = true;
        }
    }

    #[derive(Default)]
    struct Transport {
        links: RefCell<Vec<Link>>,
        launches: RefCell<Vec<(Vec<String>, LinkKey)>>,
    }

    impl PresentationTransport for Transport {
        fn open(&self, argv: &[String], key: LinkKey) -> Box<dyn PresentationLink> {
            self.launches.borrow_mut().push((argv.to_vec(), key));
            let link = Link::default();
            self.links.borrow_mut().push(link.clone());
            Box::new(link)
        }
    }

    impl Transport {
        fn link(&self, index: usize) -> Link {
            self.links.borrow()[index].clone()
        }

        fn launched(&self) -> usize {
            self.launches.borrow().len()
        }

        fn last_launch(&self) -> u64 {
            self.launches.borrow().last().map_or(0, |(_, key)| key.launch)
        }
    }

    /// A client, its transport, its clock and everything it asked the owner to apply.
    struct Harness {
        client: PresentationClient,
        transport: Transport,
        now: Instant,
        effects: Vec<ClientEffect>,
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

    fn line(body: Body, generation: i64, rev: i64) -> Vec<u8> {
        let mut line = frames::encode(&PresentationFrame { generation, rev, body }).unwrap();
        line.pop();
        line
    }

    impl Harness {
        fn new(version: Option<i64>) -> Self {
            Self {
                client: PresentationClient::new(
                    Uuid::new_v4(),
                    1,
                    vec!["ssh".to_owned(), "buildbox".to_owned(), "present".to_owned()],
                    version,
                ),
                transport: Transport::default(),
                now: Instant::now(),
                effects: Vec::new(),
            }
        }

        fn started() -> Self {
            let mut harness = Self::new(Some(1));
            harness.start();
            harness
        }

        fn start(&mut self) {
            let effects = self.client.start(&self.transport, self.now);
            self.effects.extend(effects);
        }

        fn tick(&mut self) {
            let effects = self.client.tick(&self.transport, self.now);
            self.effects.extend(effects);
        }

        fn advance(&mut self, seconds: u64) {
            self.now += Duration::from_secs(seconds);
        }

        fn deliver(&mut self, line: &[u8]) {
            let effects = self.client.receive(self.transport.last_launch(), line, self.now);
            self.effects.extend(effects);
        }

        fn close(&mut self, reason: &str) {
            let effects = self.client.link_closed(self.transport.last_launch(), reason, self.now);
            self.effects.extend(effects);
        }

        fn connect(&mut self, snapshot: PresentationSnapshot, generation: i64, mode: PresentationMode) {
            let hello = PresentationHello {
                version: 1,
                kinds: vec!["status".to_owned(), "hud".to_owned(), "notify".to_owned()],
                mode,
                device: None,
            };
            self.deliver(&line(Body::Hello(hello), generation, 0));
            self.deliver(&line(Body::Snapshot(snapshot), generation, 1));
        }

        fn connections(&self) -> Vec<RemoteConnection> {
            self.effects
                .iter()
                .filter_map(|effect| match effect {
                    ClientEffect::Connection(connection) => Some(connection.clone()),
                    _ => None,
                })
                .collect()
        }

        fn modes(&self) -> Vec<PresentationMode> {
            self.effects
                .iter()
                .filter_map(|effect| match effect {
                    ClientEffect::Mode(mode) => Some(*mode),
                    _ => None,
                })
                .collect()
        }

        fn statuses(&self) -> Vec<Option<PresentationStatus>> {
            self.effects
                .iter()
                .filter_map(|effect| match effect {
                    ClientEffect::Status(status) | ClientEffect::SnapshotStatus(status) => Some(status.clone()),
                    _ => None,
                })
                .collect()
        }

        fn warnings(&self) -> usize {
            self.effects
                .iter()
                .filter(|effect| matches!(effect, ClientEffect::Warn(_)))
                .count()
        }

        /// Ticks a second at a time until a new launch, at most `limit` seconds; how long it waited.
        fn wait_for_launch(&mut self, limit: u64) -> u64 {
            let launched = self.transport.launched();
            let mut waited = 0;
            while self.transport.launched() == launched && waited < limit {
                self.advance(1);
                waited += 1;
                self.tick();
            }
            waited
        }
    }

    /// A typed key travels only on a link that is up after a hello listing `pane.input`, and every viewer lists the
    /// kind.
    #[test]
    fn a_typed_key_needs_the_origins_kind_on_a_live_link() {
        assert!(viewer_kinds(false).iter().any(|kind| kind == PANE_INPUT_KIND));
        let pane = Uuid::new_v4();
        let mut harness = Harness::started();
        assert!(!harness.client.typed(pane, StatusKeystroke::Submit), "before the hello");
        let hello = |kinds: &[&str]| PresentationHello {
            version: 1,
            kinds: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
            mode: PresentationMode::Mirror,
            device: None,
        };
        harness.deliver(&line(Body::Hello(hello(&["status"])), 7, 0));
        assert!(
            !harness.client.typed(pane, StatusKeystroke::Submit),
            "an origin without the kind"
        );
        harness.deliver(&line(Body::Hello(hello(&["status", PANE_INPUT_KIND])), 7, 1));
        assert!(harness.client.typed(pane, StatusKeystroke::Submit));
        let sent = harness.transport.link(0).0.borrow().sent.last().unwrap().body.clone();
        assert_eq!(
            sent,
            Body::Input(PresentationInput {
                pane: PresentationPane::Identity(pane),
                key: StatusKeystroke::Submit,
            })
        );
        harness.close("gone");
        assert!(!harness.client.typed(pane, StatusKeystroke::Other), "with no link");
    }

    /// Upstream's `theOriginsAgreedKindsHoldOnlyForTheLinkTheyCameWith` and `anOriginsLinkRefusalReachesTheApp`: the origin's agreement on
    /// `link.click` holds only on a link that is up after a hello listing it, its refusal reaches the effects, and only a
    /// viewer showing pages lists the kind, as only pages answer a forwarded click.
    #[test]
    fn a_forwarded_click_needs_the_origins_kind_on_a_live_link() {
        for kind in [LINK_CLICK_KIND, LINK_SNAPSHOT_KIND] {
            assert!(viewer_kinds(true).iter().any(|listed| listed == kind), "{kind}");
            assert!(!viewer_kinds(false).iter().any(|listed| listed == kind), "{kind}");
        }
        let mut harness = Harness::started();
        assert!(!harness.client.link_speaks(LINK_CLICK_KIND), "before the hello");
        let hello = PresentationHello {
            version: 1,
            kinds: vec!["status".to_owned(), LINK_CLICK_KIND.to_owned()],
            mode: PresentationMode::Presenter,
            device: None,
        };
        harness.deliver(&line(Body::Hello(hello), 7, 0));
        assert!(harness.client.link_speaks(LINK_CLICK_KIND));
        harness.deliver(&line(
            Body::LinkRefused(super::super::frames::PresentationLinkRefusal {
                reason: super::super::link_click::RemoteLinkRefusal::NotAPage,
                click: None,
            }),
            7,
            1,
        ));
        assert!(harness.effects.iter().any(|effect| matches!(
            effect,
            ClientEffect::LinkRefused(super::super::link_click::RemoteLinkRefusal::NotAPage, None)
        )));
        harness.close("gone");
        assert!(!harness.client.link_speaks(LINK_CLICK_KIND), "with no link");
        assert!(harness.client.origin_speaks(LINK_CLICK_KIND));
    }

    #[test]
    fn a_viewer_without_rows_is_offered_no_companion_and_no_link_click() {
        let hello = |pages| {
            let mut client = PresentationClient::new(Uuid::new_v4(), 1, Vec::new(), Some(1));
            client.set_pages(pages);
            client.hello_kinds()
        };
        let (phone, desktop) = (hello(ViewerPages::InPlace), hello(ViewerPages::WithRows));
        assert!(phone.iter().any(|kind| kind == PAGE_TEXT_KIND));
        let mut missing: Vec<&String> = desktop.iter().filter(|kind| !phone.contains(kind)).collect();
        missing.sort();
        assert_eq!(missing, [COMPANION_PAGE_KIND, LINK_CLICK_KIND, LINK_SNAPSHOT_KIND]);
    }

    #[test]
    fn only_a_hello_to_agterm_that_shows_pages_lists_agterms_page_forward() {
        let lists = |peer, pages| {
            let mut client = PresentationClient::new(Uuid::new_v4(), 1, Vec::new(), Some(1));
            client.set_peer(peer);
            client.set_shows_pages(pages);
            client.hello_kinds().iter().any(|kind| kind == PAGE_FORWARD_KIND)
        };
        assert!(lists(RemotePeer::Agterm, true));
        assert!(!lists(RemotePeer::Agterm, false));
        assert!(!lists(RemotePeer::Ngterm, true));
        assert!(
            !SUPPORTED_KINDS.contains(&PAGE_FORWARD_KIND),
            "this origin sends no forwarded page"
        );
    }

    #[test]
    fn starting_launches_the_bridge_and_opens_with_hello() {
        let harness = Harness::started();
        assert_eq!(harness.transport.launches.borrow()[0].0, ["ssh", "buildbox", "present"]);
        let hello = harness.transport.link(0).0.borrow().sent[0].body.clone();
        assert_eq!(
            hello,
            Body::Hello(PresentationHello {
                version: frames::VERSION,
                kinds: viewer_kinds(false),
                mode: PresentationMode::Presenter,
                device: None,
            })
        );
        assert!(
            viewer_kinds(false).iter().all(|kind| !kind.starts_with("page.")),
            "no page kind while this build shows no pages"
        );
        let showing = viewer_kinds(true);
        assert!(
            [PAGE_CONTENT_KIND, PAGE_DOCUMENT_KIND, PAGE_PDF_KIND]
                .iter()
                .all(|kind| showing.iter().any(|listed| listed == kind)),
            "a viewer that shows pages builds content, document and PDF pages"
        );
        assert_eq!(
            [true, false].map(|pages| viewer_kinds(pages).iter().any(|kind| kind == PAGE_LINKS_KIND)),
            [true, false],
            "a presenter that shows pages follows a Markdown page's links"
        );
        assert_eq!(
            [true, false].map(|pages| viewer_kinds(pages).iter().any(|kind| kind == PAGE_TEXT_KIND)),
            [true, false],
            "a presenter that shows pages follows a log page and runs its origin's text actions"
        );
        assert_eq!(
            [true, false].map(|pages| viewer_kinds(pages).iter().any(|kind| kind == PAGE_FILES_KIND)),
            [true, false],
            "a presenter that shows pages runs its origin's diff file jumps; the phones show no pages"
        );
        assert_eq!(
            [true, false].map(|pages| viewer_kinds(pages).iter().any(|kind| kind == PAGE_EXPAND_KIND)),
            [true, false],
            "a presenter that shows pages runs its origin's JSON Lines expands; the phones show no pages"
        );
        assert_eq!(
            [true, false].map(|pages| viewer_kinds(pages).iter().any(|kind| kind == PAGE_ACCEPT_KIND)),
            [true, false],
            "a presenter that shows pages gives a page the paths of dropped files; the phones have no drops"
        );
        // desktop Attach Remote shows no agent chat, so it never asks for the agent kind; every viewer (desktop, both
        // mobile apps) draws the eleven status shapes `status.shapes` names, so each lists it
        for pages in [false, true] {
            assert!(
                !viewer_kinds(pages)
                    .iter()
                    .any(|kind| kind == crate::remote::hub::AGENT_KIND)
            );
            assert!(
                viewer_kinds(pages)
                    .iter()
                    .any(|kind| kind == crate::remote::hub::STATUS_SHAPES_KIND)
            );
        }
        assert_eq!(harness.connections(), [RemoteConnection::Connecting]);
    }

    #[test]
    fn a_viewer_showing_agents_lists_the_kind_and_reports_its_frames_and_any_other_drops_them() {
        let agent = || {
            Body::Agent(PresentationAgent {
                pane: frames::PresentationPane::Identity(Uuid::from_u128(7)),
                agent: Some("claude".to_owned()),
                conversation_id: Some("c1".to_owned()),
            })
        };
        let reported = |harness: &Harness| {
            harness
                .effects
                .iter()
                .filter(|effect| matches!(effect, ClientEffect::Agent(_)))
                .count()
        };

        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        harness.deliver(&line(agent(), 7, 2));
        assert_eq!(reported(&harness), 0, "a viewer that did not ask drops the frame");

        let mut harness = Harness::new(Some(1));
        harness.client.set_shows_agents(true);
        harness.client.set_refuses_overlays(true);
        harness.start();
        let hello = harness.transport.link(0).0.borrow().sent[0].body.clone();
        let Body::Hello(hello) = hello else {
            panic!("the first frame is the hello")
        };
        let mut kinds = viewer_kinds(false);
        kinds.extend([AGENT_KIND, NO_OVERLAYS_KIND].map(str::to_owned));
        assert_eq!(hello.kinds, kinds, "the opt-in kinds follow the build's own");
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        harness.deliver(&line(agent(), 7, 2));
        assert_eq!(reported(&harness), 1);
        let Some(ClientEffect::Agent(frame)) = harness.effects.last() else {
            panic!("the frame is reported")
        };
        assert_eq!(frame.agent.as_deref(), Some("claude"));
    }

    #[test]
    fn a_viewer_opening_urls_lists_the_kind_and_reports_its_frames_and_any_other_drops_them() {
        let open = || {
            Body::UrlOpen(crate::remote::frames::PresentationUrlOpen {
                url: "http://localhost:8791/".to_owned(),
            })
        };
        let opened = |harness: &Harness| -> Vec<ClientEffect> {
            harness
                .effects
                .iter()
                .filter(|effect| matches!(effect, ClientEffect::OpenUrl(_)))
                .cloned()
                .collect()
        };

        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        harness.deliver(&line(open(), 7, 2));
        assert!(opened(&harness).is_empty(), "a viewer that did not ask drops the frame");

        let mut harness = Harness::new(Some(1));
        harness.client.set_opens_urls(true);
        harness.start();
        let Body::Hello(hello) = harness.transport.link(0).0.borrow().sent[0].body.clone() else {
            panic!("the first frame is the hello")
        };
        assert!(
            hello
                .kinds
                .ends_with(&[URL_OPEN_KIND, URL_OPEN_NAMES_KIND].map(str::to_owned))
        );
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        harness.deliver(&line(open(), 7, 2));
        assert_eq!(
            opened(&harness),
            [ClientEffect::OpenUrl("http://localhost:8791/".to_owned())]
        );
    }

    #[test]
    fn a_viewer_hello_lists_the_checkmark_and_shapes_kinds() {
        let mut harness = Harness::new(Some(1));
        harness.start();
        let hello = harness.transport.link(0).0.borrow().sent[0].body.clone();
        let Body::Hello(hello) = hello else {
            panic!("the first frame is the hello")
        };
        assert_eq!(hello.kinds, viewer_kinds(false));
        for kind in [STATUS_CHECKMARK_KIND, STATUS_SHAPES_KIND] {
            assert!(hello.kinds.iter().any(|listed| listed == kind), "{kind}");
        }
    }

    #[test]
    fn an_origin_offering_the_role_is_asked_for_it_and_a_grant_makes_this_machine_the_presenter() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Presenter);
        assert_eq!(
            harness
                .transport
                .link(0)
                .0
                .borrow()
                .sent
                .last()
                .map(|frame| frame.body.clone()),
            Some(Body::PresenterAcquire)
        );
        harness.deliver(&line(Body::PresenterGranted, 7, 2));
        assert_eq!(harness.modes(), [PresentationMode::Mirror, PresentationMode::Presenter]);
    }

    fn acquires(harness: &Harness) -> usize {
        harness
            .transport
            .link(0)
            .0
            .borrow()
            .sent
            .iter()
            .filter(|frame| frame.body == Body::PresenterAcquire)
            .count()
    }

    #[test]
    fn a_vacancy_makes_a_refused_mirror_ask_again() {
        assert!(
            viewer_kinds(false)
                .iter()
                .any(|kind| kind == super::super::hub::PRESENTER_VACANT_KIND)
        );
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Presenter);
        harness.deliver(&line(Body::PresenterRefused, 7, 2));

        harness.deliver(&line(Body::PresenterVacant, 7, 3));
        harness.deliver(&line(Body::PresenterGranted, 7, 4));

        assert_eq!(acquires(&harness), 2);
        assert_eq!(harness.modes(), [PresentationMode::Mirror, PresentationMode::Presenter]);
    }

    #[test]
    fn a_vacancy_leaves_the_presenter_alone() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Presenter);
        harness.deliver(&line(Body::PresenterGranted, 7, 2));

        harness.deliver(&line(Body::PresenterVacant, 7, 3));

        assert_eq!(acquires(&harness), 1);
    }

    /// A viewer that shows pages lists their kinds (upstream's static hello), and hands each page frame to its owner,
    /// who answers a request it cannot show with `page.rejected` (upstream's `pageRequest` effect).
    #[test]
    fn a_viewer_showing_pages_lists_their_kinds_and_hands_their_frames_on() {
        use super::super::frames::{PresentationPage, PresentationPageAction, PresentationPageSource};
        let mut harness = Harness::new(Some(1));
        harness.client.set_shows_pages(true);
        harness.client.set_shows_picks(true);
        harness.client.set_takes_held(true);
        harness.client.set_echoes_offers(true);
        harness.client.set_shows_progress(true);
        harness.client.set_takes_names(true);
        harness.client.set_desktop(true);
        harness.start();
        let hello = harness.transport.link(0).0.borrow().sent[0].body.clone();
        let Body::Hello(hello) = hello else {
            panic!("{hello:?}");
        };
        let mut expected = viewer_kinds(true);
        expected.extend(PICK_KINDS.map(str::to_owned));
        expected.extend(HELD_KINDS.map(str::to_owned));
        expected.push(OFFER_ID_KIND.to_owned());
        expected.extend(PROGRESS_KINDS.map(str::to_owned));
        expected.extend(DESKTOP_KINDS.map(str::to_owned));
        expected.push(NAME_KIND.to_owned());
        assert_eq!(hello.kinds, expected);
        assert_eq!(hello.kinds.len(), SUPPORTED_KINDS.len(), "every kind");
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Presenter);
        let request = PresentationPage {
            width: None,
            height: None,
            page: "p1".to_owned(),
            token: "t1".to_owned(),
            source: PresentationPageSource::Url {
                address: "https://example.com/".to_owned(),
            },
            identity: "example.com".to_owned(),
            chromeless: false,
            javascript: false,
            accept_files: None,
            navigation: false,
            browse: false,
            persistent: false,
            background_color: None,
            pane: None,
            size_percent: None,
            follow: false,
            markdown_links: None,
            text_log: None,
            text_seed: None,
            offer: None,
        };
        let command = PresentationPageCommand {
            width: None,
            height: None,
            page: "p1".to_owned(),
            seq: 3,
            action: PresentationPageAction::Hide,
            size_percent: None,
            merge: None,
            toggle: None,
            query: None,
            step: None,
            file: None,
        };
        let effects_before = harness.effects.len();
        harness.deliver(&line(Body::PageRequest(request.clone()), 7, 2));
        harness.deliver(&line(Body::PageCommand(command.clone()), 7, 3));
        harness.deliver(&line(Body::PageClose(PresentationPageChange::page("p1")), 7, 4));
        assert_eq!(
            harness.effects[effects_before..],
            [
                ClientEffect::PageRequest(request),
                ClientEffect::PageCommand(command),
                ClientEffect::PageClose(PresentationPageChange::page("p1")),
            ]
        );
        assert_eq!(PAGES_UNSUPPORTED, "pages are not shown on this Mac");
    }

    #[test]
    fn an_origin_answering_mirror_is_never_asked_for_the_role() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        let sent: Vec<Body> = harness
            .transport
            .link(0)
            .0
            .borrow()
            .sent
            .iter()
            .map(|frame| frame.body.clone())
            .collect();
        assert!(!sent.contains(&Body::PresenterAcquire));
    }

    #[test]
    fn losing_the_stream_drops_the_role_and_a_reconnect_asks_again() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Presenter);
        harness.deliver(&line(Body::PresenterGranted, 7, 2));
        harness.close("exit 255");
        assert_eq!(
            harness.modes(),
            [
                PresentationMode::Mirror,
                PresentationMode::Presenter,
                PresentationMode::Mirror
            ]
        );
        harness.advance(2);
        harness.tick();
        harness.connect(PresentationSnapshot::default(), 8, PresentationMode::Presenter);
        harness.deliver(&line(Body::PresenterGranted, 8, 2));
        assert_eq!(
            harness
                .transport
                .link(1)
                .0
                .borrow()
                .sent
                .last()
                .map(|frame| frame.body.clone()),
            Some(Body::PresenterAcquire)
        );
        assert_eq!(harness.modes().last(), Some(&PresentationMode::Presenter));
    }

    /// Upstream's `aHandedOverSoundReachesTheAppAndNothingIsSentBack`.
    #[test]
    fn a_handed_over_sound_reaches_the_owner_and_nothing_is_sent_back() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Presenter);
        let glass = PresentationSound {
            name: Some("Glass".to_owned()),
        };
        let marker = PresentationSound { name: None };
        harness.deliver(&line(Body::Sound(glass.clone()), 7, 2));
        harness.deliver(&line(Body::Sound(marker.clone()), 7, 3));
        let sounds: Vec<&PresentationSound> = harness
            .effects
            .iter()
            .filter_map(|effect| match effect {
                ClientEffect::Sound(sound) => Some(sound),
                _ => None,
            })
            .collect();
        assert_eq!(sounds, [&glass, &marker]);
        assert_eq!(
            harness
                .transport
                .link(0)
                .0
                .borrow()
                .sent
                .last()
                .map(|frame| frame.body.clone()),
            Some(Body::PresenterAcquire)
        );
    }

    #[test]
    fn handed_over_work_reaches_the_owner_and_an_answer_goes_out_on_the_link() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        let reference = PresentationAskRef {
            id: "a1".to_owned(),
            owner: 2,
            offer: None,
        };
        harness.deliver(&line(Body::AskDismiss(reference.clone()), 7, 2));
        assert!(harness.effects.contains(&ClientEffect::AskDismiss(reference)));
        let answer = Body::AskResolve(PresentationAskAnswer {
            id: "a1".to_owned(),
            owner: 2,
            button: Some("yes".to_owned()),
            text: None,
            selected: None,
            offer: None,
        });
        harness.client.answer(answer.clone());
        assert_eq!(
            harness
                .transport
                .link(0)
                .0
                .borrow()
                .sent
                .last()
                .map(|frame| frame.body.clone()),
            Some(answer.clone())
        );
        // with the stream down it is dropped
        harness.close("exit 255");
        let sent = harness.transport.link(0).0.borrow().sent.len();
        harness.client.answer(answer);
        assert_eq!(harness.transport.link(0).0.borrow().sent.len(), sent);
    }

    #[test]
    fn info_is_forwarded_from_snapshots_deltas_and_clears() {
        let mut harness = Harness::started();
        let info = super::super::frames::PresentationInfo {
            source: "**3**".to_owned(),
            markdown: true,
            hide_after: 30.0,
        };
        harness.connect(
            PresentationSnapshot {
                info: Some(info.clone()),
                ..PresentationSnapshot::default()
            },
            7,
            PresentationMode::Mirror,
        );
        harness.deliver(&line(Body::Info(None), 7, 2));
        harness.deliver(&line(Body::Info(Some(info.clone())), 7, 3));
        let infos: Vec<_> = harness
            .effects
            .iter()
            .filter_map(|effect| {
                if let ClientEffect::Info(info) = effect {
                    Some(info.clone())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(infos, vec![Some(info.clone()), None, Some(info)]);
    }

    fn sent_bodies(harness: &Harness) -> Vec<Body> {
        harness
            .transport
            .link(0)
            .0
            .borrow()
            .sent
            .iter()
            .map(|frame| frame.body.clone())
            .collect()
    }

    fn companions_effects(harness: &Harness) -> Vec<Option<frames::PresentationCompanions>> {
        harness
            .effects
            .iter()
            .filter_map(|effect| match effect {
                ClientEffect::Companions(companions) => Some(companions.clone()),
                _ => None,
            })
            .collect()
    }

    fn members(kind: frames::CompanionMemberKind) -> frames::PresentationCompanions {
        frames::PresentationCompanions {
            members: vec![frames::PresentationCompanionMember {
                id: Uuid::new_v4(),
                kind,
            }],
        }
    }

    fn observer() -> Harness {
        let mut harness = Harness::new(Some(1));
        harness.client.set_observer(true);
        harness.start();
        harness
    }

    fn observer_hello(kinds: &[&str]) -> Vec<u8> {
        line(
            Body::Hello(PresentationHello {
                version: 1,
                kinds: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
                mode: PresentationMode::Presenter,
                device: None,
            }),
            7,
            0,
        )
    }

    /// Upstream's `anObserverAsksForCompanionsAndEndedAsAMirror`.
    #[test]
    fn an_observer_asks_for_companions_and_ended_as_a_mirror() {
        let harness = observer();
        assert_eq!(
            sent_bodies(&harness),
            [Body::Hello(PresentationHello {
                version: frames::VERSION,
                kinds: OBSERVER_KINDS.map(str::to_owned).to_vec(),
                mode: PresentationMode::Mirror,
                device: None,
            })]
        );
        assert_eq!(
            OBSERVER_KINDS,
            [super::super::hub::COMPANIONS_KIND, ENDED_KIND, VIEW_REPORT_KIND]
        );
    }

    #[test]
    fn an_answer_lacks_the_names_only_for_a_viewer_that_asked_for_them() {
        for (observes, takes_names) in [(true, true), (false, false), (false, true)] {
            let mut harness = Harness::new(Some(1));
            harness.client.set_observer(observes);
            harness.client.set_takes_names(takes_names);
            harness.start();
            assert_eq!(harness.client.lacks(), StreamLacks::default(), "before the answer");
            harness.deliver(&observer_hello(&[super::super::hub::COMPANIONS_KIND]));
            let names = takes_names && !observes;
            assert_eq!(
                harness.client.lacks(),
                StreamLacks {
                    companions: false,
                    names
                }
            );
        }
    }

    /// Upstream's `anObserverTakesOnlyTheMembershipAndAnswersNothingButPings`.
    #[test]
    fn an_observer_takes_only_the_membership_and_answers_nothing_but_pings() {
        let mut harness = observer();
        let first = members(frames::CompanionMemberKind::Terminal);
        harness.deliver(&observer_hello(&[
            super::super::hub::COMPANIONS_KIND,
            ENDED_KIND,
            LEAD_REPORT_KIND,
        ]));
        harness.deliver(&line(
            Body::Snapshot(PresentationSnapshot {
                status: Some(blocked()),
                context: Some("ctx".to_owned()),
                companions: Some(first.clone()),
                ..PresentationSnapshot::default()
            }),
            7,
            1,
        ));
        harness.deliver(&line(Body::PresenterVacant, 7, 2));
        harness.deliver(&line(Body::Status(Some(blocked())), 7, 3));
        let empty = frames::PresentationCompanions::default();
        harness.deliver(&line(Body::Companions(empty.clone()), 7, 4));
        harness.deliver(&line(Body::Ping, 7, 5));
        harness.client.report_leads(BTreeSet::from([Uuid::new_v4()]));
        harness.client.answer(Body::PresenterAcquire);

        assert_eq!(sent_bodies(&harness)[1..], [Body::Ack]);
        assert_eq!(companions_effects(&harness), [Some(first), Some(empty)]);
        assert!(!harness.effects.iter().any(|effect| matches!(
            effect,
            ClientEffect::Status(_) | ClientEffect::SnapshotStatus(_) | ClientEffect::Context(_)
        )));
        assert_eq!(harness.connections().last(), Some(&RemoteConnection::Connected));
    }

    /// Upstream's `anObserverStopsForGoodOnEndedOrAnOriginWithoutTheKind`.
    #[test]
    fn an_observer_stops_for_good_on_ended_or_an_origin_without_the_kind() {
        for ended in [true, false] {
            let mut harness = observer();
            if ended {
                harness.deliver(&observer_hello(&OBSERVER_KINDS));
                harness.deliver(&line(Body::Snapshot(PresentationSnapshot::default()), 7, 1));
                harness.deliver(&line(Body::Ended, 7, 2));
            } else {
                harness.deliver(&observer_hello(&[ENDED_KIND]));
            }
            harness.close("end of stream");
            harness.advance(3600);
            harness.client.retry_now(harness.now);
            harness.tick();

            let ends = harness
                .effects
                .iter()
                .filter(|effect| **effect == ClientEffect::Ended)
                .count();
            assert_eq!(ends, 1, "ended: {ended}");
            assert!(harness.transport.link(0).0.borrow().stopped);
            assert_eq!(harness.transport.launched(), 1, "ended: {ended}");
            assert_eq!(harness.warnings(), 0);
        }
    }

    /// Upstream's `aSnapshotReportsItsCompanionsEvenWhenAbsentAndACompanionsFrameReplacesThem`.
    #[test]
    fn a_snapshot_reports_its_companions_even_when_absent_and_a_companions_frame_replaces_them() {
        let mut harness = Harness::started();
        let first = members(frames::CompanionMemberKind::Page);
        let snapshot = PresentationSnapshot {
            companions: Some(first.clone()),
            ..PresentationSnapshot::default()
        };
        harness.connect(snapshot, 7, PresentationMode::Mirror);
        let empty = frames::PresentationCompanions::default();
        harness.deliver(&line(Body::Companions(empty.clone()), 7, 2));
        harness.deliver(&line(Body::Snapshot(PresentationSnapshot::default()), 7, 3));

        assert_eq!(companions_effects(&harness), [Some(first), Some(empty), None]);
    }

    #[test]
    fn the_snapshot_marks_the_stream_connected_and_its_status_is_reported_apart_from_a_delta() {
        let mut harness = Harness::started();
        let snapshot = PresentationSnapshot {
            status: Some(blocked()),
            context: Some("release".to_owned()),
            name: Some("Fix Linux".to_owned()),
            ..PresentationSnapshot::default()
        };
        harness.connect(snapshot, 7, PresentationMode::Mirror);
        harness.deliver(&line(Body::Status(None), 7, 2));
        harness.deliver(&line(Body::Name(PresentationName::shown("Auto Update")), 7, 3));
        let companion = PresentationCompanion {
            session: "c1".to_owned(),
        };
        harness.deliver(&line(Body::CompanionPage(companion.clone()), 7, 4));
        assert!(harness.effects.contains(&ClientEffect::CompanionPage(companion)));
        for name in ["Fix Linux", "Auto Update"] {
            assert!(harness.effects.contains(&ClientEffect::Name(name.to_owned())), "{name}");
        }
        assert!(harness.effects.contains(&ClientEffect::SnapshotStatus(Some(blocked()))));
        assert!(
            harness
                .effects
                .contains(&ClientEffect::Context(Some("release".to_owned())))
        );
        assert_eq!(harness.statuses(), [Some(blocked()), None]);
        assert_eq!(
            harness.connections(),
            [RemoteConnection::Connecting, RemoteConnection::Connected]
        );
    }

    /// Upstream's `aMirrorReportsEveryMessageFrameAndASnapshotReportsNone` and
    /// `aSnapshotReportsItsMailEvenWhenAbsentAndAMailFrameReplacesIt`.
    #[test]
    fn a_mirror_reports_each_message_and_every_snapshot_reports_its_mail() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        let mail = frames::PresentationMail::counted([(Uuid::new_v4(), 1)]);
        let message = frames::PresentationMessage {
            pane: Uuid::new_v4(),
            from: None,
            message_id: Uuid::new_v4(),
        };
        harness.deliver(&line(Body::Mail(mail.clone()), 7, 2));
        harness.deliver(&line(Body::Message(message.clone()), 7, 3));
        let effects: Vec<&ClientEffect> = harness
            .effects
            .iter()
            .filter(|effect| matches!(effect, ClientEffect::Mail(_) | ClientEffect::Message(_)))
            .collect();
        assert_eq!(
            effects,
            [
                &ClientEffect::Mail(None),
                &ClientEffect::Mail(Some(mail)),
                &ClientEffect::Message(message)
            ]
        );
    }

    #[test]
    fn a_snapshots_respawns_are_a_seed_and_a_frames_are_not() {
        let mut harness = Harness::started();
        let counts = |generation: i64| PresentationRespawns {
            epoch: "e1".to_owned(),
            generations: [("ngterm-a".to_owned(), generation)].into(),
        };
        let snapshot = PresentationSnapshot {
            respawns: Some(counts(1)),
            ..PresentationSnapshot::default()
        };
        harness.connect(snapshot, 7, PresentationMode::Mirror);
        harness.deliver(&line(Body::Respawn(counts(2)), 7, 2));
        let respawns: Vec<(PresentationRespawns, bool)> = harness
            .effects
            .iter()
            .filter_map(|effect| match effect {
                ClientEffect::Respawns(respawns, seed) => Some((respawns.clone(), *seed)),
                _ => None,
            })
            .collect();
        assert_eq!(respawns, [(counts(1), true), (counts(2), false)]);
    }

    #[test]
    fn a_frame_from_another_generation_or_an_old_revision_is_ignored() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        harness.deliver(&line(Body::Status(Some(blocked())), 7, 5));
        harness.deliver(&line(Body::Status(None), 6, 9));
        harness.deliver(&line(Body::Status(None), 7, 5));
        harness.deliver(&line(Body::Status(None), 7, 3));
        assert_eq!(harness.statuses(), [None, Some(blocked())]);
    }

    #[test]
    fn an_unknown_kind_is_skipped_and_a_ping_is_acked() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        harness.deliver(&line(Body::Unknown("future.kind".to_owned()), 7, 2));
        harness.deliver(&line(Body::Ping, 7, 3));
        let link = harness.transport.link(0);
        let state = link.0.borrow();
        assert!(!state.stopped);
        assert_eq!(
            state.sent.last().map(|frame| (&frame.body, frame.generation)),
            Some((&Body::Ack, 7))
        );
    }

    #[test]
    fn an_invalid_layout_is_only_a_warning() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        harness.deliver(&line(Body::Layout(PresentationLayout::invalid()), 7, 2));
        assert!(
            harness
                .effects
                .contains(&ClientEffect::Warn("invalid layout".to_owned()))
        );
        assert!(!harness.transport.link(0).0.borrow().stopped);
    }

    #[test]
    fn an_undecodable_line_drops_the_link_and_reconnects() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        harness.deliver(b"not json");
        assert!(harness.transport.link(0).0.borrow().stopped);
        assert_eq!(
            harness.connections().last(),
            Some(&RemoteConnection::Failed("bad frame".to_owned()))
        );
        assert_eq!(harness.wait_for_launch(10), 1);
    }

    #[test]
    fn retry_now_skips_the_backoff_and_starts_it_over() {
        let mut harness = Harness::started();
        for _ in 0..3 {
            harness.close("exit 255");
            harness.advance(100);
            harness.tick();
        }
        harness.close("exit 255");
        let launched = harness.transport.launched();
        harness.tick();
        assert_eq!(harness.transport.launched(), launched);
        harness.client.retry_now(harness.now);
        harness.tick();
        assert_eq!(harness.transport.launched(), launched + 1);
        harness.close("exit 255");
        assert_eq!(
            harness.wait_for_launch(10),
            1,
            "a retry that failed ramps from one second again"
        );
    }

    #[test]
    fn retry_now_while_a_launch_is_connecting_still_starts_the_backoff_over() {
        let mut harness = Harness::started();
        for _ in 0..4 {
            harness.close("exit 255");
            harness.advance(100);
            harness.tick();
        }
        let launched = harness.transport.launched();
        harness.client.retry_now(harness.now);
        harness.tick();
        assert_eq!(
            harness.transport.launched(),
            launched,
            "the connecting launch is not started twice"
        );
        harness.close("exit 255");
        assert_eq!(harness.wait_for_launch(10), 1);
    }

    #[test]
    fn a_link_that_ends_is_retried_after_a_backoff_that_doubles_to_thirty_seconds_then_five_minutes() {
        let mut harness = Harness::started();
        let mut delays = Vec::new();
        for _ in 0..7 {
            harness.close("exit 255");
            delays.push(harness.wait_for_launch(1000));
        }
        assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30]);
        let mut last = 0;
        for _ in 0..33 {
            harness.close("exit 255");
            last = harness.wait_for_launch(1000);
        }
        assert_eq!(last, 300);
        assert_eq!(harness.transport.launched(), 41, "it never stops");
    }

    #[test]
    fn a_healthy_connection_resets_the_backoff_and_the_warnings() {
        let mut harness = Harness::started();
        for reason in ["exit 255", "exit 255", "exit 1"] {
            harness.close(reason);
            harness.advance(400);
            harness.tick();
        }
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        harness.close("exit 255");
        assert_eq!(
            harness.warnings(),
            3,
            "one warning per failure episode or changed reason"
        );
        assert_eq!(harness.wait_for_launch(10), 1, "one second was enough again");
    }

    #[test]
    fn a_quiet_stream_goes_stale_and_any_frame_keeps_it_fresh() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        for rev in 2..8 {
            harness.advance(20);
            harness.deliver(&line(Body::Ping, 7, rev));
            harness.tick();
        }
        assert!(!harness.transport.link(0).0.borrow().stopped);
        harness.advance(29);
        harness.tick();
        assert!(!harness.transport.link(0).0.borrow().stopped);
        harness.advance(2);
        harness.tick();
        assert!(harness.transport.link(0).0.borrow().stopped);
        assert_eq!(
            harness.connections().last(),
            Some(&RemoteConnection::Failed("no frames for 30 seconds".to_owned()))
        );
    }

    #[test]
    fn a_launch_over_ssh_follows_the_connect_timeout_and_waits_for_it() {
        use crate::remote::connect_timeout::{self, ConnectTimeouts};
        let mut timeouts = ConnectTimeouts::default();
        timeouts.set_for("buildbox", 40);
        connect_timeout::install(timeouts);
        let argv = crate::remote::tree::ssh_arguments("buildbox", false);
        let mut harness = Harness::new(Some(1));
        harness.client = PresentationClient::new(Uuid::new_v4(), 1, argv, Some(1)).over_ssh_to("buildbox");
        let mut timeouts = ConnectTimeouts::default();
        timeouts.set_for("buildbox", 50);
        connect_timeout::install(timeouts);
        harness.start();
        assert!(
            harness.transport.launches.borrow()[0]
                .0
                .contains(&"ConnectTimeout=50".to_owned())
        );
        // no first frame yet: the connect's 50 s, then the stale limit
        harness.advance(50 + 30);
        harness.tick();
        assert!(!harness.transport.link(0).0.borrow().stopped);
        harness.advance(1);
        harness.tick();
        assert!(harness.transport.link(0).0.borrow().stopped);
        connect_timeout::install(ConnectTimeouts::default());
    }

    #[test]
    fn an_origin_without_the_capability_is_never_launched() {
        let mut harness = Harness::new(None);
        harness.start();
        harness.advance(1000);
        harness.tick();
        assert_eq!(harness.transport.launched(), 0);
        assert_eq!(harness.connections(), [RemoteConnection::Unsupported]);
    }

    #[test]
    fn stopping_ends_the_link_and_nothing_reconnects_until_started_again() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        harness.client.stop();
        harness.close("exit 143");
        harness.advance(1000);
        harness.tick();
        assert!(harness.transport.link(0).0.borrow().stopped);
        assert_eq!(harness.transport.launched(), 1);
        harness.start();
        let snapshot = PresentationSnapshot {
            status: Some(blocked()),
            ..PresentationSnapshot::default()
        };
        harness.connect(snapshot, 9, PresentationMode::Mirror);
        assert_eq!(harness.transport.launched(), 2);
        assert_eq!(harness.statuses().last(), Some(&Some(blocked())));
    }

    #[test]
    fn a_late_report_from_an_earlier_link_does_not_touch_the_current_one() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        harness.close("exit 255");
        harness.advance(1);
        harness.tick();
        // a queued line of the first launch is not taken for the current link's first frame
        let hello = PresentationHello {
            version: 1,
            kinds: vec!["status".to_owned()],
            mode: PresentationMode::Mirror,
            device: None,
        };
        let effects = harness.client.receive(1, &line(Body::Hello(hello), 7, 0), harness.now);
        assert!(effects.is_empty());
        let snapshot = PresentationSnapshot {
            status: Some(blocked()),
            ..PresentationSnapshot::default()
        };
        harness.connect(snapshot, 9, PresentationMode::Mirror);
        let effects = harness.client.link_closed(1, "exit 255", harness.now);
        assert!(effects.is_empty());
        assert_eq!(harness.connections().last(), Some(&RemoteConnection::Connected));
        assert_eq!(harness.statuses().last(), Some(&Some(blocked())));
    }

    #[test]
    fn ended_stops_the_client_for_good_and_an_ack_answers_a_ping() {
        let mut harness = Harness::started();
        harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
        assert!(harness.client.ping());
        let pings = harness
            .transport
            .link(0)
            .0
            .borrow()
            .sent
            .iter()
            .filter(|frame| frame.body == Body::Ping)
            .count();
        assert_eq!(pings, 1);
        harness.deliver(&line(Body::Ack, 7, 2));
        assert!(harness.effects.contains(&ClientEffect::Acked));
        harness.deliver(&line(Body::Ended, 7, 3));
        assert!(harness.effects.contains(&ClientEffect::Ended));
        assert!(harness.transport.link(0).0.borrow().stopped, "the link stops");
        let launched = harness.transport.launched();
        harness.advance(600);
        harness.tick();
        assert_eq!(harness.transport.launched(), launched, "an ended row never reconnects");
        assert!(!harness.client.ping(), "a stopped client pings nothing");
    }

    // MARK: - lead devices and view reports

    fn answered(kinds: &[&str], generation: i64) -> Vec<u8> {
        line(
            Body::Hello(PresentationHello {
                version: 1,
                kinds: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
                mode: PresentationMode::Mirror,
                device: None,
            }),
            generation,
            0,
        )
    }

    fn view_reports(harness: &Harness) -> Vec<(Vec<Uuid>, Option<bool>)> {
        sent_bodies(harness)
            .into_iter()
            .filter_map(|body| match body {
                Body::ViewReport(report) => Some((report.panes, report.in_use)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn only_a_desktop_lists_the_lead_device_and_the_view_report() {
        for desktop in [false, true] {
            let mut client = PresentationClient::new(Uuid::new_v4(), 1, Vec::new(), Some(1));
            client.set_desktop(desktop);
            let kinds = client.hello_kinds();
            for kind in DESKTOP_KINDS {
                assert_eq!(kinds.iter().any(|listed| listed == kind), desktop, "{kind}");
            }
            for phone in [super::super::hub::ASKS_ONLY_KIND, super::super::hub::APPEARANCE_KIND] {
                assert!(!kinds.iter().any(|listed| listed == phone), "{phone}");
            }
        }
    }

    #[test]
    fn a_phone_names_its_device_and_takes_the_look_that_any_other_viewer_drops() {
        let look = || PresentationAppearance {
            background: Some("#101010".to_owned()),
            ..PresentationAppearance::default()
        };
        for phone in [true, false] {
            let mut harness = Harness::new(Some(1));
            harness.client.set_takes_look(phone);
            harness.client.set_device(phone.then_some(PresentationDevice::Android));
            harness.start();
            let Body::Hello(hello) = harness.transport.link(0).0.borrow().sent[0].body.clone() else {
                panic!("the first frame is the hello")
            };
            assert_eq!(hello.device.as_deref(), phone.then_some("android"));
            assert_eq!(hello.kinds.iter().any(|kind| kind == APPEARANCE_KIND), phone);
            harness.connect(PresentationSnapshot::default(), 7, PresentationMode::Mirror);
            harness.deliver(&line(Body::Appearance(look()), 7, 2));
            let looks: Vec<_> = harness
                .effects
                .iter()
                .filter_map(|effect| match effect {
                    ClientEffect::Look(look) => Some(look.as_deref().cloned()),
                    _ => None,
                })
                .collect();
            let wanted = if phone { vec![None, Some(look())] } else { Vec::new() };
            assert_eq!(looks, wanted);
        }
    }

    #[test]
    fn a_view_report_goes_on_a_change_and_repeats_only_while_there_is_a_view_or_a_use() {
        let pane = Uuid::from_u128(7);
        let shown = || BTreeSet::from([pane]);
        let mut harness = Harness::started();
        harness.client.report_views(shown(), Some(true), harness.now);
        harness.deliver(&answered(&[VIEW_REPORT_KIND], 7));
        let say = |harness: &mut Harness, panes: BTreeSet<Uuid>, in_use, after| {
            harness.advance(after);
            harness.client.report_views(panes, in_use, harness.now);
        };
        say(&mut harness, shown(), Some(true), 0);
        say(&mut harness, shown(), Some(true), 4);
        assert_eq!(
            view_reports(&harness),
            [(vec![pane], Some(true))],
            "nothing before the hello"
        );
        say(&mut harness, shown(), Some(true), 1);
        say(&mut harness, BTreeSet::new(), Some(true), 1);
        say(&mut harness, BTreeSet::new(), Some(true), 5);
        say(&mut harness, BTreeSet::new(), Some(false), 1);
        say(&mut harness, BTreeSet::new(), Some(false), 60);
        assert_eq!(
            view_reports(&harness)[1..],
            [
                (vec![pane], Some(true)),
                (vec![], Some(true)),
                (vec![], Some(true)),
                (vec![], Some(false)),
            ]
        );
    }

    #[test]
    fn a_reconnect_reports_the_view_again_and_an_origin_without_the_kind_gets_none() {
        let mut harness = Harness::started();
        harness.deliver(&answered(&[VIEW_REPORT_KIND], 7));
        harness.client.report_views(BTreeSet::new(), Some(true), harness.now);
        harness.close("gone");
        harness.wait_for_launch(60);
        harness.deliver(&answered(&[VIEW_REPORT_KIND], 8));
        harness.client.report_views(BTreeSet::new(), Some(true), harness.now);
        let second = harness.transport.link(1).0.borrow().sent.last().unwrap().body.clone();
        assert!(matches!(second, Body::ViewReport(_)), "{second:?}");

        let mut older = Harness::started();
        older.deliver(&answered(&["status"], 7));
        older.client.report_views(BTreeSet::new(), Some(true), older.now);
        assert!(view_reports(&older).is_empty());
    }

    #[test]
    fn an_observer_reports_the_use_and_no_pane() {
        let mut harness = observer();
        harness.deliver(&observer_hello(&OBSERVER_KINDS));
        let pane = BTreeSet::from([Uuid::from_u128(7)]);
        harness.client.report_views(pane, Some(true), harness.now);
        assert_eq!(view_reports(&harness), [(vec![], Some(true))]);
    }
}
