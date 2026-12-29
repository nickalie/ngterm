//! The desktops' all-windows catalog streams on the actor ([`crate::catalog::windows`]), followed only while the app asks
//! for it. A desktop that serves no windows keeps its plain listing, and the app hears nothing of it.

use std::collections::HashMap;
use std::rc::{Rc, Weak};

use ngterm_core::catalog::frames::{self, CatalogFrame, CatalogSession};
use ngterm_core::remote::peer::RemotePeer;
use ngterm_proto::ControlRemoteTree;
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

struct Follow {
    feed: WindowFeed,
    /// The desktop's last answer to whether it serves its windows; `None` before the first one.
    served: Option<bool>,
    holds_questions: bool,
    task: Option<AbortHandle>,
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

/// `tree`, a listing of `machine_id`: a desktop ngterm in it is followed from now on.
pub(super) fn listed<T: Transport>(state: &Rc<State<T>>, machine_id: &str, tree: &ControlRemoteTree) {
    if desktop(tree).is_none() {
        return;
    }
    let host = state
        .connections
        .borrow()
        .get(machine_id)
        .map(|link| super::shown_name(&link.machine));
    let Some(host) = host else { return };
    {
        let mut feeds = state.windows.borrow_mut();
        if !feeds.wanted || feeds.follows.contains_key(machine_id) {
            return;
        }
        let follow = Follow {
            feed: WindowFeed::new(&host),
            served: None,
            holds_questions: false,
            task: None,
        };
        feeds.follows.insert(machine_id.to_owned(), follow);
    }
    start(state, machine_id);
}

/// The desktop ngterm of a machine's listing.
fn desktop(tree: &ControlRemoteTree) -> Option<&ControlRemoteTree> {
    tree.apps()
        .find(|app| app.headless != Some(true) && app.endpoint.peer() == RemotePeer::Ngterm)
}

/// Starts `machine_id`'s stream on its current connection. Each connection asks the desktop again whether it serves its
/// windows, because the user can update or downgrade it between two of them.
pub(super) fn start<T: Transport>(state: &Rc<State<T>>, machine_id: &str) {
    let connection = state
        .connections
        .borrow()
        .get(machine_id)
        .map(|link| Rc::clone(&link.connection));
    let Some(connection) = connection else { return };
    let mut feeds = state.windows.borrow_mut();
    let Some(follow) = feeds.follows.get_mut(machine_id) else {
        return;
    };
    follow.stop();
    let run = run(Rc::downgrade(state), machine_id.to_owned(), connection);
    follow.task = Some(tokio::task::spawn_local(run).abort_handle());
}

/// `machine_id`'s connection went for `reason`: the rows stay, stale.
pub(super) fn stop<T: Transport>(state: &State<T>, machine_id: &str, reason: &str) {
    if let Some(follow) = state.windows.borrow_mut().follows.get_mut(machine_id) {
        follow.stop();
    }
    with_feed(state, machine_id, |feed| {
        if !matches!(feed.state(), CatalogState::Refused { .. }) {
            feed.lost(reason);
        }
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
    let feeds = state.windows.borrow();
    feeds
        .follows
        .get(machine_id)
        .is_some_and(|follow| follow.holds_questions)
}

/// What `read` finds in the feed of `machine_id`.
pub(super) fn read<T: Transport, R>(
    state: &State<T>,
    machine_id: &str,
    read: impl FnOnce(&WindowFeed) -> Option<R>,
) -> Option<R> {
    read(&state.windows.borrow().follows.get(machine_id)?.feed)
}

/// Applies a plain command's own change to the feed of `machine_id`; the stream brings the same change later.
pub(super) fn change<T: Transport>(state: &State<T>, machine_id: &str, change: impl FnOnce(&mut WindowFeed)) {
    if let Some(follow) = state.windows.borrow_mut().follows.get_mut(machine_id) {
        change(&mut follow.feed);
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
    let feed = &feeds.follows.get(machine_id)?.feed;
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

/// Runs `act` on `machine_id`'s feed, then reports what changed; `act` says whether the rows moved.
fn with_feed<T: Transport>(state: &State<T>, machine_id: &str, act: impl FnOnce(&mut WindowFeed) -> bool) -> bool {
    let changed = {
        let mut feeds = state.windows.borrow_mut();
        let Some(follow) = feeds.follows.get_mut(machine_id) else {
            return false;
        };
        let before = follow.feed.state().clone();
        let moved = act(&mut follow.feed);
        // a desktop that serves no windows is one the app hears nothing of
        if follow.served != Some(true) {
            return true;
        }
        let now = follow.feed.state().clone();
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

async fn run<T: Transport>(state: Weak<State<T>>, machine_id: String, connection: Rc<T::Connection>) {
    let mut attempt = 0;
    let mut served = false;
    loop {
        let host = {
            let Some(state) = state.upgrade() else { return };
            let Some(host) = read(&state, &machine_id, |feed| Some(feed.host().to_owned())) else {
                return;
            };
            host
        };
        let answer = if served {
            Ok(true)
        } else {
            serves(&state, &machine_id, &*connection, &host).await
        };
        let ended = match answer {
            Ok(true) => {
                served = true;
                subscribe(&state, &machine_id, &*connection, &host, &mut attempt).await
            }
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
                tokio::time::sleep(retry_delay(attempt)).await;
                attempt += 1;
            }
        }
    }
}

/// Asks the desktop whether it serves its windows and holds questions. One that stopped to serve them is refused, so
/// its plain listing shows.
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
    let refusal = if versions.as_ref().is_some_and(|versions| versions.windows == Some(true)) {
        catalog::version_refusal(host, versions.as_ref())
    } else {
        Some(format!("{host} does not serve its windows"))
    };
    let served = refusal.is_none();
    note!(
        INFO,
        tag::SESSIONS,
        "windows asked",
        machine = machine_id,
        served = served
    );
    let Some(state) = state.upgrade() else {
        return Ok(false);
    };
    if let Some(reason) = refusal {
        // before the new answer is kept: an app that followed the windows hears that they went
        with_feed(&state, machine_id, |feed| {
            feed.refuse(reason);
            true
        });
    }
    if let Some(follow) = state.windows.borrow_mut().follows.get_mut(machine_id) {
        follow.served = Some(served);
        follow.holds_questions = served && versions.is_some_and(|versions| versions.status_since == Some(true));
    }
    Ok(served)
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
        if let Some(End::Refused(reason)) = &end {
            feed.refuse(reason.clone());
            return true;
        }
        step.moved
    });
    match end {
        _ if !known => Some(Ended::Done),
        Some(End::Refused(_)) => Some(Ended::Done),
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
