//! The snapshot of a window the sidebar's handlers read: a handler never borrows the model (it posts a task to the main
//! loop), so what a menu, a drop or a footer control needs to know is taken on each sync. Ported unchanged from the
//! GTK build's `sidebar/context.rs`.

use std::collections::HashMap;
use std::path::Path;

use ngterm_core::model::{AgentStatus, AppStore, MoveTree, Session, SidebarMode, TintParts};
use ngterm_core::persist::AppSettings;
use ngterm_core::persist::settings::InterfaceElement;
use ngterm_core::sidebar_drop::FlaggedTree;
use uuid::Uuid;

use super::drag::{DropContext, DropView};
use super::menu::{MenuContext, SessionFacts, WorkspaceFacts};

/// What the footer shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent flags the footer reads one each, as upstream's view reads them"
)]
pub struct FooterState {
    pub new_workspace: bool,
    pub new_session: bool,
    pub focus_filter: bool,
    pub flagged_view: bool,
    /// The focus filter applies.
    pub filter_on: bool,
    /// The focus set has members (the filter toggle is usable).
    pub has_members: bool,
    /// The sidebar shows the flagged view.
    pub flagged_mode: bool,
    /// Some session is flagged.
    pub has_flagged: bool,
}

/// The window as the sidebar's handlers see it.
#[derive(Debug, Clone, Default, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent settings and facts the handlers read one each"
)]
pub struct SidebarContext {
    pub shell_profiles: Vec<ngterm_core::shell_profiles::ShellProfile>,
    /// Sessions are restored live (Settings' restore mode), so a profile Live cannot run is marked as a fresh shell.
    pub live_restore: bool,
    pub menu: MenuContext,
    pub drop: DropContext,
    pub footer: FooterState,
    /// The selected session.
    pub active_session: Option<Uuid>,
    /// The active session's focused cwd, where Open Directory… starts.
    pub active_cwd: Option<String>,
    pub confirm_close: bool,
    pub close_grace: bool,
    /// A whole workspace-row click opens or folds it (`workspaceRowClickExpands`, default on).
    pub row_click_expands: bool,
    /// The workspace row's hover "+" is shown.
    pub row_add_session: bool,
    /// The flagged view shows and nothing is flagged: the empty-state hint.
    pub empty_flagged: bool,
    /// The session search's text while it narrows the sidebar.
    pub search: Option<String>,
    /// The search keeps no session: its empty-state hint.
    pub empty_search: bool,
    /// The toolbar is hidden, so the search field sits atop the sidebar's column instead of in the title bar.
    pub search_in_column: bool,
}

impl SidebarContext {
    /// Takes the snapshot of `store` under `settings`, with the Tint submenu's last Show On pick.
    #[must_use]
    pub fn take(store: &AppStore, settings: &AppSettings, tint_placement: TintParts) -> Self {
        let shows = |element| !settings.is_interface_element_hidden(element);
        let flagged_mode = store.sidebar().mode == SidebarMode::Flagged;
        let has_flagged = store.sessions().any(|session| session.flagged);
        let drop = drop_context(store, settings);
        Self {
            shell_profiles: ngterm_core::shell_profiles::available(
                settings.shell_profiles.as_deref().unwrap_or_default(),
            ),
            live_restore: settings.effective_restore_mode() == ngterm_core::persist::RestoreMode::Live,
            menu: MenuContext {
                flat_list: drop.view == DropView::FlaggedList,
                ..menu_context(store, tint_placement)
            },
            drop,
            footer: FooterState {
                new_workspace: shows(InterfaceElement::NewWorkspace),
                new_session: shows(InterfaceElement::NewSession),
                focus_filter: shows(InterfaceElement::FocusFilter),
                flagged_view: shows(InterfaceElement::FlaggedView),
                filter_on: store.focus().enabled(),
                has_members: !store.focus().ids().is_empty(),
                flagged_mode,
                has_flagged,
            },
            active_session: store.selected_session_id(),
            active_cwd: store.active_session().map(|session| session.focused_cwd().to_owned()),
            confirm_close: settings.confirm_close_session.unwrap_or(false),
            close_grace: settings.close_grace_undo_enabled.unwrap_or(true),
            row_click_expands: settings.workspace_row_click_expands.unwrap_or(true),
            row_add_session: shows(InterfaceElement::WorkspaceAddSession),
            empty_flagged: flagged_mode && !has_flagged,
            search: store
                .sidebar_search()
                .is_active()
                .then(|| store.sidebar_search().query().to_owned()),
            empty_search: store.sidebar_search_hits().is_some_and(|hits| hits.is_empty()),
            search_in_column: settings.effective_toolbar_mode() == ngterm_core::persist::settings::ToolbarMode::Hidden,
        }
    }

    /// A directory for a file chooser to start in: the active session's cwd when it exists here.
    #[must_use]
    pub fn chooser_folder(&self) -> Option<&str> {
        self.active_cwd.as_deref().filter(|cwd| Path::new(cwd).is_dir())
    }
}

fn menu_context(store: &AppStore, tint_placement: TintParts) -> MenuContext {
    let mut sessions = HashMap::new();
    let mut workspaces = Vec::new();
    for workspace in store.display_workspaces() {
        for session in &workspace.sessions {
            sessions.insert(
                session.id(),
                SessionFacts {
                    name: session.display_name(),
                    workspace: workspace.id(),
                    flagged: session.flagged,
                    has_status: session.agent_indicator.status != AgentStatus::Idle,
                    cwd: session.focused_cwd().to_owned(),
                    hidden_overlays: !session.hidden_overlay_names().is_empty(),
                    companions: store.companions(session.id()).into_iter().map(Session::id).collect(),
                    tint: session.tint,
                    content: session.content(),
                    remote_host: session.remote_host().map(str::to_owned),
                    parent: session.parent_id(),
                },
            );
        }
        workspaces.push(WorkspaceFacts {
            id: workspace.id(),
            name: workspace.label().to_owned(),
            session_count: workspace.sessions.len(),
            focus_member: store.focus().ids().contains(&workspace.id()),
            sole_focus: store.is_sole_focus(workspace.id()),
            all_flagged: store.all_sessions_flagged(workspace.id()),
            tint: workspace.tint,
        });
    }
    MenuContext {
        selection: store.sidebar_selection_ids(),
        sessions,
        workspaces,
        root: store.root_workspace_id(),
        can_remove_workspace: store.can_remove_workspace(),
        moves: MoveTree::of(store),
        flat_list: false,
        tint_placement,
        remote: None,
    }
}

fn drop_context(store: &AppStore, settings: &AppSettings) -> DropContext {
    let view = match store.sidebar().mode {
        SidebarMode::Tree => DropView::Tree,
        SidebarMode::Flagged if store.renders_workspace_rows(settings.effective_flagged_view_layout()) => {
            DropView::FlaggedTree
        }
        SidebarMode::Flagged => DropView::FlaggedList,
    };
    let flagged_tree = FlaggedTree {
        workspaces: store
            .workspaces()
            .iter()
            .map(|workspace| (workspace.id(), workspace.sessions.iter().map(Session::id).collect()))
            .collect(),
        flagged: store.flagged_sessions().into_iter().map(Session::id).collect(),
    };
    DropContext {
        locations: store
            .sessions()
            .filter_map(|session| Some((session.id(), store.session_location(session.id())?)))
            .collect(),
        workspaces: store
            .workspaces()
            .iter()
            .map(|workspace| (workspace.id(), workspace.sessions.len()))
            .collect(),
        root: store.root_workspace_id(),
        root_shown: match view {
            DropView::Tree => store.visible_workspaces().iter().any(|workspace| workspace.is_root()),
            DropView::FlaggedTree => store
                .root_workspace()
                .is_some_and(|root| root.sessions.iter().any(|session| session.flagged)),
            DropView::FlaggedList => false,
        },
        view,
        flagged_order: store.ordered_flagged_session_ids(),
        flagged_tree,
        moves: MoveTree::of(store),
        sole_focus: store.sole_focused_workspace_id(),
        current_workspace: store.current_workspace_id(),
    }
}

/// The session ids of the rows a drag starting on session row `id` carries: the selection when the row is in it, else
/// the row alone (upstream's `pasteboardWriterForItem`).
#[must_use]
pub fn dragged_sessions(context: &SidebarContext, id: Uuid) -> Vec<Uuid> {
    context.menu.targets(id)
}

#[cfg(test)]
mod tests {
    use ngterm_core::model::{NewSession, WindowLibrary};

    use super::*;

    #[test]
    fn the_snapshot_reads_the_footer_menu_and_drop_facts() {
        let mut library = WindowLibrary::seeded("/home/u");
        let window = library.active_window_id().unwrap();
        let store = library.store_mut(window).unwrap();
        let one = store.workspaces()[0].id();
        let first = store.sessions().next().unwrap().id();
        let second = store.add_session(one, NewSession::at_cwd("/srv")).unwrap();
        store.set_flag(true, second);
        store.set_focus_membership(one, true);
        let settings = AppSettings {
            hidden_interface_elements: Some(vec!["newWorkspace".into()]),
            ..AppSettings::default()
        };
        let context = SidebarContext::take(store, &settings, TintParts::ICON);
        assert!(!context.footer.new_workspace && context.footer.new_session);
        assert!(context.footer.has_members && !context.footer.filter_on);
        assert!(context.footer.has_flagged && !context.empty_flagged);
        assert!(context.menu.sessions[&second].flagged);
        assert_eq!(
            context.menu.workspaces[0].id,
            store.root_workspace_id().unwrap(),
            "the root first"
        );
        assert_eq!(context.menu.workspaces[1].session_count, 2);
        assert!(
            !context.menu.workspaces[1].all_flagged,
            "one of its two sessions is flagged"
        );
        store.set_flag(true, first);
        let context = SidebarContext::take(store, &settings, TintParts::ICON);
        assert!(context.menu.workspaces[1].all_flagged);
        assert!(context.menu.can_remove_workspace, "the last named workspace can go");
        assert_eq!(context.drop.locations[&second].index, 1);
        assert_eq!(context.drop.current_workspace, Some(one));
        assert_eq!(dragged_sessions(&context, first), [first]);
        assert!(context.row_click_expands && context.close_grace && !context.confirm_close);
    }
    #[test]
    fn a_workspace_drop_above_the_first_named_row_lands_on_top_past_the_root_row() {
        use super::super::drag::{Proposal, RowSpan, propose_workspace};
        use super::super::rows::{Expansion, RowSettings, rows, shown_flagged_layout};

        let mut library = WindowLibrary::seeded("/home/u");
        let window = library.active_window_id().unwrap();
        let store = library.store_mut(window).unwrap();
        store.ensure_root();
        let root = store.root_workspace_id().unwrap();
        store.add_session(root, NewSession::at_cwd("/top")).unwrap();
        let named: Vec<Uuid> = store
            .named_workspaces()
            .map(ngterm_core::model::Workspace::id)
            .collect();
        let [one] = named[..] else { panic!("{named:?}") };
        let two = store.add_workspace("two");
        let three = store.add_workspace("three");
        let settings = AppSettings::default();
        let mut expansion = Expansion::default();
        let open = expansion.sync(store, shown_flagged_layout(store, &settings)).clone();
        let rows = rows(store, &open, RowSettings { settings: &settings });
        assert!(
            rows.first().is_some_and(|row| !row.is_workspace()),
            "a top-level row first"
        );
        assert!(rows.iter().all(|row| row.id != root), "the root has no row");
        let spans: Vec<RowSpan> = (0..rows.len())
            .map(|index| RowSpan {
                top: f64::from(u8::try_from(index).unwrap()) * 20.0,
                height: 20.0,
            })
            .collect();
        let context = SidebarContext::take(store, &settings, TintParts::ICON);
        let at = |id: Uuid| rows.iter().position(|row| row.id == id).unwrap();
        let drop = |dragged: Uuid, y: f64| {
            propose_workspace(&rows, &spans, y, dragged, &context.drop).map(|(proposal, _)| proposal)
        };

        let above_one = f64::from(u8::try_from(at(one)).unwrap()) * 20.0 + 5.0;
        assert_eq!(
            drop(three, above_one),
            Some(Proposal::Workspace {
                workspace: three,
                destination: 0
            })
        );
        assert_eq!(drop(one, above_one), None, "one is already first");
        assert_eq!(drop(root, above_one), None, "the root never moves");
        let below_three = f64::from(u8::try_from(rows.len()).unwrap()) * 20.0 - 1.0;
        assert_eq!(
            drop(one, below_three),
            Some(Proposal::Workspace {
                workspace: one,
                destination: 2
            })
        );
        assert_eq!(drop(two, f64::from(u8::try_from(at(two)).unwrap()) * 20.0 + 5.0), None);
    }
    #[test]
    fn a_session_dropped_in_the_gap_above_the_first_workspace_row_lands_last_among_the_top_level_sessions() {
        use super::super::drag::{Highlight, Proposal, RowSpan, propose_sessions};
        use super::super::rows::{Expansion, RowSettings, SidebarRow, rows, shown_flagged_layout};

        let mut library = WindowLibrary::seeded("/home/u");
        let window = library.active_window_id().unwrap();
        let store = library.store_mut(window).unwrap();
        let root = store.root_workspace_id().unwrap();
        let top = [
            store.add_session(root, NewSession::at_cwd("/a")).unwrap(),
            store.add_session(root, NewSession::at_cwd("/b")).unwrap(),
            store.add_session(root, NewSession::at_cwd("/c")).unwrap(),
        ];
        let named = store.named_workspaces().next().unwrap().id();
        let away = store.add_session(named, NewSession::at_cwd("/n")).unwrap();
        let settings = AppSettings::default();
        let mut expansion = Expansion::default();
        let open = expansion.sync(store, shown_flagged_layout(store, &settings)).clone();
        let rows = rows(store, &open, RowSettings { settings: &settings });
        let first_workspace = rows.iter().position(SidebarRow::is_workspace).unwrap();
        assert_eq!(first_workspace, 3, "the three top-level rows come first");
        let spans: Vec<RowSpan> = (0..rows.len())
            .map(|index| RowSpan {
                top: f64::from(u8::try_from(index).unwrap()) * 20.0,
                height: 20.0,
            })
            .collect();
        let context = SidebarContext::take(store, &settings, TintParts::ICON);
        let gap = 3.0 * 20.0 + 2.0;
        let drop = |dragged: Uuid, y: f64| propose_sessions(&rows, &spans, y, &[dragged], &context.drop);

        assert_eq!(
            drop(away, gap),
            Some((
                Proposal::Sessions {
                    sessions: vec![away],
                    workspace: root,
                    destination: 3
                },
                Highlight::Above(3)
            ))
        );
        assert_eq!(
            drop(top[2], gap),
            None,
            "the last top-level session is already at the end"
        );
        assert_eq!(
            drop(top[0], gap).map(|(proposal, _)| proposal),
            Some(Proposal::Sessions {
                sessions: vec![top[0]],
                workspace: root,
                destination: 2
            }),
            "the first moves to the end"
        );
        assert_eq!(
            drop(top[0], 3.0 * 20.0 + 10.0).map(|(proposal, _)| proposal),
            Some(Proposal::Sessions {
                sessions: vec![top[0]],
                workspace: named,
                destination: 2
            }),
            "the middle of the workspace row is that workspace"
        );
        assert_eq!(
            drop(away, 5.0).map(|(proposal, _)| proposal),
            Some(Proposal::Sessions {
                sessions: vec![away],
                workspace: root,
                destination: 0
            }),
            "the upper half of a top-level row is the gap before it"
        );
        assert_eq!(
            drop(away, 15.0).map(|(proposal, _)| proposal),
            Some(Proposal::Sessions {
                sessions: vec![away],
                workspace: root,
                destination: 1
            }),
            "a drop on a top-level row joins the top-level sessions after it"
        );
    }
    #[test]
    fn the_flagged_trees_gap_above_the_first_workspace_row_lands_after_the_last_flagged_top_level_session() {
        use super::super::drag::{Highlight, Proposal, RowSpan, propose_sessions};
        use super::super::rows::{Expansion, RowSettings, SidebarRow, rows, shown_flagged_layout};

        let mut library = WindowLibrary::seeded("/home/u");
        let window = library.active_window_id().unwrap();
        let store = library.store_mut(window).unwrap();
        let root = store.root_workspace_id().unwrap();
        let shown = store.add_session(root, NewSession::at_cwd("/a")).unwrap();
        store.add_session(root, NewSession::at_cwd("/hidden")).unwrap();
        let named = store.named_workspaces().next().unwrap().id();
        let away = store.workspace(named).unwrap().sessions[0].id();
        let behind = store.add_session(named, NewSession::at_cwd("/n")).unwrap();
        store.set_flags(true, &[away, behind]);
        store.set_sidebar_mode(SidebarMode::Flagged);
        let settings = AppSettings {
            flagged_view_layout: Some("tree".into()),
            ..AppSettings::default()
        };
        let drop = |store: &AppStore| {
            let open = Expansion::default()
                .sync(store, shown_flagged_layout(store, &settings))
                .clone();
            let rows = rows(store, &open, RowSettings { settings: &settings });
            let first = rows.iter().position(SidebarRow::is_workspace).unwrap();
            let spans: Vec<RowSpan> = (0..rows.len())
                .map(|index| RowSpan {
                    top: f64::from(u8::try_from(index).unwrap()) * 20.0,
                    height: 20.0,
                })
                .collect();
            let context = SidebarContext::take(store, &settings, TintParts::ICON);
            let y = f64::from(u8::try_from(first).unwrap()) * 20.0 + 2.0;
            propose_sessions(&rows, &spans, y, &[away], &context.drop)
        };
        assert!(
            matches!(drop(store), Some((Proposal::Sessions { workspace, .. }, Highlight::OnRow(0))) if workspace == named),
            "no flagged top-level session: the top quarter is the workspace's own row"
        );
        store.set_flags(true, &[shown]);
        assert_eq!(
            drop(store),
            Some((
                Proposal::Sessions {
                    sessions: vec![away],
                    workspace: root,
                    destination: 1
                },
                Highlight::Above(1)
            )),
            "after the flagged top-level session, the hidden unflagged one staying behind it"
        );
    }
    #[test]
    fn the_gap_above_the_first_workspace_row_is_that_workspaces_while_the_focus_filter_hides_the_root() {
        use super::super::drag::{Proposal, RowSpan, propose_sessions};
        use super::super::rows::{Expansion, RowSettings, rows, shown_flagged_layout};

        let mut library = WindowLibrary::seeded("/home/u");
        let window = library.active_window_id().unwrap();
        let store = library.store_mut(window).unwrap();
        let named = store.named_workspaces().next().unwrap().id();
        let away = store.sessions().next().unwrap().id();
        let two = store.add_workspace("two");
        store.set_focus_membership(two, true);
        store.set_focus_membership(named, true);
        store.set_focus_enabled(true);
        let settings = AppSettings::default();
        let open = Expansion::default()
            .sync(store, shown_flagged_layout(store, &settings))
            .clone();
        let rows = rows(store, &open, RowSettings { settings: &settings });
        let spans: Vec<RowSpan> = (0..rows.len())
            .map(|index| RowSpan {
                top: f64::from(u8::try_from(index).unwrap()) * 20.0,
                height: 20.0,
            })
            .collect();
        let context = SidebarContext::take(store, &settings, TintParts::ICON);
        assert!(!context.drop.root_shown);
        let proposal = propose_sessions(&rows, &spans, 2.0, &[away], &context.drop).map(|(proposal, _)| proposal);
        assert!(
            !matches!(proposal, Some(Proposal::Sessions { workspace, .. }) if Some(workspace) == store.root_workspace_id()),
            "{proposal:?}"
        );
    }
    #[test]
    fn a_folder_dropped_on_a_top_level_row_opens_among_the_top_level_sessions() {
        use super::super::drag::{Highlight, Proposal, RowSpan, propose_directories};
        use super::super::rows::{Expansion, RowSettings, rows, shown_flagged_layout};

        let mut library = WindowLibrary::seeded("/home/u");
        let window = library.active_window_id().unwrap();
        let store = library.store_mut(window).unwrap();
        let root = store.root_workspace_id().unwrap();
        let named = store.named_workspaces().next().unwrap().id();
        store.add_session(root, NewSession::at_cwd("/top")).unwrap();
        let selected = store.workspace(named).unwrap().sessions[0].id();
        store.select_session(Some(selected));
        let settings = AppSettings::default();
        let open = Expansion::default()
            .sync(store, shown_flagged_layout(store, &settings))
            .clone();
        let rows = rows(store, &open, RowSettings { settings: &settings });
        let spans: Vec<RowSpan> = (0..rows.len())
            .map(|index| RowSpan {
                top: f64::from(u8::try_from(index).unwrap()) * 20.0,
                height: 20.0,
            })
            .collect();
        let context = SidebarContext::take(store, &settings, TintParts::ICON);
        assert_eq!(
            propose_directories(&rows, &spans, 10.0, &context.drop),
            Some((Proposal::Directories { workspace: root }, Some(Highlight::OnRow(0))))
        );
    }
    #[test]
    fn the_chooser_starts_only_in_an_existing_directory() {
        let dir = tempfile::tempdir().unwrap();
        let mut context = SidebarContext::default();
        assert_eq!(context.chooser_folder(), None);
        context.active_cwd = Some(dir.path().to_str().unwrap().to_owned());
        assert_eq!(context.chooser_folder(), context.active_cwd.as_deref());
        let file = dir.path().join("file");
        std::fs::write(&file, b"a file is not a folder").unwrap();
        context.active_cwd = Some(file.to_str().unwrap().to_owned());
        assert_eq!(context.chooser_folder(), None);
        context.active_cwd = Some(dir.path().join("missing").to_str().unwrap().to_owned());
        assert_eq!(context.chooser_folder(), None);
    }
    #[test]
    fn flagged_layout_selects_the_corresponding_drop_rules() {
        let mut library = WindowLibrary::seeded("/home/u");
        let window = library.active_window_id().unwrap();
        let store = library.store_mut(window).unwrap();
        store.set_sidebar_mode(SidebarMode::Flagged);
        for (layout, expected) in [("tree", DropView::FlaggedTree), ("flat", DropView::FlaggedList)] {
            let settings = AppSettings {
                flagged_view_layout: Some(layout.into()),
                ..AppSettings::default()
            };
            let context = SidebarContext::take(store, &settings, TintParts::ICON);
            assert_eq!(context.drop.view, expected);
            assert!(context.empty_flagged && context.footer.flagged_mode);
        }
    }
}
