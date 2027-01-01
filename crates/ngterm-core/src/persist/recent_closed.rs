//! Open Recent on disk (upstream's `RecentClosed.swift`): `recent-closed.json` in the state directory, the closed
//! sessions and workspaces newest first, at most [`RECENT_CLOSED_LIMIT`] of them, and in `remoteItems` the closed rows
//! that were attached from another machine, at most as many again.
//!
//! The item types decode as upstream's synthesized `Codable` does: optionals may be absent or `null`, unknown keys
//! are ignored, anything else malformed fails the document. [`RecentClosedStore::load`] reads a failed decode, a
//! version other than [`RECENT_CLOSED_VERSION`] or a missing file as an empty list. `closedAt` is Foundation's
//! default `Date` encoding: seconds since 2001-01-01 00:00 UTC as a JSON number.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use ngterm_proto::RemotePeer;

use crate::live::inventory::PaneRole;

use super::snapshot::{SessionSnapshot, WorkspaceSnapshot};
use super::{json, upper};

/// The list's file name in the state directory.
pub const RECENT_CLOSED_FILE_NAME: &str = "recent-closed.json";
/// How many entries the list keeps (upstream's default `limit`).
pub const RECENT_CLOSED_LIMIT: usize = 20;
/// The file shape's version; any other reads as an empty list.
pub const RECENT_CLOSED_VERSION: i64 = 1;

/// What a closed entry brings back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecentClosedKind {
    Session,
    Workspace,
}

/// One Open Recent entry (upstream's `RecentClosedItem`). A session entry carries `session`, a workspace entry
/// `workspace`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentClosedItem {
    #[serde(serialize_with = "upper::uuid")]
    pub id: Uuid,
    pub kind: RecentClosedKind,
    /// The menu title: the session's display name, or the workspace's name.
    pub title: String,
    /// The session's workspace name, or "N session(s)" for a workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(with = "reference_date")]
    pub closed_at: SystemTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<RecentClosedSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<RecentClosedWorkspace>,
    /// The window the close happened in; an entry saved before windows were recorded has none and is in no window's
    /// list.
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "upper::option")]
    pub window: Option<Uuid>,
}

/// A closed session and where it sat (upstream's `RecentClosedSession`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentClosedSession {
    #[serde(rename = "workspaceID", serialize_with = "upper::uuid")]
    pub workspace_id: Uuid,
    pub workspace_name: String,
    pub workspace_index: usize,
    pub session_index: usize,
    pub snapshot: SessionSnapshot,
    /// The parent's companions, reopened under it; absent for a session without any, and in an entry older than the
    /// field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companions: Option<Vec<SessionSnapshot>>,
    /// Marks a session that sat among the top-level sessions when it closed: standing alone, it reopens among the
    /// restoring window's own, while a companion still follows its parent. Absent for a named workspace's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<bool>,
}

/// A closed workspace (upstream's `RecentClosedWorkspace`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentClosedWorkspace {
    pub snapshot: WorkspaceSnapshot,
    /// The selection a reopen restores, only when the snapshot holds it.
    #[serde(
        default,
        rename = "selectedSessionID",
        serialize_with = "upper::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub selected_session_id: Option<Uuid>,
    /// Whether the workspace was in the sidebar focus set when it closed; absent in entries older than the field,
    /// which read as not a member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_member: Option<bool>,
}

/// Where a row attached from another machine sat when it closed (upstream's `RemoteRecentClosedItem.Placement`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRecentPlacement {
    #[serde(rename = "workspaceID", serialize_with = "upper::uuid")]
    pub workspace_id: Uuid,
    pub workspace_name: String,
    pub workspace_index: usize,
    pub session_index: usize,
    #[serde(
        default,
        rename = "parentID",
        serialize_with = "upper::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_id: Option<Uuid>,
    /// Marks a row that sat among the top-level sessions when it closed: standing alone, it reattaches among the
    /// destination window's own, while a companion still follows its parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<bool>,
}

/// A closed row that was attached from another machine (upstream's `RemoteRecentClosedItem`): the session stays the
/// origin's, so the entry names it there instead of carrying a snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRecentClosedItem {
    #[serde(serialize_with = "upper::uuid")]
    pub id: Uuid,
    #[serde(with = "reference_date")]
    pub closed_at: SystemTime,
    pub host: String,
    #[serde(rename = "originSessionID")]
    pub origin_session_id: String,
    /// The origin's own Recent Closed entry, set when the close ended the session there; `None` for a detach and for
    /// a close that ended several sessions, which the origin's list names by session id.
    #[serde(default, rename = "originRecentID", skip_serializing_if = "Option::is_none")]
    pub origin_recent_id: Option<String>,
    pub name: String,
    pub placement: RemoteRecentPlacement,
    /// The workspace close that wrote the entry, so undoing that close removes it too.
    #[serde(
        default,
        rename = "closeID",
        serialize_with = "upper::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub close_id: Option<Uuid>,
    /// The app the row was attached from, when it was not ngterm (the agterm peer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<RemotePeer>,
}

/// The file: its version, the entries and the attached rows' entries, each newest first (upstream's
/// `RecentClosedState`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentClosedState {
    pub version: i64,
    pub items: Vec<RecentClosedItem>,
    /// Absent while there are none, so a build that predates the field still reads the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_items: Option<Vec<RemoteRecentClosedItem>>,
}

impl RecentClosedState {
    /// The current version with `items` and no attached rows' entries.
    #[must_use]
    pub fn new(items: Vec<RecentClosedItem>) -> Self {
        Self::with_remote(items, Vec::new())
    }

    /// The current version with `items` and `remote`.
    #[must_use]
    pub fn with_remote(items: Vec<RecentClosedItem>, remote: Vec<RemoteRecentClosedItem>) -> Self {
        Self {
            version: RECENT_CLOSED_VERSION,
            items,
            remote_items: (!remote.is_empty()).then_some(remote),
        }
    }
}

/// Records `item` at the front of a newest-first list of attached rows' entries, keeping one entry per origin session
/// (a later close of the same session replaces the earlier one) and at most `limit` (upstream's `recordRemote`).
pub fn record_remote_recent_closed(
    items: &mut Vec<RemoteRecentClosedItem>,
    item: RemoteRecentClosedItem,
    limit: usize,
) {
    items.retain(|existing| {
        existing.id != item.id && !(existing.host == item.host && existing.origin_session_id == item.origin_session_id)
    });
    items.insert(0, item);
    items.truncate(limit.max(1));
}

/// Notes that the origin's entry `recent_id` holds `host`'s session `session`, closed here (upstream's
/// `setOriginRecentID`).
pub fn set_origin_recent_id(items: &mut [RemoteRecentClosedItem], recent_id: &str, host: &str, session: &str) {
    for item in items
        .iter_mut()
        .filter(|item| item.host == host && item.origin_session_id == session)
    {
        item.origin_recent_id = Some(recent_id.to_owned());
    }
}

impl RecentClosedItem {
    /// Whether `self` names what `other` names: the same entry, or a snapshot of the same session or workspace.
    /// Recording `other` drops every entry it supersedes.
    #[must_use]
    pub fn is_superseded_by(&self, other: &Self) -> bool {
        if self.id == other.id {
            return true;
        }
        match (self.kind, other.kind) {
            (RecentClosedKind::Session, RecentClosedKind::Session) => {
                self.session.as_ref().map(|session| session.snapshot.id)
                    == other.session.as_ref().map(|session| session.snapshot.id)
            }
            (RecentClosedKind::Workspace, RecentClosedKind::Workspace) => {
                self.workspace.as_ref().map(|workspace| workspace.snapshot.id)
                    == other.workspace.as_ref().map(|workspace| workspace.snapshot.id)
            }
            _ => false,
        }
    }
}

impl RecentClosedItem {
    /// The panes a reopen brings back under their live sessions' names, each with its session.
    pub(crate) fn claimed_panes(&self) -> impl Iterator<Item = (&SessionSnapshot, PaneRole, Uuid)> + '_ {
        let session = self
            .session
            .iter()
            .flat_map(|closed| std::iter::once(&closed.snapshot).chain(closed.companions.iter().flatten()));
        let workspace = self.workspace.iter().flat_map(|closed| &closed.snapshot.sessions);
        session.chain(workspace).flat_map(|session| {
            session
                .claimed_panes()
                .filter_map(move |(role, pane)| Some((session, role, pane?)))
        })
    }
}

/// Records `item` at the front of a newest-first list, dropping the entries it supersedes, and keeps at most `limit`
/// (at least one). The one rule both the file and the model's in-memory list follow.
pub fn record_recent_closed(items: &mut Vec<RecentClosedItem>, item: RecentClosedItem, limit: usize) {
    items.retain(|existing| !existing.is_superseded_by(&item));
    items.insert(0, item);
    items.truncate(limit.max(1));
}

/// Reads and writes `recent-closed.json` (upstream's `RecentClosedStore`). Every change loads the file, applies
/// itself and writes the result back atomically.
#[derive(Debug, Clone)]
pub struct RecentClosedStore {
    path: PathBuf,
    limit: usize,
}

impl RecentClosedStore {
    /// The store of `directory`'s `recent-closed.json`, keeping [`RECENT_CLOSED_LIMIT`] entries.
    #[must_use]
    pub fn new(directory: impl AsRef<Path>) -> Self {
        Self::with_limit(directory, RECENT_CLOSED_LIMIT)
    }

    /// The same store keeping `limit` entries, at least one.
    #[must_use]
    pub fn with_limit(directory: impl AsRef<Path>, limit: usize) -> Self {
        Self {
            path: directory.as_ref().join(RECENT_CLOSED_FILE_NAME),
            limit: limit.max(1),
        }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The entries, newest first, at most the limit; empty when the file is missing, unreadable, undecodable or of
    /// another version.
    #[must_use]
    pub fn load(&self) -> Vec<RecentClosedItem> {
        self.load_state().items
    }

    /// The attached rows' entries, newest first, at most the limit; empty as [`RecentClosedStore::load`] is.
    #[cfg(test)]
    #[must_use]
    pub fn load_remote(&self) -> Vec<RemoteRecentClosedItem> {
        self.load_state().remote_items.unwrap_or_default()
    }

    /// Both lists, each at most the limit.
    #[must_use]
    pub fn load_state(&self) -> RecentClosedState {
        self.try_load_state()
            .unwrap_or_else(|_| RecentClosedState::new(Vec::new()))
    }

    /// [`RecentClosedStore::load_state`], with a file that is there but cannot be read as an error.
    ///
    /// # Errors
    ///
    /// The file could not be read or decoded, or is of another version.
    pub(crate) fn try_load_state(&self) -> io::Result<RecentClosedState> {
        let data = match super::writer::read(&self.path) {
            Ok(data) => data,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(RecentClosedState::new(Vec::new())),
            Err(error) => return Err(error),
        };
        let state: RecentClosedState = serde_json::from_slice(&data)?;
        if state.version != RECENT_CLOSED_VERSION {
            return Err(io::Error::other(format!("version {} is not known", state.version)));
        }
        let mut items = state.items;
        items.truncate(self.limit);
        let mut remote = state.remote_items.unwrap_or_default();
        remote.truncate(self.limit);
        Ok(RecentClosedState::with_remote(items, remote))
    }

    /// Records `item` as the newest entry, dropping the entries it supersedes.
    ///
    /// # Errors
    ///
    /// The directory could not be created or the file not written.
    pub fn record(&self, item: RecentClosedItem) -> io::Result<()> {
        let (mut items, remote) = self.lists();
        record_recent_closed(&mut items, item, self.limit);
        self.save(items, remote)
    }

    /// Records an attached row's entry as the newest, replacing an earlier one of the same origin session.
    ///
    /// # Errors
    ///
    /// The directory could not be created or the file not written.
    pub fn record_remote(&self, item: RemoteRecentClosedItem) -> io::Result<()> {
        let (items, mut remote) = self.lists();
        record_remote_recent_closed(&mut remote, item, self.limit);
        self.save(items, remote)
    }

    /// Notes the origin's entry `recent_id` on the entry of `host`'s session `session`.
    ///
    /// # Errors
    ///
    /// The directory could not be created or the file not written.
    pub fn set_origin_recent_id(&self, recent_id: &str, host: &str, session: &str) -> io::Result<()> {
        let (items, mut remote) = self.lists();
        set_origin_recent_id(&mut remote, recent_id, host, session);
        self.save(items, remote)
    }

    /// Removes the entry `id` from both lists.
    ///
    /// # Errors
    ///
    /// The directory could not be created or the file not written.
    pub fn remove(&self, id: Uuid) -> io::Result<()> {
        let (mut items, mut remote) = self.lists();
        items.retain(|item| item.id != id);
        remote.retain(|item| item.id != id);
        self.save(items, remote)
    }

    /// Removes the entry `id` and every attached row's entry the workspace close `id` wrote, for an undo that brings
    /// those rows back (upstream's `removeClose`).
    ///
    /// # Errors
    ///
    /// The directory could not be created or the file not written.
    pub fn remove_close(&self, id: Uuid) -> io::Result<()> {
        let (mut items, mut remote) = self.lists();
        items.retain(|item| item.id != id);
        remote.retain(|item| item.id != id && item.close_id != Some(id));
        self.save(items, remote)
    }

    /// Empties both lists.
    ///
    /// # Errors
    ///
    /// The directory could not be created or the file not written.
    pub fn clear(&self) -> io::Result<()> {
        self.save(Vec::new(), Vec::new())
    }

    /// Drops the entries closed in `window`, leaving other windows' entries and every attached row's.
    ///
    /// # Errors
    ///
    /// The directory could not be created or the file not written.
    pub fn clear_window(&self, window: Uuid) -> io::Result<()> {
        let (mut items, remote) = self.lists();
        items.retain(|item| item.window != Some(window));
        self.save(items, remote)
    }

    fn lists(&self) -> (Vec<RecentClosedItem>, Vec<RemoteRecentClosedItem>) {
        let state = self.load_state();
        (state.items, state.remote_items.unwrap_or_default())
    }

    fn save(&self, items: Vec<RecentClosedItem>, remote: Vec<RemoteRecentClosedItem>) -> io::Result<()> {
        json::save_json(&self.path, &RecentClosedState::with_remote(items, remote))
    }
}

/// Foundation's default `Date` coding: a `Double` of seconds since the reference date, 2001-01-01 00:00 UTC.
pub mod reference_date {
    use super::{Duration, SystemTime, UNIX_EPOCH};
    use serde::{Deserialize, Deserializer, Serializer};

    /// The reference date's distance from the Unix epoch: 978 307 200 s.
    const REFERENCE_OFFSET: Duration = Duration::from_hours(271_752);

    fn reference() -> SystemTime {
        UNIX_EPOCH + REFERENCE_OFFSET
    }

    /// `time` as seconds since the reference date, negative before it.
    #[must_use]
    pub fn seconds(time: SystemTime) -> f64 {
        match time.duration_since(reference()) {
            Ok(after) => after.as_secs_f64(),
            Err(before) => -before.duration().as_secs_f64(),
        }
    }

    /// Now, at the precision a `Date` holds, so an entry reads back from disk equal to the one recorded.
    #[must_use]
    pub fn now() -> SystemTime {
        let now = SystemTime::now();
        time(seconds(now)).unwrap_or(now)
    }

    /// The time `seconds` after the reference date; `None` for a value no `SystemTime` holds.
    #[must_use]
    pub fn time(seconds: f64) -> Option<SystemTime> {
        let magnitude = clock_tick(Duration::try_from_secs_f64(seconds.abs()).ok()?);
        if seconds.is_sign_negative() {
            reference().checked_sub(magnitude)
        } else {
            reference().checked_add(magnitude)
        }
    }

    /// `duration` as the clock holds it: as is where it counts nanoseconds.
    #[cfg(unix)]
    pub(super) fn clock_tick(duration: Duration) -> Duration {
        duration
    }

    /// `duration` rounded to the nearest 100 ns, the tick of Windows' clock, which would otherwise truncate it. A
    /// `Double` near today spaces its values about 119 ns apart, so a time of whole ticks rounds back to itself and
    /// [`now`] reads back from disk equal.
    #[cfg(windows)]
    pub(super) fn clock_tick(duration: Duration) -> Duration {
        let ticks = (duration.subsec_nanos() + 50) / 100;
        Duration::from_secs(duration.as_secs()).saturating_add(Duration::from_nanos(u64::from(ticks) * 100))
    }

    #[cfg_attr(
        windows,
        expect(
            clippy::trivially_copy_pass_by_ref,
            reason = "serde's `serialize_with` takes a reference; Windows' `SystemTime` is 8 bytes"
        )
    )]
    pub(crate) fn serialize<S: Serializer>(time: &SystemTime, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(seconds(*time))
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SystemTime, D::Error> {
        let seconds = f64::deserialize(deserializer)?;
        time(seconds).ok_or_else(|| serde::de::Error::custom(format!("date out of range: {seconds}")))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn session_item(snapshot_id: Uuid, title: &str) -> RecentClosedItem {
        RecentClosedItem {
            window: None,
            id: Uuid::new_v4(),
            kind: RecentClosedKind::Session,
            title: title.to_owned(),
            subtitle: Some("work".to_owned()),
            closed_at: SystemTime::now(),
            session: Some(RecentClosedSession {
                root: None,
                workspace_id: Uuid::new_v4(),
                workspace_name: "work".to_owned(),
                workspace_index: 0,
                session_index: 0,
                snapshot: SessionSnapshot {
                    custom_name: Some(title.to_owned()),
                    ..SessionSnapshot::new(snapshot_id, "/tmp")
                },
                companions: None,
            }),
            workspace: None,
        }
    }

    fn workspace_item(snapshot_id: Uuid, title: &str) -> RecentClosedItem {
        RecentClosedItem {
            window: None,
            id: Uuid::new_v4(),
            kind: RecentClosedKind::Workspace,
            title: title.to_owned(),
            subtitle: Some("1 session".to_owned()),
            closed_at: SystemTime::now(),
            session: None,
            workspace: Some(RecentClosedWorkspace {
                snapshot: WorkspaceSnapshot {
                    root: None,
                    id: snapshot_id,
                    name: title.to_owned(),
                    sessions: vec![SessionSnapshot {
                        custom_name: Some("api".to_owned()),
                        ..SessionSnapshot::new(Uuid::new_v4(), "/tmp")
                    }],
                    collapsed: None,
                    tint: None,
                },
                selected_session_id: None,
                focus_member: None,
            }),
        }
    }

    fn titles(items: &[RecentClosedItem]) -> Vec<&str> {
        items.iter().map(|item| item.title.as_str()).collect()
    }

    #[test]
    fn a_disk_round_trip_keeps_the_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        let first = session_item(Uuid::new_v4(), "first");
        let second = workspace_item(Uuid::new_v4(), "workspace");
        store.record(first.clone()).unwrap();
        store.record(second.clone()).unwrap();

        let loaded = RecentClosedStore::new(dir.path()).load();
        assert_eq!(
            loaded.iter().map(|item| item.id).collect::<Vec<_>>(),
            [second.id, first.id]
        );
        assert_eq!(loaded[0].workspace.as_ref().unwrap().snapshot.name, "workspace");
        assert_eq!(
            loaded[1].session.as_ref().unwrap().snapshot.custom_name.as_deref(),
            Some("first")
        );
    }

    #[test]
    fn record_dedupes_sessions_and_workspaces_by_snapshot_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        let (session, workspace) = (Uuid::new_v4(), Uuid::new_v4());
        store.record(session_item(session, "old session")).unwrap();
        store.record(session_item(session, "new session")).unwrap();
        store.record(workspace_item(workspace, "old workspace")).unwrap();
        store.record(workspace_item(workspace, "new workspace")).unwrap();

        let loaded = store.load();
        assert_eq!(titles(&loaded), ["new workspace", "new session"]);
    }

    #[test]
    fn the_default_limit_keeps_the_twenty_newest() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        for index in 0..25 {
            store
                .record(session_item(Uuid::new_v4(), &format!("session {index}")))
                .unwrap();
        }
        let loaded = store.load();
        assert_eq!(loaded.len(), 20);
        assert_eq!(loaded[0].title, "session 24");
        assert_eq!(loaded[19].title, "session 5");
        assert_eq!(
            RecentClosedStore::with_limit(dir.path(), 0).load().len(),
            1,
            "at least one"
        );
    }

    #[test]
    fn remove_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        let (keep, drop) = (
            session_item(Uuid::new_v4(), "keep"),
            session_item(Uuid::new_v4(), "drop"),
        );
        store.record(keep.clone()).unwrap();
        store.record(drop.clone()).unwrap();
        store.remove(drop.id).unwrap();
        assert_eq!(titles(&store.load()), ["keep"]);
        store.clear().unwrap();
        assert!(store.load().is_empty());
        assert_eq!(
            fs::read_to_string(store.path()).unwrap(),
            "{\n  \"items\" : [\n\n  ],\n  \"version\" : 1\n}"
        );
    }

    #[test]
    fn another_version_a_bad_document_or_no_file_loads_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        assert!(store.load().is_empty());
        let mut state = RecentClosedState::new(vec![session_item(Uuid::new_v4(), "stale")]);
        state.version = RECENT_CLOSED_VERSION + 1;
        json::save_json(store.path(), &state).unwrap();
        assert!(store.load().is_empty());
        for broken in [
            "garbage",
            r#"{"items": []}"#,
            r#"{"version": 1, "items": [{"id": "x"}]}"#,
        ] {
            fs::write(store.path(), broken).unwrap();
            assert!(store.load().is_empty(), "{broken}");
        }
    }

    #[test]
    fn a_workspace_entry_without_focus_member_or_with_a_retired_key_still_decodes() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        let item = workspace_item(Uuid::new_v4(), "work");
        json::save_json(store.path(), &RecentClosedState::new(vec![item])).unwrap();
        let text = fs::read_to_string(store.path()).unwrap();
        assert!(!text.contains("focusMember"), "{text}");
        assert_eq!(store.load()[0].workspace.as_ref().unwrap().focus_member, None);

        let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
        value["items"][0]["workspace"]["focusMember"] = true.into();
        value["items"][0]["workspace"]["focusEnabled"] = true.into();
        fs::write(store.path(), value.to_string()).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].workspace.as_ref().unwrap().focus_member, Some(true));
    }

    #[test]
    fn a_parent_entry_round_trips_its_companions_and_an_older_entry_decodes_without_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        let parent = Uuid::new_v4();
        let mut item = session_item(parent, "api");
        let companion = SessionSnapshot {
            parent_id: Some(parent),
            ..SessionSnapshot::new(Uuid::new_v4(), "/tmp")
        };
        item.session.as_mut().unwrap().companions = Some(vec![companion.clone()]);
        store.record(item).unwrap();
        let loaded = store.load();
        let session = loaded[0].session.as_ref().unwrap();
        assert_eq!(session.companions.as_deref(), Some(&[companion][..]));

        // an entry written before the field: no companions key at all
        let older = session_item(Uuid::new_v4(), "db");
        json::save_json(store.path(), &RecentClosedState::new(vec![older])).unwrap();
        let text = fs::read_to_string(store.path()).unwrap();
        assert!(!text.contains("companions"), "{text}");
        assert_eq!(store.load()[0].session.as_ref().unwrap().companions, None);
    }

    #[test]
    fn dates_are_seconds_since_the_reference_date() {
        let at = |seconds: u64| UNIX_EPOCH + Duration::from_secs(978_307_200 + seconds);
        assert!((reference_date::seconds(at(0))).abs() < f64::EPSILON);
        assert!((reference_date::seconds(at(90)) - 90.0).abs() < f64::EPSILON);
        assert!((reference_date::seconds(UNIX_EPOCH) + 978_307_200.0).abs() < f64::EPSILON);
        assert_eq!(reference_date::time(90.0), Some(at(90)));
        assert_eq!(reference_date::time(-978_307_200.0), Some(UNIX_EPOCH));
        assert_eq!(reference_date::time(f64::NAN), None);
        assert_eq!(reference_date::time(f64::INFINITY), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_time_rounds_to_the_clocks_tick() {
        for (nanos, rounded) in [
            (149, 100),
            (150, 200),
            (1_999_999_960, 2_000_000_000),
            (7_000_000_000, 7_000_000_000),
        ] {
            assert_eq!(
                reference_date::clock_tick(Duration::from_nanos(nanos)),
                Duration::from_nanos(rounded),
                "{nanos}"
            );
        }
        for _ in 0..1000 {
            let now = reference_date::now();
            assert_eq!(reference_date::time(reference_date::seconds(now)), Some(now));
        }
    }

    #[test]
    fn an_entry_recorded_now_reads_back_equal() {
        let item = RecentClosedItem {
            closed_at: reference_date::now(),
            ..session_item(Uuid::new_v4(), "now")
        };
        let text = json::to_foundation_pretty(&item).unwrap();
        let again: RecentClosedItem = serde_json::from_slice(&text).unwrap();
        assert_eq!(again, item);
    }

    fn remote_item(origin: &str, close_id: Option<Uuid>) -> RemoteRecentClosedItem {
        RemoteRecentClosedItem {
            id: Uuid::new_v4(),
            closed_at: reference_date::now(),
            host: "box".to_owned(),
            origin_session_id: origin.to_owned(),
            origin_recent_id: None,
            name: origin.to_owned(),
            placement: RemoteRecentPlacement {
                workspace_id: Uuid::new_v4(),
                workspace_name: "work".to_owned(),
                workspace_index: 0,
                session_index: 1,
                parent_id: None,
                root: None,
            },
            close_id,
            peer: None,
        }
    }

    #[test]
    fn remote_items_round_trip_beside_the_local_ones_and_are_absent_while_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        store.record(session_item(Uuid::new_v4(), "local")).unwrap();
        let text = fs::read_to_string(store.path()).unwrap();
        assert!(!text.contains("remoteItems"), "{text}");

        let remote = remote_item("o1", None);
        store.record_remote(remote.clone()).unwrap();

        let value: serde_json::Value = serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
        let written = &value["remoteItems"][0];
        assert_eq!(written["originSessionID"], "o1");
        assert_eq!(written["host"], "box");
        assert_eq!(written["placement"]["sessionIndex"], 1);
        assert!(written.get("originRecentID").is_none());
        assert!(written.get("peer").is_none());
        assert_eq!(store.load_remote(), [remote]);
        assert_eq!(titles(&store.load()), ["local"]);
    }

    #[test]
    fn a_file_without_remote_items_reads_none_and_keeps_its_items() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        store.record(session_item(Uuid::new_v4(), "local")).unwrap();
        assert!(store.load_remote().is_empty());
        store.record_remote(remote_item("o1", None)).unwrap();
        assert_eq!(titles(&store.load()), ["local"]);
    }

    #[test]
    fn record_remote_keeps_one_entry_per_origin_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        store.record_remote(remote_item("o1", None)).unwrap();
        let other = remote_item("o2", None);
        store.record_remote(other.clone()).unwrap();
        let later = remote_item("o1", None);
        store.record_remote(later.clone()).unwrap();
        let ids: Vec<Uuid> = store.load_remote().iter().map(|item| item.id).collect();
        assert_eq!(ids, [later.id, other.id]);
    }

    #[test]
    fn remove_close_drops_the_entries_a_workspace_close_wrote_and_remove_drops_either_kind() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        let close = Uuid::new_v4();
        let single = remote_item("o1", None);
        store.record_remote(single.clone()).unwrap();
        store.record_remote(remote_item("o2", Some(close))).unwrap();
        let kept = remote_item("o3", None);
        store.record_remote(kept.clone()).unwrap();

        store.remove_close(close).unwrap();
        store.remove(single.id).unwrap();

        assert_eq!(store.load_remote(), [kept]);
        store.clear().unwrap();
        assert!(store.load_remote().is_empty());
    }

    #[test]
    fn clear_window_drops_only_that_windows_entries_and_keeps_the_attached_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        let window = Uuid::new_v4();
        let mut cleared = session_item(Uuid::new_v4(), "cleared");
        cleared.window = Some(window);
        let mut other = session_item(Uuid::new_v4(), "other");
        other.window = Some(Uuid::new_v4());
        store.record(cleared).unwrap();
        store.record(other).unwrap();
        let attached = remote_item("o1", None);
        store.record_remote(attached.clone()).unwrap();

        store.clear_window(window).unwrap();

        let reloaded = RecentClosedStore::new(dir.path());
        assert_eq!(titles(&reloaded.load()), ["other"]);
        assert_eq!(reloaded.load_remote(), [attached]);
    }

    #[test]
    fn set_origin_recent_id_names_the_origins_entry_on_its_sessions_entry() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentClosedStore::new(dir.path());
        store.record_remote(remote_item("o1", None)).unwrap();
        store.record_remote(remote_item("o2", None)).unwrap();
        store.set_origin_recent_id("r1", "box", "o1").unwrap();
        let by_session: Vec<(String, Option<String>)> = store
            .load_remote()
            .into_iter()
            .map(|item| (item.origin_session_id, item.origin_recent_id))
            .collect();
        assert_eq!(
            by_session,
            [("o2".to_owned(), None), ("o1".to_owned(), Some("r1".to_owned()))]
        );
    }

    #[test]
    fn an_agterm_rows_entry_names_its_peer() {
        let item = RemoteRecentClosedItem {
            peer: Some(RemotePeer::Agterm),
            ..remote_item("o1", None)
        };
        let value = serde_json::to_value(&item).unwrap();
        assert_eq!(value["peer"], "agterm");
        let again: RemoteRecentClosedItem = serde_json::from_value(value).unwrap();
        assert_eq!(again, item);
    }
}
