//! The window library on disk (upstream's `WindowLibrary` init, `WindowLibrary+Index.swift`, the persistence half of
//! `loadStore`/`closeWindow`/`removeWindow`, and `AppStore+Persistence.swift`).
//!
//! The model records what it wants written in its outboxes; [`LibraryPersistence::commit`] drains them after a
//! mutation, writes the immediate saves and the index, and hands back the events and the debounced saves. A
//! debounced save is armed on the main loop ([`arm_debounced_saves`]) and lands through
//! [`LibraryPersistence::fire_debounced`] unless a later save of the same window superseded it, which is upstream's
//! `Debouncer` (a new schedule or an immediate `save()` cancels the pending one). No save happens on a cwd report:
//! the live cwd reaches disk with the next structural or debounced save. A soft close drops the window's armed
//! debounced save unwritten, and the commit applies the model's Open Recent changes to `recent-closed.json`, which
//! the bootstrap loads into the library.
//!
//! Recovery never fails: a corrupt, version-mismatched or empty index counts as absent, and the launch then recovers
//! the surviving `windows/<ID>.json` files, else migrates a legacy `workspaces.json`, else seeds one window. A
//! missing or corrupt window file opens as an empty tree. Write failures are logged and leave the model as it is; a
//! failed index write is retried once a snapshot write shows the disk takes writes again. A failed index write marks
//! the library ([`LibraryPersistence::index_unsaved`]) and a failed snapshot save its window
//! ([`LibraryPersistence::snapshot_unsaved`]) until a write of the same file lands. In the running app a save counts as
//! landed once [`writer`] has it; [`LibraryPersistence::mark_late_failures`] marks the ones that failed after that.
//!
//! While the file of a local window does not list all its panes, because a save waits for the disk or failed, the empty
//! file `<ID>.unsaved` in the state directory records that: after a crash only the disk can tell the next launch. It
//! goes when the file lists them all. While it is there, the snapshot file reads as a tree with a loss
//! ([`Snapshot::lost_tree`]), so no live session is taken for an orphan. It stays out of `windows/`, whose own
//! permissions can be why the save failed.
//!
//! A launch lists each window that the index does not name as a closed one: the app can end between the two files of a
//! new window. The files of a deleted window thus go with the save of the index that no longer names it, not before.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ngterm_host::MainLoop;
use uuid::Uuid;

use super::parse_uuid_string;
use super::recent_closed::RecentClosedStore;
use super::snapshot::{PersistenceStore, Snapshot, WindowEntry, WindowSourceEntry, WindowsIndex};
use super::writer;
use crate::model::{
    AppStore, PendingCloseTimer, RecentClosedChange, RemoteSource, SaveRequest, Session, WatermarkRemoval, WindowEvent,
    WindowInfo, WindowLibrary,
};
use crate::pane_env::uuid_string;
use crate::persist::settings::FlaggedViewLayout;
use crate::remote::catalog::RemoteWindowViewState;
use crate::watermark;

/// The window index's file name in the state directory.
pub const INDEX_FILE_NAME: &str = "windows.json";
/// The directory of the per-window snapshots.
pub const WINDOWS_SUBDIRECTORY: &str = "windows";
/// The extension of the mark of a window whose file lacks panes, in the state directory.
const UNSAVED_EXTENSION: &str = "unsaved";
/// The single-window snapshot of builds before the window library.
pub const LEGACY_FILE_NAME: &str = "workspaces.json";
/// The quiet window that coalesces selection and font-size writes (upstream's `saveDebounceInterval`).
pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(300);

/// A debounced snapshot write waiting out [`SAVE_DEBOUNCE`]; stale once a later save of its window was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebouncedSave {
    pub window: Uuid,
    token: u64,
}

/// What a commit leaves to the caller.
#[derive(Debug, Default)]
pub struct Commit {
    /// The model's events, in emission order, for the event ring.
    pub events: Vec<WindowEvent>,
    /// The debounced writes to arm on the main loop.
    pub debounced: Vec<DebouncedSave>,
    /// The soft closes whose grace timers to arm on the main loop.
    pub pending_closes: Vec<PendingCloseTimer>,
    /// The pane identities removed for good, whose live-session daemons the caller ends.
    pub finalized_panes: Vec<Uuid>,
}

/// The persistence of one window library, rooted at the state directory.
#[derive(Debug)]
pub struct LibraryPersistence {
    directory: PathBuf,
    /// Set from a failed index write until one lands (upstream's `indexUnsaved`).
    index_unsaved: bool,
    /// The open windows whose last snapshot save failed, each until one lands (upstream's per-store
    /// `snapshotUnsaved`). The launch's writes mark it as upstream's `store.save()` calls in its seed, migration and
    /// recovery do, all but the ones in [`Self::launch_unchecked`].
    snapshot_unsaved: HashSet<Uuid>,
    /// The windows whose only launch write is the rewrite after a failed capture strip, which upstream does not make
    /// (it just disarms), so it marks nothing; empty outside [`Self::bootstrap`].
    launch_unchecked: HashSet<Uuid>,
    /// The last trees of the windows whose mark the disk refused: this run still knows, and compares them with the files
    /// again after the next save that lands.
    unmarked: HashMap<Uuid, Snapshot>,
    /// The windows removed for good, whose files each save of the index deletes: one that is still there is not a stray
    /// that holds panes.
    removed: HashSet<Uuid>,
    /// The live debounced write of each window, by token.
    pending: HashMap<Uuid, u64>,
    next_token: u64,
    /// The outcomes of the next full writes, for tests: each `false` fails one before it writes anything.
    #[cfg(test)]
    pub(crate) scripted_full_writes: std::collections::VecDeque<bool>,
}

impl LibraryPersistence {
    #[must_use]
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            index_unsaved: false,
            snapshot_unsaved: HashSet::new(),
            launch_unchecked: HashSet::new(),
            unmarked: HashMap::new(),
            removed: HashSet::new(),
            pending: HashMap::new(),
            next_token: 0,
            #[cfg(test)]
            scripted_full_writes: std::collections::VecDeque::new(),
        }
    }

    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    #[must_use]
    pub fn index_path(&self) -> PathBuf {
        self.directory.join(INDEX_FILE_NAME)
    }

    fn windows_directory(&self) -> PathBuf {
        self.directory.join(WINDOWS_SUBDIRECTORY)
    }

    /// The snapshot file of window `id`: `windows/<ID>.json`, the id upper case as Foundation spells it.
    #[must_use]
    pub fn window_path(&self, id: Uuid) -> PathBuf {
        self.windows_directory().join(format!("{}.json", uuid_string(id)))
    }

    /// Where remote window `id` keeps its view state (upstream's `remote/<id>.view.json`): never under `windows/`,
    /// so orphan recovery cannot take it for a local window.
    #[must_use]
    pub fn remote_view_path(&self, id: Uuid) -> PathBuf {
        self.directory
            .join("remote")
            .join(format!("{}.view.json", uuid_string(id)))
    }

    fn unsaved_path(&self, id: Uuid) -> PathBuf {
        self.directory.join(format!("{}.{UNSAVED_EXTENSION}", uuid_string(id)))
    }

    fn retry_marks(&mut self) {
        for (id, snapshot) in std::mem::take(&mut self.unmarked) {
            self.update_mark(id, &snapshot);
        }
    }

    /// Writes window `id`'s file; its mark goes when that is on the disk, for the file then holds what the mark says.
    fn save_snapshot(&self, id: Uuid, snapshot: &Snapshot) -> std::io::Result<()> {
        super::json::save_json_and_delete(&self.window_path(id), snapshot, &[self.unsaved_path(id)])
    }

    /// Makes window `id`'s mark say whether its file lacks a pane of `snapshot`, now or after a save that waits: a
    /// crash or a failed save can leave each of them.
    fn update_mark(&mut self, id: Uuid, snapshot: &Snapshot) {
        let marked = writer::update_mark(&self.window_path(id), &self.unsaved_path(id), |saved| {
            lists_panes_of(saved, snapshot)
        });
        match marked {
            Ok(()) => {
                self.unmarked.remove(&id);
            }
            Err(error) => {
                tracing::warn!(%error, window = %id, "recording that the window's file lacks panes failed");
                self.unmarked.insert(id, snapshot.clone());
            }
        }
    }

    /// Whether window `id`'s file can lack a pane of its last tree: by its mark, or by a tree that has no mark yet, which
    /// the disk refused or [`Self::mark_late_failures`] did not see. A mark that cannot be looked up counts as one.
    fn is_marked_unsaved(&self, id: Uuid) -> bool {
        let refused = writer::failed(&self.window_path(id)).map(|bytes| refused_tree(&bytes));
        let mut without_mark = self.unmarked.get(&id).into_iter().chain(&refused);
        without_mark.any(|tree| self.lacks_panes_of(id, tree))
            || writer::try_exists(&self.unsaved_path(id)).unwrap_or(true)
    }

    /// Whether window `id`'s file, as the app reads it, lacks a pane of `snapshot`; true when nobody can know it.
    fn lacks_panes_of(&self, id: Uuid, snapshot: &Snapshot) -> bool {
        !writer::read(&self.window_path(id)).is_ok_and(|saved| lists_panes_of(&saved, snapshot))
    }

    fn window_store(&self, id: Uuid) -> PersistenceStore {
        PersistenceStore::new(self.window_path(id))
    }

    /// Marks origin companions `marks` of `origin` (its host, live endpoint and session) handled on the saved rows of
    /// closed window `id`'s file, which its store reads again when it opens. A row saved without an endpoint takes no
    /// mark, and a file that cannot be read is left alone.
    pub(crate) fn mark_window_rows_followed(&self, id: Uuid, marks: &[String], origin: &crate::model::SavedOrigin<'_>) {
        let Ok(mut snapshot) = self.read_window_checked(id) else {
            return;
        };
        let Some(rows) = snapshot.remote_sessions.as_mut() else {
            return;
        };
        if !crate::model::mark_saved_rows(rows, marks, origin) {
            return;
        }
        if let Err(error) = self.save_snapshot(id, &snapshot) {
            tracing::warn!(%error, window = %id, "could not record handled companions in a closed window");
        }
    }

    /// Window `id`'s snapshot as its file holds it, read without writing anything. A file that is behind its window
    /// carries that as its loss ([`Snapshot::lost_tree`]).
    ///
    /// # Errors
    ///
    /// The file could not be read or decoded.
    pub fn read_window_checked(&self, id: Uuid) -> Result<Snapshot, super::snapshot::LoadError> {
        let mut snapshot = self.window_store(id).load_checked()?;
        if snapshot.lost_tree.is_none() && self.is_marked_unsaved(id) {
            snapshot.lost_tree = Some("the last save of the window did not reach the disk".to_owned());
        }
        Ok(snapshot)
    }

    /// The windows on disk the index does not list, by their file or by the mark that it lacks panes, sorted by id: a
    /// stale index hides a surviving window's file, whose panes would otherwise read as unclaimed. A missing directory
    /// holds none, and a removed window's leftover file is none. Each spelling of an id in a file name counts, because a
    /// file that is not found here lets the prune end its live sessions.
    ///
    /// # Errors
    ///
    /// A directory or one of its entries could not be read, which is not the answer "none".
    pub fn stray_window_ids(&self, indexed: &HashSet<Uuid>) -> std::io::Result<Vec<Uuid>> {
        self.stray_windows(indexed, parse_uuid_string)
    }

    /// [`Self::stray_window_ids`] of the files whose stem `parse` takes.
    fn stray_windows(&self, indexed: &HashSet<Uuid>, parse: ParseStem) -> std::io::Result<Vec<Uuid>> {
        let mut strays = window_ids_in(&self.windows_directory(), "json", parse)?;
        strays.extend(window_ids_in(&self.directory, UNSAVED_EXTENSION, parse)?);
        strays.retain(|id| !indexed.contains(id) && !self.removed.contains(id));
        strays.sort_by_key(|id| uuid_string(*id));
        strays.dedup();
        Ok(strays)
    }

    /// Whether the last index write failed and no later one landed.
    #[must_use]
    pub fn index_unsaved(&self) -> bool {
        self.index_unsaved
    }

    /// Whether open window `id`'s last snapshot save failed and no later one landed (`tree.snapshotUnsaved`).
    #[must_use]
    pub fn snapshot_unsaved(&self, id: Uuid) -> bool {
        self.snapshot_unsaved.contains(&id)
    }

    // MARK: - Bootstrap

    /// Builds the library at launch: a valid index reopens its open set (never windowless: the frontmost, else the
    /// first window), else surviving window files are recovered, else a legacy file migrates, else one window is
    /// seeded with a session in `home`. The launch emits no events; what it wants written is written now. The stores
    /// take the default flagged layout; [`Self::bootstrap_with_flagged_layout`] takes the saved setting.
    pub fn bootstrap(&mut self, home: &str) -> WindowLibrary {
        self.bootstrap_with_flagged_layout(home, FlaggedViewLayout::default())
    }

    /// [`Self::bootstrap`] with the saved flagged layout, which the restored stores need before they pick their
    /// selections.
    pub fn bootstrap_with_flagged_layout(&mut self, home: &str, flagged_layout: FlaggedViewLayout) -> WindowLibrary {
        let mut library = WindowLibrary::new(home);
        library.set_flagged_layout(flagged_layout);
        library.set_recent_closed_state(self.recent_closed_store().load_state());
        if let Some(index) = WindowsIndex::load(&self.index_path()) {
            for entry in &index.windows {
                library.insert_window(WindowInfo {
                    id: entry.id,
                    name: entry.name.clone(),
                });
                if let Some(source) = &entry.source {
                    library.set_remote_source(
                        entry.id,
                        RemoteSource {
                            host: source.host.clone(),
                            catalog_id: source.catalog_id,
                            origin_window: source.origin_window,
                        },
                    );
                }
            }
            library.frontmost_window_id = index.frontmost;
            self.reopen(&mut library, &index);
        } else if !self.recover_orphaned_windows(&mut library) && !self.migrate_legacy(&mut library) {
            library.new_window(None);
        }
        self.list_lost_windows(&mut library);
        self.write_launch_saves(&mut library);
        library
    }

    /// Lists each unindexed window as a closed one: only a listed window can be opened or deleted, and its panes keep
    /// their live sessions until then. As in the recovery, a file under another spelling of its id is none.
    fn list_lost_windows(&self, library: &mut WindowLibrary) {
        let indexed = library.windows().iter().map(|info| info.id).collect();
        let strays = self.stray_windows(&indexed, parse_own_stem).unwrap_or_else(|error| {
            tracing::warn!(%error, "listing the windows that the index lacks failed");
            Vec::new()
        });
        for id in strays {
            let name = library.default_window_name();
            library.insert_window(WindowInfo { id, name });
        }
    }

    /// Writes what the launch asked for, then the index. A failed write marks its window as upstream's
    /// `saveChecked` does, except a write upstream never makes ([`Self::launch_unchecked`]).
    fn write_launch_saves(&mut self, library: &mut WindowLibrary) {
        let unchecked = std::mem::take(&mut self.launch_unchecked);
        let effects = library.drain_effects();
        for (id, _) in effects.window_saves {
            if unchecked.contains(&id) {
                self.write_window(library, id);
            } else {
                self.save_window(library, id);
            }
        }
        self.save_index(library);
    }

    fn reopen(&mut self, library: &mut WindowLibrary, index: &WindowsIndex) {
        for entry in index.windows.iter().filter(|entry| entry.is_open) {
            self.load_store(library, entry.id, true);
        }
        if !library.open_ids().is_empty() {
            return;
        }
        let frontmost = index
            .frontmost
            .filter(|id| library.windows().iter().any(|info| info.id == *id));
        if let Some(fallback) = frontmost.or_else(|| library.windows().first().map(|info| info.id)) {
            self.load_store(library, fallback, true);
        }
    }

    /// Recovers every (upper-case) UUID-named `windows/*.json` into an open window named "window N", in file name order, the
    /// first frontmost. A recovered file may be stale, so its one-shot captures are disarmed; the sticky override
    /// stays armed. False when nothing is recoverable.
    fn recover_orphaned_windows(&mut self, library: &mut WindowLibrary) -> bool {
        let ids = window_file_ids(&self.windows_directory()).unwrap_or_default();
        if ids.is_empty() {
            return false;
        }
        for (offset, id) in ids.iter().enumerate() {
            library.insert_window(WindowInfo {
                id: *id,
                name: format!("window {}", offset + 1),
            });
        }
        for id in &ids {
            if !self.load_store(library, *id, true) {
                continue;
            }
            if let Some(store) = library.store_mut(*id) {
                disarm_captures(store);
            }
        }
        library.frontmost_window_id = ids.first().copied();
        true
    }

    /// Wraps a non-empty legacy `workspaces.json` into "window 1", open and frontmost; the legacy file stays.
    fn migrate_legacy(&mut self, library: &mut WindowLibrary) -> bool {
        let snapshot = PersistenceStore::new(self.directory.join(LEGACY_FILE_NAME)).load();
        if snapshot.workspaces.is_empty() {
            return false;
        }
        let id = Uuid::new_v4();
        let mut store = library.blank_store();
        store.restore(&snapshot, true);
        store.ensure_root();
        store.request_save(SaveRequest::Now);
        library.insert_window(WindowInfo {
            id,
            name: library.default_window_name(),
        });
        library.open_window(id, store);
        library.frontmost_window_id = Some(id);
        true
    }

    // MARK: - Loading

    /// Opens a closed window at runtime (upstream's `loadStore` from a window select or reveal): nothing executable
    /// armed (its saved leads are, as at launch), a stale capture scrubbed from the file, and every session announced.
    /// False for an id with no window; true for one already open. Commit afterwards.
    pub fn load_window(&mut self, library: &mut WindowLibrary, id: Uuid) -> bool {
        self.load_store(library, id, false)
    }

    fn load_store(&mut self, library: &mut WindowLibrary, id: Uuid, launch_restore: bool) -> bool {
        if !library.windows().iter().any(|info| info.id == id) {
            return false;
        }
        if library.is_open(id) {
            return true;
        }
        if library.is_remote_window(id) {
            // a remote window's rows come with its catalog, never from a file
            let store = library.blank_store();
            library.open_window(id, store);
            return true;
        }
        let (snapshot, writable) = self.loaded_window(id);
        let mut store = library.blank_store();
        store.restore(&snapshot, launch_restore);
        let minted = store.ensure_root();
        let carried_captures = snapshot
            .workspaces
            .iter()
            .flat_map(|workspace| &workspace.sessions)
            .any(|session| session.foreground_command.is_some() || session.split_foreground_command.is_some());
        if launch_restore {
            // the armed copies live in the transient slots; strip the file so nothing can replay them twice, and
            // disarm when the strip cannot land; upstream writes nothing then, so a failure of the write the disarm
            // asks for marks nothing, unless the restore asked for one of its own
            if carried_captures && !self.strip_captures(id, &snapshot) {
                let asked_before = store.outbox().save != SaveRequest::None;
                if disarm_captures(&mut store) && !asked_before {
                    self.launch_unchecked.insert(id);
                }
            }
        } else {
            if carried_captures {
                store.request_save(SaveRequest::Now);
            }
            store.announce_sessions();
        }
        // a minted root is written at once, so the next load finds the same id; an unreadable file is left as it is
        if minted && writable {
            store.request_save(SaveRequest::Now);
        }
        library.open_window(id, store);
        true
    }

    /// Window `id`'s tree, and whether its file may be rewritten: it decoded or does not exist yet. An unreadable file
    /// loads as an empty tree that records the loss ([`Snapshot::lost_tree`]), so the save over the file keeps it.
    fn loaded_window(&self, id: Uuid) -> (Snapshot, bool) {
        match self.read_window_checked(id) {
            Ok(snapshot) => (snapshot, true),
            Err(error) => (unreadable_tree(&error), !self.window_path(id).exists()),
        }
    }

    /// Rewrites a window's file without the one-shot captures, keeping everything else. Whether it landed.
    fn strip_captures(&self, id: Uuid, snapshot: &Snapshot) -> bool {
        let mut stripped = snapshot.clone();
        for session in stripped
            .workspaces
            .iter_mut()
            .flat_map(|workspace| workspace.sessions.iter_mut())
        {
            session.drop_captured_commands();
        }
        match self.save_snapshot(id, &stripped) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, window = %id, "stripping the captured commands failed");
                false
            }
        }
    }

    // MARK: - Saving

    /// Drains the library's effects: writes the immediate saves, a changed index and the Open Recent changes (reloading
    /// the library's list from `recent-closed.json` after them), and returns the events and the debounced saves to arm.
    pub fn commit(&mut self, library: &mut WindowLibrary) -> Commit {
        let effects = library.drain_effects();
        for window in &effects.cancelled_saves {
            self.pending.remove(window);
        }
        if !effects.recent_closed.is_empty() {
            // reload as upstream's `refreshRecentClosedItems` after each `RecentClosedStore` call does, so a write that
            // failed shows as what the file still holds rather than as the change the model made
            self.apply_recent_closed(&effects.recent_closed);
            library.set_recent_closed_state(self.recent_closed_store().load_state());
        }
        self.remove_watermarks(&effects.removed_watermarks);
        let mut debounced = Vec::new();
        for (id, request) in effects.window_saves {
            match request {
                SaveRequest::Now => {
                    self.save_window(library, id);
                }
                SaveRequest::Debounced => debounced.push(self.debounce(id)),
                SaveRequest::None => {}
            }
        }
        if effects.index_save {
            self.save_index(library);
        }
        Commit {
            events: effects.events,
            debounced,
            pending_closes: effects.pending_closes,
            finalized_panes: effects.finalized_panes,
        }
    }

    /// The Open Recent file of the state directory.
    #[must_use]
    pub fn recent_closed_store(&self) -> RecentClosedStore {
        RecentClosedStore::new(&self.directory)
    }

    /// Writes the Open Recent changes `library` recorded since the last drain to `recent-closed.json`, then reloads the
    /// library's list from the file, so a write that failed shows as the entry it left behind (upstream's
    /// `refreshRecentClosedItems` after each `RecentClosedStore` call, whose `save` logs a failure and returns). The
    /// other effects wait for the next [`LibraryPersistence::commit`].
    pub fn sync_recent_closed(&self, library: &mut WindowLibrary) {
        let changes = library.take_recent_closed_changes();
        self.apply_recent_closed(&changes);
        library.set_recent_closed_state(self.recent_closed_store().load_state());
    }

    /// Applies the model's Open Recent changes to `recent-closed.json`, in order; a failed write is logged and the
    /// next change starts from what the file holds.
    fn apply_recent_closed(&self, changes: &[RecentClosedChange]) {
        if changes.is_empty() {
            return;
        }
        let store = self.recent_closed_store();
        for change in changes {
            let written = match change {
                RecentClosedChange::Record(item) => store.record(item.as_ref().clone()),
                RecentClosedChange::RecordRemote(item) => store.record_remote(item.as_ref().clone()),
                RecentClosedChange::OriginRecentId {
                    recent_id,
                    host,
                    session,
                } => store.set_origin_recent_id(recent_id, host, session),
                RecentClosedChange::Remove(id) => store.remove(*id),
                RecentClosedChange::RemoveClose(id) => store.remove_close(*id),
                RecentClosedChange::Clear => store.clear(),
                RecentClosedChange::ClearWindow(window) => store.clear_window(*window),
            };
            if let Err(error) = written {
                tracing::warn!(%error, "saving the recent closed list failed");
            }
        }
    }

    /// Deletes the rendered text watermarks the model let go of, under `<state dir>/watermarks`.
    fn remove_watermarks(&self, removals: &[WatermarkRemoval]) {
        for removal in removals {
            match removal {
                WatermarkRemoval::Session(session) => watermark::remove_all_rendered_text(&self.directory, *session),
                WatermarkRemoval::Pane { session, key } => {
                    watermark::remove_rendered_text(&self.directory, *session, Some(key.as_str()));
                }
            }
        }
    }

    fn debounce(&mut self, window: Uuid) -> DebouncedSave {
        self.next_token += 1;
        self.pending.insert(window, self.next_token);
        DebouncedSave {
            window,
            token: self.next_token,
        }
    }

    /// Lands a debounced save whose quiet window elapsed, unless a later save superseded it or its window closed.
    /// Whether it wrote.
    pub fn fire_debounced(&mut self, library: &mut WindowLibrary, save: DebouncedSave) -> bool {
        if self.pending.get(&save.window) != Some(&save.token) {
            return false;
        }
        self.save_window(library, save.window)
    }

    /// Writes an open window's snapshot now, cancelling its debounced write (upstream's `saveChecked`). Whether it
    /// landed; false for a closed window. A failed write marks the window [`Self::snapshot_unsaved`] and one that lands
    /// clears it.
    pub fn save_window(&mut self, library: &mut WindowLibrary, id: Uuid) -> bool {
        let Some(landed) = self.write_window(library, id) else {
            return false;
        };
        if landed {
            self.snapshot_unsaved.remove(&id);
        } else {
            self.snapshot_unsaved.insert(id);
        }
        landed
    }

    /// Writes an open window's snapshot now, cancelling its debounced write, and leaves [`Self::snapshot_unsaved`] alone.
    /// Whether it landed; `None` for a closed window.
    fn write_window(&mut self, library: &mut WindowLibrary, id: Uuid) -> Option<bool> {
        self.pending.remove(&id);
        let store = library.store(id)?;
        if library.is_remote_window(id) {
            // its sessions are its server's: only how it shows them is saved, and nothing before its first catalog
            if !store.catalog_mirrored {
                return Some(true);
            }
            if let Err(error) =
                RemoteWindowViewState::capture_with_leads(store, library.saved_leads()).save(&self.remote_view_path(id))
            {
                tracing::warn!(%error, window = %id, "saving a remote window's view state failed");
                return Some(false);
            }
        } else {
            let snapshot = store.snapshot_with_leads(library.saved_leads());
            if writer::defers() {
                // before the save: the daemon of a new pane starts while it waits
                self.update_mark(id, &snapshot);
            }
            if let Err(error) = self.save_snapshot(id, &snapshot) {
                tracing::warn!(%error, window = %id, "saving the window failed");
                self.update_mark(id, &snapshot);
                return Some(false);
            }
            // the save can still wait, so a mark that the disk refused stays due
            self.unmarked.entry(id).and_modify(|tree| *tree = snapshot);
            if let Some(store) = library.store_mut(id) {
                store.sessions_mut().for_each(Session::drop_unsaved_foreground_samples);
            }
        }
        // the disk takes writes again, so what it refused before gets its retry
        self.retry_marks();
        if self.index_unsaved {
            self.save_index(library);
        }
        Some(true)
    }

    /// Marks the windows and the index of `failures`, whose saves failed after [`writer`] had taken them.
    pub(crate) fn mark_late_failures(&mut self, library: &WindowLibrary, failures: &writer::Failures) {
        self.index_unsaved |= failures.contains_key(&self.index_path());
        for id in library.windows().iter().map(|info| info.id) {
            let view_failed = failures.contains_key(&self.remote_view_path(id));
            let tree_failure = failures.get(&self.window_path(id));
            if !view_failed && tree_failure.is_none() {
                continue;
            }
            let store = library.store(id);
            if store.is_some() {
                self.snapshot_unsaved.insert(id);
            }
            match (store, tree_failure) {
                (Some(store), Some(_)) => {
                    self.update_mark(id, &store.snapshot_with_leads(library.saved_leads()));
                }
                (None, Some(failure)) => {
                    let refused = refused_tree(&failure.bytes);
                    // never deletes a mark: a newer save that failed at once can have made it
                    if self.lacks_panes_of(id, &refused) {
                        self.unmarked.entry(id).or_insert(refused);
                        self.retry_marks();
                    }
                }
                _ => {}
            }
        }
    }

    /// Follows the last save of window `id` to the disk.
    pub(crate) fn follow_window(&self, id: Uuid) -> [writer::Landing; 2] {
        [self.window_path(id), self.remote_view_path(id)].map(|path| writer::follow(&path))
    }

    /// Writes `windows.json`: the window list with open flags, and the frontmost window. The files of the removed windows
    /// go once it is on the disk. Whether it landed.
    pub fn save_index(&mut self, library: &WindowLibrary) -> bool {
        let entries = library
            .windows()
            .iter()
            .map(|info| WindowEntry {
                id: info.id,
                name: info.name.clone(),
                is_open: library.is_open(info.id),
                source: library.remote_source(info.id).map(|source| WindowSourceEntry {
                    host: source.host.clone(),
                    catalog_id: source.catalog_id,
                    origin_window: source.origin_window,
                }),
            })
            .collect();
        let index = WindowsIndex::new(library.frontmost_window_id, entries);
        let obsolete: Vec<PathBuf> = self
            .removed
            .iter()
            .flat_map(|id| {
                [
                    self.window_path(*id),
                    self.remote_view_path(*id),
                    self.unsaved_path(*id),
                ]
            })
            .collect();
        match super::json::save_json_and_delete(&self.index_path(), &index, &obsolete) {
            Ok(()) => {
                self.index_unsaved = false;
                self.retry_marks();
                true
            }
            Err(error) => {
                tracing::warn!(%error, "saving the window index failed");
                self.index_unsaved = true;
                false
            }
        }
    }

    /// Writes every open window's snapshot, then the index, attempting all; whether every write landed (the quit
    /// flush and `restore.capture`).
    pub fn save_all_checked(&mut self, library: &mut WindowLibrary) -> bool {
        #[cfg(test)]
        if self.scripted_full_writes.pop_front() == Some(false) {
            return false;
        }
        let mut landed = true;
        for id in library.open_ids() {
            landed &= self.save_window(library, id);
        }
        self.save_index(library) && landed
    }

    // MARK: - Window lifecycle

    /// Closes a window: writes its snapshot, then drops its store (upstream's window `willClose` save before
    /// `closeWindow`) and its unsaved mark with it. A no-op while terminating, so the open set survives for the next
    /// launch. Commit afterwards.
    pub fn close_window(&mut self, library: &mut WindowLibrary, id: Uuid) {
        if library.is_terminating || !library.is_open(id) {
            return;
        }
        self.save_window(library, id);
        library.close_window(id);
        if !library.is_open(id) {
            self.snapshot_unsaved.remove(&id);
        }
    }

    /// Removes a window for good: its pending write is dropped, and the next save of the index deletes its files. Keeps
    /// the last window. Commit afterwards.
    pub fn remove_window(&mut self, library: &mut WindowLibrary, id: Uuid) {
        if !library.can_remove_window() || !library.windows().iter().any(|info| info.id == id) {
            return;
        }
        self.pending.remove(&id);
        self.snapshot_unsaved.remove(&id);
        // a closed window's sessions are destroyed for good too, so their rendered text goes now, read from its file;
        // an open window's leave through the library's effects
        if !library.is_open(id) {
            for workspace in self.window_store(id).load().workspaces {
                for session in workspace.sessions {
                    watermark::remove_all_rendered_text(&self.directory, session.id);
                    library.note_ended_sessions([session.id]);
                    // and its live-session daemons
                    library.note_finalized_panes(
                        session
                            .pane_identity
                            .into_iter()
                            .chain(session.split_pane_identity)
                            .chain(session.scratch_pane_identity),
                    );
                }
            }
        }
        library.remove_window(id);
        self.removed.insert(id);
        self.unmarked.remove(&id);
    }

    /// Clears every session's font size in every window: open ones live, closed ones by rewriting their file when
    /// it holds any. Commit afterwards.
    pub fn reset_session_font_sizes_all_windows(&mut self, library: &mut WindowLibrary) {
        library.reset_session_font_sizes_all_windows();
        for info in library.windows() {
            if library.is_open(info.id) {
                continue;
            }
            let Ok(mut snapshot) = self.read_window_checked(info.id) else {
                continue;
            };
            let mut changed = false;
            for session in snapshot
                .workspaces
                .iter_mut()
                .flat_map(|workspace| workspace.sessions.iter_mut())
            {
                changed |= session.font_size.take().is_some();
            }
            if changed && let Err(error) = self.save_snapshot(info.id, &snapshot) {
                tracing::warn!(%error, window = %info.id, "clearing a closed window's font sizes failed");
            }
        }
    }
}

/// Drops every armed one-shot capture of a store and asks for a write when there was one, which it returns; the sticky
/// overrides stay.
fn disarm_captures(store: &mut AppStore) -> bool {
    let mut stripped = false;
    for session in store.sessions_mut() {
        if session.restore.pending_foreground.is_some() || session.split_restore.pending_foreground.is_some() {
            session.restore.disarm_foreground();
            session.split_restore.disarm_foreground();
            stripped = true;
        }
    }
    if stripped {
        store.request_save(SaveRequest::Now);
    }
    stripped
}

/// The empty tree that records why the real one cannot be read.
fn unreadable_tree(error: &super::snapshot::LoadError) -> Snapshot {
    Snapshot {
        lost_tree: Some(error.to_string()),
        ..Snapshot::default()
    }
}

/// The tree in `bytes`, which the disk did not take.
fn refused_tree(bytes: &[u8]) -> Snapshot {
    Snapshot::decode(bytes).unwrap_or_else(|error| unreadable_tree(&error))
}

/// Whether the file content `saved` lists every pane of `snapshot`.
fn lists_panes_of(saved: &[u8], snapshot: &Snapshot) -> bool {
    let Ok(saved) = Snapshot::decode(saved) else {
        return false;
    };
    let listed: HashSet<Uuid> = saved.claimed_panes().flatten().collect();
    // a file with its own loss is never read as complete
    saved.lost_tree.is_some()
        || snapshot.lost_tree.is_none()
            && snapshot
                .claimed_panes()
                .all(|pane| pane.is_some_and(|pane| listed.contains(&pane)))
}

/// Reads the window id in the stem of a file name.
type ParseStem = fn(&str) -> Option<Uuid>;

/// The id in `stem` when it is spelled as [`LibraryPersistence::window_path`] spells it. The name decides, not a look at
/// that path: a file system that ignores case finds each spelling there.
fn parse_own_stem(stem: &str) -> Option<Uuid> {
    parse_uuid_string(stem).filter(|id| uuid_string(*id) == stem)
}

/// The ids of the windows with a `<ID>.<extension>` file in `directory`, none when it does not exist.
fn window_ids_in(directory: &Path, extension: &str, parse: ParseStem) -> std::io::Result<Vec<Uuid>> {
    match fs::read_dir(directory) {
        Ok(entries) => listed_window_ids(entries.map(|entry| entry.map(|entry| entry.path())), extension, parse),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// The ids of the window files among `paths`; the first path the listing failed on fails the whole, as it may be one.
fn listed_window_ids(
    paths: impl Iterator<Item = std::io::Result<PathBuf>>,
    extension: &str,
    parse: ParseStem,
) -> std::io::Result<Vec<Uuid>> {
    let paths: Vec<PathBuf> = paths.collect::<Result<_, _>>()?;
    Ok(paths
        .iter()
        .filter(|path| path.extension().is_some_and(|found| found == extension))
        .filter_map(|path| parse(path.file_stem()?.to_str()?))
        .collect())
}

/// The ids of the UUID-named `.json` files in the windows directory, in file name order; `None` when the directory
/// cannot be read.
///
/// Only a stem spelled as [`LibraryPersistence::window_path`] spells it (upper case) counts. Upstream accepts either
/// case, but it runs on a case-insensitive file system where both name one file; on a case-sensitive one the window
/// would load from the upper-case path, find nothing and open empty, stranding the tree in the other spelling. Such a
/// file is left on disk untouched instead.
fn window_file_ids(directory: &Path) -> Option<Vec<Uuid>> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    Some(
        names
            .iter()
            .filter_map(|name| name.strip_suffix(".json"))
            .filter_map(parse_own_stem)
            .collect(),
    )
}

/// Arms each debounced save on the main loop: after [`SAVE_DEBOUNCE`] the task hands it to `fire`, which reaches the
/// state's [`LibraryPersistence::fire_debounced`]. A closed loop drops it: the quit path writes everything anyway.
pub fn arm_debounced_saves<S: 'static>(
    main_loop: &dyn MainLoop<S>,
    saves: &[DebouncedSave],
    fire: fn(&mut S, DebouncedSave),
) {
    for save in saves.iter().copied() {
        let _ = main_loop.post_after(SAVE_DEBOUNCE, Box::new(move |state: &mut S| fire(state, save)));
    }
}

#[cfg(test)]
mod tests {
    use super::super::snapshot::{SessionSnapshot, WorkspaceSnapshot};
    use super::*;

    #[test]
    fn an_entry_the_listing_failed_on_fails_the_whole_listing() {
        let id = Uuid::new_v4();
        let file = || Ok(PathBuf::from(format!("windows/{}.json", uuid_string(id))));
        let other = || Ok(PathBuf::from("windows/notes.txt"));
        let listed =
            |paths: [std::io::Result<PathBuf>; 2]| listed_window_ids(paths.into_iter(), "json", parse_uuid_string);
        assert_eq!(listed([file(), other()]).unwrap(), [id]);
        assert!(listed([file(), Err(std::io::Error::other("bad entry"))]).is_err());
    }

    /// A file system that ignores case also finds the other spellings at the path of the window.
    #[test]
    fn only_the_exact_name_of_a_window_file_gives_a_window_to_list() {
        let (own, other) = (Uuid::from_u128(0xa), Uuid::from_u128(0xb));
        let names = [uuid_string(own), uuid_string(other).to_lowercase()];
        let paths = || {
            names
                .iter()
                .map(|name| Ok(PathBuf::from(format!("windows/{name}.json"))))
        };
        assert_eq!(listed_window_ids(paths(), "json", parse_own_stem).unwrap(), [own]);
        assert_eq!(
            listed_window_ids(paths(), "json", parse_uuid_string).unwrap(),
            [own, other]
        );
    }

    #[test]
    fn a_stray_window_is_found_by_each_spelling_of_its_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let persistence = LibraryPersistence::new(dir.path());
        let id = Uuid::from_u128(0xa);
        fs::create_dir(persistence.windows_directory()).unwrap();
        let name = format!("{}.json", uuid_string(id).to_lowercase());
        fs::write(persistence.windows_directory().join(name), "{}").unwrap();
        assert_eq!(persistence.stray_window_ids(&HashSet::new()).unwrap(), [id]);
    }

    /// Recovery rewrites a window whose captures it disarmed after the strip landed (upstream's `store.save()` in
    /// `recoverOrphanedWindows`), so that write failing marks the window. The strip and the rewrite hit one file, so
    /// the failure goes in between them.
    #[test]
    fn a_failed_recovery_rewrite_marks_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let (window, session) = (Uuid::new_v4(), Uuid::new_v4());
        let snapshot = Snapshot {
            workspaces: vec![WorkspaceSnapshot {
                root: None,
                id: Uuid::new_v4(),
                name: "work".to_owned(),
                sessions: vec![SessionSnapshot {
                    foreground_command: Some(vec!["ssh".to_owned(), "prod".to_owned()]),
                    ..SessionSnapshot::new(session, "/a")
                }],
                collapsed: None,
                tint: None,
            }],
            ..Snapshot::default()
        };
        let file = persistence.window_path(window);
        PersistenceStore::new(&file).save(&snapshot).unwrap();

        let mut library = WindowLibrary::new("/home/user");
        assert!(persistence.recover_orphaned_windows(&mut library));
        let on_disk = PersistenceStore::new(&file).load();
        assert_eq!(
            on_disk.workspaces[0].sessions[0].foreground_command, None,
            "the strip landed"
        );
        fs::remove_file(&file).unwrap();
        fs::create_dir_all(file.join("occupied")).unwrap();
        persistence.write_launch_saves(&mut library);
        assert!(persistence.snapshot_unsaved(window));
    }

    /// Upstream's `WindowLibraryFollowCompanionsTests` for a closed window: its saved rows of the origin session take
    /// the mark in its file, each keeping its own baseline; another machine's row, another live instance's on the same
    /// host and an older row with no endpoint are left alone.
    #[test]
    fn a_closed_windows_saved_rows_of_the_origin_session_take_the_handled_mark() {
        let dir = tempfile::tempdir().unwrap();
        let persistence = LibraryPersistence::new(dir.path());
        let window = Uuid::new_v4();
        let endpoint = |socket: &str| -> ngterm_proto::ControlLiveEndpoint {
            serde_json::from_value(
                serde_json::json!({"executable": "/opt/ngterm/bin/ngterm-session", "socketDirectory": socket}),
            )
            .unwrap()
        };
        let live = endpoint("/tmp/ngterm-live-a");
        let row = |host: &str, at: Option<ngterm_proto::ControlLiveEndpoint>, followed: Option<Vec<String>>| {
            super::super::snapshot::RemoteSessionSnapshot {
                leads: None,
                host: host.to_owned(),
                session_id: "0a0b0c0d-0000-0000-0000-00000000000a".to_owned(),
                name: "build".to_owned(),
                local_name: None,
                workspace_id: Uuid::new_v4(),
                after_session_id: None,
                order: 0,
                parent_session_id: None,
                waiting_since: None,
                peer: None,
                followed_companions: followed,
                companions_baselined: Some(true),
                endpoint: at,
                ..crate::persist::RemoteSessionSnapshot::default()
            }
        };
        let snapshot = Snapshot {
            remote_sessions: Some(vec![
                row(
                    "studio",
                    Some(live.clone()),
                    Some(vec!["0A0B0C0D-0000-0000-0000-0000000000B1".to_owned()]),
                ),
                row("other", Some(live.clone()), None),
                row("studio", Some(endpoint("/tmp/ngterm-live-b")), None),
                row("studio", None, None),
            ]),
            ..Snapshot::default()
        };
        PersistenceStore::new(persistence.window_path(window))
            .save(&snapshot)
            .unwrap();

        let child = "0a0b0c0d-0000-0000-0000-0000000000c1".to_owned();
        let origin = crate::model::SavedOrigin {
            host: "studio",
            endpoint: &live,
            session: "0A0B0C0D-0000-0000-0000-00000000000A",
        };
        persistence.mark_window_rows_followed(window, &[child], &origin);

        let rows = PersistenceStore::new(persistence.window_path(window))
            .load()
            .remote_sessions
            .unwrap();
        assert_eq!(
            rows[0].followed_companions.as_deref(),
            Some(
                &[
                    "0A0B0C0D-0000-0000-0000-0000000000B1".to_owned(),
                    "0A0B0C0D-0000-0000-0000-0000000000C1".to_owned()
                ][..]
            )
        );
        assert_eq!(rows[1].followed_companions, None, "another machine's row");
        assert_eq!(rows[2].followed_companions, None, "another live instance's row");
        assert_eq!(rows[3].followed_companions, None, "an older row with no endpoint");
    }

    #[test]
    fn a_remote_windows_save_retries_a_failed_index_write() {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = WindowLibrary::new("/home/user");
        let (window, _) = library.new_remote_window("box");
        library.store_mut(window).unwrap().catalog_mirrored = true;
        let index = persistence.index_path();
        fs::create_dir_all(index.join("occupied")).unwrap();
        assert!(!persistence.save_index(&library));
        fs::remove_dir_all(&index).unwrap();
        assert!(persistence.save_window(&mut library, window));
        assert!(!persistence.index_unsaved());
        assert!(index.is_file());
    }

    #[test]
    fn a_desktop_windows_origin_window_survives_a_relaunch() {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = WindowLibrary::new("/home/user");
        let origin = Uuid::new_v4();
        let (window, _) = library.new_origin_window("mac", Some(origin), Some("build"));
        let (server, _) = library.new_remote_window("box");
        for id in [window, server] {
            library.store_mut(id).unwrap().catalog_mirrored = true;
        }
        assert!(persistence.save_all_checked(&mut library));

        let reloaded = LibraryPersistence::new(dir.path()).bootstrap("/home/user");
        let source = reloaded.remote_source(window).unwrap();
        assert_eq!((source.host.as_str(), source.origin_window), ("mac", Some(origin)));
        assert_eq!(reloaded.remote_source(server).unwrap().origin_window, None);
    }
}
