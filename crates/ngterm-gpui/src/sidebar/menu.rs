//! The row context menus (upstream's `WorkspaceSidebar+ContextMenu.swift` `menu(forRow:)` and
//! `WorkspaceSidebar+TintMenu.swift`), as a pure model over a snapshot of the window the sidebar took on its last sync
//! (ported from the GTK build's `sidebar/menu.rs`), and the gpui-kit popup menu drawn from it ([`build`]).

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{
    Context, ElementId, IntoElement as _, ParentElement as _, SharedString, Styled as _, Text, Window, div, px,
};
use ngterm_core::model::{
    MoveTree, ROOT_LABEL, SessionContent, SidebarTint, TintChoice, TintColor, TintParts, TintValue,
};
use ngterm_core::remote::catalog::{RemoteWindowFacts, WorkspaceFlags};
use uuid::Uuid;

/// What a session row's menu reads of its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFacts {
    pub name: String,
    pub workspace: Uuid,
    pub flagged: bool,
    /// The agent status is not idle.
    pub has_status: bool,
    /// The focused pane's cwd, what Reveal in Files shows.
    pub cwd: String,
    /// A hidden overlay goes with the session, which its close confirmation names.
    pub hidden_overlays: bool,
    /// A parent's companions in sidebar order, which close with it and its close confirmation names.
    pub companions: Vec<Uuid>,
    /// The row's tint, what the Tint submenu checks.
    pub tint: Option<SidebarTint>,
    /// What the row shows: a page companion has no terminal to duplicate.
    pub content: SessionContent,
    /// The machine a remote row was attached from.
    pub remote_host: Option<String>,
    /// The parent of a companion row, which cannot be converted into a companion; `None` for a top-level row.
    pub parent: Option<Uuid>,
}

/// What a workspace row's menu reads of its workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceFacts {
    pub id: Uuid,
    pub name: String,
    pub session_count: usize,
    pub focus_member: bool,
    /// The only marked workspace, with the filter applied (upstream's `isSoleFocus`).
    pub sole_focus: bool,
    /// Every session is flagged, the ones the flagged view hides included (upstream's `allSessionsFlagged`).
    pub all_flagged: bool,
    /// The row's own tint.
    pub tint: Option<SidebarTint>,
}

/// The window as the menus and the sidebar's other handlers see it, taken on each refresh.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MenuContext {
    /// The multi-selection in visible order (empty unless it holds the selected session).
    pub selection: Vec<Uuid>,
    pub sessions: HashMap<Uuid, SessionFacts>,
    /// Every workspace in display order, the root first under its label.
    pub workspaces: Vec<WorkspaceFacts>,
    /// The root container of top-level sessions; `None` in a remote window whose server predates them.
    pub root: Option<Uuid>,
    pub can_remove_workspace: bool,
    /// The full tree in workspace order, used for moves and workspace-scoped closes.
    pub moves: MoveTree,
    /// The flat flagged list shows: its rows are not in workspace order, so no session is above or below another.
    pub flat_list: bool,
    /// The last Show On pick ([`ngterm_core::Core::tint_placement`]), what an untinted row's Show On checks.
    pub tint_placement: TintParts,
    /// A remote window's server as its menus see it; `None` in a local window.
    pub remote: Option<RemoteWindowFacts>,
}

impl MenuContext {
    /// What a session row's menu acts on: the selection when the clicked row is in it, else the clicked row (upstream's
    /// `sidebarSelectionTargets(forContextSession:)` for a rendered row).
    #[must_use]
    pub fn targets(&self, clicked: Uuid) -> Vec<Uuid> {
        if self.selection.contains(&clicked) {
            self.selection.clone()
        } else {
            vec![clicked]
        }
    }

    pub(super) fn close_targets(
        &self,
        clicked: Uuid,
        workspace: Uuid,
        scope: CloseScope,
    ) -> impl Iterator<Item = Uuid> + '_ {
        let (rows, pivot, clicked_parent) = self
            .moves
            .workspaces
            .iter()
            .find(|(id, _)| *id == workspace)
            .and_then(|(_, rows)| {
                let pivot = rows.iter().position(|(id, _)| *id == clicked)?;
                Some((rows.as_slice(), pivot, rows[pivot].1))
            })
            .unwrap_or((&[], 0, None));
        let kept_parent = clicked_parent.filter(|_| scope != CloseScope::All);
        let mut selected_root = None;
        rows.iter().enumerate().filter_map(move |(index, &(id, parent))| {
            let in_scope = match scope {
                CloseScope::Other => index != pivot,
                CloseScope::Above => !self.flat_list && index < pivot,
                CloseScope::Below => !self.flat_list && index > pivot,
                CloseScope::All => true,
            };
            let eligible = in_scope && Some(id) != kept_parent;
            if let Some(parent) = parent {
                (eligible && selected_root != Some(parent)).then_some(id)
            } else {
                selected_root = eligible.then_some(id);
                selected_root
            }
        })
    }

    fn workspace(&self, id: Uuid) -> Option<&WorkspaceFacts> {
        self.workspaces.iter().find(|workspace| workspace.id == id)
    }

    /// Whether workspace `id` has sessions and has them all flagged, as Flag All Sessions reads and acts on it: the
    /// server's flags in a remote window whose server keeps them, detached rows included, else the shown rows'.
    fn workspace_flags(&self, id: Uuid) -> WorkspaceFlags {
        let server = self
            .remote
            .as_ref()
            .filter(|remote| remote.marks_on_server)
            .map(|remote| remote.workspace_flags.get(&id).copied().unwrap_or_default());
        server.unwrap_or_else(|| {
            let facts = self.workspace(id);
            WorkspaceFlags {
                has_sessions: facts.is_some_and(|facts| facts.session_count > 0),
                all_flagged: facts.is_some_and(|facts| facts.all_flagged),
            }
        })
    }

    /// A remote window's rows change only on its server, which cannot be asked while the window is not connected
    /// (upstream's `serverActionsBlocked`).
    #[must_use]
    pub fn server_blocked(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| !remote.connected)
    }

    fn remote_window(&self) -> bool {
        self.remote.is_some()
    }

    /// A remote window whose server predates top-level sessions, which has no root to move into or focus.
    fn lacks_root(&self) -> bool {
        self.remote_window() && self.root.is_none()
    }

    /// Flag and tint are the server's and it cannot be asked now (upstream's `marksBlocked`).
    fn marks_blocked(&self) -> bool {
        self.remote.as_ref().is_some_and(RemoteWindowFacts::marks_blocked)
    }
}

/// Which sessions to close in the clicked row's workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseScope {
    Other,
    Above,
    Below,
    All,
}

/// What a menu item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    ClearStatus(Vec<Uuid>),
    MarkForAttention(Vec<Uuid>),
    /// Start the inline rename of a row.
    Rename(Uuid),
    /// Copy a name to the clipboard; `None` (a blank workspace name) leaves the clipboard alone.
    CopyName(Option<String>),
    Duplicate(Uuid),
    /// New Companion of a row's session.
    NewCompanion(Uuid),
    /// Duplicate as Companion of a row's session.
    DuplicateAsCompanion(Uuid),
    /// Convert to Companion of a row's session.
    ConvertToCompanion(Uuid),
    /// A new session on the machine a remote row came from.
    NewRemoteSession(Uuid),
    /// End a remote row's session on the machine it came from, confirmed first.
    EndRemoteSession(Uuid),
    MoveTo {
        sessions: Vec<Uuid>,
        workspace: Uuid,
    },
    /// Move Under: companion `session` joins `parent`'s group, last.
    MoveUnder {
        session: Uuid,
        parent: Uuid,
    },
    /// A companion's Move to: `session` becomes a top-level session of `workspace`, last.
    Promote {
        session: Uuid,
        workspace: Uuid,
    },
    ToggleFlags(Vec<Uuid>),
    /// Reveal a directory in the file manager.
    Reveal(String),
    Close(Vec<Uuid>),
    CloseInWorkspace {
        clicked: Uuid,
        workspace: Uuid,
        scope: CloseScope,
    },
    NewSession(Uuid),
    OpenDirectory(Uuid),
    /// Collapse Workspace / Expand Workspace: folds or opens the clicked workspace row.
    ToggleExpansion(Uuid),
    ToggleFocus(Uuid),
    FocusMembership {
        workspace: Uuid,
        member: bool,
    },
    /// Flag All Sessions / Unflag All Sessions.
    ToggleWorkspaceFlags(Uuid),
    CloseWorkspaceSessions(Uuid),
    DeleteWorkspace(Uuid),
    /// A Tint submenu choice for the session targets.
    Tint {
        sessions: Vec<Uuid>,
        choice: TintChoice,
    },
    /// A Tint submenu choice for a workspace row's own tint.
    TintWorkspace {
        workspace: Uuid,
        choice: TintChoice,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub label: String,
    pub action: MenuAction,
    pub enabled: bool,
    /// Drawn with a check mark.
    pub checked: bool,
    /// A tint color's swatch drawn before the label.
    pub swatch: Option<TintValue>,
}

impl MenuItem {
    fn new(label: impl Into<String>, action: MenuAction) -> Self {
        Self {
            label: label.into(),
            action,
            enabled: true,
            checked: false,
            swatch: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    Item(MenuItem),
    Submenu {
        label: String,
        items: Vec<MenuEntry>,
    },
    /// A section title, not clickable.
    Header(String),
    Separator,
}

/// A session row's menu: Clear Status first while a target has a status and Mark for Attention while one is idle,
/// Rename and Copy Name and Duplicate Session and New Companion for one target, Move to the workspaces the targets are
/// not all in and can move to, the top-level sessions first (disabled for a top-level target while the remote server
/// predates top-level sessions and has no root); for a single companion, Move to lists every workspace it becomes
/// top-level in and Move Under the other parents; a top-level row's Focus and Add to Focus items for the top-level
/// sessions, Flag or Unflag, Reveal for one target, a Close Sessions submenu for the clicked row's workspace, and
/// Close. A remote row in a local window also offers a new session on its machine, and ending its session there.
/// In a remote window every row is its server's: the machine-local items (New Session and End Session on its host,
/// Duplicate as Companion) are not shown, and Rename, Duplicate Session, New Companion, Move to and Move Under are
/// disabled while the server is not connected.
#[must_use]
pub fn session_menu(context: &MenuContext, clicked: Uuid, reveal_enabled: impl Fn(&str) -> bool) -> Vec<MenuEntry> {
    let targets = context.targets(clicked);
    let facts: Vec<&SessionFacts> = targets.iter().filter_map(|id| context.sessions.get(id)).collect();
    let single = targets.len() == 1;
    let mut menu = Vec::new();
    if facts.iter().any(|facts| facts.has_status) {
        let label = if single { "Clear Status" } else { "Clear Statuses" };
        menu.push(MenuEntry::Item(MenuItem::new(
            label,
            MenuAction::ClearStatus(targets.clone()),
        )));
    }
    // the idle row's counterpart of Clear Status: `session status completed` on the idle targets
    if facts.iter().any(|facts| !facts.has_status) {
        menu.push(MenuEntry::Item(MenuItem::new(
            "Mark for Attention",
            MenuAction::MarkForAttention(targets.clone()),
        )));
    }
    if !facts.is_empty() {
        menu.push(MenuEntry::Separator);
    }
    if targets.len() <= 1 {
        menu.push(MenuEntry::Item(MenuItem {
            enabled: !context.server_blocked(),
            ..MenuItem::new("Rename", MenuAction::Rename(clicked))
        }));
    }
    if single {
        menu.extend(single_target_items(context, &facts, clicked));
    }
    menu.extend(move_entries(context, &facts, &targets, clicked));
    if let Some(root) = context.root.filter(|root| {
        context
            .sessions
            .get(&clicked)
            .is_some_and(|facts| facts.workspace == *root)
    }) {
        menu.extend(root_focus_items(context, root));
    }
    let all_flagged = !facts.is_empty() && facts.iter().all(|facts| facts.flagged);
    let flag = match (single, all_flagged) {
        (true, true) => "Unflag",
        (true, false) => "Flag",
        (false, true) => "Unflag Sessions",
        (false, false) => "Flag Sessions",
    };
    menu.push(MenuEntry::Item(MenuItem {
        enabled: !context.marks_blocked(),
        ..MenuItem::new(flag, MenuAction::ToggleFlags(targets.clone()))
    }));
    menu.push(session_tint_submenu(context, &targets));
    if single && let Some(facts) = context.sessions.get(&clicked) {
        menu.push(MenuEntry::Item(MenuItem {
            enabled: reveal_enabled(&facts.cwd),
            ..MenuItem::new("Reveal in Files", MenuAction::Reveal(facts.cwd.clone()))
        }));
    }
    if single && !context.remote_window() {
        menu.extend(remote_host(&facts).map(|host| {
            MenuEntry::Item(MenuItem::new(
                format!("End Session on {host}…"),
                MenuAction::EndRemoteSession(clicked),
            ))
        }));
    }
    let close = if single {
        "Close Session".to_owned()
    } else {
        format!("Close {} Sessions", targets.len())
    };
    menu.extend(close_sessions_submenu(context, clicked));
    menu.push(MenuEntry::Item(MenuItem::new(close, MenuAction::Close(targets))));
    menu
}

fn close_sessions_submenu(context: &MenuContext, clicked: Uuid) -> Option<MenuEntry> {
    let workspace = context.sessions.get(&clicked)?.workspace;
    let items = [
        ("Close Other Sessions", CloseScope::Other),
        ("Close Sessions Above", CloseScope::Above),
        ("Close Sessions Below", CloseScope::Below),
        ("Close All Sessions", CloseScope::All),
    ]
    .into_iter()
    .map(|(label, scope)| {
        MenuEntry::Item(MenuItem {
            enabled: context.close_targets(clicked, workspace, scope).next().is_some(),
            ..MenuItem::new(
                label,
                MenuAction::CloseInWorkspace {
                    clicked,
                    workspace,
                    scope,
                },
            )
        })
    })
    .collect();
    Some(MenuEntry::Submenu {
        label: "Close Sessions".to_owned(),
        items,
    })
}

/// What only one target offers: Copy Name and the session creators, the remote row's among them, then the companion
/// items in their own section. Convert to Companion is omitted on a companion row and disabled in a remote window; a row
/// attached from another machine is converted by its origin.
fn single_target_items(context: &MenuContext, facts: &[&SessionFacts], clicked: Uuid) -> Vec<MenuEntry> {
    let name = context.sessions.get(&clicked).map(|facts| facts.name.clone());
    let blocked = context.server_blocked();
    let mut items = vec![
        MenuItem::new("Copy Name", MenuAction::CopyName(name)),
        MenuItem {
            enabled: !blocked,
            ..MenuItem::new("Duplicate Session", MenuAction::Duplicate(clicked))
        },
    ];
    // a remote window's rows are its server's, which its own actions reach
    if !context.remote_window() {
        items.extend(
            remote_host(facts)
                .map(|host| MenuItem::new(format!("New Session on {host}"), MenuAction::NewRemoteSession(clicked))),
        );
    }
    let mut section = vec![MenuItem {
        enabled: !blocked,
        ..MenuItem::new("New Companion", MenuAction::NewCompanion(clicked))
    }];
    let row = facts.first();
    if !context.remote_window() && row.is_some_and(|facts| facts.content == SessionContent::Terminal) {
        section.push(MenuItem::new(
            "Duplicate as Companion",
            MenuAction::DuplicateAsCompanion(clicked),
        ));
    }
    if row.is_some_and(|facts| facts.parent.is_none()) {
        section.push(MenuItem {
            enabled: !context.remote_window(),
            ..MenuItem::new("Convert to Companion", MenuAction::ConvertToCompanion(clicked))
        });
    }
    let mut entries: Vec<MenuEntry> = items.into_iter().map(MenuEntry::Item).collect();
    entries.push(MenuEntry::Separator);
    entries.extend(section.into_iter().map(MenuEntry::Item));
    entries.push(MenuEntry::Separator);
    entries
}

/// The machine the only target's row came from.
fn remote_host<'a>(facts: &[&'a SessionFacts]) -> Option<&'a str> {
    facts.first().and_then(|facts| facts.remote_host.as_deref())
}

/// A top-level row's focus pair for the root, which has no row of its own (upstream's `addRootFocusItems`), set apart.
fn root_focus_items(context: &MenuContext, root: Uuid) -> [MenuEntry; 4] {
    let facts = context.workspace(root);
    let focused = facts.is_some_and(|facts| facts.sole_focus);
    let member = facts.is_some_and(|facts| facts.focus_member);
    [
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem::new(
            if focused {
                format!("Unfocus {ROOT_LABEL}")
            } else {
                format!("Focus {ROOT_LABEL}")
            },
            MenuAction::ToggleFocus(root),
        )),
        MenuEntry::Item(MenuItem::new(
            if member {
                format!("Remove {ROOT_LABEL} from Focus")
            } else {
                format!("Add {ROOT_LABEL} to Focus")
            },
            MenuAction::FocusMembership {
                workspace: root,
                member: !member,
            },
        )),
        MenuEntry::Separator,
    ]
}

/// A single companion's Move to (promotion) and Move Under, else the targets' Move to (upstream's `companionID`
/// branch).
fn move_entries(context: &MenuContext, facts: &[&SessionFacts], targets: &[Uuid], clicked: Uuid) -> Vec<MenuEntry> {
    let companion_moves: Vec<MenuEntry> = if targets.len() == 1 {
        promotion_submenu(context, clicked)
            .into_iter()
            .chain(move_under_submenu(context, clicked))
            .collect()
    } else {
        Vec::new()
    };
    if companion_moves.is_empty() {
        move_to_submenu(context, facts, targets).into_iter().collect()
    } else {
        companion_moves
    }
}

/// Move to: the workspaces the targets are not all in and the store moves them to (upstream's `canMoveSessions`), the
/// top-level sessions first; `None` when there is none. A server predating top-level sessions lists them disabled for
/// a top-level target, which they would otherwise take.
fn move_to_submenu(context: &MenuContext, facts: &[&SessionFacts], targets: &[Uuid]) -> Option<MenuEntry> {
    workspace_submenu(
        context,
        facts.iter().any(|facts| facts.parent.is_none()),
        |workspace| {
            facts.iter().any(|facts| facts.workspace != workspace)
                && context.moves.can_move_sessions(targets, workspace, None)
        },
        |workspace| MenuAction::MoveTo {
            sessions: targets.to_vec(),
            workspace,
        },
    )
}

/// Move to on a single companion row (upstream's `companionPromotionMenu`): every workspace the store promotes it into,
/// appended; `None` when there is none.
fn promotion_submenu(context: &MenuContext, companion: Uuid) -> Option<MenuEntry> {
    context.moves.parent(companion)?;
    workspace_submenu(
        context,
        true,
        |workspace| context.moves.can_promote_companion(companion, workspace),
        |workspace| MenuAction::Promote {
            session: companion,
            workspace,
        },
    )
}

/// A Move to submenu of the `eligible` workspaces, each running `action`; the top-level sessions show first, disabled,
/// when a server predating them would take a target that `takes_root`; `None` when it lists nothing.
fn workspace_submenu(
    context: &MenuContext,
    takes_root: bool,
    eligible: impl Fn(Uuid) -> bool,
    action: impl Fn(Uuid) -> MenuAction,
) -> Option<MenuEntry> {
    let unavailable = (context.lacks_root() && takes_root).then(|| {
        MenuEntry::Item(MenuItem {
            enabled: false,
            ..MenuItem::new(ROOT_LABEL, action(Uuid::nil()))
        })
    });
    let destinations: Vec<MenuEntry> = unavailable
        .into_iter()
        .chain(
            context
                .workspaces
                .iter()
                .filter(|workspace| eligible(workspace.id))
                .map(|workspace| {
                    MenuEntry::Item(MenuItem {
                        enabled: !context.server_blocked(),
                        ..MenuItem::new(workspace.name.clone(), action(workspace.id))
                    })
                }),
        )
        .collect();
    (!destinations.is_empty()).then(|| MenuEntry::Submenu {
        label: "Move to".to_owned(),
        items: destinations,
    })
}

/// Move Under, on a single companion row only (upstream's `companionParentMenu`): the window's other top-level sessions
/// under their workspaces' headers, minus the current parent and what the move refuses
/// ([`MoveTree::can_move_companion`]); `None` when no parent is eligible.
fn move_under_submenu(context: &MenuContext, companion: Uuid) -> Option<MenuEntry> {
    let current = context.moves.parent(companion)?;
    let mut items = Vec::new();
    // in display order, the top-level sessions first
    let shown = context
        .workspaces
        .iter()
        .filter_map(|facts| context.moves.workspaces.iter().find(|(id, _)| *id == facts.id));
    for (workspace, rows) in shown {
        let parents: Vec<MenuEntry> = rows
            .iter()
            .filter(|(id, parent)| {
                parent.is_none() && *id != current && context.moves.can_move_companion(companion, *id).is_ok()
            })
            .filter_map(|(id, _)| {
                let name = context.sessions.get(id)?.name.clone();
                Some(MenuEntry::Item(MenuItem {
                    enabled: !context.server_blocked(),
                    ..MenuItem::new(
                        name,
                        MenuAction::MoveUnder {
                            session: companion,
                            parent: *id,
                        },
                    )
                }))
            })
            .collect();
        if parents.is_empty() {
            continue;
        }
        let header = context
            .workspace(*workspace)
            .map(|facts| facts.name.clone())
            .unwrap_or_default();
        items.push(MenuEntry::Header(header));
        items.extend(parents);
    }
    (!items.is_empty()).then(|| MenuEntry::Submenu {
        label: "Move Under".to_owned(),
        items,
    })
}

/// A workspace row's menu: Rename, Copy Name, the session creators, Collapse Workspace while the row shows `expanded`
/// (else Expand Workspace), the focus pair, Flag All Sessions or Unflag All Sessions (disabled for an empty workspace),
/// Close All Sessions (disabled when there are no sessions in this window for the workspace), and Delete Workspace
/// (disabled while no named workspace exists). In a remote window, Open Directory… is disabled, Rename and New
/// Session are disabled while the server is not connected, and Delete Workspace (a detach or a terminate) stays
/// enabled for every workspace. The fold item is the one per-row fold left with the chevrons
/// hidden and the whole-row click off (#909).
#[must_use]
pub fn workspace_menu(context: &MenuContext, id: Uuid, expanded: bool) -> Vec<MenuEntry> {
    let facts = context.workspace(id);
    let name = facts
        .map(|facts| facts.name.trim().to_owned())
        .filter(|name| !name.is_empty());
    let focused = facts.is_some_and(|facts| facts.sole_focus);
    let member = facts.is_some_and(|facts| facts.focus_member);
    let WorkspaceFlags {
        has_sessions,
        all_flagged,
    } = context.workspace_flags(id);
    let blocked = context.server_blocked();
    vec![
        MenuEntry::Item(MenuItem {
            enabled: !blocked,
            ..MenuItem::new("Rename", MenuAction::Rename(id))
        }),
        MenuEntry::Item(MenuItem::new("Copy Name", MenuAction::CopyName(name))),
        MenuEntry::Item(MenuItem {
            enabled: !blocked,
            ..MenuItem::new("New Session", MenuAction::NewSession(id))
        }),
        MenuEntry::Item(MenuItem {
            enabled: !context.remote_window(),
            ..MenuItem::new("Open Directory…", MenuAction::OpenDirectory(id))
        }),
        MenuEntry::Item(MenuItem::new(
            if expanded {
                "Collapse Workspace"
            } else {
                "Expand Workspace"
            },
            MenuAction::ToggleExpansion(id),
        )),
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem::new(
            if focused { "Unfocus" } else { "Focus" },
            MenuAction::ToggleFocus(id),
        )),
        MenuEntry::Item(MenuItem::new(
            if member { "Remove from Focus" } else { "Add to Focus" },
            MenuAction::FocusMembership {
                workspace: id,
                member: !member,
            },
        )),
        MenuEntry::Separator,
        // every session of the workspace, the ones the flagged tree layout hides included
        MenuEntry::Item(MenuItem {
            enabled: has_sessions && !context.marks_blocked(),
            ..MenuItem::new(
                if all_flagged {
                    "Unflag All Sessions"
                } else {
                    "Flag All Sessions"
                },
                MenuAction::ToggleWorkspaceFlags(id),
            )
        }),
        tint_submenu(&[facts.and_then(|facts| facts.tint)], context, |choice| {
            MenuAction::TintWorkspace { workspace: id, choice }
        }),
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem {
            enabled: facts.is_some_and(|facts| facts.session_count > 0),
            ..MenuItem::new("Close All Sessions", MenuAction::CloseWorkspaceSessions(id))
        }),
        // a remote window detaches any shown workspace, its last one too (upstream's `canCloseWorkspace`)
        MenuEntry::Item(MenuItem {
            enabled: context.can_remove_workspace || context.remote_window(),
            ..MenuItem::new("Delete Workspace", MenuAction::DeleteWorkspace(id))
        }),
    ]
}

/// The session targets' Tint submenu.
fn session_tint_submenu(context: &MenuContext, targets: &[Uuid]) -> MenuEntry {
    let tints: Vec<Option<SidebarTint>> = targets
        .iter()
        .map(|id| context.sessions.get(id).and_then(|facts| facts.tint))
        .collect();
    tint_submenu(&tints, context, |choice| MenuAction::Tint {
        sessions: targets.to_vec(),
        choice,
    })
}

/// The Tint submenu (upstream's `tintMenuItem`): None and the twelve colors with their swatches, a checked "Custom
/// #rrggbb" entry while every target shares one hex (the menu has no picker: a hex comes from the control API), then
/// Show On's placements, enabled only while every target is tinted. An entry is checked only when every target shares
/// it; an untinted target counts as on the last Show On pick, which a color from here starts it on. Every entry is off
/// while the tint is a server's that cannot be asked.
fn tint_submenu(
    current: &[Option<SidebarTint>],
    context: &MenuContext,
    action: impl Fn(TintChoice) -> MenuAction,
) -> MenuEntry {
    let placement = context.tint_placement;
    let colors: Vec<Option<TintValue>> = current.iter().map(|tint| tint.map(SidebarTint::color)).collect();
    let shared = |color: Option<TintValue>| !colors.is_empty() && colors.iter().all(|each| *each == color);
    let swatched = |label: String, value: TintValue| {
        MenuEntry::Item(MenuItem {
            checked: shared(Some(value)),
            swatch: Some(value),
            ..MenuItem::new(label, action(TintChoice::Color(Some(value))))
        })
    };
    let mut items = vec![MenuEntry::Item(MenuItem {
        checked: shared(None),
        ..MenuItem::new("None", action(TintChoice::Color(None)))
    })];
    items.extend(
        TintColor::ALL
            .into_iter()
            .map(|color| swatched(color.title().to_owned(), TintValue::Named(color))),
    );
    if let [Some(hex @ TintValue::Hex(_)), ..] = colors[..]
        && shared(Some(hex))
    {
        items.push(swatched(format!("Custom {}", hex.wire()), hex));
    }
    items.push(MenuEntry::Separator);
    items.push(MenuEntry::Header("Show On".to_owned()));
    let all_tinted = current.iter().all(Option::is_some);
    let placed = |parts| {
        !current.is_empty()
            && current
                .iter()
                .all(|tint| tint.map_or(placement, SidebarTint::parts) == parts)
    };
    for (title, parts) in [
        ("Icon", TintParts::ICON),
        ("Name", TintParts::NAME),
        ("Icon and Name", TintParts::BOTH),
    ] {
        items.push(MenuEntry::Item(MenuItem {
            enabled: all_tinted,
            checked: placed(parts),
            ..MenuItem::new(title, action(TintChoice::Parts(parts)))
        }));
    }
    if context.marks_blocked() {
        for item in &mut items {
            if let MenuEntry::Item(item) = item {
                item.enabled = false;
            }
        }
    }
    MenuEntry::Submenu {
        label: "Tint".to_owned(),
        items,
    }
}

/// What a menu item runs its action with.
pub type Perform = Rc<dyn Fn(MenuAction, &mut Window, &mut gpui_kit::App)>;

/// Fills `menu` with `entries`, each item running `perform` with its action; a disabled item shows but does nothing.
pub fn build(
    mut menu: PopupMenu,
    entries: Vec<MenuEntry>,
    perform: &Perform,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    for entry in entries {
        menu = match entry {
            MenuEntry::Separator => menu.separator(),
            MenuEntry::Header(label) => menu.label(label),
            MenuEntry::Item(item) => menu.item(item_of(item, perform)),
            MenuEntry::Submenu { label, items } => {
                let perform = Rc::clone(perform);
                menu.submenu(label, window, cx, move |submenu, window, cx| {
                    build(submenu, items.clone(), &perform, window, cx)
                })
            }
        };
    }
    menu
}

fn item_of(item: MenuItem, perform: &Perform) -> PopupMenuItem {
    let perform = Rc::clone(perform);
    let action = item.action;
    let entry = match item.swatch {
        // drawn as it shows, so the swatch follows the menu's light or dark side as the row it colors does; the label
        // is a Text with an id, so the item keeps its name for a screen reader (an element item carries none itself)
        Some(color) => {
            let label = SharedString::from(item.label);
            PopupMenuItem::element(move |_, cx| {
                let ink = super::look::tint_value(color, cx.theme().mode.is_dark());
                div()
                    .flex()
                    .items_center()
                    .gap(px(SWATCH_GAP))
                    .child(div().size(px(SWATCH)).rounded_full().bg(ink))
                    .child(Text::new(ElementId::from("tint-swatch-label"), label.clone()))
                    .into_any_element()
            })
        }
        None => PopupMenuItem::new(item.label),
    };
    entry
        .checked(item.checked)
        .disabled(!item.enabled)
        .on_click(move |_, window, cx| perform(action.clone(), window, cx))
}

/// A tint swatch's diameter and its gap before the label (upstream's 12-point image inset by 1).
const SWATCH: f32 = 10.0;
const SWATCH_GAP: f32 = 6.0;

#[cfg(test)]
mod tests {
    use super::*;
    use ngterm_core::model::RowHost;

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) if item.enabled => item.label.clone(),
                MenuEntry::Item(item) => format!("({})", item.label),
                MenuEntry::Submenu { label, items } => format!("{label} [{}]", items.len()),
                MenuEntry::Header(label) => format!("# {label}"),
                MenuEntry::Separator => "-".to_owned(),
            })
            .collect()
    }

    /// Workspaces "one" (sessions a, b) and "two" (session c).
    fn context() -> (MenuContext, [Uuid; 2], [Uuid; 3]) {
        let [one, two] = [Uuid::new_v4(), Uuid::new_v4()];
        let [a, b, c] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        let facts = |name: &str, workspace| SessionFacts {
            name: name.to_owned(),
            workspace,
            flagged: false,
            has_status: false,
            cwd: "/tmp".to_owned(),
            hidden_overlays: false,
            companions: Vec::new(),
            tint: None,
            content: SessionContent::Terminal,
            remote_host: None,
            parent: None,
        };
        let workspace = |id, name: &str, count| WorkspaceFacts {
            id,
            name: name.to_owned(),
            session_count: count,
            focus_member: false,
            sole_focus: false,
            all_flagged: false,
            tint: None,
        };
        let context = MenuContext {
            selection: Vec::new(),
            sessions: HashMap::from([(a, facts("a", one)), (b, facts("b", one)), (c, facts("c", two))]),
            workspaces: vec![workspace(one, "one", 2), workspace(two, "two", 1)],
            root: None,
            can_remove_workspace: true,
            moves: MoveTree {
                workspaces: vec![(one, vec![(a, None), (b, None)]), (two, vec![(c, None)])],
                ..MoveTree::default()
            },
            flat_list: false,
            tint_placement: TintParts::ICON,
            remote: None,
        };
        (context, [one, two], [a, b, c])
    }

    /// [`context`] as a remote window of `box`, every row the server's.
    fn remote_context(connected: bool) -> (MenuContext, [Uuid; 2], [Uuid; 3]) {
        let (mut context, workspaces, rows) = context();
        for facts in context.sessions.values_mut() {
            facts.remote_host = Some("box".to_owned());
        }
        context.can_remove_workspace = false;
        context.remote = Some(RemoteWindowFacts {
            host: "box".to_owned(),
            connected,
            ..RemoteWindowFacts::default()
        });
        (context, workspaces, rows)
    }

    fn close_submenu(entries: &[MenuEntry]) -> &[MenuEntry] {
        let [
            ..,
            MenuEntry::Submenu { label, items },
            MenuEntry::Item(MenuItem {
                action: MenuAction::Close(_),
                ..
            }),
        ] = entries
        else {
            panic!("the close submenu must precede the direct close item");
        };
        assert_eq!(label, "Close Sessions");
        items
    }

    #[test]
    fn close_submenu_disables_empty_scopes_even_in_a_multi_selection() {
        let (mut context, [_, two], [a, b, c]) = context();
        let solo = [
            "(Close Other Sessions)",
            "(Close Sessions Above)",
            "(Close Sessions Below)",
            "Close All Sessions",
        ];
        assert_eq!(labels(close_submenu(&session_menu(&context, c, |_| true))), solo);
        assert_eq!(
            labels(close_submenu(&session_menu(&context, a, |_| true))),
            [
                "Close Other Sessions",
                "(Close Sessions Above)",
                "Close Sessions Below",
                "Close All Sessions"
            ]
        );
        assert_eq!(
            labels(close_submenu(&session_menu(&context, b, |_| true))),
            [
                "Close Other Sessions",
                "Close Sessions Above",
                "(Close Sessions Below)",
                "Close All Sessions"
            ]
        );

        context.selection = vec![a, c];
        let menu = session_menu(&context, c, |_| true);
        let submenu = close_submenu(&menu);
        assert_eq!(labels(submenu), solo);
        assert_eq!(
            submenu[3],
            MenuEntry::Item(MenuItem::new(
                "Close All Sessions",
                MenuAction::CloseInWorkspace {
                    clicked: c,
                    workspace: two,
                    scope: CloseScope::All,
                },
            ))
        );
        assert_eq!(context.close_targets(c, two, CloseScope::All).collect::<Vec<_>>(), [c]);
        assert_eq!(
            menu.last(),
            Some(&MenuEntry::Item(MenuItem::new(
                "Close 2 Sessions",
                MenuAction::Close(vec![a, c]),
            )))
        );
    }

    #[test]
    fn workspace_close_requires_the_clicked_row_to_still_be_in_that_workspace() {
        let (context, _, [root_row, _, other_root_row], [a, ..]) = rooted_context();
        let root = context.root.unwrap();
        assert_eq!(
            close_submenu(&session_menu(&context, root_row, |_| true))[3],
            MenuEntry::Item(MenuItem::new(
                "Close All Sessions",
                MenuAction::CloseInWorkspace {
                    clicked: root_row,
                    workspace: root,
                    scope: CloseScope::All,
                },
            ))
        );
        assert_eq!(
            context
                .close_targets(root_row, root, CloseScope::All)
                .collect::<Vec<_>>(),
            [root_row, other_root_row]
        );
        let missing = Uuid::new_v4();
        for scope in [CloseScope::Other, CloseScope::Above, CloseScope::Below, CloseScope::All] {
            assert_eq!(context.close_targets(a, root, scope).next(), None);
            assert_eq!(context.close_targets(missing, root, scope).next(), None);
            assert_eq!(context.close_targets(root_row, missing, scope).next(), None);
        }
        assert!(
            !session_menu(&context, missing, |_| true)
                .iter()
                .any(|entry| matches!(entry, MenuEntry::Submenu { label, .. } if label == "Close Sessions"))
        );
    }

    #[test]
    fn workspace_close_preserves_the_clicked_companions_parent_except_for_close_all() {
        let (mut context, [one, _], [a, parent, _]) = context();
        let [prior, clicked, next, z] = std::array::from_fn(|_| Uuid::new_v4());
        context.moves.workspaces[0].1 = vec![
            (a, None),
            (parent, None),
            (prior, Some(parent)),
            (clicked, Some(parent)),
            (next, Some(parent)),
            (z, None),
        ];
        for (scope, expected) in [
            (CloseScope::Other, &[a, prior, next, z][..]),
            (CloseScope::Above, &[a, prior]),
            (CloseScope::Below, &[next, z]),
            (CloseScope::All, &[a, parent, z]),
        ] {
            assert_eq!(
                context.close_targets(clicked, one, scope).collect::<Vec<_>>(),
                expected,
                "{scope:?}"
            );
        }
        assert_eq!(
            context
                .close_targets(parent, one, CloseScope::Below)
                .collect::<Vec<_>>(),
            [prior, clicked, next, z]
        );
    }

    /// Upstream's `WorkspaceSidebar+ContextMenu` remote-window items: no machine-local creators, nothing that reaches
    /// the server while it cannot be asked.
    #[test]
    fn a_remote_windows_row_menu_offers_only_what_its_server_can_do_now() {
        let (context, _, [a, ..]) = remote_context(true);
        assert_eq!(
            labels(&session_menu(&context, a, |_| true)),
            [
                "Mark for Attention",
                "-",
                "Rename",
                "Copy Name",
                "Duplicate Session",
                "-",
                "New Companion",
                "(Convert to Companion)",
                "-",
                "Move to [2]",
                "Flag",
                "Tint [18]",
                "Reveal in Files",
                "Close Sessions [4]",
                "Close Session"
            ]
        );
        let (offline, [_, two], [a, ..]) = remote_context(false);
        let menu = session_menu(&offline, a, |_| true);
        assert_eq!(
            labels(&menu)[2..7],
            ["(Rename)", "Copy Name", "(Duplicate Session)", "-", "(New Companion)"]
        );
        let move_to = menu.iter().find_map(|entry| match entry {
            MenuEntry::Submenu { label, items } if label == "Move to" => Some(items),
            _ => None,
        });
        assert_eq!(
            move_to.map(|items| labels(items)),
            Some(vec!["(Top-Level Sessions)".to_owned(), "(two)".to_owned()])
        );
        assert!(move_to.unwrap().contains(&MenuEntry::Item(MenuItem {
            enabled: false,
            ..MenuItem::new(
                "two",
                MenuAction::MoveTo {
                    sessions: vec![a],
                    workspace: two
                }
            )
        })));
        assert!(
            labels(&menu).contains(&"Close Session".to_owned()),
            "a detach needs no server"
        );
        assert_eq!(
            labels(close_submenu(&menu)),
            [
                "Close Other Sessions",
                "(Close Sessions Above)",
                "Close Sessions Below",
                "Close All Sessions"
            ],
            "scoped closes can also detach offline"
        );
    }

    /// Upstream's `marksBlocked` (#999): flag and tint a server keeps are off while it cannot be asked; a server
    /// predating them leaves both to this machine, offline too.
    #[test]
    fn a_remote_windows_flag_and_tint_are_off_while_a_server_that_keeps_them_is_offline() {
        let marked = |connected: bool, on_server: bool| {
            let (mut context, [one, _], [a, ..]) = remote_context(connected);
            if let Some(remote) = context.remote.as_mut() {
                remote.marks_on_server = on_server;
                remote.workspace_flags = HashMap::from([(
                    one,
                    WorkspaceFlags {
                        has_sessions: true,
                        all_flagged: false,
                    },
                )]);
            }
            let row = session_menu(&context, a, |_| true);
            let workspace = workspace_menu(&context, one, true);
            let flag = labels(&row).into_iter().find(|label| label.contains("Flag")).unwrap();
            let all = labels(&workspace)
                .into_iter()
                .find(|label| label.contains("Flag All"))
                .unwrap();
            let tint_off = row.iter().any(|entry| {
                matches!(entry, MenuEntry::Submenu { label, items } if label == "Tint"
                    && items.iter().all(|item| !matches!(item, MenuEntry::Item(item) if item.enabled)))
            });
            (flag, all, tint_off)
        };
        assert_eq!(
            marked(false, true),
            ("(Flag)".to_owned(), "(Flag All Sessions)".to_owned(), true)
        );
        assert_eq!(
            marked(true, true),
            ("Flag".to_owned(), "Flag All Sessions".to_owned(), false)
        );
        assert_eq!(
            marked(false, false),
            ("Flag".to_owned(), "Flag All Sessions".to_owned(), false)
        );
    }

    /// Upstream's `workspaceAllFlagged` and `workspaceHasSessions` read the mirror once the server keeps flags: the
    /// label says what the click sends, rows this window detached included.
    #[test]
    fn a_remote_windows_flag_all_item_reads_the_servers_flags() {
        let item = |context: &MenuContext, id: Uuid| {
            labels(&workspace_menu(context, id, true))
                .into_iter()
                .find(|label| label.contains("lag All"))
                .unwrap()
        };
        let (mut context, [one, two], _) = remote_context(true);
        context.workspaces[0].all_flagged = true;
        context.workspaces[1].session_count = 0;
        assert_eq!(item(&context, one), "Unflag All Sessions");
        assert_eq!(item(&context, two), "(Flag All Sessions)");
        if let Some(remote) = context.remote.as_mut() {
            remote.marks_on_server = true;
            remote.workspace_flags = HashMap::from([
                (
                    one,
                    WorkspaceFlags {
                        has_sessions: true,
                        all_flagged: false,
                    },
                ),
                (
                    two,
                    WorkspaceFlags {
                        has_sessions: true,
                        all_flagged: true,
                    },
                ),
            ]);
        }
        assert_eq!(item(&context, one), "Flag All Sessions", "a detached row is unflagged");
        assert_eq!(item(&context, two), "Unflag All Sessions", "every row is detached");
        assert!(labels(&workspace_menu(&context, two, true)).contains(&"(Close All Sessions)".to_owned()));
    }

    #[test]
    fn a_remote_windows_workspace_menu_detaches_any_workspace_and_opens_no_local_directory() {
        let (context, [one, _], _) = remote_context(true);
        let connected = labels(&workspace_menu(&context, one, true));
        assert_eq!(
            connected[..4],
            ["Rename", "Copy Name", "New Session", "(Open Directory…)"]
        );
        assert_eq!(
            connected[connected.len() - 2..],
            ["Close All Sessions", "Delete Workspace"]
        );
        let (offline, [one, _], _) = remote_context(false);
        let blocked = labels(&workspace_menu(&offline, one, true));
        assert_eq!(
            blocked[..4],
            ["(Rename)", "Copy Name", "(New Session)", "(Open Directory…)"]
        );
        assert_eq!(blocked[blocked.len() - 2..], ["Close All Sessions", "Delete Workspace"]);
        assert!(offline.server_blocked() && !context.server_blocked());
    }

    #[test]
    fn a_page_rows_menu_offers_no_duplicate_as_companion() {
        let (mut context, _, [a, ..]) = context();
        context.sessions.get_mut(&a).unwrap().content = SessionContent::Page;
        let labels = labels(&session_menu(&context, a, |_| true));
        assert!(labels.iter().any(|label| label == "New Companion"), "{labels:?}");
        assert!(
            !labels.iter().any(|label| label == "Duplicate as Companion"),
            "{labels:?}"
        );
    }

    #[test]
    fn a_remote_rows_menu_offers_a_new_session_and_ending_its_session_on_its_machine() {
        let (mut context, _, [a, b, ..]) = context();
        context.sessions.get_mut(&a).unwrap().remote_host = Some("studio".to_owned());
        let menu = session_menu(&context, a, |_| true);
        assert!(menu.contains(&MenuEntry::Item(MenuItem::new(
            "New Session on studio",
            MenuAction::NewRemoteSession(a)
        ))));
        assert!(menu.contains(&MenuEntry::Item(MenuItem::new(
            "End Session on studio…",
            MenuAction::EndRemoteSession(a)
        ))));
        let labels = labels(&menu);
        let close = labels.iter().position(|label| label == "Close Session").unwrap();
        assert_eq!(
            labels[close - 2..],
            ["End Session on studio…", "Close Sessions [4]", "Close Session"],
            "beside the close that only detaches"
        );
        assert!(
            !super::session_menu(&context, b, |_| true).iter().any(|entry| matches!(
                entry,
                MenuEntry::Item(MenuItem {
                    action: MenuAction::NewRemoteSession(_) | MenuAction::EndRemoteSession(_),
                    ..
                })
            )),
            "a local row offers neither"
        );
        context.selection = vec![a, b];
        assert!(
            !super::session_menu(&context, a, |_| true).iter().any(|entry| matches!(
                entry,
                MenuEntry::Item(MenuItem {
                    action: MenuAction::EndRemoteSession(_),
                    ..
                })
            )),
            "ending takes one row at a time"
        );
    }

    #[test]
    fn a_single_session_menu_offers_the_single_target_items() {
        let (context, [_, two], [a, ..]) = context();
        let menu = session_menu(&context, a, |_| true);
        assert_eq!(
            labels(&menu),
            [
                "Mark for Attention",
                "-",
                "Rename",
                "Copy Name",
                "Duplicate Session",
                "-",
                "New Companion",
                "Duplicate as Companion",
                "Convert to Companion",
                "-",
                "Move to [1]",
                "Flag",
                "Tint [18]",
                "Reveal in Files",
                "Close Sessions [4]",
                "Close Session"
            ]
        );
        assert!(menu.contains(&MenuEntry::Item(MenuItem::new(
            "New Companion",
            MenuAction::NewCompanion(a)
        ))));
        assert!(menu.contains(&MenuEntry::Item(MenuItem::new(
            "Duplicate as Companion",
            MenuAction::DuplicateAsCompanion(a)
        ))));
        assert!(menu.contains(&MenuEntry::Submenu {
            label: "Move to".into(),
            items: vec![MenuEntry::Item(MenuItem::new(
                "two",
                MenuAction::MoveTo {
                    sessions: vec![a],
                    workspace: two
                }
            ))],
        }));
        assert!(menu.contains(&MenuEntry::Item(MenuItem::new(
            "Convert to Companion",
            MenuAction::ConvertToCompanion(a)
        ))));
        assert_eq!(labels(&session_menu(&context, a, |_| false))[13], "(Reveal in Files)");
    }

    /// Upstream's `testConvertIsOmittedOnACompanionRowAndEnabledOnARowAttachedFromAnotherHost` and
    /// `testCompanionItemsSitInTheirOwnSectionOnParentAndCompanionRows`:
    /// a row attached from another machine is converted by its origin.
    #[test]
    fn convert_is_omitted_on_a_companion_row_and_offered_on_a_remote_row() {
        let (mut context, _, [a, b, ..]) = context();
        context.sessions.get_mut(&a).unwrap().parent = Some(b);
        context.sessions.get_mut(&b).unwrap().remote_host = Some("far".to_owned());
        let companion = labels(&session_menu(&context, a, |_| true));
        assert!(
            !companion.iter().any(|label| label.contains("Convert")),
            "{companion:?}"
        );
        let first = companion.iter().position(|label| label == "New Companion").unwrap();
        assert_eq!(companion[first - 1], "-", "{companion:?}");
        assert_eq!(companion[first + 1], "Duplicate as Companion", "{companion:?}");
        assert_eq!(companion[first + 2], "-", "{companion:?}");
        let remote = labels(&session_menu(&context, b, |_| true));
        assert!(remote.contains(&"Convert to Companion".to_owned()), "{remote:?}");
    }

    /// Upstream's `testMoveToOnACompanionListsEveryWorkspaceAndMakesItTopLevelThere`: b is a's companion; a parent
    /// selected with its companion still moves the group.
    #[test]
    fn move_to_on_a_companion_lists_every_workspace_and_makes_it_top_level_there() {
        let (mut context, [one, two], [a, b, c]) = context();
        context.moves = MoveTree {
            workspaces: vec![(one, vec![(a, None), (b, Some(a))]), (two, vec![(c, None)])],
            ..MoveTree::default()
        };
        let menu = session_menu(&context, b, |_| true);
        assert_eq!(move_to(&menu), ["one", "two"]);
        assert!(menu.iter().any(|entry| matches!(entry, MenuEntry::Submenu { label, items }
            if label == "Move to" && items.get(1) == Some(&MenuEntry::Item(MenuItem::new("two", MenuAction::Promote { session: b, workspace: two }))))));
        context.selection = vec![a, b];
        assert_eq!(move_to(&session_menu(&context, b, |_| true)), ["two"]);
    }

    /// [`context`] with a root, first in display order, holding parent t (companion h) and s.
    fn rooted_context() -> (MenuContext, Uuid, [Uuid; 3], [Uuid; 3]) {
        let (mut context, [one, two], [a, b, c]) = context();
        let root = Uuid::new_v4();
        let [top, helper, second] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        for (id, name, parent) in [
            (top, "top", None),
            (helper, "helper", Some(top)),
            (second, "second", None),
        ] {
            let mut facts = context.sessions[&a].clone();
            facts.name = name.to_owned();
            facts.workspace = root;
            facts.parent = parent;
            context.sessions.insert(id, facts);
        }
        let mut root_facts = context.workspaces[0].clone();
        root_facts.id = root;
        root_facts.name = ROOT_LABEL.to_owned();
        root_facts.session_count = 3;
        context.workspaces.insert(0, root_facts);
        context.root = Some(root);
        context.moves = MoveTree {
            workspaces: vec![
                (one, vec![(a, None), (b, None)]),
                (two, vec![(c, None)]),
                (root, vec![(top, None), (helper, Some(top)), (second, None)]),
            ],
            ..MoveTree::default()
        };
        (context, root, [top, helper, second], [a, b, c])
    }

    fn move_to(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu { label, items } if label == "Move to" => Some(labels(items)),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Upstream's `testMoveToListsTopLevelSessionsFirstAndMovesANamedSessionIntoTheRoot` and
    /// `testMoveToOnARootSessionOffersTheNamedWorkspacesOnly`.
    #[test]
    fn move_to_lists_the_top_level_sessions_first_and_a_top_level_row_the_named_workspaces() {
        let (context, root, [_, _, s], [a, ..]) = rooted_context();
        let menu = session_menu(&context, a, |_| true);
        assert_eq!(move_to(&menu), ["Top-Level Sessions", "two"]);
        assert!(menu.iter().any(|entry| matches!(entry, MenuEntry::Submenu { items, .. }
            if items.first() == Some(&MenuEntry::Item(MenuItem::new(ROOT_LABEL, MenuAction::MoveTo { sessions: vec![a], workspace: root }))))));
        assert_eq!(move_to(&session_menu(&context, s, |_| true)), ["one", "two"]);
    }

    /// Upstream's `WorkspaceSidebarTests.testMoveUnderOnACompanionHeadsTheRootsTopLevelSessions`.
    #[test]
    fn move_under_heads_the_top_level_parents_first() {
        let (mut context, _, [t, _, s], [a, b, _]) = rooted_context();
        if let Some((_, rows)) = context.moves.workspaces.first_mut() {
            rows[1] = (b, Some(a));
        }
        context.sessions.get_mut(&b).unwrap().parent = Some(a);
        let items = move_under(&session_menu(&context, b, |_| true)).unwrap().to_vec();
        assert_eq!(
            labels(&items)[..3],
            ["# Top-Level Sessions".to_owned(), "top".to_owned(), "second".to_owned()]
        );
        assert!(items.contains(&MenuEntry::Item(MenuItem::new(
            "top",
            MenuAction::MoveUnder { session: b, parent: t }
        ))));
        assert!(items.contains(&MenuEntry::Item(MenuItem::new(
            "second",
            MenuAction::MoveUnder { session: b, parent: s }
        ))));
    }

    /// Upstream's `testARootRowFocusesTheRootAndTogglesItsMembership` and
    /// `testANamedSessionRowOffersNoTopLevelSessionsFocusItems`.
    #[test]
    fn a_top_level_row_offers_the_root_focus_pair_and_a_named_row_none() {
        let (mut context, root, [t, h, _], [a, ..]) = rooted_context();
        let titles = |context: &MenuContext, id| labels(&session_menu(context, id, |_| true));
        for id in [t, h] {
            let menu = session_menu(&context, id, |_| true);
            assert!(menu.contains(&MenuEntry::Item(MenuItem::new(
                "Focus Top-Level Sessions",
                MenuAction::ToggleFocus(root)
            ))));
            assert!(menu.contains(&MenuEntry::Item(MenuItem::new(
                "Add Top-Level Sessions to Focus",
                MenuAction::FocusMembership {
                    workspace: root,
                    member: true
                }
            ))));
        }
        assert!(
            !titles(&context, a)
                .iter()
                .any(|title| title.contains(ROOT_LABEL) && !title.starts_with("Move"))
        );
        context.workspaces[0].sole_focus = true;
        context.workspaces[0].focus_member = true;
        let menu = titles(&context, t);
        assert!(menu.contains(&"Unfocus Top-Level Sessions".to_owned()), "{menu:?}");
        assert!(
            menu.contains(&"Remove Top-Level Sessions from Focus".to_owned()),
            "{menu:?}"
        );
    }

    /// Upstream's `testALoneCompanionInARootlessOwnerMovesOnlyToItsWorkspaceWithTopLevelSessionsDisabled`.
    #[test]
    fn a_lone_companion_of_a_rootless_server_moves_to_its_workspaces_with_the_top_level_sessions_disabled() {
        let (mut context, [one, two], [a, b, _]) = remote_context(true);
        context.moves.workspaces = vec![(one, vec![(a, None), (b, Some(a))]), (two, Vec::new())];
        context.sessions.get_mut(&b).unwrap().parent = Some(a);
        let menu = session_menu(&context, b, |_| true);
        assert_eq!(
            move_to(&menu),
            [format!("({ROOT_LABEL})"), "one".to_owned(), "two".to_owned()]
        );
        assert!(move_under(&menu).is_none(), "{:?}", labels(&menu));
    }

    fn move_under(entries: &[MenuEntry]) -> Option<&[MenuEntry]> {
        entries.iter().find_map(|entry| match entry {
            MenuEntry::Submenu { label, items } if label == "Move Under" => Some(items.as_slice()),
            _ => None,
        })
    }

    /// Upstream's `testMoveUnderListsOtherParentsForACompanionAndIsAbsentForAParent`: one holds a, its companion b and
    /// d; two holds c.
    #[test]
    fn move_under_lists_other_parents_for_a_companion_and_is_absent_for_a_parent() {
        let (mut context, [one, two], [a, b, c]) = context();
        let d = Uuid::new_v4();
        let mut d_facts = context.sessions[&a].clone();
        d_facts.name = "d".to_owned();
        context.sessions.insert(d, d_facts);
        context.moves = MoveTree {
            workspaces: vec![(one, vec![(a, None), (b, Some(a)), (d, None)]), (two, vec![(c, None)])],
            ..MoveTree::default()
        };

        assert!(move_under(&session_menu(&context, a, |_| true)).is_none());
        let menu = session_menu(&context, b, |_| true);
        let under = move_under(&menu).expect("a companion's Move Under");
        assert_eq!(labels(under), ["# one", "d", "# two", "c"]);
        let MenuEntry::Item(item) = &under[3] else {
            panic!("c is an item");
        };
        assert_eq!(item.action, MenuAction::MoveUnder { session: b, parent: c });
        let menu_labels = labels(&menu);
        assert!(menu_labels.contains(&"Move Under [4]".to_owned()), "{menu_labels:?}");

        context.selection = vec![b, d];
        assert!(
            move_under(&session_menu(&context, b, |_| true)).is_none(),
            "one target only"
        );
    }

    #[test]
    fn move_under_is_absent_without_an_eligible_parent_and_off_while_the_server_is_away() {
        let (mut context, [one, two], [a, b, c]) = context();
        context.moves = MoveTree {
            workspaces: vec![(one, vec![(a, None), (b, Some(a))]), (two, vec![(c, None)])],
            hosts: [(c, RowHost::Unreachable)].into(),
        };
        assert!(move_under(&session_menu(&context, b, |_| true)).is_none());

        let (mut remote, [one, two], [a, b, c]) = remote_context(false);
        remote.moves = MoveTree {
            workspaces: vec![(one, vec![(a, None), (b, Some(a))]), (two, vec![(c, None)])],
            ..MoveTree::default()
        };
        let menu = session_menu(&remote, b, |_| true);
        assert_eq!(labels(move_under(&menu).expect("listed")), ["# two", "(c)"]);
    }

    #[test]
    fn a_multi_selection_menu_acts_on_every_target() {
        let (mut context, _, [a, b, c]) = context();
        context.selection = vec![a, c];
        context.sessions.get_mut(&a).unwrap().flagged = true;
        context.sessions.get_mut(&c).unwrap().has_status = true;
        let menu = session_menu(&context, c, |_| true);
        assert_eq!(
            labels(&menu),
            [
                "Clear Statuses",
                "Mark for Attention",
                "-",
                "Move to [2]",
                "Flag Sessions",
                "Tint [18]",
                "Close Sessions [4]",
                "Close 2 Sessions"
            ]
        );
        assert!(menu.contains(&MenuEntry::Item(MenuItem::new(
            "Close 2 Sessions",
            MenuAction::Close(vec![a, c])
        ))));
        // outside the selection the menu narrows to the clicked row
        assert_eq!(context.targets(b), [b]);
        context.sessions.get_mut(&c).unwrap().flagged = true;
        assert!(labels(&session_menu(&context, a, |_| true)).contains(&"Unflag Sessions".to_owned()));
    }

    /// `SidebarMarkForAttentionTests`: an idle row offers Mark for Attention and no Clear Status, a row with a status
    /// only Clear Status, a mixed batch both, each acting on every target (the store marks only the idle ones).
    #[test]
    fn mark_for_attention_sits_beside_clear_status_by_the_targets_statuses() {
        let (mut context, _, [a, b, c]) = context();
        let menu = session_menu(&context, a, |_| true);
        assert_eq!(labels(&menu)[..3], ["Mark for Attention", "-", "Rename"]);
        assert_eq!(
            menu[0],
            MenuEntry::Item(MenuItem::new(
                "Mark for Attention",
                MenuAction::MarkForAttention(vec![a])
            ))
        );

        context.sessions.get_mut(&a).unwrap().has_status = true;
        assert_eq!(
            labels(&session_menu(&context, a, |_| true))[..3],
            ["Clear Status", "-", "Rename"]
        );

        context.selection = vec![a, b];
        let menu = session_menu(&context, b, |_| true);
        assert_eq!(labels(&menu)[..3], ["Clear Statuses", "Mark for Attention", "-"]);
        assert!(menu.contains(&MenuEntry::Item(MenuItem::new(
            "Mark for Attention",
            MenuAction::MarkForAttention(vec![a, b])
        ))));
        assert!(labels(&menu).contains(&"Close 2 Sessions".to_owned()));

        // a row gone from the snapshot offers neither, and no separator
        context.selection.clear();
        context.sessions.remove(&c);
        assert_eq!(labels(&session_menu(&context, c, |_| true))[..1], ["Rename"]);
    }

    #[test]
    fn a_workspace_menu_reflects_focus_and_the_last_workspace() {
        let (mut context, [one, _], _) = context();
        assert_eq!(
            labels(&workspace_menu(&context, one, true)),
            [
                "Rename",
                "Copy Name",
                "New Session",
                "Open Directory…",
                "Collapse Workspace",
                "-",
                "Focus",
                "Add to Focus",
                "-",
                "Flag All Sessions",
                "Tint [18]",
                "-",
                "Close All Sessions",
                "Delete Workspace"
            ]
        );
        context.workspaces[0].focus_member = true;
        context.workspaces[0].sole_focus = true;
        context.workspaces[0].name = "  ".into();
        context.can_remove_workspace = false;
        let menu = workspace_menu(&context, one, true);
        assert_eq!(
            labels(&menu)[6..],
            [
                "Unfocus",
                "Remove from Focus",
                "-",
                "Flag All Sessions",
                "Tint [18]",
                "-",
                "Close All Sessions",
                "(Delete Workspace)"
            ]
        );
        assert_eq!(
            menu[1],
            MenuEntry::Item(MenuItem::new("Copy Name", MenuAction::CopyName(None)))
        );
    }

    /// `SidebarWorkspaceExpansionMenuTests`, the menu half: Collapse Workspace on an open row, Expand Workspace on a
    /// folded one, right after Open Directory…, acting on the clicked workspace.
    #[test]
    fn a_workspace_menu_folds_or_opens_the_clicked_workspace() {
        let (context, [one, two], _) = context();
        for (id, expanded, label) in [(one, true, "Collapse Workspace"), (two, false, "Expand Workspace")] {
            let menu = workspace_menu(&context, id, expanded);
            let at = labels(&menu).iter().position(|item| item == "Open Directory…").unwrap();
            assert_eq!(
                menu[at + 1],
                MenuEntry::Item(MenuItem::new(label, MenuAction::ToggleExpansion(id)))
            );
            assert!(
                !labels(&menu).contains(
                    &if expanded {
                        "Expand Workspace"
                    } else {
                        "Collapse Workspace"
                    }
                    .to_owned()
                )
            );
        }
    }

    /// `SidebarWorkspaceFlagTests`: Flag All Sessions until every session is flagged, then Unflag All Sessions, both
    /// acting on the clicked workspace; disabled for an empty workspace.
    #[test]
    fn a_workspace_menu_flags_or_unflags_all_its_sessions() {
        let (mut context, [one, two], _) = context();
        let flag_item = |context: &MenuContext, id| {
            workspace_menu(context, id, true)
                .into_iter()
                .find_map(|entry| match entry {
                    MenuEntry::Item(item) if item.action == MenuAction::ToggleWorkspaceFlags(id) => Some(item),
                    _ => None,
                })
                .unwrap()
        };
        let item = flag_item(&context, one);
        assert_eq!((item.label.as_str(), item.enabled), ("Flag All Sessions", true));
        context.workspaces[0].all_flagged = true;
        assert_eq!(flag_item(&context, one).label, "Unflag All Sessions");
        context.workspaces[1].session_count = 0;
        let item = flag_item(&context, two);
        assert_eq!((item.label.as_str(), item.enabled), ("Flag All Sessions", false));
    }

    /// The Tint submenu of a menu: its entries, `*` marking a checked one and `~` one with a swatch.
    fn tint_entries(menu: &[MenuEntry]) -> Vec<MenuEntry> {
        menu.iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu { label, items } if label == "Tint" => Some(items.clone()),
                _ => None,
            })
            .expect("a Tint submenu")
    }

    fn tint_labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => {
                    let check = if item.checked { "*" } else { "" };
                    let swatch = if item.swatch.is_some() { "~" } else { "" };
                    let label = if item.enabled {
                        item.label.clone()
                    } else {
                        format!("({})", item.label)
                    };
                    format!("{swatch}{label}{check}")
                }
                MenuEntry::Header(label) => format!("# {label}"),
                MenuEntry::Separator => "-".to_owned(),
                MenuEntry::Submenu { label, .. } => label.clone(),
            })
            .collect()
    }

    fn tint_action(entries: &[MenuEntry], label: &str) -> MenuAction {
        entries
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Item(item) if item.label == label => Some(item.action.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {label}"))
    }

    /// `testPickingAColorTintsTheClickedSession`, `testNoneClearsTheTint`: an untinted row checks None and disables
    /// Show On; a tinted one checks its color and placement; each entry acts on the clicked row.
    #[test]
    fn the_tint_submenu_checks_the_rows_tint_and_acts_on_it() {
        let (mut context, _, [a, ..]) = context();
        let entries = tint_entries(&session_menu(&context, a, |_| true));
        assert_eq!(
            tint_labels(&entries),
            [
                "None*",
                "~Red",
                "~Orange",
                "~Yellow",
                "~Green",
                "~Blue",
                "~Purple",
                "~Gray",
                "~Teal",
                "~Pink",
                "~Brown",
                "~Indigo",
                "~Mint",
                "-",
                "# Show On",
                "(Icon)*",
                "(Name)",
                "(Icon and Name)"
            ]
        );
        assert_eq!(
            tint_action(&entries, "Red"),
            MenuAction::Tint {
                sessions: vec![a],
                choice: TintChoice::Color(Some(TintColor::Red.into())),
            }
        );

        context.sessions.get_mut(&a).unwrap().tint = Some(SidebarTint::on_icon(TintColor::Red));
        let entries = tint_entries(&session_menu(&context, a, |_| true));
        let labels = tint_labels(&entries);
        assert_eq!((labels[0].as_str(), labels[1].as_str()), ("None", "~Red*"));
        assert_eq!(labels[15..], ["Icon*", "Name", "Icon and Name"]);
        assert_eq!(
            tint_action(&entries, "None"),
            MenuAction::Tint {
                sessions: vec![a],
                choice: TintChoice::Color(None),
            }
        );
    }

    /// `testABatchChecksOnlyWhatEveryTargetShares`, `testShowOnIsDisabledUnlessEveryTargetIsTinted`,
    /// `testShowOnMovesEachRowsOwnColor`.
    #[test]
    fn a_batch_checks_only_what_every_target_shares() {
        let (mut context, _, [a, b, _]) = context();
        context.selection = vec![a, b];
        context.sessions.get_mut(&a).unwrap().tint = Some(SidebarTint::new(TintColor::Red, TintParts::NAME));
        context.sessions.get_mut(&b).unwrap().tint = Some(SidebarTint::on_icon(TintColor::Green));
        let entries = tint_entries(&session_menu(&context, a, |_| true));
        assert!(
            tint_labels(&entries).iter().all(|label| !label.ends_with('*')),
            "mixed colors and placements check nothing"
        );
        assert_eq!(
            tint_action(&entries, "Icon and Name"),
            MenuAction::Tint {
                sessions: vec![a, b],
                choice: TintChoice::Parts(TintParts::BOTH),
            }
        );

        context.sessions.get_mut(&a).unwrap().tint = Some(SidebarTint::on_icon(TintColor::Blue));
        context.sessions.get_mut(&b).unwrap().tint = Some(SidebarTint::on_icon(TintColor::Blue));
        let labels = tint_labels(&tint_entries(&session_menu(&context, a, |_| true)));
        assert!(labels.contains(&"~Blue*".to_owned()) && labels.contains(&"Icon*".to_owned()));

        context.sessions.get_mut(&b).unwrap().tint = None;
        let labels = tint_labels(&tint_entries(&session_menu(&context, a, |_| true)));
        assert_eq!(
            labels[15..],
            ["(Icon)*", "(Name)", "(Icon and Name)"],
            "one untinted target disables Show On; it counts as on the last pick, the icon"
        );
    }

    const BLUE_HEX: TintValue = TintValue::Hex([0x3a, 0x7b, 0xd5]);

    /// `testEveryPaletteColorIsListedWithASwatch`, `testAHexTintShowsACheckedCustomEntryThatANameReplaces`: a hex tint
    /// checks a swatched Custom entry after the palette and no palette color; a name picked replaces it.
    #[test]
    fn a_hex_tint_shows_a_checked_custom_entry() {
        let (mut context, _, [a, ..]) = context();
        context.sessions.get_mut(&a).unwrap().tint = Some(SidebarTint::new(BLUE_HEX, TintParts::NAME));
        let entries = tint_entries(&session_menu(&context, a, |_| true));
        let labels = tint_labels(&entries);
        assert_eq!(labels[0], "None");
        assert!(
            labels[1..13]
                .iter()
                .all(|label| label.starts_with('~') && !label.ends_with('*')),
            "{labels:?}"
        );
        assert_eq!(labels[13], "~Custom #3a7bd5*");
        assert_eq!(labels[16..], ["Icon", "Name*", "Icon and Name"]);
        assert_eq!(
            tint_action(&entries, "Custom #3a7bd5"),
            MenuAction::Tint {
                sessions: vec![a],
                choice: TintChoice::Color(Some(BLUE_HEX)),
            }
        );
        assert_eq!(
            tint_action(&entries, "Mint"),
            MenuAction::Tint {
                sessions: vec![a],
                choice: TintChoice::Color(Some(TintColor::Mint.into())),
            }
        );

        context.sessions.get_mut(&a).unwrap().tint = Some(SidebarTint::new(TintColor::Mint, TintParts::NAME));
        let labels = tint_labels(&tint_entries(&session_menu(&context, a, |_| true)));
        assert!(!labels.iter().any(|label| label.contains("Custom")), "{labels:?}");
        assert_eq!(labels[12], "~Mint*");
    }

    /// `testAMixedBatchShowsNoCustomEntry`: two different hexes check nothing and list no Custom entry; a shared
    /// placement still checks.
    #[test]
    fn a_mixed_hex_batch_shows_no_custom_entry() {
        let (mut context, _, [a, b, _]) = context();
        context.selection = vec![a, b];
        context.sessions.get_mut(&a).unwrap().tint = Some(SidebarTint::on_icon(BLUE_HEX));
        context.sessions.get_mut(&b).unwrap().tint = Some(SidebarTint::on_icon(TintValue::Hex([0x11, 0x22, 0x33])));
        let labels = tint_labels(&tint_entries(&session_menu(&context, a, |_| true)));
        assert!(!labels.iter().any(|label| label.contains("Custom")), "{labels:?}");
        assert!(labels[..13].iter().all(|label| !label.ends_with('*')), "{labels:?}");
        assert_eq!(labels[15], "Icon*");

        context.sessions.get_mut(&b).unwrap().tint = Some(SidebarTint::on_icon(BLUE_HEX));
        let labels = tint_labels(&tint_entries(&session_menu(&context, a, |_| true)));
        assert_eq!(labels[13], "~Custom #3a7bd5*", "a shared hex");
    }

    /// `testLastPlacementPickStartsTheNextUntintedRow`, the menu side: an untinted row shows the last Show On pick
    /// checked and disabled; a tinted row shows its own.
    #[test]
    fn an_untinted_row_shows_the_last_show_on_pick() {
        let (mut context, [one, _], [a, b, _]) = context();
        context.tint_placement = TintParts::NAME;
        let labels = tint_labels(&tint_entries(&session_menu(&context, a, |_| true)));
        assert_eq!(labels[15..], ["(Icon)", "(Name)*", "(Icon and Name)"]);
        let labels = tint_labels(&tint_entries(&workspace_menu(&context, one, true)));
        assert_eq!(labels[15..], ["(Icon)", "(Name)*", "(Icon and Name)"]);

        context.sessions.get_mut(&b).unwrap().tint = Some(SidebarTint::on_icon(TintColor::Red));
        let labels = tint_labels(&tint_entries(&session_menu(&context, b, |_| true)));
        assert_eq!(labels[15..], ["Icon*", "Name", "Icon and Name"]);
        context.selection = vec![a, b];
        let labels = tint_labels(&tint_entries(&session_menu(&context, a, |_| true)));
        assert_eq!(
            labels[15..],
            ["(Icon)", "(Name)", "(Icon and Name)"],
            "a tinted row on the icon and an untinted one on the name share nothing"
        );
    }

    /// `testWorkspaceMenuTintsTheWorkspaceRowAlone`.
    #[test]
    fn the_workspace_tint_submenu_acts_on_the_workspace_row() {
        let (mut context, [one, _], _) = context();
        context.workspaces[0].tint = Some(SidebarTint::new(TintColor::Purple, TintParts::BOTH));
        let entries = tint_entries(&workspace_menu(&context, one, true));
        let labels = tint_labels(&entries);
        assert_eq!(labels[6], "~Purple*");
        assert_eq!(labels[17], "Icon and Name*");
        assert_eq!(
            tint_action(&entries, "Gray"),
            MenuAction::TintWorkspace {
                workspace: one,
                choice: TintChoice::Color(Some(TintColor::Gray.into())),
            }
        );
    }
}
