//! The catalogs of headless machines on the actor ([`crate::catalog`]): a machine whose listing says it is headless is
//! followed from then on, its stream a local task on the machine's connection. The rows it reports take the place of the
//! listing's own-app rows; the other app's sessions and the listing's hint stay beside them ([`MobileEvent::Tree`]).
//! Its state arrives as [`MobileEvent::Catalog`].
//!
//! - The first attempt, and each after a loss, asks `version` first: a machine that advertises no usable catalog is
//!   refused for good, so its plain listing stays; one that does not answer is retried. The stream then opens with the
//!   hello; a gap or a bad frame subscribes again at once, for a fresh snapshot, and a lost stream or
//!   [`SILENCE_LIMIT`] of silence waits out [`retry_delay`] first.
//! - A desktop's windows are followed by [`window_feeds`], which every call here reaches too.
//! - A lost connection stops the stream and keeps the rows (Disconnected); the reconnect starts it again. A suspend does
//!   the same until resume. A disconnect, or a connect of the machine as edited, forgets the catalog.

use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use ngterm_core::catalog::frames::{self, CatalogFrame, CatalogQuestion, CatalogSession};
use ngterm_core::pane_env::uuid_string;
use ngterm_core::remote::not_live;
use ngterm_core::remote::origin::OriginForm;
use ngterm_core::remote::origin_replies::COMPANION_DEADLINE;
use ngterm_core::remote::ssh::{catalog_tail, control_tail};
use ngterm_proto::{ControlLiveEndpoint, ControlRemoteTree, RemotePeer, Response, VersionResult};
use tokio::sync::Notify;
use tokio::task::AbortHandle;
use uuid::Uuid;

use super::{State, pages, window_feeds};
use crate::api::MobileEvent;
use crate::applog::tag;
use crate::catalog::operations::Position;
use crate::catalog::{self, CatalogState, Mirror, SILENCE_LIMIT, retry_delay};
use crate::note;
use crate::presentation::RemoteLayout;
use crate::sessions::{self, RemoteSession};
use crate::transport::{Channel, ChannelEnd, ChannelOutput, ChannelWriter, Connection, Transport};

/// A machine's catalog as the actor follows it.
pub(super) struct Follow {
    pub(super) mirror: Mirror,
    task: Option<AbortHandle>,
    /// Woken each time the catalog moves or its state changes, for the actions waiting on a revision.
    pub(super) moved: Rc<Notify>,
    /// The layouts of the attached sessions, by session id ([`shown_layout`]).
    layouts: HashMap<String, Layouts>,
    /// Whether the machine holds its agents' questions for the phones and times its statuses; `None` before it answers
    /// `version`.
    holds_questions: Option<bool>,
}

/// An attached session's layout as its stream reported it, and as the app was told it.
struct Layouts {
    origin: RemoteLayout,
    shown: RemoteLayout,
}

impl Drop for Follow {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// `tree`, a listing of `machine_id` kept on its current connection: a headless ngterm that is not followed yet is from
/// now on.
pub(super) fn listed<T: Transport>(state: &Rc<State<T>>, machine_id: &str, host: &str, tree: &ControlRemoteTree) {
    window_feeds::listed(state, machine_id, tree);
    if tree.headless != Some(true) || tree.endpoint.peer() != RemotePeer::Ngterm {
        return;
    }
    if state.catalogs.borrow().contains_key(machine_id) {
        return;
    }
    note!(INFO, tag::SESSIONS, "catalog followed", machine = machine_id);
    state.catalogs.borrow_mut().insert(
        machine_id.to_owned(),
        Follow {
            mirror: Mirror::new(host),
            task: None,
            moved: Rc::default(),
            layouts: HashMap::new(),
            holds_questions: None,
        },
    );
    emit_state(state, machine_id);
    start_server(state, machine_id);
}

/// Starts `machine_id`'s stream on its current connection, the last one replaced; nothing for a machine not followed,
/// refused, or without a connection.
pub(super) fn start<T: Transport>(state: &Rc<State<T>>, machine_id: &str) {
    window_feeds::start(state, machine_id);
    start_server(state, machine_id);
}

fn start_server<T: Transport>(state: &Rc<State<T>>, machine_id: &str) {
    let link = state
        .connections
        .borrow()
        .get(machine_id)
        .map(|link| (Rc::clone(&link.connection), super::shown_name(&link.machine)));
    let Some((connection, host)) = link else { return };
    let mut catalogs = state.catalogs.borrow_mut();
    let Some(follow) = catalogs
        .get_mut(machine_id)
        .filter(|follow| !follow.mirror.is_refused())
    else {
        return;
    };
    if let Some(task) = follow.task.take() {
        task.abort();
    }
    let run = follow_stream(Rc::downgrade(state), machine_id.to_owned(), connection, host);
    follow.task = Some(tokio::task::spawn_local(run).abort_handle());
}

/// `machine_id`'s connection went for `reason` (lost or suspended): the stream stops, the rows stay, Disconnected.
pub(super) fn stop<T: Transport>(state: &State<T>, machine_id: &str, reason: &str) {
    window_feeds::stop(state, machine_id, reason);
    if let Some(follow) = state.catalogs.borrow_mut().get_mut(machine_id)
        && let Some(task) = follow.task.take()
    {
        task.abort();
    }
    with_mirror(
        state,
        machine_id,
        |mirror| mirror.connection_lost(reason.to_owned()),
        |()| false,
    );
}

/// `machine_id` was disconnected or edited: its catalog goes.
pub(super) fn forget<T: Transport>(state: &State<T>, machine_id: &str) {
    window_feeds::forget(state, machine_id);
    let gone = state.catalogs.borrow_mut().remove(machine_id);
    if let Some(follow) = gone {
        follow.moved.notify_waiters();
    }
}

/// The sessions of `machine_id` as the app shows them: its catalog's rows, or without a catalog to list from, those of
/// `tree` as they are; `None` when it has neither.
pub(super) fn rows<T: Transport>(
    state: &State<T>,
    machine_id: &str,
    tree: Option<&ControlRemoteTree>,
) -> Option<Vec<RemoteSession>> {
    let mut rows = catalog_rows(state, machine_id, tree).or_else(|| tree.map(sessions::listed_sessions))?;
    let served = state
        .catalogs
        .borrow()
        .get(machine_id)
        .map(|follow| follow.holds_questions);
    let timed = served.unwrap_or_else(|| window_feeds::times_statuses(state, machine_id));
    let own = rows
        .iter_mut()
        .filter(|row| row.peer == Some(RemotePeer::Ngterm.into()));
    for row in own {
        row.status_timed = timed;
    }
    Some(rows)
}

/// The rows of `machine_id`'s catalog, with what `tree` adds, then the sessions `tree` lists that a plain command made
/// there and the catalog does not hold yet, then the sessions `tree` lists of the machine's other app; `None` while it
/// has no catalog to list from.
fn catalog_rows<T: Transport>(
    state: &State<T>,
    machine_id: &str,
    tree: Option<&ControlRemoteTree>,
) -> Option<Vec<RemoteSession>> {
    if let Some(rows) = window_feeds::rows(state, machine_id, tree) {
        return Some(rows);
    }
    let catalogs = state.catalogs.borrow();
    let follow = catalogs.get(machine_id)?;
    let mirror = &follow.mirror;
    let catalog = mirror.catalog()?;
    let mut rows = catalog::rows(catalog, tree);
    let connected = *mirror.state() == CatalogState::Connected;
    for row in &mut rows {
        row.stale = !connected;
    }
    let (own, other): (Vec<_>, Vec<_>) = tree
        .map(sessions::listed_sessions)
        .unwrap_or_default()
        .into_iter()
        .partition(|listed| listed.peer == Some(RemotePeer::Ngterm.into()));
    rows.extend(own.into_iter().filter(|listed| {
        mirror
            .added()
            .iter()
            .any(|added| added.eq_ignore_ascii_case(&listed.id))
    }));
    // the other app of a machine that runs both is not in the catalog: its sessions stay as listed
    rows.extend(other);
    Some(rows)
}

/// Reports `machine_id`'s sessions: its catalog's rows, with its kept listing's statuses and the other app's sessions,
/// or without a catalog to list from, its kept listing as it is; the listing's hint either way; nothing when it has
/// neither.
pub(super) fn report<T: Transport>(state: &State<T>, machine_id: &str) {
    let listed = {
        let listings = state.listings.borrow();
        let tree = listings.get(machine_id).and_then(|kept| kept.tree.as_ref());
        let hint = tree.and_then(not_live::hint);
        rows(state, machine_id, tree).map(|rows| (rows, hint))
    };
    if let Some((sessions, hint)) = listed {
        if lists_pages(state, machine_id) {
            pages::listed(state, machine_id, &sessions);
        }
        state.emit(MobileEvent::Tree {
            machine_id: machine_id.to_owned(),
            sessions,
            hint,
        });
    }
}

/// Whether `machine_id`'s rows come from a catalog, which lists its page sessions too.
fn lists_pages<T: Transport>(state: &State<T>, machine_id: &str) -> bool {
    window_feeds::read(state, machine_id, |feed| Some(feed.sessions().next().is_some())).unwrap_or(false)
        || state
            .catalogs
            .borrow()
            .get(machine_id)
            .is_some_and(|follow| follow.mirror.catalog().is_some())
}

fn emit_state<T: Transport>(state: &State<T>, machine_id: &str) {
    let current = state
        .catalogs
        .borrow()
        .get(machine_id)
        .map(|follow| follow.mirror.state().clone());
    if let Some(catalog_state) = current {
        state.emit(MobileEvent::Catalog {
            machine_id: machine_id.to_owned(),
            state: catalog_state,
        });
    }
}

/// Runs `act` on `machine_id`'s mirror, then reports what changed: its state, and its rows when they moved, went with a
/// refusal, or became stale with a loss.
fn with_mirror<T: Transport, R>(
    state: &State<T>,
    machine_id: &str,
    act: impl FnOnce(&mut Mirror) -> R,
    moved: impl FnOnce(&R) -> bool,
) -> Option<R> {
    let (answer, state_changed, rows_moved) = {
        let mut catalogs = state.catalogs.borrow_mut();
        let follow = catalogs.get_mut(machine_id)?;
        let before = follow.mirror.state().clone();
        let answer = act(&mut follow.mirror);
        let state_changed = before != *follow.mirror.state();
        let rows_changed = match follow.mirror.state() {
            CatalogState::Refused { .. } => true,
            CatalogState::Disconnected { .. } => follow.mirror.catalog().is_some(),
            CatalogState::Connecting | CatalogState::Connected => false,
        };
        let rows_moved = moved(&answer) || (state_changed && rows_changed);
        if state_changed || rows_moved {
            follow.moved.notify_waiters();
        }
        (answer, state_changed, rows_moved)
    };
    if state_changed {
        emit_state(state, machine_id);
    }
    if rows_moved {
        report(state, machine_id);
        let relaid = relaid(state, machine_id);
        state.observed(relaid);
    }
    Some(answer)
}

/// How one subscription ended.
pub(super) enum Ended {
    /// Subscribe again at once, for a fresh snapshot.
    Resubscribe,
    /// The stream was lost: retry after the next delay.
    Lost(String),
    /// The machine cannot serve a catalog, or it is no longer followed.
    Done,
}

/// The stream of `machine_id` on `connection`, until the machine cannot serve one or the task is aborted.
async fn follow_stream<T: Transport>(
    state: Weak<State<T>>,
    machine_id: String,
    connection: Rc<T::Connection>,
    host: String,
) {
    let mut attempt = 0;
    let mut probed = false;
    loop {
        let refusal = if probed {
            Ok(None)
        } else {
            probe(&state, &machine_id, &*connection, &host).await
        };
        let ended = match refusal {
            Err(reason) => Ended::Lost(reason),
            Ok(Some(refusal)) => {
                let Some(state) = state.upgrade() else { return };
                with_mirror(&state, &machine_id, |mirror| mirror.refuse(refusal), |()| false);
                return;
            }
            Ok(None) => {
                probed = true;
                subscribe(&state, &machine_id, &connection, &host, &mut attempt).await
            }
        };
        match ended {
            Ended::Done => return,
            Ended::Resubscribe => {}
            Ended::Lost(reason) => {
                probed = false;
                {
                    let Some(state) = state.upgrade() else { return };
                    note!(
                        WARN,
                        tag::SESSIONS,
                        "catalog lost",
                        machine = machine_id.as_str(),
                        attempt = attempt
                    );
                    with_mirror(&state, &machine_id, |mirror| mirror.connection_lost(reason), |()| false);
                }
                tokio::time::sleep(retry_delay(attempt)).await;
                attempt += 1;
            }
        }
    }
}

/// `Some` refusal when `host` advertises no usable catalog.
///
/// # Errors
///
/// It did not answer.
async fn probe<T: Transport>(
    state: &Weak<State<T>>,
    machine_id: &str,
    connection: &T::Connection,
    host: &str,
) -> Result<Option<String>, String> {
    let versions = version(connection, host).await?.versions;
    let refusal = catalog::version_refusal(host, versions.as_ref());
    if let Some(state) = state.upgrade()
        && let Some(follow) = state.catalogs.borrow_mut().get_mut(machine_id)
    {
        follow.holds_questions =
            Some(refusal.is_none() && versions.is_some_and(|versions| versions.status_since == Some(true)));
    }
    Ok(refusal)
}

/// The `version` of the ngterm on `host`.
///
/// # Errors
///
/// It did not answer.
pub(super) async fn version<C: Connection>(connection: &C, host: &str) -> Result<VersionResult, String> {
    let form = OriginForm {
        peer: RemotePeer::Ngterm,
        ..connection.origin_form()
    };
    let no_answer = || format!("{host} did not answer");
    let result = sessions::run(connection, &control_tail(form, &["version"]), COMPANION_DEADLINE)
        .await
        .map_err(|_| no_answer())?;
    let reply: Response<VersionResult> = (result.status == 0)
        .then(|| serde_json::from_str(result.stdout.trim()).ok())
        .flatten()
        .filter(|reply: &Response<VersionResult>| reply.ok)
        .ok_or_else(no_answer)?;
    reply.result.ok_or_else(no_answer)
}

/// Opens a catalog stream on `connection` with `hello`.
///
/// # Errors
///
/// Why there is no stream.
pub(super) async fn open<C: Connection>(connection: &C, host: &str, hello: &CatalogFrame) -> Result<Channel, String> {
    let channel = connection
        .exec(&catalog_tail(connection.origin_shell()), None)
        .await
        .map_err(|error| error.to_string())?;
    let line = frames::encode(hello).map_err(|error| error.to_string())?;
    if channel.writer.write(&line) {
        Ok(channel)
    } else {
        Err(format!("the catalog stream from {host} ended"))
    }
}

/// Why a stream that stayed quiet too long is lost.
pub(super) fn silent(host: &str) -> String {
    format!("no word from {host} for {} seconds", SILENCE_LIMIT.as_secs())
}

/// The lines of a catalog stream, and what it said on its standard error.
#[derive(Default)]
pub(super) struct Lines {
    pending: Vec<u8>,
    stderr: Vec<u8>,
}

impl Lines {
    /// The lines that `output` completes, their newlines stripped.
    ///
    /// # Errors
    ///
    /// Why the stream from `host` ended, once it did.
    pub(super) fn take(&mut self, output: ChannelOutput, host: &str) -> Result<Vec<Vec<u8>>, String> {
        match output {
            ChannelOutput::Data(bytes) => self.pending.extend_from_slice(&bytes),
            ChannelOutput::Stderr(bytes) => self.stderr.extend_from_slice(&bytes),
            ChannelOutput::End(end) => {
                let said = String::from_utf8_lossy(&self.stderr).trim().to_owned();
                let reason = match end {
                    _ if !said.is_empty() => said,
                    ChannelEnd::Lost(reason) => reason,
                    ChannelEnd::Exit { code, .. } => {
                        code.map_or_else(|| "it was stopped".to_owned(), |code| format!("exit status {code}"))
                    }
                };
                return Err(format!("the catalog stream from {host} ended: {reason}"));
            }
        }
        let mut lines = Vec::new();
        while let Some(at) = self.pending.iter().position(|&byte| byte == b'\n') {
            let mut line: Vec<u8> = self.pending.drain(..=at).collect();
            line.pop();
            lines.push(line);
        }
        Ok(lines)
    }
}

/// One subscription: the hello, then each frame into the mirror until the stream ends or asks for a fresh snapshot.
async fn subscribe<T: Transport>(
    state: &Weak<State<T>>,
    machine_id: &str,
    connection: &Rc<T::Connection>,
    host: &str,
    attempt: &mut usize,
) -> Ended {
    {
        let Some(state) = state.upgrade() else {
            return Ended::Done;
        };
        if with_mirror(&state, machine_id, Mirror::subscribing, |()| false).is_none() {
            return Ended::Done;
        }
    }
    let mut channel = match open(&**connection, host, &catalog::hello()).await {
        Ok(channel) => channel,
        Err(reason) => return Ended::Lost(reason),
    };
    let mut lines = Lines::default();
    let ended = loop {
        let Ok(output) = tokio::time::timeout(SILENCE_LIMIT, channel.reader.read()).await else {
            break Ended::Lost(silent(host));
        };
        let taken = match lines.take(output, host) {
            Ok(taken) => taken,
            Err(reason) => break Ended::Lost(reason),
        };
        if let Some(ended) = take_lines(state, machine_id, taken, &channel.writer, attempt) {
            break ended;
        }
    };
    // a channel already gone has nothing to close
    let _ = channel.writer.close();
    ended
}

/// Feeds `lines` to the mirror, answering on `writer`; how the subscription ends, if a line ended
/// it.
fn take_lines<T: Transport>(
    state: &Weak<State<T>>,
    machine_id: &str,
    lines: Vec<Vec<u8>>,
    writer: &ChannelWriter,
    attempt: &mut usize,
) -> Option<Ended> {
    for line in lines {
        let Some(state) = state.upgrade() else {
            return Some(Ended::Done);
        };
        let Ok(frame) = frames::decode(&line) else {
            note!(WARN, tag::SESSIONS, "catalog frame unreadable", machine = machine_id);
            return Some(Ended::Resubscribe);
        };
        let received = with_mirror(
            &state,
            machine_id,
            |mirror| (mirror.receive(frame), mirror.state().clone(), mirror.needs_snapshot()),
            |(received, ..)| received.moved,
        );
        let Some((received, catalog_state, needs_snapshot)) = received else {
            return Some(Ended::Done);
        };
        if let Some(reply) = received.reply.as_ref().and_then(|reply| frames::encode(reply).ok()) {
            // a stream gone under the ack ends on its own
            let _ = writer.write(&reply);
        }
        match catalog_state {
            CatalogState::Connected => *attempt = 0,
            CatalogState::Refused { .. } => return Some(Ended::Done),
            CatalogState::Connecting | CatalogState::Disconnected { .. } => {}
        }
        if needs_snapshot {
            return Some(Ended::Resubscribe);
        }
    }
    None
}

/// Where `machine_id`'s catalog is, for an action decided now; `None` unless its stream is up.
pub(super) fn position<T: Transport>(state: &State<T>, machine_id: &str) -> Option<Position> {
    state.catalogs.borrow().get(machine_id)?.mirror.position()
}

/// Whether `machine_id`, a headless machine, holds its agents' questions for the phones.
pub(super) fn holds_questions<T: Transport>(state: &State<T>, machine_id: &str) -> bool {
    let catalogs = state.catalogs.borrow();
    catalogs
        .get(machine_id)
        .is_some_and(|follow| follow.holds_questions == Some(true))
}

/// The question `id` that `pane_id` holds, in `machine_id`'s catalog.
pub(super) fn question<T: Transport>(
    state: &State<T>,
    machine_id: &str,
    pane_id: &str,
    id: &str,
) -> Option<CatalogQuestion> {
    let catalogs = state.catalogs.borrow();
    let catalog = catalogs.get(machine_id)?.mirror.catalog()?;
    let sessions = catalog.workspaces.iter().flat_map(|workspace| &workspace.sessions);
    window_feeds::question(sessions, pane_id, id)
}

/// What `check` finds in `machine_id`'s mirror, as soon as it does, within `budget`; `None` when it runs out or the
/// catalog is forgotten.
pub(super) async fn wait_for<T: Transport, R>(
    state: &State<T>,
    machine_id: &str,
    budget: Duration,
    check: impl Fn(&Mirror) -> Option<R>,
) -> Option<R> {
    let until = tokio::time::Instant::now() + budget;
    loop {
        let moved = Rc::clone(&state.catalogs.borrow().get(machine_id)?.moved);
        // made before the check, so a move between the check and the wait still wakes it
        let notified = moved.notified();
        if let Some(found) = check(&state.catalogs.borrow().get(machine_id)?.mirror) {
            return Some(found);
        }
        tokio::time::timeout_at(until, notified).await.ok()?;
    }
}

/// `machine_id`'s catalog without session `id` and its companions, which a plain End Session closed there; the stream
/// brings the same change later.
pub(super) fn forget_session<T: Transport>(state: &State<T>, machine_id: &str, id: &str) {
    window_feeds::change(state, machine_id, |feed| feed.forget(id));
    if let Some(follow) = state.catalogs.borrow_mut().get_mut(machine_id) {
        follow.mirror.forget(id);
    }
}

/// `machine_id`'s catalog with session `id` named `name`, as a plain Rename Session named it there; the stream brings
/// the same change later.
pub(super) fn rename_session<T: Transport>(state: &State<T>, machine_id: &str, id: &str, name: &str) {
    window_feeds::change(state, machine_id, |feed| feed.rename(id, name));
    if let Some(follow) = state.catalogs.borrow_mut().get_mut(machine_id) {
        follow.mirror.rename(id, name);
    }
}

/// `machine_id`'s catalog shows session `id`, which a plain command made there, from the listing until the catalog
/// holds it.
pub(super) fn add_session<T: Transport>(state: &State<T>, machine_id: &str, id: &str) {
    window_feeds::change(state, machine_id, |feed| feed.add(id));
    if let Some(follow) = state.catalogs.borrow_mut().get_mut(machine_id) {
        follow.mirror.add(id);
    }
}

/// Why `session_id`, a row of `machine_id`'s catalog, is not attached: a page shows no terminal, and an ended session
/// with no scratch has nothing to show (upstream's `the session has ended on HOST`). `None` for any other row.
pub(super) fn attach_refusal<T: Transport>(state: &State<T>, machine_id: &str, session_id: &str) -> Option<String> {
    if let Some(refusal) = window_feeds::read(state, machine_id, |feed| {
        Some(refusal(feed.session(session_id)?, feed.host()))
    }) {
        return refusal;
    }
    let catalogs = state.catalogs.borrow();
    let mirror = &catalogs.get(machine_id)?.mirror;
    refusal(catalog::session(mirror.catalog()?, session_id)?, mirror.host())
}

fn refusal(session: &CatalogSession, host: &str) -> Option<String> {
    if catalog::is_page(session) {
        return Some(format!(
            "{} is a page on {host}; this app shows terminal sessions only",
            session.fields.name
        ));
    }
    catalog::has_ended(session).then(|| format!("the session has ended on {host}"))
}

/// What the app shows of `event`: the layout of an attached session of a followed catalog is
/// [`shown_layout`], and any other event is as it came.
pub(super) fn as_shown<T: Transport>(state: &State<T>, event: MobileEvent) -> MobileEvent {
    match event {
        MobileEvent::SessionLayout {
            machine_id,
            session_id,
            layout,
        } => {
            let layout = shown_layout(state, &machine_id, &session_id, layout);
            MobileEvent::SessionLayout {
                machine_id,
                session_id,
                layout,
            }
        }
        event => event,
    }
}

/// The layout the app shows of `origin`, the one the stream of `session_id` reported: a row that ended while its
/// server scratch runs shows that scratch alone, as its panes are gone. Upstream's `refreshCatalogOrigin` only points
/// such a row at its scratch's server; the swap of the layout is the phone's own. Both layouts are kept, so that a
/// later catalog change can show the other ([`relaid`]).
fn shown_layout<T: Transport>(
    state: &State<T>,
    machine_id: &str,
    session_id: &str,
    origin: RemoteLayout,
) -> RemoteLayout {
    let mut catalogs = state.catalogs.borrow_mut();
    let Some(follow) = catalogs.get_mut(machine_id) else {
        return origin;
    };
    let shown = scratch_layout(&follow.mirror, session_id).unwrap_or_else(|| origin.clone());
    follow.layouts.insert(
        session_id.to_owned(),
        Layouts {
            origin,
            shown: shown.clone(),
        },
    );
    shown
}

/// The layout of a row of `mirror` that ended while its server scratch runs: the scratch alone.
fn scratch_layout(mirror: &Mirror, session_id: &str) -> Option<RemoteLayout> {
    let session = catalog::session(mirror.catalog()?, session_id)?;
    if session.fields.lifecycle != frames::Lifecycle::Ended {
        return None;
    }
    let scratch = uuid_string(session.fields.scratch.as_ref()?.pane.identity);
    Some(RemoteLayout {
        panes: vec![scratch.clone()],
        primary: scratch,
        axis: None,
        shown: false,
    })
}

/// The layout events of `machine_id`'s attached sessions whose shown layout the catalog changed: a row that ended
/// with its scratch shows the scratch, and one whose scratch went shows its stream's layout again.
fn relaid<T: Transport>(state: &State<T>, machine_id: &str) -> Vec<MobileEvent> {
    let mut catalogs = state.catalogs.borrow_mut();
    let Some(Follow { mirror, layouts, .. }) = catalogs.get_mut(machine_id) else {
        return Vec::new();
    };
    let mut events = Vec::new();
    for (session_id, kept) in layouts.iter_mut() {
        let shown = scratch_layout(mirror, session_id).unwrap_or_else(|| kept.origin.clone());
        if shown != kept.shown {
            kept.shown = shown.clone();
            events.push(MobileEvent::SessionLayout {
                machine_id: machine_id.to_owned(),
                session_id: session_id.clone(),
                layout: shown,
            });
        }
    }
    events
}

/// `machine_id`'s session `session_id` is detached: its layouts go.
pub(super) fn detached<T: Transport>(state: &State<T>, machine_id: &str, session_id: &str) {
    if let Some(follow) = state.catalogs.borrow_mut().get_mut(machine_id) {
        follow.layouts.remove(session_id);
    }
}

/// The daemon and endpoint of `pane`, the server scratch of session `session_id`, a row of `machine_id`'s catalog.
pub(super) fn scratch_pane<T: Transport>(
    state: &State<T>,
    machine_id: &str,
    session_id: &str,
    pane: Uuid,
) -> Option<(String, ControlLiveEndpoint)> {
    let catalogs = state.catalogs.borrow();
    let catalog = catalogs.get(machine_id)?.mirror.catalog()?;
    let scratch = &catalog::session(catalog, session_id)?.fields.scratch.as_ref()?.pane;
    (scratch.identity == pane).then(|| (scratch.daemon.clone(), scratch.endpoint.clone()))
}

/// The row of session `id` once `machine_id`'s catalog shows it attachable (with its panes) or ended, within `budget`.
pub(super) async fn shown<T: Transport>(
    state: &State<T>,
    machine_id: &str,
    id: &str,
    budget: Duration,
) -> Option<RemoteSession> {
    wait_for(state, machine_id, budget, |mirror| {
        let catalog = mirror.catalog()?;
        catalog::session(catalog, id)
            .filter(|session| !session.panes.is_empty() || session.fields.lifecycle == frames::Lifecycle::Ended)?;
        let listings = state.listings.borrow();
        let tree = listings.get(machine_id).and_then(|kept| kept.tree.as_ref());
        catalog::rows(catalog, tree)
            .into_iter()
            .find(|row| row.id.eq_ignore_ascii_case(id))
    })
    .await
}

/// Whether `machine_id`'s catalog holds session `id`.
pub(super) fn holds<T: Transport>(state: &State<T>, machine_id: &str, id: &str) -> bool {
    let catalogs = state.catalogs.borrow();
    catalogs
        .get(machine_id)
        .and_then(|follow| follow.mirror.catalog())
        .is_some_and(|catalog| catalog::session(catalog, id).is_some())
}
