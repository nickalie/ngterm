//! The app menu's model (titles, chords, enablement, the live parts, Help and the app's items), what its items run
//! through the core, and the `keymap.list` read-back.

use ngterm_core::keymap::{BuiltinAction, KeymapOs, parse_keymap};
use ngterm_core::menu_lists::MenuListAction;
use ngterm_core::model::{SidebarMode, WindowLibrary};
use ngterm_core::palette_catalog::{PaletteCommand, PaletteContext, PaletteFacts};
use ngterm_core::persist::AppSettings;
use ngterm_core::{Core, CoreConfig, CoreState};
use uuid::Uuid;

use super::*;

fn core_with(library: WindowLibrary) -> (Core, Uuid) {
    let window = library.active_window_id().unwrap();
    let core = Core::new(
        CoreConfig {
            app: ngterm_proto::AppIdentity::from_recorded("0.1.0", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            settings: AppSettings::default(),
            persistence: None,
        },
    );
    (core, window)
}

fn seeded() -> (Core, Uuid) {
    core_with(WindowLibrary::seeded("/home/u"))
}

/// Every title of `entries` and their submenus, in order, a submenu's title before its entries.
fn titles(entries: &[Entry], into: &mut Vec<String>) {
    for entry in entries {
        match entry {
            Entry::Item(item) => into.push(item.title.clone()),
            Entry::Submenu { title, entries } => {
                into.push(title.clone());
                titles(entries, into);
            }
            Entry::Label(label) => into.push(label.clone()),
            Entry::Separator => {}
        }
    }
}

fn all_titles(menu: &AppMenu) -> Vec<String> {
    let mut all = Vec::new();
    for (title, entries) in &menu.menus {
        all.push(title.clone());
        titles(entries, &mut all);
    }
    all.extend(menu.app.iter().map(|item| item.title.clone()));
    all
}

fn find<'a>(menu: &'a AppMenu, id: &str) -> &'a MenuItem {
    menu.items()
        .into_iter()
        .map(|(_, item)| item)
        .find(|item| item.id == id)
        .unwrap_or_else(|| panic!("no item {id}"))
}

#[test]
fn the_menus_come_in_upstreams_order_with_the_app_items_last() {
    let (core, window) = seeded();
    let menu = AppMenu::of(&core, window);
    let tops: Vec<&str> = menu.menus.iter().map(|(title, _)| title.as_str()).collect();
    assert_eq!(tops, ["File", "View", "Navigate", "Help"]);
    let app: Vec<&str> = menu.app.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(app, ["Settings…", "Quit"]);
    assert_eq!(find(&menu, "settings").action, MenuAction::App(AppAction::Settings));
    assert_eq!(find(&menu, "quit").action, MenuAction::App(AppAction::Quit));
}

#[test]
fn reset_live_sessions_sits_between_settings_and_quit_only_while_live_runs() {
    let (core, window) = seeded();
    assert!(
        AppMenu::of(&core, window)
            .items()
            .iter()
            .all(|(_, item)| item.id != RESET_LIVE_SESSIONS),
        "outside Live"
    );
    let dir = tempfile::tempdir().unwrap();
    let core = crate::live_runtime::tests::live_core(dir.path());
    let window = core.library().active_window_id().unwrap();
    let menu = AppMenu::of(&core, window);
    let app: Vec<&str> = menu.app.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(app, ["Settings…", "Reset Live Sessions…", "Quit"]);
    let item = find(&menu, RESET_LIVE_SESSIONS);
    assert_eq!(item.action, MenuAction::App(AppAction::ResetLiveSessions));
    assert!(item.enabled);
    assert_eq!(item.chord, None, "no keymap action runs it");
}

#[test]
fn every_built_in_action_has_a_menu_item() {
    let items: Vec<Item> = MENUS
        .iter()
        .flat_map(|(_, sections)| sections.iter().flat_map(|section| section.iter().copied()))
        .collect();
    for action in BuiltinAction::all() {
        assert!(
            items.iter().any(|item| item.builtin() == Some(action)),
            "{} has no menu item",
            action.name()
        );
    }
}

#[test]
fn file_carries_edit_keymap_and_hooks_beside_their_reloads() {
    let (core, window) = seeded();
    let all = all_titles(&AppMenu::of(&core, window));
    let position = |label: &str| {
        all.iter()
            .position(|item| item == label)
            .unwrap_or_else(|| panic!("{label} missing: {all:?}"))
    };
    assert_eq!(position("Reload Keymap"), position("Edit Keymap…") + 1);
    assert_eq!(position("Reload Hooks"), position("Edit Hooks…") + 1);
    assert!(position("Edit ghostty.conf…") < position("View"));
    // remotes.conf is watched, so it has no Reload item
    assert_eq!(position("Edit Remotes…"), position("Reload Config") + 1);
    assert_eq!(position("Attach Remote Attention…"), position("Attach Remote…") + 1);
    let edit = find(&AppMenu::of(&core, window), PaletteCommand::EditKeymap.id()).clone();
    assert!(edit.enabled);
    assert_eq!(edit.action, MenuAction::Command(Item::Row(PaletteCommand::EditKeymap)));
}

#[test]
fn the_remote_items_wait_for_a_host_and_edit_remotes_does_not() {
    let (mut core, window) = seeded();
    let dir = tempfile::tempdir().unwrap();
    let directory = dir.path().to_string_lossy().into_owned();
    core.update_settings(|settings| settings.config_directory = Some(directory));
    core.load_remotes_at_launch();
    let enabled = |core: &Core| {
        let menu = AppMenu::of(core, window);
        [
            PaletteCommand::AttachRemote,
            PaletteCommand::AttachRemoteAttention,
            PaletteCommand::EditRemotes,
        ]
        .map(|command| find(&menu, command.id()).enabled)
    };
    assert_eq!(enabled(&core), [false, false, true]);
    std::fs::write(dir.path().join("remotes.conf"), "studio\n").unwrap();
    core.refresh_remotes(false);
    assert_eq!(enabled(&core), [true, true, true]);
}

#[test]
fn file_carries_the_live_lists_and_help_the_docs_installers_and_about() {
    let mut library = WindowLibrary::seeded("/home/u");
    let closed = library.new_window(Some("work"));
    library.close_window(closed);
    let (core, window) = core_with(library);
    let menu = AppMenu::of(&core, window);
    let all = all_titles(&menu);
    let position = |label: &str| {
        all.iter()
            .position(|item| item == label)
            .unwrap_or_else(|| panic!("{label} missing: {all:?}"))
    };
    assert_eq!(position("Open Window"), position("New Window") + 1);
    assert_eq!(
        position("work"),
        position("Open Window") + 2,
        "the seeded window, then the closed one"
    );
    assert!(position("Open Recent") < position("No Recent Items"));
    assert_eq!(position("New Companion"), position("Duplicate Session") + 1);
    assert_eq!(position("Duplicate as Companion"), position("New Companion") + 1);
    assert_eq!(position("Reveal in Files"), position("Convert to Companion") + 1);
    assert!(position("Help") < position("Developer Documentation…"));
    assert!(position("Developer Documentation…") < position("Install Command Line Tool…"));
    assert!(position("Install Agent Status Hooks…") < position("Install Agent Skill…"));
    assert!(position("Install Agent Skill…") < position("About Ngterm"));
    let work = find(&menu, &format!("window-{closed}"));
    assert!(!work.checked && work.enabled, "a closed window is listed unchecked");
    assert_eq!(work.action, MenuAction::List(MenuListAction::OpenWindow(closed)));
    assert!(
        find(&menu, &format!("window-{window}")).checked,
        "the open one is checked"
    );
    assert!(!find(&menu, "no-recent").enabled, "No Recent Items is inert");
}

#[test]
fn a_closed_session_is_listed_under_open_recent_with_clear_menu() {
    let (mut core, window) = seeded();
    let response = core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Session(ngterm_proto::command::SessionCmd::New),
        target: None,
        args: Some(ngterm_proto::Args {
            name: Some("doomed".to_owned()),
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    let id = response.result.unwrap()["id"].as_str().unwrap().to_owned();
    let closed = core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Session(ngterm_proto::command::SessionCmd::Close),
        target: Some(id),
        args: None,
    });
    assert!(closed.ok, "{closed:?}");
    let _ = core.commit();
    let menu = AppMenu::of(&core, window);
    let all = all_titles(&menu);
    let sessions = all
        .iter()
        .position(|label| label == "Sessions")
        .expect("a Sessions heading");
    assert!(all[sessions + 1].starts_with("doomed"), "{all:?}");
    assert!(all.iter().any(|label| label == "Clear Menu"));
    assert!(!all.iter().any(|label| label == "No Recent Items"));
}

#[test]
fn the_toggles_name_what_they_will_do() {
    let item = Item::Row(PaletteCommand::FocusWorkspace);
    let context = PaletteContext::default();
    assert_eq!(item.title(context, Toggles::default()), "Focus Workspace");
    let sole = Toggles {
        sole_focus: true,
        ..Toggles::default()
    };
    assert_eq!(item.title(context, sole), "Unfocus Workspace");
    let root = PaletteContext::new(PaletteFacts::ACTIVE_WORKSPACE_IS_ROOT);
    assert_eq!(item.title(root, Toggles::default()), "Focus Top-Level Sessions");
    assert_eq!(item.title(root, sole), "Unfocus Top-Level Sessions");
    let (core, window) = seeded();
    let menu = AppMenu::of(&core, window);
    assert_eq!(find(&menu, PaletteCommand::ToggleSidebar.id()).title, "Hide Sidebar");
    assert_eq!(find(&menu, PaletteCommand::ToggleScratch.id()).title, "Show Scratch");
    assert_eq!(find(&menu, PaletteCommand::ResetFontSize.id()).title, "Actual Size");
}

/// Upstream's View ▸ Hide Overlays row: after Toggle Scratch, named for what it will do, enabled through the palette.
#[test]
fn the_overlays_row_names_what_it_will_do_and_needs_an_overlay() {
    let (mut core, window) = seeded();
    let menu = AppMenu::of(&core, window);
    let row = find(&menu, PaletteCommand::ToggleOverlay.id());
    assert_eq!((row.title.as_str(), row.enabled), ("Show Overlays", false));
    let all = all_titles(&menu);
    let position = |label: &str| all.iter().position(|title| title == label);
    assert_eq!(position("Show Overlays"), position("Show Scratch").map(|at| at + 1));

    let store = core.library_mut().store_mut(window).unwrap();
    let session = store.active_session().unwrap().id();
    let program = ngterm_core::model::OverlayProgram {
        command: "less".to_owned(),
        ..ngterm_core::model::OverlayProgram::default()
    };
    assert!(store.open_overlay(session, program));
    let row = find(&AppMenu::of(&core, window), PaletteCommand::ToggleOverlay.id()).clone();
    assert_eq!((row.title.as_str(), row.enabled), ("Hide Overlays", true));
    let store = core.library_mut().store_mut(window).unwrap();
    store.set_overlays_hidden(session, None, true).unwrap();
    let row = find(&AppMenu::of(&core, window), PaletteCommand::ToggleOverlay.id()).clone();
    assert_eq!((row.title.as_str(), row.enabled), ("Show Overlays", true));
}

#[test]
fn items_carry_their_live_chords_and_reopen_carries_none() {
    let (mut core, window) = seeded();
    let (keymap, _) = parse_keymap("", &core.keymap_defaults());
    let expected = keymap.equivalent(BuiltinAction::NewSession).cloned();
    assert!(expected.is_some(), "new session has a default chord");
    let menu = AppMenu::of(&core, window);
    assert_eq!(find(&menu, PaletteCommand::NewSession.id()).chord, expected);
    assert_eq!(find(&menu, PaletteCommand::UndoClose.id()).chord, None);
    // a keymap override shows at once
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(
        dir.path().join("config/keymap.conf"),
        "map ctrl+shift+f12 new_session\n",
    )
    .unwrap();
    let env = ngterm_core::paths::MapEnv::new().with("NGTERM_STATE_DIR", dir.path().as_os_str());
    core.set_config_locator(ngterm_core::paths::ConfigLocator::capture(&env));
    core.reload_keymap();
    let menu = AppMenu::of(&core, window);
    let chord = find(&menu, PaletteCommand::NewSession.id()).chord.clone().unwrap();
    assert_eq!(chord.display_string(), "ctrl+shift+f12");
}

/// Upstream's menu shortcuts on macOS (`BuiltinAction.defaultChord` through `equivalent(for:)`), this build's
/// Ctrl+Shift chords on Linux and Windows.
#[test]
fn the_menu_shows_the_chords_of_the_os_table() {
    let rows = [
        (PaletteCommand::NewSession, "cmd+n", "ctrl+shift+t"),
        (PaletteCommand::NewWorkspace, "cmd+shift+n", "ctrl+shift+w"),
        (PaletteCommand::CloseSession, "cmd+w", "ctrl+shift+q"),
        (
            PaletteCommand::ToggleTerminalZoom,
            "cmd+shift+return",
            "ctrl+shift+return",
        ),
        (PaletteCommand::ToggleSidebar, "ctrl+cmd+s", "ctrl+shift+s"),
        (PaletteCommand::PreviousSession, "cmd+opt+up", "ctrl+shift+up"),
    ];
    for os in [KeymapOs::MacOs, KeymapOs::Linux, KeymapOs::Windows] {
        let (mut core, window) = seeded();
        core.set_keymap_os(os);
        let menu = AppMenu::of(&core, window);
        for (command, macos, other) in rows {
            let want = if os == KeymapOs::MacOs { macos } else { other };
            let shown = find(&menu, command.id()).chord.as_ref().map(Chord::display_string);
            assert_eq!(shown.as_deref(), Some(want), "{os:?} {}", command.id());
        }
    }
}

#[test]
fn the_keymap_read_back_lists_the_keyed_items_with_their_menu() {
    let (core, window) = seeded();
    let listed = AppMenu::of(&core, window).keymap_items();
    assert!(!listed.is_empty());
    let new_session = listed
        .iter()
        .find(|item| item.selector.as_deref() == Some("menu.menu-newSession"))
        .expect("New Session is keyed");
    assert_eq!(new_session.menu, "File");
    assert_eq!(new_session.title, "New Session");
    assert_eq!(new_session.enabled, None, "enabled reads as absent");
    // every listed item reads its enablement off the menu, a disabled one as false
    let menu = AppMenu::of(&core, window);
    for item in &listed {
        let id = item.selector.as_deref().unwrap().strip_prefix("menu.menu-").unwrap();
        assert_eq!(item.enabled, (!find(&menu, id).enabled).then_some(false), "{id}");
    }
    assert!(
        listed.iter().any(|item| item.enabled == Some(false)),
        "one window and no split leave keyed items disabled: {listed:?}"
    );
    assert!(
        listed
            .iter()
            .all(|item| !item.menu.is_empty() && !item.chord.is_empty())
    );
}

#[test]
fn delete_window_disables_with_the_last_window_and_a_cover_disables_the_rest() {
    let (mut core, window) = seeded();
    let menu = AppMenu::of(&core, window);
    assert!(
        !find(&menu, BuiltinAction::DeleteWindow.name()).enabled,
        "one window is always kept"
    );
    let response = core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Dashboard,
        target: None,
        args: Some(ngterm_proto::Args {
            mru: Some(true),
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    let menu = AppMenu::of(&core, window);
    assert!(
        !find(&menu, PaletteCommand::NewSession.id()).enabled,
        "the grid covers the window"
    );
    assert!(
        find(&menu, PaletteCommand::Dashboard.id()).enabled,
        "its own escape hatch"
    );
    assert!(
        !find(&menu, &format!("window-{window}")).enabled,
        "Open Window stands down under a cover"
    );
}

#[test]
fn the_dashboard_item_disables_while_the_flagged_view_is_empty() {
    let (mut core, window) = seeded();
    let id = PaletteCommand::Dashboard.id();
    assert!(find(&AppMenu::of(&core, window), id).enabled);
    let store = core.library_mut().store_mut(window).unwrap();
    store.set_sidebar_mode(SidebarMode::Flagged);
    assert!(!find(&AppMenu::of(&core, window), id).enabled);
    let store = core.library_mut().store_mut(window).unwrap();
    let session = store.sessions().next().unwrap().id();
    store.set_flag(true, session);
    assert!(find(&AppMenu::of(&core, window), id).enabled);
}

#[test]
fn a_chosen_item_runs_through_the_core_in_its_window() {
    let (core, window) = seeded();
    let mut state = AppState::new(core);
    let before = state.core.library().store(window).unwrap().sessions().count();
    state.menu_activated(window, Item::Row(PaletteCommand::NewSession));
    assert_eq!(
        state.core.library().store(window).unwrap().sessions().count(),
        before + 1
    );
    // a built-in with a frontend half leaves it to the landing
    state.menu_activated(window, Item::Builtin(BuiltinAction::RenameWindow));
    let work = state.take_frontend_work();
    assert_eq!(work.actions.len(), 1, "{:?}", work.actions);
    // a live entry: Open Window raises the open one
    state.menu_list_activated(window, MenuListAction::OpenWindow(window));
    assert!(state.core.library().is_open(window));
}

#[test]
fn file_new_top_level_session_follows_new_session_and_lands_selected_in_the_root() {
    let (core, window) = seeded();
    let menu = AppMenu::of(&core, window);
    let mut all = Vec::new();
    titles(&menu.menus[0].1, &mut all);
    let at = all.iter().position(|title| title == "New Session").unwrap();
    assert_eq!(all[at + 1], "New Top-Level Session");
    let item = find(&menu, PaletteCommand::NewRootSession.id());
    assert!(item.enabled);
    assert_eq!(item.chord, None, "keyless");

    let mut state = AppState::new(core);
    state.menu_activated(window, Item::Row(PaletteCommand::NewRootSession));
    let store = state.core.library().store(window).unwrap();
    let root = store.root_workspace().unwrap();
    assert_eq!(root.sessions.len(), 1);
    assert_eq!(store.selected_session_id(), Some(root.sessions[0].id()));
    assert!(store.is_current_workspace_root());
    let menu = AppMenu::of(&state.core, window);
    assert_eq!(
        find(&menu, PaletteCommand::FocusWorkspace.id()).title,
        "Focus Top-Level Sessions"
    );
    assert_eq!(
        find(&menu, PaletteCommand::AddWorkspaceToFocus.id()).title,
        "Add Top-Level Sessions to Focus"
    );
    for command in [PaletteCommand::RenameWorkspace, PaletteCommand::DeleteWorkspace] {
        assert!(!find(&menu, command.id()).enabled, "{command:?} refuses the root");
    }
}

#[test]
fn reveal_in_files_reaches_the_frontend() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_str().unwrap();
    let (core, window) = core_with(WindowLibrary::seeded(home));
    let mut state = AppState::new(core);
    assert!(state.core.can_reveal_active_session(window));
    state.menu_list_activated(window, MenuListAction::RevealSession);
    let work = state.take_frontend_work();
    assert_eq!(work.reveals, [dir.path().to_path_buf()]);
}

#[test]
fn about_names_the_build_and_links_the_website() {
    let alert = about();
    assert_eq!(alert.heading, "Ngterm");
    assert!(
        alert
            .body
            .starts_with(&format!("Version {}", env!("CARGO_PKG_VERSION")))
    );
    assert_eq!(alert.default_button(), Some(0));
    assert_eq!(alert.buttons[ABOUT_WEBSITE].id.as_deref(), Some("about-website"));
}

#[test]
fn an_items_title_is_the_label_its_menu_item_is_named_after() {
    use gpui_kit::{Element as _, Role, accesskit::Node};
    let title = item_title("app-menu-item-find", &SharedString::from("Find…"));
    assert_eq!(title.a11y_role(), Some(Role::Label));
    let mut node = Node::new(Role::Label);
    title.write_a11y_info(&mut node);
    // a label's text is its value (AccessKit's `label_comes_from_value`)
    assert_eq!(node.value(), Some("Find…"));
}

/// Upstream's companion section of the Session menu: New Companion through Convert to Companion between separators.
#[test]
fn the_companion_items_sit_in_their_own_file_menu_section() {
    let (core, window) = seeded();
    let menu = AppMenu::of(&core, window);
    let file = &menu.menus.iter().find(|(title, _)| title == "File").unwrap().1;
    let position = |label: &str| {
        file.iter()
            .position(|entry| matches!(entry, Entry::Item(item) if item.title == label))
            .unwrap_or_else(|| panic!("{label} missing"))
    };
    let (first, last) = (position("New Companion"), position("Convert to Companion"));
    assert!(matches!(file[first - 1], Entry::Separator));
    assert_eq!(last, first + 2);
    assert!(matches!(file[last + 1], Entry::Separator));
    // Reveal in Files opens the next section, before Close Session
    assert_eq!(position("Close Session"), position("Reveal in Files") + 1);
}

#[test]
fn open_recent_lists_the_attached_rows_under_remote_sessions_after_the_local_entries() {
    let entry = |title: &str| ngterm_core::menu_lists::RecentEntry {
        id: Uuid::new_v4(),
        title: title.to_owned(),
    };
    let remote = entry("build - box");
    let recent = RecentEntries {
        sessions: vec![entry("shell - work")],
        workspaces: Vec::new(),
        remote: vec![remote.clone()],
    };
    let entries = recent_menu(&recent, true);
    let mut all = Vec::new();
    titles(&entries, &mut all);
    assert_eq!(
        all,
        [
            "Sessions",
            "shell - work",
            "Remote Sessions",
            "build - box",
            "Clear Menu"
        ]
    );
    let chosen = entries.iter().find_map(|entry| match entry {
        Entry::Item(item) if item.title == "build - box" => Some(item.action),
        _ => None,
    });
    assert_eq!(chosen, Some(MenuAction::List(MenuListAction::OpenRecent(remote.id))));
}
