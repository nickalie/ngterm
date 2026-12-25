//! The catalog stream's wire (upstream's `CatalogFrames.swift`): the catalog's shape, its changes, and one
//! newline-delimited JSON frame per line under the presentation stream's frame cap. An oversized snapshot travels as
//! base64 chunks that apply only at their commit.

use base64::Engine as _;
use ngterm_proto::{CatalogVersions, ControlLiveEndpoint, ControlRecentItem};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use serde_with::skip_serializing_none;
use uuid::Uuid;

use crate::model::{AgentStatus, SidebarTint, TintPart, TintParts, TintValue};
use crate::persist::upper;
pub use crate::remote::frames::FrameError;
use crate::remote::frames::{MAX_FRAME_BYTES, PresentationAsk, PresentationPane, status_wire};

/// The catalog stream's version (upstream's `CatalogCodec.version`).
pub const VERSION: i64 = ngterm_proto::CATALOG_VERSION;
/// Raw snapshot bytes per chunk: base64 grows them by a third and still leaves room under the frame cap.
pub const CHUNK_BYTES: usize = 128 * 1024;

/// `ended` for a session whose panes are all gone without their shell exiting; it stays in the catalog until closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lifecycle {
    Live,
    Ended,
}

/// One daemon-backed pane: its stable identity, the live session carrying it and how to reach it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogPane {
    #[serde(serialize_with = "upper::uuid")]
    pub identity: Uuid,
    pub daemon: String,
    pub endpoint: ControlLiveEndpoint,
    /// The pane's unacked mail on the server, omitted at none and by a server that predates it.
    #[serde(rename = "pendingMessages", default, skip_serializing_if = "Option::is_none")]
    pub pending_messages: Option<usize>,
    /// Marks a desktop origin's pane whose live session is not running, listed so the row keeps its pane roles; the
    /// viewer shows it ended and never attaches it. `ngterm-headless` never sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<bool>,
}

/// A session's scratch on the server: its live session, attached like a pane, and whether it is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogScratch {
    pub pane: CatalogPane,
    pub shown: bool,
}

/// A page row's page: `file` or `url`, its identity text, and the server's live endpoint, which names the server for
/// the row's binding as a pane's endpoint does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogPage {
    pub kind: String,
    pub identity: String,
    pub endpoint: ControlLiveEndpoint,
}

/// A session's agent status, absent while idle: its state, the pane that set it, and the glyph the origin draws for it,
/// its color and shape resolved there; `None` is the built-in default.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogStatus {
    #[serde(with = "status_wire")]
    pub state: AgentStatus,
    pub pane: PresentationPane,
    #[serde(default)]
    pub color: Option<String>,
    /// A [`crate::model::StatusShape`]'s wire name, kept a string so a shape added later reaches an older viewer as
    /// unknown instead of failing the frame.
    #[serde(default)]
    pub shape: Option<String>,
    /// `true` or absent.
    #[serde(default)]
    pub blink: Option<bool>,
}

/// An agent's question held for the phone list (upstream's `CatalogQuestion`): the ask, the pane that asked, when it
/// expires in epoch seconds, and the text around it.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogQuestion {
    pub ask: PresentationAsk,
    #[serde(serialize_with = "upper::uuid")]
    pub pane: Uuid,
    #[serde(default)]
    pub expires: Option<f64>,
    #[serde(default)]
    pub context: Option<String>,
}

/// One window a desktop app serves on its all-windows stream, listed in the app's window order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogWindowEntry {
    #[serde(serialize_with = "upper::uuid")]
    pub id: Uuid,
    pub name: String,
}

/// A session without its panes, which travel as their own changes.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSessionFields {
    #[serde(serialize_with = "upper::uuid")]
    pub id: Uuid,
    /// The resolved label.
    pub name: String,
    #[serde(default, serialize_with = "upper::option")]
    pub parent: Option<Uuid>,
    pub cwd: String,
    /// The left pane's identity; a page row's own id.
    #[serde(serialize_with = "upper::uuid")]
    pub primary: Uuid,
    /// Present only for a session that has a split.
    #[serde(default)]
    pub axis: Option<String>,
    /// Whether the split is shown.
    pub shown: bool,
    pub lifecycle: Lifecycle,
    /// The session's scratch while its live session runs.
    #[serde(default)]
    pub scratch: Option<CatalogScratch>,
    /// Marks a page row, which has no pane.
    #[serde(default)]
    pub page: Option<CatalogPage>,
    /// The manual name, `""` when there is none; a server predating it omits it.
    #[serde(default)]
    pub custom_name: Option<String>,
    /// The server's flag and tint: `false` and `""` for none, `None` only from a server predating them, whose viewer
    /// keeps its own. `tint_on` lists the parts a tint colors.
    #[serde(default)]
    pub flagged: Option<bool>,
    #[serde(default)]
    pub tint: Option<String>,
    #[serde(default)]
    pub tint_on: Option<Vec<String>>,
    /// Sent, as every field below, only to a viewer whose hello asked for activity; `None` is also none.
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub status: Option<CatalogStatus>,
    /// When the status took its value, idle included, in epoch seconds; `None` is unchanged since the origin started.
    #[serde(default)]
    pub status_since: Option<f64>,
    #[serde(default)]
    pub question: Option<CatalogQuestion>,
}

/// A session with its panes, the primary pane first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "SessionWire")]
pub struct CatalogSession {
    #[serde(flatten)]
    pub fields: CatalogSessionFields,
    pub panes: Vec<CatalogPane>,
}

#[derive(Deserialize)]
struct SessionWire {
    #[serde(flatten)]
    fields: CatalogSessionFields,
    panes: Vec<CatalogPane>,
}

impl From<SessionWire> for CatalogSession {
    fn from(wire: SessionWire) -> Self {
        Self::new(wire.fields, wire.panes)
    }
}

impl CatalogSession {
    #[must_use]
    pub fn new(fields: CatalogSessionFields, panes: Vec<CatalogPane>) -> Self {
        let mut session = Self { fields, panes };
        session.normalize();
        session
    }

    #[must_use]
    pub const fn id(&self) -> Uuid {
        self.fields.id
    }

    /// Puts the primary pane first, the one pane order the wire knows.
    pub fn normalize(&mut self) {
        if let Some(index) = self.panes.iter().position(|pane| pane.identity == self.fields.primary)
            && index > 0
        {
            let primary = self.panes.remove(index);
            self.panes.insert(0, primary);
        }
    }

    /// The row kept inside one frame, the largest it travels in being its addition wrapped for an all-windows stream:
    /// without its question's context when the row is too large with it, and without the question when even that is.
    #[must_use]
    pub fn fitted(mut self) -> Self {
        if self.fields.question.is_none() || self.fits_a_frame() {
            return self;
        }
        if let Some(question) = self.fields.question.as_mut() {
            question.context = None;
        }
        if !self.fits_a_frame() {
            self.fields.question = None;
        }
        self
    }

    fn fits_a_frame(&self) -> bool {
        let added = CatalogFrame::Delta {
            // as long as an activity catalog's epoch
            epoch: format!("{}.activity", Uuid::nil()),
            rev: i64::MAX,
            change: CatalogChange::SessionAdded {
                session: self.clone(),
                workspace: Uuid::nil(),
                index: i64::MAX,
            },
        };
        encode(&CatalogFrame::Window {
            window: Uuid::nil(),
            frame: Box::new(added),
        })
        .is_ok()
    }
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogWorkspace {
    #[serde(serialize_with = "upper::uuid")]
    pub id: Uuid,
    pub name: String,
    /// The server's tint, as on a session: `""` for none, `None` only from a server predating it.
    #[serde(default)]
    pub tint: Option<String>,
    #[serde(default)]
    pub tint_on: Option<Vec<String>>,
    /// Marks the origin's root container, the one a viewer adopts as its own; `None` for a named workspace and from an
    /// origin predating it, which a viewer then shows as a named workspace.
    #[serde(default)]
    pub root: Option<bool>,
    pub sessions: Vec<CatalogSession>,
}

/// A catalog tint read back as a row's (upstream's `CatalogTint.sidebarTint`): `None` when the server sent none or a
/// color this build cannot read.
#[must_use]
pub fn sidebar_tint(tint: Option<&str>, parts: Option<&[String]>) -> Option<SidebarTint> {
    let color = TintValue::parse(tint?)?;
    let parts = parts
        .unwrap_or_default()
        .iter()
        .filter_map(|part| TintPart::from_wire(part));
    Some(SidebarTint::new(color, TintParts::of(parts)))
}

/// A row's tint as the catalog's `tint` and `tintOn`: `""` and no parts for none.
#[must_use]
pub fn catalog_tint(tint: Option<SidebarTint>) -> (Option<String>, Option<Vec<String>>) {
    (
        Some(tint.map(|tint| tint.color().wire()).unwrap_or_default()),
        tint.map(|tint| tint.parts().wire_names()),
    )
}

/// The whole catalog at `(epoch, rev)`. A new epoch is a restarted server, whose revisions start over and never
/// compare with an earlier epoch's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogSnapshot {
    pub epoch: String,
    pub rev: i64,
    #[serde(rename = "catalogID", serialize_with = "upper::uuid")]
    pub catalog_id: Uuid,
    pub versions: CatalogVersions,
    pub workspaces: Vec<CatalogWorkspace>,
    /// The server's Recent Closed list, newest first; a server predating it sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent: Option<Vec<ControlRecentItem>>,
}

/// One structural change, applied in order by [`CatalogSnapshot::apply`].
#[derive(Debug, Clone, PartialEq)]
pub enum CatalogChange {
    WorkspaceAdded {
        workspace: CatalogWorkspace,
        index: i64,
    },
    /// The workspace's name and tint; a server predating the tint sends none.
    WorkspaceChanged {
        id: Uuid,
        name: String,
        tint: Option<String>,
        tint_on: Option<Vec<String>>,
    },
    WorkspaceRemoved(Uuid),
    WorkspaceOrder(Vec<Uuid>),
    SessionAdded {
        session: CatalogSession,
        workspace: Uuid,
        index: i64,
    },
    SessionChanged(CatalogSessionFields),
    SessionRemoved(Uuid),
    /// Puts a session into another workspace; the viewer keeps its row.
    SessionMoved {
        id: Uuid,
        workspace: Uuid,
        index: i64,
    },
    SessionOrder {
        ids: Vec<Uuid>,
        workspace: Uuid,
    },
    PaneAdded {
        pane: CatalogPane,
        session: Uuid,
    },
    PaneChanged {
        pane: CatalogPane,
        session: Uuid,
    },
    PaneRemoved {
        identity: Uuid,
        session: Uuid,
    },
    /// Replaces the Recent Closed list; an older viewer reads it as an unknown kind and steps past it.
    RecentChanged(Vec<ControlRecentItem>),
}

impl CatalogChange {
    /// The change's frame kind.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::WorkspaceAdded { .. } => "workspace.added",
            Self::WorkspaceChanged { .. } => "workspace.changed",
            Self::WorkspaceRemoved(_) => "workspace.removed",
            Self::WorkspaceOrder(_) => "workspace.order",
            Self::SessionAdded { .. } => "session.added",
            Self::SessionChanged(_) => "session.changed",
            Self::SessionRemoved(_) => "session.removed",
            Self::SessionMoved { .. } => "session.moved",
            Self::SessionOrder { .. } => "session.order",
            Self::PaneAdded { .. } => "pane.added",
            Self::PaneChanged { .. } => "pane.changed",
            Self::PaneRemoved { .. } => "pane.removed",
            Self::RecentChanged(_) => "recent.changed",
        }
    }
}

#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogHello {
    pub version: i64,
    /// Set on the server's answer, never on the viewer's opening hello.
    #[serde(default)]
    pub epoch: Option<String>,
    #[serde(default)]
    pub versions: Option<CatalogVersions>,
    /// Set on a viewer's opening hello when it shows page rows; an older viewer is sent none.
    #[serde(default)]
    pub page_rows: Option<bool>,
    /// The desktop window a viewer's opening hello subscribes to; `ngterm-headless`'s catalog takes none.
    #[serde(default)]
    pub window: Option<String>,
    /// Set on a viewer's opening hello to be sent each session's context and status.
    #[serde(default)]
    pub activity: Option<bool>,
    /// Set on a viewer's opening hello to be served every window of a desktop app, each wrapped in
    /// [`CatalogFrame::Window`].
    #[serde(default)]
    pub windows: Option<bool>,
}

/// One line of the catalog stream. A delta's kind is its change's kind; an unknown kind decodes as
/// [`CatalogFrame::Unknown`], keeping the envelope's epoch and revision so a viewer can step past it.
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "a frame lives only between its line and the change it applies"
)]
pub enum CatalogFrame {
    Hello(CatalogHello),
    Snapshot(CatalogSnapshot),
    /// One base64 slice of an oversized snapshot's JSON; nothing applies until its commit.
    Chunk {
        index: i64,
        data: String,
    },
    Commit {
        epoch: String,
        rev: i64,
        chunks: i64,
    },
    Delta {
        epoch: String,
        rev: i64,
        change: CatalogChange,
    },
    Ping,
    Ack,
    /// Ends a subscription with the reason to show; a final one stops the viewer's retries.
    Refused {
        reason: String,
        r#final: bool,
    },
    /// The windows an all-windows stream serves; one missing from it has no frames to come.
    Windows(Vec<CatalogWindowEntry>),
    /// One window's own catalog frame on an all-windows stream, in either direction.
    Window {
        window: Uuid,
        frame: Box<CatalogFrame>,
    },
    Unknown {
        kind: String,
        epoch: Option<String>,
        rev: Option<i64>,
    },
}

/// A revision with no change for this viewer: one a viewer without page rows is not sent.
pub const SKIP_KIND: &str = "catalog.skip";

fn malformed(error: impl std::fmt::Display) -> FrameError {
    FrameError::Malformed(error.to_string())
}

fn value_of(value: &impl Serialize) -> Result<Value, FrameError> {
    serde_json::to_value(value).map_err(malformed)
}

fn uuid_value(id: Uuid) -> Value {
    Value::String(crate::pane_env::uuid_string(id))
}

fn uuids_value(ids: &[Uuid]) -> Value {
    Value::Array(ids.iter().copied().map(uuid_value).collect())
}

impl CatalogFrame {
    fn object(&self) -> Result<Map<String, Value>, FrameError> {
        let mut map = Map::new();
        let mut put = |key: &str, value: Value| {
            map.insert(key.to_owned(), value);
        };
        match self {
            Self::Hello(hello) => {
                put("kind", "hello".into());
                put("hello", value_of(hello)?);
            }
            Self::Snapshot(snapshot) => {
                put("kind", "snapshot".into());
                put("snapshot", value_of(snapshot)?);
            }
            Self::Chunk { index, data } => {
                put("kind", "snapshot.chunk".into());
                put("index", (*index).into());
                put("data", data.as_str().into());
            }
            Self::Commit { epoch, rev, chunks } => {
                put("kind", "snapshot.commit".into());
                put("epoch", epoch.as_str().into());
                put("rev", (*rev).into());
                put("chunks", (*chunks).into());
            }
            Self::Delta { epoch, rev, change } => {
                put("kind", change.kind().into());
                put("epoch", epoch.as_str().into());
                put("rev", (*rev).into());
                change_fields(change, &mut put)?;
            }
            Self::Ping => put("kind", "ping".into()),
            Self::Ack => put("kind", "ack".into()),
            Self::Refused { reason, r#final } => {
                put("kind", "refused".into());
                put("reason", reason.as_str().into());
                put("final", (*r#final).into());
            }
            Self::Windows(windows) => {
                put("kind", "catalog.windows".into());
                put("windows", value_of(windows)?);
            }
            Self::Window { window, frame } => {
                put("kind", "catalog.window".into());
                put("window", uuid_value(*window));
                put("frame", Value::Object(frame.object()?));
            }
            Self::Unknown { kind, epoch, rev } => {
                put("kind", kind.as_str().into());
                if let Some(epoch) = epoch {
                    put("epoch", epoch.as_str().into());
                }
                if let Some(rev) = rev {
                    put("rev", (*rev).into());
                }
            }
        }
        Ok(map)
    }

    fn from_object(map: &Map<String, Value>) -> Result<Self, FrameError> {
        let kind = field::<String>(map, "kind")?;
        Ok(match kind.as_str() {
            "hello" => Self::Hello(field(map, "hello")?),
            "snapshot" => Self::Snapshot(field(map, "snapshot")?),
            "snapshot.chunk" => Self::Chunk {
                index: field(map, "index")?,
                data: field(map, "data")?,
            },
            "snapshot.commit" => Self::Commit {
                epoch: field(map, "epoch")?,
                rev: field(map, "rev")?,
                chunks: field(map, "chunks")?,
            },
            "ping" => Self::Ping,
            "ack" => Self::Ack,
            "refused" => Self::Refused {
                reason: field(map, "reason")?,
                r#final: field(map, "final")?,
            },
            "catalog.windows" => Self::Windows(field(map, "windows")?),
            "catalog.window" => Self::Window {
                window: field(map, "window")?,
                frame: match map.get("frame") {
                    Some(Value::Object(frame)) => Box::new(Self::from_object(frame)?),
                    _ => return Err(malformed("no frame")),
                },
            },
            other => match change_of(other, map)? {
                Some(change) => Self::Delta {
                    epoch: field(map, "epoch")?,
                    rev: field(map, "rev")?,
                    change,
                },
                None => Self::Unknown {
                    kind,
                    epoch: optional(map, "epoch")?,
                    rev: optional(map, "rev")?,
                },
            },
        })
    }
}

fn change_fields(change: &CatalogChange, put: &mut impl FnMut(&str, Value)) -> Result<(), FrameError> {
    match change {
        CatalogChange::WorkspaceAdded { workspace, index } => {
            put("workspace", value_of(workspace)?);
            put("index", (*index).into());
        }
        CatalogChange::WorkspaceChanged {
            id,
            name,
            tint,
            tint_on,
        } => {
            put("id", uuid_value(*id));
            put("name", name.as_str().into());
            if let Some(tint) = tint {
                put("tint", tint.as_str().into());
            }
            if let Some(parts) = tint_on {
                put("tintOn", value_of(parts)?);
            }
        }
        CatalogChange::WorkspaceRemoved(id) | CatalogChange::SessionRemoved(id) => put("id", uuid_value(*id)),
        CatalogChange::WorkspaceOrder(ids) => put("ids", uuids_value(ids)),
        CatalogChange::SessionAdded {
            session,
            workspace,
            index,
        } => {
            put("session", value_of(session)?);
            put("workspace", uuid_value(*workspace));
            put("index", (*index).into());
        }
        CatalogChange::SessionChanged(fields) => put("session", value_of(fields)?),
        CatalogChange::SessionMoved { id, workspace, index } => {
            put("id", uuid_value(*id));
            put("workspace", uuid_value(*workspace));
            put("index", (*index).into());
        }
        CatalogChange::SessionOrder { ids, workspace } => {
            put("ids", uuids_value(ids));
            put("workspace", uuid_value(*workspace));
        }
        CatalogChange::PaneAdded { pane, session } | CatalogChange::PaneChanged { pane, session } => {
            put("pane", value_of(pane)?);
            put("session", uuid_value(*session));
        }
        CatalogChange::PaneRemoved { identity, session } => {
            put("identity", uuid_value(*identity));
            put("session", uuid_value(*session));
        }
        CatalogChange::RecentChanged(items) => put("recent", value_of(items)?),
    }
    Ok(())
}

fn change_of(kind: &str, map: &Map<String, Value>) -> Result<Option<CatalogChange>, FrameError> {
    Ok(Some(match kind {
        "workspace.added" => CatalogChange::WorkspaceAdded {
            workspace: field(map, "workspace")?,
            index: field(map, "index")?,
        },
        "workspace.changed" => CatalogChange::WorkspaceChanged {
            id: field(map, "id")?,
            name: field(map, "name")?,
            tint: optional(map, "tint")?,
            tint_on: optional(map, "tintOn")?,
        },
        "workspace.removed" => CatalogChange::WorkspaceRemoved(field(map, "id")?),
        "workspace.order" => CatalogChange::WorkspaceOrder(field(map, "ids")?),
        "session.added" => CatalogChange::SessionAdded {
            session: field(map, "session")?,
            workspace: field(map, "workspace")?,
            index: field(map, "index")?,
        },
        "session.changed" => CatalogChange::SessionChanged(field(map, "session")?),
        "session.removed" => CatalogChange::SessionRemoved(field(map, "id")?),
        "session.moved" => CatalogChange::SessionMoved {
            id: field(map, "id")?,
            workspace: field(map, "workspace")?,
            index: field(map, "index")?,
        },
        "session.order" => CatalogChange::SessionOrder {
            ids: field(map, "ids")?,
            workspace: field(map, "workspace")?,
        },
        "pane.added" => CatalogChange::PaneAdded {
            pane: field(map, "pane")?,
            session: field(map, "session")?,
        },
        "pane.changed" => CatalogChange::PaneChanged {
            pane: field(map, "pane")?,
            session: field(map, "session")?,
        },
        "pane.removed" => CatalogChange::PaneRemoved {
            identity: field(map, "identity")?,
            session: field(map, "session")?,
        },
        "recent.changed" => CatalogChange::RecentChanged(field(map, "recent")?),
        _ => return Ok(None),
    }))
}

fn field<T: serde::de::DeserializeOwned>(map: &Map<String, Value>, key: &str) -> Result<T, FrameError> {
    let value = map.get(key).ok_or_else(|| malformed(format!("no {key}")))?;
    T::deserialize(value).map_err(|error| malformed(format!("{key}: {error}")))
}

fn optional<T: serde::de::DeserializeOwned>(map: &Map<String, Value>, key: &str) -> Result<Option<T>, FrameError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => field(map, key).map(Some),
    }
}

/// Encodes `frame` as one line, its newline included.
///
/// # Errors
///
/// The frame cannot be encoded, or its line would reach the frame cap.
pub fn encode(frame: &CatalogFrame) -> Result<Vec<u8>, FrameError> {
    let mut line = serde_json::to_vec(&Value::Object(frame.object()?)).map_err(malformed)?;
    if line.len() >= MAX_FRAME_BYTES {
        return Err(FrameError::Oversize(line.len()));
    }
    line.push(b'\n');
    Ok(line)
}

/// Decodes one line, its newline excluded.
///
/// # Errors
///
/// The line is over the frame cap, or not a frame.
pub fn decode(line: &[u8]) -> Result<CatalogFrame, FrameError> {
    if line.len() > MAX_FRAME_BYTES {
        return Err(FrameError::Oversize(line.len()));
    }
    let value: Value = serde_json::from_slice(line).map_err(malformed)?;
    let Value::Object(map) = value else {
        return Err(malformed("not an object"));
    };
    CatalogFrame::from_object(&map)
}

/// The snapshot as one frame, or as chunks and a commit when one frame would pass the cap.
///
/// # Errors
///
/// The snapshot cannot be encoded.
pub fn snapshot_frames(snapshot: &CatalogSnapshot) -> Result<Vec<CatalogFrame>, FrameError> {
    let whole = CatalogFrame::Snapshot(snapshot.clone());
    if encode(&whole).is_ok() {
        return Ok(vec![whole]);
    }
    chunk_frames(snapshot)
}

/// The snapshot as chunks and a commit whatever its size, for a frame a wrapper pushed past the cap.
///
/// # Errors
///
/// The snapshot cannot be encoded.
pub fn chunk_frames(snapshot: &CatalogSnapshot) -> Result<Vec<CatalogFrame>, FrameError> {
    let data = serde_json::to_vec(snapshot).map_err(malformed)?;
    let mut frames: Vec<CatalogFrame> = data
        .chunks(CHUNK_BYTES)
        .zip(0_i64..)
        .map(|(slice, index)| CatalogFrame::Chunk {
            index,
            data: base64::engine::general_purpose::STANDARD.encode(slice),
        })
        .collect();
    let chunks = i64::try_from(frames.len()).unwrap_or(i64::MAX);
    frames.push(CatalogFrame::Commit {
        epoch: snapshot.epoch.clone(),
        rev: snapshot.rev,
        chunks,
    });
    Ok(frames)
}

/// Why gathered chunks did not make a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkError {
    OutOfOrder(i64),
    Incomplete { expected: i64, got: i64 },
    Mismatched,
    Malformed(String),
}

/// Gathers an oversized snapshot's chunks and yields it only at a commit that matches them.
#[derive(Debug, Default)]
pub struct CatalogChunks {
    data: Vec<u8>,
    count: i64,
}

impl CatalogChunks {
    /// Takes chunk `index`.
    ///
    /// # Errors
    ///
    /// The chunk is not the next one or not base64; what was gathered is dropped.
    pub fn add(&mut self, index: i64, slice: &str) -> Result<(), ChunkError> {
        let bytes = base64::engine::general_purpose::STANDARD.decode(slice);
        match bytes {
            Ok(bytes) if index == self.count => {
                self.data.extend_from_slice(&bytes);
                self.count += 1;
                Ok(())
            }
            _ => {
                self.reset();
                Err(ChunkError::OutOfOrder(index))
            }
        }
    }

    /// The gathered snapshot, which must be at `(epoch, rev)` and in `chunks` chunks; either way the chunks are gone.
    ///
    /// # Errors
    ///
    /// Too few or too many chunks, a snapshot of another position, or bytes that are no snapshot.
    pub fn commit(&mut self, epoch: &str, rev: i64, chunks: i64) -> Result<CatalogSnapshot, ChunkError> {
        let data = std::mem::take(&mut self.data);
        let count = std::mem::take(&mut self.count);
        if chunks != count {
            return Err(ChunkError::Incomplete {
                expected: chunks,
                got: count,
            });
        }
        let snapshot: CatalogSnapshot =
            serde_json::from_slice(&data).map_err(|error| ChunkError::Malformed(error.to_string()))?;
        if snapshot.epoch != epoch || snapshot.rev != rev {
            return Err(ChunkError::Mismatched);
        }
        Ok(snapshot)
    }

    fn reset(&mut self) {
        self.data.clear();
        self.count = 0;
    }
}

#[cfg(test)]
#[path = "frames_tests.rs"]
mod tests;
