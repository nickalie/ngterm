//! The structural actions a remote window asks its server to make (upstream's `RemoteOperation` in
//! `RemoteCatalogActions.swift`): what each one names, the server's `ngtermctl` words for it, and the row its pending or
//! unknown mark shows with.

use uuid::Uuid;

use crate::html::{HtmlPageFlags, HtmlSource};
use crate::model::{SidebarTint, TintParts, TintUpdate};
use crate::pane_env::uuid_string;

/// Where [`RemoteOperation::MoveSession`] puts a session: another workspace, beside an anchor session, or one step
/// within its own workspace (`up`, `down`, `top`, `bottom`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteSessionPlacement {
    Workspace(Uuid),
    After(Uuid),
    Before(Uuid),
    Step(String),
}

impl RemoteSessionPlacement {
    /// `session move`'s placement flags; a workspace goes as an operand.
    fn words(&self) -> Vec<String> {
        match self {
            Self::Workspace(_) => Vec::new(),
            Self::After(anchor) => vec!["--after".to_owned(), uuid_string(*anchor)],
            Self::Before(anchor) => vec!["--before".to_owned(), uuid_string(*anchor)],
            Self::Step(step) => vec!["--to".to_owned(), step.clone()],
        }
    }
}

/// What a new session or companion starts with on the server; `None` leaves the server's default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteShellOptions {
    pub name: Option<String>,
    pub cwd: Option<String>,
    pub command: Option<String>,
    pub tint: Option<SidebarTint>,
}

impl RemoteShellOptions {
    /// Each value joined to its flag, so a value that starts with `-` is never read as an option.
    fn words(&self) -> Vec<String> {
        let mut words: Vec<String> = [
            ("--name", &self.name),
            ("--cwd", &self.cwd),
            ("--command", &self.command),
        ]
        .into_iter()
        .filter_map(|(flag, value)| value.as_ref().map(|value| format!("{flag}={value}")))
        .collect();
        words.extend(self.tint.map(creation_words).unwrap_or_default());
        words
    }
}

/// `session new`'s and `workspace new`'s tint flags.
fn creation_words(tint: SidebarTint) -> Vec<String> {
    vec![
        format!("--tint={}", tint.color().wire()),
        format!("--tint-on={}", tint.parts().wire_names().join(",")),
    ]
}

/// `session tint`'s and `workspace tint`'s mode argument and placement.
fn tint_words(update: TintUpdate) -> Vec<String> {
    match update {
        TintUpdate::Clear => vec!["clear".to_owned()],
        TintUpdate::Set(color, parts) => {
            let mut words = vec![color.wire()];
            words.extend(
                parts
                    .map(|parts: TintParts| ["--on".to_owned(), parts.wire_names().join(",")])
                    .into_iter()
                    .flatten(),
            );
            words
        }
    }
}

/// The page a new page row on the server shows (upstream's `RemotePageOptions`): a file or Markdown file there or a
/// URL, its page flags and its background color.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePageOptions {
    pub source: HtmlSource,
    pub flags: HtmlPageFlags,
    pub background_color: Option<String>,
}

impl RemotePageOptions {
    /// Each value joined to its flag, so a value that starts with `-` is never read as an option.
    fn words(&self) -> Vec<String> {
        let mut words = match &self.source {
            HtmlSource::File { path, grant_root } => {
                let mut words = vec![format!("--html={path}")];
                words.extend(grant_root.iter().map(|root| format!("--cwd={root}")));
                words
            }
            HtmlSource::Url(url) => vec![format!("--url={url}")],
            HtmlSource::Markdown { path } => vec![format!("--markdown={path}")],
            _ => Vec::new(),
        };
        let flags = [
            (self.flags.navigation, "--navigation"),
            (self.flags.javascript, "--js"),
            (self.flags.accept_files, "--accept-files"),
            (self.flags.chromeless, "--chromeless"),
            (self.flags.persistent, "--persistent"),
            (self.flags.browse, "--browse"),
        ];
        words.extend(
            flags
                .into_iter()
                .filter(|(set, _)| *set)
                .map(|(_, flag)| flag.to_owned()),
        );
        words.extend(
            self.background_color
                .iter()
                .map(|color| format!("--background-color={color}")),
        );
        words
    }
}

/// The row an operation acts on, which its pending or unknown mark is shown with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteOperationTarget {
    Session(Uuid),
    Workspace(Uuid),
}

/// One structural action a remote window asks its server to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteOperation {
    /// Lands in `workspace`, beside `anchor` when it is `After` or `Before`.
    NewSession {
        workspace: Uuid,
        anchor: Option<RemoteSessionPlacement>,
        shell: RemoteShellOptions,
    },
    /// Lands in the server's workspace of that name, made there when `create` is set.
    NewSessionInNamedWorkspace {
        name: String,
        create: bool,
        shell: RemoteShellOptions,
    },
    NewCompanion {
        parent: Uuid,
        shell: RemoteShellOptions,
    },
    /// A page row: a page companion of `anchor`, or a top-level page session after its group.
    NewPage {
        anchor: Uuid,
        companion: bool,
        page: RemotePageOptions,
    },
    SetSplit {
        session: Uuid,
        shown: bool,
        axis: Option<String>,
    },
    /// Shows or hides the server's scratch; a command replaces the scratch there with one that runs it.
    SetScratch {
        session: Uuid,
        shown: bool,
        command: Option<String>,
    },
    CloseSplit(Uuid),
    Swap(Uuid),
    RenameSession {
        session: Uuid,
        name: String,
    },
    MoveSession {
        session: Uuid,
        to: RemoteSessionPlacement,
    },
    /// Puts companion `session` under `parent`; `index` counts the server's group, the rows this window detached
    /// included.
    MoveCompanion {
        session: Uuid,
        parent: Uuid,
        index: Option<usize>,
    },
    /// Makes companion `session` a top-level session beside the anchor or in the workspace of `to`, right after its own
    /// group when `None`.
    PromoteCompanion {
        session: Uuid,
        to: Option<RemoteSessionPlacement>,
    },
    /// `undoable` keeps the close inside the server's grace.
    CloseSession {
        session: Uuid,
        undoable: bool,
    },
    /// Several rows closed as one server command.
    CloseSessions {
        sessions: Vec<Uuid>,
        undoable: bool,
    },
    /// Several rows moved as one server command.
    MoveSessions {
        sessions: Vec<Uuid>,
        to: RemoteSessionPlacement,
    },
    SetFlag {
        session: Uuid,
        on: bool,
    },
    /// Unflags every session on the server, the rows this window detached included.
    ClearFlags,
    SetTint {
        session: Uuid,
        update: TintUpdate,
    },
    SetWorkspaceFlag {
        workspace: Uuid,
        on: bool,
    },
    SetWorkspaceTint {
        workspace: Uuid,
        update: TintUpdate,
    },
    /// Starts collapsed on this machine when `collapsed` is set: folds are each machine's own.
    NewWorkspace {
        name: Option<String>,
        collapsed: bool,
        tint: Option<SidebarTint>,
    },
    RenameWorkspace {
        workspace: Uuid,
        name: String,
    },
    DeleteWorkspace(Uuid),
    MoveWorkspace {
        workspace: Uuid,
        to: String,
    },
    /// Undoes the server's pending close `undoID` while its grace lasts.
    UndoClose(String),
    /// Reopens the server's Recent Closed entry, the newest when `None`.
    ReopenRecent(Option<String>),
    /// Empties a desktop window's own Recent Closed entries.
    ClearRecent,
}

impl RemoteOperation {
    /// A new session in `workspace` with the server's defaults.
    #[must_use]
    pub fn new_session(workspace: Uuid) -> Self {
        Self::NewSession {
            workspace,
            anchor: None,
            shell: RemoteShellOptions::default(),
        }
    }

    /// A plain close of `session`, outside any undo grace.
    #[must_use]
    pub const fn close(session: Uuid) -> Self {
        Self::CloseSession {
            session,
            undoable: false,
        }
    }

    /// A new workspace with the server's defaults, `name` or the server's next.
    #[must_use]
    pub const fn new_workspace(name: Option<String>) -> Self {
        Self::NewWorkspace {
            name,
            collapsed: false,
            tint: None,
        }
    }

    /// The action's name in its mark and its messages.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::NewSession { .. } | Self::NewSessionInNamedWorkspace { .. } => "New Session",
            Self::NewCompanion { .. } => "New Companion",
            Self::NewPage { companion: true, .. } => "New Page Companion",
            Self::NewPage { companion: false, .. } => "New Page Session",
            Self::SetSplit { shown: true, .. } => "Show Split",
            Self::SetSplit { shown: false, .. } => "Hide Split",
            Self::SetScratch { shown: true, .. } => "Show Scratch",
            Self::SetScratch { shown: false, .. } => "Hide Scratch",
            Self::CloseSplit(_) => "Close Split",
            Self::Swap(_) => "Swap Panes",
            Self::RenameSession { .. } => "Rename Session",
            Self::MoveSession { .. } => "Move Session",
            Self::MoveCompanion { .. } => "Move Companion",
            Self::PromoteCompanion { .. } => "Make Top-Level Session",
            Self::CloseSession { .. } => "Close Session",
            Self::CloseSessions { .. } => "Close Sessions",
            Self::MoveSessions { .. } => "Move Sessions",
            Self::SetFlag { on: true, .. } => "Flag Session",
            Self::SetFlag { on: false, .. } => "Unflag Session",
            Self::ClearFlags => "Clear Flagged",
            Self::SetTint { .. } => "Tint Session",
            Self::SetWorkspaceFlag { on: true, .. } => "Flag All Sessions",
            Self::SetWorkspaceFlag { on: false, .. } => "Unflag All Sessions",
            Self::SetWorkspaceTint { .. } => "Tint Workspace",
            Self::NewWorkspace { .. } => "New Workspace",
            Self::RenameWorkspace { .. } => "Rename Workspace",
            Self::DeleteWorkspace(_) => "Delete Workspace",
            Self::MoveWorkspace { .. } => "Move Workspace",
            Self::UndoClose(_) => "Reopen Closed Item",
            Self::ReopenRecent(_) => "Reopen Last Closed Item",
            Self::ClearRecent => "Clear Menu",
        }
    }

    /// The row the operation acts on, a batch's first; `None` for a new workspace or what acts on no one row.
    #[must_use]
    pub fn target(&self) -> Option<RemoteOperationTarget> {
        match self {
            Self::NewSession { workspace, .. }
            | Self::RenameWorkspace { workspace, .. }
            | Self::DeleteWorkspace(workspace)
            | Self::MoveWorkspace { workspace, .. }
            | Self::SetWorkspaceFlag { workspace, .. }
            | Self::SetWorkspaceTint { workspace, .. } => Some(RemoteOperationTarget::Workspace(*workspace)),
            Self::NewCompanion { parent: session, .. }
            | Self::NewPage { anchor: session, .. }
            | Self::SetSplit { session, .. }
            | Self::SetScratch { session, .. }
            | Self::CloseSplit(session)
            | Self::Swap(session)
            | Self::RenameSession { session, .. }
            | Self::MoveSession { session, .. }
            | Self::MoveCompanion { session, .. }
            | Self::PromoteCompanion { session, .. }
            | Self::CloseSession { session, .. }
            | Self::SetFlag { session, .. }
            | Self::SetTint { session, .. } => Some(RemoteOperationTarget::Session(*session)),
            Self::CloseSessions { sessions, .. } | Self::MoveSessions { sessions, .. } => {
                sessions.first().copied().map(RemoteOperationTarget::Session)
            }
            Self::NewWorkspace { .. }
            | Self::NewSessionInNamedWorkspace { .. }
            | Self::ClearFlags
            | Self::UndoClose(_)
            | Self::ReopenRecent(_)
            | Self::ClearRecent => None,
        }
    }

    /// Whether the operation ends the scratch the window saw, which the server must still have.
    pub(crate) fn replaces_scratch(&self) -> bool {
        matches!(self, Self::SetScratch { shown: true, command: Some(command), .. } if !command.is_empty())
    }

    /// Whether the operation can start a program in a pane this machine attaches, so the server holds it for that
    /// attach (upstream's `attachesPane`); one that starts only a plain shell needs no hold.
    pub(crate) const fn attaches_pane(&self) -> bool {
        match self {
            Self::NewSession { shell, .. }
            | Self::NewSessionInNamedWorkspace { shell, .. }
            | Self::NewCompanion { shell, .. } => shell.command.is_some(),
            Self::SetScratch { shown, command, .. } => *shown && command.is_some(),
            _ => false,
        }
    }

    /// Whether the server must find the session's panes as the window saw them.
    pub(crate) const fn pins_panes(&self) -> bool {
        matches!(self, Self::SetSplit { .. } | Self::CloseSplit(_) | Self::Swap(_))
    }

    /// The rows this operation brought into the window, as its reply names them (upstream's `claimedRows`): a
    /// creation's id, a reopen's restored rows (the entry's sessions from an origin that names none). An undo's rows
    /// come from the close it undoes.
    pub(crate) fn claimed_rows(&self, result: Option<&ngterm_proto::ControlResult>) -> Vec<Uuid> {
        let ids: Vec<String> = match self {
            Self::NewSession { .. } | Self::NewSessionInNamedWorkspace { .. } | Self::NewCompanion { .. } => {
                result.and_then(|result| result.id.clone()).into_iter().collect()
            }
            Self::ReopenRecent(_) => result
                .and_then(|result| result.recent_open.as_ref())
                .map(|open| open.restored.clone().unwrap_or_else(|| open.item.session_ids.clone()))
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        ids.iter().filter_map(|id| Uuid::parse_str(id).ok()).collect()
    }

    /// The repeats a pending operation holds back: the same action on the same row.
    pub(crate) fn key(&self) -> String {
        let row = match self.target() {
            Some(RemoteOperationTarget::Session(id) | RemoteOperationTarget::Workspace(id)) => uuid_string(id),
            None => String::new(),
        };
        format!("{}:{row}", self.label())
    }

    /// The server's `ngtermctl` words; user text rides in [`RemoteOperation::operands`] after a `--`, so a name that
    /// starts with `-` stays a name.
    pub(crate) fn words(&self) -> Vec<String> {
        let words: Vec<String> = match self {
            Self::NewSession {
                workspace,
                anchor,
                shell,
            } => {
                let place = match anchor {
                    Some(RemoteSessionPlacement::After(id)) => ["--after".to_owned(), uuid_string(*id)],
                    Some(RemoteSessionPlacement::Before(id)) => ["--before".to_owned(), uuid_string(*id)],
                    _ => ["--workspace".to_owned(), uuid_string(*workspace)],
                };
                let mut words = vec!["session".to_owned(), "new".to_owned()];
                words.extend(place);
                words.extend(shell.words());
                words
            }
            Self::NewCompanion { parent, shell } => {
                let mut words = owned(&["session", "new", "--parent"]);
                words.push(uuid_string(*parent));
                words.extend(shell.words());
                words
            }
            Self::NewPage {
                anchor,
                companion,
                page,
            } => {
                let row = if *companion { "--companion" } else { "--page" };
                let mut words = targeted(&["session", "overlay", "open", row], *anchor);
                words.extend(page.words());
                words
            }
            Self::SetSplit { session, shown, axis } => {
                let mut words = owned(&["session", "split", "visibility", on_off(*shown), "--target"]);
                words.push(uuid_string(*session));
                if let Some(axis) = axis {
                    words.extend(["--axis".to_owned(), axis.clone()]);
                }
                words
            }
            Self::SetScratch {
                session,
                shown,
                command,
            } => {
                let mut words = owned(&["session", "scratch", on_off(*shown), "--target"]);
                words.push(uuid_string(*session));
                if let Some(command) = command {
                    words.push(format!("--command={command}"));
                }
                words
            }
            Self::CloseSplit(session) => targeted(&["session", "split", "close"], *session),
            Self::Swap(session) => targeted(&["session", "swap"], *session),
            Self::RenameSession { session, .. } => targeted(&["session", "rename"], *session),
            Self::MoveSession { .. }
            | Self::MoveCompanion { .. }
            | Self::PromoteCompanion { .. }
            | Self::MoveSessions { .. }
            | Self::CloseSession { .. }
            | Self::CloseSessions { .. }
            | Self::SetFlag { .. }
            | Self::ClearFlags
            | Self::SetTint { .. }
            | Self::SetWorkspaceFlag { .. }
            | Self::SetWorkspaceTint { .. }
            | Self::NewWorkspace { .. }
            | Self::NewSessionInNamedWorkspace { .. } => self.row_words(),
            Self::RenameWorkspace { workspace, .. } => targeted(&["workspace", "rename"], *workspace),
            Self::DeleteWorkspace(workspace) => targeted(&["workspace", "delete"], *workspace),
            Self::MoveWorkspace { workspace, to } => {
                let mut words = targeted(&["workspace", "move"], *workspace);
                words.extend(["--to".to_owned(), to.clone()]);
                words
            }
            Self::UndoClose(_) | Self::ReopenRecent(_) | Self::ClearRecent => self.history_words(),
        };
        words
    }

    /// The words of an undo or a reopen from the server's Recent Closed list.
    fn history_words(&self) -> Vec<String> {
        match self {
            Self::UndoClose(undo) => {
                let mut words = owned(&["session", "undo", "--target"]);
                words.push(undo.clone());
                words
            }
            Self::ClearRecent => owned(&["recent", "clear"]),
            _ => owned(&["recent", "open"]),
        }
    }

    /// The words of a move, a close, a mark, a new workspace or a session in a named workspace: one row or a batch of
    /// them, each by its `--target`.
    fn row_words(&self) -> Vec<String> {
        match self {
            Self::NewSessionInNamedWorkspace { name, create, shell } => {
                let mut words = vec![
                    "session".to_owned(),
                    "new".to_owned(),
                    format!("--workspace-name={name}"),
                ];
                if *create {
                    words.push("--create-workspace".to_owned());
                }
                words.extend(shell.words());
                words
            }
            Self::MoveSession { session, to } => {
                let mut words = targeted(&["session", "move"], *session);
                words.extend(to.words());
                words
            }
            Self::MoveSessions { sessions, to } => {
                let mut words = batch(&["session", "move"], sessions);
                words.extend(to.words());
                words
            }
            Self::MoveCompanion { session, parent, index } => {
                let mut words = targeted(&["session", "move"], *session);
                words.extend(["--parent".to_owned(), uuid_string(*parent)]);
                words.extend(index.iter().flat_map(|index| ["--index".to_owned(), index.to_string()]));
                words
            }
            Self::PromoteCompanion { session, to } => {
                let mut words = targeted(&["session", "move"], *session);
                words.push("--top-level".to_owned());
                words.extend(to.iter().flat_map(RemoteSessionPlacement::words));
                words
            }
            Self::CloseSession { session, undoable } => {
                let mut words = targeted(&["session", "close"], *session);
                words.extend(undoable.then(|| "--undoable".to_owned()));
                words
            }
            Self::CloseSessions { sessions, undoable } => {
                let mut words = batch(&["session", "close"], sessions);
                words.extend(undoable.then(|| "--undoable".to_owned()));
                words
            }
            Self::SetFlag { session, on } => targeted(&["session", "flag", on_off(*on)], *session),
            Self::ClearFlags => owned(&["session", "flag", "clear"]),
            Self::SetTint { session, update } => {
                let mut words = owned(&["session", "tint"]);
                words.extend(tint_words(*update));
                words.extend(["--target".to_owned(), uuid_string(*session)]);
                words
            }
            Self::SetWorkspaceFlag { workspace, on } => targeted(&["workspace", "flag", on_off(*on)], *workspace),
            Self::SetWorkspaceTint { workspace, update } => {
                let mut words = owned(&["workspace", "tint"]);
                words.extend(tint_words(*update));
                words.extend(["--target".to_owned(), uuid_string(*workspace)]);
                words
            }
            Self::NewWorkspace { collapsed, tint, .. } => {
                let mut words = owned(&["workspace", "new"]);
                words.extend(collapsed.then(|| "--collapsed".to_owned()));
                words.extend(tint.map(creation_words).unwrap_or_default());
                words
            }
            _ => Vec::new(),
        }
    }

    /// What follows the words after `--`: user text that may start with `-`.
    pub(crate) fn operands(&self) -> Vec<String> {
        match self {
            Self::RenameSession { name, .. } | Self::RenameWorkspace { name, .. } => vec![name.clone()],
            Self::NewWorkspace { name, .. } | Self::ReopenRecent(name) => name.iter().cloned().collect(),
            Self::MoveSession {
                to: RemoteSessionPlacement::Workspace(workspace),
                ..
            }
            | Self::MoveSessions {
                to: RemoteSessionPlacement::Workspace(workspace),
                ..
            }
            | Self::PromoteCompanion {
                to: Some(RemoteSessionPlacement::Workspace(workspace)),
                ..
            } => vec![uuid_string(*workspace)],
            _ => Vec::new(),
        }
    }

    /// A sidebar drop of `id` at `destination`, an index among `workspace`'s other sessions (`sessions`), as the
    /// anchor the server places it by.
    #[must_use]
    pub fn drop_placement(id: Uuid, workspace: Uuid, sessions: &[Uuid], destination: usize) -> RemoteSessionPlacement {
        let others: Vec<Uuid> = sessions.iter().copied().filter(|other| *other != id).collect();
        if let Some(anchor) = others.get(destination) {
            return RemoteSessionPlacement::Before(*anchor);
        }
        others
            .last()
            .map_or(RemoteSessionPlacement::Workspace(workspace), |last| {
                RemoteSessionPlacement::After(*last)
            })
    }

    /// A sidebar drop of a companion into `workspace` before its `slot`th shown top-level session (`roots`), as the
    /// anchor the server places it by (upstream's `promotionPlacement`): the server's workspace can also hold rows this
    /// window detached, so an append stays the server's own and only a gap is pinned to a shown row.
    #[must_use]
    pub fn promotion_placement(workspace: Uuid, slot: Option<usize>, roots: &[Uuid]) -> RemoteSessionPlacement {
        let Some(slot) = slot else {
            return RemoteSessionPlacement::Workspace(workspace);
        };
        if let Some(anchor) = roots.get(slot) {
            return RemoteSessionPlacement::Before(*anchor);
        }
        roots
            .last()
            .map_or(RemoteSessionPlacement::Workspace(workspace), |last| {
                RemoteSessionPlacement::After(*last)
            })
    }

    /// A slot among `visible`, the new parent's companions this window shows, as the server's index among `group`, all
    /// of them there with the rows this window detached (upstream's `companionIndex`); both leave out the moving row.
    #[must_use]
    pub fn companion_index(slot: Option<usize>, visible: &[Uuid], group: &[Uuid]) -> Option<usize> {
        let slot = slot?;
        let position = |id: &Uuid| group.iter().position(|member| member == id);
        if let Some(index) = visible.get(slot).and_then(position) {
            return Some(index);
        }
        Some(visible.last().and_then(position).map_or(0, |index| index + 1))
    }

    /// A workspace drop from `source` to `destination` among `count` workspaces as the one `workspace.move --to` step
    /// that lands it there; `None` when no single step does.
    #[must_use]
    pub fn workspace_step(source: usize, destination: usize, count: usize) -> Option<&'static str> {
        if destination == source {
            return None;
        }
        if destination == 0 {
            return Some("top");
        }
        if destination + 1 == count {
            return Some("bottom");
        }
        if destination + 1 == source {
            return Some("up");
        }
        (destination == source + 1).then_some("down")
    }
}

fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// `--target` once per row, in order.
fn batch(words: &[&str], ids: &[Uuid]) -> Vec<String> {
    let mut words = owned(words);
    words.extend(ids.iter().flat_map(|id| ["--target".to_owned(), uuid_string(*id)]));
    words
}

fn targeted(words: &[&str], id: Uuid) -> Vec<String> {
    let mut words = owned(words);
    words.extend(["--target".to_owned(), uuid_string(id)]);
    words
}

const fn on_off(shown: bool) -> &'static str {
    if shown { "on" } else { "off" }
}

#[cfg(test)]
#[path = "operation_tests.rs"]
mod tests;
