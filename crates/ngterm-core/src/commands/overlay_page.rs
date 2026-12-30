//! `session.overlay.*` against an HTML page (upstream's page arms of `ControlServer+SessionActions.swift`:
//! `openHtmlOverlay`, `submitSessionOverlay`, `reloadSessionOverlay`, `navigateSessionOverlay`, `htmlPageResult`), and
//! the core's side of the frontend's web views: what they report, the page bridge's entry, and the pages released
//! from every slot (upstream's `HtmlOverlayReleases`).
//!
//! A page's outcome lives here, keyed by its id ([`HtmlPageOutcomes`]): an open registers it (a page a snapshot
//! restore brought back is registered by the next sync), a submit records the value before the close, and a page
//! found gone from every slot of every open window (its session's undoable close included) is dismissed and handed to
//! the frontend to release its web view, whatever path emptied the slot.
//!
//! A page the placement rule hands to the presenting machine (`crate::remote`'s page half) is stored, rendered and
//! followed there: its open, submit, reload and history commands go to that machine, and its outcome is settled when
//! it ends there or here. On that machine the page is a replica (`crate::remote::replica_page`): a socket submit is
//! refused there, its release tells the origin, and its file is never handed to the browser or the file manager.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;

use ngterm_proto::{Args, ControlResult, Request};
use url::Url;
use uuid::Uuid;

use super::{Outcome, session_store, with_id};
use crate::Core;
use crate::app_actions::{ActionEffect, FrontendAction};
use crate::error::ControlError;
use crate::html::bridge::{self, HtmlBridgePage};
use crate::html::image_page::{ImageData, ImagePixels};
use crate::html::markdown_page::{self, MarkdownLinkGrant};
use crate::html::pdf_page;
use crate::html::text_page::{self, TextLog};
use crate::html::{
    HtmlHost, HtmlLoadState, HtmlNavigation, HtmlOverlay, HtmlPageFlags, HtmlPageInfo, HtmlPageOutcomes,
    HtmlReloadTarget, HtmlSource, PageProbe, errors, zoom,
};
use crate::model::{
    HtmlOverlayOpenFailure, HtmlPageSlot, OverlayPane, OverlayPointSize, OverlaySize, PersistedPage, StatusPane,
};
use crate::pane_env::uuid_string;
use crate::persist::PageSnapshot;
use crate::remote::hub::{PAGE_ACCEPT_KIND, PAGE_TEXT_KIND};
use crate::remote::{REMOTE_LOOPBACK, REMOTE_TOO_LARGE, RemotePageCommand, RemotePageOpen};

/// A page that passed validation in a build with no web views (the `html` feature off).
pub(crate) const PAGES_UNAVAILABLE: &str = "session.overlay.open: html overlays are not available in this build";
/// A page that passed validation where the build's web engine cannot run (the host's
/// [`HtmlHost::web_views_unavailable`]), before the host's reason.
pub(crate) const PAGES_UNAVAILABLE_HERE: &str = "session.overlay.open: html overlays are not available here";
/// Upstream's `OverlayHtmlError.noResult`/`noRead`: a page runs no program, so there is no status and no text.
pub(crate) const PAGE_NO_RESULT: &str = "no overlay result: the slot holds an html page";
pub(crate) const PAGE_NO_READ: &str = "no overlay to read: the slot holds an html page";
const UNKNOWN_PAGE: &str = "no such page";
pub(crate) const ALREADY_OPEN: &str = "overlay already open";
pub(crate) const PANE_ALREADY_OPEN: &str = "pane overlay already open";
/// Upstream's `OverlayHtmlError.presenter`.
const PRESENTER: &str = "a viewer presents this session: an html overlay would open where nobody sees it";
/// Upstream's `OverlayHtmlError.logRemote`.
const LOG_REMOTE: &str = "session.overlay.open: the machine presenting this session cannot show a log page";
/// Upstream's `OverlayHtmlError.acceptRemote`.
const ACCEPT_REMOTE: &str =
    "session.overlay.open: the machine showing this session cannot take dropped files on a page (update ngterm there)";
/// The bridge's refusals of a page that left its slot (upstream's `handleBridgeRequest`).
const PAGE_CLOSED: &str = "page closed";

/// The pages' outcomes, the pages the frontend may still hold a web view for, and the frontend's web views.
#[derive(Default)]
pub(crate) struct PageRuntime {
    outcomes: HtmlPageOutcomes,
    /// Every page opened and not yet released.
    known: HashSet<Uuid>,
    /// The pages handed to the session's viewer (shown on a presenter or parked) whose outcome is registered: no web
    /// view of this machine's holds one, so they are never released, only forgotten once they leave their slot.
    viewer: HashSet<Uuid>,
    /// The pages a window's snapshot writes ([`HtmlOverlay::persisted`]), each by the window holding it and what the
    /// snapshot wrote for it at the last sync, so a page that comes, goes, moves or changes asks its windows for a
    /// save.
    persisted: HashMap<Uuid, (Uuid, PageSnapshot)>,
    /// Pages that left every slot since the frontend last took them.
    released: Vec<Uuid>,
    /// The page sessions whose page's own `window.close()` was handed to the session close: an apply's repeat of the
    /// same request (an undo's remount, a cancelled confirmation) does nothing until the page asks again.
    closes_handed_off: HashSet<Uuid>,
    host: Option<Box<dyn HtmlHost>>,
    /// How an origin with no web views reads a page's file before handing it over.
    probe: Option<Box<dyn PageProbe>>,
    /// A headless origin has no local page surface, even when its terminal holds the lead.
    presenter_only: bool,
}

impl fmt::Debug for PageRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageRuntime")
            .field("outcomes", &self.outcomes)
            .field("known", &self.known)
            .field("viewer", &self.viewer)
            .field("persisted", &self.persisted)
            .field("released", &self.released)
            .field("closes_handed_off", &self.closes_handed_off)
            .field("host", &self.host.is_some())
            .field("probe", &self.probe.is_some())
            .field("presenter_only", &self.presenter_only)
            .finish()
    }
}

/// How a page opens: what `session.overlay.open` validated, or a clicked link's browsing page.
pub(crate) struct PageOpening {
    pub source: HtmlSource,
    pub flags: HtmlPageFlags,
    pub pane: Option<OverlayPane>,
    pub size_percent: Option<i64>,
    /// The point axes overriding `size_percent`, which the dispatcher refuses without one.
    pub points: OverlayPointSize,
    pub background_color: Option<String>,
    pub follow: bool,
    /// A terminal click opens the page ([`HtmlOverlay::clicked`]); the dispatcher never sets it.
    pub clicked: bool,
    /// Makes a text page a log page ([`HtmlOverlay::text_log`]).
    pub text_log: Option<TextLog>,
    /// An image page's probed size, which it travels with when the presenting machine shows it (upstream's
    /// `imagePixels`): set from the probe, never by the dispatcher; an image page without it is never handed over.
    pub image_pixels: Option<ImagePixels>,
    /// A clicked Markdown page's link grant, read with its file off the main thread; the control path computes its own
    /// once the file checks out, and the dispatcher never sets it (upstream's `markdownLinks` option).
    pub markdown_links: Option<MarkdownLinkGrant>,
    /// The token of the viewer whose click asked for the page ([`crate::remote::link_click`]): it opens there or not at
    /// all, and replaces a clicked page that viewer hides; the dispatcher never sets it (upstream's `forwardedTo`).
    pub forwarded_to: Option<i64>,
}

impl PageOpening {
    /// The page `args` describe in the slot `pane`.
    pub(crate) fn from_args(
        source: HtmlSource,
        args: &Args,
        pane: Option<OverlayPane>,
        points: OverlayPointSize,
    ) -> Self {
        let set = |flag: Option<bool>| flag == Some(true);
        // only a text page takes a log's options; the dispatcher refused them on any other source
        let text_log = if matches!(source, HtmlSource::Text { .. }) {
            super::overlay::text_log(args)
        } else {
            None
        };
        Self {
            source,
            flags: HtmlPageFlags {
                navigation: set(args.navigation),
                javascript: set(args.javascript),
                accept_files: set(args.accept_files),
                chromeless: set(args.chromeless),
                persistent: set(args.persistent),
                browse: set(args.browse),
            },
            pane,
            size_percent: args.size_percent,
            points,
            background_color: args.color.clone(),
            follow: set(args.follow),
            clicked: false,
            text_log,
            image_pixels: None,
            markdown_links: None,
            forwarded_to: None,
        }
    }
}

/// `session.overlay.open --html|--url|--image|--markdown|--text|--pdf` once validated (upstream's `openHtmlOverlay`): a local
/// document's descriptor is probed and an image's natural size resolved before the page takes its slot. It follows
/// a program's slot rules and answers with its id, the one `session.overlay.result --page` reads. A page the
/// placement rule hands to the presenting machine has its file read here first (an image's probe, a Markdown or text
/// file's check, through the web views or the headless probe: [`read_for_hand_over`]), so a missing, oversized or binary
/// file is refused before any slot is reserved, and so is a log page unless that machine lists live text pages; it is
/// then reserved for that machine. Nothing renders
/// here, so neither the saved store nor `--follow` are this machine's concern.
pub(crate) fn open(core: &mut Core, target: Option<&str>, window: Option<&str>, opening: PageOpening) -> Outcome {
    open_checked(core, target, window, opening, None, false)
}

fn open_checked(
    core: &mut Core,
    target: Option<&str>,
    window: Option<&str>,
    mut opening: PageOpening,
    mut image: Option<ImageData>,
    mut checked: bool,
) -> Outcome {
    let resolved = crate::resolve::Resolver::new(core.library()).session(target, window)?;
    super::overlay::refuse_hidden_slot(core, resolved.window, resolved.session, opening.pane)?;
    let already_open = if opening.pane.is_none() {
        ALREADY_OPEN
    } else {
        PANE_ALREADY_OPEN
    };
    let mut links = None;
    if core.opening_leaves(resolved.session, &opening) {
        image = read_for_hand_over(core, resolved.session, &mut opening, image, checked)?;
        links = markdown_links(core, &mut opening, checked);
        // a page kept here after all takes the same grant, as a checked click's
        opening.markdown_links.clone_from(&links);
        checked = true;
    }
    let page = opened_page(&opening, Uuid::new_v4(), links);
    let page_id = page.id;
    let refusal = match crate::remote::open_remote_page(core, resolved.window, resolved.session, &page, &opening) {
        RemotePageOpen::Local if opening.forwarded_to.is_some() => Some(PRESENTER),
        RemotePageOpen::Local => None,
        RemotePageOpen::Opened => {
            return Ok(ControlResult {
                page_id: Some(uuid_string(page_id)),
                ..with_id(resolved.session)
            });
        }
        RemotePageOpen::SlotTaken => Some(already_open),
        RemotePageOpen::PaneMissing => Some(super::hud::PANE_NOT_VISIBLE),
        RemotePageOpen::Unsupported => Some(PRESENTER),
        RemotePageOpen::Loopback => Some(REMOTE_LOOPBACK),
        RemotePageOpen::TooLarge => Some(REMOTE_TOO_LARGE),
    };
    if let Some(refusal) = refusal {
        return Err(ControlError::rejected(refusal));
    }
    let (store, id) = session_store(core, target, window)?;
    if store
        .session(id)
        .is_some_and(|session| session.remote_overlays().slot(opening.pane).is_some())
    {
        return Err(ControlError::rejected(already_open));
    }
    let Some(host) = core.pages.host.as_ref() else {
        return Err(ControlError::rejected(PAGES_UNAVAILABLE));
    };
    if let Some(reason) = host.web_views_unavailable() {
        return Err(ControlError::rejected(format!("{PAGES_UNAVAILABLE_HERE}: {reason}")));
    }
    if opening.flags.persistent
        && let Some(failure) = host.persistent_store_failure()
    {
        return Err(ControlError::rejected(format!("session.overlay.open: {failure}")));
    }
    prepare_document(core, host.as_ref(), resolved, &mut opening, image, checked)?;
    // the store's own guard (upstream's `openHtmlOverlay`): a page placed on the presenting machine never renders here
    if core.opening_leaves(id, &opening) {
        return Err(ControlError::rejected(PRESENTER));
    }
    let links = markdown_links(core, &mut opening, checked);
    let page = opened_page(&opening, page_id, links);
    let (store, _) = session_store(core, target, window)?;
    store
        .open_html_overlay_sized(
            id,
            opening.pane,
            page,
            OverlaySize {
                percent: opening.size_percent,
                points: opening.points,
            },
            opening.background_color,
        )
        .map_err(|failure| ControlError::rejected(open_failure(failure, opening.pane)))?;
    if opening.follow {
        store.select_session(Some(id));
    }
    core.pages.outcomes.register(page_id);
    core.pages.known.insert(page_id);
    Ok(ControlResult {
        page_id: Some(uuid_string(page_id)),
        ..with_id(id)
    })
}

/// How a page a terminal click names opens over its session: marked clicked, and for a Markdown file with navigation,
/// which it keeps only with its links.
fn clicked_opening(source: HtmlSource, size_percent: Option<i64>) -> PageOpening {
    PageOpening {
        flags: HtmlPageFlags {
            navigation: matches!(source, HtmlSource::Markdown { .. }),
            ..HtmlPageFlags::default()
        },
        source,
        pane: None,
        size_percent,
        points: OverlayPointSize::default(),
        background_color: None,
        follow: false,
        clicked: true,
        text_log: None,
        image_pixels: None,
        markdown_links: None,
        forwarded_to: None,
    }
}

/// The page `opening` opens under `id`, following `links` when it is a Markdown page with navigation.
fn opened_page(opening: &PageOpening, id: Uuid, links: Option<MarkdownLinkGrant>) -> HtmlOverlay {
    HtmlOverlay {
        id,
        clicked: opening.clicked,
        ..HtmlOverlay::linked(opening.source.clone(), opening.flags, links)
    }
    .with_text_log(opening.text_log)
}

/// The page of a page row on this machine (upstream's `createPageSession` and `createPageCompanion`): a Markdown file is
/// read first and refused as `session.overlay.open` refuses it, and gets its link grant.
pub(crate) fn row_page(core: &Core, opening: &mut PageOpening) -> Result<HtmlOverlay, ControlError> {
    probe_before_hand_over(core, opening)?;
    let links = markdown_links(core, opening, false);
    Ok(opened_page(opening, Uuid::new_v4(), links))
}

/// A local Markdown page's link grant once its file checked out (upstream's `linkGrant` beside
/// `markdownFileRefusal`): a click's own, read off the main thread with its file, else one judged here; none without
/// navigation or for another kind of page.
fn markdown_links(core: &Core, opening: &mut PageOpening, checked: bool) -> Option<MarkdownLinkGrant> {
    let clicked = opening.markdown_links.take();
    let HtmlSource::Markdown { path } = &opening.source else {
        return None;
    };
    if !opening.flags.navigation {
        return None;
    }
    if checked {
        clicked
    } else {
        markdown_page::link_grant(path, core.library().home())
    }
}

/// What reads a page's file before it takes its slot: the frontend's web views, or the probe of an origin that has none
/// ([`Core::set_page_probe`]).
#[derive(Clone, Copy)]
enum Probes<'a> {
    Host(&'a dyn HtmlHost),
    Probe(&'a dyn PageProbe),
}

impl Probes<'_> {
    fn probe_image(self, path: &str) -> Result<ImageData, String> {
        match self {
            Self::Host(host) => host.probe_image(path),
            Self::Probe(probe) => probe.probe_image(path),
        }
    }

    fn check_markdown(self, path: &str) -> Result<(), String> {
        match self {
            Self::Host(host) => host.check_markdown(path),
            Self::Probe(probe) => probe.check_markdown(path),
        }
    }

    fn check_text(self, path: &str, log: Option<TextLog>) -> Result<(), String> {
        match (self, log) {
            (Self::Host(host), None) => host.check_text(path),
            (Self::Host(host), Some(log)) => host.check_log(path, log.tail),
            (Self::Probe(probe), None) => probe.check_text(path),
            (Self::Probe(probe), Some(log)) => probe.check_log(path, log.tail),
        }
    }
}

/// Readies a page the presenting machine is handed, as upstream's control path does before the hand-over: its file is
/// read here first unless a click `checked` it ([`probe_before_hand_over`]), so a missing, oversized or binary file is
/// refused before anything is reserved, and a picture travels with the pixels its probe read. A log page is refused
/// then when `session`'s presenter lists no live text pages ([`PAGE_TEXT_KIND`]): it would show the page as a static
/// one (upstream's `textLogRefusal`). An accepting page is refused when the presenter does not list
/// [`PAGE_ACCEPT_KIND`] (upstream's `acceptFilesRefusal`).
fn read_for_hand_over(
    core: &Core,
    session: Uuid,
    opening: &mut PageOpening,
    image: Option<ImageData>,
    checked: bool,
) -> Result<Option<ImageData>, ControlError> {
    let image = if checked {
        image
    } else {
        probe_before_hand_over(core, opening)?.or(image)
    };
    opening.image_pixels = image.as_ref().map(ImageData::pixels);
    let owner = opening
        .forwarded_to
        .or_else(|| core.opening_recipient(session, opening));
    if opening.text_log.is_some() && owner.is_some_and(|owner| !core.remote.hub.supports(PAGE_TEXT_KIND, owner)) {
        return Err(ControlError::rejected(LOG_REMOTE));
    }
    if opening.flags.accept_files && owner.is_some_and(|owner| !core.remote.hub.supports(PAGE_ACCEPT_KIND, owner)) {
        return Err(ControlError::rejected(ACCEPT_REMOTE));
    }
    Ok(image)
}

/// Reads the file of a page the presenting machine is handed, as `session.overlay.open` reads it there before anything
/// is reserved (upstream's `openSessionOverlay`): an image's probe, which it travels with, or a Markdown, text or PDF file's
/// check, a log's of its last lines (then refused unless the presenter lists live text pages, `textLogRefusal`). A file or URL page reads
/// nothing.
///
/// # Errors
///
/// The probe's refusal, or [`PAGES_UNAVAILABLE`] for a content page on a build that can read none.
fn probe_before_hand_over(core: &Core, opening: &PageOpening) -> Result<Option<ImageData>, ControlError> {
    let refused = |error: String| ControlError::rejected(format!("session.overlay.open: {error}"));
    let probes = || {
        core.page_probes()
            .ok_or_else(|| ControlError::rejected(PAGES_UNAVAILABLE))
    };
    match &opening.source {
        HtmlSource::Image { path } => probes()?.probe_image(path).map(Some).map_err(refused),
        HtmlSource::Markdown { path } => probes()?.check_markdown(path).map(|()| None).map_err(refused),
        HtmlSource::Text { path, .. } => probes()?
            .check_text(path, opening.text_log)
            .map(|()| None)
            .map_err(refused),
        HtmlSource::Pdf { path } => pdf_page::check(Path::new(path)).map(|()| None).map_err(refused),
        _ => Ok(None),
    }
}

/// Checks the local descriptor and resolves a natural image size before the slot is taken.
fn prepare_document(
    core: &Core,
    host: &dyn HtmlHost,
    target: crate::resolve::SessionTarget,
    opening: &mut PageOpening,
    image: Option<ImageData>,
    checked: bool,
) -> Result<(), ControlError> {
    match &opening.source {
        HtmlSource::Image { path } => {
            let probe = image
                .map_or_else(|| host.probe_image(path), Ok)
                .map_err(|error| ControlError::rejected(format!("session.overlay.open: {error}")))?;
            if opening.pane.is_none() && opening.size_percent.is_none() && opening.points.is_empty() {
                let bounds = core
                    .library()
                    .store(target.window)
                    .and_then(|store| store.session(target.session))
                    .and_then(|session| session.hud_frames.detail);
                opening.points = crate::html::image_page::points(
                    probe.natural(host.display_scale(target.window)),
                    host.page_zoom(),
                    bounds,
                );
                opening.size_percent = Some(crate::html::image_page::BASE_PERCENT);
            }
        }
        HtmlSource::Markdown { path } if !checked => host
            .check_markdown(path)
            .map_err(|error| ControlError::rejected(format!("session.overlay.open: {error}")))?,
        HtmlSource::Text { path, .. } if !checked => match opening.text_log {
            // a log reads only its end, so its size is never refused
            Some(log) => host.check_log(path, log.tail),
            None => host.check_text(path),
        }
        .map_err(|error| ControlError::rejected(format!("session.overlay.open: {error}")))?,
        HtmlSource::Pdf { path } if !checked => pdf_page::check(Path::new(path))
            .map_err(|error| ControlError::rejected(format!("session.overlay.open: {error}")))?,
        _ => {}
    }
    Ok(())
}

/// The error of a refused page open (upstream's `HtmlOverlayOpenFailure.message(pane:)`).
pub(crate) fn open_failure(failure: HtmlOverlayOpenFailure, pane: Option<OverlayPane>) -> &'static str {
    match failure {
        HtmlOverlayOpenFailure::UnknownSession => "no such session",
        HtmlOverlayOpenFailure::AlreadyOpen if pane.is_none() => ALREADY_OPEN,
        HtmlOverlayOpenFailure::AlreadyOpen => PANE_ALREADY_OPEN,
        HtmlOverlayOpenFailure::PaneNotVisible => super::hud::PANE_NOT_VISIBLE,
    }
}

/// `session.overlay.submit` (upstream's `submitHtmlOverlay`): the page in the addressed slot is closed and answered
/// with `value`. The close only empties the slot and records nothing; the page is settled as dismissed later, at the
/// next commit's `Core::sync_pages` (or a `result --page` read), which leaves a page that already has an answer alone,
/// so the answer recorded here stands.
pub(crate) fn submit(
    core: &mut Core,
    target: Option<&str>,
    window: Option<&str>,
    pane: Option<OverlayPane>,
    value: &str,
) -> Outcome {
    let (store, id) = session_store(core, target, window)?;
    // a page the presenting machine shows is answered here, then closed there (upstream's `submitHtmlOverlay`)
    let remote = store
        .session(id)
        .and_then(|session| session.remote_overlays().slot(pane))
        .and_then(|slot| slot.page.as_ref())
        .map(|page| page.overlay.id);
    if let Some(page_id) = remote {
        core.pages.outcomes.submit(page_id, value);
        if let Some(store) = core.library_mut().store_for_session_mut(id) {
            store.close_remote_overlay(id, pane);
        }
        core.settle_remote_overlays();
        return Ok(with_id(id));
    }
    let shown = store
        .html_overlay(id, pane)
        .map_err(|failure| ControlError::rejected(failure.message()))?;
    // a page shown here for another machine is answered there, through the page itself
    if shown.replica_of.is_some() {
        return Err(ControlError::rejected(errors::REPLICA_SUBMIT));
    }
    let page_id = shown.id;
    match pane {
        Some(pane) => store.close_pane_overlay(id, pane),
        None => store.close_overlay(id),
    };
    core.pages.outcomes.submit(page_id, value);
    Ok(with_id(id))
}

/// `session.overlay.reload` (upstream's `reloadSessionOverlay`): the original source, or with `--current` the page
/// the user navigated to; the frontend reloads at its next render, the web view kept.
pub(crate) fn reload(
    core: &mut Core,
    target: Option<&str>,
    window: Option<&str>,
    pane: Option<OverlayPane>,
    current: bool,
) -> Outcome {
    let id = session_store(core, target, window)?.1;
    if let Some(answer) = remote_answer(core.reload_remote_page(id, pane, current), id) {
        return answer;
    }
    let (store, id) = session_store(core, target, window)?;
    let reload = if current {
        HtmlReloadTarget::Current
    } else {
        HtmlReloadTarget::Original
    };
    store
        .reload_html_overlay(id, pane, reload)
        .map_err(|failure| ControlError::rejected(failure.message()))?;
    Ok(with_id(id))
}

/// `session.overlay.navigate` (upstream's `navigateSessionOverlay`): a history step or hand-off on the page's web
/// view, refused while it has none.
pub(crate) fn navigate(
    core: &mut Core,
    target: Option<&str>,
    window: Option<&str>,
    pane: Option<OverlayPane>,
    navigation: HtmlNavigation,
) -> Outcome {
    let id = session_store(core, target, window)?.1;
    if let Some(answer) = remote_answer(core.navigate_remote_page(id, pane, navigation), id) {
        return answer;
    }
    let (store, id) = session_store(core, target, window)?;
    let shown = store
        .html_overlay(id, pane)
        .map_err(|failure| ControlError::rejected(failure.message()))?;
    if let Some(refusal) = crate::remote::replica_page::replica_navigation_refusal(shown, navigation) {
        return Err(ControlError::rejected(refusal));
    }
    if navigation == HtmlNavigation::Browser {
        match shown.source {
            HtmlSource::Markdown { .. } => return Err(ControlError::rejected(errors::MARKDOWN_IN_OVERLAY)),
            HtmlSource::Text { .. } => return Err(ControlError::rejected(errors::TEXT_IN_OVERLAY)),
            HtmlSource::Document { .. } => return Err(ControlError::rejected(errors::DOCUMENT_IN_OVERLAY)),
            HtmlSource::Pdf { .. } => return Err(ControlError::rejected(errors::PDF_IN_OVERLAY)),
            HtmlSource::Unreadable { .. } => return Err(ControlError::rejected(errors::UNREADABLE_PAGE)),
            _ => {}
        }
    }
    let page_id = shown.id;
    let host = core
        .pages
        .host
        .as_ref()
        .ok_or_else(|| ControlError::rejected(errors::NOT_REALIZED))?;
    host.navigate(page_id, navigation).map_err(ControlError::rejected)?;
    Ok(with_id(id))
}

/// The answer to a page command on a page the presenting machine shows; `None` sends it on to this machine's own slot
/// (upstream's `remotePageResponse`).
fn remote_answer(command: RemotePageCommand, session: Uuid) -> Option<Outcome> {
    match command {
        RemotePageCommand::Local => None,
        RemotePageCommand::Sent => Some(Ok(with_id(session))),
        RemotePageCommand::Refused(error) => Some(Err(ControlError::rejected(error))),
    }
}

/// `session.overlay.result --page` (upstream's `htmlPageResult`): where the page stands, by its id alone.
pub(crate) fn page_result(core: &mut Core, page: Uuid) -> Outcome {
    core.sync_pages();
    let outcome = core
        .pages
        .outcomes
        .outcome(page)
        .ok_or_else(|| ControlError::rejected(UNKNOWN_PAGE))?;
    Ok(ControlResult {
        page_outcome: Some(outcome),
        ..ControlResult::default()
    })
}

// MARK: - the frontend's hooks

impl Core {
    /// Makes this core a headless origin (`ngterm-headless`), which draws nothing. It routes pages, asks, picks and
    /// overlay jobs to the session's presenter regardless of terminal leadership, and holds them while no presenter
    /// shows the session. It refuses the commands that drive a window, a `--wait`, and a GUI ask or pick with no
    /// session, and `version` and `live tree` report `headless`. Its newly created split leads locally until a viewer
    /// attaches it, but what opens on it still belongs on that viewer.
    pub fn set_presenter_only(&mut self) {
        self.pages.presenter_only = true;
    }

    pub(crate) fn presenter_only(&self) -> bool {
        self.pages.presenter_only
    }

    /// Installs the frontend's web views; without them a page that passed validation is refused.
    pub fn set_html_host(&mut self, host: Box<dyn HtmlHost>) {
        self.pages.host = Some(host);
    }

    /// The frontend's web views, if it installed them.
    pub(crate) fn html_host(&self) -> Option<&dyn HtmlHost> {
        self.pages.host.as_deref()
    }

    /// Installs how an origin with no web views (headless) reads a page's file before handing the page to the
    /// presenting machine; the frontend's web views read it otherwise.
    pub fn set_page_probe(&mut self, probe: Box<dyn PageProbe>) {
        self.pages.probe = Some(probe);
    }

    /// What reads a page's file before it takes its slot: the web views, else the installed probe.
    fn page_probes(&self) -> Option<Probes<'_>> {
        self.pages
            .host
            .as_deref()
            .map(Probes::Host)
            .or_else(|| self.pages.probe.as_deref().map(Probes::Probe))
    }

    /// The oriented pixel size of the picture at `path`, read as a page hand-over reads it; `None` when it cannot be.
    pub(crate) fn probe_image_pixels(&self, path: &str) -> Option<ImagePixels> {
        self.page_probes()?.probe_image(path).ok().map(|image| image.pixels())
    }

    /// Settles the pages that left every slot: each is dismissed (a no-op for one already answered) and queued for
    /// the frontend to release its web view. Then follows the pages a snapshot writes ([`Core::sync_persisted_pages`]),
    /// and the restored unreadable pages, which no snapshot writes.
    /// Runs at every commit and before an outcome is read. A presenter-only origin first parks what a restore opened
    /// in its own slots, as it renders no page itself.
    pub(crate) fn sync_pages(&mut self) {
        if self.pages.presenter_only {
            for page in self.library_mut().park_local_pages() {
                self.pages.known.remove(&page);
            }
        }
        let (live, unreadable) = {
            let pages = self.library().live_html_pages();
            let live: HashSet<Uuid> = pages.iter().map(|(_, page)| page.id).collect();
            let unreadable: Vec<Uuid> = pages
                .iter()
                .filter(|(_, page)| matches!(page.source, HtmlSource::Unreadable { .. }))
                .map(|(_, page)| page.id)
                .collect();
            (live, unreadable)
        };
        let gone: Vec<Uuid> = self.pages.known.difference(&live).copied().collect();
        for page in gone {
            self.pages.known.remove(&page);
            self.pages.closes_handed_off.remove(&page);
            self.pages.outcomes.dismiss(page);
            // only a frontend with web views takes the released pages; a headless origin's would pile up
            if self.pages.host.is_some() {
                self.pages.released.push(page);
            }
            self.replica_page_released(page);
            self.end_companion_page_serving(page);
        }
        let persisted = self.library().live_persisted_pages();
        self.sync_persisted_pages(persisted);
        // a snapshot never writes an unreadable page, yet a web view may show it and needs its release
        self.pages.known.extend(unreadable);
    }

    /// Follows the pages a window's snapshot writes, each of `pages` with its window. One in a slot that no open of
    /// this run put there is one a restore brought back (with a fresh id, so never a page answered before): its outcome
    /// starts pending, as an open's does; a page reserved for a viewer is followed apart from the local ones, as no web
    /// view here holds it. A persisted page that came, went, moved or changed what its snapshot writes (its slot,
    /// visibility, size, background, cover hold or parking) asks the windows it touched for a debounced save, so a
    /// crash neither loses an open page nor revives a closed one or its old state.
    fn sync_persisted_pages(&mut self, pages: Vec<(Uuid, PersistedPage)>) {
        let mut before = std::mem::take(&mut self.pages.persisted);
        let mut dirty: HashSet<Uuid> = HashSet::new();
        for (window, persisted) in pages {
            let (page, snapshot) = (persisted.id, persisted.written);
            let restored = if persisted.reserved {
                self.pages.viewer.insert(page)
            } else {
                self.pages.known.insert(page)
            };
            if restored {
                self.pages.outcomes.register(page);
            } else {
                match before.remove(&page) {
                    Some((previous, written)) if previous == window && written == snapshot => {}
                    // a page that changed in its window touches that window alone, the set keeping it once
                    Some((previous, _)) => {
                        dirty.extend([previous, window]);
                    }
                    None => {
                        dirty.insert(window);
                    }
                }
            }
            self.pages.persisted.insert(page, (window, snapshot));
        }
        let persisted = &self.pages.persisted;
        self.pages.viewer.retain(|page| persisted.contains_key(page));
        dirty.extend(before.into_values().map(|(window, _)| window));
        for window in dirty {
            if let Some(store) = self.library_mut().store_mut(window) {
                store.schedule_save();
            }
        }
    }

    /// Starts following page `page`, which a web view of this machine's shows but whose outcome is another machine's
    /// (a page shown here for its origin): its release reaches the frontend, and an outcome is never registered.
    pub(crate) fn track_page(&mut self, page: Uuid) {
        self.pages.known.insert(page);
    }

    /// Starts tracking a page handed to the presenting machine as pending; no web view of this machine's holds it.
    pub(crate) fn register_page_outcome(&mut self, page: Uuid) {
        self.pages.outcomes.register(page);
    }

    /// [`Core::register_page_outcome`] for a page held in a session's slot for its viewer, which its snapshot writes:
    /// the page sync then knows it was opened in this run, not restored.
    pub(crate) fn register_viewer_page_outcome(&mut self, page: Uuid) {
        self.pages.viewer.insert(page);
        self.register_page_outcome(page);
    }

    /// Page `page` left its slot here for a viewer, still open: its web view goes, its outcome stays pending.
    pub(crate) fn page_left_for_viewer(&mut self, page: Uuid) {
        self.pages.known.remove(&page);
        self.pages.closes_handed_off.remove(&page);
        self.pages.viewer.insert(page);
        if self.pages.host.is_some() {
            self.pages.released.push(page);
        }
    }

    /// Page `page` came from a viewer into its slot here, still open.
    pub(crate) fn page_came_home(&mut self, page: Uuid) {
        self.pages.viewer.remove(&page);
        self.pages.known.insert(page);
    }

    /// Whether page `page` is still open and unanswered.
    pub(crate) fn page_outcome_pending(&self, page: Uuid) -> bool {
        self.pages.outcomes.is_pending(page)
    }

    /// Whether this machine holds page `page`'s outcome, answered or not.
    pub(crate) fn holds_page_outcome(&self, page: Uuid) -> bool {
        self.pages.outcomes.outcome(page).is_some()
    }

    /// Where page `page`'s outcome stands: the tests' read.
    #[cfg(test)]
    pub(crate) fn page_outcome(&self, page: Uuid) -> Option<ngterm_proto::ControlHtmlPageOutcome> {
        self.pages.outcomes.outcome(page)
    }

    /// Answers pending page `page` the way another machine answered the page it shows.
    pub(crate) fn settle_page_outcome(&mut self, page: Uuid, like: Option<&ngterm_proto::ControlHtmlPageOutcome>) {
        self.pages.outcomes.settle(page, like);
    }

    /// Records page `page` closed unanswered; a no-op for one already answered.
    pub(crate) fn dismiss_page_outcome(&mut self, page: Uuid) {
        self.pages.outcomes.dismiss(page);
    }

    /// Takes the pages released since the last take: their web views go.
    pub fn take_released_pages(&mut self) -> Vec<Uuid> {
        std::mem::take(&mut self.pages.released)
    }

    /// Where page `id` sits in a visible session of an open window.
    #[must_use]
    pub fn html_overlay_slot(&self, id: Uuid) -> Option<HtmlPageSlot> {
        self.library().html_overlay_slot(id)
    }

    /// The page zoom every page shows at (upstream's `HtmlOverlayRegistry.zoom`, from `htmlOverlayZoom`).
    #[must_use]
    pub fn html_zoom(&self) -> f64 {
        zoom::resolve(self.settings().html_overlay_zoom)
    }

    /// The web view of page `id` reported its load state; whether the recorded state changed (false for a repeat and
    /// once the page left its slot). Commit afterwards.
    pub fn set_html_load_state(&mut self, id: Uuid, state: HtmlLoadState, error: Option<String>) -> bool {
        self.library_mut().set_html_load_state(id, state, error)
    }

    /// The web view of page `id` reported what it shows; whether the page still sits in a slot.
    pub fn set_html_page(&mut self, id: Uuid, info: Option<HtmlPageInfo>) -> bool {
        self.library_mut().set_html_page(id, info)
    }

    /// The toolbar's reload of page `id`, wherever it sits.
    pub fn reload_html_overlay(&mut self, id: Uuid, target: HtmlReloadTarget) -> bool {
        self.library_mut().reload_html_overlay_by_id(id, target)
    }

    /// Closes page `id` wherever it sits (the strip's close button, the page's own `window.close()`); false while its
    /// session sits in an undoable close.
    pub fn close_html_overlay(&mut self, id: Uuid) -> bool {
        self.library_mut().close_html_overlay(id)
    }

    /// Closes page `id` for an Esc it left unhandled (upstream's `closeViewerOnEscape`), only while it is the viewer on
    /// top of a terminal session: a web page keeps Esc for its own forms, and a page companion is its session, which
    /// Esc never ends. Whether it closed.
    pub fn close_viewer_on_escape(&mut self, id: Uuid) -> bool {
        let on_top = self.html_overlay_slot(id).is_some_and(|slot| {
            self.library()
                .store(slot.window)
                .and_then(|store| store.session(slot.session))
                .is_some_and(|session| {
                    session.content() == crate::model::SessionContent::Terminal
                        && session
                            .topmost_html_overlay()
                            .is_some_and(|page| page.id == id && page.source.kind().is_viewer())
                })
        });
        on_top && self.close_html_overlay(id)
    }

    /// The strip's Close of page `id` (upstream's `onClose`): a page companion's page is its row, so it takes the session
    /// close as Close Session does, confirmed first when the setting asks (the frontend's half) and with its undo
    /// grace; any other page leaves its slot as [`Core::close_html_overlay`] has it. `None` when nothing changed.
    pub fn close_html_overlay_from_strip(&mut self, id: Uuid) -> Option<ActionEffect> {
        match self.page_row_slot(id) {
            Some(slot) => self.close_page_row(slot),
            None => self.close_html_overlay(id).then_some(ActionEffect::Done),
        }
    }

    /// The page's own `window.close()` (upstream's `HtmlOverlayRegistry.closePageSession`): a page session's page is
    /// its row, so it takes the session close as the strip's Close does, in the page's own window. It waits while a
    /// picker is pending in that window, the frontend asking again at its next apply. Once handed off, only a `fresh`
    /// request (a new `window.close()`) asks again: an apply's repeat does nothing, so a cancelled confirmation or an
    /// undo never asks again by itself. Any other page leaves its slot as [`Core::close_html_overlay`] has it. `None`
    /// when nothing changed.
    pub fn close_html_overlay_from_page(&mut self, id: Uuid, fresh: bool) -> Option<ActionEffect> {
        let Some(slot) = self.page_row_slot(id) else {
            return self.close_html_overlay(id).then_some(ActionEffect::Done);
        };
        if fresh {
            self.pages.closes_handed_off.remove(&id);
        }
        let picking = self
            .modals
            .controller(slot.window)
            .is_some_and(|controller| controller.pending().is_some());
        if picking || !self.pages.closes_handed_off.insert(id) {
            return None;
        }
        self.close_page_row(slot)
    }

    /// Where page `id` is the page of a page session, its row's session-wide page; `None` for any other page.
    fn page_row_slot(&self, id: Uuid) -> Option<HtmlPageSlot> {
        self.html_overlay_slot(id).filter(|slot| {
            slot.pane.is_none()
                && self
                    .library()
                    .store(slot.window)
                    .and_then(|store| store.session(slot.session))
                    .is_some_and(|session| session.content() == crate::model::SessionContent::Page)
        })
    }

    /// Closes a page session as Close Session does: confirmed first when the setting asks (the frontend's half), with
    /// its undo grace.
    fn close_page_row(&mut self, slot: HtmlPageSlot) -> Option<ActionEffect> {
        let HtmlPageSlot { window, session, .. } = slot;
        if self.settings().confirm_close_session == Some(true) {
            return Some(ActionEffect::Frontend(FrontendAction::ConfirmCloseSession {
                window,
                session,
            }));
        }
        self.sidebar_action(
            window,
            crate::sidebar_actions::SidebarAction::CloseSessions(vec![session]),
        )
        .then_some(ActionEffect::Done)
    }

    /// Hides page `id` from its own strip with the page's scope: its pane's overlay, or every overlay of its session for
    /// a session-wide page (upstream's `hideHtmlOverlay`); false once it left its slot or while its session sits in an
    /// undoable close.
    pub fn hide_html_overlay(&mut self, id: Uuid) -> bool {
        self.library_mut().hide_html_overlay(id)
    }

    /// The user focused pane page `id`: the split's focus follows the pane it covers (upstream's `onFocus`).
    pub fn html_page_focused(&mut self, id: Uuid) -> bool {
        let Some(HtmlPageSlot {
            window,
            session,
            pane: Some(pane),
        }) = self.html_overlay_slot(id)
        else {
            return false;
        };
        self.library_mut()
            .store_mut(window)
            .is_some_and(|store| store.set_split_focus(session, pane == OverlayPane::Right))
    }

    /// The user clicked session-wide page `id` while a pane ask is up beside it: the split's focus moves to the pane
    /// the ask leaves uncovered, or the next refocus hands the keys back to the ask (upstream's `onClick`).
    pub fn html_page_clicked(&mut self, id: Uuid) -> bool {
        let Some(HtmlPageSlot {
            window,
            session,
            pane: None,
        }) = self.html_overlay_slot(id)
        else {
            return false;
        };
        let Some(store) = self.library_mut().store_mut(window) else {
            return false;
        };
        let Some(ask) = store.session(session).and_then(crate::model::Session::ask_target_pane) else {
            return false;
        };
        store.set_split_focus(session, ask == OverlayPane::Left)
    }

    /// The request page `id`'s message makes (upstream's `handleBridgeRequest`): resolved where the page sits now, so
    /// a request after a swap or a move acts from its new place, and a page that left its slot is refused.
    ///
    /// # Errors
    ///
    /// The message the page's promise rejects with.
    pub fn html_bridge_request(&self, id: Uuid, body: &[u8]) -> Result<Request, String> {
        let slot = self.html_overlay_slot(id).ok_or_else(|| PAGE_CLOSED.to_owned())?;
        let page = HtmlBridgePage {
            window: Some(uuid_string(slot.window)),
            session: slot.session,
            pane: slot.pane,
        };
        bridge::request(body, &page).map_err(|error| error.message)
    }

    /// The clicked-link eligibility check: a live session with neither a HUD nor a zoomed window.
    #[must_use]
    pub fn can_show_link_overlay(&self, session: Uuid) -> bool {
        let Some(found) = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
        else {
            return false;
        };
        if found.overlay.hud_active() {
            return false;
        }
        if self
            .library()
            .window_id_for_session(session)
            .is_some_and(|window| self.zoom_target(window).is_some())
        {
            return false;
        }
        true
    }

    /// Closes the session-wide page a terminal click opened while it is hidden by hand (upstream's
    /// `releaseHiddenClickedPage`), so the next click page can take the slot; the page is dismissed. Any other occupant,
    /// a shown page, one only out of sight under a newer pane overlay, and a slot the placement rule hands to the
    /// presenting machine are left alone, and the answer is false. A click path calls it after every check that could
    /// still refuse its own open, so a refused click never costs the old page.
    pub fn release_hidden_clicked_page(&mut self, session: Uuid) -> bool {
        let Some(page) = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .filter(|found| found.overlay_hidden(None))
            .and_then(|found| found.overlay.page())
            .filter(|page| page.clicked)
            .map(|page| page.id)
        else {
            return false;
        };
        if self.page_belongs_remote(session, None) {
            return false;
        }
        let closed = self
            .library_mut()
            .store_for_session_mut(session)
            .is_some_and(|store| store.close_overlay(session));
        if closed {
            self.pages.outcomes.dismiss(page);
        }
        closed
    }

    /// Releases a hidden clicked page for the click page about to open in `session` (upstream's
    /// `ControlServer.releaseHiddenClickedPage`), only once nothing this machine checks could still refuse that open:
    /// web views that can run, for a `persistent` page a usable saved store, and for a picture a probe that read it,
    /// which `image` then carries on to the open.
    fn release_for_click(
        &mut self,
        session: Uuid,
        persistent: bool,
        source: &HtmlSource,
        image: &mut Option<crate::html::image_page::ImageData>,
    ) {
        let Some(host) = self.pages.host.as_ref() else {
            return;
        };
        if host.web_views_unavailable().is_some() || (persistent && host.persistent_store_failure().is_some()) {
            return;
        }
        if let (HtmlSource::Image { path }, None) = (source, image.as_ref()) {
            let Ok(probe) = host.probe_image(path) else {
                return;
            };
            *image = Some(probe);
        }
        self.release_hidden_clicked_page(session);
    }

    /// Opens a local document a terminal click named after an off-main probe; slot eligibility is checked again here.
    /// The page is marked clicked, and replaces a hidden page an earlier click opened once nothing else can refuse it.
    pub fn open_document_link(
        &mut self,
        source: HtmlSource,
        session: Uuid,
        size_percent: Option<i64>,
        image: Option<crate::html::image_page::ImageData>,
    ) -> bool {
        self.open_clicked_document(source, session, size_percent, image, None)
    }

    /// Opens a clicked Markdown file with navigation (upstream's `openMarkdownLink`), its links followed within `links`,
    /// the grant read with the file off the main thread; with none its links stay text and it has no navigation. As
    /// [`Self::open_document_link`] otherwise.
    pub fn open_markdown_link(
        &mut self,
        path: String,
        session: Uuid,
        size_percent: Option<i64>,
        links: Option<MarkdownLinkGrant>,
    ) -> bool {
        let opening = PageOpening {
            markdown_links: links,
            ..clicked_opening(HtmlSource::Markdown { path }, size_percent)
        };
        self.open_clicked(opening, session, None)
    }

    /// Opens a clicked log as a log page following its file's end (upstream's `openTextLink` with `opensAsLog`), after
    /// the off-main read of its last [`text_page::DEFAULT_TAIL`] lines; as [`Self::open_document_link`] otherwise.
    pub fn open_log_link(&mut self, path: String, session: Uuid, size_percent: Option<i64>) -> bool {
        let log = text_page::TextLog {
            tail: text_page::DEFAULT_TAIL,
            follow: true,
        };
        let source = HtmlSource::Text { path, line: None };
        self.open_clicked_document(source, session, size_percent, None, Some(log))
    }

    fn open_clicked_document(
        &mut self,
        source: HtmlSource,
        session: Uuid,
        size_percent: Option<i64>,
        image: Option<ImageData>,
        text_log: Option<text_page::TextLog>,
    ) -> bool {
        let opening = PageOpening {
            text_log,
            ..clicked_opening(source, size_percent)
        };
        self.open_clicked(opening, session, image)
    }

    /// Opens a page a terminal click names once nothing can refuse it, in place of a hidden page an earlier click
    /// opened.
    fn open_clicked(&mut self, opening: PageOpening, session: Uuid, mut image: Option<ImageData>) -> bool {
        if !self.can_show_link_overlay(session) {
            return false;
        }
        self.release_for_click(session, false, &opening.source, &mut image);
        open_checked(self, Some(&uuid_string(session)), None, opening, image, true).is_ok()
    }

    /// Opens the page a click on the presenting machine named for `session` there, or not at all (upstream's `open*Link`
    /// helpers called with `forward:`): a HUD here still refuses it, this machine's zoom does not, as it is not what that
    /// machine shows, and only the hand-over replaces a hidden clicked page. The file is read as the control path reads a
    /// page it hands over.
    pub(crate) fn open_forwarded_link(
        &mut self,
        source: HtmlSource,
        session: Uuid,
        from: i64,
        size_percent: Option<i64>,
        text_log: Option<text_page::TextLog>,
    ) -> bool {
        let hud = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .is_none_or(|found| found.overlay.hud_active());
        if hud {
            return false;
        }
        let opening = PageOpening {
            forwarded_to: Some(from),
            text_log,
            ..clicked_opening(source, size_percent)
        };
        open_checked(self, Some(&uuid_string(session)), None, opening, None, false).is_ok()
    }

    /// Whether a clicked log in `session` opens as a log page: here, or on a viewer listing live text pages; one
    /// without them is handed the plain text page it can show (upstream's check in `openTextLink`).
    #[must_use]
    pub fn click_opens_log(&self, session: Uuid) -> bool {
        self.page_recipient(session, None)
            .is_none_or(|owner| self.remote.hub.supports(PAGE_TEXT_KIND, owner))
    }

    /// The app's last read of log page `id` (upstream's `setTextLogReport`): recorded only, emitting nothing.
    pub fn set_text_log_report(&mut self, id: Uuid, report: text_page::TextLogReport) {
        self.library_mut().set_text_log_report(id, report);
    }

    /// Log page `id` paused or resumed by the user's scroll (upstream's `setTextLogFollowing(_:following:)`); whether
    /// it changed, which emits `tree.changed`. Settle afterwards.
    pub fn set_text_log_following_from_page(&mut self, id: Uuid, following: bool) -> bool {
        self.library_mut().set_text_log_following(id, following)
    }

    /// A query typed into text page `id`'s own field, an empty one closing the search (upstream's `setTextSearch` from
    /// `TextPageBridge.typed`): the revision it made, `None` for no change. Settle afterwards.
    pub fn set_text_search_from_page(&mut self, id: Uuid, query: &str) -> Option<u64> {
        self.library_mut().set_text_search(id, query)
    }

    /// Text page `id`'s count for `query` at `revision` (upstream's `setTextSearchReport`): recorded only while both are
    /// the model's, emitting nothing.
    pub fn set_text_search_report(&mut self, id: Uuid, revision: u64, query: &str, count: crate::html::SearchCount) {
        self.library_mut().set_text_search_report(id, revision, query, count);
    }

    /// Diff page `id`'s count and current change as its renderer reported them, `None` clearing them while a fresh read
    /// is under way (upstream's `setTextChangesReport`): emitting nothing.
    pub fn set_text_changes_report(&mut self, id: Uuid, changes: Option<crate::html::text_page::TextChanges>) {
        self.library_mut().set_text_changes_report(id, changes);
    }

    /// Diff page `id`'s file count and the file in view as its renderer reported them, `None` clearing them while a
    /// fresh read is under way (upstream's `setTextFilesReport`): emitting nothing.
    pub fn set_text_files_report(&mut self, id: Uuid, files: Option<crate::html::text_page::TextFiles>) {
        self.library_mut().set_text_files_report(id, files);
    }

    /// Records text page `id`'s wrap as its own toggle left it (upstream's `setTextWrap` from `TextPageBridge.wrapped`):
    /// whether it changed. Settle afterwards.
    pub fn set_text_wrap_from_page(&mut self, id: Uuid, wrapped: bool) -> bool {
        self.library_mut().set_text_wrap(id, wrapped)
    }

    /// Records JSON Lines page `id`'s expand as its own toggle asked for it (upstream's `setTextExpand` from
    /// `TextPageBridge.expanded`): whether it changed. The page shows it after the rebuild its bridge starts on the
    /// change. Settle afterwards.
    pub fn set_text_expand_from_page(&mut self, id: Uuid, expanded: bool) -> bool {
        self.library_mut().set_text_expand(id, expanded)
    }

    /// Opens a clicked web link as a browsing overlay without selecting its session; false uses the browser. The page
    /// is marked clicked, and replaces a hidden page an earlier click opened once the saved store is known usable.
    pub fn open_link_overlay(&mut self, url: Url, session: Uuid, size_percent: Option<i64>) -> bool {
        if !self.can_show_link_overlay(session) {
            return false;
        }
        let source = HtmlSource::Url(url);
        self.release_for_click(session, true, &source, &mut None);
        let opening = PageOpening {
            source,
            flags: HtmlPageFlags {
                navigation: true,
                javascript: true,
                accept_files: false,
                chromeless: false,
                persistent: true,
                browse: true,
            },
            pane: None,
            size_percent,
            points: OverlayPointSize::default(),
            background_color: None,
            follow: false,
            clicked: true,
            text_log: None,
            image_pixels: None,
            markdown_links: None,
            forwarded_to: None,
        };
        open(self, Some(&uuid_string(session)), None, opening).is_ok()
    }

    /// Whether a page covers the terminal a font command addresses in session `session` (upstream's
    /// `htmlHidesTerminal`): the command then walks the page zoom instead.
    #[must_use]
    pub fn html_hides_terminal(&self, session: Uuid, pane: Option<StatusPane>) -> bool {
        self.library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .is_some_and(|found| found.html_hides_terminal(pane))
    }
}
