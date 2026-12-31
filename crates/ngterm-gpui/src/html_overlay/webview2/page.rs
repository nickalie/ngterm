//! One page on `WebView2` and the handlers that keep the model in step with it (upstream's `HtmlOverlayPage`, the
//! WPE host's `page.rs` on `WebView2`'s events): load state, the page and title shown, history, the navigation
//! policy, the hand-off prompt, the bridge and the native window's place.
//!
//! A page is made at its mount and loads at once, shown or not; its web view exists once the registry's pump made it
//! (`registry`), which waits for nothing but `WebView2`. Every report to the core is a posted main-loop task, never a
//! call in place. The native window is placed from the element's layout and the model's value, but moved, shown,
//! hidden and focused only from the pump ([`Page::sync_native`]), outside GPUI's callbacks: a focus change sends the
//! GPUI window messages at once.
//!
//! `WebView2` names the frame of every navigation it asks about and asks again for each redirect, so the policy runs
//! once per navigation, before it starts, as on macOS (the WPE host checks the main frame's response as well, as
//! `WebKit`'s `GLib` ports name no frame). A refused main-frame navigation of a load in flight fails that load
//! (upstream's `loadPending`), one the page started over a shown document leaves it.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::PoisonError;
use std::time::{Duration, Instant};

use gpui_kit::{AnyWindowHandle, App, Entity, WeakEntity};
use ngterm_core::html::{
    HtmlLoadState, HtmlNavigation, HtmlNavigationAction, HtmlNavigationDecision, HtmlNavigationTarget, HtmlOverlay,
    HtmlOverlayTheme, HtmlPageInfo, HtmlPageKind, HtmlReloadTarget, HtmlSource, ReplicaContent, decide, errors,
    pdf_page,
};
use ngterm_core::paste_transfer::{PasteOffer, PasteUrl};
use url::Url;
use uuid::Uuid;
#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED;

use super::super::documents::Built;
use super::super::files::{self, FilePage, Files, Gesture};
use super::super::panel::{PanelColors, TerminalColors};
use super::super::policy::{self, LoadEvent, LoadOutcome, LoadTracker, ThemeChange};
use super::super::text_page::{self, PageChannel, TextPage};
use super::native::{Bounds, Grant, Navigation, Report};
use super::native_view::{self, NativeView, ReadReply};
use super::view::PageView;
use super::{bridge, registry, scheme, store};
use crate::modal::{Alert, AlertButton, AlertSpec};
use crate::state::{AppState, Poster, post};

/// `WebView2`'s error status of a navigation another one superseded.
#[cfg(windows)]
const OPERATION_CANCELED: i32 = COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED.0;

#[cfg(target_os = "macos")]
const OPERATION_CANCELED: i32 = -999;

/// The browser store a page is built on, or why it has none and loads nothing (upstream's `Storage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Storage {
    /// An in-memory profile of its own.
    Ephemeral,
    /// The saved store's profile.
    Saved,
    Unavailable(String),
}

/// What the web view last reported it shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Shown {
    /// The address, as the web view spells it.
    uri: Option<String>,
    title: Option<String>,
    can_go_back: bool,
    can_go_forward: bool,
}

/// Why the page fails for good, and whether the model was told, so a new element does not post it again.
#[derive(Clone)]
struct Failure {
    reason: String,
    reported: bool,
}

impl Failure {
    fn new(reason: String) -> Self {
        Self {
            reason,
            reported: false,
        }
    }
}

/// What the page's handlers share.
struct PageState {
    /// The model's value as last applied.
    overlay: HtmlOverlay,
    applied_revision: u64,
    load: LoadTracker,
    /// The address of the document a browsing page shows; `None` until its first commit.
    shown_url: Option<Url>,
    storage_failure: Option<Failure>,
    prompt: Option<Entity<Alert>>,
    /// Counts the prompts the page opened, so an answer reaches only the prompt it belongs to: a withdrawal answers
    /// its prompt late, after another may have taken its place.
    prompt_serial: u64,
    /// A declined prompt silences the page until real input reaches it: script can click links in a loop, but it
    /// cannot make trusted pointer or key events.
    prompts_silenced: bool,
    on_screen: bool,
    life: Life,
    engine: Shown,
    /// What this page last posted to the model as its page info (`policy::needs_report`).
    reported: Option<HtmlPageInfo>,
    /// The main-frame navigation the policy refused last, whose end is that refusal's.
    refused: Option<u64>,
    /// The latest main-frame navigation that went ahead: an earlier one's end is a replaced load's.
    latest: Option<Latest>,
    /// The main-frame navigation a link page's source refused at its decision, with the source's reason.
    link_refusal: Option<(u64, String)>,
    network: NetworkGate,
    /// The followed link of a page shown for another machine held back while that machine is read: its navigation.
    link_read: Option<u64>,
    /// A followed link's document read from the machine that opened the page: its path there and the document, served
    /// to the navigation the read let go ahead.
    link_document: Option<(String, String)>,
    /// The load of a read link that waits for the end of its held navigation: that navigation and the link's address.
    link_load: Option<(u64, String)>,
}

/// The document of a page built from text, which the text protocol serves.
#[derive(Default)]
struct TextDocument {
    html: Option<String>,
    /// The app loads [`Self::html`], and the web view did not ask for it yet.
    handed_over: bool,
    /// The web view's reads that wait for the source, and the generation of its build for them.
    waiting: Vec<ReadReply>,
    build: Option<u64>,
    /// Why the source could not be read for the last read, if it could not.
    refused: Option<String>,
}

/// How a main-frame navigation ended, as `WebView2` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct End {
    success: bool,
    status: i32,
    http: i32,
}

/// The navigation whose document the web view shows, and its end once it ended.
#[derive(Debug, Clone, Copy)]
struct Document {
    id: u64,
    end: Option<End>,
}

/// The end that settles the load: the latest navigation's own, or the shown document's when the latest ended
/// cancelled before it committed and left that document in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    Own(End),
    Shown(End),
}

/// Which of a click's two reports came: the web view's keyboard, or the page's script. The pump's focus of the web
/// view stands for a click's first report: the web view's report of it is its pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClickReport {
    Native,
    Script,
    Pump,
}

/// How long a click's first report waits for its other one: the macOS web view's focus comes from a poll each 100 ms.
const CLICK_PAIRING: Duration = Duration::from_millis(500);

/// The latest main-frame navigation that went ahead, and the document the web view shows meanwhile.
#[derive(Debug, Default)]
struct Latest {
    id: u64,
    abandoned: bool,
    document: Option<Document>,
}

impl Latest {
    fn started(latest: &mut Option<Self>, id: u64) {
        if latest.as_ref().is_some_and(|latest| id <= latest.id) {
            return;
        }
        let document = latest.take().and_then(|latest| latest.document);
        *latest = Some(Self {
            id,
            document,
            ..Self::default()
        });
    }

    fn committed(&mut self) {
        self.document = Some(Document { id: self.id, end: None });
    }

    fn shows_latest(&self) -> bool {
        self.document.is_some_and(|document| document.id == self.id)
    }

    /// Whether the shown document is an error's text: on a link page, the refusal of its file.
    fn shows_refusal(&self) -> bool {
        self.document
            .and_then(|document| document.end)
            .is_some_and(|end| end.http >= 400)
    }

    /// The end that settles the load when navigation `id` ends with `end`, if any: an earlier navigation ends
    /// nothing, except the shown document once the latest ended cancelled before it committed.
    fn settled(&mut self, id: u64, end: End) -> Option<Settled> {
        let document = self.document.as_mut().filter(|document| document.id == id);
        let shown = document.is_some();
        if let Some(document) = document {
            document.end = Some(end);
        }
        if id < self.id {
            return (shown && self.abandoned).then_some(Settled::Shown(end));
        }
        if self.shows_latest() || end.success || end.status != OPERATION_CANCELED {
            return Some(Settled::Own(end));
        }
        self.abandoned = true;
        match self.document {
            Some(Document { end: Some(end), .. }) => Some(Settled::Shown(end)),
            Some(Document { end: None, .. }) => None,
            None => Some(Settled::Own(end)),
        }
    }
}

/// Where a page that blocks the network ([`HtmlOverlay::blocks_network`]) stands with its web view's network filter,
/// which the web view reports once in place (`Report::NetworkFilterInstalled`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum NetworkGate {
    /// No filter is needed, or it is in place: the page loads at once.
    Open,
    /// The filter is being installed; a document read meanwhile loads from its address, `pending`, once it is.
    Waiting { pending: Option<String> },
    /// The filter could not be installed: the page loads nothing.
    Failed,
}

impl NetworkGate {
    fn initial(overlay: &HtmlOverlay) -> Self {
        if overlay.blocks_network() {
            Self::Waiting { pending: None }
        } else {
            Self::Open
        }
    }

    /// A document was read and loads from `address`: the address when it loads now, `None` while it waits for the
    /// filter's report.
    fn document_read(&mut self, address: String) -> Result<Option<String>, &'static str> {
        match self {
            Self::Open => Ok(Some(address)),
            Self::Waiting { pending } => {
                *pending = Some(address);
                Ok(None)
            }
            Self::Failed => Err(errors::NETWORK_FILTER_UNAVAILABLE),
        }
    }

    /// The filter is in place: the gate opens, and gives the address of a document read meanwhile, which loads now.
    fn installed(&mut self) -> Option<String> {
        let Self::Waiting { pending } = self else {
            return None;
        };
        let pending = pending.take();
        *self = Self::Open;
        pending
    }
}

impl PageState {
    fn active(&self) -> bool {
        self.life != Life::Released
    }

    /// The file on the machine that opened this page that `url` names, when this is a Markdown link page shown for
    /// that machine.
    fn replica_link(&self, url: &Url) -> Option<String> {
        let grant = self.overlay.markdown_links.as_ref()?;
        if !matches!(self.overlay.source, HtmlSource::Replica { .. }) {
            return None;
        }
        ngterm_core::html::replica_file_path(url, &grant.root)
    }

    /// Whether `url` only moves to a place in the document the page shows, which the engine scrolls to without a read.
    fn same_document(&self, url: &Url) -> bool {
        let Some(shown) = self.engine.uri.as_deref().and_then(app_url) else {
            return false;
        };
        url.fragment().is_some() && shown[..url::Position::AfterQuery] == url[..url::Position::AfterQuery]
    }

    /// Whether `navigation` to `url` only moves in the shown document: a click on the shown address with a fragment
    /// scrolls, but any other navigation to the shown address is a reload, which `WebView2` counts as the user's too.
    fn moves_in_document(&self, url: &Url, navigation: &Navigation) -> bool {
        !navigation.reload
            && self.same_document(url)
            && (navigation.user || self.engine.uri.as_deref().and_then(app_url).as_ref() != Some(url))
    }
}

/// An address the web view reports, as the app spells it.
fn app_url(uri: &str) -> Option<Url> {
    Url::parse(&scheme::app_uri(uri)).ok()
}

/// Where a page is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Life {
    Active,
    /// The page's `window.close()` asked for its close; it stays asked while the session sits in an undoable close.
    CloseRequested,
    Released,
}

/// Where the native window should be, and where it is.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Placement {
    /// The window it is a child of.
    pub parent: Option<isize>,
    pub bounds: Option<Bounds>,
    pub visible: bool,
    /// It holds the keyboard.
    pub focused: bool,
}

/// One page (upstream's `HtmlOverlayPage`).
pub struct Page {
    id: Uuid,
    /// The overlay's own background (`--background-color`), which replaces the theme's.
    background: Option<String>,
    colors: RefCell<PanelColors>,
    /// The theme the page's scripts carry.
    theme: RefCell<HtmlOverlayTheme>,
    poster: Poster,
    state: RefCell<PageState>,
    /// The machine its session runs on, for one shown here for another machine (the session's `remote_host`).
    origin_host: RefCell<Option<String>>,
    storage: Storage,
    /// The profile of a page that keeps no store.
    private_profile: String,
    /// What ngterm's scripts in the page sign their messages with.
    nonce: String,
    grant: Grant,
    text: RefCell<TextDocument>,
    native: RefCell<Option<Rc<dyn NativeView>>>,
    /// The pump is making the web view.
    building: Cell<bool>,
    element: RefCell<Option<WeakEntity<PageView>>>,
    /// The window the element was made in: a session moving to another window gets a new element there.
    element_window: Cell<Option<AnyWindowHandle>>,
    /// The window the page was last drawn in, which its prompts open over.
    window: Cell<Option<AnyWindowHandle>>,
    /// The element's place and keyboard as last laid out, the native window's wanted place, and its place now.
    laid_out: Cell<Placement>,
    applied: Cell<Placement>,
    /// The web view holds the keyboard, as it last reported.
    native_focused: Cell<bool>,
    /// The pump handed the web view's keyboard back after its last report of a focus-in, and did not focus it since.
    keyboard_handed_back: Cell<bool>,
    /// The report of a click that moved the split's focus, and when it came, while the click's other report has not
    /// come yet.
    unpaired_click: Cell<Option<(ClickReport, Instant)>>,
    /// The page's script was last told a live sequence's keys (`keys::live_keys`).
    #[cfg(windows)]
    script_keys: Cell<bool>,
    /// A file page reloads once its replaced theme script is in place.
    reload_after_theme: Cell<bool>,
    document_generation: super::super::documents::Generation,
    /// The generation of the built document the page asked its web view to load last, until that load ends: a load a
    /// newer generation overtook reports nothing (upstream's `builtNavigations`).
    built_load: Cell<Option<u64>>,
    /// An image page's picture or a PDF page's file, served once through the replica protocol.
    staged: RefCell<super::super::documents::FileStage>,
    /// A text page's bridge: the renderer's reports and a log page's follower.
    text_bridge: Option<Rc<TextPage>>,
    /// The wait of a page opened with `--accept-files`: its bridge request.
    files: Files<u64>,
    me: Weak<Page>,
}

impl Page {
    /// The page for `overlay` (its own `background` replacing the theme's), built on `storage`.
    pub fn new(
        overlay: &HtmlOverlay,
        background: Option<&str>,
        colors: PanelColors,
        storage: Storage,
        poster: &Poster,
    ) -> Rc<Self> {
        let storage_failure = match &storage {
            Storage::Unavailable(failure) => Some(Failure::new(failure.clone())),
            _ => None,
        };
        Rc::new_cyclic(|me| Self {
            id: overlay.id,
            background: background.map(str::to_owned),
            theme: RefCell::new(colors.theme()),
            colors: RefCell::new(colors),
            poster: poster.clone(),
            origin_host: RefCell::new(None),
            storage,
            private_profile: store::page_profile(),
            nonce: bridge::nonce(),
            grant: Grant::default(),
            text: RefCell::default(),
            state: RefCell::new(PageState {
                overlay: overlay.clone(),
                applied_revision: overlay.reload_revision,
                load: LoadTracker::default(),
                shown_url: None,
                storage_failure,
                prompt: None,
                prompt_serial: 0,
                prompts_silenced: false,
                on_screen: false,
                life: Life::Active,
                engine: Shown::default(),
                reported: None,
                refused: None,
                latest: None,
                link_refusal: None,
                network: NetworkGate::initial(overlay),
                link_read: None,
                link_document: None,
                link_load: None,
            }),
            native: RefCell::new(None),
            building: Cell::new(false),
            element: RefCell::new(None),
            element_window: Cell::new(None),
            window: Cell::new(None),
            laid_out: Cell::new(Placement::default()),
            applied: Cell::new(Placement::default()),
            native_focused: Cell::new(false),
            keyboard_handed_back: Cell::new(false),
            unpaired_click: Cell::new(None),
            #[cfg(windows)]
            script_keys: Cell::new(false),
            reload_after_theme: Cell::new(false),
            document_generation: super::super::documents::Generation::default(),
            built_load: Cell::new(None),
            staged: RefCell::default(),
            files: Files::new(overlay),
            text_bridge: TextPage::new(overlay, me.clone() as Weak<dyn PageChannel>, poster),
            me: me.clone(),
        })
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn poster(&self) -> &Poster {
        &self.poster
    }

    /// The machine the page's session runs on, `None` for this one.
    pub fn origin_host(&self) -> Option<String> {
        self.origin_host.borrow().clone()
    }

    /// Follows the machine the page's session runs on.
    pub fn set_origin_host(&self, host: Option<&str>) {
        *self.origin_host.borrow_mut() = host.map(str::to_owned);
    }

    pub fn overlay(&self) -> HtmlOverlay {
        self.state.borrow().overlay.clone()
    }

    pub fn colors(&self) -> PanelColors {
        self.colors.borrow().clone()
    }

    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    pub fn private_profile(&self) -> &str {
        &self.private_profile
    }

    pub fn uses_saved_store(&self) -> bool {
        self.storage == Storage::Saved
    }

    pub fn on_screen(&self) -> bool {
        self.state.borrow().on_screen
    }

    pub fn active(&self) -> bool {
        self.state.borrow().active()
    }

    pub fn native(&self) -> Option<Rc<dyn NativeView>> {
        self.native.borrow().clone()
    }

    /// Whether the page waits for its web view: active, with a store, and none made or being made.
    pub fn wants_native(&self) -> bool {
        let state = self.state.borrow();
        state.active() && state.storage_failure.is_none() && self.native.borrow().is_none() && !self.building.get()
    }

    pub fn set_building(&self, building: bool) {
        self.building.set(building);
    }

    /// The page's element is now `element`, made in `window`, whose native window is `parent`.
    pub fn set_element(&self, element: WeakEntity<PageView>, window: AnyWindowHandle, parent: isize) {
        self.element.replace(Some(element));
        self.element_window.set(Some(window));
        let mut laid_out = self.laid_out.get();
        laid_out.parent = Some(parent);
        self.laid_out.set(laid_out);
        self.placement_changed();
    }

    /// The page's native parent without an element, which a test of the registry's builds stands in for.
    #[cfg(test)]
    pub(super) fn place_in(&self, parent: isize) {
        let mut laid_out = self.laid_out.get();
        laid_out.parent = Some(parent);
        self.laid_out.set(laid_out);
    }

    pub fn element_window(&self) -> Option<AnyWindowHandle> {
        self.element_window.get()
    }

    pub fn element(&self) -> Option<Entity<PageView>> {
        self.element.borrow().as_ref().and_then(WeakEntity::upgrade)
    }

    /// The page was drawn in `window`.
    pub fn drawn_in(&self, window: AnyWindowHandle) {
        self.window.set(Some(window));
    }

    /// What the scripts sign their messages with.
    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    /// The grant the page's protocol serves from.
    pub fn grant(&self) -> &Grant {
        &self.grant
    }

    /// The text the page's text protocol last served, or serves next.
    #[cfg(test)]
    pub fn text(&self) -> Option<String> {
        self.text.borrow().html.clone()
    }

    /// The theme the page's scripts carry now.
    pub fn theme(&self) -> HtmlOverlayTheme {
        self.theme.borrow().clone()
    }

    /// The page's canvas: a file page's the panel's background, which its unstyled document shows; a URL page keeps
    /// the browser's white, which a web app styled against it relies on.
    pub fn canvas(&self) -> Option<(u8, u8, u8)> {
        self.overlay()
            .themed()
            .then(|| rgb8(&self.colors.borrow().background))
            .flatten()
    }

    /// Redraws the element: the model or the web view changed what it shows.
    fn refresh(&self, cx: &mut App) {
        if let Some(element) = self.element() {
            element.update(cx, |_, cx| cx.notify());
        }
    }

    // MARK: - the native window's place

    /// The content was laid out at `bounds`.
    pub fn place(&self, bounds: Bounds) {
        let mut laid_out = self.laid_out.get();
        if laid_out.bounds == Some(bounds) {
            return;
        }
        laid_out.bounds = Some(bounds);
        self.laid_out.set(laid_out);
        self.placement_changed();
    }

    /// The element took or lost the keyboard.
    pub fn set_focused(&self, focused: bool) {
        let mut laid_out = self.laid_out.get();
        laid_out.focused = focused;
        self.laid_out.set(laid_out);
        self.placement_changed();
    }

    /// Where the native window should be now: shown only while the page is on screen, laid out, not failed nor
    /// awaiting its first content (the failure or the loading indicator is drawn where the page would be) and nothing
    /// the window draws covers it (`registry::set_covered`).
    pub fn wanted(&self) -> Placement {
        let mut wanted = self.laid_out.get();
        let (shown, failed) = {
            let state = self.state.borrow();
            (
                state.active() && state.on_screen,
                // the native window would cover the failure or the loading indicator the element draws
                state.overlay.load_state == HtmlLoadState::Failed || state.overlay.awaits_first_content(),
            )
        };
        let covered = self.element_window.get().is_some_and(registry::is_covered);
        wanted.visible = shown && !failed && !covered && wanted.bounds.is_some();
        wanted.focused &= wanted.visible;
        wanted
    }

    /// The wanted place may have moved: the pump moves the native window.
    pub fn placement_changed(&self) {
        if self.native.borrow().is_some() && self.wanted() != self.applied.get() {
            registry::sync_later(self.id);
        }
    }

    /// Moves, shows, hides and focuses the native window as [`Self::wanted`] says; run by the pump, outside GPUI's
    /// callbacks (module docs).
    pub fn sync_native(&self) {
        let Some(native) = self.native() else { return };
        let wanted = self.wanted();
        let applied = self.applied.replace(wanted);
        if let Some(parent) = wanted
            .parent
            .filter(|parent| applied.parent.is_some_and(|old| old != *parent))
        {
            native.reparent(parent);
        }
        if let Some(bounds) = wanted.bounds.filter(|bounds| applied.bounds != Some(*bounds)) {
            native.set_bounds(bounds);
        }
        let holds = self.native_focused.get() && !self.keyboard_handed_back.get();
        // a page about to hide hands the keyboard back first; a hidden one still can hold it from a late focus report
        if !wanted.focused && holds {
            self.keyboard_handed_back.set(true);
            native.focus_parent();
        }
        if wanted.visible != applied.visible {
            native.set_visible(wanted.visible);
        }
        if wanted.focused && !holds {
            self.keyboard_handed_back.set(false);
            self.unpaired_click.set(Some((ClickReport::Pump, Instant::now())));
            native.focus();
        }
    }

    /// The element took the keyboard for the web view and lost it before a frame showed it: no focus listener runs, so
    /// the pump hands the web view's keyboard back.
    pub(super) fn keyboard_left_unseen(&self) {
        registry::sync_later(self.id);
    }

    /// Whether the web view holds the keyboard.
    pub fn holds_native_keyboard(&self) -> bool {
        self.native_focused.get()
    }

    // MARK: - the web view

    /// The page could not get a web view, or the engine ended: the page fails with the reason, for good; a page that
    /// already failed keeps its own reason.
    pub fn engine_failed(&self, failure: &str) {
        {
            let mut state = self.state.borrow_mut();
            if state.storage_failure.is_some() {
                return;
            }
            state.storage_failure = Some(Failure::new(failure.to_owned()));
        }
        self.fail_for_good(failure.to_owned());
    }

    /// Reports the page's own store failure when its element is made, once; true while the page has one.
    pub fn fail_storage(&self) -> bool {
        let Some(failure) = self.state.borrow().storage_failure.clone() else {
            return false;
        };
        if !failure.reported {
            self.fail_for_good(failure.reason);
        }
        true
    }

    fn fail_for_good(&self, failure: String) {
        if let Some(stored) = &mut self.state.borrow_mut().storage_failure {
            stored.reported = true;
        }
        self.fail(failure);
    }

    /// The pump made the web view: it takes its place and loads the source.
    pub fn realized(&self, native: Rc<dyn NativeView>) {
        self.building.set(false);
        if !self.active() {
            registry::bury(native, self.private_folder());
            return;
        }
        let parent = self.laid_out.get().parent;
        self.applied.set(Placement {
            parent,
            ..Placement::default()
        });
        // the network gate is kept as it stands: it was set when the page was made, and the web view's filter may
        // have reported already, while `Native::create` pumped messages (`outside`); a page makes one web view
        self.native.replace(Some(native));
        self.placement_changed();
        self.load_original();
    }

    /// The in-memory profile's folder this page leaves behind, removed after it.
    pub fn private_folder(&self) -> Option<PathBuf> {
        (self.storage == Storage::Ephemeral)
            .then(|| registry::page_profile_folder(&self.private_profile))
            .flatten()
    }

    /// Whether the page was opened to take files.
    pub fn accepts_files(&self) -> bool {
        self.files.accepts()
    }

    /// The scripts after the theme, in load order: the guard, the page script (which holds the guard on an accepting
    /// page), and a `--js` file page's helper.
    pub fn scripts(&self) -> Vec<String> {
        let overlay = self.overlay();
        let themed = overlay.bridged();
        let accepts_files = self.accepts_files();
        let mut scripts = Vec::new();
        if !accepts_files {
            scripts.push(bridge::GUARD_SCRIPT.to_owned());
        }
        scripts.push(bridge::page_script(
            &self.nonce,
            themed,
            overlay.flags.javascript,
            accepts_files,
        ));
        if themed && overlay.flags.javascript {
            scripts.push(bridge::helper_script());
        }
        scripts
    }

    /// Follows the terminal's `colors` (upstream's `applyTheme`): the panel is redrawn in them, and a changed theme is
    /// given to later loads; a file page wears it at once by reloading what it shows, a URL page gets the variables
    /// alone at its next load. Nothing runs in the live document.
    pub fn apply_theme(&self, terminal: &TerminalColors, cx: &mut App) {
        if !self.active() {
            return;
        }
        let themed = self.overlay().themed();
        let colors = PanelColors::resolve(terminal, self.background.as_deref());
        self.colors.replace(colors.clone());
        self.refresh(cx);
        if self.overlay().source.kind() == HtmlPageKind::Image {
            return;
        }
        let next = colors.theme();
        if self.overlay().source.kind() == HtmlPageKind::Pdf {
            if let Some(native) = self.native() {
                native.set_dark(next.dark);
            }
            self.theme.replace(next);
            return;
        }
        let change = policy::theme_change(&self.theme.borrow(), &next, themed);
        if change == ThemeChange::Unchanged {
            return;
        }
        let script = bridge::theme_script(&next.script(themed));
        self.theme.replace(next);
        let reload = change == ThemeChange::ReinstallAndReload;
        if let Some(native) = self.native() {
            // the reload waits for the new script to be in place
            self.reload_after_theme.set(reload);
            native.set_theme(&script);
            if let Some(canvas) = self.canvas() {
                native.set_background(canvas);
            }
        } else if reload {
            self.rebuild_shown();
        }
    }

    /// Wears a changed theme: a text page rebuilds from what it shows (its text, a log's snapshot and paused offset,
    /// upstream's `loadDocument(fresh: false)`), any other page reloads.
    fn rebuild_shown(&self) {
        match &self.text_bridge {
            Some(text) if self.native().is_some() => {
                self.state.borrow_mut().load.begin();
                text.load_document(false);
            }
            _ => self.reload_shown(),
        }
    }

    // MARK: - the navigation policy

    /// The shared policy's decision on `navigation` and its address as the app spells it; `None` for an address that
    /// is never asked about (a real `file:` one would bypass the grant, the text protocol serves nothing else) or does
    /// not parse. A link page's link that its source cannot read is not part of it: [`Self::allows`] checks that.
    fn decision(&self, navigation: &Navigation, target: HtmlNavigationTarget) -> Option<(HtmlNavigationDecision, Url)> {
        // a form to itself gives the page's own document a query
        let read = match target {
            HtmlNavigationTarget::MainFrame => policy::without_query(&navigation.uri),
            _ => &navigation.uri,
        };
        if navigation.uri.starts_with("file:") || scheme::is_text_resource(read) {
            return None;
        }
        let url = app_url(&navigation.uri)?;
        let state = self.state.try_borrow().ok()?;
        if !state.active() {
            return None;
        }
        let user = self.clicked(navigation, &state.overlay);
        let action = HtmlNavigationAction {
            url: url.clone(),
            target,
            user_activated: user && target != HtmlNavigationTarget::Subframe,
        };
        Some((decide(&action, &state.overlay), url))
    }

    /// Whether the user clicked for `navigation`. `WebView2` counts a load the app starts as the user's, and a link
    /// clicked in Edge's PDF viewer, which moves the page itself, as nobody's. Thus a load of a file still staged is the
    /// app's, and every other one of a PDF page there is a click, whatever its address.
    fn clicked(&self, navigation: &Navigation, overlay: &HtmlOverlay) -> bool {
        let staged = app_url(&navigation.uri).is_some_and(|url| self.staged.borrow().holds(self.id, &url));
        let pdf_link = cfg!(windows)
            && navigation.main_frame
            && !navigation.redirect
            && overlay.source.kind() == HtmlPageKind::Pdf;
        !staged && (navigation.user || pdf_link)
    }

    /// Whether a link page's source can read `url`; a refused main-frame read is kept for [`Self::refusal`].
    fn link_readable(&self, navigation: &Navigation, url: &Url) -> bool {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            return false;
        };
        let Err(reason) = policy::link_readable(&state.overlay, url) else {
            return true;
        };
        if navigation.main_frame {
            state.link_refusal = Some((navigation.id, reason));
        }
        false
    }

    /// Whether `navigation` goes ahead, answered at once (module docs).
    pub fn allows(&self, navigation: &Navigation) -> bool {
        let allowed = self.decides(navigation);
        if allowed && navigation.main_frame && !navigation.redirect {
            self.link_superseded(navigation);
        }
        allowed
    }

    fn decides(&self, navigation: &Navigation) -> bool {
        let target = if navigation.main_frame {
            HtmlNavigationTarget::MainFrame
        } else {
            HtmlNavigationTarget::Subframe
        };
        #[cfg(windows)]
        if !navigation.main_frame
            && let Ok(state) = self.state.try_borrow()
            && policy::is_pdf_viewer_frame(&scheme::app_uri(&navigation.uri), &state.overlay)
        {
            return state.active();
        }
        // the engine shows a custom protocol's failed read as a document, so a link that cannot be read goes nowhere
        self.decision(navigation, target).is_some_and(|(decision, url)| {
            decision == HtmlNavigationDecision::Allow
                && self.link_readable(navigation, &url)
                && !self.holds_for_origin(navigation, &url)
        })
    }

    /// Whether a followed link of a page shown for another machine waits for that machine's read
    /// (`registry::read_replica_link`): that machine judges its own files, and this engine shows a failed read as a
    /// document, so the link loads only once its document is read, and a refusal keeps the shown file (upstream's
    /// failed scheme task). A load with no file shown to keep, a history step and a move inside the shown document read
    /// on demand: `WebView2` counts the app's first load as the user's too, but a held one would leave a wrong history.
    fn holds_for_origin(&self, navigation: &Navigation, url: &Url) -> bool {
        if !navigation.main_frame || navigation.redirect {
            return false;
        }
        let Ok(mut state) = self.state.try_borrow_mut() else {
            return false;
        };
        if !navigation.user || !state.load.committed() || state.latest.as_ref().is_some_and(Latest::shows_refusal) {
            return false;
        }
        let Some(path) = state.replica_link(url) else {
            return false;
        };
        if state.moves_in_document(url, navigation)
            || state.link_document.as_ref().is_some_and(|(read, _)| *read == path)
        {
            return false;
        }
        state.link_read = Some(navigation.id);
        state.link_document = None;
        state.link_load = None;
        drop(state);
        registry::read_replica_link(self.id, navigation.id, path, navigation.uri.clone());
        true
    }

    /// A held link's read from the machine that opened the page: its document loads at `uri` and is served to that
    /// load ([`Self::take_link_document`]); a refusal keeps the shown file. A read of a link held before a later one,
    /// or of a closed page, does nothing.
    pub(super) fn link_read(&self, navigation: u64, path: String, uri: &str, result: Result<String, String>) {
        {
            let mut state = self.state.borrow_mut();
            if !state.active() || state.link_read != Some(navigation) {
                return;
            }
            state.link_read = None;
            match result {
                Ok(html) => state.link_document = Some((path, html)),
                Err(reason) => {
                    drop(state);
                    return self.load_event(&LoadEvent::Failed(reason));
                }
            }
            // `WebView2` drops a load that starts before the cancelled navigation ended
            if cfg!(windows) && state.refused == Some(navigation) {
                state.link_load = Some((navigation, uri.to_owned()));
                return;
            }
        }
        self.load_link(uri);
    }

    /// The held navigation `id` ended: its link loads now, unless a later load replaced it.
    fn load_read_link(&self, id: u64) {
        let ready = self.state.borrow_mut().link_load.take_if(|(held, _)| *held == id);
        if let Some((_, uri)) = ready {
            self.load_link(&uri);
        }
    }

    /// Loads the read link at `uri`: a held reload at an anchor reloads, as a load of that address only scrolls.
    fn load_link(&self, uri: &str) {
        let Some(native) = self.native() else { return };
        let shown = app_url(uri).is_some_and(|url| self.state.borrow().same_document(&url));
        if shown {
            native.reload();
        } else {
            native.load_url(uri);
        }
    }

    /// The document a held link's read brought for `path`, once: the load the read let go ahead serves it. The held
    /// navigation asks for it too, though it was cancelled, and gets none.
    pub(super) fn take_link_document(&self, path: &str) -> Option<String> {
        let mut state = self.state.borrow_mut();
        if state.link_load.is_some() {
            return None;
        }
        state
            .link_document
            .take_if(|(read, _)| read.as_str() == path)
            .map(|(_, html)| html)
    }

    // MARK: - the web view's reports

    /// One of the web view's reports.
    pub fn report(&self, report: Report, cx: &mut App) {
        if !self.overtaken(&report) {
            self.take_report(report, cx);
        }
    }

    /// A report no newer load overtook.
    fn take_report(&self, report: Report, cx: &mut App) {
        match report {
            #[cfg(target_os = "macos")]
            Report::Started => {
                self.load_event(&LoadEvent::Started);
            }
            #[cfg(target_os = "macos")]
            Report::Failed { id, reason } => self.platform_failure(id, &LoadEvent::Failed(reason)),
            #[cfg(target_os = "macos")]
            Report::Interrupted { id, reason } => self.platform_failure(id, &LoadEvent::Interrupted(reason)),
            Report::Navigation { navigation, allowed } => self.navigation(&navigation, allowed, cx),
            Report::Committed => self.committed(),
            Report::Source(uri) => self.engine_page(|shown| shown.uri = Some(uri)),
            Report::History { back, forward } => self.engine_page(|shown| {
                shown.can_go_back = back;
                shown.can_go_forward = forward;
            }),
            Report::Title(title) => self.engine_page(|shown| shown.title = Some(title)),
            Report::Completed {
                id,
                success,
                status,
                http,
            } => self.completed(id, success, status, http),
            Report::ProcessFailed { browser: true } => registry::engine_ended(),
            Report::ProcessFailed { browser: false } => {
                files::reject(self, self.files.document_changed());
                let mut state = self.state.borrow_mut();
                state.shown_url = None;
                if let Some(latest) = state.latest.as_mut() {
                    latest.document = None;
                }
                drop(state);
                self.load_event(&LoadEvent::Terminated);
            }
            Report::CloseRequested => {
                {
                    let mut state = self.state.borrow_mut();
                    if state.life == Life::Active {
                        state.life = Life::CloseRequested;
                    }
                }
                self.close_if_requested(true);
            }
            Report::NewWindow { uri, user } => {
                let navigation = Navigation {
                    uri,
                    main_frame: false,
                    user,
                    reload: false,
                    redirect: false,
                    id: 0,
                };
                self.offer(&navigation, HtmlNavigationTarget::NewWindow, cx);
            }
            Report::Message(raw) => self.message(&raw, cx),
            Report::Focus(focused) => self.native_focus(focused, cx),
            Report::Drop { paths, image, x, y } => self.dropped(paths, image, (x, y), cx),
            Report::DownloadRefused(uri) => tracing::info!(uri, "a page's download was refused"),
            #[cfg(target_os = "macos")]
            Report::Key(keystroke) => self.app_key(&keystroke, cx),
            #[cfg(windows)]
            Report::Key(keystroke, keycode, repeat) => self.app_key(&keystroke, keycode, repeat, cx),
            Report::ThemeInstalled => {
                if self.reload_after_theme.take() {
                    self.rebuild_shown();
                }
            }
            Report::TextPage(body) => self.renderer_report(&body),
            Report::NetworkFilterInstalled => self.network_filter_installed(),
            Report::NetworkFilterFailed(message) => {
                tracing::warn!(page = %self.id, message, "the page's network filter could not be installed");
                self.state.borrow_mut().network = NetworkGate::Failed;
                self.fail(errors::NETWORK_FILTER_UNAVAILABLE.to_owned());
            }
        }
    }

    /// A report of the page's renderer: an Esc the viewer left unhandled, else the text page's.
    fn renderer_report(&self, body: &str) {
        if !self.active() {
            return;
        }
        if super::super::documents::escape_report(body) {
            // the report comes after the key, so the page must still hold the keyboard
            if self.native_focused.get() {
                super::super::panel::close_on_escape(self.id, &self.poster);
            }
        } else if let Some(page) = &self.text_bridge {
            page.message(body);
        }
    }

    /// A main-frame navigation as the policy decided it: one going ahead starts the load (a redirect continues it); a
    /// refused one the user did not click is the pending load's own, which it fails at once, and a hand-off the
    /// policy offers is asked about.
    fn navigation(&self, navigation: &Navigation, allowed: bool, cx: &mut App) {
        if allowed {
            if !navigation.redirect {
                Latest::started(&mut self.state.borrow_mut().latest, navigation.id);
                self.load_event(&LoadEvent::Started);
            }
            return;
        }
        let outcome = {
            let mut state = self.state.borrow_mut();
            if !state.active() {
                return;
            }
            // a link held for the origin's read goes on once that read answers: its end is no failure
            if state.link_read == Some(navigation.id) {
                state.refused = Some(navigation.id);
                return;
            }
            // its end, a cancellation, is this refusal's
            state.refused = Some(navigation.id);
            // a link page's refused link leaves the file it shows in place
            if (!self.clicked(navigation, &state.overlay) || navigation.redirect)
                && state.overlay.markdown_links.is_none()
            {
                state.load.refused(&scheme::app_uri(&navigation.uri));
            }
            let reason = Self::refusal(&mut state, navigation);
            state.load.handle(&LoadEvent::Interrupted(reason))
        };
        self.report_outcome(outcome);
        self.offer(navigation, HtmlNavigationTarget::MainFrame, cx);
    }

    /// A main-frame load that goes ahead after a held link replaces that link, and a read document it does not load
    /// is not served later. A move to another place in the shown document loads nothing, so it keeps both; a reload
    /// loads. Both engines decide every navigation here; `WKWebView` reports no allowed one.
    fn link_superseded(&self, navigation: &Navigation) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            return;
        };
        let url = app_url(&navigation.uri);
        if url.as_ref().is_some_and(|url| state.moves_in_document(url, navigation)) {
            return;
        }
        state.link_read.take_if(|held| *held < navigation.id);
        let path = url.and_then(|url| state.replica_link(&url));
        state
            .link_document
            .take_if(|(read, _)| path.as_deref() != Some(read.as_str()));
        if state.link_document.is_none() {
            state.link_load = None;
        }
    }

    /// Why a refused main-frame navigation failed the load: a link page's first load names its source's refusal, as
    /// the source does on an engine that fails the read.
    fn refusal(state: &mut PageState, navigation: &Navigation) -> String {
        let link = state.link_refusal.take().filter(|(id, _)| *id == navigation.id);
        match link {
            Some((_, reason)) if !state.load.committed() => reason,
            _ => "navigation blocked".to_owned(),
        }
    }

    /// Asks whether to hand `navigation` to the browser when the policy offers that.
    fn offer(&self, navigation: &Navigation, target: HtmlNavigationTarget, cx: &mut App) {
        if let Some((HtmlNavigationDecision::OpenExternal, url)) = self.decision(navigation, target) {
            // no script of ngterm's hears a click in the engine's PDF viewer, and no script of a file follows a link: the
            // link itself is the real input that lifts a declined prompt's silence
            if self.overlay().source.kind() == HtmlPageKind::Pdf {
                self.user_input(false);
            }
            let page = self.me.clone();
            cx.defer(move |cx| {
                if let Some(page) = page.upgrade() {
                    page.ask_to_open(url, cx);
                }
            });
        }
    }

    /// A main-frame navigation ended: loaded (an HTTP error page is a page, as `WebKit` reads it, unless the app's own
    /// protocol refused the read), superseded, or failed; one the policy refused ended at its refusal, and one a newer
    /// navigation replaced ends nothing, however `WebView2` names its end. A newer one that ends cancelled before it
    /// commits (a response with no document) leaves the shown document, whose end settles the load; an end that is
    /// not a success leaves that document in place rather than failing the load.
    fn completed(&self, id: u64, success: bool, status: i32, http: i32) {
        self.load_read_link(id);
        let end = End { success, status, http };
        let settled = {
            let mut state = self.state.borrow_mut();
            if state.refused.take_if(|refused| *refused == id).is_some() {
                return;
            }
            match state.latest.as_mut() {
                Some(latest) => latest.settled(id, end),
                None => Some(Settled::Own(end)),
            }
        };
        let (End { success, status, http }, own) = match settled {
            Some(Settled::Own(end)) => (end, true),
            Some(Settled::Shown(end)) => (end, false),
            None => return,
        };
        // the document a link page shows now is the refusal's text, not a file to keep
        if http >= 400
            && self.overlay().markdown_links.is_some()
            && let Some(message) = self.protocol_refusal()
        {
            return self.fail(message);
        }
        let event = if success && http >= 400 {
            match self.protocol_refusal() {
                Some(message) => LoadEvent::Failed(message),
                None => LoadEvent::Finished,
            }
        } else if success {
            LoadEvent::Finished
        } else if !own {
            LoadEvent::Interrupted(error_text(status))
        } else if status == OPERATION_CANCELED {
            LoadEvent::Cancelled
        } else {
            LoadEvent::Failed(error_text(status))
        };
        self.load_event(&event);
    }

    #[cfg(target_os = "macos")]
    fn platform_failure(&self, id: u64, event: &LoadEvent) {
        if self
            .state
            .borrow_mut()
            .refused
            .take_if(|refused| *refused == id)
            .is_none()
        {
            self.load_event(event);
        }
    }

    /// What the app's protocol refused for the document the web view shows, when it did.
    fn protocol_refusal(&self) -> Option<String> {
        if self.state.borrow().overlay.text_loaded() {
            return self.text.borrow().refused.clone();
        }
        let shown = self
            .state
            .borrow()
            .engine
            .uri
            .clone()
            .map(|uri| scheme::app_uri(&uri))?;
        let refused = self
            .grant
            .refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        refused
            .filter(|(address, _)| policy::without_fragment(address) == policy::without_fragment(&shown))
            .map(|(_, message)| message)
    }

    fn committed(&self) {
        let web = self.web_url();
        {
            let mut state = self.state.borrow_mut();
            if let Some(latest) = state.latest.as_mut() {
                latest.committed();
            }
            if !state.active() {
                return;
            }
            state.load.handle(&LoadEvent::Committed);
            state.shown_url = web;
        }
        files::reject(self, self.files.document_changed());
        self.report_page();
    }

    /// The web view reported what it shows (`change`): a new address is a URL change (upstream's `urlChanged`),
    /// anything else a page report.
    fn engine_page(&self, change: impl FnOnce(&mut Shown)) {
        let moved = {
            let mut state = self.state.borrow_mut();
            let before = state.engine.uri.clone();
            change(&mut state.engine);
            state.engine.uri != before
        };
        if moved {
            let web = self.web_url();
            let mut state = self.state.borrow_mut();
            state.shown_url = policy::shown_after_page_change(&state.overlay, state.shown_url.as_ref(), web.as_ref());
        }
        self.report_page();
    }

    /// The web view took or lost the keyboard: a click into the page gives its element the window's keyboard too.
    fn native_focus(&self, focused: bool, cx: &mut App) {
        self.native_focused.set(focused);
        self.keyboard_handed_back.set(false);
        if !focused {
            return;
        }
        if !self.wanted().visible {
            // a late report gave a hidden web view the keyboard: the pump hands it back
            registry::sync_later(self.id);
        }
        // a sequence begun outside the page goes on inside it
        #[cfg(windows)]
        self.sync_script_keys();
        self.click_took_focus(ClickReport::Native, cx);
    }

    /// A click into the page reports twice, by the web view's keyboard and by the script, in an order that each engine
    /// sets (upstream's `onFocus`, `onClick`): the first report gives the element the keyboard and moves a pane page's
    /// split focus; the other one, within [`CLICK_PAIRING`], can come after a later focus move, so it only gives the
    /// keyboard back to where that move put it.
    fn click_took_focus(&self, report: ClickReport, cx: &mut App) {
        use ClickReport::{Native, Pump, Script};
        let paired = self.unpaired_click.take().is_some_and(|(first, at)| {
            matches!((first, report), (Native, Script) | (Script | Pump, Native)) && at.elapsed() < CLICK_PAIRING
        });
        let (Some(element), Some(window)) = (self.element(), self.element_window.get()) else {
            return;
        };
        let handle = element.read(cx).focus().clone();
        let _ = window.update(cx, |_, window, cx| {
            if handle.is_focused(window) {
                return;
            }
            if paired {
                // a late native report took the keyboard after the move: the pump hands it back
                registry::sync_later(self.id);
            } else {
                // now: the focus listener runs with the next frame, maybe after a focus request queued behind it
                self.focused();
                element.update(cx, |view, cx| view.take_native_focus(window, cx));
                self.unpaired_click.set(Some((report, Instant::now())));
            }
        });
    }

    /// A key pressed in the page that the app takes: dispatched to the page's window as the keymap reads it, its
    /// release, which the window never sees, let go at once.
    fn app_key(
        &self,
        keystroke: &gpui_kit::Keystroke,
        #[cfg(windows)] keycode: u32,
        #[cfg(windows)] repeat: bool,
        cx: &mut App,
    ) {
        let Some(window) = self.element_window.get() else {
            crate::keymap_dispatch::page_report_dropped();
            return;
        };
        let dispatched = window.update(cx, |_, window, cx| {
            #[cfg(target_os = "macos")]
            crate::keymap_dispatch::dispatch_page_key(keystroke, window, cx);
            #[cfg(windows)]
            crate::keymap_dispatch::dispatch_page_key(keystroke, keycode, repeat, window, cx);
            crate::keymap_dispatch::release_dispatched();
        });
        if dispatched.is_err() {
            crate::keymap_dispatch::page_report_dropped();
        }
        #[cfg(windows)]
        self.sync_script_keys();
    }

    /// Tells the page's script which keys a live leader or repeat window takes, or that none does any longer; while no
    /// sequence is live and none was, it hears nothing (`bridge`).
    #[cfg(windows)]
    fn sync_script_keys(&self) {
        let live = super::keys::live_keys();
        if live.is_none() && !self.script_keys.get() {
            return;
        }
        self.script_keys.set(live.is_some());
        let (keys, ms) = live.unwrap_or_default();
        if let Some(native) = self.native() {
            native.post_json(&bridge::live_keys(
                &self.nonce,
                &keys,
                ms,
                crate::keymap_dispatch::page_press_at(),
            ));
        }
    }

    /// A key the page's script stopped: the keymap's if it still wants it, else it goes back into the page, so a key
    /// the script stopped on stale word is never lost.
    #[cfg(windows)]
    fn stopped_key(&self, key: &bridge::StoppedKey, cx: &mut App) {
        if !self.dispatch_stopped(key, cx)
            && let Some(native) = self.native()
        {
            native.redeliver_key(&bridge::redelivery(key));
        }
        self.sync_script_keys();
    }

    /// Whether the keymap took the stopped `key`, dispatched to the page's window as a key from its accelerator is.
    #[cfg(windows)]
    fn dispatch_stopped(&self, key: &bridge::StoppedKey, cx: &mut App) -> bool {
        let (Some(window), Some(keystroke)) = (
            self.element_window.get(),
            super::keys::stopped_keystroke(key.virtual_key, key.shift),
        ) else {
            return false;
        };
        let keycode = crate::terminal::input::xkb_keycode(&key.code)
            .unwrap_or_else(|| super::keys::keycode(key.virtual_key, 0, false));
        let taken = window.update(cx, |_, window, cx| {
            let taken =
                crate::keymap_dispatch::dispatch_stopped_key(&keystroke, keycode, key.repeat, key.at, window, cx);
            crate::keymap_dispatch::release_dispatched();
            taken
        });
        taken.unwrap_or(false)
    }

    // MARK: - the bridge and the user's input

    fn message(&self, raw: &str, cx: &mut App) {
        match bridge::parse(raw, &self.nonce) {
            Some(bridge::Message::Input {
                click,
                typed_at,
                typed_code,
            }) => {
                if let Some(at) = typed_at {
                    let keycode = typed_code.as_deref().and_then(crate::terminal::input::xkb_keycode);
                    crate::keymap_dispatch::page_typed(at, keycode);
                }
                #[cfg(windows)]
                self.sync_script_keys();
                self.user_input(click);
                if click {
                    self.click_took_focus(ClickReport::Script, cx);
                }
            }
            Some(bridge::Message::Bridge { id, body }) => self.bridge_message(id, body),
            Some(bridge::Message::Files { id }) => files::reject(self, self.files.arm(id)),
            Some(bridge::Message::Paste) => self.pasted(cx),
            #[cfg(windows)]
            Some(bridge::Message::Key(key)) => self.stopped_key(&key, cx),
            None => tracing::debug!(page = %self.id, "a web message that is none of ngterm's script's"),
        }
    }

    /// The user pasted into the page what can be files or an image: the clipboard says.
    fn pasted(&self, cx: &mut App) {
        if let Some(page) = self.me.upgrade().filter(|page| page.active() && page.accepts_files()) {
            files::take(&page, crate::terminal::paste::read_clipboard(cx), Gesture::Paste, cx);
        }
    }

    /// A drop on the page at `(x, y)`, as [`Report::Drop`] measures it.
    fn dropped(&self, paths: Vec<PathBuf>, image: Option<Vec<u8>>, (x, y): (i32, i32), cx: &mut App) {
        let Some(page) = self.me.upgrade().filter(|page| page.active()) else {
            return;
        };
        let scale = if cfg!(windows) { self.window_scale(cx) } else { 1.0 };
        let gesture = Gesture::drop_at(f64::from(x) / scale, f64::from(y) / scale, registry::zoom());
        let urls = paths.into_iter().map(PasteUrl::File).collect();
        files::take(&page, PasteOffer::new(urls, None, image), gesture, cx);
    }

    /// How many physical pixels a logical one is in the page's window.
    fn window_scale(&self, cx: &mut App) -> f64 {
        self.window
            .get()
            .and_then(|window| window.update(cx, |_, window, _| window.scale_factor()).ok())
            .map_or(1.0, f64::from)
    }

    /// Runs one request the page sent and answers it once (upstream's `handleBridgeRequest`): the core resolves the
    /// page where it sits when the task runs, so a page that left its slot is refused before anything runs.
    fn bridge_message(&self, id: u64, body: String) {
        if !self.active() {
            self.reply(id, Err("page closed".to_owned()));
            return;
        }
        let token = registry::park(self.id, id);
        let page = self.id;
        // a page shown for another machine acts there: its request goes as sent, and that machine fills the defaults
        if ngterm_core::html::bridge::relays_to_origin(&self.overlay(), &body) {
            registry::relay(page, body, token);
            return;
        }
        post(&self.poster, move |state: &mut AppState| {
            match state.core.html_bridge_request(page, body.as_bytes()) {
                Ok(request) => state.handle_page_request(&request, token),
                Err(message) => registry::reject(token, &message),
            }
        });
    }

    /// Settles the page's bridge request `id` with `answer`.
    pub fn reply(&self, id: u64, answer: Result<serde_json::Value, String>) {
        if let Some(native) = self.native() {
            native.post_json(&bridge::reply(id, &self.nonce, answer));
        }
    }

    /// Typing and clicks are user activity, so auto-follow cannot switch sessions under them, and real input lifts a
    /// declined prompt's silence; a click on a session-wide page beside a pane ask moves the split's focus to the pane
    /// the ask leaves uncovered (upstream's `onUserInput`, `onClick`). A click on a pane page moves its split focus
    /// through [`Self::click_took_focus`].
    pub(super) fn user_input(&self, click: bool) {
        {
            let mut state = self.state.borrow_mut();
            if !state.active() {
                return;
            }
            state.prompts_silenced = false;
        }
        let id = self.id;
        post(&self.poster, move |state: &mut AppState| {
            let Some(slot) = state.core.html_overlay_slot(id) else {
                return;
            };
            state.core.note_user_activity(slot.session);
            let moved = click && state.core.html_page_clicked(id);
            if moved {
                state.settle();
            }
            state.page_input();
        });
    }

    /// A click gave the page the keyboard: a pane page's split focus follows it.
    pub fn focused(&self) {
        if !self.active() {
            return;
        }
        let id = self.id;
        post(&self.poster, move |state: &mut AppState| {
            if state.core.html_page_focused(id) {
                state.settle();
            }
        });
    }

    // MARK: - load state and the page shown

    /// Settles `event`; a link page keeps the file it shows when a followed link cannot be read.
    fn load_event(&self, event: &LoadEvent) {
        let outcome = {
            let mut state = self.state.borrow_mut();
            if !state.active() {
                return;
            }
            match event {
                LoadEvent::Failed(message) if state.overlay.markdown_links.is_some() => {
                    state.load.failed_over_shown(message.clone())
                }
                event => state.load.handle(event),
            }
        };
        self.report_outcome(outcome);
    }

    fn report_outcome(&self, outcome: LoadOutcome) {
        match outcome {
            LoadOutcome::None => {}
            LoadOutcome::Loading => self.report_load(HtmlLoadState::Loading, None),
            LoadOutcome::Loaded => {
                self.report_page();
                self.report_load(HtmlLoadState::Loaded, None);
            }
            LoadOutcome::Failed(message) => self.report_load(HtmlLoadState::Failed, Some(message)),
        }
    }

    fn report_load(&self, load: HtmlLoadState, error: Option<String>) {
        let id = self.id;
        post(&self.poster, move |state: &mut AppState| {
            if state.core.set_html_load_state(id, load, error) {
                state.settle();
            }
        });
    }

    pub fn fail(&self, message: String) {
        self.staged.borrow_mut().clear();
        let outcome = self.state.borrow_mut().load.fail(message);
        self.report_outcome(outcome);
    }

    /// The web view's address as the app spells it.
    fn web_url(&self) -> Option<Url> {
        let uri = self.state.borrow().engine.uri.clone()?;
        app_url(&uri)
    }

    /// Reports what the page shows and where its history can go (upstream's `reportPage`).
    fn report_page(&self) {
        if self.state.borrow().engine.uri.is_none() {
            return;
        }
        let web = self.web_url();
        let info = {
            let mut state = self.state.borrow_mut();
            if !state.active() {
                return;
            }
            let Some(url) = policy::page_url(&state.overlay, state.shown_url.as_ref(), web.as_ref()) else {
                return;
            };
            let pdf = state.overlay.source.kind() == HtmlPageKind::Pdf;
            let info = policy::page_info(
                &url,
                state
                    .engine
                    .title
                    .as_deref()
                    .filter(|title| !(pdf && self.document_generation.names_pdf_load(self.id, title))),
                state.engine.can_go_back,
                state.engine.can_go_forward,
            );
            if !policy::needs_report(state.overlay.current.as_ref(), state.reported.as_ref(), &info) {
                return;
            }
            state.reported = Some(info.clone());
            info
        };
        let id = self.id;
        post(&self.poster, move |state: &mut AppState| {
            if state.core.set_html_page(id, Some(info)) {
                state.settle();
            }
        });
    }

    // MARK: - the model's value

    /// Takes the model's latest value and whether the page is on screen; reloads when its revision moved (upstream's
    /// `apply` and `setOnScreen`). A page out of sight asks nothing, and its pending prompt goes with it.
    pub fn apply(&self, overlay: &HtmlOverlay, on_screen: bool, cx: &mut App) {
        let reload = {
            let mut state = self.state.borrow_mut();
            if !state.active() {
                return;
            }
            state.overlay = overlay.clone();
            state.on_screen = on_screen;
            let moved = overlay.reload_revision != state.applied_revision;
            state.applied_revision = overlay.reload_revision;
            moved.then_some(overlay.reload_target)
        };
        self.placement_changed();
        if let Some(page) = &self.text_bridge {
            page.apply(overlay, on_screen);
        }
        self.refresh(cx);
        if !on_screen {
            self.end_prompt(cx);
        }
        self.close_if_requested(false);
        match reload {
            Some(HtmlReloadTarget::Current) => self.reload_shown(),
            Some(HtmlReloadTarget::Original) => self.load_original(),
            None => {}
        }
    }

    /// Reloads what the page shows; before a first commit there is nothing to reload, and after a failure for good the
    /// web view cannot load, so the source loads again.
    fn reload_shown(&self) {
        let reload = {
            let mut state = self.state.borrow_mut();
            let reload = state.storage_failure.is_none() && !state.overlay.text_loaded() && state.load.committed();
            if reload {
                state.load.begin();
            }
            reload
        };
        match (reload, self.native()) {
            (true, Some(native)) => native.reload(),
            _ => self.load_original(),
        }
    }

    /// Loads the page's source (upstream's `loadOriginal`): a URL as is, a granted file through the grant's protocol, a
    /// file without a grant from its text (read again each time) through the text protocol, a replica's file through
    /// its own protocol; a page without its store loads nothing and fails.
    fn load_original(&self) {
        let generation = self.document_generation.next();
        let source = {
            let mut state = self.state.borrow_mut();
            if let Some(failure) = state.storage_failure.clone() {
                drop(state);
                self.fail_for_good(failure.reason);
                return;
            }
            state.load.begin();
            state.overlay.source.clone()
        };
        let Some(native) = self.native() else { return };
        // a text page's documents are its bridge's, read off the main thread with the model's search
        if let Some(text) = &self.text_bridge {
            text.load_document(true);
            return;
        }
        let links = self.state.borrow().overlay.markdown_links.clone();
        let address = match source {
            // a link page loads through the replica protocol, which reads each file it follows
            HtmlSource::Markdown { .. } if let Some(grant) = links => {
                match scheme::markdown_address(self.id, &grant.path) {
                    Some(address) => address,
                    None => return self.fail(format!("not an absolute path: {}", grant.path)),
                }
            }
            source @ (HtmlSource::Image { .. }
            | HtmlSource::Markdown { .. }
            | HtmlSource::Text { .. }
            | HtmlSource::Document { .. }
            | HtmlSource::Pdf { .. }) => {
                registry::read_document(self.id, generation, source);
                return;
            }
            HtmlSource::Url(url) => url.as_str().to_owned(),
            HtmlSource::File {
                path,
                grant_root: Some(root),
            } => {
                *self.grant.root.lock().unwrap_or_else(PoisonError::into_inner) =
                    policy::GrantRoot::new(std::path::Path::new(&root));
                match scheme::granted_address(&path) {
                    Some(address) => address,
                    None => return self.fail(format!("not an absolute path: {path}")),
                }
            }
            HtmlSource::File { path, grant_root: None } => return self.load_text(&path),
            // a replica's files come from the machine that opened it: an HTML file or a link page's Markdown files read
            // through its own protocol, any other page built here from its fetched bytes
            HtmlSource::Replica { .. } if let Some(grant) = links => {
                match scheme::replica_address(self.id, &grant.path) {
                    Some(address) => address,
                    None => return self.fail(errors::REMOTE_FILE.to_owned()),
                }
            }
            HtmlSource::Replica {
                path,
                content: ReplicaContent::Html,
            } => match scheme::replica_address(self.id, &path) {
                Some(address) => address,
                None => return self.fail(errors::REMOTE_FILE.to_owned()),
            },
            HtmlSource::Replica { path, content } => {
                registry::read_replica_document(self.id, generation, path, content);
                return;
            }
            HtmlSource::Unreadable { reason } => return self.fail(reason),
        };
        native.load_url(&address);
    }

    /// Loads file `path`'s text through the text protocol, at the one address that replaces the text shown (module
    /// docs of `scheme`).
    fn load_text(&self, path: &str) {
        match std::fs::read_to_string(path) {
            Ok(html) => self.show(self.text_document(html)),
            Err(error) => self.fail(error.to_string()),
        }
    }

    pub(super) fn document_loaded(&self, generation: u64, result: Result<Built, String>) {
        if !self.active() || !self.document_generation.current(generation) {
            return;
        }
        let staged = |segment, file| {
            self.staged
                .borrow_mut()
                .stage(self.id, segment, generation, file)
                .and_then(|url| scheme::staged_address(&url))
        };
        let html = match result {
            Ok(Built::Html(html)) => Ok(html),
            Ok(Built::Picture(picture)) => staged(super::super::documents::PICTURE_SEGMENT, picture)
                .and_then(|address| Url::parse(&address).ok())
                .map(|src| ngterm_core::html::image_page::html_at(&src))
                .ok_or_else(|| errors::REMOTE_FILE.to_owned()),
            Ok(Built::Pdf(file)) => {
                let Some(address) = staged(pdf_page::SEGMENT, file) else {
                    return self.fail(errors::REMOTE_FILE.to_owned());
                };
                self.built_load.set(Some(generation));
                return self.show(address);
            }
            Err(failure) => Err(failure),
        };
        let (own, waiting) = {
            let mut text = self.text.borrow_mut();
            (text.build.take() == Some(generation), std::mem::take(&mut text.waiting))
        };
        self.answer_text(waiting, &html);
        match html {
            Err(_) if own => {}
            Err(failure) => self.fail(failure),
            Ok(html) => {
                self.built_load.set(Some(generation));
                if !own {
                    self.show(self.text_document(html));
                }
            }
        }
    }

    /// Answers the text protocol's read of the page's document. The first read after the app handed one over gets it. Each
    /// other one is of a load that the page started itself, so it gets the source as it is now. No script of a file's
    /// author runs in a viewer page, and its document is its bridge's: it gets that one again.
    pub(super) fn serve_text(&self, reply: ReadReply) {
        if !self.active() {
            return registry::respond_text(reply, Err(String::new()));
        }
        let handed_over = std::mem::take(&mut self.text.borrow_mut().handed_over);
        if handed_over || self.text_bridge.is_some() {
            let html = self.text.borrow().html.clone().ok_or_else(String::new);
            return self.answer_text(vec![reply], &html);
        }
        let source = self.state.borrow().overlay.source.clone();
        if let HtmlSource::File { path, .. } = source {
            let html = std::fs::read_to_string(path).map_err(|error| error.to_string());
            return self.answer_text(vec![reply], &html);
        }
        let generation = self.document_generation.next();
        {
            let mut text = self.text.borrow_mut();
            text.waiting.push(reply);
            text.build = Some(generation);
        }
        match source {
            HtmlSource::Replica { path, content } => {
                registry::read_replica_document(self.id, generation, path, content);
            }
            source => registry::read_document(self.id, generation, source),
        }
    }

    /// Answers `reads` of the page's document with its source, or why it could not be read, which their load reports.
    fn answer_text(&self, reads: Vec<ReadReply>, html: &Result<String, String>) {
        {
            let mut text = self.text.borrow_mut();
            text.refused = html.as_ref().err().cloned();
            if let Ok(html) = html {
                text.html = Some(html.clone());
            }
        }
        for reply in reads {
            registry::respond_text(reply, html.clone());
        }
    }

    /// Hands `html` to the text protocol; the address it loads from.
    fn text_document(&self, html: String) -> String {
        let mut text = self.text.borrow_mut();
        text.html = Some(html);
        text.handed_over = true;
        scheme::text_address(self.id)
    }

    /// Whether `report` is about the load of a built document a newer generation overtook, which changes nothing: its
    /// end forgets it.
    fn overtaken(&self, report: &Report) -> bool {
        if matches!(report, Report::ProcessFailed { .. }) {
            self.built_load.set(None);
            return false;
        }
        let ends = ends_load(report);
        if !ends && !moves_load(report) {
            return false;
        }
        let Some(built) = self.built_load.get() else {
            return false;
        };
        if ends {
            self.built_load.set(None);
        }
        !self.document_generation.current(built)
    }

    /// The answer to the replica protocol's read of `uri`, a page-scheme address as the app spells it: the picture or
    /// PDF file staged there, once.
    pub(super) fn serve_staged(&self, uri: &str) -> Result<(String, Vec<u8>), String> {
        self.staged
            .borrow_mut()
            .serve(self.id, uri)
            .map(|file| (file.mime_type, file.bytes))
            .ok_or_else(|| policy::NOT_THIS_PAGE.to_owned())
    }

    /// Whether the page shows a picture or PDF file its replica protocol serves: a local page's, or one another machine
    /// opened.
    pub(super) fn serves_staged(&self) -> bool {
        super::super::documents::serves_staged(&self.state.borrow().overlay.source)
    }

    /// Loads a built document from `address`, once the network filter it waits for is in place.
    fn show(&self, address: String) {
        let Some(native) = self.native() else { return };
        let load = self.state.borrow_mut().network.document_read(address);
        match load {
            Ok(Some(address)) => native.load_url(&address),
            Ok(None) => {}
            Err(failure) => self.fail(failure.to_owned()),
        }
    }

    /// The web view's network filter is in place: the document read while it was installed loads now.
    fn network_filter_installed(&self) {
        let pending = self.state.borrow_mut().network.installed();
        if let (Some(address), Some(native)) = (pending, self.native()) {
            native.load_url(&address);
        }
    }

    pub fn set_zoom(&self, zoom: f64) {
        if let Some(native) = self.native() {
            native.set_zoom(zoom);
        }
    }

    // MARK: - navigation and hand-offs

    /// A history step or hand-off (upstream's `navigate`).
    pub fn navigate(&self, navigation: HtmlNavigation) -> Result<(), String> {
        if let Some(refusal) =
            ngterm_core::remote::replica_page::replica_navigation_refusal(&self.overlay(), navigation)
        {
            return Err(refusal.to_owned());
        }
        let native = self.native();
        let shown = self.state.borrow().engine.clone();
        match navigation {
            HtmlNavigation::Back => {
                let (Some(native), true) = (native, shown.can_go_back) else {
                    return Err(errors::no_history(navigation));
                };
                native.go_back();
            }
            HtmlNavigation::Forward => {
                let (Some(native), true) = (native, shown.can_go_forward) else {
                    return Err(errors::no_history(navigation));
                };
                native.go_forward();
            }
            HtmlNavigation::Browser => {
                if let Some(refusal) = super::super::documents::browser_refusal(&self.overlay().source) {
                    return Err(refusal.to_owned());
                }
                let opened = self
                    .browser_url()
                    .is_some_and(|url| native_view::open_browser(url.as_str()));
                if !opened {
                    return Err(errors::NO_BROWSER.to_owned());
                }
            }
            HtmlNavigation::Finder => {
                if !matches!(self.overlay().source, HtmlSource::File { .. }) {
                    return Err(errors::FINDER_REQUIRES_FILE.to_owned());
                }
                if let Some(path) = self.page_path() {
                    post(&self.poster, move |state: &mut AppState| state.reveal(path));
                }
            }
        }
        Ok(())
    }

    /// What a hand-off to the browser opens (upstream's `browserURL`).
    pub fn browser_url(&self) -> Option<Url> {
        let web = self.web_url();
        let state = self.state.borrow();
        policy::browser_url(&state.overlay, state.shown_url.as_ref(), web.as_ref())
    }

    /// The file the page shows, which the file manager reveals.
    fn page_path(&self) -> Option<PathBuf> {
        let web = self.web_url();
        let state = self.state.borrow();
        policy::page_url(&state.overlay, state.shown_url.as_ref(), web.as_ref())?
            .to_file_path()
            .ok()
    }

    /// A page's own hand-off asks first, one prompt at a time, only while the page is on screen; a request while one
    /// is up is dropped (upstream's `askToOpen`). Cancel is the default, so typing meant for the page cannot approve
    /// a surprise prompt.
    fn ask_to_open(&self, url: Url, cx: &mut App) {
        {
            let state = self.state.borrow();
            if !state.active() || !state.on_screen || state.prompt.is_some() || state.prompts_silenced {
                return;
            }
        }
        let Some(window) = self.window.get() else {
            return;
        };
        let shown = HtmlSource::origin_of(&url).unwrap_or_else(|| url.as_str().to_owned());
        let spec = AlertSpec {
            heading: format!("Open {shown} in your browser?"),
            body: url.as_str().to_owned(),
            buttons: vec![
                AlertButton::cancel("Cancel").as_default(),
                AlertButton::plain("Open").suggested(),
            ],
            checks: Vec::new(),
            field: None,
        };
        let page = self.me.clone();
        let serial = {
            let mut state = self.state.borrow_mut();
            state.prompt_serial += 1;
            state.prompt_serial
        };
        let opened = window.update(cx, |_, window, cx| {
            crate::modal::open_alert(
                window,
                spec,
                move |answer, _, _| {
                    if let Some(page) = page.upgrade() {
                        page.answer_prompt(serial, &url, answer.button == 1);
                    }
                },
                cx,
            )
        });
        if let Ok(alert) = opened {
            self.state.borrow_mut().prompt = Some(alert);
        }
    }

    /// Prompt `serial`'s answer; one the page no longer holds (withdrawn, or replaced since) changes nothing.
    fn answer_prompt(&self, serial: u64, url: &Url, approved: bool) {
        {
            let mut state = self.state.borrow_mut();
            if state.prompt.is_none() || state.prompt_serial != serial {
                return;
            }
            state.prompt = None;
            if !approved {
                state.prompts_silenced = true;
            }
        }
        if approved && !native_view::open_browser(url.as_str()) {
            tracing::warn!("no default web browser to open the link in");
        }
    }

    /// Withdraws the page's prompt, unanswered. The alert goes once the current effects end: the deck hides pages
    /// while it updates their window, which GPUI cannot update again inside that.
    fn end_prompt(&self, cx: &mut App) {
        let prompt = self.state.borrow_mut().prompt.take();
        if let (Some(alert), Some(window)) = (prompt, self.window.get()) {
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| crate::modal::withdraw_alert(&alert, window, cx));
            });
        }
    }

    /// Asks for the close `window.close()` requested; `fresh` for the request itself, not an apply's repeat.
    fn close_if_requested(&self, fresh: bool) {
        if self.state.borrow().life != Life::CloseRequested {
            return;
        }
        let id = self.id;
        post(&self.poster, move |state: &mut AppState| {
            state.page_closed_itself(id, fresh);
        });
    }

    // MARK: - release

    /// Ends the page (upstream's `close`): its prompt goes, its web view is handed to the pump to close, and the
    /// handlers still reached do nothing.
    pub fn close(&self, cx: &mut App) {
        self.end_prompt(cx);
        self.state.borrow_mut().life = Life::Released;
        self.document_generation.next();
        self.staged.borrow_mut().clear();
        if let Some(page) = &self.text_bridge {
            page.stop();
        }
        files::reject(self, self.files.close());
        let waiting = std::mem::take(&mut self.text.borrow_mut().waiting);
        self.answer_text(waiting, &Err(String::new()));
        if let Some(native) = self.native.take() {
            registry::bury(native, self.private_folder());
        }
        if let Some(element) = self.element() {
            element.update(cx, PageView::release);
        }
    }
}

impl FilePage for Page {
    type Wait = u64;

    fn files(&self) -> &Files<Self::Wait> {
        &self.files
    }

    fn overlay(&self) -> HtmlOverlay {
        self.overlay()
    }

    fn origin_host(&self) -> Option<String> {
        self.origin_host()
    }

    fn poster(&self) -> &Poster {
        &self.poster
    }

    fn answer_wait(&self, wait: Self::Wait, answer: Result<serde_json::Value, String>) {
        self.reply(wait, answer);
    }
}

/// A text page's way to its web view: documents load as the source's do, and calls run in the renderer's world.
impl PageChannel for Page {
    fn holds_slot(&self) -> bool {
        self.active()
    }

    fn show_document(&self, html: String) {
        if self.active() {
            self.show(self.text_document(html));
        }
    }

    fn fail(&self, message: String) {
        if self.active() {
            Page::fail(self, message);
        }
    }

    fn call(&self, expression: String) -> Option<async_channel::Receiver<text_page::Answer>> {
        Some(self.native()?.call_renderer(&expression))
    }
}

/// Whether `report` ends a main-frame load.
fn ends_load(report: &Report) -> bool {
    #[cfg(target_os = "macos")]
    if matches!(report, Report::Failed { .. } | Report::Interrupted { .. }) {
        return true;
    }
    matches!(report, Report::Completed { .. })
}

/// Whether `report` starts or commits a main-frame load.
fn moves_load(report: &Report) -> bool {
    #[cfg(target_os = "macos")]
    if matches!(report, Report::Started) {
        return true;
    }
    matches!(report, Report::Navigation { allowed: true, .. } | Report::Committed)
}

/// `#rrggbb` as its channels.
fn rgb8(hex: &str) -> Option<(u8, u8, u8)> {
    let digits = hex.strip_prefix('#').filter(|digits| digits.len() == 6)?;
    let channel = |at: usize| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
    Some((channel(0)?, channel(2)?, channel(4)?))
}

/// A failed navigation's reason, by `WebView2`'s error status (`COREWEBVIEW2_WEB_ERROR_STATUS`).
#[must_use]
pub fn error_text(status: i32) -> String {
    let reason = match status {
        1 => "the server's certificate names another host",
        2 => "the server's certificate has expired",
        3 => "the client's certificate has errors",
        4 => "the server's certificate has been revoked",
        5 => "the server's certificate is invalid",
        6 => "the server could not be reached",
        7 => "the request timed out",
        8 => "the server returned an invalid response",
        9 => "the connection was aborted",
        10 => "the connection was reset",
        11 => "the internet connection was lost",
        12 => "could not connect to the server",
        13 => "the server's name could not be resolved",
        15 => "the redirect failed",
        16 => "an unexpected error occurred",
        17 => "the server requires authentication",
        18 => "the proxy requires authentication",
        _ => "the page could not be loaded",
    };
    reason.to_owned()
}

#[cfg(test)]
#[path = "page_tests.rs"]
mod driven_tests;

#[cfg(all(test, target_os = "macos"))]
#[path = "page_macos_tests.rs"]
mod macos_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_read_as_channels() {
        assert_eq!(rgb8("#102030"), Some((0x10, 0x20, 0x30)));
        assert_eq!(rgb8("102030"), None);
        assert_eq!(rgb8("#1020"), None);
        assert_eq!(rgb8("#zz2030"), None);
    }

    #[test]
    fn a_failed_navigation_names_its_reason() {
        assert_eq!(error_text(13), "the server's name could not be resolved");
        assert_eq!(error_text(12), "could not connect to the server");
        assert_eq!(error_text(999), "the page could not be loaded");
    }

    /// A loop already gone: what the page posts is dropped.
    struct Closed;

    impl ngterm_host::MainLoop<AppState> for Closed {
        fn post(&self, _: ngterm_host::MainTask<AppState>) -> Result<(), ngterm_host::MainLoopClosed> {
            Err(ngterm_host::MainLoopClosed)
        }

        fn post_after(
            &self,
            _: std::time::Duration,
            _: ngterm_host::MainTask<AppState>,
        ) -> Result<(), ngterm_host::MainLoopClosed> {
            Err(ngterm_host::MainLoopClosed)
        }
    }

    fn alert_open(cx: &mut gpui_kit::VisualTestContext) -> bool {
        cx.update(|window, cx| crate::modal::alert_open(window.window_handle(), cx))
    }

    #[gpui_kit::test]
    fn hiding_a_page_withdraws_its_prompt_and_spares_one_that_replaced_it(cx: &mut gpui_kit::TestAppContext) {
        let cx = crate::modal::tests::host(cx);
        let overlay = HtmlOverlay::new(
            HtmlSource::Url(Url::parse("https://example.invalid/start").unwrap()),
            ngterm_core::html::HtmlPageFlags::default(),
        );
        let colors = PanelColors::resolve(&TerminalColors::default(), None);
        let poster: Poster = std::sync::Weak::<Closed>::new();
        let page = Page::new(&overlay, None, colors, Storage::Ephemeral, &poster);
        page.drawn_in(cx.update(|window, _| window.window_handle()));
        cx.update(|_, cx| page.apply(&overlay, true, cx));
        let link = Url::parse("https://outside.invalid/path").unwrap();
        let ask = |cx: &mut App| {
            let page = page.me.clone();
            let link = link.clone();
            cx.defer(move |cx| page.upgrade().unwrap().ask_to_open(link, cx));
        };
        cx.update(|_, cx| ask(cx));
        cx.run_until_parked();
        assert!(alert_open(cx));
        // the deck applies visibility while its window is being updated
        cx.update(|_, cx| page.apply(&overlay, false, cx));
        cx.run_until_parked();
        assert!(!alert_open(cx), "a hidden page's prompt goes");
        // a hand-off asked before a hide and a show in one flush opens its prompt before the hide withdraws the first
        cx.update(|_, cx| page.apply(&overlay, true, cx));
        cx.update(|_, cx| ask(cx));
        cx.run_until_parked();
        let first = cx
            .update(|window, cx| crate::modal::front_alert(window.window_handle(), cx))
            .unwrap();
        cx.update(|_, cx| {
            ask(cx);
            page.apply(&overlay, false, cx);
            page.apply(&overlay, true, cx);
        });
        cx.run_until_parked();
        let second = cx
            .update(|window, cx| crate::modal::front_alert(window.window_handle(), cx))
            .unwrap();
        assert_ne!(first, second);
        // the page still holds the new prompt: hiding withdraws it, unanswered, so the page asks again once shown
        cx.update(|_, cx| page.apply(&overlay, false, cx));
        cx.run_until_parked();
        assert!(!alert_open(cx), "the replacing prompt goes with the page");
        cx.update(|_, cx| page.apply(&overlay, true, cx));
        cx.update(|_, cx| ask(cx));
        cx.run_until_parked();
        assert!(alert_open(cx), "no withdrawal silenced the page");
        cx.update(|window, cx| assert!(crate::modal::answer_front_alert(window, "Cancel", cx)));
    }

    /// The filter can report while the web view is still being made: a document read after that loads at once.
    #[test]
    fn a_filter_in_place_before_the_read_lets_it_load_at_once() {
        let mut gate = NetworkGate::Waiting { pending: None };
        assert_eq!(gate.installed(), None);
        assert_eq!(gate, NetworkGate::Open);
        assert_eq!(gate.document_read("a".to_owned()), Ok(Some("a".to_owned())));
    }

    #[test]
    fn a_read_ahead_of_the_filter_loads_once_it_is_in_place() {
        let mut gate = NetworkGate::Waiting { pending: None };
        assert_eq!(gate.document_read("a".to_owned()), Ok(None));
        assert_eq!(gate.document_read("b".to_owned()), Ok(None));
        assert_eq!(gate.installed().as_deref(), Some("b"), "the latest read loads");
        assert_eq!(gate, NetworkGate::Open);
        assert_eq!(gate.installed(), None);
    }

    #[test]
    fn a_failed_filter_keeps_the_page_from_loading() {
        let mut gate = NetworkGate::Failed;
        assert_eq!(
            gate.document_read("a".to_owned()),
            Err(errors::NETWORK_FILTER_UNAVAILABLE)
        );
        assert_eq!(gate.installed(), None);
        assert_eq!(gate, NetworkGate::Failed);
    }

    /// A page with no web view, whose script's reports are handed to it directly.
    #[cfg(windows)]
    fn page_taking_reports() -> Rc<Page> {
        let overlay = HtmlOverlay::new(
            HtmlSource::Url(Url::parse("https://example.invalid/start").unwrap()),
            ngterm_core::html::HtmlPageFlags::default(),
        );
        let colors = PanelColors::resolve(&TerminalColors::default(), None);
        let poster: Poster = std::sync::Weak::<Closed>::new();
        Page::new(&overlay, None, colors, Storage::Ephemeral, &poster)
    }

    /// The page script's report of a press of `key` `age` ago; zero age uses a future timestamp so millisecond
    /// rounding cannot put the press before the monitor's last one.
    #[cfg(windows)]
    fn key_report(page: &Page, key: &str, age: std::time::Duration) -> String {
        let pressed = if age.is_zero() {
            std::time::SystemTime::now() + std::time::Duration::from_secs(1)
        } else {
            std::time::SystemTime::now() - age
        };
        let at = pressed.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
        let nonce = page.nonce.split_once(':').unwrap().0;
        format!(r#"{{"n":"{nonce}","k":"input","click":false,"key":"{key}","at":{at}}}"#)
    }

    /// `keymap` loaded and `pressed` dispatched from a page, as `Report::Key` does.
    #[cfg(windows)]
    fn pressed_in_page(keymap: &str, pressed: &[&str]) {
        let (keymap, _) = ngterm_core::keymap::parse_keymap(keymap, &ngterm_core::keymap::linux_defaults());
        crate::keymap_dispatch::load_keymap(&keymap);
        for key in pressed {
            assert!(crate::keymap_dispatch::press_dispatched(key).is_some(), "{key}");
        }
        assert!(crate::keymap_dispatch::sequence_is_live());
    }

    /// Upstream's unmatched press: a character typed into the page, which no key event reports, ends a half-typed
    /// leader, and the page keeps it.
    #[cfg(windows)]
    #[gpui_kit::test]
    fn a_character_typed_in_a_page_ends_a_half_typed_leader(cx: &mut gpui_kit::TestAppContext) {
        let page = page_taking_reports();
        pressed_in_page("command \"g\" ctrl+a>ctrl+g true\n", &["ctrl-a"]);
        cx.update(|cx| page.message(&key_report(&page, "x", std::time::Duration::ZERO), cx));
        assert!(!crate::keymap_dispatch::sequence_is_live());
    }

    /// What a page can report without ending a half-typed leader: the next chord's modifier going down, and a chord
    /// (`AcceleratorKeyPressed` reports it, the script names no key for it).
    #[cfg(windows)]
    #[gpui_kit::test]
    fn a_page_report_of_a_bare_modifier_or_a_chord_leaves_a_leader_waiting(cx: &mut gpui_kit::TestAppContext) {
        let page = page_taking_reports();
        pressed_in_page("command \"g\" ctrl+a>ctrl+g true\n", &["ctrl-a"]);
        for key in ["Control", "Shift", "Alt", "Meta", "CapsLock"] {
            cx.update(|cx| page.message(&key_report(&page, key, std::time::Duration::ZERO), cx));
            assert!(crate::keymap_dispatch::sequence_is_live(), "{key}");
        }
        let nonce = page.nonce.split_once(':').unwrap().0;
        cx.update(|cx| page.message(&format!(r#"{{"n":"{nonce}","k":"input","click":false}}"#), cx));
        assert!(crate::keymap_dispatch::sequence_is_live(), "a chord's report");
        assert_eq!(crate::keymap_dispatch::press_dispatched("ctrl-g"), Some(true));
    }

    /// The report of a key typed before the leader, delivered after it armed: the leader goes on working.
    #[cfg(windows)]
    #[gpui_kit::test]
    fn a_page_report_arriving_after_a_leader_armed_for_an_earlier_key_leaves_it_waiting(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let page = page_taking_reports();
        pressed_in_page("command \"g\" ctrl+a>ctrl+g true\n", &["ctrl-a"]);
        cx.update(|cx| page.message(&key_report(&page, "x", std::time::Duration::from_secs(5)), cx));
        assert!(crate::keymap_dispatch::sequence_is_live());
        cx.update(|cx| {
            page.message(
                &key_report(&page, "x", std::time::Duration::from_hours(40 * 365 * 24)),
                cx,
            );
        });
        assert!(crate::keymap_dispatch::sequence_is_live());
        assert_eq!(crate::keymap_dispatch::press_dispatched("ctrl-g"), Some(true));
    }

    /// A plain-letter tail the page's script let through (its word on the live sequence still on the way): the page
    /// has the key, and the leader ends with nothing fired.
    #[cfg(windows)]
    #[gpui_kit::test]
    fn a_plain_tail_the_script_let_through_ends_the_leader_unfired(cx: &mut gpui_kit::TestAppContext) {
        let page = page_taking_reports();
        pressed_in_page("command \"g\" ctrl+a>g true\n", &["ctrl-a"]);
        cx.update(|cx| page.message(&key_report(&page, "g", std::time::Duration::ZERO), cx));
        assert!(!crate::keymap_dispatch::sequence_is_live());
        assert!(crate::keymap_dispatch::take_fired().is_empty());
    }

    /// Upstream's `testAKeyTypedIntoATextFieldClosesTheRepeatWindow`, in a page.
    #[cfg(windows)]
    #[gpui_kit::test]
    fn a_character_typed_in_a_page_closes_a_repeat_window(cx: &mut gpui_kit::TestAppContext) {
        let page = page_taking_reports();
        pressed_in_page("command \"n\" ctrl+a>ctrl+n --repeat true\n", &["ctrl-a", "ctrl-n"]);
        cx.update(|cx| page.message(&key_report(&page, "x", std::time::Duration::ZERO), cx));
        assert!(!crate::keymap_dispatch::sequence_is_live());
    }
}
