//! The persisted window tree (upstream's `Snapshot.swift`, `PersistenceStore.swift`) and the window index
//! (`WindowsIndex`, `WindowEntry` in `WindowLibrary.swift`).
//!
//! Every snapshot field after `workspaces` is optional and LOSSY: a missing key, a JSON `null`, a value of the wrong
//! type or an unknown enum name all decode to `None`, so one bad optional never fails the load and wipes the tree.
//! What stays strict is identity and payload: `version`, `workspaces`, and each workspace's `id`/`name`/`sessions` and
//! session's `id`/`cwd`. A session context is also checked for content. The legacy single-workspace
//! `focusedWorkspaceID` migrates to an enabled one-member focus set and is never written back.
//!
//! The window index is decoded strictly, as upstream's synthesized `Codable`: any defect makes it count as absent.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;
use uuid::Uuid;

use super::{decode_raw, json, lossy, upper};
use crate::live::inventory::PaneRole;
use crate::model::{BackgroundWatermark, PaneBackgrounds, SidebarMode, SidebarTint, SplitAxis, validate_context};

/// The per-window file shape's version; a mismatch makes the loader start fresh.
pub const SNAPSHOT_VERSION: i64 = 1;
/// The window index's version, independent of [`SNAPSHOT_VERSION`].
pub const INDEX_VERSION: i64 = 1;

impl Serialize for SplitAxis {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.wire_name())
    }
}

impl<'de> Deserialize<'de> for SplitAxis {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::from_wire(&name).ok_or_else(|| serde::de::Error::custom(format!("unknown split axis {name}")))
    }
}

impl Serialize for SidebarMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.wire_name())
    }
}

impl<'de> Deserialize<'de> for SidebarMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::from_wire(&name).ok_or_else(|| serde::de::Error::custom(format!("unknown sidebar mode {name}")))
    }
}

/// A stored context that breaks the context rules drops to `None`; a valid one is kept trimmed.
fn lossy_context<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let stored: Option<String> = lossy(deserializer)?;
    Ok(stored.and_then(|raw| validate_context(&raw).ok()))
}

/// One window's persisted state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "RawSnapshot")]
pub struct Snapshot {
    pub version: i64,
    #[serde(serialize_with = "upper::option", skip_serializing_if = "Option::is_none")]
    #[serde(rename = "selectedSessionID")]
    pub selected_session_id: Option<Uuid>,
    pub workspaces: Vec<WorkspaceSnapshot>,
    /// The sidebar width in points; `None` is the default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<f64>,
    /// `None` is shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_visible: Option<bool>,
    /// `None` is the tree.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_mode: Option<SidebarMode>,
    /// The marked focus set in tree order; `None` is nothing marked.
    #[serde(serialize_with = "upper::option_vec", skip_serializing_if = "Option::is_none")]
    #[serde(rename = "focusedWorkspaceIDs")]
    pub focused_workspace_ids: Option<Vec<Uuid>>,
    /// Whether the focus filter applies; `None` is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus_enabled: Option<bool>,
    /// The most recently selected sessions, current first.
    #[serde(serialize_with = "upper::option_vec", skip_serializing_if = "Option::is_none")]
    pub session_recency: Option<Vec<Uuid>>,
    /// The flagged view's saved order; `None` restores in tree order.
    #[serde(serialize_with = "upper::option_vec", skip_serializing_if = "Option::is_none")]
    pub flagged_order: Option<Vec<Uuid>>,
    /// The rows attached from other machines, which the next launch attaches again; `None` is none. A Rust-only key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_sessions: Option<Vec<RemoteSessionSnapshot>>,
    /// Why the tree this one replaced could not be read: live sessions of its panes can remain, and nothing lists
    /// them. A Rust-only key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lost_tree: Option<String>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            version: SNAPSHOT_VERSION,
            selected_session_id: None,
            workspaces: Vec::new(),
            sidebar_width: None,
            sidebar_visible: None,
            sidebar_mode: None,
            focused_workspace_ids: None,
            focus_enabled: None,
            session_recency: None,
            flagged_order: None,
            remote_sessions: None,
            lost_tree: None,
        }
    }
}

impl Snapshot {
    pub(super) fn decode(data: &[u8]) -> Result<Self, LoadError> {
        let snapshot: Self = serde_json::from_slice(data).map_err(LoadError::Decode)?;
        if snapshot.version != SNAPSHOT_VERSION {
            return Err(LoadError::VersionMismatch);
        }
        Ok(snapshot)
    }

    /// The identity of every pane the tree claims; `None` for one saved without it.
    pub(crate) fn claimed_panes(&self) -> impl Iterator<Item = Option<Uuid>> + '_ {
        self.workspaces
            .iter()
            .flat_map(|workspace| &workspace.sessions)
            .flat_map(SessionSnapshot::claimed_panes)
            .map(|(_, pane)| pane)
    }
}

impl SessionSnapshot {
    /// The panes whose live sessions are this session's; a page session owns none.
    pub(crate) fn claimed_panes(&self) -> impl Iterator<Item = (PaneRole, Option<Uuid>)> + use<> {
        let terminal = self.content.is_none();
        let split = self.has_split.unwrap_or(false) || self.is_split.unwrap_or(false);
        [
            terminal.then_some((PaneRole::Left, self.pane_identity)),
            self.scratch_pane_identity
                .filter(|_| terminal)
                .map(|scratch| (PaneRole::Scratch, Some(scratch))),
            (terminal && split).then_some((PaneRole::Right, self.split_pane_identity)),
        ]
        .into_iter()
        .flatten()
    }
}

/// The decode side of [`Snapshot`]: strict identity, lossy optionals, and the legacy focus key kept apart so the
/// migration can tell an absent focus set from a malformed one.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSnapshot {
    version: i64,
    #[serde(default, deserialize_with = "lossy", rename = "selectedSessionID")]
    selected_session_id: Option<Uuid>,
    workspaces: Vec<WorkspaceSnapshot>,
    #[serde(default, deserialize_with = "lossy")]
    sidebar_width: Option<f64>,
    #[serde(default, deserialize_with = "lossy")]
    sidebar_visible: Option<bool>,
    #[serde(default, deserialize_with = "lossy")]
    sidebar_mode: Option<SidebarMode>,
    /// Kept raw: `None` (absent or null) is what lets the legacy key migrate; a malformed value must not.
    #[serde(default, rename = "focusedWorkspaceIDs")]
    focused_workspace_ids: Option<Box<RawValue>>,
    #[serde(default, deserialize_with = "lossy", rename = "focusedWorkspaceID")]
    legacy_focused_workspace_id: Option<Uuid>,
    #[serde(default, deserialize_with = "lossy")]
    focus_enabled: Option<bool>,
    #[serde(default, deserialize_with = "lossy")]
    session_recency: Option<Vec<Uuid>>,
    #[serde(default, deserialize_with = "lossy")]
    flagged_order: Option<Vec<Uuid>>,
    #[serde(default, deserialize_with = "lossy_entries")]
    remote_sessions: Option<Vec<RemoteSessionSnapshot>>,
    #[serde(default, deserialize_with = "lossy")]
    lost_tree: Option<String>,
}

impl From<RawSnapshot> for Snapshot {
    fn from(raw: RawSnapshot) -> Self {
        let (focused_workspace_ids, focus_enabled) = match (raw.focused_workspace_ids, raw.legacy_focused_workspace_id)
        {
            (None, Some(legacy)) => (Some(vec![legacy]), Some(true)),
            (ids, _) => (ids.and_then(|ids| decode_raw::<Vec<Uuid>>(&ids)), raw.focus_enabled),
        };
        Self {
            version: raw.version,
            selected_session_id: raw.selected_session_id,
            workspaces: raw.workspaces,
            sidebar_width: raw.sidebar_width,
            sidebar_visible: raw.sidebar_visible,
            sidebar_mode: raw.sidebar_mode,
            focused_workspace_ids,
            focus_enabled,
            session_recency: raw.session_recency,
            flagged_order: raw.flagged_order,
            remote_sessions: raw.remote_sessions,
            lost_tree: raw.lost_tree,
        }
    }
}

/// A list decoded entry by entry: an entry that does not decode drops alone, and a value that is not a list reads as
/// `None`.
fn lossy_entries<'de, D: Deserializer<'de>, T: DeserializeOwned>(deserializer: D) -> Result<Option<Vec<T>>, D::Error> {
    let entries: Option<Vec<Box<RawValue>>> = lossy(deserializer)?;
    Ok(entries.map(|entries| entries.iter().filter_map(|entry| decode_raw(entry)).collect()))
}

/// A row attached from another machine, written so the next launch shows it at once and attaches it again (upstream's
/// `AttachedSessionSnapshot`): the machine and its session, where the row stood, by the local row it followed, and the
/// row itself. An entry missing any of its required keys is dropped on its own.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSessionSnapshot {
    /// The ssh destination it was attached from.
    pub host: String,
    /// The origin's session id, which `live tree` prints and `live attach` takes.
    #[serde(rename = "sessionID")]
    pub session_id: String,
    /// The origin's name for the session when it was saved.
    pub name: String,
    /// An explicit local rename; an empty string keeps automatic naming after a clear.
    /// Absent in older snapshots and while the row inherits its name from the origin.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub local_name: Option<String>,
    #[serde(rename = "workspaceID", serialize_with = "upper::uuid")]
    pub workspace_id: Uuid,
    /// The nearest local row before it in its workspace, which a restore brings back under this id; absent when none
    /// is.
    #[serde(default, deserialize_with = "lossy", serialize_with = "upper::option")]
    #[serde(rename = "afterSessionID", skip_serializing_if = "Option::is_none")]
    pub after_session_id: Option<Uuid>,
    /// Its order among the remote rows after that local row, from zero.
    pub order: usize,
    /// For a companion, the origin's id of its parent, whose row it attaches under; absent for a top-level row.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    #[serde(rename = "parentSessionID")]
    pub parent_session_id: Option<String>,
    /// When its machine first failed to answer in a row of failures, as epoch seconds; absent while it has not.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub waiting_since: Option<f64>,
    /// The app it was attached from, which its relaunch lists alone; absent for ngterm, as in older snapshots.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub peer: Option<ngterm_proto::RemotePeer>,
    /// The origin companions a top-level row has handled, so none attaches again by itself (upstream's
    /// `AttachedSessionSnapshot.followedCompanions`); absent for none.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub followed_companions: Option<Vec<String>>,
    /// The row took its first membership list; absent until it has.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub companions_baselined: Option<bool>,
    /// The origin's live endpoint, which tells its handled companions apart from another instance's on the same host
    /// (upstream's `AttachedSessionSnapshot.origin.endpoint`); absent in older snapshots, which then take no mark.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<ngterm_proto::ControlLiveEndpoint>,
    /// The nonce each pane's attach after a relaunch takes the lead back from, by the origin's live session name
    /// (upstream's `AttachedOriginSnapshot.Pane.lead`); a pane that followed has none.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub leads: Option<BTreeMap<String, String>>,
    /// The row's own state (upstream's `AttachedSessionSnapshot.session`): its ids and view choices, never a command
    /// or a page source. Absent in older snapshots, whose rows wait out of the tree for their machine's listing.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub row: Option<SessionSnapshot>,
    /// The origin's live session each local pane runs against; absent for a page row and in older snapshots.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub panes: Option<Vec<RemotePaneSnapshot>>,
    /// The origin's presentation protocol version.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub presentation_version: Option<i64>,
    /// Written only when true: the origin has no screen.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub headless: Option<bool>,
    /// Written only when true: the row shows a page of the origin.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub page: Option<bool>,
}

/// One pane of a saved attached row (upstream's `AttachedOriginSnapshot.Pane`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePaneSnapshot {
    /// The local pane.
    #[serde(serialize_with = "upper::uuid")]
    pub pane: Uuid,
    /// The origin's live session behind it.
    pub daemon: String,
}

impl RemoteSessionSnapshot {
    /// The app it was attached from.
    #[must_use]
    pub fn peer(&self) -> ngterm_proto::RemotePeer {
        self.peer.unwrap_or_default()
    }
}

/// One persisted workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    #[serde(serialize_with = "upper::uuid")]
    pub id: Uuid,
    pub name: String,
    pub sessions: Vec<SessionSnapshot>,
    /// The inverse of expanded, so only a collapsed workspace writes it.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    /// The workspace row's tint; absent when untinted, so an untinted tree writes what it did before tints.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub tint: Option<SidebarTint>,
    /// True only for the window's root container; absent for every named workspace, so a tree without top-level
    /// sessions differs from a legacy snapshot by the root entry alone.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub root: Option<bool>,
}

/// One persisted session (field docs on upstream's `SessionSnapshot`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshot {
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub shell_profile: Option<crate::shell_profiles::ShellProfile>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub split_shell_profile: Option<crate::shell_profiles::ShellProfile>,
    #[serde(serialize_with = "upper::uuid")]
    pub id: Uuid,
    #[serde(default, deserialize_with = "lossy", serialize_with = "upper::option")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane_identity: Option<Uuid>,
    #[serde(default, deserialize_with = "lossy", serialize_with = "upper::option")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_pane_identity: Option<Uuid>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub custom_name: Option<String>,
    /// The live cwd, or where the session started before any report.
    pub cwd: String,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub is_split: Option<bool>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub has_split: Option<bool>,
    /// The split's right pane holds the focus, so a hidden split shows it; written only then (a Rust-only field:
    /// upstream forgets the focus across a relaunch).
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub split_focused: Option<bool>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub split_axis: Option<SplitAxis>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub split_cwd: Option<String>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub split_ratio: Option<f64>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub flagged: Option<bool>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub foreground_command: Option<Vec<String>>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub split_foreground_command: Option<Vec<String>>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub initial_command: Option<String>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub command_wait: Option<bool>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub split_initial_command: Option<String>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub split_command_wait: Option<bool>,
    /// A Duplicate as Companion copy's program, word by word ([`crate::model::PaneLaunch::argv`]); a Rust-only field.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub initial_argv: Option<Vec<String>>,
    /// The split pane's [`Self::initial_argv`].
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub split_initial_argv: Option<Vec<String>>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub background_watermark: Option<BackgroundWatermark>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub pane_backgrounds: Option<PaneBackgrounds>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub restore_command: Option<String>,
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub split_restore_command: Option<String>,
    /// Written only when true ([`crate::model::PaneRestore::agent_ended`]); a Rust-only field.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub agent_ended: Option<bool>,
    /// The split pane's [`Self::agent_ended`].
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub split_agent_ended: Option<bool>,
    #[serde(default, deserialize_with = "lossy_context", skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// `Session::last_selected_at` as epoch seconds; `None` when no selection timestamp has been recorded.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub last_selected_at: Option<f64>,
    /// The sidebar row's tint (`session.tint`); an unknown color drops the tint alone.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub tint: Option<SidebarTint>,
    /// A companion's parent; absent for a top-level session.
    #[serde(
        rename = "parentID",
        default,
        deserialize_with = "lossy",
        serialize_with = "upper::option"
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<Uuid>,
    /// A parent's folded companions; written only when true, so an unfolded tree writes what a legacy snapshot held.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    /// The pages open in the session's overlay slots (an extension beyond upstream, whose overlays are ephemeral),
    /// session-wide first, then left and right; absent while none is. An entry that does not decode drops alone.
    #[serde(default, deserialize_with = "lossy_entries", skip_serializing_if = "Option::is_none")]
    pub pages: Option<Vec<PageSnapshot>>,
    /// What the session shows; absent for a terminal, so a snapshot written before page sessions restores unchanged.
    /// A page session writes its page as its session-wide entry of [`Self::pages`] and no pane identity, since it owns
    /// no pane; an unknown value reads as a terminal.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub content: Option<SessionContentSnapshot>,
    /// Written only when true ([`crate::model::Session::ended`]).
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub ended: Option<bool>,
    /// The live session behind a Live scratch, so a relaunch adopts it hidden
    /// ([`crate::model::Session::live_scratch_identity`]).
    #[serde(default, deserialize_with = "lossy", serialize_with = "upper::option")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scratch_pane_identity: Option<Uuid>,
    /// The nonce each Live pane's first attach after a restore takes the lead back from, by pane identity, written as
    /// Swift writes a `[UUID: String]`; a pane that followed has none.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        serialize_with = "super::pairs::serialize",
        deserialize_with = "super::pairs::lossy"
    )]
    pub leads: BTreeMap<Uuid, String>,
}

/// A persisted session's content beside a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionContentSnapshot {
    /// A page session: an HTML page with no shell under it.
    Page,
}

/// The overlay slot a persisted page held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageSlotSnapshot {
    /// The session-wide slot.
    Session,
    /// The primary pane's slot.
    Left,
    /// The split pane's slot.
    Right,
}

/// What a persisted page shows, by its `kind`: the source it was opened with, never where the user navigated since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PageSourceSnapshot {
    /// `--html`, and its `--cwd` grant when it had one.
    File {
        path: String,
        #[serde(default, rename = "grantRoot", skip_serializing_if = "Option::is_none")]
        grant_root: Option<String>,
    },
    /// `--url`.
    Url { url: String },
    /// `--image`.
    Image { path: String },
    /// `--markdown`.
    Markdown { path: String },
    /// `--text`, and the `--line` it was opened at, or a log page's request: its `--tail` and `--follow-file` (never
    /// its live state, which a restore reads afresh).
    Text {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<i64>,
        // plain defaults, as `line`'s: the tagged enum buffers its fields, which a raw-text lossy decode cannot read
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tail: Option<i64>,
        #[serde(default, skip_serializing_if = "is_false")]
        follow: bool,
    },
    /// A clicked HTML file.
    Document { path: String },
    /// `--pdf` or a clicked PDF file.
    Pdf { path: String },
}

/// One page open in a session's overlay slot, written so the next launch opens it again (an extension beyond
/// upstream). A page id is never written: every restore mints a fresh one, so a reopened window or Recent Closed entry
/// cannot meet an outcome already settled. The slot and the source are required; every other key is lossy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the six independent page flags, each its own wire boolean, the hidden bit, the cover hold and the viewer \
              mark"
)]
pub struct PageSnapshot {
    pub slot: PageSlotSnapshot,
    pub source: PageSourceSnapshot,
    #[serde(default, deserialize_with = "lossy_flag", skip_serializing_if = "is_false")]
    pub navigation: bool,
    #[serde(default, deserialize_with = "lossy_flag", skip_serializing_if = "is_false")]
    pub javascript: bool,
    #[serde(default, deserialize_with = "lossy_flag", skip_serializing_if = "is_false")]
    pub accept_files: bool,
    #[serde(default, deserialize_with = "lossy_flag", skip_serializing_if = "is_false")]
    pub chromeless: bool,
    #[serde(default, deserialize_with = "lossy_flag", skip_serializing_if = "is_false")]
    pub persistent: bool,
    #[serde(default, deserialize_with = "lossy_flag", skip_serializing_if = "is_false")]
    pub browse: bool,
    /// The session-wide slot's floating share; absent for a full cover and in a pane slot.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub size_percent: Option<i64>,
    /// The session-wide slot's point width beside its share.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    /// The session-wide slot's point height beside its share.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    /// The page's own `#rrggbb` background.
    #[serde(default, deserialize_with = "lossy", skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    /// The page runs on while it covers nothing.
    #[serde(default, deserialize_with = "lossy_flag", skip_serializing_if = "is_false")]
    pub hidden: bool,
    /// A pane page opened over the session-wide page written beside it, so it draws above that page while shown
    /// (`PaneOverlay::holds_cover`); never set in the session-wide slot.
    #[serde(default, deserialize_with = "lossy_flag", skip_serializing_if = "is_false")]
    pub holds_cover: bool,
    /// The page belongs to the session's viewer: a presenter showed it or it was parked waiting for one, and a restore
    /// parks it again for the next presenter rather than opening it here.
    #[serde(default, deserialize_with = "lossy_flag", skip_serializing_if = "is_false")]
    pub viewer: bool,
}

/// A flag decoded lossily: absent, null or of another type reads as false.
fn lossy_flag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(lossy::<D, bool>(deserializer)?.unwrap_or(false))
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes the field by reference"
)]
fn is_false(flag: &bool) -> bool {
    !*flag
}

impl SessionSnapshot {
    /// A snapshot of a session with only its identity and cwd, the rest unset.
    #[must_use]
    pub fn new(id: Uuid, cwd: impl Into<String>) -> Self {
        Self {
            id,
            cwd: cwd.into(),
            ..Self::default()
        }
    }

    /// Drops both panes' captured commands.
    pub(crate) fn drop_captured_commands(&mut self) {
        self.foreground_command = None;
        self.split_foreground_command = None;
    }

    /// Whether a split exists, shown or hidden (`hasSplit`, else the legacy `isSplit`).
    #[must_use]
    pub fn has_any_split(&self) -> bool {
        self.is_split.unwrap_or(false) || self.has_split.unwrap_or(false)
    }
}

/// One window in the index: its id, name and whether it was open at quit, which drives the reopen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowEntry {
    #[serde(serialize_with = "upper::uuid")]
    pub id: Uuid,
    pub name: String,
    pub is_open: bool,
    /// The server a remote window mirrors; absent for a local window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<WindowSourceEntry>,
}

/// A remote window's server in the index (upstream's `WindowSource`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowSourceEntry {
    pub host: String,
    #[serde(
        default,
        rename = "catalogID",
        serialize_with = "upper::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub catalog_id: Option<Uuid>,
    /// The desktop host's window it shows (upstream's `originWindow`).
    #[serde(
        default,
        rename = "originWindow",
        serialize_with = "upper::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub origin_window: Option<Uuid>,
}

/// `windows.json`: the ordered window list and the frontmost window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsIndex {
    pub version: i64,
    #[serde(default, serialize_with = "upper::option", skip_serializing_if = "Option::is_none")]
    pub frontmost: Option<Uuid>,
    pub windows: Vec<WindowEntry>,
}

impl WindowsIndex {
    /// An index of the current version.
    #[must_use]
    pub fn new(frontmost: Option<Uuid>, windows: Vec<WindowEntry>) -> Self {
        Self {
            version: INDEX_VERSION,
            frontmost,
            windows,
        }
    }

    /// Reads an index: a missing, unreadable, undecodable, version-mismatched or empty one reads as `None`, so the
    /// caller falls through to recovery, migration or seeding.
    #[must_use]
    pub fn load(path: &Path) -> Option<Self> {
        let index: Self = read_json(path).ok()?;
        (index.version == INDEX_VERSION && !index.windows.is_empty()).then_some(index)
    }
}

/// Why a strict snapshot read failed.
#[derive(Debug)]
pub enum LoadError {
    /// The file could not be read.
    Io(io::Error),
    /// The file is not a snapshot.
    Decode(serde_json::Error),
    /// The file is a snapshot of another version.
    VersionMismatch,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Decode(error) => write!(f, "{error}"),
            Self::VersionMismatch => f.write_str("snapshot version mismatch"),
        }
    }
}

impl std::error::Error for LoadError {}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, LoadError> {
    let data = super::writer::read(path).map_err(LoadError::Io)?;
    serde_json::from_slice(&data).map_err(LoadError::Decode)
}

/// Reads and writes one [`Snapshot`] file (upstream's `PersistenceStore`): a window's `windows/<ID>.json`, or the
/// legacy `workspaces.json`.
#[derive(Debug, Clone)]
pub struct PersistenceStore {
    path: PathBuf,
}

impl PersistenceStore {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads the snapshot, an empty one on any failure (missing, unreadable, corrupt, another version).
    #[must_use]
    pub fn load(&self) -> Snapshot {
        self.load_checked().unwrap_or_default()
    }

    /// The strict read: every failure reaches the caller.
    ///
    /// # Errors
    ///
    /// The file could not be read or decoded, or is of another version.
    pub fn load_checked(&self) -> Result<Snapshot, LoadError> {
        Snapshot::decode(&super::writer::read(&self.path).map_err(LoadError::Io)?)
    }

    /// Writes the snapshot atomically, creating the directory if needed.
    ///
    /// # Errors
    ///
    /// The directory could not be created or the file not written.
    pub fn save(&self, snapshot: &Snapshot) -> io::Result<()> {
        json::save_json(&self.path, snapshot)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const WS: &str = "1D000000-0000-4000-8000-000000000001";
    const SESSION: &str = "5E000000-0000-4000-8000-000000000001";

    fn decode(text: &str) -> Snapshot {
        serde_json::from_str(text).unwrap()
    }

    /// A one-workspace, one-session tree with `extra` spliced into the snapshot object.
    fn with_snapshot_key(extra: &str) -> String {
        format!(
            r#"{{ "version": 1, {extra} "workspaces": [ {{ "id": "{WS}", "name": "work", "sessions": [ {{ "id": "{SESSION}", "cwd": "/a" }} ] }} ] }}"#
        )
    }

    /// The same tree with `extra` spliced into the session object.
    fn with_session_key(extra: &str) -> String {
        format!(
            r#"{{ "version": 1, "workspaces": [ {{ "id": "{WS}", "name": "work", "sessions": [ {{ "id": "{SESSION}", "cwd": "/a", {extra} }} ] }} ] }}"#
        )
    }

    fn ws() -> Uuid {
        Uuid::parse_str(WS).unwrap()
    }

    fn session() -> Uuid {
        Uuid::parse_str(SESSION).unwrap()
    }

    #[test]
    fn malformed_snapshot_optionals_drop_alone() {
        type Nilled = fn(&Snapshot) -> bool;
        let cases: [(&str, Nilled); 8] = [
            (r#""selectedSessionID": "not-a-uuid","#, |s| {
                s.selected_session_id.is_none()
            }),
            (r#""sidebarWidth": "wide","#, |s| s.sidebar_width.is_none()),
            (r#""sidebarVisible": "yes","#, |s| s.sidebar_visible.is_none()),
            (r#""sidebarMode": "grid","#, |s| s.sidebar_mode.is_none()),
            (r#""focusedWorkspaceID": "not-a-uuid","#, |s| {
                s.focused_workspace_ids.is_none() && s.focus_enabled.is_none()
            }),
            (r#""focusEnabled": 42,"#, |s| s.focus_enabled.is_none()),
            (r#""sessionRecency": ["not-a-uuid"],"#, |s| s.session_recency.is_none()),
            (r#""flaggedOrder": ["not-a-uuid"],"#, |s| s.flagged_order.is_none()),
        ];
        for (bad, nilled) in cases {
            let snapshot = decode(&with_snapshot_key(bad));
            assert_eq!(snapshot.workspaces[0].id, ws(), "{bad} wiped the tree");
            assert_eq!(snapshot.workspaces[0].sessions[0].id, session(), "{bad}");
            assert!(nilled(&snapshot), "{bad} did not drop its field");
        }
        for bad in [r#""focusedWorkspaceIDs": ["x"],"#, r#""focusedWorkspaceIDs": 42,"#] {
            assert_eq!(decode(&with_snapshot_key(bad)).focused_workspace_ids, None, "{bad}");
        }
    }

    #[test]
    fn a_saved_remote_row_that_does_not_decode_drops_alone() {
        let good = format!(
            r#"{{ "host": "studio", "sessionID": "B1", "name": "build", "workspaceID": "{WS}", "order": 2,
                "afterSessionID": "{SESSION}", "parentSessionID": 7, "waitingSince": "soon", "localName": 7 }}"#
        );
        let missing_host = format!(r#"{{ "sessionID": "B2", "name": "x", "workspaceID": "{WS}", "order": 0 }}"#);
        let negative =
            format!(r#"{{ "host": "h", "sessionID": "B3", "name": "x", "workspaceID": "{WS}", "order": -1 }}"#);
        let text = with_snapshot_key(&format!(
            r#""remoteSessions": [ {good}, {missing_host}, {negative}, 42 ],"#
        ));
        let rows = decode(&text).remote_sessions.unwrap();
        assert_eq!(
            rows,
            [RemoteSessionSnapshot {
                leads: None,
                host: "studio".to_owned(),
                session_id: "B1".to_owned(),
                name: "build".to_owned(),
                local_name: None,
                workspace_id: ws(),
                after_session_id: Some(session()),
                order: 2,
                parent_session_id: None,
                waiting_since: None,
                peer: None,
                followed_companions: None,
                companions_baselined: None,
                endpoint: None,
                ..crate::persist::RemoteSessionSnapshot::default()
            }]
        );
        assert_eq!(
            decode(&with_snapshot_key(r#""remoteSessions": "none","#)).remote_sessions,
            None
        );
        assert_eq!(decode(&with_snapshot_key("")).remote_sessions, None);

        let written = serde_json::to_value(Snapshot {
            remote_sessions: Some(rows),
            ..Snapshot::default()
        })
        .unwrap();
        assert_eq!(
            written["remoteSessions"],
            serde_json::json!([{
                "host": "studio", "sessionID": "B1", "name": "build", "workspaceID": WS, "afterSessionID": SESSION,
                "order": 2,
            }])
        );
        assert!(
            serde_json::to_value(Snapshot::default())
                .unwrap()
                .get("remoteSessions")
                .is_none()
        );
    }

    #[test]
    fn a_saved_remote_rows_endpoint_is_written_and_read_back_and_a_bad_or_missing_one_reads_as_none() {
        let row = |endpoint: &str| {
            format!(
                r#"{{ "host": "studio", "sessionID": "B1", "name": "build", "workspaceID": "{WS}", "order": 0
                    {endpoint} }}"#
            )
        };
        let read = |endpoint: &str| {
            decode(&with_snapshot_key(&format!(
                r#""remoteSessions": [ {} ],"#,
                row(endpoint)
            )))
            .remote_sessions
            .unwrap()
            .remove(0)
        };
        let endpoint = r#", "endpoint": {"executable": "/opt/ngterm/bin/ngterm-session", "socketDirectory": "/tmp/s"}"#;
        let saved = read(endpoint);
        let expected: ngterm_proto::ControlLiveEndpoint = serde_json::from_value(
            serde_json::json!({"executable": "/opt/ngterm/bin/ngterm-session", "socketDirectory": "/tmp/s"}),
        )
        .unwrap();
        assert_eq!(saved.endpoint.as_ref(), Some(&expected));
        let written = serde_json::to_value(&saved).unwrap();
        assert_eq!(
            written["endpoint"],
            serde_json::json!({"executable": "/opt/ngterm/bin/ngterm-session", "socketDirectory": "/tmp/s"})
        );

        let older = read("");
        assert_eq!(older.endpoint, None, "an older file has none");
        assert_eq!(older.session_id, "B1");
        let bad = read(r#", "endpoint": 7"#);
        assert_eq!(bad.endpoint, None, "a bad endpoint drops alone");
        assert_eq!(bad.host, "studio");
    }

    #[test]
    fn a_page_entry_that_does_not_decode_drops_alone() {
        let good = r##"{ "slot": "session", "source": { "kind": "file", "path": "/s/p.html", "grantRoot": "/s" },
            "javascript": true, "acceptFiles": true, "sizePercent": 40, "width": 300, "backgroundColor": "#102030", "hidden": true }"##;
        let sloppy = r#"{ "slot": "left", "source": { "kind": "url", "url": "https://example.com/" },
            "navigation": "yes", "acceptFiles": 1, "sizePercent": "big", "height": 1e400, "backgroundColor": 7, "holdsCover": true,
            "viewer": true }"#;
        let text = with_session_key(&format!(
            r#""pages": [ {good}, {sloppy}, {{ "source": {{ "kind": "url", "url": "https://x/" }} }},
                {{ "slot": "top", "source": {{ "kind": "url", "url": "https://x/" }} }},
                {{ "slot": "right", "source": {{ "kind": "hologram", "path": "/a.holo" }} }},
                {{ "slot": "right", "source": {{ "kind": "image" }} }}, 42 ]"#
        ));
        let pages = decode(&text).workspaces[0].sessions[0].pages.clone().unwrap();
        let file = PageSnapshot {
            slot: PageSlotSnapshot::Session,
            source: PageSourceSnapshot::File {
                path: "/s/p.html".to_owned(),
                grant_root: Some("/s".to_owned()),
            },
            navigation: false,
            javascript: true,
            accept_files: true,
            chromeless: false,
            persistent: false,
            browse: false,
            size_percent: Some(40),
            width: Some(300),
            height: None,
            background_color: Some("#102030".to_owned()),
            hidden: true,
            holds_cover: false,
            viewer: false,
        };
        let url = PageSnapshot {
            slot: PageSlotSnapshot::Left,
            source: PageSourceSnapshot::Url {
                url: "https://example.com/".to_owned(),
            },
            javascript: false,
            accept_files: false,
            size_percent: None,
            width: None,
            background_color: None,
            hidden: false,
            holds_cover: true,
            viewer: true,
            ..file.clone()
        };
        assert_eq!(pages, [file.clone(), url]);
        for bad in [r#""pages": "none""#, r#""pages": null"#] {
            assert_eq!(decode(&with_session_key(bad)).workspaces[0].sessions[0].pages, None);
        }

        // written: a false flag and an unset optional leave their key out
        let written = serde_json::to_value(&file).unwrap();
        assert_eq!(
            written,
            serde_json::json!({
                "slot": "session", "source": {"kind": "file", "path": "/s/p.html", "grantRoot": "/s"},
                "javascript": true, "acceptFiles": true, "sizePercent": 40, "width": 300, "backgroundColor": "#102030", "hidden": true,
            })
        );
        let bare = SessionSnapshot::new(session(), "/a");
        assert!(!serde_json::to_string(&bare).unwrap().contains("pages"));
    }

    #[test]
    fn malformed_session_optionals_drop_alone() {
        let bad_values = [
            r#""fontSize": "12""#,
            r#""isSplit": 1"#,
            r#""splitRatio": "half""#,
            r#""flagged": "true""#,
            r#""foregroundCommand": "vim""#,
            r#""commandWait": "no""#,
            r#""customName": 7"#,
            r#""restoreCommand": []"#,
            r#""splitCwd": 3"#,
            r#""splitForegroundCommand": "vim""#,
            r#""initialCommand": ["vim"]"#,
            r#""splitRestoreCommand": 0"#,
            r#""backgroundWatermark": "none""#,
            r#""backgroundWatermark": {"kind": "sparkles"}"#,
            r#""paneIdentity": "nope""#,
            r#""splitAxis": "diagonal""#,
            r#""paneBackgrounds": 1"#,
            r#""lastSelectedAt": "yesterday""#,
        ];
        for bad in bad_values {
            let snapshot = decode(&with_session_key(bad));
            let session = &snapshot.workspaces[0].sessions[0];
            assert_eq!(*session, SessionSnapshot::new(self::session(), "/a"), "{bad}");
        }
        let collapsed = format!(
            r#"{{ "version": 1, "workspaces": [ {{ "id": "{WS}", "name": "work", "collapsed": "yes", "sessions": [] }} ] }}"#
        );
        assert_eq!(decode(&collapsed).workspaces[0].collapsed, None);
    }

    /// A number past `f64`'s range is one `serde_json::Value` cannot hold; it must drop its field alone too.
    #[test]
    fn an_out_of_range_number_drops_its_field_alone() {
        for bad in [
            r#""sidebarWidth": 1e400,"#,
            r#""focusEnabled": -1e400,"#,
            r#""focusedWorkspaceIDs": [1e400],"#,
            r#""sessionRecency": [1e400],"#,
            r#""someNewerKey": 1e400,"#,
        ] {
            let snapshot = decode(&with_snapshot_key(bad));
            assert_eq!(snapshot.workspaces[0].sessions[0].id, session(), "{bad} wiped the tree");
            assert_eq!(snapshot.sidebar_width, None, "{bad}");
            assert_eq!(snapshot.focused_workspace_ids, None, "{bad}");
        }
        for bad in [
            r#""fontSize": 1e400"#,
            r#""splitRatio": 1e400"#,
            r#""backgroundWatermark": {"kind": "color", "colorHex": "102030", "opacity": 1e400}"#,
        ] {
            let snapshot = decode(&with_session_key(bad));
            assert_eq!(
                snapshot.workspaces[0].sessions[0],
                SessionSnapshot::new(session(), "/a"),
                "{bad}"
            );
        }
        // a nested lossy field drops alone inside its lossy parent
        let nested = r#""paneBackgrounds": {"left": {"kind": "color", "opacity": 1e400}, "right": {"kind": "color"}}"#;
        let snapshot = decode(&with_session_key(nested));
        let panes = snapshot.workspaces[0].sessions[0].pane_backgrounds.as_ref().unwrap();
        assert_eq!(panes.left, None);
        assert!(panes.right.is_some());
    }

    #[test]
    fn identity_and_payload_stay_strict() {
        let session_without = |field: &str| with_session_key(r#""x": 0"#).replace(field, "");
        for broken in [
            r#"{ "workspaces": [] }"#.to_owned(),
            r#"{ "version": 1 }"#.to_owned(),
            with_session_key(r#""flagged": true"#).replace(r#""cwd": "/a""#, r#""cwd": 5"#),
            session_without(r#""cwd": "/a", "#),
            format!(r#"{{ "version": 1, "workspaces": [ {{ "id": "{WS}", "sessions": [] }} ] }}"#),
            r#"{ "version": 1, "workspaces": [ { "id": "x", "name": "w", "sessions": [] } ] }"#.to_owned(),
        ] {
            assert!(serde_json::from_str::<Snapshot>(&broken).is_err(), "{broken}");
        }
    }

    #[test]
    fn the_legacy_focus_key_migrates_to_an_enabled_set() {
        let snapshot = decode(&with_snapshot_key(&format!(r#""focusedWorkspaceID": "{WS}","#)));
        assert_eq!(snapshot.focused_workspace_ids, Some(vec![ws()]));
        assert_eq!(snapshot.focus_enabled, Some(true));
        let text = String::from_utf8(json::to_foundation_pretty(&snapshot).unwrap()).unwrap();
        assert!(!text.contains("\"focusedWorkspaceID\""), "{text}");
        assert!(text.contains("\"focusedWorkspaceIDs\"") && text.contains("\"focusEnabled\""));
        let again = decode(&text);
        assert_eq!(again.focused_workspace_ids, Some(vec![ws()]));
        assert_eq!(again.focus_enabled, Some(true));
    }

    #[test]
    fn both_focus_keys_prefer_the_set_and_its_explicit_flag() {
        let other = "1D000000-0000-4000-8000-000000000009";
        let keys =
            format!(r#""focusedWorkspaceID": "{other}", "focusedWorkspaceIDs": ["{WS}"], "focusEnabled": false,"#);
        let snapshot = decode(&with_snapshot_key(&keys));
        assert_eq!(snapshot.focused_workspace_ids, Some(vec![ws()]));
        assert_eq!(snapshot.focus_enabled, Some(false));
    }

    #[test]
    fn a_malformed_focus_set_leaves_the_legacy_key_unmigrated() {
        let keys = format!(r#""focusedWorkspaceID": "{WS}", "focusedWorkspaceIDs": 42, "focusEnabled": false,"#);
        let snapshot = decode(&with_snapshot_key(&keys));
        assert_eq!(snapshot.focused_workspace_ids, None);
        assert_eq!(snapshot.focus_enabled, Some(false));
        // a null set reads as absent, as `decodeIfPresent` returns nil for it, so the legacy key migrates
        let keys = format!(r#""focusedWorkspaceID": "{WS}", "focusedWorkspaceIDs": null,"#);
        assert_eq!(decode(&with_snapshot_key(&keys)).focus_enabled, Some(true));
    }

    #[test]
    fn a_stored_context_is_checked_for_content() {
        for stored in [
            r#""""#,
            r#""   ""#,
            r#""PR\n517""#,
            r#""PR 517""#,
            r#""PR\t517""#,
            r#""PR517\n""#,
        ] {
            let snapshot = decode(&with_session_key(&format!(
                r#""context": {stored}, "customName": "keep""#
            )));
            let session = &snapshot.workspaces[0].sessions[0];
            assert_eq!(session.context, None, "{stored}");
            assert_eq!(session.custom_name.as_deref(), Some("keep"));
        }
        let oversized = "a".repeat(crate::model::CONTEXT_BYTE_LIMIT + 1);
        let snapshot = decode(&with_session_key(&format!(r#""context": "{oversized}""#)));
        assert_eq!(snapshot.workspaces[0].sessions[0].context, None);
        let snapshot = decode(&with_session_key(r#""context": "  PR #517  ""#));
        assert_eq!(snapshot.workspaces[0].sessions[0].context.as_deref(), Some("PR #517"));
    }

    /// `snapshotWithoutLastSelectedAtDecodesNil`, and the key's place: fractional epoch seconds after `context`,
    /// omitted when unset.
    #[test]
    fn last_selected_at_decodes_none_when_absent_and_writes_after_context() {
        let snapshot = decode(&with_session_key(r#""customName": "keep""#));
        assert_eq!(snapshot.workspaces[0].sessions[0].last_selected_at, None);
        let bare = serde_json::to_string(&SessionSnapshot::new(session(), "/a")).unwrap();
        assert!(!bare.contains("lastSelectedAt"), "{bare}");

        let snapshot = decode(&with_session_key(
            r#""lastSelectedAt": 1700000000.25, "context": "PR #517""#,
        ));
        let stored = &snapshot.workspaces[0].sessions[0];
        assert_eq!(stored.last_selected_at, Some(1_700_000_000.25));
        let text = serde_json::to_string(stored).unwrap();
        let context = text.find("\"context\"").unwrap();
        let selected = text.find("\"lastSelectedAt\":1700000000.25").unwrap();
        assert!(context < selected, "{text}");
    }

    #[test]
    fn removed_and_unknown_keys_are_ignored() {
        let snapshot = decode(&with_snapshot_key(
            r#""statusBarHidden": true, "titleBarHidden": true,"#,
        ));
        assert_eq!(snapshot.workspaces[0].id, ws());
        let snapshot = decode(&with_session_key(r#""hudSpec": {"message": "x"}"#));
        assert_eq!(snapshot.workspaces[0].sessions[0].id, session());
    }

    #[test]
    fn legacy_sessions_decode_with_every_optional_unset() {
        let session: SessionSnapshot = serde_json::from_str(&format!(r#"{{"id":"{SESSION}","cwd":"/tmp"}}"#)).unwrap();
        assert_eq!(session, SessionSnapshot::new(self::session(), "/tmp"));
        let legacy: SessionSnapshot =
            serde_json::from_str(&format!(r#"{{"id":"{SESSION}","cwd":"/tmp","isSplit":true}}"#)).unwrap();
        assert!(legacy.has_any_split());
        assert_eq!((legacy.pane_identity, legacy.split_axis), (None, None));
    }

    /// Upstream's `SnapshotRoundTripTests` leads case: written as Swift writes a `[UUID: String]`, one array of
    /// alternating ids and nonces, absent while no pane led; a value that does not decode drops the leads alone.
    #[test]
    fn a_sessions_leads_round_trip_as_swift_writes_them_and_decode_lossily() {
        let pane = Uuid::parse_str("6F1C0D2E-0000-4000-8000-000000000001").unwrap();
        let mut saved = SessionSnapshot::new(session(), "/a");
        let bare = serde_json::to_value(&saved).unwrap();
        assert!(bare.get("leads").is_none(), "{bare}");
        saved.leads = std::collections::BTreeMap::from([(pane, "n1".to_owned())]);
        let value = serde_json::to_value(&saved).unwrap();
        assert_eq!(
            value["leads"],
            serde_json::json!(["6F1C0D2E-0000-4000-8000-000000000001", "n1"])
        );
        let again: SessionSnapshot = serde_json::from_str(&value.to_string()).unwrap();
        assert_eq!(again.leads, saved.leads);

        let mut broken = value;
        broken["leads"] = serde_json::json!(["not an id", "n1"]);
        let again: SessionSnapshot = serde_json::from_str(&broken.to_string()).unwrap();
        assert!(again.leads.is_empty());
        assert_eq!(again.cwd, "/a", "the rest decodes");
    }

    #[test]
    fn an_empty_restore_command_round_trips_as_empty() {
        let mut session = SessionSnapshot::new(session(), "/a");
        session.restore_command = Some(String::new());
        let text = json::to_foundation_pretty(&session).unwrap();
        let again: SessionSnapshot = serde_json::from_slice(&text).unwrap();
        assert_eq!(again.restore_command.as_deref(), Some(""));
    }

    #[test]
    fn the_store_recovers_an_empty_snapshot_from_any_failure() {
        let dir = tempfile::tempdir().unwrap();
        let store = PersistenceStore::new(dir.path().join("workspaces.json"));
        assert_eq!(store.load(), Snapshot::default());
        assert!(matches!(store.load_checked(), Err(LoadError::Io(_))));
        fs::write(store.path(), "{ not valid json ]").unwrap();
        assert_eq!(store.load(), Snapshot::default());
        assert!(matches!(store.load_checked(), Err(LoadError::Decode(_))));
        fs::write(store.path(), r#"{"version": 2, "workspaces": []}"#).unwrap();
        assert_eq!(store.load(), Snapshot::default());
        assert!(matches!(store.load_checked(), Err(LoadError::VersionMismatch)));
    }

    #[test]
    fn save_load_round_trips_and_creates_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let store = PersistenceStore::new(dir.path().join("does/not/exist/yet.json"));
        let original = Snapshot {
            selected_session_id: Some(session()),
            workspaces: vec![
                WorkspaceSnapshot {
                    root: None,
                    id: ws(),
                    name: "work".to_owned(),
                    sessions: vec![
                        SessionSnapshot {
                            custom_name: Some("build".to_owned()),
                            ..SessionSnapshot::new(session(), "/Users/user/dev/foo")
                        },
                        SessionSnapshot::new(Uuid::new_v4(), "/tmp"),
                    ],
                    collapsed: None,
                    tint: None,
                },
                WorkspaceSnapshot {
                    root: None,
                    id: Uuid::new_v4(),
                    name: "personal".to_owned(),
                    sessions: Vec::new(),
                    collapsed: Some(true),
                    tint: None,
                },
            ],
            ..Snapshot::default()
        };
        store.save(&original).unwrap();
        assert_eq!(store.load(), original);
    }

    #[test]
    fn ids_are_written_upper_case_and_read_in_either_case() {
        let snapshot = decode(&with_snapshot_key("").to_lowercase());
        assert_eq!(snapshot.workspaces[0].id, ws());
        let text = String::from_utf8(json::to_foundation_pretty(&snapshot).unwrap()).unwrap();
        assert!(text.contains(WS) && text.contains(SESSION), "{text}");
    }

    #[test]
    fn the_index_counts_as_absent_unless_valid_current_and_non_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("windows.json");
        assert_eq!(WindowsIndex::load(&path), None);
        let entry = format!(r#"{{"id": "{WS}", "name": "w", "isOpen": true}}"#);
        for (text, valid) in [
            (format!(r#"{{"version": 1, "windows": [{entry}]}}"#), true),
            (format!(r#"{{"version": 2, "windows": [{entry}]}}"#), false),
            (r#"{"version": 1, "windows": []}"#.to_owned(), false),
            (
                format!(r#"{{"version": 1, "frontmost": "x", "windows": [{entry}]}}"#),
                false,
            ),
            ("garbage".to_owned(), false),
        ] {
            fs::write(&path, &text).unwrap();
            assert_eq!(WindowsIndex::load(&path).is_some(), valid, "{text}");
        }
    }
}
