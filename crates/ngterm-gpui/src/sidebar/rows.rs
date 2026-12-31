//! The sidebar's rows as a pure function of the model (upstream's coordinator `workspaceProjection`,
//! `rebuildAndReload`, the cell builder in `WorkspaceSidebar+RowRendering.swift` and `WorkspaceSidebar+FlaggedLayout.swift`),
//! and the set of workspace rows the outline shows open ([`Expansion`]). Testable without a display. Ported unchanged
//! from the GTK build's `sidebar/rows.rs`.
//!
//! Three shapes: the ordinary tree (the workspaces the focus filter shows, each with its sessions while open), the
//! flagged tree (every workspace holding a flagged session, with only those sessions), and the flat flagged list
//! (the flagged sessions alone, labelled `session : workspace` under the `flat` layout, by name under `plain`).
//!
//! Companions (upstream's `WorkspaceSidebar+Companions.swift`) nest one level under their parent row in the ordinary
//! tree only, the parent row folding them away with its own disclosure; a folded parent names the companions that need
//! attention for its marker. The flagged layouts list a companion unindented, labelled `parent › child`
//! (`AppStore::list_label`), and the tree keeps the bare name.
//!
//! The session search (`AppStore::sidebar_search_hits`, this build's own) keeps only the rows it names, in each shape:
//! a workspace with none goes, every kept workspace and parent shows open with no disclosure, a parent kept only as
//! its companion's context is marked so, and each match carries the part of its label the query matched.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ngterm_core::model::progress::ShownProgress;
use ngterm_core::model::{AppStore, SearchHit, Session, SidebarMode, SidebarTint, Workspace};
use ngterm_core::persist::AppSettings;
use ngterm_core::persist::settings::{FlaggedViewLayout, InterfaceElement, SessionInfoDisplay};
use ngterm_core::session_info::SessionInfoSpan;
use uuid::Uuid;

use crate::row_icon::Glyph;
use crate::status_glyph::{self, GlyphLook};

/// One sidebar row.
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarRow {
    pub id: Uuid,
    pub kind: RowKind,
    /// A workspace's name; a session's display name, with ` : workspace` under the flat flagged layout.
    pub label: String,
    /// The unseen-notification count the trailing badge shows; 0 hides it.
    pub badge: usize,
    /// The leading glyph.
    pub icon: Glyph,
    /// Whether the leading icon occupies space.
    pub icon_visible: bool,
    /// Visible runtime info, gated by the display setting and sidebar view.
    pub info: Vec<SessionInfoSpan>,
    /// The progress bar under the name; `None` while the terminal on top reports nothing or the setting hides it.
    pub progress: Option<ShownProgress>,
    /// The agent-status glyph; `None` hides it (idle, and every workspace row).
    pub status: Option<GlyphLook>,
    /// The leading glyph's tooltip: what a remote row's presentation stream is missing, `None` otherwise.
    pub icon_tooltip: Option<String>,
    /// The row's own tint, coloring its icon and/or name.
    pub tint: Option<SidebarTint>,
    /// A folded parent's companions that show an agent status, most urgent first: its companion marker shows while
    /// any does, in the first one's status color. Empty for every other row.
    pub folded_attention: Vec<CompanionStatus>,
    /// What the session search made of the row; the default while no search narrows the sidebar.
    pub search: RowSearch,
}

/// A folded parent's hidden companion in its marker (upstream's `CompanionStatus`): its name and how its status glyph
/// looks, the per-session color included.
#[derive(Debug, Clone, PartialEq)]
pub struct CompanionStatus {
    pub name: String,
    pub look: GlyphLook,
}

/// A session row under an active search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowSearch {
    /// Kept only as the context of a matching companion: drawn dimmed.
    pub context: bool,
    /// The bytes of the label the query matched.
    pub matched: Option<Range<usize>>,
    /// The match the search field's Return opens.
    pub cursor: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// A workspace row, rendered open or folded.
    Workspace { expanded: bool },
    /// A session row in `workspace`, `nested` under its workspace row (the trees) or not (a top-level session, and the
    /// flat flagged list),
    /// `selected` while it is in the sidebar selection, with its place in a companion group.
    Session {
        workspace: Uuid,
        nested: bool,
        selected: bool,
        group: RowGroup,
    },
}

/// A session row's place in a companion group, as the sidebar shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowGroup {
    /// A session with no companions, or a parent where companions do not nest (the flagged layouts).
    #[default]
    Plain,
    /// A parent with companions in the ordinary tree: its disclosure shows them (`expanded`) or folds them away.
    Parent { expanded: bool },
    /// A companion, `nested` one level under its parent row (the ordinary tree) or not (the flagged layouts).
    Companion { nested: bool },
}

impl SidebarRow {
    #[must_use]
    pub fn is_workspace(&self) -> bool {
        matches!(self.kind, RowKind::Workspace { .. })
    }

    /// How many levels the row is indented: a workspace row, a top-level session and a flat-list row none, a session
    /// under its workspace and a companion under a top-level parent one, a companion under a workspace's parent two.
    #[must_use]
    pub fn depth(&self) -> usize {
        let companion = self.group() == (RowGroup::Companion { nested: true });
        match self.kind {
            RowKind::Workspace { .. } => 0,
            RowKind::Session { nested, .. } => usize::from(nested) + usize::from(companion),
        }
    }

    /// The workspace a session row sits in; `None` for a workspace row.
    #[must_use]
    pub fn kind_workspace(&self) -> Option<Uuid> {
        match self.kind {
            RowKind::Session { workspace, .. } => Some(workspace),
            RowKind::Workspace { .. } => None,
        }
    }

    /// Whether a session row is selected; `None` for a workspace row, which never is.
    #[must_use]
    pub fn selected(&self) -> Option<bool> {
        match self.kind {
            RowKind::Session { selected, .. } => Some(selected),
            RowKind::Workspace { .. } => None,
        }
    }

    /// Whether the row shows its children, `None` for a row with nothing to fold.
    #[must_use]
    pub fn expanded(&self) -> Option<bool> {
        match self.kind {
            RowKind::Workspace { expanded }
            | RowKind::Session {
                group: RowGroup::Parent { expanded },
                ..
            } => Some(expanded),
            RowKind::Session { .. } => None,
        }
    }

    /// The row's companion group, `Plain` for a workspace row.
    #[must_use]
    pub fn group(&self) -> RowGroup {
        match self.kind {
            RowKind::Session { group, .. } => group,
            RowKind::Workspace { .. } => RowGroup::Plain,
        }
    }
}

/// What the outline shows open (upstream's coordinator `expandedWorkspaceIDs` and `expandedParentIDs`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Open {
    /// The workspace rows shown open.
    pub workspaces: HashSet<Uuid>,
    /// The parent rows whose companions show.
    pub parents: HashSet<Uuid>,
}

/// What the rows read beyond the store: the app-wide settings.
#[derive(Debug, Clone, Copy)]
pub struct RowSettings<'a> {
    pub settings: &'a AppSettings,
}

impl RowSettings<'_> {
    fn badges(self) -> bool {
        self.settings.notification_badge_enabled.unwrap_or(true)
    }

    fn layout(self) -> FlaggedViewLayout {
        self.settings.effective_flagged_view_layout()
    }
}

/// The flagged view's layout while the sidebar shows it, `None` in the ordinary tree: a change to this value, not to
/// the setting, reshapes the outline (upstream's coordinator `flaggedLayout`).
#[must_use]
pub fn shown_flagged_layout(store: &AppStore, settings: &AppSettings) -> Option<FlaggedViewLayout> {
    (store.sidebar().mode == SidebarMode::Flagged).then(|| settings.effective_flagged_view_layout())
}

/// Whether companions nest under a top-level session of the ordinary tree. A search, which hides the parent's triangle,
/// does not change the answer, so the top-level column stays in place while the user types.
#[must_use]
pub fn nests_under_top_level(store: &AppStore) -> bool {
    store.sidebar().mode == SidebarMode::Tree
        && store
            .root_workspace()
            .is_some_and(|root| root.sessions.iter().any(|session| store.has_companions(session.id())))
}

/// The workspace rows and their session rows, in display order (the root first): the focus filter's workspaces with all their sessions
/// in the ordinary tree, every workspace holding a flagged session with only those in the flagged tree; under a search
/// only the sessions it keeps, and only the workspaces holding one.
fn workspace_projection<'a>(
    store: &'a AppStore,
    hits: Option<&HashMap<Uuid, SearchHit>>,
) -> Vec<(&'a Workspace, Vec<&'a Session>)> {
    let kept = |session: &&Session| hits.is_none_or(|hits| hits.contains_key(&session.id()));
    let tree = store.sidebar().mode == SidebarMode::Tree;
    let workspaces = if tree {
        store.visible_workspaces()
    } else {
        store.display_workspaces().collect()
    };
    workspaces
        .into_iter()
        .filter(|workspace| !(workspace.is_root() && workspace.sessions.is_empty()))
        .filter_map(|workspace| {
            let sessions: Vec<&Session> = workspace
                .sessions
                .iter()
                .filter(|session| tree || session.flagged)
                .filter(kept)
                .collect();
            (!sessions.is_empty() || (tree && hits.is_none())).then_some((workspace, sessions))
        })
        .collect()
}

/// The rows of `store`'s sidebar, workspace rows open where `open` says (or forced open as the ordinary tree's sole
/// focused workspace), and a parent's companions shown where it says.
#[must_use]
pub fn rows(store: &AppStore, open: &Open, settings: RowSettings<'_>) -> Vec<SidebarRow> {
    let selection = selection_ids(store);
    let hits = store.sidebar_search_hits();
    let builder = RowBuilder {
        store,
        settings,
        selection: &selection,
        open_parents: &open.parents,
        hits: hits.as_ref(),
        cursor: hits.as_ref().and_then(|_| store.sidebar_search_target()),
    };
    if !store.renders_workspace_rows(settings.layout()) {
        // the flat and plain lists show the saved flagged order
        return store
            .ordered_flagged_sessions()
            .into_iter()
            .filter(|session| builder.kept(session))
            .map(|session| builder.session_row(session, false, RowGroup::of_flagged(session)))
            .collect();
    }
    let forced = (store.sidebar().mode == SidebarMode::Tree)
        .then(|| store.sole_focused_workspace_id())
        .flatten();
    let mut rows = Vec::new();
    for (workspace, sessions) in workspace_projection(store, hits.as_ref()) {
        // the root has no row of its own: its sessions are top-level rows above the workspace rows
        if workspace.is_root() {
            builder.session_rows(&sessions, false, &mut rows);
            continue;
        }
        let shown = open.workspaces.contains(&workspace.id()) || forced == Some(workspace.id()) || hits.is_some();
        rows.push(builder.workspace_row(workspace, &sessions, shown));
        if shown {
            builder.session_rows(&sessions, true, &mut rows);
        }
    }
    rows
}

impl RowGroup {
    /// A row's group in a flagged layout, where companions never nest.
    fn of_flagged(session: &Session) -> Self {
        if session.parent_id().is_some() {
            Self::Companion { nested: false }
        } else {
            Self::Plain
        }
    }
}

/// The session rows the sidebar shows selected: the multi-selection, else the selected session alone.
fn selection_ids(store: &AppStore) -> Vec<Uuid> {
    let selection = store.sidebar_selection_ids();
    if selection.is_empty() {
        store.selected_session_id().into_iter().collect()
    } else {
        selection
    }
}

struct RowBuilder<'a> {
    store: &'a AppStore,
    settings: RowSettings<'a>,
    selection: &'a [Uuid],
    open_parents: &'a HashSet<Uuid>,
    /// The rows an active search keeps.
    hits: Option<&'a HashMap<Uuid, SearchHit>>,
    /// The match the search field's Return opens.
    cursor: Option<Uuid>,
}

impl RowBuilder<'_> {
    /// Whether the search, if any, keeps `session`.
    fn kept(&self, session: &Session) -> bool {
        self.hits.is_none_or(|hits| hits.contains_key(&session.id()))
    }

    /// What the search made of `session`'s row, whose label holds the session's name at byte `name_at`: the search
    /// matches the name, not the parent or workspace a list label adds.
    fn search(&self, session: &Session, name_at: usize) -> RowSearch {
        let Some(hits) = self.hits else {
            return RowSearch::default();
        };
        let needle = self.store.sidebar_search().needle().unwrap_or_default();
        let context = hits.get(&session.id()) == Some(&SearchHit::Context);
        RowSearch {
            context,
            matched: (!context)
                .then(|| ngterm_core::model::match_range(&session.display_name(), needle))
                .flatten()
                .map(|range| range.start + name_at..range.end + name_at),
            cursor: self.cursor == Some(session.id()),
        }
    }

    fn shows_info(&self) -> bool {
        match self.settings.settings.effective_session_info_display() {
            SessionInfoDisplay::Always => true,
            SessionInfoDisplay::Flagged => self.store.sidebar().mode == SidebarMode::Flagged,
            SessionInfoDisplay::Off => false,
        }
    }

    fn badge(&self, count: usize) -> usize {
        if self.settings.badges() { count } else { 0 }
    }

    fn workspace_row(&self, workspace: &Workspace, shown: &[&Session], expanded: bool) -> SidebarRow {
        // a flagged-tree header sums only the sessions it holds (upstream's `displayedUnseen(for:)`)
        let unseen = if self.store.sidebar().mode == SidebarMode::Flagged {
            shown.iter().map(|session| session.unseen_count).sum()
        } else {
            workspace.unseen_count()
        };
        SidebarRow {
            id: workspace.id(),
            kind: RowKind::Workspace { expanded },
            label: workspace.label().to_owned(),
            badge: self.badge(unseen),
            icon: Glyph::Workspace {
                focus_member: self.store.focus().ids().contains(&workspace.id()),
            },
            icon_visible: !self
                .settings
                .settings
                .is_interface_element_hidden(InterfaceElement::WorkspaceIcons),
            info: Vec::new(),
            progress: None,
            status: None,
            icon_tooltip: None,
            tint: workspace.tint,
            folded_attention: Vec::new(),
            search: RowSearch::default(),
        }
    }

    /// A workspace's session rows under its open workspace row: in the ordinary tree each companion nests under the
    /// parent row it follows (upstream's `sessionNodes`), hidden while that parent is folded; the flagged tree lists
    /// them unindented.
    fn session_rows(&self, sessions: &[&Session], nested: bool, rows: &mut Vec<SidebarRow>) {
        if self.store.sidebar().mode != SidebarMode::Tree {
            rows.extend(
                sessions
                    .iter()
                    .map(|session| self.session_row(session, nested, RowGroup::of_flagged(session))),
            );
            return;
        }
        // under a search a parent shows open with no disclosure, and only for the companions the search keeps
        let searching = self.hits.is_some();
        let parents: HashMap<Uuid, bool> = sessions
            .iter()
            .filter(|session| session.parent_id().is_none() && self.store.has_companions(session.id()))
            .filter(|parent| !searching || sessions.iter().any(|kept| kept.parent_id() == Some(parent.id())))
            .map(|session| (session.id(), searching || self.open_parents.contains(&session.id())))
            .collect();
        // the top-level row a companion nests under: the last one listed
        let mut last_top: Option<Uuid> = None;
        for session in sessions {
            let group = match session.parent_id() {
                Some(parent) if last_top == Some(parent) => {
                    if parents.get(&parent) == Some(&false) {
                        continue;
                    }
                    RowGroup::Companion { nested: true }
                }
                _ => {
                    last_top = Some(session.id());
                    parents
                        .get(&session.id())
                        .filter(|_| !searching)
                        .map_or(RowGroup::Plain, |expanded| RowGroup::Parent { expanded: *expanded })
                }
            };
            rows.push(self.session_row(session, nested, group));
        }
    }

    fn session_row(&self, session: &Session, nested: bool, group: RowGroup) -> SidebarRow {
        let workspace = self.store.workspace_for_session(session.id());
        // the tree names a row bare; a flagged layout, which drops the tree, names a companion after its parent
        let name = session.display_name();
        let (label, name_at) = match shown_flagged_layout(self.store, self.settings.settings) {
            None => (name, 0),
            Some(layout) => {
                // a list label ends its `parent › child` part with the session's own name
                let list = self.store.list_label(session);
                let name_at = list.len() - name.len();
                let workspace_name = workspace.map_or("", |workspace| workspace.name.as_str());
                let label = if layout == FlaggedViewLayout::Flat && !workspace_name.is_empty() {
                    format!("{list} : {workspace_name}")
                } else {
                    list
                };
                (label, name_at)
            }
        };
        let folded_attention = if group == (RowGroup::Parent { expanded: false }) {
            self.store
                .companions_by_status(session.id())
                .into_iter()
                .filter_map(|companion| {
                    status_glyph::resolve(&companion.agent_indicator, self.settings.settings).map(|look| {
                        CompanionStatus {
                            name: companion.display_name(),
                            look,
                        }
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        let search = self.search(session, name_at);
        SidebarRow {
            id: session.id(),
            kind: RowKind::Session {
                workspace: workspace.map_or_else(Uuid::nil, Workspace::id),
                nested,
                selected: self.selection.contains(&session.id()),
                group,
            },
            label,
            badge: self.badge(session.unseen_count),
            icon: session_icon(session, self.store.sidebar().mode == SidebarMode::Tree),
            icon_visible: !self
                .settings
                .settings
                .is_interface_element_hidden(InterfaceElement::SessionIcons),
            info: if self.shows_info() {
                session
                    .effective_info()
                    .map_or_else(Vec::new, |info| info.spans.clone())
            } else {
                Vec::new()
            },
            progress: session.shown_progress().filter(|_| {
                !self
                    .settings
                    .settings
                    .is_interface_element_hidden(InterfaceElement::SessionProgress)
            }),
            status: status_glyph::resolve(&session.agent_indicator, self.settings.settings),
            icon_tooltip: session.presentation_notice(),
            tint: session.tint,
            folded_attention,
            search,
        }
    }
}

/// A session row's glyph: the split arrangement while the session has a split (shown or hidden), filled while
/// flagged in the tree (every flagged-view row is flagged, so the fill would be noise there); a remote session's
/// cloud marks a split by weight instead, slashed while its presentation stream is not up; a page companion's page
/// glyph has no split to mark.
fn session_icon(session: &Session, tree: bool) -> Glyph {
    if session.content() == ngterm_core::model::SessionContent::Page {
        return Glyph::Page {
            flagged: tree && session.flagged,
        };
    }
    let split = session.split.exists.then_some(session.split.axis);
    if session.remote_host().is_some() {
        return Glyph::Remote {
            split: split.is_some(),
            disconnected: session.presentation_notice().is_some(),
        };
    }
    Glyph::Session {
        split,
        flagged: tree && session.flagged,
    }
}

/// The workspace rows the outline renders open (upstream's coordinator `expandedWorkspaceIDs`): seeded from the
/// persisted `Workspace::is_expanded`, kept in step with the model on every refresh (gone workspaces drop out, any
/// the model marks open join, a user fold stays folded, a per-row request opens or folds its row), and opened for
/// view only when the selection moves into a folded workspace (`syncSelection`'s reveal, which never persists).
///
/// The parent rows showing their companions follow the same rules (upstream's `expandedParentIDs`): seeded from the
/// persisted fold, a change of it in the model followed (a user toggle), a per-row request (`session.collapse`/
/// `expand`) applied, and opened for view only when the selection moves onto a companion of a folded parent.
#[derive(Debug, Default)]
pub struct Expansion {
    open: Open,
    /// Each session's persisted fold as of the last refresh: a parent row follows only a change of it, so a reveal
    /// holds until the model moves.
    folds: HashMap<Uuid, bool>,
    /// The selection and its parent the last reveal ran for: only a change of either, or a switch of the view, reveals.
    revealed: Option<(Uuid, Option<Uuid>)>,
    /// The view the rows were last built for (mode and flagged layout).
    view: Option<(SidebarMode, Option<FlaggedViewLayout>)>,
    /// The workspace rows the user opened or folded whose posted write has not run yet: a refresh in between keeps
    /// them, so a second click toggles what the row shows.
    unwritten: HashMap<Uuid, (bool, UserToggle)>,
}

/// A user toggle of a workspace row posted to the app: once it ran, taken or refused, the row follows the store again.
#[derive(Debug, Clone, Default)]
pub struct UserToggle(Arc<AtomicBool>);

impl UserToggle {
    /// The posted write ran.
    pub fn ran(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn has_run(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl Expansion {
    /// Takes `store`'s pending per-row open and fold requests (upstream's `setWorkspaceExpandedNotified` and
    /// `setSessionExpandedNotified`): a workspace or parent row follows even where the persisted flag did not change,
    /// as after a reveal.
    pub fn apply_requests(&mut self, store: &mut AppStore) {
        for (id, expanded) in store.take_sidebar_expansion_requests() {
            if store.session(id).is_some() {
                self.set_parent(id, expanded);
            } else {
                self.set(id, expanded);
            }
        }
    }

    /// Brings the open sets in line with `store` shown under `layout` (see the type docs) and returns them.
    pub fn sync(&mut self, store: &AppStore, layout: Option<FlaggedViewLayout>) -> &Open {
        let existing: HashSet<Uuid> = store.workspaces().iter().map(Workspace::id).collect();
        let workspaces = &mut self.open.workspaces;
        workspaces.retain(|id| existing.contains(id));
        workspaces.extend(
            store
                .workspaces()
                .iter()
                .filter(|workspace| workspace.is_expanded)
                .map(Workspace::id),
        );
        self.unwritten.retain(|id, (want, toggle)| {
            !toggle.has_run()
                && store
                    .workspace(*id)
                    .is_some_and(|workspace| workspace.is_expanded != *want)
        });
        let wanted: Vec<(Uuid, bool)> = self.unwritten.iter().map(|(id, (want, _))| (*id, *want)).collect();
        for (id, want) in wanted {
            self.set(id, want);
        }
        self.sync_parents(store);
        // a switch of the view moves the selected row, maybe under a folded workspace: reveal it again
        let view = Some((store.sidebar().mode, layout));
        if self.view != view {
            self.view = view;
            self.revealed = None;
        }
        // a moved companion keeps its id, so its parent says it now sits under another row
        let selected = store
            .selected_session_id()
            .map(|id| (id, store.session(id).and_then(Session::parent_id)));
        if selected != self.revealed {
            if let Some(owner) = selected.and_then(|(id, _)| store.workspace_for_session(id)) {
                self.open.workspaces.insert(owner.id());
            }
            if let Some((_, Some(parent))) = selected {
                self.open.parents.insert(parent);
            }
            self.revealed = selected;
        }
        &self.open
    }

    /// The parent rows: gone sessions drop out, and a session whose persisted fold changed (or is new) follows it.
    fn sync_parents(&mut self, store: &AppStore) {
        let folds: HashMap<Uuid, bool> = store
            .sessions()
            .map(|session| (session.id(), session.companion.expanded))
            .collect();
        self.open.parents.retain(|id| folds.contains_key(id));
        for (id, expanded) in &folds {
            if self.folds.get(id) != Some(expanded) {
                self.set_parent(*id, *expanded);
            }
        }
        self.folds = folds;
    }

    /// Records an open or fold of a workspace row.
    pub fn set(&mut self, id: Uuid, expanded: bool) {
        if expanded {
            self.open.workspaces.insert(id);
        } else {
            self.open.workspaces.remove(&id);
        }
    }

    /// Records the user's open or fold of workspace row `id`, kept over each refresh until the store has it or the
    /// returned toggle's posted write ran.
    pub fn set_by_user(&mut self, id: Uuid, expanded: bool) -> UserToggle {
        self.set(id, expanded);
        let toggle = UserToggle::default();
        self.unwritten.insert(id, (expanded, toggle.clone()));
        toggle
    }

    /// Records an open or fold of a parent row's companions.
    pub fn set_parent(&mut self, id: Uuid, expanded: bool) {
        if expanded {
            self.open.parents.insert(id);
        } else {
            self.open.parents.remove(&id);
        }
    }

    /// Whether workspace `id`'s row is open.
    #[cfg(test)]
    #[must_use]
    pub fn contains(&self, id: Uuid) -> bool {
        self.open.workspaces.contains(&id)
    }

    /// Whether parent `id`'s companions show.
    #[cfg(test)]
    #[must_use]
    pub fn shows_companions(&self, id: Uuid) -> bool {
        self.open.parents.contains(&id)
    }
}

/// The badge's count, capped as upstream's `BadgeView` caps it.
#[must_use]
pub fn badge_text(count: usize) -> String {
    if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

#[cfg(test)]
mod tests {
    use ngterm_core::html::{HtmlOverlay, HtmlPageFlags, HtmlSource};
    use ngterm_core::model::{AgentIndicator, AgentStatus, NewSession, PageCompanionOptions, WindowLibrary};

    use super::*;

    /// A store of two workspaces: "one" with two sessions (the second selected), "two" with one.
    fn store() -> (AppStore, [Uuid; 2], [Uuid; 3]) {
        let mut library = WindowLibrary::seeded("/home/u");
        let window = library.active_window_id().unwrap();
        let mut store = std::mem::take(library.store_mut(window).unwrap());
        let one = store.workspaces()[0].id();
        let first = store.sessions().next().unwrap().id();
        let second = store.add_session(one, NewSession::at_cwd("/srv")).unwrap();
        let two = store.add_workspace("two");
        let third = store.add_session(two, NewSession::at_cwd("/var")).unwrap();
        store.select_session(Some(second));
        (store, [one, two], [first, second, third])
    }

    fn built(store: &AppStore, expansion: &mut Expansion, settings: &AppSettings) -> Vec<SidebarRow> {
        let layout = shown_flagged_layout(store, settings);
        let open = expansion.sync(store, layout).clone();
        rows(store, &open, RowSettings { settings })
    }

    fn shape(rows: &[SidebarRow]) -> Vec<(Uuid, bool)> {
        rows.iter().map(|row| (row.id, row.is_workspace())).collect()
    }

    fn selected(rows: &[SidebarRow]) -> Vec<Uuid> {
        rows.iter()
            .filter(|row| matches!(row.kind, RowKind::Session { selected: true, .. }))
            .map(|row| row.id)
            .collect()
    }

    /// [`store`] with top-level sessions: "top" with companion "helper", then "second".
    fn rooted() -> (AppStore, Uuid, [Uuid; 3]) {
        let (mut store, _, _) = store();
        let root = store.root_workspace_id().unwrap();
        let top = store.add_session(root, NewSession::at_cwd("/top")).unwrap();
        store.rename_session(top, "top");
        let options = ngterm_core::model::CompanionOptions {
            name: Some("helper".to_owned()),
            ..ngterm_core::model::CompanionOptions::default()
        };
        let helper = store.add_companion(top, options, "/home/u").unwrap();
        let second = store.add_session(root, NewSession::at_cwd("/second")).unwrap();
        store.rename_session(second, "second");
        (store, root, [top, helper, second])
    }

    #[test]
    fn top_level_sessions_render_unindented_above_the_first_workspace_row() {
        let (store, root, [top, helper, second]) = rooted();
        let rows = built(&store, &mut Expansion::default(), &AppSettings::default());
        assert!(rows.iter().all(|row| row.id != root), "the root has no row of its own");
        assert_eq!(
            shape(&rows)[..4],
            [
                (top, false),
                (helper, false),
                (second, false),
                (store.workspaces()[0].id(), true)
            ]
        );
        let depths: Vec<usize> = rows[..4].iter().map(SidebarRow::depth).collect();
        assert_eq!(depths, [0, 1, 0, 0]);
        assert_eq!(row(&rows, top).group(), RowGroup::Parent { expanded: true });
        assert_eq!(row(&rows, top).label, "top");
        let named_row = rows.iter().find(|row| row.is_workspace()).unwrap();
        assert_eq!(named_row.kind_workspace(), None);
        assert_eq!(row(&rows, top).kind_workspace(), Some(root));
        let named = named_row.id;
        assert!(rows.iter().any(
            |row| matches!(row.kind, RowKind::Session { workspace, .. } if workspace == named) && row.depth() == 1
        ));
    }

    #[test]
    fn an_empty_root_shows_no_row() {
        let (store, _, _) = store();
        let rows = built(&store, &mut Expansion::default(), &AppSettings::default());
        assert!(rows[0].is_workspace());
    }

    #[test]
    fn a_folded_top_level_parent_stays_folded_across_a_rebuild() {
        let (mut store, _, [top, helper, _]) = rooted();
        store.set_session_expanded(top, false);
        let mut expansion = Expansion::default();
        let settings = AppSettings::default();
        for _ in 0..2 {
            let rows = built(&store, &mut expansion, &settings);
            assert_eq!(row(&rows, top).group(), RowGroup::Parent { expanded: false });
            assert!(rows.iter().all(|row| row.id != helper));
        }
    }

    #[test]
    fn the_focus_filter_hides_top_level_sessions_unless_the_root_is_a_member() {
        let (mut store, root, [top, ..]) = rooted();
        let named = store.named_workspaces().next().unwrap().id();
        store.set_focus_membership(named, true);
        store.set_focus_enabled(true);
        let settings = AppSettings::default();
        let rows = built(&store, &mut Expansion::default(), &settings);
        assert!(rows.iter().all(|row| row.id != top));
        assert!(rows.iter().any(|row| row.id == named));
        store.set_focus_membership(root, true);
        let rows = built(&store, &mut Expansion::default(), &settings);
        assert_eq!(rows[0].id, top);
    }

    #[test]
    fn the_flagged_tree_lists_flagged_top_level_sessions_above_its_workspace_rows() {
        let (mut store, _, [_, _, second]) = rooted();
        let named = store.named_workspaces().next().unwrap().id();
        let named_session = store.workspace(named).unwrap().sessions[0].id();
        for id in [second, named_session] {
            store.set_flag(true, id);
        }
        store.set_sidebar_mode(SidebarMode::Flagged);
        let settings = AppSettings {
            flagged_view_layout: Some("tree".to_owned()),
            ..AppSettings::default()
        };
        let rows = built(&store, &mut Expansion::default(), &settings);
        assert_eq!(shape(&rows), [(second, false), (named, true), (named_session, false)]);
        assert_eq!(rows[0].depth(), 0);
    }

    #[test]
    fn a_search_keeps_a_top_level_match_with_no_workspace_row() {
        let (mut store, root, [_, _, second]) = rooted();
        store.set_sidebar_search("second");
        let rows = built(&store, &mut Expansion::default(), &AppSettings::default());
        assert_eq!(shape(&rows), [(second, false)]);
        assert!(rows.iter().all(|row| row.id != root));
        assert_eq!(rows[0].search.matched, Some(0..6));
    }

    #[test]
    fn open_workspaces_list_their_sessions_and_the_selection_is_highlighted() {
        let (mut store, [one, two], [first, second, third]) = store();
        let settings = AppSettings::default();
        let mut expansion = Expansion::default();
        let rows = built(&store, &mut expansion, &settings);
        assert_eq!(
            shape(&rows),
            [
                (one, true),
                (first, false),
                (second, false),
                (two, true),
                (third, false)
            ]
        );
        assert_eq!(rows[2].label, "srv");
        assert_eq!(rows[3].label, "two");
        assert_eq!(selected(&rows), [second]);
        assert!(matches!(rows[1].kind, RowKind::Session { nested: true, workspace, .. } if workspace == one));

        store.select_session_in_sidebar(Some(third), vec![second, third]);
        let rows = built(&store, &mut expansion, &settings);
        assert_eq!(selected(&rows), [second, third]);
    }

    #[test]
    fn a_folded_workspace_hides_its_sessions_until_the_selection_moves_in() {
        let (mut store, [one, two], [first, _, third]) = store();
        let settings = AppSettings::default();
        store.set_workspace_expanded(two, false);
        let mut expansion = Expansion::default();
        let _ = built(&store, &mut expansion, &settings);
        expansion.set(two, false);
        let rows = built(&store, &mut expansion, &settings);
        assert_eq!(shape(&rows)[3..], [(two, true)]);
        assert_eq!(rows[3].kind, RowKind::Workspace { expanded: false });

        // selecting into the folded workspace opens it for view, without persisting
        store.select_session(Some(third));
        let rows = built(&store, &mut expansion, &settings);
        assert_eq!(rows.last().map(|row| row.id), Some(third));
        assert!(!store.workspace(two).unwrap().is_expanded);

        expansion.set(one, false);
        store.set_workspace_expanded(one, false);
        let _ = built(&store, &mut expansion, &settings);
        assert!(!expansion.contains(one), "a fold holds while the selection stays");
        store.select_session(Some(first));
        let _ = built(&store, &mut expansion, &settings);
        assert!(expansion.contains(one), "a new selection reveals again");
    }

    #[test]
    fn a_collapse_or_expand_request_folds_or_opens_the_row_even_over_a_reveal() {
        let (mut store, [one, two], [first, _, third]) = store();
        store.set_workspace_expanded(two, false);
        store.select_session(Some(third));
        let mut expansion = Expansion::default();
        assert!(expansion.sync(&store, None).workspaces.contains(&two));
        store.set_workspace_expanded_in_outline(two, false);
        expansion.apply_requests(&mut store);
        assert!(!expansion.sync(&store, None).workspaces.contains(&two));
        store.set_workspace_expanded_in_outline(two, true);
        store.set_workspace_expanded_in_outline(one, false);
        expansion.apply_requests(&mut store);
        let open = expansion.sync(&store, None).clone();
        assert!(open.workspaces.contains(&two) && !open.workspaces.contains(&one));
        assert!(store.take_sidebar_expansion_requests().is_empty());
        store.select_session(Some(first));
        assert!(expansion.sync(&store, None).workspaces.contains(&one));
    }

    #[test]
    fn a_user_fold_holds_until_its_write_runs() {
        let (store, [_, two], _) = store();
        let mut expansion = Expansion::default();
        let _ = expansion.sync(&store, None);
        let toggle = expansion.set_by_user(two, false);
        assert!(
            !expansion.sync(&store, None).workspaces.contains(&two),
            "kept before the write"
        );
        toggle.ran();
        assert!(
            expansion.sync(&store, None).workspaces.contains(&two),
            "a refused write lets the row follow the store"
        );
    }

    #[test]
    fn the_write_of_an_older_click_keeps_a_newer_click_unfolded() {
        let (mut store, [_, two], _) = store();
        let mut expansion = Expansion::default();
        let _ = expansion.sync(&store, None);
        let fold = expansion.set_by_user(two, false);
        let _open = expansion.set_by_user(two, true);
        store.set_workspace_expanded_in_outline(two, false);
        fold.ran();
        expansion.apply_requests(&mut store);
        assert!(expansion.sync(&store, None).workspaces.contains(&two));
    }

    #[test]
    fn gone_workspaces_leave_and_new_ones_open() {
        let (mut store, [_, two], _) = store();
        let mut expansion = Expansion::default();
        let _ = expansion.sync(&store, None);
        store.remove_workspace(two);
        let three = store.add_workspace("three");
        let open = expansion.sync(&store, None);
        assert!(!open.workspaces.contains(&two));
        assert!(open.workspaces.contains(&three));
    }

    #[test]
    fn badges_count_unseen_notifications_when_enabled() {
        let (mut store, [one, _], [first, _, _]) = store();
        store.session_mut(first).unwrap().unseen_count = 3;
        let mut expansion = Expansion::default();
        let shown = built(&store, &mut expansion, &AppSettings::default());
        let badge_of = |rows: &[SidebarRow], id| rows.iter().find(|row| row.id == id).unwrap().badge;
        assert_eq!(badge_of(&shown, first), 3);
        assert_eq!(badge_of(&shown, one), 3, "the workspace rolls its sessions up");
        let off = AppSettings {
            notification_badge_enabled: Some(false),
            ..AppSettings::default()
        };
        let hidden = built(&store, &mut expansion, &off);
        assert_eq!(badge_of(&hidden, first), 0);
        assert_eq!(badge_of(&hidden, one), 0);
        assert_eq!(badge_text(7), "7");
        assert_eq!(badge_text(100), "99+");
    }

    #[test]
    fn the_focus_filter_shows_its_marked_workspace_forced_open_with_a_heavier_glyph() {
        let (mut store, [one, two], [_, _, third]) = store();
        store.set_workspace_expanded(two, false);
        store.select_session(Some(third));
        store.select_workspace(two);
        store.set_focused_workspace(two);
        let rows = rows(
            &store,
            &Open::default(),
            RowSettings {
                settings: &AppSettings::default(),
            },
        );
        assert!(rows.iter().all(|row| row.id != one));
        assert_eq!(rows[0].kind, RowKind::Workspace { expanded: true });
        assert_eq!(rows[0].icon, Glyph::Workspace { focus_member: true });
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn a_remote_rows_cloud_is_slashed_with_the_streams_notice_while_it_is_not_up() {
        use ngterm_core::model::{NewSession, RemoteBinding, RemoteConnection};
        let (mut store, [one, _], _) = store();
        let remote = store
            .add_session(
                one,
                NewSession {
                    remote_host: Some("buildbox".to_owned()),
                    ..NewSession::at_cwd("/tmp")
                },
            )
            .unwrap();
        store.bind_remote(
            RemoteBinding::new("ORIGIN", std::collections::HashMap::new(), Some(1), None),
            remote,
        );
        let row = |store: &AppStore| {
            let mut expansion = Expansion::default();
            built(store, &mut expansion, &AppSettings::default())
                .into_iter()
                .find(|row| row.id == remote)
                .unwrap()
        };
        store.set_remote_connection(RemoteConnection::Failed("exit 255".to_owned()), remote);
        let failed = row(&store);
        assert_eq!(
            failed.icon,
            Glyph::Remote {
                split: false,
                disconnected: true
            }
        );
        assert_eq!(
            failed.icon_tooltip.as_deref(),
            Some("Lost the connection to buildbox (exit 255), retrying. Close and reattach the session to retry now.")
        );
        store.set_remote_connection(RemoteConnection::Connected, remote);
        let connected = row(&store);
        assert_eq!(
            connected.icon,
            Glyph::Remote {
                split: false,
                disconnected: false
            }
        );
        assert_eq!(connected.icon_tooltip, None);
    }

    #[test]
    fn session_glyphs_carry_split_flag_and_status() {
        let (mut store, [one, _], [first, second, _]) = store();
        store.session_mut(first).unwrap().flagged = true;
        {
            let session = store.session_mut(second).unwrap();
            session.split.exists = true;
            session.split.axis = ngterm_core::model::SplitAxis::TopBottom;
            session.agent_indicator = AgentIndicator {
                status: AgentStatus::Blocked,
                ..AgentIndicator::default()
            };
        }
        let mut expansion = Expansion::default();
        let rows = built(&store, &mut expansion, &AppSettings::default());
        let row = |id| rows.iter().find(|row| row.id == id).unwrap();
        assert_eq!(
            row(first).icon,
            Glyph::Session {
                split: None,
                flagged: true
            }
        );
        assert_eq!(
            row(second).icon,
            Glyph::Session {
                split: Some(ngterm_core::model::SplitAxis::TopBottom),
                flagged: false
            }
        );
        assert_eq!(
            row(second).status.as_ref().map(|look| look.status),
            Some(AgentStatus::Blocked)
        );
        assert!(row(first).status.is_none() && row(one).status.is_none());
    }

    /// Upstream's `testAPageCompanionRowShowsThePageIconFilledWhenFlagged`: a page companion nests under its parent
    /// with the page glyph, filled while flagged in the tree.
    #[test]
    fn a_page_companion_row_shows_the_page_glyph_filled_when_flagged() {
        let (mut store, _, [first, _, _]) = store();
        let page = HtmlOverlay::new(
            HtmlSource::File {
                path: "/tmp/p.html".to_owned(),
                grant_root: None,
            },
            HtmlPageFlags::default(),
        );
        let options = PageCompanionOptions {
            select: false,
            ..PageCompanionOptions::default()
        };
        let id = store.add_page_companion(first, page, options, "/home/u").unwrap();
        let mut expansion = Expansion::default();
        let rows = built(&store, &mut expansion, &AppSettings::default());
        let row = rows.iter().find(|row| row.id == id).unwrap();
        assert_eq!(row.icon, Glyph::Page { flagged: false });
        assert_eq!(row.group(), RowGroup::Companion { nested: true });
        assert_eq!(row.label, "p.html");

        store.session_mut(id).unwrap().flagged = true;
        let rows = built(&store, &mut expansion, &AppSettings::default());
        let row = rows.iter().find(|row| row.id == id).unwrap();
        assert_eq!(row.icon, Glyph::Page { flagged: true });
    }

    #[test]
    fn the_flat_flagged_list_names_a_top_level_session_bare() {
        let (mut store, _, [first, ..]) = store();
        store.ensure_root();
        let root = store.root_workspace_id().unwrap();
        let top = store.add_session(root, NewSession::at_cwd("/top")).unwrap();
        store.rename_session(top, "top");
        for id in [first, top] {
            store.session_mut(id).unwrap().flagged = true;
        }
        store.set_sidebar_mode(SidebarMode::Flagged);

        let flat = built(&store, &mut Expansion::default(), &AppSettings::default());

        assert_eq!(row(&flat, top).label, "top");
        assert_eq!(row(&flat, first).label, "u : workspace 1");
    }

    #[test]
    fn the_flagged_view_lists_flagged_sessions_by_layout() {
        let (mut store, [one, two], [first, second, third]) = store();
        for id in [first, third] {
            store.session_mut(id).unwrap().flagged = true;
        }
        store.set_sidebar_mode(SidebarMode::Flagged);
        // after the switch: it reselects into the flagged set, which clears that session's badge
        store.session_mut(second).unwrap().unseen_count = 5;
        store.session_mut(third).unwrap().unseen_count = 2;
        let mut expansion = Expansion::default();

        let flat = built(&store, &mut expansion, &AppSettings::default());
        assert_eq!(shape(&flat), [(first, false), (third, false)]);
        assert_eq!(flat[0].label, "u : workspace 1");
        assert!(matches!(flat[0].kind, RowKind::Session { nested: false, .. }));
        assert_eq!(
            flat[0].icon,
            Glyph::Session {
                split: None,
                flagged: false
            },
            "no fill in the flagged view"
        );

        let plain = AppSettings {
            flagged_view_layout: Some("plain".into()),
            ..AppSettings::default()
        };
        assert_eq!(built(&store, &mut expansion, &plain)[0].label, "u");

        let tree = AppSettings {
            flagged_view_layout: Some("tree".into()),
            ..AppSettings::default()
        };
        let rows = built(&store, &mut expansion, &tree);
        assert_eq!(shape(&rows), [(one, true), (first, false), (two, true), (third, false)]);
        assert_eq!(rows[0].badge, 0, "the header sums only its flagged sessions");
        assert_eq!(rows[2].badge, 2);
        assert_eq!(rows[1].label, "u");
    }

    /// Upstream's flat and plain rows follow `orderedFlaggedSessions`; the flagged tree keeps tree order.
    #[test]
    fn the_flat_and_plain_lists_show_the_saved_flagged_order() {
        let (mut store, [one, two], [first, second, third]) = store();
        for id in [third, first, second] {
            store.set_flag(true, id);
        }
        assert!(store.move_flagged(&[second], ngterm_core::model::FlaggedOrderPlacement::Before, third));
        store.set_sidebar_mode(SidebarMode::Flagged);
        let mut expansion = Expansion::default();
        for layout in ["flat", "plain"] {
            let settings = AppSettings {
                flagged_view_layout: Some(layout.into()),
                ..AppSettings::default()
            };
            let rows = built(&store, &mut expansion, &settings);
            assert_eq!(
                shape(&rows),
                [(second, false), (third, false), (first, false)],
                "{layout}"
            );
        }
        let tree = AppSettings {
            flagged_view_layout: Some("tree".into()),
            ..AppSettings::default()
        };
        let rows = built(&store, &mut expansion, &tree);
        assert_eq!(
            shape(&rows),
            [
                (one, true),
                (first, false),
                (second, false),
                (two, true),
                (third, false)
            ]
        );
    }

    #[test]
    fn a_view_switch_reveals_the_selection_again() {
        let (mut store, [_, two], [_, _, third]) = store();
        store.session_mut(third).unwrap().flagged = true;
        store.select_session(Some(third));
        let tree = AppSettings {
            flagged_view_layout: Some("tree".into()),
            ..AppSettings::default()
        };
        let mut expansion = Expansion::default();
        let _ = built(&store, &mut expansion, &tree);
        expansion.set(two, false);
        store.set_workspace_expanded(two, false);
        let _ = built(&store, &mut expansion, &tree);
        assert!(!expansion.contains(two));
        store.set_sidebar_mode(SidebarMode::Flagged);
        let rows = built(&store, &mut expansion, &tree);
        assert!(expansion.contains(two));
        assert_eq!(rows.last().map(|row| row.id), Some(third));
    }

    // MARK: - companions (upstream's `WorkspaceSidebarCompanionsTests`)

    /// Upstream's `CompanionRows`: workspace "work" holds "parent" with companions "first" and "second", then "after".
    struct Group {
        store: AppStore,
        work: Uuid,
        parent: Uuid,
        first: Uuid,
        second: Uuid,
        after: Uuid,
    }

    fn group() -> Group {
        let mut store = AppStore::new();
        let work = store.add_workspace("work");
        let named = |store: &mut AppStore, name: &str| {
            let id = store.add_session(work, NewSession::at_cwd("/tmp")).unwrap();
            store.rename_session(id, name);
            id
        };
        let parent = named(&mut store, "parent");
        let after = named(&mut store, "after");
        let companion = |store: &mut AppStore, name: &str| {
            let options = ngterm_core::model::CompanionOptions {
                name: Some(name.to_owned()),
                ..ngterm_core::model::CompanionOptions::default()
            };
            store.add_companion(parent, options, "/home/u").unwrap()
        };
        let first = companion(&mut store, "first");
        let second = companion(&mut store, "second");
        store.select_session(Some(after));
        Group {
            store,
            work,
            parent,
            first,
            second,
            after,
        }
    }

    fn row(rows: &[SidebarRow], id: Uuid) -> &SidebarRow {
        rows.iter().find(|row| row.id == id).expect("the row shows")
    }

    #[test]
    fn companion_rows_nest_one_level_under_their_parent() {
        let g = group();
        let rows = built(&g.store, &mut Expansion::default(), &AppSettings::default());
        assert_eq!(
            shape(&rows),
            [
                (g.work, true),
                (g.parent, false),
                (g.first, false),
                (g.second, false),
                (g.after, false)
            ]
        );
        assert_eq!(row(&rows, g.parent).group(), RowGroup::Parent { expanded: true });
        assert_eq!(row(&rows, g.first).group(), RowGroup::Companion { nested: true });
        assert_eq!(row(&rows, g.after).group(), RowGroup::Plain);
        assert_eq!(row(&rows, g.first).depth(), row(&rows, g.parent).depth() + 1);
        assert_eq!(row(&rows, g.first).label, "first", "the tree keeps the bare name");
        assert!(row(&rows, g.parent).folded_attention.is_empty());
    }

    /// Upstream's `testFlaggedLayoutsListCompanionsAtTheirParentsLevel` and
    /// `testEveryFlaggedLayoutNamesACompanionAfterItsParentAndTheTreeDoesNot`.
    #[test]
    fn flagged_layouts_list_companions_at_their_parents_level_named_after_it() {
        let mut g = group();
        g.store.set_flags(true, &[g.parent, g.first]);
        g.store.set_sidebar_mode(SidebarMode::Flagged);
        for (layout, label) in [
            ("plain", "parent › first"),
            ("flat", "parent › first : work"),
            ("tree", "parent › first"),
        ] {
            let settings = AppSettings {
                flagged_view_layout: Some(layout.into()),
                ..AppSettings::default()
            };
            let rows = built(&g.store, &mut Expansion::default(), &settings);
            let first = row(&rows, g.first);
            assert_eq!(first.label, label, "{layout}");
            assert_eq!(first.depth(), row(&rows, g.parent).depth(), "{layout}");
            assert_eq!(first.group(), RowGroup::Companion { nested: false }, "{layout}");
            assert_eq!(row(&rows, g.parent).group(), RowGroup::Plain, "{layout}: no fold");
        }
    }

    /// The status, with the per-call color when given.
    fn indicator(status: AgentStatus, color: Option<&str>) -> AgentIndicator {
        AgentIndicator {
            status,
            color: color.map(str::to_owned),
            ..AgentIndicator::default()
        }
    }

    /// A folded parent's marker: its label (`companions: ...`) and its color, the lead companion's.
    fn marker(row: &SidebarRow) -> (String, crate::status_glyph::Rgb) {
        let lead = row.folded_attention.first().expect("the marker shows");
        (
            super::super::view::companion_marker_label(&row.folded_attention),
            lead.look.rgb,
        )
    }

    /// Upstream's `testFoldingAParentPersistsAndMarksItsCompanionsInTheMostUrgentStatusColor` and
    /// `testAFoldedParentStaysFoldedAcrossARebuild`, on the rows.
    #[test]
    fn a_folded_parent_hides_its_companions_and_marks_them_in_the_most_urgent_status_color() {
        let mut g = group();
        g.store
            .set_agent_indicator(indicator(AgentStatus::Completed, None), g.first);
        g.store
            .set_agent_indicator(indicator(AgentStatus::Blocked, Some("#123456")), g.second);
        let settings = AppSettings::default();
        let mut expansion = Expansion::default();
        let _ = built(&g.store, &mut expansion, &settings);
        // the user's fold: the row folds at once, the model follows through the action
        expansion.set_parent(g.parent, false);
        assert!(g.store.set_session_expanded(g.parent, false));
        let rows = built(&g.store, &mut expansion, &settings);
        assert_eq!(shape(&rows), [(g.work, true), (g.parent, false), (g.after, false)]);
        let parent = row(&rows, g.parent);
        assert_eq!(parent.group(), RowGroup::Parent { expanded: false });
        assert_eq!(
            marker(parent),
            (
                "companions: second blocked, first completed".to_owned(),
                crate::status_glyph::parse_hex("#123456").unwrap()
            )
        );
        // a rebuild keeps it folded
        let rows = built(&g.store, &mut Expansion::default(), &settings);
        assert_eq!(rows.len(), 3);

        // the model unfolding it (`session.expand`) opens the row
        assert!(g.store.set_session_expanded(g.parent, true));
        let rows = built(&g.store, &mut expansion, &settings);
        assert_eq!(rows.len(), 5);
        assert!(
            row(&rows, g.parent).folded_attention.is_empty(),
            "an open parent shows its companions"
        );
        // and folding it there (`session.collapse`) folds the row
        assert!(g.store.set_session_expanded(g.parent, false));
        assert_eq!(built(&g.store, &mut expansion, &settings).len(), 3);
    }

    /// Upstream's `testAFoldedParentRetintsWhenAHiddenCompanionChangesStatus` and
    /// `testAStatusColorChangeInSettingsRetintsAFoldedParentsMarker`.
    #[test]
    fn a_folded_parents_marker_follows_its_companions_status_and_the_status_colors() {
        let mut g = group();
        assert!(g.store.set_session_expanded(g.parent, false));
        g.store.session_mut(g.first).unwrap().unseen_count = 2;
        let mut settings = AppSettings::default();
        let rebuilt = |store: &AppStore, settings: &AppSettings| {
            row(&built(store, &mut Expansion::default(), settings), g.parent).clone()
        };
        assert!(
            rebuilt(&g.store, &settings).folded_attention.is_empty(),
            "unread notifications alone leave no marker"
        );

        g.store
            .set_agent_indicator(indicator(AgentStatus::Active, None), g.first);
        let active = crate::status_glyph::resolve(&indicator(AgentStatus::Active, None), &settings).unwrap();
        assert_eq!(
            marker(&rebuilt(&g.store, &settings)),
            ("companions: first active".to_owned(), active.rgb)
        );

        g.store
            .set_agent_indicator(indicator(AgentStatus::Blocked, None), g.second);
        let blocked = crate::status_glyph::resolve(&indicator(AgentStatus::Blocked, None), &settings).unwrap();
        assert_eq!(
            marker(&rebuilt(&g.store, &settings)),
            ("companions: second blocked, first active".to_owned(), blocked.rgb)
        );

        settings.blocked_status_color_hex = Some("#abcdef".to_owned());
        assert_eq!(
            marker(&rebuilt(&g.store, &settings)).1,
            crate::status_glyph::parse_hex("#abcdef").unwrap(),
            "a status color from Settings retints the marker"
        );
    }

    /// Upstream's `testSelectingACompanionOfAFoldedParentRevealsItWithoutPersisting` and
    /// `testFoldingAParentKeepsTheActiveCompanion`.
    #[test]
    fn selecting_a_companion_of_a_folded_parent_reveals_it_without_persisting() {
        let mut g = group();
        assert!(g.store.set_session_expanded(g.parent, false));
        g.store.set_workspace_expanded(g.work, false);
        let settings = AppSettings::default();
        let mut expansion = Expansion::default();
        let rows = built(&g.store, &mut expansion, &settings);
        assert!(rows.iter().all(|row| row.id != g.second));

        g.store.select_session(Some(g.second));
        let rows = built(&g.store, &mut expansion, &settings);
        assert!(rows.iter().any(|row| row.id == g.second), "revealed");
        assert!(expansion.shows_companions(g.parent));
        assert!(
            !g.store.session(g.parent).unwrap().companion.expanded,
            "a reveal is a view action"
        );
        assert_eq!(g.store.selected_session_id(), Some(g.second));

        // folding the parent over its selected companion keeps the selection
        expansion.set_parent(g.parent, false);
        let rows = built(&g.store, &mut expansion, &settings);
        assert!(rows.iter().all(|row| row.id != g.second));
        assert_eq!(g.store.selected_session_id(), Some(g.second));
    }

    /// Upstream's reveal on a parent change: the selected companion moved under a folded parent shows there.
    #[test]
    fn a_selected_companion_moved_under_a_folded_parent_is_revealed_there() {
        let mut g = group();
        let options = ngterm_core::model::CompanionOptions::default();
        g.store.add_companion(g.after, options, "/home/u").unwrap();
        assert!(g.store.set_session_expanded(g.after, false));
        let settings = AppSettings::default();
        let mut expansion = Expansion::default();
        g.store.select_session(Some(g.second));
        let _ = built(&g.store, &mut expansion, &settings);
        assert!(!expansion.shows_companions(g.after));

        g.store.move_companion(g.second, g.after, None).unwrap();
        let rows = built(&g.store, &mut expansion, &settings);
        assert!(expansion.shows_companions(g.after));
        assert!(
            rows.iter().any(|row| row.id == g.second),
            "revealed under its new parent"
        );
        assert!(
            !g.store.session(g.after).unwrap().companion.expanded,
            "a reveal is a view action"
        );
    }

    /// `session.collapse` on a parent a reveal opened, whose saved fold is already folded: the row still folds
    /// (upstream's `setSessionExpanded` posting on an unchanged value).
    #[test]
    fn collapsing_a_revealed_parent_folds_its_row() {
        let mut g = group();
        assert!(g.store.set_session_expanded(g.parent, false));
        let settings = AppSettings::default();
        let mut expansion = Expansion::default();
        let _ = built(&g.store, &mut expansion, &settings);
        g.store.select_session(Some(g.second));
        let _ = built(&g.store, &mut expansion, &settings);
        assert!(expansion.shows_companions(g.parent), "revealed");

        assert!(g.store.set_session_expanded_in_outline(g.parent, false));
        expansion.apply_requests(&mut g.store);
        let rows = built(&g.store, &mut expansion, &settings);
        assert!(!expansion.shows_companions(g.parent));
        assert!(rows.iter().all(|row| row.id != g.second), "folded over the selection");

        // and `session.expand` opens it again
        assert!(g.store.set_session_expanded_in_outline(g.parent, true));
        expansion.apply_requests(&mut g.store);
        let rows = built(&g.store, &mut expansion, &settings);
        assert!(rows.iter().any(|row| row.id == g.second));
    }

    #[test]
    fn icon_and_info_settings_apply_to_companions_and_every_flagged_layout() {
        let mut g = group();
        for id in [g.parent, g.first] {
            g.store.session_mut(id).unwrap().flagged = true;
            g.store.set_info(
                Some(ngterm_core::session_info::SessionInfo::make("running", false, 0.).unwrap()),
                id,
            );
        }
        for layout in [
            FlaggedViewLayout::Flat,
            FlaggedViewLayout::Plain,
            FlaggedViewLayout::Tree,
        ] {
            for flagged in [false, true] {
                g.store.set_sidebar_mode(if flagged {
                    SidebarMode::Flagged
                } else {
                    SidebarMode::Tree
                });
                let settings = AppSettings {
                    flagged_view_layout: Some(layout.raw().to_owned()),
                    session_info_display: Some("flagged".to_owned()),
                    hidden_interface_elements: Some(vec!["sessionIcons".to_owned()]),
                    ..AppSettings::default()
                };
                let rows = built(&g.store, &mut Expansion::default(), &settings);
                for id in [g.parent, g.first] {
                    let row = row(&rows, id);
                    assert!(!row.icon_visible);
                    assert_eq!(!row.info.is_empty(), flagged);
                }
                assert!(rows.iter().filter(|row| row.is_workspace()).all(|row| row.icon_visible));
            }
        }
    }
}
