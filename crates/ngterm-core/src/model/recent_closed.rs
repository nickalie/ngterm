//! Open Recent: recording closed sessions and workspaces, and reopening them into a store (upstream's
//! `AppStore+RecentClosed.swift`; the library half, `WindowLibrary+RecentClosed.swift`, is in `window_library.rs`).
//!
//! The list itself is upstream's `RecentClosedStore`, one file every window records into. Here the library owns an
//! in-memory copy ([`RecentClosedList`]) that it shares with each open store, so a record or a removal is visible to
//! every store and to the library at once, as a write to the shared file is upstream; each change also goes out
//! through the store's outbox ([`RecentClosedChange`]) for `persist` to apply to `recent-closed.json` with the same
//! rules. A store outside a library keeps a list of its own.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use uuid::Uuid;

use super::companions::{group_end, regrouped_companions};
use super::outbox::RecentClosedChange;
use super::session::Session;
use super::snapshot::{session_from_snapshot, session_snapshot, workspace_from_snapshot, workspace_snapshot};
use super::store::AppStore;
use super::tint::SidebarTint;
use super::workspace::Workspace;
use crate::persist::recent_closed::{
    record_recent_closed, record_remote_recent_closed, reference_date, set_origin_recent_id,
};
use crate::persist::{
    RECENT_CLOSED_LIMIT, RecentClosedItem, RecentClosedKind, RecentClosedSession, RecentClosedWorkspace,
    RemoteRecentClosedItem, RemoteRecentPlacement, SessionSnapshot,
};

/// The Open Recent entries and the attached rows' entries, each newest first.
#[derive(Debug, Default)]
struct Lists {
    items: Vec<RecentClosedItem>,
    remote: Vec<RemoteRecentClosedItem>,
}

/// The Open Recent entries, newest first, shared between a library and its open stores.
#[derive(Debug, Default)]
pub(crate) struct RecentClosedList(Rc<RefCell<Lists>>);

impl RecentClosedList {
    /// Another handle onto the same list.
    pub(crate) fn share(&self) -> Self {
        Self(Rc::clone(&self.0))
    }

    pub(crate) fn items(&self) -> Vec<RecentClosedItem> {
        self.0.borrow().items.clone()
    }

    pub(crate) fn remote_items(&self) -> Vec<RemoteRecentClosedItem> {
        self.0.borrow().remote.clone()
    }

    pub(crate) fn item(&self, id: Uuid) -> Option<RecentClosedItem> {
        self.0.borrow().items.iter().find(|item| item.id == id).cloned()
    }

    pub(crate) fn first(&self) -> Option<RecentClosedItem> {
        self.0.borrow().items.first().cloned()
    }

    /// Replaces the entries (the launch load), keeping at most the limit.
    pub(crate) fn replace(&self, mut items: Vec<RecentClosedItem>) {
        items.truncate(RECENT_CLOSED_LIMIT);
        self.0.borrow_mut().items = items;
    }

    /// Replaces the attached rows' entries, keeping at most the limit.
    pub(crate) fn replace_remote(&self, mut remote: Vec<RemoteRecentClosedItem>) {
        remote.truncate(RECENT_CLOSED_LIMIT);
        self.0.borrow_mut().remote = remote;
    }

    pub(crate) fn record(&self, item: RecentClosedItem) {
        record_recent_closed(&mut self.0.borrow_mut().items, item, RECENT_CLOSED_LIMIT);
    }

    pub(crate) fn record_remote(&self, item: RemoteRecentClosedItem) {
        record_remote_recent_closed(&mut self.0.borrow_mut().remote, item, RECENT_CLOSED_LIMIT);
    }

    pub(crate) fn set_origin_recent_id(&self, recent_id: &str, host: &str, session: &str) {
        set_origin_recent_id(&mut self.0.borrow_mut().remote, recent_id, host, session);
    }

    /// Drops entry `id` from both lists.
    pub(crate) fn remove(&self, id: Uuid) {
        let mut lists = self.0.borrow_mut();
        lists.items.retain(|item| item.id != id);
        lists.remote.retain(|item| item.id != id);
    }

    /// Drops entry `id` and the attached rows' entries the workspace close `id` wrote.
    pub(crate) fn remove_close(&self, id: Uuid) {
        let mut lists = self.0.borrow_mut();
        lists.items.retain(|item| item.id != id);
        lists.remote.retain(|item| item.id != id && item.close_id != Some(id));
    }

    pub(crate) fn clear(&self) {
        let mut lists = self.0.borrow_mut();
        lists.items.clear();
        lists.remote.clear();
    }

    pub(crate) fn clear_window(&self, window: Uuid) {
        self.0.borrow_mut().items.retain(|item| item.window != Some(window));
    }

    /// The name, expansion and tint the newest workspace entry with snapshot `id` records.
    pub(crate) fn workspace_shell(&self, id: Uuid) -> Option<(String, bool, Option<SidebarTint>)> {
        self.0
            .borrow()
            .items
            .iter()
            .filter_map(|item| item.workspace.as_ref())
            .find(|workspace| workspace.snapshot.id == id)
            .map(|workspace| {
                (
                    workspace.snapshot.name.clone(),
                    !workspace.snapshot.collapsed.unwrap_or(false),
                    workspace.snapshot.tint,
                )
            })
    }
}

/// What one reopen achieved (upstream's `RecentClosedRestore`). `complete` is false when a member of the entry's
/// snapshot ended up in no window: consuming the entry would then lose that session for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecentClosedRestore {
    pub restored: bool,
    pub complete: bool,
}

impl RecentClosedRestore {
    const FAILED: Self = Self {
        restored: false,
        complete: false,
    };
    const COMPLETE: Self = Self {
        restored: true,
        complete: true,
    };
}

/// What [`WindowLibrary::reopen_recent_closed_outcome`](super::WindowLibrary::reopen_recent_closed_outcome) achieved
/// (upstream's `RecentClosedReopen`): the window the entry was restored into, and whether the entry is gone from the
/// list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecentClosedReopen {
    pub window: Uuid,
    pub complete: bool,
}

/// Where a closed session sat, for its Open Recent entry.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ClosedSessionPlace<'a> {
    pub(crate) workspace_id: Uuid,
    pub(crate) workspace_name: &'a str,
    pub(crate) workspace_index: usize,
    pub(crate) session_index: usize,
}

impl AppStore {
    /// The Open Recent entries, newest first.
    #[must_use]
    pub fn recent_closed_items(&self) -> Vec<RecentClosedItem> {
        self.recent_closed.items()
    }

    // MARK: - Recording

    /// Records a closed session as entry `id`, with the `companions` that closed with it (the persistable ones); a
    /// remote one is never written into the tree, so it records nothing.
    pub(crate) fn record_recent_closed_session(
        &mut self,
        session: &Session,
        companions: &[&Session],
        place: &ClosedSessionPlace<'_>,
        id: Uuid,
    ) {
        self.record_recent_closed_group(session, recorded_companions(companions), place, id);
    }

    /// [`AppStore::record_recent_closed_session`] with its companions already written, as a hard close writes them
    /// before closing them (closing a page companion drops its page).
    pub(crate) fn record_recent_closed_group(
        &mut self,
        session: &Session,
        companions: Vec<SessionSnapshot>,
        place: &ClosedSessionPlace<'_>,
        id: Uuid,
    ) {
        if !session.is_persistable() {
            return;
        }
        let root = self.is_root_workspace(place.workspace_id);
        self.record_recent_closed(RecentClosedItem {
            window: None,
            id,
            kind: RecentClosedKind::Session,
            title: session.display_name(),
            subtitle: (!root).then(|| place.workspace_name.to_owned()),
            closed_at: reference_date::now(),
            session: Some(RecentClosedSession {
                workspace_id: place.workspace_id,
                workspace_name: place.workspace_name.to_owned(),
                workspace_index: place.workspace_index,
                session_index: place.session_index,
                snapshot: recorded_session(session),
                companions: (!companions.is_empty()).then_some(companions),
                root: root.then_some(true),
            }),
            workspace: None,
        });
    }

    /// Records a closed workspace as entry `id`. The snapshot leaves remote sessions out, so the subtitle's count and the selection
    /// describe what a reopen restores. `focus_member` is captured before the close drops the membership.
    pub(crate) fn record_recent_closed_workspace(
        &mut self,
        workspace: &Workspace,
        selected: Option<Uuid>,
        focus_member: bool,
        id: Uuid,
    ) {
        let mut snapshot = workspace_snapshot(workspace);
        snapshot
            .sessions
            .iter_mut()
            .for_each(SessionSnapshot::drop_captured_commands);
        let count = snapshot.sessions.len();
        let restorable = selected.filter(|id| snapshot.sessions.iter().any(|session| session.id == *id));
        self.record_recent_closed(RecentClosedItem {
            window: None,
            id,
            kind: RecentClosedKind::Workspace,
            title: workspace.name.clone(),
            subtitle: Some(format!("{count} session{}", if count == 1 { "" } else { "s" })),
            closed_at: reference_date::now(),
            session: None,
            workspace: Some(RecentClosedWorkspace {
                snapshot,
                selected_session_id: restorable,
                focus_member: Some(focus_member),
            }),
        });
    }

    fn record_recent_closed(&mut self, mut item: RecentClosedItem) {
        item.window = self.window;
        self.recent_closed.record(item.clone());
        self.outbox
            .record_recent_closed(RecentClosedChange::Record(Box::new(item)));
    }

    /// Drops the Open Recent entry `id`, of either list (an undo brought its session back).
    pub(crate) fn remove_recent_closed_item(&mut self, id: Uuid) {
        self.recent_closed.remove(id);
        self.outbox.record_recent_closed(RecentClosedChange::Remove(id));
    }

    /// Drops the workspace close `id`'s entry and the attached rows' entries it wrote (an undo brought them back).
    pub(crate) fn remove_recent_closed_close(&mut self, id: Uuid) {
        self.recent_closed.remove_close(id);
        self.outbox.record_recent_closed(RecentClosedChange::RemoveClose(id));
    }

    /// The entries of closed rows that were attached from another machine, newest first.
    #[must_use]
    pub fn remote_recent_closed_items(&self) -> Vec<RemoteRecentClosedItem> {
        self.recent_closed.remote_items()
    }

    /// Records the entry of `session` when it was attached from another machine (upstream's `recordRemoteClosed`), as
    /// entry `id`; `close_id` is the workspace close it left with, whose undo removes the entry. A session its origin
    /// removed for good has nothing left to reattach to, and records nothing.
    pub(crate) fn record_remote_closed(
        &mut self,
        session: &Session,
        place: &ClosedSessionPlace<'_>,
        id: Uuid,
        close_id: Option<Uuid>,
    ) {
        let Some(origin) = crate::remote::attached::AttachedOrigin::of(session) else {
            return;
        };
        if session.remote_presentation().is_some_and(|state| state.origin_ended) {
            return;
        }
        let peer = origin.endpoint.peer();
        let item = RemoteRecentClosedItem {
            id,
            closed_at: reference_date::now(),
            host: origin.host,
            origin_session_id: origin.session,
            origin_recent_id: None,
            name: session.display_name(),
            placement: RemoteRecentPlacement {
                workspace_id: place.workspace_id,
                workspace_name: place.workspace_name.to_owned(),
                workspace_index: place.workspace_index,
                session_index: place.session_index,
                parent_id: session.parent_id(),
                root: self.is_root_workspace(place.workspace_id).then_some(true),
            },
            close_id,
            peer: (peer != ngterm_proto::RemotePeer::default()).then_some(peer),
        };
        self.recent_closed.record_remote(item.clone());
        self.outbox
            .record_recent_closed(RecentClosedChange::RecordRemote(Box::new(item)));
    }

    /// Records the attached rows of a closing workspace, each under its own entry tied to the close `close_id`.
    pub(crate) fn record_remote_closed_workspace(
        &mut self,
        workspace: &Workspace,
        workspace_index: usize,
        close_id: Uuid,
    ) {
        for (session_index, row) in workspace.sessions.iter().enumerate() {
            let place = ClosedSessionPlace {
                workspace_id: workspace.id(),
                workspace_name: &workspace.name,
                workspace_index,
                session_index,
            };
            self.record_remote_closed(row, &place, Uuid::new_v4(), Some(close_id));
        }
    }

    // MARK: - Reopening

    /// Reopens `item` into this store: a session or workspace still pending its close is undone, one already in the
    /// tree is selected, anything else is rebuilt from the snapshot with nothing armed. Whether anything was restored.
    /// The entry itself stays; the library's reopen consumes it.
    pub fn restore_recent_closed(&mut self, item: &RecentClosedItem) -> bool {
        self.restore_recent_closed_with(item, &HashSet::new()).restored
    }

    /// [`AppStore::restore_recent_closed`], never rebuilding a session in `occupied_elsewhere`: another open window
    /// holds it, and a second object under one id makes every id-keyed lookup answer with whichever window sorts
    /// first.
    pub fn restore_recent_closed_with(
        &mut self,
        item: &RecentClosedItem,
        occupied_elsewhere: &HashSet<Uuid>,
    ) -> RecentClosedRestore {
        match item.kind {
            RecentClosedKind::Session => item.session.as_ref().map_or(RecentClosedRestore::FAILED, |recent| {
                self.restore_recent_session(recent, occupied_elsewhere)
            }),
            RecentClosedKind::Workspace => item.workspace.as_ref().map_or(RecentClosedRestore::FAILED, |recent| {
                self.restore_recent_workspace(recent, occupied_elsewhere)
            }),
        }
    }

    fn restore_recent_session(
        &mut self,
        recent: &RecentClosedSession,
        occupied_elsewhere: &HashSet<Uuid>,
    ) -> RecentClosedRestore {
        if self.restore_or_select_existing_recent_session(recent) {
            return RecentClosedRestore::COMPLETE;
        }
        // the library routes an entry to the window holding its session, so an occupied id here means that lookup
        // missed: refuse rather than build the second object
        if occupied_elsewhere.contains(&recent.snapshot.id) {
            return RecentClosedRestore::FAILED;
        }
        let parent = recent.snapshot.parent_id.map(|parent| self.group_root(parent));
        let index = match parent {
            // a lone companion goes under its parent wherever the parent lives now, never on its own
            Some(parent) => match self.location(parent) {
                Some(at) => at.workspace,
                None => return RecentClosedRestore::FAILED,
            },
            // the destination's own top-level sessions, whatever window the entry came from
            None if recent.root == Some(true) => match self.workspaces.iter().position(Workspace::is_root) {
                Some(root) => root,
                None => return RecentClosedRestore::FAILED,
            },
            None => self.workspace_index_or_shell(recent.workspace_id, recent.workspace_index, &recent.workspace_name),
        };
        let mut session = session_from_snapshot(&recent.snapshot, false, &self.home);
        session.companion.parent = parent;
        let id = session.id();
        let workspace_id = self.workspaces[index].id();
        let sessions = &mut self.workspaces[index].sessions;
        let at = Self::insertion_index(&session, recent.session_index, sessions);
        sessions.insert(at, session);
        self.emit_session_created(id, workspace_id);
        self.restore_recent_companions(index, id, recent, occupied_elsewhere);
        self.append_flagged_arrivals();
        self.reselect_after_removal(Some(id));
        self.save();
        RecentClosedRestore::COMPLETE
    }

    /// Rebuilds the companions a reopened session's entry holds, each one no window or pending close already holds,
    /// under their recorded parents: an entry of an older build can hold a companion of another session.
    fn restore_recent_companions(
        &mut self,
        index: usize,
        parent: Uuid,
        recent: &RecentClosedSession,
        occupied_elsewhere: &HashSet<Uuid>,
    ) {
        let mut ids = Vec::new();
        for snapshot in recent.companions.iter().flatten() {
            if self.session(snapshot.id).is_some() || occupied_elsewhere.contains(&snapshot.id) {
                continue;
            }
            let sessions = &mut self.workspaces[index].sessions;
            let Some(at) = sessions.iter().position(|session| session.id() == parent) else {
                break;
            };
            let end = group_end(at, sessions);
            sessions.insert(end, session_from_snapshot(snapshot, false, &self.home));
            ids.push(snapshot.id);
        }
        self.place_reopened_companions(index);
        self.emit_reopened_sessions_created(&ids);
    }

    /// Puts each companion of the workspace at `index` in the group of its live parent, in whatever workspace that is;
    /// one whose parent this window does not hold becomes top-level. The links resolve against the whole window before
    /// the regrouping, which drops a link that leaves the workspace.
    fn place_reopened_companions(&mut self, index: usize) {
        let links: Vec<(Uuid, Uuid)> = self.workspaces[index]
            .sessions
            .iter()
            .filter_map(|session| Some((session.id(), session.parent_id()?)))
            .collect();
        for (id, recorded) in links {
            let root = self.group_root(recorded);
            let parent = self
                .location(root)
                .filter(|at| self.workspaces[at.workspace].sessions[at.session].parent_id().is_none());
            let sessions = &mut self.workspaces[index].sessions;
            let Some(from) = sessions.iter().position(|session| session.id() == id) else {
                continue;
            };
            sessions[from].companion.parent = parent.map(|_| root);
            if let Some(parent) = parent.filter(|at| at.workspace != index) {
                let session = sessions.remove(from);
                let group = &mut self.workspaces[parent.workspace].sessions;
                group.insert(group_end(parent.session, group), session);
            }
        }
        let sessions = std::mem::take(&mut self.workspaces[index].sessions);
        self.workspaces[index].sessions = regrouped_companions(sessions);
    }

    /// Announces reopened sessions `ids`, each in the workspace it was placed in.
    fn emit_reopened_sessions_created(&mut self, ids: &[Uuid]) {
        for id in ids {
            if let Some(at) = self.location(*id) {
                self.emit_session_created(*id, self.workspaces[at.workspace].id());
            }
        }
    }

    /// Undoes the pending close holding the session (selecting it), or selects it when it is in the tree.
    fn restore_or_select_existing_recent_session(&mut self, recent: &RecentClosedSession) -> bool {
        let id = recent.snapshot.id;
        if let Some(pending) = self.pending_close_id(id) {
            return self.undo_pending_close_selecting(Some(pending), Some(id));
        }
        if self.session(id).is_none() {
            return false;
        }
        self.select_session(Some(id));
        true
    }

    fn restore_recent_workspace(
        &mut self,
        recent: &RecentClosedWorkspace,
        occupied_elsewhere: &HashSet<Uuid>,
    ) -> RecentClosedRestore {
        if self.restore_or_select_existing_recent_workspace(recent, occupied_elsewhere) {
            return self.workspace_restore_outcome(recent, occupied_elsewhere);
        }
        let mut workspace = workspace_from_snapshot(&recent.snapshot, &self.home);
        // a member may live on elsewhere (moved to another workspace pending its own close, or to another window):
        // its original object is alive there, so rebuild everything except it
        let taken = self.taken_session_ids(occupied_elsewhere);
        workspace.sessions.retain(|session| !taken.contains(&session.id()));
        let workspace_id = workspace.id();
        let ids: Vec<Uuid> = workspace.sessions.iter().map(Session::id).collect();
        // a reopen appends, like an editor's recent projects, rather than reshuffling the current workspaces
        let end = self.named_end_index();
        self.workspaces.insert(end, workspace);
        self.place_reopened_companions(end);
        self.emit_reopened_sessions_created(&ids);
        self.append_flagged_arrivals();
        if ids.is_empty() {
            self.schedule_tree_changed();
        }
        if recent.focus_member == Some(true) {
            self.mark_focus_member(workspace_id);
        }
        // an empty workspace has nothing to select, and deselecting would strand the live session
        let selection = recent
            .selected_session_id
            .filter(|id| ids.contains(id))
            .or_else(|| self.workspaces[end].sessions.first().map(Session::id));
        if selection.is_some() {
            self.reselect_after_removal(selection);
        }
        self.save();
        self.workspace_restore_outcome(recent, occupied_elsewhere)
    }

    /// Undoes every pending close of the workspace (not just the newest: a session left pending would be rebuilt
    /// beside its live original), then merges the snapshot's missing members into the workspace when it is in the
    /// tree, or selects a member when every one of them is already placed. False sends the caller to the rebuild.
    fn restore_or_select_existing_recent_workspace(
        &mut self,
        recent: &RecentClosedWorkspace,
        occupied_elsewhere: &HashSet<Uuid>,
    ) -> bool {
        let workspace_id = recent.snapshot.id;
        let session_ids: HashSet<Uuid> = recent.snapshot.sessions.iter().map(|session| session.id).collect();
        while let Some(pending) = self.pending_close_id_for_workspace(workspace_id, &session_ids) {
            if !self.undo_pending_close(Some(pending)) {
                break;
            }
        }
        if let Some(index) = self.workspace_index(workspace_id) {
            self.merge_recent_workspace(index, recent, occupied_elsewhere);
            return true;
        }
        let placed = self.taken_session_ids(occupied_elsewhere);
        // selecting one overlapping member while another lives only in the snapshot would let the caller consume
        // the entry holding it; decline, so the rebuild restores the remainder
        if !session_ids.iter().all(|id| placed.contains(id)) {
            return false;
        }
        let Some(existing) = self.sessions().map(Session::id).find(|id| session_ids.contains(id)) else {
            return false;
        };
        self.select_session(Some(existing));
        true
    }

    /// Rebuilds the snapshot's members the tree, the pending closes and the other windows do not hold into the
    /// workspace at `index` (a reopened session's shell holds just that one), then selects.
    fn merge_recent_workspace(
        &mut self,
        index: usize,
        recent: &RecentClosedWorkspace,
        occupied_elsewhere: &HashSet<Uuid>,
    ) {
        let taken = self.taken_session_ids(occupied_elsewhere);
        let missing: Vec<Session> = recent
            .snapshot
            .sessions
            .iter()
            .filter(|session| !taken.contains(&session.id))
            .map(|session| session_from_snapshot(session, false, &self.home))
            .collect();
        let workspace_id = self.workspaces[index].id();
        let ids: Vec<Uuid> = missing.iter().map(Session::id).collect();
        self.workspaces[index].sessions.extend(missing);
        self.place_reopened_companions(index);
        self.emit_reopened_sessions_created(&ids);
        self.append_flagged_arrivals();
        if recent.focus_member == Some(true) {
            self.mark_focus_member(workspace_id);
        }
        let workspace = &self.workspaces[index];
        let target = recent
            .selected_session_id
            .filter(|id| workspace.session(*id).is_some() || ids.contains(id))
            .or_else(|| workspace.sessions.first().map(Session::id));
        if target.is_some() {
            self.select_session(target);
        }
        self.save();
    }

    /// Whether every member of the snapshot now exists somewhere: here, in a pending close here, or in another
    /// window.
    fn workspace_restore_outcome(
        &self,
        recent: &RecentClosedWorkspace,
        occupied_elsewhere: &HashSet<Uuid>,
    ) -> RecentClosedRestore {
        let placed = self.taken_session_ids(occupied_elsewhere);
        RecentClosedRestore {
            restored: true,
            complete: recent
                .snapshot
                .sessions
                .iter()
                .all(|session| placed.contains(&session.id)),
        }
    }

    /// The session ids no restore may rebuild: the tree's, the pending closes', and `occupied_elsewhere`.
    fn taken_session_ids(&self, occupied_elsewhere: &HashSet<Uuid>) -> HashSet<Uuid> {
        let mut taken: HashSet<Uuid> = self.sessions().map(Session::id).collect();
        taken.extend(self.pending_held_session_ids());
        taken.extend(occupied_elsewhere.iter().copied());
        taken
    }
}

/// What an Open Recent entry writes for the `companions` closing with their parent: the persistable ones.
pub(crate) fn recorded_companions(companions: &[&Session]) -> Vec<SessionSnapshot> {
    companions
        .iter()
        .filter(|companion| companion.is_persistable())
        .map(|companion| recorded_session(companion))
        .collect()
}

/// What an Open Recent entry writes for `session`: no captured command, as a reopen never replays one.
fn recorded_session(session: &Session) -> SessionSnapshot {
    let mut snapshot = session_snapshot(session);
    snapshot.drop_captured_commands();
    snapshot
}
