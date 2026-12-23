//! Built-in and menu actions at the model and fake-terminal boundaries.

use ngterm_host::fakes::{FakeSurface, FakeSurfaceProbe};
use ngterm_proto::AppIdentity;

use super::*;
use crate::model::{StatusPane, WindowLibrary};
use crate::paths::{ConfigLocator, MapEnv};
use crate::persist::AppSettings;
use crate::{CoreConfig, CoreState};

struct Fixture {
    core: Core,
    window: Uuid,
    workspace: Uuid,
    session: Uuid,
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let library = WindowLibrary::seeded("/tmp");
        let window = library.active_window_id().unwrap();
        let store = library.store(window).unwrap();
        let workspace = store.current_workspace_id().unwrap();
        let session = store.selected_session_id().unwrap();
        let mut core = Core::new(
            CoreConfig {
                app: AppIdentity::from_recorded("0.1.0", None),
                capabilities: Vec::new(),
            },
            CoreState {
                library,
                settings: AppSettings::default(),
                persistence: None,
            },
        );
        let dir = tempfile::tempdir().unwrap();
        core.set_config_locator(ConfigLocator::capture(
            &MapEnv::new().with("NGTERM_STATE_DIR", dir.path()),
        ));
        Self {
            core,
            window,
            workspace,
            session,
            dir,
        }
    }

    fn store(&self) -> &AppStore {
        self.core.library().store(self.window).unwrap()
    }

    fn store_mut(&mut self) -> &mut AppStore {
        self.core.library_mut().store_mut(self.window).unwrap()
    }

    fn run(&mut self, action: BuiltinAction) -> ActionEffect {
        self.core.perform_builtin(
            ActionOrigin {
                window: self.window,
                quick: false,
            },
            action,
        )
    }

    fn menu(&mut self, command: PaletteCommand) -> ActionEffect {
        self.core.perform_menu_command(self.window, command)
    }

    fn install(&mut self, pane: StatusPane) -> FakeSurfaceProbe {
        let surface = FakeSurface::new(format!("{pane:?}"));
        let probe = surface.probe();
        let session = self.session;
        self.store_mut()
            .session_mut(session)
            .unwrap()
            .pane_slot_mut(pane)
            .replace(Box::new(surface));
        probe
    }
}

#[test]
fn window_dialogs_and_navigation_use_the_named_window() {
    let mut f = Fixture::new();
    let window = f.window;
    let name = f.core.library().window_name(Some(window));
    assert_eq!(
        f.run(BuiltinAction::RenameWindow),
        frontend(FrontendAction::RenameWindow {
            window,
            name: name.clone()
        })
    );
    let other = f.core.library_mut().new_window(Some("other"));
    assert_eq!(
        f.run(BuiltinAction::DeleteWindow),
        frontend(FrontendAction::DeleteWindow {
            window,
            name,
            sessions: 1
        })
    );
    // a third window, so Next and Previous from the same window land on different neighbours
    let last = f.core.library_mut().new_window(Some("last"));
    f.core.report_frontmost(window);
    f.run(BuiltinAction::NextWindow);
    assert_eq!(f.core.library().active_window_id(), Some(other));
    f.core.report_frontmost(window);
    f.run(BuiltinAction::PreviousWindow);
    assert_eq!(f.core.library().active_window_id(), Some(last));
}

#[test]
fn workspace_dialogs_collapse_and_navigation_change_the_current_workspace() {
    let mut f = Fixture::new();
    let window = f.window;
    let workspace = f.workspace;
    assert_eq!(
        f.run(BuiltinAction::RenameWorkspace),
        frontend(FrontendAction::RenameWorkspace { window, workspace })
    );
    let middle = f.store_mut().add_workspace_with(
        "other",
        crate::model::WorkspaceOptions {
            reveal: false,
            ..crate::model::WorkspaceOptions::default()
        },
    );
    assert_eq!(
        f.run(BuiltinAction::DeleteWorkspace),
        frontend(FrontendAction::DeleteWorkspace { window, workspace })
    );
    f.store_mut().note_sidebar_expansion([workspace].into());
    f.run(BuiltinAction::ToggleWorkspaceCollapse);
    assert!(!f.store().workspace(workspace).unwrap().is_expanded);
    assert_eq!(
        f.store_mut().take_sidebar_expansion_requests().get(&workspace),
        Some(&false)
    );
    f.store_mut().note_sidebar_expansion([].into());
    f.run(BuiltinAction::ToggleWorkspaceCollapse);
    assert!(f.store().workspace(workspace).unwrap().is_expanded);
    assert_eq!(
        f.store_mut().take_sidebar_expansion_requests().get(&workspace),
        Some(&true)
    );
    f.run(BuiltinAction::NewWorkspace);
    let other = f.store().current_workspace_id().unwrap();
    assert_ne!(other, workspace);
    f.run(BuiltinAction::PreviousWorkspace);
    assert_eq!(f.store().current_workspace_id(), Some(middle));
    f.run(BuiltinAction::PreviousWorkspace);
    assert_eq!(f.store().current_workspace_id(), Some(workspace));
    f.run(BuiltinAction::NextWorkspace);
    assert_eq!(f.store().current_workspace_id(), Some(middle));
    f.run(BuiltinAction::NextWorkspace);
    assert_eq!(f.store().current_workspace_id(), Some(other));
}

#[test]
fn focus_menu_marks_without_enabling_then_clears_membership() {
    let mut f = Fixture::new();
    let workspace = f.workspace;
    f.menu(PaletteCommand::AddWorkspaceToFocus);
    assert!(f.store().focus().ids().contains(&workspace));
    assert!(!f.store().focus().enabled());
    f.menu(PaletteCommand::ClearFocus);
    assert!(f.store().focus().ids().is_empty());
}

#[test]
fn swapping_and_closing_a_split_changes_panes_and_restores_focus() {
    let mut f = Fixture::new();
    let session = f.session;
    f.run(BuiltinAction::ToggleHorizontalSplit);
    assert_eq!(
        f.store().session(session).unwrap().split.axis,
        crate::model::SplitAxis::TopBottom
    );
    f.install(StatusPane::Left);
    f.install(StatusPane::Right);
    // the split toggle already asked for focus: clear it so only the swap can ask again
    f.core.clear_pane_focus_requests();
    assert!(!f.core.pane_focus_requested(session));
    f.menu(PaletteCommand::SwapPanes);
    let state = f.store().session(session).unwrap();
    assert_eq!(state.surface.get().unwrap().pane_token(), "Right");
    assert_eq!(state.split_surface.get().unwrap().pane_token(), "Left");
    assert!(f.core.pane_focus_requested(session));
    f.menu(PaletteCommand::CloseSplit);
    assert!(!f.store().session(session).unwrap().split.exists);
}

#[test]
fn find_starts_on_screen_and_ends_on_the_search_owner() {
    let mut f = Fixture::new();
    let session = f.session;
    let primary = f.install(StatusPane::Left);
    let scratch = f.install(StatusPane::Scratch);
    f.run(BuiltinAction::ToggleScratch);
    f.run(BuiltinAction::ToggleSearch);
    assert_eq!(scratch.actions(), ["start_search"]);
    assert!(primary.actions().is_empty());
    let state = f.store_mut().session_mut(session).unwrap();
    state.search.active = true;
    state.search.owner = Some(StatusPane::Scratch);
    state.scratch_active = false;
    f.run(BuiltinAction::ToggleSearch);
    assert_eq!(scratch.actions(), ["start_search", "end_search"]);
    assert!(primary.actions().is_empty());
}

#[test]
fn a_confirmed_close_returns_the_session_to_confirm_without_removing_it() {
    let mut f = Fixture::new();
    f.core.settings_unsaved().confirm_close_session = Some(true);
    let window = f.window;
    let session = f.session;
    assert_eq!(
        f.run(BuiltinAction::CloseSession),
        frontend(FrontendAction::ConfirmCloseSession { window, session })
    );
    assert!(f.store().session(session).is_some());
}

#[test]
fn close_unzooms_the_quick_terminal_before_dismissing_it() {
    let mut f = Fixture::new();
    f.core.toggle_quick_terminal();
    f.core.install_quick_surface(Box::new(FakeSurface::new("quick")));
    f.core.run_request(
        Command::Surface(SurfaceCmd::Zoom),
        Some("quick".to_owned()),
        Args {
            mode: Some("show".to_owned()),
            ..Args::default()
        },
    );
    assert!(f.core.quick_zoomed());
    let origin = ActionOrigin {
        window: f.window,
        quick: true,
    };
    assert_eq!(
        f.core.perform_builtin(origin, BuiltinAction::CloseSession),
        ActionEffect::Done
    );
    assert!(!f.core.quick_zoomed());
    assert!(f.core.quick_visible());
    f.core.perform_builtin(origin, BuiltinAction::CloseSession);
    assert!(!f.core.quick_visible());
    assert!(f.store().session(f.session).is_some());
}

#[test]
fn menu_reload_reads_config_and_editor_exit_reloads_only_its_generation() {
    let mut f = Fixture::new();
    let config = f.dir.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("keymap.conf"), "command \"Build\" echo build\n").unwrap();
    f.menu(PaletteCommand::ReloadKeymap);
    assert_eq!(f.core.keymap().commands()[0].name, "Build");
    let hooks = f.core.hooks_path();
    std::fs::write(&hooks, "on bogus echo x\n").unwrap();
    f.menu(PaletteCommand::ReloadHooks);
    assert_eq!(f.core.hooks_diagnostics().len(), 1);
    f.menu(PaletteCommand::ReloadConfig);
    assert!(f.core.take_config_reload());
    // ghostty.conf's editor first, so the broken hooks.conf is still loaded when its exit must not reload it
    for (command, file) in [
        (PaletteCommand::EditGhosttyConfig, ConfigFile::Ghostty),
        (PaletteCommand::EditHooks, ConfigFile::Hooks),
    ] {
        f.menu(command);
        let state = f.store().session(f.session).unwrap();
        assert!(state.overlay.program_active());
        let generation = state.overlay.generation;
        assert_eq!(state.overlay.size_percent, Some(95));
        // the edit fixes hooks.conf; only the hooks editor's own exit reloads it
        std::fs::write(&hooks, "").unwrap();
        assert_eq!(f.core.config_edit_ended(f.session, generation + 1), None);
        assert_eq!(f.core.hooks_diagnostics().len(), 1);
        assert_eq!(f.core.config_edit_ended(f.session, generation), Some(file));
        assert_eq!(f.core.hooks_diagnostics().is_empty(), file == ConfigFile::Hooks);
        assert_eq!(f.core.config_edit_ended(f.session, generation), None);
        let session = f.session;
        f.store_mut().close_overlay(session);
    }
    assert!(f.core.take_config_reload());
}

/// Upstream's `testEditRemotesWritesTheStarterAndOpensTheEditorOverlay` and `testEditRemotesKeepsAnExistingFile`.
#[test]
fn edit_remotes_opens_the_file_in_the_editor_and_writes_the_starter_only_when_it_is_missing() {
    use crate::remote::remotes::starter_remotes_conf;
    let mut f = Fixture::new();
    let path = f.core.remotes_path();
    assert!(!path.exists());
    f.menu(PaletteCommand::EditRemotes);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), starter_remotes_conf());
    let editor = crate::keymap::editor_command(&path.to_string_lossy());
    let overlay = &f.store().session(f.session).unwrap().overlay;
    assert_eq!(overlay.command.as_deref(), Some(editor.as_str()));
    assert_eq!(overlay.size_percent, Some(95));
    assert!(!f.core.palette_context(f.window).has(PaletteFacts::HAS_REMOTES));

    // the host the user added is offered once the editor exits, also with no watch on the file
    let generation = overlay.generation;
    std::fs::write(&path, "studio Mac Studio\n").unwrap();
    assert_eq!(
        f.core.config_edit_ended(f.session, generation),
        Some(ConfigFile::Remotes)
    );
    assert!(f.core.palette_context(f.window).has(PaletteFacts::HAS_REMOTES));
    let session = f.session;
    f.store_mut().close_overlay(session);

    f.menu(PaletteCommand::EditRemotes);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "studio Mac Studio\n");
    assert!(f.store().session(f.session).unwrap().overlay.program_active());
}

/// Upstream's `testEditRemotesKeepsASymlinkWhoseTargetIsMissing`.
#[cfg(unix)]
#[test]
fn edit_remotes_keeps_a_link_whose_target_is_missing() {
    let mut f = Fixture::new();
    let path = f.core.remotes_path();
    let target = f.dir.path().join("dotfiles-remotes.conf");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    f.menu(PaletteCommand::EditRemotes);
    assert_eq!(std::fs::read_link(&path).unwrap(), target);
    assert!(!target.exists());
    assert!(f.store().session(f.session).unwrap().overlay.program_active());
}

#[test]
fn missing_and_closed_windows_ignore_actions_and_menu_commands() {
    let mut f = Fixture::new();
    let missing = Uuid::new_v4();
    assert!(!f.core.palette_context(missing).has(PaletteFacts::HAS_ACTIVE_SESSION));
    for window in [missing, f.window] {
        if window == f.window {
            f.core.library_mut().close_window(window);
        }
        assert_eq!(
            f.core
                .perform_builtin(ActionOrigin { window, quick: false }, BuiltinAction::NewSession),
            ActionEffect::Done
        );
        assert_eq!(
            f.core.perform_menu_command(window, PaletteCommand::ReloadConfig),
            ActionEffect::Done
        );
    }
    assert!(!f.core.take_config_reload());
    assert!(f.core.take_window_requests().is_empty());
}

#[test]
fn reopen_recent_restores_a_closed_session_in_the_origin_window() {
    let mut f = Fixture::new();
    let session = f.session;
    f.store_mut().close_session(session);
    assert!(f.store().session(session).is_none());
    f.run(BuiltinAction::ReopenRecent);
    assert!(f.store().session(session).is_some());
    assert_eq!(f.core.library().active_window_id(), Some(f.window));
    assert!(f.core.library().recent_closed_items().is_empty());
}

#[test]
fn pane_focus_actions_and_previous_session_follow_the_selected_session() {
    let mut f = Fixture::new();
    let first = f.session;
    f.run(BuiltinAction::ToggleSplit);
    f.run(BuiltinAction::FocusLeftPane);
    assert!(!f.store().session(first).unwrap().split.focused);
    f.run(BuiltinAction::FocusRightPane);
    assert!(f.store().session(first).unwrap().split.focused);
    f.run(BuiltinAction::NewSession);
    assert_ne!(f.store().selected_session_id(), Some(first));
    f.run(BuiltinAction::PreviousSession);
    assert_eq!(f.store().selected_session_id(), Some(first));
}

#[test]
fn goto_split_moves_the_split_focus_from_the_pane_it_was_typed_in() {
    use crate::ghostty_config::binds::SplitFocus;

    let mut f = Fixture::new();
    let (window, session) = (f.window, f.session);
    f.install(StatusPane::Left);
    assert!(
        !f.core.goto_split(window, session, "Left", SplitFocus::Next),
        "no split"
    );
    f.run(BuiltinAction::ToggleSplit);
    f.install(StatusPane::Right);
    f.install(StatusPane::Scratch);
    for (from, focus, second) in [
        ("Right", SplitFocus::Left, false),
        ("Left", SplitFocus::Right, true),
        ("Right", SplitFocus::Next, false),
        ("Left", SplitFocus::Previous, true),
    ] {
        assert!(f.core.goto_split(window, session, from, focus), "{from} {focus:?}");
        assert_eq!(
            f.store().session(session).unwrap().split.focused,
            second,
            "{from} {focus:?}"
        );
    }
    f.store_mut()
        .set_split_visibility(session, true, Some(SplitAxis::TopBottom));
    assert!(f.core.goto_split(window, session, "Right", SplitFocus::Up));
    assert!(!f.store().session(session).unwrap().split.focused);
    assert!(f.core.goto_split(window, session, "Left", SplitFocus::Down));
    assert!(f.store().session(session).unwrap().split.focused);

    assert!(!f.core.goto_split(window, session, "Scratch", SplitFocus::Next));
    assert!(!f.core.goto_split(window, session, "gone", SplitFocus::Next));
    f.run(BuiltinAction::ToggleTerminalZoom);
    assert!(!f.core.goto_split(window, session, "Right", SplitFocus::Next), "zoomed");
    f.run(BuiltinAction::ToggleTerminalZoom);
    f.run(BuiltinAction::NewSession);
    assert!(
        !f.core.goto_split(window, session, "Right", SplitFocus::Next),
        "not the active session"
    );
    assert!(
        f.store().session(session).unwrap().split.focused,
        "the refused moves changed nothing"
    );
}

#[test]
fn close_dismisses_a_terminal_zoom_before_closing_its_session() {
    let mut f = Fixture::new();
    f.run(BuiltinAction::ToggleTerminalZoom);
    assert!(f.core.zoom_target(f.window).is_some());
    f.run(BuiltinAction::CloseSession);
    assert_eq!(f.core.zoom_target(f.window), None);
    assert!(f.store().session(f.session).is_some());
}

#[test]
fn close_dismisses_the_dashboard_before_closing_its_session() {
    let mut f = Fixture::new();
    f.run(BuiltinAction::NewSession);
    f.run(BuiltinAction::Dashboard);
    assert!(f.core.dashboard(f.window).is_some());
    f.run(BuiltinAction::CloseSession);
    assert!(f.core.dashboard(f.window).is_none());
    assert_eq!(f.store().sessions().count(), 2);
}

#[test]
fn close_cancels_a_window_picker_and_retains_the_selected_session() {
    use ngterm_proto::PickItem;
    use ngterm_proto::command::PickCmd;

    let mut f = Fixture::new();
    let response = f.core.dispatch(&Request {
        cmd: Command::Pick(PickCmd::Open),
        target: None,
        args: Some(Args {
            window: Some(uuid_string(f.window)),
            items: Some(vec![PickItem {
                id: "one".to_owned(),
                label: "One".to_owned(),
                ..PickItem::default()
            }]),
            ..Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    let id = response.result.unwrap()["id"].as_str().unwrap().to_owned();
    f.run(BuiltinAction::CloseSession);
    let result = f.core.dispatch(&Request {
        cmd: Command::Pick(PickCmd::Result),
        target: Some(id),
        args: None,
    });
    assert!(result.ok, "{result:?}");
    assert_eq!(result.result.unwrap()["pick"]["result"], "cancelled");
    assert_eq!(f.store().selected_session_id(), Some(f.session));
}

#[test]
fn close_escapes_a_terminal_ask_without_closing_its_session() {
    use ngterm_proto::AskButton;
    use ngterm_proto::command::AskCmd;

    let mut f = Fixture::new();
    let response = f.core.dispatch(&Request {
        cmd: Command::Ask(AskCmd::Open),
        target: Some(uuid_string(f.session)),
        args: Some(Args {
            title: Some("Continue?".to_owned()),
            buttons: Some(vec![AskButton {
                id: "ok".to_owned(),
                label: "OK".to_owned(),
                hotkey: None,
            }]),
            ..Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    let id = response.result.unwrap()["id"].as_str().unwrap().to_owned();
    f.run(BuiltinAction::CloseSession);
    let result = f.core.dispatch(&Request {
        cmd: Command::Ask(AskCmd::Result),
        target: Some(id),
        args: None,
    });
    assert!(result.ok, "{result:?}");
    assert_eq!(result.result.unwrap()["ask"]["result"], "escaped");
    assert_eq!(f.store().selected_session_id(), Some(f.session));
}

#[test]
fn workspace_fold_menu_opens_all_then_keeps_only_the_current_workspace_open() {
    let mut f = Fixture::new();
    let workspace = f.workspace;
    let other = f.store_mut().add_workspace("other");
    f.menu(PaletteCommand::CollapseWorkspaces);
    assert!(!f.store().workspace(workspace).unwrap().is_expanded);
    assert!(f.store().workspace(other).unwrap().is_expanded);
    f.menu(PaletteCommand::ExpandWorkspaces);
    assert!(f.store().workspaces().iter().all(|workspace| workspace.is_expanded));
}

#[test]
fn undo_close_restores_the_pending_session() {
    let mut f = Fixture::new();
    f.core.settings_unsaved().close_grace_undo_enabled = Some(true);
    f.run(BuiltinAction::CloseSession);
    assert!(f.store().session(f.session).is_none());
    assert!(f.store().pending_close_summary().is_some());
    f.run(BuiltinAction::UndoClose);
    assert!(f.store().session(f.session).is_some());
    assert!(f.store().pending_close_summary().is_none());
}

#[test]
fn search_sessions_shows_a_hidden_sidebar_and_hands_the_field_the_keyboard() {
    let mut f = Fixture::new();
    let window = f.window;
    f.store_mut().set_sidebar_visible(false);
    assert_eq!(
        f.run(BuiltinAction::FocusSidebarSearch),
        frontend(FrontendAction::FocusSidebarSearch(window))
    );
    assert!(f.store().sidebar().visible);
    assert_eq!(
        f.menu(PaletteCommand::SearchSessions),
        frontend(FrontendAction::FocusSidebarSearch(window))
    );
    assert_eq!(
        PaletteCommand::for_builtin(BuiltinAction::FocusSidebarSearch),
        Some(PaletteCommand::SearchSessions)
    );
}

#[test]
fn search_sessions_stands_down_while_a_zoom_covers_the_sidebar() {
    let mut f = Fixture::new();
    f.run(BuiltinAction::ToggleTerminalZoom);
    assert_eq!(f.run(BuiltinAction::FocusSidebarSearch), ActionEffect::Done);
}

#[test]
fn session_links_raise_and_focus_the_target_without_a_status_pane_reveal() {
    use crate::link_policy::ClickOrigin;
    let mut f = Fixture::new();
    let target_window = f.core.library_mut().new_window(None);
    let store = f.core.library_mut().store_mut(target_window).unwrap();
    let workspace = store.current_workspace_id().unwrap();
    let target = store
        .add_session(workspace, crate::model::NewSession::at_cwd("/tmp"))
        .unwrap();
    let session = store.session_mut(target).unwrap();
    session.agent_indicator = crate::model::AgentIndicator {
        status: crate::model::AgentStatus::Blocked,
        status_pane: Some(StatusPane::Scratch),
        ..crate::model::AgentIndicator::default()
    };
    f.core.take_frontmost(f.window);
    f.core.take_window_requests();
    assert!(f.core.follow_session_link(target, ClickOrigin::Pane(f.session), None));
    assert_eq!(f.core.library().active_window_id(), Some(target_window));
    assert_eq!(
        f.core.library().store(target_window).unwrap().selected_session_id(),
        Some(target)
    );
    assert!(
        !f.core
            .library()
            .store(target_window)
            .unwrap()
            .session(target)
            .unwrap()
            .scratch_active
    );
    assert!(f.core.pane_focus_requested(target));
    assert!(
        f.core
            .take_window_requests()
            .contains(&crate::WindowRequest::Raise(target_window))
    );
    assert!(f.core.follow_session_link(target, ClickOrigin::Pane(f.session), None));
    assert!(f.core.take_window_requests().is_empty());
}

#[test]
fn session_links_refuse_unknown_targets_and_windows_with_covers() {
    use crate::link_policy::ClickOrigin;
    let mut f = Fixture::new();
    let window = f.core.library_mut().new_window(None);
    let target = f.core.library().store(window).unwrap().selected_session_id().unwrap();
    f.core.take_frontmost(f.window);
    let origin = ClickOrigin::Pane(f.session);
    assert!(!f.core.follow_session_link(Uuid::new_v4(), origin, None));
    f.core.set_zoom_target(
        window,
        Some(crate::zoom::SurfaceId {
            session: target,
            surface: crate::zoom::ZoomSurface::Primary,
        }),
    );
    assert!(!f.core.follow_session_link(target, origin, None));
    f.core.set_zoom_target(window, None);
    f.core.toggle_dashboard(window);
    assert!(!f.core.follow_session_link(target, origin, None));
    f.core.toggle_dashboard(window);
    f.core
        .modals
        .open_pick(
            window,
            crate::modal::PendingPick {
                id: "session-link".into(),
                items: Vec::new(),
                prompt: None,
                query: None,
                allow_custom: false,
                selection: None,
            },
        )
        .unwrap();
    assert!(!f.core.follow_session_link(target, origin, None));
    f.core.resolve_pick(
        window,
        "session-link",
        ngterm_proto::ControlPickResult::outcome(ngterm_proto::ControlPickOutcome::Cancelled),
    );
    assert_eq!(f.core.library().active_window_id(), Some(f.window));
    f.core.library_mut().close_window(window);
    assert!(!f.core.follow_session_link(target, origin, None));
}

#[test]
fn a_session_link_from_another_app_selects_its_row_and_raises_even_the_active_window() {
    let mut f = Fixture::new();
    let target_window = f.core.library_mut().new_window(None);
    let store = f.core.library_mut().store_mut(target_window).unwrap();
    let workspace = store.current_workspace_id().unwrap();
    let target = store
        .add_session(workspace, crate::model::NewSession::at_cwd("/tmp"))
        .unwrap();
    store.select_session(None);
    f.core.take_frontmost(f.window);
    f.core.take_window_requests();
    assert_eq!(
        f.core.open_session_link(target, |window| window != target_window),
        SessionLinkOpen::Waiting,
        "the row's window is not shown yet"
    );
    assert_eq!(f.core.library().active_window_id(), Some(f.window));
    assert_eq!(f.core.open_session_link(target, |_| true), SessionLinkOpen::Selected);
    assert_eq!(f.core.library().active_window_id(), Some(target_window));
    assert_eq!(
        f.core.library().store(target_window).unwrap().selected_session_id(),
        Some(target)
    );
    assert!(f.core.pane_focus_requested(target));
    assert!(
        f.core
            .take_window_requests()
            .contains(&crate::WindowRequest::Raise(target_window))
    );
    assert_eq!(f.core.open_session_link(target, |_| true), SessionLinkOpen::Selected);
    assert!(
        f.core
            .take_window_requests()
            .contains(&crate::WindowRequest::Raise(target_window)),
        "the active window is raised too: it may be minimized"
    );
}

#[test]
fn a_session_link_from_another_app_waits_for_an_unknown_row_and_refuses_gates_and_duplicates() {
    let mut f = Fixture::new();
    assert_eq!(
        f.core.open_session_link(Uuid::new_v4(), |_| true),
        SessionLinkOpen::Waiting
    );
    let window = f.core.library_mut().new_window(None);
    let target = f.core.library().store(window).unwrap().selected_session_id().unwrap();
    f.core.take_frontmost(f.window);
    f.core.toggle_dashboard(window);
    assert_eq!(f.core.open_session_link(target, |_| true), SessionLinkOpen::Refused);
    f.core.toggle_dashboard(window);
    assert_eq!(f.core.library().active_window_id(), Some(f.window));

    let copy_id = Uuid::new_v4();
    let snapshot = f.core.library().store(window).unwrap().snapshot();
    let mut copy = f.core.library().blank_store();
    copy.restore(&snapshot, false);
    f.core.library_mut().insert_window(crate::model::WindowInfo {
        id: copy_id,
        name: "copy".into(),
    });
    f.core.library_mut().open_window(copy_id, copy);
    assert!(f.core.library().store(copy_id).unwrap().session(target).is_some());
    assert_eq!(f.core.open_session_link(target, |_| true), SessionLinkOpen::Refused);
    assert_eq!(f.core.library().active_window_id(), Some(f.window));
}

#[test]
fn a_hovered_session_link_is_named_by_the_session_it_selects() {
    let mut f = Fixture::new();
    f.install(StatusPane::Left);
    f.install(StatusPane::Scratch);
    let workspace = f.workspace;
    let target = f
        .store_mut()
        .add_session(workspace, crate::model::NewSession::at_cwd("/tmp/build-dir"))
        .unwrap();
    f.store_mut().session_mut(target).unwrap().custom_name = Some("build".to_owned());
    let link = format!("ngterm://session/{target}");
    let session = f.session;

    for token in ["Left", "Scratch"] {
        assert_eq!(
            f.core.session_link_name(&link, session, token).as_deref(),
            Some("build"),
            "{token}"
        );
    }
    assert_eq!(
        f.core.session_link_name(&link, session, "Right"),
        None,
        "a pane with no terminal"
    );
    assert_eq!(f.core.session_link_name(&link, Uuid::new_v4(), "Left"), None);
    assert_eq!(
        f.core
            .session_link_name(&format!("ngterm://session/{}", Uuid::new_v4()), session, "Left"),
        None,
        "a link to no open session"
    );
    assert_eq!(f.core.session_link_name("https://example.com/", session, "Left"), None);
    assert_eq!(
        f.core
            .session_link_name(&format!("agterm://session/{target}"), session, "Left"),
        None,
        "agterm's form only in a pane attached from an agterm origin"
    );
}

#[test]
fn a_pane_click_names_its_origin_and_pane() {
    use crate::link_policy::ClickOrigin;
    let mut f = Fixture::new();
    f.install(StatusPane::Left);
    f.install(StatusPane::Scratch);
    let session = f.session;
    let identity = f.store().session(session).unwrap().pane_identity;

    let left = f.core.pane_click(session, "Left").unwrap();
    assert_eq!((left.origin, left.pane), (ClickOrigin::Pane(session), Some(identity)));
    assert!(!left.scratch && !left.runs_remotely);
    let scratch = f.core.pane_click(session, "Scratch").unwrap();
    assert_eq!((scratch.origin, scratch.pane), (ClickOrigin::Scratch(session), None));
    assert!(scratch.scratch && !scratch.runs_remotely);
    assert_eq!(f.core.pane_click(session, ""), None);
}
