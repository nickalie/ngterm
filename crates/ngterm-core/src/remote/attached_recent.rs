//! Recent Closed and undo for rows attached from another machine (upstream's `ControlServer+AttachedRecent.swift` and
//! `AppActions+AttachedRecent.swift`). A closed attached row leaves an entry naming its origin's session; reopening it
//! attaches that session again while the origin still lists it, else has the origin reopen its own entry first. The
//! entry leaves only once its session is shown here, so an unreachable origin, a refusal or a partial attach keeps it
//! for another try. An undoable terminate of attached rows is undone on their origin, then its rows attach again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ngterm_proto::command::RecentCmd;
use ngterm_proto::{Command, ControlRecentOpen, ControlRemoteTree, ControlResult, RemotePeer, Request, Response};
use uuid::Uuid;

use super::attach::AttachRequest;
use super::attach_workspace::AttachWorkspace;
use super::attached::AttachedOrigin;
use super::connect_timeout::after_connect;
use super::origin_replies::{COMPANION_DEADLINE, read_remote_tree, reply_of};
use super::ssh::control_command_with_operands;
use super::tree::tree_deadline;
use super::viewer::{Answer, run_off_thread, take_answer};
use crate::Core;
use crate::commands::recent::{RecentClosedChoice, project_remote, resolve_recent_choice};
use crate::dispatch::{Dispatched, Resume};
use crate::error::ControlError;
use crate::model::{PENDING_CLOSE_GRACE, SessionContent};
use crate::pane_env::uuid_string;
use crate::persist::RemoteRecentClosedItem;
use crate::resolve::{Resolver, trimmed};

/// How long a reopen waits for the sessions its origin reopened to become attachable (upstream's
/// `originReopenBudget`).
pub const ORIGIN_REOPEN_BUDGET: Duration = Duration::from_secs(20);
/// How long a reopen waits between two listings of its origin.
const RELIST: Duration = Duration::from_millis(500);
/// How often an ssh call in flight is checked for its answer.
const POLL: Duration = Duration::from_millis(50);
/// The failure title of a reopen the menus started.
pub(crate) const REOPEN_LAST_CLOSED: &str = "Reopen Last Closed Item";
/// The failure title of an undo the menus started.
pub(crate) const REOPEN_CLOSED: &str = "Reopen Closed Item";
/// `recent.open`'s refusal in a remote window, whose catalog does not own an attached row.
pub const NOT_IN_REMOTE_WINDOW: &str = "recent.open is not available in a remote window";

/// An undoable terminate of rows attached from `host`, kept so an undo in their window can undo it there while the
/// host's grace lasts (upstream's `AttachedUndo`): the host's undo id, the host sessions it ended, parent first, and
/// the emission place of the terminate's request, which orders it against the window's own closes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedUndo {
    pub host: String,
    pub peer: RemotePeer,
    pub undo_id: String,
    pub sessions: Vec<String>,
    pub initiated: u64,
}

/// An [`AttachedUndo`] and when its grace ends.
struct KeptUndo {
    undo: AttachedUndo,
    expires: Instant,
}

/// The last row a flow the menus started attached. Its rows attach unselected and the flow visits this one once when it
/// ends, also after a later row failed, so it is one step from where the person is by then.
#[derive(Debug, Clone, Default)]
pub(crate) struct LastAttached(Arc<Mutex<Option<Uuid>>>);

impl LastAttached {
    fn get(&self) -> Option<Uuid> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, row: Uuid) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(row);
    }
}

/// Where a reopen shows its rows. A flow of the menus follows them in `last`; without it each row is selected as it
/// attaches.
#[derive(Debug, Clone)]
struct Aim {
    window: Uuid,
    last: Option<LastAttached>,
}

/// A reopen or an undo the menus started, waiting for its next step.
struct MenuFlow {
    label: &'static str,
    window: Uuid,
    last: LastAttached,
    due: Instant,
    resume: Resume,
}

/// Each window's attached undos, oldest first, and the menu flows in progress.
#[derive(Default)]
pub(crate) struct AttachedRecentRuntime {
    undos: HashMap<Uuid, Vec<KeptUndo>>,
    flows: Vec<MenuFlow>,
}

impl AttachedRecentRuntime {
    pub(crate) fn is_idle(&self) -> bool {
        self.undos.is_empty() && self.flows.is_empty()
    }
}

/// Starts `recent.open` on an attached row's entry; `None` leaves a local entry, and a remote window's list, to the
/// usual paths (upstream's `attachedRecentRoute`).
pub(crate) fn begin(core: &mut Core, request: &Request) -> Option<Dispatched> {
    if request.cmd != Command::Recent(RecentCmd::Open) {
        return None;
    }
    let remote = core.library().remote_recent_closed_items();
    if remote.is_empty() {
        return None;
    }
    let window = trimmed(request.args.as_ref().and_then(|args| args.window.as_deref())).map(str::to_owned);
    let local = core.library().recent_closed_items();
    match resolve_recent_choice(request.target.as_deref(), &local, &remote) {
        Err(error) => Some(Dispatched::done(Err(error))),
        Ok(RecentClosedChoice::Local(_)) => None,
        Ok(RecentClosedChoice::Remote(id)) => Some(reopen_attached(core, id, window.as_deref(), None)),
    }
}

/// Shows entry `id`'s session here again, in window `window` or the frontmost (upstream's `reopenAttached`).
pub(crate) fn reopen_attached(
    core: &mut Core,
    id: Uuid,
    window: Option<&str>,
    last: Option<LastAttached>,
) -> Dispatched {
    let Some(item) = core
        .library()
        .remote_recent_closed_items()
        .into_iter()
        .find(|item| item.id == id)
    else {
        return refused(format!("no recent item {}", uuid_string(id)));
    };
    // pinned before the first ssh wait, so a frontmost change during it cannot move the reopen
    let pinned = match Resolver::new(core.library()).open_placement_window(window) {
        Ok(pinned) => pinned,
        Err(error) => return Dispatched::done(Err(error)),
    };
    // a remote window's catalog does not own the row and would drop it at the next reconcile
    if core.library().is_remote_window(pinned) {
        return refused(NOT_IN_REMOTE_WINDOW.to_owned());
    }
    let aim = Aim { window: pinned, last };
    let (host, peer) = (item.host.clone(), peer_of(&item));
    read_tree(core, &host, peer, move |core, tree| {
        let tree = match tree {
            Ok(tree) => tree,
            Err(error) => return refused(error),
        };
        if lists(&tree, &item.origin_session_id) {
            let sessions = vec![item.origin_session_id.clone()];
            attach_sessions(core, tree, sessions, item, aim)
        } else {
            reopen_on_origin(core, item, aim)
        }
    })
}

/// Undoes `undo` on its origin, then attaches the sessions it brought back into `window` (upstream's
/// `undoOriginClose`). An origin past its grace refuses, and the rows stay in Recent Closed.
pub(crate) fn undo_origin_close(
    core: &mut Core,
    undo: AttachedUndo,
    window: Uuid,
    last: Option<LastAttached>,
) -> Dispatched {
    let aim = Aim { window, last };
    let words = ["session", "undo", "--target", undo.undo_id.as_str()].map(str::to_owned);
    let (host, peer) = (undo.host.clone(), undo.peer);
    origin_command(core, &host, peer, &words, &[], move |core, reply| {
        let reply = match reply {
            Ok(reply) if reply.ok => reply,
            Ok(reply) => return Dispatched::Done(failure(reply)),
            Err(error) => return refused(error),
        };
        reattach_next(
            core,
            undo.host,
            undo.sessions.into_iter(),
            aim,
            ok(reply.result.unwrap_or_default()),
        )
    })
}

fn reattach_next(
    core: &mut Core,
    host: String,
    mut sessions: std::vec::IntoIter<String>,
    aim: Aim,
    answer: Response,
) -> Dispatched {
    let item = sessions.by_ref().find_map(|session| {
        core.library()
            .remote_recent_closed_items()
            .into_iter()
            .find(|item| item.host == host && item.origin_session_id == session)
    });
    let Some(item) = item else {
        return Dispatched::Done(answer);
    };
    let session = item.origin_session_id.clone();
    let deadline = reopen_deadline(core);
    let reattached = await_listed(core, vec![session], item, aim.clone(), deadline);
    then(core, reattached, move |core, reply| {
        if !reply.ok {
            return Dispatched::Done(reply);
        }
        reattach_next(core, host, sessions, aim, reply)
    })
}

/// Has the origin reopen its own entry for `item`'s session: the one it answered when the session closed, else the
/// entry its list names the session in.
fn reopen_on_origin(core: &mut Core, item: RemoteRecentClosedItem, aim: Aim) -> Dispatched {
    if let Some(entry) = item.origin_recent_id.clone() {
        return open_origin_entry(core, item, entry, aim);
    }
    let (address, peer) = (item.host.clone(), peer_of(&item));
    let words = ["recent", "list"].map(str::to_owned);
    origin_command(core, &address, peer, &words, &[], move |core, reply| {
        let reply = match reply {
            Ok(reply) if reply.ok => reply,
            Ok(reply) => return Dispatched::Done(failure(reply)),
            Err(error) => return refused(error),
        };
        let entry = reply
            .result
            .and_then(|result| result.recent)
            .into_iter()
            .flatten()
            .find(|entry| entry.host.is_none() && entry.session_ids.contains(&item.origin_session_id))
            .map(|entry| entry.id);
        match entry {
            Some(entry) => open_origin_entry(core, item, entry, aim),
            None => refused(format!(
                "the session on {host} is gone and {host} keeps no record of it",
                host = item.host
            )),
        }
    })
}

fn open_origin_entry(core: &mut Core, item: RemoteRecentClosedItem, entry: String, aim: Aim) -> Dispatched {
    let (address, peer) = (item.host.clone(), peer_of(&item));
    let words = ["recent", "open"].map(str::to_owned);
    origin_command(core, &address, peer, &words, &[entry], move |core, reply| {
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => return refused(error),
        };
        let opened = reply
            .ok
            .then(|| reply.result.as_ref().and_then(|result| result.recent_open.clone()))
            .flatten();
        match opened {
            Some(opened) => {
                let deadline = reopen_deadline(core);
                await_listed(core, opened.item.session_ids, item, aim, deadline)
            }
            None => refused(
                reply
                    .error
                    .unwrap_or_else(|| format!("{} did not reopen {}", item.host, item.name)),
            ),
        }
    })
}

/// When a reopen stops waiting for its origin to list the session; a slow listing counts against it too. A listing
/// that comes back before it still gets one more listing, as upstream's `reattach` does.
fn reopen_deadline(core: &Core) -> Instant {
    core.remote_now() + ORIGIN_REOPEN_BUDGET
}

/// Lists the origin until it lists every one of `sessions`, then attaches them.
fn await_listed(
    core: &mut Core,
    sessions: Vec<String>,
    item: RemoteRecentClosedItem,
    aim: Aim,
    deadline: Instant,
) -> Dispatched {
    let (address, peer) = (item.host.clone(), peer_of(&item));
    read_tree(core, &address, peer, move |core, tree| {
        let tree = match tree {
            Ok(tree) => tree,
            Err(error) => return refused(error),
        };
        if sessions.iter().all(|session| lists(&tree, session)) {
            return attach_sessions(core, tree, sessions, item, aim);
        }
        if core.remote_now() >= deadline {
            return refused(format!(
                "{} reopened {} but does not list it as attachable yet; Reopen tries again",
                item.host, item.name
            ));
        }
        Dispatched::Pending {
            after: RELIST,
            resume: Box::new(move |core: &mut Core| await_listed(core, sessions, item, aim, deadline)),
        }
    })
}

/// Attaches `sessions` from the entry's origin, parent first, then puts the entry's own row back in its workspace
/// when its window still has it (upstream's `reattach`).
fn attach_sessions(
    core: &mut Core,
    tree: ControlRemoteTree,
    sessions: Vec<String>,
    item: RemoteRecentClosedItem,
    aim: Aim,
) -> Dispatched {
    let host = item.host.clone();
    let sessions = with_page_parent(&tree, sessions, &item.origin_session_id, |parent| {
        shown_row(core, parent, &host).is_some()
    });
    attach_next(core, tree, sessions.into_iter(), item, aim, Shown::default())
}

/// `sessions` with the parent of the entry's session `own` first when `own` is a page companion whose parent the
/// origin lists and no row here shows: a page companion is placed only under a row showing its parent.
fn with_page_parent(
    tree: &ControlRemoteTree,
    mut sessions: Vec<String>,
    own: &str,
    shown: impl Fn(&str) -> bool,
) -> Vec<String> {
    let page_parent = tree
        .sessions
        .iter()
        .find(|session| session.id == own && session.content.as_deref() == Some("page"))
        .and_then(|session| session.parent.clone());
    if let Some(parent) = page_parent
        && !sessions.contains(&parent)
        && !shown(&parent)
        && lists(tree, &parent)
    {
        sessions.insert(0, parent);
    }
    sessions
}

fn attach_next(
    core: &mut Core,
    tree: ControlRemoteTree,
    mut sessions: std::vec::IntoIter<String>,
    item: RemoteRecentClosedItem,
    aim: Aim,
    mut shown: Shown,
) -> Dispatched {
    for session in sessions.by_ref() {
        let own = session == item.origin_session_id;
        if let Some(row) = shown_row(core, &session, &item.host) {
            if own {
                shown.row = Some(row);
            }
            continue;
        }
        let parent_window = destination(core, &tree, &session, &item.host);
        let target = parent_window.unwrap_or(aim.window);
        let follow = aim.last.as_ref().filter(|_| parent_window.is_none());
        let request = AttachRequest {
            host: item.host.clone(),
            session: session.clone(),
            window: Some(uuid_string(target)),
            select: aim.last.is_none(),
            workspace: follow.and_then(|last| workspace_of(core, last.get()?, target)),
            waited: core.rows_waiting_for_host(&item.host),
        };
        let attached = core.attach_listed(&tree, &request);
        return then(core, attached, move |core, reply| {
            if !reply.ok {
                return Dispatched::Done(reply);
            }
            if let (Some(last), Some(row)) = (&aim.last, reply_id(&reply)) {
                last.set(row);
            }
            if own {
                shown = Shown {
                    row: reply_id(&reply).or_else(|| shown_row(core, &session, &item.host)),
                    reattached: true,
                };
            }
            attach_next(core, tree, sessions, item, aim, shown)
        });
    }
    Dispatched::Done(finish(core, &item, shown))
}

/// The workspace of `row` when it is in `window`: an unselected row that stands alone goes with the last attached one,
/// as it does when each is selected and makes its workspace the current one.
fn workspace_of(core: &Core, row: Uuid, window: Uuid) -> Option<AttachWorkspace> {
    let workspace = core.library().store(window)?.workspace_for_session(row)?;
    Some(AttachWorkspace::Id(uuid_string(workspace.id())))
}

/// The row showing the entry's own session, and whether this reopen attached it.
#[derive(Default, Clone, Copy)]
struct Shown {
    row: Option<Uuid>,
    reattached: bool,
}

/// Moves the entry's top-level row back to its saved place, drops the entry and answers the reopen.
fn finish(core: &mut Core, item: &RemoteRecentClosedItem, shown: Shown) -> Response {
    let placed = shown
        .row
        .and_then(|row| Some((row, core.library().window_holding_session(row)?)));
    let Some((row, window)) = placed else {
        return Response::failure(format!("{} did not attach", item.name));
    };
    if let Some(store) = core.library_mut().store_mut(window) {
        // a row already shown stays where it is unless this window still has its saved workspace
        let home = store
            .workspace(item.placement.workspace_id)
            .map(|_| item.placement.workspace_id)
            .or_else(|| {
                (shown.reattached && item.placement.root == Some(true))
                    .then(|| store.root_workspace_id())
                    .flatten()
            });
        let top_level = store.session(row).is_some_and(|session| session.parent_id().is_none());
        if top_level && let Some(home) = home {
            store.move_session(row, home, Some(item.placement.session_index));
        }
    }
    core.library_mut().remove_remote_recent_closed(item.id);
    ok(ControlResult {
        id: Some(uuid_string(row)),
        recent_open: Some(ControlRecentOpen {
            item: project_remote(item),
            window: uuid_string(window),
            complete: true,
            restored: None,
        }),
        ..ControlResult::default()
    })
}

/// The window showing `session`'s parent, where a companion must attach; `None` for a top-level session or a parent
/// shown nowhere.
fn destination(core: &Core, tree: &ControlRemoteTree, session: &str, host: &str) -> Option<Uuid> {
    let parent = tree
        .sessions
        .iter()
        .find(|listed| listed.id == session)?
        .parent
        .as_deref()?;
    let row = shown_row(core, parent, host)?;
    core.library().window_holding_session(row)
}

/// The row here showing `host`'s session `session`, in any window.
fn shown_row(core: &Core, session: &str, host: &str) -> Option<Uuid> {
    let library = core.library();
    library
        .open_ids()
        .into_iter()
        .filter_map(|window| library.store(window))
        .flat_map(crate::model::AppStore::sessions)
        .find(|row| AttachedOrigin::of(row).is_some_and(|origin| origin.host == host && origin.session == session))
        .map(crate::model::Session::id)
}

fn lists(tree: &ControlRemoteTree, session: &str) -> bool {
    tree.sessions.iter().any(|listed| listed.id == session)
}

fn peer_of(item: &RemoteRecentClosedItem) -> RemotePeer {
    item.peer.unwrap_or_default()
}

fn reply_id(reply: &Response) -> Option<Uuid> {
    let id = reply.result.as_ref()?.get("id")?.as_str()?;
    Uuid::try_parse(id).ok()
}

fn refused(error: String) -> Dispatched {
    Dispatched::done(Err(ControlError::rejected(error)))
}

fn ok(result: ControlResult) -> Response {
    Response::with_result(serde_json::to_value(result).unwrap_or_default())
}

fn failure(reply: Response<ControlResult>) -> Response {
    Response::failure(reply.error.unwrap_or_else(|| "the command failed".to_owned()))
}

/// Runs `next` with `dispatched`'s answer once it has one.
fn then(
    core: &mut Core,
    dispatched: Dispatched,
    next: impl FnOnce(&mut Core, Response) -> Dispatched + Send + 'static,
) -> Dispatched {
    match dispatched {
        Dispatched::Done(reply) => next(core, reply),
        Dispatched::Pending { after, resume } => Dispatched::Pending {
            after,
            resume: Box::new(move |core: &mut Core| {
                let step = resume(core);
                then(core, step, next)
            }),
        },
    }
}

type Reply = Result<Response<ControlResult>, String>;

/// Runs `words` and `operands` through the origin's own `ngtermctl` on `host` and hands `next` its reply, or why there
/// is none.
fn origin_command(
    core: &mut Core,
    host: &str,
    peer: RemotePeer,
    words: &[String],
    operands: &[String],
    next: impl FnOnce(&mut Core, Reply) -> Dispatched + Send + 'static,
) -> Dispatched {
    let answer = control_command_with_operands(host, peer, words, operands)
        .ok()
        .and_then(|argv| run_off_thread(&core.remote.runner, argv, after_connect(host, COMPANION_DEADLINE)));
    let Some(answer) = answer else {
        return next(core, Err(format!("{host} cannot be addressed")));
    };
    await_reply(answer, host.to_owned(), next)
}

fn await_reply(
    answer: Answer,
    host: String,
    next: impl FnOnce(&mut Core, Reply) -> Dispatched + Send + 'static,
) -> Dispatched {
    Dispatched::Pending {
        after: POLL,
        resume: Box::new(move |core: &mut Core| {
            let Some(result) = take_answer(&answer) else {
                return await_reply(answer, host, next);
            };
            if result.refused_arguments() {
                return next(
                    core,
                    Err(format!(
                        "the ngterm on {host} refused the command; nothing was done there"
                    )),
                );
            }
            let reply =
                reply_of(&result).ok_or_else(|| format!("{host} did not answer; whether it did anything is unknown"));
            next(core, reply)
        }),
    }
}

/// Reads `host`'s attachable sessions and hands `next` the listing, or why there is none.
fn read_tree(
    core: &mut Core,
    host: &str,
    peer: RemotePeer,
    next: impl FnOnce(&mut Core, Result<ControlRemoteTree, String>) -> Dispatched + Send + 'static,
) -> Dispatched {
    let answer = match super::attach::start_peer_tree_read_within(core, host, peer, tree_deadline(host)) {
        Ok(answer) => answer,
        Err(error) => return next(core, Err(error.to_string())),
    };
    await_tree(answer, host.to_owned(), next)
}

fn await_tree(
    answer: Answer,
    host: String,
    next: impl FnOnce(&mut Core, Result<ControlRemoteTree, String>) -> Dispatched + Send + 'static,
) -> Dispatched {
    Dispatched::Pending {
        after: POLL,
        resume: Box::new(move |core: &mut Core| match take_answer(&answer) {
            None => await_tree(answer, host, next),
            Some(result) => {
                let tree = core.apply_listing(&host, read_remote_tree(&result, &host));
                next(core, tree)
            }
        }),
    }
}

impl Core {
    /// Keeps `undo` for an undo in window `window` until its host's grace ends (upstream's `noteAttachedUndo`).
    /// Replies can arrive out of order, so the list stays ordered by when each terminate was asked for.
    pub(crate) fn note_attached_undo(&mut self, undo: AttachedUndo, window: Uuid) {
        let expires = self.remote_now() + PENDING_CLOSE_GRACE;
        let undos = self.remote.viewer.attached_recent.undos.entry(window).or_default();
        let at = undos
            .iter()
            .rposition(|kept| kept.undo.initiated <= undo.initiated)
            .map_or(0, |index| index + 1);
        undos.insert(at, KeptUndo { undo, expires });
    }

    /// Window `window`'s attached undos whose grace still runs, oldest first.
    #[must_use]
    pub fn attached_undos(&self, window: Uuid) -> Vec<AttachedUndo> {
        let now = self.remote_now();
        self.remote
            .viewer
            .attached_recent
            .undos
            .get(&window)
            .into_iter()
            .flatten()
            .filter(|kept| kept.expires > now)
            .map(|kept| kept.undo.clone())
            .collect()
    }

    /// Removes and answers window `window`'s most recently asked-for attached undo (upstream's `takeAttachedUndo`).
    pub(crate) fn take_attached_undo(&mut self, window: Uuid) -> Option<AttachedUndo> {
        let newest = self.attached_undos(window).pop()?;
        self.drop_attached_undo(window, &newest);
        Some(newest)
    }

    fn drop_attached_undo(&mut self, window: Uuid, undo: &AttachedUndo) {
        let undos = &mut self.remote.viewer.attached_recent.undos;
        if let Some(kept) = undos.get_mut(&window) {
            kept.retain(|kept| kept.undo != *undo);
            if kept.is_empty() {
                undos.remove(&window);
            }
        }
    }

    /// The newest attached row's entry when it is newer than every local one (upstream's `newestAttachedRecent`).
    #[must_use]
    pub fn newest_attached_recent(&self) -> Option<RemoteRecentClosedItem> {
        let remote = self.library().remote_recent_closed_items().into_iter().next()?;
        match self.library().recent_closed_items().first() {
            Some(local) if local.closed_at >= remote.closed_at => None,
            _ => Some(remote),
        }
    }

    /// Shows an attached row's closed session again from the menus (upstream's `openAttachedRecent`); a refusal is
    /// shown as a failed command, as nothing changed here.
    pub(crate) fn open_attached_recent(&mut self, window: Uuid, id: Uuid) {
        if !self.ui_actions_enabled(window) {
            return;
        }
        let last = LastAttached::default();
        let reopen = reopen_attached(self, id, None, Some(last.clone()));
        self.run_menu_flow(REOPEN_LAST_CLOSED, window, last, reopen);
    }

    /// Undoes the newest terminate of attached rows asked for in window `window`, on their origin, when it was asked
    /// for after the window's own latest undoable close (upstream's `undoOriginCloseIfNewer`); false leaves the undo
    /// to the window's own close.
    pub(crate) fn undo_origin_close_if_newer(&mut self, window: Uuid) -> bool {
        let Some(newest) = self.attached_undos(window).pop() else {
            return false;
        };
        let own = self
            .library()
            .store(window)
            .and_then(crate::model::AppStore::latest_pending_close_stamp);
        if own.is_some_and(|own| own > newest.initiated) {
            return false;
        }
        let Some(undo) = self.take_attached_undo(window) else {
            return false;
        };
        let last = LastAttached::default();
        let undone = undo_origin_close(self, undo, window, Some(last.clone()));
        self.run_menu_flow(REOPEN_CLOSED, window, last, undone);
        true
    }

    /// Runs a flow the menus started on the remote tick, showing its refusal as a failed command.
    fn run_menu_flow(&mut self, label: &'static str, window: Uuid, last: LastAttached, flow: Dispatched) {
        match flow {
            Dispatched::Done(reply) => {
                if let Some(row) = last.get() {
                    self.visit_attached(row);
                }
                if !reply.ok {
                    let error = reply.error.unwrap_or_else(|| "not reopened".to_owned());
                    self.action_failed(label, window, None, &error);
                }
            }
            Dispatched::Pending { after, resume } => {
                let due = self.remote_now() + after;
                self.remote.viewer.attached_recent.flows.push(MenuFlow {
                    label,
                    window,
                    last,
                    due,
                    resume,
                });
            }
        }
    }

    /// Runs the menu flows that are due and lets go of the attached undos whose grace ended.
    pub(crate) fn advance_attached_recent(&mut self) {
        let now = self.remote_now();
        let runtime = &mut self.remote.viewer.attached_recent;
        runtime.undos.retain(|_, undos| {
            undos.retain(|kept| kept.expires > now);
            !undos.is_empty()
        });
        for flow in std::mem::take(&mut runtime.flows) {
            if flow.due > now {
                self.remote.viewer.attached_recent.flows.push(flow);
                continue;
            }
            let step = (flow.resume)(self);
            self.run_menu_flow(flow.label, flow.window, flow.last, step);
        }
    }

    /// Selects `row` as the person's visit and gives it the keyboard, a page only in the frontmost window (upstream's
    /// `visitAttached`).
    fn visit_attached(&mut self, row: Uuid) {
        let Some(window) = self.library().window_holding_session(row) else {
            return;
        };
        self.visiting(|core| {
            if let Some(store) = core.library_mut().store_mut(window) {
                store.select_session(Some(row));
            }
        });
        let page = self
            .library()
            .held_session(row)
            .is_some_and(|session| session.content() == SessionContent::Page);
        if !page || self.library().active_window_id() == Some(window) {
            self.request_pane_focus(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn tree(sessions: &serde_json::Value) -> ControlRemoteTree {
        serde_json::from_value(json!({
            "endpoint": {"executable": "/ngterm-session", "socketDirectory": "/tmp/ngterm-live-x"},
            "sessions": sessions
        }))
        .unwrap()
    }

    fn row(id: &str, parent: Option<&str>, page: bool) -> serde_json::Value {
        json!({"id": id, "name": id, "windowID": "W", "windowName": "main", "workspaceID": "WS",
            "workspaceName": "dev", "cwd": "/", "panes": [], "parent": parent,
            "content": page.then_some("page")})
    }

    #[test]
    fn a_page_companion_whose_parent_is_shown_nowhere_attaches_the_parent_first() {
        let listing = tree(&json!([row("parent", None, false), row("page", Some("parent"), true)]));
        let order = with_page_parent(&listing, vec!["page".to_owned()], "page", |_| false);
        assert_eq!(order, ["parent", "page"]);
    }

    #[test]
    fn a_page_companion_goes_alone_when_its_parent_is_shown_or_not_listed() {
        let listing = tree(&json!([row("parent", None, false), row("page", Some("parent"), true)]));
        assert_eq!(
            with_page_parent(&listing, vec!["page".to_owned()], "page", |_| true),
            ["page"]
        );
        let orphan = tree(&json!([row("page", Some("parent"), true)]));
        assert_eq!(
            with_page_parent(&orphan, vec!["page".to_owned()], "page", |_| false),
            ["page"]
        );
    }

    #[test]
    fn a_terminal_companion_never_brings_its_parent() {
        let listing = tree(&json!([
            row("parent", None, false),
            row("shell", Some("parent"), false)
        ]));
        let order = with_page_parent(&listing, vec!["shell".to_owned()], "shell", |_| false);
        assert_eq!(order, ["shell"]);
    }
}
