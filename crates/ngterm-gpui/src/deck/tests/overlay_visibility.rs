//! Hidden overlays on a real page (upstream's `ControlOverlayVisibilityUITests` and the deck side of the hide-overlays
//! change, `WindowContentView+Detail.swift`): a hidden program, pane overlay or page stays mounted, its program or
//! document running, with no placement; the terminal under it takes the keyboard and the pointer, and the washes follow
//! the visible layer; showing brings the same one back with the keyboard, nothing rebuilt. The keyboard moves only
//! when the visible cover changes: never for a HUD, a hidden overlay's close or the other pane's overlay.

use std::path::Path;

use ngterm_core::model::{OverlayPane, PanelSizing};

use super::overlay::{overlay_harness, pane_overlays, program, program_realized, quoted};
use super::*;
use crate::overlay::ProgramPlacement;

/// Runs `verb` (`session.overlay.hide`, `show` or `toggle`) on `session`, scoped to `pane`, and lands it.
fn visibility(h: &mut Harness<'_>, session: Uuid, verb: SessionCmd, pane: Option<&str>) {
    h.dispatch(Command::Session(verb), session, |args| {
        args.pane = pane.map(str::to_owned);
    });
    h.turn();
}

fn hidden(h: &Harness<'_>, session: Uuid) -> Vec<&'static str> {
    h.session(session).hidden_overlay_names()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// The session-wide program's terminal state.
fn program_shared(h: &mut Harness<'_>, session: Uuid) -> Rc<Shared> {
    h.deck.read_with(h.cx, |deck, _| {
        Rc::clone(deck.page(session).unwrap().overlays().program().unwrap().shared())
    })
}

/// The program's grid width, as the program sees it.
fn program_cols(h: &mut Harness<'_>, session: Uuid) -> u16 {
    program_shared(h, session)
        .pane()
        .map_or(0, |pane| pane.frame().frame.cols)
}

/// Where the program shows, where it is laid out, and whether a backdrop washes the page behind it.
fn program_layout(h: &mut Harness<'_>, session: Uuid) -> (Option<ProgramPlacement>, Option<ProgramPlacement>, bool) {
    h.deck.read_with(h.cx, |deck, _| {
        let page = deck.page(session).unwrap();
        (
            page.overlays().placement(),
            page.overlays().frame(),
            page.washes().backdrop.is_some(),
        )
    })
}

/// Splits `session` and waits for both panes; their tokens.
fn split(h: &mut Harness<'_>, session: Uuid) -> (String, String) {
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("both panes to start", |h| {
        h.realized(session, StatusPane::Left) && h.realized(session, StatusPane::Right)
    });
    (h.token(session, StatusPane::Left), h.token(session, StatusPane::Right))
}

/// Opens `exec cat` over `pane` of `session` and waits for it to start.
fn open_pane_overlay(h: &mut Harness<'_>, session: Uuid, pane: OverlayPane) {
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.command = Some("exec cat".to_owned());
        args.pane = Some(pane.wire_name().to_owned());
    });
    h.until("the pane overlay to start", |h| pane_overlay_realized(h, session, pane));
}

fn pane_overlay_realized(h: &Harness<'_>, session: Uuid, pane: OverlayPane) -> bool {
    h.session(session)
        .pane_overlays
        .slot(pane)
        .surface
        .get()
        .is_some_and(ngterm_host::Surface::is_realized)
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "runs a POSIX sh command line as its overlay program")]
fn a_hidden_program_hands_the_keys_to_the_pane_and_show_brings_the_same_program_back(cx: &mut TestAppContext) {
    let (mut h, session, token) = overlay_harness(cx);
    let dir = tempfile::tempdir().unwrap();
    let (keys, pids) = (dir.path().join("keys"), dir.path().join("pids"));
    let command = format!(
        "echo $$ >> {}; while IFS= read -r x; do printf '%s\\n' \"$x\" >> {}; done",
        quoted(&pids),
        quoted(&keys)
    );
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.command = Some(command);
    });
    h.until("the program to start", |h| program_realized(h, session));
    assert_eq!(program(&mut h, session), Some((true, true)));
    let shared = program_shared(&mut h, session);
    h.cx.simulate_keystrokes("o n e enter");
    h.until("the program to read its line", |_| read(&keys) == "one\n");

    visibility(&mut h, session, SessionCmd::OverlayHide, None);
    assert_eq!(hidden(&h, session), ["session"]);
    assert_eq!(
        program(&mut h, session),
        Some((false, false)),
        "still mounted, neither shown nor holding the keyboard"
    );
    assert!(h.shown(session, &token), "the pane shows again");
    assert!(h.focused(session, &token), "and takes the keyboard");
    h.cx.simulate_keystrokes("t w o enter");

    visibility(&mut h, session, SessionCmd::OverlayShow, None);
    assert!(hidden(&h, session).is_empty());
    assert_eq!(
        program(&mut h, session),
        Some((true, true)),
        "shown again with the keyboard"
    );
    assert!(
        Rc::ptr_eq(&shared, &program_shared(&mut h, session)),
        "the same terminal, never rebuilt"
    );
    h.cx.simulate_keystrokes("t r i enter");
    h.until("the program to read its next line", |_| read(&keys) == "one\ntri\n");
    assert_eq!(
        read(&pids).lines().count(),
        1,
        "one program read both lines and none of the pane's: hiding never restarted it"
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "runs a POSIX sh command line as its overlay program")]
fn a_hidden_pane_overlay_leaves_its_pane_clickable_and_typable(cx: &mut TestAppContext) {
    let (mut h, session, _) = overlay_harness(cx);
    let (primary, right) = split(&mut h, session);
    open_pane_overlay(&mut h, session, OverlayPane::Right);
    let overlays = pane_overlays(&mut h, session);
    let [(generation, true, true)] = overlays[..] else {
        panic!("one shown pane overlay holding the keyboard: {overlays:?}");
    };
    assert!(!h.shown(session, &right), "the pane hides under its overlay");

    visibility(&mut h, session, SessionCmd::OverlayHide, Some("right"));
    assert_eq!(hidden(&h, session), ["right"]);
    assert_eq!(
        pane_overlays(&mut h, session),
        [(generation, false, false)],
        "still mounted, neither shown nor holding the keyboard"
    );
    assert!(h.shown(session, &right) && h.focused(session, &right));
    assert!(
        pane_overlay_realized(&h, session, OverlayPane::Right),
        "its program runs on: a realized overlay is never dropped as stranded"
    );

    // the keyboard goes to the other pane; a click on the uncovered one brings it to that pane's own terminal
    click_focus(&mut h, session, &primary);
    h.turn();
    assert!(h.focused(session, &primary));
    let rect = h.deck.read_with(h.cx, |deck, _| {
        deck.page(session).unwrap().rect(Some(Slot::Split)).unwrap()
    });
    #[expect(clippy::cast_possible_truncation, reason = "test coordinates")]
    let center = gpui_kit::point(
        px((f64::from(rect.x) + f64::from(rect.width) / 2.0) as f32),
        px((f64::from(rect.y) + f64::from(rect.height) / 2.0) as f32),
    );
    h.cx.simulate_click(center, gpui_kit::Modifiers::default());
    h.turn();
    assert!(
        h.focused(session, &right),
        "a click on the uncovered pane focuses its own terminal"
    );
    assert!(h.session(session).split.focused, "the split's focus followed the click");

    // a bare toggle shows every hidden overlay: the pane overlay takes its pane's keyboard back
    visibility(&mut h, session, SessionCmd::OverlayToggle, None);
    assert!(hidden(&h, session).is_empty());
    assert_eq!(pane_overlays(&mut h, session), [(generation, true, true)]);
    assert!(!h.shown(session, &right));
}

/// Upstream's `testAPanePageOverAProgramHidesItAndClosingThePageBringsItBack` (#831), with a program over the pane: the
/// session-wide program it opened over stays mounted out of sight while the pane overlay shows on top with the
/// keyboard, a toggle round trip keeps that order, and the close brings the same program back with the keyboard.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "runs a POSIX sh command line as its overlay program")]
fn a_pane_overlay_opened_over_a_program_draws_above_it_until_it_closes(cx: &mut TestAppContext) {
    let (mut h, session, _) = overlay_harness(cx);
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.command = Some("exec cat".to_owned());
    });
    h.until("the program to start", |h| program_realized(h, session));
    let shared = program_shared(&mut h, session);
    assert_eq!(program(&mut h, session), Some((true, true)));

    open_pane_overlay(&mut h, session, OverlayPane::Left);
    assert_eq!(hidden(&h, session), ["session"]);
    assert!(!h.session(session).overlay.hidden, "the user's own bit is untouched");
    assert_eq!(
        program(&mut h, session),
        Some((false, false)),
        "still mounted, neither shown nor holding the keyboard"
    );
    let (placement, frame, _) = program_layout(&mut h, session);
    assert!(
        placement.is_none() && frame.is_some(),
        "laid out at its frame, unplaced"
    );
    let overlays = pane_overlays(&mut h, session);
    let [(generation, true, true)] = overlays[..] else {
        panic!("the pane overlay shows on top with the keyboard: {overlays:?}");
    };

    visibility(&mut h, session, SessionCmd::OverlayToggle, None);
    assert_eq!(hidden(&h, session), ["session", "left"]);
    visibility(&mut h, session, SessionCmd::OverlayToggle, None);
    assert_eq!(hidden(&h, session), ["session"]);
    assert_eq!(program(&mut h, session), Some((false, false)));
    assert_eq!(
        pane_overlays(&mut h, session),
        [(generation, true, true)],
        "a toggle round trip leaves the pane overlay above the program"
    );

    h.dispatch(Command::Session(SessionCmd::OverlayClose), session, |args| {
        args.pane = Some("left".to_owned());
    });
    h.turn();
    assert!(hidden(&h, session).is_empty());
    assert_eq!(
        program(&mut h, session),
        Some((true, true)),
        "the program comes back with the keyboard"
    );
    assert!(
        Rc::ptr_eq(&shared, &program_shared(&mut h, session)),
        "the same terminal, never rebuilt"
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "runs a POSIX sh command line as its overlay program")]
fn the_keyboard_moves_only_when_the_visible_cover_changes(cx: &mut TestAppContext) {
    let (mut h, session, _) = overlay_harness(cx);
    let (_, right) = split(&mut h, session);
    assert!(h.focused(session, &right), "the new split's pane has the keyboard");

    // the other pane's overlay coming, hiding and showing leaves the focused pane the keyboard
    open_pane_overlay(&mut h, session, OverlayPane::Left);
    let [(generation, true, false)] = pane_overlays(&mut h, session)[..] else {
        panic!("one shown pane overlay over the unfocused pane");
    };
    assert!(h.focused(session, &right));
    visibility(&mut h, session, SessionCmd::OverlayHide, Some("left"));
    assert!(h.focused(session, &right));
    visibility(&mut h, session, SessionCmd::OverlayShow, Some("left"));
    assert!(h.focused(session, &right));
    visibility(&mut h, session, SessionCmd::OverlayHide, Some("left"));
    assert_eq!(pane_overlays(&mut h, session), [(generation, false, false)]);

    // a HUD over the session takes nothing: a hidden pane overlay does not block it either
    install_hud(&mut h);
    h.dispatch(Command::Session(SessionCmd::HudOpen), session, |args| {
        args.message = Some("passing".to_owned());
    });
    h.turn();
    assert!(
        hud_generation(&mut h, session).is_some(),
        "the HUD opens over a hidden pane overlay"
    );
    assert!(h.focused(session, &right));
    h.dispatch(Command::Session(SessionCmd::HudClose), session, |_| {});
    h.turn();
    assert!(h.focused(session, &right));

    // a hidden overlay's close changes nothing the user types into: the keyboard stays wherever it is
    let elsewhere = focus_elsewhere(&mut h);
    h.dispatch(Command::Session(SessionCmd::OverlayClose), session, |args| {
        args.pane = Some("left".to_owned());
    });
    h.turn();
    assert!(pane_overlays(&mut h, session).is_empty(), "closed");
    assert!(
        h.cx.update(|window, _| elsewhere.is_focused(window)),
        "the close yanked nothing"
    );
}

/// A new overlay heard of no key: its pointer has the shape of the keys held as it opens, with the keyboard or without.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "runs a POSIX sh command line as its overlay program")]
fn an_overlay_that_opens_shapes_its_pointer_by_the_keys_held_now(cx: &mut TestAppContext) {
    use gpui_kit::CursorStyle;
    let (mut h, session, _) = overlay_harness(cx);
    let (_, right) = split(&mut h, session);
    h.cx.simulate_modifiers_change(block_keys());
    open_pane_overlay(&mut h, session, OverlayPane::Left);
    assert!(h.focused(session, &right), "the overlay covers the other pane");
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.command = Some("exec cat".to_owned());
    });
    h.until("the program to start", |h| program_realized(h, session));
    let shapes = h.deck.read_with(h.cx, |deck, cx| {
        let overlays = deck.page(session).unwrap().overlays();
        let shape = |view: &Entity<TerminalView>| view.read(cx).pointer_style();
        (
            shape(overlays.panes()[0].view()),
            shape(overlays.program().unwrap().view()),
        )
    });
    assert_eq!(shapes, (CursorStyle::Crosshair, CursorStyle::Crosshair));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "runs a POSIX sh command line as its overlay program")]
fn a_hidden_floating_program_drops_its_backdrop_and_keeps_its_size(cx: &mut TestAppContext) {
    let (mut h, session, token) = overlay_harness(cx);
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.command = Some("exec cat".to_owned());
        args.size_percent = Some(50);
    });
    h.until("the program to start", |h| program_realized(h, session));
    let half = Some(ProgramPlacement {
        sizing: Some(PanelSizing::percent(50)),
    });
    assert_eq!(program_layout(&mut h, session), (half, half, true));
    h.until("the program's grid", |h| program_cols(h, session) > 0);
    let cols = program_cols(&mut h, session);

    visibility(&mut h, session, SessionCmd::OverlayHide, None);
    assert_eq!(
        program_layout(&mut h, session),
        (None, half, false),
        "no placement and no backdrop, laid out where it shows again"
    );
    let washed = h
        .deck
        .read_with(h.cx, |deck, _| deck.page(session).unwrap().washes().clone());
    assert_eq!(washed, Washes::default(), "the washes follow the visible layer");
    assert_eq!(program(&mut h, session), Some((false, false)));
    assert!(h.focused(session, &token));
    // a resize would reach the program's grid within a few frames, as the divider's does
    for _ in 0..10 {
        h.cx.update(|window, _| window.refresh());
        h.turn();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(program_cols(&mut h, session), cols, "hiding never resized the program");

    visibility(&mut h, session, SessionCmd::OverlayShow, None);
    assert_eq!(program_layout(&mut h, session), (half, half, true));
    assert_eq!(program(&mut h, session), Some((true, true)));
    assert_eq!(program_cols(&mut h, session), cols);
}

// MARK: - HTML pages (`crate::html_overlay`, on its recording engine)

/// The recording engine and the page host on `h`'s core.
#[cfg(all(feature = "html", target_os = "linux"))]
fn page_host(h: &mut Harness<'_>) -> Rc<crate::html_overlay::testing::Recorder> {
    let web = crate::html_overlay::testing::install();
    let poster = h.state.poster().clone();
    crate::html_overlay::install(&mut h.state.core, h.state_dir.path().to_path_buf(), poster);
    web
}

#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn a_hidden_page_keeps_its_document_and_comes_back_without_a_reload(cx: &mut TestAppContext) {
    use crate::html_overlay::testing::Call;

    use super::overlay::program_page;

    let (mut h, session, token) = overlay_harness(cx);
    let web = page_host(&mut h);
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.url = Some("https://example.invalid/".to_owned());
    });
    h.turn();
    assert_eq!(program_page(&mut h, session), Some((true, true)));
    let element = |h: &mut Harness<'_>| {
        h.deck.read_with(h.cx, |deck, _| {
            deck.page(session)
                .and_then(|page| page.overlays().program_page())
                .map(|page| page.element().entity_id())
        })
    };
    let mounted = element(&mut h);
    let page_id = |h: &Harness<'_>| {
        h.session(session)
            .html_overlays()
            .into_iter()
            .map(|(_, page)| page.id)
            .collect::<Vec<_>>()
    };
    let id = page_id(&h);
    web.take();

    visibility(&mut h, session, SessionCmd::OverlayHide, None);
    assert_eq!(
        program_page(&mut h, session),
        Some((false, false)),
        "still mounted, off screen, without the keyboard"
    );
    assert!(h.focused(session, &token), "the pane under it takes the keyboard");
    assert!(
        web.take().contains(&Call::Visible(false)),
        "an unplaced page renders nothing"
    );

    visibility(&mut h, session, SessionCmd::OverlayShow, None);
    assert_eq!(program_page(&mut h, session), Some((true, true)));
    let calls = web.take();
    assert!(calls.contains(&Call::Visible(true)));
    assert!(
        !calls.iter().any(|call| matches!(
            call,
            Call::Load(_) | Call::Reload | Call::CloseView(_) | Call::CreateView { .. }
        )),
        "the same document came back: nothing reloaded or rebuilt: {calls:?}"
    );
    assert_eq!(element(&mut h), mounted, "the same element");
    assert_eq!(page_id(&h), id, "the same page");
}

/// Shows `session`'s page and waits for the deck to draw it.
#[cfg(all(feature = "html", target_os = "linux"))]
fn select(h: &mut Harness<'_>, session: Uuid) {
    h.store().select_session(Some(session));
    h.state.settle();
    h.turn();
}

/// Opens a page over `pane` of the selected `session` and marks it failed, as the engine reports a dead server.
#[cfg(all(feature = "html", target_os = "linux"))]
fn open_failed_page(h: &mut Harness<'_>, session: Uuid, pane: Option<&str>) {
    use ngterm_core::html::HtmlLoadState;

    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.url = Some("http://127.0.0.1:2/".to_owned());
        args.pane = pane.map(str::to_owned);
    });
    h.turn();
    let id = h
        .session(session)
        .html_overlays()
        .into_iter()
        .map(|(_, page)| page.id)
        .next()
        .unwrap();
    h.state.core.set_html_load_state(
        id,
        HtmlLoadState::Failed,
        Some("Error receiving data: Connection reset by peer".to_owned()),
    );
    h.state.settle();
    h.turn();
    assert!(
        h.cx.debug_bounds("htmlOverlay.error").is_some(),
        "the failed page shows its error"
    );
}

/// Hides `session`'s split.
#[cfg(all(feature = "html", target_os = "linux"))]
fn hide_split(h: &mut Harness<'_>, session: Uuid) {
    h.dispatch(Command::Session(SessionCmd::Split), session, |args| {
        args.mode = Some("off".to_owned());
    });
    h.turn();
}

/// Whether a click at the middle of `slot` (the whole page with `None`) of the shown `session` gives the keyboard to the
/// terminal carrying `token`, taken from somewhere else first.
#[cfg(all(feature = "html", target_os = "linux"))]
fn click_reaches(h: &mut Harness<'_>, session: Uuid, slot: Option<Slot>, token: &str) -> bool {
    focus_elsewhere(h);
    assert!(!h.focused(session, token));
    let rect = h
        .deck
        .read_with(h.cx, |deck, _| deck.page(session).unwrap().rect(slot).unwrap());
    #[expect(clippy::cast_possible_truncation, reason = "test coordinates")]
    let center = gpui_kit::point(
        px((f64::from(rect.x) + f64::from(rect.width) / 2.0) as f32),
        px((f64::from(rect.y) + f64::from(rect.height) / 2.0) as f32),
    );
    h.cx.simulate_click(center, gpui_kit::Modifiers::default());
    h.turn();
    h.focused(session, token)
}

/// A deck whose first session is split and selected, with the page host on the recording engine; the session, its
/// panes' tokens, and the next session, whose page the deck made after it and so stacks above it.
#[cfg(all(feature = "html", target_os = "linux"))]
fn failed_page_harness(cx: &mut TestAppContext) -> (Harness<'_>, Uuid, (String, String), Uuid) {
    // the error panel draws with the component library's theme
    cx.update(gpui_kit::init);
    let (mut h, session, _) = overlay_harness(cx);
    page_host(&mut h);
    let panes = split(&mut h, session);
    let next = h.store().sessions().map(Session::id).find(|id| *id != session).unwrap();
    (h, session, panes, next)
}

#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn a_hidden_sessions_failed_page_takes_no_click_from_the_shown_session(cx: &mut TestAppContext) {
    let (mut h, session, (_, right), next) = failed_page_harness(cx);
    select(&mut h, next);
    open_failed_page(&mut h, next, None);
    select(&mut h, session);
    assert!(
        click_reaches(&mut h, session, Some(Slot::Split), &right),
        "a click on the shown session's pane focuses its terminal"
    );
}

#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn a_failed_page_over_a_hidden_split_takes_no_click_from_the_shown_session(cx: &mut TestAppContext) {
    let (mut h, session, (_, right), next) = failed_page_harness(cx);
    select(&mut h, next);
    split(&mut h, next);
    open_failed_page(&mut h, next, Some("right"));
    hide_split(&mut h, next);
    select(&mut h, session);
    assert!(
        click_reaches(&mut h, session, Some(Slot::Split), &right),
        "a click on the shown session's pane focuses its terminal"
    );
}

#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn a_failed_page_over_its_own_hidden_split_takes_no_click_from_the_primary(cx: &mut TestAppContext) {
    let (mut h, session, (primary, _), _) = failed_page_harness(cx);
    open_failed_page(&mut h, session, Some("right"));
    // a hidden split lays out only the focused pane: the primary alone, its page with no slot left to show over
    click_focus(&mut h, session, &primary);
    h.turn();
    hide_split(&mut h, session);
    assert!(h.shown(session, &primary), "the primary shows alone");
    assert!(
        click_reaches(&mut h, session, None, &primary),
        "a click on the primary focuses its terminal"
    );
}

#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn a_hidden_failed_page_takes_no_click_from_its_own_session(cx: &mut TestAppContext) {
    let (mut h, session, (primary, _), _) = failed_page_harness(cx);
    open_failed_page(&mut h, session, None);
    visibility(&mut h, session, SessionCmd::OverlayHide, None);
    assert!(
        click_reaches(&mut h, session, Some(Slot::Primary), &primary),
        "a click on the pane under the hidden page focuses its terminal"
    );
}

#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn the_strips_hide_hides_only_its_own_pane(cx: &mut TestAppContext) {
    let (mut h, session, _) = overlay_harness(cx);
    let _web = page_host(&mut h);
    // the strip offers Hide only with Settings > Interface's Hide overlays button on
    h.cx.update(|_, cx| crate::html_overlay::sync_strip_hide(true, cx));
    let (_, right) = split(&mut h, session);
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.command = Some("exec cat".to_owned());
        args.size_percent = Some(40);
    });
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.url = Some("https://example.invalid/".to_owned());
        args.pane = Some("right".to_owned());
    });
    h.turn();
    visibility(&mut h, session, SessionCmd::OverlayHide, None);
    visibility(&mut h, session, SessionCmd::OverlayShow, Some("right"));
    assert_eq!(hidden(&h, session), ["session"]);

    let hide =
        h.cx.debug_bounds("htmlOverlay.hide")
            .expect("the shown page's strip carries Hide");
    h.cx.simulate_click(hide.center(), gpui_kit::Modifiers::default());
    h.turn();
    assert_eq!(
        hidden(&h, session),
        ["session", "right"],
        "its own pane hid, the rest stayed as it was"
    );
    assert!(h.focused(session, &right), "the pane under it takes the keyboard");
}

/// The focus handle of `session`'s only pane page.
#[cfg(all(feature = "html", target_os = "linux"))]
fn pane_page_focus(h: &mut Harness<'_>, session: Uuid) -> gpui_kit::FocusHandle {
    let deck = h.deck.clone();
    h.cx.update(|_, cx| {
        let page = &deck.read(cx).page(session).unwrap().overlays().pane_pages()[0];
        gpui_kit::Focusable::focus_handle(page.element().read(cx), cx)
    })
}

/// A split session whose focused right pane shows a page, which the sync gave the keyboard and whose focus listeners
/// ran: the session and the left pane's token.
#[cfg(all(feature = "html", target_os = "linux"))]
fn pane_page_harness(cx: &mut TestAppContext) -> (Harness<'_>, Uuid, String) {
    let (mut h, session, _) = overlay_harness(cx);
    let _web = page_host(&mut h);
    let (left, _) = split(&mut h, session);
    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.url = Some("https://example.invalid/".to_owned());
        args.pane = Some("right".to_owned());
    });
    let _gave = reconcile_only(&mut h);
    crate::terminal::run_frame(h.cx);
    (h, session, left)
}

/// `session.focus pane=left` as the app runs it: the request's task, then the window's sync, before the tasks posted
/// earlier run.
#[cfg(all(feature = "html", target_os = "linux"))]
fn focus_left_before_the_queued_tasks(h: &mut Harness<'_>, session: Uuid) {
    h.dispatch(Command::Session(SessionCmd::Focus), session, |args| {
        args.pane = Some("left".to_owned());
    });
    let _gave = reconcile_only(h);
    h.turn();
    h.turn();
}

/// A pane page's focus-in, by the deck or by the user, reaches the model through a task that a later `session.focus`
/// can overtake: the request holds over it.
#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn a_focus_request_outlasts_a_pane_pages_queued_focus_report(cx: &mut TestAppContext) {
    let (mut h, session, left) = pane_page_harness(cx);
    let page = pane_page_focus(&mut h, session);
    assert!(
        h.cx.update(|window, _| page.is_focused(window)),
        "the page holds the keyboard"
    );
    focus_left_before_the_queued_tasks(&mut h, session);
    assert!(
        !h.session(session).split.focused,
        "the deck's focus of the page is no late report"
    );
    assert!(h.focused(session, &left));

    // the user focuses the page other than by a press: its report moves the split's focus
    h.cx.update(|window, cx| window.focus(&page, cx));
    crate::terminal::run_frame(h.cx);
    h.turn();
    assert!(
        h.session(session).split.focused,
        "the user's focus of the page moves the split's focus"
    );

    // and a request that comes before that report runs holds
    focus_left_before_the_queued_tasks(&mut h, session);
    h.cx.update(|window, cx| window.focus(&page, cx));
    crate::terminal::run_frame(h.cx);
    focus_left_before_the_queued_tasks(&mut h, session);
    assert!(
        !h.session(session).split.focused,
        "the overtaken report changed nothing"
    );
    assert!(h.focused(session, &left));
}

/// The click on a pane page that closes a popup gives the page the keyboard, and the deck syncs before the frame that
/// runs the focus listeners.
#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn a_pane_page_clicked_to_close_a_popup_keeps_the_keyboard(cx: &mut TestAppContext) {
    let (mut h, session, left) = pane_page_harness(cx);
    focus_left_before_the_queued_tasks(&mut h, session);
    assert!(h.focused(session, &left));
    let page = pane_page_focus(&mut h, session);
    super::focus_elsewhere(&mut h);
    super::hold(&mut h, true, None);
    h.turn();
    h.cx.hold_frames(true);
    press_pane_page(&mut h, session);
    super::hold(&mut h, false, None);
    h.turn();
    h.cx.hold_frames(false);
    h.turn();
    assert!(h.cx.update(|window, _| page.is_focused(window)), "the page keeps it");
    assert!(h.session(session).split.focused, "the model follows");
}

/// A left press on the center of the right pane, which a page covers.
#[cfg(all(feature = "html", target_os = "linux"))]
fn press_pane_page(h: &mut Harness<'_>, session: Uuid) {
    let rect = h.deck.read_with(h.cx, |deck, _| {
        deck.page(session).unwrap().rect(Some(Slot::Split)).unwrap()
    });
    #[expect(clippy::cast_possible_truncation, reason = "test coordinates")]
    let center = gpui_kit::point(
        px((f64::from(rect.x) + f64::from(rect.width) / 2.0) as f32),
        px((f64::from(rect.y) + f64::from(rect.height) / 2.0) as f32),
    );
    h.cx.simulate_mouse_down(center, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::default());
}

/// A press on a pane page reports the split's focus at once, and the deck's report of the focus-in follows with the
/// frame: a focus request that comes before that report runs holds.
#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn a_focus_request_outlasts_the_deck_report_after_a_press_on_a_pane_page(cx: &mut TestAppContext) {
    let (mut h, session, left) = pane_page_harness(cx);
    focus_left_before_the_queued_tasks(&mut h, session);
    assert!(h.focused(session, &left));
    press_pane_page(&mut h, session);
    crate::terminal::run_frame(h.cx);
    let mut queued = std::mem::take(&mut *h.posted.0.lock().unwrap()).into_iter();
    let press = queued.next().expect("the press reported the split's focus");
    press(&mut h.state);
    assert!(h.session(session).split.focused, "the press moves the split's focus");
    let after = queued.collect::<Vec<_>>();
    assert!(!after.is_empty(), "the deck's report of the focus-in is queued");
    h.posted.0.lock().unwrap().extend(after);

    focus_left_before_the_queued_tasks(&mut h, session);
    assert!(
        !h.session(session).split.focused,
        "the overtaken report changed nothing"
    );
    assert!(h.focused(session, &left));
}

/// A split session whose focused left pane has a failed viewer page on its right: the session and the page.
#[cfg(all(feature = "html", target_os = "linux"))]
fn failed_pane_page_harness(cx: &mut TestAppContext) -> (Harness<'_>, Uuid, Uuid) {
    use ngterm_core::html::{HtmlLoadState, HtmlOverlay, HtmlPageFlags, HtmlSource};

    cx.update(gpui_kit::init);
    let (mut h, session, _) = overlay_harness(cx);
    let _web = page_host(&mut h);
    let (left, _) = split(&mut h, session);
    let mut page = HtmlOverlay::new(
        HtmlSource::Markdown {
            path: "/not-read.md".to_owned(),
        },
        HtmlPageFlags::default(),
    );
    page.load_state = HtmlLoadState::Failed;
    page.load_error = Some("not found".to_owned());
    let id = page.id;
    let window = h.window;
    h.state
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .open_html_overlay(session, Some(OverlayPane::Right), page, None, None)
        .unwrap();
    h.dispatch(Command::Session(SessionCmd::Focus), session, |args| {
        args.pane = Some("left".to_owned());
    });
    h.turn();
    assert!(h.focused(session, &left));
    (h, session, id)
}

/// A click at `at` on the failed pane page moves the split's focus to it, and Esc then closes the page. Whether the page
/// itself, and not its error text, had the keyboard after the click.
#[cfg(all(feature = "html", target_os = "linux"))]
fn click_then_escape(h: &mut Harness<'_>, session: Uuid, id: Uuid, at: gpui_kit::Point<gpui_kit::Pixels>) -> bool {
    h.cx.simulate_click(at, gpui_kit::Modifiers::default());
    crate::terminal::run_frame(h.cx);
    h.turn();
    h.turn();
    assert!(h.session(session).split.focused, "the split's focus follows the click");
    let handle = pane_page_focus(h, session);
    assert!(h.cx.update(|window, cx| handle.contains_focused(window, cx)));
    let page_itself = h.cx.update(|window, _| handle.is_focused(window));

    let escape = gpui_kit::Keystroke::parse("escape").unwrap();
    let stroke = crate::terminal::input::KeyStroke::new(&escape, &crate::terminal::input::Source::Keystroke, false);
    assert!(h.cx.update(|window, cx| crate::html_overlay::key_down(&escape, &stroke, window, cx)));
    h.turn();
    assert!(h.state.core.html_overlay_slot(id).is_none(), "Esc closed the page");
    page_itself
}

/// A click on the error text of a failed pane page gives it the keyboard inside the page: the split's focus follows as for
/// the page itself, the text keeps the keyboard, and Esc closes the page.
#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn the_error_text_of_a_failed_pane_page_takes_the_split_focus_and_closes_on_escape(cx: &mut TestAppContext) {
    let (mut h, session, id) = failed_pane_page_harness(cx);
    let text =
        h.cx.debug_bounds("html-failure-error")
            .expect("the page failed")
            .center();
    assert!(
        !click_then_escape(&mut h, session, id, text),
        "the text keeps the keyboard, so its selection can be copied"
    );
}

/// A click on the empty area of a failed pane page gives the page the keyboard and the split's focus.
#[cfg(all(feature = "html", target_os = "linux"))]
#[gpui_kit::test]
fn the_empty_area_of_a_failed_pane_page_takes_the_split_focus_and_closes_on_escape(cx: &mut TestAppContext) {
    let (mut h, session, id) = failed_pane_page_harness(cx);
    let panel = h.cx.debug_bounds("htmlOverlay.error").expect("the page failed");
    let corner = panel.origin + gpui_kit::point(px(8.), px(8.));
    assert!(click_then_escape(&mut h, session, id, corner));
}
