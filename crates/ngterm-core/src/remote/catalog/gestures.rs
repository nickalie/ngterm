//! A remote window's own controls (upstream's `AppActions+RemoteCatalog.swift` and the remote branches of
//! `WorkspaceSidebar+ContextMenu.swift` and `WorkspaceSidebar+DragDrop.swift`): a sidebar gesture that makes, changes
//! or ends a row becomes the operation the server makes; one that would make a shell or a row on this machine does
//! nothing.

use uuid::Uuid;

use super::operation::{RemoteOperation, RemoteSessionPlacement, RemoteShellOptions};
use crate::Core;
use crate::model::{AppStore, CompanionPromotion, TintUpdate};
use crate::persist::settings::NewSessionPlacementSetting;
use crate::resolve::trimmed;
use crate::sidebar_actions::SidebarAction;

impl Core {
    /// Performs `action` in remote window `window`: one that changes rows ([`SidebarAction::changes_rows`]), or that
    /// sets a flag or tint ([`SidebarAction::sets_marks`]) when the server keeps them. True when
    /// the window took it: it sent an operation or shows the refusal over the row. False when the gesture makes no
    /// operation or the window is gone.
    pub(crate) fn remote_sidebar_action(&mut self, window: Uuid, action: SidebarAction) -> bool {
        let Some(store) = self.library.store(window) else {
            return false;
        };
        let operations = match action {
            SidebarAction::RenameSession { session, name } => vec![RemoteOperation::RenameSession { session, name }],
            SidebarAction::RenameWorkspace { workspace, name } => match trimmed(Some(&name)) {
                Some(name) => vec![RemoteOperation::RenameWorkspace {
                    workspace,
                    name: name.to_owned(),
                }],
                None => Vec::new(),
            },
            SidebarAction::Duplicate(id) => {
                return duplicate(store, id).is_some_and(|operation| self.perform_remote(window, operation, true));
            }
            SidebarAction::NewCompanion(parent) => {
                let operation = RemoteOperation::NewCompanion {
                    parent,
                    shell: RemoteShellOptions::default(),
                };
                return self.perform_remote(window, operation, true);
            }
            SidebarAction::NewSession { workspace } => return self.new_remote_session(window, workspace),
            SidebarAction::NewSessionInCurrent => {
                return store
                    .current_workspace_id()
                    .is_some_and(|workspace| self.new_remote_session(window, workspace));
            }
            SidebarAction::NewWorkspace => vec![RemoteOperation::new_workspace(None)],
            SidebarAction::DeleteWorkspace(workspace) => vec![RemoteOperation::DeleteWorkspace(workspace)],
            // several rows go as one server command (upstream's `moveSessions` batch)
            SidebarAction::MoveSessions { sessions, workspace } => {
                let to = RemoteSessionPlacement::Workspace(workspace);
                match sessions[..] {
                    [session] => vec![RemoteOperation::MoveSession { session, to }],
                    [] => Vec::new(),
                    _ => vec![RemoteOperation::MoveSessions { sessions, to }],
                }
            }
            SidebarAction::CloseSessions(ids) => {
                let roots = crate::commands::session::close_roots(store, &ids);
                terminate_operations(roots, self.remote_close_is_undoable(window))
            }
            SidebarAction::DropSessions {
                sessions,
                workspace,
                destination,
            } => drop_sessions(store, &sessions, workspace, destination)
                .into_iter()
                .collect(),
            SidebarAction::DropWorkspace { workspace, destination } => {
                drop_workspace(store, workspace, destination).into_iter().collect()
            }
            SidebarAction::MoveCompanion { session, parent, index } => {
                vec![self.remote_companion_move(window, store, session, parent, index)]
            }
            drop @ (SidebarAction::NestSessions { .. } | SidebarAction::PromoteCompanions { .. }) => {
                let operations = self.regroup_operations(window, store, drop);
                return self.perform_remote_in_order(window, operations);
            }
            SidebarAction::PromoteCompanion { session, promotion } => {
                if let Err(refusal) = store.can_promote_companion(session, promotion) {
                    let message = refusal.message();
                    self.action_failed(crate::sidebar_actions::PROMOTE_ACTION, window, Some(session), message);
                    return true;
                }
                let to = store.promotion_placement(promotion);
                vec![RemoteOperation::PromoteCompanion { session, to }]
            }
            action if action.sets_marks() => self.mark_operations(window, action),
            // a shell or a row on this machine, which a remote window shows only from its server
            _ => Vec::new(),
        };
        let mut taken = false;
        for operation in operations {
            taken |= self.perform_remote(window, operation, false);
        }
        taken
    }

    /// A companion move in remote window `window` (upstream's `AppActions.moveCompanion` remote branch): the slot
    /// counts the rows shown here, mapped onto the server's group, which also holds the rows this window detached.
    fn remote_companion_move(
        &self,
        window: Uuid,
        store: &AppStore,
        session: Uuid,
        parent: Uuid,
        index: Option<usize>,
    ) -> RemoteOperation {
        let visible: Vec<Uuid> = store
            .companions(parent)
            .into_iter()
            .map(crate::model::Session::id)
            .filter(|id| *id != session)
            .collect();
        let mut group = self.server_companions(window, parent);
        group.retain(|id| *id != session);
        RemoteOperation::MoveCompanion {
            session,
            parent,
            index: RemoteOperation::companion_index(index, &visible, &group),
        }
    }

    /// The companions window `window`'s server has under `parent`, with the rows this window detached.
    fn server_companions(&self, window: Uuid, parent: Uuid) -> Vec<Uuid> {
        self.window_catalog(window)
            .into_iter()
            .flat_map(|catalog| &catalog.workspaces)
            .flat_map(|workspace| &workspace.sessions)
            .filter(|row| row.fields.parent == Some(parent))
            .map(crate::catalog::frames::CatalogSession::id)
            .collect()
    }

    /// The operations of a drop that nests or promotes its rows, in the order they have to go out.
    fn regroup_operations(&self, window: Uuid, store: &AppStore, drop: SidebarAction) -> Vec<RemoteOperation> {
        match drop {
            SidebarAction::NestSessions { sessions, parent } => self.remote_nest(window, store, &sessions, parent),
            SidebarAction::PromoteCompanions {
                sessions,
                workspace,
                slot,
            } => remote_promotions(store, sessions, workspace, slot),
            _ => Vec::new(),
        }
    }

    /// `sessions` made the first companions of `parent` in remote window `window` (upstream's `moveCompanions` remote
    /// branch): in reverse, all at one index, so each group lands ahead of the one sent before it whatever the size of
    /// the groups on the server, which its catalog can understate.
    fn remote_nest(&self, window: Uuid, store: &AppStore, sessions: &[Uuid], parent: Uuid) -> Vec<RemoteOperation> {
        let visible: Vec<Uuid> = store
            .companions(parent)
            .into_iter()
            .map(crate::model::Session::id)
            .collect();
        let index = RemoteOperation::companion_index(Some(0), &visible, &self.server_companions(window, parent));
        sessions
            .iter()
            .rev()
            .map(|session| RemoteOperation::MoveCompanion {
                session: *session,
                parent,
                index,
            })
            .collect()
    }

    /// The flag and tint operations of a row or workspace menu pick in remote window `window`, whose server keeps them
    /// (upstream's remote branches of `WorkspaceSidebar+ContextMenu.swift` and `+TintMenu.swift`): each one names the
    /// value the row should have, decided against the server's own.
    fn mark_operations(&self, window: Uuid, action: SidebarAction) -> Vec<RemoteOperation> {
        let (Some(store), Some(catalog)) = (self.library.store(window), self.window_catalog(window)) else {
            return Vec::new();
        };
        let flagged = |id: Uuid| super::request::flagged(store, Some(catalog), id);
        let start = self.tint_placement();
        match action {
            SidebarAction::ToggleFlags(ids) => {
                let on = !ids.iter().all(|id| flagged(*id));
                ids.into_iter()
                    .filter(|id| flagged(*id) != on)
                    .map(|session| RemoteOperation::SetFlag { session, on })
                    .collect()
            }
            SidebarAction::ToggleWorkspaceFlags(workspace) => {
                if !catalog.has_sessions(workspace) {
                    return Vec::new();
                }
                let on = !catalog.all_flagged(workspace);
                vec![RemoteOperation::SetWorkspaceFlag { workspace, on }]
            }
            SidebarAction::TintSessions { sessions, choice } => sessions
                .into_iter()
                .filter_map(|session| {
                    let current = store.session(session)?.tint;
                    let next = choice.applied(current, start);
                    (next != current).then(|| RemoteOperation::SetTint {
                        session,
                        update: TintUpdate::to(next),
                    })
                })
                .collect(),
            SidebarAction::TintWorkspace { workspace, choice } => {
                let current = store.workspace(workspace).and_then(|row| row.tint);
                let next = choice.applied(current, start);
                (next != current)
                    .then(|| RemoteOperation::SetWorkspaceTint {
                        workspace,
                        update: TintUpdate::to(next),
                    })
                    .into_iter()
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// Whether window `window` can make, change or end rows now: a local window always, a remote one while its
    /// connection is up, as nothing is queued for its server.
    #[must_use]
    pub fn structural_actions_enabled(&self, window: Uuid) -> bool {
        !self.library.is_remote_window(window)
            || self
                .remote
                .viewer
                .catalogs
                .get(&window)
                .is_some_and(|run| *run.stream.state() == super::CatalogState::Connected)
    }

    /// The refusal of a command for remote window `window`'s server while its connection is down.
    pub(crate) fn not_connected_refusal(&self, window: Uuid) -> Option<String> {
        (!self.structural_actions_enabled(window)).then(|| super::actions::not_connected(&self.remote_host(window)))
    }

    /// Swap Panes (`swap`) or Close Split from the menu or the palette on remote window `window`'s row `session`
    /// (upstream's `swapActiveSessionPanes` and `closeSplit`): a shown scratch is hidden first, so the panes come
    /// into view before Close Split ends one.
    pub(crate) fn remote_pane_command(&mut self, window: Uuid, session: Uuid, swap: bool) {
        let Some(row) = self.library.store(window).and_then(|store| store.session(session)) else {
            return;
        };
        let operation = if swap {
            RemoteOperation::Swap(session)
        } else if row.scratch_active {
            RemoteOperation::SetScratch {
                session,
                shown: false,
                command: None,
            }
        } else if row.split.exists && !row.full_overlay_visible() {
            RemoteOperation::CloseSplit(session)
        } else {
            return;
        };
        self.perform_remote(window, operation, false);
    }

    /// New Session in `workspace` of remote window `window`, with the directory and placement settings (upstream's
    /// `newRemoteSession`); the created row is selected once it arrives.
    pub(crate) fn new_remote_session(&mut self, window: Uuid, workspace: Uuid) -> bool {
        let Some(store) = self.library.store(window) else {
            return false;
        };
        let source = store
            .new_session_directory_source(workspace)
            .map(|session| session.focused_cwd().to_owned());
        let cwd = self
            .settings()
            .remote_new_session_cwd(source.as_deref())
            .map(str::to_owned);
        let after_current =
            self.settings().effective_new_session_placement() == NewSessionPlacementSetting::AfterCurrent;
        let anchor = store
            .selected_session_id()
            .filter(|id| after_current && store.session_location(*id).is_some_and(|at| at.workspace == workspace))
            .map(RemoteSessionPlacement::After);
        let operation = RemoteOperation::NewSession {
            workspace,
            anchor,
            shell: RemoteShellOptions {
                cwd,
                ..RemoteShellOptions::default()
            },
        };
        self.perform_remote(window, operation, true)
    }
}

/// Duplicate Session in a remote window: a fresh shell on the server after the row, in its directory.
pub(super) fn duplicate(store: &AppStore, id: Uuid) -> Option<RemoteOperation> {
    let workspace = store.session_location(id)?.workspace;
    let cwd = store.session(id).map(|session| session.focused_cwd().to_owned());
    Some(RemoteOperation::NewSession {
        workspace,
        anchor: Some(RemoteSessionPlacement::After(id)),
        shell: RemoteShellOptions {
            cwd,
            ..RemoteShellOptions::default()
        },
    })
}

/// Companions `sessions` made top-level before the `slot`th top-level session of `workspace` (upstream's
/// `promoteCompanions` remote branch): repeated inserts after one anchor reverse the order they are sent in.
fn remote_promotions(
    store: &AppStore,
    mut sessions: Vec<Uuid>,
    workspace: Uuid,
    slot: Option<usize>,
) -> Vec<RemoteOperation> {
    let to = store.promotion_placement(CompanionPromotion::Workspace(workspace, slot));
    if matches!(to, Some(RemoteSessionPlacement::After(_))) {
        sessions.reverse();
    }
    sessions
        .into_iter()
        .map(|session| RemoteOperation::PromoteCompanion {
            session,
            to: to.clone(),
        })
        .collect()
}

/// A drop of one row as the anchor the server places it by; a remote window moves one row at a time.
fn drop_sessions(store: &AppStore, sessions: &[Uuid], workspace: Uuid, destination: usize) -> Option<RemoteOperation> {
    let [session] = sessions else {
        return None;
    };
    let rows: Vec<Uuid> = store
        .workspace(workspace)?
        .sessions
        .iter()
        .map(crate::model::Session::id)
        .collect();
    let to = RemoteOperation::drop_placement(*session, workspace, &rows, destination);
    Some(RemoteOperation::MoveSession { session: *session, to })
}

/// A workspace drop as the one move step that lands it there; none when no single step does.
fn drop_workspace(store: &AppStore, workspace: Uuid, destination: usize) -> Option<RemoteOperation> {
    let step = store.workspace_step(workspace, destination)?;
    Some(RemoteOperation::MoveWorkspace {
        workspace,
        to: step.to_owned(),
    })
}

/// Terminate of `roots` (upstream's `terminateRemote`): an undoable close goes as one record, so one undo on the
/// server brings them all back; otherwise each root closes on its own.
fn terminate_operations(roots: Vec<Uuid>, undoable: bool) -> Vec<RemoteOperation> {
    match roots.as_slice() {
        _ if !undoable => roots.into_iter().map(RemoteOperation::close).collect(),
        [] => Vec::new(),
        [session] => vec![RemoteOperation::CloseSession {
            session: *session,
            undoable: true,
        }],
        _ => vec![RemoteOperation::CloseSessions {
            sessions: roots,
            undoable: true,
        }],
    }
}
