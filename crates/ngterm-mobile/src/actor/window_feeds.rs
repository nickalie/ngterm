//! The desktops' all-windows catalog streams on the actor ([`crate::catalog::windows`]), followed only while the app asks
//! for it. A desktop that serves no windows keeps its plain listing, and the app hears only that it times no status.
//!
//! The user can update, downgrade or restart the desktop under a live connection. Thus each stream asks `version`
//! first, and its answer replaces [`Follow::feed`] and [`Follow::holds_questions`], the only things kept of the
//! desktop. A refusal empties the feed and ends the task. The next listing or connection asks again (upstream's
//! `HostSessions.loadServed`), also a stream that waits for its next try.

use std::collections::HashMap;
use std::rc::{Rc, Weak};

use ngterm_core::catalog::frames::{self, CatalogFrame, CatalogSession};
use ngterm_core::remote::peer::RemotePeer;
use ngterm_proto::ControlRemoteTree;
use tokio::sync::Notify;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::State;
use super::catalogs::{self, Ended, Lines};
use crate::api::MobileEvent;
use crate::applog::tag;
use crate::catalog::windows::{End, WindowFeed};
use crate::catalog::{self, CatalogState, SILENCE_LIMIT, retry_delay};
use crate::note;
use crate::sessions::{self, RemoteSession};
use crate::transport::{Channel, ChannelWriter, Transport};

#[derive(Default)]
pub(super) struct Feeds {
    /// Whether the app wants the desktops' windows followed.
    wanted: bool,
    follows: HashMap<String, Follow>,
}

#[derive(Default)]
struct Follow {
    /// `None` leaves the machine to its plain listing.
    feed: Option<WindowFeed>,
    /// Whether the desktop holds its agents' questions for the phones and times its statuses; `None` before it answers
    /// `version`.
    holds_questions: Option<bool>,
    task: Option<AbortHandle>,
    /// Ends the task's wait for its next try.
    hurry: Rc<Notify>,
}

impl Follow {
    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Drop for Follow {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Follows the desktops from now on, or gives them back to their plain listings.
pub(super) fn follow<T: Transport>(state: &Rc<State<T>>, wanted: bool) {
    state.windows.borrow_mut().wanted = wanted;
    if wanted {
        let trees: Vec<(String, ControlRemoteTree)> = state
            .listings
            .borrow()
            .iter()
            .filter_map(|(id, kept)| Some((id.clone(), kept.tree.clone()?)))
            .collect();
        for (machine_id, tree) in trees {
            listed(state, &machine_id, &tree);
        }
        return;
    }
    let follows = std::mem::take(&mut state.windows.borrow_mut().follows);
    for machine_id in follows.into_keys() {
        catalogs::report(state, &machine_id);
    }
}

/// `tree`, a listing of `machine_id`: a desktop ngterm in it is followed from now on, and one that refused or that waits
/// for its next try is asked again at once.
pub(super) fn listed<T: Transport>(state: &Rc<State<T>>, machine_id: &str, tree: &ControlRemoteTree) {
    if desktop(tree).is_none() {
        return;
    }
    {
        let mut feeds = state.windows.borrow_mut();
        if !feeds.wanted {
            return;
        }
        let follow = feeds.follows.entry(machine_id.to_owned()).or_default();
        if follow.task.as_ref().is_some_and(|task| !task.is_finished()) {
            // unlike `notify_one`, this leaves nothing behind for a stream that is up
            follow.hurry.notify_waiters();
            return;
        }
    }
    start(state, machine_id);
}

/// The desktop ngterm of a machine's listing.
fn desktop(tree: &ControlRemoteTree) -> Option<&ControlRemoteTree> {
    tree.apps()
        .find(|app| app.headless != Some(true) && app.endpoint.peer() == RemotePeer::Ngterm)
}

/// Starts `machine_id`'s stream on its current connection.
pub(super) fn start<T: Transport>(state: &Rc<State<T>>, machine_id: &str) {
    let link = state
        .connections
        .borrow()
        .get(machine_id)
        .map(|link| (Rc::clone(&link.connection), super::shown_name(&link.machine)));
    let Some((connection, host)) = link else { return };
    let mut feeds = state.windows.borrow_mut();
    let Some(follow) = feeds.follows.get_mut(machine_id) else {
        return;
    };
    follow.stop();
    let hurry = Rc::clone(&follow.hurry);
    let run = run(Rc::downgrade(state), machine_id.to_owned(), connection, host, hurry);
    follow.task = Some(tokio::task::spawn_local(run).abort_handle());
}

/// `machine_id`'s connection went for `reason`: the rows stay, stale.
pub(super) fn stop<T: Transport>(state: &State<T>, machine_id: &str, reason: &str) {
    if let Some(follow) = state.windows.borrow_mut().follows.get_mut(machine_id) {
        follow.stop();
    }
    with_feed(state, machine_id, |feed| {
        feed.lost(reason);
        true
    });
}

pub(super) fn forget<T: Transport>(state: &State<T>, machine_id: &str) {
    state.windows.borrow_mut().follows.remove(machine_id);
}

pub(super) fn clear<T: Transport>(state: &State<T>) {
    state.windows.borrow_mut().follows.clear();
}

/// Whether the desktop `machine_id` holds questions for the phones.
pub(super) fn holds_questions<T: Transport>(state: &State<T>, machine_id: &str) -> bool {
    times_statuses(state, machine_id) == Some(true)
}

/// Whether the desktop `machine_id` says when its statuses changed, which came with the held questions; `None` while the
/// app does not know.
pub(super) fn times_statuses<T: Transport>(state: &State<T>, machine_id: &str) -> Option<bool> {
    state.windows.borrow().follows.get(machine_id)?.holds_questions
}

/// What `read` finds in the feed of `machine_id`.
pub(super) fn read<T: Transport, R>(
    state: &State<T>,
    machine_id: &str,
    read: impl FnOnce(&WindowFeed) -> Option<R>,
) -> Option<R> {
    read(state.windows.borrow().follows.get(machine_id)?.feed.as_ref()?)
}

/// Applies a plain command's own change to the feed of `machine_id`; the stream brings the same change later.
pub(super) fn change<T: Transport>(state: &State<T>, machine_id: &str, change: impl FnOnce(&mut WindowFeed)) {
    if let Some(follow) = state.windows.borrow_mut().follows.get_mut(machine_id)
        && let Some(feed) = &mut follow.feed
    {
        change(feed);
    }
}

/// The app that lists session `id`, when only a window's catalog holds it.
pub(super) fn app_of<'a, T: Transport>(
    state: &State<T>,
    machine_id: &str,
    id: &str,
    tree: &'a ControlRemoteTree,
) -> Option<&'a ControlRemoteTree> {
    read(state, machine_id, |feed| feed.session(id).map(|_| ()))?;
    desktop(tree)
}

/// The rows of `machine_id`'s windows in the desktop's order, with the plain listing of a window that has no catalog,
/// then the sessions that `tree` lists of the machine's other app; `None` before the first window list.
pub(super) fn rows<T: Transport>(
    state: &State<T>,
    machine_id: &str,
    tree: Option<&ControlRemoteTree>,
) -> Option<Vec<RemoteSession>> {
    let feeds = state.windows.borrow();
    let feed = feeds.follows.get(machine_id)?.feed.as_ref()?;
    if feed.windows().is_empty() && *feed.state() != CatalogState::Connected {
        return None;
    }
    let (own, other): (Vec<_>, Vec<_>) = tree
        .map(sessions::listed_sessions)
        .unwrap_or_default()
        .into_iter()
        .partition(|listed| listed.peer == Some(RemotePeer::Ngterm.into()));
    let mut rows = Vec::new();
    for window in feed.windows() {
        let id = ngterm_core::pane_env::uuid_string(window.id);
        let mirror = feed.mirror(window.id);
        let Some((mirror, catalog)) = mirror.and_then(|mirror| Some((mirror, mirror.catalog()?))) else {
            let listed = own.iter().filter(|row| {
                row.window_id
                    .as_deref()
                    .is_some_and(|window| window.eq_ignore_ascii_case(&id))
            });
            rows.extend(listed.cloned());
            continue;
        };
        let connected = *mirror.state() == CatalogState::Connected;
        rows.extend(catalog::rows(catalog, tree).into_iter().map(|row| RemoteSession {
            window_id: Some(id.clone()),
            window_name: window.name.clone(),
            stale: !connected,
            ..row
        }));
    }
    let added = own.into_iter().filter(|row| {
        let made = feed.added().iter().any(|added| added.eq_ignore_ascii_case(&row.id));
        made && !rows.iter().any(|shown| shown.id.eq_ignore_ascii_case(&row.id))
    });
    let added: Vec<RemoteSession> = added.collect();
    rows.extend(added);
    rows.extend(other);
    Some(rows)
}

/// The held question `id` of `pane_id` in any session of `sessions`.
pub(super) fn question<'a>(
    mut sessions: impl Iterator<Item = &'a CatalogSession>,
    pane_id: &str,
    id: &str,
) -> Option<frames::CatalogQuestion> {
    sessions.find_map(|session| {
        session
            .fields
            .question
            .clone()
            .filter(|held| held.ask.id == id && held.pane.to_string().eq_ignore_ascii_case(pane_id))
    })
}

/// Runs `act` on `machine_id`'s feed, then reports what changed; `act` says whether the rows moved. `false` when the
/// desktop serves no windows.
fn with_feed<T: Transport>(state: &State<T>, machine_id: &str, act: impl FnOnce(&mut WindowFeed) -> bool) -> bool {
    let changed = {
        let mut feeds = state.windows.borrow_mut();
        let follow = feeds.follows.get_mut(machine_id);
        let Some(feed) = follow.and_then(|follow| follow.feed.as_mut()) else {
            return false;
        };
        let before = feed.state().clone();
        let moved = act(feed);
        let now = feed.state().clone();
        (moved, (before != now).then_some(now))
    };
    if let Some(now) = changed.1 {
        state.emit(MobileEvent::Catalog {
            machine_id: machine_id.to_owned(),
            state: now,
        });
    }
    if changed.0 {
        catalogs::report(state, machine_id);
    }
    true
}

/// The desktop does not serve this app: the plain listing takes the place of what it served.
fn refuse<T: Transport>(state: &State<T>, machine_id: &str, reason: String) {
    let (served, untimed) = {
        let mut feeds = state.windows.borrow_mut();
        let Some(follow) = feeds.follows.get_mut(machine_id) else {
            return;
        };
        let told = follow.holds_questions.replace(false);
        (follow.feed.take().is_some(), told != Some(false))
    };
    if served {
        state.emit(MobileEvent::Catalog {
            machine_id: machine_id.to_owned(),
            state: CatalogState::Refused { reason },
        });
    }
    if served || untimed {
        catalogs::report(state, machine_id);
    }
}

async fn run<T: Transport>(
    state: Weak<State<T>>,
    machine_id: String,
    connection: Rc<T::Connection>,
    host: String,
    hurry: Rc<Notify>,
) {
    let mut attempt = 0;
    loop {
        let ended = match serves(&state, &machine_id, &*connection, &host).await {
            Ok(true) => subscribe(&state, &machine_id, &*connection, &host, &mut attempt).await,
            Ok(false) => return,
            Err(reason) => Ended::Lost(reason),
        };
        let Some(live) = state.upgrade() else { return };
        match ended {
            Ended::Done => return,
            Ended::Resubscribe => {}
            Ended::Lost(reason) => {
                note!(
                    WARN,
                    tag::SESSIONS,
                    "window catalogs lost",
                    machine = machine_id.as_str(),
                    attempt = attempt
                );
                with_feed(&live, &machine_id, |feed| {
                    feed.lost(&reason);
                    true
                });
                drop(live);
                let hurried = tokio::time::timeout(retry_delay(attempt), hurry.notified()).await;
                attempt = if hurried.is_ok() { 0 } else { attempt + 1 };
            }
        }
    }
}

/// Asks the desktop whether it serves its windows, and keeps its answer.
///
/// # Errors
///
/// It did not answer.
async fn serves<T: Transport>(
    state: &Weak<State<T>>,
    machine_id: &str,
    connection: &T::Connection,
    host: &str,
) -> Result<bool, String> {
    let versions = catalogs::version(connection, host).await?.mac_catalog;
    let versions = versions.filter(|versions| versions.windows == Some(true));
    let refusal = match &versions {
        None => Some(format!("{host} does not serve its windows")),
        versions => catalog::version_refusal(host, versions.as_ref()),
    };
    note!(
        INFO,
        tag::SESSIONS,
        "windows asked",
        machine = machine_id,
        served = refusal.is_none()
    );
    let Some(state) = state.upgrade() else {
        return Ok(false);
    };
    if let Some(reason) = refusal {
        refuse(&state, machine_id, reason);
        return Ok(false);
    }
    if let Some(follow) = state.windows.borrow_mut().follows.get_mut(machine_id) {
        follow.feed.get_or_insert_with(|| WindowFeed::new(host));
        follow.holds_questions = Some(versions.is_some_and(|versions| versions.status_since == Some(true)));
    }
    Ok(true)
}

async fn subscribe<T: Transport>(
    state: &Weak<State<T>>,
    machine_id: &str,
    connection: &T::Connection,
    host: &str,
    attempt: &mut usize,
) -> Ended {
    {
        let Some(state) = state.upgrade() else {
            return Ended::Done;
        };
        let known = with_feed(&state, machine_id, |feed| {
            feed.subscribing();
            false
        });
        if !known {
            return Ended::Done;
        }
    }
    let mut channel = match catalogs::open(connection, host, &WindowFeed::hello()).await {
        Ok(channel) => channel,
        Err(reason) => return Ended::Lost(reason),
    };
    let ended = follow_lines(state, machine_id, &mut channel, host, attempt).await;
    // a channel already gone has nothing to close
    let _ = channel.writer.close();
    ended
}

async fn follow_lines<T: Transport>(
    state: &Weak<State<T>>,
    machine_id: &str,
    channel: &mut Channel,
    host: &str,
    attempt: &mut usize,
) -> Ended {
    let mut lines = Lines::default();
    let mut heard = Instant::now();
    loop {
        let retry = state
            .upgrade()
            .and_then(|state| read(&state, machine_id, WindowFeed::next_retry));
        let silent = heard + SILENCE_LIMIT;
        let until = retry.map_or(silent, |retry| retry.min(silent));
        let Ok(output) = tokio::time::timeout_at(until, channel.reader.read()).await else {
            if Instant::now() >= silent {
                return Ended::Lost(catalogs::silent(host));
            }
            let Some(state) = state.upgrade() else {
                return Ended::Done;
            };
            let mut asks = Vec::new();
            change(&state, machine_id, |feed| asks = feed.retry_due(Instant::now()));
            send(&channel.writer, &asks);
            continue;
        };
        heard = Instant::now();
        let taken = match lines.take(output, host) {
            Ok(taken) => taken,
            Err(reason) => return Ended::Lost(reason),
        };
        for line in taken {
            let Some(state) = state.upgrade() else {
                return Ended::Done;
            };
            let Ok(frame) = frames::decode(&line) else {
                note!(WARN, tag::SESSIONS, "catalog frame unreadable", machine = machine_id);
                return Ended::Lost(format!("{host} sent a catalog this app cannot read"));
            };
            if let Some(ended) = take(&state, machine_id, frame, &channel.writer, attempt) {
                return ended;
            }
        }
    }
}

/// Hands one frame to the feed, and sends what it asks for; how the stream ends, if the frame ended it.
fn take<T: Transport>(
    state: &State<T>,
    machine_id: &str,
    frame: CatalogFrame,
    writer: &ChannelWriter,
    attempt: &mut usize,
) -> Option<Ended> {
    let mut end = None;
    let known = with_feed(state, machine_id, |feed| {
        let step = feed.receive(frame, Instant::now());
        send(writer, &step.send);
        if step.followed {
            *attempt = 0;
        }
        end = step.end;
        step.moved
    });
    match end {
        _ if !known => Some(Ended::Done),
        Some(End::Refused(reason)) => {
            refuse(state, machine_id, reason);
            Some(Ended::Done)
        }
        Some(End::Lost(reason)) => Some(Ended::Lost(reason)),
        None => None,
    }
}

fn send(writer: &ChannelWriter, frames: &[CatalogFrame]) {
    for frame in frames {
        if let Ok(line) = frames::encode(frame) {
            // a stream gone under a reply ends on its own
            let _ = writer.write(&line);
        }
    }
}
