//! The pages by id, the engine, the browser stores pages are built on, the grant's URI scheme and the page requests
//! waiting on an answer (upstream's `HtmlOverlayRegistry`; port of the GTK build's `html_overlay/registry.rs`). It
//! lives on GPUI's main thread; every borrow is short and never spans a call into a page, which may come back here.
//!
//! The engine (`ngterm_wpe_client::Host`, one per process) starts with the first page once a window has drawn: it renders on
//! the GPU that window's renderer opened, with the formats that device imports (`crate::external_texture::negotiate`),
//! which exist only from then on. The engine runs in a worker process (`ngterm_wpe_client::worker`) whatever the package, so
//! the environment its web process gets is the worker's, never the app's (the audio fix `ngterm_wpe_client::worker` gives it
//! reaches no terminal); the start runs on a thread of its own, so the main thread never waits on it and a quit
//! meanwhile waits for nothing;
//! a page mounted before it ends stays waiting and is realized once it does. Without a usable engine that thread first
//! downloads the verified runtime (`ngterm_update::web_engine`), the first page needing it starting the download and
//! every waiting page showing it (`engine_wait`); a failed download, or a build that cannot download, leaves the pages
//! waiting with the reason and a retry. Its events come back on one channel the pump ([`init`]) dispatches on the main
//! thread; should they end while the app runs (the worker died), every page fails for the rest of the run.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, AppContext as _, ClipboardItem, Entity, Window};
use ngterm_core::Core;
use ngterm_core::html::bridge;
use ngterm_core::html::profile::{self, BrowserProfile};
use ngterm_core::html::{
    ChangesAnswer, ClearProgress, FilesAnswer, HtmlHost, HtmlNavigation, HtmlOverlay, HtmlSource, REPLICA_SCHEME,
    ReplicaContent, SearchAnswer, SearchStep, StoreClear, errors,
};
use ngterm_core::pane_env::uuid_string;
use ngterm_core::remote::replica_page::{ContentFailures, PageResource};
use ngterm_proto::Response;
use ngterm_term::ClipboardLocation;
use ngterm_update::web_engine::Progress;
use ngterm_wpe_client::worker::WorkerEnd;
use ngterm_wpe_client::{
    BufferFormat, DmaBufTarget, Event, FrameMode, HostConfig, ReplyToken, SchemeError, SchemeRequest, SchemeResponse,
    SchemeToken, SessionId, SessionSpec, TEXT_SCHEME, ViewId,
};
use uuid::Uuid;

use super::engine::{Engine, Web};
use super::engine_wait::{Throttle, Unavailable, Wait};
use super::page::{Page, Storage};
use super::panel::{PanelColors, TerminalColors};
use super::policy::{self, GRANT_SCHEME};
use super::view::PageView;
use crate::external_texture::{FrameSource, negotiate};
use crate::state::{AppState, Poster, post};

/// Why a page waits: no window has drawn yet, so the engine cannot know the GPU to render on.
const NOT_READY: &str = "the web engine starts once a window has drawn";
/// Why a page waits: the engine is starting.
const STARTING: &str = "the web engine is starting";
/// Why a page waits: the engine's runtime is being downloaded.
const DOWNLOADING: &str = "the web engine is downloading";
/// Why a page waits: there is no engine until the user retries ([`EngineState::Unavailable`]).
const UNAVAILABLE: &str = "the web engine is unavailable";
/// Why every page fails once the engine ended while the app ran (its worker died).
const ENDED: &str = "the web engine ended unexpectedly; restart ngterm to show pages again";

/// Where the engine stands.
enum EngineState {
    /// Not started yet.
    Idle,
    /// Starting on a thread of its own, so a slow start (a worker's) never holds the main thread, and a quit meanwhile
    /// waits for nothing.
    Starting,
    /// The start thread is fetching and installing the runtime; `received` reaching `total` means it is installing.
    Downloading {
        received: u64,
        total: u64,
    },
    /// There is no engine: the download failed or this build cannot download. The pages stay open with the reason, and
    /// a retry starts over.
    Unavailable(Unavailable),
    Running(Rc<dyn Web>),
    /// The start failed, or the engine ended, for good (the engine starts once per process).
    Failed(String),
}

/// The running engine's events, and its host, which tells how the worker ended once they end.
type RunningEngine = (async_channel::Receiver<Event>, Arc<ngterm_wpe_client::Host>);

/// What the start thread hands the pump.
type Started = Result<(ngterm_wpe_client::Host, async_channel::Receiver<Event>), ngterm_wpe_client::StartError>;

/// A step of the engine's way to running, from the start thread to the pump.
enum StartStep {
    /// The runtime's download got this far.
    Progress(Progress),
    /// The runtime is in place and the worker starts on it.
    Installed,
    Unavailable(Unavailable),
    Started(Started),
}

struct Registry {
    pages: HashMap<Uuid, Rc<Page>>,
    by_view: HashMap<ViewId, Uuid>,
    engine: EngineState,
    /// A start the user is waiting on (a download's or a retry's) keeps a panel up while the worker starts.
    show_start: bool,
    /// The page zoom every page shows at; `None` before the first settle (actual size).
    zoom: Option<f64>,
    scales: HashMap<Uuid, f64>,
    /// Where the browser profile and the saved store live.
    state_dir: Option<PathBuf>,
    /// The saved store's directories once the profile is read, and the store once the engine made it.
    saved_dirs: Option<(PathBuf, PathBuf)>,
    saved: Option<SessionId>,
    /// The in-memory store of each page that has one.
    ephemeral: HashMap<Uuid, SessionId>,
    /// The engine is emptying the saved store (upstream's `clearing`): no page may use it meanwhile.
    clearing: bool,
    /// Why the engine could not empty the saved store, kept for the poll that answers the clear.
    clear_failure: Option<String>,
    /// The page requests waiting on the core's answer, by the token the core is handed.
    replies: HashMap<u64, (Uuid, ReplyToken)>,
    next_reply: u64,
    /// The terminal's colors the pages are drawn in.
    colors: TerminalColors,
    poster: Option<Poster>,
    /// Where the engine's start goes from its thread: the pump [`init`] spawned.
    pump: Option<async_channel::Sender<StartStep>>,
    documents: Option<async_channel::Sender<DocumentLoad>>,
    /// Where a content replica's worker asks for a file of its origin's: the pump [`init`] spawned.
    replica_reads: Option<async_channel::Sender<ReplicaRead>>,
    /// Where a worker answers a scheme read with a document (a link page's file, a page's HTML file): the pump [`init`]
    /// spawned.
    linked_reads: Option<async_channel::Sender<(SchemeToken, Result<PageResource, String>)>>,
    /// How the pages shown here for another machine reach it: the core's page channels, or a test's stand-in.
    replica: Option<Rc<dyn ReplicaLink>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            pages: HashMap::new(),
            by_view: HashMap::new(),
            engine: EngineState::Idle,
            show_start: false,
            zoom: None,
            scales: HashMap::new(),
            state_dir: None,
            saved_dirs: None,
            saved: None,
            ephemeral: HashMap::new(),
            clearing: false,
            clear_failure: None,
            replies: HashMap::new(),
            next_reply: 0,
            colors: TerminalColors::default(),
            poster: None,
            pump: None,
            documents: None,
            replica_reads: None,
            linked_reads: None,
            replica: None,
        }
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

pub(super) fn page(id: Uuid) -> Option<Rc<Page>> {
    with(|registry| registry.pages.get(&id).cloned())
}

type DocumentLoad = (Uuid, u64, Result<super::documents::Built, String>);

/// A bounded read a content replica's worker asks the main thread for: the page, the file's path on its origin, the
/// read's cap and failures, and where the answer goes back to the worker.
type ReplicaRead = (
    Uuid,
    String,
    usize,
    ContentFailures,
    std::sync::mpsc::Sender<Result<Vec<u8>, String>>,
);

pub(super) fn read_document(id: Uuid, generation: u64, source: HtmlSource) {
    let Some(sender) = with(|registry| registry.documents.clone()) else {
        return;
    };
    std::thread::spawn(move || {
        let result = super::documents::read_page(&source);
        let _ = sender.send_blocking((id, generation, result));
    });
}

/// Builds content replica `id`'s document on a worker (`documents::build_replica_page`), its origin's files read
/// through the replica link on the main thread, each read waited for there; the document lands as a local page's does.
pub(super) fn read_replica_document(id: Uuid, generation: u64, path: String, content: ReplicaContent) {
    let (Some(documents), Some(reads)) = with(|registry| (registry.documents.clone(), registry.replica_reads.clone()))
    else {
        return;
    };
    std::thread::spawn(move || {
        let result = super::documents::build_replica_page(&path, content, &mut origin_reader(id, &reads));
        let _ = documents.send_blocking((id, generation, result));
    });
}

/// A worker's blocking read of replica `id`'s origin files, each handed to the main thread through `reads` and waited for.
fn origin_reader(
    id: Uuid,
    reads: &async_channel::Sender<ReplicaRead>,
) -> impl FnMut(&str, usize, ContentFailures) -> Result<Vec<u8>, String> + '_ {
    move |file: &str, limit: usize, failures: ContentFailures| {
        let unreadable = failures.unreadable.clone();
        let (answer, answered) = std::sync::mpsc::channel();
        if reads
            .send_blocking((id, file.to_owned(), limit, failures, answer))
            .is_err()
        {
            return Err(unreadable);
        }
        answered.recv().unwrap_or(Err(unreadable))
    }
}

/// Hands a content replica's read to its link; without one it fails as unreadable.
fn replica_read((page, path, limit, failures, answer): ReplicaRead) {
    let Some(link) = replica_link() else {
        let _ = answer.send(Err(failures.unreadable));
        return;
    };
    link.read(
        page,
        path,
        limit,
        failures,
        Box::new(move |result| {
            let _ = answer.send(result);
        }),
    );
}

pub(super) fn document_loaded(id: Uuid, generation: u64, result: Result<super::documents::Built, String>) {
    if let Some(page) = page(id) {
        page.document_loaded(generation, result);
    }
}

fn page_of_view(view: ViewId) -> Option<Rc<Page>> {
    with(|registry| {
        let id = registry.by_view.get(&view)?;
        registry.pages.get(id).cloned()
    })
}

/// The core's way to the pages (upstream's registry calls in `ControlServer+SessionActions.swift`).
struct PageHost;

impl HtmlHost for PageHost {
    fn web_views_unavailable(&self) -> Option<String> {
        super::sandbox::failure().or_else(|| with(|registry| engine_failure(registry)))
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
                    .clone()
                    .map_or(ClearProgress::Done, ClearProgress::Failed)
            }
        })
    }
}

fn engine_failure(registry: &Registry) -> Option<String> {
    match &registry.engine {
        EngineState::Failed(failure) => Some(failure.clone()),
        _ => None,
    }
}

/// Makes the registry the core's page host, its saved store kept under `state_dir`, its reports posted through
/// `poster` (upstream's `install` and `profile`).
pub fn install(core: &mut Core, state_dir: PathBuf, poster: Poster) {
    with(|registry| {
        registry.state_dir = Some(state_dir);
        registry.replica = Some(Rc::new(CoreLink(poster.clone())));
        registry.poster = Some(poster);
    });
    core.set_html_host(Box::new(PageHost));
}

/// Spawns the pump: it takes the engine's start from the start thread ([`engine`]), then dispatches the engine's events
/// on the main thread, and fails every page when the engine ends while the app runs.
pub fn init(cx: &mut App) {
    super::text_page::init(cx);
    let (documents, queue) = async_channel::unbounded::<DocumentLoad>();
    with(|registry| registry.documents = Some(documents));
    cx.spawn(async move |cx| {
        while let Ok((id, generation, result)) = queue.recv().await {
            cx.update(|_| document_loaded(id, generation, result));
        }
    })
    .detach();
    let (reads, asked) = async_channel::unbounded::<ReplicaRead>();
    with(|registry| registry.replica_reads = Some(reads));
    cx.spawn(async move |cx| {
        while let Ok(read) = asked.recv().await {
            cx.update(|_| replica_read(read));
        }
    })
    .detach();
    let (linked, answered) = async_channel::unbounded::<(SchemeToken, Result<PageResource, String>)>();
    with(|registry| registry.linked_reads = Some(linked));
    cx.spawn(async move |cx| {
        while let Ok((token, result)) = answered.recv().await {
            cx.update(|_| answer_resource(token, result));
        }
    })
    .detach();
    let (pump, steps) = async_channel::bounded::<StartStep>(1);
    with(|registry| registry.pump = Some(pump));
    cx.spawn(async move |cx| {
        // a retry starts the thread again, so the steps go on until an engine runs
        while let Ok(step) = steps.recv().await {
            let Some((events, host)) = cx.update(|cx| start_step(step, cx)) else {
                continue;
            };
            while let Ok(event) = events.recv().await {
                cx.update(|cx| dispatch(&event, cx));
            }
            let end = engine_end(ngterm_wpe_client::worker::app_is_quitting(), host.worker_end());
            cx.update(|_| engine_ended(end));
            return;
        }
    })
    .detach();
}

/// The engine once it runs; until then its start begins (once a window has drawn) on a thread of its own, and the
/// pages wait (module docs).
fn engine() -> Result<Rc<dyn Web>, String> {
    let current = with(|registry| match &registry.engine {
        EngineState::Running(web) => Some(Ok(Rc::clone(web))),
        EngineState::Failed(failure) => Some(Err(failure.clone())),
        EngineState::Starting => Some(Err(STARTING.to_owned())),
        EngineState::Downloading { .. } => Some(Err(DOWNLOADING.to_owned())),
        EngineState::Unavailable(_) => Some(Err(UNAVAILABLE.to_owned())),
        EngineState::Idle => None,
    });
    if let Some(current) = current {
        return current;
    }
    if let Some(failure) = super::sandbox::failure() {
        return Err(failure);
    }
    let caps = gpui_kit::dmabuf_import_caps().ok_or_else(|| NOT_READY.to_owned())?;
    let frames = match negotiate(Some(&caps)) {
        FrameSource::DmaBuf { render_node, formats } => FrameMode::DmaBuf(DmaBufTarget {
            render_node,
            formats: formats
                .into_iter()
                .map(|format| BufferFormat {
                    fourcc: format.fourcc,
                    modifiers: format.modifiers,
                })
                .collect(),
        }),
        // logged by `negotiate`, with the note that video is not supported in this mode
        FrameSource::Shm { .. } => FrameMode::Shm,
    };
    let config = HostConfig {
        frames,
        schemes: [GRANT_SCHEME, REPLICA_SCHEME, TEXT_SCHEME].map(str::to_owned).to_vec(),
    };
    let failed = |failure: String| {
        tracing::error!(failure);
        with(|registry| registry.engine = EngineState::Failed(failure.clone()));
        Err(failure)
    };
    let Some(pump) = with(|registry| registry.pump.clone()) else {
        return failed("the web engine has no event pump (html_overlay::init was not called)".to_owned());
    };
    let state_dir = with(|registry| registry.state_dir.clone())
        .unwrap_or_else(|| ngterm_core::paths::state_dir(&ngterm_core::paths::ProcessEnv));
    let spawned = std::thread::Builder::new().name("wpe-start".to_owned()).spawn(move || {
        let mut report = |step| {
            let _ = pump.send_blocking(step);
        };
        if let Some(started) = start_worker(&config, &state_dir, &mut report) {
            report(StartStep::Started(started));
        }
    });
    match spawned {
        Ok(_) => {
            with(|registry| registry.engine = EngineState::Starting);
            Err(STARTING.to_owned())
        }
        Err(err) => failed(format!("the web engine did not start: {err}")),
    }
}

/// Source probing, the download and filesystem access stay off the UI thread, alongside worker startup. `None` when
/// there is no engine, which `report` has been told.
fn start_worker(
    config: &HostConfig,
    state_dir: &std::path::Path,
    report: &mut dyn FnMut(StartStep),
) -> Option<Started> {
    use ngterm_wpe_client::{StartError, worker};
    if let Err(error) = worker::pin_worker() {
        return Some(Err(StartError::Worker(error)));
    }
    match engine_source(state_dir, report) {
        Ok(source) => Some(ngterm_wpe_client::Host::start_worker(config, &source)),
        Err(unavailable) => {
            report(StartStep::Unavailable(unavailable));
            None
        }
    }
}

/// Where the engine comes from, the runtime downloaded first when there is none.
fn engine_source(
    state_dir: &std::path::Path,
    report: &mut dyn FnMut(StartStep),
) -> Result<ngterm_wpe_client::EngineSource, Unavailable> {
    use ngterm_update::web_engine::{Resolution, Runtime};
    use ngterm_wpe_client::{EngineSource, worker};
    let runtime = Runtime::configured();
    match runtime.resolve(state_dir, worker::probe_system) {
        Resolution::System => Ok(EngineSource::System),
        Resolution::Runtime(directory) => Ok(EngineSource::Runtime(directory)),
        Resolution::NeedsDownload => match runtime.pins() {
            Ok(Some(pins)) => download_runtime(|progress| pins.download(state_dir, progress), report),
            Ok(None) => Err(Unavailable::not_installed(None)),
            Err(error) => Err(Unavailable::not_installed(Some(error.to_string()))),
        },
    }
}

/// Runs `download`, its progress reported at a pace the pages can draw.
fn download_runtime(
    download: impl FnOnce(&mut dyn FnMut(Progress)) -> Result<PathBuf, ngterm_update::Error>,
    report: &mut dyn FnMut(StartStep),
) -> Result<ngterm_wpe_client::EngineSource, Unavailable> {
    let mut throttle = Throttle::default();
    let directory = download(&mut |progress| {
        if throttle.due(progress, std::time::Instant::now()) {
            report(StartStep::Progress(progress));
        }
    })
    .map_err(|error| {
        tracing::warn!(%error, "the web engine download failed");
        Unavailable::download_failed(error.to_string())
    })?;
    report(StartStep::Installed);
    Ok(ngterm_wpe_client::EngineSource::Runtime(directory))
}

/// A step of the start thread, on the main thread: the waiting pages follow it. The engine's events, once it runs.
fn start_step(step: StartStep, cx: &mut App) -> Option<RunningEngine> {
    if let StartStep::Started(started) = step {
        return started_engine(started);
    }
    let on_its_way = with(|registry| {
        let on_its_way = start_pending(registry);
        if on_its_way {
            match step {
                StartStep::Progress(Progress { received, total }) => {
                    registry.engine = EngineState::Downloading { received, total };
                    registry.show_start = true;
                }
                StartStep::Installed => registry.engine = EngineState::Starting,
                StartStep::Unavailable(unavailable) => registry.engine = EngineState::Unavailable(unavailable),
                StartStep::Started(_) => {}
            }
        }
        on_its_way
    });
    if on_its_way {
        realize_waiting();
        refresh_waiting(cx);
    }
    None
}

/// Whether a start is under way, its thread's steps still awaited.
fn start_pending(registry: &Registry) -> bool {
    matches!(registry.engine, EngineState::Starting | EngineState::Downloading { .. })
}

/// What the pages waiting for the engine show now; `None` while they show nothing of it.
pub(super) fn engine_wait() -> Option<Wait> {
    with(|registry| match &registry.engine {
        EngineState::Downloading { received, total } => Some(Wait::Downloading {
            received: *received,
            total: *total,
        }),
        EngineState::Starting if registry.show_start => Some(Wait::Starting),
        EngineState::Unavailable(unavailable) => Some(Wait::Unavailable(unavailable.clone())),
        _ => None,
    })
}

/// Starts over after a failed download or once the user installed an engine; anything else ignores it.
pub(super) fn retry_engine(cx: &mut App) {
    let pages = with(|registry| {
        if !matches!(registry.engine, EngineState::Unavailable(_)) {
            return None;
        }
        registry.engine = EngineState::Idle;
        registry.show_start = true;
        Some(waiting_pages(registry))
    });
    let Some(pages) = pages else { return };
    for page in pages.iter().filter(|page| page.waits_for_engine()) {
        page.engine_retried();
    }
    realize_waiting();
    refresh_waiting(cx);
}

fn refresh_waiting(cx: &mut App) {
    for page in with(|registry| waiting_pages(registry)) {
        page.refresh(cx);
    }
}

fn waiting_pages(registry: &Registry) -> Vec<Rc<Page>> {
    registry
        .pages
        .values()
        .filter(|page| page.view_id().is_none() && page.web().is_none() && page.active())
        .cloned()
        .collect()
}

/// The start thread's outcome, on the main thread: the engine runs and the waiting pages are realized on it, or they
/// fail with its reason. A start that ends after the quit began is let go (its engine shut down off the main thread).
/// The engine's events, when it runs.
fn started_engine(started: Started) -> Option<RunningEngine> {
    let waited = with(|registry| start_pending(registry));
    match started {
        Ok((host, events)) if waited => {
            tracing::info!("the web engine worker started");
            let host = Arc::new(host);
            run_on(Rc::new(Engine(Arc::clone(&host))));
            Some((events, host))
        }
        Ok((host, _)) => {
            let _ = std::thread::Builder::new()
                .name("wpe-stop".to_owned())
                .spawn(move || host.shutdown());
            None
        }
        Err(err) if waited => {
            let failure = format!("the web engine did not start: {err}");
            tracing::error!(failure);
            with(|registry| registry.engine = EngineState::Failed(failure));
            // the waiting pages fail with it
            realize_waiting();
            None
        }
        Err(_) => None,
    }
}

/// The started engine `web` runs the pages: the ones waiting for it are realized on it.
fn run_on(web: Rc<dyn Web>) {
    with(|registry| registry.engine = EngineState::Running(web));
    realize_waiting();
}

/// Ends a start [`set_starting`] began with `web` as the engine (the unit tests' recorder).
#[cfg(test)]
pub(super) fn finish_start(web: Rc<dyn Web>) {
    run_on(web);
}

/// How the engine's worker ended, as the events' end shows it: the app's quit mark (`quitting`) wins over the
/// client's `end`, which a shutdown or a transport the client broke (a worker that stopped reading) leaves unknown.
pub(super) fn engine_end(quitting: bool, end: Option<WorkerEnd>) -> WorkerEnd {
    if quitting {
        WorkerEnd::AppQuit
    } else {
        end.unwrap_or(WorkerEnd::Failed)
    }
}

/// The engine's events ended. Past the quit's own shutdown, or at the app's quit, nothing follows. Otherwise the engine
/// is gone: every page fails, for good, and a store clear in flight reports the failure. Only a worker that died while
/// the app runs is an error; the system's SIGTERM or SIGHUP is the session's end.
pub(super) fn engine_ended(end: WorkerEnd) {
    let pages = with(|registry| {
        if !matches!(registry.engine, EngineState::Running(_)) {
            return None;
        }
        if matches!(end, WorkerEnd::Stopped | WorkerEnd::AppQuit) {
            tracing::info!("the web engine ended with the app's quit");
            return None;
        }
        registry.engine = EngineState::Failed(ENDED.to_owned());
        if registry.clearing {
            registry.clearing = false;
            registry.clear_failure = Some(ENDED.to_owned());
        }
        Some(registry.pages.values().cloned().collect::<Vec<_>>())
    });
    let Some(pages) = pages else { return };
    if end == WorkerEnd::System {
        tracing::info!("the web engine ended at the system's request");
    } else {
        tracing::error!("{ENDED}");
    }
    for page in pages {
        page.engine_failed(ENDED);
    }
}

/// Makes `page` wait for an engine in the state `wait` shows (the element's tests).
#[cfg(test)]
pub(super) fn wait_on_test_engine(page: &Page, wait: Wait) {
    page.forget_engine();
    with(|registry| {
        registry.show_start = true;
        registry.engine = match wait {
            Wait::Downloading { received, total } => EngineState::Downloading { received, total },
            Wait::Starting => EngineState::Starting,
            Wait::Unavailable(unavailable) => EngineState::Unavailable(unavailable),
        };
    });
}

/// Puts the engine back to starting, its start's outcome then given with [`started_engine`] (the unit tests).
#[cfg(test)]
pub(super) fn set_starting() -> impl FnOnce(Started) {
    with(|registry| registry.engine = EngineState::Starting);
    |started| {
        let _ = started_engine(started);
    }
}

/// Why pages are refused now, as the core is told (the unit tests).
#[cfg(test)]
pub(super) fn refusal() -> Option<String> {
    PageHost.web_views_unavailable()
}

/// Runs the pages against `web` instead of starting the engine (the unit tests' recorder).
#[cfg(test)]
pub(super) fn use_web(web: Rc<dyn Web>) {
    with(|registry| registry.engine = EngineState::Running(web));
}

/// Posts the pages' reports through `poster`, as [`install`] does, without making the registry a core's page host.
#[cfg(test)]
pub(super) fn use_poster(poster: Poster) {
    with(|registry| registry.poster = Some(poster));
}

/// Forgets every page and the engine (between unit tests on one thread).
#[cfg(test)]
pub(super) fn reset() {
    with(|registry| *registry = Registry::default());
}

/// Ends the engine at the quit: every page closes and the engine stops (a bounded wait); one that still starts is
/// killed.
pub fn shutdown() {
    let engine = with(|registry| {
        registry.pages.clear();
        registry.by_view.clear();
        std::mem::replace(
            &mut registry.engine,
            EngineState::Failed("the app is quitting".to_owned()),
        )
    });
    match engine {
        EngineState::Running(web) => web.shut_down(),
        EngineState::Starting | EngineState::Downloading { .. } => ngterm_wpe_client::worker::abandon_start(),
        _ => {}
    }
}

/// Realizes the pages that wait for the engine; a start that failed fails them.
pub(super) fn realize_waiting() {
    let mut waiting: Vec<Rc<Page>> = with(|registry| waiting_pages(registry));
    waiting.retain(|page| !page.fail_storage());
    if waiting.is_empty() {
        return;
    }
    let unavailable = with(|registry| match &registry.engine {
        EngineState::Unavailable(unavailable) => Some(unavailable.reason.clone()),
        _ => None,
    });
    if let Some(reason) = unavailable {
        for page in waiting {
            page.engine_unavailable(&reason);
        }
        return;
    }
    match engine() {
        Ok(web) => {
            for page in waiting {
                realize(&page, &web);
            }
        }
        Err(failure) if ![NOT_READY, STARTING, DOWNLOADING, UNAVAILABLE].contains(&failure.as_str()) => {
            for page in waiting {
                page.engine_failed(&failure);
            }
        }
        Err(_) => {}
    }
}

/// Makes page `page`'s engine page on `web`, on its store.
fn realize(page: &Rc<Page>, web: &Rc<dyn Web>) {
    let session = match page.storage() {
        Storage::Unavailable(_) => None,
        Storage::Saved => saved_session(web),
        Storage::Ephemeral => {
            let session = web.create_session(SessionSpec::Ephemeral);
            with(|registry| registry.ephemeral.insert(page.id(), session));
            Some(session)
        }
    };
    let zoom = zoom();
    page.realize(web, session, zoom);
}

/// Records that page `id`'s engine page is `view`.
pub(super) fn page_view_created(id: Uuid, view: ViewId) {
    with(|registry| registry.by_view.insert(view, id));
}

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
    let moved = page.element().is_some();
    let element = cx.new(|cx| PageView::new(Rc::clone(&page), window, cx));
    if moved {
        // the new element has no frame yet: the page draws one anew
        page.redraw();
    }
    realize_waiting();
    Some(element)
}

/// The page zoom every page shows at.
pub(super) fn zoom() -> f64 {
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

/// After a commit: the pages that left every slot release their engine pages (upstream's `release`), and every page
/// follows the page zoom setting (upstream's `setZoom`).
pub fn settle(core: &mut Core, cx: &mut App) {
    for id in core.take_released_pages() {
        let released = with(|registry| {
            let page = registry.pages.remove(&id)?;
            if let Some(view) = page.view_id() {
                registry.by_view.remove(&view);
            }
            let ephemeral = registry.ephemeral.remove(&id);
            Some((page, ephemeral))
        });
        if let Some((page, ephemeral)) = released {
            page.close(cx);
            if let (Some(session), Some(web)) = (ephemeral, page.web()) {
                web.drop_session(session);
            }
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

/// Every page follows the terminal's `colors` (upstream's `refreshThemes`, run on `.agtermAppearanceChanged`): its
/// panel is redrawn and a changed theme reaches its scripts. Call it after every config reload or theme change.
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
pub(super) fn navigate(id: Uuid, navigation: HtmlNavigation) -> Result<(), String> {
    let page = page(id).ok_or_else(|| errors::NOT_REALIZED.to_owned())?;
    // a page without its store never gets an engine page, yet it answers as upstream's page does
    if page.web().is_none() && !matches!(page.storage(), Storage::Unavailable(_)) {
        return Err(errors::NOT_REALIZED.to_owned());
    }
    page.navigate(navigation)
}

/// Puts page `id`'s address on the clipboard (upstream's `copyLink`).
pub(super) fn copy_link(id: Uuid, cx: &mut App) {
    if let Some(link) = page(id).and_then(|page| page.browser_url()) {
        cx.write_to_clipboard(ClipboardItem::new_string(link.as_str().to_owned()));
    }
}

/// Opens `uri` with the default web browser whatever its type, so a file shows as a page rather than going to the app
/// its type maps to (upstream's `SystemBrowser.open`); false when there is no browser.
pub(super) fn open_in_browser(uri: &str) -> bool {
    use gio::prelude::AppInfoExt as _;
    let Some(browser) = gio::AppInfo::default_for_uri_scheme("https") else {
        return false;
    };
    if let Err(err) = browser.launch_uris(&[uri], None::<&gio::AppLaunchContext>) {
        tracing::warn!(%err, "the web browser did not open the page");
    }
    true
}

// MARK: - browser stores

/// Why the saved store cannot be used, `None` when it can, reading the profile on first use (upstream's
/// `persistentStoreFailure`): kept under `<state>/browser/<profile id>/`, data and cache apart.
fn persistent_store_failure() -> Option<String> {
    let (known, clearing, state_dir) = with(|registry| {
        (
            registry.saved_dirs.is_some(),
            registry.clearing,
            registry.state_dir.clone(),
        )
    });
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
    let root = state_dir.join("browser").join(uuid_string(id));
    with(|registry| registry.saved_dirs = Some((root.join("data"), root.join("cache"))));
    None
}

/// The saved store on `web`, made on first use; `None` without its directories.
fn saved_session(web: &Rc<dyn Web>) -> Option<SessionId> {
    let (saved, dirs) = with(|registry| (registry.saved, registry.saved_dirs.clone()));
    if saved.is_some() {
        return saved;
    }
    let (data_dir, cache_dir) = dirs?;
    let session = web.create_session(SessionSpec::Persistent { data_dir, cache_dir });
    with(|registry| registry.saved = Some(session));
    Some(session)
}

/// Starts removing everything the saved store holds (upstream's `clearPersistentStore`): refused while a clear runs,
/// while a page built on the store is still registered (a soft-closed session's included, whose login would be written
/// back), and when the profile cannot be read; a profile never created has nothing to remove and is not created for
/// it. The engine empties the store asynchronously; [`HtmlHost::saved_store_clear`] runs until it is done and then
/// reports the engine's error, if any, until the next clear.
fn clear_saved_store() -> Result<StoreClear, String> {
    let (clearing, open, state_dir) = with(|registry| {
        let open = registry.pages.values().filter(|page| page.uses_saved_store()).count();
        (registry.clearing, open, registry.state_dir.clone())
    });
    let profile = state_dir.as_deref().map(BrowserProfile::new);
    if !profile::clear_check(clearing, open, profile.as_ref())? {
        return Ok(StoreClear::Nothing);
    }
    if let Some(failure) = persistent_store_failure() {
        return Err(failure);
    }
    let web = engine().map_err(|_| errors::PERSISTENT_UNAVAILABLE.to_owned())?;
    let session = saved_session(&web).ok_or_else(|| errors::PERSISTENT_UNAVAILABLE.to_owned())?;
    with(|registry| {
        registry.clearing = true;
        registry.clear_failure = None;
    });
    web.clear_session(session);
    Ok(StoreClear::Started)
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

// MARK: - the engine's events

/// One of the engine's events, on the main thread.
pub(super) fn dispatch(event: &Event, cx: &mut App) {
    match event {
        Event::Frame(frame) => to_element(frame.view, event, cx),
        Event::BuffersRemoved { view, .. } | Event::Cursor { view, .. } | Event::ImeCursorArea { view, .. } => {
            to_element(*view, event, cx);
        }
        Event::OptionMenu(menu) => to_element(menu.view, event, cx),
        Event::ContextMenu(menu) => to_element(menu.view, event, cx),
        Event::OptionMenuClosed { token } => option_menu_closed(*token, cx),
        Event::Load { view, .. }
        | Event::LoadFailed { view, .. }
        | Event::WebProcessTerminated { view, .. }
        | Event::Page { view, .. }
        | Event::CloseRequested { view }
        | Event::ViewFailed { view, .. }
        | Event::NetworkFilterFailed { view, .. } => to_page(*view, event, cx),
        Event::Policy(request) => match page_of_view(request.view) {
            Some(page) => page.event(event, cx),
            None => answer_with(|web| web.decide_policy(request.token, false)),
        },
        Event::ScriptMessage(message) => match page_of_view(message.view) {
            Some(page) => page.event(event, cx),
            None => answer_with(|web| web.reply_script_message(message.token, Err("page closed".to_owned()))),
        },
        Event::SchemeRequest(request) if policy::is_replica_uri(&request.uri) => serve_replica(request),
        Event::SchemeRequest(request) if request.uri.starts_with(TEXT_SCHEME) => serve_text(request),
        Event::SchemeRequest(request) => {
            let root = request.view.and_then(page_of_view).and_then(|page| page.grant_root());
            let response = if request.view.is_some() {
                policy::serve_granted(root.as_ref(), &request.uri)
            } else {
                SchemeResponse::Error {
                    kind: SchemeError::PermissionDenied,
                    message: policy::OUTSIDE_GRANT.to_owned(),
                }
            };
            answer_with(|web| web.finish_scheme_request(request.token, response));
        }
        Event::Clipboard { text, html } => {
            write_clipboard(text, html.as_deref(), cx);
            answer_with(|web| web.copy_taken());
        }
        Event::DownloadRefused { uri, .. } => tracing::info!(uri, "a page's download was refused"),
        Event::SessionCleared { result, .. } => with(|registry| {
            registry.clearing = false;
            registry.clear_failure = result.as_ref().err().cloned();
            if let Err(err) = result {
                tracing::warn!(err, "the web engine did not empty the saved browser store");
            }
        }),
    }
}

fn answer_with(answer: impl FnOnce(&dyn Web)) {
    let web = with(|registry| match &registry.engine {
        EngineState::Running(web) => Some(Rc::clone(web)),
        _ => None,
    });
    if let Some(web) = web {
        answer(web.as_ref());
    }
}

fn to_page(view: ViewId, event: &Event, cx: &mut App) {
    if let Some(page) = page_of_view(view) {
        page.event(event, cx);
    }
}

fn to_element(view: ViewId, event: &Event, cx: &mut App) {
    if let Some(element) = page_of_view(view).and_then(|page| page.element()) {
        element.update(cx, |element, cx| element.event(event, cx));
        return;
    }
    // a frame nobody shows still frees its buffer, a popup nobody shows closes
    if let Event::Frame(frame) = event {
        answer_with(|web| web.presenter()(frame.view, frame.buffer));
    }
    if let Event::OptionMenu(menu) = event {
        answer_with(|web| web.choose_option(menu.token, None));
    }
}

fn option_menu_closed(token: ngterm_wpe_client::MenuToken, cx: &mut App) {
    let elements: Vec<Entity<PageView>> =
        with(|registry| registry.pages.values().filter_map(|page| page.element()).collect());
    for element in elements {
        element.update(cx, |element, cx| element.menu_closed(token, cx));
    }
}

/// A page's copy reaches the desktop's clipboard, with its HTML as a terminal's copy has it.
fn write_clipboard(text: &str, html: Option<&str>, cx: &mut App) {
    let text = text.to_owned();
    match html {
        Some(html) => crate::terminal::write_html(ClipboardLocation::Standard, Some(text), html.to_owned(), cx),
        None => cx.write_to_clipboard(ClipboardItem::new_string(text)),
    }
}

// MARK: - page requests

/// Keeps the reply of a request of page `page` until its answer; the token names it.
pub(super) fn park(page: Uuid, reply: ReplyToken) -> u64 {
    with(|registry| {
        registry.next_reply += 1;
        let token = registry.next_reply;
        registry.replies.insert(token, (page, reply));
        token
    })
}

/// Takes the requests of page `page` that wait, when the document that sent them is gone.
pub(super) fn take_requests(page: Uuid) -> Vec<ReplyToken> {
    with(|registry| {
        let ended = registry.replies.extract_if(|_, (asker, _)| *asker == page);
        ended.map(|(_, (_, request))| request).collect()
    })
}

/// Answers the page request `token` with `response` (upstream's `HtmlOverlayBridge.reply`): its result as a JSON value,
/// or its error for a refused request. Whether the document that asked was there to take it.
#[must_use]
pub fn answer(token: u64, response: &Response) -> bool {
    finish(token, bridge::reply(response))
}

/// Rejects the page request `token` with `message`.
pub fn reject(token: u64, message: &str) {
    finish(token, Err(message.to_owned()));
}

/// Answers the page request `token` with a reply already shaped for the page: its result, or its rejection (a replica's
/// relayed request, whose reply came back from the machine that opened it).
pub fn answer_value(token: u64, answer: Result<serde_json::Value, String>) {
    finish(token, answer);
}

fn finish(token: u64, answer: Result<serde_json::Value, String>) -> bool {
    let Some((_, reply)) = with(|registry| registry.replies.remove(&token)) else {
        return false;
    };
    answer_with(|web| web.reply_script_message(reply, answer.map(|value| value.to_string())));
    true
}

// MARK: - pages shown for another machine

/// How a page shown here for another machine reaches that machine (upstream's `HtmlReplicaLink`): its files, read
/// through its `ngterm-page` scheme, and its bridge requests. The app's link goes through the core's page channel
/// ([`ngterm_core::Core::replica_fetch`], [`ngterm_core::Core::replica_bridge`]); a test installs its own
/// ([`set_replica_link`]).
pub trait ReplicaLink {
    /// Reads `path`, the file's path on the other machine, for replica `page`; answered with [`answer_resource`].
    fn fetch(&self, page: Uuid, path: String, token: SchemeToken);

    /// Relays the request replica `page`'s script sent, as the JSON it sent; answered with [`answer_value`] by `reply`.
    fn bridge(&self, page: Uuid, body: String, reply: u64);

    /// Reads `path`, the file's path on the other machine, for content replica `page` under `limit` bytes, its failures
    /// worded as `failures` says ([`ngterm_core::Core::replica_read`]); `answer` runs once.
    fn read(&self, page: Uuid, path: String, limit: usize, failures: ContentFailures, answer: ReadAnswer);
}

/// Where a content replica's read is answered, on the main thread.
pub type ReadAnswer = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;

/// The app's link: each call is a main-loop task on the core.
struct CoreLink(Poster);

impl ReplicaLink for CoreLink {
    fn fetch(&self, page: Uuid, path: String, token: SchemeToken) {
        post(&self.0, move |state: &mut AppState| {
            state
                .core
                .replica_fetch(page, &path, Box::new(move |result| answer_resource(token, result)));
            state.settle();
        });
    }

    fn bridge(&self, page: Uuid, body: String, reply: u64) {
        post(&self.0, move |state: &mut AppState| {
            state
                .core
                .replica_bridge(page, &body, Box::new(move |result| answer_value(reply, result)));
            state.settle();
        });
    }

    fn read(&self, page: Uuid, path: String, limit: usize, failures: ContentFailures, answer: ReadAnswer) {
        post(&self.0, move |state: &mut AppState| {
            state.core.replica_read(page, &path, limit, failures, answer);
            state.settle();
        });
    }
}

/// Makes `link` the way every page shown for another machine reaches it (the headless tests' stand-in origin).
pub fn set_replica_link(link: Rc<dyn ReplicaLink>) {
    with(|registry| registry.replica = Some(link));
}

fn replica_link() -> Option<Rc<dyn ReplicaLink>> {
    with(|registry| registry.replica.clone())
}

/// Answers the read `token` of a replica's file: its body whole, or the failure its load reports.
pub fn answer_resource(token: SchemeToken, result: Result<PageResource, String>) {
    let response = match result {
        Ok(resource) => SchemeResponse::Bytes {
            data: resource.body,
            mime: resource.mime_type,
        },
        Err(message) => SchemeResponse::Error {
            kind: SchemeError::Failed,
            message,
        },
    };
    answer_with(|web| web.finish_scheme_request(token, response));
}

/// A read of the replica scheme (upstream's `HtmlPageSchemeHandler`): served only for the replica page whose id the
/// address names as its host, from the file of that path on the machine that opened it; a read naming another page,
/// or from a page that is no replica, fails without reaching that machine. A Markdown link page's read is served
/// from this machine's file through its link grant instead ([`serve_linked`]), which judges the file again, and one
/// shown for another machine from that machine's file ([`serve_replica_linked`]), which that machine judges. An image
/// page's picture and a PDF page's file, local or another machine's, are served once from what the load staged
/// (`Page::serve_staged`).
fn serve_replica(request: &SchemeRequest) {
    let page = request.view.and_then(page_of_view);
    if let Some(page) = page.as_ref().filter(|page| page.serves_staged()) {
        let response = page.serve_staged(&request.uri);
        return answer_with(|web| web.finish_scheme_request(request.token, response));
    }
    if let Some((page, grant)) = page
        .as_ref()
        .and_then(|page| Some((page, page.overlay().markdown_links?)))
    {
        if matches!(page.overlay().source, HtmlSource::Replica { .. }) {
            let path = policy::replica_read(&request.uri, page.id(), &grant.root);
            return serve_replica_linked(request.token, page.id(), path);
        }
        let path = policy::markdown_link_read(&request.uri, page.id());
        return serve_linked(request.token, path, grant);
    }
    // a replica built here from its fetched bytes loads nothing through the scheme
    let path = page.as_ref().and_then(|page| match page.overlay().source {
        HtmlSource::Replica {
            path,
            content: ReplicaContent::Html,
        } => policy::replica_read(&request.uri, page.id(), &path),
        _ => None,
    });
    match (page, path, replica_link()) {
        (Some(page), Some(path), Some(link)) => link.fetch(page.id(), path, request.token),
        _ => answer_with(|web| {
            web.finish_scheme_request(
                request.token,
                SchemeResponse::Error {
                    kind: SchemeError::PermissionDenied,
                    message: policy::NOT_THIS_PAGE.to_owned(),
                },
            );
        }),
    }
}

/// Serves the document of a page that shows an HTML file's text, read again for each load on a worker; nothing else has
/// a text address.
fn serve_text(request: &SchemeRequest) {
    let token = request.token;
    let page = request
        .view
        .and_then(page_of_view)
        .filter(|page| policy::text_document(&request.uri, page.id()).is_some());
    let (Some(page), Some(answers), Some(reads)) = (
        page,
        with(|registry| registry.linked_reads.clone()),
        with(|registry| registry.replica_reads.clone()),
    ) else {
        return answer_resource(token, Err(policy::NOT_THIS_PAGE.to_owned()));
    };
    let (id, source) = (page.id(), page.overlay().source);
    std::thread::spawn(move || {
        let result = super::documents::html_text(&source, &mut origin_reader(id, &reads)).map(|html| PageResource {
            mime_type: "text/html; charset=utf-8".to_owned(),
            body: html.into_bytes(),
        });
        let _ = answers.send_blocking((token, result));
    });
}

/// Serves a link page's read of `path` (upstream's `MarkdownPageSource.linkSource`): the document built on a worker,
/// the grant judging the file again there, answered on the main thread; a read naming another page fails unread.
fn serve_linked(token: SchemeToken, path: Option<String>, grant: ngterm_core::html::markdown_page::MarkdownLinkGrant) {
    let Some(path) = path else {
        return answer_with(|web| {
            web.finish_scheme_request(
                token,
                SchemeResponse::Error {
                    kind: SchemeError::PermissionDenied,
                    message: policy::NOT_THIS_PAGE.to_owned(),
                },
            );
        });
    };
    let Some(answers) = with(|registry| registry.linked_reads.clone()) else {
        return;
    };
    std::thread::spawn(move || {
        let result = super::documents::read_linked(&path, &grant).map(|html| PageResource {
            mime_type: "text/html; charset=utf-8".to_owned(),
            body: html.into_bytes(),
        });
        let _ = answers.send_blocking((token, result));
    });
}

/// Serves a read of `path` by Markdown link page `page` shown for another machine (upstream's
/// `MarkdownPageSource.replicaLinkSource`): the file read there on a worker's behalf, where that machine judges it
/// against its grant, and built with its links kept; a read naming another page fails unread.
fn serve_replica_linked(token: SchemeToken, page: Uuid, path: Option<String>) {
    let (Some(path), Some(answers), Some(reads)) = (
        path,
        with(|registry| registry.linked_reads.clone()),
        with(|registry| registry.replica_reads.clone()),
    ) else {
        return answer_with(|web| {
            web.finish_scheme_request(
                token,
                SchemeResponse::Error {
                    kind: SchemeError::PermissionDenied,
                    message: policy::NOT_THIS_PAGE.to_owned(),
                },
            );
        });
    };
    std::thread::spawn(move || {
        let result =
            super::documents::build_replica_link(&path, &mut origin_reader(page, &reads)).map(|html| PageResource {
                mime_type: "text/html; charset=utf-8".to_owned(),
                body: html.into_bytes(),
            });
        let _ = answers.send_blocking((token, result));
    });
}

/// Relays replica `page`'s request through its link, answered by the parked `reply`; false when there is none.
pub(super) fn relay(page: Uuid, body: String, reply: u64) -> bool {
    match replica_link() {
        Some(link) => {
            link.bridge(page, body, reply);
            true
        }
        None => false,
    }
}

// MARK: - the keyboard

/// A key the app's interceptor hands on: the page holding `window`'s keyboard takes it (`PageView::key_down`).
/// Whether one did.
pub fn key_down(
    keystroke: &gpui_kit::Keystroke,
    stroke: &crate::terminal::input::KeyStroke,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(focused) = focused_element(window, cx) else {
        return false;
    };
    let element = focused.read(cx);
    if !element.focus().is_focused(window) {
        let page = Rc::clone(element.page());
        return super::panel::failure_key(&page.overlay(), stroke, page.poster(), cx);
    }
    let source = crate::terminal::input::current_source(keystroke);
    focused.update(cx, |element, cx| element.key_down(keystroke, stroke, &source, cx))
}

/// The page that holds `window`'s keyboard (upstream's `htmlPageOwnsKeys` with no session): focus inside a page's
/// element, never a page that merely covers the session while the terminal, the sidebar or the chrome has it.
#[must_use]
pub fn page_with_keyboard(window: &Window, cx: &App) -> Option<Uuid> {
    focused_element(window, cx).map(|element| element.read(cx).page().id())
}

/// Whether the page holding `window`'s keyboard is a diff page whose file list has it, which takes Ctrl-N and Ctrl-P
/// ahead of the app keymap (`keymap_dispatch`).
#[must_use]
pub fn file_list_holds_keyboard(window: &Window, cx: &App) -> bool {
    focused_element(window, cx)
        .is_some_and(|element| super::text_page::file_list_open(&element.read(cx).page().overlay()))
}

/// The element of the page holding `window`'s keyboard, itself or in the error text of its failure.
fn focused_element(window: &Window, cx: &App) -> Option<Entity<PageView>> {
    let elements: Vec<Entity<PageView>> =
        with(|registry| registry.pages.values().filter_map(|page| page.element()).collect());
    elements
        .into_iter()
        .find(|element| element.read(cx).focus().contains_focused(window, cx))
}

#[cfg(test)]
#[path = "registry_tests.rs"]
pub(super) mod tests;
