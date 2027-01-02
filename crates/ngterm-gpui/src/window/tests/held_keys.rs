//! A key that stays down while the keyboard moves between a terminal and each part of the app that can have it.

use ngterm_core::keymap::BuiltinAction;
use ngterm_core::palette::PaletteMode;
use ngterm_proto::command::AskCmd;
use ngterm_proto::{Args, AskButton, Command, Request};

use super::*;

/// A part of the app that takes the keyboard from the terminal and gives it back at Escape.
type Surface = (&'static str, fn(&mut Shell<'_>));

const SURFACES: [Surface; 14] = [
    ("ask with buttons", |s| drop(open_gui_ask(s))),
    ("ask with choices", |s| {
        s.open_ask(None, |args| {
            args.style = Some("gui".to_owned());
            args.choices = Some(vec![choice("red"), choice("blue")]);
        });
    }),
    ("ask with a field", |s| drop(open_gui_input_ask(s))),
    ("ask of a terminal", |s| {
        let session = s.active();
        s.open_ask(session, |args| {
            args.buttons = Some(vec![AskButton {
                id: "yes".to_owned(),
                label: "Yes".to_owned(),
                hotkey: None,
            }]);
        });
    }),
    ("app menu", |s| s.click("app-menu-button")),
    ("menu of a row", |s| drop(s.open_var_row_menu())),
    ("popover", |s| {
        let popovers = s.view.read_with(s.cx, |view, _| view.popovers().clone());
        s.cx.update(|window, cx| {
            let anchor = gpui_kit::point(px(600.), px(48.));
            popovers.update(cx, |popovers, cx| {
                popovers.toggle(crate::popovers::PopoverKind::Recent, anchor, window, cx);
            });
        });
    }),
    ("alert", |s| open_prompt(s, &Rc::default())),
    ("alert with a field", |s| {
        let rename = FrontendAction::RenameWindow {
            window: s.window,
            name: "work".to_owned(),
        };
        s.perform(rename);
    }),
    ("picker", |s| drop(open_pick(s))),
    ("palette", |s| open_palette(s, PaletteMode::Actions)),
    ("name of a row", |s| {
        let rename = FrontendAction::RenameSession {
            window: s.window,
            session: s.active().unwrap(),
        };
        s.perform(rename);
    }),
    ("sidebar search", |s| {
        let field = s.view.read_with(s.cx, |view, _| view.search_field().clone());
        field.update_in(s.cx, |field, window, cx| field.focus(window, cx));
    }),
    ("Settings", |s| s.open_settings()),
];

fn choice(id: &str) -> ngterm_proto::AskChoice {
    ngterm_proto::AskChoice {
        id: id.to_owned(),
        label: id.to_owned(),
        subtitle: None,
    }
}

/// The dashboard has the keyboard with no key context of its own.
const DASHBOARD: Surface = ("dashboard", |s| {
    let args = Args {
        targets: Some(vec![s.active().unwrap().to_string()]),
        ..Args::default()
    };
    s.request(Command::Dashboard, None, args);
});

impl Shell<'_> {
    /// Puts the window under the key monitor, as the app does when it opens one.
    fn register(&mut self) {
        let origin = crate::keymap_dispatch::KeyOrigin::Window(self.window);
        self.cx
            .update(|window, _| crate::keymap_dispatch::register_window(window.window_handle(), origin));
    }

    fn request(&mut self, cmd: Command, target: Option<String>, args: Args) {
        let response = self.state.core.dispatch(&Request {
            cmd,
            target,
            args: Some(args),
        });
        assert!(response.ok, "{response:?}");
        self.state.settle();
        self.settle();
    }

    fn open_ask(&mut self, session: Option<Uuid>, edit: impl FnOnce(&mut Args)) {
        let mut args = Args {
            title: Some("Which?".to_owned()),
            ..Args::default()
        };
        edit(&mut args);
        self.request(
            Command::Ask(AskCmd::Open),
            session.map(|session| session.to_string()),
            args,
        );
    }

    fn perform(&mut self, action: FrontendAction) {
        let poster = self.state.poster().clone();
        self.cx
            .cx
            .update(|cx| crate::keymap_actions::perform(&poster, action, false, cx));
    }

    /// Opens `surface`, which takes the keyboard from the terminal; what has it now.
    fn open(&mut self, (name, open): Surface) -> gpui_kit::FocusHandle {
        open(self);
        self.settle();
        self.cx.update(gpui_kit::Window::simulate_next_frame);
        self.settle();
        assert!(!self.terminal_focused(), "{name} takes the keyboard");
        self.focused().expect("something has the keyboard")
    }

    fn focused(&mut self) -> Option<gpui_kit::FocusHandle> {
        self.cx.update(|window, cx| window.focused(cx))
    }

    /// Waits until the recording terminal `view` shows `text`, and gives all that its program got.
    fn typed(&mut self, view: &Entity<crate::terminal::TerminalView>, text: &str) -> String {
        let shown = self.wait_for(view, text);
        shown.trim().trim_start_matches("ready").to_owned()
    }

    pub(super) fn select(&mut self, session: Uuid) {
        let select = Command::Session(ngterm_proto::command::SessionCmd::Select);
        self.request(select, Some(session.to_string()), Args::default());
    }

    fn repeat(&mut self, key: &str) {
        for _ in 0..2 {
            key_down(self.cx, key, true);
            self.settle();
        }
    }
}

/// Letters, with the codes that the Kitty protocol gives them.
const MARKS: [(&str, u32); 4] = [("x", 120), ("y", 121), ("z", 122), ("w", 119)];

/// What a program that asked for all events gets for one press and one release of `x`, and of `y`.
const X: &str = "^[[120u^[[120;1:3u";
const Y: &str = "^[[121u^[[121;1:3u";

/// A shell whose terminal shows each press, repeat and release that its program gets.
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
fn a_key_that_went_down_in_the_app_reaches_no_terminal(cx: &mut TestAppContext) {
    for surface in SURFACES.into_iter().chain([DASHBOARD]) {
        let (mut s, view) = recording_shell(cx);
        let mut expected = String::new();
        for (key, (mark, code)) in ["escape", "enter", "space", "q"].into_iter().zip(MARKS) {
            // these run a row, which can open something else
            if key == "enter" && matches!(surface.0, "palette" | "sidebar search") {
                continue;
            }
            s.open(surface);
            key_down(s.cx, key, false);
            s.settle();
            if !s.terminal_focused() {
                settings_press(s.cx, "escape");
                s.settle();
            }
            assert!(s.terminal_focused(), "{} is closed, {key}", surface.0);
            s.repeat(key);
            key_up(s.cx, key);

            // a letter of its own for each key marks what came before it
            settings_press(s.cx, mark);
            expected = format!("{expected}^[[{code}u^[[{code};1:3u");
            let typed = s.typed(&view, &format!("[{code};1:3u"));
            assert_eq!(typed, expected, "{key} held in the {}", surface.0);
        }
    }
}

/// The pane ends the search, and its report closes the bar.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn an_escape_that_went_down_in_the_search_bar_reaches_no_terminal(cx: &mut TestAppContext) {
    use ngterm_core::model::{SearchReport, StatusPane};

    let (mut s, view) = recording_shell(cx);
    let session = s.active().unwrap();
    s.search(|search| {
        search.apply(StatusPane::Left, SearchReport::Started(Some("err".to_owned())));
    });
    assert!(!s.terminal_focused(), "the bar takes the keyboard");
    key_down(s.cx, "escape", false);
    let token = s.view.read_with(s.cx, |view, cx| {
        view.deck().read(cx).shown_terminal().unwrap().token().to_owned()
    });
    s.state.core.report_search(session, &token, SearchReport::Ended);
    s.state.settle();
    s.settle();
    assert!(s.terminal_focused(), "the bar is closed");
    s.repeat("escape");
    key_up(s.cx, "escape");
    settings_press(s.cx, "x");
    assert_eq!(s.typed(&view, "[120;1:3u"), X);
}

#[gpui_kit::test]
fn a_key_that_went_down_in_a_terminal_answers_nothing_in_the_app(cx: &mut TestAppContext) {
    for surface in SURFACES.into_iter().chain([DASHBOARD]) {
        for key in ["escape", "enter", "space"] {
            let mut s = shell(cx);
            s.with_keys();
            key_down(s.cx, key, false);
            let holder = s.open(surface);
            s.repeat(key);
            assert_eq!(s.focused(), Some(holder), "{key} held into the {}", surface.0);

            // the release never comes
            key_down(s.cx, "escape", false);
            s.settle();
            s.cx.update(gpui_kit::Window::simulate_next_frame);
            s.settle();
            assert!(s.terminal_focused(), "a fresh Escape closes the {}", surface.0);
            // a simulated key has no native record that says it went up
            crate::keymap_dispatch::forget_keys();
        }
    }
}

/// The program that saw a key go down gets its release when a part of the app takes the keyboard, and not a second one
/// when the key goes up there.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_held_in_a_terminal_is_released_for_its_program_when_the_app_takes_the_keyboard(cx: &mut TestAppContext) {
    for surface in SURFACES.into_iter().chain([DASHBOARD]) {
        let (mut s, view) = recording_shell(cx);
        key_down(s.cx, "x", false);
        s.open(surface);
        key_up(s.cx, "x");
        settings_press(s.cx, "escape");
        s.settle();
        assert!(s.terminal_focused(), "{} is closed", surface.0);
        settings_press(s.cx, "y");
        assert_eq!(s.typed(&view, "[121;1:3u"), format!("{X}{Y}"), "{}", surface.0);
    }
}

/// The terminal has the keyboard back while the key is still down: its program got the release already.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_held_in_a_terminal_stays_up_for_its_program_when_the_ask_over_it_is_gone(cx: &mut TestAppContext) {
    let (mut s, view) = recording_shell(cx);
    key_down(s.cx, "x", false);
    let dialog = open_gui_ask(&mut s);
    let ask = dialog.read_with(s.cx, |dialog, _| dialog.id().to_owned());
    drop(dialog);
    s.repeat("x");
    s.request(Command::Ask(AskCmd::Cancel), Some(ask), Args::default());
    assert!(s.terminal_focused());
    s.repeat("x");
    key_up(s.cx, "x");
    settings_press(s.cx, "y");
    assert_eq!(s.typed(&view, "[121;1:3u"), format!("{X}{Y}"));
}

impl Shell<'_> {
    /// Another program has the keyboard for longer than the next window of the app would take to get it.
    fn visit_another_program(&mut self) {
        self.cx.deactivate_window();
        self.settle();
        self.cx.executor().advance_clock(crate::window::LEAVE_CHECK_DELAY * 2);
        self.settle();
        self.cx.update(|window, _| window.activate_window());
        self.settle();
        assert!(self.terminal_focused());
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_held_while_another_program_had_the_keyboard_waits_for_its_next_press(cx: &mut TestAppContext) {
    // the release comes back here, or it went to the other program
    for released in [true, false] {
        let (mut s, view) = recording_shell(cx);
        s.cx.update(|window, _| window.activate_window());
        s.settle();
        key_down(s.cx, "x", false);
        s.visit_another_program();
        s.repeat("x");
        if released {
            key_up(s.cx, "x");
        }
        settings_press(s.cx, "x");
        settings_press(s.cx, "y");
        assert_eq!(
            s.typed(&view, "[121;1:3u"),
            format!("{X}{X}{Y}"),
            "released: {released}"
        );
    }
}

/// Its press went to the other program, so its first event here is an autorepeat. After the release that its program
/// gets when an ask takes the keyboard, it waits for its next press, as a key that went down in the terminal does.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_that_went_down_in_another_program_types_into_the_terminal(cx: &mut TestAppContext) {
    for asked in [false, true] {
        let (mut s, view) = recording_shell(cx);
        s.cx.update(|window, _| window.activate_window());
        s.settle();
        s.visit_another_program();
        s.repeat("x");
        if asked {
            let dialog = open_gui_ask(&mut s);
            let ask = dialog.read_with(s.cx, |dialog, _| dialog.id().to_owned());
            drop(dialog);
            s.repeat("x");
            s.request(Command::Ask(AskCmd::Cancel), Some(ask), Args::default());
            assert!(s.terminal_focused());
            s.repeat("x");
        }
        key_up(s.cx, "x");
        settings_press(s.cx, "y");
        assert_eq!(
            s.typed(&view, "[121;1:3u"),
            format!("^[[120;1:2u^[[120;1:2u^[[120;1:3u{Y}"),
            "asked: {asked}"
        );
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_chord_held_while_another_program_had_the_keyboard_types_nothing_and_fires_at_its_next_press(
    cx: &mut TestAppContext,
) {
    let (mut s, view) = recording_shell(cx);
    s.register();
    s.cx.update(|window, _| window.activate_window());
    s.settle();
    let chord = s.state.core.keymap().equivalent(BuiltinAction::ToggleSidebar);
    let chord = keystroke(chord.expect("Toggle Sidebar has a chord"));
    let letter = chord.rsplit('-').next().unwrap().to_owned();
    let _ = crate::keymap_dispatch::take_fired();
    key_down(s.cx, &chord, false);
    assert_eq!(crate::keymap_dispatch::take_fired().len(), 1);
    s.visit_another_program();
    s.repeat(&chord);
    // the modifiers went up first
    s.repeat(&letter);
    key_up(s.cx, &letter);
    assert!(crate::keymap_dispatch::take_fired().is_empty());
    key_down(s.cx, &chord, false);
    assert_eq!(crate::keymap_dispatch::take_fired().len(), 1, "a fresh press");
    key_up(s.cx, &chord);
    settings_press(s.cx, "y");
    assert_eq!(s.typed(&view, "[121;1:3u"), Y);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_held_in_a_terminal_reaches_no_other_terminal(cx: &mut TestAppContext) {
    let (mut s, first) = recording_shell(cx);
    let from = s.active().unwrap();
    let to = {
        let store = s.state.core.library().store(s.window).unwrap();
        store.sessions().map(Session::id).find(|id| *id != from).unwrap()
    };
    key_down(s.cx, "x", false);
    s.select(to);
    let (second, _) = s.start_terminal();
    s.wait_for(&second, "ready");
    assert!(s.terminal_focused());
    s.repeat("x");
    key_up(s.cx, "x");
    settings_press(s.cx, "y");
    assert_eq!(s.typed(&second, "[121;1:3u"), Y, "the terminal selected");
    s.select(from);
    settings_press(s.cx, "y");
    assert_eq!(
        s.typed(&first, "[121;1:3u"),
        format!("{X}{Y}"),
        "the terminal it went down in"
    );
}

/// A page over a terminal: a key held in the one reaches the other neither with its repeats nor with its release.
#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn a_key_held_in_a_terminal_or_a_page_stays_there(cx: &mut TestAppContext) {
    use crate::html_overlay::testing::Call;
    use ngterm_proto::command::SessionCmd;

    let (mut s, view) = recording_shell(cx);
    let web = crate::html_overlay::testing::install();
    let pages = tempfile::tempdir().unwrap();
    let poster = s.state.poster().clone();
    crate::html_overlay::install(&mut s.state.core, pages.path().to_path_buf(), poster);
    let session = s.active().map(|session| session.to_string());
    let engine_keys = || {
        let calls = web.take();
        let is_key = |call: &&Call| matches!(call, Call::Input(ngterm_wpe_client::Input::Key(_)));
        calls.iter().filter(is_key).count()
    };

    key_down(s.cx, "x", false);
    let args = Args {
        url: Some("https://example.invalid/".to_owned()),
        ..Args::default()
    };
    s.request(Command::Session(SessionCmd::OverlayOpen), session.clone(), args);
    let page_has_keyboard = |s: &mut Shell<'_>| {
        s.cx.update(|window, cx| crate::html_overlay::page_with_keyboard(window, cx).is_some())
    };
    assert!(page_has_keyboard(&mut s));
    s.repeat("x");
    key_up(s.cx, "x");
    assert_eq!(engine_keys(), 0, "held into the page");

    key_down(s.cx, "escape", false);
    assert_eq!(engine_keys(), 1, "a fresh key in the page");
    s.request(Command::Session(SessionCmd::OverlayClose), session, Args::default());
    assert!(s.terminal_focused());
    s.repeat("escape");
    key_up(s.cx, "escape");
    settings_press(s.cx, "y");
    assert_eq!(s.typed(&view, "[121;1:3u"), format!("{X}{Y}"));
}

#[gpui_kit::test]
fn a_letter_held_in_a_terminal_presses_no_button_of_an_ask_that_opens(cx: &mut TestAppContext) {
    for style in ["gui", "terminal"] {
        let mut s = shell(cx);
        s.with_keys();
        let session = s.active().filter(|_| style == "terminal");
        key_down(s.cx, "y", false);
        s.open_ask(session, |args| {
            args.style = Some(style.to_owned());
            args.buttons = Some(vec![AskButton {
                id: "yes".to_owned(),
                label: "Yes".to_owned(),
                hotkey: Some("y".to_owned()),
            }]);
        });
        assert!(!s.terminal_focused());
        s.repeat("y");
        assert!(!s.terminal_focused(), "{style}: a held y answers nothing");
        key_up(s.cx, "y");
        settings_press(s.cx, "y");
        s.settle();
        assert!(s.terminal_focused(), "{style}: a fresh y answers");
    }
}

#[gpui_kit::test]
fn a_return_held_in_a_shell_does_not_open_the_clipboard(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    let answers = Rc::default();
    key_down(s.cx, "enter", false);
    open_prompt(&mut s, &answers);
    s.repeat("enter");
    assert!(s.alert_open() && answers.borrow().is_empty());
    key_down(s.cx, "enter", false);
    s.settle();
    assert_eq!(answers.borrow().len(), 1, "a fresh Return answers");
}

#[gpui_kit::test]
fn a_letter_held_in_a_terminal_types_into_the_field_that_opens(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    key_down(s.cx, "a", false);
    let dialog = open_gui_input_ask(&mut s);
    crate::keymap_dispatch::simulate_repeats(true);
    s.cx.simulate_keystrokes("a a");
    s.settle();
    let text = s.state.core.modal_slot(s.window).and_then(|slot| slot.ask_draft());
    assert_eq!(text.map(|draft| draft.text().to_owned()).as_deref(), Some("aa"));
    drop(dialog);
}

/// The app's chords operate over the parts of the app that leave them to the keymap, and over no other.
#[gpui_kit::test]
fn a_chord_operates_over_an_ask_a_menu_and_a_popover_only(cx: &mut TestAppContext) {
    let over = [
        "ask with buttons",
        "ask with choices",
        "ask of a terminal",
        "app menu",
        "menu of a row",
        "popover",
        "dashboard",
    ];
    for surface in SURFACES.into_iter().chain([DASHBOARD]) {
        let mut s = shell(cx);
        s.with_keys();
        s.register();
        let chord = s.state.core.keymap().equivalent(BuiltinAction::ToggleSidebar);
        let chord = keystroke(chord.expect("Toggle Sidebar has a chord"));
        s.open(surface);
        let _ = crate::keymap_dispatch::take_fired();
        s.cx.simulate_keystrokes(&chord);
        let fired = crate::keymap_dispatch::take_fired();
        crate::keymap_dispatch::release_simulated(&chord);
        assert_eq!(
            fired.len(),
            usize::from(over.contains(&surface.0)),
            "over the {}",
            surface.0
        );
    }
}

/// A chord that repeats while it is held stays the keymap's when the ask it went down in closes.
#[gpui_kit::test]
fn a_repeating_chord_held_in_an_ask_goes_on_after_it(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("config")).unwrap();
    std::fs::write(
        dir.path().join("config/keymap.conf"),
        "command \"s\" ctrl+a>s --repeat true\n",
    )
    .unwrap();
    let env = ngterm_core::paths::MapEnv::new().with("NGTERM_STATE_DIR", dir.path());
    let locator = ngterm_core::paths::ConfigLocator::capture(&env);
    s.state.core.set_config_locator(locator);
    s.state.core.reload_keymap();
    s.with_keys();
    s.register();
    let dialog = open_gui_ask(&mut s);
    let ask = dialog.read_with(s.cx, |dialog, _| dialog.id().to_owned());
    drop(dialog);
    let _ = crate::keymap_dispatch::take_fired();
    settings_press(s.cx, "ctrl-a");
    key_down(s.cx, "s", false);
    key_down(s.cx, "s", true);
    assert_eq!(crate::keymap_dispatch::take_fired().len(), 2, "in the ask");
    s.request(Command::Ask(AskCmd::Cancel), Some(ask), Args::default());
    assert!(s.terminal_focused());
    key_down(s.cx, "s", true);
    assert_eq!(crate::keymap_dispatch::take_fired().len(), 1, "after it");
}

/// Upstream's `CustomCommandRunner` keeps a consumed key until its release, "even if the action changes focus".
#[gpui_kit::test]
fn a_held_palette_chord_neither_closes_the_palette_nor_types_into_it(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.register();
    let chord = s.state.core.keymap().equivalent(BuiltinAction::CommandPalette);
    let chord = keystroke(chord.expect("Command Palette has a chord"));
    let letter = chord.rsplit('-').next().unwrap().to_owned();
    let query = |s: &mut Shell<'_>| {
        s.view.read_with(s.cx, |view, cx| {
            view.palette().map(|palette| palette.read(cx).query().to_owned())
        })
    };
    key_down(s.cx, &chord, false);
    s.settle();
    assert_eq!(query(&mut s).as_deref(), Some(""), "the chord opens the palette");
    s.repeat(&chord);
    assert_eq!(query(&mut s).as_deref(), Some(""), "the palette stays open");
    s.repeat(&letter);
    assert_eq!(query(&mut s).as_deref(), Some(""), "its modifiers went up first");
    key_up(s.cx, &letter);

    key_down(s.cx, &chord, false);
    s.settle();
    assert_eq!(query(&mut s), None, "a fresh press closes it");
    s.repeat(&chord);
    assert_eq!(query(&mut s), None, "and its repeats do not open it again");
}

#[gpui_kit::test]
fn a_held_chord_that_switches_the_palette_does_not_close_it(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.register();
    open_palette(&mut s, PaletteMode::Sessions);
    let chord = s.state.core.keymap().equivalent(BuiltinAction::CommandPalette);
    let chord = keystroke(chord.expect("Command Palette has a chord"));
    key_down(s.cx, &chord, false);
    s.settle();
    s.repeat(&chord);
    assert_eq!(s.state.core.palette_mode(), Some(PaletteMode::Actions));
}

#[gpui_kit::test]
fn a_held_search_chord_types_nothing_into_the_sidebars_field(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.register();
    key_down(s.cx, "ctrl-alt-shift-f", false);
    s.settle();
    assert!(s.search_field_holds());
    // the modifiers went up first
    crate::keymap_dispatch::simulate_repeats(true);
    s.cx.simulate_keystrokes("f f");
    s.settle();
    assert_eq!(s.sidebar_search(), "");
    crate::keymap_dispatch::simulate_repeats(false);
    key_up(s.cx, "f");
    s.cx.simulate_keystrokes("f");
    s.settle();
    assert_eq!(s.sidebar_search(), "f", "a fresh press types");
}

#[gpui_kit::test]
fn an_arrow_held_in_the_palette_goes_on_through_its_rows(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.register();
    open_palette(&mut s, PaletteMode::Actions);
    key_down(s.cx, "down", false);
    s.repeat("down");
    let selected = s
        .view
        .read_with(s.cx, |view, cx| view.palette().unwrap().read(cx).selection());
    assert_eq!(selected, 3);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_held_find_chord_does_not_close_the_bar_that_it_opened(cx: &mut TestAppContext) {
    let (mut s, _view) = recording_shell(cx);
    s.register();
    let chord = s.state.core.keymap().equivalent(BuiltinAction::ToggleSearch);
    let chord = keystroke(chord.expect("Find has a chord"));
    let searching = |s: &mut Shell<'_>| {
        let session = s.active().unwrap();
        let store = s.state.core.library().store(s.window).unwrap();
        store.session(session).unwrap().search.active
    };
    let turn = |s: &mut Shell<'_>| {
        s.settle();
        crate::terminal::run_frame(s.cx);
    };
    let until = |s: &mut Shell<'_>, open: bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while searching(s) != open {
            assert!(std::time::Instant::now() < deadline, "the bar is open: {}", !open);
            turn(s);
        }
        turn(s);
    };
    key_down(s.cx, &chord, false);
    until(&mut s, true);
    assert!(!s.terminal_focused(), "the bar takes the keyboard");
    s.repeat(&chord);
    for _ in 0..20 {
        turn(&mut s);
    }
    assert!(searching(&mut s), "the bar stays open");
    key_up(s.cx, &chord);
    key_down(s.cx, &chord, false);
    until(&mut s, false);
}

/// Close Session's chord cancels an ask from its editor.
#[gpui_kit::test]
fn a_close_chord_held_before_an_ask_opens_does_not_cancel_it(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.with_keys();
    s.register();
    let chord = s.state.core.keymap().equivalent(BuiltinAction::CloseSession);
    let chord = keystroke(chord.expect("Close Session has a chord"));
    key_down(s.cx, &chord, false);
    // the ask comes before the session closes
    s.posted.0.lock().unwrap().clear();
    let dialog = open_gui_input_ask(&mut s);
    s.repeat(&chord);
    let open = |s: &mut Shell<'_>| s.view.read_with(s.cx, |view, _| view.ask_dialog().is_some());
    assert!(open(&mut s), "the ask stays");
    key_up(s.cx, &chord);
    key_down(s.cx, &chord, false);
    s.settle();
    assert!(!open(&mut s), "a fresh press cancels it");
    drop(dialog);
}
