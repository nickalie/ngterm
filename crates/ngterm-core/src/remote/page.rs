//! Pages handed to the viewer presenting a session, on the origin (upstream's `AppStore+RemotePage.swift` and the page
//! arms of `ControlServer+SessionActions.swift`).
//!
//! A phone has rules of its own ([`super::phone_page`]).
//!
//! A page opened on a session another machine presents goes to that machine under the program overlay placement rule
//! (always on a headless origin, which has no local page surface):
//! the slot is reserved here (a [`RemotePage`] in its [`RemoteOverlaySlot`]), the page's outcome is registered pending
//! and a `page.request` carries a single-use claim token. Nothing renders here. The presenter's `page.state` reports
//! are mirrored into the read-back; hide, show, reload, history and resize are sequence-numbered `page.command`s; a
//! close here, a rejection or close there and the session's removal end the page, keeping an answer already submitted.
//!
//! An image, Markdown, text or clicked HTML page (#891, #917) goes only to a presenter whose hello lists the kind
//! ([`super::hub::PAGE_CONTENT_KIND`], [`super::hub::PAGE_DOCUMENT_KIND`]), read here first as an open reads it, a
//! picture with its probed pixels, which that presenter fits to its own screen (`presenter_sized`). A Markdown page's
//! link grant (#931) goes only to a presenter listing [`super::hub::PAGE_LINKS_KIND`]; any other is handed the page,
//! and its channel serves it, without links or navigation. The slot keeps the grant, so a later presenter that lists
//! links gets it back when the page is handed on.
//!
//! "The presenter" here is the viewer a page goes to ([`Core::page_recipient`]): the viewer leading its pane, or for a
//! forwarded click the viewer that clicked, else the viewer showing the session's pages ([`super::hub::Surface::Pages`]):
//! the presenter, or when it lists no page kinds, a viewer beside it that does (this build's extension). That
//! viewer owns the page: its commands go to it and only its reports count.
//!
//! The presenter's loss, its page channel's helper going, an unclaimed channel page's claim window passing and the
//! presenter's `page.detached` (its own helper for the page ended) park the page instead (an extension beyond upstream,
//! where they end it, the last one being a `page.closed` there): the slot stays reserved, the outcome pending, and the
//! presenter, when it stays and still holds a replica, is told to drop it. The page channel is a connection of its own,
//! so its end can overtake the presenter's close of the page: the report's `offer` tells that close, which still ends
//! the page, from the answer to the drop and from a report about an earlier hand-over. The next presenter of the
//! session that speaks pages is handed every parked page again as a fresh `page.request`
//! ([`Core::hand_on_parked_pages`]), in the order they were opened, a pane page once its pane is laid out; the
//! placement rule is not run again, as a parked page belongs to the session's viewer. A parked page closes here like
//! any page, telling no presenter; its visibility and size are recorded for the hand-on, and what needs a page shown is
//! refused.

use std::borrow::Cow;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::frames::{
    self, Body, PresentationFrame, PresentationPage, PresentationPageAction, PresentationPageChange,
    PresentationPageCommand, PresentationPageSource, PresentationPane,
};
use super::hub::{
    PAGE_ACCEPT_KIND, PAGE_CONTENT_KIND, PAGE_DOCUMENT_KIND, PAGE_KINDS, PAGE_LINKS_KIND, PAGE_PDF_KIND,
    PAGE_TEXT_KIND, Surface,
};
use super::page_serve::ServedPage;
use crate::Core;
use crate::commands::overlay_page::PageOpening;
use crate::html::image_page::{BASE_PERCENT, ImagePixels};
use crate::html::{self, HtmlNavigation, HtmlOverlay, HtmlSource, errors};
use crate::model::{HandedOn, OverlayPane, OverlayPointSize, OverlaySize, RemoteOverlaySlot, RemotePage, Session};
use crate::pane_env::uuid_string;

/// How long a handed-over page that fetches over a channel waits for it to be claimed (upstream's `pageClaimWindow`).
pub const PAGE_CLAIM_WINDOW: Duration = Duration::from_secs(30);
/// How long after the claim window the expiry runs, so a claim made at its deadline is not raced (upstream's `+ 0.1`).
const CLAIM_EXPIRY_SLACK: Duration = Duration::from_millis(100);

/// Upstream's `OverlayHtmlError.remotePage`: the file manager and the browser are refused for a page shown on the
/// presenting machine that it fetches from here (every page but a URL page).
pub(crate) const REMOTE_PAGE: &str = "page is shown on another machine";
/// Upstream's `OverlayHtmlError.remoteLoopback`.
pub(crate) const REMOTE_LOOPBACK: &str =
    "a loopback url names this machine, so the machine presenting the session cannot load it";
/// Upstream's `OverlayHtmlError.remoteTooLarge`.
pub(crate) const REMOTE_TOO_LARGE: &str = "page too large to show on another machine";
/// Upstream's `OverlayResultError.viewerGone`.
pub(crate) const VIEWER_GONE: &str = "the viewer showing this overlay is gone";

/// What [`open_remote_page`] did with a page (upstream's `RemotePageOpen`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemotePageOpen {
    /// No presenter, or the placement rule keeps the page here.
    Local,
    /// The slot holds an overlay, local or remote.
    SlotTaken,
    /// The session has no pane in the requested role.
    PaneMissing,
    /// The presenter cannot show pages, or not this kind of page, so the page is refused.
    Unsupported,
    /// A URL on this machine's loopback names a server the presenter cannot reach.
    Loopback,
    /// The request would not fit one presentation frame.
    TooLarge,
    Opened,
}

/// How a page command addressed to a slot ended (upstream's `RemotePageCommand`): the slot holds no page shown on the
/// presenting machine, the command was queued for that machine (not proof it applied it), or it was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemotePageCommand {
    Local,
    Sent,
    Refused(&'static str),
}

/// A page's full source on the wire (upstream's `presentationSource`): a replica, itself shown for another machine, is
/// never handed on, and an image only with its probed size, `image_pixels`.
pub(crate) fn presentation_source(
    source: &HtmlSource,
    image_pixels: Option<ImagePixels>,
) -> Option<PresentationPageSource> {
    match source {
        HtmlSource::File { path, grant_root } => Some(PresentationPageSource::File {
            path: path.clone(),
            grant_root: grant_root.clone(),
        }),
        HtmlSource::Url(url) => Some(PresentationPageSource::Url {
            address: url.as_str().to_owned(),
        }),
        HtmlSource::Image { path } => image_pixels.map(|pixels| PresentationPageSource::Image {
            path: path.clone(),
            width: pixels.width,
            height: pixels.height,
        }),
        HtmlSource::Markdown { path } => Some(PresentationPageSource::Markdown { path: path.clone() }),
        HtmlSource::Text { path, line } => Some(PresentationPageSource::Text {
            path: path.clone(),
            line: *line,
        }),
        HtmlSource::Document { path } => Some(PresentationPageSource::Document { path: path.clone() }),
        HtmlSource::Pdf { path } => Some(PresentationPageSource::Pdf { path: path.clone() }),
        HtmlSource::Replica { .. } | HtmlSource::Unreadable { .. } => None,
    }
}

/// Whether viewer `owner` builds a page of `source`: a content page needs [`PAGE_CONTENT_KIND`] in its hello, a clicked
/// document [`PAGE_DOCUMENT_KIND`] and a PDF file [`PAGE_PDF_KIND`] too, since an older viewer fails its whole stream on
/// a source it cannot decode (upstream's guards in `openRemotePage`); a log page also needs [`PAGE_TEXT_KIND`], as an
/// older viewer would show it as a static page, and a page that accepts files [`PAGE_ACCEPT_KIND`] (upstream's
/// `presenterShows`).
pub(super) fn presenter_builds(core: &Core, owner: i64, needs: PageNeeds<'_>) -> bool {
    let hub = &core.remote.hub;
    if needs.accepts && !hub.supports(PAGE_ACCEPT_KIND, owner) {
        return false;
    }
    let content = !matches!(needs.source, HtmlSource::File { .. } | HtmlSource::Url(_));
    if content && !hub.supports(PAGE_CONTENT_KIND, owner) {
        return false;
    }
    if needs.log && !hub.supports(PAGE_TEXT_KIND, owner) {
        return false;
    }
    match needs.source {
        HtmlSource::Document { .. } => hub.supports(PAGE_DOCUMENT_KIND, owner),
        HtmlSource::Pdf { .. } => hub.supports(PAGE_PDF_KIND, owner),
        _ => true,
    }
}

/// What a page asks of the viewer that shows it (upstream's `RemotePageNeeds`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct PageNeeds<'a> {
    pub(super) source: &'a HtmlSource,
    /// The page, when it is open already.
    pub(super) opened: Option<Uuid>,
    log: bool,
    accepts: bool,
}

impl<'a> PageNeeds<'a> {
    pub(super) fn of(page: &'a HtmlOverlay) -> Self {
        Self {
            source: &page.source,
            opened: Some(page.id),
            log: page.text_log.is_some(),
            accepts: page.flags.accept_files,
        }
    }

    fn of_opening(opening: &'a PageOpening) -> Self {
        Self {
            source: &opening.source,
            opened: None,
            log: opening.text_log.is_some(),
            accepts: opening.flags.accept_files,
        }
    }
}

/// The identity of the pane `pane` addresses, `None` for the session-wide slot.
///
/// # Errors
///
/// [`RemotePageOpen::PaneMissing`] for a split pane the session does not have.
pub(super) fn slot_identity(session: &Session, pane: Option<OverlayPane>) -> Result<Option<Uuid>, RemotePageOpen> {
    match pane {
        None => Ok(None),
        Some(OverlayPane::Left) => Ok(Some(session.pane_identity)),
        Some(OverlayPane::Right) => session.split_pane_identity.map(Some).ok_or(RemotePageOpen::PaneMissing),
    }
}

/// The `page.request` for `overlay` opened as `opening` asks, in the slot of the pane `identity` names.
fn page_request(
    overlay: &HtmlOverlay,
    opening: &PageOpening,
    source: PresentationPageSource,
    identity: Option<Uuid>,
    token: String,
    size: OverlaySize,
) -> PresentationPage {
    let flags = overlay.flags;
    PresentationPage {
        width: size.points.width,
        height: size.points.height,
        page: uuid_string(overlay.id),
        token,
        source,
        identity: overlay.identity(),
        chromeless: flags.chromeless,
        javascript: flags.javascript,
        navigation: flags.navigation,
        browse: flags.browse,
        persistent: flags.persistent,
        background_color: opening.background_color.clone(),
        pane: identity.map(PresentationPane::Identity),
        size_percent: size.percent,
        follow: opening.follow,
        markdown_links: overlay.markdown_links.clone(),
        text_log: overlay.text_log,
        text_seed: None,
        offer: None,
        accept_files: flags.accept_files.then_some(true),
    }
}

/// Whether the page in `slot`, parked or about to be, can be handed on now: its pane is laid out, and no page reserved
/// before it waits. The viewer stacks a pane page over the session-wide page open when it arrives and `page.request`
/// carries no stacking of its own. So while a pane page waits for its pane, the session-wide page reserved after it
/// waits too, and so does every page reserved after that one.
pub(super) fn page_ready(session: &Session, slot: &RemoteOverlaySlot) -> bool {
    let laid = |slot: &RemoteOverlaySlot| slot.pane.is_none_or(|pane| session.renders_overlay_pane(pane));
    let mut pane_waits = false;
    let slots = session.remote_overlays().slots().iter();
    for before in slots.take_while(|before| before.job != slot.job) {
        if before.page.as_ref().is_some_and(|page| page.parked) {
            pane_waits |= !laid(before);
            if pane_waits && before.pane.is_none() {
                return false;
            }
        }
    }
    laid(slot) && !(pane_waits && slot.pane.is_none())
}

fn hide_command(page: String, seq: i64) -> PresentationPageCommand {
    PresentationPageCommand {
        width: None,
        height: None,
        page,
        seq,
        action: PresentationPageAction::Hide,
        size_percent: None,
        merge: None,
        toggle: None,
        query: None,
        step: None,
        file: None,
    }
}

/// `overlay` as viewer `owner` is handed it (upstream's `sendPageRequest`): a link grant only to one listing
/// [`PAGE_LINKS_KIND`], any other gets the page without links or navigation, so it keeps the rules it knows. The record
/// the claim serves from is this same page, so the request and the serving agree; the slot's page holds the grant
/// ([`RemotePage::held_links`]) for the next offer.
fn as_presented<'a>(core: &Core, owner: i64, overlay: &'a HtmlOverlay) -> Cow<'a, HtmlOverlay> {
    if overlay.markdown_links.is_none() || core.remote.hub.supports(PAGE_LINKS_KIND, owner) {
        Cow::Borrowed(overlay)
    } else {
        Cow::Owned(overlay.without_links())
    }
}

/// A pane page is full; point axes only apply to a floating session-wide page.
fn page_size(opening: &PageOpening) -> OverlaySize {
    let percent = opening
        .size_percent
        .filter(|_| opening.pane.is_none())
        .map(|percent| percent.clamp(1, 100));
    let points = if percent.is_some() {
        opening.points
    } else {
        OverlayPointSize::default()
    };
    OverlaySize { percent, points }
}

/// The viewer a page opening on `identity`'s pane goes to: the viewer that clicked it, else the one its pane routes to
/// while the pane presents remotely; `None` keeps it here.
fn page_owner(core: &Core, found: &Session, identity: Option<Uuid>, opening: &PageOpening) -> Option<i64> {
    if !core.presents_remotely(found, identity) {
        return None;
    }
    opening.forwarded_to.or_else(|| {
        let pane = identity.unwrap_or(found.pane_identity);
        core.page_route(found.id(), pane, PageNeeds::of_opening(opening))
    })
}

/// Hands `overlay` to the viewer leading its pane under the program overlay placement rule, or for a forwarded click to
/// the viewer that clicked (upstream's `openRemotePage`): it reserves the slot, registers the page's outcome pending
/// and asks that viewer to show it. A headless origin parks a page that the phone with the route cannot show.
/// Nothing is mounted here. The request is encoded before anything changes, as a frame over the cap would fail the
/// offer and drop the presenter with every page it shows.
pub(crate) fn open_remote_page(
    core: &mut Core,
    window: Uuid,
    session: Uuid,
    overlay: &HtmlOverlay,
    opening: &PageOpening,
) -> RemotePageOpen {
    let slot = opening.pane;
    let Some(source) = presentation_source(&overlay.source, opening.image_pixels) else {
        return RemotePageOpen::Local;
    };
    let Some(found) = core.library().store(window).and_then(|store| store.session(session)) else {
        return RemotePageOpen::Local;
    };
    let replaces = opening.forwarded_to.is_some() && holds_hidden_clicked_page(found, slot);
    if (found.remote_overlays().slot(slot).is_some() && !replaces) || found.local_overlay_holds(slot) {
        return RemotePageOpen::SlotTaken;
    }
    let identity = match slot_identity(found, slot) {
        Ok(identity) => identity,
        Err(refusal) => return refusal,
    };
    let owner = page_owner(core, found, identity, opening);
    if owner.is_none() && !core.holds_new_page(found, identity) {
        return RemotePageOpen::Local;
    }
    if let Some(refusal) = owner.and_then(|owner| presenter_refusal(core, owner, overlay)) {
        return refusal;
    }
    let held_links = overlay.markdown_links.clone();
    let overlay = owner.map_or(Cow::Borrowed(overlay), |owner| as_presented(core, owner, overlay));
    let token = uuid_string(Uuid::new_v4());
    let size = page_size(opening);
    let presenter_sized = presenter_fits(&source, slot, size.percent);
    let channel = source.uses_channel();
    let sent = OverlaySize {
        points: owner.map_or(size.points, |owner| core.presentable_points(owner, size.points)),
        ..size
    };
    let hud = found.overlay.hud_active();
    let mut request = page_request(&overlay, opening, source, identity, token.clone(), sent);
    let on_phone = owner.is_some_and(|owner| core.is_phone(owner));
    let offer = owner.and_then(|owner| core.remote.hub.new_offer(owner));
    request.offer = offer;
    let request = Body::PageRequest(request);
    if !fits_one_frame(&request) {
        return RemotePageOpen::TooLarge;
    }
    if replaces {
        close_replaced_page(core, window, session, slot);
    }
    let Some(store) = core.library_mut().store_mut(window) else {
        return RemotePageOpen::Local;
    };
    if slot.is_none() && hud {
        store.close_hud(session);
    }
    let page = overlay.id;
    let mut reserved = RemotePage::new(overlay.into_owned(), token, Instant::now() + PAGE_CLAIM_WINDOW);
    reserved.background_color.clone_from(&opening.background_color);
    reserved.image_pixels = opening.image_pixels;
    reserved.held_links = held_links;
    reserved.offer = offer;
    reserved.parked = owner.is_none();
    reserved.hold.comes_home = on_phone;
    store.reserve_remote_overlay(
        session,
        opened_slot(reserved, slot, owner.unwrap_or_default(), size, presenter_sized),
    );
    core.register_viewer_page_outcome(page);
    if let Some(owner) = owner {
        core.remote.hub.send_to_owner(request, owner);
        core.arm_page_claim_expiry(channel);
    }
    core.run_hub_events();
    RemotePageOpen::Opened
}

/// The slot of a page just opened. The presenter sizes an unsized picture itself, as a floating panel at the base
/// percent, so the slot records that percent: the tree then reads it floating and a point resize has a percent to keep.
fn opened_slot(
    opened: RemotePage,
    pane: Option<OverlayPane>,
    owner: i64,
    size: OverlaySize,
    presenter_sized: bool,
) -> RemoteOverlaySlot {
    RemoteOverlaySlot {
        points: size.points,
        job: uuid_string(opened.overlay.id),
        pane,
        owner,
        size_percent: if presenter_sized {
            Some(BASE_PERCENT)
        } else {
            size.percent
        },
        wait: false,
        ended: false,
        page: Some(opened),
        presenter_sized,
        request: None,
    }
}

/// Why viewer `owner` cannot be handed `page`: it lacks the page kinds or the kind this page needs, or the
/// page is a loopback URL it cannot reach.
fn presenter_refusal(core: &Core, owner: i64, page: &HtmlOverlay) -> Option<RemotePageOpen> {
    if !shows_pages(core, owner) || !presenter_builds(core, owner, PageNeeds::of(page)) {
        return Some(RemotePageOpen::Unsupported);
    }
    unreachable_loopback(core, owner, &page.source).then_some(RemotePageOpen::Loopback)
}

/// Whether viewer `owner` speaks every [`PAGE_KINDS`].
pub(super) fn shows_pages(core: &Core, owner: i64) -> bool {
    PAGE_KINDS.iter().all(|kind| core.remote.hub.supports(kind, owner))
}

/// Closes the hidden clicked page a forwarded click replaces, last of all, so a refused open never costs it; the
/// presenter is told before the new page is asked for.
fn close_replaced_page(core: &mut Core, window: Uuid, session: Uuid, slot: Option<OverlayPane>) {
    if core
        .library_mut()
        .store_mut(window)
        .is_some_and(|store| store.close_remote_overlay(session, slot))
    {
        core.settle_remote_overlays();
    }
}

/// Whether `slot` holds a clicked page the presenting machine hides, the one occupant a forwarded click replaces
/// (upstream's `holdsHiddenClickedRemotePage`).
fn holds_hidden_clicked_page(session: &Session, slot: Option<OverlayPane>) -> bool {
    session
        .remote_overlays()
        .slot(slot)
        .and_then(|held| held.page.as_ref())
        .is_some_and(|page| page.overlay.clicked && page.effective_hidden())
}

/// Whether the presenter fits a page of `source` in `slot` itself: a session-wide picture the caller gave no size.
fn presenter_fits(source: &PresentationPageSource, slot: Option<OverlayPane>, percent: Option<i64>) -> bool {
    matches!(source, PresentationPageSource::Image { .. }) && slot.is_none() && percent.is_none()
}

/// Whether `body` encodes into one presentation frame, at the largest generation and revision it could carry.
fn fits_one_frame(body: &Body) -> bool {
    let probe = PresentationFrame {
        generation: i64::MAX,
        rev: i64::MAX,
        body: body.clone(),
    };
    frames::encode(&probe).is_ok()
}

/// Whether `source` is a URL on this machine's loopback that viewer `owner` cannot reach: the address it would load, as
/// the URL standard spells it, so a loopback alias counts too, unless that viewer forwards this machine's loopback to
/// its own ([`super::page_tunnel`]).
pub(super) fn unreachable_loopback(core: &Core, owner: i64, source: &HtmlSource) -> bool {
    let HtmlSource::Url(url) = source else {
        return false;
    };
    let kind = if html::is_localhost_name(url.as_str()) {
        super::page_tunnel::TUNNEL_NAMES_KIND
    } else if html::is_loopback(url.as_str()) {
        super::page_tunnel::TUNNEL_KIND
    } else {
        return false;
    };
    !core.remote.hub.supports(kind, owner)
}

/// Where a page handed to the presenter is reserved now (upstream's `remotePagePlace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RemotePagePlace {
    pub window: Uuid,
    pub session: Uuid,
    pub pane: Option<OverlayPane>,
}

impl Core {
    /// Whether the placement rule hands a page in `pane`'s slot of `session` to a viewer (upstream's
    /// `pageBelongsRemote`): one takes it ([`Self::page_recipient`]).
    pub(crate) fn page_belongs_remote(&self, session: Uuid, pane: Option<OverlayPane>) -> bool {
        self.page_recipient(session, pane).is_some()
    }

    /// The token of the viewer a page in `pane`'s slot of `session` goes to (upstream's `pageRecipient`): the target
    /// pane, or the primary one for the session-wide slot, presents remotely and a viewer that leads it, or else shows
    /// the session's pages, takes it.
    pub(crate) fn page_recipient(&self, session: Uuid, pane: Option<OverlayPane>) -> Option<i64> {
        let found = self.presented_session(session)?;
        let identity = slot_identity(found, pane).ok()?;
        self.surface_recipient(Surface::Pages, found, identity)
    }

    /// Whether the page that `opening` asks for is reserved for a viewer: one takes it ([`Self::opening_recipient`]),
    /// or it waits for one. A local open is refused then: it would render where nobody looks.
    pub(crate) fn opening_leaves(&self, session: Uuid, opening: &PageOpening) -> bool {
        let held = || {
            let found = self.presented_session(session)?;
            let identity = slot_identity(found, opening.pane).ok()?;
            Some(self.holds_new_page(found, identity))
        };
        self.opening_recipient(session, opening).is_some() || held().unwrap_or(false)
    }

    /// [`Self::page_recipient`] for the page that `opening` asks for, which a phone that cannot show it does not get. A
    /// page of a forwarded click keeps the plain rule.
    pub(crate) fn opening_recipient(&self, session: Uuid, opening: &PageOpening) -> Option<i64> {
        if opening.forwarded_to.is_some() {
            return self.page_recipient(session, opening.pane);
        }
        let found = self.presented_session(session)?;
        let identity = slot_identity(found, opening.pane).ok()?;
        page_owner(self, found, identity, opening)
    }

    /// The page in `pane`'s slot of `session` shown on the presenting machine, if one is.
    fn remote_page(&self, session: Uuid, pane: Option<OverlayPane>) -> Option<&RemotePage> {
        self.presented_session(session)?
            .remote_overlays()
            .slot(pane)?
            .page
            .as_ref()
    }

    /// Whether `slot` holds a page shown on the stream it was handed to: not parked, and that stream is still up.
    pub(super) fn page_shown_by_owner(&self, slot: &RemoteOverlaySlot) -> bool {
        slot.page.as_ref().is_some_and(|page| !page.parked) && self.remote.hub.is_connected(slot.owner)
    }

    /// Asks the presenter to act on the page in `pane`'s slot (upstream's `sendRemotePageCommand`); false when no remote
    /// page sits there, it is parked, or the stream it was handed to is gone. A hide or show is recorded as the pending
    /// visibility.
    pub(crate) fn send_remote_page_command(
        &mut self,
        session: Uuid,
        pane: Option<OverlayPane>,
        action: PresentationPageAction,
        size: OverlaySize,
        merge: Option<bool>,
    ) -> bool {
        let Some(owner) = self
            .presented_session(session)
            .and_then(|found| found.remote_overlays().slot(pane))
            .filter(|slot| self.page_shown_by_owner(slot))
            .map(|slot| slot.owner)
        else {
            return false;
        };
        let Some((job, seq)) = self
            .library_mut()
            .store_for_session_mut(session)
            .and_then(|store| store.number_remote_page_command(session, pane, action))
        else {
            return false;
        };
        let command = PresentationPageCommand {
            width: size.points.width,
            height: size.points.height,
            page: job,
            seq,
            action,
            size_percent: size.percent,
            merge,
            toggle: None,
            query: None,
            step: None,
            file: None,
        };
        self.remote.hub.send_to_owner(Body::PageCommand(command), owner)
    }

    /// Runs a toolbar navigation on the page in `pane`'s slot when the presenting machine shows it (upstream's
    /// `navigateRemotePage`): history goes over; the browser only for a URL page, every page it fetches from here (a
    /// file or content page) being refused like a file page; the file manager never, a URL page keeping the answer it
    /// gets here.
    pub(crate) fn navigate_remote_page(
        &mut self,
        session: Uuid,
        pane: Option<OverlayPane>,
        navigation: HtmlNavigation,
    ) -> RemotePageCommand {
        let Some(shown) = self.remote_page(session, pane) else {
            return RemotePageCommand::Local;
        };
        let file = !matches!(shown.overlay.source, HtmlSource::Url(_));
        match navigation {
            HtmlNavigation::Back => self.deliver_remote_page_command(session, pane, PresentationPageAction::Back),
            HtmlNavigation::Forward => self.deliver_remote_page_command(session, pane, PresentationPageAction::Forward),
            HtmlNavigation::Browser | HtmlNavigation::Finder if file => RemotePageCommand::Refused(REMOTE_PAGE),
            HtmlNavigation::Browser => self.deliver_remote_page_command(session, pane, PresentationPageAction::Browser),
            HtmlNavigation::Finder => RemotePageCommand::Refused(errors::FINDER_REQUIRES_FILE),
        }
    }

    /// Asks the presenting machine to reload the page in `pane`'s slot, its original source or what it shows now
    /// (upstream's `reloadRemotePage`).
    pub(crate) fn reload_remote_page(
        &mut self,
        session: Uuid,
        pane: Option<OverlayPane>,
        current: bool,
    ) -> RemotePageCommand {
        if self.remote_page(session, pane).is_none() {
            return RemotePageCommand::Local;
        }
        let action = if current {
            PresentationPageAction::ReloadCurrent
        } else {
            PresentationPageAction::ReloadOriginal
        };
        self.deliver_remote_page_command(session, pane, action)
    }

    fn deliver_remote_page_command(
        &mut self,
        session: Uuid,
        pane: Option<OverlayPane>,
        action: PresentationPageAction,
    ) -> RemotePageCommand {
        if self.send_remote_page_command(session, pane, action, OverlaySize::default(), None) {
            RemotePageCommand::Sent
        } else {
            RemotePageCommand::Refused(VIEWER_GONE)
        }
    }

    /// Whether a report of viewer `from` under `offer` is about the hand-over `slot`'s page is in now. A parked page is
    /// still in its last one: the end of its channel can overtake the viewer's close. A report without an offer counts
    /// only from the holder, as it cannot be told from the answer to the park.
    fn reports_current_hand_over(slot: &RemoteOverlaySlot, page: &RemotePage, from: i64, offer: Option<i64>) -> bool {
        match offer {
            Some(_) if offer != page.offer => false,
            Some(_) if page.parked => true,
            _ => !page.parked && slot.owner == from,
        }
    }

    /// Applies what viewer `from` reported about one of `session`'s pages (upstream's `receiveRemotePageFrame`): a state
    /// is mirrored, a rejection or close ends the page, a loss (`page.detached`, or the `channel-lost` reason) takes it
    /// from the viewer ([`Self::lose_page`]). A parked page only ends. A phone's close of the copy it lost ends the
    /// page also after it was offered again, and a refusal does not end each page ([`Self::keep_refused_page`]).
    pub(super) fn receive_remote_page_frame(&mut self, session: Uuid, from: i64, body: &Body) {
        let (job, offer) = match body {
            Body::PageState(state) => (&state.page, state.offer),
            Body::PageRejected(change) | Body::PageClosed(change) | Body::PageDetached(change) => {
                (&change.page, change.offer)
            }
            _ => return,
        };
        if let Body::PageClosed(change) = body
            && let Some(page) = self.page_closed_after_loss(session, change)
        {
            self.end_remote_page_anywhere(page);
            return;
        }
        let parked = self
            .presented_session(session)
            .and_then(|found| found.remote_overlays().slot_of_job(job))
            .and_then(|slot| slot.page.as_ref().map(|page| (slot, page)))
            .filter(|(slot, page)| Self::reports_current_hand_over(slot, page, from, offer))
            .map(|(_, page)| page.parked);
        let Some(parked) = parked else {
            return;
        };
        match body {
            Body::PageState(state) if !parked => {
                if let Some(store) = self.library_mut().store_for_session_mut(session) {
                    store.apply_remote_page_state(session, state);
                }
            }
            Body::PageDetached(_) => self.detach_remote_page(session, job),
            Body::PageRejected(change) | Body::PageClosed(change) if change.channel_lost() => {
                self.detach_remote_page(session, job);
            }
            Body::PageRejected(change) => {
                tracing::info!(
                    reason = change.reason.as_deref().unwrap_or(""),
                    "the presenter refused a page"
                );
                if !self.keep_refused_page(session, job, from) {
                    self.end_reported_page(session, job, parked);
                }
            }
            Body::PageClosed(_) => self.end_reported_page(session, job, parked),
            _ => {}
        }
    }

    /// The page that `change` closes by the copy a phone lost, when the end of that copy's channel overtook the close
    /// and the page was offered again since (upstream's `withdrawnOffer`).
    fn page_closed_after_loss(&self, session: Uuid, change: &PresentationPageChange) -> Option<Uuid> {
        let offer = change.offer.filter(|_| !change.channel_lost())?;
        let slot = self
            .presented_session(session)?
            .remote_overlays()
            .slot_of_job(&change.page)?;
        let page = slot.page.as_ref()?;
        (page.hold.withdrawn == Some(offer) && page.offer != Some(offer)).then_some(page.overlay.id)
    }

    pub(super) fn end_reported_page(&mut self, session: Uuid, job: &str, parked: bool) {
        let ended = self
            .library_mut()
            .store_for_session_mut(session)
            .and_then(|store| store.end_remote_page(session, job));
        if let Some(page) = ended {
            self.remote_page_ended(page);
        }
        if parked {
            // a parked pane page waiting for its pane may have held the pages after it back
            self.hand_on_parked_pages(session);
        }
    }

    /// A page closed here: the viewer `shown_on` names takes it down, and it ends (upstream's `closeRemoteOverlay`
    /// page arm).
    pub(super) fn close_remote_page(&mut self, page: Uuid, shown_on: Option<i64>) {
        if let Some(owner) = shown_on {
            let close = Body::PageClose(PresentationPageChange::page(uuid_string(page)));
            self.remote.hub.send_to_owner(close, owner);
        }
        self.remote_page_ended(page);
    }

    /// Sends a visibility request the model numbered, while the page is still held for the stream it was handed to.
    pub(super) fn deliver_page_command(&mut self, session: Uuid, command: PresentationPageCommand) {
        let owner = self
            .presented_session(session)
            .and_then(|found| found.remote_overlays().slot_of_job(&command.page))
            .filter(|slot| self.page_shown_by_owner(slot))
            .map(|slot| slot.owner);
        if let Some(owner) = owner {
            self.remote.hub.send_to_owner(Body::PageCommand(command), owner);
        }
    }

    /// A page handed to the presenting machine ended, by close, rejection or session removal: its
    /// outcome is dismissed unless it was answered (upstream's `endRemotePage` and `RemotePageEnds`).
    pub(super) fn remote_page_ended(&mut self, page: Uuid) {
        self.dismiss_page_outcome(page);
        self.shut_page_serve_channel(page);
    }

    /// Where page `page` is reserved now, `None` once it ended, parked or the viewer it was handed to left (upstream's
    /// `remotePagePlace`): a swap moves the slot.
    pub(crate) fn remote_page_place(&self, page: Uuid) -> Option<RemotePagePlace> {
        let job = uuid_string(page);
        let library = self.library();
        library.open_ids().into_iter().find_map(|window| {
            library.store(window)?.sessions().find_map(|session| {
                let slot = session.remote_overlays().slot_of_job(&job)?;
                self.page_shown_by_owner(slot).then_some(RemotePagePlace {
                    window,
                    session: session.id(),
                    pane: slot.pane,
                })
            })
        })
    }

    /// Ends page `page` wherever its reservation sits, which also tells the presenter (upstream's server-side
    /// `endRemotePage`): the slot is closed as `session.overlay.close` closes it.
    pub(super) fn end_remote_page_anywhere(&mut self, page: Uuid) {
        let job = uuid_string(page);
        let library = self.library();
        let found = library.open_ids().into_iter().find_map(|window| {
            library.store(window)?.sessions().find_map(|session| {
                let slot = session.remote_overlays().slot_of_job(&job)?;
                Some((window, session.id(), slot.pane))
            })
        });
        if let Some((window, session, pane)) = found
            && let Some(store) = self.library_mut().store_mut(window)
        {
            store.close_remote_overlay(session, pane);
            self.settle_remote_overlays();
        }
    }

    /// Takes page `page` from its viewer wherever its reservation sits, its channel's helper gone or its claim expired
    /// ([`Self::lose_page`]), and tells that viewer to drop its replica; a page already parked is left as it is.
    pub(super) fn park_remote_page_anywhere(&mut self, page: Uuid) {
        let job = uuid_string(page);
        let library = self.library();
        let found = library.open_ids().into_iter().find_map(|window| {
            library.store(window)?.sessions().find_map(|session| {
                let slot = session.remote_overlays().slot_of_job(&job)?;
                let shown = slot.page.as_ref().is_some_and(|page| !page.parked);
                shown.then_some((session.id(), slot.owner))
            })
        });
        if let Some((session, owner)) = found {
            self.lose_page(session, &job, page, owner);
            self.remote.hub.drop_page_replica(job, owner);
        }
    }

    /// Parks the pages viewer `owner` showed instead of ending them (an extension beyond upstream); a viewer still
    /// attached drops its replicas. A page whose pane `owner` still leads stays with it.
    pub(crate) fn pages_lost(&mut self, session: Uuid, owner: i64) {
        let kept = self.jobs_still_routed(Surface::Pages, session, owner);
        let pages = self
            .library_mut()
            .store_for_session_mut(session)
            .map(|store| store.park_remote_pages(session, owner, &kept))
            .unwrap_or_default();
        for page in pages {
            self.remote.hub.drop_page_replica(uuid_string(page), owner);
            self.shut_page_serve_channel(page);
        }
    }

    /// The jobs on `surface` that viewer `owner` holds in `session` and still takes, as it leads their pane
    /// ([`super::hub::PresentationHub::route_surface`], for a page [`Self::page_stays_with`]): losing the session's
    /// surface does not take them back.
    pub(crate) fn jobs_still_routed(&self, surface: Surface, session: Uuid, owner: i64) -> Vec<String> {
        let Some(found) = self.presented_session(session) else {
            return Vec::new();
        };
        found
            .remote_overlays()
            .slots()
            .iter()
            .filter(|slot| slot.owner == owner && slot.page.is_some() == (surface == Surface::Pages))
            .filter(|slot| {
                let identity = slot_identity(found, slot.pane).ok().flatten();
                let identity = identity.unwrap_or(found.pane_identity);
                match &slot.page {
                    Some(page) => self.page_stays_with(session, identity, &page.as_opened(), owner),
                    None => self.remote.hub.route_surface(surface, session, Some(identity)) == Some(owner),
                }
            })
            .map(|slot| slot.job.clone())
            .collect()
    }

    /// The presenter of `session` let page `job` go without closing it (its helper ended there): a page it shows is
    /// taken from it as for a helper lost here ([`Self::lose_page`]), telling the presenter nothing, as it holds no
    /// replica any more; a page already parked, or handed to another presenter, is left as it is.
    pub(super) fn detach_remote_page(&mut self, session: Uuid, job: &str) {
        let shown = self
            .presented_session(session)
            .and_then(|found| found.remote_overlays().slot_of_job(job))
            .filter(|slot| self.page_shown_by_owner(slot))
            .and_then(|slot| Some((slot.page.as_ref()?.overlay.id, slot.owner)));
        if let Some((page, owner)) = shown {
            self.lose_page(session, job, page, owner);
        }
    }

    /// Arms the claim expiry of a page handed over: one that fetches over a `channel` (every page but a URL page) has
    /// to claim it in time, a URL page loads with none.
    fn arm_page_claim_expiry(&mut self, channel: bool) {
        if channel {
            self.remote
                .page_serve
                .expiries
                .push(PAGE_CLAIM_WINDOW + CLAIM_EXPIRY_SLACK);
        }
    }

    /// A viewer just took `session`'s pages, led a pane, or a pane of the session came into view: every page parked in
    /// the session goes to the viewer its pane routes to ([`Self::page_route`], the placement rule not run again) when
    /// that viewer speaks pages and was not handed it yet (an extension beyond upstream), each as a fresh
    /// `page.request` under a new claim token and that viewer's token, never raising the session (`follow` off), at the
    /// size the slot keeps, then a hide when it was hidden. A page parked while that viewer held it (its helper gone or
    /// its claim expired) waits for another one; a page parked when its viewer let the pages go, or lost by a phone
    /// that gets it again, is held for none and can go back to that viewer. A loopback URL page waits for a presenter
    /// that forwards this machine's loopback, a pane page for its pane to be laid out (a presenter refuses a page for a
    /// pane it cannot show, which would end it), and one whose request no longer fits a frame stays parked. They go in
    /// the order they were reserved ([`page_ready`]).
    pub(crate) fn hand_on_parked_pages(&mut self, session: Uuid) {
        let Some(found) = self.presented_session(session) else {
            return;
        };
        let slots = found.remote_overlays().slots().iter();
        let ready: Vec<RemoteOverlaySlot> = slots
            .filter(|slot| slot.page.as_ref().is_some_and(|page| page.parked) && page_ready(found, slot))
            .cloned()
            .collect();
        for mut slot in ready {
            while let Some((page, owner)) = self.next_page_holder(session, &slot)
                && !self.hand_on_parked_page(session, &mut slot, owner)
                && self.is_phone(owner)
            {
                self.note_page_refusal(page, owner);
            }
        }
    }

    /// The parked page in `slot` and the viewer that it goes to now, which was not handed it yet.
    fn next_page_holder(&self, session: Uuid, slot: &RemoteOverlaySlot) -> Option<(Uuid, i64)> {
        let found = self.presented_session(session)?;
        let opened = slot.page.as_ref()?.as_opened();
        let identity = slot_identity(found, slot.pane).ok().flatten();
        let pane = identity.unwrap_or(found.pane_identity);
        let owner = self.page_route(session, pane, PageNeeds::of(&opened))?;
        (owner != slot.owner).then_some((opened.id, owner))
    }

    /// Reads the size of the picture in `slot` that has none, as an open reads it: a page from a slot here or a
    /// restore.
    pub(super) fn read_page_pixels(&self, slot: &mut RemoteOverlaySlot) {
        if let Some(page) = &mut slot.page
            && page.image_pixels.is_none()
            && let HtmlSource::Image { path } = &page.overlay.source
        {
            page.image_pixels = self.probe_image_pixels(path);
        }
    }

    /// The page in `slot` as viewer `owner` is handed it, and its request without an offer; `None` when that viewer
    /// cannot show the page or the request does not fit a frame.
    pub(super) fn page_hand_over(
        &self,
        session: &Session,
        slot: &RemoteOverlaySlot,
        owner: i64,
    ) -> Option<(HtmlOverlay, PresentationPage)> {
        let page = slot.page.as_ref()?;
        let opened = page.as_opened();
        let source = presentation_source(&opened.source, page.image_pixels)?;
        // a content page, a log page and a page that accepts files wait for a presenter that builds it
        if !self.can_show_page(owner, PageNeeds::of(&opened)) {
            return None;
        }
        let identity = slot_identity(session, slot.pane).ok()?;
        let overlay = as_presented(self, owner, &opened);
        // a picture the last presenter fitted itself is fitted again by the next one
        let fitted = slot.presenter_sized;
        let opening = PageOpening {
            source: overlay.source.clone(),
            flags: overlay.flags,
            pane: slot.pane,
            size_percent: slot.size_percent.filter(|_| !fitted),
            points: slot.points,
            background_color: page.background_color.clone(),
            follow: false,
            clicked: overlay.clicked,
            text_log: overlay.text_log,
            image_pixels: page.image_pixels,
            markdown_links: None,
            forwarded_to: None,
        };
        let size = page_size(&opening);
        let sent = OverlaySize {
            points: self.presentable_points(owner, size.points),
            ..size
        };
        let token = uuid_string(Uuid::new_v4());
        let mut request = page_request(&overlay, &opening, source, identity, token, sent);
        // the text state last mirrored here, never a step: the next presenter resumes with its following, query and wrap
        request.text_seed = super::remote_text::text_state(&overlay);
        let largest = Body::PageRequest(PresentationPage {
            offer: Some(i64::MAX),
            ..request.clone()
        });
        fits_one_frame(&largest).then(|| (overlay.into_owned(), request))
    }

    /// Hands the parked page in `slot` to viewer `owner`; false when that viewer cannot be sent it.
    fn hand_on_parked_page(&mut self, session: Uuid, slot: &mut RemoteOverlaySlot, owner: i64) -> bool {
        self.read_page_pixels(slot);
        let hand_over = self
            .presented_session(session)
            .and_then(|found| self.page_hand_over(found, slot, owner));
        let Some((overlay, mut request)) = hand_over else {
            return false;
        };
        let on_phone = self.is_phone(owner);
        let offer = self.remote.hub.new_offer(owner);
        request.offer = offer;
        let (token, channel) = (request.token.clone(), request.source.uses_channel());
        let deadline = Instant::now() + PAGE_CLAIM_WINDOW;
        let Some(handed) = self.library_mut().store_for_session_mut(session).and_then(|store| {
            store.present_remote_page(session, &slot.job, &overlay, offer, on_phone);
            store.hand_on_remote_page(session, &slot.job, owner, token, deadline)
        }) else {
            return true;
        };
        self.remote.hub.send_to_owner(Body::PageRequest(request), owner);
        if let HandedOn::Hidden(seq) = handed {
            let command = hide_command(slot.job.clone(), seq);
            self.remote.hub.send_to_owner(Body::PageCommand(command), owner);
        }
        self.arm_page_claim_expiry(channel);
        true
    }

    /// Admits the page channel `token` names (upstream's `claimRemotePage`): unclaimed, inside its deadline at `now`,
    /// and still shown by the presenter it was handed to. A token claims once. The page's id and what its channel
    /// serves.
    pub(crate) fn claim_remote_page(&mut self, token: &str, now: Instant) -> Option<(Uuid, ServedPage)> {
        let library = self.library();
        let found = library.open_ids().into_iter().find_map(|window| {
            library.store(window)?.sessions().find_map(|session| {
                let id = session.id();
                let slot = session
                    .remote_overlays()
                    .slots()
                    .iter()
                    .find(|slot| slot.page.as_ref().is_some_and(|page| page.token == token))?;
                let page = slot.page.as_ref()?;
                let admissible = !page.claimed && now <= page.claim_deadline && self.page_shown_by_owner(slot);
                admissible.then(|| {
                    (
                        window,
                        id,
                        slot.job.clone(),
                        page.overlay.id,
                        ServedPage {
                            source: page.overlay.source.clone(),
                            links: page.overlay.markdown_links.clone(),
                            log: page.overlay.text_log,
                        },
                    )
                })
            })
        });
        let (window, session, job, page, served) = found?;
        self.library_mut().store_mut(window)?.claim_remote_page(session, &job);
        Some((page, served))
    }

    /// Takes every channel page from the presenter whose channel was not claimed by `now` ([`Self::lose_page`];
    /// upstream's `expireRemotePageClaims` ends it); a URL page loads on the presenter with no channel and never
    /// expires.
    pub(crate) fn expire_remote_page_claims_at(&mut self, now: Instant) {
        let library = self.library();
        let expired: Vec<Uuid> = library
            .open_ids()
            .into_iter()
            .filter_map(|window| library.store(window))
            .flat_map(|store| {
                store.sessions().flat_map(move |session| {
                    session.remote_overlays().slots().iter().filter_map(move |slot| {
                        let page = slot.page.as_ref()?;
                        let unclaimed = !page.claimed
                            && !page.parked
                            && now > page.claim_deadline
                            && !matches!(page.overlay.source, HtmlSource::Url(_));
                        unclaimed.then_some(page.overlay.id)
                    })
                })
            })
            .collect();
        for page in expired {
            self.park_remote_page_anywhere(page);
        }
    }

    /// Runs the claim expiry, at a deadline the frontend armed from [`Core::take_page_claim_expiries`].
    pub fn expire_remote_page_claims(&mut self) {
        self.expire_remote_page_claims_at(Instant::now());
    }
}

#[cfg(test)]
mod document_tests {
    use super::*;
    use crate::html::ReplicaContent;

    /// Upstream's `everyLocalPageKindTravelsToAnotherMacButAReplica` and `anImageWithoutItsProbedSizeDoesNotTravel`.
    #[test]
    fn every_local_page_kind_travels_but_a_replica_and_an_unprobed_image() {
        let pixels = Some(ImagePixels {
            width: 800,
            height: 600,
        });
        let image = HtmlSource::Image {
            path: "/a.png".to_owned(),
        };
        assert_eq!(
            presentation_source(&image, pixels),
            Some(PresentationPageSource::Image {
                path: "/a.png".to_owned(),
                width: 800,
                height: 600
            })
        );
        assert_eq!(presentation_source(&image, None), None);
        for (source, sent) in [
            (
                HtmlSource::Markdown {
                    path: "/a.md".to_owned(),
                },
                PresentationPageSource::Markdown {
                    path: "/a.md".to_owned(),
                },
            ),
            (
                HtmlSource::Text {
                    path: "/a.go".to_owned(),
                    line: Some(3),
                },
                PresentationPageSource::Text {
                    path: "/a.go".to_owned(),
                    line: Some(3),
                },
            ),
            (
                HtmlSource::Document {
                    path: "/pr.html".to_owned(),
                },
                PresentationPageSource::Document {
                    path: "/pr.html".to_owned(),
                },
            ),
            (
                HtmlSource::Pdf {
                    path: "/r.pdf".to_owned(),
                },
                PresentationPageSource::Pdf {
                    path: "/r.pdf".to_owned(),
                },
            ),
        ] {
            assert_eq!(presentation_source(&source, None), Some(sent));
        }
        for content in [ReplicaContent::Html, ReplicaContent::Image { width: 1, height: 1 }] {
            let replica = HtmlSource::Replica {
                path: "/a.html".to_owned(),
                content,
            };
            assert_eq!(presentation_source(&replica, pixels), None);
        }
        let unreadable = HtmlSource::Unreadable {
            reason: "unreadable".to_owned(),
        };
        assert_eq!(presentation_source(&unreadable, pixels), None);
    }
}
