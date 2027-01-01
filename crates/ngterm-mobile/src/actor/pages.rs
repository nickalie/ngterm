//! The pages on the actor: each open [`Page`] with its channel and its forward, the pages that wait for a forward, and
//! the page sessions the app holds open. A page's effects run here once no borrow is held, as an answer calls back in.

use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc as sync;
use std::time::Duration;

use ngterm_core::bounded_file::{FileStamp, TailRead};
use ngterm_core::html::log_follower::LogRead;
use ngterm_core::html::text_address::html_text;
use ngterm_core::html::{HtmlNavigation, HtmlReloadTarget, document_page, documents, names_loopback, renderer};
use ngterm_core::pane_env::uuid_string;
use ngterm_core::remote::catalog::CLAIM_PAUSE;
use ngterm_core::remote::frames::{
    Body, PresentationPage, PresentationPageAction, PresentationPageChange, PresentationPageCommand,
    PresentationPageSource, PresentationPane, parse_uuid,
};
use ngterm_core::remote::origin::OriginForm;
use ngterm_core::remote::origin_line::ACCEPT_FILES;
use ngterm_core::remote::origin_replies::{COMPANION_DEADLINE, reply_of};
use ngterm_core::remote::page_channel::{self, ChannelFailure, Permits, ReplicaChannel};
use ngterm_core::remote::page_link::{ContentFailures, PageLink, PageResource, Settled};
use ngterm_core::remote::peer::RemotePeer;
use ngterm_core::remote::replica_page::{Departure, NOT_SHOWN, ORIGIN_UNREACHABLE, PANE_NOT_VISIBLE, already_open};
use ngterm_core::remote::ssh::{cli_tail, control_tail, page_serve_tail};
use ngterm_core::remote::{LinkKey, PresentationLink, PresentationTransport};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::AbortHandle;
use uuid::Uuid;

use super::{State, connection_of, shown_name};
use crate::api::{Machine, MobileEvent};
use crate::applog::tag;
use crate::note;
use crate::pages::forward::{self, Forward};
use crate::pages::page::{self, Effect, Page, Place, Request, Resource, Way};
use crate::pages::{
    PageCommand, PageEnd, PageError, PageFile, PageNavigation, PageReport, PageSessionState, PageTarget, PageTheme,
    RemotePage,
};
use crate::pairing;
use crate::presentation::{ChannelLinks, LinkEvent, PageWord, PhoneDevice, Reporter};
use crate::sessions::{self, RemoteSession};
use crate::transport::{Connection, Transport, TransportError};

/// How long the renderer has to answer a call.
const CALL_LIMIT: Duration = Duration::from_secs(5);
/// How long the machine has to change the options of the phone's key.
const UPGRADE_LIMIT: Duration = Duration::from_secs(20);
const HTML: &str = "text/html; charset=utf-8";
const PAGE_GONE: &str = "the page is closed";
const ROW_GONE: &str = "the machine does not have this page any more";

/// What the facade asks about pages.
pub(crate) enum PageAsk {
    Show(bool),
    Theme(PageTheme),
    OpenSession {
        machine_id: String,
        session_id: String,
    },
    CloseSession {
        machine_id: String,
        session_id: String,
    },
    Close {
        page_id: String,
    },
    Hide {
        page_id: String,
        hidden: bool,
    },
    Reload {
        page_id: String,
    },
    Navigate {
        page_id: String,
        forward: bool,
    },
    Search {
        page_id: String,
    },
    Report {
        page_id: String,
        report: PageReport,
    },
    Resource {
        page_id: String,
        address: String,
        reply: oneshot::Sender<Result<PageFile, PageError>>,
    },
    Request {
        page_id: String,
        body: String,
        reply: oneshot::Sender<Result<String, PageError>>,
    },
    Navigation {
        page_id: String,
        address: String,
        target: PageTarget,
        clicked: bool,
        reply: oneshot::Sender<PageNavigation>,
    },
}

pub(super) struct Pages<C: Connection> {
    theme: PageTheme,
    open: HashMap<Uuid, Shown<C>>,
    waiting: Vec<Waiting>,
    rows: HashMap<SessionKey, Row>,
    /// The number of the last channel or wait.
    last: u64,
}

impl<C: Connection> Default for Pages<C> {
    fn default() -> Self {
        Self {
            theme: PageTheme::default(),
            open: HashMap::new(),
            waiting: Vec::new(),
            rows: HashMap::new(),
            last: 0,
        }
    }
}

impl<C: Connection> Pages<C> {
    fn number(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    /// The open page at `place`.
    fn at(&self, place: &Place) -> Option<Uuid> {
        let found = self.open.iter().find(|(_, shown)| shown.page.place == *place);
        found.map(|(id, _)| *id)
    }

    /// The pages open over the terminal of `session`, in no order.
    fn over(&self, (machine_id, session_id): (&str, &str)) -> Vec<Uuid> {
        self.open
            .iter()
            .filter(|(_, shown)| {
                let place = &shown.page.place;
                !place.row && place.machine_id == machine_id && place.session_id == session_id
            })
            .map(|(id, _)| *id)
            .collect()
    }
}

/// A session's machine and id.
type SessionKey = (String, String);

struct Shown<C: Connection> {
    page: Page,
    /// The page as last reported to the app.
    reported: RemotePage,
    /// The page's channel, and the number its reports carry.
    link: Option<(u64, PageLink)>,
    _forward: Option<Forward>,
    /// The connection that carries the forward alone, when the machine's own cannot.
    _own: Option<OwnConnection<C>>,
    /// The follower of a log page.
    log: Option<Follower>,
}

/// The one task that looks at the file of a log page, for as long as the page is open.
struct Follower {
    task: AbortHandle,
    /// Whether the page wants looks now, as last seen.
    looks: bool,
    /// Told when the page wants looks again.
    resumed: Rc<Notify>,
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A connection for one page's forward, closed with the page.
struct OwnConnection<C: Connection>(Rc<C>);

impl<C: Connection> Drop for OwnConnection<C> {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// A page on its machine's loopback whose forward is on its way.
struct Waiting {
    number: u64,
    place: Place,
    request: PresentationPage,
    commands: Vec<PresentationPageCommand>,
    task: AbortHandle,
}

/// A page session the app holds open.
struct Row {
    state: PageSessionState,
    task: AbortHandle,
    /// Told when the channel of its page ended.
    ended: Rc<Notify>,
}

impl Drop for Row {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// One page's channel over a link of the streams' kind.
struct ServeLink(Box<dyn PresentationLink>);

impl page_channel::ChannelLink for ServeLink {
    fn send(&self, line: Vec<u8>) -> bool {
        self.0.send(&line);
        true
    }

    fn stop(&self) {
        self.0.stop();
    }
}

pub(super) fn command<T: Transport>(state: &Rc<State<T>>, ask: PageAsk) {
    match ask {
        PageAsk::Show(shows) => state.presentations.borrow_mut().show_pages(shows),
        PageAsk::Theme(theme) => {
            let open: Vec<Uuid> = {
                let mut pages = state.pages.borrow_mut();
                pages.theme = theme.clone();
                pages.open.keys().copied().collect()
            };
            for id in open {
                with_page(state, id, |page| page.set_theme(&theme));
            }
        }
        PageAsk::OpenSession { machine_id, session_id } => open_session(state, (machine_id, session_id)),
        PageAsk::CloseSession { machine_id, session_id } => close_session(state, &(machine_id, session_id)),
        PageAsk::Close { page_id } => close(state, &page_id),
        PageAsk::Hide { page_id, hidden } => on_page(state, &page_id, |page| page.set_hidden(hidden)),
        PageAsk::Reload { page_id } => on_page(state, &page_id, |page| page.reload(HtmlReloadTarget::Current)),
        PageAsk::Navigate { page_id, forward } => on_page(state, &page_id, |page| {
            let step = if forward {
                HtmlNavigation::Forward
            } else {
                HtmlNavigation::Back
            };
            // a step the page does not have is no step
            let _ = page.navigate(step);
        }),
        PageAsk::Search { page_id } => on_page(state, &page_id, Page::search),
        PageAsk::Report { page_id, report } => reported(state, &page_id, report),
        PageAsk::Resource {
            page_id,
            address,
            reply,
        } => resource(state, &page_id, &address, reply),
        PageAsk::Request { page_id, body, reply } => request(state, &page_id, &body, reply),
        PageAsk::Navigation {
            page_id,
            address,
            target,
            clicked,
            reply,
        } => {
            let answer =
                named(&page_id).and_then(|id| with_page(state, id, |page| page.navigation(&address, target, clicked)));
            let _ = reply.send(answer.unwrap_or(PageNavigation::Refuse));
        }
    }
}

fn reported<T: Transport>(state: &Rc<State<T>>, page_id: &str, report: PageReport) {
    let Some(id) = named(page_id) else { return };
    // Esc closes a page of the app's own renderer, as on a desktop
    let escaped = matches!(&report, PageReport::Posted { body } if renderer::escape_report(body));
    let row = with_page(state, id, |page| {
        page.report(report);
        page.place.row
    });
    if escaped && row == Some(false) {
        take_down(state, id, None, PageEnd::Closed);
    }
}

fn named(page_id: &str) -> Option<Uuid> {
    Uuid::parse_str(page_id).ok()
}

fn on_page<T: Transport>(state: &Rc<State<T>>, page_id: &str, act: impl FnOnce(&mut Page)) {
    if let Some(id) = named(page_id) {
        with_page(state, id, act);
    }
}

/// Runs `act` on page `id`, then does what the page wants and reports what changed. `None` for a page that is gone.
fn with_page<T: Transport, R>(state: &Rc<State<T>>, id: Uuid, act: impl FnOnce(&mut Page) -> R) -> Option<R> {
    let answer = {
        let mut pages = state.pages.borrow_mut();
        act(&mut pages.open.get_mut(&id)?.page)
    };
    settle(state, id);
    Some(answer)
}

/// Does what page `id` wants, until it wants nothing more, then reports it.
fn settle<T: Transport>(state: &Rc<State<T>>, id: Uuid) {
    loop {
        let (effects, withdrawn) = {
            let mut pages = state.pages.borrow_mut();
            let Some(shown) = pages.open.get_mut(&id) else {
                return;
            };
            let revision = shown.page.revision();
            let withdrawn = shown.link.as_mut().and_then(|(_, link)| link.moved_to(revision));
            (shown.page.take_effects(), withdrawn)
        };
        if let Some(settled) = withdrawn {
            answer_calls(state, id, settled);
        }
        if effects.is_empty() {
            break;
        }
        for effect in effects {
            run(state, id, effect);
        }
    }
    report(state, id);
}

/// Calls the answers of `settled`; a channel that ended with them ends page `id`'s.
fn answer_calls<T: Transport>(state: &Rc<State<T>>, id: Uuid, settled: Settled) {
    if settled.run() {
        channel_ended(state, id);
    }
}

/// Tells the app and the page's machine what changed of page `id`, and wakes the follower of a log page.
fn report<T: Transport>(state: &Rc<State<T>>, id: Uuid) {
    let (changed, due) = {
        let mut pages = state.pages.borrow_mut();
        let Some(shown) = pages.open.get_mut(&id) else {
            return;
        };
        let record = shown.page.record();
        let changed = (record != shown.reported).then(|| {
            shown.reported = record.clone();
            record
        });
        // a page session has no stream to report on
        let due = (!shown.page.place.row).then(|| shown.page.due_state()).flatten();
        let due = due.map(|body| (shown.page.place.clone(), body));
        let looks = shown.page.ticks().is_some();
        if let Some(log) = &mut shown.log
            && !std::mem::replace(&mut log.looks, looks)
            && looks
        {
            log.resumed.notify_one();
        }
        (changed, due)
    };
    if let Some(page) = changed {
        state.emit(MobileEvent::PageChanged { page });
    }
    if let Some((place, body)) = due {
        tell(state, &place, body);
    }
}

fn tell<T: Transport>(state: &State<T>, place: &Place, body: Body) {
    state
        .presentations
        .borrow()
        .answer_page(&place.machine_id, &place.session_id, body);
}

/// Looks at the file of log page `id` while the page wants it: a look at a time, as a newer one drops the answer of
/// the one before it.
async fn follow_log<T: Transport>(state: Weak<State<T>>, id: Uuid, resumed: Rc<Notify>) {
    loop {
        let look = {
            let Some(state) = state.upgrade() else { return };
            let mut pages = state.pages.borrow_mut();
            let Some(shown) = pages.open.get_mut(&id) else {
                return;
            };
            let page = &mut shown.page;
            page.ticks().map(|interval| (interval, page.tick()))
        };
        let Some((interval, read)) = look else {
            resumed.notified().await;
            continue;
        };
        if let Some(read) = read {
            read_log(state.clone(), id, read).await;
        }
        tokio::select! {
            () = tokio::time::sleep(interval) => {}
            () = resumed.notified() => {}
        }
    }
}

/// Runs `read` on a worker and gives page `id` its result.
async fn read_log<T: Transport>(state: Weak<State<T>>, id: Uuid, read: LogRead) {
    let run = read.clone();
    let Ok(result) = tokio::task::spawn_blocking(move || run.run()).await else {
        return;
    };
    if let Some(state) = state.upgrade() {
        with_page(&state, id, |page| page.log_read(&read, result));
    }
}

fn run<T: Transport>(state: &Rc<State<T>>, id: Uuid, effect: Effect) {
    match effect {
        Effect::Command(command) => {
            if let PageCommand::Run { call, .. } = command {
                tokio::task::spawn_local(limit_call(Rc::clone(state), id, call));
            }
            state.emit(MobileEvent::PageCommand {
                page_id: uuid_string(id),
                command,
            });
        }
        Effect::Answer(result) => {
            let place = {
                let pages = state.pages.borrow();
                pages.open.get(&id).map(|shown| shown.page.place.clone())
            };
            if let Some(place) = place.filter(|place| !place.row) {
                tell(state, &place, Body::PageResult(result));
            }
        }
        Effect::BuildDocument { load, path, content } => {
            let state = Rc::clone(state);
            let document_page = document_page(state.presentations.borrow().device());
            tokio::task::spawn_local(async move {
                let built = off_actor(&state, id, move |read| {
                    renderer::build_replica_page(&path, content, document_page, read)
                })
                .await;
                with_page(&state, id, |page| page.built(load, built));
            });
        }
        Effect::ReadText { build, path } => {
            let content = ngterm_core::html::ReplicaContent::Text { line: None };
            let Some((limit, failures)) = documents::replica_read(content, &path) else {
                return;
            };
            let owner = Rc::clone(state);
            let label = path.clone();
            let answer = Box::new(move |bytes: Result<Vec<u8>, String>| {
                let text = bytes.and_then(|bytes| documents::text_from_bytes(bytes, &label));
                with_page(&owner, id, |page| page.text_read(build, text));
            });
            on_link(state, id, |link, revision| {
                link.read(&path, revision, (limit, failures), answer)
            });
        }
        Effect::ReadLog(read) => drop(tokio::task::spawn_local(read_log(Rc::downgrade(state), id, read))),
    }
}

/// Ends a call the renderer did not answer in time.
async fn limit_call<T: Transport>(state: Rc<State<T>>, id: Uuid, call: u64) {
    tokio::time::sleep(CALL_LIMIT).await;
    let waits = state
        .pages
        .borrow()
        .open
        .get(&id)
        .is_some_and(|shown| shown.page.waits_for(call));
    if waits {
        with_page(&state, id, |page| page.answered(call, None));
    }
}

// MARK: - the channel

/// Runs `call` on page `id`'s channel; a page without one drops the call unanswered.
fn on_link<T: Transport>(state: &Rc<State<T>>, id: Uuid, call: impl FnOnce(&mut PageLink, u64) -> Settled) {
    let settled = {
        let mut pages = state.pages.borrow_mut();
        let Some(shown) = pages.open.get_mut(&id) else {
            return;
        };
        let revision = shown.page.revision();
        let Some((_, link)) = shown.link.as_mut() else {
            return;
        };
        call(link, revision)
    };
    answer_calls(state, id, settled);
}

/// A read of a page's file that a worker waits for.
struct ReadAsk {
    path: String,
    limit: usize,
    failures: ContentFailures,
    answer: sync::Sender<Result<Vec<u8>, String>>,
}

/// Runs `work` on a worker, its reads going over page `id`'s channel.
async fn off_actor<T: Transport, R: Send + 'static>(
    state: &Rc<State<T>>,
    id: Uuid,
    work: impl FnOnce(&mut renderer::OriginRead<'_>) -> Result<R, String> + Send + 'static,
) -> Result<R, String> {
    let (asks, mut queue) = mpsc::unbounded_channel::<ReadAsk>();
    let working = tokio::task::spawn_blocking(move || {
        let mut read = |path: &str, limit: usize, failures: ContentFailures| {
            let unreadable = failures.unreadable.clone();
            let (answer, answered) = sync::channel();
            let ask = ReadAsk {
                path: path.to_owned(),
                limit,
                failures,
                answer,
            };
            // a page that went drops the ask, and its answer with it
            let _ = asks.send(ask);
            answered.recv().unwrap_or(Err(unreadable))
        };
        work(&mut read)
    });
    while let Some(ask) = queue.recv().await {
        let ReadAsk {
            path,
            limit,
            failures,
            answer,
        } = ask;
        let answer = Box::new(move |bytes| drop(answer.send(bytes)));
        on_link(state, id, |link, revision| {
            link.read(&path, revision, (limit, failures), answer)
        });
    }
    working.await.unwrap_or_else(|_| Err(PAGE_GONE.to_owned()))
}

/// A read of a log's end that a worker waits for.
struct LogAsk {
    stamp: Option<FileStamp>,
    answer: sync::Sender<Result<Option<TailRead>, ChannelFailure>>,
}

/// Serves the reads of page `id`'s log until the page drops its reader.
async fn serve_log<T: Transport>(state: Weak<State<T>>, id: Uuid, mut queue: mpsc::UnboundedReceiver<LogAsk>) {
    while let Some(LogAsk { stamp, answer }) = queue.recv().await {
        let Some(state) = state.upgrade() else { return };
        let answer = Box::new(move |read| drop(answer.send(read)));
        on_link(&state, id, |link, _| link.log_tail(stamp, answer));
    }
}

fn log_reader(asks: mpsc::UnboundedSender<LogAsk>) -> ngterm_core::html::log_follower::Reader {
    Arc::new(move |path, tail, stamp| {
        let (answer, answered) = sync::channel();
        let _ = asks.send(LogAsk {
            stamp: stamp.copied(),
            answer,
        });
        match answered.recv() {
            Ok(Ok(read)) => Ok(read.map(|read| documents::log_read(&read, tail))),
            // a read withdrawn here says nothing about the file
            Ok(Err(ChannelFailure::Cancelled)) => Ok(None),
            _ => Err(format!("unreadable text file: {}", path.display())),
        }
    })
}

/// Opens the channel of the page with `token`, which `app` serves, for page `id`.
fn open_channel<T: Transport>(
    state: &Rc<State<T>>,
    id: Uuid,
    machine_id: &str,
    (token, app): (&str, RemotePeer),
) -> Result<(), Missed> {
    let connection = connection_of(state, machine_id).map_err(|_| Missed::Unreached)?;
    let form = OriginForm {
        peer: app,
        ..connection.origin_form()
    };
    let tail = page_serve_tail(form, token).map_err(|_| ORIGIN_UNREACHABLE.to_owned())?;
    let number = state.pages.borrow_mut().number();
    let permits = ReplicaChannel::permits();
    let key = LinkKey {
        session: id,
        client: number,
        launch: 0,
    };
    let links = ChannelLinks::new(connection, channel_reporter(state, Arc::clone(&permits)));
    let link = ServeLink(links.open(&[tail], key));
    let mut pages = state.pages.borrow_mut();
    if let Some(shown) = pages.open.get_mut(&id) {
        let link = PageLink::new(Box::new(link), permits, shown.page.revision());
        shown.link = Some((number, link));
    }
    Ok(())
}

fn channel_reporter<T: Transport>(state: &Rc<State<T>>, permits: Arc<Permits>) -> Reporter {
    let state = Rc::downgrade(state);
    Rc::new(move |key, event| {
        let Some(state) = state.upgrade() else { return };
        let settled = {
            let mut pages = state.pages.borrow_mut();
            let current = pages
                .open
                .get_mut(&key.session)
                .and_then(|shown| shown.link.as_mut())
                .filter(|(number, _)| *number == key.client);
            let Some((_, channel)) = current else { return };
            match event {
                // the page takes each chunk at once, so a permit is only short when the machine sends too much
                LinkEvent::Line(line) if permits.try_take() => channel.receive(&line),
                LinkEvent::Line(_) => channel.close("the machine sent too much"),
                LinkEvent::Closed(reason) => channel.close(&reason),
            }
        };
        answer_calls(&state, key.session, settled);
    })
}

/// The channel of page `id` ended: a page session claims its page again, any other page goes.
fn channel_ended<T: Transport>(state: &Rc<State<T>>, id: Uuid) {
    let place = {
        let mut pages = state.pages.borrow_mut();
        let Some(shown) = pages.open.get_mut(&id) else {
            return;
        };
        shown.link = None;
        shown.page.channel_lost();
        shown.page.place.clone()
    };
    if !place.row {
        return take_down(state, id, Some(Departure::Detached), PageEnd::Lost);
    }
    let pages = state.pages.borrow();
    if let Some(row) = pages.rows.get(&(place.machine_id, place.session_id)) {
        row.ended.notify_one();
    }
}

// MARK: - what the app asks

fn resource<T: Transport>(
    state: &Rc<State<T>>,
    page_id: &str,
    address: &str,
    reply: oneshot::Sender<Result<PageFile, PageError>>,
) {
    let found = named(page_id).and_then(|id| Some((id, with_page(state, id, |page| page.resource(address))?)));
    let Some((id, found)) = found else {
        let _ = reply.send(Err(NOT_SHOWN.to_owned().into()));
        return;
    };
    match found {
        Err(reason) => drop(reply.send(Err(reason.into()))),
        Ok(Resource::Ready(file)) => drop(reply.send(Ok(file))),
        Ok(Resource::File(path)) => {
            let answer = Box::new(move |file: Result<PageResource, String>| {
                let file = file.map(|PageResource { mime_type, body }| PageFile { mime_type, bytes: body });
                let _ = reply.send(file.map_err(PageError::from));
            });
            on_link(state, id, |link, revision| link.fetch(&path, revision, answer));
        }
        Ok(Resource::Linked(path)) => {
            let state = Rc::clone(state);
            tokio::task::spawn_local(async move {
                let html = off_actor(&state, id, move |read| renderer::build_replica_link(&path, read)).await;
                let _ = reply.send(html_file(html));
            });
        }
        Ok(Resource::Text(source)) => {
            let state = Rc::clone(state);
            let document_page = document_page(state.presentations.borrow().device());
            tokio::task::spawn_local(async move {
                let html = off_actor(&state, id, move |read| html_text(&source, document_page, read)).await;
                let _ = reply.send(html_file(html));
            });
        }
    }
}

fn html_file(html: Result<String, String>) -> Result<PageFile, PageError> {
    html.map(|html| PageFile {
        mime_type: HTML.to_owned(),
        bytes: html.into_bytes(),
    })
    .map_err(PageError::from)
}

fn request<T: Transport>(
    state: &Rc<State<T>>,
    page_id: &str,
    body: &str,
    reply: oneshot::Sender<Result<String, PageError>>,
) {
    let asked = named(page_id).and_then(|id| Some((id, with_page(state, id, |page| page.request(body))?)));
    match asked {
        None => drop(reply.send(Err(NOT_SHOWN.to_owned().into()))),
        Some((_, Request::Done(answer))) => drop(reply.send(answer.map_err(PageError::from))),
        Some((id, Request::Relay)) => {
            let answer = Box::new(move |answer: Result<serde_json::Value, String>| {
                let _ = reply.send(answer.map(|value| value.to_string()).map_err(PageError::from));
            });
            on_link(state, id, |link, _| link.bridge(body, answer));
        }
    }
}

fn close<T: Transport>(state: &Rc<State<T>>, page_id: &str) {
    let Some(id) = named(page_id) else { return };
    let place = {
        let pages = state.pages.borrow();
        pages.open.get(&id).map(|shown| shown.page.place.clone())
    };
    match place {
        Some(place) if place.row => close_session(state, &(place.machine_id, place.session_id)),
        Some(_) => take_down(state, id, None, PageEnd::Closed),
        None => {}
    }
}

/// Takes page `id` down, and its machine, whose stream stays, hears why (`departure`, `None` when it was closed here).
fn take_down<T: Transport>(state: &State<T>, id: Uuid, departure: Option<Departure>, end: PageEnd) {
    let Some(mut page) = remove(state, id, end).filter(|page| !page.place.row) else {
        return;
    };
    let place = page.place.clone();
    let detaching = state
        .presentations
        .borrow()
        .detaches_pages(&place.machine_id, &place.session_id);
    for body in page.departed(departure, detaching) {
        tell(state, &place, body);
    }
}

/// Removes page `id`: its calls fail, its channel, forward and connection close, and the app hears `end`.
fn remove<T: Transport>(state: &State<T>, id: Uuid, end: PageEnd) -> Option<Page> {
    let mut shown = state.pages.borrow_mut().open.remove(&id)?;
    if let Some((_, mut link)) = shown.link.take() {
        // the page is gone already, so the end of its channel says nothing new
        let _ = link.close(PAGE_GONE).run();
    }
    let place = &shown.page.place;
    state.emit(MobileEvent::PageClosed {
        machine_id: place.machine_id.clone(),
        session_id: place.session_id.clone(),
        page_id: uuid_string(id),
        end,
    });
    Some(shown.page)
}

// MARK: - what the machines say

/// Takes what the attached sessions' machines said of their pages.
pub(super) fn heard<T: Transport>(state: &Rc<State<T>>) {
    let news = state.presentations.borrow_mut().take_pages();
    for news in news {
        let key = (news.machine_id, news.session_id);
        for word in news.words {
            match word {
                PageWord::Open(page) => handed_over(state, &key, *page, news.app),
                PageWord::Close(close) => closed_there(state, &key, &close),
                PageWord::Command(command) => asked(state, &key, command),
                PageWord::Lost => leave(state, &key, PageEnd::Lost),
            }
        }
    }
}

/// Shows the page `request`, or tells its machine why not.
fn handed_over<T: Transport>(state: &Rc<State<T>>, key: &SessionKey, request: PresentationPage, app: RemotePeer) {
    let place = Place {
        machine_id: key.0.clone(),
        session_id: key.1.clone(),
        pane_id: match &request.pane {
            Some(PresentationPane::Identity(pane)) => Some(uuid_string(*pane)),
            _ => None,
        },
        row: false,
    };
    let shows = match &request.pane {
        None => true,
        Some(PresentationPane::Identity(pane)) => state.presentations.borrow().shows_pane(&key.0, &key.1, *pane),
        Some(PresentationPane::Scratch) => false,
    };
    if !shows {
        return refuse(state, &place, &request, PANE_NOT_VISIBLE.to_owned());
    }
    match loopback(&request) {
        Some(address) => {
            let address = address.to_owned();
            wait_for_forward(state, place, request, (address, app));
        }
        None => {
            if let Err(missed) = show(state, place.clone(), &request, app, None) {
                refuse(state, &place, &request, missed.reason());
            }
        }
    }
}

/// The address of `page` when it is on its machine's own loopback.
fn loopback(page: &PresentationPage) -> Option<&str> {
    match &page.source {
        PresentationPageSource::Forwarded { address } => Some(address),
        PresentationPageSource::Url { address } if names_loopback(address) => Some(address),
        _ => None,
    }
}

fn refuse<T: Transport>(state: &State<T>, place: &Place, page: &PresentationPage, reason: String) {
    note!(INFO, tag::PAGE, "page refused", session = place.session_id.as_str());
    tell(
        state,
        place,
        Body::PageRejected(PresentationPageChange {
            page: page.page.clone(),
            reason: Some(reason),
            offer: page.offer,
        }),
    );
}

/// Why a page does not show.
enum Missed {
    /// Its machine cannot be reached now: a page session tries again.
    Unreached,
    Refused(String),
}

impl Missed {
    fn reason(self) -> String {
        match self {
            Self::Unreached => ORIGIN_UNREACHABLE.to_owned(),
            Self::Refused(reason) => reason,
        }
    }
}

impl From<String> for Missed {
    fn from(reason: String) -> Self {
        Self::Refused(reason)
    }
}

/// A forward that is up, with the connection made for it alone, if any.
type Reached<C> = (Forward, Option<OwnConnection<C>>);

/// Shows the page `request` at `place`.
fn show<T: Transport>(
    state: &Rc<State<T>>,
    place: Place,
    request: &PresentationPage,
    app: RemotePeer,
    reached: Option<Reached<T::Connection>>,
) -> Result<Uuid, Missed> {
    let machine_id = place.machine_id.clone();
    let way = reached.as_ref().map(|(forward, _)| Way {
        plan: forward.plan.clone(),
        cookie: forward.cookie(),
    });
    let (id, served) = {
        let mut pages = state.pages.borrow_mut();
        if pages.at(&place).is_some() {
            return Err(already_open(place.pane_id.is_some()).to_owned().into());
        }
        let page = Page::new(request, place, app, &pages.theme, way)?;
        let id = page.id();
        let served = page.is_served();
        let (forward, own) = reached.unzip();
        let own = own.flatten();
        if let Some(OwnConnection(connection)) = &own {
            tokio::task::spawn_local(watch_own(Rc::downgrade(state), id, Rc::clone(connection)));
        }
        let shown = Shown {
            reported: page.record(),
            page,
            link: None,
            _forward: forward,
            _own: own,
            log: None,
        };
        pages.open.insert(id, shown);
        (id, served)
    };
    if served && let Err(missed) = open_channel(state, id, &machine_id, (&request.token, app)) {
        state.pages.borrow_mut().open.remove(&id);
        return Err(missed);
    }
    let (asks, queue) = mpsc::unbounded_channel();
    tokio::task::spawn_local(serve_log(Rc::downgrade(state), id, queue));
    let opened = {
        let mut pages = state.pages.borrow_mut();
        pages.open.get_mut(&id).map(|shown| {
            shown.page.read_logs_with(log_reader(asks));
            shown.log = shown.page.is_log().then(|| follower(state, id));
            (shown.page.record(), shown.page.setup())
        })
    };
    if let Some((page, setup)) = opened {
        state.emit(MobileEvent::PageOpened { page, setup });
    }
    with_page(state, id, Page::load_original);
    Ok(id)
}

fn follower<T: Transport>(state: &Rc<State<T>>, id: Uuid) -> Follower {
    let resumed = Rc::new(Notify::new());
    let following = follow_log(Rc::downgrade(state), id, Rc::clone(&resumed));
    Follower {
        task: tokio::task::spawn_local(following).abort_handle(),
        looks: false,
        resumed,
    }
}

/// The machine took its page back or closed it.
fn closed_there<T: Transport>(state: &Rc<State<T>>, key: &SessionKey, close: &PresentationPageChange) {
    let departure = close.channel_lost().then_some(Departure::TakenBack);
    for change in stop_waiting(state, key, Some(&close.page)) {
        let presentations = state.presentations.borrow();
        let detaching = presentations.detaches_pages(&key.0, &key.1);
        if let Some(body) = Departure::notice(departure, change, detaching) {
            presentations.answer_page(&key.0, &key.1, body);
        }
    }
    if let Some(id) = shown_for(state, key, &close.page) {
        take_down(state, id, departure, PageEnd::TakenBack);
    }
}

/// The page shown over `key` for the machine's page `origin`.
fn shown_for<T: Transport>(state: &State<T>, key: &SessionKey, origin: &str) -> Option<Uuid> {
    let origin = parse_uuid(origin)?;
    let pages = state.pages.borrow();
    pages
        .over((&key.0, &key.1))
        .into_iter()
        .find(|id| pages.open.get(id).is_some_and(|shown| shown.page.origin() == origin))
}

fn asked<T: Transport>(state: &Rc<State<T>>, key: &SessionKey, command: PresentationPageCommand) {
    use PresentationPageAction as Action;
    if let Some(id) = shown_for(state, key, &command.page) {
        with_page(state, id, |page| page.asked(command));
        return;
    }
    let mut pages = state.pages.borrow_mut();
    let waiting = pages
        .waiting
        .iter_mut()
        .find(|waiting| waiting.is_over(key) && waiting.request.page == command.page);
    if let Some(waiting) = waiting {
        return waiting.commands.push(command);
    }
    drop(pages);
    // the machine waits for the answer to a text action alone
    if matches!(
        command.action,
        Action::Follow | Action::Search | Action::Wrap | Action::Expand | Action::Changes | Action::Files
    ) {
        let answer = page::refusal(&command, NOT_SHOWN);
        state.presentations.borrow().answer_page(&key.0, &key.1, answer);
    }
}

/// Every page over `key` leaves with its stream, those that wait for their forward included. Their machine keeps them
/// and hears it from the end of the stream alone: one without `page.detached` takes any notice for the user's close.
fn leave<T: Transport>(state: &State<T>, key: &SessionKey, end: PageEnd) {
    stop_waiting(state, key, None);
    let open = state.pages.borrow().over((&key.0, &key.1));
    for id in open {
        remove(state, id, end);
    }
}

/// The app leaves session `session_id`.
pub(super) fn session_left<T: Transport>(state: &State<T>, machine_id: &str, session_id: &str) {
    let key = (machine_id.to_owned(), session_id.to_owned());
    leave(state, &key, PageEnd::Closed);
}

/// The sessions of `machine_id` with a page over them, or one that waits.
fn covered<T: Transport>(state: &State<T>, machine_id: &str) -> Vec<SessionKey> {
    let pages = state.pages.borrow();
    let open = pages.open.values().map(|shown| &shown.page.place);
    let waiting = pages.waiting.iter().map(|waiting| &waiting.place);
    let mut keys: Vec<SessionKey> = open
        .chain(waiting)
        .filter(|place| !place.row && place.machine_id == machine_id)
        .map(|place| (place.machine_id.clone(), place.session_id.clone()))
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

/// The app goes to the background: the pages over the sessions of `machine_id` leave, and the machine hands them over
/// again later. The page sessions wait for the machine.
pub(super) fn suspend_machine<T: Transport>(state: &State<T>, machine_id: &str) {
    for key in covered(state, machine_id) {
        leave(state, &key, PageEnd::Lost);
    }
}

/// The app disconnected `machine_id`: its pages and page sessions go.
pub(super) fn forget_machine<T: Transport>(state: &State<T>, machine_id: &str) {
    for key in covered(state, machine_id) {
        leave(state, &key, PageEnd::Closed);
    }
    let rows: Vec<SessionKey> = {
        let pages = state.pages.borrow();
        pages.rows.keys().filter(|key| key.0 == machine_id).cloned().collect()
    };
    for key in rows {
        close_session(state, &key);
    }
}

/// Drops every page, telling nobody.
pub(super) fn clear<T: Transport>(state: &State<T>) {
    let pages = std::mem::take(&mut *state.pages.borrow_mut());
    for waiting in &pages.waiting {
        waiting.task.abort();
    }
}

// MARK: - forwards

impl Waiting {
    fn is_over(&self, key: &SessionKey) -> bool {
        self.place.machine_id == key.0 && self.place.session_id == key.1
    }
}

/// Lets the pages over `key` that wait for their forward go, or the machine's page `origin` alone, and names them.
fn stop_waiting<T: Transport>(state: &State<T>, key: &SessionKey, origin: Option<&str>) -> Vec<PresentationPageChange> {
    let mut gone = Vec::new();
    state.pages.borrow_mut().waiting.retain_mut(|waiting| {
        let goes = waiting.is_over(key) && origin.is_none_or(|origin| waiting.request.page == origin);
        if goes {
            waiting.task.abort();
            gone.push(PresentationPageChange {
                offer: waiting.request.offer,
                ..PresentationPageChange::page(waiting.request.page.clone())
            });
        }
        !goes
    });
    gone
}

/// Opens the forward of the page `request`, on the loopback of its machine, then shows the page.
fn wait_for_forward<T: Transport>(
    state: &Rc<State<T>>,
    place: Place,
    request: PresentationPage,
    (address, app): (String, RemotePeer),
) {
    let mut pages = state.pages.borrow_mut();
    let number = pages.number();
    let owner = Rc::clone(state);
    let machine_id = place.machine_id.clone();
    let task = tokio::task::spawn_local(async move {
        let reached = reach(&owner, &machine_id, &address).await;
        let waiting = {
            let mut pages = owner.pages.borrow_mut();
            let at = pages.waiting.iter().position(|waiting| waiting.number == number);
            at.map(|at| pages.waiting.remove(at))
        };
        let Some(waiting) = waiting else { return };
        let shown = reached
            .map_err(Missed::from)
            .and_then(|reached| show(&owner, waiting.place.clone(), &waiting.request, app, Some(reached)));
        match shown {
            Ok(id) => {
                for command in waiting.commands {
                    with_page(&owner, id, |page| page.asked(command));
                }
            }
            Err(missed) => refuse(&owner, &waiting.place, &waiting.request, missed.reason()),
        }
    });
    pages.waiting.push(Waiting {
        number,
        place,
        request,
        commands: Vec::new(),
        task: task.abort_handle(),
    });
}

/// What makes a file's bytes a page on `device`. Android's web view is a Chromium engine, whose link hints pass the
/// page's policy and the app's own checks.
fn document_page(device: Option<PhoneDevice>) -> fn(Vec<u8>) -> Option<String> {
    match device {
        Some(PhoneDevice::Android) => document_page::chromium_page,
        Some(PhoneDevice::Iphone) | None => document_page::page,
    }
}

/// Opens the forward to loopback page `address` of `machine_id`. A machine whose options for the phone's key forbid it
/// is asked to renew them, once, and tried once more on a new connection, as the old one keeps the old options.
async fn reach<T: Transport>(
    state: &Rc<State<T>>,
    machine_id: &str,
    address: &str,
) -> Result<Reached<T::Connection>, String> {
    let (host, port) = forward::target(address)?;
    let link = {
        let connections = state.connections.borrow();
        connections
            .get(machine_id)
            .map(|link| (link.machine.clone(), Rc::clone(&link.connection)))
    };
    let (machine, connection) = link.ok_or_else(|| ORIGIN_UNREACHABLE.to_owned())?;
    let own = match probe(&*connection, &host, port).await {
        Ok(()) => None,
        Err(TransportError::Prohibited(_)) => {
            renew_key(state, &machine, &*connection).await?;
            let renewed = state
                .transport
                .connect(&machine)
                .await
                .map_err(|error| error.to_string())?;
            let renewed = OwnConnection(Rc::new(renewed));
            probe(&*renewed.0, &host, port)
                .await
                .map_err(|error| error.to_string())?;
            Some(renewed)
        }
        Err(error) => return Err(error.to_string()),
    };
    let carrier = own.as_ref().map_or(connection, |own| Rc::clone(&own.0));
    let forward = forward::open(carrier, address).await?;
    Ok((forward, own))
}

/// Whether the machine lets the phone reach the page's address. A server that does not answer there is none of the
/// page's opening: its load shows that.
async fn probe<C: Connection>(connection: &C, host: &str, port: u16) -> Result<(), TransportError> {
    match connection.forward(host, port).await {
        Ok(channel) => {
            let _ = channel.writer.close();
            Ok(())
        }
        Err(TransportError::Rejected(_)) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Asks the machine to renew the options of the phone's key.
async fn renew_key<T: Transport>(
    state: &State<T>,
    machine: &Machine,
    connection: &T::Connection,
) -> Result<(), String> {
    let key = pairing::key_sent(&state.transport.authorized_key(&machine.key_id)?)?;
    let form = OriginForm {
        peer: RemotePeer::Ngterm,
        ..connection.origin_form()
    };
    let line = cli_tail(form, &["phone", "upgrade", "--key", &key]);
    let host = shown_name(machine);
    let answered = sessions::run(connection, &line, UPGRADE_LIMIT).await?;
    let renewed = answered.status == 0;
    note!(
        INFO,
        tag::PAGE,
        "key options renewed for a page",
        machine = machine.id.as_str(),
        renewed = renewed
    );
    if renewed {
        return Ok(());
    }
    let refusal = format!("{host} does not let this phone open pages on its loopback");
    let reason = answered.stderr.lines().map(str::trim).find(|line| !line.is_empty());
    Err(match reason {
        Some(reason) => format!("{refusal}: {}", reason.trim_start_matches("Error: ")),
        None => refusal,
    })
}

/// Takes page `id` down once the connection of its forward is lost.
async fn watch_own<T: Transport>(state: Weak<State<T>>, id: Uuid, connection: Rc<T::Connection>) {
    connection.lost().await;
    if let Some(state) = state.upgrade() {
        take_down(&state, id, Some(Departure::Detached), PageEnd::Lost);
    }
}

// MARK: - page sessions

fn open_session<T: Transport>(state: &Rc<State<T>>, key: SessionKey) {
    let held = {
        let pages = state.pages.borrow();
        let row = pages.rows.get(&key);
        row.is_some_and(|row| !matches!(row.state, PageSessionState::Failed { .. }))
    };
    if held {
        return;
    }
    let ended = Rc::new(Notify::new());
    let task = tokio::task::spawn_local(hold(Rc::clone(state), key.clone(), Rc::clone(&ended))).abort_handle();
    let row = Row {
        state: PageSessionState::Opening,
        task,
        ended,
    };
    state.pages.borrow_mut().rows.insert(key.clone(), row);
    state.emit(MobileEvent::PageSession {
        machine_id: key.0,
        session_id: key.1,
        state: PageSessionState::Opening,
    });
}

fn close_session<T: Transport>(state: &State<T>, key: &SessionKey) {
    leave_session(state, key, PageEnd::Closed);
}

fn leave_session<T: Transport>(state: &State<T>, key: &SessionKey, end: PageEnd) {
    let row = state.pages.borrow_mut().rows.remove(key);
    if row.is_some()
        && let Some(id) = row_page(state, key)
    {
        take_down(state, id, None, end);
    }
}

fn row_place(key: &SessionKey) -> Place {
    Place {
        machine_id: key.0.clone(),
        session_id: key.1.clone(),
        pane_id: None,
        row: true,
    }
}

fn row_page<T: Transport>(state: &State<T>, key: &SessionKey) -> Option<Uuid> {
    state.pages.borrow().at(&row_place(key))
}

/// The catalog of `machine_id` lists `sessions` now: a page session it no longer lists is gone.
pub(super) fn listed<T: Transport>(state: &State<T>, machine_id: &str, sessions: &[RemoteSession]) {
    let gone: Vec<SessionKey> = {
        let pages = state.pages.borrow();
        let held = pages.rows.keys().filter(|key| key.0 == machine_id);
        held.filter(|key| !sessions.iter().any(|listed| listed.id == key.1))
            .cloned()
            .collect()
    };
    for key in gone {
        if row_page(state, &key).is_none() {
            // no page tells the app that this one goes
            let reason = ROW_GONE.to_owned();
            set_session(state, &key, PageSessionState::Failed { reason });
        }
        leave_session(state, &key, PageEnd::TakenBack);
    }
}

fn set_session<T: Transport>(state: &State<T>, key: &SessionKey, now: PageSessionState) {
    let changed = {
        let mut pages = state.pages.borrow_mut();
        let row = pages.rows.get_mut(key);
        row.is_some_and(|row| std::mem::replace(&mut row.state, now.clone()) != now)
    };
    if changed {
        state.emit(MobileEvent::PageSession {
            machine_id: key.0.clone(),
            session_id: key.1.clone(),
            state: now,
        });
    }
}

/// `machine_id` is connected again. A page session with no channel gets no new one that would load it again.
pub(super) fn machine_up<T: Transport>(state: &Rc<State<T>>, machine_id: &str) {
    let held: Vec<Uuid> = {
        let pages = state.pages.borrow();
        let rows = pages.open.iter().filter(|(_, shown)| {
            let place = &shown.page.place;
            place.row && place.machine_id == machine_id
        });
        rows.map(|(id, _)| *id).collect()
    };
    for id in held {
        with_page(state, id, Page::machine_back);
    }
}

/// Holds page session `key`: gets its page, and gets it again each time its channel ends. A refusal ends it.
async fn hold<T: Transport>(state: Rc<State<T>>, key: SessionKey, ended: Rc<Notify>) {
    loop {
        let began = tokio::time::Instant::now();
        let shown = claim(&state, &key)
            .await
            .and_then(|page| show_session(&state, &key, &page));
        match shown {
            Ok(()) => {
                set_session(&state, &key, PageSessionState::Live);
                ended.notified().await;
            }
            Err(Missed::Unreached) => {}
            Err(Missed::Refused(reason)) => {
                if let Some(id) = row_page(&state, &key) {
                    take_down(&state, id, None, PageEnd::TakenBack);
                }
                return set_session(&state, &key, PageSessionState::Failed { reason });
            }
        }
        let waits = match row_page(&state, &key) {
            Some(_) => PageSessionState::Reconnecting,
            None => PageSessionState::Opening,
        };
        set_session(&state, &key, waits);
        // a view that held for a while is claimed again at once
        tokio::time::sleep_until(began + CLAIM_PAUSE).await;
    }
}

/// The page of page session `key`, asked of its machine once.
async fn claim<T: Transport>(state: &Rc<State<T>>, key: &SessionKey) -> Result<PresentationPage, Missed> {
    let link = {
        let connections = state.connections.borrow();
        let link = connections.get(&key.0);
        link.map(|link| (Rc::clone(&link.connection), shown_name(&link.machine)))
    };
    let (connection, host) = link.ok_or(Missed::Unreached)?;
    let form = OriginForm {
        peer: RemotePeer::Ngterm,
        ..connection.origin_form()
    };
    let words = [
        "session",
        "overlay",
        "page-attach",
        "--target",
        key.1.as_str(),
        ACCEPT_FILES,
    ];
    let first = sessions::run(&*connection, &control_tail(form, &words), COMPANION_DEADLINE).await;
    let answered = match first {
        // a CLI that predates the option gets the line once more without it
        Ok(result) if result.refused_arguments() => {
            let plain = control_tail(form, &words[..words.len() - 1]);
            sessions::run(&*connection, &plain, COMPANION_DEADLINE).await
        }
        first => first,
    };
    let reply = answered.ok().as_ref().and_then(reply_of).ok_or(Missed::Unreached)?;
    let page = reply
        .result
        .as_ref()
        .and_then(|result| result.companion_page.clone())
        .and_then(|page| serde_json::from_value::<PresentationPage>(page).ok());
    match page.filter(|_| reply.ok) {
        Some(page) if loopback(&page).is_some() => {
            Err(format!("a page on {host}'s loopback cannot be shown on this device").into())
        }
        Some(page) => Ok(page),
        None => Err(reply
            .error
            .unwrap_or_else(|| format!("{host} did not hand the page over"))
            .into()),
    }
}

/// Shows the view `request` of page session `key`: in the page it has when that shows the same, else in a new one.
fn show_session<T: Transport>(
    state: &Rc<State<T>>,
    key: &SessionKey,
    request: &PresentationPage,
) -> Result<(), Missed> {
    let place = row_place(key);
    let app = RemotePeer::Ngterm;
    if let Some(id) = row_page(state, key) {
        let next = {
            let pages = state.pages.borrow();
            Page::new(request, place.clone(), app, &pages.theme, None)?
        };
        let same = {
            let pages = state.pages.borrow();
            pages.open.get(&id).is_some_and(|shown| shown.page.is_view_of(&next))
        };
        if same {
            if next.is_served() {
                open_channel(state, id, &key.0, (&request.token, app))?;
            }
            with_page(state, id, |page| page.go_on_as(&next));
            return Ok(());
        }
        take_down(state, id, None, PageEnd::TakenBack);
    }
    show(state, place, request, app, None).map(drop)
}
