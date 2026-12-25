//! The successful payload of most commands (upstream's `ControlResult` in `ControlProtocol.swift`): every field
//! optional, absent when unset, in upstream's declaration order. Fields join as their commands do; `tree` and
//! `version` keep their own result types.

use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

use crate::events::EventBatch;
use crate::keymap::{ControlHooks, ControlKeymap};
use crate::recent::{ControlRecentItem, ControlRecentOpen};
use crate::request::AgentQuestion;

/// A command's result object.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlResult {
    /// The new or affected id of a mutating command (upper-case UUID).
    #[serde(default)]
    pub id: Option<String>,
    /// `window.resize`: the applied frame width.
    #[serde(default)]
    pub width: Option<i64>,
    /// `window.resize`: the applied frame height.
    #[serde(default)]
    pub height: Option<i64>,
    /// `session.text`/`session.copy`: the text read; `session.search`: the match counter's display text.
    #[serde(default)]
    pub text: Option<String>,
    /// `window.list`.
    #[serde(default)]
    pub windows: Option<Vec<ControlWindowNode>>,
    /// `session.overlay.result`: the overlay program's exit status.
    #[serde(default)]
    pub exit_code: Option<i64>,
    /// `session.search`: libghostty's match count, absent before a query ran.
    #[serde(default)]
    pub count: Option<i64>,
    /// How many things a batch mutation actually changed (`session.close`, `session.move` with several targets).
    #[serde(default)]
    pub affected: Option<i64>,
    /// `theme.set`/`theme.list`: the single theme, absent for ghostty's built-in and while following the appearance.
    #[serde(default)]
    pub theme: Option<String>,
    /// `theme.list`: the bundled theme names.
    #[serde(default)]
    pub themes: Option<Vec<String>>,
    /// `session.resize`: the applied, clamped primary-pane fraction.
    #[serde(default)]
    pub ratio: Option<f64>,
    /// `sidebar.width`: the stored, clamped sidebar width in points.
    #[serde(default)]
    pub sidebar_width: Option<f64>,
    /// The pane a command read or typed into (`left|right|scratch`).
    #[serde(default)]
    pub pane: Option<String>,
    /// `theme.set`/`theme.list`: whether the theme follows the system appearance.
    #[serde(default)]
    pub sync: Option<bool>,
    /// `theme.set`/`theme.list` while following the appearance: the light slot.
    #[serde(default)]
    pub light: Option<String>,
    /// `theme.set`/`theme.list` while following the appearance: the dark slot.
    #[serde(default)]
    pub dark: Option<String>,
    /// `events.read`: a page of the event ring, also on a cursor failure (then the ring's current anchor).
    #[serde(default)]
    pub events: Option<EventBatch>,
    /// `keymap.list`: what `keymap.conf` resolved and what the menu carries.
    #[serde(default)]
    pub keymap: Option<ControlKeymap>,
    /// `hooks.list`: the hooks and their live state.
    #[serde(default)]
    pub hooks: Option<ControlHooks>,
    /// `pick.result`: the current or terminal picker outcome.
    #[serde(default)]
    pub pick: Option<ControlPickResult>,
    /// `ask.result`: the current or terminal dialog outcome.
    #[serde(default)]
    pub ask: Option<ControlAskResult>,
    /// A held `ask.agent`: what the same call's next `ask.agent` passes back.
    #[serde(default)]
    pub token: Option<String>,
    /// `surface.cursor`: the cursor's column.
    #[serde(default)]
    pub cursor: Option<ControlCursor>,
    /// The answer to a command sent with an operation id, and to `catalog.op`.
    #[serde(default)]
    pub receipt: Option<CatalogReceipt>,
    /// `restore.mode`: the restore-mode policy (`live.list` repeats it as its header).
    #[serde(default)]
    pub restore: Option<ControlRestoreStatus>,
    /// `live.list`: the daemons joined against the panes that claim them (upstream's `zmx` key, renamed; read under
    /// that key too, from an agterm peer's `zmx list`).
    #[serde(default, alias = "zmx")]
    pub live: Option<ControlLiveInventory>,
    /// `live.tree`: the attachable sessions, here or on another machine.
    #[serde(default)]
    pub remote: Option<ControlRemoteTree>,
    /// `live.reset`: what was confirmed for the next launch.
    #[serde(default)]
    pub live_reset: Option<ControlLiveResetStatus>,
    /// `session.overlay.open --html|--url`: the page opened, which `session.overlay.result --page` reads back.
    #[serde(default, rename = "pageID")]
    pub page_id: Option<String>,
    /// `session.overlay.result --page`: the page's selector outcome.
    #[serde(default)]
    pub page_outcome: Option<ControlHtmlPageOutcome>,
    /// `session.restart`: the replaced shells.
    #[serde(default)]
    pub restart: Option<ControlRestartReceipt>,
    /// `recent.list`: the Recent Closed entries, newest first.
    #[serde(default)]
    pub recent: Option<Vec<ControlRecentItem>>,
    /// `recent.open`: what it reopened and where.
    #[serde(default)]
    pub recent_open: Option<ControlRecentOpen>,
    /// `session.close --undoable`: whether the close was left undoable; absent for a plain close.
    #[serde(default)]
    pub undoable: Option<bool>,
    /// A companion creation's receipt: the new companion's parent id.
    #[serde(default)]
    pub parent: Option<String>,
    /// `session.close`: every session id it closed, a parent's companions included.
    #[serde(default)]
    pub closed: Option<Vec<String>>,
    /// A single-target `session.close`: the Recent Closed entry it wrote, which `recent.open` takes.
    #[serde(default, rename = "recentID")]
    pub recent_id: Option<String>,
    /// An undoable close: its pending record, which `session.undo` takes while the grace lasts.
    #[serde(default, rename = "undoID")]
    pub undo_id: Option<String>,
    /// `session.companion.page.attach`: the page it handed out, token included. Upstream's `PresentationPage`, whose
    /// Rust type (`ngterm_core::remote::frames::PresentationPage`) lives above this crate, so it travels as its JSON,
    /// as `ControlLiveInventory::live_reset` does.
    #[serde(default)]
    pub companion_page: Option<serde_json::Value>,
    /// `msg.send`: the id shared by every delivered copy.
    #[serde(default, rename = "messageID")]
    pub message_id: Option<String>,
    /// `msg.send`: the recipient addresses that received a copy.
    #[serde(default)]
    pub delivered: Option<Vec<String>>,
    /// `msg.send`: the rejected recipients and their reasons.
    #[serde(default)]
    pub rejected: Option<Vec<MessageRejection>>,
    /// `msg.read`: the oldest messages in the reader's mailbox.
    #[serde(default)]
    pub messages: Option<Vec<BusMessage>>,
    /// `msg.read`: how many pending messages were left out of this batch.
    #[serde(default)]
    pub remaining: Option<usize>,
    /// `msg.ack`/`msg.read --ack`: the removed message ids, empty included.
    #[serde(default)]
    pub acked: Option<Vec<String>>,
    /// `live.attach.group`: the membership discovery and companion attach outcomes.
    #[serde(default)]
    pub remote_group: Option<ControlRemoteGroup>,
    /// `remote.list`: what `remotes.conf` names.
    #[serde(default)]
    pub remotes: Option<ControlRemoteList>,
    /// `agent.get` and `agent.locate` (ngterm's own): the pane's agent record.
    #[serde(default)]
    pub agent: Option<ControlAgent>,
}

/// The entries of `remotes.conf` (upstream's `ControlRemoteList`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlRemoteList {
    pub entries: Vec<ControlRemoteEntry>,
}

/// One entry of [`ControlRemoteList`].
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlRemoteEntry {
    pub destination: String,
    pub label: String,
    /// True for the entry that is this machine; absent otherwise.
    #[serde(default, rename = "self")]
    pub is_self: Option<bool>,
}

/// The agent a pane runs, as its hooks reported it (`agent.get`, ngterm's own): what the Android chat view follows.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlAgent {
    /// `claude`, `codex` or `pi`.
    pub agent: String,
    /// The pane's role now: `left` or `right`.
    pub pane: String,
    /// The conversation's transcript file.
    pub transcript_path: String,
    pub conversation_id: String,
    /// The agent's working directory when the conversation was set, which a transcript not written yet cannot name.
    #[serde(default)]
    pub cwd: Option<String>,
    /// When the conversation was last set (a new transcript or id), epoch seconds; an approval coming or going leaves
    /// it unchanged.
    pub updated_at: f64,
    /// The permission prompt the agent shows now; absent when none is live.
    #[serde(default)]
    pub approval: Option<ControlAgentApproval>,
    /// `agent.locate`: the pane's identity (its `NGTERM_PANE_ID`), which a hook started outside the pane addresses it
    /// by.
    #[serde(default, rename = "paneID")]
    pub pane_id: Option<String>,
}

/// A live permission prompt of [`ControlAgent`].
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlAgentApproval {
    pub tool: String,
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub tool_use_id: Option<String>,
    /// The agent's working directory when it asked.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Claude's `AskUserQuestion`: the questions its picker asks.
    #[serde(default)]
    pub questions: Option<Vec<AgentQuestion>>,
    /// When the hook reported it, epoch seconds.
    pub since: f64,
}

/// The restore-mode policy `restore.mode` reads (upstream's `ControlRestoreStatus`). The modes travel as raw strings,
/// so a client reading a mode a newer app wrote prints it rather than mistaking it for `none`.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRestoreStatus {
    /// What `settings.json` holds, and so what the next launch requests.
    pub configured: String,
    /// What this process requested at launch.
    pub requested_at_launch: String,
    /// What this launch got: `none` when live was requested but unavailable.
    pub active: String,
    /// `configured` differs from `requestedAtLaunch`.
    pub restart_required: bool,
    /// Why live fell back; present only when live was requested and refused.
    #[serde(default)]
    pub unavailable_reason: Option<String>,
}

/// One row of `live.list` (upstream's `ControlZmxEntry`): a daemon, a pane that claims one, or both. State and
/// observation travel as raw strings, so a state a newer app adds fails one field rather than the whole response.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlLiveEntry {
    pub daemon: String,
    /// `claimed`, `orphan`, `unknown`, `conflicted`, `pendingClose` or `foreign`.
    pub state: String,
    /// `running`, `unreadable` or `absent`.
    pub observation: String,
    /// Present only for a daemon observed running.
    #[serde(default)]
    pub clients: Option<u32>,
    #[serde(default, rename = "leaderPID")]
    pub leader_pid: Option<i32>,
    #[serde(default, rename = "windowID")]
    pub window_id: Option<String>,
    /// Absent for an unindexed window, whose name lives only in the index it is missing from.
    #[serde(default)]
    pub window_name: Option<String>,
    /// `open`, `closed` or `unindexed`.
    #[serde(default)]
    pub window_state: Option<String>,
    #[serde(default, rename = "workspaceID")]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub workspace_name: Option<String>,
    #[serde(default, rename = "sessionID")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub session_name: Option<String>,
    /// `left` or `right`.
    #[serde(default)]
    pub pane: Option<String>,
    /// True when the daemon was created before the launch's recorded live-session build change, or runs under a
    /// session server of an older protocol (`LiveSessionRecord::outdated_server`); omitted otherwise.
    #[serde(default)]
    pub outdated: Option<bool>,
}

/// The kind of app on the far side of a remote session: another ngterm, or upstream agterm, whose sessions an ngterm
/// viewer attaches too, with fewer features.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemotePeer {
    #[default]
    Ngterm,
    Agterm,
}

impl RemotePeer {
    /// The peer's name as the wire, the CLI and the UI spell it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Ngterm => "ngterm",
            Self::Agterm => "agterm",
        }
    }
}

/// What a caller on another machine needs to reach these daemons (upstream's `ControlZmxEndpoint`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlLiveEndpoint {
    /// The private clipboard attach protocol supported by this executable; absent on older origins.
    #[serde(default)]
    pub attach_bridge: Option<u32>,
    /// The live-session executable this instance runs.
    pub executable: String,
    /// The socket directory its daemons live under.
    pub socket_directory: String,
    /// The app that answered, stamped by the viewer that read the listing; absent for ngterm, which an origin never
    /// reports about itself.
    #[serde(default)]
    pub peer: Option<RemotePeer>,
}

impl ControlLiveEndpoint {
    /// The app behind this endpoint.
    #[must_use]
    pub fn peer(&self) -> RemotePeer {
        self.peer.unwrap_or_default()
    }
}

/// One pane of an attachable session (upstream's `ControlRemotePane`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRemotePane {
    /// `left` or `right`, the local pane vocabulary.
    pub pane: String,
    pub daemon: String,
    /// The argv the far side reports running in this pane; absent for a plain idle shell.
    #[serde(default)]
    pub foreground: Option<Vec<String>>,
}

/// A parent's companion membership entry, whether or not that row is attachable (upstream's `ControlRemoteMember`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlRemoteMember {
    pub id: String,
    pub name: String,
}

/// A session whose every pane resolves to a live daemon (upstream's `ControlRemoteSession`); one whose panes did not
/// all resolve is absent rather than partial.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRemoteSession {
    pub id: String,
    pub name: String,
    #[serde(rename = "windowID")]
    pub window_id: String,
    pub window_name: String,
    #[serde(rename = "workspaceID")]
    pub workspace_id: String,
    pub workspace_name: String,
    /// True for a session among the far side's top-level sessions; omitted otherwise and from an older origin.
    #[serde(default)]
    pub workspace_root: Option<bool>,
    /// The far side's own note of what the session is for.
    #[serde(default)]
    pub context: Option<String>,
    pub cwd: String,
    /// The divider direction, present only for a session with a split.
    #[serde(default)]
    pub split_axis: Option<String>,
    pub panes: Vec<ControlRemotePane>,
    /// The far node's agent status, omitted for an idle session and from an origin that predates it.
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub status_color: Option<String>,
    #[serde(default)]
    pub status_shape: Option<String>,
    /// The far side's parent session of a companion, omitted for a top-level session.
    #[serde(default)]
    pub parent: Option<String>,
    /// `page` for a page companion, which has no panes and attaches only under its parent's row.
    #[serde(default)]
    pub content: Option<String>,
    /// Complete sidebar-ordered membership on parent rows; absent on companions or origins predating groups.
    #[serde(default)]
    pub companions: Option<Vec<ControlRemoteMember>>,
}

impl ControlRemoteSession {
    /// Where the session lives on the far side: `window/workspace`, the window alone for a top-level session
    /// (upstream's `placeLabel`).
    #[must_use]
    pub fn place_label(&self) -> String {
        if self.workspace_root == Some(true) {
            self.window_name.clone()
        } else {
            format!("{}/{}", self.window_name, self.workspace_name)
        }
    }
}

/// `live.tree [HOST]` (upstream's `ControlRemoteTree`): every open window's attachable sessions and the one endpoint
/// they attach through.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlRemoteTree {
    /// The ssh destination the requesting app was given, stamped on after decoding; absent from the local form.
    #[serde(default)]
    pub host: Option<String>,
    pub endpoint: ControlLiveEndpoint,
    pub sessions: Vec<ControlRemoteSession>,
    /// The presentation protocol version this app speaks; absent from an app that predates the stream.
    #[serde(default)]
    pub presentation: Option<i64>,
    /// True from a headless origin (`ngterm-headless`), which has no screen of its own to show what its presenter
    /// refuses; absent from an app with windows.
    #[serde(default)]
    pub headless: Option<bool>,
    /// What the other app on the same host offers, when the host runs both and its listing pinned neither: agterm's
    /// sessions beside ngterm's, with the endpoint they attach through. Absent from an origin's own answer.
    #[serde(default)]
    pub beside: Option<Box<ControlRemoteTree>>,
    /// The app the host has that this listing went on without, as it failed or did not answer in time: its sessions
    /// are not listed here and are not known to have ended. Absent from an origin's own answer.
    #[serde(default)]
    pub skipped: Option<RemotePeer>,
    /// The restore mode of an agterm that listed no session, asked only then: outside Live sessions mode it has no
    /// session a viewer can attach. Absent from an origin's own answer.
    #[serde(default)]
    pub restore: Option<ControlRestoreStatus>,
}

impl ControlRemoteTree {
    /// This answer with the ssh destination the requesting app was given (upstream's `stamped(host:)`), the other
    /// app's beside it too.
    #[must_use]
    pub fn stamped(self, host: &str) -> Self {
        Self {
            host: Some(host.to_owned()),
            beside: self.beside.map(|beside| Box::new(beside.stamped(host))),
            ..self
        }
    }

    /// Each app's answer: this one, then the one beside it.
    pub fn apps(&self) -> impl Iterator<Item = &Self> {
        std::iter::successors(Some(self), |tree| tree.beside.as_deref())
    }

    /// The answer of the app that lists `session`; this one when neither does, as the caller's own check then reads
    /// it.
    #[must_use]
    pub fn listing(&self, session: &str) -> &Self {
        self.apps()
            .find(|tree| tree.sessions.iter().any(|listed| listed.id == session))
            .unwrap_or(self)
    }
}

/// `live.list` (upstream's `ControlZmxInventory`): the restore status as the header, then one row per daemon and per
/// pane expecting one.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlLiveInventory {
    pub restore: ControlRestoreStatus,
    pub inventory_complete: bool,
    #[serde(default)]
    pub endpoint: Option<ControlLiveEndpoint>,
    /// The Live sessions reset read-back the tree carries too; omitted while nothing is pending and no launch
    /// consumed a marker.
    #[serde(default)]
    pub live_reset: Option<serde_json::Value>,
    pub entries: Vec<ControlLiveEntry>,
}

/// `live.reset`'s acknowledgement (upstream's `ControlLiveResetStatus`): what was confirmed for the next launch.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlLiveResetStatus {
    pub sessions: u32,
    pub panes: u32,
    pub pending: bool,
    /// How many of `sessions` predate the recorded live-session build change or run under a session server of an
    /// older protocol (`LiveSessionRecord::outdated_server`); omitted when none.
    #[serde(default)]
    pub outdated: Option<u32>,
    /// How many of `sessions` run under a session server of an earlier login; omitted when none.
    #[serde(default)]
    pub stale_host: Option<u32>,
}

/// What a successful `session.restart` proves: the pane's shell was replaced (upstream's `ControlRestartReceipt`). The
/// pids are the pane's root shells, not the program the caller's line starts.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRestartReceipt {
    /// The pane's stable token.
    #[serde(rename = "paneID")]
    pub pane_id: String,
    pub old_pid: i32,
    pub new_pid: i32,
    /// The foreground program a restart without a command asked the new shell to run; absent when the caller named
    /// the line. What was requested, not proof the program started.
    #[serde(default)]
    pub replayed_argv: Option<Vec<String>>,
}

impl ControlResult {
    /// `{"id": id}`.
    #[must_use]
    pub fn id(id: impl Into<String>) -> Self {
        Self {
            id: Some(id.into()),
            ..Self::default()
        }
    }

    /// `{"affected": n}`.
    #[must_use]
    pub fn affected(affected: i64) -> Self {
        Self {
            affected: Some(affected),
            ..Self::default()
        }
    }

    /// `{"count": n}`: a reload's diagnostic count.
    #[must_use]
    pub fn count(count: i64) -> Self {
        Self {
            count: Some(count),
            ..Self::default()
        }
    }

    /// `{"keymap": {...}}`.
    #[must_use]
    pub fn keymap(keymap: ControlKeymap) -> Self {
        Self {
            keymap: Some(keymap),
            ..Self::default()
        }
    }

    /// `{"hooks": {...}}`.
    #[must_use]
    pub fn hooks(hooks: ControlHooks) -> Self {
        Self {
            hooks: Some(hooks),
            ..Self::default()
        }
    }

    /// `{"events": {...}}`.
    #[must_use]
    pub fn events(events: EventBatch) -> Self {
        Self {
            events: Some(events),
            ..Self::default()
        }
    }

    /// `{"id": id, "width": width, "height": height}`: a window's applied size.
    #[must_use]
    pub fn sized(id: impl Into<String>, width: i64, height: i64) -> Self {
        Self {
            id: Some(id.into()),
            width: Some(width),
            height: Some(height),
            ..Self::default()
        }
    }

    /// `{"text": text}`.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            ..Self::default()
        }
    }

    /// `{"sidebarWidth": width}`.
    #[must_use]
    pub fn sidebar_width(width: f64) -> Self {
        Self {
            sidebar_width: Some(width),
            ..Self::default()
        }
    }

    /// `{"windows": [...]}`.
    #[must_use]
    pub fn windows(windows: Vec<ControlWindowNode>) -> Self {
        Self {
            windows: Some(windows),
            ..Self::default()
        }
    }
}

/// The state or terminal outcome `pick.result` reports (upstream's `ControlPickOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlPickOutcome {
    Pending,
    Picked,
    Custom,
    Cancelled,
}

/// `pick.result`'s nested payload (upstream's `ControlPickResult`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlPickResult {
    pub result: ControlPickOutcome,
    /// The picked item's id; absent for a custom answer and without an answer.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    /// The picked item's zero-based position in the caller's order.
    #[serde(default)]
    pub index: Option<i64>,
    /// The typed text of a custom answer.
    #[serde(default)]
    pub query: Option<String>,
}

impl ControlPickResult {
    /// A result carrying only its outcome.
    #[must_use]
    pub fn outcome(result: ControlPickOutcome) -> Self {
        Self {
            result,
            id: None,
            label: None,
            index: None,
            query: None,
        }
    }
}

/// The state or terminal outcome `ask.result` reports (upstream's `ControlAskOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlAskOutcome {
    /// The dialog awaits an answer.
    Pending,
    /// The dialog resolved to a caller-provided button.
    Answered,
    /// The user dismissed the dialog (Esc, Ctrl+W).
    Escaped,
    /// The dialog was cancelled administratively.
    Cancelled,
}

/// `ask.result`'s nested payload (upstream's `ControlAskResult`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlAskResult {
    pub result: ControlAskOutcome,
    /// The answered button's id; absent without a button answer.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    /// The answered button's zero-based position in the caller's order.
    #[serde(default)]
    pub index: Option<i64>,
    /// Why a cancelled dialog ended, absent for an ordinary cancel.
    #[serde(default)]
    pub reason: Option<String>,
    /// On an answer, an input ask's field text, or a choice list's selected free-form row text; whitespace and
    /// newlines kept.
    #[serde(default)]
    pub text: Option<String>,
    /// On an answer, a choice ask's checked ids in the caller's order: a radio list's one, or none when its
    /// free-form row answers through `text`.
    #[serde(default)]
    pub selected: Option<Vec<String>>,
}

impl ControlAskResult {
    /// A result carrying only its outcome.
    #[must_use]
    pub fn outcome(result: ControlAskOutcome) -> Self {
        Self {
            result,
            id: None,
            label: None,
            index: None,
            reason: None,
            text: None,
            selected: None,
        }
    }
}

/// Where a page stands as a selector (upstream's `ControlHtmlPageOutcomeState`): still open, answered, or closed
/// without an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlHtmlPageOutcomeState {
    Pending,
    Submitted,
    Dismissed,
}

/// `session.overlay.result --page`'s payload (upstream's `ControlHtmlPageOutcome`); `value` only for a submitted page,
/// and it may be empty.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlHtmlPageOutcome {
    #[serde(rename = "pageID")]
    pub page_id: String,
    pub outcome: ControlHtmlPageOutcomeState,
    #[serde(default)]
    pub value: Option<String>,
}

/// A surface's cursor position (upstream's `ControlCursor`): the column only, zero-based from the grid's left edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlCursor {
    pub column: i64,
}

/// An open window's on-screen frame, in the coordinates `window.move`/`window.resize` take (upstream's
/// `ControlWindowFrame`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlWindowFrame {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    pub display: i64,
}

/// A window as `window.list` projects it (upstream's `ControlWindowNode`). The live fields are absent for a closed
/// window.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlWindowNode {
    pub id: String,
    pub name: String,
    /// Whether its on-screen window is up.
    pub open: bool,
    /// Whether it is the frontmost window.
    pub active: bool,
    /// The auto-follow timeout; absent while the feature is off.
    #[serde(default)]
    pub auto_follow_ms: Option<i64>,
    #[serde(default)]
    pub sidebar_visible: Option<bool>,
    #[serde(default)]
    pub geometry: Option<ControlWindowFrame>,
    #[serde(default)]
    pub fullscreen: Option<bool>,
    #[serde(default)]
    pub zoomed: Option<bool>,
    #[serde(default)]
    pub minimized: Option<bool>,
    /// The server a remote window mirrors; its `state` is absent for a closed window, which has no stream.
    #[serde(default)]
    pub remote: Option<ControlRemoteWindow>,
    /// How many viewers mirror this window as a remote window; absent at none.
    #[serde(default)]
    pub catalog_viewers: Option<i64>,
}

/// What became of an operation the headless server ran under an id (upstream's `CatalogReceipt`). The outcome
/// travels as a raw string (`applied`, `noop`, `refused`, `fenced`, `unknown`), so one a newer server adds still
/// prints.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogReceipt {
    #[serde(rename = "opID")]
    pub op_id: String,
    pub epoch: String,
    pub outcome: String,
    /// The revision an applied operation's changes reached.
    #[serde(default)]
    pub rev: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
}

impl CatalogReceipt {
    /// Whether `op_id` is 1 to 128 ASCII letters, digits, `.`, `_`, `:` and `-` (upstream's `isValidOpID`), so an id
    /// echoed in an error cannot carry a control sequence.
    #[must_use]
    pub fn is_valid_op_id(op_id: &str) -> bool {
        (1..=128).contains(&op_id.len())
            && op_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
    }
}

/// What an origin serving a catalog advertises (upstream's `CatalogVersions`): `ngterm-headless` as `versions`, a
/// desktop app as `macCatalog`.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogVersions {
    pub server: String,
    pub protocol: i64,
    pub catalog: i64,
    /// Whether a desktop app runs Live sessions, which serving its windows needs; `ngterm-headless` leaves it out.
    #[serde(default)]
    pub live: Option<bool>,
    /// Set by an origin whose activity catalog says when each status took its value; `None` predates it.
    #[serde(default, rename = "statusSince")]
    pub status_since: Option<bool>,
    /// Set by a desktop app that serves every window's catalog on one stream; `None` predates it.
    #[serde(default)]
    pub windows: Option<bool>,
}

/// The server a remote window mirrors and its connection (upstream's `ControlRemoteWindow`). `state` is `connecting`,
/// `connected`, `disconnected` or `refused`, the last two with a `reason`.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRemoteWindow {
    pub host: String,
    #[serde(default, rename = "catalogID")]
    pub catalog_id: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub detached_sessions: Option<Vec<String>>,
    #[serde(default)]
    pub detached_workspaces: Option<Vec<String>>,
    #[serde(default)]
    pub operations: Option<Vec<ControlRemoteOperation>>,
    /// `mac` once the host advertised a desktop app's catalog (upstream's wire value); absent for `ngterm-headless`
    /// and before an answer.
    #[serde(default)]
    pub origin: Option<String>,
    /// The desktop host's window this window shows; absent for `ngterm-headless`.
    #[serde(default)]
    pub origin_window: Option<String>,
}

/// A remote window's operation on its way to the server (`pending`) or with an outcome it could not learn
/// (`unknown`); upstream's `ControlRemoteOperation`.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlRemoteOperation {
    pub id: String,
    pub action: String,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    pub state: String,
}

/// A message queued in a pane's mailbox (upstream's `BusMessage` in `MessageBus.swift`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BusMessage {
    pub id: String,
    #[serde(default)]
    pub from: Option<String>,
    pub to: String,
    pub ts: f64,
    pub body: String,
}

/// A recipient a send could not reach (upstream's `MessageRejection` in `MessageBus.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRejection {
    pub address: String,
    pub reason: MessageRejectionReason,
    /// Why beyond `reason` (`remote session`), omitted with nothing to add. A field rather than a new reason, so a
    /// client that predates it still decodes the whole reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// A failed recipient's reason (upstream's `MessageRejection.Reason` in `MessageBus.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageRejectionReason {
    #[serde(rename = "mailbox full")]
    MailboxFull,
    #[serde(rename = "unknown pane")]
    UnknownPane,
}

/// `live.attach.group`'s receipt (upstream's `ControlRemoteGroup` in `ControlPayloads.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRemoteGroup {
    pub membership_known: bool,
    pub companions: Vec<ControlRemoteGroupMember>,
}

/// One companion's attach outcome (upstream's `ControlRemoteGroupMember` in `ControlPayloads.swift`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlRemoteGroupMember {
    pub origin: String,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_agterm_peers_inventory_reads_under_its_zmx_key_and_its_peer_only_when_stamped() {
        let agterm: ControlResult = serde_json::from_value(json!({"zmx": {
            "restore": {"configured": "live", "requestedAtLaunch": "live", "active": "live", "restartRequired": false},
            "inventoryComplete": true, "entries": []}}))
        .unwrap();
        assert!(agterm.live.is_some_and(|inventory| inventory.inventory_complete));
        let endpoint: ControlLiveEndpoint =
            serde_json::from_value(json!({"executable": "/zmx", "socketDirectory": "/tmp/z"})).unwrap();
        assert_eq!(endpoint.peer(), RemotePeer::Ngterm);
        assert_eq!(
            serde_json::to_value(&endpoint).unwrap(),
            json!({"executable": "/zmx", "socketDirectory": "/tmp/z"})
        );
        let stamped = ControlLiveEndpoint {
            peer: Some(RemotePeer::Agterm),
            ..endpoint
        };
        assert_eq!(serde_json::to_value(&stamped).unwrap()["peer"], "agterm");
        assert_eq!(stamped.peer().name(), "agterm");
    }

    #[test]
    fn a_tree_with_another_apps_beside_it_names_the_app_that_lists_a_session() {
        let app = |executable: &str, session: &str| -> ControlRemoteTree {
            serde_json::from_value(serde_json::json!({
                "endpoint": {"executable": executable, "socketDirectory": "/t"},
                "sessions": [{
                    "id": session, "name": session, "windowID": "w", "windowName": "main", "workspaceID": "ws",
                    "workspaceName": "work", "cwd": "/repo", "panes": []
                }],
            }))
            .unwrap()
        };
        let alone = app("/own", "N1");
        assert_eq!(alone.apps().count(), 1);
        assert!(!serde_json::to_string(&alone).unwrap().contains("beside"));
        let both = ControlRemoteTree {
            beside: Some(Box::new(app("/theirs", "A1"))),
            ..alone
        }
        .stamped("studio");
        let executables: Vec<&str> = both.apps().map(|tree| tree.endpoint.executable.as_str()).collect();
        assert_eq!(executables, ["/own", "/theirs"]);
        assert!(both.apps().all(|tree| tree.host.as_deref() == Some("studio")));
        assert_eq!(both.listing("A1").endpoint.executable, "/theirs");
        assert_eq!(both.listing("N1").endpoint.executable, "/own");
        assert_eq!(both.listing("gone").endpoint.executable, "/own");
        let wire = serde_json::to_value(&both).unwrap();
        assert_eq!(wire["beside"]["sessions"][0]["id"], "A1");
        assert_eq!(serde_json::from_value::<ControlRemoteTree>(wire).unwrap(), both);
        let partial = ControlRemoteTree {
            skipped: Some(RemotePeer::Agterm),
            ..app("/own", "N1")
        };
        let wire = serde_json::to_value(&partial).unwrap();
        assert_eq!(wire["skipped"], "agterm");
        assert_eq!(serde_json::from_value::<ControlRemoteTree>(wire).unwrap(), partial);
        assert!(
            serde_json::to_value(app("/own", "N1"))
                .unwrap()
                .get("skipped")
                .is_none()
        );
    }

    #[test]
    fn a_tree_carries_the_restore_mode_of_an_agterm_that_listed_nothing() {
        let tree: ControlRemoteTree = serde_json::from_value(json!({
            "endpoint": {"executable": "/zmx", "socketDirectory": "/t", "peer": "agterm"},
            "sessions": [],
        }))
        .unwrap();
        assert!(serde_json::to_value(&tree).unwrap().get("restore").is_none());
        let restore: ControlRestoreStatus = serde_json::from_value(json!({
            "configured": "none", "requestedAtLaunch": "none", "active": "none", "restartRequired": false
        }))
        .unwrap();
        let unlisted = ControlRemoteTree {
            restore: Some(restore),
            ..tree
        };
        let wire = serde_json::to_value(&unlisted).unwrap();
        assert_eq!(wire["restore"]["active"], "none");
        assert_eq!(serde_json::from_value::<ControlRemoteTree>(wire).unwrap(), unlisted);
    }

    #[test]
    fn a_held_question_returns_its_token_after_the_ask() {
        let result = ControlResult {
            ask: Some(ControlAskResult::outcome(ControlAskOutcome::Escaped)),
            token: Some("T".to_owned()),
            cursor: Some(ControlCursor { column: 3 }),
            ..ControlResult::default()
        };
        let text = serde_json::to_string(&result).unwrap();
        assert_eq!(
            text,
            r#"{"ask":{"result":"escaped"},"token":"T","cursor":{"column":3}}"#
        );
        assert_eq!(serde_json::from_str::<ControlResult>(&text).unwrap(), result);
    }

    #[test]
    fn a_remote_list_marks_only_the_entry_that_is_this_machine() {
        let wire = json!({"remotes": {"entries": [
            {"destination": "studio", "label": "Studio", "self": true},
            {"destination": "dev@box", "label": "box"}
        ]}});
        let result: ControlResult = serde_json::from_value(wire.clone()).unwrap();
        let entries = &result.remotes.as_ref().unwrap().entries;
        assert_eq!((entries[0].is_self, entries[1].is_self), (Some(true), None));
        assert_eq!(serde_json::to_value(&result).unwrap(), wire);
    }

    #[test]
    fn pick_and_ask_outcomes_nest_with_their_fields_in_upstreams_order() {
        let result = ControlResult {
            pick: Some(ControlPickResult {
                id: Some("b".into()),
                label: Some("Beta".into()),
                index: Some(1),
                ..ControlPickResult::outcome(ControlPickOutcome::Picked)
            }),
            ..ControlResult::default()
        };
        assert_eq!(
            serde_json::to_string(&result).unwrap(),
            r#"{"pick":{"result":"picked","id":"b","label":"Beta","index":1}}"#
        );
        let ask = ControlResult {
            ask: Some(ControlAskResult::outcome(ControlAskOutcome::Escaped)),
            ..ControlResult::default()
        };
        assert_eq!(serde_json::to_string(&ask).unwrap(), r#"{"ask":{"result":"escaped"}}"#);
        let decoded: ControlResult =
            serde_json::from_str(r#"{"ask":{"result":"cancelled","reason":"presentation-lost"}}"#).unwrap();
        assert_eq!(
            decoded.ask.and_then(|ask| ask.reason).as_deref(),
            Some("presentation-lost")
        );
    }

    /// Upstream's `AskTests.aPlainResultEncodesWithoutFormFields`.
    #[test]
    fn a_plain_ask_result_encodes_without_form_fields() {
        let plain = ControlAskResult {
            id: Some("ok".into()),
            label: Some("OK".into()),
            index: Some(0),
            ..ControlAskResult::outcome(ControlAskOutcome::Answered)
        };
        assert_eq!(
            serde_json::to_string(&plain).unwrap(),
            r#"{"result":"answered","id":"ok","label":"OK","index":0}"#
        );
    }

    /// Upstream's `AskTests.formResultsRoundTrip`, with the fields after `reason` in upstream's order.
    #[test]
    fn form_ask_results_round_trip() {
        let answered = |text: Option<&str>, selected: Option<Vec<String>>| ControlAskResult {
            id: Some("ok".into()),
            label: Some("OK".into()),
            index: Some(0),
            text: text.map(str::to_owned),
            selected,
            ..ControlAskResult::outcome(ControlAskOutcome::Answered)
        };
        for result in [
            answered(Some("a \"q\"\n\\"), None),
            answered(None, Some(Vec::new())),
            answered(Some(" mine "), Some(vec!["a".into()])),
        ] {
            let wire = serde_json::to_string(&result).unwrap();
            assert_eq!(
                serde_json::from_str::<ControlAskResult>(&wire).unwrap(),
                result,
                "{wire}"
            );
        }
        assert_eq!(
            serde_json::to_string(&answered(Some("t"), Some(vec!["a".into()]))).unwrap(),
            r#"{"result":"answered","id":"ok","label":"OK","index":0,"text":"t","selected":["a"]}"#
        );
    }

    #[test]
    fn theme_fields_keep_upstreams_order() {
        let result = ControlResult {
            sidebar_width: Some(200.0),
            dark: Some("Nord".to_owned()),
            light: Some("Dracula".to_owned()),
            sync: Some(true),
            themes: Some(vec!["Dracula".to_owned(), "Nord".to_owned()]),
            theme: Some("Nord".to_owned()),
            ..ControlResult::default()
        };
        assert_eq!(
            serde_json::to_string(&result).unwrap(),
            r#"{"theme":"Nord","themes":["Dracula","Nord"],"sidebarWidth":200.0,"sync":true,"light":"Dracula","dark":"Nord"}"#
        );
    }

    #[test]
    fn unset_fields_are_absent() {
        assert_eq!(
            serde_json::to_value(ControlResult::id("A")).unwrap(),
            json!({"id": "A"})
        );
        assert_eq!(
            serde_json::to_value(ControlResult::affected(0)).unwrap(),
            json!({"affected": 0})
        );
        assert_eq!(serde_json::to_value(ControlResult::default()).unwrap(), json!({}));
        assert_eq!(
            serde_json::to_string(&ControlResult::sized("A", 900, 600)).unwrap(),
            r#"{"id":"A","width":900,"height":600}"#
        );
    }

    #[test]
    fn a_window_node_keeps_upstreams_field_order() {
        let node = ControlWindowNode {
            id: "W".to_owned(),
            name: "window 1".to_owned(),
            open: true,
            active: true,
            auto_follow_ms: None,
            sidebar_visible: Some(true),
            geometry: None,
            fullscreen: Some(false),
            zoomed: Some(false),
            minimized: Some(false),
            remote: None,
            catalog_viewers: None,
        };
        let text = serde_json::to_string(&ControlResult::windows(vec![node.clone()])).unwrap();
        assert_eq!(
            text,
            r#"{"windows":[{"id":"W","name":"window 1","open":true,"active":true,"sidebarVisible":true,"fullscreen":false,"zoomed":false,"minimized":false}]}"#
        );
        let closed: ControlWindowNode =
            serde_json::from_value(json!({"id": "W", "name": "w", "open": false, "active": false})).unwrap();
        assert_eq!(closed.sidebar_visible, None);
        let back: ControlResult = serde_json::from_str(&text).unwrap();
        assert_eq!(back.windows, Some(vec![node]));
    }

    /// Upstream's order: a window's `remote` rides before its `catalogViewers`, its `origin` and `originWindow` last, a
    /// result's `receipt` before `restore`; each absent when unset.
    #[test]
    fn a_remote_window_and_a_receipt_keep_upstreams_order() {
        let remote = ControlRemoteWindow {
            host: "box".to_owned(),
            catalog_id: Some("C".to_owned()),
            state: Some("disconnected".to_owned()),
            reason: Some("gone".to_owned()),
            detached_sessions: Some(vec!["S".to_owned()]),
            detached_workspaces: Some(vec!["W".to_owned()]),
            operations: Some(vec![ControlRemoteOperation {
                id: "op".to_owned(),
                action: "Close".to_owned(),
                session: Some("S".to_owned()),
                workspace: None,
                state: "pending".to_owned(),
            }]),
            origin: Some("mac".to_owned()),
            origin_window: Some("O".to_owned()),
        };
        let node = ControlWindowNode {
            id: "W".to_owned(),
            name: "w".to_owned(),
            open: true,
            active: false,
            auto_follow_ms: None,
            sidebar_visible: None,
            geometry: None,
            fullscreen: None,
            zoomed: None,
            minimized: Some(false),
            remote: Some(remote.clone()),
            catalog_viewers: Some(1),
        };
        let text = serde_json::to_string(&node).unwrap();
        assert_eq!(
            text,
            concat!(
                r#"{"id":"W","name":"w","open":true,"active":false,"minimized":false,"remote":{"host":"box","#,
                r#""catalogID":"C","state":"disconnected","reason":"gone","detachedSessions":["S"],"#,
                r#""detachedWorkspaces":["W"],"operations":[{"id":"op","action":"Close","session":"S","#,
                r#""state":"pending"}],"origin":"mac","originWindow":"O"},"catalogViewers":1}"#
            )
        );
        assert_eq!(serde_json::from_str::<ControlWindowNode>(&text).unwrap(), node);
        let closed: ControlRemoteWindow = serde_json::from_value(json!({"host": "box"})).unwrap();
        assert_eq!(serde_json::to_value(&closed).unwrap(), json!({"host": "box"}));

        let result = ControlResult {
            id: Some("S".to_owned()),
            receipt: Some(CatalogReceipt {
                op_id: "op".to_owned(),
                epoch: "E".to_owned(),
                outcome: "applied".to_owned(),
                rev: Some(7),
                error: None,
            }),
            restore: Some(ControlRestoreStatus {
                configured: "live".to_owned(),
                requested_at_launch: "live".to_owned(),
                active: "live".to_owned(),
                restart_required: false,
                unavailable_reason: None,
            }),
            ..ControlResult::default()
        };
        let text = serde_json::to_string(&result).unwrap();
        assert!(
            text.starts_with(
                r#"{"id":"S","receipt":{"opID":"op","epoch":"E","outcome":"applied","rev":7},"restore":{"#
            ),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<ControlResult>(&text).unwrap(), result);
        assert!(
            !serde_json::to_string(&ControlResult::id("S"))
                .unwrap()
                .contains("receipt")
        );
    }

    /// Upstream's `CatalogReceipt.isValidOpID` cases.
    #[test]
    fn an_operation_id_is_short_plain_ascii() {
        for good in ["a", "A-1", "a.b_c:d-9", &"z".repeat(128)] {
            assert!(CatalogReceipt::is_valid_op_id(good), "{good}");
        }
        for bad in ["", "a b", "a/b", "é", "a\u{1b}[0m", &"z".repeat(129)] {
            assert!(!CatalogReceipt::is_valid_op_id(bad), "{bad:?}");
        }
    }

    /// The close and companion receipts ride after `recentOpen` in upstream's order, each absent when unset.
    #[test]
    fn close_and_companion_fields_keep_upstreams_order_and_are_absent_when_unset() {
        let result = ControlResult {
            id: Some("C".to_owned()),
            affected: Some(2),
            companion_page: Some(json!({"page": "p", "token": "t"})),
            closed: Some(vec!["C".to_owned(), "K".to_owned()]),
            parent: Some("P".to_owned()),
            undoable: Some(true),
            recent_id: Some("R".to_owned()),
            undo_id: Some("U".to_owned()),
            ..ControlResult::default()
        };
        let text = serde_json::to_string(&result).unwrap();
        assert_eq!(
            text,
            r#"{"id":"C","affected":2,"undoable":true,"parent":"P","closed":["C","K"],"recentID":"R","undoID":"U","companionPage":{"page":"p","token":"t"}}"#
        );
        assert_eq!(serde_json::from_str::<ControlResult>(&text).unwrap(), result);
        let plain = serde_json::to_string(&ControlResult::affected(1)).unwrap();
        for key in ["undoable", "parent", "closed", "recentID", "undoID", "companionPage"] {
            assert!(!plain.contains(key), "{plain}");
        }
        let not_undoable = ControlResult {
            undoable: Some(false),
            ..ControlResult::affected(1)
        };
        assert_eq!(
            serde_json::to_string(&not_undoable).unwrap(),
            r#"{"affected":1,"undoable":false}"#
        );
    }

    /// Upstream's `SessionRestartTests`: the receipt rides last, with upstream's key spellings.
    #[test]
    fn a_restart_receipt_round_trips_and_a_replay_carries_its_argv() {
        let receipt = ControlRestartReceipt {
            pane_id: "token".to_owned(),
            old_pid: 11,
            new_pid: 22,
            replayed_argv: None,
        };
        let result = ControlResult {
            id: Some("9f3c".to_owned()),
            text: Some("restarted".to_owned()),
            pane: Some("right".to_owned()),
            restart: Some(receipt.clone()),
            ..ControlResult::default()
        };
        assert_eq!(
            serde_json::to_string(&result).unwrap(),
            r#"{"id":"9f3c","text":"restarted","pane":"right","restart":{"paneID":"token","oldPid":11,"newPid":22}}"#
        );
        let back: ControlResult = serde_json::from_value(serde_json::to_value(&result).unwrap()).unwrap();
        assert_eq!(back.restart, Some(receipt));
        assert!(
            !serde_json::to_string(&ControlResult::id("9f3c"))
                .unwrap()
                .contains("restart")
        );

        let replayed = ControlRestartReceipt {
            pane_id: "token".to_owned(),
            old_pid: 11,
            new_pid: 22,
            replayed_argv: Some(vec!["sh".into(), "-c".into(), "a b".into(), String::new()]),
        };
        let text = serde_json::to_string(&replayed).unwrap();
        assert!(text.ends_with(r#""replayedArgv":["sh","-c","a b",""]}"#), "{text}");
        assert_eq!(serde_json::from_str::<ControlRestartReceipt>(&text).unwrap(), replayed);
        let old: ControlRestartReceipt = serde_json::from_str(r#"{"paneID":"token","oldPid":11,"newPid":22}"#).unwrap();
        assert_eq!(old.replayed_argv, None);
    }
}
