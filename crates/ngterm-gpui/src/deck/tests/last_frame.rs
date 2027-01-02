//! Input that comes after the deck changed what it shows and before the window draws it: GPUI gives it to the listeners
//! of the frame drawn last, whose layers can be gone. It must not reach a terminal that is not shown.

use gpui_kit::{
    ClipboardItem, ExternalPaths, FileDropEvent, InputEvent as _, Modifiers, MouseMoveEvent, PlatformInput, Point,
    ScrollDelta, ScrollEvent,
};
use ngterm_term::TextRegion;

use super::overlay::{overlay_harness, pane_overlays, program, program_realized};
use super::*;

/// A place in the first cells of the shown page, which is also in the left pane of a split.
fn spot() -> Point<Pixels> {
    point(px(60.), px(10.))
}

fn press(button: MouseButton, position: Point<Pixels>) -> PlatformInput {
    MouseDownEvent {
        button,
        position,
        click_count: 1,
        ..MouseDownEvent::default()
    }
    .to_platform_input()
}

fn release(button: MouseButton, position: Point<Pixels>) -> PlatformInput {
    MouseUpEvent {
        button,
        position,
        click_count: 1,
        ..MouseUpEvent::default()
    }
    .to_platform_input()
}

/// Brings the deck in line with the model, gives the window `events` before it draws that, and then runs a turn.
fn before_the_frame(h: &mut Harness<'_>, events: Vec<PlatformInput>) {
    let (deck, state) = (h.deck.clone(), &mut h.state);
    let focused = h.cx.update(|window, cx| {
        let focused = deck.update(cx, |deck, cx| deck.reconcile(&mut state.core, false, window, cx));
        for event in events {
            window.dispatch_event(event, cx);
        }
        focused
    });
    if focused {
        h.state.settle();
    }
    h.turn();
}

fn select(h: &mut Harness<'_>, session: Uuid) {
    h.store().select_session(Some(session));
}

/// Three sessions whose panes run, the first one shown, all with `config`.
fn running<'a>(cx: &'a mut TestAppContext, config: &str) -> (Harness<'a>, Vec<Uuid>) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.until("every pane to start", |h| {
        ids.iter().all(|id| h.realized(*id, StatusPane::Left))
    });
    for id in &ids {
        let token = h.token(*id, StatusPane::Left);
        let terminal = h
            .deck
            .read_with(h.cx, |deck, _| deck.terminal(*id, &token).unwrap().terminal.clone());
        terminal.update(h.cx, |terminal, cx| terminal.set_config(config_with(config), cx));
    }
    h.turn();
    (h, ids)
}

fn screen(h: &mut Harness<'_>, session: Uuid) -> String {
    let token = h.token(session, StatusPane::Left);
    h.shared(session, &token)
        .pane()
        .unwrap()
        .frame()
        .frame
        .lines()
        .join("\n")
}

/// Turns until the screen of `session` shows `text`, or fails with what it shows.
fn until_shown(h: &mut Harness<'_>, session: Uuid, text: &str) {
    let shown = h.turns_until(|h| screen(h, session).contains(text));
    if !shown {
        let before = screen(h, session);
        let token = h.token(session, StatusPane::Left);
        let pane = h.shared(session, &token).pane().unwrap();
        pane.write(b"\x1b[0;0;0;0;0;1_").unwrap();
        let start = Instant::now();
        let back = h.turns_until(|h| screen(h, session).contains(text));
        println!(
            "PROBE timed out waiting for {text:?}; after a key-up with no key it came: {back}, {:?}\nBEFORE\n{before}\nAFTER\n{}\nEND",
            start.elapsed(),
            screen(h, session)
        );
    }
    assert!(
        shown,
        "timed out waiting for {text:?}; the screen shows:\n{}",
        screen(h, session)
    );
}

/// The keys go to the pane of `session`.
fn assert_keys_go_to(h: &mut Harness<'_>, session: Uuid) {
    let token = h.token(session, StatusPane::Left);
    assert!(h.focused(session, &token), "the shown session has the keyboard");
    h.cx.simulate_keystrokes("k e y");
    until_shown(h, session, "key");
}

/// The program of `session` got no input until now.
fn assert_got_nothing(h: &mut Harness<'_>, session: Uuid) {
    let token = h.token(session, StatusPane::Left);
    h.shared(session, &token).pane().unwrap().write(b"end\r").unwrap();
    until_shown(h, session, "end");
    let screen = screen(h, session);
    assert!(screen.trim_start().starts_with("end"), "{screen:?}");
}

/// What holds the keyboard is what the deck shows for it.
fn assert_keyboard_on_screen(h: &mut Harness<'_>, change: &str) {
    let deck = h.deck.clone();
    let on_screen = h.cx.update(|window, cx| {
        let target = deck.read(cx).focus_target(cx);
        target.is_some_and(|target| target.is_focused(window))
    });
    assert!(on_screen, "{change}: the keyboard is on a layer that is gone");
}

#[gpui_kit::test]
fn a_press_before_the_selected_session_draws_gives_the_hidden_one_nothing(cx: &mut TestAppContext) {
    let (mut h, ids) = running(
        cx,
        "middle-click-action = clipboard-paste\nright-click-action = paste\n",
    );
    h.cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
    let token = h.token(ids[0], StatusPane::Left);
    let hidden = h.shared(ids[0], &token);
    for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
        select(&mut h, ids[0]);
        h.turn();
        select(&mut h, ids[1]);
        let drag = MouseMoveEvent {
            position: point(px(200.), px(10.)),
            pressed_button: Some(button),
            modifiers: Modifiers::default(),
        };
        let events = vec![press(button, spot()), drag.to_platform_input(), release(button, spot())];
        before_the_frame(&mut h, events);
        assert_keyboard_on_screen(&mut h, "select");
        assert!(
            hidden.pane().unwrap().selection().is_none(),
            "{button:?} selects nothing"
        );
    }
    assert_keys_go_to(&mut h, ids[1]);
    assert_got_nothing(&mut h, ids[0]);
}

#[gpui_kit::test]
fn the_wheel_before_the_selected_session_draws_scrolls_nothing(cx: &mut TestAppContext) {
    let (mut h, ids) = running(cx, "");
    let token = h.token(ids[0], StatusPane::Left);
    let pane = h.shared(ids[0], &token).pane().unwrap();
    // the terminal echoes each line; when its copy comes depends on the program, which is another one on Windows
    for line in 0..60 {
        let line = format!("line {line:02}");
        pane.write(format!("{line}\r").as_bytes()).unwrap();
        until_shown(&mut h, ids[0], &line);
    }
    let at_the_end = || pane.read_text(TextRegion::Viewport).unwrap().contains("line 59");
    let wheel = || {
        ScrollEvent {
            position: spot(),
            delta: ScrollDelta::Lines(point(0., 9.)),
            ..ScrollEvent::default()
        }
        .to_platform_input()
    };
    select(&mut h, ids[1]);
    before_the_frame(&mut h, vec![wheel()]);
    assert!(at_the_end(), "a hidden session does not scroll");
    select(&mut h, ids[0]);
    h.turn();
    before_the_frame(&mut h, vec![wheel()]);
    assert!(!at_the_end(), "a shown session scrolls");
}

#[gpui_kit::test]
fn a_move_before_the_selected_session_draws_does_not_take_the_keyboard(cx: &mut TestAppContext) {
    let (mut h, ids) = running(cx, "focus-follows-mouse = true\n");
    select(&mut h, ids[1]);
    let moved = MouseMoveEvent {
        position: spot(),
        ..MouseMoveEvent::default()
    };
    before_the_frame(&mut h, vec![moved.to_platform_input()]);
    assert_keys_go_to(&mut h, ids[1]);
    assert_got_nothing(&mut h, ids[0]);
}

#[gpui_kit::test]
fn files_dropped_before_the_selected_session_draws_reach_no_pane(cx: &mut TestAppContext) {
    let (mut h, ids) = running(cx, "");
    let paths = ExternalPaths(vec!["/tmp/dropped.txt".into()].into());
    h.cx.simulate_event(FileDropEvent::Entered {
        position: spot(),
        paths: paths.clone(),
    });
    select(&mut h, ids[1]);
    before_the_frame(
        &mut h,
        vec![FileDropEvent::Submit { position: spot() }.to_platform_input()],
    );
    assert_got_nothing(&mut h, ids[0]);
    assert!(!h.cx.update(|_, cx| cx.has_active_drag()), "the drag is over");

    h.cx.simulate_event(FileDropEvent::Entered {
        position: spot(),
        paths,
    });
    h.cx.simulate_event(FileDropEvent::Submit { position: spot() });
    until_shown(&mut h, ids[1], "dropped.txt");
}

/// A change of a page, a place on the pane that goes with it, and what makes the change.
type Step = (&'static str, Point<Pixels>, fn(&mut Harness<'_>, Uuid));

#[gpui_kit::test]
fn a_press_on_a_pane_that_went_leaves_the_keyboard_on_the_page(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("both panes to start", |h| {
        h.realized(session, StatusPane::Left) && h.realized(session, StatusPane::Right)
    });
    let right = point(px(600.), px(10.));
    let steps: [Step; 4] = [
        ("the scratch opens", spot(), |h, session| {
            h.dispatch(Command::Session(SessionCmd::Scratch), session, |_| {});
        }),
        ("the scratch closes", spot(), |h, session| {
            h.dispatch(Command::Session(SessionCmd::Scratch), session, |_| {});
        }),
        ("the split zooms", spot(), |h, session| zoom(h, session, "show")),
        ("the split closes", right, |h, session| {
            zoom(h, session, "hide");
            h.turn();
            h.dispatch(Command::Session(SessionCmd::SplitClose), session, |_| {});
        }),
    ];
    for (change, at, apply) in steps {
        apply(&mut h, session);
        before_the_frame(
            &mut h,
            vec![press(MouseButton::Left, at), release(MouseButton::Left, at)],
        );
        assert_keyboard_on_screen(&mut h, change);
        h.turn();
    }
}

/// Zooms the window into the right pane of `session`, or out.
fn zoom(h: &mut Harness<'_>, session: Uuid, mode: &str) {
    let response = h.state.core.dispatch(&Request {
        cmd: Command::Surface(ngterm_proto::command::SurfaceCmd::Zoom),
        target: Some(format!("surface:{}:right", uuid_string(session))),
        args: Some(Args {
            mode: Some(mode.to_owned()),
            ..Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    h.state.settle();
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "runs a POSIX sh command line as its overlay program")]
fn a_press_on_an_overlay_that_went_leaves_the_keyboard_on_the_pane(cx: &mut TestAppContext) {
    let (mut h, session, token) = overlay_harness(cx);
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.command = Some("exec cat".to_owned());
    });
    h.until("the program to start", |h| program_realized(h, session));
    let click = || vec![press(MouseButton::Left, spot()), release(MouseButton::Left, spot())];
    h.dispatch(Command::Session(SessionCmd::OverlayHide), session, |_| {});
    before_the_frame(&mut h, click());
    assert!(h.focused(session, &token), "the pane under the hidden program");

    h.dispatch(Command::Session(SessionCmd::OverlayShow), session, |_| {});
    before_the_frame(&mut h, click());
    assert_eq!(
        program(&mut h, session),
        Some((true, true)),
        "the program over the pane"
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "runs a POSIX sh command line as its overlay program")]
fn a_press_on_a_pane_overlay_that_hid_leaves_the_keyboard_on_its_pane(cx: &mut TestAppContext) {
    let (mut h, session, token) = overlay_harness(cx);
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.command = Some("exec cat".to_owned());
        args.pane = Some("left".to_owned());
    });
    h.turn();
    assert!(
        matches!(pane_overlays(&mut h, session)[..], [(_, true, true)]),
        "the overlay shows with the keyboard"
    );
    h.dispatch(Command::Session(SessionCmd::OverlayHide), session, |args| {
        args.pane = Some("left".to_owned());
    });
    before_the_frame(&mut h, vec![press(MouseButton::Left, spot())]);
    assert!(h.focused(session, &token));
}

#[gpui_kit::test]
fn a_press_on_the_cover_of_a_hidden_session_does_not_take_its_lead(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, _, shared) = covered_live_pane(cx, resources.path());
    let other = h.store().sessions().map(Session::id).find(|id| *id != session).unwrap();
    select(&mut h, other);
    before_the_frame(&mut h, vec![press(MouseButton::Left, spot())]);
    assert!(
        h.state.core.take_pane_replacements().is_empty(),
        "the press took the lead"
    );
    assert!(shared.lead_covered());
    assert_keyboard_on_screen(&mut h, "select");
}

#[gpui_kit::test]
fn a_press_on_a_cover_under_a_scratch_that_opened_does_not_take_the_lead(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, _, shared) = covered_live_pane(cx, resources.path());
    h.dispatch(Command::Session(SessionCmd::Scratch), session, |_| {});
    before_the_frame(&mut h, vec![press(MouseButton::Left, spot())]);
    assert!(
        h.state.core.take_pane_replacements().is_empty(),
        "the press took the lead"
    );
    assert!(shared.lead_covered());
    let scratch = h.token(session, StatusPane::Scratch);
    assert!(h.focused(session, &scratch), "the scratch has the keyboard");
}

#[gpui_kit::test]
fn a_press_on_the_divider_of_a_hidden_session_starts_no_drag(cx: &mut TestAppContext) {
    let (mut h, sessions) = two_split_sessions(cx);
    select(&mut h, sessions[0]);
    h.turn();
    let divider = h.cx.debug_bounds("split-divider-left-right").unwrap().center();
    select(&mut h, sessions[1]);
    before_the_frame(&mut h, vec![press(MouseButton::Left, divider)]);
    let dragging = h
        .deck
        .read_with(h.cx, |deck, _| deck.page(sessions[0]).unwrap().state.dragging());
    assert!(!dragging);
}

#[gpui_kit::test]
fn a_press_on_the_hud_link_of_a_hidden_session_opens_nothing(cx: &mut TestAppContext) {
    let (mut h, ids) = running(cx, "");
    let link = hud_link(&mut h, ids[0]);
    let held = Modifiers {
        platform: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Modifiers::default()
    };
    let click = MouseDownEvent {
        button: MouseButton::Left,
        position: link,
        modifiers: held,
        click_count: 1,
        first_mouse: false,
    };
    for (selected, opened) in [(ids[1], 0), (ids[0], 1)] {
        select(&mut h, selected);
        before_the_frame(&mut h, vec![click.clone().to_platform_input()]);
        assert_eq!(h.state.take_frontend_work().open_urls.len(), opened);
        select(&mut h, ids[0]);
        h.turn();
    }
    assert!(h.store().soft_close_session(ids[0]));
    before_the_frame(&mut h, vec![click.to_platform_input()]);
    assert!(
        h.state.take_frontend_work().open_urls.is_empty(),
        "the session is closed, with an undo"
    );
}

#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn a_press_on_a_page_that_went_leaves_the_keyboard_on_the_shown_session(cx: &mut TestAppContext) {
    use super::page_sessions::{chromeless_page_session, page_host};
    use ngterm_core::html::HtmlLoadState;
    cx.update(gpui_kit::init);
    let (mut h, session, token) = overlay_harness(cx);
    page_host(&mut h);
    let (id, page) = chromeless_page_session(&mut h, session);
    for failure in [None, Some("Connection refused".to_owned())] {
        let state = failure
            .as_ref()
            .map_or(HtmlLoadState::Loaded, |_| HtmlLoadState::Failed);
        h.state.core.set_html_load_state(page, state, failure);
        h.state.settle();
        select(&mut h, id);
        h.turn();
        select(&mut h, session);
        let at = point(px(400.), px(300.));
        before_the_frame(&mut h, vec![press(MouseButton::Left, at)]);
        assert!(h.focused(session, &token), "{state:?}");
    }
}

#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn a_press_on_a_pane_page_that_hid_leaves_the_keyboard_on_its_pane(cx: &mut TestAppContext) {
    use super::page_sessions::page_host;
    cx.update(gpui_kit::init);
    let (mut h, session, token) = overlay_harness(cx);
    page_host(&mut h);
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.url = Some("http://127.0.0.1:2/".to_owned());
        args.pane = Some("left".to_owned());
    });
    h.turn();
    assert!(!h.focused(session, &token), "the page shows with the keyboard");
    h.dispatch(Command::Session(SessionCmd::OverlayHide), session, |args| {
        args.pane = Some("left".to_owned());
    });
    before_the_frame(&mut h, vec![press(MouseButton::Left, point(px(400.), px(300.)))]);
    assert!(h.focused(session, &token));
}
