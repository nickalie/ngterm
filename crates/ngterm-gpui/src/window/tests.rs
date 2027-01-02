//! The window shell: its title (ported from the GTK build's `window.rs` tests), the state `window.list` reads, and the
//! shell over a deck in GPUI's test window.

use gpui_kit::{TestAppContext, VisualTestContext, px, size};
use ngterm_core::app_actions::FrontendAction;
use ngterm_core::model::WindowLibrary;
use ngterm_core::{CoreConfig, CoreState};
use ngterm_proto::AppIdentity;
use ngterm_proto::command::WindowCmd;

use super::*;
use crate::chrome::button::tests::{press_id, press_node};
use crate::deck::DeckEnv;
use crate::pane::PaneContext;
use crate::settings::keyboard::tests::{key_down, key_up, press as settings_press, ring as settings_ring};
use crate::terminal::TerminalConfig;

#[test]
fn the_custom_header_owns_the_titlebar_drag_region() {
    let options = custom_header_options();
    assert!(
        options.app_owns_titlebar_drag,
        "AppKit must leave dragging to the app's held-press handler"
    );
    assert!(matches!(
        options.window_decorations,
        Some(gpui_kit::WindowDecorations::Client)
    ));
    assert!(
        options.titlebar.is_some(),
        "the custom header still supplies the window title"
    );
}

#[test]
fn the_title_is_the_active_session_then_the_custom_window_name() {
    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    assert_eq!(window_title(&library, Some(window)), "u");
    library.rename_window(window, "work");
    assert_eq!(window_title(&library, Some(window)), "u — work");
    library.store_mut(window).unwrap().select_session(None);
    assert_eq!(window_title(&library, Some(window)), "Ngterm — work");
    assert_eq!(window_title(&library, None), "Ngterm");
}

#[test]
fn the_dashboard_title_names_a_custom_window() {
    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    assert_eq!(dashboard_title(&library, window), "Dashboard");
    library.rename_window(window, "work");
    assert_eq!(dashboard_title(&library, window), "Dashboard — work");
}

#[test]
fn maximized_is_zoomed_only_outside_full_screen_and_minimized_is_reported_as_read() {
    let display = Some(WindowSize {
        width: 1280,
        height: 800,
    });
    let maximized = Painted {
        fullscreen: false,
        maximized: true,
    };
    assert_eq!(
        maximized.state(display, None),
        WindowState {
            fullscreen: false,
            zoomed: true,
            minimized: None,
            display,
        }
    );
    assert_eq!(
        maximized.state(display, Some(true)).minimized,
        Some(true),
        "X11 reads it back"
    );
    let both = Painted {
        fullscreen: true,
        maximized: true,
    };
    assert!(both.state(None, None).fullscreen && !both.state(None, None).zoomed);
    assert_eq!(Painted::default().state(None, None).display, None);
}

/// The GTK build's `reported_minimized` tests.
#[test]
fn a_pending_minimize_is_reported_until_the_read_back_confirms_it() {
    assert_eq!(
        reported_minimized(Some(false), Some(true)),
        (Some(true), true),
        "iconify not confirmed yet"
    );
    assert_eq!(
        reported_minimized(Some(true), Some(false)),
        (Some(false), true),
        "restore not confirmed yet"
    );
    assert_eq!(
        reported_minimized(Some(true), Some(true)),
        (Some(true), false),
        "confirmed"
    );
    assert_eq!(reported_minimized(Some(false), None), (Some(false), false));
    assert_eq!(
        reported_minimized(None, Some(true)),
        (None, false),
        "no read-back (Wayland)"
    );
}

#[test]
fn a_raise_the_window_manager_does_not_answer_leaves_no_mark_on_the_users_later_activation() {
    let mut library = WindowLibrary::seeded("/home/u");
    let first = library.active_window_id().unwrap();
    let second = library.new_window(None);
    let mut state = AppState::new(core(library));
    let (first_mark, second_mark) = (RaiseMark::default(), RaiseMark::default());
    // `window.select` raises the first window while it holds the keyboard: no activation answers it
    state.window_activated(first, None);
    let select = crate::keymap_actions::window_request(WindowCmd::Select, first, None);
    assert!(state.core.dispatch(&select).ok);
    first_mark.raised(true, state.core.frontmost_takes(), Instant::now());
    // `window.go` raises the second, which the window manager activates, and the first loses the keyboard
    let go = crate::keymap_actions::window_request(WindowCmd::Select, second, None);
    assert!(state.core.dispatch(&go).ok);
    second_mark.raised(false, state.core.frontmost_takes(), Instant::now());
    let answer = second_mark.activated();
    assert!(matches!(answer, Some(FirstFocus::Raised { .. })), "{answer:?}");
    state.window_activated(second, answer);
    first_mark.deactivated();
    assert_eq!(state.core.library().frontmost_window_id, Some(second));
    // the user clicks the first window within the grace: their activation counts
    let user = first_mark.activated();
    assert_eq!(user, None);
    state.window_activated(first, user);
    assert_eq!(state.key_window(), Some(first));
    assert_eq!(state.core.library().frontmost_window_id, Some(first));
    // a raise the window manager declined (the window lost the keyboard instead) leaves no mark either
    second_mark.raised(false, state.core.frontmost_takes(), Instant::now());
    second_mark.deactivated();
    assert_eq!(second_mark.activated(), None);
    // an answer counts only within the grace
    second_mark.raised(false, 7, Instant::now().checked_sub(RAISE_ANSWER_GRACE).unwrap());
    assert_eq!(second_mark.activated(), None);
    second_mark.raised(false, 7, Instant::now());
    assert_eq!(second_mark.activated(), Some(FirstFocus::Raised { frontmost_takes: 7 }));
    assert_eq!(second_mark.activated(), None, "the mark goes with the activation");
}

fn core(library: WindowLibrary) -> Core {
    Core::new(
        CoreConfig {
            app: AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            ..CoreState::default()
        },
    )
}

#[test]
fn the_terminal_area_starts_past_a_shown_sidebar() {
    let library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let mut core = core(library);
    let width = core.library().store(window).unwrap().sidebar().width;
    assert!((terminal_area_inset(&core, window) - (width + 1.0)).abs() < f64::EPSILON);
    core.library_mut().store_mut(window).unwrap().set_sidebar_visible(false);
    assert!(terminal_area_inset(&core, window).abs() < f64::EPSILON);
}

#[gpui_kit::test]
fn the_shell_titles_its_window_and_keeps_its_modal_layers_in_order(cx: &mut TestAppContext) {
    // the sidebar's and the title bar's dropdown menus are gpui-kit's, which read its theme
    cx.update(gpui_kit::init);
    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    library.rename_window(window, "work");
    let mut core = core(library);
    let state_dir = tempfile::tempdir().unwrap();
    let launcher: crate::pane::Launcher = Rc::new(|_: &ngterm_term::Launch| -> crate::terminal::Spawn {
        Box::new(|_| Err(ngterm_term::PaneError::Closed))
    });
    let env = Rc::new(DeckEnv::new(
        PaneContext {
            socket: "/tmp/ngterm-test.sock".to_owned(),
            program_version: "1.2.3".to_owned(),
        },
        launcher,
        TerminalConfig::default(),
        crate::state::detached_poster(),
        crate::deck::Watermarks {
            state_dir: state_dir.path().to_path_buf(),
            config_with: Rc::new(|_: &str| TerminalConfig::default()),
        },
    ));
    let poster = env.poster.clone();
    let keys = poster.clone();
    let (view, cx) = cx.add_window_view(move |root, cx| {
        let deck = cx.new(|_| Deck::new(window, env));
        WindowView::new(window, deck, poster, 0, root, cx)
    });
    cx.simulate_resize(size(px(640.), px(480.)));
    let _ = view.update_in(cx, |view, window, cx| view.sync(&mut core, window, cx));
    cx.run_until_parked();
    // the title bar, its hairline along its bottom edge, spans the window over the sidebar's column too
    let bar = cx.debug_bounds("titlebar").expect("the title bar is laid out");
    let sidebar = cx.debug_bounds("sidebar").expect("the sidebar shows");
    assert_eq!((bar.left(), bar.size.width), (px(0.), px(640.)));
    assert!(sidebar.left() >= bar.left() && sidebar.right() <= bar.right());
    assert!(sidebar.top() >= bar.bottom(), "the sidebar starts under the hairline");
    view.read_with(cx, |view, _| {
        assert_eq!(view.title(), "u — work");
        assert!(!view.has_layer(Layer::Ask));
    });
    rapid_title_changes_coalesce_into_one_trailing_write(cx, &view, &mut core, window);
    let session = view.read_with(cx, |view, cx| view.deck().read(cx).shown());
    assert!(session.is_some(), "the deck shows the selected session");
    let (ask, picker) = (cx.new(|_| Blank).into(), cx.new(|_| Blank).into());
    view.update(cx, |view, cx| {
        view.set_layer(Layer::Picker, Some(picker), cx);
        view.set_layer(Layer::Ask, Some(ask), cx);
    });
    view.read_with(cx, |view, _| {
        let order: Vec<Layer> = view.layers.iter().map(|(layer, _)| *layer).collect();
        assert_eq!(
            order,
            [Layer::Search, Layer::Ask, Layer::Picker, Layer::Switcher],
            "back to front, whatever the attach order (the search bar and the switcher for good)"
        );
    });
    view.update(cx, |view, cx| view.set_layer(Layer::Ask, None, cx));
    view.read_with(cx, |view, _| {
        assert!(!view.has_layer(Layer::Ask) && view.has_layer(Layer::Picker));
    });

    // the key monitor watches the window while it is open
    let handle = cx.update(|root, _| root.window_handle());
    let origin = crate::keymap_dispatch::KeyOrigin::Window(window);
    assert_eq!(crate::keymap_dispatch::window_of(origin), Some(handle));
    assert!(crate::keymap_dispatch::holds_keyboard(Some(handle)));
    assert!(!crate::keymap_dispatch::holds_keyboard(None));

    let workspace = core.library().store(window).unwrap().workspaces()[0].id();
    keymap_renames_reach_the_sidebar(cx, &view, &keys, (window, session.unwrap(), workspace));
    view.update_in(cx, |view, root, _| view.close(root));
    assert_eq!(crate::keymap_dispatch::window_of(origin), None);
    assert!(!crate::keymap_dispatch::holds_keyboard(Some(handle)));
}

/// Upstream's `testRapidTitleChangesAreCoalescedIntoOneTrailingWrite` (#817) through the window's sync: the first
/// change after a quiet interval lands at once, later ones wait for one trailing write with the latest title. The
/// interval is an hour of the test executor's clock, so the real time the syncs take never decides it.
fn rapid_title_changes_coalesce_into_one_trailing_write(
    cx: &mut VisualTestContext,
    view: &Entity<WindowView>,
    core: &mut Core,
    window: Uuid,
) {
    let interval = Duration::from_secs(3600);
    view.update(cx, |view, _| {
        view.title = TitleThrottle::new(interval, view.title.written());
    });
    let mut rename = |cx: &mut VisualTestContext, name: &str| {
        core.library_mut().rename_window(window, name);
        let _ = view.update_in(cx, |view, root, cx| view.sync(core, root, cx));
        view.read_with(cx, |view, _| view.title().to_owned())
    };
    assert_eq!(rename(cx, "a"), "u — a", "the first change lands at once");
    assert_eq!(rename(cx, "b"), "u — a", "a change within the interval waits");
    assert_eq!(rename(cx, "work"), "u — a");
    cx.executor().advance_clock(interval);
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.title(), "u — work", "the trailing write carries the latest title");
    });
}

/// The keymap's Rename Session and Rename Workspace reach the window's sidebar, and its field keeps the keys the key
/// monitor sees: editing keys, Enter and Escape. `(window, session, workspace)`: the model window and its rows.
fn keymap_renames_reach_the_sidebar(
    cx: &mut gpui_kit::VisualTestContext,
    view: &Entity<WindowView>,
    keys: &Poster,
    (window, session, workspace): (Uuid, Uuid, Uuid),
) {
    cx.update(|_, cx| crate::keymap_dispatch::init(cx));
    let sidebar = view.read_with(cx, |view, _| view.sidebar().clone());
    let editing = |cx: &mut gpui_kit::VisualTestContext| sidebar.read_with(cx, |sidebar, _| sidebar.editing());
    // from the app, as the landing runs it: the window is not being updated
    let rename = FrontendAction::RenameSession { window, session };
    cx.cx
        .update(|cx| crate::keymap_actions::perform(keys, rename, false, cx));
    cx.run_until_parked();
    assert_eq!(editing(cx), Some(session));
    cx.simulate_keystrokes("o p s backspace");
    let text = sidebar.read_with(cx, Sidebar::edited_text);
    assert_eq!(text.as_deref(), Some("op"));
    cx.simulate_keystrokes("enter");
    assert_eq!(editing(cx), None, "Enter committed");
    let rename = FrontendAction::RenameWorkspace { window, workspace };
    cx.cx
        .update(|cx| crate::keymap_actions::perform(keys, rename, false, cx));
    cx.run_until_parked();
    assert_eq!(editing(cx), Some(workspace));
    cx.simulate_keystrokes("escape");
    assert_eq!(editing(cx), None, "Escape cancelled");
}

/// A layer view that draws nothing.
struct Blank;

impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

// MARK: - dialogs over the window (Task 21)

/// A loop that keeps what is posted for the test to run.
#[derive(Default)]
struct Posted(std::sync::Mutex<Vec<ngterm_host::MainTask<AppState>>>);

impl ngterm_host::MainLoop<AppState> for Posted {
    fn post(&self, task: ngterm_host::MainTask<AppState>) -> Result<(), ngterm_host::MainLoopClosed> {
        self.0.lock().unwrap().push(task);
        Ok(())
    }

    fn post_after(&self, _: Duration, _: ngterm_host::MainTask<AppState>) -> Result<(), ngterm_host::MainLoopClosed> {
        Ok(())
    }
}

/// The bar's double click and maximize button, and the window command, reach the window's own zoom request
/// (`crate::window_zoom`): the second undoes the first while that one still waits to be sent.
#[gpui_kit::test]
fn the_bars_zoom_and_the_window_command_share_the_windows_request(cx: &mut TestAppContext) {
    let s = shell(cx);
    let (view, id) = (s.view.clone(), s.window);
    let bar = view.read_with(s.cx, |view, _| {
        view.zoom.uncommit();
        view.titlebar().clone()
    });
    bar.update(s.cx, |_, cx| cx.emit(TitlebarEvent::ToggleZoom));
    s.cx.run_until_parked();
    assert!(
        !view.read_with(s.cx, |view, _| view.zoom.is_settled()),
        "the bar's zoom is the window's request"
    );
    view.update_in(s.cx, |view, window, cx| {
        view.apply(WindowRequest::ToggleZoom(id), 0, window, cx);
    });
    assert!(
        view.read_with(s.cx, |view, _| view.zoom.is_settled()),
        "toggled back before anything was sent"
    );
    // a window with nothing to restore takes a resize at once
    let asked = ngterm_core::windows::WindowSize {
        width: 640,
        height: 400,
    };
    view.update_in(s.cx, |view, window, cx| {
        view.apply(
            WindowRequest::Resize {
                window: id,
                size: asked,
            },
            0,
            window,
            cx,
        );
        assert_eq!(window.bounds().size, size(px(640.), px(400.)));
    });
}

/// A window over a real core whose posts the test runs, as the app's loop and the windows' sync do.
struct Shell<'a> {
    state: AppState,
    posted: std::sync::Arc<Posted>,
    view: Entity<WindowView>,
    window: Uuid,
    cx: &'a mut gpui_kit::VisualTestContext,
    _state_dir: tempfile::TempDir,
    _end: crate::terminal::QuitAtEnd,
}

/// Workspace "workspace 1" with sessions "u" and "var" (selected); closing a session asks first.
fn shell(cx: &mut TestAppContext) -> Shell<'_> {
    let launcher: crate::pane::Launcher = Rc::new(|_: &ngterm_term::Launch| -> crate::terminal::Spawn {
        Box::new(|_| Err(ngterm_term::PaneError::Closed))
    });
    shell_with(cx, launcher)
}

/// [`shell`] with its terminals launched by `launcher`.
fn shell_with(cx: &mut TestAppContext, launcher: crate::pane::Launcher) -> Shell<'_> {
    cx.update(gpui_kit::init);
    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let var = store
        .add_session(workspace, ngterm_core::model::NewSession::at_cwd("/var"))
        .unwrap();
    store.select_session(Some(var));
    let mut core = Core::new(
        CoreConfig {
            app: AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            settings: ngterm_core::persist::AppSettings {
                confirm_close_session: Some(true),
                close_grace_undo_enabled: Some(false),
                ..ngterm_core::persist::AppSettings::default()
            },
            ..CoreState::default()
        },
    );
    // the tests type the Linux chords
    core.set_keymap_os(ngterm_core::keymap::KeymapOs::Linux);
    let posted = std::sync::Arc::new(Posted::default());
    let weak: Poster = std::sync::Arc::downgrade(&posted) as Poster;
    let mut state = AppState::new(core);
    state.attach(weak.clone());
    let state_dir = tempfile::tempdir().unwrap();
    let env = Rc::new(DeckEnv::new(
        PaneContext {
            socket: "/tmp/ngterm-test.sock".to_owned(),
            program_version: "1.2.3".to_owned(),
        },
        launcher,
        TerminalConfig::default(),
        weak.clone(),
        crate::deck::Watermarks {
            state_dir: state_dir.path().to_path_buf(),
            config_with: Rc::new(|_: &str| TerminalConfig::default()),
        },
    ));
    let end = crate::terminal::QuitAtEnd(cx.clone());
    let (view, cx) = cx.add_window_view(move |root, cx| {
        let deck = cx.new(|_| Deck::new(window, env));
        WindowView::new(window, deck, weak, 0, root, cx)
    });
    cx.simulate_resize(size(px(800.), px(500.)));
    cx.update(|root, _| root.activate_window());
    let mut shell = Shell {
        state,
        posted,
        view,
        window,
        cx,
        _state_dir: state_dir,
        _end: end,
    };
    shell.settle();
    shell
}

impl Shell<'_> {
    /// Runs what was posted, then syncs the window, until nothing more is posted.
    fn settle(&mut self) {
        for _ in 0..12 {
            self.cx.run_until_parked();
            let tasks = std::mem::take(&mut *self.posted.0.lock().unwrap());
            for task in tasks {
                task(&mut self.state);
            }
            let (view, core) = (self.view.clone(), &mut self.state.core);
            let focused = view.update_in(self.cx, |view, window, cx| view.sync(core, window, cx));
            if focused {
                self.state.settle();
            }
            // the landing forgets the pane focus requests the windows rendered (`Windows::land`)
            self.state.core.clear_pane_focus_requests();
            self.cx.run_until_parked();
            if self.posted.0.lock().unwrap().is_empty() {
                return;
            }
        }
    }

    /// Whether the shown terminal holds the window's keyboard.
    fn terminal_focused(&mut self) -> bool {
        let view = self.view.clone();
        self.cx.update(|window, cx| {
            let deck = view.read(cx).deck().read(cx);
            deck.shown_terminal()
                .is_some_and(|pane| pane.focus_handle(cx).is_focused(window))
        })
    }

    fn alert_open(&mut self) -> bool {
        self.cx
            .update(|window, cx| crate::modal::alert_open(window.window_handle(), cx))
    }

    fn session(&self, name: &str) -> Option<Uuid> {
        let store = self.state.core.library().store(self.window)?;
        store
            .sessions()
            .find(|session| session.display_name() == name)
            .map(Session::id)
    }

    /// Opens `var`'s row menu with a right-click and gives back the sidebar that holds it.
    fn open_var_row_menu(&mut self) -> Entity<Sidebar> {
        let row = self.cx.debug_bounds("row:var").expect("the row is laid out").center();
        self.cx
            .simulate_mouse_down(row, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
        self.cx
            .simulate_mouse_up(row, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
        self.cx.run_until_parked();
        let sidebar = self.view.read_with(self.cx, |view, _| view.sidebar().clone());
        assert!(
            sidebar.read_with(self.cx, |sidebar, _| sidebar.menu_open()),
            "the menu holds the keyboard"
        );
        sidebar
    }

    /// Opens `var`'s row menu with a right-click, its Close Session's confirmation, and the menu's dismissal, as a
    /// click on the item runs them.
    fn close_var_from_its_menu(&mut self) {
        let sidebar = self.open_var_row_menu();
        let var = self.session("var").unwrap();
        sidebar.update_in(self.cx, |sidebar, window, cx| {
            sidebar.close_sessions(vec![var], window, cx);
            sidebar.dismiss_menu(cx);
        });
        self.settle();
    }
}

#[gpui_kit::test]
fn a_cancelled_confirmation_from_a_row_menu_gives_the_terminal_the_keyboard_back(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    assert!(s.terminal_focused(), "the shown terminal has the keyboard");
    s.close_var_from_its_menu();
    assert!(s.alert_open(), "Close Session asks first");
    assert!(!s.terminal_focused(), "the alert holds the keyboard");
    // Escape answers with Cancel
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(!s.alert_open());
    assert!(s.session("var").is_some(), "cancelled");
    assert!(s.terminal_focused(), "the terminal has the keyboard back");

    // the keyboard starts on Close, upstream's default: Tab moves it to Cancel
    s.close_var_from_its_menu();
    s.cx.simulate_keystrokes("tab enter");
    s.settle();
    assert!(s.session("var").is_some() && s.terminal_focused());
    // Return closes; the confirmed close moves the keyboard to the next shown terminal
    s.close_var_from_its_menu();
    s.cx.simulate_keystrokes("enter");
    s.settle();
    assert!(s.session("var").is_none(), "confirmed");
    assert!(s.terminal_focused(), "the session shown now has the keyboard");
}

/// Upstream's `windowShouldClose`: the user's close of a window running sessions asks "Close “name”?" over it,
/// once at a time; Escape keeps the window, Return closes it.
#[gpui_kit::test]
fn closing_a_window_with_sessions_asks_over_it_first(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let ask = |s: &mut Shell<'_>| {
        let window = s.window;
        s.state.close_requested(window);
        let closes = s.state.take_frontend_work().window_closes;
        assert_eq!(closes.len(), 1, "{closes:?}");
        let poster = s.state.poster().clone();
        let view = s.view.clone();
        view.update_in(s.cx, |view, root, cx| {
            view.ask_close(&closes[0], poster.clone(), root, cx);
            view.ask_close(&closes[0], poster, root, cx);
        });
        s.cx.run_until_parked();
    };
    ask(&mut s);
    assert!(s.alert_open(), "asked first");
    assert!(s.state.core.library().is_open(s.window), "still open");
    let heading = s.cx.update(|window, cx| {
        crate::modal::front_alert(window.window_handle(), cx).map(|alert| alert.read(cx).spec().heading.clone())
    });
    assert_eq!(heading.as_deref(), Some("Close \u{201c}window 1\u{201d}?"));
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(!s.alert_open(), "one alert, though asked twice");
    assert!(s.state.core.library().is_open(s.window), "kept");
    ask(&mut s);
    s.cx.simulate_keystrokes("enter");
    s.settle();
    assert!(!s.state.core.library().is_open(s.window), "closed");
}

/// Upstream's #743: the sheet's text follows the launch's active restore mode, as the quit alert's does; a Live
/// launch's close claims no ending.
#[gpui_kit::test]
fn the_window_close_sheet_is_worded_for_the_launchs_mode(cx: &mut TestAppContext) {
    use ngterm_core::persist::RestoreMode;
    use ngterm_core::restore::mode::RestoreLaunchDecision;
    let mut s = shell(cx);
    for (mode, body) in [
        (
            RestoreMode::None,
            "This ends 2 running sessions. The window can be reopened from File \u{25b8} Open Window.",
        ),
        (
            RestoreMode::Live,
            "This closes 2 sessions. The window can be reopened from File \u{25b8} Open Window.",
        ),
    ] {
        s.state.core.set_restore_launch(RestoreLaunchDecision::new(mode, None));
        let window = s.window;
        s.state.close_requested(window);
        let closes = s.state.take_frontend_work().window_closes;
        assert_eq!(closes.len(), 1, "{closes:?}");
        assert_eq!(
            (closes[0].sessions, closes[0].mode),
            (2, mode),
            "the shell's two sessions"
        );
        let poster = s.state.poster().clone();
        let view = s.view.clone();
        view.update_in(s.cx, |view, root, cx| view.ask_close(&closes[0], poster, root, cx));
        s.cx.run_until_parked();
        let shown = s.cx.update(|window, cx| {
            crate::modal::front_alert(window.window_handle(), cx).map(|alert| alert.read(cx).spec().body.clone())
        });
        assert_eq!(shown.as_deref(), Some(body), "{mode:?}");
        s.cx.simulate_keystrokes("escape");
        s.settle();
        assert!(s.state.core.library().is_open(s.window), "kept");
    }
}

#[test]
fn the_window_close_confirmation_counts_the_sessions_it_ends() {
    use ngterm_core::persist::RestoreMode;
    for mode in [RestoreMode::None, RestoreMode::Rerun] {
        let one = close_alert("work", 1, mode);
        assert_eq!(one.heading, "Close \u{201c}work\u{201d}?");
        assert_eq!(
            one.body,
            "This ends 1 running session. The window can be reopened from File \u{25b8} Open Window."
        );
        assert_eq!(one.default_button(), Some(CLOSE), "Return closes");
        assert_eq!(one.cancel_button(), Some(0));
        assert!(
            close_alert("work", 3, mode)
                .body
                .starts_with("This ends 3 running sessions.")
        );
    }
    // upstream's #743: a window close in Live only detaches its sessions, so the sheet claims no ending
    let live = close_alert("work", 2, RestoreMode::Live);
    assert_eq!(live.heading, "Close \u{201c}work\u{201d}?");
    assert_eq!(
        live.body,
        "This closes 2 sessions. The window can be reopened from File \u{25b8} Open Window."
    );
    assert_eq!(live.default_button(), Some(CLOSE));
}

#[test]
fn clear_flaggeds_confirmation_reads_as_upstreams() {
    let one = clear_flags_alert(1);
    assert_eq!(one.heading, "Clear flagged sessions?");
    assert_eq!(one.body, "This unflags 1 session. The session itself is not closed.");
    assert_eq!(one.buttons[CLEAR].label.as_ref(), "Clear");
    assert_eq!(one.default_button(), Some(CLEAR));
    assert_eq!(
        clear_flags_alert(4).body,
        "This unflags 4 sessions. The sessions themselves are not closed."
    );
}

/// Opens a GUI ask "Ship it?" with buttons Ship and Hold; its dialog.
fn open_gui_ask(s: &mut Shell<'_>) -> Entity<AskDialog> {
    let response = s.state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Ask(ngterm_proto::command::AskCmd::Open),
        target: None,
        args: Some(ngterm_proto::Args {
            title: Some("Ship it?".to_owned()),
            style: Some("gui".to_owned()),
            buttons: Some(vec![
                ngterm_proto::AskButton {
                    id: "ship".to_owned(),
                    label: "Ship".to_owned(),
                    hotkey: None,
                },
                ngterm_proto::AskButton {
                    id: "hold".to_owned(),
                    label: "Hold".to_owned(),
                    hotkey: None,
                },
            ]),
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    s.state.settle();
    s.settle();
    s.view
        .read_with(s.cx, |view, _| view.ask_dialog().cloned())
        .expect("the GUI ask is up")
}

/// Whether `dialog` holds the window's keyboard.
fn ask_held(s: &mut Shell<'_>, dialog: &Entity<AskDialog>) -> bool {
    s.cx.update(|window, cx| dialog.read(cx).focus_handle().is_focused(window))
}

/// Opens a clipboard prompt over the window, as a terminal's OSC 52 read does; the buttons it is answered with land
/// in `answers`.
fn open_prompt(s: &mut Shell<'_>, answers: &Rc<std::cell::RefCell<Vec<usize>>>) {
    open_prompt_before_the_sync(s, answers);
    crate::terminal::run_frame(s.cx);
    s.settle();
}

/// What the window shows right after the sync that closes a menu under the prompt.
fn open_prompt_and_sync_once(s: &mut Shell<'_>) {
    open_prompt_before_the_sync(s, &Rc::default());
    crate::terminal::run_frame(s.cx);
    let (view, core) = (s.view.clone(), &mut s.state.core);
    view.update_in(s.cx, |view, window, cx| {
        let _ = view.sync(core, window, cx);
    });
}

fn open_prompt_before_the_sync(s: &mut Shell<'_>, answers: &Rc<std::cell::RefCell<Vec<usize>>>) {
    let answers = Rc::clone(answers);
    let spec = crate::terminal::prompt_alert(ngterm_core::clipboard_policy::ClipboardAccess::Read);
    s.cx.update(|window, cx| {
        crate::modal::open_program_alert(
            window,
            spec,
            None,
            move |answer, _, _| answers.borrow_mut().push(answer.button),
            cx,
        );
    });
}

#[gpui_kit::test]
fn a_gui_ask_holds_the_keyboard_until_answered(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let dialog = open_gui_ask(&mut s);
    assert!(s.view.read_with(s.cx, |view, _| view.has_layer(Layer::Ask)));
    assert!(
        ask_held(&mut s, &dialog) && !s.terminal_focused(),
        "the dialog holds the keyboard"
    );
    let id = dialog.read_with(s.cx, |dialog, _| dialog.id().to_owned());
    s.cx.simulate_keystrokes("right enter");
    s.settle();
    assert!(!s.state.core.modal_pending(s.window), "the answer freed the slot");
    assert!(s.view.read_with(s.cx, |view, _| view.ask_dialog().is_none()
        && !view.has_layer(Layer::Ask)));
    let result = s.state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Ask(ngterm_proto::command::AskCmd::Result),
        target: Some(id),
        args: None,
    });
    assert!(format!("{:?}", result.result).contains("\"hold\""), "{result:?}");
    assert!(s.terminal_focused(), "the terminal has the keyboard back");
}

#[gpui_kit::test]
fn a_gui_ask_takes_the_keyboard_back_from_an_alert_over_it(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let dialog = open_gui_ask(&mut s);
    let answers = Rc::default();
    open_prompt(&mut s, &answers);
    assert!(
        s.alert_open() && !ask_held(&mut s, &dialog),
        "the prompt holds the keyboard"
    );
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert_eq!(answers.borrow().as_slice(), [0], "denied");
    assert!(!s.alert_open());
    assert!(ask_held(&mut s, &dialog), "the GUI ask has the keyboard back");
    // so its keys reach it again
    s.cx.simulate_keystrokes("enter");
    s.settle();
    assert!(!s.state.core.modal_pending(s.window), "the ask is answered");
}

/// Opens a GUI input ask "Name?" with the generated OK and Cancel and draws it; its dialog.
fn open_gui_input_ask(s: &mut Shell<'_>) -> Entity<AskDialog> {
    let response = s.state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Ask(ngterm_proto::command::AskCmd::Open),
        target: None,
        args: Some(ngterm_proto::Args {
            title: Some("Name?".to_owned()),
            style: Some("gui".to_owned()),
            input: Some("line".to_owned()),
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    s.state.settle();
    s.settle();
    for _ in 0..4 {
        s.cx.update(gpui_kit::Window::simulate_next_frame);
        s.cx.run_until_parked();
    }
    s.view
        .read_with(s.cx, |view, _| view.ask_dialog().cloned())
        .expect("the GUI ask is up")
}

/// Ask `id`'s outcome, as `ask.result` reports it.
fn gui_ask_result(s: &mut Shell<'_>, id: &str) -> ngterm_proto::ControlAskResult {
    let response = s.state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Ask(ngterm_proto::command::AskCmd::Result),
        target: Some(id.to_owned()),
        args: None,
    });
    assert!(response.ok, "{response:?}");
    serde_json::from_value(response.result.expect("a result")["ask"].clone()).expect("an ask result")
}

/// Task 17: a GUI ask's editor takes the keyboard at open, typing reaches the window slot's draft, a composition keeps
/// the close chord, Return answers with the text; the close chord escapes an ask whose editor composes nothing.
#[gpui_kit::test]
fn a_gui_input_ask_types_into_its_slots_draft_and_answers_with_it(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;
    let mut s = shell(cx);
    s.with_keys();
    let dialog = open_gui_input_ask(&mut s);
    let id = dialog.read_with(s.cx, |dialog, _| dialog.id().to_owned());
    assert!(
        s.cx.update(|window, cx| dialog.read(cx).editor_focused(window, cx)),
        "the editor takes the keyboard"
    );
    s.cx.simulate_input("ship");
    s.settle();
    let text = |s: &Shell<'_>| {
        s.state
            .core
            .modal_slot(s.window)
            .and_then(ngterm_core::modal::PickController::ask_draft)
            .map(|draft| draft.text().to_owned())
    };
    assert_eq!(text(&s).as_deref(), Some("ship"), "the slot keeps the draft");
    let Some(crate::ask_dialog::form::Editor::Line(state)) =
        dialog.read_with(s.cx, |dialog, _| dialog.editor().cloned())
    else {
        panic!("a one-line editor");
    };
    state.update_in(s.cx, |state, window, cx| {
        state.replace_and_mark_text_in_range(None, "\u{304b}", None, window, cx);
    });
    s.cx.simulate_keystrokes("ctrl-shift-q");
    s.settle();
    assert!(
        s.state.core.modal_pending(s.window),
        "the close chord keeps a composing ask"
    );
    // the input method commits its text over the marked range, as the platforms do
    state.update_in(s.cx, |state, window, cx| {
        state.replace_text_in_range(None, "\u{304b}", window, cx);
    });
    s.cx.simulate_keystrokes("enter");
    s.settle();
    let result = gui_ask_result(&mut s, &id);
    assert_eq!(result.id.as_deref(), Some("ok"));
    assert_eq!(result.text.as_deref(), Some("ship\u{304b}"));
    assert!(s.terminal_focused(), "the terminal has the keyboard back");

    let dialog = open_gui_input_ask(&mut s);
    let id = dialog.read_with(s.cx, |dialog, _| dialog.id().to_owned());
    s.cx.simulate_keystrokes("ctrl-shift-q");
    s.settle();
    assert_eq!(
        gui_ask_result(&mut s, &id),
        ngterm_proto::ControlAskResult::outcome(ngterm_proto::ControlAskOutcome::Escaped),
        "the close chord escapes the ask from its editor"
    );
    assert!(s.state.core.library().is_open(s.window), "and closes nothing behind it");
}

#[gpui_kit::test]
fn a_closing_window_cancels_its_alerts(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let answers = Rc::default();
    open_prompt(&mut s, &answers);
    open_prompt(&mut s, &answers);
    let handle = s.cx.update(|window, _| window.window_handle());
    let view = s.view.clone();
    view.update_in(s.cx, |view, window, _| view.close(window));
    assert_eq!(
        answers.borrow().as_slice(),
        [0, 0],
        "both prompts, the shown one and the queued one, are denied"
    );
    assert!(
        !s.cx.cx.update(|cx| crate::modal::alert_open(handle, cx)),
        "none is left"
    );
}

#[gpui_kit::test]
fn a_popover_and_rename_window_give_the_keyboard_back(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let popovers = s.view.read_with(s.cx, |view, _| view.popovers().clone());
    s.cx.update(|window, cx| {
        popovers.update(cx, |popovers, cx| {
            popovers.toggle(
                crate::popovers::PopoverKind::Recent,
                gpui_kit::point(px(600.), px(48.)),
                window,
                cx,
            );
        });
    });
    s.settle();
    assert!(s.view.read_with(s.cx, |view, _| view.has_layer(Layer::Popover)));
    assert!(!s.terminal_focused(), "the popover holds the keyboard");
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(!s.view.read_with(s.cx, |view, _| view.has_layer(Layer::Popover)));
    assert!(s.terminal_focused(), "closed, it hands the keyboard back");

    let window = s.window;
    let rename = FrontendAction::RenameWindow {
        window,
        name: "work".to_owned(),
    };
    let poster = s.state.poster().clone();
    s.cx.cx
        .update(|cx| crate::keymap_actions::perform(&poster, rename, false, cx));
    s.settle();
    assert!(s.alert_open() && !s.terminal_focused());
    s.cx.simulate_keystrokes("p l a y");
    s.cx.simulate_keystrokes("enter");
    s.settle();
    let name = s
        .state
        .core
        .library()
        .custom_window_name(window)
        .map(ToString::to_string);
    assert_eq!(name.as_deref(), Some("play"));
    assert!(s.terminal_focused(), "renamed, the terminal has the keyboard back");
}

// MARK: - picker, palette, switcher and search bar (Task 22)

impl Shell<'_> {
    /// Puts the key monitor on the app and loads the core's keymap, as the app's launch does.
    fn with_keys(&mut self) {
        let poster = self.state.poster().clone();
        self.cx.update(|_, cx| crate::keymap_dispatch::init(cx));
        crate::keymap_dispatch::sync(&self.state.core, &poster);
    }

    /// Whether `handle` of the window's views holds the keyboard.
    fn holds(&mut self, handle: impl FnOnce(&WindowView, &App) -> Option<gpui_kit::FocusHandle>) -> bool {
        let view = self.view.clone();
        self.cx
            .update(|window, cx| handle(view.read(cx), cx).is_some_and(|handle| handle.is_focused(window)))
    }

    fn active(&self) -> Option<Uuid> {
        self.state
            .core
            .library()
            .store(self.window)
            .and_then(AppStore::active_session)
            .map(Session::id)
    }

    /// Runs `apply` on the active session's search, then lands it.
    fn search(&mut self, apply: impl FnOnce(&mut ngterm_core::model::SearchState)) {
        let (window, session) = (self.window, self.active().unwrap());
        let session = self
            .state
            .core
            .library_mut()
            .store_mut(window)
            .and_then(|store| store.session_mut(session))
            .unwrap();
        apply(&mut session.search);
        self.state.settle();
        self.settle();
    }
}

/// Opens a picker of Alpha and Beta; its id.
fn open_pick(s: &mut Shell<'_>) -> String {
    let item = |id: &str, label: &str| ngterm_proto::PickItem {
        id: id.to_owned(),
        label: label.to_owned(),
        subtitle: None,
        ..ngterm_proto::PickItem::default()
    };
    let response = s.state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Pick(ngterm_proto::command::PickCmd::Open),
        target: None,
        args: Some(ngterm_proto::Args {
            items: Some(vec![item("alpha", "Alpha"), item("beta", "Beta")]),
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    s.state.settle();
    s.settle();
    let picker = s.view.read_with(s.cx, |view, _| view.picker().cloned());
    picker
        .expect("the picker is up")
        .read_with(s.cx, |picker, _| picker.id().to_owned())
}

fn pick_result(s: &mut Shell<'_>, id: &str) -> String {
    let result = s.state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Pick(ngterm_proto::command::PickCmd::Result),
        target: Some(id.to_owned()),
        args: None,
    });
    format!("{:?}", result.result)
}

#[gpui_kit::test]
fn a_picker_takes_the_keyboard_answers_by_its_keys_and_gives_it_back(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let id = open_pick(&mut s);
    assert!(s.view.read_with(s.cx, |view, _| view.has_layer(Layer::Picker)));
    assert!(
        s.holds(|view, cx| view.picker().map(|picker| picker.read(cx).focus_handle(cx))),
        "its field holds the keyboard"
    );
    assert!(!s.terminal_focused());
    s.cx.simulate_keystrokes("down enter");
    s.settle();
    assert!(!s.state.core.modal_pending(s.window), "answered");
    assert!(pick_result(&mut s, &id).contains("beta"));
    assert!(s.view.read_with(s.cx, |view, _| view.picker().is_none()
        && !view.has_layer(Layer::Picker)));
    assert!(s.terminal_focused(), "the terminal has the keyboard back");

    // Ctrl+J moves too, typing filters in the field, Escape cancels
    let id = open_pick(&mut s);
    s.cx.simulate_keystrokes("ctrl-j ctrl-k b");
    let rows = s
        .view
        .read_with(s.cx, |view, cx| view.picker().unwrap().read(cx).rows().to_vec());
    assert_eq!(rows, [crate::picker::PickRow::Item(1)], "typed into the field");
    s.cx.simulate_keystrokes("escape");
    s.settle();
    let result = pick_result(&mut s, &id);
    assert!(result.to_lowercase().contains("cancelled"), "{result}");
    assert!(s.terminal_focused());
}

/// Opens the palette of `mode` in the shell's window.
fn open_palette(s: &mut Shell<'_>, mode: ngterm_core::palette::PaletteMode) {
    s.state.core.open_palette(s.window, mode);
    s.state.settle();
    s.settle();
}

#[gpui_kit::test]
fn a_palette_takes_the_keyboard_runs_a_row_and_its_launcher_closes_it(cx: &mut TestAppContext) {
    use ngterm_core::palette::PaletteMode;

    let mut s = shell(cx);
    s.with_keys();
    open_palette(&mut s, PaletteMode::Sessions);
    assert!(s.view.read_with(s.cx, |view, _| view.has_layer(Layer::Palette)));
    assert!(s.holds(|view, cx| view.palette().map(|palette| palette.read(cx).focus_handle(cx))));
    s.cx.simulate_keystrokes("u");
    let titles = s
        .view
        .read_with(s.cx, |view, cx| view.palette().unwrap().read(cx).titles());
    assert_eq!(titles, ["u"]);
    s.cx.simulate_keystrokes("enter");
    s.settle();
    assert_eq!(s.active(), s.session("u"), "the row ran");
    assert!(s.view.read_with(s.cx, |view, _| view.palette().is_none()));
    assert!(s.terminal_focused(), "the terminal has the keyboard back");

    // the launcher's chord, typed in the field, closes it as the menu item toggles it
    let chord = s
        .state
        .core
        .keymap()
        .equivalent(ngterm_core::keymap::BuiltinAction::CommandPalette)
        .cloned()
        .expect("Command Palette has a chord");
    open_palette(&mut s, PaletteMode::Actions);
    assert!(s.view.read_with(s.cx, |view, _| view.palette().is_some()));
    s.cx.simulate_keystrokes(&keystroke(&chord));
    s.settle();
    assert!(s.state.core.palette_mode().is_none(), "closed by its launcher");
    assert!(s.terminal_focused());

    // Escape closes it too
    open_palette(&mut s, PaletteMode::Actions);
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(s.state.core.palette_mode().is_none());
    assert!(s.terminal_focused());
}

/// The membership editor in a real window (upstream's `testFlaggedEditorTogglesInPlaceAndStaysOpen` and
/// `testEditorClickThenReturnBothHitTheClickedRow`): Edit Flagged Sessions… lists every session, a click flags its row
/// and selects it, the palette stays open with the keyboard, Return then unflags that same row, typing still filters,
/// and Escape closes it.
#[gpui_kit::test]
fn the_flagged_editor_toggles_in_place_and_stays_open(cx: &mut TestAppContext) {
    use ngterm_core::palette::PaletteMode;

    let mut s = shell(cx);
    s.with_keys();
    s.state.menu_activated(
        s.window,
        crate::app_menu::Item::Row(ngterm_core::palette_catalog::PaletteCommand::EditFlaggedSessions),
    );
    s.settle();
    assert_eq!(s.state.core.palette_mode(), Some(PaletteMode::FlaggedEditor));
    let generation = s.state.core.palette_generation();
    let titles = |s: &mut Shell<'_>| {
        s.view
            .read_with(s.cx, |view, cx| view.palette().unwrap().read(cx).titles())
    };
    assert_eq!(titles(&mut s), ["u", "var"], "every session, in tree order");
    let u = s.session("u").unwrap();
    let flagged = |s: &Shell<'_>| {
        s.state
            .core
            .library()
            .store(s.window)
            .and_then(|store| store.session(u))
            .is_some_and(|session| session.flagged)
    };
    let selector: &'static str =
        Box::leak(format!("palette-item-{}", ngterm_core::pane_env::uuid_string(u)).into_boxed_str());
    s.click(selector);
    s.settle();
    assert!(flagged(&s), "the click flagged its row");
    assert_eq!(
        s.state.core.palette_mode(),
        Some(PaletteMode::FlaggedEditor),
        "stays open"
    );
    assert_eq!(s.state.core.palette_generation(), generation);
    assert!(s.holds(|view, cx| view.palette().map(|palette| palette.read(cx).focus_handle(cx))));

    s.cx.simulate_keystrokes("enter");
    s.settle();
    assert!(!flagged(&s), "Return hit the clicked row again");
    s.cx.simulate_keystrokes("v");
    s.settle();
    assert_eq!(titles(&mut s), ["var"], "typing still reaches the field");
    s.cx.simulate_keystrokes("enter");
    s.settle();
    let query = s
        .view
        .read_with(s.cx, |view, cx| view.palette().unwrap().read(cx).query().to_owned());
    assert_eq!(query, "v", "the editor stays on its query");
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(s.state.core.palette_mode().is_none(), "Escape closes it");
    assert!(s.terminal_focused());
}

/// A session row of the open ⌃P palette draws its session's status glyph trailing and follows a status change while
/// the palette stays open (upstream's `testASessionRowShowsTheStatusOfTheMomentUnderTheOpenPalette`).
#[gpui_kit::test]
fn an_open_session_palette_follows_a_status_change(cx: &mut TestAppContext) {
    use ngterm_core::palette::PaletteMode;

    let mut s = shell(cx);
    open_palette(&mut s, PaletteMode::Sessions);
    let glyphs = |s: &mut Shell<'_>| {
        s.view
            .read_with(s.cx, |view, cx| view.palette().unwrap().read(cx).glyphs())
    };
    assert!(glyphs(&mut s).iter().all(Option::is_none), "idle rows draw nothing");
    let generation = s.state.core.palette_generation();
    let session = s.session("u").unwrap();
    let status = |s: &mut Shell<'_>, status: &str| {
        let response = s.state.core.dispatch(&ngterm_proto::Request {
            cmd: ngterm_proto::Command::Session(ngterm_proto::command::SessionCmd::Status),
            target: Some(session.to_string()),
            args: Some(ngterm_proto::Args {
                status: Some(status.to_owned()),
                color: Some("#00aa00".to_owned()),
                shape: Some("star".to_owned()),
                ..ngterm_proto::Args::default()
            }),
        });
        assert!(response.ok, "{response:?}");
        s.state.settle();
        s.settle();
    };
    status(&mut s, "completed");
    assert_eq!(
        s.state.core.palette_generation(),
        generation,
        "the same palette stays open"
    );
    let titles = s
        .view
        .read_with(s.cx, |view, cx| view.palette().unwrap().read(cx).titles());
    let row = titles.iter().position(|title| title == "u").unwrap();
    let look = glyphs(&mut s)[row].clone().expect("the completed row draws its glyph");
    assert_eq!(
        (look.status, look.shape),
        (
            ngterm_core::model::AgentStatus::Completed,
            ngterm_core::model::StatusShape::Star
        )
    );
    let glyph = s.cx.debug_bounds("agent-status").expect("drawn");
    let panel = s.cx.debug_bounds("command-palette").expect("the palette");
    assert!(
        glyph.origin.x > panel.origin.x + panel.size.width / 2.0,
        "the glyph trails the row: {glyph:?} in {panel:?}"
    );
    status(&mut s, "idle");
    assert!(glyphs(&mut s).iter().all(Option::is_none), "idle again draws nothing");
}

/// `chord` in GPUI's keystroke syntax.
fn keystroke(chord: &ngterm_core::keymap::Chord) -> String {
    use ngterm_core::keymap::Modifiers;
    let mut text = String::new();
    for (bit, word) in [
        (Modifiers::CONTROL, "ctrl-"),
        (Modifiers::OPTION, "alt-"),
        (Modifiers::SHIFT, "shift-"),
        (Modifiers::COMMAND, "super-"),
    ] {
        if chord.mods.contains(bit) {
            text.push_str(word);
        }
    }
    text.push_str(&chord.key);
    text
}

#[gpui_kit::test]
fn ctrl_tab_walks_the_recent_sessions_and_releasing_control_selects(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let switcher = s.view.read_with(s.cx, |view, _| view.switcher().clone());
    assert_eq!(s.active(), s.session("var"));
    s.cx.simulate_keystrokes("ctrl-tab");
    switcher.read_with(s.cx, |switcher, _| {
        assert!(switcher.is_active());
        assert_eq!(switcher.titles(), ["var", "u"], "most recent first");
        assert_eq!(switcher.index(), 1, "on the previous session");
    });
    s.cx.run_until_parked();
    assert!(s.cx.debug_bounds("session-switcher").is_some());
    assert!(s.terminal_focused(), "the terminal keeps the keyboard");
    assert!(
        crate::keymap_dispatch::release_simulated("ctrl-tab"),
        "the walk's Tab release stays off the terminal"
    );
    s.cx.simulate_keystrokes("escape");
    assert!(
        !switcher.read_with(s.cx, |switcher, _| switcher.is_active()),
        "Escape gives up"
    );
    assert!(
        crate::keymap_dispatch::release_simulated("escape"),
        "the cancelling Escape's release stays off the terminal"
    );
    s.settle();
    assert_eq!(s.active(), s.session("var"));

    s.cx.simulate_keystrokes("ctrl-tab ctrl-tab ctrl-shift-tab");
    assert_eq!(
        switcher.read_with(s.cx, |switcher, _| switcher.index()),
        1,
        "wrapped and back"
    );
    s.cx.simulate_modifiers_change(gpui_kit::Modifiers::default());
    s.settle();
    assert!(!switcher.read_with(s.cx, |switcher, _| switcher.is_active()));
    assert_eq!(s.active(), s.session("u"), "Control's release selected it");
    assert!(s.terminal_focused(), "the session shown now has the keyboard");
}

#[gpui_kit::test]
fn the_search_bar_takes_the_keyboard_keeps_what_is_typed_and_gives_it_back(cx: &mut TestAppContext) {
    use ngterm_core::model::{SearchReport, StatusPane};

    let mut s = shell(cx);
    s.with_keys();
    let session = s.active().unwrap();
    s.search(|search| {
        search.apply(StatusPane::Left, SearchReport::Started(Some("err".to_owned())));
    });
    let bar = s.view.read_with(s.cx, |view, _| view.search_bar().clone());
    assert!(bar.read_with(s.cx, |bar, _| bar.is_shown()));
    assert!(s.cx.debug_bounds("search-field").is_some() && s.cx.debug_bounds("search-counter").is_some());
    assert!(
        s.holds(|view, cx| Some(view.search_bar().read(cx).focus_handle(cx))),
        "the bar takes the keyboard"
    );
    let text = |s: &mut Shell<'_>| bar.read_with(s.cx, |bar, cx| bar.field().read(cx).value().to_string());
    assert_eq!(text(&mut s), "err", "the seed shows");
    s.cx.simulate_keystrokes("x");
    s.settle();
    let mut needle = String::new();
    s.search(|search| needle.clone_from(&search.needle));
    assert_eq!(needle, "errx", "typing sends the needle");
    assert_eq!(text(&mut s), "errx", "a settle does not rewind the field");
    let mut shown = String::new();
    s.search(|search| {
        search.apply(StatusPane::Left, SearchReport::Total(Some(7)));
        search.apply(StatusPane::Left, SearchReport::Selected(Some(2)));
        shown = search.display_text();
    });
    let counter = bar.read_with(s.cx, |bar, _| bar.counter().to_owned());
    assert!(!counter.is_empty());
    assert_eq!(counter, shown);

    // Escape asks the pane to end its search, whose end report gives the terminal the keyboard back
    s.cx.simulate_keystrokes("escape");
    s.settle();
    let token = s.view.read_with(s.cx, |view, cx| {
        view.deck().read(cx).shown_terminal().unwrap().token().to_owned()
    });
    s.state.core.report_search(session, &token, SearchReport::Ended);
    s.state.settle();
    s.settle();
    assert!(!bar.read_with(s.cx, |bar, _| bar.is_shown()));
    assert!(s.terminal_focused(), "the terminal has the keyboard back");
}

// MARK: - the app menu (Task 26)

impl Shell<'_> {
    fn click(&mut self, selector: &'static str) {
        let at = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"))
            .center();
        self.cx.simulate_click(at, gpui_kit::Modifiers::default());
        self.cx.run_until_parked();
    }

    fn menu_open(&mut self) -> bool {
        let bar = self.view.read_with(self.cx, |view, _| view.titlebar().clone());
        bar.read_with(self.cx, |bar, _| bar.menu_open())
    }

    /// The menus that the published accessibility tree shows, submenus too.
    fn menus_drawn(&mut self) -> usize {
        let tree = self
            .cx
            .a11y_tree_update()
            .expect("the window sent its accessibility tree");
        tree.nodes
            .iter()
            .filter(|(_, node)| node.role() == gpui_kit::Role::Menu)
            .count()
    }
}

#[gpui_kit::test]
fn a_menu_item_runs_in_its_window_and_the_terminal_gets_the_keyboard_back(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let before = s.state.core.library().store(s.window).unwrap().sessions().count();
    s.click("app-menu-button");
    s.settle();
    assert!(s.menu_open(), "the menu holds the keyboard");
    assert!(!s.terminal_focused());
    // File is the first submenu: Down lands on it, Right opens it
    s.cx.simulate_keystrokes("down right");
    s.cx.run_until_parked();
    assert!(
        s.cx.debug_bounds("app-menu-item-editKeymap").is_some(),
        "File lists Edit Keymap…"
    );
    assert!(
        s.cx.debug_bounds("app-menu-item-editHooks").is_some(),
        "and Edit Hooks…"
    );
    s.click("app-menu-item-newSession");
    s.settle();
    assert!(!s.menu_open(), "an item closes the menu");
    let after = s.state.core.library().store(s.window).unwrap().sessions().count();
    assert_eq!(after, before + 1, "New Session ran in the menu's window");
    assert!(s.terminal_focused(), "the new session's terminal has the keyboard");
}

/// Whether the window's last render told its pages that something it draws covers them.
fn pages_covered(s: &mut Shell<'_>) -> bool {
    s.view.read_with(s.cx, |view, _| view.renders.covered.get())
}

#[gpui_kit::test]
fn an_open_menu_covers_the_pages_until_it_closes(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    assert!(!pages_covered(&mut s), "nothing is over the content yet");

    s.click("app-menu-button");
    s.settle();
    assert!(s.menu_open());
    assert!(pages_covered(&mut s), "a page's native window would hide the app menu");
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(!s.menu_open(), "Escape closes the app menu");
    assert!(!pages_covered(&mut s), "the pages come back with the app menu gone");

    let sidebar = s.open_var_row_menu();
    s.settle();
    assert!(pages_covered(&mut s), "a page's native window would hide the row menu");
    sidebar.update(s.cx, |sidebar, cx| sidebar.dismiss_menu(cx));
    s.settle();
    assert!(!pages_covered(&mut s), "the pages come back with the row menu gone");
}

#[gpui_kit::test]
fn the_add_session_menu_keeps_the_keyboard_while_the_shown_session_changes(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let (window, var) = (s.window, s.session("var").unwrap());
    let other = s
        .state
        .core
        .library()
        .store(window)
        .unwrap()
        .sessions()
        .map(Session::id)
        .find(|id| *id != var)
        .expect("a second session");
    s.settle();
    s.cx.activate_a11y();
    assert!(s.terminal_focused());
    s.click("add-session");
    s.settle();
    assert!(pages_covered(&mut s), "a page's native window would hide the menu");

    s.state
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .select_session(Some(other));
    s.settle();
    assert_eq!(s.menus_drawn(), 1, "the menu stays");
    assert!(!s.terminal_focused(), "and keeps the keyboard");

    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert_eq!(s.menus_drawn(), 0, "Escape closes the menu");
    assert!(s.terminal_focused(), "the shown terminal has the keyboard");
    assert!(!pages_covered(&mut s), "the pages come back");

    s.click("add-session");
    s.settle();
    assert!(!s.terminal_focused());
    s.state
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .set_sidebar_visible(false);
    s.settle();
    assert!(s.terminal_focused(), "the menu went with the sidebar");
}

#[gpui_kit::test]
fn a_menu_opened_from_the_find_bar_gives_the_bar_the_keyboard_back(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    s.start_search();
    for menu in ["add-session", "app-menu-button"] {
        s.open_menu(menu);
        s.cx.simulate_keystrokes("escape");
        s.settle();
        assert_eq!(s.menus_drawn(), 0, "{menu}: Escape closes it");
        assert!(s.bar_holds(), "{menu}: the bar has the keyboard back");
    }
}

/// Each way to open a menu and show `var` under it: the right-click on its row, or a selection made elsewhere.
const MENUS_OVER_VAR: [&str; 3] = ["row menu", "add-session", "app-menu-button"];

impl Shell<'_> {
    fn bar_holds(&mut self) -> bool {
        self.holds(|view, cx| Some(view.search_bar().read(cx).focus_handle(cx)))
    }

    fn start_search(&mut self) {
        use ngterm_core::model::{SearchReport, StatusPane};
        self.search(|search| {
            search.apply(StatusPane::Left, SearchReport::Started(None));
        });
    }

    /// The shown pane reports the end of its search.
    fn end_search(&mut self) {
        let session = self.active().unwrap();
        let token = self.view.read_with(self.cx, |view, cx| {
            view.deck().read(cx).shown_terminal().unwrap().token().to_owned()
        });
        let ended = ngterm_core::model::SearchReport::Ended;
        self.state.core.report_search(session, &token, ended);
        self.state.settle();
        self.settle();
    }

    fn open_menu(&mut self, menu: &'static str) {
        if menu == "row menu" {
            self.open_var_row_menu();
        } else {
            self.click(menu);
        }
        self.settle();
        assert_eq!(self.menus_drawn(), 1, "{menu} stays open");
    }

    fn open_menu_over_var(&mut self, menu: &'static str) {
        let var = self.session("var").unwrap();
        self.open_menu(menu);
        if menu != "row menu" {
            self.select(var);
        }
        assert_eq!(self.active(), Some(var), "{menu}");
        assert_eq!(self.menus_drawn(), 1, "{menu} stays open");
        assert!(!self.bar_holds() && !self.terminal_focused(), "{menu} has the keyboard");
    }
}

#[gpui_kit::test]
fn a_find_bar_shown_with_its_session_gets_the_keyboard_when_the_menu_closes(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    let (u, var) = (s.session("u").unwrap(), s.session("var").unwrap());
    s.select(var);
    s.start_search();
    for bar_before in [false, true] {
        if bar_before {
            s.select(u);
            s.start_search();
        }
        for menu in MENUS_OVER_VAR {
            s.select(u);
            assert_eq!(s.bar_holds(), bar_before, "{menu}");
            s.open_menu_over_var(menu);
            s.cx.simulate_keystrokes("escape");
            s.settle();
            assert_eq!(s.menus_drawn(), 0, "{menu}: Escape closes it");
            assert!(s.bar_holds(), "{menu}: the bar has the keyboard");
            s.cx.simulate_keystrokes("x");
            s.settle();
            assert!(s.bar_holds(), "{menu}: the bar keeps it");
        }
        let mut needle = String::new();
        s.search(|search| needle = std::mem::take(&mut search.needle));
        assert_eq!(needle, "xxx", "the typed text is the needle");
    }
}

impl Shell<'_> {
    /// A click at `at` that the window syncs before its next frame, as it can do while input waits.
    fn click_before_the_frame(&mut self, at: gpui_kit::Point<gpui_kit::Pixels>) {
        self.cx.hold_frames(true);
        self.cx.simulate_click(at, gpui_kit::Modifiers::default());
        self.settle();
        self.cx.hold_frames(false);
        self.settle();
    }

    /// Whether the shown session's `pane` has the keyboard: its overlay if it has one, else its terminal.
    fn pane_holds(&mut self, pane: ngterm_core::model::StatusPane) -> bool {
        let session = self.active().unwrap();
        self.holds(|view, cx| {
            let shown = view.deck().read(cx).page(session)?;
            let terminal = shown.panes().iter().find(|terminal| terminal.spec.pane == pane)?;
            let covering = (pane == ngterm_core::model::StatusPane::Left).then(|| shown.overlays().panes().first());
            let overlay = covering.flatten().map(|overlay| overlay.focus_handle(cx));
            Some(overlay.unwrap_or_else(|| terminal.focus_handle(cx)))
        })
    }

    /// The token of the shown session's `pane`, if it has a terminal.
    fn pane_token(&mut self, pane: ngterm_core::model::StatusPane) -> Option<String> {
        let session = self.active()?;
        self.view.read_with(self.cx, |view, cx| {
            let shown = view.deck().read(cx).page(session)?;
            let terminal = shown.panes().iter().find(|terminal| terminal.spec.pane == pane)?;
            Some(terminal.token().to_owned())
        })
    }

    fn session_command(&mut self, command: ngterm_proto::command::SessionCmd, args: ngterm_proto::Args) {
        let session = self.active().unwrap();
        let response = self.state.core.dispatch(&ngterm_proto::Request {
            cmd: ngterm_proto::Command::Session(command),
            target: Some(session.to_string()),
            args: Some(args),
        });
        assert!(response.ok, "{response:?}");
        self.state.settle();
        self.settle();
    }
}

/// The keys typed right after Escape come before the window's next sync.
#[gpui_kit::test]
fn escape_gives_the_keyboard_at_once_to_what_the_model_names_after_a_change_under_the_menu(cx: &mut TestAppContext) {
    use ngterm_core::model::StatusPane;
    use ngterm_proto::{Args, command::SessionCmd};

    cx.executor().allow_parking();
    let mut s = shell_with(cx, launcher_of(crate::pane::tests::idle_command));
    s.cx.activate_a11y();
    let (u, var) = (s.session("u").unwrap(), s.session("var").unwrap());
    let in_pane = |pane: &str| Args {
        pane: Some(pane.to_owned()),
        ..Args::default()
    };
    s.session_command(SessionCmd::Split, Args::default());
    for menu in MENUS_OVER_VAR {
        s.session_command(SessionCmd::Focus, in_pane("left"));
        let over_the_left = Args {
            command: Some("exec cat".to_owned()),
            ..in_pane("left")
        };
        s.session_command(SessionCmd::OverlayOpen, over_the_left);
        assert!(s.pane_holds(StatusPane::Left), "{menu}: the overlay has the keyboard");
        s.open_menu(menu);
        s.session_command(SessionCmd::OverlayClose, in_pane("left"));
        s.cx.simulate_keystrokes("escape");
        assert!(s.pane_holds(StatusPane::Left), "{menu}: the overlay closed under it");
        s.settle();

        s.open_menu(menu);
        s.session_command(SessionCmd::Focus, in_pane("right"));
        s.cx.simulate_keystrokes("escape");
        assert!(
            s.pane_holds(StatusPane::Right),
            "{menu}: the split focus moved under it"
        );
        s.settle();
        assert!(s.pane_holds(StatusPane::Right), "{menu}: the sync leaves it there");

        s.open_menu(menu);
        s.select(u);
        s.cx.simulate_keystrokes("escape");
        assert!(
            s.pane_holds(StatusPane::Left),
            "{menu}: another session came up under it"
        );
        s.select(var);
        s.start_search();
        s.select(u);
        s.open_menu_over_var(menu);
        s.cx.simulate_keystrokes("escape");
        assert!(s.bar_holds(), "{menu}: a session came up under it with its find bar");
        s.settle();
        s.end_search();
    }
}

#[gpui_kit::test]
fn escape_gives_the_keyboard_at_once_to_a_dashboard_that_opened_under_the_app_menu(cx: &mut TestAppContext) {
    use ngterm_proto::{Args, Command, Request};

    let mut s = shell(cx);
    s.with_keys();
    s.cx.activate_a11y();
    let dashboard = Request {
        cmd: Command::Dashboard,
        target: None,
        args: Some(Args {
            mru: Some(true),
            ..Args::default()
        }),
    };
    let held = |s: &mut Shell<'_>| s.holds(|view, cx| view.deck().read(cx).grid_focus().cloned());
    for from_the_search_field in [false, true] {
        if from_the_search_field {
            s.search_chord();
            assert!(s.search_field_holds());
        }
        s.open_menu("app-menu-button");
        assert!(s.state.core.dispatch(&dashboard).ok);
        s.settle();
        assert!(!held(&mut s), "the menu keeps the keyboard");
        s.cx.simulate_keystrokes("escape");
        assert!(held(&mut s), "from the search field: {from_the_search_field}");
        s.settle();
        assert!(held(&mut s), "the sync leaves it there");
        s.cx.simulate_keystrokes("escape");
        s.settle();
        assert!(s.terminal_focused(), "the dashboard closed");
    }
}

#[gpui_kit::test]
fn escape_gives_the_terminal_the_keyboard_at_once_if_the_search_field_left_the_screen(cx: &mut TestAppContext) {
    use ngterm_core::zoom::{SurfaceId, ZoomSurface};

    let mut s = shell(cx);
    s.with_keys();
    s.cx.activate_a11y();
    let (window, session) = (s.window, s.active().unwrap());
    let surface = ZoomSurface::Primary;
    for zoom in [true, false] {
        s.search_chord();
        assert!(s.search_field_holds());
        s.open_menu("app-menu-button");
        if zoom {
            s.state
                .core
                .set_zoom_target(window, Some(SurfaceId { session, surface }));
        } else {
            let store = s.state.core.library_mut().store_mut(window).unwrap();
            store.set_sidebar_visible(false);
        }
        s.settle();
        assert_eq!(s.menus_drawn(), 1, "zoom {zoom}: the menu stays open");
        assert!(!s.terminal_focused(), "zoom {zoom}: the menu keeps the keyboard");
        s.cx.simulate_keystrokes("escape");
        assert!(s.terminal_focused(), "zoom {zoom}: at once");
        s.settle();
        assert!(s.terminal_focused(), "zoom {zoom}: the sync leaves it there");
        s.state.core.set_zoom_target(window, None);
        s.settle();
    }
}

#[gpui_kit::test]
fn escape_on_a_row_menu_over_another_menu_gives_the_field_the_keyboard_back(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.cx.activate_a11y();
    for menu in ["add-session", "app-menu-button"] {
        for find_bar in [true, false] {
            if find_bar {
                s.start_search();
            } else {
                s.end_search();
                s.search_chord();
            }
            s.open_menu(menu);
            s.open_menu("row menu");
            s.cx.simulate_keystrokes("escape");
            for when in ["at once", "after the sync"] {
                let holds = if find_bar {
                    s.bar_holds()
                } else {
                    s.search_field_holds()
                };
                assert!(holds, "{menu}, the find bar {find_bar}: {when}");
                s.settle();
            }
        }
    }
}

#[gpui_kit::test]
fn a_click_on_the_terminal_that_closes_a_menu_keeps_the_keyboard_from_the_find_bar(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    let (u, var) = (s.session("u").unwrap(), s.session("var").unwrap());
    s.select(var);
    s.start_search();
    for menu in MENUS_OVER_VAR {
        s.select(u);
        s.open_menu_over_var(menu);
        s.click_before_the_frame(gpui_kit::point(px(480.), px(480.)));
        assert_eq!(s.menus_drawn(), 0, "{menu}: the click closes it");
        assert!(s.terminal_focused(), "{menu}: the clicked terminal has the keyboard");
    }

    let ask = s.open_terminal_ask(ngterm_proto::Args::default());
    s.select(u);
    s.open_menu_over_var("row menu");
    s.click_before_the_frame(gpui_kit::point(px(480.), px(480.)));
    s.cx.simulate_keystrokes("y");
    s.settle();
    assert_eq!(
        gui_ask_result(&mut s, &ask).id.as_deref(),
        Some("yes"),
        "the clicked ask"
    );
}

#[gpui_kit::test]
fn a_click_on_the_other_pane_that_closes_a_menu_moves_the_keyboard_there(cx: &mut TestAppContext) {
    use ngterm_core::model::StatusPane;
    use ngterm_proto::{Args, command::SessionCmd};

    cx.executor().allow_parking();
    let mut s = shell_with(cx, launcher_of(crate::pane::tests::idle_command));
    s.cx.activate_a11y();
    s.session_command(SessionCmd::Split, Args::default());
    for overlay in [false, true] {
        if overlay {
            let over_the_left = Args {
                command: Some("exec cat".to_owned()),
                pane: Some("left".to_owned()),
                ..Args::default()
            };
            s.session_command(SessionCmd::OverlayOpen, over_the_left);
        }
        for menu in MENUS_OVER_VAR {
            for (pane, x) in [(StatusPane::Left, 480.), (StatusPane::Right, 700.)] {
                s.click_before_the_frame(gpui_kit::point(px(1180. - x), px(480.)));
                assert!(!s.pane_holds(pane), "{menu}: {pane:?} starts without the keyboard");
                s.open_menu(menu);
                s.click_before_the_frame(gpui_kit::point(px(x), px(480.)));
                assert_eq!(s.menus_drawn(), 0, "{menu}: the click closes it");
                assert!(
                    s.pane_holds(pane),
                    "{menu}: {pane:?} has the keyboard, overlay: {overlay}"
                );
                let var = s.active().unwrap();
                let store = s.state.core.library().store(s.window).unwrap();
                let right = store.session(var).unwrap().split.focused;
                assert_eq!(right, pane == StatusPane::Right, "{menu}: the model follows");
            }
        }
    }
}

#[gpui_kit::test]
fn a_click_on_a_pane_that_closes_a_menu_wins_over_a_change_under_the_menu(cx: &mut TestAppContext) {
    use ngterm_core::model::StatusPane;
    use ngterm_proto::{Args, command::SessionCmd};

    cx.executor().allow_parking();
    let mut s = shell_with(cx, launcher_of(crate::pane::tests::idle_command));
    s.cx.activate_a11y();
    s.session_command(SessionCmd::Split, Args::default());
    let (left, right) = (gpui_kit::point(px(480.), px(480.)), gpui_kit::point(px(700.), px(480.)));
    for menu in MENUS_OVER_VAR {
        for ends_scratch in [false, true] {
            s.click_before_the_frame(if ends_scratch { right } else { left });
            if ends_scratch {
                s.session_command(SessionCmd::Scratch, Args::default());
            }
            s.open_menu(menu);
            if ends_scratch {
                let (session, token) = (s.active().unwrap(), s.pane_token(StatusPane::Scratch).unwrap());
                s.state.pane_exited(session, &token);
                s.settle();
                assert_eq!(s.pane_token(StatusPane::Scratch), None, "its terminal went");
            } else {
                let focus_right = Args {
                    pane: Some("right".to_owned()),
                    ..Args::default()
                };
                s.session_command(SessionCmd::Focus, focus_right);
            }
            assert_eq!(s.menus_drawn(), 1, "{menu} stays open");
            s.click_before_the_frame(left);
            assert_eq!(s.menus_drawn(), 0, "{menu}: the click closes it");
            assert!(
                s.pane_holds(StatusPane::Left),
                "{menu}: the clicked pane has the keyboard, scratch: {ends_scratch}"
            );
            let store = s.state.core.library().store(s.window).unwrap();
            let split = &store.session(s.active().unwrap()).unwrap().split;
            assert!(!split.focused, "{menu}: the model follows");
        }
    }
}

#[gpui_kit::test]
fn a_click_into_the_field_of_an_ask_that_closes_a_menu_keeps_the_keyboard_there(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    let (u, var) = (s.session("u").unwrap(), s.session("var").unwrap());
    for comes_up_with_the_bar in [false, true] {
        s.select(var);
        s.open_terminal_ask(ngterm_proto::Args {
            choices: Some(vec![ngterm_proto::AskChoice {
                id: "a".to_owned(),
                label: "A".to_owned(),
                subtitle: None,
            }]),
            other: Some("Another".to_owned()),
            ..ngterm_proto::Args::default()
        });
        if comes_up_with_the_bar {
            s.start_search();
            s.select(u);
            s.open_menu_over_var("row menu");
        } else {
            s.open_menu("row menu");
        }
        // a dialog that just came up draws its panel in the frame after it measured the page
        s.settle();
        s.cx.update(gpui_kit::Window::simulate_next_frame);
        s.settle();
        let field = s.cx.debug_bounds("ask-input").expect("the field").center();
        s.click_before_the_frame(field);
        assert_eq!(s.menus_drawn(), 0, "the click closes the menu");
        s.cx.simulate_keystrokes("y");
        s.settle();
        let store = s.state.core.library().store(s.window).unwrap();
        let pending = store.session(var).unwrap().ask().expect("no button took the key");
        assert_eq!(pending.draft.text(), "y", "bar: {comes_up_with_the_bar}");
        s.cx.simulate_keystrokes("escape");
        s.settle();
    }
}

#[gpui_kit::test]
fn a_row_menu_keeps_the_keyboard_when_focus_follows_the_mouse_to_the_terminal(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    s.cx.update(|window, _| window.activate_window());
    let terminal = s.view.read_with(s.cx, |view, cx| {
        view.deck().read(cx).shown_terminal().unwrap().terminal.clone()
    });
    terminal.update(s.cx, |terminal, cx| {
        terminal.set_config(crate::deck::tests::config_with("focus-follows-mouse = true\n"), cx);
    });
    s.settle();
    s.open_var_row_menu();
    if !s.posted.0.lock().unwrap().is_empty() {
        // the app syncs only after a task
        s.settle();
    }
    s.cx.simulate_mouse_move(
        gpui_kit::point(px(480.), px(480.)),
        None,
        gpui_kit::Modifiers::default(),
    );
    s.cx.run_until_parked();
    assert!(!s.terminal_focused(), "the menu has the keyboard");
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert_eq!(s.menus_drawn(), 0, "Escape closes it");
    assert!(s.terminal_focused(), "the terminal has the keyboard back");
}

#[gpui_kit::test]
fn a_row_menu_stays_open_when_its_row_moves(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    s.open_menu("row menu");
    let (window, before) = (s.window, s.cx.debug_bounds("row:var").unwrap());
    let first = s.session("u").unwrap();
    let store = s.state.core.library_mut().store_mut(window).unwrap();
    store.close_session(first);
    s.settle();
    let after = s.cx.debug_bounds("row:var").unwrap();
    assert!(
        !after.contains(&before.center()),
        "the row is not at the press any more"
    );
    assert_eq!(s.menus_drawn(), 1, "its menu is still on the screen");
    assert!(!s.terminal_focused(), "and has the keyboard");
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert_eq!(s.menus_drawn(), 0, "Escape closes it");
    assert!(s.terminal_focused(), "the terminal has the keyboard back");
}

#[gpui_kit::test]
fn a_find_bar_gone_before_the_menu_closes_leaves_the_terminal_the_keyboard(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    let (u, var) = (s.session("u").unwrap(), s.session("var").unwrap());
    for menu in MENUS_OVER_VAR {
        s.select(var);
        s.start_search();
        s.select(u);
        s.open_menu_over_var(menu);
        s.end_search();
        s.cx.simulate_keystrokes("escape");
        s.settle();
        assert!(s.terminal_focused(), "{menu}");

        s.start_search();
        assert!(s.bar_holds(), "{menu}");
        s.open_menu_over_var(menu);
        s.end_search();
        s.cx.simulate_keystrokes("escape");
        s.settle();
        assert!(s.terminal_focused(), "{menu}: opened from the bar");
    }
}

#[gpui_kit::test]
fn a_rename_from_the_row_menu_keeps_the_keyboard_from_the_find_bar(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    let (u, var) = (s.session("u").unwrap(), s.session("var").unwrap());
    s.select(var);
    s.start_search();
    s.select(u);
    s.open_menu_over_var("row menu");
    let sidebar = s.view.read_with(s.cx, |view, _| view.sidebar().clone());
    sidebar.update_in(s.cx, |sidebar, window, cx| {
        sidebar.begin_rename(var, window, cx);
        sidebar.dismiss_menu(cx);
    });
    s.settle();
    assert_eq!(s.menus_drawn(), 0);
    assert!(s.holds(|view, cx| view.sidebar().read(cx).keyboard_owner(cx)));
}

#[gpui_kit::test]
fn a_rename_chosen_with_the_keys_has_the_keyboard_at_once(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    let var = s.session("var").unwrap();
    s.open_menu("row menu");
    s.cx.simulate_keystrokes("down down enter");
    let sidebar = s.view.read_with(s.cx, |view, _| view.sidebar().clone());
    assert_eq!(sidebar.read_with(s.cx, |sidebar, _| sidebar.editing()), Some(var));
    for when in ["before the sync", "after it"] {
        assert!(s.holds(|view, cx| view.sidebar().read(cx).keyboard_owner(cx)), "{when}");
        s.settle();
    }
}

#[gpui_kit::test]
fn a_search_started_under_a_menu_after_the_session_changed_takes_the_keyboard(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    let u = s.session("u").unwrap();
    for menu in MENUS_OVER_VAR {
        s.select(u);
        s.open_menu_over_var(menu);
        s.start_search();
        assert_eq!(s.menus_drawn(), 0, "{menu} closes");
        assert!(s.bar_holds(), "{menu}: the bar has the keyboard");
        s.end_search();
        assert!(s.terminal_focused(), "{menu}");
    }
}

#[gpui_kit::test]
fn an_add_session_menu_that_assistive_technology_opens_closes_the_row_menu(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    for dialog in [false, true] {
        s.open_var_row_menu();
        s.settle();
        press_id(s.cx, "add-session");
        s.settle();
        assert_eq!(s.menus_drawn(), 1, "one menu of the sidebar is open");
        assert!(!s.terminal_focused(), "and it has the keyboard");
        if dialog {
            open_gui_ask(&mut s);
            assert_eq!(s.menus_drawn(), 0, "the ask closes it");
        }
        s.cx.simulate_keystrokes(if dialog { "enter" } else { "escape" });
        s.settle();
        assert_eq!(s.menus_drawn(), 0);
        assert!(s.terminal_focused(), "the terminal has the keyboard back");
    }
}

/// The sidebar hides and shows again between two frames, as a zoom that ends at once does it.
#[gpui_kit::test]
fn an_add_session_menu_whose_button_goes_for_less_than_a_frame_closes(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    s.click("add-session");
    s.settle();
    assert_eq!(s.menus_drawn(), 1);

    let (view, id, core) = (s.view.clone(), s.window, &mut s.state.core);
    // the test window draws when the update ends
    view.update_in(s.cx, |view, window, cx| {
        for visible in [false, true] {
            core.library_mut().store_mut(id).unwrap().set_sidebar_visible(visible);
            let _ = view.sync(core, window, cx);
        }
    });
    s.settle();
    assert!(s.cx.debug_bounds("add-session").is_some(), "the button is back");
    assert_eq!(s.menus_drawn(), 0, "its menu is not");
    assert!(s.terminal_focused(), "the terminal has the keyboard");

    s.click("add-session");
    s.settle();
    assert_eq!(s.menus_drawn(), 1, "the button opens its menu again");
    assert!(!s.terminal_focused());
}

#[gpui_kit::test]
fn the_menus_settings_and_quit_reach_the_frontend(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.click("app-menu-button");
    s.click("app-menu-item-settings");
    s.settle();
    assert_eq!(
        s.state.take_frontend_work().settings,
        Some(s.window),
        "Settings… opens the Settings popup over the menu's window"
    );
    s.click("app-menu-button");
    s.click("app-menu-item-quit");
    s.settle();
    let work = s.state.take_frontend_work();
    if ngterm_core::is_ui_test_launch(&ngterm_core::paths::ProcessEnv) {
        assert!(work.quit);
    } else {
        assert!(!work.quit, "Quit asks first");
        assert_eq!(
            work.quit_prompt.as_deref(),
            Some(
                "This closes 1 window and 2 sessions, ending all running shells.\n\nYou can turn this confirmation \
                 back on in Settings ▸ General."
            )
        );
    }
}

// MARK: - the library's widgets in the chrome's colors

/// A fill as painted: its bounds in logical pixels and its color.
type Fill = (gpui_kit::Bounds<gpui_kit::Pixels>, gpui_kit::Hsla);

/// A terminal theme of `background` under `foreground` text.
fn themed(background: (u8, u8, u8), foreground: (u8, u8, u8)) -> TerminalConfig {
    let mut config = TerminalConfig::default();
    config.theme.background = ngterm_term::Rgb::new(background.0, background.1, background.2);
    config.theme.foreground = ngterm_term::Rgb::new(foreground.0, foreground.1, foreground.2);
    config
}

impl Shell<'_> {
    /// Paints the chrome, and the library's theme with it, in `config`'s colors, as the windows' sync does after a
    /// reload or an appearance flip; its colors.
    fn paint_chrome(&mut self, config: &TerminalConfig) -> ngterm_core::chrome::ChromeColors {
        let core = &self.state.core;
        let colors = self.cx.cx.update(|cx| {
            crate::chrome::sync(core, config, cx);
            crate::chrome::current(cx)
        });
        self.settle();
        colors
    }

    /// Every fill the last frame painted, back to front.
    fn fills(&mut self) -> Vec<Fill> {
        self.cx.update(|window, _| {
            let scale = window.scale_factor();
            let logical = |value: gpui_kit::ScaledPixels| px(value.0 / scale);
            window
                .painted_quads()
                .into_iter()
                .filter_map(|quad| {
                    let fill = quad.background.as_solid().filter(|fill| fill.a > 0.0)?;
                    let bounds = gpui_kit::Bounds {
                        origin: gpui_kit::point(logical(quad.bounds.origin.x), logical(quad.bounds.origin.y)),
                        size: size(logical(quad.bounds.size.width), logical(quad.bounds.size.height)),
                    };
                    Some((bounds, fill))
                })
                .collect()
        })
    }

    /// The fills `act` brings up: those painted after it that were not before.
    fn new_fills(&mut self, act: impl FnOnce(&mut Self)) -> Vec<Fill> {
        let before = self.fills();
        act(self);
        self.cx.run_until_parked();
        self.fills().into_iter().filter(|fill| !before.contains(fill)).collect()
    }

    /// The color element `selector` shows under the pointer, over the chrome color `under`: the front fill hovering
    /// brings up over its center.
    fn hovered(&mut self, selector: &'static str, under: ngterm_core::chrome::Rgb) -> gpui_kit::Hsla {
        let at = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"))
            .center();
        let fills = self.new_fills(|s| s.cx.simulate_mouse_move(at, None, gpui_kit::Modifiers::default()));
        let (_, fill) = fills
            .into_iter()
            .rfind(|(bounds, _)| bounds.contains(&at))
            .unwrap_or_else(|| panic!("hovering {selector} paints a fill"));
        // the pointer leaves for the terminal area, so the next hover starts from nothing
        self.cx.simulate_mouse_move(
            gpui_kit::point(px(700.), px(400.)),
            None,
            gpui_kit::Modifiers::default(),
        );
        self.cx.run_until_parked();
        crate::chrome::color(under, 1.0).blend(fill)
    }

    /// The panel a menu `open` brings up: the largest fill it paints.
    fn menu_panel(&mut self, open: impl FnOnce(&mut Self)) -> gpui_kit::Hsla {
        let area = |(bounds, _): &Fill| f32::from(bounds.size.width) * f32::from(bounds.size.height);
        let fills = self.new_fills(open);
        fills
            .into_iter()
            .max_by(|a, b| area(a).total_cmp(&area(b)))
            .expect("the menu paints its panel")
            .1
    }
}

/// The buttons' hovers and the library's dropdown and context menus paint in the chrome's colors on its dark and light
/// sides and after a flip either way, never the library's own light palette over a dark chrome.
#[gpui_kit::test]
fn the_hovers_and_menus_paint_in_the_chromes_dark_and_light(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let dark = themed((0x10, 0x20, 0x30), (0xe0, 0xe0, 0xe0));
    let light = themed((0xfa, 0xfa, 0xf5), (0x20, 0x20, 0x28));
    for (config, dark, when) in [
        (&dark, true, "dark"),
        (&light, false, "to light"),
        (&dark, true, "to dark"),
    ] {
        let colors = s.paint_chrome(config);
        let background = crate::chrome::color(colors.background, 1.0);
        for (selector, under) in [("add-session", colors.sidebar), ("app-menu-button", colors.background)] {
            let shown = s.hovered(selector, under);
            assert_eq!(shown.l < 0.5, dark, "{when}: {selector} hovered shows {shown:?}");
            assert_ne!(
                shown,
                crate::chrome::color(under, 1.0),
                "{when}: {selector}'s hover shows"
            );
        }
        // the app menu's dropdown, and a row under the pointer in it
        let panel = s.menu_panel(|s| s.click("app-menu-button"));
        assert_eq!(panel, background, "{when}: the app menu's panel");
        let shown = s.hovered("app-menu-item-settings", colors.background);
        assert_eq!(shown.l < 0.5, dark, "{when}: a menu row hovered shows {shown:?}");
        s.cx.simulate_keystrokes("escape");
        s.settle();
        assert!(!s.menu_open());
        // a sidebar row's context menu
        let row = s.cx.debug_bounds("row:var").expect("the row is laid out").center();
        let panel = s.menu_panel(|s| {
            s.cx.simulate_mouse_down(row, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
            s.cx.simulate_mouse_up(row, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
        });
        assert_eq!(panel, background, "{when}: the row's context menu");
        s.cx.simulate_keystrokes("escape");
        s.settle();
    }
}

/// Settings ▸ Appearance ▸ Window's opacity below 1 (upstream's `WindowAppearance.sync`): the window asks for a
/// transparent background (blurred behind with the blur on), its body paints the terminal background at that opacity,
/// and the title bar and the sidebar paint nothing opaque over it (the sidebar only its tint's wash); back at full
/// opacity everything is solid again.
#[gpui_kit::test]
fn a_translucent_window_paints_its_backing_at_the_opacity_and_no_opaque_chrome(cx: &mut TestAppContext) {
    use gpui_kit::WindowBackgroundAppearance as Appearance;
    use ngterm_core::settings_model::{AppearanceChange, SettingsChange};

    let mut s = shell(cx);
    let config = themed((0x20, 0x30, 0x40), (0xee, 0xee, 0xee));
    let requested = |s: &mut Shell<'_>| s.view.read_with(s.cx, |view, _| view.requested_appearance());
    let colors = s.paint_chrome(&config);
    assert_eq!(requested(&mut s), Appearance::Opaque);
    let solid = crate::chrome::color(colors.background, 1.0);
    let bar = s.cx.debug_bounds("titlebar").expect("the bar is drawn");
    assert!(
        s.fills()
            .iter()
            .any(|(bounds, fill)| *fill == solid && bounds.contains(&bar.center()))
    );

    let change = |s: &mut Shell<'_>, change: AppearanceChange| {
        s.state.core.change_settings(SettingsChange::Appearance(change));
        s.paint_chrome(&config)
    };
    let colors = change(&mut s, AppearanceChange::BackgroundOpacity(0.6));
    assert_eq!(requested(&mut s), Appearance::Transparent);
    let fills = s.fills();
    let backing = crate::chrome::color(colors.background, 0.6);
    assert!(
        fills
            .iter()
            .any(|(bounds, fill)| *fill == backing && bounds.contains(&bar.center())),
        "the body's backing at the opacity: {fills:?}"
    );
    let row = s.cx.debug_bounds("row:var").expect("the row is laid out");
    let sidebar_point = gpui_kit::point(row.origin.x + px(4.), row.origin.y + row.size.height + px(40.));
    assert!(
        !fills
            .iter()
            .any(|(bounds, fill)| fill.a >= 1.0 && (bounds.contains(&bar.center()) || bounds.contains(&sidebar_point))),
        "nothing opaque over the backing under the bar or the sidebar: {fills:?}"
    );
    change(&mut s, AppearanceChange::BackgroundBlur(12));
    assert_eq!(requested(&mut s), Appearance::Blurred);
    change(&mut s, AppearanceChange::BackgroundOpacity(1.0));
    assert_eq!(
        requested(&mut s),
        Appearance::Opaque,
        "opaque again, the blur kept for later"
    );
    assert!(
        s.fills()
            .iter()
            .any(|(bounds, fill)| *fill == solid && bounds.contains(&bar.center()))
    );
}

// MARK: - the Settings popup

/// Runs `command` in each terminal.
fn launcher_of(command: fn() -> ngterm_term::PaneCommand) -> crate::pane::Launcher {
    Rc::new(move |_: &ngterm_term::Launch| -> crate::terminal::Spawn {
        let command = command();
        Box::new(move |config: ngterm_term::PaneConfig| ngterm_term::Pane::spawn(&command, &config))
    })
}

impl Shell<'_> {
    /// Starts the program of the terminal shown.
    fn start_terminal(&mut self) -> (Entity<crate::terminal::TerminalView>, Rc<crate::terminal::Shared>) {
        let deck = self.view.read_with(self.cx, |view, _| view.deck().clone());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            self.settle();
            for grant in self.state.take_spawns() {
                deck.read_with(self.cx, |deck, _| deck.launch(&grant));
            }
            crate::terminal::run_frame(self.cx);
            std::thread::sleep(std::time::Duration::from_millis(5));
            let shown = deck.read_with(self.cx, |deck, _| {
                let pane = deck.shown_terminal()?;
                Some((pane.view.clone(), Rc::clone(pane.shared())))
            });
            if let Some(shown) = shown.filter(|(_, shared)| shared.pane().is_some()) {
                return shown;
            }
            assert!(std::time::Instant::now() < deadline, "the shown terminal to start");
        }
    }

    /// Waits until the terminal `view` shows `text`, and gives all that it shows, its rows joined: a long line wraps.
    fn wait_for(&mut self, view: &Entity<crate::terminal::TerminalView>, text: &str) -> String {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            self.settle();
            crate::terminal::run_frame(self.cx);
            std::thread::sleep(std::time::Duration::from_millis(5));
            let painted = view.read_with(self.cx, |view, _| view.painted().map(|frame| frame.lines().concat()));
            if let Some(painted) = painted.filter(|painted| painted.contains(text)) {
                return painted;
            }
            assert!(std::time::Instant::now() < deadline, "{text} to show");
        }
    }

    /// Opens the Settings popup over the window, as the landing of Settings… does.
    fn open_settings(&mut self) {
        let opening = self.cx.update(|_, cx| crate::settings::Opening::of(&self.state, cx));
        self.view
            .update_in(self.cx, |view, window, cx| view.open_settings(opening, window, cx));
        self.settle();
    }

    fn settings(&mut self) -> Option<Entity<SettingsView>> {
        self.view.read_with(self.cx, |view, _| view.settings().cloned())
    }

    /// Whether the Settings popup is up and holds the keyboard.
    fn settings_held(&mut self) -> bool {
        let Some(view) = self.settings() else {
            return false;
        };
        self.cx.update(|window, cx| view.read(cx).holds_keyboard(window, cx))
    }

    /// Hands the popup what the core holds now, as the windows' sync does.
    fn sync_settings(&mut self) {
        let snapshot = crate::settings::Snapshot::of(&self.state.core, self.state.applied_dark());
        self.view
            .update_in(self.cx, |view, window, cx| view.sync_settings(snapshot, window, cx));
        self.settle();
    }

    /// Moves the keyboard to the popup's control `id` with Tab, whatever the system of the test says.
    fn tab_to(&mut self, id: &'static str) {
        let view = self.settings().expect("the popup is up");
        view.update(self.cx, |view, _| view.full_keyboard = || true);
        for _ in 0..80 {
            settings_press(self.cx, "tab");
            if self.has_ring(id) {
                return;
            }
        }
        panic!("Tab never reaches {id}");
    }

    /// Presses `key`, and holds it down while it repeats.
    fn hold(&mut self, key: &'static str) {
        for is_held in [false, true, true] {
            key_down(self.cx, key, is_held);
            self.settle();
        }
        key_up(self.cx, key);
        self.settle();
    }

    fn right_click_pastes(&self) -> Option<bool> {
        self.state.core.settings().right_click_paste
    }

    /// Whether the ring is around the popup's control `id`.
    fn has_ring(&mut self, id: &'static str) -> bool {
        let control = self.cx.debug_bounds(id).expect("the control is drawn");
        settings_ring(self.cx).is_some_and(|ring| {
            ring.contains(&control.origin)
                && ring.contains(&control.bottom_right())
                && ring.size.width - control.size.width <= px(8.)
        })
    }

    fn settings_closed(&mut self) -> bool {
        let layer = self.view.read_with(self.cx, |view, _| view.has_layer(Layer::Settings));
        self.settings().is_none() && !layer && self.cx.debug_bounds("settings").is_none()
    }
}

/// GPUI draws its virtual system family in one weight if the system does not have that family.
#[test]
fn the_titles_of_the_settings_popup_are_semibold_in_the_family_of_the_theme() {
    let text = std::sync::Arc::new(crate::shaped_fonts::ShapedFonts::default());
    let mut cx = TestAppContext::build_with_text_system(gpui_kit::TestDispatcher::new(0), None, text.clone());
    let mut s = shell(&mut cx);
    s.cx.update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_family = "Resolved Sans".into());
    s.open_settings();
    let shaped = text.take(&["Settings", "Mouse", "General"], s.cx);
    for (title, weight) in [
        ("Settings", gpui_kit::FontWeight::SEMIBOLD),
        ("Mouse", gpui_kit::FontWeight::SEMIBOLD),
        ("General", gpui_kit::FontWeight::NORMAL),
    ] {
        let fonts: Vec<_> = shaped.iter().filter(|(line, ..)| line == title).collect();
        let expected = (title.to_owned(), "Resolved Sans".to_owned(), weight);
        assert_eq!(fonts, [&expected], "{title}");
    }
}

#[gpui_kit::test]
fn the_settings_popup_opens_inside_its_window_holds_the_keyboard_and_escape_closes_it(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    assert!(s.terminal_focused());
    s.click("app-menu-button");
    s.click("app-menu-item-settings");
    s.settle();
    assert!(s.state.take_frontend_work().settings.is_some());
    s.open_settings();
    assert!(s.view.read_with(s.cx, |view, _| view.has_layer(Layer::Settings)));
    // centered in the 800x500 window, upstream's 540 wide and shrunk to the window's height less the margins
    let panel = s.cx.debug_bounds("settings").expect("the popup is drawn in the window");
    assert_eq!((panel.size.width, panel.size.height), (px(540.), px(468.)));
    assert_eq!(panel.center(), gpui_kit::point(px(400.), px(250.)));
    assert!(s.cx.debug_bounds("settings-tab-general").is_some(), "its tabs");
    assert!(
        s.settings_held() && !s.terminal_focused(),
        "the popup holds the keyboard"
    );
    // its keys are its own: no Ctrl-Tab walk, no keymap chord, nothing typed into the terminal
    let switcher = s.view.read_with(s.cx, |view, _| view.switcher().clone());
    s.cx.simulate_keystrokes("ctrl-tab");
    assert!(!switcher.read_with(s.cx, |switcher, _| switcher.is_active()));
    let chord = s
        .state
        .core
        .keymap()
        .equivalent(ngterm_core::keymap::BuiltinAction::CommandPalette)
        .cloned()
        .expect("Command Palette has a chord");
    let _ = crate::keymap_dispatch::take_fired();
    s.cx.simulate_keystrokes(&keystroke(&chord));
    s.settle();
    assert!(
        crate::keymap_dispatch::take_fired().is_empty(),
        "the keymap is not reached"
    );
    assert!(s.state.core.palette_mode().is_none());
    assert!(s.settings_held());
    // the window's sync keeps the keyboard on it
    s.settle();
    assert!(s.settings_held() && !s.terminal_focused());
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(s.settings_closed(), "Escape closed it");
    assert!(s.terminal_focused(), "the terminal has the keyboard back");
}

#[gpui_kit::test]
fn the_phones_tab_is_absent_where_its_page_is_not_available(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.open_settings();
    assert!(s.cx.debug_bounds("settings-tab-key-mapping").is_some());
    assert!(s.cx.debug_bounds("settings-tab-phones").is_none());
}

#[gpui_kit::test]
fn the_add_phone_dialog_keeps_the_keyboard_when_its_focused_control_goes(cx: &mut TestAppContext) {
    let host = crate::settings::phones::tests::Host::new();
    cx.update(|cx| host.install(cx));
    let mut s = shell(cx);
    s.open_settings();
    s.click("settings-tab-phones");
    s.settle();
    s.click("settings-phones-add");
    s.settle();
    // the menu gives the keyboard back to the address button, which goes when the phone is added
    s.click("settings-phones-address");
    s.cx.simulate_keystrokes("escape");
    s.settle();
    host.scan("Pocket");
    crate::settings::phones::tests::pass(s.cx, std::time::Duration::from_secs(1));
    s.settle();
    assert!(s.cx.debug_bounds("settings-phones-added").is_some());
    s.cx.simulate_keystrokes("enter");
    s.settle();
    assert!(s.cx.debug_bounds("settings-phones-dialog").is_none());
    assert!(s.settings_held(), "the popup has the keyboard back");
}

/// The button's place is on the dimmed layer around the popup, where a press of the pointer closes it.
#[gpui_kit::test]
fn a_press_of_assistive_technology_on_a_button_out_of_view_keeps_settings_open(cx: &mut TestAppContext) {
    use ngterm_core::model::{AgentStatus, StatusShape};
    use ngterm_core::settings_model::{AgentStatusChange, SettingsChange};

    const MARGIN: gpui_kit::Pixels = px(16.);
    let id = "settings-status-reset";
    let mut s = shell(cx);
    s.state
        .core
        .change_settings(SettingsChange::AgentStatus(AgentStatusChange::Shape {
            status: AgentStatus::Blocked,
            shape: StatusShape::Diamond,
        }));
    s.open_settings();
    s.click("settings-tab-agent-status");
    s.settle();
    let (panel, button) = (s.cx.debug_bounds("settings").unwrap(), s.cx.debug_bounds(id).unwrap());
    let height = MARGIN + (button.center().y - panel.top()) + MARGIN / 2.;
    s.cx.simulate_resize(size(px(800.), height));
    s.settle();
    s.cx.activate_a11y();
    let (panel, place) = (
        s.cx.debug_bounds("settings").unwrap(),
        s.cx.debug_bounds(id).unwrap().center(),
    );
    assert!(
        place.y > panel.bottom() && place.y < height,
        "{place:?} under {panel:?}"
    );
    press_id(s.cx, id);
    s.settle();
    assert_eq!(s.state.core.settings().blocked_status_shape, None);
    assert!(!s.settings_closed());
}

#[gpui_kit::test]
fn nothing_under_a_dialog_takes_a_press_of_assistive_technology(cx: &mut TestAppContext) {
    let host = crate::settings::phones::tests::Host::new();
    cx.update(|cx| host.install(cx));
    let mut s = shell(cx);
    s.open_settings();
    s.click("settings-tab-phones");
    s.settle();
    s.cx.activate_a11y();
    press_id(s.cx, "app-menu-button");
    s.settle();
    assert!(s.cx.debug_bounds("app-menu-item-settings").is_none(), "no menu opens");
    assert!(!s.settings_closed());

    press_id(s.cx, "settings-phones-add");
    s.settle();
    assert!(s.cx.debug_bounds("settings-phones-dialog").is_some());
    for id in ["settings-close", "settings-tab-general"] {
        press_id(s.cx, id);
        s.settle();
        assert!(!s.settings_closed(), "{id}");
        assert!(s.cx.debug_bounds("settings-phones-dialog").is_some(), "{id}");
    }
    press_id(s.cx, "settings-phones-cancel");
    s.settle();
    assert!(s.cx.debug_bounds("settings-phones-dialog").is_none());
    press_id(s.cx, "settings-close");
    s.settle();
    assert!(s.settings_closed());

    let rename = FrontendAction::RenameWindow {
        window: s.window,
        name: "work".to_owned(),
    };
    let poster = s.state.poster().clone();
    s.cx.cx
        .update(|cx| crate::keymap_actions::perform(&poster, rename, false, cx));
    s.settle();
    press_id(s.cx, "sidebar-toggle-button");
    s.settle();
    assert!(s.alert_open());
    assert!(s.cx.debug_bounds("row:u").is_some(), "the sidebar stays");
}

#[gpui_kit::test]
fn a_press_of_assistive_technology_behind_a_popover_only_closes_it(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    for id in ["recent-sessions-button", "sidebar-toggle-button"] {
        press_id(s.cx, "recent-sessions-button");
        s.settle();
        assert!(s.view.read_with(s.cx, |view, _| view.has_layer(Layer::Popover)), "{id}");
        press_id(s.cx, id);
        s.settle();
        assert!(
            !s.view.read_with(s.cx, |view, _| view.has_layer(Layer::Popover)),
            "{id}"
        );
        assert!(s.cx.debug_bounds("row:u").is_some(), "the sidebar stays");
    }
}

/// An open menu keeps the keyboard from the terminal after the popover closes. A press can open a menu over another
/// one, so more than one can be open.
#[gpui_kit::test]
fn a_popover_opened_by_assistive_technology_closes_each_open_menu(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    for menus in [
        &["app-menu-button"][..],
        &["app-menu-button", "submenu"],
        &["row menu"],
        &["add-session"],
        &["app-menu-button", "add-session"],
        &["row menu", "app-menu-button"],
    ] {
        for menu in menus {
            match *menu {
                "submenu" => s.cx.simulate_keystrokes("down right"),
                "row menu" => {
                    s.open_var_row_menu();
                }
                button => press_id(s.cx, button),
            }
            s.settle();
        }
        assert_eq!(s.menus_drawn(), menus.len(), "{menus:?} are open");
        s.cx.simulate_keystrokes("down");
        press_id(s.cx, "recent-sessions-button");
        s.settle();
        assert!(!s.terminal_focused(), "{menus:?}: the popover has the keyboard");
        assert_eq!(s.menus_drawn(), 0, "{menus:?} are closed");
        assert!(
            s.view.read_with(s.cx, |view, _| view.has_layer(Layer::Popover)),
            "{menus:?}"
        );
        s.cx.simulate_keystrokes("escape");
        s.settle();
        assert!(
            !s.view.read_with(s.cx, |view, _| view.has_layer(Layer::Popover)),
            "{menus:?}"
        );
        assert!(s.terminal_focused(), "{menus:?}: the terminal has the keyboard back");
    }
}

#[gpui_kit::test]
fn a_press_of_assistive_technology_outside_an_open_menu_closes_it(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    press_id(s.cx, "app-menu-button");
    s.settle();
    assert_eq!(s.menus_drawn(), 1);
    press_id(s.cx, "sidebar-toggle-button");
    s.settle();
    assert_eq!(s.menus_drawn(), 0);
    assert!(s.cx.debug_bounds("row:u").is_none(), "the button acts too");
    assert!(s.terminal_focused());
}

/// File scrolls, and Open Recent is below its view.
#[gpui_kit::test]
fn a_press_of_assistive_technology_on_a_row_opens_its_submenu(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::Node;

    let mut s = shell(cx);
    s.cx.simulate_resize(size(px(1200.), px(1000.)));
    s.cx.activate_a11y();
    press_id(s.cx, "app-menu-button");
    s.settle();
    let row =
        |title: &'static str| move |node: &Node| node.role() == gpui_kit::Role::MenuItem && node.label() == Some(title);
    press_node(s.cx, "File", row("File"));
    s.settle();
    assert_eq!(s.menus_drawn(), 2, "File is open");

    let tree = s.cx.a11y_tree_update().unwrap();
    let bottom = |is: &dyn Fn(&Node) -> bool| {
        let nodes = tree.nodes.iter().filter(|(_, node)| is(node));
        nodes.map(|(_, node)| node.bounds().unwrap().y1).fold(0., f64::max)
    };
    let menus = bottom(&|node| node.role() == gpui_kit::Role::Menu);
    let scale = s.cx.update(|window, _| f64::from(window.scale_factor()));
    assert!(menus < 1000. * scale, "the window does not cut File");
    assert!(bottom(&row("Open Recent")) > menus + 20. * scale, "out of view");
    press_node(s.cx, "Open Recent", row("Open Recent"));
    s.settle();
    assert_eq!(s.menus_drawn(), 3, "Open Recent is open");
}

#[gpui_kit::test]
fn a_click_outside_the_settings_popup_closes_it_and_one_inside_does_not(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.open_settings();
    s.click("settings-tab-appearance");
    s.settle();
    let view = s.settings().expect("a click inside keeps it up");
    assert_eq!(
        view.read_with(s.cx, |view, _| view.tab()),
        crate::settings::Tab::Appearance
    );
    // nothing under the dimmed layer takes the click: the sidebar's row is not selected
    let row = s.cx.debug_bounds("row:u").expect("the row is laid out").center();
    s.cx.simulate_click(row, gpui_kit::Modifiers::default());
    s.settle();
    assert!(s.settings_closed(), "a click outside closed it");
    assert_eq!(
        s.active(),
        s.session("var"),
        "the click reached nothing under the layer"
    );
    assert!(s.terminal_focused());
    // the close button closes it too
    s.open_settings();
    s.click("settings-close");
    s.settle();
    assert!(s.settings_closed() && s.terminal_focused());
}

#[gpui_kit::test]
fn opening_settings_again_while_it_is_up_focuses_the_one_popup(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.open_settings();
    let first = s.settings().expect("up").entity_id();
    s.click("settings-tab-agent-status");
    // the keyboard wandered off (to the terminal, as a pane's click would give it)
    let deck = s.view.read_with(s.cx, |view, _| view.deck().clone());
    s.cx.update(|window, cx| {
        let target = deck.read(cx).focus_target(cx).expect("a terminal to focus");
        window.focus(&target, cx);
    });
    assert!(!s.settings_held());
    s.open_settings();
    let again = s.settings().expect("still up");
    assert_eq!(again.entity_id(), first, "the same popup");
    assert_eq!(
        again.read_with(s.cx, |view, _| view.tab()),
        crate::settings::Tab::AgentStatus,
        "on the tab it showed"
    );
    assert!(s.settings_held(), "holding the keyboard again");
}

/// Settings… landing again while a picker or a GUI ask is up over the popup leaves the keyboard on that dialog.
#[gpui_kit::test]
fn opening_settings_again_under_a_picker_or_an_ask_leaves_them_the_keyboard(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.open_settings();
    let id = open_pick(&mut s);
    let picker = |s: &mut Shell<'_>| s.holds(|view, cx| view.picker().map(|picker| picker.read(cx).focus_handle(cx)));
    assert!(picker(&mut s) && !s.settings_held());
    s.open_settings();
    assert!(picker(&mut s), "the picker keeps the keyboard");
    assert!(!s.settings_held(), "not the popup under it");
    s.cx.simulate_keystrokes("down enter");
    assert!(crate::keymap_dispatch::release_simulated("enter"));
    s.settle();
    assert!(pick_result(&mut s, &id).contains("beta"), "the picker took the keys");
    assert!(s.settings_held(), "the popup has the keyboard back");

    let dialog = open_gui_ask(&mut s);
    s.open_settings();
    assert!(ask_held(&mut s, &dialog), "the ask keeps the keyboard");
    assert!(!s.settings_held());
}

#[gpui_kit::test]
fn the_settings_popup_follows_the_core_gives_way_to_an_alert_and_goes_with_its_window(cx: &mut TestAppContext) {
    use ngterm_core::settings_model::{GeneralChange, SettingsChange};

    let mut s = shell(cx);
    s.open_settings();
    s.state
        .core
        .change_settings(SettingsChange::General(GeneralChange::ConfirmCloseSession(false)));
    s.sync_settings();
    let shown = s
        .settings()
        .unwrap()
        .read_with(s.cx, |view, _| view.snapshot().settings.confirm_close_session);
    assert_ne!(shown, Some(true), "the popup no longer shows the seeded value");
    assert_eq!(
        shown,
        s.state.core.settings().confirm_close_session,
        "the popup shows what the core holds"
    );
    // an alert over it takes the keyboard, and gives it back once answered
    let answers = Rc::default();
    open_prompt(&mut s, &answers);
    assert!(s.alert_open() && !s.settings_held());
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(!s.alert_open());
    assert!(
        s.settings().is_some() && s.settings_held(),
        "the popup has the keyboard back"
    );
    // the window closing takes it down
    let popup = s.settings().unwrap().downgrade();
    let view = s.view.clone();
    view.update_in(s.cx, |view, window, _| view.close(window));
    s.cx.run_until_parked();
    assert!(popup.upgrade().is_none(), "gone with its window");
}

/// A control that Tab moved to, and that something took the keyboard from.
#[gpui_kit::test]
fn the_control_that_had_the_keyboard_gets_it_back_from_an_alert_and_an_ask(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.open_settings();
    let control = "settings-link-open-mode";
    s.tab_to(control);

    let answers = Rc::default();
    open_prompt(&mut s, &answers);
    assert!(s.alert_open() && !s.settings_held());
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(s.has_ring(control), "after an alert");

    let dialog = open_gui_ask(&mut s);
    assert!(ask_held(&mut s, &dialog));
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(s.has_ring(control), "after an ask");
    settings_press(s.cx, "shift-tab");
    assert!(s.has_ring("settings-right-click-paste"), "Tab goes on from there");
}

#[gpui_kit::test]
fn the_tab_that_the_arrows_show_gets_the_keyboard_back_from_an_alert(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.open_settings();
    s.tab_to("settings-tab-general");
    key_down(s.cx, "right", false);
    open_prompt(&mut s, &Rc::default());
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(s.has_ring("settings-tab-appearance"));
}

#[gpui_kit::test]
fn a_key_held_to_answer_an_alert_or_an_ask_stops_there(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.open_settings();
    let control = "settings-right-click-paste";
    s.tab_to(control);
    for (key, ask) in [("enter", false), ("space", false), ("enter", true)] {
        let before = s.right_click_pastes();
        if ask {
            open_gui_ask(&mut s);
        } else {
            open_prompt(&mut s, &Rc::default());
        }
        assert!(!s.settings_held());
        s.hold(key);
        assert!(s.has_ring(control), "{key} answered, ask: {ask}");
        assert_eq!(s.right_click_pastes(), before, "{key}, ask: {ask}");
        settings_press(s.cx, key);
        s.settle();
        s.sync_settings();
        assert_ne!(
            s.right_click_pastes(),
            before,
            "the next {key} is the control's, ask: {ask}"
        );
    }
}

#[gpui_kit::test]
fn a_key_held_to_close_the_add_phone_dialog_does_no_more(cx: &mut TestAppContext) {
    for (key, done) in [
        ("enter", None),
        ("enter", Some("settings-phones-done")),
        ("escape", None),
    ] {
        let host = crate::settings::phones::tests::Host::new();
        cx.update(|cx| host.install(cx));
        let mut s = shell(cx);
        s.with_keys();
        s.open_settings();
        s.click("settings-tab-phones");
        s.settle();
        s.tab_to("settings-phones-add");
        settings_press(s.cx, "space");
        s.settle();
        host.scan("Pocket");
        crate::settings::phones::tests::pass(s.cx, std::time::Duration::from_secs(1));
        s.settle();
        if let Some(done) = done {
            s.tab_to(done);
        }
        s.hold(key);
        assert!(
            s.cx.debug_bounds("settings-phones-dialog").is_none(),
            "{key} on {done:?}"
        );
        assert!(s.has_ring("settings-phones-add"), "{key} on {done:?}");
    }
}

/// A window whose shown program asked for each press, repeat and release of a key.
fn recording_shell(cx: &mut TestAppContext) -> (Shell<'_>, Entity<crate::terminal::TerminalView>) {
    cx.executor().allow_parking();
    let mut s = shell_with(
        cx,
        launcher_of(|| {
            let script = "stty raw -echo; printf '\\033[>11uready'; exec cat -v";
            ngterm_term::PaneCommand::new("/bin/sh").arg("-c").arg(script)
        }),
    );
    s.with_keys();
    let (view, _) = s.start_terminal();
    s.wait_for(&view, "ready");
    (s, view)
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_that_the_program_holds_goes_up_after_the_app_took_the_key(cx: &mut TestAppContext) {
    // Ctrl goes down while Tab is held, so an autorepeat starts a walk through the sessions, which Escape ends
    let walk = ([("tab", false), ("ctrl-tab", true)], "escape", "^[[9u^[[9;5:3u");
    // macOS sent no release of the letter while Command was down, and its next press is a chord of the app
    let chord = (
        [("s", false), ("ctrl-shift-s", false)],
        "ctrl-shift-s",
        "^[[115u^[[115;6:3u",
    );
    for (presses, for_the_app, expected) in [walk, chord] {
        let (mut s, view) = recording_shell(cx);
        for (key, is_held) in presses {
            key_down(s.cx, key, is_held);
        }
        key_up(s.cx, presses[1].0);
        settings_press(s.cx, for_the_app);
        s.settle();
        assert!(s.terminal_focused());
        settings_press(s.cx, "x");
        let shown = s.wait_for(&view, "[120;1:3u");
        assert_eq!(
            shown.trim().trim_start_matches("ready"),
            format!("{expected}^[[120u^[[120;1:3u")
        );
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_escape_that_closes_settings_never_reaches_the_terminal(cx: &mut TestAppContext) {
    let (mut s, view) = recording_shell(cx);
    s.open_settings();
    settings_press(s.cx, "escape");
    s.settle();
    s.open_settings();
    s.hold("escape");
    assert!(s.settings_closed() && s.terminal_focused());

    settings_press(s.cx, "escape");
    settings_press(s.cx, "x");
    let shown = s.wait_for(&view, "[120;1:3u");
    let typed = shown.trim().trim_start_matches("ready");
    assert_eq!(
        typed, "^[[27u^[[27;1:3u^[[120u^[[120;1:3u",
        "only what went down in the terminal"
    );
}

#[gpui_kit::test]
fn return_presses_a_control_after_the_palette_took_one(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    open_palette(&mut s, ngterm_core::palette::PaletteMode::Sessions);
    settings_press(s.cx, "enter");
    s.settle();
    s.open_settings();
    s.tab_to("settings-right-click-paste");
    let before = s.right_click_pastes();
    settings_press(s.cx, "enter");
    s.settle();
    assert_ne!(s.right_click_pastes(), before);
}

#[gpui_kit::test]
fn a_button_that_its_own_press_removes_gives_the_keyboard_to_the_one_before_it(cx: &mut TestAppContext) {
    use ngterm_core::settings_model::SettingsChange;
    let mut s = shell(cx);
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path().to_str().unwrap().to_owned();
    s.state
        .core
        .change_settings(SettingsChange::ConfigDirectory(Some(directory)));
    s.open_settings();
    s.click("settings-tab-key-mapping");
    s.tab_to("settings-keymap-default");
    settings_press(s.cx, "space");
    s.settle();
    s.sync_settings();
    assert!(s.cx.debug_bounds("settings-keymap-default").is_none());
    assert!(s.has_ring("settings-keymap-choose"));
}

/// The library's widgets inside the popup paint in the chrome's colors: a picker's dropdown over a dark chrome is
/// dark, and a pick in it leaves the popup up.
#[gpui_kit::test]
fn the_settings_popups_menus_are_dark_over_a_dark_chrome(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let colors = s.paint_chrome(&themed((0x10, 0x20, 0x30), (0xe0, 0xe0, 0xe0)));
    s.open_settings();
    let panel = s.menu_panel(|s| s.click("settings-link-open-mode"));
    assert_eq!(panel, crate::chrome::color(colors.background, 1.0), "the picker's menu");
    s.cx.simulate_keystrokes("down down enter");
    s.settle();
    assert_eq!(
        s.state.core.settings().effective_link_open_mode(),
        ngterm_core::persist::settings::LinkOpenMode::Overlay
    );
    assert!(s.settings().is_some(), "a pick leaves the popup up");
}

impl Shell<'_> {
    /// The popup holds the keyboard and keeps every key: no Ctrl-Tab walk, no keymap chord; Escape is left to close it.
    fn settings_keeps_the_keys(&mut self, after: &str) {
        assert!(self.settings_held(), "{after}: the popup has the keyboard back");
        assert!(!self.terminal_focused(), "{after}: not the terminal under it");
        let switcher = self.view.read_with(self.cx, |view, _| view.switcher().clone());
        self.cx.simulate_keystrokes("ctrl-tab");
        assert!(
            !switcher.read_with(self.cx, |switcher, _| switcher.is_active()),
            "{after}: Ctrl-Tab walks nothing"
        );
        let chord = self
            .state
            .core
            .keymap()
            .equivalent(ngterm_core::keymap::BuiltinAction::CommandPalette)
            .cloned()
            .expect("Command Palette has a chord");
        let _ = crate::keymap_dispatch::take_fired();
        self.cx.simulate_keystrokes(&keystroke(&chord));
        self.settle();
        assert!(
            crate::keymap_dispatch::take_fired().is_empty(),
            "{after}: the keymap is not reached"
        );
        assert!(self.state.core.palette_mode().is_none(), "{after}: no palette opened");
        assert!(self.settings_held(), "{after}: still held");
    }
}

/// A picker, a GUI ask and the palette over the popup take the keyboard and, once answered or closed, hand it back to
/// the popup (never to nothing): its keys stay its own and Escape still closes it.
#[gpui_kit::test]
fn a_picker_an_ask_and_the_palette_over_the_settings_popup_give_it_the_keyboard_back(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.open_settings();
    let id = open_pick(&mut s);
    assert!(s.holds(|view, cx| view.picker().map(|picker| picker.read(cx).focus_handle(cx))));
    s.cx.simulate_keystrokes("down enter");
    // the picker's Enter is released, as a real key is (else the next Enter counts as its autorepeat)
    assert!(crate::keymap_dispatch::release_simulated("enter"));
    s.settle();
    assert!(pick_result(&mut s, &id).contains("beta"), "the picker answered");
    s.settings_keeps_the_keys("a picker answered");

    let dialog = open_gui_ask(&mut s);
    assert!(ask_held(&mut s, &dialog));
    s.cx.simulate_keystrokes("right enter");
    s.settle();
    assert!(!s.state.core.modal_pending(s.window), "the ask answered");
    s.settings_keeps_the_keys("an ask answered");

    open_palette(&mut s, ngterm_core::palette::PaletteMode::Actions);
    assert!(s.holds(|view, cx| view.palette().map(|palette| palette.read(cx).focus_handle(cx))));
    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(s.state.core.palette_mode().is_none(), "the palette closed");
    assert!(s.settings().is_some(), "the palette's Escape is its own");
    s.settings_keeps_the_keys("the palette closed");

    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(s.settings_closed(), "Escape closes the popup");
    assert!(s.terminal_focused());
}

/// A control that took the keyboard (a switch clicked) and is no longer drawn (another tab shown) leaves it on the
/// popup, and so does a picker's menu that closed.
#[gpui_kit::test]
fn a_control_gone_with_its_page_leaves_the_keyboard_on_the_settings_popup(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.open_settings();
    let panel = s
        .settings()
        .expect("up")
        .read_with(s.cx, gpui_kit::Focusable::focus_handle);
    s.click("settings-right-click-paste");
    s.settle();
    assert!(
        s.settings_held() && !s.cx.update(|window, _| panel.is_focused(window)),
        "the switch took the keyboard inside the popup"
    );
    s.click("settings-tab-appearance");
    s.settle();
    s.settings_keeps_the_keys("the switch's page went away");

    s.click("settings-tab-general");
    s.click("settings-link-open-mode");
    s.cx.simulate_keystrokes("down enter");
    s.settle();
    s.settings_keeps_the_keys("the picker's menu closed");

    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert!(s.settings_closed(), "Escape closes the popup");
    assert!(s.terminal_focused());
}

mod held_keys;
mod overlay_visibility;
mod redraws;

#[gpui_kit::test]
fn window_commands_resize_toggle_fullscreen_and_restore_keyboard_focus(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let id = s.window;
    let view = s.view.clone();
    assert_eq!(view.read_with(s.cx, |view, _| view.id()), id);
    view.update_in(s.cx, |view, window, cx| {
        view.apply(
            WindowRequest::Resize {
                window: id,
                size: WindowSize {
                    width: 940,
                    height: 660,
                },
            },
            0,
            window,
            cx,
        );
    });
    assert_eq!(s.cx.update(|window, _| window.bounds().size), size(px(940.), px(660.)));
    view.update_in(s.cx, |view, window, cx| {
        view.apply(WindowRequest::ToggleFullscreen(id), 0, window, cx);
    });
    assert!(s.cx.update(|window, _| window.is_fullscreen()));
    view.update_in(s.cx, |view, window, cx| {
        view.apply(WindowRequest::ToggleFullscreen(id), 0, window, cx);
    });
    assert!(!s.cx.update(|window, _| window.is_fullscreen()));
    s.cx.deactivate_window();
    view.update_in(s.cx, |view, window, cx| {
        view.apply(
            WindowRequest::Minimize {
                window: id,
                minimized: false,
            },
            0,
            window,
            cx,
        );
    });
    s.cx.run_until_parked();
    assert!(s.cx.update(|window, _| window.is_window_active()));
    assert!(s.terminal_focused());
}

#[gpui_kit::test]
fn the_window_managers_close_request_is_confirmed_then_the_model_closes_the_window(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    assert!(!s.cx.simulate_close(), "a live poster sends the close to the model");
    s.settle();
    let work = s.state.take_frontend_work();
    assert_eq!(work.window_closes.len(), 1);
    assert_eq!(work.window_closes[0].window, s.window);
    let view = s.view.clone();
    view.update_in(s.cx, |view, window, _| view.close(window));
    assert!(s.cx.cx.update(|cx| cx.windows().is_empty()));
}

/// The buttons are one kind everywhere (`chrome::button`): the sidebar footer's and the app menu's show their hover
/// text as the bar's own do, and take the same hover wash, see-through over the sidebar or the bar under them.
#[gpui_kit::test]
fn every_button_hints_and_hovers_as_the_bars_own(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.settle();
    let colors = s.cx.cx.update(|cx| crate::chrome::current(cx));
    let wash = crate::chrome::color(colors.foreground, f64::from(crate::chrome::button::HOVER));
    let away = gpui_kit::point(px(700.), px(400.));
    for (selector, under) in [
        ("sidebar-toggle-button", colors.background),
        ("app-menu-button", colors.background),
        ("new-workspace", colors.sidebar),
        ("add-session", colors.sidebar),
    ] {
        let shown = s.hovered(selector, under);
        assert_eq!(
            shown,
            crate::chrome::color(under, 1.0).blend(wash),
            "{selector}'s hover"
        );
        let button = s.cx.debug_bounds(selector).expect("the button is drawn");
        let fills = s.new_fills(|s| {
            s.cx.simulate_mouse_move(button.center(), None, gpui_kit::Modifiers::default());
            s.cx.run_until_parked();
            s.cx.executor().advance_clock(std::time::Duration::from_secs(2));
        });
        assert!(
            fills.iter().any(|(bounds, _)| !button.contains(&bounds.center())),
            "{selector} shows its hover text: {fills:?}"
        );
        s.cx.simulate_mouse_move(away, None, gpui_kit::Modifiers::default());
        s.cx.executor().advance_clock(std::time::Duration::from_secs(2));
        s.cx.run_until_parked();
    }
}

// MARK: - the sidebar search (this build's own)

impl Shell<'_> {
    fn sidebar_search(&self) -> String {
        self.state
            .core
            .library()
            .store(self.window)
            .map(|store| store.sidebar_search().query().to_owned())
            .unwrap_or_default()
    }

    /// Fires Search Sessions…'s chord and lands the frontend half it leaves, as the app's landing does.
    fn search_chord(&mut self) {
        self.cx.simulate_keystrokes("ctrl-alt-shift-f");
        // the release a keyboard sends, which the simulated keystroke leaves out: the monitor takes the next press of
        // the key for a fresh one
        let keystroke = gpui_kit::Keystroke::parse("ctrl-alt-shift-f").unwrap();
        self.cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
        self.settle();
        for (action, close_grace) in self.state.take_frontend_work().actions {
            self.land_action(action, close_grace);
        }
    }

    /// Runs `action` from the app, as the landing runs it: the window is not being updated, and it syncs again only
    /// when something asks for that.
    fn land_action(&mut self, action: FrontendAction, close_grace: bool) {
        let poster = self.state.poster().clone();
        self.cx
            .cx
            .update(|cx| crate::keymap_actions::perform(&poster, action, close_grace, cx));
        if !self.posted.0.lock().unwrap().is_empty() {
            self.settle();
        }
    }

    /// Rename Session on the shown session, as its chord runs it.
    fn rename_shown(&mut self) {
        let (window, session) = (self.window, self.active().unwrap());
        self.land_action(FrontendAction::RenameSession { window, session }, false);
    }

    fn search_field_holds(&mut self) -> bool {
        self.holds(|view, cx| Some(view.search_field().read(cx).focus_handle(cx)))
    }

    fn sidebar_labels(&mut self) -> Vec<String> {
        self.view.read_with(self.cx, |view, cx| {
            view.sidebar()
                .read(cx)
                .rows()
                .iter()
                .map(|row| row.label.clone())
                .collect()
        })
    }

    /// Adds a session at `cwd` to the first workspace, in the background.
    fn add_background(&mut self, cwd: &str) -> Uuid {
        let store = self.state.core.library_mut().store_mut(self.window).unwrap();
        let workspace = store.workspaces()[0].id();
        let id = store
            .add_session(
                workspace,
                ngterm_core::model::NewSession {
                    select: false,
                    ..ngterm_core::model::NewSession::at_cwd(cwd)
                },
            )
            .unwrap();
        self.state.settle();
        self.settle();
        id
    }
}

#[gpui_kit::test]
fn the_search_chord_types_into_the_field_and_return_opens_the_cursors_match(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let srv = s.add_background("/srv");
    let var = s.session("var").unwrap();
    assert!(
        s.cx.debug_bounds("sidebar-search").is_some(),
        "the field sits in the title bar"
    );
    assert!(s.terminal_focused());

    s.search_chord();
    assert!(s.search_field_holds(), "the chord gives the field the keyboard");
    s.cx.simulate_keystrokes("r");
    s.settle();
    assert_eq!(s.sidebar_search(), "r");
    assert_eq!(s.sidebar_labels(), ["workspace 1", "var", "srv"], "u does not match");
    assert!(
        s.cx.debug_bounds("search-cursor").is_some(),
        "the first match is marked"
    );

    // Down moves the cursor; Return opens it and gives its terminal the keyboard, the search kept
    s.cx.simulate_keystrokes("down enter");
    s.settle();
    assert_eq!(s.active(), Some(srv));
    assert!(s.terminal_focused(), "the match's terminal has the keyboard");
    assert!(!s.search_field_holds());
    assert_eq!(s.sidebar_search(), "r");
    assert!(
        s.cx.debug_bounds("search-cursor").is_none(),
        "no cursor mark once the field lets go"
    );
    let _ = var;
}

#[gpui_kit::test]
fn escape_empties_the_search_and_gives_the_terminal_the_keyboard_back(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.search_chord();
    s.cx.simulate_keystrokes("z z");
    s.settle();
    assert_eq!(s.sidebar_search(), "zz");
    assert_eq!(s.sidebar_labels(), Vec::<String>::new(), "nothing matches");
    assert!(
        s.cx.debug_bounds("sidebar-search-empty").is_some(),
        "the empty hint shows"
    );
    let empty = s
        .view
        .read_with(s.cx, |view, cx| view.sidebar().read(cx).rows().is_empty());
    assert!(empty);

    s.cx.simulate_keystrokes("escape");
    s.settle();
    assert_eq!(s.sidebar_search(), "");
    assert!(s.terminal_focused());
    assert!(s.cx.debug_bounds("sidebar-search-empty").is_none());
    assert_eq!(s.sidebar_labels(), ["workspace 1", "u", "var"]);
}

#[gpui_kit::test]
fn the_empty_hints_link_and_the_clear_button_empty_the_field_and_keep_its_keyboard(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.search_chord();
    s.cx.simulate_keystrokes("q");
    s.settle();
    assert_eq!(s.sidebar_search(), "q");
    s.click("sidebar-search-empty-clear");
    s.settle();
    assert_eq!(s.sidebar_search(), "");
    assert!(s.search_field_holds());
    let text = s.view.read_with(s.cx, |view, cx| view.search_field().read(cx).text(cx));
    assert_eq!(text, "");

    s.cx.simulate_keystrokes("v");
    s.settle();
    s.click("sidebar-search-clear");
    s.settle();
    assert_eq!(s.sidebar_search(), "");
    assert!(
        s.search_field_holds(),
        "the clear button keeps the keyboard in the field"
    );
}

impl Shell<'_> {
    /// The search field's box and the room its input lays text out in, as last painted.
    fn search_room(&mut self) -> (gpui_kit::Bounds<gpui_kit::Pixels>, gpui_kit::Bounds<gpui_kit::Pixels>) {
        let field = self.cx.debug_bounds("sidebar-search").expect("the field is drawn");
        let text = self
            .view
            .read_with(self.cx, |view, cx| view.search_field().read(cx).text_bounds(cx));
        (field, text.expect("the input laid its text out"))
    }

    /// How wide `text` is in the field's text size and the theme's font, which `chrome::window_root` gives the app.
    fn search_text_width(&mut self, text: &str) -> gpui_kit::Pixels {
        use gpui_kit::component::ActiveTheme as _;
        self.cx.update(|window, cx| {
            let mut style = window.text_style();
            style.font_family = cx.theme().font_family.clone();
            let run = style.to_run(text.len());
            window
                .text_system()
                .shape_line(
                    text.to_owned().into(),
                    px(crate::sidebar_search::TEXT_SIZE),
                    &[run],
                    None,
                )
                .width
        })
    }
}

#[gpui_kit::test]
fn the_field_shows_its_text_whole_at_the_default_and_the_narrowest_sidebar(cx: &mut TestAppContext) {
    // the box's border and insets, the magnifier and its trailing space, the clear button's room and the gaps
    const CHROME: f32 = 2. + 7. + 3. + 13. + 2. + 18. + 2. * 4.;
    // the room the input keeps after its caret before it scrolls the text left
    const CARET_ROOM: f32 = 10.;
    let mut s = shell(cx);
    s.with_keys();
    let (field, text) = s.search_room();
    assert!(
        text.size.width >= field.size.width - px(CHROME + 0.5),
        "the input adds no inset of its own: {text:?} in {field:?}"
    );
    let placeholder = s.search_text_width(crate::sidebar_search::PLACEHOLDER);
    assert!(
        placeholder <= text.size.width,
        "the placeholder ({placeholder:?}) shows whole at the default width: {text:?}"
    );

    s.state
        .core
        .library_mut()
        .store_mut(s.window)
        .unwrap()
        .set_sidebar_width(ngterm_core::model::SIDEBAR_WIDTH_MIN);
    s.state.settle();
    s.settle();
    let (_, text) = s.search_room();
    let query = s.search_text_width("notes");
    assert!(
        query + px(CARET_ROOM) <= text.size.width,
        "a short query ({query:?}) shows whole, its first letter uncut, in the narrowest sidebar: {text:?}"
    );
}

#[gpui_kit::test]
fn a_ctrl_tab_walk_from_the_field_gives_the_picked_terminal_the_keyboard(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let u = s.session("u").unwrap();
    s.search_chord();
    s.cx.simulate_keystrokes("v");
    s.settle();
    assert!(s.search_field_holds());
    s.cx.simulate_keystrokes("ctrl-tab");
    s.cx.simulate_modifiers_change(gpui_kit::Modifiers::default());
    s.settle();
    assert_eq!(s.active(), Some(u), "Control's release selected the walk's pick");
    assert!(!s.search_field_holds(), "the walk takes the keyboard from the field");
    assert!(s.terminal_focused(), "the picked session's terminal has the keyboard");
    assert_eq!(s.sidebar_search(), "v", "the search stays");
}

#[gpui_kit::test]
fn the_field_keeps_its_text_and_keyboard_through_a_selection_made_elsewhere(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let u = s.session("u").unwrap();
    s.search_chord();
    s.cx.simulate_keystrokes("v");
    s.settle();
    // a script selects another session while the user types
    let store = s.state.core.library_mut().store_mut(s.window).unwrap();
    store.select_session(Some(u));
    s.state.settle();
    s.settle();
    assert!(
        s.search_field_holds(),
        "the selection change does not take the field's keyboard"
    );
    s.cx.simulate_keystrokes("a");
    s.settle();
    assert_eq!(s.sidebar_search(), "va");

    // hiding and showing the sidebar keeps the text
    s.cx.simulate_keystrokes("escape");
    s.settle();
    s.search_chord();
    s.cx.simulate_keystrokes("v");
    s.settle();
    s.state
        .core
        .library_mut()
        .store_mut(s.window)
        .unwrap()
        .toggle_sidebar_visible();
    s.state.settle();
    s.settle();
    assert!(
        s.cx.debug_bounds("sidebar-search").is_none(),
        "no field without the sidebar"
    );
    assert!(!s.search_field_holds());
    assert!(
        s.terminal_focused(),
        "the keyboard goes back to the terminal with the field"
    );
    s.search_chord();
    assert!(
        s.state.core.library().store(s.window).unwrap().sidebar().visible,
        "the chord shows the sidebar"
    );
    assert!(s.search_field_holds());
    assert_eq!(s.sidebar_search(), "v");
    let text = s.view.read_with(s.cx, |view, cx| view.search_field().read(cx).text(cx));
    assert_eq!(text, "v");
}

#[gpui_kit::test]
fn keys_typed_right_after_the_search_chord_reach_the_field(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    // no turn of the app between the chord and the keys: the window takes the chord itself
    s.cx.simulate_keystrokes("ctrl-alt-shift-f v a");
    assert!(s.search_field_holds());
    s.settle();
    assert_eq!(s.sidebar_search(), "va");
    assert!(
        s.state.take_frontend_work().actions.is_empty(),
        "the keymap does not run the action a second time"
    );
    // a second chord selects the text, so typing replaces it
    s.cx.simulate_keystrokes("ctrl-alt-shift-f u");
    s.settle();
    assert_eq!(s.sidebar_search(), "u");
}

#[gpui_kit::test]
fn with_the_toolbar_hidden_the_search_field_sits_atop_the_sidebar(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let in_bar = s.cx.debug_bounds("sidebar-search").expect("the field is drawn");
    s.state
        .core
        .update_settings(|settings| settings.toolbar_mode = Some("hidden".to_owned()));
    s.state.settle();
    s.settle();
    let atop = s.cx.debug_bounds("sidebar-search").expect("the field is still drawn");
    let first_row = s.cx.debug_bounds("row:workspace 1").expect("the rows are drawn");
    assert!(atop.top() > in_bar.top(), "below where the title bar put it");
    assert!(atop.bottom() <= first_row.top(), "above the rows");
    s.search_chord();
    s.cx.simulate_keystrokes("v");
    s.settle();
    assert_eq!(s.sidebar_search(), "v");
    assert_eq!(s.sidebar_labels(), ["workspace 1", "var"]);
}

#[gpui_kit::test]
fn the_search_chord_leaves_the_keyboard_alone_while_a_zoom_covers_the_sidebar(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let (window, session) = (s.window, s.active().unwrap());
    let target = ngterm_core::zoom::SurfaceId {
        session,
        surface: ngterm_core::zoom::ZoomSurface::Primary,
    };
    s.state.core.set_zoom_target(window, Some(target));
    s.state.settle();
    s.settle();
    assert!(s.state.core.zoom_target(window).is_some());
    assert!(!s.view.read_with(s.cx, |view, cx| view.sidebar().read(cx).is_shown()));
    // the window leaves a covered sidebar's chord to the keymap, and the core disables the action under a cover, as
    // its menu item: the field out of sight never takes the keyboard
    s.cx.simulate_keystrokes("ctrl-alt-shift-f");
    s.settle();
    let actions = s.state.take_frontend_work().actions;
    assert!(actions.is_empty(), "{actions:?}");
    assert!(!s.search_field_holds());
    assert!(s.terminal_focused());
}

#[gpui_kit::test]
fn a_click_on_a_match_gives_its_terminal_the_keyboard_and_keeps_the_search(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let srv = s.add_background("/srv");
    s.search_chord();
    s.cx.simulate_keystrokes("r");
    s.settle();
    assert_eq!(s.sidebar_labels(), ["workspace 1", "var", "srv"]);
    assert!(s.search_field_holds());
    // the sidebar's selection asks for the pane focus, which takes the keyboard from the field
    s.click("row:srv");
    s.settle();
    assert_eq!(s.active(), Some(srv));
    assert!(!s.search_field_holds(), "the click takes the keyboard from the field");
    assert!(s.terminal_focused(), "the clicked session's terminal has the keyboard");
    assert_eq!(s.sidebar_search(), "r", "the search stays");
}

#[gpui_kit::test]
fn a_sequence_that_ends_in_the_search_chord_fires_its_own_action(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let (keymap, diagnostics) = ngterm_core::keymap::parse_keymap(
        "map ctrl+x>ctrl+alt+shift+f toggle_sidebar\n",
        &ngterm_core::keymap::linux_defaults(),
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    crate::keymap_dispatch::load_keymap(&keymap);
    let _ = crate::keymap_dispatch::take_fired();
    s.cx.simulate_keystrokes("ctrl-x ctrl-alt-shift-f");
    assert!(
        !s.search_field_holds(),
        "the window leaves the sequence's tail to the keymap"
    );
    let fired = crate::keymap_dispatch::take_fired();
    assert!(
        fired.iter().any(|fired| matches!(
            fired,
            crate::keymap_dispatch::Fired::Builtin(ngterm_core::keymap::BuiltinAction::ToggleSidebar)
        )),
        "{fired:?}"
    );
    assert!(!crate::keymap_dispatch::sequence_is_live());
}

#[gpui_kit::test]
fn the_search_cursor_scrolls_into_view(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    for index in 0..30 {
        s.add_background(&format!("/proj{index:02}"));
    }
    s.search_chord();
    s.cx.simulate_keystrokes("p r o j");
    s.settle();
    for _ in 0..29 {
        s.cx.simulate_keystrokes("down");
        s.settle();
    }
    let cursor =
        s.cx.debug_bounds("search-cursor")
            .expect("the cursor's match is marked");
    let viewport = s.cx.update(|window, _| window.viewport_size());
    assert!(
        cursor.bottom() <= viewport.height,
        "the last match is in view: {cursor:?} in {viewport:?}"
    );
}

#[gpui_kit::test]
fn the_search_cursor_scrolls_into_view_when_the_field_gets_the_keyboard_back(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    for index in 0..30 {
        s.add_background(&format!("/proj{index:02}"));
    }
    s.search_chord();
    s.cx.simulate_keystrokes("p r o j");
    s.settle();
    // the cursor stays on the first match; the list scrolls down and a click on the last match takes the keyboard
    let first = s.cx.debug_bounds("row:proj00").expect("the first match is drawn");
    // the list's top: the workspace's header row, above the first match before any scroll
    let top = s.cx.debug_bounds("row:workspace 1").expect("the header is drawn").top();
    s.cx.simulate_event(gpui_kit::ScrollEvent {
        position: first.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., -100.)),
        ..gpui_kit::ScrollEvent::default()
    });
    s.settle();
    let out_of_view = |s: &mut Shell| {
        s.cx.debug_bounds("search-cursor")
            .is_some_and(|cursor| cursor.top() < top)
    };
    assert!(out_of_view(&mut s), "the cursor's match scrolled away");
    s.click("row:proj29");
    s.settle();
    assert!(s.terminal_focused());
    // the window's hook gives the field the keyboard at once, with no model sync
    s.cx.simulate_keystrokes("ctrl-alt-shift-f");
    assert!(s.search_field_holds());
    assert!(!out_of_view(&mut s), "the cursor's match is in view again");
}

#[gpui_kit::test]
fn a_leader_that_ran_out_leaves_the_search_chord_to_the_window(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let (keymap, diagnostics) =
        ngterm_core::keymap::parse_keymap("map ctrl+x>g toggle_sidebar\n", &ngterm_core::keymap::linux_defaults());
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    crate::keymap_dispatch::load_keymap(&keymap);
    s.cx.simulate_keystrokes("ctrl-x");
    assert!(crate::keymap_dispatch::sequence_is_live());
    crate::keymap_dispatch::run_sequence_out();
    let _ = crate::keymap_dispatch::take_fired();
    s.cx.simulate_keystrokes("ctrl-alt-shift-f");
    assert!(s.search_field_holds(), "the field has the keyboard at once");
    assert!(!crate::keymap_dispatch::sequence_is_live());
    assert!(crate::keymap_dispatch::take_fired().is_empty());
}

#[gpui_kit::test]
fn a_live_leader_that_the_search_chord_does_not_advance_ends_and_the_field_takes_the_keyboard(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let (keymap, diagnostics) =
        ngterm_core::keymap::parse_keymap("map ctrl+x>g toggle_sidebar\n", &ngterm_core::keymap::linux_defaults());
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    crate::keymap_dispatch::load_keymap(&keymap);
    s.cx.simulate_keystrokes("ctrl-x");
    assert!(crate::keymap_dispatch::sequence_is_live());
    let _ = crate::keymap_dispatch::take_fired();
    s.cx.simulate_keystrokes("ctrl-alt-shift-f");
    assert!(s.search_field_holds(), "the field has the keyboard at once");
    assert!(!crate::keymap_dispatch::sequence_is_live(), "the chord ends the leader");
    // the leader's tail now types into the field, not the keymap
    s.cx.simulate_keystrokes("g");
    assert!(crate::keymap_dispatch::take_fired().is_empty());
}

/// A Windows page reports the search chord before the leader's tail that its script stopped earlier: the tail still
/// fires against the leader that the chord ended, through the window's real dispatch, and the field that has the
/// keyboard now does not get it or its later autorepeat (as text, or as Enter's open).
#[cfg(all(feature = "html", windows))]
#[gpui_kit::test]
fn a_stopped_tail_typed_before_the_search_chord_fires_and_skips_the_field(cx: &mut TestAppContext) {
    let page_key = |text: &str, code: &str| {
        let keystroke = crate::parse_keystroke(text).with_simulated_ime();
        let keycode = crate::terminal::input::xkb_keycode(code).unwrap();
        (keystroke, keycode)
    };
    let epoch_ms = || {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        u64::try_from(since.as_millis()).unwrap()
    };
    for (tail, bound, code) in [("g", "g", "KeyG"), ("enter", "return", "Enter")] {
        // the previous case's keys are forgotten, as no release reached them
        crate::keymap_dispatch::forget_keys();
        let mut s = shell(cx);
        s.with_keys();
        // one `map` line per action: a second one for the same action replaces the first
        let (keymap, diagnostics) = ngterm_core::keymap::parse_keymap(
            &format!("map ctrl+x>{bound} toggle_sidebar\n"),
            &ngterm_core::keymap::linux_defaults(),
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        crate::keymap_dispatch::load_keymap(&keymap);
        s.cx.simulate_keystrokes("ctrl-x");
        assert!(crate::keymap_dispatch::sequence_is_live());
        let _ = crate::keymap_dispatch::take_fired();
        // the tail goes down after the leader and repeats before the chord; the gaps outlast the millisecond clock's
        // rounding
        std::thread::sleep(std::time::Duration::from_millis(5));
        let tail_at = epoch_ms();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let repeat_at = epoch_ms();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let (chord, chord_code) = page_key("ctrl-alt-shift-f", "KeyF");
        assert!(crate::keymap_dispatch::takes(&crate::keymap_dispatch::page_stroke(
            &chord, chord_code, false
        )));
        s.cx.update(|window, cx| {
            crate::keymap_dispatch::dispatch_page_key(&chord, chord_code, false, window, cx);
            crate::keymap_dispatch::release_dispatched();
        });
        assert!(s.search_field_holds(), "{tail}: the chord gives the field the keyboard");
        assert!(
            !crate::keymap_dispatch::sequence_is_live(),
            "{tail}: the chord ends the leader"
        );
        assert!(crate::keymap_dispatch::take_fired().is_empty());
        let (key, keycode) = page_key(tail, code);
        let taken = s.cx.update(|window, cx| {
            let taken = crate::keymap_dispatch::dispatch_stopped_key(&key, keycode, false, tail_at, window, cx);
            crate::keymap_dispatch::release_dispatched();
            taken
        });
        assert!(taken, "{tail}: the keymap takes the stopped tail");
        assert_eq!(crate::keymap_dispatch::take_fired().len(), 1, "{tail}: the tail fires");
        assert!(!crate::keymap_dispatch::sequence_is_live());
        // the tail's autorepeat, stopped before the chord as well, comes later still: it stays consumed
        let repeat = s.cx.update(|window, cx| {
            let taken = crate::keymap_dispatch::dispatch_stopped_key(&key, keycode, true, repeat_at, window, cx);
            crate::keymap_dispatch::release_dispatched();
            taken
        });
        assert!(repeat, "{tail}: the keymap keeps the tail's autorepeat");
        assert!(
            crate::keymap_dispatch::take_fired().is_empty(),
            "{tail}: the autorepeat does not fire again"
        );
        let text = s.view.read_with(s.cx, |view, cx| view.search_field().read(cx).text(cx));
        assert_eq!(text, "", "{tail}: the field does not get the tail or its autorepeat");
        s.settle();
        assert_eq!(s.sidebar_search(), "");
    }
}

#[gpui_kit::test]
fn a_sync_before_the_typed_text_lands_does_not_rewind_the_field(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.search_chord();
    s.cx.simulate_keystrokes("v");
    assert!(!s.posted.0.lock().unwrap().is_empty(), "the text is still on its way");
    // the window syncs (a selection made elsewhere) before the posted text runs
    let (view, core) = (s.view.clone(), &mut s.state.core);
    view.update_in(s.cx, |view, window, cx| view.sync(core, window, cx));
    let text = s.view.read_with(s.cx, |view, cx| view.search_field().read(cx).text(cx));
    assert_eq!(text, "v", "the model's older empty text is not pushed back");
    s.settle();
    assert_eq!(s.sidebar_search(), "v");
    let text = s.view.read_with(s.cx, |view, cx| view.search_field().read(cx).text(cx));
    assert_eq!(text, "v");
}

/// Upstream's #1001 through the window: a modifier change reaches the deck from the window's root, so the label of a
/// terminal goes when the link modifier goes up while the sidebar's search field holds the keyboard.
#[gpui_kit::test]
fn releasing_the_link_modifier_clears_the_label_of_a_terminal_without_the_keyboard(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let mut s = shell_with(cx, launcher_of(crate::pane::tests::idle_command));
    let (view, shared) = s.start_terminal();
    let link = "https://example.com/w";
    shared.pane().unwrap().write(format!("{link}\n").as_bytes()).unwrap();
    s.wait_for(&view, link);
    let origin = s.cx.debug_bounds("deck").expect("the deck is laid out").origin;
    let (cell_x, cell_y) = shared.cell_size();
    let modifiers = gpui_kit::Modifiers {
        platform: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..gpui_kit::Modifiers::default()
    };
    for column in 0..20_u32 {
        #[expect(clippy::cast_possible_truncation, reason = "test coordinates")]
        let at = origin
            + gpui_kit::point(
                px((4.0 + (f64::from(column) + 0.5) * cell_x) as f32),
                px((4.0 + 0.5 * cell_y) as f32),
            );
        s.cx.simulate_mouse_move(at, None, modifiers);
        if view.read_with(s.cx, |view, _| view.link_target().is_some()) {
            break;
        }
    }
    assert_eq!(view.read_with(s.cx, |view, _| view.link_label()).as_deref(), Some(link));
    let field = s
        .view
        .read_with(s.cx, |view, cx| view.search_field.read(cx).focus_handle(cx));
    s.cx.update(|window, cx| field.focus(window, cx));
    s.cx.run_until_parked();
    assert!(!s.terminal_focused());
    assert_eq!(view.read_with(s.cx, |view, _| view.link_label()).as_deref(), Some(link));
    s.cx.simulate_modifiers_change(gpui_kit::Modifiers::default());
    assert_eq!(view.read_with(s.cx, |view, _| view.link_label()), None);
    shared.teardown();
}

#[gpui_kit::test]
fn the_terminal_has_the_keyboard_as_soon_as_an_alert_is_gone(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let answers = Rc::default();
    open_prompt(&mut s, &answers);
    assert!(s.alert_open() && !s.terminal_focused(), "the prompt holds the keyboard");
    s.cx.simulate_keystrokes("escape");
    assert!(!s.alert_open());
    // before the window's next sync: a key typed now must not be lost
    assert!(s.terminal_focused(), "the terminal has the keyboard back");
}

/// A session that the window does not show.
fn hidden_session(s: &mut Shell<'_>) -> Uuid {
    let shown = s.active().unwrap();
    let store = s.state.core.library().store(s.window).unwrap();
    let mut sessions = store.sessions().map(ngterm_core::model::Session::id);
    sessions.find(|id| *id != shown).unwrap()
}

#[gpui_kit::test]
fn a_session_selected_while_a_prompt_waits_has_the_keyboard_until_the_prompt_takes_it(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let other = hidden_session(&mut s);
    open_prompt_before_the_sync(&mut s, &Rc::default());
    s.settle();
    s.select(other);
    assert!(s.alert_open() && s.active() == Some(other) && s.terminal_focused());
    crate::terminal::run_frame(s.cx);
    assert!(!s.terminal_focused(), "the prompt has the keyboard");
    s.cx.simulate_keystrokes("escape");
    assert!(!s.alert_open() && s.terminal_focused());
}

#[gpui_kit::test]
fn keys_typed_right_after_the_search_chord_reach_the_field_while_a_prompt_waits(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    open_prompt_before_the_sync(&mut s, &Rc::default());
    s.settle();
    s.cx.simulate_keystrokes("ctrl-alt-shift-f v a");
    assert!(s.alert_open() && s.search_field_holds());
    s.settle();
    assert_eq!(s.sidebar_search(), "va");
    crate::terminal::run_frame(s.cx);
    assert!(!s.search_field_holds(), "the prompt has the keyboard");
    s.cx.simulate_keystrokes("escape");
    assert!(!s.alert_open());
}

#[gpui_kit::test]
fn a_menu_stays_open_until_a_prompt_takes_the_keyboard(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.cx.activate_a11y();
    for menu in MENUS_OVER_VAR {
        s.open_menu(menu);
        open_prompt_before_the_sync(&mut s, &Rc::default());
        s.settle();
        assert!(s.alert_open() && !s.terminal_focused());
        assert_eq!(s.menus_drawn(), 1, "{menu}");
        crate::terminal::run_frame(s.cx);
        s.settle();
        assert_eq!(s.menus_drawn(), 0, "{menu}");
        s.cx.simulate_keystrokes("escape");
        s.settle();
        assert!(!s.alert_open() && s.terminal_focused(), "{menu}");
    }
}

#[gpui_kit::test]
fn the_shown_terminal_has_the_keyboard_until_the_next_prompt_takes_it(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let other = hidden_session(&mut s);
    s.cx.update(|window, cx| {
        let spec = crate::modal::AlertSpec::info("first", "");
        crate::modal::open_alert(window, spec, |_, _, _| {}, cx);
    });
    open_prompt_before_the_sync(&mut s, &Rc::default());
    s.settle();
    s.select(other);
    assert!(s.alert_open() && !s.terminal_focused());
    s.cx.update(|window, cx| crate::modal::answer_front_alert(window, "OK", cx));
    assert!(s.alert_open() && s.terminal_focused());
}

impl Shell<'_> {
    /// Opens an ask with `form` over the shown terminal, which `y` answers with `yes`: its id.
    fn open_terminal_ask(&mut self, form: ngterm_proto::Args) -> String {
        let session = self.active().unwrap();
        let response = self.state.core.dispatch(&ngterm_proto::Request {
            cmd: ngterm_proto::Command::Ask(ngterm_proto::command::AskCmd::Open),
            target: Some(session.to_string()),
            args: Some(ngterm_proto::Args {
                title: Some("Deploy?".to_owned()),
                buttons: Some(vec![ngterm_proto::AskButton {
                    id: "yes".to_owned(),
                    label: "Yes".to_owned(),
                    hotkey: Some("y".to_owned()),
                }]),
                ..form
            }),
        });
        assert!(response.ok, "{response:?}");
        self.state.settle();
        self.settle();
        let store = self.state.core.library().store(self.window).unwrap();
        let pending = store.session(session).unwrap().ask().expect("the ask waits");
        pending.ask.id.clone()
    }
}

#[gpui_kit::test]
fn a_terminal_ask_gets_the_keys_typed_as_soon_as_an_alert_over_it_is_gone(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let id = s.open_terminal_ask(ngterm_proto::Args::default());
    open_prompt(&mut s, &Rc::default());
    s.cx.simulate_keystrokes("escape y");
    s.settle();
    assert_eq!(gui_ask_result(&mut s, &id).id.as_deref(), Some("yes"));
}

#[gpui_kit::test]
fn the_settings_popup_has_the_keyboard_as_soon_as_an_alert_over_it_is_gone(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.open_settings();
    open_prompt(&mut s, &Rc::default());
    s.cx.simulate_keystrokes("escape");
    assert!(!s.alert_open());
    assert!(s.settings_held());
}

/// A menu that loses the keyboard would not get it back: it closes, and the terminal gets the keyboard afterwards.
#[gpui_kit::test]
fn what_takes_the_keyboard_from_an_open_menu_closes_the_menu(cx: &mut TestAppContext) {
    type Step = fn(&mut Shell<'_>);
    let escape: Step = |s| s.cx.simulate_keystrokes("escape");
    let enter: Step = |s| s.cx.simulate_keystrokes("enter");
    let takers: [(&str, Step, Step); 8] = [
        (
            "the palette",
            |s| open_palette(s, ngterm_core::palette::PaletteMode::Actions),
            escape,
        ),
        ("a picker", |s| drop(open_pick(s)), escape),
        ("a GUI ask", |s| drop(open_gui_ask(s)), enter),
        ("an alert", open_prompt_and_sync_once, escape),
        ("the Settings popup", |s| s.open_settings(), escape),
        ("the find bar", |s| s.start_search(), |s| s.end_search()),
        ("the search field", |s| s.search_chord(), escape),
        ("a rename", |s| s.rename_shown(), enter),
    ];
    let mut s = shell(cx);
    s.with_keys();
    s.cx.activate_a11y();
    for menu in MENUS_OVER_VAR {
        for (taker, take, leave) in takers {
            s.open_menu(menu);
            // the last input is a key, after which a closed menu gives the keyboard on at once
            s.cx.simulate_keystrokes("down");
            take(&mut s);
            assert_eq!(s.menus_drawn(), 0, "{taker} closes the {menu}");
            assert!(!s.terminal_focused(), "{taker} has the keyboard, not the {menu}");
            leave(&mut s);
            s.settle();
            assert!(s.terminal_focused(), "{taker} over the {menu} gave the keyboard back");
        }
    }
}
