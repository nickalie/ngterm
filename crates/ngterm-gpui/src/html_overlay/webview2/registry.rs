//! The pages by id, the `WebView2` environments and the stores pages are built on, the page requests waiting on an
//! answer, and the pump (upstream's `HtmlOverlayRegistry`; the WPE host's `registry.rs` on `WebView2`). It lives on
//! GPUI's main thread; every borrow is short and never spans a call into a page or a web view, which may come back
//! here.
//!
//! The pump ([`init`]) is a task on the main thread that takes the [`Job`]s pages, their web views and the core post:
//! it makes each page's web view, moves, shows and focuses them, closes released ones and clears the saved store, all
//! outside GPUI's callbacks (making a web view pumps the window's messages, a focus change sends the window messages
//! at once, either of which would reach GPUI while its state is borrowed), and hands each web view's reports to its
//! page inside one. On Windows the pump hands the work that waits on `WebView2` (making a web view, the clear's hidden
//! one) to the main loop (`outside`), where GPUI's tasks, the control socket's included, keep running meanwhile. The
//! runtime is checked at the start ([`install`], `runtime`); without it every page is refused.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use gpui_kit::{AnyWindowHandle, App, AppContext as _, AsyncApp, ClipboardItem, Entity, Window};
use ngterm_core::Core;
use ngterm_core::html::bridge;
use ngterm_core::html::profile::{self, BrowserProfile};
use ngterm_core::html::{
    ChangesAnswer, ClearProgress, FilesAnswer, HtmlHost, HtmlNavigation, HtmlOverlay, HtmlPageKind, HtmlSource,
    ReplicaContent, SearchAnswer, SearchStep, StoreClear, errors,
};
use ngterm_core::remote::replica_page::{ContentFailures, PageResource};
use ngterm_proto::Response;
use raw_window_handle::RawWindowHandle;
use uuid::Uuid;

use super::super::panel::{PanelColors, TerminalColors};
use super::super::policy;
use super::native::{self, Environment, Report, Spec, Store};
use super::native_view::{self, Browser, NativeView, ReadReply};
use super::page::{Page, Storage};
use super::view::PageView;
use super::{runtime, scheme, store};
use crate::state::{AppState, Poster, post};

/// Why every page fails once `WebView2`'s browser process ended while the app ran.
const ENDED: &str = "the web engine ended unexpectedly; restart ngterm to show pages again";
/// Why a page has no web view: the app keeps no state directory (it always does; a test's registry may not).
const NO_STATE: &str = "pages need a state directory";

/// What the pump does next (module docs). Every job can be sent from any thread: a protocol's read comes from one.
pub enum Job {
    /// Make page `id`'s web view.
    Build(Uuid),
    /// Bring page `id`'s native window to its wanted place.
    Sync(Uuid),
    /// A web view's report about page `id`.
    Report(Uuid, Report),
    DocumentLoaded(Uuid, u64, Result<super::super::documents::Built, String>),
    /// A held link's read from the machine that opened page `page` (`Page::link_read`).
    LinkRead {
        page: Uuid,
        navigation: u64,
        path: String,
        uri: String,
        result: Result<String, String>,
    },
    /// A read of page `page`'s replica protocol: the app's address and the responder.
    ReplicaRead {
        page: Uuid,
        uri: String,
        reply: ReadReply,
    },
    /// A read of the text protocol of page `page`, which shows an HTML file: the request's address and the responder.
    HtmlRead {
        page: Uuid,
        uri: String,
        reply: ReadReply,
    },
    /// Close the released pages' web views.
    Bury,
    /// Empty the saved store.
    Clear,
    /// The saved store's clear ended.
    Cleared(Result<(), String>),
}

#[derive(Default)]
struct Registry {
    pages: HashMap<Uuid, Rc<Page>>,
    /// Where the browser profile and the stores live.
    state_dir: Option<PathBuf>,
    /// Why no page can run: no runtime, or `WebView2`'s browser process ended.
    failure: Option<String>,
    /// The environment that the pages of each browser share once its first web view made one.
    environments: Vec<(Browser, Environment)>,
    /// The profile folders closed pages left behind in an earlier run were removed.
    swept: bool,
    /// The page zoom every page shows at; `None` before the first settle (actual size).
    zoom: Option<f64>,
    scales: HashMap<Uuid, f64>,
    /// The saved store's profile once the browser profile is read.
    saved: Option<String>,
    clearing: bool,
    clear_failure: Option<String>,
    /// The page requests waiting on the core's answer, by the token the core is handed: the page and its request.
    replies: HashMap<u64, (Uuid, u64)>,
    next_reply: u64,
    /// The replica reads waiting on the machine that opened their page.
    reads: HashMap<u64, ReadReply>,
    next_read: u64,
    /// The terminal's colors the pages are drawn in.
    colors: TerminalColors,
    poster: Option<Poster>,
    jobs: Option<async_channel::Sender<Job>>,
    /// The windows a layer the app draws covers, and every window's native handle (the clear's hidden web view sits
    /// in one).
    covered: HashMap<AnyWindowHandle, bool>,
    windows: HashMap<AnyWindowHandle, isize>,
    /// The page whose web view has the keyboard of each native window, or gets it: a web view reports its focus later
    /// than the pump gives it, and a page can close between the two.
    keyboards: HashMap<Option<isize>, Uuid>,
    /// Released pages' web views, closed by the pump, and the in-memory profile folders they leave.
    graveyard: Vec<(Uuid, Rc<dyn NativeView>, Option<PathBuf>)>,
}

impl Registry {
    fn environment(&self, browser: Browser) -> Option<Environment> {
        let mut environments = self.environments.iter();
        environments.find_map(|(of, environment)| (*of == browser).then(|| environment.clone()))
    }
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::default();
}

fn with<R>(change: impl FnOnce(&mut Registry) -> R) -> R {
    REGISTRY.with(|registry| change(&mut registry.borrow_mut()))
}

/// The window's actual display scale, recorded before any document page is opened.
pub fn set_window_scale(window: Uuid, scale: f64) {
    if scale.is_finite() && scale > 0.0 {
        with(|registry| registry.scales.insert(window, scale));
    }
}

fn page(id: Uuid) -> Option<Rc<Page>> {
    with(|registry| registry.pages.get(&id).cloned())
}

fn send(job: Job) {
    if let Some(jobs) = with(|registry| registry.jobs.clone()) {
        let _ = jobs.try_send(job);
    }
}

/// The core's way to the pages (upstream's registry calls in `ControlServer+SessionActions.swift`).
struct PageHost;

impl HtmlHost for PageHost {
    fn web_views_unavailable(&self) -> Option<String> {
        with(|registry| registry.failure.clone())
    }

    fn probe_image(&self, path: &str) -> Result<ngterm_core::html::image_page::ImageData, String> {
        ngterm_core::html::documents::probe_image(std::path::Path::new(path))
    }

    fn check_markdown(&self, path: &str) -> Result<(), String> {
        ngterm_core::html::documents::check_markdown(std::path::Path::new(path))
    }
    fn check_text(&self, path: &str) -> Result<(), String> {
        ngterm_core::html::documents::check_text(std::path::Path::new(path))
    }

    fn check_log(&self, path: &str, tail: usize) -> Result<(), String> {
        ngterm_core::html::documents::check_log(std::path::Path::new(path), tail)
    }

    fn page_zoom(&self) -> f64 {
        with(|registry| registry.zoom.unwrap_or(1.0))
    }

    fn display_scale(&self, window: Uuid) -> f64 {
        with(|registry| registry.scales.get(&window).copied().unwrap_or(1.0))
    }

    fn persistent_store_failure(&self) -> Option<String> {
        persistent_store_failure()
    }

    fn navigate(&self, id: Uuid, navigation: HtmlNavigation) -> Result<(), String> {
        navigate(id, navigation)
    }

    fn step_text_search(&self, page: Uuid, step: SearchStep) -> Option<SearchAnswer> {
        crate::html_overlay::step_text_search(page, &step)
    }

    fn step_text_changes(&self, page: Uuid, forward: bool) -> Option<ChangesAnswer> {
        crate::html_overlay::step_text_changes(page, forward)
    }

    fn go_text_file(&self, page: Uuid, target: &str) -> Option<FilesAnswer> {
        crate::html_overlay::go_text_file(page, target)
    }

    fn clear_saved_store(&self) -> Result<StoreClear, String> {
        clear_saved_store()
    }

    fn saved_store_clear(&self) -> ClearProgress {
        with(|registry| {
            if registry.clearing {
                ClearProgress::Running
            } else {
                registry
                    .clear_failure
                    .take()
                    .map_or(ClearProgress::Done, ClearProgress::Failed)
            }
        })
    }
}

/// Makes the registry the core's page host, its stores kept under `state_dir`, its reports posted through `poster`
/// (upstream's `install` and `profile`), and checks for the `WebView2` runtime: without it every page is refused,
/// with the reason logged now.
pub fn install(core: &mut Core, state_dir: PathBuf, poster: Poster) {
    let failure = match runtime::installed_version() {
        Ok(version) => {
            tracing::info!(version, "the WebView2 runtime");
            None
        }
        Err(failure) => {
            tracing::warn!(failure, "HTML pages are not available");
            Some(failure)
        }
    };
    with(|registry| {
        registry.state_dir = Some(state_dir);
        registry.poster = Some(poster);
        registry.failure = failure;
    });
    core.set_html_host(Box::new(PageHost));
}

/// Spawns the pump (module docs).
pub fn init(cx: &mut App) {
    super::super::text_page::init(cx);
    let (jobs, queue) = async_channel::unbounded::<Job>();
    with(|registry| registry.jobs = Some(jobs));
    cx.spawn(async move |cx| {
        while let Ok(job) = queue.recv().await {
            run(job, cx);
        }
    })
    .detach();
}

/// Forgets every page, store and pump, so a test starts from an empty registry.
#[cfg(test)]
pub(super) fn reset() {
    with(|registry| *registry = Registry::default());
}

/// Takes the pump's channel for the test's own: a worker's send from a real thread must not wake GPUI's test scheduler.
#[cfg(test)]
pub(super) fn jobs_for_the_test() -> async_channel::Receiver<Job> {
    let (jobs, queue) = async_channel::unbounded();
    with(|registry| registry.jobs = Some(jobs));
    queue
}

/// Makes `page` a registered page.
#[cfg(test)]
pub(super) fn add_page(page: &Rc<Page>) {
    with(|registry| registry.pages.insert(page.id(), Rc::clone(page)));
}

/// One of the pump's jobs: the web views' work outside GPUI's callbacks, the pages' inside one.
fn run(job: Job, cx: &mut AsyncApp) {
    match job {
        Job::Build(id) => outside_tasks(Box::new(move || build(id))),
        Job::DocumentLoaded(id, generation, result) => cx.update(|_| document_loaded(id, generation, result)),
        Job::LinkRead {
            page: id,
            navigation,
            path,
            uri,
            result,
        } => cx.update(|_| {
            if let Some(page) = page(id) {
                page.link_read(navigation, path, &uri, result);
            }
        }),
        Job::Sync(id) => {
            if let Some(page) = page(id) {
                page.sync_native();
            }
        }
        Job::Report(id, report) => cx.update(|cx| {
            if let Some(page) = page(id) {
                page.report(report, cx);
            } else if matches!(report, Report::Key(..)) {
                // Only this report is lost: other pages' keys and callbacks still wired until burial stay in order.
                crate::keymap_dispatch::page_report_dropped();
            }
        }),
        Job::ReplicaRead { page, uri, reply } => cx.update(|_| replica_read(page, &uri, reply)),
        Job::HtmlRead { page, uri, reply } => cx.update(|_| html_read(page, &uri, reply)),
        Job::Bury => {
            let buried = with(|registry| std::mem::take(&mut registry.graveyard));
            for (id, native, folder) in buried {
                if was_given_keyboard(id) {
                    keyboard_left(id);
                    native.focus_parent();
                }
                drop(native);
                if let Some(folder) = folder {
                    store::remove_later(folder);
                }
            }
        }
        Job::Clear => outside_tasks(Box::new(clear)),
        Job::Cleared(result) => with(|registry| {
            registry.clearing = false;
            if let Err(err) = &result {
                tracing::warn!(err, "WebView2 did not empty the saved browser store");
            }
            registry.clear_failure = result.err();
        }),
    }
}

/// Runs `work`, which waits on `WebView2`, where GPUI's tasks keep running meanwhile: from the main loop on Windows
/// (`outside`), in place where making a web view waits for nothing.
fn outside_tasks(work: Box<dyn FnOnce()>) {
    #[cfg(windows)]
    super::outside::run(work);
    #[cfg(not(windows))]
    work();
}

/// Ends the pages at the quit. Their web views are let go, not closed: a close sends the window messages while the
/// app is quitting inside GPUI's callbacks, and `WebView2`'s processes end with the app's.
pub fn shutdown() {
    #[cfg(windows)]
    {
        super::outside::quit();
        super::native::forget_anchors();
    }
    let (pages, buried) = with(|registry| {
        registry.failure = Some("the app is quitting".to_owned());
        (
            std::mem::take(&mut registry.pages),
            std::mem::take(&mut registry.graveyard),
        )
    });
    std::mem::forget(pages);
    std::mem::forget(buried);
}

/// A browser process of `WebView2` ended while the app ran: every page fails, for good, also one in the other browser, and
/// a clear in flight with them.
pub fn engine_ended() {
    let pages = with(|registry| {
        if registry.failure.is_some() {
            return None;
        }
        registry.failure = Some(ENDED.to_owned());
        if registry.clearing {
            registry.clearing = false;
            registry.clear_failure = Some(ENDED.to_owned());
        }
        Some(registry.pages.values().cloned().collect::<Vec<_>>())
    });
    let Some(pages) = pages else { return };
    tracing::error!("{ENDED}");
    for page in pages {
        page.engine_failed(ENDED);
    }
}

// MARK: - web views

/// The native handle of GPUI window `window`.
fn native_window(window: &Window) -> Option<isize> {
    #[cfg(test)]
    if let Some(parent) = super::fake_native::window_handle(window) {
        return Some(parent);
    }
    match raw_window_handle::HasWindowHandle::window_handle(window).ok()?.as_raw() {
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(handle) => Some(handle.ns_view.as_ptr() as isize),
        #[cfg(windows)]
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

/// Asks the pump for `page`'s web view, unless it has one, is getting one, or cannot have one; a page without its store
/// reports why.
fn request_build(page: &Page) {
    if page.fail_storage() {
        return;
    }
    if let Some(failure) = with(|registry| registry.failure.clone()) {
        page.engine_failed(&failure);
        return;
    }
    if page.wants_native() {
        page.set_building(true);
        send(Job::Build(page.id()));
    }
}

pub(super) fn read_document(id: Uuid, generation: u64, source: HtmlSource) {
    let Some(jobs) = with(|registry| registry.jobs.clone()) else {
        return;
    };
    std::thread::spawn(move || {
        let result = super::super::documents::read_page(&source);
        let _ = jobs.try_send(Job::DocumentLoaded(id, generation, result));
    });
}

/// Builds content replica `id`'s document on a worker (`documents::build_replica_page`), its origin's files read through the
/// core's page channel on the main loop, each read waited for there; the document lands as a local page's does.
pub(super) fn read_replica_document(id: Uuid, generation: u64, path: String, content: ReplicaContent) {
    let (Some(jobs), Some(poster)) = with(|registry| (registry.jobs.clone(), registry.poster.clone())) else {
        return;
    };
    std::thread::spawn(move || {
        let result = super::super::documents::build_replica_page(&path, content, &mut origin_reader(id, &poster));
        let _ = jobs.try_send(Job::DocumentLoaded(id, generation, result));
    });
}

/// Reads the file `path` a followed link of page `id`, shown for another machine, names there and builds its document
/// on a worker (`documents::build_replica_link`); the answer goes to the page's navigation `navigation` at `uri`.
pub(super) fn read_replica_link(id: Uuid, navigation: u64, path: String, uri: String) {
    let (Some(jobs), Some(poster)) = with(|registry| (registry.jobs.clone(), registry.poster.clone())) else {
        return;
    };
    std::thread::spawn(move || {
        let result = super::super::documents::build_replica_link(&path, &mut origin_reader(id, &poster));
        let _ = jobs.try_send(Job::LinkRead {
            page: id,
            navigation,
            path,
            uri,
            result,
        });
    });
}

/// A worker's blocking read of replica `id`'s origin files, each read through the core's page channel on the main loop
/// and waited for.
fn origin_reader(
    id: Uuid,
    poster: &Poster,
) -> impl FnMut(&str, usize, ContentFailures) -> Result<Vec<u8>, String> + '_ {
    move |file: &str, limit: usize, failures: ContentFailures| {
        let unreadable = failures.unreadable.clone();
        let (answer, answered) = std::sync::mpsc::channel();
        let file = file.to_owned();
        post(poster, move |state: &mut AppState| {
            let answer = Box::new(move |result| {
                let _ = answer.send(result);
            });
            state.core.replica_read(id, &file, limit, failures, answer);
            state.settle();
        });
        answered.recv().unwrap_or(Err(unreadable))
    }
}

pub(super) fn document_loaded(id: Uuid, generation: u64, result: Result<super::super::documents::Built, String>) {
    if let Some(page) = page(id) {
        page.document_loaded(generation, result);
    }
}

/// Makes page `id`'s web view (the pump, outside GPUI's callbacks).
fn build(id: Uuid) {
    let Some(page) = page(id) else { return };
    let spec = match spec(&page) {
        Ok(spec) => spec,
        Err(failure) => {
            page.set_building(false);
            page.engine_failed(&failure);
            return;
        }
    };
    match native_view::create(&spec) {
        Ok((native, environment)) => {
            keep_environment(spec.store.browser, environment);
            // a closed in-memory page's folder is buried with its web view, so the anchor must not hold its profile
            let anchors = page.active() || page.uses_saved_store();
            page.realized(Rc::clone(&native));
            if anchors {
                native.keep_profile();
            }
        }
        Err(failure) => {
            tracing::warn!(page = %id, failure, "WebView2 could not make the page's web view");
            page.set_building(false);
            page.engine_failed(&failure);
        }
    }
}

/// Keeps the `environment` a web view of `browser` ran in for the browser's later ones, unless it has one.
fn keep_environment(browser: Browser, environment: Option<Environment>) {
    if let Some(environment) = environment {
        with(|registry| {
            if registry.environment(browser).is_none() {
                registry.environments.push((browser, environment));
            }
        });
    }
}

/// The store `profile` of `browser` lives in (`private`: in memory); the first one sweeps the profile folders that closed
/// pages left in either browser.
fn store_for(browser: Browser, profile: String, private: bool) -> Result<Store, String> {
    let (state_dir, environment, swept) = with(|registry| {
        let swept = std::mem::replace(&mut registry.swept, true);
        let environment = registry.environment(browser);
        (registry.state_dir.clone(), environment, swept)
    });
    let state_dir = state_dir.ok_or_else(|| NO_STATE.to_owned())?;
    if !swept {
        for browser in [Browser::Web, Browser::Local] {
            for folder in store::page_profile_folders(&store::user_data_folder(&state_dir, browser)) {
                let _ = std::fs::remove_dir_all(folder);
            }
        }
    }
    Ok(Store {
        environment,
        browser,
        user_data: store::user_data_folder(&state_dir, browser),
        profile,
        private,
    })
}

/// What page `page`'s web view is made from.
fn spec(page: &Rc<Page>) -> Result<Spec, String> {
    let overlay = page.overlay();
    let profile = match page.storage() {
        Storage::Unavailable(failure) => return Err(failure.clone()),
        Storage::Saved => {
            with(|registry| registry.saved.clone()).ok_or_else(|| errors::PERSISTENT_UNAVAILABLE.to_owned())?
        }
        Storage::Ephemeral => page.private_profile().to_owned(),
    };
    let store = store_for(page.browser(), profile, *page.storage() == Storage::Ephemeral)?;
    let placement = page.wanted();
    let parent = placement.parent.ok_or_else(|| "the page has no window".to_owned())?;
    let jobs = with(|registry| registry.jobs.clone()).ok_or_else(|| "the pages have no pump".to_owned())?;
    let id = page.id();
    let weak = Rc::downgrade(page);
    let reports = jobs.clone();
    // a replica built here from its fetched bytes loads nothing through the replica protocol but its picture or PDF
    // file, a link page its files
    let html_replica = matches!(
        overlay.source,
        HtmlSource::Replica {
            content: ReplicaContent::Html,
            ..
        }
    ) || overlay.markdown_links.is_some()
        || super::super::documents::serves_staged(&overlay.source);
    let replica = html_replica.then(|| {
        let jobs = jobs.clone();
        Arc::new(move |uri: String, reply: wry::RequestAsyncResponder| {
            let reply: ReadReply = Box::new(move |response| reply.respond(response));
            let _ = jobs.try_send(Job::ReplicaRead { page: id, uri, reply });
        }) as native::PageRead
    });
    let html = super::super::documents::shows_html_text(&overlay.source).then(|| {
        let jobs = jobs.clone();
        Arc::new(move |uri: String, reply: wry::RequestAsyncResponder| {
            let reply: ReadReply = Box::new(move |response| reply.respond(response));
            let _ = jobs.try_send(Job::HtmlRead { page: id, uri, reply });
        }) as native::PageRead
    });
    let granted = matches!(
        overlay.source,
        HtmlSource::File {
            grant_root: Some(_),
            ..
        }
    );
    let pdf = overlay.source.kind() == HtmlPageKind::Pdf;
    Ok(Spec {
        parent,
        store,
        // `WebView2`'s PDF viewer is a page of scripts itself; `WKWebView`'s is none
        javascript: overlay.flags.javascript || cfg!(windows) && pdf,
        background: page.canvas(),
        zoom: zoom(),
        bounds: placement.bounds,
        visible: false,
        // an image and a PDF file wear no theme (`Spec::theme`)
        theme: (!matches!(overlay.source.kind(), HtmlPageKind::Image | HtmlPageKind::Pdf))
            .then(|| super::bridge::theme_script(&overlay.theme_script(&page.theme()))),
        scripts: page.scripts(),
        trusted_document_script: super::super::documents::document_start_script(&overlay.source),
        text_channel: overlay.source.kind().is_viewer(),
        grant: granted.then(|| page.grant().clone()),
        replica,
        text: (overlay.text_loaded() && !pdf && html.is_none()).then(|| Arc::clone(page.text())),
        html,
        block_network: overlay.blocks_network(),
        accept_files: page.accepts_files(),
        pdf: pdf.then(|| page.theme().dark),
        decide: Rc::new(move |navigation| weak.upgrade().is_some_and(|page| page.allows(navigation))),
        post: Rc::new(move |report| {
            let _ = reports.try_send(Job::Report(id, report));
        }),
        take_key: Rc::new(super::keys::app_key),
    })
}

/// Page `id`'s native window moves at the pump's next turn.
pub fn sync_later(id: Uuid) {
    send(Job::Sync(id));
}

/// The web view of page `id` has the keyboard of native window `parent`, or gets it: no other page there has it now.
pub fn keyboard_given(id: Uuid, parent: Option<isize>) {
    with(|registry| {
        registry.keyboards.retain(|_, page| *page != id);
        registry.keyboards.insert(parent, id);
    });
}

/// The web view of page `id` lost the keyboard, or the pump hands it back.
pub fn keyboard_left(id: Uuid) {
    with(|registry| registry.keyboards.retain(|_, page| *page != id));
}

/// Whether page `id` was the last one of its native window to get the keyboard, and did not give it back since.
pub fn was_given_keyboard(id: Uuid) -> bool {
    with(|registry| registry.keyboards.values().any(|page| *page == id))
}

/// The web view of released page `id`, closed by the pump, and the in-memory profile folder it leaves. One that has the
/// keyboard hands it back first: Windows leaves a window without the keyboard when the child that has it goes, and
/// then gives it keys but no text (`WM_SYSKEYDOWN`, `WM_SYSCHAR`).
pub fn bury(id: Uuid, native: Rc<dyn NativeView>, folder: Option<PathBuf>) {
    with(|registry| registry.graveyard.push((id, native, folder)));
    send(Job::Bury);
}

/// Where the in-memory profile `profile` of a page in `browser` keeps its folder; none while an anchor holds it (the next
/// start sweeps it).
pub fn page_profile_folder(profile: &str, browser: Browser) -> Option<PathBuf> {
    let state_dir = with(|registry| registry.state_dir.clone())?;
    #[cfg(windows)]
    if native::anchors(profile) {
        return None;
    }
    Some(store::profile_folder(
        &store::user_data_folder(&state_dir, browser),
        profile,
    ))
}

/// Whether a layer the app draws covers `window` (`set_covered`).
pub fn is_covered(window: AnyWindowHandle) -> bool {
    with(|registry| registry.covered.get(&window).copied().unwrap_or(false))
}

/// Whether a layer the app draws (a dialog, the palette, a popover, a menu, the switcher, an alert) covers `window`'s
/// content: its pages' native windows, which sit above everything the window draws, step aside meanwhile. Called by
/// the window's view at every render.
pub fn set_covered(window: &Window, covered: bool, _: &mut App) {
    let handle = window.window_handle();
    let native = native_window(window);
    let changed = with(|registry| {
        if let Some(native) = native {
            registry.windows.insert(handle, native);
        }
        registry.covered.insert(handle, covered) != Some(covered)
    });
    if !changed {
        return;
    }
    let pages: Vec<Rc<Page>> = with(|registry| registry.pages.values().cloned().collect());
    for page in pages.into_iter().filter(|page| page.element_window() == Some(handle)) {
        page.placement_changed();
    }
}

// MARK: - mounting and the model's value

/// The element of page `overlay`, made with the page on first use and loading (upstream's
/// `page(for:store:backgroundColor:)`); `background` is the overlay's own background, which replaces the theme's.
pub fn mount(
    overlay: &HtmlOverlay,
    background: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<PageView>> {
    let page = page(overlay.id).unwrap_or_else(|| {
        let (colors, poster) = with(|registry| (registry.colors.clone(), registry.poster.clone()));
        let poster = poster.unwrap_or_else(crate::state::detached_poster);
        let page = Page::new(
            overlay,
            background,
            PanelColors::resolve(&colors, background),
            storage(overlay),
            &poster,
        );
        with(|registry| registry.pages.insert(overlay.id, Rc::clone(&page)));
        page
    });
    // a session moved to another window gets an element there: an element's focus is its window's
    if let Some(element) = page
        .element()
        .filter(|_| page.element_window() == Some(window.window_handle()))
    {
        return Some(element);
    }
    let native = native_window(window)?;
    with(|registry| registry.windows.insert(window.window_handle(), native));
    let element = cx.new(|cx| PageView::new(Rc::clone(&page), native, window, cx));
    request_build(&page);
    Some(element)
}

/// The page zoom every page shows at.
pub fn zoom() -> f64 {
    with(|registry| registry.zoom.unwrap_or(1.0))
}

/// Gives page `overlay.id` the model's latest value, the machine its session runs on (`host`, `None` for this one)
/// and whether it is on screen (upstream's `updateNSView`).
pub fn apply(overlay: &HtmlOverlay, host: Option<&str>, on_screen: bool, cx: &mut App) {
    if let Some(page) = page(overlay.id) {
        page.set_origin_host(host);
        page.apply(overlay, on_screen, cx);
    }
}

/// After a commit: the pages that left every slot release their web views (upstream's `release`), and every page
/// follows the page zoom setting (upstream's `setZoom`).
pub fn settle(core: &mut Core, cx: &mut App) {
    for id in core.take_released_pages() {
        if let Some(page) = with(|registry| registry.pages.remove(&id)) {
            page.close(cx);
        }
    }
    let zoom = core.html_zoom();
    let changed = with(|registry| {
        let changed = registry.zoom.map(f64::to_bits) != Some(zoom.to_bits());
        registry.zoom = Some(zoom);
        changed.then(|| registry.pages.values().cloned().collect::<Vec<_>>())
    });
    for page in changed.unwrap_or_default() {
        page.set_zoom(zoom);
    }
}

/// Every page follows the terminal's `colors` (upstream's `refreshThemes`).
pub fn refresh_themes(colors: &TerminalColors, cx: &mut App) {
    let pages = with(|registry| {
        registry.colors = colors.clone();
        registry.pages.values().cloned().collect::<Vec<_>>()
    });
    for page in pages {
        page.apply_theme(colors, cx);
    }
}

/// A history step or hand-off on page `id` (upstream's `navigate`), shared by the strip and the control API.
pub fn navigate(id: Uuid, navigation: HtmlNavigation) -> Result<(), String> {
    let page = page(id).ok_or_else(|| errors::NOT_REALIZED.to_owned())?;
    // a page without its store never gets an engine page, yet it answers as upstream's page does
    if page.native().is_none() && !matches!(page.storage(), Storage::Unavailable(_)) {
        return Err(errors::NOT_REALIZED.to_owned());
    }
    page.navigate(navigation)
}

/// Puts page `id`'s address on the clipboard (upstream's `copyLink`).
pub fn copy_link(id: Uuid, cx: &mut App) {
    if let Some(link) = page(id).and_then(|page| page.browser_url()) {
        cx.write_to_clipboard(ClipboardItem::new_string(link.as_str().to_owned()));
    }
}

// MARK: - browser stores

/// Why the saved store cannot be used, `None` when it can, reading the profile on first use (upstream's
/// `persistentStoreFailure`): its profile is named by the browser profile id (`store`).
fn persistent_store_failure() -> Option<String> {
    let (known, clearing, state_dir) =
        with(|registry| (registry.saved.is_some(), registry.clearing, registry.state_dir.clone()));
    if clearing {
        return Some(errors::CLEARING.to_owned());
    }
    if known {
        return None;
    }
    let Some(state_dir) = state_dir else {
        return Some(errors::PERSISTENT_UNAVAILABLE.to_owned());
    };
    let id = match BrowserProfile::new(&state_dir).identifier() {
        Ok(id) => id,
        Err(failure) => return Some(failure.to_string()),
    };
    with(|registry| registry.saved = Some(store::saved_profile(id)));
    None
}

/// Starts removing everything the saved store holds (upstream's `clearPersistentStore`): refused while a clear runs,
/// while a page built on the store is still registered, and when the profile cannot be read; a profile never created
/// has nothing to remove and is not created for it. The pump clears it through a hidden web view on its profile.
fn clear_saved_store() -> Result<StoreClear, String> {
    let (clearing, open, state_dir, failure) = with(|registry| {
        let open = registry.pages.values().filter(|page| page.uses_saved_store()).count();
        (
            registry.clearing,
            open,
            registry.state_dir.clone(),
            registry.failure.clone(),
        )
    });
    let profile = state_dir.as_deref().map(BrowserProfile::new);
    if !profile::clear_check(clearing, open, profile.as_ref())? {
        return Ok(StoreClear::Nothing);
    }
    if let Some(failure) = persistent_store_failure() {
        return Err(failure);
    }
    if failure.is_some() || with(|registry| registry.windows.is_empty() || registry.jobs.is_none()) {
        return Err(errors::PERSISTENT_UNAVAILABLE.to_owned());
    }
    with(|registry| {
        registry.clearing = true;
        registry.clear_failure = None;
    });
    send(Job::Clear);
    Ok(StoreClear::Started)
}

/// The pump's clear of the saved store, in a window's hidden web view.
fn clear() {
    let (parent, profile) = with(|registry| (registry.windows.values().next().copied(), registry.saved.clone()));
    let jobs = with(|registry| registry.jobs.clone());
    let (Some(parent), Some(profile), Some(jobs)) = (parent, profile, jobs) else {
        run_cleared(Err(errors::PERSISTENT_UNAVAILABLE.to_owned()));
        return;
    };
    let store = match store_for(Browser::Web, profile, false) {
        Ok(store) => store,
        Err(failure) => return run_cleared(Err(failure)),
    };
    let done = Box::new(move |result| {
        let _ = jobs.try_send(Job::Cleared(result));
    });
    keep_environment(Browser::Web, native_view::clear_profile(parent, &store, done));
}

fn run_cleared(result: Result<(), String>) {
    send(Job::Cleared(result));
}

/// The store page `overlay` is built on (upstream's `storage(for:)`): a persistent URL page the saved one, or none
/// when it cannot be used, since an in-memory one would hold a login the user asked to keep; an unreadable saved page
/// none, failing with its own reason; every other page an in-memory one of its own.
fn storage(overlay: &HtmlOverlay) -> Storage {
    // an unreadable saved page loads nothing, so it fails with its own reason and never waits for a web view
    if let HtmlSource::Unreadable { reason } = &overlay.source {
        return Storage::Unavailable(reason.clone());
    }
    if !(overlay.flags.persistent && matches!(overlay.source, HtmlSource::Url(_))) {
        return Storage::Ephemeral;
    }
    match persistent_store_failure() {
        Some(failure) => Storage::Unavailable(failure),
        None => Storage::Saved,
    }
}

// MARK: - page requests

/// Keeps page `page`'s bridge request `request` until its answer; the token names it.
pub fn park(page: Uuid, request: u64) -> u64 {
    with(|registry| {
        registry.next_reply += 1;
        let token = registry.next_reply;
        registry.replies.insert(token, (page, request));
        token
    })
}

/// Takes the requests of page `page` that wait, when the document that sent them is gone.
pub(super) fn take_requests(page: Uuid) -> Vec<u64> {
    with(|registry| {
        let ended = registry.replies.extract_if(|_, (asker, _)| *asker == page);
        ended.map(|(_, (_, request))| request).collect()
    })
}

/// Answers the page request `token` with `response` (upstream's `HtmlOverlayBridge.reply`). Whether the
/// document that asked was there to take it.
#[must_use]
pub fn answer(token: u64, response: &Response) -> bool {
    finish(token, bridge::reply(response))
}

/// Rejects the page request `token` with `message`.
pub fn reject(token: u64, message: &str) {
    finish(token, Err(message.to_owned()));
}

fn finish(token: u64, answer: Result<serde_json::Value, String>) -> bool {
    let waiting = with(|registry| registry.replies.remove(&token));
    let Some((page, request)) = waiting.and_then(|(id, request)| Some((page(id)?, request))) else {
        return false;
    };
    page.reply(request, answer);
    true
}

// MARK: - pages shown for another machine

/// Relays replica `page`'s request through the core's page channel, answered by the parked `reply`.
pub fn relay(page: Uuid, body: String, reply: u64) {
    let Some(poster) = with(|registry| registry.poster.clone()) else {
        reject(reply, "page closed");
        return;
    };
    post(&poster, move |state: &mut AppState| {
        state.core.replica_bridge(
            page,
            &body,
            Box::new(move |result| {
                finish(reply, result);
            }),
        );
        state.settle();
    });
}

/// A read of the replica protocol (upstream's `HtmlPageSchemeHandler`): served only for the replica page whose id the
/// address names as its host, from the file of that path on the machine that opened it; a read naming another page,
/// or from a page that is no replica, fails without reaching that machine. A Markdown link page's read is served from
/// this machine's file through its link grant instead ([`serve_linked`]), which judges the file again, and one shown for
/// another machine from that machine's file ([`serve_replica_linked`]), which that machine judges. An image page's
/// picture and a PDF page's file, local or another machine's, are served once from what the load staged
/// (`Page::serve_staged`).
fn replica_read(page_id: Uuid, uri: &str, reply: ReadReply) {
    if let Some(page) = page(page_id).filter(|page| page.serves_staged()) {
        return respond(reply, page.serve_staged(uri));
    }
    if let Some(overlay) = page(page_id).map(|page| page.overlay())
        && let Some(grant) = overlay.markdown_links
    {
        if matches!(overlay.source, HtmlSource::Replica { .. }) {
            return serve_replica_linked(page_id, uri, policy::replica_read(uri, page_id, &grant.root), reply);
        }
        return serve_linked(policy::markdown_link_read(uri, page_id), grant, reply);
    }
    let path = page(page_id).and_then(|page| match page.overlay().source {
        HtmlSource::Replica {
            path,
            content: ReplicaContent::Html,
        } => policy::replica_read(uri, page_id, &path),
        _ => None,
    });
    let poster = with(|registry| registry.poster.clone());
    let (Some(path), Some(poster)) = (path, poster) else {
        respond(reply, Err(policy::NOT_THIS_PAGE.to_owned()));
        return;
    };
    let token = with(|registry| {
        registry.next_read += 1;
        registry.reads.insert(registry.next_read, reply);
        registry.next_read
    });
    post(&poster, move |state: &mut AppState| {
        state
            .core
            .replica_fetch(page_id, &path, Box::new(move |result| answer_read(token, result)));
        state.settle();
    });
}

/// Serves a link page's read of `path` (upstream's `MarkdownPageSource.linkSource`): the document built on a worker, the
/// grant judging the file again there; a read naming another page fails unread.
fn serve_linked(path: Option<String>, grant: ngterm_core::html::markdown_page::MarkdownLinkGrant, reply: ReadReply) {
    let Some(path) = path else {
        return respond(reply, Err(policy::NOT_THIS_PAGE.to_owned()));
    };
    std::thread::spawn(move || {
        let answer = super::super::documents::read_linked(&path, &grant)
            .map(|html| ("text/html; charset=utf-8".to_owned(), html.into_bytes()));
        respond(reply, answer);
    });
}

/// Serves a read of `path` by Markdown link page `page_id` shown for another machine (upstream's
/// `MarkdownPageSource.replicaLinkSource`): built on a worker from that machine's file, read through the core's page
/// channel on the main loop, where that machine judges it against its grant; a read naming another page fails unread.
/// The page keeps a refusal of `uri`, which its load then reports.
fn serve_replica_linked(page_id: Uuid, uri: &str, path: Option<String>, reply: ReadReply) {
    let Some(path) = path else {
        return respond(reply, Err(policy::NOT_THIS_PAGE.to_owned()));
    };
    let Some(page) = page(page_id) else {
        return respond(reply, Err(policy::NOT_THIS_PAGE.to_owned()));
    };
    if let Some(html) = page.take_link_document(&path) {
        return respond(reply, Ok(("text/html; charset=utf-8".to_owned(), html.into_bytes())));
    }
    let (uri, refused) = (uri.to_owned(), Arc::clone(&page.grant().refused));
    let Some(poster) = with(|registry| registry.poster.clone()) else {
        return respond(reply, Err(policy::NOT_THIS_PAGE.to_owned()));
    };
    std::thread::spawn(move || {
        let answer = super::super::documents::build_replica_link(&path, &mut origin_reader(page_id, &poster));
        respond(reply, document_answer(uri, &refused, answer));
    });
}

/// Serves the HTML file that page `page_id` shows, read again on a worker for each load of its text address, whoever
/// starts the load. The page keeps a refusal of `uri`, which its load then reports.
fn html_read(page_id: Uuid, uri: &str, reply: ReadReply) {
    let page = page(page_id).filter(|_| scheme::requests_text_document(uri));
    let (Some(page), Some(poster)) = (page, with(|registry| registry.poster.clone())) else {
        return respond(reply, Err(policy::NOT_THIS_PAGE.to_owned()));
    };
    let (source, refused) = (page.overlay().source, Arc::clone(&page.grant().refused));
    let uri = scheme::request_app_uri(uri);
    let reply: ReadReply = Box::new(move |mut response| {
        let headers = response.headers_mut();
        headers.insert("Cache-Control", wry::http::HeaderValue::from_static("no-store"));
        reply(response);
    });
    std::thread::spawn(move || {
        let answer = super::super::documents::html_text(&source, &mut origin_reader(page_id, &poster));
        respond(reply, document_answer(uri, &refused, answer));
    });
}

/// `answer`, the document read for `uri`, as its protocol serves it; `refused` keeps why there is none.
fn document_answer(
    uri: String,
    refused: &Mutex<Option<(String, String)>>,
    answer: Result<String, String>,
) -> Result<(String, Vec<u8>), String> {
    if let Err(reason) = &answer {
        let mut refused = refused.lock().unwrap_or_else(PoisonError::into_inner);
        refused.replace((uri, reason.clone()));
    }
    answer.map(|html| ("text/html; charset=utf-8".to_owned(), html.into_bytes()))
}

/// Answers the replica read `token`: its body whole, or the failure its load reports.
fn answer_read(token: u64, result: Result<PageResource, String>) {
    if let Some(reply) = with(|registry| registry.reads.remove(&token)) {
        respond(reply, result.map(|resource| (resource.mime_type, resource.body)));
    }
}

fn respond(reply: ReadReply, answer: Result<(String, Vec<u8>), String>) {
    let response = match answer {
        Ok((mime, body)) => wry::http::Response::builder()
            .status(200)
            .header("Content-Type", mime)
            .body(body),
        Err(message) => wry::http::Response::builder()
            .status(403)
            .header("Content-Type", "text/plain; charset=utf-8")
            .body(message.into_bytes()),
    };
    if let Ok(response) = response {
        reply(response);
    }
}

// MARK: - the keyboard

/// A key the app's interceptor hands on while a page's element holds `window`'s keyboard but its web view does not
/// yet: the web view takes the keyboard for the keys after it. A failed page's web view is hidden, so its keys come here
/// ([`super::super::panel::failed_key`]). Whether one did.
pub fn key_down(
    _keystroke: &gpui_kit::Keystroke,
    stroke: &crate::terminal::input::KeyStroke,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(page) = focused_page(window, cx) else {
        return false;
    };
    let on_page = |element: gpui_kit::Entity<PageView>| element.read(cx).focus().is_focused(window);
    if !page.element().is_some_and(on_page) {
        return super::super::panel::failure_key(&page.overlay(), stroke, page.poster());
    }
    if super::super::panel::failed_key(&page.overlay(), stroke, page.poster()) {
        return true;
    }
    if !page.holds_native_keyboard() {
        page.placement_changed();
        sync_later(page.id());
    }
    true
}

/// The page that holds `window`'s keyboard (upstream's `htmlPageOwnsKeys` with no session): its element has the
/// window's focus, or its web view itself, a field inside the page included, has the native keyboard (upstream's
/// first responder inside an `HtmlOverlayWebView`); never a page that merely covers the session while the terminal,
/// the sidebar or the chrome has it. A key pressed in the web view itself never reaches the window's interceptor:
/// `keys::app_key` decides those.
#[must_use]
pub fn page_with_keyboard(window: &Window, cx: &App) -> Option<Uuid> {
    focused_page(window, cx)
        .or_else(|| natively_focused_page(window))
        .map(|page| page.id())
}

/// Whether the page holding `window`'s keyboard is a diff page whose file list has it, which takes Ctrl-N and Ctrl-P
/// ahead of the app keymap (`keymap_dispatch`).
#[must_use]
pub fn file_list_holds_keyboard(window: &Window, cx: &App) -> bool {
    focused_page(window, cx).is_some_and(|page| super::super::text_page::file_list_open(&page.overlay()))
        || file_list_holds_native_keyboard()
}

/// The page whose web view holds the native keyboard.
#[must_use]
pub fn page_with_native_keyboard() -> Option<Uuid> {
    let pages: Vec<Rc<Page>> = with(|registry| registry.pages.values().cloned().collect());
    pages
        .into_iter()
        .find(|page| page.holds_native_keyboard())
        .map(|page| page.id())
}

/// Whether a page's web view holds the native keyboard with its diff page's file list open: a key pressed in the web
/// view itself never reaches the window's interceptor, and `keys::app_key` asks this.
#[must_use]
pub fn file_list_holds_native_keyboard() -> bool {
    let pages: Vec<Rc<Page>> = with(|registry| registry.pages.values().cloned().collect());
    pages
        .into_iter()
        .any(|page| page.holds_native_keyboard() && super::super::text_page::file_list_open(&page.overlay()))
}

/// The mounted page of `window` whose web view holds the native keyboard.
fn natively_focused_page(window: &Window) -> Option<Rc<Page>> {
    let handle = window.window_handle();
    let pages: Vec<Rc<Page>> = with(|registry| registry.pages.values().cloned().collect());
    pages
        .into_iter()
        .find(|page| page.holds_native_keyboard() && page.element_window() == Some(handle) && page.element().is_some())
}

/// The page whose element holds `window`'s keyboard, itself or in the error text of its failure.
fn focused_page(window: &Window, cx: &App) -> Option<Rc<Page>> {
    let pages: Vec<Rc<Page>> = with(|registry| registry.pages.values().cloned().collect());
    pages.into_iter().find(|page| {
        page.element()
            .is_some_and(|element| element.read(cx).focus().contains_focused(window, cx))
    })
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
