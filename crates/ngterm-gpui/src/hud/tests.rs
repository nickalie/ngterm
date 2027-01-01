//! The panel's placement, config, painter and link modifier, ported from the GTK build's `hud.rs` tests. The panel on
//! its page (mounted, passive, replaced, closed, its Ctrl-click) is the deck's tests (`deck/tests.rs`).

use ngterm_core::hud::HudSpec;
use ngterm_core::model::HudState;

use super::*;

fn style(position: HudPosition, sticky: bool) -> PanelStyle {
    PanelStyle {
        width_fraction: 0.5,
        height_fraction: 0.1,
        height_points: Some(60.0),
        edge_margin: if sticky { 0.0 } else { 0.1 },
        position,
        frame: true,
    }
}

fn pane() -> Rect {
    Rect {
        x: 0,
        y: 0,
        width: 1000,
        height: 600,
    }
}

#[test]
fn a_centered_panel_sits_in_the_middle() {
    let frame = style(HudPosition::Center, false).panel_frame(pane());
    assert_eq!(
        frame,
        Rect {
            x: 250,
            y: 270,
            width: 500,
            height: 60
        }
    );
}

#[test]
fn an_anchored_panel_holds_the_edge_margin_unless_sticky() {
    let frame = style(HudPosition::TopLeft, false).panel_frame(pane());
    // across: (1000 * (0.25 - 0.1)) = 150 off center; down: 600 * ((1 - 0.1) / 2 - 0.1) = 210 up
    assert_eq!((frame.x, frame.y), (100, 60));
    let sticky = style(HudPosition::BottomRight, true).panel_frame(pane());
    assert_eq!(
        (sticky.x + sticky.width, sticky.y + sticky.height),
        (1000, 600),
        "flush with the corner"
    );
}

#[test]
fn a_scoped_panel_is_placed_in_its_pane() {
    let right = Rect {
        x: 501,
        y: 0,
        width: 499,
        height: 600,
    };
    let frame = style(HudPosition::Center, false).panel_frame(right);
    assert!(frame.x > right.x && frame.x + frame.width < right.x + right.width);
}

#[test]
fn the_style_follows_the_slot() {
    let mut slot = OverlaySlot {
        active: true,
        size_percent: Some(40),
        ..OverlaySlot::default()
    };
    assert_eq!(PanelStyle::of(&slot), None, "no hud");
    let mut spec = HudSpec::new("m");
    spec.sticky = true;
    spec.frame = false;
    spec.position = HudPosition::BottomCenter;
    slot.hud = Some(HudState {
        spec,
        pane_identity: None,
        file: PathBuf::from("/tmp/x"),
        height_percent: 12,
        height_points: Some(48.0),
        font_size: None,
        resized_width_percent: None,
    });
    let style = PanelStyle::of(&slot).unwrap();
    assert!((style.width_fraction - 0.4).abs() < 1e-9);
    assert_eq!(style.height_points, Some(48.0));
    assert!(style.edge_margin.abs() < f64::EPSILON && !style.frame);
    assert_eq!(style.position, HudPosition::BottomCenter);
}

/// The pane upstream's sticky cases lay a caption out in.
const CAPTION_PANE: Rect = Rect {
    x: 200,
    y: 100,
    width: 1000,
    height: 800,
};

/// A 48-point caption's style at `position` and `size_percent` (upstream's `captionSession`).
fn caption(position: HudPosition, size_percent: i64, sticky: bool, frame: bool) -> PanelStyle {
    let mut spec = HudSpec::new("caption");
    spec.position = position;
    spec.sticky = sticky;
    spec.frame = frame;
    let slot = OverlaySlot {
        active: true,
        size_percent: Some(size_percent),
        hud: Some(HudState {
            spec,
            pane_identity: None,
            file: PathBuf::from("/tmp/x"),
            height_percent: 10,
            height_points: Some(48.0),
            font_size: None,
            resized_width_percent: None,
        }),
        ..OverlaySlot::default()
    };
    PanelStyle::of(&slot).unwrap()
}

#[test]
fn a_sticky_top_panel_sits_flush_and_spans_the_pane() {
    let panel = caption(HudPosition::TopCenter, 100, true, false).panel_frame(CAPTION_PANE);
    assert_eq!(
        panel,
        Rect {
            x: 200,
            y: 100,
            width: 1000,
            height: 48
        }
    );
}

#[test]
fn a_sticky_bottom_panel_sits_flush_at_the_bottom() {
    let panel = caption(HudPosition::BottomCenter, 100, true, false).panel_frame(CAPTION_PANE);
    assert_eq!(panel.y + panel.height, CAPTION_PANE.y + CAPTION_PANE.height);
    assert_eq!(panel.height, 48);
}

#[test]
fn a_sticky_corner_panel_touches_both_edges() {
    let panel = caption(HudPosition::BottomRight, 40, true, false).panel_frame(CAPTION_PANE);
    assert_eq!(panel.x + panel.width, CAPTION_PANE.x + CAPTION_PANE.width);
    assert_eq!(panel.y + panel.height, CAPTION_PANE.y + CAPTION_PANE.height);
    assert_eq!(panel.width, 400);
}

#[test]
fn a_sticky_side_panel_touches_its_edge_and_stays_vertically_centered() {
    let panel = caption(HudPosition::CenterLeft, 40, true, false).panel_frame(CAPTION_PANE);
    assert_eq!(panel.x, CAPTION_PANE.x);
    assert_eq!(
        2 * panel.y + panel.height,
        2 * CAPTION_PANE.y + CAPTION_PANE.height,
        "the same middle"
    );
}

#[test]
fn sticky_changes_nothing_at_center() {
    let sticky = caption(HudPosition::Center, 40, true, false);
    let loose = caption(HudPosition::Center, 40, false, false);
    assert_eq!(sticky.panel_frame(CAPTION_PANE), loose.panel_frame(CAPTION_PANE));
}

#[test]
fn a_panel_that_is_not_sticky_keeps_its_edge_margin() {
    let panel = caption(HudPosition::TopLeft, 40, false, false).panel_frame(CAPTION_PANE);
    assert_eq!((panel.x, panel.y), (CAPTION_PANE.x + 100, CAPTION_PANE.y + 80));
}

#[test]
fn the_height_in_points_wins_over_the_fraction_whatever_the_pane_height() {
    let style = caption(HudPosition::Center, 40, false, true);
    assert!(style.height_fraction > 0.0, "a fraction is there to lose to");
    for height in [500, 1000] {
        let pane = Rect { height, ..CAPTION_PANE };
        assert_eq!(style.panel_frame(pane).height, 48, "{height}");
    }
}

#[test]
fn the_page_places_a_scoped_panel_in_its_pane_and_nothing_while_it_is_not_laid_out() {
    use crate::split::{Panes, geometry};
    use ngterm_core::model::SplitAxis;
    let placement = HudPlacement {
        style: caption(HudPosition::TopCenter, 100, true, false),
        scope: Some(Slot::Split),
    };
    let laid = geometry(Panes::Both, SplitAxis::LeftRight, 0.5, 1000, 600);
    let rect = crate::split::Place::Hud(placement);
    let page = |panes, geometry: &crate::split::Geometry| rect.rect(panes, geometry, SplitAxis::LeftRight, 1000, 600);
    let placed = page(Panes::Both, &laid);
    assert_eq!((placed.x, placed.y, placed.width), (laid.split.x, 0, laid.split.width));
    let alone = geometry(Panes::Alone(Slot::Primary), SplitAxis::LeftRight, 0.5, 1000, 600);
    assert!(
        page(Panes::Alone(Slot::Primary), &alone).is_empty(),
        "its pane is not laid out"
    );
    let whole = crate::split::Place::Hud(HudPlacement {
        scope: None,
        ..placement
    });
    assert_eq!(
        whole.rect(Panes::Both, &laid, SplitAxis::LeftRight, 1000, 600).width,
        1000
    );
}

#[test]
fn the_config_pins_the_padding_and_paints_the_background() {
    let plain = config_overlay(None, 1.0);
    assert!(plain.contains("window-padding-x = 8\n") && plain.contains("window-padding-y = 6\n"));
    assert!(!plain.contains("background ="));
    let colored = config_overlay(Some("#102030"), 1.0);
    assert!(colored.contains("background = #102030\n"));
    assert!(colored.contains("background-opacity = 1\n"));
    assert!(colored.contains("window-padding-balance = true"));
    let translucent = config_overlay(Some("#102030"), 0.7);
    assert!(
        translucent.contains("background-opacity = 0.7\n"),
        "the window's translucency baked in: {translucent}"
    );
}

/// Upstream's `HudLinkClick` test: ⌘ and the ⌘⌥ reveal chord click a link, ⌥ alone, ⌘⇧, ⌘⌥⇧ and ⌘⌃ do not (Ctrl or
/// Super standing for ⌘).
#[test]
fn ctrl_or_super_and_the_reveal_chord_are_the_link_modifiers() {
    assert!(is_link_modifier(&Modifiers::control()));
    assert!(is_link_modifier(&Modifiers {
        control: true,
        alt: true,
        ..Modifiers::default()
    }));
    assert!(is_link_modifier(&Modifiers {
        platform: true,
        ..Modifiers::default()
    }));
    assert!(is_link_modifier(&Modifiers {
        platform: true,
        alt: true,
        ..Modifiers::default()
    }));
    assert!(!is_link_modifier(&Modifiers {
        platform: true,
        shift: true,
        ..Modifiers::default()
    }));
    assert!(!is_link_modifier(&Modifiers {
        platform: true,
        alt: true,
        shift: true,
        ..Modifiers::default()
    }));
    assert!(!is_link_modifier(&Modifiers {
        control: true,
        function: true,
        ..Modifiers::default()
    }));
    assert!(!is_link_modifier(&Modifiers::control_shift()));
    assert!(!is_link_modifier(&Modifiers {
        control: true,
        alt: true,
        shift: true,
        ..Modifiers::default()
    }));
    assert!(!is_link_modifier(&Modifiers {
        alt: true,
        ..Modifiers::default()
    }));
    assert!(!is_link_modifier(&Modifiers {
        control: true,
        platform: true,
        ..Modifiers::default()
    }));
    assert!(!is_link_modifier(&Modifiers::default()));
}

#[gpui_kit::test]
fn the_cell_estimate_measures_the_terminals_face(cx: &mut gpui_kit::TestAppContext) {
    let text = cx.update(|cx| {
        crate::terminal::register_embedded_fonts(cx.text_system());
        Arc::clone(cx.text_system())
    });
    let estimate = cell_estimator(text);
    let (width, height) = estimate(None, 13.0);
    assert!(width >= 1.0 && height > width, "{width}x{height}");
    let (bigger, _) = estimate(None, 26.0);
    assert!(bigger > width, "twice the size is wider: {bigger} > {width}");
}

#[derive(Default)]
struct Posted(std::sync::Mutex<Vec<ngterm_host::MainTask<AppState>>>);

impl ngterm_host::MainLoop<AppState> for Posted {
    fn post(&self, task: ngterm_host::MainTask<AppState>) -> Result<(), ngterm_host::MainLoopClosed> {
        self.0.lock().unwrap().push(task);
        Ok(())
    }

    fn post_after(
        &self,
        _: std::time::Duration,
        _: ngterm_host::MainTask<AppState>,
    ) -> Result<(), ngterm_host::MainLoopClosed> {
        Ok(())
    }
}

fn event_state(dir: &std::path::Path) -> (AppState, Arc<Posted>, Uuid, Uuid) {
    let library = ngterm_core::model::WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let session = library.store(window).unwrap().active_session().unwrap().id();
    let core = ngterm_core::Core::new(
        ngterm_core::CoreConfig {
            app: ngterm_proto::AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        ngterm_core::CoreState {
            library,
            ..ngterm_core::CoreState::default()
        },
    );
    let mut state = AppState::new(core);
    state.core.set_hud_body_dir(dir.to_path_buf());
    state.core.set_cell_estimator(Box::new(|_, _| (8.0, 16.0)));
    let posted = Arc::new(Posted::default());
    let main_loop: Arc<dyn ngterm_host::MainLoop<AppState>> = posted.clone();
    state.attach(Arc::downgrade(&main_loop));
    (state, posted, window, session)
}

fn send_event(state: &mut AppState, posted: &Posted, session: Uuid, generation: u64, event: &TerminalEvent) {
    panel_event(state.poster(), session, generation, event);
    let tasks = std::mem::take(&mut *posted.0.lock().unwrap());
    for task in tasks {
        task(state);
    }
}

fn open_hud(state: &mut AppState, session: Uuid, message: &str) -> (u64, PathBuf) {
    let response = state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Session(ngterm_proto::command::SessionCmd::HudOpen),
        target: Some(session.to_string()),
        args: Some(ngterm_proto::Args {
            message: Some(message.to_owned()),
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    let slot = &state.core.library().held_session(session).unwrap().overlay;
    (slot.generation, slot.hud.as_ref().unwrap().file.clone())
}

/// The grid the painter centers in, which the body's rows are cut to, and the grid of the panel's terminal at `scale`
/// with a cell of `cell` device pixels, for the live HUD of `session` over `pane`.
fn painted_and_drawn_grids(
    state: &mut AppState,
    session: Uuid,
    pane: Rect,
    (cell, scale): ((u32, u32), f32),
) -> ((usize, usize), (usize, usize)) {
    use crate::terminal::{Geometry, Padding, TerminalConfig};
    let logical = |device: u32| f64::from(device) / f64::from(scale);
    let measured = (logical(cell.0), logical(cell.1));
    state.core.set_cell_estimator(Box::new(move |_, _| measured));
    state.core.report_hud_frames(
        session,
        &ngterm_core::hud::HudPaneFrames {
            detail: Some(ngterm_core::hud::HudPaneFrame {
                x: 0.0,
                y: 0.0,
                width: f64::from(pane.width),
                height: f64::from(pane.height),
            }),
            ..ngterm_core::hud::HudPaneFrames::default()
        },
    );
    assert!(state.core.refresh_hud(session));
    let slot = &state.core.library().held_session(session).unwrap().overlay;
    let body = std::fs::read_to_string(&slot.hud.as_ref().unwrap().file).unwrap();
    let mut header = body.split(' ').map(str::parse::<usize>);
    let painted = (header.next().unwrap().unwrap(), header.next().unwrap().unwrap());

    let mut loader = ngterm_core::ghostty_config::Loader::new(None);
    loader.load_text("hud", &config_overlay(None, 1.0));
    let config = TerminalConfig::from_ghostty(&loader.finish().finalize(false, &[]).config);
    let rect = PanelStyle::of(slot).unwrap().panel_frame(pane);
    #[expect(clippy::cast_precision_loss, reason = "a small panel's pixels")]
    let laid_out = |logical: i32| (logical as f32 * scale).round() / scale;
    let device = |logical: i32| crate::terminal::device_from(laid_out(logical), scale);
    let metrics = crate::terminal::CellMetrics::calc(&crate::terminal::FaceMetrics {
        cell_width: f64::from(cell.0),
        ascent: f64::from(cell.1),
        ..crate::terminal::FaceMetrics::default()
    });
    let drawn = Geometry::new(
        (device(rect.width), device(rect.height)),
        &metrics,
        Padding::from_config(&config.padding, scale),
        config.padding.balance,
    );
    (painted, (usize::from(drawn.cols), usize::from(drawn.rows)))
}

#[test]
fn the_panels_terminal_has_each_row_and_column_the_painter_was_given() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, _, _, session) = event_state(dir.path());
    let row = "w".repeat(50);
    let tall = [row.as_str(); 5].join(" ");
    for (message, frame, size_percent) in [
        (tall.as_str(), true, None),
        (&format!("{row} {row}"), false, None),
        ("a panel of few columns", true, Some(10)),
    ] {
        let response = state.core.dispatch(&ngterm_proto::Request {
            cmd: ngterm_proto::Command::Session(ngterm_proto::command::SessionCmd::HudOpen),
            target: Some(session.to_string()),
            args: Some(ngterm_proto::Args {
                message: Some(message.to_owned()),
                frame: Some(frame),
                size_percent,
                ..ngterm_proto::Args::default()
            }),
        });
        assert!(response.ok, "{response:?}");
        for (cell, scale) in [
            ((10, 23), 1.0),
            ((12, 29), 1.25),
            ((15, 34), 1.5),
            ((17, 40), 1.75),
            ((10, 48), 1.75),
            ((20, 46), 2.0),
        ] {
            for height in (20..520).step_by(3) {
                let pane = Rect {
                    x: 0,
                    y: 0,
                    width: 200 + height,
                    height,
                };
                let (painted, drawn) = painted_and_drawn_grids(&mut state, session, pane, (cell, scale));
                assert!(
                    painted.0 <= drawn.0 && painted.1 <= drawn.1,
                    "{message:?} in {pane:?} at {scale}: painted for {painted:?}, drawn in {drawn:?}"
                );
            }
        }
    }
}

#[test]
fn a_panel_of_part_pixels_stays_inside_its_pane() {
    for position in [HudPosition::TopLeft, HudPosition::BottomRight, HudPosition::Center] {
        let sticky = PanelStyle {
            height_points: Some(47.2),
            width_fraction: 0.333,
            ..style(position, true)
        };
        let panel = sticky.panel_frame(CAPTION_PANE);
        assert_eq!((panel.width, panel.height), (333, 48), "{position:?}");
        assert!(panel.x >= CAPTION_PANE.x && panel.y >= CAPTION_PANE.y, "{panel:?}");
        assert!(
            panel.x + panel.width <= CAPTION_PANE.x + CAPTION_PANE.width
                && panel.y + panel.height <= CAPTION_PANE.y + CAPTION_PANE.height,
            "{position:?}: {panel:?}"
        );
    }
}

#[test]
fn a_painters_late_exit_keeps_its_replacement_and_its_own_exit_removes_the_body() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, posted, _, session) = event_state(dir.path());
    let (old, _) = open_hud(&mut state, session, "old");
    let (current, file) = open_hud(&mut state, session, "replacement");
    let exited = TerminalEvent::Pane(ngterm_term::PaneEvent::Exited(ngterm_term::ExitStatus {
        code: 0,
        unknown: false,
        signal: None,
        held: false,
    }));
    send_event(&mut state, &posted, session, old, &exited);
    assert!(file.exists());
    assert!(state.core.library().held_session(session).unwrap().overlay.hud_active());
    send_event(&mut state, &posted, session, current, &exited);
    assert!(!file.exists());
    assert!(!state.core.library().held_session(session).unwrap().overlay.hud_active());
}

#[test]
fn font_and_spawn_events_refresh_the_body_and_hud_links_use_the_browser() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, posted, _, session) = event_state(dir.path());
    let (generation, file) = open_hud(&mut state, session, "still painting");
    for event in [TerminalEvent::Spawned, TerminalEvent::FontSize] {
        std::fs::remove_file(&file).unwrap();
        send_event(&mut state, &posted, session, generation, &event);
        assert!(std::fs::read_to_string(&file).unwrap().contains("still painting"));
    }
    let event = TerminalEvent::OpenUrl {
        url: "https://example.com/hud".to_owned(),
        intent: ngterm_core::link_policy::ClickIntent::Browser,
        kind: crate::terminal::LinkKind::Osc8,
    };
    send_event(&mut state, &posted, session, generation, &event);
    assert_eq!(state.take_frontend_work().open_urls, ["https://example.com/hud"]);
    send_event(
        &mut state,
        &posted,
        Uuid::new_v4(),
        generation,
        &TerminalEvent::FontSize,
    );
    assert!(file.exists(), "an event for a gone session leaves the live HUD alone");
}

#[gpui_kit::test]
fn an_explicit_font_family_measures_a_cell_and_blank_names_use_the_default(cx: &mut gpui_kit::TestAppContext) {
    let text = cx.update(|cx| {
        crate::terminal::register_embedded_fonts(cx.text_system());
        Arc::clone(cx.text_system())
    });
    let estimate = cell_estimator(text);
    let default = estimate(None, 14.0);
    assert_eq!(estimate(Some("  "), 14.0), default);
    let (width, height) = estimate(Some("JetBrains Mono"), 14.0);
    assert!(width >= 1.0 && height >= width);
}

struct PanelHarness<'a> {
    state: AppState,
    posted: Arc<Posted>,
    deck: Entity<crate::deck::Deck>,
    session: Uuid,
    cx: &'a mut gpui_kit::VisualTestContext,
}

impl PanelHarness<'_> {
    fn turn(&mut self) {
        let tasks = std::mem::take(&mut *self.posted.0.lock().unwrap());
        for task in tasks {
            task(&mut self.state);
        }
        let core = &mut self.state.core;
        self.deck.update_in(self.cx, |deck, window, cx| {
            let _ = deck.reconcile(core, false, window, cx);
        });
        crate::terminal::run_frame(self.cx);
    }

    fn panel(&self) -> (Entity<Terminal>, Entity<TerminalView>) {
        self.deck.read_with(self.cx, |deck, _| {
            let panel = deck.page(self.session).unwrap().hud().panel().unwrap();
            (panel.terminal().clone(), panel.view().clone())
        })
    }
}

fn panel_harness<'a>(dir: &std::path::Path, cx: &'a mut gpui_kit::TestAppContext) -> PanelHarness<'a> {
    cx.executor().allow_parking();
    cx.update(gpui_kit::init);
    let (mut state, posted, window, session) = event_state(dir);
    open_hud(&mut state, session, "https://example.com/panel");
    let env = Rc::new(DeckEnv::new(
        crate::pane::PaneContext {
            socket: dir.join("unused.sock").to_string_lossy().into_owned(),
            program_version: "1.2.3".to_owned(),
        },
        Rc::new(|launch| {
            let launch = launch.clone();
            Box::new(move |config| {
                if launch.painter.is_none() {
                    return Err(ngterm_term::PaneError::Closed);
                }
                let host =
                    ngterm_term::Host::new(&ngterm_core::ghostty_config::GhosttyConfig::default(), None, None, None);
                ngterm_term::Pane::launch(&launch, &host, &config)
            })
        }),
        crate::terminal::TerminalConfig::default(),
        state.poster().clone(),
        crate::deck::Watermarks {
            state_dir: dir.to_path_buf(),
            config_with: Rc::new(|overlay| {
                let mut loader = ngterm_core::ghostty_config::Loader::new(None);
                loader.load_text("hud", overlay);
                crate::terminal::TerminalConfig::from_ghostty(&loader.finish().finalize(false, &[]).config)
            }),
        },
    ));
    let (deck, cx) = cx.add_window_view(|_, _| crate::deck::Deck::new(window, env));
    cx.simulate_resize(gpui_kit::size(px(800.), px(600.)));
    let mut harness = PanelHarness {
        state,
        posted,
        deck,
        session,
        cx,
    };
    harness.turn();
    harness
}

/// The (row, column) of the panel link's first cell on a screen of `lines`.
fn link_cell(lines: &[String]) -> Option<(usize, usize)> {
    lines
        .iter()
        .enumerate()
        .find_map(|(row, line)| line.find("https://").map(|column| (row, column)))
}

/// Where the painter puts the panel link's first cell for `body` (the body file as written now), read off its own
/// frame: each row starts with a CNL, a line's indent is one CUF.
fn settled_link_cell(body: &str) -> Option<(usize, usize)> {
    let frame = ngterm_core::hud::painter::Painter::new().tick(body).output?;
    let before = &frame[..frame.find("https://")?];
    let line = before.rsplit("\x1b[E").next().unwrap_or(before);
    let indent = line
        .rsplit_once("\x1b[")
        .and_then(|(_, last)| last.strip_suffix('C'))
        .map_or(0, |columns| columns.parse().unwrap());
    Some((before.matches("\x1b[E").count(), indent))
}

/// The panel's settled link, and where a pointer over it is.
fn settled_panel_link(h: &mut PanelHarness<'_>) -> (Entity<TerminalView>, gpui_kit::Point<gpui_kit::Pixels>) {
    let (_, view) = h.panel();
    let body = h
        .state
        .core
        .library()
        .held_session(h.session)
        .unwrap()
        .overlay
        .hud
        .as_ref()
        .unwrap()
        .file
        .clone();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    // the panel shows first at its unmeasured size; its measure (posted once it spawns) resizes it, and until the
    // painter paints again the screen keeps the old frame reflowed, its link where the settled panel has none
    loop {
        h.turn();
        let expected = settled_link_cell(&std::fs::read_to_string(&body).unwrap_or_default());
        let painted = view.read_with(h.cx, |view, _| {
            view.painted().and_then(|frame| link_cell(&frame.lines()))
        });
        if h.posted.0.lock().unwrap().is_empty() && painted.is_some() && painted == expected {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the painter's link never settled: painted at {painted:?}, expected at {expected:?}"
        );
        std::thread::yield_now();
    }
    let (terminal, _) = h.panel();
    let at = h.deck.read_with(h.cx, |deck, cx| {
        let page = deck.page(h.session).unwrap();
        let placement = page.hud().placement().unwrap();
        let rect = placement.style.panel_frame(Rect {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        });
        let (cell_x, cell_y) = terminal.read(cx).shared().cell_size();
        let (row, column) = link_cell(&view.read(cx).painted().unwrap().lines()).expect("the link has a painted cell");
        #[expect(clippy::cast_precision_loss, reason = "the panel's row and column fit f64")]
        let (row, column) = (row as f64, column as f64);
        #[expect(clippy::cast_possible_truncation, reason = "the test window's coordinates fit f32")]
        gpui_kit::point(
            px((f64::from(rect.x) + 8.0 + (column + 2.5) * cell_x) as f32),
            px((f64::from(rect.y) + 6.0 + (row + 0.75) * cell_y) as f32),
        )
    });
    (view, at)
}

#[gpui_kit::test]
fn hovering_a_hud_link_marks_it_and_leaving_or_adding_a_modifier_clears_it(cx: &mut gpui_kit::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = panel_harness(dir.path(), cx);
    let (view, at) = settled_panel_link(&mut h);
    let (terminal, _) = h.panel();
    h.cx.simulate_mouse_move(at, None, Modifiers::control());
    h.turn();
    assert!(view.read_with(h.cx, |view, _| view.hovered_link().is_some()));
    h.cx.simulate_mouse_move(at, None, Modifiers::control_shift());
    h.turn();
    assert!(view.read_with(h.cx, |view, _| view.hovered_link().is_none()));
    h.cx.simulate_mouse_move(at, None, Modifiers::control());
    h.turn();
    assert!(view.read_with(h.cx, |view, _| view.hovered_link().is_some()));
    // Control still held: only leaving the panel clears it
    h.cx.simulate_mouse_move(gpui_kit::point(px(0.), px(0.)), None, Modifiers::control());
    h.turn();
    assert!(view.read_with(h.cx, |view, _| view.hovered_link().is_none()));
    // an app config change: the panel takes it under its own overlay (its padding) again
    let padding =
        |cx: &gpui_kit::VisualTestContext| terminal.read_with(cx, |terminal, _| terminal.shared().config().padding);
    let own = padding(h.cx);
    terminal.update(h.cx, |terminal, cx| {
        terminal.set_config(crate::terminal::TerminalConfig::default(), cx);
    });
    assert_ne!(padding(h.cx), own, "the default config has no panel padding");
    h.deck.update(h.cx, |deck, cx| {
        deck.page(h.session)
            .unwrap()
            .hud()
            .panel()
            .unwrap()
            .apply_config(deck.env(), cx);
    });
    assert_eq!(padding(h.cx), own);
    terminal.read_with(h.cx, |terminal, _| terminal.shared().teardown());
}

/// Upstream's #1001: the panel's target shows at the bottom-left of the pane it floats over, until the pointer leaves the
/// panel or the window or the link modifier goes up.
#[gpui_kit::test]
fn a_hovered_hud_link_shows_its_target_at_the_bottom_left_of_its_pane(cx: &mut gpui_kit::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = panel_harness(dir.path(), cx);
    let (view, at) = settled_panel_link(&mut h);
    h.cx.simulate_mouse_move(at, None, Modifiers::control());
    h.turn();
    let session = h.session;
    let hud = |h: &mut PanelHarness<'_>| {
        h.deck.read_with(h.cx, |deck, cx| {
            let layer = deck.page(session).unwrap().hud();
            (layer.link_label(cx), layer.pointer().get())
        })
    };
    assert_eq!(hud(&mut h), (Some("https://example.com/panel".to_owned()), true));
    assert_eq!(
        view.read_with(h.cx, |view, _| view.link_label()).as_deref(),
        Some("https://example.com/panel")
    );
    h.cx.activate_a11y();
    crate::terminal::run_frame(h.cx);
    let tree = h.cx.a11y_tree_update().expect("the page's accessibility tree");
    let labels: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, node)| node.author_id() == Some(crate::terminal::link_label::ID))
        .map(|(_, node)| node.value().map(str::to_owned))
        .collect();
    assert_eq!(
        labels,
        [Some("https://example.com/panel".to_owned())],
        "the page draws the panel's label once"
    );
    let (_, node) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.author_id() == Some(crate::terminal::link_label::ID))
        .unwrap();
    let bounds = node.bounds().expect("the label's bounds");
    assert!(bounds.x0 < 20.0, "at the pane's left: {bounds:?}");
    assert!(bounds.y1 > 600.0 - 20.0, "at the bottom of the 600 px pane: {bounds:?}");
    h.cx.simulate_mouse_move(gpui_kit::point(px(0.), px(0.)), None, Modifiers::control());
    h.turn();
    assert_eq!(hud(&mut h), (None, false));
    // leaving the window from over the panel clears it too, and a link modifier pressed outside brings nothing back
    let modifiers_changed = |h: &mut PanelHarness<'_>, modifiers: Modifiers| {
        let deck = h.deck.clone();
        h.cx.update(|window, cx| deck.update(cx, |deck, cx| deck.modifiers_changed(modifiers, window, cx)));
        h.turn();
    };
    h.cx.simulate_mouse_move(at, None, Modifiers::control());
    h.turn();
    assert_eq!(hud(&mut h), (Some("https://example.com/panel".to_owned()), true));
    h.cx.simulate_event(gpui_kit::MouseExitEvent {
        position: gpui_kit::point(px(-1.), px(-1.)),
        pressed_button: None,
        modifiers: Modifiers::control(),
    });
    h.turn();
    assert_eq!(hud(&mut h), (None, false));
    modifiers_changed(&mut h, Modifiers::default());
    modifiers_changed(&mut h, Modifiers::control());
    assert_eq!(hud(&mut h), (None, false));
    // the link modifier going up or down under the resting pointer, which GPUI tells only the focused view
    h.cx.simulate_mouse_move(at, None, Modifiers::control());
    h.turn();
    assert_eq!(hud(&mut h), (Some("https://example.com/panel".to_owned()), true));
    modifiers_changed(&mut h, Modifiers::default());
    assert_eq!(hud(&mut h), (None, false));
    // typing puts GPUI in keyboard modality, in which no hitbox reads as hovered
    h.cx.simulate_keystrokes("a");
    modifiers_changed(&mut h, Modifiers::control());
    assert_eq!(hud(&mut h), (Some("https://example.com/panel".to_owned()), true));
    let (terminal, _) = h.panel();
    terminal.read_with(h.cx, |terminal, _| terminal.shared().teardown());
}

fn close_hud(state: &mut AppState, session: Uuid) {
    let response = state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Session(ngterm_proto::command::SessionCmd::HudClose),
        target: Some(session.to_string()),
        args: None,
    });
    assert!(response.ok, "{response:?}");
}

/// Upstream's `HudLinkClick` reads the pointer where it rests: a panel posted under it lights its link on a modifier
/// press with no move, but not once the pointer left the window.
#[gpui_kit::test]
fn a_hud_posted_under_a_resting_pointer_lights_its_link_on_a_modifier_press(cx: &mut gpui_kit::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = panel_harness(dir.path(), cx);
    settled_panel_link(&mut h);
    let session = h.session;
    let hud = |h: &mut PanelHarness<'_>| {
        h.deck.read_with(h.cx, |deck, cx| {
            let layer = deck.page(session).unwrap().hud();
            (layer.link_label(cx), layer.pointer().get())
        })
    };
    let repost = |h: &mut PanelHarness<'_>| {
        close_hud(&mut h.state, session);
        h.turn();
        open_hud(&mut h.state, session, "https://example.com/panel");
        h.turn();
        settled_panel_link(h).1
    };
    let modifiers_changed = |h: &mut PanelHarness<'_>, modifiers: Modifiers| {
        let deck = h.deck.clone();
        h.cx.update(|window, cx| deck.update(cx, |deck, cx| deck.modifiers_changed(modifiers, window, cx)));
        h.turn();
    };
    let at = repost(&mut h);
    h.cx.simulate_mouse_move(at, None, Modifiers::default());
    h.turn();
    assert_eq!(
        repost(&mut h),
        at,
        "the new panel paints its link where the old one did"
    );
    modifiers_changed(&mut h, Modifiers::control());
    assert_eq!(hud(&mut h), (Some("https://example.com/panel".to_owned()), true));
    modifiers_changed(&mut h, Modifiers::default());
    h.cx.simulate_event(gpui_kit::MouseExitEvent {
        position: gpui_kit::point(px(-1.), px(-1.)),
        pressed_button: None,
        modifiers: Modifiers::default(),
    });
    h.turn();
    repost(&mut h);
    modifiers_changed(&mut h, Modifiers::control());
    assert_eq!(hud(&mut h), (None, false));
    // the Windows backend tells a window exit only by its hover flag
    h.cx.simulate_mouse_move(at, None, Modifiers::default());
    h.turn();
    modifiers_changed(&mut h, Modifiers::control());
    assert_eq!(hud(&mut h), (Some("https://example.com/panel".to_owned()), true));
    modifiers_changed(&mut h, Modifiers::default());
    let out = h.deck.read_with(h.cx, |deck, _| Rc::clone(deck.pointer_out()));
    out.painted(true);
    out.painted(false);
    modifiers_changed(&mut h, Modifiers::control());
    assert_eq!(hud(&mut h), (None, false));
    let (terminal, _) = h.panel();
    terminal.read_with(h.cx, |terminal, _| terminal.shared().teardown());
}
