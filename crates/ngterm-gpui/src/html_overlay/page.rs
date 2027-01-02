//! One page and the handlers that keep the model in step with it: load state, the page and title shown, history, the
//! navigation policy, the hand-off prompt and the bridge (upstream's `HtmlOverlayPage`; port of the GTK build's
//! `html_overlay/page.rs` onto the engine's events).
//!
//! A page is made at its mount and loads at once, shown or not, as the GTK build's web view did; its engine page
//! (`ngterm_wpe_client::ViewId`) exists once the engine runs, which is from the first page a drawn window mounts (the engine
//! renders on the GPU that window's renderer opened, `super::registry`). Every report to the core is a posted
//! main-loop task, never a call in place: the engine's events arrive while the app state may be busy.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gpui_kit::{AnyWindowHandle, App, Entity, WeakEntity};
use ngterm_core::html::bridge::{
    FILES_HANDLER_NAME, HANDLER_NAME, RELAY_SCRIPT, WORLD, adapter_script, files_relay_script, helper_script,
};
use ngterm_core::html::{
    HtmlLoadState, HtmlNavigation, HtmlNavigationDecision, HtmlOverlay, HtmlOverlayTheme, HtmlPageInfo, HtmlPageKind,
    HtmlReloadTarget, HtmlSource, ReplicaContent, decide, errors, pdf_page,
};
use ngterm_wpe_client::{
    Event, Geometry, InjectionTime, Load, MessageHandler, NavigationType, PageState as EngineState, PolicyKind,
    PolicyRequest, ReplyToken, Rgba, SchemeError, SchemeResponse, ScriptMessage, SessionId, Settings, UserScript,
    ViewId, ViewSpec,
};
use url::Url;
use uuid::Uuid;

use super::documents::Built;
use super::engine::Web;
use super::files::{self, FilePage, Files};
use super::panel::PanelColors;
use super::policy::{self, DecisionTarget, LoadEvent, LoadOutcome, LoadTracker, ThemeChange};
use super::registry;
use super::text_page::{self, PageChannel, TextPage};
use super::view::PageView;
use crate::modal::{Alert, AlertButton, AlertSpec};
use crate::state::{AppState, Poster, post};

/// Plays media a file page names beside it from a blob, which `WebKit`'s media player reads where it reads no app
/// scheme (`media.js`): in the page's own world when its scripts run (it watches the elements they make), in the
/// bridge's [`WORLD`] when they don't.
const MEDIA_SCRIPT: &str = include_str!("media.js");

/// The script world the theme runs in, apart from the page's and the bridge's (upstream's `themeWorld`).
const THEME_WORLD: &str = "ngterm-theme";

/// The size a page lays out at until its element is laid out.
const FIRST_GEOMETRY: Geometry = Geometry {
    width: 800,
    height: 600,
    scale: 1.0,
};

/// The browser store a page is built on, or why it has none and loads nothing (upstream's `Storage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Storage {
    /// An in-memory store of its own.
    Ephemeral,
    /// The saved store.
    Saved,
    Unavailable(String),
}

/// What the page's handlers share.
struct PageState {
    /// The model's value as last applied.
    overlay: HtmlOverlay,
    applied_revision: u64,
    load: LoadTracker,
    /// The address of the document a browsing page shows; `None` until its first commit.
    shown_url: Option<Url>,
    /// The address of the document that committed last, which a load does not change before its own commit.
    committed_url: Option<Url>,
    /// A granted page's grant as a real path, which the scheme's reads are served from.
    grant_root: Option<policy::GrantRoot>,
    storage_failure: Option<String>,
    /// Whether the model was told of `storage_failure`, so a prepaint does not post it again.
    failure_reported: bool,
    /// The engine's unavailable reason the model was told of last, so a prepaint does not post it again.
    unavailable_reported: Option<String>,
    prompt: Option<Entity<Alert>>,
    /// Counts the prompts the page opened, so an answer reaches only the prompt it belongs to: a withdrawal answers
    /// its prompt late, after another may have taken its place.
    prompt_serial: u64,
    /// A declined prompt silences the page until real input reaches its view: script can click links in a loop, but
    /// it cannot make native pointer or key events.
    prompts_silenced: bool,
    on_screen: bool,
    life: Life,
    /// What the engine last reported the page shows.
    engine: EngineState,
    /// What this page last posted to the model as its page info: a report goes out unless both it and the model's
    /// value as last applied already hold it, since the model's value lags the posts it has not applied yet.
    reported: Option<HtmlPageInfo>,
}

impl PageState {
    fn active(&self) -> bool {
        self.life != Life::Released
    }
}

/// What the element draws from the page, beside its colors: [`Page::apply_theme`] redraws those.
#[derive(Debug, PartialEq)]
struct Drawn {
    overlay: HtmlOverlay,
    on_screen: bool,
    origin_host: Option<String>,
    waiting: bool,
    engine: Option<super::engine_wait::Wait>,
}

/// Where a page is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Life {
    Active,
    /// The page's `window.close()` asked for its close. It stays asked while the session sits in an undoable close,
    /// where no slot is found to close, so a restored page closes at its next apply; a page session's page asks the core
    /// at each apply, which hands the close off once per `window.close()`.
    CloseRequested,
    /// Released: the handlers still reached do nothing.
    Released,
}

/// One page (upstream's `HtmlOverlayPage`).
pub(super) struct Page {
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
    /// The engine's page, once the engine runs.
    view: Cell<Option<ViewId>>,
    web: RefCell<Option<Rc<dyn Web>>>,
    /// The element showing the page, once mounted in a window.
    element: RefCell<Option<WeakEntity<PageView>>>,
    /// The window the element was made in: a session moving to another window gets a new element there.
    element_window: Cell<Option<AnyWindowHandle>>,
    /// The window the page was last drawn in, which its prompts open over.
    window: Cell<Option<AnyWindowHandle>>,
    /// What the last apply had the element draw.
    drawn: RefCell<Option<Drawn>>,
    /// The size and scale the element was last laid out at.
    geometry: Cell<Option<Geometry>>,
    /// The element holds the keyboard: the engine's page is told so, also when it is made later.
    focused: Cell<bool>,
    /// The input method's composition in progress (its text and caret), given again to an engine page made after it
    /// began.
    preedit: RefCell<Option<(String, u32)>>,
    document_generation: super::documents::Generation,
    /// The generation of the built document the page asked its engine to load last, until that load ends: a load a newer
    /// generation overtook reports nothing (upstream's `builtNavigations`).
    built_load: Cell<Option<u64>>,
    /// An image page's picture or a PDF page's file, served once through the page scheme.
    staged: RefCell<super::documents::FileStage>,
    /// A text page's bridge: the renderer's reports and a log page's follower.
    text_bridge: Option<Rc<TextPage>>,
    /// The wait of a page opened with `--accept-files`.
    files: Files<ReplyToken>,
    me: Weak<Page>,
}

impl Page {
    /// The page for `overlay` (its own `background` replacing the theme's), built on `storage`.
    pub(super) fn new(
        overlay: &HtmlOverlay,
        background: Option<&str>,
        colors: PanelColors,
        storage: Storage,
        poster: &Poster,
    ) -> Rc<Self> {
        let storage_failure = match &storage {
            Storage::Unavailable(failure) => Some(failure.clone()),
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
            state: RefCell::new(PageState {
                overlay: overlay.clone(),
                applied_revision: overlay.reload_revision,
                load: LoadTracker::default(),
                shown_url: None,
                committed_url: None,
                grant_root: None,
                storage_failure,
                failure_reported: false,
                unavailable_reported: None,
                prompt: None,
                prompt_serial: 0,
                prompts_silenced: false,
                on_screen: false,
                life: Life::Active,
                engine: EngineState::default(),
                reported: None,
            }),
            view: Cell::new(None),
            web: RefCell::new(None),
            element: RefCell::new(None),
            element_window: Cell::new(None),
            window: Cell::new(None),
            drawn: RefCell::new(None),
            geometry: Cell::new(None),
            focused: Cell::new(false),
            preedit: RefCell::new(None),
            document_generation: super::documents::Generation::default(),
            built_load: Cell::new(None),
            staged: RefCell::default(),
            files: Files::new(overlay),
            text_bridge: TextPage::new(overlay, me.clone() as Weak<dyn PageChannel>, poster),
            me: me.clone(),
        })
    }

    pub(super) fn id(&self) -> Uuid {
        self.id
    }

    pub(super) fn poster(&self) -> &Poster {
        &self.poster
    }

    pub(super) fn view_id(&self) -> Option<ViewId> {
        self.view.get()
    }

    pub(super) fn uses_saved_store(&self) -> bool {
        self.storage == Storage::Saved
    }

    pub(super) fn storage(&self) -> &Storage {
        &self.storage
    }

    pub(super) fn grant_root(&self) -> Option<policy::GrantRoot> {
        self.state.borrow().grant_root.clone()
    }

    /// The machine the page's session runs on, `None` for this one.
    pub(super) fn origin_host(&self) -> Option<String> {
        self.origin_host.borrow().clone()
    }

    /// Follows the machine the page's session runs on.
    pub(super) fn set_origin_host(&self, host: Option<&str>) {
        *self.origin_host.borrow_mut() = host.map(str::to_owned);
    }

    pub(super) fn overlay(&self) -> HtmlOverlay {
        self.state.borrow().overlay.clone()
    }

    /// Whether the page's load failed, so its document gets no key and no text.
    pub(super) fn failed(&self) -> bool {
        self.state.borrow().overlay.load_state == HtmlLoadState::Failed
    }

    pub(super) fn colors(&self) -> PanelColors {
        self.colors.borrow().clone()
    }

    /// Why the page cannot load, for good (the unit tests).
    #[cfg(test)]
    pub(super) fn failure(&self) -> Option<String> {
        self.state.borrow().storage_failure.clone()
    }

    pub(super) fn on_screen(&self) -> bool {
        self.state.borrow().on_screen
    }

    pub(super) fn active(&self) -> bool {
        self.state.borrow().active()
    }

    pub(super) fn web(&self) -> Option<Rc<dyn Web>> {
        self.web.borrow().clone()
    }

    /// The page's element is now `element`, made in `window` (its focus listeners are that window's).
    pub(super) fn set_element(&self, element: WeakEntity<PageView>, window: AnyWindowHandle) {
        self.element.replace(Some(element));
        self.element_window.set(Some(window));
    }

    /// The window the element was made in.
    pub(super) fn element_window(&self) -> Option<AnyWindowHandle> {
        self.element_window.get()
    }

    pub(super) fn element(&self) -> Option<Entity<PageView>> {
        self.element.borrow().as_ref().and_then(WeakEntity::upgrade)
    }

    /// The page was drawn in `window`.
    pub(super) fn drawn_in(&self, window: AnyWindowHandle) {
        self.window.set(Some(window));
    }

    /// Has the engine draw the page anew (a new element shows nothing until it does): hidden and shown again while on
    /// screen, else at its next showing; the geometry goes again with the element's first layout.
    pub(super) fn redraw(&self) {
        self.geometry.set(None);
        if let (Some(web), Some(view), true) = (self.web(), self.view.get(), self.on_screen()) {
            web.set_visible(view, false);
            web.set_visible(view, true);
        }
    }

    /// The element took or lost the keyboard: the engine's page follows, now or once it is made.
    pub(super) fn set_focused(&self, focused: bool) {
        self.focused.set(focused);
        if let (Some(web), Some(view)) = (self.web(), self.view.get()) {
            web.set_focused(view, focused);
        }
    }

    /// The input method's composition is `text` with the caret `cursor` characters in (empty ends it): the engine's
    /// page follows, now or once it is made.
    pub(super) fn ime_preedit(&self, text: String, cursor: u32) {
        let text = if self.failed() { String::new() } else { text };
        self.preedit.replace((!text.is_empty()).then(|| (text.clone(), cursor)));
        if let (Some(web), Some(view)) = (self.web(), self.view.get()) {
            web.ime_preedit(view, text, cursor);
        }
    }

    /// Text typed or committed by the input method goes in, ending a composition. Before the engine's page exists
    /// there is nothing to type into, as for keys.
    pub(super) fn ime_commit(&self, text: String) {
        if self.failed() {
            return self.ime_preedit(String::new(), 0);
        }
        self.preedit.replace(None);
        if let (Some(web), Some(view)) = (self.web(), self.view.get()) {
            web.ime_commit(view, text);
        }
    }

    /// The element was laid out at `geometry`: the engine's page follows when it changed.
    pub(super) fn set_geometry(&self, geometry: Geometry) {
        if self.geometry.replace(Some(geometry)) == Some(geometry) {
            return;
        }
        if let (Some(web), Some(view)) = (self.web(), self.view.get()) {
            web.set_geometry(view, geometry);
        }
    }

    /// Redraws the element: the model or the engine changed what it shows.
    pub(super) fn refresh(&self, cx: &mut App) {
        if let Some(element) = self.element() {
            element.update(cx, |_, cx| cx.notify());
        }
    }

    fn refresh_if_drawn_changed(&self, cx: &mut App) {
        let waiting = self.waits_for_engine();
        let drawn = Drawn {
            overlay: self.overlay(),
            on_screen: self.on_screen(),
            origin_host: self.origin_host(),
            waiting,
            engine: waiting.then(registry::engine_wait).flatten(),
        };
        if self.drawn.borrow().as_ref() != Some(&drawn) {
            self.drawn.replace(Some(drawn));
            self.refresh(cx);
        }
    }

    // MARK: - the engine's page

    /// The engine could not start or make the page's view, or it ended: the page fails with the reason, for good;
    /// a page that already failed keeps its own reason.
    pub(super) fn engine_failed(&self, failure: &str) {
        files::document_ended(self);
        {
            let mut state = self.state.borrow_mut();
            if state.storage_failure.is_some() {
                return;
            }
            state.storage_failure = Some(failure.to_owned());
        }
        self.fail_for_good(failure.to_owned());
    }

    /// There is no engine for now, and `reason` says why: the model's load fails with it, and a retry takes it back.
    /// Each prepaint asks again, so a reason already reported is not posted again.
    pub(super) fn engine_unavailable(&self, reason: &str) {
        if self.state.borrow().unavailable_reported.as_deref() == Some(reason) {
            return;
        }
        self.report_load(HtmlLoadState::Failed, Some(reason.to_owned()));
        self.state.borrow_mut().unavailable_reported = Some(reason.to_owned());
    }

    /// The user retried getting the engine: the page is loading again.
    pub(super) fn engine_retried(&self) {
        self.report_load(HtmlLoadState::Loading, None);
    }

    /// Reports a page's own store failure even before an engine is available, once; true while the page has one.
    pub(super) fn fail_storage(&self) -> bool {
        let (failure, reported) = {
            let state = self.state.borrow();
            (state.storage_failure.clone(), state.failure_reported)
        };
        let Some(failure) = failure else { return false };
        if !reported {
            self.fail_for_good(failure);
        }
        true
    }

    fn fail_for_good(&self, failure: String) {
        self.state.borrow_mut().failure_reported = true;
        self.fail(failure);
    }

    /// Back to a page no engine has made (the element's tests).
    #[cfg(test)]
    pub(super) fn forget_engine(&self) {
        self.view.set(None);
        self.web.replace(None);
    }

    /// Whether the page is still waiting for the engine, and has not failed for good.
    pub(super) fn waits_for_engine(&self) -> bool {
        self.view.get().is_none()
            && self.web.borrow().is_none()
            && self.active()
            && self.state.borrow().storage_failure.is_none()
    }

    /// Makes the engine's page on `web`, `session` its store (none: the store is unavailable, and the page loads
    /// nothing), at `zoom`, and loads the source. What the page took on while it waited goes with it: the size and
    /// scale, the theme and scripts, the zoom (in its spec), whether it shows, holds the keyboard and an input method
    /// composes in it, and the load the model asks for last; input events before it are gone, as for a page that
    /// does not exist.
    pub(super) fn realize(&self, web: &Rc<dyn Web>, session: Option<SessionId>, zoom: f64) {
        if self.view.get().is_some() || !self.active() {
            return;
        }
        self.web.replace(Some(Rc::clone(web)));
        let Some(session) = session else {
            self.load_original();
            return;
        };
        let overlay = self.overlay();
        let themed = overlay.themed();
        // the PDF viewer is a page of scripts itself, and the file brings none that run
        let scripted = overlay.flags.javascript || overlay.source.kind() == HtmlPageKind::Pdf;
        let spec = ViewSpec {
            session,
            settings: Settings::overlay(scripted),
            scripts: self.scripts(&overlay),
            message_handlers: if overlay.bridged() {
                let files = self.files.accepts().then_some(FILES_HANDLER_NAME);
                std::iter::once(HANDLER_NAME)
                    .chain(files)
                    .map(|name| MessageHandler {
                        name: name.to_owned(),
                        world: Some(WORLD.to_owned()),
                    })
                    .collect()
            } else if self.text_bridge.is_some() || overlay.source.kind().is_viewer() {
                // the renderer's reports, in its world alone
                vec![MessageHandler {
                    name: ngterm_core::html::text_bridge::HANDLER.to_owned(),
                    world: Some(super::documents::WORLD.to_owned()),
                }]
            } else {
                Vec::new()
            },
            zoom,
            // a file page's unstyled canvas shows the themed panel behind it while authored backgrounds still paint;
            // a URL page keeps the browser's opaque canvas, which a web app styled against it relies on
            background: (themed || overlay.source.kind() == HtmlPageKind::Image).then_some(Rgba::TRANSPARENT),
            geometry: self.geometry.get().unwrap_or(FIRST_GEOMETRY),
            block_network: overlay.blocks_network(),
        };
        let view = web.create_view(spec);
        self.view.set(Some(view));
        registry::page_view_created(self.id, view);
        web.set_visible(view, self.on_screen());
        // the element may have taken the keyboard while the engine started: GPUI tells it once, then never again
        if self.focused.get() {
            web.set_focused(view, true);
            if let Some((text, cursor)) = self.preedit.borrow().clone() {
                web.ime_preedit(view, text, cursor);
            }
        }
        self.load_original();
    }

    /// The theme, and on a file page the bridge's scripts (upstream's `installScripts`); a picture wears only its Esc
    /// report (`documents::renderer`), a replica of one included, and a PDF page's go into its viewer's frame too.
    fn scripts(&self, overlay: &HtmlOverlay) -> Vec<UserScript> {
        let script = |source: &str, time: InjectionTime, world: Option<&str>| UserScript {
            source: source.to_owned(),
            time,
            world: world.map(str::to_owned),
            all_frames: false,
        };
        if overlay.source.kind() == HtmlPageKind::Image {
            let renderer = super::documents::renderer(&overlay.source);
            return renderer
                .map(|renderer| script(&renderer, InjectionTime::End, Some(super::documents::WORLD)))
                .into_iter()
                .collect();
        }
        if overlay.source.kind() == HtmlPageKind::Pdf {
            let viewer = super::documents::pdf_viewer_script(self.theme.borrow().dark);
            let mut scripts = vec![script(&viewer, InjectionTime::Start, None)];
            scripts.extend(
                super::documents::pdf_renderer(&overlay.source)
                    .map(|renderer| script(&renderer, InjectionTime::End, Some(super::documents::WORLD))),
            );
            return scripts
                .into_iter()
                .map(|script| UserScript {
                    all_frames: true,
                    ..script
                })
                .collect();
        }
        let mut scripts = vec![script(
            &overlay.theme_script(&self.theme.borrow()),
            InjectionTime::Start,
            Some(THEME_WORLD),
        )];
        if let Some(renderer) = super::documents::renderer(&overlay.source) {
            scripts.push(script(&renderer, InjectionTime::End, Some(super::documents::WORLD)));
            return scripts;
        }
        if !overlay.bridged() {
            return scripts;
        }
        if overlay.flags.javascript {
            scripts.push(script(RELAY_SCRIPT, InjectionTime::Start, Some(WORLD)));
            scripts.push(script(&helper_script(overlay.app), InjectionTime::Start, None));
        }
        if self.files.accepts() {
            scripts.push(script(
                &files_relay_script(overlay.app),
                InjectionTime::Start,
                Some(WORLD),
            ));
        }
        let media_world = (!overlay.flags.javascript).then_some(WORLD);
        scripts.push(script(MEDIA_SCRIPT, InjectionTime::Start, media_world));
        scripts.push(script(&adapter_script(overlay.app), InjectionTime::End, Some(WORLD)));
        scripts
    }

    /// Follows the terminal's `colors` (upstream's `applyTheme`): the panel is redrawn in them, and a changed theme is
    /// given to later loads; a file page wears it at once by reloading what it shows, a URL page gets the variables
    /// alone at its next load. Nothing runs in the live document.
    pub(super) fn apply_theme(&self, terminal: &super::panel::TerminalColors, cx: &mut App) {
        if !self.active() {
            return;
        }
        let overlay = self.overlay();
        let colors = PanelColors::resolve(terminal, self.background.as_deref());
        self.colors.replace(colors.clone());
        self.refresh(cx);
        if overlay.source.kind() == HtmlPageKind::Image {
            return;
        }
        let next = colors.theme();
        // the PDF viewer follows only a change between dark and light, which it reads as it starts
        let restarts = overlay.source.kind() == HtmlPageKind::Pdf && self.theme.borrow().dark != next.dark;
        let change = policy::theme_change(&self.theme.borrow(), &next, overlay.themed() || restarts);
        if change == ThemeChange::Unchanged {
            return;
        }
        self.theme.replace(next);
        if let (Some(web), Some(view)) = (self.web(), self.view.get()) {
            web.set_scripts(view, self.scripts(&overlay));
        }
        if change == ThemeChange::ReinstallAndReload {
            self.rebuild_shown();
        }
    }

    /// Wears a changed theme: a text page rebuilds from what it shows (its text, a log's snapshot and paused offset,
    /// upstream's `loadDocument(fresh: false)`), any other page reloads.
    fn rebuild_shown(&self) {
        match &self.text_bridge {
            Some(text) => {
                self.state.borrow_mut().load.begin();
                text.load_document(false);
            }
            None => self.reload_shown(),
        }
    }

    // MARK: - engine events

    /// One of the engine's events about this page.
    pub(super) fn event(&self, event: &Event, cx: &mut App) {
        if self.overtaken(event) {
            return;
        }
        match event {
            Event::Load { event, .. } => match event {
                ngterm_wpe_client::LoadEvent::Started => self.load_event(&LoadEvent::Started),
                ngterm_wpe_client::LoadEvent::Committed => self.committed(),
                ngterm_wpe_client::LoadEvent::Finished => self.load_event(&LoadEvent::Finished),
                ngterm_wpe_client::LoadEvent::Redirected => {}
            },
            Event::LoadFailed { error, .. } => self.load_failed(policy::failure_event(error)),
            Event::WebProcessTerminated { .. } => {
                files::document_ended(self);
                self.state.borrow_mut().shown_url = None;
                self.load_event(&LoadEvent::Terminated);
            }
            Event::Page { page, .. } => self.engine_page(page),
            Event::Policy(request) => self.decide_policy(request, cx),
            Event::ScriptMessage(message) => self.bridge_message(message),
            Event::CloseRequested { .. } => {
                {
                    let mut state = self.state.borrow_mut();
                    if state.life == Life::Active {
                        state.life = Life::CloseRequested;
                    }
                }
                self.close_if_requested(true);
            }
            Event::ViewFailed { message, .. } => {
                tracing::warn!(page = %self.id, message, "the web engine could not build the page");
                self.engine_failed(message);
            }
            Event::NetworkFilterFailed { message, .. } => {
                tracing::warn!(page = %self.id, message, "the page's network filter could not be compiled");
                self.fail(errors::NETWORK_FILTER_UNAVAILABLE.to_owned());
            }
            _ => {}
        }
    }

    // MARK: - the bridge

    /// Runs one request the page sent and answers it once (upstream's `handleBridgeRequest`): the core resolves the
    /// page where it sits when the task runs, so a page that left its slot is refused before anything runs.
    fn bridge_message(&self, message: &ScriptMessage) {
        let Some(web) = self.web() else { return };
        if message.handler == ngterm_core::html::text_bridge::HANDLER {
            web.reply_script_message(message.token, Ok("null".to_owned()));
            let Some(body) = message.body.as_deref().filter(|_| self.active()) else {
                return;
            };
            if super::documents::escape_report(body) {
                // the report comes after the key, so the page must still hold the keyboard
                if self.focused.get() {
                    super::panel::close_on_escape(self.id, &self.poster);
                }
            } else if super::documents::unreadable_report(body) {
                self.viewer_failed();
            } else if let Some(page) = &self.text_bridge {
                page.message(body);
            }
            return;
        }
        if !self.active() {
            web.reply_script_message(message.token, Err("page closed".to_owned()));
            return;
        }
        if message.handler == FILES_HANDLER_NAME {
            files::reject(self, self.files.arm(message.token));
            return;
        }
        let Some(body) = message.body.clone() else {
            web.reply_script_message(message.token, Err("invalid request".to_owned()));
            return;
        };
        let token = registry::park(self.id, message.token);
        let id = self.id;
        // a page shown for another machine acts there: its request goes as sent, and that machine fills the defaults
        if ngterm_core::html::bridge::relays_to_origin(&self.overlay(), &body) {
            if !registry::relay(id, body, token) {
                super::reject(token, "page closed");
            }
            return;
        }
        post(&self.poster, move |state: &mut AppState| {
            match state.core.html_bridge_request(id, body.as_bytes()) {
                Ok(request) => state.handle_page_request(&request, token),
                Err(message) => super::reject(token, &message),
            }
        });
    }

    // MARK: - load state and the page shown

    fn load_event(&self, event: &LoadEvent) {
        let outcome = {
            let mut state = self.state.borrow_mut();
            if !state.active() {
                return;
            }
            state.load.handle(event)
        };
        self.report_outcome(outcome);
    }

    /// A failed load; a link page keeps the file it shows when a followed link cannot be read.
    fn load_failed(&self, event: LoadEvent) {
        let LoadEvent::Failed(message) = event else {
            return self.load_event(&event);
        };
        let outcome = {
            let mut state = self.state.borrow_mut();
            if !state.active() {
                return;
            }
            if state.overlay.markdown_links.is_some() {
                state.load.failed_over_shown(message)
            } else {
                state.load.handle(&LoadEvent::Failed(message))
            }
        };
        self.report_outcome(outcome);
    }

    fn committed(&self) {
        let web = self.web_url();
        {
            let mut state = self.state.borrow_mut();
            if !state.active() {
                return;
            }
            state.load.handle(&LoadEvent::Committed);
            state.shown_url.clone_from(&web);
            state.committed_url = web;
        }
        files::document_ended(self);
        self.report_page();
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
        // another load result replaces the engine's reason in the model, so the next prepaint posts it again
        self.state.borrow_mut().unavailable_reported = None;
        let id = self.id;
        post(&self.poster, move |state: &mut AppState| {
            if state.core.set_html_load_state(id, load, error) {
                state.settle();
            }
        });
    }

    fn fail(&self, message: String) {
        self.staged.borrow_mut().clear();
        let outcome = self.state.borrow_mut().load.fail(message);
        self.report_outcome(outcome);
    }

    /// The PDF viewer could not read the page's file: only its start was checked before the load. A document that a newer
    /// load overtook can still report, which changes nothing.
    fn viewer_failed(&self) {
        let generation = self.state.borrow().committed_url.as_ref().and_then(|url| {
            let (_, generation) = url.path().rsplit_once('/')?;
            generation.parse().ok()
        });
        if !generation.is_some_and(|generation| self.document_generation.current(generation)) {
            return;
        }
        let source = self.overlay().source;
        if let HtmlSource::Pdf { path }
        | HtmlSource::Replica {
            path,
            content: ReplicaContent::Pdf,
        } = source
        {
            self.fail(pdf_page::failure(ngterm_core::bounded_file::Failure::Unreadable, &path));
        }
    }

    /// An address in the web view as the app spells it.
    fn app_uri(&self, uri: &str) -> String {
        policy::app_uri(uri, &self.state.borrow().overlay)
    }

    /// The engine's address as the app spells it.
    fn web_url(&self) -> Option<Url> {
        let uri = self.state.borrow().engine.uri.clone()?;
        Url::parse(&self.app_uri(&uri)).ok()
    }

    /// The engine reported what the page shows: a new address is a URL change (upstream's `urlChanged`), anything
    /// else (the title, the history) a page report.
    fn engine_page(&self, page: &EngineState) {
        let moved = {
            let mut state = self.state.borrow_mut();
            let moved = state.engine.uri != page.uri;
            state.engine = page.clone();
            // each load has its own address, which serves the file once, and a flip of the theme is a load here
            if state.overlay.source.kind() == HtmlPageKind::Pdf {
                state.engine.can_go_back = false;
                state.engine.can_go_forward = false;
            }
            moved
        };
        if moved {
            let web = self.web_url();
            let mut state = self.state.borrow_mut();
            state.shown_url = policy::shown_after_page_change(&state.overlay, state.shown_url.as_ref(), web.as_ref());
        }
        self.report_page();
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
            let info = policy::page_info(
                &url,
                state.engine.title.as_deref(),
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
    pub(super) fn apply(&self, overlay: &HtmlOverlay, on_screen: bool, cx: &mut App) {
        let (reload, shown_changed) = {
            let mut state = self.state.borrow_mut();
            if !state.active() {
                return;
            }
            state.overlay = overlay.clone();
            let shown_changed = state.on_screen != on_screen;
            state.on_screen = on_screen;
            let moved = overlay.reload_revision != state.applied_revision;
            state.applied_revision = overlay.reload_revision;
            (moved.then_some(overlay.reload_target), shown_changed)
        };
        if shown_changed && let (Some(web), Some(view)) = (self.web(), self.view.get()) {
            // a page out of sight renders nothing
            web.set_visible(view, on_screen);
        }
        if let Some(page) = &self.text_bridge {
            page.apply(overlay, on_screen);
        }
        self.refresh_if_drawn_changed(cx);
        if !on_screen {
            self.end_prompt(cx);
        }
        self.close_if_requested(false);
        match reload {
            Some(HtmlReloadTarget::Current) => self.reload_shown(),
            Some(HtmlReloadTarget::Original) => self.load_original(),
            None => {}
        }
        // a reload of a page with no engine is a retry
        if reload.is_some() && self.waits_for_engine() {
            registry::retry_engine(cx);
        }
    }

    /// Reloads what the page shows; before a first commit the engine has nothing to reload, and after a failure for good
    /// it has gone, so the source loads again.
    pub(super) fn reload_shown(&self) {
        let reload = {
            let mut state = self.state.borrow_mut();
            let reload = state.storage_failure.is_none() && !state.overlay.text_loaded() && state.load.committed();
            if reload {
                state.load.begin();
            }
            reload
        };
        match (reload, self.web(), self.view.get()) {
            (true, Some(web), Some(view)) => web.reload(view),
            _ => self.load_original(),
        }
    }

    /// Loads the page's source (upstream's `loadOriginal`): a URL as is, a granted file through the grant's scheme, an
    /// HTML file without a grant from its text at its text address; a page without its store loads nothing and fails.
    fn load_original(&self) {
        let generation = self.document_generation.next();
        let source = {
            let mut state = self.state.borrow_mut();
            if let Some(failure) = state.storage_failure.clone() {
                drop(state);
                self.fail_for_good(failure);
                return;
            }
            state.load.begin();
            state.overlay.source.clone()
        };
        // a text page's documents are its bridge's, read off the main thread with the model's search
        if let Some(text) = &self.text_bridge {
            text.load_document(true);
            return;
        }
        let links = self.state.borrow().overlay.markdown_links.clone();
        let load = match source {
            // a link page loads through the page scheme, which reads each file it follows
            HtmlSource::Markdown { .. } if let Some(grant) = links => {
                match ngterm_core::html::markdown_link_url(self.id, &grant.path) {
                    Some(url) => Load::Uri(url.into()),
                    None => return self.fail(format!("not an absolute path: {}", grant.path)),
                }
            }
            source @ (HtmlSource::Image { .. }
            | HtmlSource::Markdown { .. }
            | HtmlSource::Text { .. }
            | HtmlSource::Pdf { .. }) => {
                registry::read_document(self.id, generation, source);
                return;
            }
            HtmlSource::Url(url) => Load::Uri(url.as_str().to_owned()),
            HtmlSource::File {
                path,
                grant_root: Some(root),
            } => {
                self.state.borrow_mut().grant_root = policy::GrantRoot::new(std::path::Path::new(&root));
                match policy::granted_uri(&path) {
                    Some(uri) => Load::Uri(uri),
                    None => return self.fail(format!("not an absolute path: {path}")),
                }
            }
            HtmlSource::File { grant_root: None, .. }
            | HtmlSource::Document { .. }
            | HtmlSource::Replica {
                content: ReplicaContent::Document,
                ..
            } => Load::Uri(policy::text_uri(self.id)),
            // a replica's files come from the machine that opened it: an HTML file or a link page's Markdown files read
            // through the replica scheme, any other page built here from its fetched bytes
            HtmlSource::Replica { .. } if let Some(grant) = links => {
                match ngterm_core::html::replica_file_url(self.id, &grant.path) {
                    Some(url) => Load::Uri(url.into()),
                    None => return self.fail(errors::REMOTE_FILE.to_owned()),
                }
            }
            HtmlSource::Replica {
                path,
                content: ReplicaContent::Html,
            } => match policy::replica_uri(self.id, &path) {
                Some(uri) => Load::Uri(uri),
                None => return self.fail(errors::REMOTE_FILE.to_owned()),
            },
            HtmlSource::Replica { path, content } => {
                registry::read_replica_document(self.id, generation, path, content);
                return;
            }
            HtmlSource::Unreadable { reason } => return self.fail(reason),
        };
        if let (Some(web), Some(view)) = (self.web(), self.view.get()) {
            web.load(view, load);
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
                .ok_or_else(|| errors::REMOTE_FILE.to_owned())
        };
        let load = result.and_then(|built| {
            let html = match built {
                Built::Html(html) => html,
                Built::Picture(picture) => {
                    ngterm_core::html::image_page::html_at(&staged(super::documents::PICTURE_SEGMENT, picture)?)
                }
                Built::Pdf(file) => return Ok(Load::Uri(staged(pdf_page::SEGMENT, file)?.into())),
            };
            Ok(Load::Html { html, base_uri: None })
        });
        let load = match load {
            Ok(load) => load,
            Err(failure) => return self.fail(failure),
        };
        if let (Some(web), Some(view)) = (self.web(), self.view.get()) {
            self.built_load.set(Some(generation));
            web.load(view, load);
        }
    }

    /// Whether `event` reports the load of a built document a newer generation overtook, which changes nothing: its
    /// end forgets it. The engine names no navigation, so a load the page started itself over such a document is taken
    /// for it until that document's load ends.
    fn overtaken(&self, event: &Event) -> bool {
        let ends = match event {
            Event::Load { event, .. } => *event == ngterm_wpe_client::LoadEvent::Finished,
            Event::LoadFailed { .. } => true,
            Event::WebProcessTerminated { .. } => {
                self.built_load.set(None);
                return false;
            }
            _ => return false,
        };
        let Some(built) = self.built_load.get() else {
            return false;
        };
        if ends {
            self.built_load.set(None);
        }
        !self.document_generation.current(built)
    }

    /// Answers the page scheme's read of `uri` with the picture or PDF file staged at its address, once.
    pub(super) fn serve_staged(&self, uri: &str) -> SchemeResponse {
        match self.staged.borrow_mut().serve(self.id, uri) {
            Some(file) => SchemeResponse::Bytes {
                data: file.bytes,
                mime: file.mime_type,
            },
            None => SchemeResponse::Error {
                kind: SchemeError::NotFound,
                message: policy::NOT_THIS_PAGE.to_owned(),
            },
        }
    }

    /// Whether the page shows a picture or PDF file its page scheme serves: a local page's, or one another machine
    /// opened.
    pub(super) fn serves_staged(&self) -> bool {
        super::documents::serves_staged(&self.state.borrow().overlay.source)
    }

    pub(super) fn set_zoom(&self, zoom: f64) {
        if let (Some(web), Some(view)) = (self.web(), self.view.get()) {
            web.set_zoom(view, zoom);
        }
    }

    // MARK: - navigation and hand-offs

    /// A history step or hand-off (upstream's `navigate`).
    pub(super) fn navigate(&self, navigation: HtmlNavigation) -> Result<(), String> {
        if let Some(refusal) =
            ngterm_core::remote::replica_page::replica_navigation_refusal(&self.overlay(), navigation)
        {
            return Err(refusal.to_owned());
        }
        let (web, view) = (self.web(), self.view.get());
        let engine = self.state.borrow().engine.clone();
        match navigation {
            HtmlNavigation::Back => {
                let (Some(web), Some(view), true) = (web, view, engine.can_go_back) else {
                    return Err(errors::no_history(navigation));
                };
                web.go_back(view);
            }
            HtmlNavigation::Forward => {
                let (Some(web), Some(view), true) = (web, view, engine.can_go_forward) else {
                    return Err(errors::no_history(navigation));
                };
                web.go_forward(view);
            }
            HtmlNavigation::Browser => {
                if let Some(refusal) = super::documents::browser_refusal(&self.overlay().source) {
                    return Err(refusal.to_owned());
                }
                let opened = self
                    .browser_url()
                    .is_some_and(|url| registry::open_in_browser(url.as_str()));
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
    pub(super) fn browser_url(&self) -> Option<Url> {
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

    // MARK: - the navigation policy

    /// A navigation or response question, answered at once (`WebKit` holds it until then).
    fn decide_policy(&self, request: &PolicyRequest, cx: &mut App) {
        let Some(web) = self.web() else { return };
        let allow = match &request.kind {
            PolicyKind::Navigation {
                uri,
                navigation,
                new_window,
            } => {
                let clicked = *navigation == NavigationType::LinkClicked;
                let target = if *new_window {
                    DecisionTarget::NewWindow
                } else {
                    DecisionTarget::Frame
                };
                let proceeds = policy::navigation_proceeds(uri, *new_window, || self.allows(uri, target, clicked, cx));
                if !proceeds && !*new_window && !clicked {
                    let refused = self.app_uri(uri);
                    self.state.borrow_mut().load.refused(&refused);
                }
                proceeds
            }
            PolicyKind::Response {
                uri,
                main_frame,
                mime_supported,
            } => self.decide_response(uri, *main_frame, *mime_supported, cx),
        };
        web.decide_policy(request.token, allow);
    }

    /// A response: nothing is saved to disk (the engine reports an unshowable main resource as interrupted), and the
    /// main frame's address is checked against the policy, which a refused one fails while a load is pending.
    fn decide_response(&self, uri: &str, main: bool, mime_supported: bool, cx: &mut App) -> bool {
        if main {
            self.state.borrow_mut().load.responded();
        }
        // a page's text is its main frame's alone
        if !mime_supported || !main && policy::text_document(uri, self.id).is_some() {
            return false;
        }
        if !main && policy::is_pdf_viewer_frame(uri, &self.state.borrow().overlay) {
            return true;
        }
        let target = if main {
            DecisionTarget::MainResponse
        } else {
            DecisionTarget::SubframeResponse
        };
        if self.allows(uri, target, false, cx) {
            return true;
        }
        if main && self.active() {
            let blocked = self.app_uri(uri);
            let outcome = self.state.borrow_mut().load.blocked(&blocked);
            self.report_outcome(outcome);
        }
        false
    }

    /// Whether the shared policy allows `uri`; a hand-off it offers is asked about.
    fn allows(&self, uri: &str, target: DecisionTarget, clicked: bool, cx: &mut App) -> bool {
        let Ok(url) = Url::parse(&self.app_uri(uri)) else {
            return false;
        };
        let decision = {
            let state = self.state.borrow();
            if !state.active() {
                return false;
            }
            decide(
                &policy::page_navigation_action(url.clone(), target, clicked, &state.overlay),
                &state.overlay,
            )
        };
        if decision == HtmlNavigationDecision::OpenExternal {
            let page = self.me.clone();
            cx.defer(move |cx| {
                if let Some(page) = page.upgrade() {
                    page.ask_to_open(url, cx);
                }
            });
        }
        decision == HtmlNavigationDecision::Allow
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
        if approved && !registry::open_in_browser(url.as_str()) {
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

    // MARK: - input

    /// Typing and clicks are user activity, so auto-follow cannot switch sessions under them, and real input lifts a
    /// declined prompt's silence; a click on a pane page moves the split's focus to its pane, and one on a session-wide
    /// page beside a pane ask to the pane the ask leaves uncovered (upstream's `onUserInput`, `onFocus`, `onClick`).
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
            let moved = click && (state.core.html_page_focused(id) | state.core.html_page_clicked(id));
            if moved {
                state.settle();
            }
            state.page_input();
        });
    }

    // MARK: - release

    /// Ends the page (upstream's `close`): its prompt and its engine page go, and the handlers still reached do
    /// nothing.
    pub(super) fn close(&self, cx: &mut App) {
        self.end_prompt(cx);
        self.state.borrow_mut().life = Life::Released;
        self.document_generation.next();
        self.staged.borrow_mut().clear();
        if let Some(page) = &self.text_bridge {
            page.stop();
        }
        files::closed(self);
        if let (Some(web), Some(view)) = (self.web(), self.view.take()) {
            web.close_view(view);
        }
        if let Some(element) = self.element() {
            element.update(cx, PageView::release);
        }
    }
}

impl FilePage for Page {
    type Wait = ReplyToken;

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
        if let Some(web) = self.web() {
            web.reply_script_message(wait, answer.map(|value| value.to_string()));
        }
    }

    fn take_requests(&self) -> Vec<Self::Wait> {
        registry::take_requests(self.id)
    }
}

/// A text page's way to its engine page: documents load as the source's do, and calls run in the renderer's world.
impl PageChannel for Page {
    fn holds_slot(&self) -> bool {
        self.active()
    }

    fn show_document(&self, html: String) {
        if !self.active() {
            return;
        }
        if let (Some(web), Some(view)) = (self.web(), self.view.get()) {
            web.load(view, Load::Html { html, base_uri: None });
        }
    }

    fn fail(&self, message: String) {
        if self.active() {
            Page::fail(self, message);
        }
    }

    fn call(&self, expression: String) -> Option<async_channel::Receiver<text_page::Answer>> {
        let (web, view) = (self.web()?, self.view.get()?);
        Some(web.evaluate(view, expression, Some(super::documents::WORLD.to_owned())))
    }
}

#[cfg(test)]
mod tests {
    use super::MEDIA_SCRIPT;
    use super::policy::GRANT_SCHEME;
    use ngterm_core::html::REPLICA_SCHEME;

    #[test]
    fn the_media_script_rescues_both_app_schemes() {
        for scheme in [GRANT_SCHEME, REPLICA_SCHEME] {
            assert!(MEDIA_SCRIPT.contains(&format!("'{scheme}:'")), "{scheme} is missing");
        }
    }

    use super::*;
    use crate::html_overlay::registry::tests::{Model, Recorded, new_page, overlay, replies, url_overlay};
    use crate::html_overlay::testing::Call;
    use gpui_kit::TestAppContext;
    use ngterm_wpe_client::{LoadError, LoadErrorKind, PolicyToken, Termination};

    fn realized(overlay: &HtmlOverlay) -> (Rc<Page>, Rc<Recorded>) {
        let web = replies();
        let page = new_page(overlay, Storage::Ephemeral);
        let engine: Rc<dyn Web> = web.clone();
        page.realize(&engine, Some(SessionId::from_raw(1)), 1.25);
        web.recorder.take();
        (page, web)
    }

    fn model_page(overlay: &HtmlOverlay) -> (Rc<Page>, Rc<Recorded>, Model) {
        page_in(overlay, Model::new(overlay))
    }

    /// `overlay`'s realized page, its reports posted to `model`.
    fn page_in(overlay: &HtmlOverlay, model: Model) -> (Rc<Page>, Rc<Recorded>, Model) {
        let web = replies();
        let page = Page::new(
            overlay,
            None,
            PanelColors::resolve(&super::super::panel::TerminalColors::default(), None),
            Storage::Ephemeral,
            &model.poster(),
        );
        let engine: Rc<dyn Web> = web.clone();
        page.realize(&engine, Some(SessionId::from_raw(1)), 1.0);
        web.recorder.take();
        (page, web, model)
    }

    fn progress(page: &Page, event: ngterm_wpe_client::LoadEvent, cx: &mut App) {
        page.event(
            &Event::Load {
                view: page.view_id().unwrap(),
                event,
            },
            cx,
        );
    }

    #[gpui_kit::test]
    fn commits_publish_the_shown_url_title_history_and_load_outcome(cx: &mut TestAppContext) {
        let source = url_overlay();
        let (page, _, mut model) = model_page(&source);
        let view = page.view_id().unwrap();
        let engine = EngineState {
            uri: Some("https://example.invalid/next".to_owned()),
            title: Some("Next".to_owned()),
            can_go_back: true,
            can_go_forward: false,
        };
        cx.update(|cx| {
            progress(&page, ngterm_wpe_client::LoadEvent::Started, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Redirected, cx);
            page.event(
                &Event::Page {
                    view,
                    page: engine.clone(),
                },
                cx,
            );
            progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Finished, cx);
        });
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Loaded);
        assert_eq!(
            model.overlay().current,
            Some(HtmlPageInfo {
                page: "https://example.invalid/next".to_owned(),
                title: Some("Next".to_owned()),
                can_go_back: true,
                can_go_forward: false,
            })
        );
        assert_eq!(page.browser_url().unwrap().as_str(), "https://example.invalid/next");
        cx.update(|cx| page.event(&Event::Page { view, page: engine }, cx));
        model.drain();
        assert_eq!(model.overlay().current.as_ref().unwrap().title.as_deref(), Some("Next"));
    }

    #[gpui_kit::test]
    fn a_fast_reload_reports_its_end_before_the_model_applies_its_start(cx: &mut TestAppContext) {
        let (page, _, mut model) = model_page(&url_overlay());
        cx.update(|cx| progress(&page, ngterm_wpe_client::LoadEvent::Finished, cx));
        model.drain();
        let overlay = model.overlay().clone();
        cx.update(|cx| page.apply(&overlay, true, cx));

        cx.update(|cx| {
            progress(&page, ngterm_wpe_client::LoadEvent::Started, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Finished, cx);
        });
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Loaded);
    }

    /// A Markdown page in a folder with a link grant, and the address it loads `name` in that folder from.
    fn link_page() -> (tempfile::TempDir, HtmlOverlay, impl Fn(&HtmlOverlay, &str) -> String) {
        let dir = tempfile::tempdir().unwrap();
        let readme = dir.path().join("README.md");
        std::fs::write(&readme, "[guide](sub/guide.md)").unwrap();
        let readme = readme.to_string_lossy().into_owned();
        let grant = ngterm_core::html::markdown_page::link_grant(&readme, "/nowhere");
        let flags = ngterm_core::html::HtmlPageFlags {
            navigation: true,
            ..ngterm_core::html::HtmlPageFlags::default()
        };
        let overlay = HtmlOverlay::linked(HtmlSource::Markdown { path: readme }, flags, grant);
        let address = |overlay: &HtmlOverlay, name: &str| {
            let root = std::path::Path::new(&overlay.markdown_links.as_ref().unwrap().root).join(name);
            ngterm_core::html::markdown_link_url(overlay.id, &root.to_string_lossy())
                .unwrap()
                .into()
        };
        (dir, overlay, address)
    }

    fn failed(page: &Page, uri: String, cx: &mut App) {
        page.event(
            &Event::LoadFailed {
                view: page.view_id().unwrap(),
                uri,
                error: LoadError {
                    kind: LoadErrorKind::Failed,
                    message: "not a markdown file in the page's folder".to_owned(),
                },
            },
            cx,
        );
    }

    fn shows(page: &Page, uri: &str, cx: &mut App) {
        let engine = EngineState {
            uri: Some(uri.to_owned()),
            title: None,
            can_go_back: true,
            can_go_forward: false,
        };
        let view = page.view_id().unwrap();
        page.event(&Event::Page { view, page: engine }, cx);
    }

    /// Upstream's `MarkdownPageRenderingTests` link-page cases on WPE: the page loads its file through the page scheme
    /// with the Markdown renderer, names a followed file only once it committed, keeps the file it shows when a link
    /// cannot be read, reloads what it shows with the engine's own reload, and reloads its original file by address.
    #[gpui_kit::test]
    fn a_link_page_loads_through_the_page_scheme_and_keeps_its_file_when_a_link_fails(cx: &mut TestAppContext) {
        let (_dir, mut source, address) = link_page();
        let readme = address(&source, "README.md");
        let guide = address(&source, "sub/guide.md");
        let (page, web, mut model) = model_page(&source);
        assert!(
            page.scripts(&source)
                .iter()
                .any(|script| script.source.starts_with(&ngterm_core::html::renderer::script()))
        );
        source.reload_revision += 1;
        cx.update(|cx| page.apply(&source, true, cx));
        assert!(web.recorder.take().contains(&Call::Load(Load::Uri(readme.clone()))));

        cx.update(|cx| failed(&page, readme.clone(), cx));
        model.drain();
        assert_eq!(
            model.overlay().load_state,
            HtmlLoadState::Failed,
            "a first load with nothing shown fails"
        );

        cx.update(|cx| {
            progress(&page, ngterm_wpe_client::LoadEvent::Started, cx);
            shows(&page, &readme, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Finished, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Started, cx);
            shows(&page, &guide, cx);
        });
        model.drain();
        let original = source.source.text();
        assert_eq!(
            model.overlay().current.as_ref().map(|shown| shown.page.clone()),
            Some(original.clone())
        );
        cx.update(|cx| failed(&page, guide.clone(), cx));
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Loaded);
        assert_eq!(model.overlay().load_error, None);
        assert_eq!(
            model.overlay().current.as_ref().map(|shown| shown.page.clone()),
            Some(original)
        );

        cx.update(|cx| {
            progress(&page, ngterm_wpe_client::LoadEvent::Started, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx);
        });
        model.drain();
        let shown = model.overlay().current.clone().unwrap();
        assert!(shown.page.ends_with("guide.md") && shown.can_go_back, "{shown:?}");
        assert_eq!(model.overlay().identity(), "guide.md");

        source.reload_revision += 1;
        source.reload_target = HtmlReloadTarget::Current;
        cx.update(|cx| page.apply(&source, true, cx));
        assert_eq!(web.recorder.take(), [Call::Reload]);
    }

    /// Upstream's `testAReplicaLinkPageFollowsALinkWithHistoryReloadAndThemeRefresh` and
    /// `testAReplicaLinkPageKeepsItsDocumentWhenTheOriginCannotServeALink` on WPE: a Markdown page shown for another
    /// machine with a link grant loads the grant's file through the replica scheme, reports the files it shows by
    /// that machine's paths, keeps its file when a link cannot be read there, and reloads what it shows with the
    /// engine's own reload.
    #[gpui_kit::test]
    fn a_replica_link_page_loads_the_origins_files_through_the_replica_scheme(cx: &mut TestAppContext) {
        let grant = ngterm_core::html::markdown_page::MarkdownLinkGrant {
            path: "/nowhere/docs/README.md".to_owned(),
            root: "/nowhere/docs".to_owned(),
        };
        let flags = ngterm_core::html::HtmlPageFlags {
            navigation: true,
            ..ngterm_core::html::HtmlPageFlags::default()
        };
        let replica = HtmlSource::Replica {
            path: grant.path.clone(),
            content: ReplicaContent::Markdown,
        };
        let mut source = HtmlOverlay::linked(replica, flags, Some(grant.clone()));
        assert!(!source.text_loaded());
        let address = |path: &str| -> String { ngterm_core::html::replica_file_url(source.id, path).unwrap().into() };
        let (readme, guide) = (address(&grant.path), address("/nowhere/docs/sub/guide.md"));
        let (page, web, mut model) = model_page(&source);
        source.reload_revision += 1;
        cx.update(|cx| page.apply(&source, true, cx));
        assert!(web.recorder.take().contains(&Call::Load(Load::Uri(readme.clone()))));

        cx.update(|cx| {
            progress(&page, ngterm_wpe_client::LoadEvent::Started, cx);
            shows(&page, &readme, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Finished, cx);
        });
        model.drain();
        assert_eq!(
            model.overlay().current.as_ref().map(|shown| shown.page.clone()),
            Some(grant.path.clone())
        );
        cx.update(|cx| {
            progress(&page, ngterm_wpe_client::LoadEvent::Started, cx);
            shows(&page, &guide, cx);
            failed(&page, guide.clone(), cx);
        });
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Loaded);
        assert_eq!(model.overlay().load_error, None);
        assert_eq!(
            model.overlay().current.as_ref().map(|shown| shown.page.clone()),
            Some(grant.path.clone())
        );

        cx.update(|cx| {
            progress(&page, ngterm_wpe_client::LoadEvent::Started, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx);
        });
        model.drain();
        let shown = model.overlay().current.clone().unwrap();
        assert_eq!(shown.page, "/nowhere/docs/sub/guide.md");
        assert_eq!(model.overlay().identity(), "guide.md");

        source.reload_revision += 1;
        source.reload_target = HtmlReloadTarget::Current;
        cx.update(|cx| page.apply(&source, true, cx));
        assert_eq!(web.recorder.take(), [Call::Reload]);
    }

    #[gpui_kit::test]
    fn failures_publish_the_engine_reason_and_a_new_load_clears_it(cx: &mut TestAppContext) {
        let (page, _, mut model) = model_page(&url_overlay());
        let view = page.view_id().unwrap();
        cx.update(|cx| {
            page.event(
                &Event::LoadFailed {
                    view,
                    uri: "https://example.invalid/start".to_owned(),
                    error: LoadError {
                        kind: LoadErrorKind::Failed,
                        message: "TLS certificate rejected".to_owned(),
                    },
                },
                cx,
            );
        });
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Failed);
        assert_eq!(model.overlay().load_error.as_deref(), Some("TLS certificate rejected"));
        cx.update(|cx| page.apply(model.overlay(), false, cx));
        cx.update(|cx| progress(&page, ngterm_wpe_client::LoadEvent::Started, cx));
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Loading);
        assert_eq!(model.overlay().load_error, None);
        cx.update(|cx| {
            page.event(
                &Event::WebProcessTerminated {
                    view,
                    reason: Termination::Crashed,
                },
                cx,
            );
        });
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Failed);
        assert!(model.overlay().load_error.is_some());
    }

    #[gpui_kit::test]
    fn reload_current_uses_history_after_commit_and_original_reloads_the_source(cx: &mut TestAppContext) {
        let mut source = url_overlay();
        let (page, web) = realized(&source);
        source.reload_revision += 1;
        source.reload_target = HtmlReloadTarget::Current;
        cx.update(|cx| page.apply(&source, true, cx));
        assert!(
            web.recorder
                .take()
                .contains(&Call::Load(Load::Uri("https://example.invalid/start".to_owned())))
        );
        cx.update(|cx| progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx));
        source.reload_revision += 1;
        cx.update(|cx| page.apply(&source, true, cx));
        assert_eq!(web.recorder.take(), [Call::Reload]);
        source.reload_target = HtmlReloadTarget::Original;
        source.reload_revision += 1;
        cx.update(|cx| page.apply(&source, false, cx));
        assert_eq!(
            web.recorder.take(),
            [
                Call::Visible(false),
                Call::Load(Load::Uri("https://example.invalid/start".to_owned()))
            ]
        );
    }

    #[gpui_kit::test]
    fn reload_current_after_the_engine_ended_fails_again_and_asks_nothing_of_it(cx: &mut TestAppContext) {
        let source = url_overlay();
        let (page, web, mut model) = model_page(&source);
        cx.update(|cx| progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx));
        let ended = "the web engine ended";
        page.engine_failed(ended);
        model.drain();
        web.recorder.take();
        assert!(
            model
                .state
                .core
                .reload_html_overlay(page.id(), HtmlReloadTarget::Current)
        );
        let reloaded = model.overlay().clone();
        cx.update(|cx| page.apply(&reloaded, true, cx));
        model.drain();
        assert!(!web.recorder.take().contains(&Call::Reload));
        assert_eq!(
            (model.overlay().load_state, model.overlay().load_error.as_deref()),
            (HtmlLoadState::Failed, Some(ended))
        );
    }

    #[gpui_kit::test]
    fn reload_current_after_a_view_failure_fails_again_and_loads_nothing(cx: &mut TestAppContext) {
        let source = url_overlay();
        let (page, web, mut model) = model_page(&source);
        let message = "no such browser store";
        let view = page.view_id().unwrap();
        cx.update(|cx| {
            page.event(
                &Event::ViewFailed {
                    view,
                    message: message.to_owned(),
                },
                cx,
            );
        });
        model.drain();
        assert!(
            model
                .state
                .core
                .reload_html_overlay(page.id(), HtmlReloadTarget::Current)
        );
        let reloaded = model.overlay().clone();
        cx.update(|cx| page.apply(&reloaded, true, cx));
        model.drain();
        assert!(
            !web.recorder
                .take()
                .iter()
                .any(|call| matches!(call, Call::Load(_) | Call::Reload))
        );
        assert_eq!(
            (model.overlay().load_state, model.overlay().load_error.as_deref()),
            (HtmlLoadState::Failed, Some(message))
        );
    }

    #[gpui_kit::test]
    fn a_later_load_error_lets_the_engine_reason_come_back(cx: &mut TestAppContext) {
        let source = overlay(HtmlSource::File {
            path: "relative.html".to_owned(),
            grant_root: Some("/site".to_owned()),
        });
        let mut model = Model::new(&source);
        let page = Page::new(
            &source,
            None,
            PanelColors::resolve(&super::super::panel::TerminalColors::default(), None),
            Storage::Ephemeral,
            &model.poster(),
        );
        let reason = "connection refused";
        page.engine_unavailable(reason);
        model.drain();
        assert_eq!(model.overlay().load_error.as_deref(), Some(reason));
        let colors = super::super::panel::TerminalColors {
            background: Some("#fafafa".to_owned()),
            foreground: Some("#111111".to_owned()),
            palette: Vec::new(),
        };
        cx.update(|cx| page.apply_theme(&colors, cx));
        model.drain();
        assert_ne!(model.overlay().load_error.as_deref(), Some(reason));
        page.engine_unavailable(reason);
        model.drain();
        assert_eq!(
            (model.overlay().load_state, model.overlay().load_error.as_deref()),
            (HtmlLoadState::Failed, Some(reason))
        );
    }

    #[gpui_kit::test]
    fn a_file_without_a_grant_loads_from_its_text_address_and_a_granted_one_from_the_private_scheme(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a b.html");
        let mut source = overlay(HtmlSource::File {
            path: path.to_string_lossy().into_owned(),
            grant_root: None,
        });
        let (page, web) = realized(&source);
        source.reload_revision += 1;
        source.reload_target = HtmlReloadTarget::Current;
        cx.update(|cx| page.apply(&source, false, cx));
        assert_eq!(
            web.recorder.take(),
            [Call::Load(Load::Uri(policy::text_uri(page.id())))]
        );
        let source = overlay(HtmlSource::File {
            path: path.to_string_lossy().into_owned(),
            grant_root: Some(dir.path().to_string_lossy().into_owned()),
        });
        let web = replies();
        let page = new_page(&source, Storage::Ephemeral);
        let engine: Rc<dyn Web> = web.clone();
        page.realize(&engine, Some(SessionId::from_raw(1)), 1.0);
        assert!(page.grant_root().is_some());
        assert!(web.recorder.take().contains(&Call::Load(Load::Uri(
            policy::granted_uri(&path.to_string_lossy()).unwrap()
        ))));
        assert_eq!(page.page_path(), Some(path));
    }

    #[gpui_kit::test]
    fn a_relative_granted_file_fails_without_loading_anything(cx: &mut TestAppContext) {
        let (page, web, mut model) = model_page(&overlay(HtmlSource::File {
            path: "relative.html".to_owned(),
            grant_root: Some("/site".to_owned()),
        }));
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Failed);
        assert_eq!(
            model.overlay().load_error.as_deref(),
            Some("not an absolute path: relative.html")
        );
        assert!(web.recorder.take().is_empty());
        cx.update(|cx| page.close(cx));
    }

    #[gpui_kit::test]
    fn a_text_page_may_load_its_own_address_again_in_its_main_frame_alone(cx: &mut TestAppContext) {
        for source in [
            HtmlSource::File {
                path: "/site/page.html".to_owned(),
                grant_root: None,
            },
            HtmlSource::Document {
                path: "/site/page.html".to_owned(),
            },
        ] {
            let (page, web) = realized(&overlay(source));
            let own = policy::text_uri(page.id());
            let answers = |kind: PolicyKind, cx: &mut App| {
                let token = PolicyToken::from_raw(1);
                let view = page.view_id().unwrap();
                page.event(&Event::Policy(PolicyRequest { token, view, kind }), cx);
                web.policies.borrow_mut().pop().unwrap().1
            };
            for (place, allowed) in [
                ("", true),
                ("#part", true),
                ("?page=2#part", true),
                ("other.html", false),
            ] {
                for navigation in [
                    NavigationType::Reload,
                    NavigationType::LinkClicked,
                    NavigationType::Other,
                ] {
                    let kind = PolicyKind::Navigation {
                        uri: format!("{own}{place}"),
                        navigation,
                        new_window: false,
                    };
                    assert_eq!(cx.update(|cx| answers(kind, cx)), allowed, "{place} {navigation:?}");
                }
                for main_frame in [true, false] {
                    let kind = PolicyKind::Response {
                        uri: format!("{own}{place}"),
                        main_frame,
                        mime_supported: true,
                    };
                    assert_eq!(cx.update(|cx| answers(kind, cx)), allowed && main_frame, "{place}");
                }
            }
        }
    }

    #[gpui_kit::test]
    fn a_move_to_a_text_address_that_is_not_the_page_s_own_leaves_the_page_loaded(cx: &mut TestAppContext) {
        let file = |grant_root: Option<&str>| HtmlSource::File {
            path: "/site/page.html".to_owned(),
            grant_root: grant_root.map(str::to_owned),
        };
        let other = policy::text_uri(uuid::Uuid::new_v4());
        for (source, own) in [
            (overlay(file(None)), false),
            (overlay(file(Some("/site"))), false),
            (overlay(file(Some("/site"))), true),
            (url_overlay(), false),
            (url_overlay(), true),
        ] {
            let (page, web, mut model) = model_page(&source);
            cx.update(|cx| {
                progress(&page, ngterm_wpe_client::LoadEvent::Started, cx);
                progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx);
                progress(&page, ngterm_wpe_client::LoadEvent::Finished, cx);
            });
            let uri = if own {
                policy::text_uri(page.id())
            } else {
                other.clone()
            };
            for navigation in [
                NavigationType::Other,
                NavigationType::LinkClicked,
                NavigationType::FormSubmitted,
            ] {
                let token = PolicyToken::from_raw(1);
                let view = page.view_id().unwrap();
                let kind = PolicyKind::Navigation {
                    uri: uri.clone(),
                    navigation,
                    new_window: false,
                };
                cx.update(|cx| page.event(&Event::Policy(PolicyRequest { token, view, kind }), cx));
                let (_, allowed) = web.policies.borrow_mut().pop().unwrap();
                assert!(!allowed, "{navigation:?} {:?} own {own}", source.source);
            }
            model.drain();
            assert_eq!(model.overlay().load_state, HtmlLoadState::Loaded);
            cx.update(|cx| page.close(cx));
        }
    }

    #[gpui_kit::test]
    fn a_missing_store_fails_without_creating_a_view_and_never_uses_memory_instead(cx: &mut TestAppContext) {
        let source = url_overlay();
        let mut model = Model::new(&source);
        let web = replies();
        let page = Page::new(
            &source,
            None,
            PanelColors::resolve(&super::super::panel::TerminalColors::default(), None),
            Storage::Unavailable("store locked".to_owned()),
            &model.poster(),
        );
        let engine: Rc<dyn Web> = web.clone();
        page.realize(&engine, None, 1.0);
        model.drain();
        assert_eq!(page.view_id(), None);
        assert!(web.recorder.specs.borrow().is_empty());
        assert_eq!(model.overlay().load_error.as_deref(), Some("store locked"));
        cx.update(|cx| page.close(cx));
        page.realize(&engine, Some(SessionId::from_raw(1)), 1.0);
        assert!(web.recorder.specs.borrow().is_empty());
    }

    #[gpui_kit::test]
    fn history_navigation_and_file_handoffs_enforce_the_page_kind(cx: &mut TestAppContext) {
        let (page, web) = realized(&url_overlay());
        assert_eq!(
            page.navigate(HtmlNavigation::Back),
            Err("no page to go back to".to_owned())
        );
        assert_eq!(
            page.navigate(HtmlNavigation::Forward),
            Err("no page to go forward to".to_owned())
        );
        cx.update(|cx| {
            page.event(
                &Event::Page {
                    view: page.view_id().unwrap(),
                    page: EngineState {
                        can_go_back: true,
                        can_go_forward: true,
                        ..Default::default()
                    },
                },
                cx,
            );
        });
        assert_eq!(page.navigate(HtmlNavigation::Back), Ok(()));
        assert_eq!(page.navigate(HtmlNavigation::Forward), Ok(()));
        assert_eq!(web.recorder.take(), [Call::GoBack, Call::GoForward]);
        assert_eq!(
            page.navigate(HtmlNavigation::Finder),
            Err("show in Finder requires a file page".to_owned())
        );
        let (page, _) = realized(&overlay(HtmlSource::Markdown {
            path: "/a.md".to_owned(),
        }));
        assert_eq!(
            page.navigate(HtmlNavigation::Browser),
            Err("a markdown page opens only in its overlay".to_owned())
        );
        let (page, _) = realized(&overlay(HtmlSource::Replica {
            path: "/a.html".to_owned(),
            content: ngterm_core::html::ReplicaContent::Html,
        }));
        for nav in [HtmlNavigation::Browser, HtmlNavigation::Finder] {
            assert_eq!(
                page.navigate(nav),
                Err("the page's file is on another machine".to_owned())
            );
        }
    }

    #[gpui_kit::test]
    fn response_policy_rejects_downloads_and_other_origins_and_allows_its_own(cx: &mut TestAppContext) {
        let (page, web, mut model) = model_page(&url_overlay());
        let view = page.view_id().unwrap();
        let cases = [
            ("https://example.invalid/a", true, true, true),
            ("https://example.invalid/a", false, false, false),
            ("https://other.invalid/", true, true, false),
            ("not a URL", false, true, false),
        ];
        for (index, (uri, main_frame, mime_supported, allowed)) in cases.into_iter().enumerate() {
            let token = PolicyToken::from_raw(u64::try_from(index).unwrap());
            cx.update(|cx| {
                page.event(
                    &Event::Policy(PolicyRequest {
                        token,
                        view,
                        kind: PolicyKind::Response {
                            uri: uri.to_owned(),
                            main_frame,
                            mime_supported,
                        },
                    }),
                    cx,
                );
            });
            assert_eq!(web.policies.borrow().last(), Some(&(token, allowed)));
        }
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Failed);
        assert!(model.overlay().load_error.as_deref().unwrap().contains("other.invalid"));
        cx.update(|cx| page.close(cx));
        cx.update(|cx| assert!(!page.decide_response("https://example.invalid/a", true, true, cx)));
    }

    #[gpui_kit::test]
    fn navigation_policy_answers_once_and_never_allows_a_new_window(cx: &mut TestAppContext) {
        let mut source = url_overlay();
        source.flags.chromeless = true;
        let (page, web) = realized(&source);
        let cases = [
            ("https://example.invalid/a", NavigationType::Other, false, true),
            ("https://other.invalid/a", NavigationType::Other, false, false),
            ("https://example.invalid/a", NavigationType::LinkClicked, true, false),
        ];
        for (index, (uri, navigation, new_window, allowed)) in cases.into_iter().enumerate() {
            let token = PolicyToken::from_raw(u64::try_from(index).unwrap());
            cx.update(|cx| {
                page.event(
                    &Event::Policy(PolicyRequest {
                        token,
                        view: page.view_id().unwrap(),
                        kind: PolicyKind::Navigation {
                            uri: uri.to_owned(),
                            navigation,
                            new_window,
                        },
                    }),
                    cx,
                );
            });
            assert_eq!(web.policies.borrow().last(), Some(&(token, allowed)));
        }
    }

    #[gpui_kit::test]
    fn bridge_rejects_nonobjects_closed_pages_and_a_replica_without_its_link(cx: &mut TestAppContext) {
        let (page, web) = realized(&overlay(HtmlSource::Replica {
            path: "/a.html".to_owned(),
            content: ngterm_core::html::ReplicaContent::Html,
        }));
        let mut message = ScriptMessage {
            token: ReplyToken::from_raw(1),
            view: page.view_id().unwrap(),
            handler: HANDLER_NAME.to_owned(),
            body: None,
        };
        page.bridge_message(&message);
        assert_eq!(
            web.replies.borrow().last().unwrap().1,
            Err("invalid request".to_owned())
        );
        message.body = Some("{\"action\":\"session.list\"}".to_owned());
        page.bridge_message(&message);
        assert_eq!(web.replies.borrow().last().unwrap().1, Err("page closed".to_owned()));
        cx.update(|cx| page.close(cx));
        page.bridge_message(&message);
        assert_eq!(web.replies.borrow().len(), 3);
        assert_eq!(web.replies.borrow().last().unwrap().1, Err("page closed".to_owned()));
    }

    #[gpui_kit::test]
    fn a_page_of_an_agterm_origin_gets_agterms_names_in_the_same_worlds(_: &mut TestAppContext) {
        let mut page = overlay(HtmlSource::Replica {
            path: "/a.html".to_owned(),
            content: ngterm_core::html::ReplicaContent::Html,
        });
        page.flags.javascript = true;
        page.flags.accept_files = true;
        let worlds = |page: &HtmlOverlay, name: &str| {
            let (_, web) = realized(page);
            let spec = web.recorder.specs.borrow().last().unwrap().clone();
            assert!(
                spec.message_handlers
                    .iter()
                    .all(|handler| handler.world.as_deref() == Some(WORLD)),
                "no page script reaches a handler"
            );
            [
                format!("(window, '{name}', "),
                format!("data-{name}"),
                format!("{name}:files"),
            ]
            .map(|part| {
                spec.scripts
                    .iter()
                    .find(|script| script.source.contains(&part))
                    .map(|script| script.world.clone())
            })
        };
        let named = [None, Some(WORLD.to_owned()), Some(WORLD.to_owned())].map(Some);
        assert_eq!(worlds(&page, "ngterm"), named);
        assert_eq!(worlds(&page, "agterm"), [None, None, None]);
        page.app = ngterm_proto::RemotePeer::Agterm;
        assert_eq!(worlds(&page, "agterm"), named);
        assert_eq!(worlds(&page, "ngterm"), [None, None, None]);
    }

    #[gpui_kit::test]
    fn themes_reinstall_scripts_and_reload_only_themed_documents(cx: &mut TestAppContext) {
        let colors = super::super::panel::TerminalColors {
            background: Some("#fafafa".to_owned()),
            foreground: Some("#111111".to_owned()),
            palette: Vec::new(),
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("page.html");
        std::fs::write(&path, "<p>page</p>").unwrap();
        for source in [
            url_overlay().source,
            HtmlSource::File {
                path: path.to_string_lossy().into_owned(),
                grant_root: None,
            },
        ] {
            let themed = matches!(source, HtmlSource::File { .. });
            let (page, web) = realized(&overlay(source));
            cx.update(|cx| page.apply_theme(&colors, cx));
            assert_eq!(page.colors().background, "#fafafa");
            assert_eq!(web.scripts.borrow().len(), 1);
            assert_eq!(!web.recorder.take().is_empty(), themed);
            cx.update(|cx| page.apply_theme(&colors, cx));
            assert_eq!(web.scripts.borrow().len(), 1);
            assert!(web.recorder.take().is_empty());
            cx.update(|cx| page.close(cx));
            cx.update(|cx| page.apply_theme(&colors, cx));
            assert_eq!(web.scripts.borrow().len(), 1);
        }
    }

    #[gpui_kit::test]
    fn a_new_theme_keeps_the_names_of_the_first(cx: &mut TestAppContext) {
        let colors = super::super::panel::TerminalColors {
            background: Some("#fafafa".to_owned()),
            foreground: Some("#111111".to_owned()),
            palette: Vec::new(),
        };
        let replica = |content| {
            let mut page = overlay(HtmlSource::Replica {
                path: "/a".to_owned(),
                content,
            });
            page.app = ngterm_proto::RemotePeer::Agterm;
            page
        };
        for (source, name) in [
            (
                replica(ngterm_core::html::ReplicaContent::Html),
                "--agterm-background: ",
            ),
            (
                replica(ngterm_core::html::ReplicaContent::Markdown),
                "--ngterm-background: ",
            ),
        ] {
            let (page, web) = realized(&source);
            let first = web.recorder.specs.borrow().last().unwrap().scripts[0].source.clone();
            cx.update(|cx| page.apply_theme(&colors, cx));
            let next = web.scripts.borrow().last().unwrap()[0].source.clone();
            assert!(first.contains(name) && !first.contains("#fafafa"), "{first}");
            assert!(next.contains(&format!("{name}#fafafa")), "{next}");
        }
    }

    #[gpui_kit::test]
    fn a_close_requested_by_the_engine_closes_the_model_and_late_loads_do_nothing(cx: &mut TestAppContext) {
        let (page, web, mut model) = model_page(&url_overlay());
        let view = page.view_id().unwrap();
        cx.update(|cx| page.event(&Event::CloseRequested { view }, cx));
        model.drain();
        assert!(model.state.core.html_overlay_slot(page.id()).is_none());
        cx.update(|cx| page.close(cx));
        model.drain();
        web.recorder.take();
        cx.update(|cx| {
            page.apply(&page.overlay(), true, cx);
            page.event(
                &Event::Load {
                    view,
                    event: ngterm_wpe_client::LoadEvent::Committed,
                },
                cx,
            );
            page.event(
                &Event::Load {
                    view,
                    event: ngterm_wpe_client::LoadEvent::Finished,
                },
                cx,
            );
        });
        page.user_input(true);
        assert!(web.recorder.take().is_empty());
        assert_eq!(model.pending(), 0, "a released page reports nothing to the model");
    }

    #[gpui_kit::test]
    fn a_page_sessions_close_asks_again_only_at_a_new_window_close(cx: &mut TestAppContext) {
        let source = url_overlay();
        let (page, _web, mut model) = page_in(&source, Model::page_row(&source));
        model
            .state
            .core
            .update_settings(|s| s.confirm_close_session = Some(true));
        let view = page.view_id().unwrap();
        let asks = |model: &mut Model| {
            model.drain();
            let work = model.state.take_frontend_work();
            work.actions
                .iter()
                .filter(|(action, _)| {
                    matches!(
                        action,
                        ngterm_core::app_actions::FrontendAction::ConfirmCloseSession { .. }
                    )
                })
                .count()
        };
        cx.update(|cx| page.event(&Event::CloseRequested { view }, cx));
        assert_eq!(asks(&mut model), 1);
        cx.update(|cx| page.apply(&page.overlay(), true, cx));
        assert_eq!(
            asks(&mut model),
            0,
            "an apply after a cancelled alert does not ask again"
        );
        cx.update(|cx| page.event(&Event::CloseRequested { view }, cx));
        assert_eq!(asks(&mut model), 1, "a new window.close() asks again");
        assert!(
            model.state.core.html_overlay_slot(page.id()).is_some(),
            "nothing closes before the answer"
        );
    }

    #[gpui_kit::test]
    fn the_requests_of_a_document_end_with_it(cx: &mut TestAppContext) {
        use crate::html_overlay::answer;
        type End = fn(&Page, &mut App);
        let ends: [(End, &str); 4] = [
            (
                |page, cx| progress(page, ngterm_wpe_client::LoadEvent::Committed, cx),
                "document changed",
            ),
            (
                |page, cx| {
                    let view = page.view_id().unwrap();
                    let reason = Termination::Crashed;
                    page.event(&Event::WebProcessTerminated { view, reason }, cx);
                },
                "document changed",
            ),
            (|page, _| page.engine_failed("it ended"), "document changed"),
            (Page::close, "page closed"),
        ];
        for (end, reason) in ends {
            let (page, web) = realized(&url_overlay());
            let asked = registry::park(page.id(), ReplyToken::from_raw(7));
            let other = registry::park(Uuid::new_v4(), ReplyToken::from_raw(8));
            cx.update(|cx| end(&page, cx));
            assert_eq!(
                *web.replies.borrow(),
                [(ReplyToken::from_raw(7), Err(reason.to_owned()))]
            );
            let answered = |token| answer(token, &ngterm_proto::Response::success());
            assert_eq!((answered(asked), answered(other)), (false, true));
        }
    }

    #[test]
    fn bridge_requests_act_on_the_pages_current_slot_and_answer_rejections() {
        let (page, web, mut model) = model_page(&url_overlay());
        let mut message = ScriptMessage {
            token: ReplyToken::from_raw(31),
            view: page.view_id().unwrap(),
            handler: HANDLER_NAME.to_owned(),
            body: Some("{\"cmd\":\"session.overlay.reload\"}".to_owned()),
        };
        page.bridge_message(&message);
        model.drain();
        assert_eq!(model.overlay().reload_revision, 1);
        assert_eq!(model.overlay().reload_target, HtmlReloadTarget::Current);
        let answer = web.replies.borrow().last().unwrap().1.clone().unwrap();
        let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer["id"], ngterm_core::pane_env::uuid_string(model.session));
        message.token = ReplyToken::from_raw(32);
        message.body = Some("{\"cmd\":\"live.reset\"}".to_owned());
        page.bridge_message(&message);
        model.drain();
        assert_eq!(
            web.replies.borrow().last().unwrap().1,
            Err("live.reset cannot be sent from a page".to_owned())
        );
        message.token = ReplyToken::from_raw(33);
        message.body = Some("{\"cmd\":\"session.overlay.reload\"}".to_owned());
        page.bridge_message(&message);
        assert!(model.state.core.close_html_overlay(page.id()));
        model.drain();
        assert_eq!(web.replies.borrow().last().unwrap().1, Err("page closed".to_owned()));
    }

    #[test]
    fn a_page_that_got_its_mail_does_not_get_it_again() {
        let (page, web, mut model) = model_page(&url_overlay());
        model.state.attach(model.poster());
        let store = model.state.core.library_mut().store_mut(model.window).unwrap();
        let session = store.session_mut(model.session).unwrap();
        let identity = session.pane_identity;
        session
            .surface
            .replace(Box::new(ngterm_host::fakes::FakeSurface::new(identity.to_string())));
        let mailbox = format!("{}:{identity}", model.session).to_uppercase();
        let send = serde_json::json!({"cmd": "msg.send", "args": {"body": "mail", "recipients": [mailbox]}});
        let accepted = model.state.core.dispatch(&serde_json::from_value(send).unwrap());
        assert!(accepted.ok, "{accepted:?}");
        let read = serde_json::json!({"cmd": "msg.read", "args": {"identity": mailbox, "ack": true}}).to_string();
        let mut bodies = |token| {
            page.bridge_message(&ScriptMessage {
                token: ReplyToken::from_raw(token),
                view: page.view_id().unwrap(),
                handler: HANDLER_NAME.to_owned(),
                body: Some(read.clone()),
            });
            model.drain();
            let (answered, reply) = web.replies.borrow().last().unwrap().clone();
            assert_eq!(answered, ReplyToken::from_raw(token));
            let answer: serde_json::Value = serde_json::from_str(&reply.unwrap()).unwrap();
            let messages = answer["messages"].as_array().unwrap();
            messages
                .iter()
                .map(|message| message["body"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(bodies(51), ["mail"]);
        assert!(bodies(52).is_empty());
    }

    fn escape_report(page: &Page) -> ScriptMessage {
        ScriptMessage {
            token: ReplyToken::from_raw(41),
            view: page.view_id().unwrap(),
            handler: ngterm_core::html::text_bridge::HANDLER.to_owned(),
            body: Some(r#"{"escape":true}"#.to_owned()),
        }
    }

    /// Upstream's #1110 (`HtmlOverlayPage` `onCancel`): the Esc a viewer page left unhandled closes it, only while the
    /// page still holds the keyboard when the report arrives.
    #[test]
    fn an_escape_report_closes_a_viewer_page_that_holds_the_keyboard() {
        let (page, _, mut model) = model_page(&overlay(HtmlSource::Markdown {
            path: "/not-read.md".to_owned(),
        }));
        page.bridge_message(&escape_report(&page));
        model.drain();
        assert!(
            model.state.core.html_overlay_slot(page.id()).is_some(),
            "the keyboard moved on"
        );
        page.set_focused(true);
        page.bridge_message(&escape_report(&page));
        model.drain();
        assert!(model.state.core.html_overlay_slot(page.id()).is_none());
    }

    /// A web page owns Esc (#1110): a report on its renderer's handler closes nothing.
    #[test]
    fn an_escape_report_leaves_a_web_page() {
        let (page, _, mut model) = model_page(&url_overlay());
        page.set_focused(true);
        page.bridge_message(&escape_report(&page));
        model.drain();
        assert!(model.state.core.html_overlay_slot(page.id()).is_some());
    }

    #[test]
    fn show_in_files_emits_the_file_path_for_the_frontend() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a b.html");
        std::fs::write(&path, "<p>file</p>").unwrap();
        let (page, _, mut model) = model_page(&overlay(HtmlSource::File {
            path: path.to_string_lossy().into_owned(),
            grant_root: None,
        }));
        assert_eq!(page.navigate(HtmlNavigation::Finder), Ok(()));
        model.drain();
        assert_eq!(model.state.take_frontend_work().reveals, [path]);
    }

    #[test]
    fn clicking_a_pane_page_moves_the_models_split_focus() {
        let source = url_overlay();
        let (page, _, mut model) = model_page(&source);
        let session = model.session;
        {
            let store = model.state.core.library_mut().store_mut(model.window).unwrap();
            store.close_overlay(session);
            store.set_split_visibility(session, true, None);
            store
                .open_html_overlay(
                    session,
                    Some(ngterm_core::model::OverlayPane::Right),
                    source,
                    None,
                    None,
                )
                .unwrap();
            store.set_split_focus(session, false);
        }
        page.user_input(true);
        model.drain();
        assert!(
            model
                .state
                .core
                .library()
                .store(model.window)
                .unwrap()
                .session(session)
                .unwrap()
                .focuses_split()
        );
        // a click on a page whose slot closed moves no focus
        model.state.core.close_html_overlay(page.id());
        model
            .state
            .core
            .library_mut()
            .store_mut(model.window)
            .unwrap()
            .set_split_focus(session, false);
        page.user_input(true);
        model.drain();
        assert!(
            !model
                .state
                .core
                .library()
                .store(model.window)
                .unwrap()
                .session(session)
                .unwrap()
                .focuses_split()
        );
    }

    #[gpui_kit::test]
    fn a_document_read_failure_is_reported_and_a_released_page_ignores_it(cx: &mut TestAppContext) {
        let source = overlay(HtmlSource::Image {
            path: "/not-read.png".to_owned(),
        });
        let (page, _, mut model) = model_page(&source);
        page.document_loaded(1, Err("image data is corrupt".to_owned()));
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Failed);
        assert_eq!(model.overlay().load_error.as_deref(), Some("image data is corrupt"));
        cx.update(|cx| page.close(cx));
        page.document_loaded(1, Err("late".to_owned()));
        model.drain();
        assert_eq!(model.overlay().load_error.as_deref(), Some("image data is corrupt"));
    }

    fn picture(byte: u8) -> Built {
        Built::Picture(super::super::documents::StagedFile {
            mime_type: "image/png".to_owned(),
            bytes: vec![byte],
        })
    }

    fn loaded_html(calls: &[Call]) -> String {
        match calls {
            [Call::Load(Load::Html { html, base_uri: None })] => html.clone(),
            other => panic!("not one document load: {other:?}"),
        }
    }

    /// Upstream's `testAnImagePageLoadsItsPictureThroughThePageScheme` at the page: the document names the picture at
    /// its load's page-scheme address, never as base64, and that address serves the bytes once, to this page alone.
    #[gpui_kit::test]
    fn an_image_pages_picture_is_served_once_through_the_page_scheme(_cx: &mut TestAppContext) {
        let source = overlay(HtmlSource::Image {
            path: "/not-read.png".to_owned(),
        });
        let (page, web, _model) = model_page(&source);
        assert!(page.serves_staged());
        let generation = page.document_generation.next();
        page.document_loaded(generation, Ok(picture(9)));
        let html = loaded_html(&web.recorder.take());
        let src = format!("{REPLICA_SCHEME}://{}/image/{generation}", page.id());
        assert!(html.contains(&format!("src=\"{src}\"")), "{html}");
        assert!(!html.contains("base64"), "{html}");

        let other = format!("{REPLICA_SCHEME}://{}/image/{generation}", Uuid::from_u128(1));
        let refused = SchemeResponse::Error {
            kind: SchemeError::NotFound,
            message: policy::NOT_THIS_PAGE.to_owned(),
        };
        assert_eq!(page.serve_staged(&other), refused);
        assert_eq!(
            page.serve_staged(&src),
            SchemeResponse::Bytes {
                data: vec![9],
                mime: "image/png".to_owned()
            }
        );
        assert_eq!(page.serve_staged(&src), refused, "an address serves its load once");

        let replica = overlay(HtmlSource::Replica {
            path: "/o/a.png".to_owned(),
            content: ReplicaContent::Image { width: 1, height: 1 },
        });
        assert!(model_page(&replica).0.serves_staged());
        assert!(!model_page(&url_overlay()).0.serves_staged());
    }

    /// The page is the file itself: its address under the page scheme loads, and serves the bytes once.
    #[gpui_kit::test]
    fn a_pdf_page_loads_its_file_once_through_the_page_scheme(cx: &mut TestAppContext) {
        let source = overlay(HtmlSource::Pdf {
            path: "/not-read.pdf".to_owned(),
        });
        let (page, web, mut model) = model_page(&source);
        assert!(page.serves_staged());
        let generation = page.document_generation.next();
        let file = super::super::documents::StagedFile {
            mime_type: pdf_page::MIME.to_owned(),
            bytes: b"%PDF-1.7".to_vec(),
        };
        page.document_loaded(generation, Ok(Built::Pdf(file)));
        let address = format!("{REPLICA_SCHEME}://{}/pdf/{generation}", page.id());
        assert!(
            matches!(web.recorder.take().as_slice(), [Call::Load(Load::Uri(uri))] if *uri == address),
            "the file loads as the page"
        );
        assert_eq!(
            page.serve_staged(&address),
            SchemeResponse::Bytes {
                data: b"%PDF-1.7".to_vec(),
                mime: "application/pdf".to_owned()
            }
        );
        assert!(
            matches!(page.serve_staged(&address), SchemeResponse::Error { .. }),
            "once"
        );
        page.document_loaded(generation, Err("not a pdf file: /not-read.pdf".to_owned()));
        model.drain();
        assert_eq!(
            model.overlay().load_error.as_deref(),
            Some("not a pdf file: /not-read.pdf")
        );
        cx.update(|cx| page.close(cx));
    }

    /// A file with a PDF signature the viewer cannot read fails its page, whose load the engine still finishes; no other
    /// viewer page takes that report.
    #[gpui_kit::test]
    fn a_pdf_page_fails_when_its_viewer_cannot_read_the_file(cx: &mut TestAppContext) {
        let path = "/broken.pdf".to_owned();
        let replica = HtmlSource::Replica {
            path: path.clone(),
            content: ReplicaContent::Pdf,
        };
        let image = HtmlSource::Image { path: path.clone() };
        let failure = Some("unreadable pdf file: /broken.pdf");
        for (source, error) in [(HtmlSource::Pdf { path }, failure), (replica, failure), (image, None)] {
            let (page, _, mut model) = model_page(&overlay(source.clone()));
            cx.update(|cx| {
                start_pdf(&page, cx);
                progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx);
                page.bridge_message(&unreadable_report(&page));
                progress(&page, ngterm_wpe_client::LoadEvent::Finished, cx);
            });
            model.drain();
            let shown = model.overlay();
            assert_eq!(shown.load_error.as_deref(), error, "{source:?}");
            assert_eq!(shown.load_state == HtmlLoadState::Failed, error.is_some(), "{source:?}");
        }
    }

    /// The page's file as a new load the engine started.
    fn start_pdf(page: &Page, cx: &mut App) {
        let generation = page.document_generation.next();
        let file = super::super::documents::StagedFile {
            mime_type: pdf_page::MIME.to_owned(),
            bytes: b"%PDF-1.7".to_vec(),
        };
        page.document_loaded(generation, Ok(Built::Pdf(file)));
        let shown = EngineState {
            uri: Some(format!("{REPLICA_SCHEME}://{}/pdf/{generation}", page.id())),
            ..Default::default()
        };
        let view = page.view_id().unwrap();
        page.event(&Event::Page { view, page: shown }, cx);
        progress(page, ngterm_wpe_client::LoadEvent::Started, cx);
    }

    fn unreadable_report(page: &Page) -> ScriptMessage {
        ScriptMessage {
            body: Some(r#"{"unreadable":true}"#.to_owned()),
            ..escape_report(page)
        }
    }

    /// The document on screen can still scan its file when a reload starts: its late report fails no newer load, and
    /// does not replace the reason of a reload that failed.
    #[gpui_kit::test]
    fn a_late_unreadable_report_leaves_the_newer_load_of_a_pdf_page_alone(cx: &mut TestAppContext) {
        let (page, _, mut model) = model_page(&overlay(HtmlSource::Pdf {
            path: "/not-read.pdf".to_owned(),
        }));
        cx.update(|cx| {
            start_pdf(&page, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Finished, cx);
            start_pdf(&page, cx);
            page.bridge_message(&unreadable_report(&page));
        });
        let address = page.state.borrow().engine.uri.clone().unwrap();
        assert!(matches!(page.serve_staged(&address), SchemeResponse::Bytes { .. }));
        cx.update(|cx| {
            progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Finished, cx);
        });
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Loaded);

        let failed = page.document_generation.next();
        page.document_loaded(failed, Err("not a pdf file: /not-read.pdf".to_owned()));
        page.bridge_message(&unreadable_report(&page));
        model.drain();
        assert_eq!(
            model.overlay().load_error.as_deref(),
            Some("not a pdf file: /not-read.pdf")
        );
    }

    /// The viewer is a page of scripts, so the engine runs them though the page's own stay off; ngterm's go into its
    /// frame, and only a change between dark and light starts it again.
    #[gpui_kit::test]
    fn a_pdf_page_sets_the_viewer_up_in_its_frame_and_follows_dark_and_light(cx: &mut TestAppContext) {
        let source = overlay(HtmlSource::Pdf {
            path: "/not-read.pdf".to_owned(),
        });
        let (page, web) = realized(&source);
        {
            let specs = web.recorder.specs.borrow();
            let [viewer, escape] = specs[0].scripts.as_slice() else {
                panic!("two scripts: {:?}", specs[0].scripts);
            };
            assert!(viewer.all_frames && escape.all_frames);
            assert_eq!((viewer.world.as_deref(), viewer.time), (None, InjectionTime::Start));
            assert!(viewer.source.contains("'viewerCssTheme', 2"), "{}", viewer.source);
            assert_eq!(escape.world.as_deref(), Some(crate::html_overlay::documents::WORLD));
            assert!(specs[0].settings.contains(Settings::JAVASCRIPT_MARKUP));
            assert!(specs[0].block_network);
            assert_eq!(specs[0].background, None);
        }
        assert!(!page.overlay().flags.javascript);
        let terminal = |background: &str| super::super::panel::TerminalColors {
            background: Some(background.to_owned()),
            foreground: Some("#808080".to_owned()),
            palette: Vec::new(),
        };
        let generation = page.document_generation.next();
        cx.update(|cx| page.apply_theme(&terminal("#101010"), cx));
        assert!(page.document_generation.current(generation), "dark stays dark");
        cx.update(|cx| page.apply_theme(&terminal("#fafafa"), cx));
        assert!(!page.document_generation.current(generation), "the file is read again");
        assert!(
            web.scripts.borrow().last().unwrap()[0]
                .source
                .contains("'viewerCssTheme', 1")
        );
        cx.update(|cx| page.close(cx));
    }

    /// A load for a new theme leaves the earlier load behind it in the engine's history, with no file at its address.
    #[gpui_kit::test]
    fn a_pdf_page_never_goes_back_to_a_file_it_served(cx: &mut TestAppContext) {
        let source = overlay(HtmlSource::Pdf {
            path: "/not-read.pdf".to_owned(),
        });
        let (page, web, mut model) = model_page(&source);
        web.recorder.take();
        let shown = EngineState {
            uri: Some(format!("{REPLICA_SCHEME}://{}/pdf/2", page.id())),
            can_go_back: true,
            can_go_forward: true,
            ..Default::default()
        };
        let view = page.view_id().unwrap();
        cx.update(|cx| page.event(&Event::Page { view, page: shown }, cx));
        model.drain();
        let current = model.overlay().current.clone().unwrap();
        assert!(!current.can_go_back && !current.can_go_forward, "{current:?}");
        for step in [HtmlNavigation::Back, HtmlNavigation::Forward] {
            assert_eq!(page.navigate(step), Err(errors::no_history(step)));
        }
        assert!(web.recorder.take().is_empty());
        cx.update(|cx| page.close(cx));
    }

    /// Upstream's `testAFailedReloadStaysFailedWhenTheEarlierLoadReportsLate`: a reload whose read failed stays failed
    /// when the earlier document's load starts and finishes late, and its picture is no longer served.
    #[gpui_kit::test]
    fn a_failed_reload_stays_failed_when_the_earlier_load_reports_late(cx: &mut TestAppContext) {
        let source = overlay(HtmlSource::Image {
            path: "/not-read.png".to_owned(),
        });
        let (page, web, mut model) = model_page(&source);
        let earlier = page.document_generation.next();
        page.document_loaded(earlier, Ok(picture(1)));
        web.recorder.take();
        page.load_original();
        page.document_loaded(
            earlier.wrapping_add(1),
            Err("not a png, jpg, gif or webp image: /a".to_owned()),
        );
        cx.update(|cx| {
            progress(&page, ngterm_wpe_client::LoadEvent::Started, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Committed, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Finished, cx);
        });
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Failed);
        assert_eq!(
            model.overlay().load_error.as_deref(),
            Some("not a png, jpg, gif or webp image: /a")
        );
        let src = format!("{REPLICA_SCHEME}://{}/image/{earlier}", page.id());
        assert!(matches!(page.serve_staged(&src), SchemeResponse::Error { .. }));

        // the earlier load ended, so the next one reports again
        let next = page.document_generation.next();
        page.document_loaded(next, Ok(picture(2)));
        cx.update(|cx| {
            progress(&page, ngterm_wpe_client::LoadEvent::Started, cx);
            progress(&page, ngterm_wpe_client::LoadEvent::Finished, cx);
        });
        model.drain();
        assert_eq!(model.overlay().load_state, HtmlLoadState::Loaded);
    }
}

#[cfg(test)]
mod document_tests {
    use super::Built;
    use super::{Life, Page, Storage, THEME_WORLD};
    use crate::html_overlay::{
        engine::Web,
        panel::{PanelColors, TerminalColors},
        testing::{Call, Recorder},
    };
    use ngterm_core::html::{HtmlOverlay, HtmlPageFlags, HtmlSource};
    use ngterm_wpe_client::{Load, Rgba, SessionId, Settings};
    use std::rc::Rc;

    /// The renderer's handler, in its world alone.
    fn renderer_handler() -> ngterm_wpe_client::MessageHandler {
        ngterm_wpe_client::MessageHandler {
            name: "ngtermTextPage".to_owned(),
            world: Some(crate::html_overlay::documents::WORLD.to_owned()),
        }
    }

    fn page(source: HtmlSource) -> Rc<Page> {
        Page::new(
            &HtmlOverlay::new(source, HtmlPageFlags::default()),
            None,
            PanelColors::resolve(&TerminalColors::default(), None),
            Storage::Ephemeral,
            &crate::state::detached_poster(),
        )
    }

    #[test]
    fn markdown_renderer_is_isolated_without_authored_scripts_bridge_or_file_access() {
        let page = page(HtmlSource::Markdown {
            path: "/not-read.md".to_owned(),
        });
        let recorder = Rc::new(Recorder::default());
        let web: Rc<dyn Web> = recorder.clone();
        page.realize(&web, Some(SessionId::from_raw(1)), 1.0);
        let specs = recorder.specs.borrow();
        let spec = &specs[0];
        assert!(!spec.settings.intersects(
            Settings::JAVASCRIPT_MARKUP
                | Settings::FILE_ACCESS_FROM_FILE_URLS
                | Settings::UNIVERSAL_ACCESS_FROM_FILE_URLS
        ));
        // the Esc report, heard in the renderer's world alone (#1110)
        assert_eq!(spec.message_handlers, [renderer_handler()]);
        assert_eq!(spec.scripts.len(), 2);
        assert_eq!(
            spec.scripts[1].world.as_deref(),
            Some(crate::html_overlay::documents::WORLD)
        );
        assert_eq!(spec.scripts[1].time, ngterm_wpe_client::InjectionTime::End);
    }

    /// Upstream's `testTheRendererRunsIsolatedWithPageScriptOffNoBridgeAndNoBaseURL`: a text page runs highlight.js and
    /// `text.js` in the renderer's world, with no Markdown parser, page script, bridge or file access.
    #[test]
    fn text_renderer_is_isolated_without_authored_scripts_bridge_or_file_access() {
        let page = page(HtmlSource::Text {
            path: "/not-read.go".to_owned(),
            line: Some(3),
        });
        let recorder = Rc::new(Recorder::default());
        let web: Rc<dyn Web> = recorder.clone();
        page.realize(&web, Some(SessionId::from_raw(1)), 1.0);
        let specs = recorder.specs.borrow();
        let spec = &specs[0];
        assert!(!spec.settings.intersects(
            Settings::JAVASCRIPT_MARKUP
                | Settings::FILE_ACCESS_FROM_FILE_URLS
                | Settings::UNIVERSAL_ACCESS_FROM_FILE_URLS
        ));
        // the renderer's own reports, heard in its world alone (upstream's `TextPageBridge.handlerName`)
        assert_eq!(spec.message_handlers, [renderer_handler()]);
        assert_eq!(spec.scripts.len(), 2);
        let renderer = &spec.scripts[1];
        assert_eq!(renderer.world.as_deref(), Some(crate::html_overlay::documents::WORLD));
        assert_eq!(renderer.time, ngterm_wpe_client::InjectionTime::End);
        assert_eq!(
            Some(renderer.source.clone()),
            crate::html_overlay::documents::renderer(&page.overlay().source)
        );
        assert!(renderer.source.starts_with(&ngterm_core::html::renderer::text_script()));
        assert!(!renderer.source.contains("markdownit"));
    }

    /// A text page is built by the app: the browser would get the raw file, and the file manager reveals file pages
    /// only (upstream's `testATextPageStaysInItsOverlay`).
    #[test]
    fn a_text_page_stays_in_its_overlay() {
        let page = page(HtmlSource::Text {
            path: "/not-read.go".to_owned(),
            line: None,
        });
        assert_eq!(
            page.navigate(ngterm_core::html::HtmlNavigation::Browser),
            Err(ngterm_core::html::errors::TEXT_IN_OVERLAY.to_owned())
        );
        assert_eq!(
            page.navigate(ngterm_core::html::HtmlNavigation::Finder),
            Err(ngterm_core::html::errors::FINDER_REQUIRES_FILE.to_owned())
        );
    }

    /// A clicked HTML file (upstream's `testAClickedDocumentRunsNoTaggedControlAndNoScript`'s spec half and
    /// `testAClickedDocumentStaysInItsOverlay`): its scripts off, no bridge, no renderer, only the theme, behind the
    /// engine's network filter, and it stays in its overlay.
    #[test]
    fn a_clicked_document_runs_no_script_or_bridge_and_loads_behind_the_network_filter() {
        let page = page(HtmlSource::Document {
            path: "/not-read.html".to_owned(),
        });
        let recorder = Rc::new(Recorder::default());
        let web: Rc<dyn Web> = recorder.clone();
        page.realize(&web, Some(SessionId::from_raw(1)), 1.0);
        {
            let specs = recorder.specs.borrow();
            let spec = &specs[0];
            assert!(spec.block_network);
            assert!(!spec.settings.intersects(
                Settings::JAVASCRIPT_MARKUP
                    | Settings::FILE_ACCESS_FROM_FILE_URLS
                    | Settings::UNIVERSAL_ACCESS_FROM_FILE_URLS
            ));
            assert!(spec.message_handlers.is_empty());
            assert_eq!(spec.scripts.len(), 1, "the theme alone");
            assert_eq!(spec.scripts[0].world.as_deref(), Some(THEME_WORLD));
            assert_eq!(spec.background, Some(Rgba::TRANSPARENT), "themed like a file page");
        }
        assert_eq!(
            page.navigate(ngterm_core::html::HtmlNavigation::Browser),
            Err(ngterm_core::html::errors::DOCUMENT_IN_OVERLAY.to_owned())
        );
        assert_eq!(
            page.navigate(ngterm_core::html::HtmlNavigation::Finder),
            Err(ngterm_core::html::errors::FINDER_REQUIRES_FILE.to_owned())
        );
    }

    /// Every other page loads with no filter to wait for.
    #[test]
    fn only_a_clicked_document_blocks_the_network() {
        for source in [
            HtmlSource::Markdown {
                path: "/not-read.md".to_owned(),
            },
            HtmlSource::File {
                path: "/not-read.html".to_owned(),
                grant_root: None,
            },
        ] {
            let page = page(source);
            let recorder = Rc::new(Recorder::default());
            let web: Rc<dyn Web> = recorder.clone();
            page.realize(&web, Some(SessionId::from_raw(1)), 1.0);
            assert!(!recorder.specs.borrow()[0].block_network);
        }
    }

    /// A log page over `path` following its file, realized on a fresh recorder.
    fn log_page(path: &std::path::Path) -> (HtmlOverlay, Rc<Page>, Rc<Recorder>) {
        let log = ngterm_core::html::text_page::TextLog { tail: 50, follow: true };
        let overlay = HtmlOverlay::new(
            HtmlSource::Text {
                path: path.to_string_lossy().into_owned(),
                line: None,
            },
            HtmlPageFlags::default(),
        )
        .with_text_log(Some(log));
        let page = Page::new(
            &overlay,
            None,
            PanelColors::resolve(&TerminalColors::default(), None),
            Storage::Ephemeral,
            &crate::state::detached_poster(),
        );
        let recorder = Rc::new(Recorder::default());
        let web: Rc<dyn Web> = recorder.clone();
        page.realize(&web, Some(SessionId::from_raw(1)), 1.0);
        (overlay, page, recorder)
    }

    /// A report `page`'s renderer posts.
    fn renderer_message(page: &Page, body: &str) -> ngterm_wpe_client::Event {
        ngterm_wpe_client::Event::ScriptMessage(ngterm_wpe_client::ScriptMessage {
            token: ngterm_wpe_client::ReplyToken::from_raw(1),
            view: page.view_id().unwrap(),
            handler: "ngtermTextPage".to_owned(),
            body: Some(body.to_owned()),
        })
    }

    /// The ready report the renderer of `built`, a log page's document, posts: `text.js`'s wrapper names its build.
    fn ready(built: &str) -> String {
        let (_, rest) = built
            .split_once(" data-load=\"")
            .expect("a log document names its build");
        format!(r#"{{"ready":true,"load":{}}}"#, rest.split_once('"').unwrap().0)
    }

    /// The document `calls` loaded last.
    fn loaded(calls: Vec<Call>) -> Option<String> {
        calls.into_iter().rev().find_map(|call| match call {
            Call::Load(Load::Html { html, .. }) => Some(html),
            _ => None,
        })
    }

    /// The scripts evaluated among `calls`, with their worlds.
    fn evaluated(calls: Vec<Call>) -> Vec<(String, Option<String>)> {
        calls
            .into_iter()
            .filter_map(|call| match call {
                Call::Evaluate { script, world } => Some((script, world)),
                _ => None,
            })
            .collect()
    }

    /// `overlay` as the model has it with the page following or not.
    fn following(overlay: &HtmlOverlay, following: bool) -> HtmlOverlay {
        let mut overlay = overlay.clone();
        overlay.log_state = Some(ngterm_core::html::text_page::TextLogState {
            following,
            report: ngterm_core::html::text_page::TextLogReport::default(),
        });
        overlay
    }

    /// A log page's document is its follower's (no gutter, its state in place of a line); the renderer's ready report
    /// hands it the latest text in its world (the search and the wrap ride the document), and a scroll that pauses it goes to the follower before the model. The
    /// model's pause reaches the renderer's bar.
    #[gpui_kit::test]
    fn a_log_page_builds_from_its_follower_and_hears_its_renderer(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.log");
        std::fs::write(&path, "first\nsecond\n").unwrap();
        let (overlay, page, recorder) = log_page(&path);
        let built = loaded(recorder.take()).expect("the follower's document");
        assert!(
            built.contains("data-log data-following=\"true\"") && built.contains(">first\nsecond\n</div>"),
            "{built}"
        );
        let world = Some(crate::html_overlay::documents::WORLD.to_owned());
        let (paused, resumed) = (following(&overlay, false), following(&overlay, true));
        cx.update(|cx| {
            page.event(&renderer_message(&page, r#"{"ready":true}"#), cx);
            assert!(
                evaluated(recorder.take()).is_empty(),
                "`text.js`'s own report names no build"
            );
            page.event(&renderer_message(&page, &ready(&built)), cx);
            let calls = evaluated(recorder.take());
            assert_eq!(calls.len(), 2, "the document carries the model's search: {calls:?}");
            assert!(
                calls[0].0.starts_with("ngtermTextUpdate(\"first\\nsecond\\n\""),
                "{calls:?}"
            );
            assert_eq!(calls[1], ("ngtermTextSetFollowing(true)".to_owned(), world.clone()));
            page.event(&renderer_message(&page, r#"{"following":false,"top":12}"#), cx);
            assert!(evaluated(recorder.take()).is_empty(), "the page made the change");
            // an apply ahead of the posted pause carries the model's older value, which keeps the pause
            page.apply(&resumed, true, cx);
            assert!(evaluated(recorder.take()).is_empty());
            page.apply(&paused, true, cx);
            assert!(
                evaluated(recorder.take()).is_empty(),
                "the pause is back from the model"
            );
            page.apply(&resumed, true, cx);
            let resume = ("ngtermTextSetFollowing(true)".to_owned(), world.clone());
            assert_eq!(evaluated(recorder.take()), [resume]);
            page.apply(&paused, true, cx);
            let pause = ("ngtermTextSetFollowing(false)".to_owned(), world);
            assert_eq!(evaluated(recorder.take()), [pause]);
            page.close(cx);
        });
    }

    /// Upstream's `testTheWrapKeyWrapsLongLines…` and `testAControlWrapAfterAClickTheBridgeHasNotAppliedReachesThePage`,
    /// the app's half: the page's own toggle reaches the model with nothing pushed back, and a control unwrap after it
    /// reaches the renderer in its world.
    #[gpui_kit::test]
    fn a_pages_own_wrap_reaches_the_model_and_a_later_control_wrap_reaches_the_page(cx: &mut gpui_kit::TestAppContext) {
        let (page, recorder, mut model, built) = text_page();
        let source = model.overlay().clone();
        assert!(!built.contains("data-wrap"), "{built}");
        let world = Some(crate::html_overlay::documents::WORLD.to_owned());
        cx.update(|cx| {
            page.event(&renderer_message(&page, &ready(&built)), cx);
            recorder.take();
            page.event(&renderer_message(&page, r#"{"wrap":true}"#), cx);
            page.apply(model.overlay(), true, cx);
            assert!(
                evaluated(recorder.take()).is_empty(),
                "the model's older wrap does not undo the page's toggle"
            );
        });
        model.drain();
        assert!(model.overlay().text_wrap, "the toggle reached the model");
        cx.update(|cx| {
            page.apply(model.overlay(), true, cx);
            assert!(evaluated(recorder.take()).is_empty(), "the page made the change");
        });
        assert!(model.state.core.library_mut().set_text_wrap(source.id, false));
        cx.update(|cx| {
            page.apply(model.overlay(), true, cx);
            assert_eq!(
                evaluated(recorder.take()),
                [("ngtermTextSetWrap(false)".to_owned(), world)]
            );
            page.close(cx);
        });
    }

    /// A static text page's `Page`, realized on a recorder, with the model it posts to and its built document.
    fn text_page() -> (
        Rc<Page>,
        Rc<Recorder>,
        crate::html_overlay::registry::tests::Model,
        String,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\n").unwrap();
        let source = HtmlOverlay::new(
            HtmlSource::Text {
                path: path.to_string_lossy().into_owned(),
                line: None,
            },
            HtmlPageFlags::default(),
        );
        let mut model = crate::html_overlay::registry::tests::Model::new(&source);
        let page = Page::new(
            &source,
            None,
            PanelColors::resolve(&TerminalColors::default(), None),
            Storage::Ephemeral,
            &model.poster(),
        );
        let recorder = Rc::new(Recorder::default());
        let web: Rc<dyn Web> = recorder.clone();
        page.realize(&web, Some(SessionId::from_raw(1)), 1.0);
        model.drain();
        let built = loaded(recorder.take()).expect("the page's document");
        (page, recorder, model, built)
    }

    /// The page's `w` before its ready report reaches the app (`WebView2` delivers that report late): the ready report
    /// pushes no wrap the document already carries, so the toggle stays and reaches the model.
    #[gpui_kit::test]
    fn a_ready_report_after_the_pages_own_wrap_does_not_undo_it(cx: &mut gpui_kit::TestAppContext) {
        let (page, recorder, mut model, built) = text_page();
        assert!(!built.contains("data-wrap"), "{built}");
        cx.update(|cx| {
            page.event(&renderer_message(&page, &ready(&built)), cx);
            let calls = evaluated(recorder.take());
            assert!(
                !calls.iter().any(|(script, _)| script.starts_with("ngtermTextSetWrap")),
                "{calls:?}"
            );
            page.event(&renderer_message(&page, r#"{"wrap":true}"#), cx);
        });
        model.drain();
        assert!(model.overlay().text_wrap, "the toggle reached the model");
        cx.update(|cx| {
            page.apply(model.overlay(), true, cx);
            assert!(evaluated(recorder.take()).is_empty(), "the page made the change");
            page.close(cx);
        });
    }

    /// A control wrap while the document builds reaches the renderer at its ready report.
    #[gpui_kit::test]
    fn a_wrap_the_model_changed_during_the_build_reaches_the_ready_renderer(cx: &mut gpui_kit::TestAppContext) {
        let (page, recorder, mut model, built) = text_page();
        let id = model.overlay().id;
        assert!(model.state.core.library_mut().set_text_wrap(id, true));
        let world = Some(crate::html_overlay::documents::WORLD.to_owned());
        cx.update(|cx| {
            page.apply(model.overlay(), true, cx);
            assert!(
                evaluated(recorder.take()).is_empty(),
                "nothing goes in while the document builds"
            );
            page.event(&renderer_message(&page, &ready(&built)), cx);
            let calls = evaluated(recorder.take());
            assert!(
                calls.contains(&("ngtermTextSetWrap(true)".to_owned(), world)),
                "{calls:?}"
            );
            page.close(cx);
        });
        model.drain();
    }

    /// The updates among `calls` that carry `text`.
    fn updates_with(calls: Vec<Call>, text: &str) -> usize {
        let text = serde_json::json!(text).to_string();
        evaluated(calls)
            .iter()
            .filter(|(script, _)| script.starts_with(&format!("ngtermTextUpdate({text},")))
            .count()
    }

    /// Upstream's `testOffScreenStopsTheTicksAndComingBackReadsAtOnce` and `testStopEndsTheTicks`, on the app's timer:
    /// a following page on screen reads its file every interval; off screen its ticks end and it reads nothing, and
    /// coming back reads at once; the page's close ends them.
    #[gpui_kit::test]
    fn a_log_pages_ticks_run_on_screen_and_end_off_screen_and_at_close(cx: &mut gpui_kit::TestAppContext) {
        use std::io::Write as _;
        cx.update(|cx| super::text_page::init(cx));
        let interval = ngterm_core::html::log_follower::INTERVAL;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.log");
        std::fs::write(&path, "first\n").unwrap();
        let append = |text: &str| {
            let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
            file.write_all(text.as_bytes()).unwrap();
        };
        let (overlay, page, recorder) = log_page(&path);
        cx.run_until_parked();
        let built = loaded(recorder.take()).expect("the follower's document");
        assert!(built.contains(">first\n</div>"), "{built}");
        let shown = following(&overlay, true);
        let ticking = || page.text_bridge.as_ref().unwrap().ticking();

        cx.update(|cx| {
            page.event(&renderer_message(&page, &ready(&built)), cx);
            page.apply(&shown, true, cx);
        });
        assert!(ticking());
        cx.run_until_parked();
        recorder.take();
        append("second\n");
        cx.executor().advance_clock(interval);
        cx.run_until_parked();
        assert_eq!(
            updates_with(recorder.take(), "first\nsecond\n"),
            1,
            "a tick read the append"
        );

        cx.update(|cx| page.apply(&shown, false, cx));
        assert!(!ticking(), "off screen ends the ticks");
        append("third\n");
        cx.executor().advance_clock(interval * 5);
        cx.run_until_parked();
        assert!(evaluated(recorder.take()).is_empty(), "nothing is read off screen");

        cx.update(|cx| page.apply(&shown, true, cx));
        assert!(ticking());
        cx.run_until_parked();
        assert_eq!(
            updates_with(recorder.take(), "first\nsecond\nthird\n"),
            1,
            "coming back reads at once"
        );

        cx.update(|cx| page.close(cx));
        assert!(!ticking(), "the close ends the ticks");
        append("fourth\n");
        cx.executor().advance_clock(interval * 5);
        cx.run_until_parked();
        assert!(evaluated(recorder.take()).is_empty());
    }

    /// A picture wears no theme and no bridge: only the Esc report runs, in the renderer's world (#1110).
    #[test]
    fn image_pages_run_only_the_escape_report() {
        let page = page(HtmlSource::Image {
            path: "/not-read.png".to_owned(),
        });
        let recorder = Rc::new(Recorder::default());
        let web: Rc<dyn Web> = recorder.clone();
        page.realize(&web, Some(SessionId::from_raw(1)), 1.0);
        let specs = recorder.specs.borrow();
        let [script] = specs[0].scripts.as_slice() else {
            panic!("one script: {:?}", specs[0].scripts);
        };
        assert_eq!(script.world.as_deref(), Some(crate::html_overlay::documents::WORLD));
        assert_eq!(
            Some(script.source.clone()),
            crate::html_overlay::documents::renderer(&page.overlay().source)
        );
        assert_eq!(specs[0].message_handlers, [renderer_handler()]);
        assert!(!specs[0].settings.contains(Settings::JAVASCRIPT_MARKUP));
    }

    #[test]
    fn loads_finishing_after_a_newer_load_or_close_never_reach_the_engine() {
        let page = page(HtmlSource::Image {
            path: "/not-read.png".to_owned(),
        });
        let recorder = Rc::new(Recorder::default());
        let web: Rc<dyn Web> = recorder.clone();
        page.realize(&web, Some(SessionId::from_raw(1)), 1.0);
        recorder.take();
        let stale = page.document_generation.next();
        let latest = page.document_generation.next();
        page.document_loaded(stale, Ok(Built::Html("old".to_owned())));
        assert!(recorder.take().is_empty());
        page.document_loaded(latest, Ok(Built::Html("new".to_owned())));
        assert_eq!(
            recorder.take(),
            vec![Call::Load(Load::Html {
                html: "new".to_owned(),
                base_uri: None
            })]
        );
        page.state.borrow_mut().life = Life::Released;
        page.document_loaded(latest, Ok(Built::Html("after close".to_owned())));
        assert!(recorder.take().is_empty());
    }
}
