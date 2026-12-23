//! A text page's app side (upstream's `TextPageBridge.swift`), shared by the three web engines: it builds the page's
//! documents, takes the renderer's reports through one page handler ([`HANDLER`], registered in the renderer's world
//! only), makes the app's calls into that world ([`PageChannel::call`], which answer), hands the page the model's
//! search and wrap, and owns a log page's [`LogFollower`].
//!
//! A static text page reads its file off the main thread and keeps the text, so a theme change redraws without
//! reading it again; a shown page reopens where it was scrolled. A text page shown here for another machine runs the
//! same bridge, its text and a log's end read from that machine over the page's channel on a thread of their own
//! ([`Reads`], #978). A log page's documents are its follower's. Every
//! document carries the model's search (query, revision and the match shown), its wrap (`data-wrap`) and its build
//! generation (`data-load`).
//!
//! The renderer (`text.js`) posts `{ready}` once a new document can take updates, and its wrapper
//! (`documents::text_script`) then `{ready, load}` naming the build the document came from, which releases the pushes
//! held during that build: the search, the wrap, and a log page's follow state. `text.js` posts `{following, top}`
//! after a user scroll of a log page, `{search}` for a query typed into its field, `{report}` for the matches it
//! counted, `{wrap}` when its own toggle changed the wrap, which goes to the model, and, on a diff page, `{changes}`
//! with its count and current change, which a rebuild from the same text reopens on, and `{files}` with its file count
//! and the file in view, which goes to the model (#997), and `{expand}` when a JSON Lines page's own toggle asks for its
//! records laid out or not, which goes to the model; a model expand that differs from the built one rebuilds the page,
//! which reopens at the file line under its bar (#1028). A rebuild of a shown page reads the page's place first
//! (`ngtermTextNavigation`): its scroll offset, the file line under its bar, the search field's selection while it has
//! the keyboard, which the new document takes while it loads (`data-caret`), and, kept only when the text
//! is not read again, whether a picked change is still the step's origin and the file a pick or step keeps shown. A
//! log page holds its ticks while it reads that place (upstream's `prepare`). The
//! model's follow state reaches the follower on every apply ([`TextPage::apply`]), where a pause drops the reads in
//! flight and a resume ticks at once; a moved search revision is pushed to the renderer, marked typed when the page's
//! own field made it, so the echo never overwrites later typing; a model wrap that differs from the page's goes to the
//! renderer, so a control call crossing the page's toggle leaves both on the model's value.
//!
//! "On screen" is the page's `on_screen` as the registry applies it: the page's deck slot is in the window's tree and
//! not hidden (a hidden slot, a session in another tab or a pending close, a page moved out are all off screen). The
//! ticks run, one per [`LogFollower::interval`], only while the page follows and is on screen; they end when the page
//! leaves the screen or closes ([`TextPage::stop`]). The page's reads run off the main thread ([`Reads::off_main`]: on
//! the background executor for a local file, on a thread of their own for a replica) and land on the main thread,
//! which the app hands this module at its start ([`init`]).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::{Rc, Weak};

use gpui_kit::{App, AppContext as _, AsyncApp, Task};
use ngterm_app::documents::FileStamp;
use ngterm_app::log_follower::{DocumentStart, LogFollower, LogRead, LogSink, ReadResult, Reader, Update};
use ngterm_core::html::text_page::{
    self as core_text, Caret, PageState, SearchState, TextChanges, TextFiles, TextLogReport,
};
use ngterm_core::html::{
    ChangesAnswer, FilesAnswer, HtmlLoadState, HtmlOverlay, HtmlSource, ReplicaContent, SearchAnswer, SearchCount,
    SearchStep, errors,
};
use ngterm_core::remote::page_channel::ChannelFailure;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::state::{AppState, Poster, post};

/// The renderer's handler (`window.webkit.messageHandlers.ngtermTextPage`, upstream's `agtermTextPage`), in the
/// renderer's world.
pub(super) const HANDLER: &str = "ngtermTextPage";

/// Reads where a shown page is scrolled, with a diff page's step origin and kept file, so its rebuild reopens there
/// (upstream's `navigation`).
const NAVIGATION: &str = "ngtermTextNavigation()";

/// Moves the keyboard into the renderer's own search field.
const FOCUS_SEARCH: &str = "ngtermTextFocusSearch()";

/// The renderer's call that gives its search field back the keyboard and the selection a rebuild read (upstream's
/// `agtermTextRestoreSearch`), after a push that replaced the field's text.
fn restore_search_call(selection: Caret) -> String {
    call_of(
        "ngtermTextRestoreSearch",
        &[json!(selection.start), json!(selection.end)],
    )
}

/// What a call into the renderer's world answered: its value as JSON (`None` for `undefined`), or why it failed.
pub(super) type Answer = Result<Option<String>, String>;

/// The engine side of a text page, as each backend reaches it.
pub(super) trait PageChannel {
    /// Whether the page still holds its slot: a released page reads nothing.
    fn holds_slot(&self) -> bool;
    /// Loads `html` as the page's document.
    fn show_document(&self, html: String);
    /// Shows that the page's document could not be built.
    fn fail(&self, message: String);
    /// Evaluates `expression` in the renderer's world; its answer arrives on the channel, when the engine gives one.
    fn call(&self, expression: String) -> Option<async_channel::Receiver<Answer>>;
}

/// A report the renderer posted (upstream's `PageHandler`).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Message {
    /// A new document can take updates; `load` is the build it came from, which only the wrapper's report names.
    Ready { load: Option<u64> },
    /// The user scrolled a log page: whether it now sits at the bottom, and its offset.
    Following { following: bool, top: Option<f64> },
    /// A query typed into the page's own field, empty for a closed search.
    Search(String),
    /// What the page counted for `query` at `revision`.
    Report {
        revision: u64,
        query: String,
        count: SearchCount,
    },
    /// A diff page's count of changes and the one it is on.
    Changes(TextChanges),
    /// A diff page's count of files and the one in view.
    Files(TextFiles),
    /// A diff page's file list got the keyboard or lost it (`text-file-list.js`).
    FileList(bool),
    /// The page's own toggle wrapped its long lines or unwrapped them.
    Wrap(bool),
    /// A JSON Lines page's own toggle asked for its records laid out or shown as written.
    Expand(bool),
}

impl Message {
    /// The report `body` (a JSON object) carries; `None` for anything else.
    pub(super) fn parse(body: &str) -> Option<Self> {
        let body: Value = serde_json::from_str(body).ok()?;
        if body.get("ready").and_then(Value::as_bool) == Some(true) {
            return Some(Self::Ready {
                load: body.get("load").and_then(Value::as_u64),
            });
        }
        if let Some(query) = body.get("search").and_then(Value::as_str) {
            return Some(Self::Search(query.to_owned()));
        }
        if let Some(report) = body.get("report") {
            return Self::report(report);
        }
        if let Some(changes) = body.get("changes") {
            return changes_of(changes).map(Self::Changes);
        }
        if let Some(files) = body.get("files") {
            return files_of(files).map(Self::Files);
        }
        if let Some(open) = body.get("fileList").and_then(Value::as_bool) {
            return Some(Self::FileList(open));
        }
        if let Some(wrap) = body.get("wrap").and_then(Value::as_bool) {
            return Some(Self::Wrap(wrap));
        }
        if let Some(expand) = body.get("expand").and_then(Value::as_bool) {
            return Some(Self::Expand(expand));
        }
        let following = body.get("following")?.as_bool()?;
        Some(Self::Following {
            following,
            top: body.get("top").and_then(Value::as_f64),
        })
    }

    fn report(report: &Value) -> Option<Self> {
        let number = |name: &str| report.get(name).and_then(Value::as_u64);
        let count = |name: &str| number(name).and_then(|value| usize::try_from(value).ok());
        Some(Self::Report {
            revision: number("revision")?,
            query: report.get("query")?.as_str()?.to_owned(),
            count: SearchCount {
                matches: count("matches")?,
                current: count("current")?,
            },
        })
    }
}

/// The renderer's update call (upstream's `agtermTextUpdate`).
fn update_call(update: &Update) -> String {
    let arguments = [
        json!(update.text),
        json!(update.report.clipped),
        json!(update.report.waiting),
        json!(update.report.unreadable),
        json!(update.language),
        json!({
            "dropped": update.shift.dropped,
            "cut": update.shift.cut,
            "replaced": update.shift.replaced,
        }),
    ];
    call_of("ngtermTextUpdate", &arguments)
}

/// The renderer's follow call (upstream's `agtermTextSetFollowing`).
fn following_call(following: bool) -> String {
    format!("ngtermTextSetFollowing({following})")
}

/// The renderer's wrap call (upstream's `agtermTextSetWrap`).
fn wrap_call(wrap: bool) -> String {
    format!("ngtermTextSetWrap({wrap})")
}

/// The renderer's search call (upstream's `agtermTextSearchSet`): the model's query at `revision`, `typed` when the
/// page's own field made that revision.
fn search_call(search: &SearchState, typed: bool) -> String {
    call_of(
        "ngtermTextSearchSet",
        &[json!(search.query), json!(search.revision), json!(typed)],
    )
}

/// The renderer's step call (upstream's `agtermTextSearchStep`), which answers the count.
fn step_call(step: &SearchStep) -> String {
    call_of(
        "ngtermTextSearchStep",
        &[json!(step.forward), json!(step.query), json!(step.revision)],
    )
}

/// The count a step's answer carries: `{matches, current}`.
fn step_count(answer: &str) -> Option<SearchCount> {
    let value: Value = serde_json::from_str(answer).ok()?;
    let count = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
    };
    Some(SearchCount {
        matches: count("matches")?,
        current: count("current")?,
    })
}

/// The renderer's change step (upstream's `agtermTextChangeStep`), which answers the count and the change it reached.
fn change_step_call(forward: bool) -> String {
    call_of("ngtermTextChangeStep", &[json!(forward)])
}

/// A diff page's `{count, current}`.
fn changes_of(value: &Value) -> Option<TextChanges> {
    let number = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
    };
    Some(TextChanges {
        count: number("count")?,
        current: number("current")?,
    })
}

/// The renderer's file jump (upstream's `agtermTextFileGo`), which answers the file it reached.
fn file_go_call(target: &str) -> String {
    call_of("ngtermTextFileGo", &[json!(target)])
}

/// A diff page's `{count, current, path}`; `None` for a page with no files, which reports none (upstream's `files`).
fn files_of(value: &Value) -> Option<TextFiles> {
    let number = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
    };
    Some(TextFiles {
        count: number("count").filter(|count| *count > 0)?,
        current: number("current")?,
        path: value.get("path")?.as_str()?.to_owned(),
    })
}

/// Where a shown page was before its rebuild (upstream's `navigation`): its scroll offset, whether a picked change is
/// still the step's origin there, the file a pick or step keeps shown, from 1 and 0 for none, the file line under its
/// bar, from 0, and the search field's selection while it has the keyboard.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Place {
    top: f64,
    entered: bool,
    file: usize,
    line: usize,
    search: Option<Caret>,
}

impl Place {
    /// The place `ngtermTextNavigation` answered; `None` without a scroll offset.
    fn of(answer: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(answer).ok()?;
        let count = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_u64)
                .and_then(|count| usize::try_from(count).ok())
                .unwrap_or(0)
        };
        let focused = value.get("focused").and_then(Value::as_bool) == Some(true);
        let search = match (
            value.get("start").and_then(Value::as_u64),
            value.get("end").and_then(Value::as_u64),
        ) {
            (Some(start), Some(end)) if focused => Some(Caret { start, end }),
            _ => None,
        };
        Some(Self {
            top: value.get("top")?.as_f64()?,
            entered: value.get("entered").and_then(Value::as_bool).unwrap_or(false),
            file: count("file"),
            line: count("line"),
            search,
        })
    }
}

/// `function(arguments…)`, each argument as JSON, so a text stays data.
fn call_of(function: &str, arguments: &[Value]) -> String {
    let arguments: Vec<String> = arguments.iter().map(Value::to_string).collect();
    format!("{function}({})", arguments.join(","))
}

/// The search a page's documents start with: the model's query and revision, and the match it showed last.
fn search_state(overlay: &HtmlOverlay) -> SearchState {
    SearchState {
        query: overlay
            .text_search
            .as_ref()
            .map(|search| search.query.clone())
            .unwrap_or_default(),
        revision: overlay.search_revision,
        current: overlay.text_search.as_ref().map_or(0, |search| search.current),
    }
}

thread_local! {
    /// The app the reads and ticks run in, from [`init`].
    static APP: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
    /// The live bridges by page id, which the model's tasks and the control API reach.
    static BRIDGES: RefCell<HashMap<Uuid, Weak<TextPage>>> = RefCell::new(HashMap::new());
}

/// Hands the text pages the app their reads and ticks run in (each backend's registry `init`).
pub(super) fn init(cx: &App) {
    APP.with(|app| app.replace(Some(cx.to_async())));
}

fn app() -> Option<AsyncApp> {
    APP.with(|app| app.borrow().clone())
}

fn bridge(page: Uuid) -> Option<Rc<TextPage>> {
    BRIDGES.with_borrow(|bridges| bridges.get(&page).and_then(Weak::upgrade))
}

/// Whether diff page `overlay`'s file list has the keyboard, so Ctrl-N and Ctrl-P go to the list, not the app keymap. The
/// list of a page that failed is not what the user sees, and its document cannot report that it closed.
pub(super) fn file_list_open(overlay: &HtmlOverlay) -> bool {
    overlay.load_state != HtmlLoadState::Failed && bridge(overlay.id).is_some_and(|bridge| bridge.file_list.get())
}

/// Steps text page `page`'s search once (the core's `HtmlHost::step_text_search`); `None` while its renderer is not
/// up to take it.
pub(super) fn step(page: Uuid, step: &SearchStep) -> Option<SearchAnswer> {
    bridge(page)?.step(step)
}

/// Steps diff page `page` to its next or previous change once (the core's `HtmlHost::step_text_changes`); `None` while
/// its renderer is not up to take it.
pub(super) fn step_changes(page: Uuid, forward: bool) -> Option<ChangesAnswer> {
    bridge(page)?.step_changes(forward)
}

/// Moves diff page `page` to its file `target` once (the core's `HtmlHost::go_text_file`); `None` while its renderer is
/// not up to take it.
pub(super) fn go_file(page: Uuid, target: &str) -> Option<FilesAnswer> {
    bridge(page)?.go_file(target)
}

/// Moves the keyboard into text page `page`'s own search field (upstream's `focusSearch`), one of this machine's own or
/// one shown here for another; the deck gives the page's element the keyboard. False when `page` has no bridge here.
pub(crate) fn focus_search(page: Uuid) -> bool {
    let Some(bridge) = bridge(page) else {
        return false;
    };
    bridge.run(FOCUS_SEARCH.to_owned());
    true
}

/// Where a text page's text comes from (upstream's `TextPageBridge.Reads`): a file on this machine, or, for a page
/// shown here for another machine, that machine's file over the page's channel, the core answering on the main loop.
#[derive(Clone)]
enum Reads {
    Local,
    Replica(Poster),
}

impl Reads {
    /// The page's whole text, judged as a local file's would be. Blocking: a worker's.
    fn text(&self, page: Uuid, path: &str) -> Result<String, String> {
        let Self::Replica(poster) = self else {
            return ngterm_app::documents::load_text(std::path::Path::new(path));
        };
        let (limit, failures) = ngterm_app::documents::replica_read(ReplicaContent::Text { line: None }, path)
            .ok_or_else(|| errors::REMOTE_FILE.to_owned())?;
        let unreadable = failures.unreadable.clone();
        let (answer, answered) = std::sync::mpsc::channel();
        let file = path.to_owned();
        post(poster, move |state: &mut AppState| {
            let answer = Box::new(move |result| drop(answer.send(result)));
            state.core.replica_read(page, &file, limit, failures, answer);
            state.settle();
        });
        let bytes = answered.recv().unwrap_or(Err(unreadable))?;
        ngterm_app::documents::text_from_bytes(bytes, path)
    }

    /// The reader of a replica's log, whose end comes raw from the machine that opened it and is cut into lines here,
    /// so a log over the text cap still opens (upstream's `logTail` reader); `None` for a local page's file reads.
    fn log_reader(&self, page: Uuid) -> Option<Reader> {
        let Self::Replica(poster) = self else {
            return None;
        };
        let poster = poster.clone();
        Some(std::sync::Arc::new(
            move |path: &std::path::Path, tail: usize, stamp: Option<&FileStamp>| {
                let stamp = stamp.copied();
                let (answer, answered) = std::sync::mpsc::channel();
                post(&poster, move |state: &mut AppState| {
                    let answer = Box::new(move |result| drop(answer.send(result)));
                    state.core.replica_log_tail(page, stamp, answer);
                    state.settle();
                });
                match answered.recv() {
                    Ok(Ok(read)) => Ok(read.map(|read| ngterm_app::documents::log_read(&read, tail))),
                    // a read withdrawn here is no answer about the file, so it never marks the page waiting
                    Ok(Err(ChannelFailure::Cancelled)) => Ok(None),
                    _ => Err(format!("unreadable text file: {}", path.display())),
                }
            },
        ))
    }

    /// The page's text read on the calling thread, which is the main one (the unit tests, with no app): a replica's
    /// read would wait for the main loop this thread runs, so it fails as unreadable at once.
    fn text_in_place(&self, page: Uuid, path: &str) -> Result<String, String> {
        match self {
            Self::Local => self.text(page, path),
            Self::Replica(_) => Err(format!("unreadable text file: {path}")),
        }
    }

    /// Runs `work` off the main thread: on the background executor for a local file, on a thread of its own for a
    /// replica, whose read waits on the network.
    async fn off_main<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static, cx: &AsyncApp) -> Option<T> {
        if matches!(self, Self::Local) {
            return Some(cx.background_spawn(async move { work() }).await);
        }
        let (sender, done) = async_channel::bounded(1);
        std::thread::spawn(move || drop(sender.send_blocking(work())));
        done.recv().await.ok()
    }
}

/// A static text page's document state.
#[derive(Default)]
struct Static {
    /// The text shown, kept so a theme change redraws without reading the file again.
    text: RefCell<Option<String>>,
    /// Bumped by every document build and by [`TextPage::stop`], so a slow build cannot replace a newer one.
    load: Cell<u64>,
    /// From a build until its renderer reports ready; the ready report delivers the latest search and the wrap.
    pending: Cell<bool>,
    /// From a build until `text.js` itself reports ready, ahead of the wrapper's report: the reports it held while it
    /// set up follow that report at once, and the page being replaced can still report its scroll before it.
    replacing: Cell<bool>,
    /// A diff page's current change as it last reported it, from 1 and 0 for none: a rebuild from the same text reopens
    /// on it, and a fresh read starts over.
    change: Cell<usize>,
}

/// One text page's bridge.
pub(super) struct TextPage {
    id: Uuid,
    path: String,
    line: Option<i64>,
    poster: Poster,
    channel: Weak<dyn PageChannel>,
    /// A log page's follower; `None` on a static text page, whose documents [`Static`] tracks.
    follower: Option<RefCell<LogFollower>>,
    reads: Reads,
    page: Static,
    /// The model's search as last applied.
    search: RefCell<SearchState>,
    /// The wrap the page shows: last applied from the model, built with, or set by the page's own toggle.
    wrap: Cell<bool>,
    /// The page's own toggles posted to the model and not yet in it: until they are, an apply carries the model's
    /// older wrap, which must not undo them (upstream's model takes them in place).
    wrap_posts: Cell<u32>,
    /// The wrap the latest document was built with. Its renderer already shows it, and the page's own toggle can
    /// change it before the ready report arrives here, so the ready report pushes only a wrap that differs.
    built_wrap: Cell<bool>,
    /// The revisions the page's own field produced, so their pushes reach it as echoes and never overwrite its typing.
    typed: RefCell<BTreeSet<u64>>,
    /// The ticks while they run; dropping it ends them.
    ticks: RefCell<Option<Task<()>>>,
    /// A follow change the user's scroll made, posted to the model and not yet back in an apply: until it is, an
    /// apply carries the model's older value, which must not undo the scroll (upstream's model takes it in place).
    posted_following: Cell<Option<bool>>,
    /// The diff page's file list has the keyboard.
    file_list: Cell<bool>,
    /// The model's expand of a JSON Lines page, and the one the latest document was built with: they differ until a
    /// rebuild lays it out.
    expand: Cell<bool>,
    built_expand: Cell<bool>,
    /// The search revision the latest document was built with. Its field can take keys before the ready report arrives
    /// here, so the ready report pushes only a search that moved: an older one would undo that typing.
    built_search: Cell<u64>,
    /// The search field's selection the latest document was built with.
    restore_search: Cell<Option<Caret>>,
    me: Weak<TextPage>,
}

impl TextPage {
    /// The bridge of `overlay`'s page reached through `channel`; `None` for any page but a text page, one of this
    /// machine's own or one shown here for another.
    pub(super) fn new(overlay: &HtmlOverlay, channel: Weak<dyn PageChannel>, poster: &Poster) -> Option<Rc<Self>> {
        let (path, line, reads) = match &overlay.source {
            HtmlSource::Text { path, line } => (path, line, Reads::Local),
            HtmlSource::Replica {
                path,
                content: ReplicaContent::Text { line },
            } => (path, line, Reads::Replica(poster.clone())),
            _ => return None,
        };
        let follower = overlay.text_log.map(|log| {
            let following = overlay.log_state.map_or(log.follow, |state| state.following);
            let mut follower = LogFollower::new(path.clone(), log, following, super::documents::text_style());
            if let Some(reader) = reads.log_reader(overlay.id) {
                follower = follower.with_reader(reader);
            }
            // the page is off screen until its first apply
            follower.set_on_screen(false);
            RefCell::new(follower)
        });
        let page = Rc::new_cyclic(|me| Self {
            id: overlay.id,
            path: path.clone(),
            line: *line,
            poster: poster.clone(),
            channel,
            follower,
            reads,
            page: Static::default(),
            search: RefCell::new(search_state(overlay)),
            wrap: Cell::new(overlay.text_wrap),
            wrap_posts: Cell::new(0),
            built_wrap: Cell::new(overlay.text_wrap),
            typed: RefCell::new(BTreeSet::new()),
            ticks: RefCell::new(None),
            posted_following: Cell::new(None),
            file_list: Cell::new(false),
            expand: Cell::new(overlay.text_expand),
            built_expand: Cell::new(overlay.text_expand),
            built_search: Cell::new(overlay.search_revision),
            restore_search: Cell::new(None),
            me: me.clone(),
        });
        BRIDGES.with_borrow_mut(|bridges| bridges.insert(overlay.id, Rc::downgrade(&page)));
        Some(page)
    }

    /// Whether this is a log page, whose documents its follower builds.
    #[cfg(test)]
    pub(super) fn is_log(&self) -> bool {
        self.follower.is_some()
    }

    /// Builds the page's document from a fresh read, or from what it shows when `fresh` is false (a theme change); the
    /// search and the wrap ride the document, so a rebuild keeps the query, the current match and the wrap (upstream's
    /// `loadDocument`).
    pub(super) fn load_document(&self, fresh: bool) {
        // the new document's list starts closed, and the old one's field may never report losing the keyboard
        self.file_list.set(false);
        self.restore_search.set(None);
        let Some(follower) = &self.follower else {
            return self.load_static(fresh);
        };
        let load = follower.borrow_mut().hold_document();
        // a first build has no page to read; a later one reads the old page's search field first, with the ticks held,
        // so nothing replaces it before
        let place = (load > 1)
            .then(|| {
                let app = app()?;
                Some((app, self.channel.upgrade()?.call(NAVIGATION.to_owned())?))
            })
            .flatten();
        let Some((app, answer)) = place else {
            return self.build_log(load, fresh);
        };
        let me = self.me.clone();
        app.spawn(async move |_: &mut AsyncApp| {
            let place = answer.recv().await.ok().and_then(Result::ok).flatten();
            if let Some(page) = me.upgrade() {
                page.restore_search
                    .set(place.as_deref().and_then(Place::of).and_then(|place| place.search));
                page.build_log(load, fresh);
            }
        })
        .detach();
    }

    /// Goes on with log build `load`, which the follower drops once a newer build or the page's close overtook it.
    fn build_log(&self, load: u64, fresh: bool) {
        let Some(follower) = &self.follower else { return };
        let read = follower.borrow_mut().continue_document(load, fresh, &self.sink());
        if let Some(read) = read {
            self.run_read(read);
        }
    }

    /// A static page's build: the file read off the main thread ([`Reads::off_main`]) when `fresh` or never read, the
    /// scroll offset of a page already shown read first, so a reload or a theme change never moves the view.
    fn load_static(&self, fresh: bool) {
        let load = self.page.load.get().wrapping_add(1);
        self.page.load.set(load);
        self.page.pending.set(true);
        self.page.replacing.set(true);
        let shown = self.page.text.borrow().is_some();
        let read = (fresh || !shown).then(|| self.path.clone());
        if read.is_some() {
            // the file may now hold other changes; the old page can still step during the read, so the change the new
            // one opens on resets only after it
            let id = self.id;
            post(&self.poster, move |state: &mut AppState| {
                state.core.set_text_changes_report(id, None);
                state.core.set_text_files_report(id, None);
            });
        }
        let (id, reads) = (self.id, self.reads.clone());
        let Some(app) = app() else {
            // the unit tests: in place, with no offset to keep
            let read = read.map(|path| reads.text_in_place(id, &path));
            return self.build(load, read, None);
        };
        let place = shown
            .then(|| self.channel.upgrade()?.call(NAVIGATION.to_owned()))
            .flatten();
        let me = self.me.clone();
        app.spawn(async move |cx: &mut AsyncApp| {
            let place = match place {
                Some(answer) => answer.recv().await.ok().and_then(Result::ok).flatten(),
                None => None,
            };
            let mut place = place.as_deref().and_then(Place::of);
            if fresh && let Some(place) = place.as_mut() {
                // a pick or step on other text means nothing to the new one
                (place.entered, place.file) = (false, 0);
            }
            let read = match read {
                Some(path) => {
                    let reading = reads.clone();
                    let text = reads.off_main(move || reading.text(id, &path), cx).await;
                    Some(text.unwrap_or_else(|| Err(errors::REMOTE_FILE.to_owned())))
                }
                None => None,
            };
            if let Some(page) = me.upgrade() {
                page.build(load, read, place);
            }
        })
        .detach();
    }

    /// Shows build `load`'s document, unless a newer build or the page's close overtook it.
    fn build(&self, load: u64, read: Option<Result<String, String>>, place: Option<Place>) {
        if load != self.page.load.get() {
            return;
        }
        let Some(channel) = self.channel.upgrade() else { return };
        match read {
            Some(Err(failure)) => return channel.fail(failure),
            Some(Ok(text)) => {
                self.page.text.replace(Some(text));
                self.page.change.set(0);
            }
            None => {}
        }
        let text = self.page.text.borrow();
        let Some(text) = text.as_deref() else { return };
        let search = self.search.borrow();
        // the pixel offset belongs to the old layout, so a relayout reopens at the file line under the bar
        let top = place
            .filter(|_| self.expand.get() != self.built_expand.get())
            .map(|place| place.line);
        self.built_expand.set(self.expand.get());
        self.built_search.set(search.revision);
        self.restore_search.set(place.and_then(|place| place.search));
        let state = PageState {
            anchor: place.map(|place| place.top),
            load: Some(load),
            search: Some(&search),
            change: Some(self.page.change.get()),
            entered: place.is_some_and(|place| place.entered),
            file: place.map(|place| place.file),
            wrap: self.wrap.get(),
            expand: self.expand.get(),
            top,
            caret: self.restore_search.get(),
            ..PageState::default()
        };
        self.built_wrap.set(state.wrap);
        let style = super::documents::text_style();
        channel.show_document(core_text::html(
            text,
            core_text::language(&self.path),
            self.line,
            &style,
            &state,
        ));
    }

    /// Whether a document build waits for its renderer: nothing is pushed into it meanwhile.
    fn document_pending(&self) -> bool {
        self.follower
            .as_ref()
            .map_or(self.page.pending.get(), |follower| follower.borrow().document_pending())
    }

    /// Takes the model's latest value and whether the page is on screen (upstream's `apply` and `onScreen`): a log
    /// page's follow state, the wrap, the expand, which rebuilds the page, and a search whose revision moved.
    pub(super) fn apply(&self, overlay: &HtmlOverlay, on_screen: bool) {
        self.apply_following(overlay, on_screen);
        if self.wrap_posts.get() == 0 && overlay.text_wrap != self.wrap.get() {
            self.wrap.set(overlay.text_wrap);
            if !self.document_pending() {
                self.run(wrap_call(overlay.text_wrap));
            }
        }
        if overlay.text_expand != self.expand.get() {
            self.expand.set(overlay.text_expand);
            if !self.document_pending() {
                self.load_document(false);
            }
        }
        let next = search_state(overlay);
        let moved = next.revision != self.search.borrow().revision;
        self.search.replace(next);
        if moved && !self.document_pending() {
            self.push_search();
        }
    }

    fn apply_following(&self, overlay: &HtmlOverlay, on_screen: bool) {
        let Some(follower) = &self.follower else { return };
        {
            let mut follower = follower.borrow_mut();
            follower.set_on_screen(on_screen);
            let following = overlay.log_state.is_some_and(|state| state.following);
            match self.posted_following.get() {
                Some(posted) if posted != following => {}
                _ => {
                    self.posted_following.set(None);
                    follower.set_following(following, &self.sink());
                }
            }
        }
        self.update_ticks();
    }

    /// One report the renderer posted (`body`, its JSON).
    pub(super) fn message(&self, body: &str) {
        match Message::parse(body) {
            Some(Message::Ready { load: Some(load) }) => self.renderer_ready(load),
            Some(Message::Following { following, top }) => self.scrolled(following, top),
            Some(Message::Search(query)) => self.typed(query),
            Some(Message::Report { revision, query, count }) => {
                let id = self.id;
                post(&self.poster, move |state: &mut AppState| {
                    state.core.set_text_search_report(id, revision, &query, count);
                });
            }
            Some(Message::Changes(changes)) => self.changes(changes),
            Some(Message::Files(files)) => self.files_report(files),
            Some(Message::FileList(open)) => self.file_list.set(open && !self.page.replacing.get()),
            Some(Message::Wrap(wrap)) => self.wrapped(wrap),
            Some(Message::Expand(expand)) => self.expanded(expand),
            // `text.js`'s own ready report names no build: the wrapper's next one does
            Some(Message::Ready { load: None }) => self.page.replacing.set(false),
            None => {}
        }
    }

    /// The document built as `load` can take updates: the latest search goes to it, the wrap when it differs from the
    /// one the document was built with, and a log page's state.
    fn renderer_ready(&self, load: u64) {
        match &self.follower {
            Some(follower) => {
                let released = {
                    let mut follower = follower.borrow_mut();
                    let pending = follower.document_pending();
                    follower.renderer_ready(load, &self.sink());
                    pending && !follower.document_pending()
                };
                if released {
                    self.push_search_moved_in_build();
                    self.push_wrap_changed_in_build();
                }
                self.update_ticks();
            }
            None => {
                if self.page.pending.get() && load == self.page.load.get() {
                    self.page.pending.set(false);
                    self.push_search_moved_in_build();
                    self.push_wrap_changed_in_build();
                    // an expand that changed while this document was built still needs its own
                    if self.expand.get() != self.built_expand.get() {
                        self.load_document(false);
                    }
                }
            }
        }
    }

    /// Hands a ready renderer a search that moved during its build, and its field the selection that push took.
    fn push_search_moved_in_build(&self) {
        if self.search.borrow().revision == self.built_search.get() {
            return;
        }
        self.push_search();
        if let Some(selection) = self.restore_search.take() {
            self.run(restore_search_call(selection));
        }
    }

    /// Hands a ready renderer a wrap the model changed during its build. Upstream pushes the wrap at each ready report,
    /// but on `WebView2` that report can arrive after the user's first `w`, and the push then undid the page's toggle.
    fn push_wrap_changed_in_build(&self) {
        if self.wrap.get() != self.built_wrap.get() {
            self.run(wrap_call(self.wrap.get()));
        }
    }

    fn scrolled(&self, following: bool, top: Option<f64>) {
        let Some(follower) = &self.follower else { return };
        {
            let mut follower = follower.borrow_mut();
            let before = follower.following();
            follower.scrolled(following, top, &self.sink());
            if follower.following() != before {
                self.posted_following.set(Some(follower.following()));
            }
        }
        self.update_ticks();
    }

    /// A query typed into the page's field goes to the model; the revision it makes is marked typed before the apply
    /// that pushes it (upstream's `typed`).
    fn typed(&self, query: String) {
        let id = self.id;
        post(&self.poster, move |state: &mut AppState| {
            let Some(revision) = state.core.set_text_search_from_page(id, &query) else {
                return;
            };
            if let Some(page) = bridge(id) {
                page.typed.borrow_mut().insert(revision);
            }
            state.settle();
        });
    }

    /// The page's own toggle: the page already shows `wrap`, so the bridge takes it at once and the model after it
    /// (upstream's `wrapped`); a later model value that differs still reaches the page.
    fn wrapped(&self, wrap: bool) {
        self.wrap.set(wrap);
        self.wrap_posts.set(self.wrap_posts.get() + 1);
        let id = self.id;
        post(&self.poster, move |state: &mut AppState| {
            let changed = state.core.set_text_wrap_from_page(id, wrap);
            if let Some(page) = bridge(id) {
                page.wrap_posts.set(page.wrap_posts.get().saturating_sub(1));
            }
            if changed {
                state.settle();
            }
        });
    }

    /// A JSON Lines page's own toggle asks the model for the expand; the page shows it only after the rebuild the
    /// model's change starts through [`Self::apply`] (upstream's `expanded`).
    fn expanded(&self, expand: bool) {
        let id = self.id;
        post(&self.poster, move |state: &mut AppState| {
            if state.core.set_text_expand_from_page(id, expand) {
                state.settle();
            }
        });
    }

    /// Hands the renderer the model's search, marked typed when the page's own field made its revision.
    fn push_search(&self) {
        let search = self.search.borrow().clone();
        let typed = {
            let mut typed = self.typed.borrow_mut();
            let own = typed.contains(&search.revision);
            typed.retain(|revision| *revision > search.revision);
            own
        };
        self.run(search_call(&search, typed));
    }

    /// Steps the search once (upstream's `step`): the renderer applies the step's query first when it holds an older
    /// revision, and answers its count; `None` while a document build waits for its renderer.
    fn step(&self, step: &SearchStep) -> Option<SearchAnswer> {
        if self.document_pending() {
            return None;
        }
        let answer = self.channel.upgrade()?.call(step_call(step))?;
        let app = app()?;
        let (sender, counted) = std::sync::mpsc::channel();
        app.spawn(async move |_: &mut AsyncApp| {
            let count = answer.recv().await.ok().and_then(Result::ok).flatten();
            if let Some(count) = count.as_deref().and_then(step_count) {
                let _ = sender.send(count);
            }
        })
        .detach();
        Some(counted)
    }

    /// A diff page's report: the change a rebuild reopens on, and the model's read-back.
    fn changes(&self, changes: TextChanges) {
        self.page.change.set(changes.current);
        let id = self.id;
        post(&self.poster, move |state: &mut AppState| {
            state.core.set_text_changes_report(id, Some(changes));
        });
    }

    /// A diff page's file in view goes to the model; the page being replaced can still report its scroll, so a report
    /// before the new renderer's own ready report is dropped (upstream's `filesReport`).
    fn files_report(&self, files: TextFiles) {
        if self.page.replacing.get() {
            return;
        }
        let id = self.id;
        post(&self.poster, move |state: &mut AppState| {
            state.core.set_text_files_report(id, Some(files));
        });
    }

    /// Moves a diff page to one of its files (upstream's `goFile`): the renderer answers the file it reached, `None`
    /// for no such file; `None` while a document build waits for its renderer. The model takes the file before the
    /// answer reaches the caller.
    fn go_file(&self, target: &str) -> Option<FilesAnswer> {
        if self.document_pending() {
            return None;
        }
        let answer = self.channel.upgrade()?.call(file_go_call(target))?;
        let app = app()?;
        let (sender, reached) = std::sync::mpsc::channel();
        app.spawn(async move |_: &mut AsyncApp| {
            let value = answer.recv().await.ok().and_then(Result::ok).flatten();
            let Some(value) = value.and_then(|value| serde_json::from_str::<Value>(&value).ok()) else {
                return;
            };
            if value.is_object() {
                let _ = sender.send(files_of(&value));
            }
        })
        .detach();
        Some(reached)
    }

    /// Steps a diff page to its next or previous change (upstream's `stepChange`): the renderer answers its count and
    /// the change it reached; `None` while a document build waits for its renderer.
    fn step_changes(&self, forward: bool) -> Option<ChangesAnswer> {
        if self.document_pending() {
            return None;
        }
        let answer = self.channel.upgrade()?.call(change_step_call(forward))?;
        let app = app()?;
        let (sender, stepped) = std::sync::mpsc::channel();
        app.spawn(async move |_: &mut AsyncApp| {
            let value = answer.recv().await.ok().and_then(Result::ok).flatten();
            let changes = value
                .and_then(|value| serde_json::from_str::<Value>(&value).ok())
                .and_then(|value| changes_of(&value));
            if let Some(changes) = changes {
                let _ = sender.send(changes);
            }
        })
        .detach();
        Some(stepped)
    }

    /// Ends the ticks and drops every read and build in flight (the page closed).
    pub(super) fn stop(&self) {
        if let Some(follower) = &self.follower {
            follower.borrow_mut().stop();
        }
        self.page.load.set(self.page.load.get().wrapping_add(1));
        self.ticks.replace(None);
        BRIDGES.with_borrow_mut(|bridges| {
            if bridges.get(&self.id).is_some_and(|bridge| bridge.ptr_eq(&self.me)) {
                bridges.remove(&self.id);
            }
        });
    }

    /// Whether the ticks run.
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn ticking(&self) -> bool {
        self.ticks.borrow().is_some()
    }

    fn sink(&self) -> Sink<'_> {
        Sink {
            page: self,
            channel: self.channel.upgrade(),
        }
    }

    /// Runs `expression` in the renderer's world, its answer dropped.
    fn run(&self, expression: String) {
        if let Some(channel) = self.channel.upgrade() {
            drop(channel.call(expression));
        }
    }

    /// Starts the ticks when the follower wants them and they do not run, ticking at once; ends them when it no longer
    /// does (upstream's `updateLoop`).
    fn update_ticks(&self) {
        let Some(follower) = &self.follower else { return };
        let (run, interval) = {
            let follower = follower.borrow();
            (follower.wants_ticks(), follower.interval())
        };
        if run == self.ticks.borrow().is_some() {
            return;
        }
        self.ticks.replace(None);
        if !run {
            return;
        }
        let Some(app) = app() else { return };
        let (me, reads) = (self.me.clone(), self.reads.clone());
        let ticks = app.spawn(async move |cx: &mut AsyncApp| run_ticks(&me, &reads, interval, cx).await);
        self.ticks.replace(Some(ticks));
    }

    fn tick(&self) -> Option<LogRead> {
        self.follower.as_ref()?.borrow_mut().tick(&self.sink())
    }

    fn finish(&self, read: &LogRead, result: ReadResult) {
        if let Some(follower) = &self.follower {
            follower.borrow_mut().finish(read, result, &self.sink());
        }
    }

    /// Runs `read` off the main thread ([`Reads::off_main`]) and lands it here; with no app (the unit tests), in place.
    fn run_read(&self, read: LogRead) {
        let Some(app) = app() else {
            // the unit tests: in place, where a replica's read would wait for this thread's own main loop
            let result = match self.reads {
                Reads::Local => read.run(),
                Reads::Replica(_) => Err(format!("unreadable text file: {}", self.path)),
            };
            self.finish(&read, result);
            return;
        };
        let (me, reads) = (self.me.clone(), self.reads.clone());
        app.spawn(async move |cx: &mut AsyncApp| {
            let job = read.clone();
            let Some(result) = reads.off_main(move || job.run(), cx).await else {
                return;
            };
            if let Some(page) = me.upgrade() {
                page.finish(&read, result);
            }
        })
        .detach();
    }
}

/// Ticks `page` every `interval` until it is gone or the task is dropped, the first at once; each tick's read runs off
/// the main thread ([`Reads::off_main`]).
async fn run_ticks(page: &Weak<TextPage>, reads: &Reads, interval: std::time::Duration, cx: &mut AsyncApp) {
    while page.strong_count() > 0 {
        let read = page.upgrade().and_then(|page| page.tick());
        if let Some(read) = read {
            let job = read.clone();
            if let Some(result) = reads.off_main(move || job.run(), cx).await
                && let Some(page) = page.upgrade()
            {
                page.finish(&read, result);
            }
        }
        cx.background_executor().timer(interval).await;
    }
}

/// The follower's way to the page and the model.
struct Sink<'a> {
    page: &'a TextPage,
    channel: Option<Rc<dyn PageChannel>>,
}

impl Sink<'_> {
    fn run(&self, expression: String) {
        if let Some(channel) = &self.channel {
            drop(channel.call(expression));
        }
    }
}

impl LogSink for Sink<'_> {
    fn in_slot(&self) -> bool {
        self.channel.as_ref().is_some_and(|channel| channel.holds_slot())
    }

    fn report(&self, report: TextLogReport) {
        let id = self.page.id;
        post(&self.page.poster, move |state: &mut AppState| {
            state.core.set_text_log_report(id, report);
        });
    }

    fn following(&self, following: bool) {
        let id = self.page.id;
        post(&self.page.poster, move |state: &mut AppState| {
            if state.core.set_text_log_following_from_page(id, following) {
                state.settle();
            }
        });
    }

    fn start(&self) -> DocumentStart {
        let page = self.page;
        let search = page.search.borrow().clone();
        page.built_search.set(search.revision);
        page.built_wrap.set(page.wrap.get());
        DocumentStart {
            search,
            wrap: page.wrap.get(),
            caret: page.restore_search.get(),
        }
    }

    fn load(&self, html: String) {
        if let Some(channel) = &self.channel {
            channel.show_document(html);
        }
    }

    fn update(&self, update: &Update) {
        self.run(update_call(update));
    }

    fn set_following(&self, following: bool) {
        self.run(following_call(following));
    }
}

#[cfg(test)]
mod tests {
    use ngterm_app::log_follower::Shift;

    use super::*;

    /// Upstream's `PageHandler`: a ready report (the build it names optional), a scroll report (its offset optional), a
    /// typed query, a count, a diff page's changes, the page's own wrap, nothing else.
    #[test]
    fn the_renderer_reports_parse() {
        assert_eq!(Message::parse(r#"{"ready":true}"#), Some(Message::Ready { load: None }));
        assert_eq!(
            Message::parse(r#"{"ready":true,"load":3}"#),
            Some(Message::Ready { load: Some(3) })
        );
        assert_eq!(
            Message::parse(r#"{"following":false,"top":120.5}"#),
            Some(Message::Following {
                following: false,
                top: Some(120.5)
            })
        );
        assert_eq!(
            Message::parse(r#"{"following":true}"#),
            Some(Message::Following {
                following: true,
                top: None
            })
        );
        assert_eq!(Message::parse(r#"{"search":""}"#), Some(Message::Search(String::new())));
        assert_eq!(
            Message::parse(r#"{"report":{"revision":4,"query":"a","matches":3,"current":2}}"#),
            Some(Message::Report {
                revision: 4,
                query: "a".to_owned(),
                count: SearchCount { matches: 3, current: 2 },
            })
        );
        assert_eq!(
            Message::parse(r#"{"changes":{"count":2,"current":1}}"#),
            Some(Message::Changes(TextChanges { count: 2, current: 1 }))
        );
        assert_eq!(Message::parse(r#"{"wrap":true}"#), Some(Message::Wrap(true)));
        assert_eq!(Message::parse(r#"{"expand":true}"#), Some(Message::Expand(true)));
        assert_eq!(Message::parse(r#"{"expand":false}"#), Some(Message::Expand(false)));
        assert_eq!(Message::parse(r#"{"wrap":false}"#), Some(Message::Wrap(false)));
        for other in [
            r#"{"wrap":1}"#,
            r#"{"ready":false}"#,
            r#"{"search":1}"#,
            r#"{"changes":{"count":2}}"#,
            r#"{"report":{"revision":4,"matches":3,"current":2}}"#,
            "[]",
            "not json",
            r#"{"following":1}"#,
        ] {
            assert_eq!(Message::parse(other), None, "{other}");
        }
    }

    /// The calls carry their arguments as JSON, so the text stays data.
    #[test]
    fn the_calls_carry_their_arguments_as_json() {
        let update = Update {
            text: "a\"b\n</script>".to_owned(),
            report: TextLogReport {
                lines: 1,
                clipped: true,
                waiting: false,
                unreadable: true,
            },
            language: None,
            shift: Shift {
                dropped: 2,
                cut: true,
                replaced: false,
            },
        };
        assert_eq!(
            update_call(&update),
            r#"ngtermTextUpdate("a\"b\n</script>",true,false,true,null,{"dropped":2,"cut":true,"replaced":false})"#
        );
        assert_eq!(following_call(false), "ngtermTextSetFollowing(false)");
        let search = SearchState {
            query: "a\"</script>".to_owned(),
            revision: 3,
            current: 1,
        };
        assert_eq!(
            search_call(&search, true),
            r#"ngtermTextSearchSet("a\"</script>",3,true)"#
        );
        let step = SearchStep {
            forward: false,
            query: "b".to_owned(),
            revision: 2,
        };
        assert_eq!(step_call(&step), r#"ngtermTextSearchStep(false,"b",2)"#);
        assert_eq!(change_step_call(true), "ngtermTextChangeStep(true)");
        assert_eq!(wrap_call(true), "ngtermTextSetWrap(true)");
        assert_eq!(
            restore_search_call(Caret { start: 2, end: 7 }),
            "ngtermTextRestoreSearch(2,7)"
        );
    }

    /// A step answers the renderer's `{matches, current}`; anything else is no count.
    #[test]
    fn a_step_answer_carries_its_count() {
        assert_eq!(
            step_count(r#"{"matches":3,"current":1}"#),
            Some(SearchCount { matches: 3, current: 1 })
        );
        for other in ["null", r#"{"matches":3}"#, r#"{"matches":-1,"current":0}"#, "nope"] {
            assert_eq!(step_count(other), None, "{other}");
        }
    }

    // MARK: - a static page's documents and its search

    /// The engine's stand-in: every document, failure and call recorded; each call answered with `answer` when set.
    #[derive(Default)]
    struct Channel {
        documents: RefCell<Vec<String>>,
        failures: RefCell<Vec<String>>,
        calls: RefCell<Vec<String>>,
        answer: RefCell<Option<String>>,
    }

    impl PageChannel for Channel {
        fn holds_slot(&self) -> bool {
            true
        }
        fn show_document(&self, html: String) {
            self.documents.borrow_mut().push(html);
        }
        fn fail(&self, message: String) {
            self.failures.borrow_mut().push(message);
        }
        fn call(&self, expression: String) -> Option<async_channel::Receiver<Answer>> {
            self.calls.borrow_mut().push(expression);
            let (sender, answer) = async_channel::bounded(1);
            if let Some(value) = self.answer.borrow().clone() {
                let _ = sender.try_send(Ok(Some(value)));
            }
            Some(answer)
        }
    }

    impl Channel {
        fn take_calls(&self) -> Vec<String> {
            std::mem::take(&mut *self.calls.borrow_mut())
        }

        fn last_document(&self) -> String {
            self.documents.borrow().last().cloned().expect("a document")
        }
    }

    /// A static text page over `path` whose model holds `query` at `revision`, its bridge on `channel`.
    fn static_page(path: &std::path::Path, query: &str, revision: u64) -> (HtmlOverlay, Rc<Channel>, Rc<TextPage>) {
        let mut overlay = HtmlOverlay::new(
            HtmlSource::Text {
                path: path.to_string_lossy().into_owned(),
                line: Some(2),
            },
            ngterm_core::html::HtmlPageFlags::default(),
        );
        overlay.search_revision = revision;
        overlay.text_search = (!query.is_empty()).then(|| ngterm_core::html::text_page::TextSearch {
            query: query.to_owned(),
            matches: 3,
            current: 2,
        });
        let channel = Rc::new(Channel::default());
        let engine: Rc<dyn PageChannel> = channel.clone();
        let page = TextPage::new(&overlay, Rc::downgrade(&engine), &crate::state::detached_poster()).unwrap();
        (overlay, channel, page)
    }

    /// `overlay` with the model's query moved to `query` at `revision`.
    fn searched(overlay: &HtmlOverlay, query: &str, revision: u64) -> HtmlOverlay {
        let mut overlay = overlay.clone();
        overlay.search_revision = revision;
        overlay.text_search = Some(ngterm_core::html::text_page::TextSearch::new(query));
        overlay
    }

    /// The ready report the wrapper posts for `document`.
    fn ready(document: &str) -> String {
        let (_, rest) = document
            .split_once(" data-load=\"")
            .expect("a document names its build");
        format!(r#"{{"ready":true,"load":{}}}"#, rest.split_once('"').unwrap().0)
    }

    /// Upstream's `TextPageBridge.loadDocument` and `apply`: a static page's document carries the model's search and
    /// its build; the search goes to the renderer only once that build's renderer is ready, and then whenever its
    /// revision moves, marked typed for a revision the page's own field made.
    #[test]
    fn a_static_page_builds_with_its_search_and_pushes_it_once_ready() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\ntwo\n").unwrap();
        let (overlay, channel, page) = static_page(&path, "two", 1);
        assert!(!page.is_log());
        page.load_document(true);
        let built = channel.last_document();
        assert!(
            built.contains(
                " hidden data-revision=\"1\" data-query=\"two\" data-current=\"2\" data-line=\"2\" data-load=\"1\">one\ntwo\n</div>"
            ),
            "{built}"
        );
        page.apply(&searched(&overlay, "tw", 2), true);
        assert!(
            channel.take_calls().is_empty(),
            "nothing goes into a document still loading"
        );
        page.message(r#"{"ready":true}"#);
        page.message(r#"{"ready":true,"load":7}"#);
        assert!(
            channel.take_calls().is_empty(),
            "another build's report releases nothing"
        );
        page.message(&ready(&built));
        assert_eq!(
            channel.take_calls(),
            [r#"ngtermTextSearchSet("tw",2,false)"#],
            "the wrap the document carries is not pushed again"
        );
        page.apply(&searched(&overlay, "tw", 2), true);
        assert!(
            channel.take_calls().is_empty(),
            "an unmoved revision is not pushed again"
        );
        page.typed.borrow_mut().extend([3, 5]);
        page.apply(&searched(&overlay, "t", 3), true);
        assert_eq!(channel.take_calls(), [r#"ngtermTextSearchSet("t",3,true)"#]);
        assert_eq!(*page.typed.borrow(), BTreeSet::from([5]), "older typed revisions go");
        page.apply(&searched(&overlay, "x", 4), true);
        assert_eq!(channel.take_calls(), [r#"ngtermTextSearchSet("x",4,false)"#]);
        page.load_document(false);
        page.message(&ready(&channel.last_document()));
        assert!(
            channel.take_calls().is_empty(),
            "a rebuild carries the moved search, which is not pushed again"
        );
        page.stop();
        assert!(bridge(overlay.id).is_none(), "a stopped page leaves the bridges");
    }

    /// `overlay` with the model's wrap at `wrap`.
    fn wrapped(overlay: &HtmlOverlay, wrap: bool) -> HtmlOverlay {
        let mut overlay = overlay.clone();
        overlay.text_wrap = wrap;
        overlay
    }

    /// Upstream's `TextPageBridge.apply` and `loadDocument` with `wrap`: a page opens with the model's wrap, which its
    /// renderer gets once ready; a model change waits for a build in flight, which carries it, and else goes to the
    /// renderer at once; a rebuild keeps the wrap.
    #[test]
    fn a_static_page_builds_with_the_models_wrap_and_pushes_each_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\n").unwrap();
        let (overlay, _, _) = static_page(&path, "", 0);
        let overlay = wrapped(&overlay, true);
        let channel = Rc::new(Channel::default());
        let engine: Rc<dyn PageChannel> = channel.clone();
        let page = TextPage::new(&overlay, Rc::downgrade(&engine), &crate::state::detached_poster()).unwrap();
        page.load_document(true);
        let built = channel.last_document();
        assert!(built.contains(" data-line=\"2\" data-wrap data-load=\"1\">"), "{built}");

        page.apply(&wrapped(&overlay, false), true);
        assert!(
            channel.take_calls().is_empty(),
            "nothing goes into a document still loading"
        );
        page.message(&ready(&built));
        assert_eq!(
            channel.take_calls(),
            ["ngtermTextSetWrap(false)"],
            "the search the document carries is not pushed again"
        );
        page.apply(&wrapped(&overlay, false), true);
        assert!(channel.take_calls().is_empty(), "an unchanged wrap is not pushed again");
        page.apply(&wrapped(&overlay, true), true);
        assert_eq!(channel.take_calls(), ["ngtermTextSetWrap(true)"]);
        page.load_document(false);
        assert!(
            channel.last_document().contains(" data-wrap "),
            "a rebuild keeps the wrap"
        );
    }

    /// Upstream's `TextPageBridge.wrapped`: the page's own toggle is the bridge's at once, so an apply that still
    /// carries the model's older wrap does not undo it while the toggle's write to the model is on its way.
    #[test]
    fn the_pages_own_toggle_is_not_undone_by_an_older_model_wrap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\n").unwrap();
        let (overlay, channel, page) = static_page(&path, "", 0);
        page.load_document(true);
        page.message(&ready(&channel.last_document()));
        channel.take_calls();

        page.message(r#"{"wrap":true}"#);
        page.apply(&overlay, true);
        assert!(
            channel.take_calls().is_empty(),
            "the toggle's write is still on its way"
        );
        page.load_document(false);
        assert!(
            channel.last_document().contains(" data-wrap "),
            "a rebuild shows the toggle's wrap"
        );
    }

    /// A log page's rebuild carries the wrap the model holds then, and a model change during that build reaches the
    /// ready renderer, though it matches the wrap of the page's first build.
    #[test]
    fn a_log_page_pushes_a_wrap_changed_during_its_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.log");
        std::fs::write(&path, "one\n").unwrap();
        let (overlay, _, _) = static_page(&path, "", 0);
        let log = ngterm_core::html::text_page::TextLog {
            tail: 100,
            follow: false,
        };
        let overlay = overlay.with_text_log(Some(log));
        let channel = Rc::new(Channel::default());
        let engine: Rc<dyn PageChannel> = channel.clone();
        let page = TextPage::new(&overlay, Rc::downgrade(&engine), &crate::state::detached_poster()).unwrap();
        assert!(page.is_log());
        page.load_document(true);
        page.message(&ready(&channel.last_document()));
        page.apply(&wrapped(&overlay, true), true);
        assert!(channel.take_calls().contains(&"ngtermTextSetWrap(true)".to_owned()));

        page.load_document(false);
        let rebuilt = channel.last_document();
        assert!(rebuilt.contains(" data-wrap "), "{rebuilt}");
        page.apply(&wrapped(&overlay, false), true);
        assert!(
            channel.take_calls().is_empty(),
            "nothing goes into a document still loading"
        );
        page.message(&ready(&rebuilt));
        assert!(
            channel.take_calls().contains(&"ngtermTextSetWrap(false)".to_owned()),
            "the wrap the model set during the build reaches the renderer"
        );
    }

    /// A static page whose file cannot be read shows the probe's failure.
    #[test]
    fn a_static_page_that_cannot_be_read_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blob.txt");
        std::fs::write(&path, b"a\0b").unwrap();
        let (_, channel, page) = static_page(&path, "", 0);
        page.load_document(true);
        assert!(channel.documents.borrow().is_empty());
        assert_eq!(
            *channel.failures.borrow(),
            [format!("not a UTF-8 text file: {}", path.display())]
        );
    }

    /// Upstream's `step` and `loadDocument(fresh: false)`, on the app's executor: a step goes to the ready renderer and
    /// answers its count, and is refused while a build waits; a rebuild reopens where the page was scrolled from the
    /// text it keeps, never reading the file again.
    #[gpui_kit::test]
    fn a_step_answers_the_renderers_count_and_a_rebuild_keeps_the_view(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| init(cx));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\ntwo\n").unwrap();
        let (overlay, channel, page) = static_page(&path, "o", 1);
        page.load_document(true);
        cx.run_until_parked();
        let built = channel.last_document();
        let request = SearchStep {
            forward: true,
            query: "o".to_owned(),
            revision: 1,
        };
        assert!(step(overlay.id, &request).is_none(), "the build waits for its renderer");
        page.message(&ready(&built));
        channel.take_calls();
        channel.answer.replace(Some(r#"{"matches":2,"current":2}"#.to_owned()));
        let answer = step(overlay.id, &request).expect("a ready renderer takes the step");
        cx.run_until_parked();
        assert_eq!(answer.try_recv(), Ok(SearchCount { matches: 2, current: 2 }));
        assert_eq!(channel.take_calls(), [r#"ngtermTextSearchStep(true,"o",1)"#]);

        std::fs::remove_file(&path).unwrap();
        channel
            .answer
            .replace(Some(r#"{"top":120,"entered":false,"file":0}"#.to_owned()));
        page.load_document(false);
        cx.run_until_parked();
        assert_eq!(channel.take_calls(), [NAVIGATION]);
        let rebuilt = channel.last_document();
        assert!(
            rebuilt.contains(
                " data-revision=\"1\" data-query=\"o\" data-current=\"2\" data-line=\"2\" data-anchor=\"120.0\""
            ) && rebuilt.contains(">one\ntwo\n</div>"),
            "{rebuilt}"
        );
        assert!(channel.failures.borrow().is_empty(), "the kept text, not a read");
        assert!(focus_search(overlay.id));
        assert_eq!(channel.take_calls(), ["ngtermTextFocusSearch()"]);
    }

    /// Upstream's `TextPageBridge(for:reads:)` on a replica: a text page shown here for another machine runs the bridge,
    /// so Find reaches its field as a local page's; with no app its read of that machine's text fails at once instead
    /// of waiting on its own thread; a replica of another kind has no bridge.
    #[test]
    fn a_text_replica_runs_the_bridge_and_reads_from_its_origin() {
        let replica = |content| {
            HtmlOverlay::new(
                HtmlSource::Replica {
                    path: "/o/main.go".to_owned(),
                    content,
                },
                ngterm_core::html::HtmlPageFlags::default(),
            )
        };
        let channel = Rc::new(Channel::default());
        let engine: Rc<dyn PageChannel> = channel.clone();
        let poster = crate::state::detached_poster();
        let text = replica(ReplicaContent::Text { line: None });
        let page = TextPage::new(&text, Rc::downgrade(&engine), &poster).expect("a text replica's bridge");
        assert!(focus_search(text.id));
        assert_eq!(channel.take_calls(), ["ngtermTextFocusSearch()"]);
        page.load_document(true);
        assert!(channel.documents.borrow().is_empty());
        assert_eq!(*channel.failures.borrow(), ["unreadable text file: /o/main.go"]);

        for other in [ReplicaContent::Markdown, ReplicaContent::Html] {
            assert!(TextPage::new(&replica(other), Rc::downgrade(&engine), &poster).is_none());
        }
    }

    // MARK: - a diff page's changes

    const DIFF: &str = "--- a/x.go\n+++ b/x.go\n@@ -1 +1 @@\n-a\n+b\n";

    /// Upstream's `TextPageBridge.changesReport` and `loadDocument`: a diff page is marked with its files' languages; a
    /// rebuild from the same text reopens on the change the page last reported, and a fresh read starts over.
    #[test]
    fn a_diff_page_reopens_on_its_change_until_a_fresh_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("change.diff");
        std::fs::write(&path, DIFF).unwrap();
        let (_, channel, page) = static_page(&path, "", 0);
        page.load_document(true);
        let built = channel.last_document();
        assert!(
            built.contains(
                " hidden data-diff data-files=\"{&quot;a/x.go&quot;:&quot;go&quot;,&quot;b/x.go&quot;:&quot;go&quot;}\""
            ),
            "{built}"
        );
        assert!(!built.contains("data-change"), "{built}");
        page.message(r#"{"changes":{"count":1,"current":1}}"#);
        page.load_document(false);
        assert!(channel.last_document().contains(" data-diff data-change=\"1\""));
        page.load_document(true);
        assert!(!channel.last_document().contains("data-change"));
    }

    /// Upstream's `stepChange`, on the app's executor: refused while a build waits; once the renderer is up, a step
    /// answers its count and the change it reached.
    #[gpui_kit::test]
    fn a_change_step_answers_the_renderers_count(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| init(cx));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("change.patch");
        std::fs::write(&path, DIFF).unwrap();
        let (overlay, channel, page) = static_page(&path, "", 0);
        page.load_document(true);
        cx.run_until_parked();
        assert!(
            step_changes(overlay.id, true).is_none(),
            "the build waits for its renderer"
        );
        page.message(&ready(&channel.last_document()));
        channel.take_calls();
        channel.answer.replace(Some(r#"{"count":2,"current":2}"#.to_owned()));
        let answer = step_changes(overlay.id, false).expect("a ready renderer takes the step");
        cx.run_until_parked();
        assert_eq!(answer.try_recv(), Ok(TextChanges { count: 2, current: 2 }));
        assert_eq!(channel.take_calls(), ["ngtermTextChangeStep(false)"]);
        channel.answer.replace(Some("null".to_owned()));
        let unanswered = step_changes(overlay.id, true).expect("taken");
        cx.run_until_parked();
        assert!(unanswered.try_recv().is_err(), "no count, no answer");
    }

    // MARK: - a diff page's files

    const FILES_DIFF: &str = "diff --git a/a.go b/a.go\n--- a/a.go\n+++ b/a.go\n@@ -1 +1 @@\n-a\n+b\n\
                              diff --git a/b.go b/b.go\n--- a/b.go\n+++ b/b.go\n@@ -1 +1 @@\n-c\n+d\n";

    /// Upstream's `PageHandler` files arm and `files`: a report names a count, the file in view and its path; a page
    /// with no files reports none.
    #[test]
    fn a_files_report_carries_the_file_in_view() {
        assert_eq!(
            Message::parse(r#"{"files":{"count":4,"current":2,"path":"b.go"}}"#),
            Some(Message::Files(TextFiles {
                count: 4,
                current: 2,
                path: "b.go".to_owned(),
            }))
        );
        for body in [
            r#"{"files":{"count":0,"current":0,"path":""}}"#,
            r#"{"files":{"count":2,"current":1}}"#,
        ] {
            assert_eq!(Message::parse(body), None, "{body}");
        }
        assert_eq!(file_go_call("say \"hi\""), r#"ngtermTextFileGo("say \"hi\"")"#);
    }

    /// `text-file-list.js`'s reports: the list holds the keyboard from its field's focus to its blur, never from the page
    /// being replaced, and a rebuilt or closed page has none open.
    #[test]
    fn a_file_list_holds_the_keyboard_until_it_reports_losing_it_or_the_page_rebuilds() {
        let overlay = HtmlOverlay::new(
            HtmlSource::Text {
                path: "/nonexistent/two.diff".to_owned(),
                line: None,
            },
            ngterm_core::html::HtmlPageFlags::default(),
        );
        let model = crate::html_overlay::test_model::Model::new(&overlay);
        let channel = Rc::new(Channel::default());
        let engine: Rc<dyn PageChannel> = channel.clone();
        let page = TextPage::new(&overlay, Rc::downgrade(&engine), &model.poster()).unwrap();
        let open = || file_list_open(&overlay);
        page.load_document(true);
        page.message(r#"{"fileList":true}"#);
        assert!(!open(), "the page being replaced reports no open list");
        page.message(r#"{"ready":true}"#);
        page.message(r#"{"fileList":true}"#);
        assert!(open());
        page.message(r#"{"fileList":false}"#);
        assert!(!open());
        page.message(r#"{"fileList":true}"#);
        page.load_document(false);
        assert!(!open(), "a rebuilt page's list starts closed");
        page.message(r#"{"ready":true}"#);
        page.message(r#"{"fileList":true}"#);
        drop(page);
        assert!(!open(), "a closed page has no list");
    }

    /// Upstream's `filesReport`: the model takes the file in view only after the new renderer's own ready report, so
    /// the page being replaced cannot report its file over the new one.
    #[test]
    fn a_files_report_reaches_the_model_only_from_the_new_renderer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("two.diff");
        std::fs::write(&path, FILES_DIFF).unwrap();
        let overlay = HtmlOverlay::new(
            HtmlSource::Text {
                path: path.to_string_lossy().into_owned(),
                line: None,
            },
            ngterm_core::html::HtmlPageFlags::default(),
        );
        let mut model = crate::html_overlay::test_model::Model::new(&overlay);
        let channel = Rc::new(Channel::default());
        let engine: Rc<dyn PageChannel> = channel.clone();
        let page = TextPage::new(&overlay, Rc::downgrade(&engine), &model.poster()).unwrap();
        page.load_document(true);
        page.message(r#"{"files":{"count":2,"current":1,"path":"a.go"}}"#);
        model.drain();
        assert_eq!(model.overlay().text_files, None, "the old page's report is dropped");
        page.message(r#"{"ready":true}"#);
        page.message(r#"{"files":{"count":2,"current":2,"path":"b.go"}}"#);
        model.drain();
        assert_eq!(
            model.overlay().text_files,
            Some(TextFiles {
                count: 2,
                current: 2,
                path: "b.go".to_owned(),
            })
        );
        page.message("not json");
        assert_eq!(model.pending(), 0, "an unknown report posts nothing");
        page.load_document(false);
        model.drain();
        assert!(
            model.overlay().text_files.is_some(),
            "a rebuild from the same text keeps the file in view"
        );
        page.load_document(true);
        model.drain();
        assert_eq!(model.overlay().text_files, None, "a fresh read clears the file in view");
    }

    /// Upstream's `navigation`: the place a rebuild reopens at, which needs a scroll offset; the search field's
    /// selection counts only while the field has the keyboard (#1028).
    #[test]
    fn a_place_needs_its_scroll_offset() {
        assert_eq!(
            Place::of(r#"{"top":40.5,"entered":true,"file":2,"line":7,"focused":true,"start":1,"end":3}"#),
            Some(Place {
                top: 40.5,
                entered: true,
                file: 2,
                line: 7,
                search: Some(Caret { start: 1, end: 3 }),
            })
        );
        assert_eq!(
            Place::of(r#"{"top":1,"focused":false,"start":1,"end":3}"#).map(|place| place.search),
            Some(None)
        );
        assert_eq!(
            Place::of(r#"{"top":1,"focused":true,"start":1}"#).map(|place| place.search),
            Some(None)
        );
        assert_eq!(
            Place::of(r#"{"top":3}"#),
            Some(Place {
                top: 3.0,
                ..Place::default()
            })
        );
        for answer in ["120", r#"{"entered":true}"#, "null"] {
            assert_eq!(Place::of(answer), None, "{answer}");
        }
    }

    /// Upstream's `goFile`, on the app's executor: refused while a build waits; once the renderer is up, a jump answers
    /// the file it reached, no file for a target the page lacks, and nothing when the page gives no answer.
    #[gpui_kit::test]
    fn a_file_jump_answers_the_file_reached(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| init(cx));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("two.diff");
        std::fs::write(&path, FILES_DIFF).unwrap();
        let (overlay, channel, page) = static_page(&path, "", 0);
        page.load_document(true);
        cx.run_until_parked();
        assert!(
            channel.last_document().contains(
                "data-sections=\"[{&quot;line&quot;:0,&quot;path&quot;:&quot;a.go&quot;},\
                 {&quot;line&quot;:6,&quot;path&quot;:&quot;b.go&quot;}]\""
            ),
            "{}",
            channel.last_document()
        );
        assert!(go_file(overlay.id, "2").is_none(), "the build waits for its renderer");
        page.message(&ready(&channel.last_document()));
        channel.take_calls();
        channel
            .answer
            .replace(Some(r#"{"count":2,"current":2,"path":"b.go"}"#.to_owned()));
        let reached = go_file(overlay.id, "b.go").expect("a ready renderer takes the jump");
        cx.run_until_parked();
        assert_eq!(
            reached.try_recv(),
            Ok(Some(TextFiles {
                count: 2,
                current: 2,
                path: "b.go".to_owned(),
            }))
        );
        assert_eq!(channel.take_calls(), [r#"ngtermTextFileGo("b.go")"#]);
        channel.answer.replace(Some(r#"{"count":0,"current":0}"#.to_owned()));
        let missing = go_file(overlay.id, "9").expect("taken");
        cx.run_until_parked();
        assert_eq!(missing.try_recv(), Ok(None), "no such file");
        channel.answer.replace(Some("null".to_owned()));
        let unanswered = go_file(overlay.id, "1").expect("taken");
        cx.run_until_parked();
        assert!(unanswered.try_recv().is_err(), "no answer, the page is not loaded");
    }

    /// Upstream's `loadDocument` with `navigation`: a rebuild from the kept text keeps the step's origin and the file a
    /// jump showed, and a fresh read keeps only the scroll offset, as a pick on other text means nothing to the new
    /// one.
    #[gpui_kit::test]
    fn a_rebuild_keeps_the_file_shown_until_a_fresh_read(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| init(cx));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("two.patch");
        std::fs::write(&path, FILES_DIFF).unwrap();
        let (_, channel, page) = static_page(&path, "", 0);
        page.load_document(true);
        cx.run_until_parked();
        assert!(!channel.last_document().contains("data-file="));
        channel
            .answer
            .replace(Some(r#"{"top":40,"entered":true,"file":2}"#.to_owned()));
        page.load_document(false);
        cx.run_until_parked();
        let kept = channel.last_document();
        assert!(kept.contains(" data-diff data-entered data-file=\"2\""), "{kept}");
        assert!(kept.contains(" data-anchor=\"40.0\""), "{kept}");
        page.load_document(true);
        cx.run_until_parked();
        let fresh = channel.last_document();
        assert!(
            !fresh.contains("data-entered") && !fresh.contains("data-file="),
            "{fresh}"
        );
        assert!(fresh.contains(" data-anchor=\"40.0\""), "{fresh}");
        assert_eq!(channel.take_calls(), [NAVIGATION, NAVIGATION]);
    }

    /// A static JSON Lines page over `text`, its bridge on `channel` and the model it posts to.
    fn records_page(
        dir: &tempfile::TempDir,
        text: &str,
    ) -> (
        HtmlOverlay,
        crate::html_overlay::test_model::Model,
        Rc<Channel>,
        Rc<TextPage>,
    ) {
        let path = dir.path().join("events.jsonl");
        std::fs::write(&path, text).unwrap();
        let overlay = HtmlOverlay::new(
            HtmlSource::Text {
                path: path.to_string_lossy().into_owned(),
                line: None,
            },
            ngterm_core::html::HtmlPageFlags::default(),
        );
        let model = crate::html_overlay::test_model::Model::new(&overlay);
        let channel = Rc::new(Channel::default());
        let engine: Rc<dyn PageChannel> = channel.clone();
        let page = TextPage::new(&overlay, Rc::downgrade(&engine), &model.poster()).unwrap();
        (overlay, model, channel, page)
    }

    /// `overlay` with the model's expand at `expand`.
    fn expanded(overlay: &HtmlOverlay, expand: bool) -> HtmlOverlay {
        let mut overlay = overlay.clone();
        overlay.text_expand = expand;
        overlay
    }

    /// Upstream's `TextPageBridge.apply` with an expand (#1028): a model expand rebuilds the shown page from the text it
    /// keeps, laid out and reopening at the file line under its bar instead of the old layout's offset, and the new
    /// document carries the selection of the search field that had the keyboard.
    #[gpui_kit::test]
    fn a_model_expand_rebuilds_the_page_at_its_file_line_and_keeps_the_search_caret(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| init(cx));
        let dir = tempfile::tempdir().unwrap();
        let (overlay, _model, channel, page) = records_page(&dir, "{\"a\":1}\n{\"b\":2}\n");
        page.load_document(true);
        cx.run_until_parked();
        let built = channel.last_document();
        assert!(
            built.contains(" hidden data-jsonl data-revision=\"0\" data-language=\"json\""),
            "{built}"
        );
        page.message(&ready(&built));
        channel.take_calls();

        channel.answer.replace(Some(
            r#"{"top":120,"entered":false,"file":0,"line":1,"focused":true,"start":2,"end":5}"#.to_owned(),
        ));
        page.apply(&expanded(&overlay, true), true);
        cx.run_until_parked();
        assert_eq!(channel.take_calls(), [NAVIGATION]);
        let laid_out = channel.last_document();
        assert!(
            laid_out.contains(" data-jsonl data-expand data-records=\"0,3,6\" data-top=\"1\""),
            "{laid_out}"
        );
        assert!(!laid_out.contains("data-anchor"), "{laid_out}");
        assert!(laid_out.contains(">{\n  &quot;a&quot;: 1\n}\n"), "{laid_out}");
        assert!(laid_out.contains(" data-caret=\"2,5\""), "{laid_out}");
        page.message(&ready(&laid_out));
        assert!(
            channel.take_calls().is_empty(),
            "the field can hold a newer key by now, which a push of what the document carries would undo"
        );

        channel.answer.replace(Some(
            r#"{"top":80,"entered":false,"file":0,"line":1,"focused":false}"#.to_owned(),
        ));
        page.load_document(false);
        cx.run_until_parked();
        let themed = channel.last_document();
        assert!(
            themed.contains(" data-expand ") && themed.contains("data-anchor=\"80.0\"") && !themed.contains("data-top"),
            "a rebuild with the same layout keeps its offset: {themed}"
        );
        assert!(
            !themed.contains("data-caret"),
            "an unfocused field is left alone: {themed}"
        );
    }

    /// Upstream's `TextPageBridge.expanded` and its ready report: the page's own toggle goes to the model, which the
    /// page shows after the rebuild the model's change starts; a change during a build waits for that build's
    /// renderer and then rebuilds once.
    #[test]
    fn the_pages_own_toggle_reaches_the_model_and_a_change_during_a_build_rebuilds_once_ready() {
        let dir = tempfile::tempdir().unwrap();
        let (overlay, mut model, channel, page) = records_page(&dir, "{\"a\":1}\n");
        page.load_document(true);
        let built = channel.last_document();

        page.message(r#"{"expand":true}"#);
        model.drain();
        assert!(model.overlay().text_expand, "the toggle reached the model");
        assert_eq!(
            channel.documents.borrow().len(),
            1,
            "the page waits for the model's change"
        );

        page.apply(&expanded(&overlay, true), true);
        assert_eq!(
            channel.documents.borrow().len(),
            1,
            "a build in flight is not replaced before its renderer is ready"
        );
        page.message(&ready(&built));
        let laid_out = channel.last_document();
        assert!(laid_out.contains(" data-expand data-records=\"0,3\""), "{laid_out}");
        page.message(&ready(&laid_out));
        assert_eq!(channel.documents.borrow().len(), 2, "a built expand rebuilds no more");

        page.apply(&expanded(&overlay, true), true);
        assert_eq!(
            channel.documents.borrow().len(),
            2,
            "an unchanged expand rebuilds nothing"
        );
        page.apply(&expanded(&overlay, false), true);
        assert!(!channel.last_document().contains("data-expand"));
    }

    /// A log page's document carries the search that moved while its file was read, as a static page's does. A push of it
    /// to the ready page would undo a newer key in the field.
    #[gpui_kit::test]
    fn a_search_that_moves_during_a_log_read_is_in_the_document(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| init(cx));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.log");
        std::fs::write(&path, "one\n").unwrap();
        let (overlay, _, _) = static_page(&path, "", 0);
        let log = ngterm_core::html::text_page::TextLog {
            tail: 100,
            follow: false,
        };
        let overlay = overlay.with_text_log(Some(log));
        let channel = Rc::new(Channel::default());
        let engine: Rc<dyn PageChannel> = channel.clone();
        let page = TextPage::new(&overlay, Rc::downgrade(&engine), &crate::state::detached_poster()).unwrap();
        page.load_document(true);
        assert!(channel.documents.borrow().is_empty(), "the read is in flight");
        page.apply(&searched(&overlay, "one", 1), true);
        cx.run_until_parked();
        let built = channel.last_document();
        assert!(built.contains(" data-revision=\"1\" data-query=\"one\""), "{built}");
        page.message(&ready(&built));
        let calls = channel.take_calls();
        assert!(!calls.iter().any(|call| call.contains("SearchSet")), "{calls:?}");
    }

    /// Upstream's `LogFollower.loadDocument(prepare:)` (#1028): a log page's rebuild reads the old page's search field
    /// first, with its ticks held, and the new document carries the field's caret. A search that moved during the build
    /// goes to the ready renderer, and the field's caret after it, since the push replaces the field's text.
    #[gpui_kit::test]
    fn a_log_page_rebuild_keeps_the_search_caret(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| init(cx));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.log");
        std::fs::write(&path, "one\n").unwrap();
        let (overlay, _, _) = static_page(&path, "", 0);
        let log = ngterm_core::html::text_page::TextLog {
            tail: 100,
            follow: false,
        };
        let overlay = overlay.with_text_log(Some(log));
        let channel = Rc::new(Channel::default());
        let engine: Rc<dyn PageChannel> = channel.clone();
        let page = TextPage::new(&overlay, Rc::downgrade(&engine), &crate::state::detached_poster()).unwrap();
        page.load_document(true);
        cx.run_until_parked();
        assert!(channel.take_calls().is_empty(), "a first build has no page to read");
        page.message(&ready(&channel.last_document()));
        channel.take_calls();

        channel.answer.replace(Some(
            r#"{"top":0,"entered":false,"file":0,"line":0,"focused":true,"start":3,"end":3}"#.to_owned(),
        ));
        let documents = channel.documents.borrow().len();
        page.load_document(false);
        assert_eq!(
            channel.documents.borrow().len(),
            documents,
            "the old page is read first"
        );
        assert!(page.document_pending(), "the ticks hold while it is read");
        cx.run_until_parked();
        assert_eq!(channel.take_calls(), [NAVIGATION]);
        let rebuilt = channel.last_document();
        assert!(rebuilt.contains(" data-caret=\"3,3\""), "{rebuilt}");
        let search_calls = |calls: Vec<String>| -> Vec<String> {
            let of_the_field = |call: &String| call.contains("SearchSet") || call.contains("RestoreSearch");
            calls.into_iter().filter(of_the_field).collect()
        };
        page.message(&ready(&rebuilt));
        assert!(search_calls(channel.take_calls()).is_empty());

        page.load_document(false);
        cx.run_until_parked();
        page.apply(&searched(&overlay, "one", 1), true);
        channel.take_calls();
        page.message(&ready(&channel.last_document()));
        assert_eq!(
            search_calls(channel.take_calls()),
            [r#"ngtermTextSearchSet("one",1,false)"#, "ngtermTextRestoreSearch(3,3)"]
        );
    }
}
