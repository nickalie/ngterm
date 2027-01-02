//! Sidebar drag and drop (upstream's `WorkspaceSidebar+DragDrop.swift`): what a drag hovering over the rows proposes,
//! as pure functions over the rows, their vertical spans and the window snapshot. The index arithmetic itself is the
//! host-free [`ngterm_core::sidebar_drop`], shared with `session.move --after/--before`.
//!
//! - A session drag lands on a workspace row (appended), on the upper half of a session row (before it) or on its
//!   lower half (just after it); a selected row drags the whole selection, in visible order. While the tree shows the
//!   top-level sessions, the top quarter of its first workspace row is the gap after them and drops into the root
//!   (upstream's `isRootGap`).
//! - Companions (upstream's #840 `resolveSessionMove`): in the ordinary tree, where they nest, a companion dragged
//!   without its parent has no workspace-level slot (a workspace row, the gap before a top-level row) and moves with
//!   nothing but its siblings, and the gap before a nested companion row takes only that parent's own companions. Any
//!   drop the store would refuse ([`MoveTree::can_move_sessions`]: a companion moves only among its siblings) proposes
//!   nothing, and a top-level session dropped inside a group is drawn after the group, where the store lands it.
//! - A single companion dropped into another group of the ordinary tree changes its parent (upstream's
//!   `resolveCompanionReparent`): on the lower half of a top-level row it becomes that row's first companion, in the
//!   gap before a nested companion row it takes that gap, on the lower half of one it lands right after it. The flagged
//!   layouts keep sibling-only drops.
//! - One or more companions dropped on a workspace row or in the gap before a top-level row become top-level sessions
//!   there, in order (upstream's `resolveCompanionPromotion`).
//! - Top-level sessions dropped on the middle third of another top-level row become its first companions, in order,
//!   each with its own companions (upstream's `isNestDrop`); the upper and lower thirds stay the gaps before and after
//!   the row. Several companions nest from the lower half, where one companion does. A nest the store refuses, one that
//!   changes nothing, and a selection that mixes top-level sessions and companions propose nothing, rather than a
//!   reorder.
//! - The flagged view drags session rows in every layout (upstream's #833). The flat and plain lists reorder the saved
//!   flagged order across workspaces; the flagged tree moves sessions in the real workspace order like the ordinary
//!   tree, its rows addressed by their full indices so a hidden unflagged sibling keeps its side, and a move that
//!   changes no visible row proposes nothing.
//! - A workspace drag ignores session rows: the slot is the count of workspace rows whose midpoint sits above the
//!   cursor, mapped onto the full workspace list through the focus filter's visible indices; the ordinary tree only.
//! - A file-manager folder drop opens a session per directory in the hovered row's workspace, else the sole focused
//!   one, else the current one; the tree only.
//!
//! Ported from the GTK build's `sidebar/drag.rs`; the payload is a plain value GPUI's drag carries.

use std::collections::HashMap;

use ngterm_core::model::{FlaggedOrderPlacement, MoveTree, SessionLocation};
use ngterm_core::sidebar_drop::{
    self, CompanionDropRow, DropIndex, FlaggedTree, SessionDropTarget, SessionSource, companion_child_index,
    companion_reparent, flagged_tree_child_index, resolve_flagged_reorder, resolve_sessions, resolve_workspace,
    workspace_insert_index,
};
use uuid::Uuid;

use super::rows::{RowGroup, RowKind, SidebarRow};

/// What a sidebar row drag carries; local to the app, so no other drop target (a terminal) takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragPayload {
    /// A workspace drag (one id) or a session drag (the dragged block, in visible order).
    pub workspace: bool,
    pub ids: Vec<Uuid>,
}

/// A row's vertical extent in the list's coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowSpan {
    pub top: f64,
    pub height: f64,
}

impl RowSpan {
    fn contains(self, y: f64) -> bool {
        y >= self.top && y < self.top + self.height
    }

    fn mid(self) -> f64 {
        self.top + self.height / 2.0
    }
}

/// How a proposal is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Highlight {
    /// The row is the drop target.
    OnRow(usize),
    /// A line above the row.
    Above(usize),
    /// A line below the row.
    Below(usize),
}

/// What dropping here would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proposal {
    Sessions {
        sessions: Vec<Uuid>,
        workspace: Uuid,
        destination: usize,
    },
    /// Companion `session` joins `parent`'s group at `slot` among its companions.
    Reparent {
        session: Uuid,
        parent: Uuid,
        slot: usize,
    },
    /// `sessions` become the first companions of `parent`, in order, a top-level one with its own companions.
    Nest {
        sessions: Vec<Uuid>,
        parent: Uuid,
    },
    /// Companions `sessions` become top-level sessions of `workspace`, in order, before its `slot`th top-level session
    /// or last.
    Promote {
        sessions: Vec<Uuid>,
        workspace: Uuid,
        slot: Option<usize>,
    },
    /// A move in the flat or plain flagged list's saved order.
    Flagged {
        sessions: Vec<Uuid>,
        placement: FlaggedOrderPlacement,
        anchor: Uuid,
    },
    Workspace {
        workspace: Uuid,
        destination: usize,
    },
    Directories {
        workspace: Uuid,
    },
}

/// Which list the rows are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DropView {
    /// The ordinary workspace tree.
    #[default]
    Tree,
    /// The flagged view's tree layout: workspace rows with only their flagged sessions.
    FlaggedTree,
    /// The flagged view's flat or plain list: session rows in the saved flagged order.
    FlaggedList,
}

impl DropView {
    /// Whether the rows include workspace rows, which a drag can spring-load open.
    #[must_use]
    pub fn has_workspace_rows(self) -> bool {
        self != Self::FlaggedList
    }
}

/// What the drop math reads of the window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DropContext {
    pub locations: HashMap<Uuid, SessionLocation>,
    /// Every workspace in stored order, with its session count.
    pub workspaces: Vec<(Uuid, usize)>,
    /// The root container, which a workspace drag never moves or counts.
    pub root: Option<Uuid>,
    /// The tree lists the root's sessions (the ordinary tree while the focus filter does not hide it, the flagged tree
    /// while one is flagged), so the gap above the first workspace row drops into it.
    pub root_shown: bool,
    pub view: DropView,
    /// The flat and plain lists' rows: the saved flagged order.
    pub flagged_order: Vec<Uuid>,
    /// The workspaces' sessions and which are flagged, for the flagged tree's no-op check.
    pub flagged_tree: FlaggedTree,
    /// The tree as a move sees it, each session with its parent: which drops the store takes.
    pub moves: MoveTree,
    pub sole_focus: Option<Uuid>,
    pub current_workspace: Option<Uuid>,
}

impl DropContext {
    fn session_count(&self, workspace: Uuid) -> usize {
        self.workspaces
            .iter()
            .find(|(id, _)| *id == workspace)
            .map_or(0, |(_, count)| *count)
    }
}

/// The row under `y`, if any.
#[must_use]
pub fn row_at(spans: &[RowSpan], y: f64) -> Option<usize> {
    spans.iter().position(|span| span.contains(y))
}

/// A rows drag of `payload` hovering at `y`, in whichever list the rows are: a workspace drag only in the ordinary
/// tree, a session drag in every view.
#[must_use]
pub fn propose_rows(
    rows: &[SidebarRow],
    spans: &[RowSpan],
    y: f64,
    payload: &DragPayload,
    context: &DropContext,
) -> Option<(Proposal, Highlight)> {
    match (payload.workspace, context.view) {
        (true, DropView::Tree) => propose_workspace(rows, spans, y, *payload.ids.first()?, context),
        (true, _) => None,
        (false, DropView::FlaggedList) => propose_flagged(rows, spans, y, &payload.ids, context),
        (false, _) => propose_sessions(rows, spans, y, &payload.ids, context),
    }
}

/// A session drag of `dragged` over the flat or plain flagged list at `y` (upstream's `resolveFlaggedReorder`): the
/// upper half of a row is the gap before it, the lower half a drop on it, which lands just after it.
#[must_use]
pub fn propose_flagged(
    rows: &[SidebarRow],
    spans: &[RowSpan],
    y: f64,
    dragged: &[Uuid],
    context: &DropContext,
) -> Option<(Proposal, Highlight)> {
    let index = row_at(spans, y)?;
    let row = rows.get(index)?;
    let slot = context.flagged_order.iter().position(|id| *id == row.id)?;
    let (on_row, highlight) = if y < spans[index].mid() {
        (None, Highlight::Above(index))
    } else {
        (Some(row.id), Highlight::Below(index))
    };
    let reorder = resolve_flagged_reorder(&context.flagged_order, dragged, on_row, slot)?;
    Some((
        Proposal::Flagged {
            sessions: reorder.ids,
            placement: reorder.placement,
            anchor: reorder.anchor,
        },
        highlight,
    ))
}

/// A session drag of `dragged` hovering at `y` over the ordinary or the flagged tree: the move it would perform and how
/// to draw it; `None` over empty space or for a drop that changes nothing, in the flagged tree nothing it shows.
#[must_use]
pub fn propose_sessions(
    rows: &[SidebarRow],
    spans: &[RowSpan],
    y: f64,
    dragged: &[Uuid],
    context: &DropContext,
) -> Option<(Proposal, Highlight)> {
    if context.view == DropView::Tree
        && let Some(drop) = propose_group_change(rows, spans, y, dragged, context)
    {
        return drop.proposal();
    }
    let index = row_at(spans, y)?;
    let row = rows.get(index)?;
    // where companions nest, one dragged without its parent has a slot only among its siblings
    let orphans = context.view == DropView::Tree && any_without_parent(dragged, context);
    if orphans && !all_siblings(dragged, context) {
        return None;
    }
    let root_gap = root_gap(rows, spans, index, y, context).map(|root| SessionDropTarget::WorkspaceRow {
        id: root,
        session_count: context.session_count(root),
    });
    let (target, child_index, highlight) = match (row.kind, root_gap) {
        (RowKind::Workspace { .. }, _) if orphans => return None,
        (RowKind::Workspace { .. }, Some(root)) => (root, root_gap_index(context), Highlight::Above(index)),
        (RowKind::Workspace { .. }, None) => (
            SessionDropTarget::WorkspaceRow {
                id: row.id,
                session_count: context.session_count(row.id),
            },
            DropIndex::OnItem,
            Highlight::OnRow(index),
        ),
        (RowKind::Session { .. }, _) => {
            let location = context.locations.get(&row.id)?;
            let target = SessionDropTarget::SessionRow {
                workspace: location.workspace,
                session_index: location.index,
                session_count: location.count,
            };
            if y >= spans[index].mid() {
                let below = if orphans { index } else { group_last_row(rows, index) };
                (target, DropIndex::OnItem, Highlight::Below(below))
            } else if row.group() == (RowGroup::Companion { nested: true }) {
                let before = sibling_gap(row.id, location, dragged, context)?;
                (target, DropIndex::Before(before), Highlight::Above(index))
            } else if orphans {
                return None;
            } else {
                (target, DropIndex::Before(location.index), Highlight::Above(index))
            }
        }
    };
    let sources: Vec<SessionSource> = dragged
        .iter()
        .filter_map(|id| context.locations.get(id))
        .map(|location| SessionSource {
            workspace: location.workspace,
            index: location.index,
        })
        .collect();
    if sources.len() != dragged.len() {
        return None;
    }
    let resolution = resolve_sessions(&sources, target, child_index)?;
    if context.view == DropView::FlaggedTree && !context.flagged_tree.changes_view(dragged, &resolution) {
        return None;
    }
    if !context
        .moves
        .can_move_sessions(dragged, resolution.workspace, Some(resolution.destination))
    {
        return None;
    }
    Some((
        Proposal::Sessions {
            sessions: dragged.to_vec(),
            workspace: resolution.workspace,
            destination: resolution.destination,
        },
        highlight,
    ))
}

/// The root, when `y` sits in the gap above the tree's first workspace row (row `index`, its top quarter): the end of
/// the top-level sessions, which have no row of their own to drop on (upstream's `isRootGap`).
fn root_gap(rows: &[SidebarRow], spans: &[RowSpan], index: usize, y: f64, context: &DropContext) -> Option<Uuid> {
    let root = context
        .root
        .filter(|_| context.view != DropView::FlaggedList && context.root_shown)?;
    let first = rows.iter().position(SidebarRow::is_workspace)?;
    let span = spans.get(index)?;
    (index == first && y < span.top + span.height / 4.0).then_some(root)
}

/// Where the root gap lands: after the last top-level session, in the flagged tree right after the last flagged one so
/// a hidden unflagged sibling keeps its side (upstream's `flaggedTreeChildIndex`).
fn root_gap_index(context: &DropContext) -> DropIndex {
    if context.view != DropView::FlaggedTree {
        return DropIndex::OnItem;
    }
    let visible: Vec<usize> = context
        .flagged_tree
        .workspaces
        .iter()
        .find(|(id, _)| Some(*id) == context.root)
        .map(|(_, sessions)| {
            sessions
                .iter()
                .enumerate()
                .filter(|(_, id)| context.flagged_tree.flagged.contains(id))
                .map(|(index, _)| index)
                .collect()
        })
        .unwrap_or_default();
    flagged_tree_child_index(&visible, DropIndex::Before(visible.len()))
}

/// A single companion dragged at `y` into another group of the ordinary tree; `None` for a drop in its own group, the
/// gap before a top-level row, or a parent the store refuses ([`MoveTree::can_move_companion`]).
fn propose_reparent(
    rows: &[SidebarRow],
    spans: &[RowSpan],
    y: f64,
    dragged: &[Uuid],
    context: &DropContext,
) -> Option<(Proposal, Highlight)> {
    let [session] = *dragged else {
        return None;
    };
    let current = context.moves.parent(session)?;
    let index = row_at(spans, y)?;
    let row = rows.get(index).filter(|row| !row.is_workspace())?;
    let upper = y < spans[index].mid();
    let (target, slot, highlight) = match context.moves.parent(row.id) {
        None if upper => return None,
        None => (
            CompanionDropRow::Parent(row.id),
            DropIndex::OnItem,
            Highlight::OnRow(index),
        ),
        Some(parent) => {
            let position = context.moves.companions(parent).iter().position(|id| *id == row.id)?;
            if upper {
                (
                    CompanionDropRow::Parent(parent),
                    DropIndex::Before(position),
                    Highlight::Above(index),
                )
            } else {
                (
                    CompanionDropRow::Companion { parent, position },
                    DropIndex::OnItem,
                    Highlight::Below(index),
                )
            }
        }
    };
    let reparent = companion_reparent(current, target, slot)?;
    context.moves.can_move_companion(session, reparent.parent).ok()?;
    Some((
        Proposal::Reparent {
            session,
            parent: reparent.parent,
            slot: reparent.slot,
        },
        highlight,
    ))
}

/// Companions dragged at `y` onto a workspace row (appended), into the root gap (after the root's last shown top-level
/// row) or into the gap before a top-level row, where they become top-level sessions (upstream's
/// `resolveCompanionPromotion`).
fn propose_promotion(
    rows: &[SidebarRow],
    spans: &[RowSpan],
    y: f64,
    dragged: &[Uuid],
    context: &DropContext,
) -> Option<(Proposal, Highlight)> {
    if !all_companions(dragged, context) {
        return None;
    }
    let index = row_at(spans, y)?;
    let row = rows.get(index)?;
    let (workspace, slot, highlight) = if row.is_workspace() {
        match root_gap(rows, spans, index, y, context) {
            Some(root) => (root, Some(context.moves.top_level(root).len()), Highlight::Above(index)),
            None => (row.id, None, Highlight::OnRow(index)),
        }
    } else {
        if context.moves.parent(row.id).is_some() || y >= spans[index].mid() {
            return None;
        }
        let workspace = context.locations.get(&row.id)?.workspace;
        let slot = context.moves.top_level(workspace).iter().position(|id| *id == row.id)?;
        (workspace, Some(slot), Highlight::Above(index))
    };
    if !dragged
        .iter()
        .all(|id| context.moves.can_promote_companion(*id, workspace))
    {
        return None;
    }
    Some((
        Proposal::Promote {
            sessions: dragged.to_vec(),
            workspace,
            slot,
        },
        highlight,
    ))
}

fn all_companions(dragged: &[Uuid], context: &DropContext) -> bool {
    !dragged.is_empty() && dragged.iter().all(|id| context.moves.parent(*id).is_some())
}

fn any_without_parent(dragged: &[Uuid], context: &DropContext) -> bool {
    dragged
        .iter()
        .filter_map(|id| context.moves.parent(*id))
        .any(|parent| !dragged.contains(&parent))
}

fn all_siblings(dragged: &[Uuid], context: &DropContext) -> bool {
    let mut parents = dragged.iter().map(|id| context.moves.parent(*id));
    parents
        .next()
        .flatten()
        .is_some_and(|first| parents.all(|parent| parent == Some(first)))
}

/// A drop that changes a session's group in the ordinary tree, or one refused there rather than read as a reorder.
enum GroupChange {
    Proposed((Proposal, Highlight)),
    Refused,
}

impl GroupChange {
    fn proposal(self) -> Option<(Proposal, Highlight)> {
        match self {
            Self::Proposed(proposal) => Some(proposal),
            Self::Refused => None,
        }
    }
}

/// A reparent, a promotion or a nest of the drag at `y`; `None` leaves it to the sibling and workspace moves.
fn propose_group_change(
    rows: &[SidebarRow],
    spans: &[RowSpan],
    y: f64,
    dragged: &[Uuid],
    context: &DropContext,
) -> Option<GroupChange> {
    propose_reparent(rows, spans, y, dragged, context)
        .or_else(|| propose_promotion(rows, spans, y, dragged, context))
        .map(GroupChange::Proposed)
        .or_else(|| propose_nest(rows, spans, y, dragged, context))
}

/// Top-level sessions dragged at `y` over the middle third of another top-level row, or several companions over its
/// lower half (upstream's `resolveNestDrop`): refused when the store refuses one of them, when they mix the two kinds or
/// when nothing changes, so the drop is not read as a reorder; `None` for any other drag.
fn propose_nest(
    rows: &[SidebarRow],
    spans: &[RowSpan],
    y: f64,
    dragged: &[Uuid],
    context: &DropContext,
) -> Option<GroupChange> {
    let index = row_at(spans, y)?;
    let row = rows.get(index).filter(|row| !row.is_workspace())?;
    let span = spans[index];
    let companions = all_companions(dragged, context);
    let on_row = if companions {
        dragged.len() > 1 && y >= span.mid()
    } else {
        y >= span.top + span.height / 3.0 && y < span.top + span.height * 2.0 / 3.0
    };
    if !on_row || !context.locations.contains_key(&row.id) || context.moves.parent(row.id).is_some() {
        return None;
    }
    let mixed = !companions && dragged.iter().any(|id| context.moves.parent(*id).is_some());
    let refused = dragged
        .iter()
        .any(|id| context.moves.can_move_companion(*id, row.id).is_err());
    if mixed || refused || context.moves.companions(row.id).starts_with(dragged) {
        return Some(GroupChange::Refused);
    }
    Some(GroupChange::Proposed((
        Proposal::Nest {
            sessions: dragged.to_vec(),
            parent: row.id,
        },
        Highlight::OnRow(index),
    )))
}

/// The gap before nested companion row `companion` (at `location`) as a workspace child index: only that parent's own
/// companions take it (upstream's `companionChildIndex` gap).
fn sibling_gap(companion: Uuid, location: &SessionLocation, dragged: &[Uuid], context: &DropContext) -> Option<usize> {
    let parent = context.moves.parent(companion)?;
    if !dragged.iter().all(|id| context.moves.parent(*id) == Some(parent)) {
        return None;
    }
    let parent_index = context.locations.get(&parent)?.index;
    let slot = location.index.checked_sub(parent_index + 1)?;
    Some(companion_child_index(parent_index, DropIndex::Before(slot)))
}

/// The last row of the group row `index` sits in, a parent's shown companions after it: a top-level session dropped
/// on a parent or one of its companions lands after the whole group.
fn group_last_row(rows: &[SidebarRow], index: usize) -> usize {
    let nested = |row: &SidebarRow| row.group() == (RowGroup::Companion { nested: true });
    let starts_group = rows
        .get(index)
        .is_some_and(|row| nested(row) || matches!(row.group(), RowGroup::Parent { .. }));
    if !starts_group {
        return index;
    }
    let mut last = index;
    while rows.get(last + 1).is_some_and(nested) {
        last += 1;
    }
    last
}

/// A workspace drag of `dragged` hovering at `y` (upstream's `resolveWorkspaceMove`): session rows are ignored, the
/// slot counts the rendered workspace rows whose midpoint is above the cursor.
#[must_use]
pub fn propose_workspace(
    rows: &[SidebarRow],
    spans: &[RowSpan],
    y: f64,
    dragged: Uuid,
    context: &DropContext,
) -> Option<(Proposal, Highlight)> {
    let order: Vec<Uuid> = context
        .workspaces
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| Some(*id) != context.root)
        .collect();
    let source = order.iter().position(|id| *id == dragged)?;
    // (row index, full index) of each rendered workspace row
    let rendered: Vec<(usize, usize)> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.is_workspace())
        .filter_map(|(index, row)| Some((index, order.iter().position(|id| *id == row.id)?)))
        .collect();
    let slot = rendered
        .iter()
        .filter(|(index, _)| spans.get(*index).is_some_and(|span| y > span.mid()))
        .count();
    let visible: Vec<usize> = rendered.iter().map(|(_, full)| *full).collect();
    let insert = workspace_insert_index(&visible, slot);
    let resolution = resolve_workspace(source, order.len(), DropIndex::Before(insert))?;
    let highlight = match rendered.get(slot) {
        Some((index, _)) => Highlight::Above(*index),
        None => Highlight::Below(rows.len().checked_sub(1)?),
    };
    Some((
        Proposal::Workspace {
            workspace: dragged,
            destination: resolution.destination,
        },
        highlight,
    ))
}

/// A folder drop hovering at `y`: the workspace that would receive the sessions, highlighted when its row shows.
#[must_use]
pub fn propose_directories(
    rows: &[SidebarRow],
    spans: &[RowSpan],
    y: f64,
    context: &DropContext,
) -> Option<(Proposal, Option<Highlight>)> {
    let row_workspace = row_at(spans, y)
        .and_then(|index| rows.get(index))
        .map(|row| match row.kind {
            RowKind::Workspace { .. } => row.id,
            RowKind::Session { workspace, .. } => workspace,
        });
    let mode = if context.view == DropView::Tree {
        ngterm_core::model::SidebarMode::Tree
    } else {
        ngterm_core::model::SidebarMode::Flagged
    };
    let workspace =
        sidebar_drop::resolve_directory_workspace(mode, row_workspace, context.sole_focus, context.current_workspace)?;
    // the root has no row: the top-level row the folders hover takes the highlight
    let highlight = rows
        .iter()
        .position(|row| row.is_workspace() && row.id == workspace)
        .or_else(|| {
            row_at(spans, y).filter(|index| {
                rows.get(*index)
                    .is_some_and(|row| row.kind_workspace() == Some(workspace))
            })
        })
        .map(Highlight::OnRow);
    Some((Proposal::Directories { workspace }, highlight))
}

/// The real directories among a folder drop's paths, at most the import cap: `Err` when there are more.
///
/// # Errors
///
/// More directories than [`sidebar_drop::MAXIMUM_DIRECTORY_IMPORT_COUNT`].
pub fn directories(paths: impl IntoIterator<Item = std::path::PathBuf>) -> Result<Vec<String>, ()> {
    let mut found = Vec::new();
    for path in paths {
        if !path.is_dir() {
            continue;
        }
        if found.len() == sidebar_drop::MAXIMUM_DIRECTORY_IMPORT_COUNT {
            return Err(());
        }
        found.push(path.to_string_lossy().into_owned());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::row_icon::Glyph;
    use ngterm_core::model::RowHost;

    fn workspace_row(id: Uuid) -> SidebarRow {
        SidebarRow {
            id,
            kind: RowKind::Workspace { expanded: true },
            label: String::new(),
            badge: 0,
            icon: Glyph::Workspace { focus_member: false },
            icon_visible: true,
            info: Vec::new(),
            progress: None,
            status: None,
            icon_tooltip: None,
            tint: None,
            folded_attention: Vec::new(),
            search: crate::sidebar::RowSearch::default(),
        }
    }

    fn session_row(id: Uuid, workspace: Uuid) -> SidebarRow {
        grouped_row(id, workspace, RowGroup::Plain)
    }

    fn grouped_row(id: Uuid, workspace: Uuid, group: RowGroup) -> SidebarRow {
        SidebarRow {
            id,
            kind: RowKind::Session {
                workspace,
                nested: true,
                selected: false,
                group,
            },
            label: String::new(),
            badge: 0,
            icon: Glyph::Session {
                split: None,
                flagged: false,
            },
            icon_visible: true,
            info: Vec::new(),
            progress: None,
            status: None,
            icon_tooltip: None,
            tint: None,
            folded_attention: Vec::new(),
            search: crate::sidebar::RowSearch::default(),
        }
    }

    /// Workspace one (a, b), workspace two (c), every row 20 high.
    fn tree() -> (Vec<SidebarRow>, Vec<RowSpan>, DropContext, [Uuid; 2], [Uuid; 3]) {
        let [one, two] = [Uuid::new_v4(), Uuid::new_v4()];
        let [a, b, c] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        let rows = vec![
            workspace_row(one),
            session_row(a, one),
            session_row(b, one),
            workspace_row(two),
            session_row(c, two),
        ];
        let spans = (0..rows.len())
            .map(|index| RowSpan {
                top: f64::from(u8::try_from(index).unwrap()) * 20.0,
                height: 20.0,
            })
            .collect();
        let location = |workspace, index, count| SessionLocation {
            workspace,
            index,
            count,
        };
        let context = DropContext {
            locations: HashMap::from([
                (a, location(one, 0, 2)),
                (b, location(one, 1, 2)),
                (c, location(two, 0, 1)),
            ]),
            workspaces: vec![(one, 2), (two, 1)],
            view: DropView::Tree,
            flagged_order: Vec::new(),
            flagged_tree: FlaggedTree::default(),
            moves: MoveTree {
                workspaces: vec![(one, vec![(a, None), (b, None)]), (two, vec![(c, None)])],
                ..MoveTree::default()
            },
            sole_focus: None,
            current_workspace: Some(one),
            root: None,
            root_shown: false,
        };
        (rows, spans, context, [one, two], [a, b, c])
    }

    #[test]
    fn a_session_lands_before_or_after_a_row_or_appended_to_a_workspace() {
        let (rows, spans, context, [one, two], [a, b, c]) = tree();
        // the upper half of b's row: before b, which is where a already is
        assert_eq!(propose_sessions(&rows, &spans, 42.0, &[a], &context), None);
        // the lower half of b's row: after b
        assert_eq!(
            propose_sessions(&rows, &spans, 55.0, &[a], &context),
            Some((
                Proposal::Sessions {
                    sessions: vec![a],
                    workspace: one,
                    destination: 1
                },
                Highlight::Below(2)
            ))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 65.0, &[a, b], &context),
            Some((
                Proposal::Sessions {
                    sessions: vec![a, b],
                    workspace: two,
                    destination: 1
                },
                Highlight::OnRow(3)
            ))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 85.0, &[c], &context),
            None,
            "after itself"
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 500.0, &[c], &context),
            None,
            "empty space"
        );
    }

    #[test]
    fn a_workspace_lands_by_workspace_row_midpoints() {
        let (rows, spans, context, [one, two], _) = tree();
        assert_eq!(
            propose_workspace(&rows, &spans, 5.0, two, &context),
            Some((
                Proposal::Workspace {
                    workspace: two,
                    destination: 0
                },
                Highlight::Above(0)
            ))
        );
        // over one's sessions: still after one, which is where two is
        assert_eq!(propose_workspace(&rows, &spans, 45.0, two, &context), None);
        assert_eq!(
            propose_workspace(&rows, &spans, 95.0, one, &context),
            Some((
                Proposal::Workspace {
                    workspace: one,
                    destination: 1
                },
                Highlight::Below(4)
            ))
        );
    }

    #[test]
    fn folders_land_in_the_hovered_rows_workspace_in_the_tree_only() {
        let (rows, spans, mut context, [one, two], _) = tree();
        assert_eq!(
            propose_directories(&rows, &spans, 85.0, &context),
            Some((Proposal::Directories { workspace: two }, Some(Highlight::OnRow(3))))
        );
        assert_eq!(
            propose_directories(&rows, &spans, 500.0, &context),
            Some((Proposal::Directories { workspace: one }, Some(Highlight::OnRow(0)))),
            "empty space takes the current workspace"
        );
        context.view = DropView::FlaggedTree;
        assert_eq!(propose_directories(&rows, &spans, 85.0, &context), None);
    }

    fn spans_of(count: usize) -> Vec<RowSpan> {
        (0..count)
            .map(|index| RowSpan {
                top: f64::from(u8::try_from(index).unwrap()) * 20.0,
                height: 20.0,
            })
            .collect()
    }

    fn sessions(dragged: &[Uuid]) -> DragPayload {
        DragPayload {
            workspace: false,
            ids: dragged.to_vec(),
        }
    }

    /// The flat list shows the saved order c, a, b across both workspaces of [`tree`].
    #[test]
    fn the_flagged_list_reorders_the_saved_order_and_drags_no_workspace() {
        let (_, _, mut context, [one, two], [a, b, c]) = tree();
        context.view = DropView::FlaggedList;
        context.flagged_order = vec![c, a, b];
        let rows = vec![session_row(c, two), session_row(a, one), session_row(b, one)];
        let spans = spans_of(rows.len());
        let flagged = |sessions: Vec<Uuid>, placement, anchor, highlight| {
            Some((
                Proposal::Flagged {
                    sessions,
                    placement,
                    anchor,
                },
                highlight,
            ))
        };
        // the upper half of c's row: before c
        assert_eq!(
            propose_rows(&rows, &spans, 5.0, &sessions(&[b]), &context),
            flagged(vec![b], FlaggedOrderPlacement::Before, c, Highlight::Above(0))
        );
        // the lower half of b's row: after b
        assert_eq!(
            propose_rows(&rows, &spans, 55.0, &sessions(&[a, c]), &context),
            flagged(vec![c, a], FlaggedOrderPlacement::After, b, Highlight::Below(2))
        );
        // a just below c, which is where it is
        assert_eq!(propose_rows(&rows, &spans, 15.0, &sessions(&[a]), &context), None);
        let workspace = DragPayload {
            workspace: true,
            ids: vec![one],
        };
        assert_eq!(propose_rows(&rows, &spans, 5.0, &workspace, &context), None);
    }

    /// The flagged tree of workspace one (a, the hidden unflagged h, b) and two (c).
    #[test]
    fn the_flagged_tree_moves_in_the_real_order_and_skips_moves_it_does_not_show() {
        let (_, _, mut context, [one, two], [a, b, c]) = tree();
        let h = Uuid::new_v4();
        context.view = DropView::FlaggedTree;
        let location = |workspace, index, count| SessionLocation {
            workspace,
            index,
            count,
        };
        context.locations = HashMap::from([
            (a, location(one, 0, 3)),
            (h, location(one, 1, 3)),
            (b, location(one, 2, 3)),
            (c, location(two, 0, 1)),
        ]);
        context.workspaces = vec![(one, 3), (two, 1)];
        context.flagged_tree = FlaggedTree {
            workspaces: vec![(one, vec![a, h, b]), (two, vec![c])],
            flagged: [a, b, c].into(),
        };
        let rows = vec![
            workspace_row(one),
            session_row(a, one),
            session_row(b, one),
            workspace_row(two),
            session_row(c, two),
        ];
        let spans = spans_of(rows.len());
        // a over the upper half of b: before b, past h, which shows nothing new
        assert_eq!(propose_rows(&rows, &spans, 42.0, &sessions(&[a]), &context), None);
        // b over the upper half of a: before a, h staying put
        assert_eq!(
            propose_rows(&rows, &spans, 22.0, &sessions(&[b]), &context),
            Some((
                Proposal::Sessions {
                    sessions: vec![b],
                    workspace: one,
                    destination: 0
                },
                Highlight::Above(1)
            ))
        );
        // a onto two's row: appended there
        assert_eq!(
            propose_rows(&rows, &spans, 65.0, &sessions(&[a]), &context),
            Some((
                Proposal::Sessions {
                    sessions: vec![a],
                    workspace: two,
                    destination: 1
                },
                Highlight::OnRow(3)
            ))
        );
        let workspace = DragPayload {
            workspace: true,
            ids: vec![two],
        };
        assert_eq!(propose_rows(&rows, &spans, 5.0, &workspace, &context), None);
    }

    /// Upstream's `CompanionRows` in the ordinary tree: workspace one holds parent p with companions f and s, then a;
    /// workspace two holds c. Rows: one, p, f, s, a, two, c, every row 20 high.
    fn companion_tree() -> (Vec<SidebarRow>, Vec<RowSpan>, DropContext, [Uuid; 2], [Uuid; 5]) {
        let [one, two] = [Uuid::new_v4(), Uuid::new_v4()];
        let ids = [0; 5].map(|_| Uuid::new_v4());
        let [parent, first, second, after, other] = ids;
        let rows = vec![
            workspace_row(one),
            grouped_row(parent, one, RowGroup::Parent { expanded: true }),
            grouped_row(first, one, RowGroup::Companion { nested: true }),
            grouped_row(second, one, RowGroup::Companion { nested: true }),
            session_row(after, one),
            workspace_row(two),
            session_row(other, two),
        ];
        let location = |workspace, index, count| SessionLocation {
            workspace,
            index,
            count,
        };
        let context = DropContext {
            locations: HashMap::from([
                (parent, location(one, 0, 4)),
                (first, location(one, 1, 4)),
                (second, location(one, 2, 4)),
                (after, location(one, 3, 4)),
                (other, location(two, 0, 1)),
            ]),
            workspaces: vec![(one, 4), (two, 1)],
            view: DropView::Tree,
            moves: MoveTree {
                workspaces: vec![
                    (
                        one,
                        vec![
                            (parent, None),
                            (first, Some(parent)),
                            (second, Some(parent)),
                            (after, None),
                        ],
                    ),
                    (two, vec![(other, None)]),
                ],
                ..MoveTree::default()
            },
            ..DropContext::default()
        };
        (rows, spans_of(7), context, [one, two], ids)
    }

    /// The proposal of a session move to `destination` of `workspace`, drawn as `highlight`.
    fn moved(sessions: &[Uuid], workspace: Uuid, destination: usize, highlight: Highlight) -> (Proposal, Highlight) {
        (
            Proposal::Sessions {
                sessions: sessions.to_vec(),
                workspace,
                destination,
            },
            highlight,
        )
    }

    /// Upstream's `testASiblingDroppedOnItsSiblingRowReordersTheGroup`, and the gap among siblings.
    #[test]
    fn a_companion_reorders_among_its_siblings_only() {
        let (rows, spans, context, [one, _], [_, f, s, ..]) = companion_tree();
        // f on the lower half of s: after s
        assert_eq!(
            propose_sessions(&rows, &spans, 75.0, &[f], &context),
            Some(moved(&[f], one, 2, Highlight::Below(3)))
        );
        // s on the upper half of f: the gap before f, among its siblings
        assert_eq!(
            propose_sessions(&rows, &spans, 42.0, &[s], &context),
            Some(moved(&[s], one, 1, Highlight::Above(2)))
        );
        // s on the lower half of the parent: the first slot of the group
        assert_eq!(
            propose_sessions(&rows, &spans, 35.0, &[s], &context),
            Some(moved(&[s], one, 1, Highlight::Below(1)))
        );
    }

    fn promoted(
        sessions: &[Uuid],
        workspace: Uuid,
        slot: Option<usize>,
        highlight: Highlight,
    ) -> (Proposal, Highlight) {
        (
            Proposal::Promote {
                sessions: sessions.to_vec(),
                workspace,
                slot,
            },
            highlight,
        )
    }

    /// Upstream's `resolveCompanionPromotion`: a companion leaves its group as a top-level session on a workspace row
    /// (appended) or in the gap before a top-level row (before it); several companions do together, in order.
    #[test]
    fn a_companion_dropped_on_a_workspace_row_or_before_a_top_level_row_becomes_top_level() {
        let (rows, spans, context, [one, two], [_, f, s, a, _]) = companion_tree();
        assert_eq!(
            propose_sessions(&rows, &spans, 5.0, &[f], &context),
            Some(promoted(&[f], one, None, Highlight::OnRow(0)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 105.0, &[f], &context),
            Some(promoted(&[f], two, None, Highlight::OnRow(5)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 22.0, &[f], &context),
            Some(promoted(&[f], one, Some(0), Highlight::Above(1)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 82.0, &[f], &context),
            Some(promoted(&[f], one, Some(1), Highlight::Above(4)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 125.0, &[f], &context),
            Some(promoted(&[f], two, Some(0), Highlight::Above(6)))
        );
        for (y, workspace, slot, highlight) in [
            (5.0, one, None, Highlight::OnRow(0)),
            (82.0, one, Some(1), Highlight::Above(4)),
            (105.0, two, None, Highlight::OnRow(5)),
        ] {
            assert_eq!(
                propose_sessions(&rows, &spans, y, &[f, s], &context),
                Some(promoted(&[f, s], workspace, slot, highlight)),
                "at {y}"
            );
        }
        assert!(
            !matches!(
                propose_sessions(&rows, &spans, 105.0, &[f, a], &context),
                Some((Proposal::Promote { .. }, _))
            ),
            "a selection with a top-level session promotes nothing"
        );
    }

    /// Upstream's `isRootGap` in `resolveCompanionPromotion`: with the root shown (a, its companion c, then b) above
    /// workspace one, the top quarter of one's row appends the companion to the root, the rest to one.
    #[test]
    fn a_companion_dropped_in_the_root_gap_becomes_a_top_level_session_of_the_root() {
        let [root, one] = [Uuid::new_v4(), Uuid::new_v4()];
        let [a, c, b, x] = [0; 4].map(|_| Uuid::new_v4());
        let rows = vec![
            grouped_row(a, root, RowGroup::Parent { expanded: true }),
            grouped_row(c, root, RowGroup::Companion { nested: true }),
            session_row(b, root),
            workspace_row(one),
            session_row(x, one),
        ];
        let location = |workspace, index, count| SessionLocation {
            workspace,
            index,
            count,
        };
        let context = DropContext {
            locations: HashMap::from([
                (a, location(root, 0, 3)),
                (c, location(root, 1, 3)),
                (b, location(root, 2, 3)),
                (x, location(one, 0, 1)),
            ]),
            workspaces: vec![(root, 3), (one, 1)],
            view: DropView::Tree,
            moves: MoveTree {
                workspaces: vec![(root, vec![(a, None), (c, Some(a)), (b, None)]), (one, vec![(x, None)])],
                ..MoveTree::default()
            },
            root: Some(root),
            root_shown: true,
            ..DropContext::default()
        };
        let spans = spans_of(rows.len());
        assert_eq!(
            propose_sessions(&rows, &spans, 62.0, &[c], &context),
            Some(promoted(&[c], root, Some(2), Highlight::Above(3)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 70.0, &[c], &context),
            Some(promoted(&[c], one, None, Highlight::OnRow(3)))
        );
    }

    /// Upstream's `isTopLevelNestDrop`: a top-level session on the middle third of another top-level row becomes its
    /// first companion, with its own companions; the outer thirds stay the gaps around the row.
    #[test]
    fn a_top_level_session_dropped_on_the_middle_of_another_top_level_row_nests() {
        let (rows, spans, context, [one, _], [p, _, _, a, c]) = companion_tree();
        assert_eq!(
            propose_sessions(&rows, &spans, 90.0, &[c], &context),
            Some(nested(&[c], a, Highlight::OnRow(4)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 30.0, &[a], &context),
            Some(nested(&[a], p, Highlight::OnRow(1)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 90.0, &[p], &context),
            Some(nested(&[p], a, Highlight::OnRow(4)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 95.0, &[c], &context),
            Some(moved(&[c], one, 4, Highlight::Below(4))),
            "the lower third"
        );
        assert!(
            !matches!(
                propose_sessions(&rows, &spans, 50.0, &[c], &context),
                Some((Proposal::Nest { .. }, _))
            ),
            "a companion row takes no nest"
        );
    }

    /// Upstream's `testSessionsDragNestAndUnnestInBatchesAndAMixedSelectionIsRefused`, its drops on a row.
    #[test]
    fn several_sessions_or_several_companions_nest_together_and_a_mixed_selection_is_refused() {
        let (rows, spans, context, [one, _], [parent, f, s, a, c]) = companion_tree();
        assert_eq!(
            propose_sessions(&rows, &spans, 30.0, &[a, c], &context),
            Some(nested(&[a, c], parent, Highlight::OnRow(1)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 95.0, &[f, s], &context),
            Some(nested(&[f, s], a, Highlight::OnRow(4)))
        );
        for (dragged, y, why) in [
            (vec![parent, f], 90.0, "a parent with its own companion"),
            (vec![s, c], 90.0, "a companion with another top-level session"),
            (vec![a, c], 90.0, "the row under the pointer itself"),
            (vec![f, s], 35.0, "the first companions of that parent already"),
            (vec![s, c], 95.0, "the same mix below a top-level row"),
            (vec![s, c], 35.0, "the same mix below the companion's own parent"),
            (vec![s, c], 55.0, "the same mix below a sibling"),
            (vec![f, a], 75.0, "a mix below the last companion of the group"),
        ] {
            assert_eq!(propose_sessions(&rows, &spans, y, &dragged, &context), None, "{why}");
        }
        assert_eq!(
            propose_sessions(&rows, &spans, 95.0, &[parent, c], &context),
            Some(moved(&[parent, c], one, 3, Highlight::Below(4))),
            "the lower third still reorders"
        );
    }

    /// A nest the store refuses refuses the drop, rather than read as a reorder.
    #[test]
    fn a_refused_nest_proposes_nothing() {
        let (rows, spans, mut context, _, [_, _, _, a, c]) = companion_tree();
        context.moves.hosts.insert(a, RowHost::Unreachable);
        assert_eq!(propose_sessions(&rows, &spans, 90.0, &[c], &context), None);
    }

    fn nested(sessions: &[Uuid], parent: Uuid, highlight: Highlight) -> (Proposal, Highlight) {
        let sessions = sessions.to_vec();
        (Proposal::Nest { sessions, parent }, highlight)
    }

    fn reparented(session: Uuid, parent: Uuid, slot: usize, highlight: Highlight) -> (Proposal, Highlight) {
        (Proposal::Reparent { session, parent, slot }, highlight)
    }

    /// Upstream's `testACompanionDroppedOnAnotherTopLevelRowBecomesItsFirstCompanion`, in another workspace too.
    #[test]
    fn a_companion_dropped_on_another_top_level_row_becomes_its_first_companion() {
        let (rows, spans, context, _, [_, f, _, a, c]) = companion_tree();
        assert_eq!(
            propose_sessions(&rows, &spans, 95.0, &[f], &context),
            Some(reparented(f, a, 0, Highlight::OnRow(4)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 135.0, &[f], &context),
            Some(reparented(f, c, 0, Highlight::OnRow(6)))
        );
    }

    /// Upstream's `testACompanionDroppedInAGapOrOnARowOfAnotherGroupLandsWhereTheIndicatorShows`: a has the
    /// companions resident and last; f lands in the gap before last, or after the row it is dropped on.
    #[test]
    fn a_companion_dropped_in_a_gap_or_on_a_row_of_another_group_lands_where_the_indicator_shows() {
        let (mut rows, _, mut context, [one, _], [p, f, s, a, _]) = companion_tree();
        let (resident, last) = (Uuid::new_v4(), Uuid::new_v4());
        rows.truncate(4);
        rows.extend([
            grouped_row(a, one, RowGroup::Parent { expanded: true }),
            grouped_row(resident, one, RowGroup::Companion { nested: true }),
            grouped_row(last, one, RowGroup::Companion { nested: true }),
        ]);
        context.moves.workspaces = vec![(
            one,
            vec![
                (p, None),
                (f, Some(p)),
                (s, Some(p)),
                (a, None),
                (resident, Some(a)),
                (last, Some(a)),
            ],
        )];
        let spans = spans_of(rows.len());
        assert_eq!(
            propose_sessions(&rows, &spans, 122.0, &[f], &context),
            Some(reparented(f, a, 1, Highlight::Above(6)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 115.0, &[f], &context),
            Some(reparented(f, a, 1, Highlight::Below(5)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 135.0, &[f], &context),
            Some(reparented(f, a, 2, Highlight::Below(6)))
        );
        // the gap before a's first companion takes slot 0; a gap of its own group stays a sibling move
        assert_eq!(
            propose_sessions(&rows, &spans, 102.0, &[f], &context),
            Some(reparented(f, a, 0, Highlight::Above(5)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 75.0, &[f], &context),
            Some(moved(&[f], one, 2, Highlight::Below(3)))
        );
    }

    /// Several companions in a gap or on a row of another group keep the sibling-only rule, and a parent on another host
    /// takes neither one companion nor several.
    #[test]
    fn several_companions_in_another_group_or_a_parent_on_another_host_take_no_reparent() {
        let (rows, spans, mut context, _, [p, f, s, a, _]) = companion_tree();
        context.moves.workspaces[0].1 = vec![(p, None), (f, Some(p)), (a, None), (s, Some(a))];
        for y in [42.0, 55.0] {
            assert_eq!(propose_sessions(&rows, &spans, y, &[f, s], &context), None, "at {y}");
        }
        let (rows, spans, mut context, _, [_, f, s, a, _]) = companion_tree();
        context.moves.hosts.insert(a, RowHost::Unreachable);
        for dragged in [vec![f], vec![f, s]] {
            assert_eq!(propose_sessions(&rows, &spans, 95.0, &dragged, &context), None);
        }
    }

    /// Upstream's `testATopLevelSessionDroppedOnARowBelowAGroupLandsRightAfterThatRow`, and a top-level session
    /// kept out of a group: the gap before a companion takes none, a drop on the group lands after it.
    #[test]
    fn a_top_level_session_lands_outside_any_group() {
        let (rows, spans, context, [one, two], [p, _, _, _, c]) = companion_tree();
        assert_eq!(
            propose_sessions(&rows, &spans, 42.0, &[c], &context),
            None,
            "the gap before f"
        );
        // on the lower half of the parent or a companion: after the group, which the store keeps whole
        assert_eq!(
            propose_sessions(&rows, &spans, 35.0, &[c], &context),
            Some(moved(&[c], one, 1, Highlight::Below(3)))
        );
        assert_eq!(
            propose_sessions(&rows, &spans, 55.0, &[c], &context),
            Some(moved(&[c], one, 2, Highlight::Below(3)))
        );
        // on the lower half of a, below the group: right after a
        assert_eq!(
            propose_sessions(&rows, &spans, 95.0, &[c], &context),
            Some(moved(&[c], one, 4, Highlight::Below(4)))
        );
        // the parent carries its group, here onto two's row
        assert_eq!(
            propose_sessions(&rows, &spans, 105.0, &[p], &context),
            Some(moved(&[p], two, 1, Highlight::OnRow(5)))
        );
    }

    /// Upstream's `testAParentDraggedWithItsCompanionMovesTheGroupToAnotherWorkspace`.
    #[test]
    fn a_parent_dragged_with_its_companion_moves_the_group() {
        let (rows, spans, context, [_, two], [p, f, ..]) = companion_tree();
        assert_eq!(
            propose_sessions(&rows, &spans, 105.0, &[p, f], &context),
            Some(moved(&[p, f], two, 1, Highlight::OnRow(5)))
        );
    }

    /// The flagged tree lists companions unindented: no nesting rule, but the store's still holds (upstream's
    /// `aFlaggedCompanionOfAnUnflaggedParentCannotLeaveItsGroupInTheFlaggedTree`).
    #[test]
    fn a_flagged_companion_cannot_leave_its_group_in_the_flagged_tree() {
        let (_, _, mut context, [one, _], [p, f, s, a, _]) = companion_tree();
        context.view = DropView::FlaggedTree;
        context.flagged_tree = FlaggedTree {
            workspaces: vec![(one, vec![p, f, s, a])],
            flagged: [f, a].into(),
        };
        let rows = vec![workspace_row(one), session_row(f, one), session_row(a, one)];
        let spans = spans_of(rows.len());
        // f below a: out of its group
        assert_eq!(propose_sessions(&rows, &spans, 55.0, &[f], &context), None);
    }

    #[test]
    fn only_directories_are_imported_up_to_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            directories([dir.path().to_path_buf(), file]),
            Ok(vec![dir.path().to_string_lossy().into_owned()])
        );
        let many = (0..=sidebar_drop::MAXIMUM_DIRECTORY_IMPORT_COUNT).map(|_| dir.path().to_path_buf());
        assert_eq!(directories(many), Err(()));
    }
}
