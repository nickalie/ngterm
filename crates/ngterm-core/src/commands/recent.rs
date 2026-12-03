//! `recent.list` / `recent.open` / `recent.clear`: File ▸ Open Recent over the socket (upstream's
//! `ControlDispatcher+Recent.swift`, `ControlRecent.swift` and the app's `ControlServer+Recent.swift`).
//!
//! The list is app-global, so `recent.list` and `recent.clear` refuse a target before anything runs; a `--window` of
//! this machine names the same list, and one naming a remote window reaches its server's
//! ([`crate::commands::remote_window`]).
//! `recent.open` restores through the menu's path ([`WindowLibrary::reopen_recent_closed_outcome`]): a session still
//! pending its close is undone in place, and the window holding the entry's session or workspace wins over the
//! requested one; the reply names the window it went to. It neither raises nor focuses that window.
//!
//! `recent.list` merges in the entries of closed rows that were attached from another machine (kind `remote`, with
//! their `host`), and `recent.open` on one of them attaches its session again ([`crate::remote::attached_recent`]).
//!
//! A local entry's `recent.open` `complete` and `recent.clear`'s ok are read from the list reloaded from
//! `recent-closed.json`, never from the call: a write that fails is logged and the entry stays on disk. A remote
//! entry's reopen answers `complete` once its row shows.
//!
//! [`WindowLibrary::reopen_recent_closed_outcome`]: crate::model::WindowLibrary::reopen_recent_closed_outcome

use std::path::Path;

use ngterm_proto::command::RecentCmd;
use ngterm_proto::{Command, ControlRecentItem, ControlRecentOpen, ControlResult, Request};
use uuid::Uuid;

use crate::Core;
use crate::error::{ControlError, Noun};
use crate::model::{AppStore, RecentClosedReopen};
use crate::pane_env::uuid_string;
use crate::persist::pending_closes::{PENDING_CLOSES_FILE_NAME, PendingCloseEntry, PendingCloseJournal};
use crate::persist::recent_closed::reference_date;
use crate::persist::{RecentClosedItem, RecentClosedKind, RemoteRecentClosedItem};
use crate::resolve::{Resolver, TargetResolution, resolution_error, resolve};

/// The refusal of `recent.open` over an empty list, and `ngtermctl recent list`'s line for one (upstream's
/// `RecentClosedTarget.emptyError`).
pub const NO_RECENT_ITEMS: &str = "no recently closed items";

/// The refusal of `recent.open` for a lone companion whose parent is neither open nor in the list (upstream's
/// `ControlServer.companionWithoutParentError`).
pub const COMPANION_WITHOUT_PARENT: &str = "parent session is not open or in Recent Closed";

/// `session.undo`'s refusal without an undo id (upstream's `dispatchRecentCommand`).
pub const UNDO_NEEDS_TARGET: &str = "session.undo requires --target with the undo id a close answered";

/// `session.undo`'s refusal once the grace ended or the close was undone (upstream's `AppStore.closeNoLongerUndoable`).
pub const CLOSE_NO_LONGER_UNDOABLE: &str = "the close is no longer undoable";

/// `ngterm-headless`'s refusal of a change it made in memory but could not write (upstream's `ServerActions.notSaved`).
pub const CHANGE_NOT_SAVED: &str = "the change is open here but was not saved; Recent Closed keeps the sessions";

/// The Unix epoch's distance from Foundation's reference date, in seconds (`timeIntervalSince1970` minus
/// `timeIntervalSinceReferenceDate`).
const UNIX_TO_REFERENCE: f64 = 978_307_200.0;

/// Routes a `recent.*` request; `None` for a bare ok.
pub(crate) fn dispatch(
    core: &mut Core,
    cmd: RecentCmd,
    request: &Request,
) -> Result<Option<ControlResult>, ControlError> {
    let window = request.args.as_ref().and_then(|args| args.window.as_deref());
    match cmd {
        RecentCmd::Open => core.open_recent_closed(request.target.as_deref(), window).map(Some),
        RecentCmd::List | RecentCmd::Clear => {
            if request.target.is_some() {
                return Err(ControlError::rejected(format!(
                    "{} takes no target",
                    Command::Recent(cmd).wire_name()
                )));
            }
            // a window of this machine shares the app-global list; a remote window's was routed to its server
            if window.is_some() {
                Resolver::new(&core.library).open_placement_window(window)?;
            }
            if cmd == RecentCmd::List {
                Ok(Some(ControlResult {
                    recent: Some(merged(
                        &core.library.recent_closed_items(),
                        &core.library.remote_recent_closed_items(),
                    )),
                    ..ControlResult::default()
                }))
            } else {
                core.clear_recent_closed().map(|()| None)
            }
        }
    }
}

/// `session.undo`: undoes the pending close an undoable close answered as its `undoID`, in whichever window holds it
/// (upstream's `ControlServer.undoClose`); one already final is refused. The reply names the undo id.
pub(crate) fn undo_close(core: &mut Core, target: Option<&str>) -> Result<ControlResult, ControlError> {
    let undo_id = target
        .map(str::trim)
        .filter(|target| !target.is_empty() && !target.eq_ignore_ascii_case(crate::resolve::ACTIVE))
        .ok_or_else(|| ControlError::rejected(UNDO_NEEDS_TARGET))?;
    let record = Uuid::parse_str(undo_id).map_err(|_| ControlError::rejected(format!("invalid undo id: {undo_id}")))?;
    let history = core.library.recent_closed_items();
    if !core.library.undo_pending_close(record) {
        return Err(ControlError::rejected(CLOSE_NO_LONGER_UNDOABLE));
    }
    if !core.is_durable(&history) {
        return Err(ControlError::rejected(CHANGE_NOT_SAVED));
    }
    Ok(ControlResult {
        id: Some(uuid_string(record)),
        ..ControlResult::default()
    })
}

/// One entry as `recent.list` reports it (upstream's `ControlRecentItem.init(_:)`): a session entry names its parent
/// workspace and its session, a parent's companions after it, a workspace entry itself and every session of its
/// snapshot.
#[must_use]
pub fn project(item: &RecentClosedItem) -> ControlRecentItem {
    let (workspace, sessions): (Option<Uuid>, Vec<Uuid>) = match item.kind {
        RecentClosedKind::Session => (
            item.session.as_ref().map(|recent| recent.workspace_id),
            item.session
                .iter()
                .flat_map(|recent| {
                    let companions = recent.companions.iter().flatten().map(|companion| companion.id);
                    std::iter::once(recent.snapshot.id).chain(companions)
                })
                .collect(),
        ),
        RecentClosedKind::Workspace => (
            item.workspace.as_ref().map(|recent| recent.snapshot.id),
            item.workspace
                .iter()
                .flat_map(|recent| recent.snapshot.sessions.iter().map(|session| session.id))
                .collect(),
        ),
    };
    ControlRecentItem {
        id: uuid_string(item.id),
        kind: match item.kind {
            RecentClosedKind::Session => "session",
            RecentClosedKind::Workspace => "workspace",
        }
        .to_owned(),
        title: item.title.clone(),
        subtitle: item.subtitle.clone(),
        closed_at: reference_date::seconds(item.closed_at) + UNIX_TO_REFERENCE,
        workspace_id: workspace.map(uuid_string).unwrap_or_default(),
        session_ids: sessions.into_iter().map(uuid_string).collect(),
        host: None,
    }
}

/// The kind `recent.list` gives the entry of a row attached from another machine (upstream's
/// `ControlRecentItem.remoteKind`).
pub const REMOTE_KIND: &str = "remote";

/// An attached row's entry as `recent.list` reports it (upstream's `ControlRecentItem.init(_: RemoteRecentClosedItem)`):
/// its session id is the origin's, and `host` names the origin.
#[must_use]
pub fn project_remote(item: &RemoteRecentClosedItem) -> ControlRecentItem {
    ControlRecentItem {
        id: uuid_string(item.id),
        kind: REMOTE_KIND.to_owned(),
        title: item.name.clone(),
        subtitle: Some(item.host.clone()),
        closed_at: reference_date::seconds(item.closed_at) + UNIX_TO_REFERENCE,
        workspace_id: uuid_string(item.placement.workspace_id),
        session_ids: vec![item.origin_session_id.clone()],
        host: Some(item.host.clone()),
    }
}

/// This machine's entries and its attached rows' entries together, newest first (upstream's
/// `ControlRecentItem.merged`).
#[must_use]
pub fn merged(items: &[RecentClosedItem], remote: &[RemoteRecentClosedItem]) -> Vec<ControlRecentItem> {
    let mut all: Vec<ControlRecentItem> = items.iter().map(project).collect();
    if remote.is_empty() {
        return all;
    }
    all.extend(remote.iter().map(project_remote));
    all.sort_by(|a, b| b.closed_at.total_cmp(&a.closed_at));
    all
}

/// The entry a `recent.open` target names among both lists (upstream's `RecentClosedChoice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecentClosedChoice {
    Local(Uuid),
    Remote(Uuid),
}

/// [`resolve_recent_target`] over both lists: without a target the newer of the two newest, this machine's on a tie;
/// else the one id that matches.
///
/// # Errors
///
/// As [`resolve_recent_target`].
pub fn resolve_recent_choice(
    target: Option<&str>,
    items: &[RecentClosedItem],
    remote: &[RemoteRecentClosedItem],
) -> Result<RecentClosedChoice, ControlError> {
    let Some(newest_remote) = remote.first() else {
        return resolve_recent_target(target, items).map(RecentClosedChoice::Local);
    };
    let Some(target) = target else {
        return Ok(match items.first() {
            Some(local) if local.closed_at >= newest_remote.closed_at => RecentClosedChoice::Local(local.id),
            _ => RecentClosedChoice::Remote(newest_remote.id),
        });
    };
    let ids: Vec<Uuid> = items
        .iter()
        .map(|item| item.id)
        .chain(remote.iter().map(|item| item.id))
        .collect();
    match resolve(target, &ids, None) {
        TargetResolution::Resolved(id) if remote.iter().any(|item| item.id == id) => Ok(RecentClosedChoice::Remote(id)),
        TargetResolution::Resolved(id) => Ok(RecentClosedChoice::Local(id)),
        other => Err(resolution_error(Noun::RecentItem, target, other)),
    }
}

/// The entry a `recent.open` target names (upstream's `RecentClosedTarget.resolve`): the newest without one, else the
/// one whose id matches exactly or by unique prefix, in any case. `active` names nothing: the list has no current
/// entry.
///
/// # Errors
///
/// The list is empty (whatever the target), or the target matches no entry or several.
pub fn resolve_recent_target(target: Option<&str>, items: &[RecentClosedItem]) -> Result<Uuid, ControlError> {
    let first = items.first().ok_or_else(|| ControlError::rejected(NO_RECENT_ITEMS))?;
    let Some(target) = target else {
        return Ok(first.id);
    };
    let ids: Vec<Uuid> = items.iter().map(|item| item.id).collect();
    match resolve(target, &ids, None) {
        TargetResolution::Resolved(id) => Ok(id),
        other => Err(resolution_error(Noun::RecentItem, target, other)),
    }
}

impl Core {
    /// `ngterm-headless` keeps `pending-closes.json` in `directory` (upstream's `PendingCloseJournal.recover`): first it
    /// finishes every close a previous run left pending, a session a window still holds closing with no second Open
    /// Recent entry and the panes of one it lacks ending; the journal empties only once the windows without them are
    /// saved. Call it once the live sessions are installed, before any pane attaches.
    ///
    /// # Errors
    ///
    /// The journal does not read, or a write of the windows or of the emptied journal failed: serving against stale
    /// entries would bring the closed sessions back.
    pub fn keep_pending_close_journal(&mut self, directory: &Path) -> Result<(), String> {
        let mut journal = PendingCloseJournal::new(directory);
        let entries = journal.load()?;
        if !entries.is_empty() {
            for entry in entries {
                match self.library.store_for_session_mut(entry.session) {
                    Some(store) => {
                        store.discard_session(entry.session);
                    }
                    None => self.library.note_finalized_panes(entry.panes),
                }
            }
            let _ = self.commit();
            if !self.save_windows() {
                return Err("the windows without the closed sessions could not be saved".to_owned());
            }
            if !journal.record(Vec::new()) {
                return Err(format!("{PENDING_CLOSES_FILE_NAME} could not be cleared"));
            }
        }
        self.pending_close_journal = Some(journal);
        Ok(())
    }

    /// Writes every open window's undoable closes to the journal when they changed; false when the write failed. While
    /// an open window's last snapshot save failed it writes nothing and answers false, the journal left at its last
    /// entries (upstream's `PendingCloseJournal.record` guard). Without a journal (the app) there is nothing to write.
    pub(crate) fn record_pending_closes(&mut self) -> bool {
        let Some(journal) = self.pending_close_journal.as_mut() else {
            return true;
        };
        // the journal is then the only record of closes the saved windows may not reflect
        if let Some(persistence) = self.persistence.as_ref()
            && self
                .library
                .open_ids()
                .into_iter()
                .any(|window| persistence.snapshot_unsaved(window))
        {
            return false;
        }
        let entries = self
            .library
            .open_ids()
            .into_iter()
            .filter_map(|window| self.library.store(window))
            .flat_map(AppStore::pending_close_members)
            .map(|member| PendingCloseEntry {
                session: member.session.id(),
                panes: member.session.locally_managed_pane_identities(),
            })
            .collect();
        journal.record(entries)
    }

    /// Confirms a change made in memory once the windows and the journal are both written (upstream's `isDurable`);
    /// when either write fails, the entries of `history` the change removed go back into Recent Closed, so a restart
    /// that ends those sessions still lists them. Without a journal (the app) the change stands as made.
    fn is_durable(&mut self, history: &[RecentClosedItem]) -> bool {
        if self.pending_close_journal.is_none() || (self.save_windows() && self.record_pending_closes()) {
            return true;
        }
        self.library.keep_recent_closed_items(history);
        false
    }

    /// Keeps a fresh pending close of `sessions` only once the journal names it (upstream's `keepsGrace`); when that
    /// write fails, or writes nothing because an open window's last snapshot save failed, their close is made final at
    /// once, every other pending close left as it was. Whether the close stays undoable.
    pub(crate) fn keeps_grace(&mut self, sessions: &[Uuid]) -> bool {
        if self.record_pending_closes() {
            return true;
        }
        for session in sessions {
            if let Some(window) = self.library.window_holding_session(*session)
                && let Some(store) = self.library.store_mut(window)
            {
                store.finalize_pending_close_of_session(*session);
            }
        }
        false
    }

    /// `recent.open`: resolves the `--window` placement first, so an unknown or closed window restores nothing, then
    /// the entry, then reopens it there unless another window holds its session or workspace. A lone companion whose
    /// parent is nowhere to come back under is refused by name. On `ngterm-headless` a reopen whose windows or journal
    /// cannot be written is refused, its entries kept in Recent Closed (upstream's `openRecentClosed`).
    fn open_recent_closed(
        &mut self,
        target: Option<&str>,
        window: Option<&str>,
    ) -> Result<ControlResult, ControlError> {
        let into = Resolver::new(&self.library).open_placement_window(window)?;
        let items = self.library.recent_closed_items();
        let id = resolve_recent_target(target, &items)?;
        if self.library.recent_closed_item_lacks_parent(id) {
            return Err(ControlError::rejected(COMPANION_WITHOUT_PARENT));
        }
        let reopened = items
            .iter()
            .find(|item| item.id == id)
            .zip(self.reopen_recent_closed_outcome(id, into));
        let Some((item, outcome)) = reopened else {
            return Err(ControlError::rejected(format!("could not reopen {}", uuid_string(id))));
        };
        if !self.is_durable(&items) {
            return Err(ControlError::rejected(CHANGE_NOT_SAVED));
        }
        Ok(ControlResult {
            recent_open: Some(ControlRecentOpen {
                item: project(item),
                window: uuid_string(outcome.window),
                complete: outcome.complete,
                restored: None,
            }),
            ..ControlResult::default()
        })
    }

    /// Reopens the entry `item` into open window `into` (or the window holding it) without raising that window, and
    /// reads whether the entry left the list from `recent-closed.json` once the removal was written. `None` when
    /// nothing was restored.
    pub fn reopen_recent_closed_outcome(&mut self, item: Uuid, into: Uuid) -> Option<RecentClosedReopen> {
        let outcome = self.library.reopen_recent_closed_outcome(item, Some(into))?;
        self.sync_recent_closed();
        Some(RecentClosedReopen {
            window: outcome.window,
            complete: !self.library.recent_closed_items().iter().any(|entry| entry.id == item),
        })
    }

    /// `recent.clear`: empties the list, and fails when the reloaded list still holds entries.
    fn clear_recent_closed(&mut self) -> Result<(), ControlError> {
        self.library.clear_recent_closed_items();
        self.sync_recent_closed();
        if self.library.recent_closed_items().is_empty() {
            Ok(())
        } else {
            Err(ControlError::rejected("could not clear recent items"))
        }
    }

    /// Writes the Open Recent changes made so far and reloads the list from the file; nothing without persistence,
    /// where the in-memory list is the only one.
    pub(crate) fn sync_recent_closed(&mut self) {
        if let Some(persistence) = self.persistence.as_ref() {
            persistence.sync_recent_closed(&mut self.library);
        }
    }
}
