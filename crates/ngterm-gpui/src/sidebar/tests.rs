//! The sidebar in GPUI's test window over a real core: the rows following the model, clicks selecting (plain, Ctrl,
//! Shift) and the right-click narrowing, a workspace row folding after the double-click interval and through its
//! disclosure, inline rename committed and cancelled, drag reorder of sessions and workspaces, spring-loading, the
//! hover "+", the footer's toggles, the close confirmation, the divider, and the status glyph's states. The sidebar's
//! posts land on a recording loop the test runs against the app state, then the sidebar syncs as the window would.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::{
    Bounds, Entity, FontWeight, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px,
    size,
};
use ngterm_core::model::progress::{PaneProgress, ProgressState, ShownProgress};
use ngterm_core::model::{AgentIndicator, AgentStatus, NewSession, SidebarMode, WindowLibrary};
use ngterm_core::persist::AppSettings;
use ngterm_core::{CoreConfig, CoreState};
use ngterm_host::fakes::FakeSurface;
use ngterm_host::{MainLoop, MainLoopClosed, MainTask};
use ngterm_proto::AppIdentity;

use super::*;
use crate::shaped_fonts::ShapedFonts;
use crate::terminal::TerminalConfig;

/// The main loop the sidebar posts to: tasks wait for the test to run them; timers are not exercised.
#[derive(Default)]
struct Posted(Mutex<Vec<MainTask<AppState>>>);

impl MainLoop<AppState> for Posted {
    fn post(&self, task: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        self.0.lock().unwrap().push(task);
        Ok(())
    }

    fn post_after(&self, _: Duration, _: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        Ok(())
    }
}

/// A window's sidebar over a real core.
struct Harness {
    state: AppState,
    posted: Arc<Posted>,
    view: Entity<Sidebar>,
    window: Uuid,
}

/// Workspace "workspace 1" with sessions "u" and "srv" (selected), workspace "two" with "var".
fn library() -> (WindowLibrary, Uuid) {
    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let one = store.workspaces()[0].id();
    let srv = store.add_session(one, NewSession::at_cwd("/srv")).unwrap();
    let two = store.add_workspace("two");
    store.add_session(two, NewSession::at_cwd("/var")).unwrap();
    store.select_session(Some(srv));
    (library, window)
}

fn harness(
    cx: &mut TestAppContext,
    library: WindowLibrary,
    settings: AppSettings,
) -> (Harness, &mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let window = library.active_window_id().unwrap();
    let core = Core::new(
        CoreConfig {
            app: AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            settings,
            ..CoreState::default()
        },
    );
    let posted = Arc::new(Posted::default());
    let weak_loop: Poster = Arc::downgrade(&posted) as Poster;
    let mut state = AppState::new(core);
    state.attach(weak_loop.clone());
    let (view, cx) = cx.add_window_view(move |_, _| Sidebar::new(window, weak_loop));
    cx.simulate_resize(size(px(640.), px(480.)));
    let mut harness = Harness {
        state,
        posted,
        view,
        window,
    };
    harness.settle(cx);
    (harness, cx)
}

impl Harness {
    /// Runs what the sidebar posted against the app state and syncs the sidebar after each round, as the window's
    /// landing does, until nothing more is posted.
    fn settle(&mut self, cx: &mut VisualTestContext) {
        for _ in 0..8 {
            cx.run_until_parked();
            let tasks: Vec<MainTask<AppState>> = std::mem::take(&mut *self.posted.0.lock().unwrap());
            for task in tasks {
                task(&mut self.state);
            }
            let core = &mut self.state.core;
            self.view.update(cx, |sidebar, cx| sidebar.sync(core, cx));
            cx.run_until_parked();
            if self.posted.0.lock().unwrap().is_empty() {
                return;
            }
        }
    }

    fn store(&self) -> &ngterm_core::model::AppStore {
        self.state.core.library().store(self.window).unwrap()
    }

    fn store_mut(&mut self) -> &mut ngterm_core::model::AppStore {
        self.state.core.library_mut().store_mut(self.window).unwrap()
    }

    /// The rows as `w:`/`s:` labels, `*` marking a selected session.
    fn names(&self, cx: &mut VisualTestContext) -> Vec<String> {
        self.view.read_with(cx, |sidebar, _| {
            sidebar
                .rows()
                .iter()
                .map(|row| {
                    let kind = if row.is_workspace() { "w" } else { "s" };
                    let mark = if matches!(row.kind, RowKind::Session { selected: true, .. }) {
                        "*"
                    } else {
                        ""
                    };
                    format!("{kind}:{}{mark}", row.label)
                })
                .collect()
        })
    }

    fn id_of(&self, label: &str, cx: &mut VisualTestContext) -> Uuid {
        self.view.read_with(cx, |sidebar, _| {
            sidebar
                .rows()
                .iter()
                .find(|row| row.label == label)
                .map(|row| row.id)
                .unwrap()
        })
    }
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"))
}

fn ctrl() -> Modifiers {
    Modifiers {
        control: true,
        ..Modifiers::default()
    }
}

fn shift() -> Modifiers {
    Modifiers {
        shift: true,
        ..Modifiers::default()
    }
}

/// Drags with the left button from `from` to `to`, in steps, and releases there.
fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    for step in 1..=4_u8 {
        let t = f32::from(step) / 4.0;
        let at = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
        cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::default());
    }
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
}

// MARK: - the pure parts

fn session_row(id: Uuid, selected: bool) -> SidebarRow {
    SidebarRow {
        id,
        kind: RowKind::Session {
            workspace: Uuid::nil(),
            nested: true,
            selected,
            group: RowGroup::Plain,
        },
        label: String::new(),
        badge: 0,
        icon: crate::row_icon::Glyph::Session {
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
        search: RowSearch::default(),
    }
}

#[test]
fn a_click_selects_alone_ctrl_toggles_and_shift_extends_from_the_anchor() {
    let ids: Vec<Uuid> = (0..4).map(|_| Uuid::new_v4()).collect();
    let mut rows: Vec<SidebarRow> = ids.iter().map(|id| session_row(*id, false)).collect();
    // a workspace row between them takes no part
    rows.insert(
        2,
        SidebarRow {
            kind: RowKind::Workspace { expanded: true },
            ..session_row(Uuid::new_v4(), false)
        },
    );
    let plain = Modifiers::default();
    assert_eq!(click_selection(&rows, &[ids[0]], Some(ids[0]), ids[2], plain), [ids[2]]);
    assert_eq!(
        click_selection(&rows, &[ids[2]], Some(ids[2]), ids[0], ctrl()),
        [ids[0], ids[2]],
        "Ctrl adds, in visible order"
    );
    assert_eq!(
        click_selection(&rows, &[ids[0], ids[2]], Some(ids[0]), ids[0], ctrl()),
        [ids[2]]
    );
    assert_eq!(
        click_selection(&rows, &[ids[1]], Some(ids[1]), ids[3], shift()),
        [ids[1], ids[2], ids[3]]
    );
    assert_eq!(
        click_selection(&rows, &[ids[3]], Some(ids[3]), ids[0], shift()),
        ids[..4]
    );
    assert_eq!(
        click_selection(&rows, &[], None, ids[1], shift()),
        [ids[1]],
        "no anchor: the row alone"
    );
    let both = Modifiers {
        control: true,
        shift: true,
        ..Modifiers::default()
    };
    assert_eq!(
        click_selection(&rows, &[ids[3]], Some(ids[0]), ids[1], both),
        [ids[0], ids[1], ids[3]],
        "Ctrl+Shift adds the range"
    );
}

#[test]
fn a_new_spring_load_folds_the_workspace_an_earlier_one_opened() {
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let mut drag = DragState::default();
    assert_eq!(drag.spring_opened(a), None);
    assert_eq!(drag.spring_opened(a), None, "the same workspace stays open");
    assert_eq!(drag.spring_opened(b), Some(a));
    assert_eq!(drag.spring_open, Some(b), "the drag now folds only b back");
}

#[test]
fn confirmations_use_upstreams_words() {
    let mut context = SidebarContext {
        close_grace: true,
        ..SidebarContext::default()
    };
    let id = Uuid::new_v4();
    context.menu.sessions.insert(
        id,
        menu::SessionFacts {
            name: "build".into(),
            workspace: Uuid::nil(),
            flagged: false,
            has_status: false,
            cwd: "/".into(),
            hidden_overlays: false,
            companions: Vec::new(),
            tint: None,
            content: ngterm_core::model::SessionContent::Terminal,
            remote_host: None,
            parent: None,
        },
    );
    assert_eq!(
        close_confirmation(&context, &[id]),
        (
            "Close “build”?".to_owned(),
            "The session will close after a short undo window.".to_owned()
        )
    );
    context.close_grace = false;
    assert_eq!(
        close_confirmation(&context, &[id, Uuid::nil()]),
        (
            "Close 2 Sessions?".to_owned(),
            "The sessions will close immediately and can be reopened from File > Open Recent.".to_owned()
        )
    );
    // a hidden overlay goes with its session, so the confirmation names it (upstream's `closeConfirmationText`)
    context.menu.sessions.get_mut(&id).unwrap().hidden_overlays = true;
    assert_eq!(
        close_confirmation(&context, &[id]).1,
        "The session will close immediately and can be reopened from File > Open Recent. Its hidden overlays close \
         with it."
    );
    context.close_grace = true;
    assert_eq!(
        close_confirmation(&context, &[Uuid::nil(), id]).1,
        "The sessions will close after a short undo window. Their hidden overlays close with them."
    );
    assert_eq!(
        delete_confirmation(1, true),
        "This closes its session after a short undo window."
    );
    assert_eq!(
        delete_confirmation(3, false),
        "This closes 3 sessions immediately. You can reopen it from File > Open Recent."
    );
}

#[test]
fn a_parents_close_confirmation_names_the_companions_not_chosen_with_it() {
    let mut context = SidebarContext {
        close_grace: true,
        ..SidebarContext::default()
    };
    let [parent, logs, tests] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    let facts = |name: &str, companions: Vec<Uuid>| menu::SessionFacts {
        name: name.into(),
        workspace: Uuid::nil(),
        flagged: false,
        has_status: false,
        cwd: "/".into(),
        hidden_overlays: false,
        companions,
        tint: None,
        content: ngterm_core::model::SessionContent::Terminal,
        remote_host: None,
        parent: None,
    };
    context.menu.sessions.insert(parent, facts("api", vec![logs, tests]));
    context.menu.sessions.insert(logs, facts("logs", Vec::new()));
    context.menu.sessions.insert(tests, facts("tests", Vec::new()));
    assert_eq!(
        close_confirmation(&context, &[parent]).1,
        "The session will close after a short undo window. Companions close too: logs, tests."
    );
    // a companion chosen with its parent is one of the sessions, not a companion closing too
    context.menu.sessions.get_mut(&tests).unwrap().hidden_overlays = true;
    assert_eq!(
        close_confirmation(&context, &[parent, logs]).1,
        "The sessions will close after a short undo window. Companions close too: tests. Their hidden overlays close \
         with them."
    );
}

#[test]
fn a_close_confirmation_promises_only_what_open_recent_keeps() {
    let facts = |parent: Option<Uuid>, remote_host: Option<&str>| menu::SessionFacts {
        name: "row".into(),
        workspace: Uuid::nil(),
        flagged: false,
        has_status: false,
        cwd: "/".into(),
        hidden_overlays: false,
        companions: Vec::new(),
        tint: None,
        content: ngterm_core::model::SessionContent::Terminal,
        remote_host: remote_host.map(str::to_owned),
        parent,
    };
    let mut context = SidebarContext::default();
    let mut add = |count: usize, parent: Option<Uuid>, host: Option<&str>| -> Vec<Uuid> {
        let ids: Vec<Uuid> = (0..count).map(|_| Uuid::new_v4()).collect();
        for id in &ids {
            context.menu.sessions.insert(*id, facts(parent, host));
        }
        ids
    };
    let local = add(23, None, None);
    let companions = add(3, Some(local[0]), None);
    let attached = add(21, None, Some("studio"));
    let attached_parents = add(15, None, Some("studio"));
    let attached_companions: Vec<Uuid> = attached_parents
        .iter()
        .flat_map(|parent| add(1, Some(*parent), Some("studio")))
        .collect();
    for (parent, companion) in attached_parents.iter().zip(&attached_companions) {
        context.menu.sessions.get_mut(parent).unwrap().companions = vec![*companion];
    }
    context.close_grace = false;
    let body = |ids: &[Uuid]| close_confirmation(&context, ids).1;
    let all = "The sessions will close immediately and can be reopened from File > Open Recent.";
    let only = |kept: usize| {
        format!("The sessions will close immediately, and only {kept} can be reopened from File > Open Recent.")
    };
    assert_eq!(body(&local[..20]), all, "the list holds 20");
    assert_eq!(body(&local[..21]), only(20));
    assert_eq!(body(&local), only(20));
    assert_eq!(
        body(&[&local[..20], &companions[..]].concat()),
        all,
        "a companion comes back with its parent"
    );
    assert_eq!(
        body(&[&local[..20], &attached[..20]].concat()),
        all,
        "attached rows have a list of their own"
    );
    assert_eq!(body(&[&local[..5], &attached[..]].concat()), only(25));
    assert!(
        body(&attached_parents[..10]).starts_with(all),
        "10 attached parents and their companions fill the list"
    );
    assert!(
        body(&attached_parents).starts_with(&only(20)),
        "an attached companion has an entry of its own"
    );
}

#[test]
fn the_look_paints_the_chromes_colors_in_the_font_setting() {
    let plain = Look::of(crate::chrome::default_colors(), &AppSettings::default());
    assert_eq!(plain, Look::default());
    assert!((plain.font_size - look::DEFAULT_FONT_SIZE).abs() < f32::EPSILON);
    assert_eq!(plain.colors.sidebar, plain.colors.background, "the neutral tint");
    let settings = AppSettings {
        sidebar_background_shift: Some(10),
        sidebar_font_size: Some(42.0),
        ..AppSettings::default()
    };
    let colors = crate::chrome::colors(&TerminalConfig::default(), &settings);
    let tinted = Look::of(colors, &settings);
    assert_ne!(tinted.colors.sidebar, tinted.colors.background, "a darker wash");
    assert!((tinted.font_size - 20.0).abs() < f32::EPSILON, "clamped to 20");
    assert!(tinted.row_height() > plain.row_height());
    // the divider, the pill and the selected text are the chrome's, as the title-bar hairline is
    assert_eq!(tinted.separator(), crate::chrome::separator(&colors));
    for key in [true, false] {
        let (pill, text) = crate::chrome::selected_row(&colors, key);
        assert_eq!((tinted.pill(key), tinted.text(true)), (pill, text));
    }
}

/// Upstream's `sidebarDensityMetrics`, `sidebarRowHeightFollowsDensity` and
/// `testCompactRowsAreShorterThanDefaultAtEveryFontBound`, over this build's default geometry: compact takes upstream's
/// trims off it, its rows are 5 points shorter at every font bound, and the row icon still fits the tighter pill.
#[test]
fn compact_trims_upstreams_deltas_and_its_rows_still_fit_the_icon() {
    use look::Metrics;
    use ngterm_core::persist::settings::SidebarDensity;
    assert_eq!(
        Metrics::of(SidebarDensity::Default),
        Metrics {
            row_padding: 13.0,
            nested_indent: 20.0,
            info_spacing: 6.0,
            name_lift: 0.0,
            pill_inset_y: 1.5,
        }
    );
    assert_eq!(
        Metrics::of(SidebarDensity::Compact),
        Metrics {
            row_padding: 8.0,
            nested_indent: 16.0,
            info_spacing: 4.0,
            name_lift: 1.0,
            pill_inset_y: 0.5,
        }
    );
    for size in [9.0, 13.0, 20.0] {
        let look = |density: Option<&str>| {
            let settings = AppSettings {
                sidebar_font_size: Some(size),
                sidebar_density: density.map(str::to_owned),
                ..AppSettings::default()
            };
            Look::of(crate::chrome::default_colors(), &settings)
        };
        let (standard, compact) = (look(None), look(Some("compact")));
        assert_eq!(
            (standard.density, compact.density),
            (SidebarDensity::Default, SidebarDensity::Compact)
        );
        assert!(
            (standard.row_height() - compact.row_height() - 5.0).abs() < f32::EPSILON,
            "font {size}"
        );
        assert!(
            compact.row_height() - 2.0 * compact.metrics().pill_inset_y >= crate::row_icon::SLOT,
            "font {size}: the row icon fits the pill"
        );
        assert_eq!(
            look(Some("dense")).density,
            SidebarDensity::Default,
            "an unknown density"
        );
    }
}

/// `a` and `b` within a hundredth of a point.
fn near(a: Pixels, b: Pixels) -> bool {
    (f32::from(a) - f32::from(b)).abs() < 0.01
}

/// Checks the mounted rows against `density`'s metrics: the plain row's height, the info row's title band, info line
/// and indent, the selection pill's inset and the name's lift. `info_line` is the info line's height, which no density
/// changes.
fn assert_row_metrics(
    h: &Harness,
    cx: &mut VisualTestContext,
    density: ngterm_core::persist::settings::SidebarDensity,
    info_line: Pixels,
) {
    let look = h.view.read_with(cx, |sidebar, _| sidebar.look);
    assert_eq!(look.density, density);
    let metrics = look::Metrics::of(density);
    let band = px(look.font_size + metrics.row_padding);
    let (srv, u) = (h.id_of("srv", cx), h.id_of("u", cx));
    let plain = row_bounds(h, srv, cx);
    assert!(near(plain.size.height, band), "{density:?} plain row {plain:?}");
    let info = row_bounds(h, u, cx);
    assert!(
        near(info.size.height, band + info_line),
        "{density:?} info row {info:?}"
    );
    let line = bounds(cx, "session-info");
    assert!(
        near(line.origin.y, info.origin.y + band - px(metrics.info_spacing)),
        "{density:?} info line {line:?} in {info:?}"
    );
    let lead = look::CONTENT_INSET + metrics.nested_indent + crate::row_icon::SLOT + look::GAP;
    assert!(
        near(line.origin.x - info.origin.x, px(lead)),
        "{density:?} indent: {line:?} in {info:?}"
    );
    let pill = bounds(cx, "selection-pill");
    assert!(
        near(pill.origin.y, plain.origin.y + px(metrics.pill_inset_y))
            && near(pill.size.height, band - px(2.0 * metrics.pill_inset_y)),
        "{density:?} pill {pill:?} in {plain:?}"
    );
    let name = bounds(cx, "name:srv");
    assert!(
        near(name.center().y, plain.origin.y + band / 2.0 - px(metrics.name_lift)),
        "{density:?} name {name:?} in {plain:?}"
    );
}

/// Upstream's `testSwitchingDensityOnAMountedSidebarReappliesEveryMetricBothWays`: `sidebar.density` and the Settings
/// picker's change reshape the mounted rows, and back.
#[gpui_kit::test]
fn switching_the_density_on_a_mounted_sidebar_reapplies_every_metric_both_ways(cx: &mut TestAppContext) {
    use ngterm_core::persist::settings::SidebarDensity;
    use ngterm_core::settings_model::{AppearanceChange, SettingsChange};
    let (mut h, cx) = harness(cx, library().0, AppSettings::default());
    let (srv, u) = (h.id_of("srv", cx), h.id_of("u", cx));
    put_info(&mut h, u, Some("3 agents"));
    h.settle(cx);
    let info_line = row_bounds(&h, u, cx).size.height - row_bounds(&h, srv, cx).size.height;
    assert!(info_line > px(0.));
    assert_row_metrics(&h, cx, SidebarDensity::Default, info_line);

    let response = h.state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Sidebar(ngterm_proto::command::SidebarCmd::Density),
        target: None,
        args: Some(ngterm_proto::Args {
            mode: Some("compact".to_owned()),
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    h.settle(cx);
    assert_row_metrics(&h, cx, SidebarDensity::Compact, info_line);

    h.state
        .core
        .change_settings(SettingsChange::Appearance(AppearanceChange::SidebarDensity(
            SidebarDensity::Default,
        )));
    h.settle(cx);
    assert_row_metrics(&h, cx, SidebarDensity::Default, info_line);
}

/// A name is shaped to measure it and to draw it, so one font means that it is drawn in the font it is measured in.
#[test]
fn the_workspace_weight_changes_the_workspace_names_of_a_mounted_sidebar_alone() {
    let text = Arc::new(ShapedFonts::default());
    let mut cx = TestAppContext::build_with_text_system(gpui_kit::TestDispatcher::new(0), None, text.clone());
    let (mut h, cx) = harness(&mut cx, library().0, AppSettings::default());
    text.take(&[], cx);
    // the virtual system family would lose the weight, so the names take the family the theme found
    cx.update(|window, cx| {
        gpui_kit::component::Theme::global_mut(cx).font_family = "Resolved Sans".into();
        window.refresh();
    });
    h.settle(cx);
    let assert_names = |cx: &mut VisualTestContext, workspace| {
        let expected = [("workspace 1", workspace), ("srv", FontWeight::NORMAL)]
            .map(|(name, weight)| (name.to_owned(), "Resolved Sans".to_owned(), weight));
        assert_eq!(text.take(&["workspace 1", "srv"], cx), expected);
    };
    assert_names(cx, FontWeight::MEDIUM);
    for (mode, weight) in [
        ("light", FontWeight::LIGHT),
        ("regular", FontWeight::NORMAL),
        ("semibold", FontWeight::SEMIBOLD),
        ("bold", FontWeight::BOLD),
        ("medium", FontWeight::MEDIUM),
    ] {
        let response = h.state.core.dispatch(&ngterm_proto::Request {
            cmd: ngterm_proto::Command::Sidebar(ngterm_proto::command::SidebarCmd::WorkspaceWeight),
            target: None,
            args: Some(ngterm_proto::Args {
                mode: Some(mode.to_owned()),
                ..ngterm_proto::Args::default()
            }),
        });
        assert!(response.ok, "{response:?}");
        h.settle(cx);
        assert_names(cx, weight);
    }
}

/// Upstream's `testTheInfoLineDrawsWholeAtEverySidebarFontSize` (#1019): at every sidebar font size from 11 to 20 the
/// info line's box holds its font's whole line, ascent to descent, and sits inside its row.
#[gpui_kit::test]
fn the_info_line_is_whole_at_every_sidebar_font_size(cx: &mut TestAppContext) {
    use ngterm_core::settings_model::{AppearanceChange, SettingsChange};
    let (mut h, cx) = harness(cx, library().0, AppSettings::default());
    let u = h.id_of("u", cx);
    put_info(&mut h, u, Some("gjpqy 0123456789"));
    for size in 11_u8..=20 {
        h.state
            .core
            .change_settings(SettingsChange::Appearance(AppearanceChange::SidebarFontSize(
                f64::from(size),
            )));
        h.settle(cx);
        let look = h.view.read_with(cx, |sidebar, _| sidebar.look);
        assert!((look.font_size - f32::from(size)).abs() < f32::EPSILON);
        let text_box = cx.update(|window, _| {
            let system = window.text_system();
            let font = system.resolve_font(&window.text_style().font());
            let at = px(info::font_size(look));
            system.ascent(font, at) - system.descent(font, at)
        });
        let (row, line) = (row_bounds(&h, u, cx), bounds(cx, "session-info"));
        assert!(line.size.height >= text_box, "size {size}: {line:?} holds {text_box:?}");
        assert!(
            line.origin.y >= row.origin.y && line.bottom() <= row.bottom(),
            "size {size}: {line:?} in {row:?}"
        );
    }
}

#[gpui_kit::test]
fn the_sidebar_paints_the_chrome_the_window_shows(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, library().0, AppSettings::default());
    let shown = h.view.read_with(cx, |sidebar, _| sidebar.look);
    assert_eq!(
        shown.colors,
        crate::chrome::default_colors(),
        "the default before the first chrome sync"
    );
    let mut config = TerminalConfig::default();
    config.theme.background = ngterm_term::Rgb::new(0x10, 0x20, 0x30);
    config.theme.foreground = ngterm_term::Rgb::new(0xe0, 0xe0, 0xe0);
    let settings = AppSettings {
        sidebar_background_shift: Some(10),
        ..AppSettings::default()
    };
    let chrome = crate::chrome::colors(&config, &settings);
    cx.update(|_, cx| cx.set_global(crate::chrome::Chrome(chrome)));
    h.settle(cx);
    let shown = h.view.read_with(cx, |sidebar, _| sidebar.look);
    assert_eq!(
        shown.colors, chrome,
        "the tint, the divider and the pill follow the chrome"
    );
}

/// Upstream's `testASelectedCompanionParentsTriangleFollowsTheSelectedRowText` (#1020): a dark theme with a light
/// selection background, Catppuccin Mocha's, draws a selected row's fold triangle in the dark selected text, never
/// the light text of the rows around it.
#[test]
fn a_selected_rows_fold_triangle_takes_the_selected_text_color() {
    use crate::terminal::Pick;
    let hex = |value: &str| {
        let parsed = crate::status_glyph::parse_hex(value).unwrap();
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a channel in 0...1"
        )]
        let channel = |value: f64| (value * 255.0).round() as u8;
        ngterm_term::Rgb::new(channel(parsed.0), channel(parsed.1), channel(parsed.2))
    };
    let mut config = TerminalConfig::default();
    config.theme.background = hex("#1e1e2e");
    config.theme.foreground = hex("#cdd6f4");
    let mut palette = crate::terminal::Palette::clone(&config.palette);
    palette.selection_background = Some(Pick::Color(hex("#f5e0dc")));
    palette.selection_foreground = Some(Pick::Color(hex("#1e1e2e")));
    config.palette = Arc::new(palette);
    let look = Look::of(
        crate::chrome::colors(&config, &AppSettings::default()),
        &AppSettings::default(),
    );

    let (pill, selected, text) = (look.pill(true), look.icon(true), look.text(true));
    assert_eq!(
        (selected.h, selected.s, selected.l),
        (text.h, text.s, text.l),
        "the selected text's color"
    );
    assert!(
        pill.l > 0.8 && selected.l < 0.2,
        "dark on the light pill: {selected:?} on {pill:?}"
    );
    assert!(
        look.icon(false).l > 0.8,
        "an unselected triangle keeps the light theme text"
    );
}

// MARK: - in the window

#[gpui_kit::test]
fn the_rows_follow_the_model_and_clicks_select(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u", "s:srv*", "w:two", "s:var"]);
    let var = h.id_of("var", cx);
    let at = bounds(cx, "row:var").center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.store().selected_session_id(), Some(var));
    assert_eq!(h.names(cx)[4], "s:var*");

    // Ctrl adds a row, Shift extends from the anchor
    let at = bounds(cx, "row:u").center();
    cx.simulate_click(at, ctrl());
    h.settle(cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u*", "s:srv", "w:two", "s:var*"]);
    let at = bounds(cx, "row:srv").center();
    cx.simulate_click(at, shift());
    h.settle(cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u*", "s:srv*", "w:two", "s:var"]);
    assert_eq!(h.store().selected_session_id(), Some(h.id_of("srv", cx)));

    // a right-click outside the selection narrows it to the row
    let at = bounds(cx, "row:var").center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    let at = bounds(cx, "row:var").center();
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u", "s:srv", "w:two", "s:var*"]);

    // a rename in the model updates the row in place
    let srv = h.id_of("srv", cx);
    h.store_mut().rename_session(srv, "build");
    h.settle(cx);
    assert_eq!(h.names(cx)[2], "s:build");
}

#[gpui_kit::test]
fn an_unnamed_row_takes_the_terminal_title_only_while_the_setting_is_on(cx: &mut TestAppContext) {
    use ngterm_core::settings_model::{GeneralChange, SettingsChange};
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    h.store_mut().session_mut(srv).unwrap().osc_title = Some("htop".to_owned());
    h.settle(cx);
    assert_eq!(h.names(cx)[2], "s:srv*", "the directory names the row by default");

    let title_names = |on| SettingsChange::General(GeneralChange::SessionNameFromTerminalTitle(on));
    h.state.core.change_settings(title_names(true));
    h.settle(cx);
    assert_eq!(
        h.names(cx)[2],
        "s:htop*",
        "the flip relabels the row with no model change"
    );
    h.state.core.change_settings(title_names(false));
    h.settle(cx);
    assert_eq!(h.names(cx)[2], "s:srv*");
}

#[gpui_kit::test]
fn a_workspace_row_folds_after_the_double_click_interval_and_through_its_disclosure(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let two = h.id_of("two", cx);
    let at = bounds(cx, "row:two").center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 5, "nothing before the interval ends");
    cx.executor().advance_clock(DOUBLE_CLICK);
    h.settle(cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u", "s:srv*", "w:two"]);
    assert!(!h.store().workspace(two).unwrap().is_expanded, "a user fold persists");

    // the disclosure opens it at once
    let disclosure: &'static str = Box::leak(format!("disclosure:{two}").into_boxed_str());
    let at = bounds(cx, disclosure).center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 5);
    assert!(h.store().workspace(two).unwrap().is_expanded);

    // with the whole-row setting off, a row click does nothing
    h.state
        .core
        .update_settings(|settings| settings.workspace_row_click_expands = Some(false));
    h.settle(cx);
    let at = bounds(cx, "row:two").center();
    cx.simulate_click(at, Modifiers::default());
    cx.executor().advance_clock(DOUBLE_CLICK);
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 5);
}

/// The center of workspace row `name`'s icon, past its disclosure's strip.
fn workspace_icon_at(h: &Harness, cx: &mut VisualTestContext, name: &'static str) -> Point<Pixels> {
    let look = h.view.read_with(cx, |sidebar, _| sidebar.look);
    let row: &'static str = Box::leak(format!("row:{name}").into_boxed_str());
    let row = bounds(cx, row);
    let x = look::CONTENT_INSET + look.metrics().nested_indent + crate::row_icon::SLOT / 2.0;
    point(row.origin.x + px(x), row.origin.y + px(look.row_height() / 2.0))
}

/// Presses and releases the primary button at `at` as the `count`th click in a row.
fn click_at(cx: &mut VisualTestContext, at: Point<Pixels>, count: usize) {
    cx.simulate_event(gpui_kit::MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::default(),
        click_count: count,
        first_mouse: false,
    });
    cx.simulate_event(gpui_kit::MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::default(),
        click_count: count,
    });
}

/// Upstream's `testWorkspaceIconClickTogglesWhenRowClickIsOff` and `testWorkspaceIconDoubleClickFoldsTwiceWithoutRename`
/// (#952): a click on a workspace row's icon folds or opens it at once, with the row-click setting off too, and each
/// click of a double-click toggles, never renaming.
#[gpui_kit::test]
fn a_click_on_a_workspace_icon_folds_at_once_and_a_double_click_never_renames(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let two = h.id_of("two", cx);
    h.state
        .core
        .update_settings(|settings| settings.workspace_row_click_expands = Some(false));
    h.settle(cx);
    let icon = workspace_icon_at(&h, cx, "two");
    click_at(cx, icon, 1);
    h.settle(cx);
    assert!(!h.store().workspace(two).unwrap().is_expanded, "folded with no wait");
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u", "s:srv*", "w:two"]);
    click_at(cx, icon, 1);
    h.settle(cx);
    assert!(h.store().workspace(two).unwrap().is_expanded, "opened again");

    h.state
        .core
        .update_settings(|settings| settings.workspace_row_click_expands = None);
    h.settle(cx);
    // the second click lands before the first one's fold is synced back
    click_at(cx, icon, 1);
    click_at(cx, icon, 2);
    cx.executor().advance_clock(DOUBLE_CLICK);
    h.settle(cx);
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), None, "no rename");
    assert!(h.store().workspace(two).unwrap().is_expanded, "folded and opened again");
    assert_eq!(h.names(cx).len(), 5);
}

/// A refresh between the two clicks of a double-click on the icon, before the app took the first click's fold, keeps
/// the fold the row shows, so the second click opens the workspace again.
#[gpui_kit::test]
fn a_refresh_before_the_first_fold_is_written_keeps_it_for_the_second_click(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let two = h.id_of("two", cx);
    let icon = workspace_icon_at(&h, cx, "two");
    click_at(cx, icon, 1);
    cx.run_until_parked();
    let core = &mut h.state.core;
    h.view.update(cx, |sidebar, cx| sidebar.sync(core, cx));
    assert_eq!(
        h.names(cx),
        ["w:workspace 1", "s:u", "s:srv*", "w:two"],
        "the refresh keeps the fold"
    );
    click_at(cx, icon, 2);
    h.settle(cx);
    assert!(h.store().workspace(two).unwrap().is_expanded, "folded and opened again");
    assert_eq!(h.names(cx).len(), 5);
}

/// A picker that comes up before the app takes a click's fold refuses the fold: the row follows the store again.
#[gpui_kit::test]
fn a_fold_the_app_refuses_lets_the_row_follow_the_store(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let two = h.id_of("two", cx);
    let icon = workspace_icon_at(&h, cx, "two");
    click_at(cx, icon, 1);
    cx.run_until_parked();
    let response = h.state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Pick(ngterm_proto::command::PickCmd::Open),
        target: None,
        args: Some(ngterm_proto::Args {
            items: Some(vec![ngterm_proto::PickItem {
                id: "one".into(),
                label: "One".into(),
                ..ngterm_proto::PickItem::default()
            }]),
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    h.settle(cx);
    assert!(
        h.store().workspace(two).unwrap().is_expanded,
        "the picker refused the fold"
    );
    assert_eq!(h.names(cx).len(), 5, "the row follows the store");
}

#[gpui_kit::test]
fn a_double_click_renames_enter_commits_and_escape_cancels(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    let two = h.id_of("two", cx);
    h.view.update_in(cx, |sidebar, window, cx| {
        sidebar.row_clicked(two, 1, Modifiers::default(), window, cx);
        sidebar.row_clicked(two, 2, Modifiers::default(), window, cx);
    });
    cx.executor().advance_clock(DOUBLE_CLICK);
    h.settle(cx);
    assert!(
        h.store().workspace(two).unwrap().is_expanded,
        "the double-click cancelled the toggle"
    );
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), Some(two));
    assert!(cx.debug_bounds("edit-field").is_some());
    cx.simulate_input("ops");
    cx.simulate_keystrokes("enter");
    h.settle(cx);
    assert_eq!(h.store().workspace(two).unwrap().name, "ops");
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), None);

    h.view
        .update_in(cx, |sidebar, window, cx| sidebar.begin_rename(srv, window, cx));
    h.settle(cx);
    cx.simulate_input("gone");
    cx.simulate_keystrokes("escape");
    h.settle(cx);
    assert_eq!(h.store().session(srv).unwrap().display_name(), "srv");
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), None);
}

#[gpui_kit::test]
fn a_press_outside_the_rename_field_commits_it(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let u = h.id_of("u", cx);
    let two = h.id_of("two", cx);
    h.view
        .update_in(cx, |sidebar, window, cx| sidebar.begin_rename(u, window, cx));
    h.settle(cx);
    cx.simulate_input("build");
    // the disclosure takes no focus, and the fold it makes reshapes the list
    let disclosure: &'static str = Box::leak(format!("disclosure:{two}").into_boxed_str());
    let at = bounds(cx, disclosure).center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.store().session(u).unwrap().display_name(), "build", "committed");
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), None);
    assert!(
        !h.store().workspace(two).unwrap().is_expanded,
        "the click still folded two"
    );

    // another workspace row's click commits too
    h.view
        .update_in(cx, |sidebar, window, cx| sidebar.begin_rename(two, window, cx));
    h.settle(cx);
    cx.simulate_input("ops");
    let at = bounds(cx, "row:workspace 1").center();
    cx.simulate_click(at, Modifiers::default());
    cx.executor().advance_clock(DOUBLE_CLICK);
    h.settle(cx);
    assert_eq!(h.store().workspace(two).unwrap().name, "ops");
}

#[gpui_kit::test]
fn shift_extends_from_a_selection_made_elsewhere(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let at = bounds(cx, "row:u").center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    // the keymap, ngtermctl or auto-follow moves the selection to var
    let var = h.id_of("var", cx);
    h.store_mut().select_session(Some(var));
    h.settle(cx);
    let at = bounds(cx, "row:srv").center();
    cx.simulate_click(at, shift());
    h.settle(cx);
    assert_eq!(
        h.names(cx),
        ["w:workspace 1", "s:u", "s:srv*", "w:two", "s:var*"],
        "from var, not from u"
    );
    // the sidebar's own Shift-click keeps the anchor
    let at = bounds(cx, "row:u").center();
    cx.simulate_click(at, shift());
    h.settle(cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u*", "s:srv*", "w:two", "s:var*"]);
}

#[gpui_kit::test]
fn a_row_menu_holds_the_keyboard_until_it_closes(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    assert!(!h.view.read_with(cx, |sidebar, _| sidebar.menu_open()));
    let at = bounds(cx, "row:var").center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert!(h.view.read_with(cx, |sidebar, _| sidebar.menu_open()), "open");
    h.settle(cx);
    assert!(
        h.view.read_with(cx, |sidebar, _| sidebar.menu_open()),
        "a sync keeps it"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!h.view.read_with(cx, |sidebar, _| sidebar.menu_open()), "closed");
    assert!(
        !h.posted.0.lock().unwrap().is_empty(),
        "the close asks for a sync, which lands the focus the deck held"
    );
}

fn right_click(cx: &mut VisualTestContext, row: &'static str) {
    let at = bounds(cx, row).center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
}

/// A right-click changes no selection on the selected row and on a workspace's: only the menu can ask for the sync that
/// tells the window of it.
#[gpui_kit::test]
fn a_row_menu_that_opens_asks_for_a_sync(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    for row in ["row:srv", "row:two"] {
        h.settle(cx);
        right_click(cx, row);
        assert!(menu_open(&h, cx), "{row}: open");
        assert!(!h.posted.0.lock().unwrap().is_empty(), "{row}: no sync");
        cx.simulate_keystrokes("escape");
    }
}

fn menu_open(h: &Harness, cx: &mut VisualTestContext) -> bool {
    h.view.read_with(cx, |sidebar, _| sidebar.menu_open())
}

#[gpui_kit::test]
fn a_row_menu_dropped_without_a_dismiss_stops_holding_the_keyboard(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    // its row goes (closed through ngtermctl, its shell exited) while the menu is open
    right_click(cx, "row:var");
    assert!(menu_open(&h, cx), "open");
    let var = h.id_of("var", cx);
    h.store_mut().close_session(var);
    let core = &mut h.state.core;
    h.view.update(cx, |sidebar, cx| sidebar.sync(core, cx));
    cx.run_until_parked();
    assert!(!menu_open(&h, cx), "the dropped menu holds nothing");
    assert!(
        !h.posted.0.lock().unwrap().is_empty(),
        "the drop asks for a sync, which lands the focus the deck held"
    );
    h.settle(cx);

    // the sidebar hides while the menu is open
    right_click(cx, "row:u");
    assert!(menu_open(&h, cx), "open again");
    h.store_mut().set_sidebar_visible(false);
    h.settle(cx);
    assert!(!menu_open(&h, cx), "a hidden sidebar's menu holds nothing");

    // a second menu replaces the first: the first's going leaves the second holding the keyboard
    h.store_mut().set_sidebar_visible(true);
    h.settle(cx);
    right_click(cx, "row:u");
    right_click(cx, "row:srv");
    h.settle(cx);
    assert!(menu_open(&h, cx), "the second menu holds it");
    cx.simulate_keystrokes("escape");
    h.settle(cx);
    assert!(!menu_open(&h, cx), "closed");
}

fn open_add_session_menu(h: &mut Harness, cx: &mut VisualTestContext) {
    let at = bounds(cx, "add-session").center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
    assert!(menu_open(h, cx), "open");
    assert!(
        !h.posted.0.lock().unwrap().is_empty(),
        "the opening asks for a sync, which covers the pages"
    );
    h.settle(cx);
    assert!(menu_open(h, cx), "a sync keeps it");
}

/// The add-session menu is closed, and its close asks for the sync that lands the focus the deck held.
fn add_session_menu_closed(h: &mut Harness, cx: &mut VisualTestContext, how: &str) {
    cx.run_until_parked();
    assert!(!menu_open(h, cx), "{how}");
    assert!(!h.posted.0.lock().unwrap().is_empty(), "{how}: no sync");
    h.settle(cx);
    assert!(!menu_open(h, cx), "{how}: a sync leaves it closed");
}

#[gpui_kit::test]
fn the_add_session_menu_holds_the_keyboard_until_it_closes(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    assert!(!menu_open(&h, cx));

    open_add_session_menu(&mut h, cx);
    cx.simulate_keystrokes("escape");
    add_session_menu_closed(&mut h, cx, "Escape");

    open_add_session_menu(&mut h, cx);
    cx.simulate_click(point(px(600.), px(20.)), Modifiers::default());
    add_session_menu_closed(&mut h, cx, "a click outside");

    open_add_session_menu(&mut h, cx);
    cx.simulate_keystrokes("down enter");
    add_session_menu_closed(&mut h, cx, "an item");

    open_add_session_menu(&mut h, cx);
    let button = bounds(cx, "add-session").center();
    cx.simulate_click(button, Modifiers::default());
    add_session_menu_closed(&mut h, cx, "a click on its button");
}

/// Assistive technology's press on the open button closes the menu and keeps its popup, which the next press shows
/// again.
#[gpui_kit::test]
fn an_add_session_menu_that_its_button_closes_stops_holding_the_keyboard(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    open_add_session_menu(&mut h, cx);
    cx.simulate_keystrokes("escape");
    add_session_menu_closed(&mut h, cx, "Escape");
    let button = cx
        .update(|window, cx| window.focused(cx))
        .expect("the button has the keyboard back");
    let press = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.focus(&button, cx);
            window.dispatch_action(Box::new(gpui_kit::base::actions::Confirm { secondary: false }), cx);
        });
        cx.run_until_parked();
    };
    for _ in 0..2 {
        press(cx);
        h.settle(cx);
        assert!(menu_open(&h, cx), "open");
        press(cx);
        add_session_menu_closed(&mut h, cx, "its button");
    }
}

fn hide_from_footer(h: &mut Harness, elements: &[&str]) {
    let hidden = elements.iter().map(|element| (*element).to_owned()).collect();
    h.state
        .core
        .update_settings(|settings| settings.hidden_interface_elements = Some(hidden));
}

#[gpui_kit::test]
fn an_add_session_menu_whose_button_goes_stops_holding_the_keyboard(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    // the footer draws other buttons while the menu is open
    open_add_session_menu(&mut h, cx);
    hide_from_footer(&mut h, &["newWorkspace"]);
    h.settle(cx);
    assert!(menu_open(&h, cx), "the button is still there");

    hide_from_footer(&mut h, &["newWorkspace", "newSession"]);
    h.settle(cx);
    assert!(cx.debug_bounds("add-session").is_none());
    assert!(!menu_open(&h, cx), "the button went");

    hide_from_footer(&mut h, &[]);
    h.settle(cx);
    open_add_session_menu(&mut h, cx);
    h.store_mut().set_sidebar_visible(false);
    h.settle(cx);
    assert!(!menu_open(&h, cx), "a hidden sidebar's menu holds nothing");
}

#[gpui_kit::test]
fn a_row_menu_opened_over_the_add_session_menu_holds_the_keyboard(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    open_add_session_menu(&mut h, cx);
    right_click(cx, "row:u");
    h.settle(cx);
    assert!(menu_open(&h, cx), "the row menu holds it");
    cx.simulate_keystrokes("escape");
    h.settle(cx);
    assert!(!menu_open(&h, cx), "closed");

    right_click(cx, "row:u");
    h.settle(cx);
    open_add_session_menu(&mut h, cx);
    cx.simulate_keystrokes("escape");
    add_session_menu_closed(&mut h, cx, "Escape after a row menu");
}

#[gpui_kit::test]
fn sessions_and_workspaces_reorder_by_drag(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    // var onto the upper half of u: before it, in workspace 1
    let u = bounds(cx, "row:u");
    let target = point(u.center().x, u.origin.y + px(2.));
    let at = bounds(cx, "row:var").center();
    drag(cx, at, target);
    h.settle(cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:var", "s:u", "s:srv*", "w:two"]);

    // workspace two above workspace 1
    let first = bounds(cx, "row:workspace 1");
    let at = bounds(cx, "row:two").center();
    drag(cx, at, point(first.center().x, first.origin.y + px(2.)));
    h.settle(cx);
    assert_eq!(h.names(cx)[0], "w:two");
    assert_eq!(h.store().workspaces()[0].name, "two");
    assert_eq!(
        h.view.read_with(cx, |sidebar, _| sidebar.drag.highlight),
        None,
        "the highlight goes"
    );
}

#[gpui_kit::test]
fn a_hovering_session_drag_spring_loads_a_folded_workspace_and_folds_it_back_unlanded(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let two = h.id_of("two", cx);
    h.view.update(cx, |sidebar, cx| sidebar.toggle(two, cx));
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 4);
    let from = bounds(cx, "row:u").center();
    let over = bounds(cx, "row:two").center();
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(point(from.x, from.y + px(4.)), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(over, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(over, MouseButton::Left, Modifiers::default());
    cx.executor().advance_clock(SPRING_DELAY);
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 5, "two opened for the drag");
    assert!(!h.store().workspace(two).unwrap().is_expanded, "for view only");
    // released outside the list: nothing lands, two folds back
    cx.simulate_mouse_move(point(px(630.), px(470.)), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(point(px(630.), px(470.)), MouseButton::Left, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 4);
}

#[gpui_kit::test]
fn the_hover_plus_adds_a_session_and_the_footer_toggles_the_flagged_view(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let two = h.id_of("two", cx);
    let plus: &'static str = Box::leak(format!("workspace-add-session:{two}").into_boxed_str());
    assert!(cx.debug_bounds(plus).is_none(), "hidden until hovered");
    let at = bounds(cx, "row:two").center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    h.settle(cx);
    let at = bounds(cx, plus).center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.store().workspace(two).unwrap().sessions.len(), 2);

    // nothing flagged: the toggle is muted and does nothing
    let at = bounds(cx, "flagged-view-toggle").center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.store().sidebar().mode, SidebarMode::Tree);
    let u = h.id_of("u", cx);
    h.store_mut().set_flag(true, u);
    h.settle(cx);
    let at = bounds(cx, "flagged-view-toggle").center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.store().sidebar().mode, SidebarMode::Flagged);
    assert_eq!(h.names(cx), ["s:u : workspace 1*"]);
    // unflagged, the flagged view shows its hint
    h.store_mut().set_flag(false, u);
    h.settle(cx);
    assert!(h.view.read_with(cx, |sidebar, _| sidebar.context.empty_flagged));
}

/// Upstream's `testEmptyFlaggedViewLinkOpensTheSessionEditorAndHidesOnceSomethingIsFlagged`: the empty flagged view
/// says so and links to Edit Flagged Sessions…, which its click opens; the link goes once a session is flagged.
#[gpui_kit::test]
fn the_empty_flagged_views_link_opens_the_session_editor_and_goes_once_something_is_flagged(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let u = h.id_of("u", cx);
    h.store_mut().set_sidebar_mode(SidebarMode::Flagged);
    h.settle(cx);
    assert_eq!(EMPTY_FLAGGED, "No flagged sessions.");
    let link = bounds(cx, "flagged-empty-add").center();
    cx.simulate_click(link, Modifiers::default());
    h.settle(cx);
    assert_eq!(
        h.state.core.palette_mode(),
        Some(ngterm_core::palette::PaletteMode::FlaggedEditor)
    );

    h.state.core.close_palette();
    h.store_mut().set_flag(true, u);
    h.settle(cx);
    assert!(
        cx.debug_bounds("flagged-empty-add").is_none(),
        "the link goes with the hint"
    );
}

#[gpui_kit::test]
fn a_confirmed_close_closes_and_a_cancelled_one_does_not(cx: &mut TestAppContext) {
    let (library, _) = library();
    let settings = AppSettings {
        confirm_close_session: Some(true),
        close_grace_undo_enabled: Some(false),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, library, settings);
    let var = h.id_of("var", cx);
    h.view
        .update_in(cx, |sidebar, window, cx| sidebar.close_sessions(vec![var], window, cx));
    cx.run_until_parked();
    assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Cancel", cx)));
    h.settle(cx);
    assert!(h.store().session(var).is_some());
    h.view
        .update_in(cx, |sidebar, window, cx| sidebar.close_sessions(vec![var], window, cx));
    cx.run_until_parked();
    assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Close", cx)));
    h.settle(cx);
    assert!(h.store().session(var).is_none());
}

/// An agent opens a GUI ask in the window, which holds its modal slot.
fn open_gui_ask(h: &mut Harness) {
    let args = serde_json::json!({"style": "gui", "title": "Continue?", "buttons": [{"id": "ok", "label": "OK"}]});
    let opened = h.state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Ask(ngterm_proto::command::AskCmd::Open),
        target: None,
        args: Some(serde_json::from_value(args).unwrap()),
    });
    assert!(opened.ok, "{opened:?}");
    assert!(h.state.core.modal_pending(h.window));
}

#[gpui_kit::test]
fn a_confirmed_close_runs_though_an_ask_opened_behind_its_alert(cx: &mut TestAppContext) {
    let (library, _) = library();
    let settings = AppSettings {
        confirm_close_session: Some(true),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, library, settings);
    let (var, srv) = (h.id_of("var", cx), h.id_of("srv", cx));

    h.view
        .update_in(cx, |sidebar, window, cx| sidebar.close_sessions(vec![var], window, cx));
    open_gui_ask(&mut h);
    assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Close", cx)));
    h.settle(cx);
    assert!(h.store().session(var).is_none(), "the user confirmed the close");

    let actions = (
        SidebarAction::DetachSessions(vec![srv]),
        SidebarAction::CloseSessions(vec![srv]),
    );
    h.view.update_in(cx, |sidebar, window, cx| {
        sidebar.ask_detach_or_terminate(&remote_question(false), actions, window, cx);
    });
    assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Terminate", cx)));
    h.settle(cx);
    assert!(h.store().session(srv).is_none(), "the user chose Terminate");
}

#[gpui_kit::test]
fn the_divider_resizes_and_a_hidden_or_covered_sidebar_steps_aside(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let before = h.store().sidebar().width;
    let handle = bounds(cx, "sidebar-divider").center();
    drag(cx, handle, point(handle.x + px(60.), handle.y));
    h.settle(cx);
    let after = h.store().sidebar().width;
    assert!((after - (before + 60.0)).abs() <= 1.0, "{before} → {after}");
    let at = bounds(cx, "sidebar-divider").center();
    drag(cx, at, point(px(1.), handle.y));
    h.settle(cx);
    assert!(
        (h.store().sidebar().width - SIDEBAR_WIDTH_MIN).abs() < f64::EPSILON,
        "clamped at the floor"
    );

    h.store_mut().set_sidebar_visible(false);
    h.settle(cx);
    assert!(!h.view.read_with(cx, |sidebar, _| sidebar.is_shown()));
    assert!(cx.debug_bounds("sidebar-divider").is_none());

    // the dashboard covers it without hiding it
    h.store_mut().set_sidebar_visible(true);
    h.settle(cx);
    assert!(h.view.read_with(cx, |sidebar, _| sidebar.is_shown()));
    let window = h.window;
    h.state.core.toggle_dashboard(window);
    assert!(h.state.core.dashboard(window).is_some(), "the dashboard opened");
    h.settle(cx);
    assert!(h.store().sidebar().visible, "still visible in the model");
    assert!(!h.view.read_with(cx, |sidebar, _| sidebar.is_shown()), "covered");
    assert!(cx.debug_bounds("sidebar-divider").is_none());
    h.state.core.toggle_dashboard(window);
    h.settle(cx);
    assert!(
        h.view.read_with(cx, |sidebar, _| sidebar.is_shown()),
        "back once uncovered"
    );
}

#[gpui_kit::test]
fn status_glyphs_show_for_a_status_and_go_when_idle(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    assert!(cx.debug_bounds("agent-status").is_none(), "idle draws nothing");
    let srv = h.id_of("srv", cx);
    h.store_mut().set_agent_indicator(
        AgentIndicator {
            status: AgentStatus::Blocked,
            blink: true,
            ..AgentIndicator::default()
        },
        srv,
    );
    h.settle(cx);
    let row = h.view.read_with(cx, |sidebar, _| sidebar.rows()[2].clone());
    assert_eq!(
        row.status.as_ref().map(|look| (look.status, look.blink)),
        Some((AgentStatus::Blocked, true))
    );
    let glyph = bounds(cx, "agent-status");
    let row_bounds = bounds(cx, "row:srv");
    assert!(row_bounds.contains(&glyph.center()), "the glyph sits in its row");
    assert!(cx.debug_bounds("agent-status-blinking").is_some(), "it blinks");
    // the desktop's reduced motion stills it
    let motion = |cx: &mut VisualTestContext, animations| {
        cx.update(|window, cx| {
            cx.set_global(crate::status_glyph::Motion { animations });
            window.refresh();
        });
        cx.run_until_parked();
    };
    motion(cx, false);
    assert!(cx.debug_bounds("agent-status-blinking").is_none());
    assert!(cx.debug_bounds("agent-status-still").is_some(), "reduced motion: still");
    motion(cx, true);
    assert!(cx.debug_bounds("agent-status-blinking").is_some(), "it blinks again");
    h.store_mut().set_agent_indicator(AgentIndicator::default(), srv);
    h.settle(cx);
    assert!(cx.debug_bounds("agent-status").is_none());
}

#[gpui_kit::test]
fn the_row_menu_and_the_footers_add_session_menu_run_their_items(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    // an idle row opens with Mark for Attention
    right_click(cx, "row:srv");
    cx.simulate_keystrokes("down enter");
    h.settle(cx);
    assert_eq!(
        h.store().session(srv).unwrap().agent_indicator,
        AgentIndicator {
            status: AgentStatus::Completed,
            ..AgentIndicator::default()
        },
        "Mark for Attention ran on the clicked row"
    );
    // Clear Status, Rename, Copy Name, Duplicate Session, New Companion, Duplicate as Companion, Convert to Companion,
    // Move to, Flag: the ninth item
    right_click(cx, "row:srv");
    cx.simulate_keystrokes("down down down down down down down down down enter");
    h.settle(cx);
    assert!(h.store().session(srv).unwrap().flagged, "Flag ran on the clicked row");

    let one = h.store().workspaces()[0].id();
    let before = h.store().workspace(one).unwrap().sessions.len();
    let at = bounds(cx, "add-session").center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    h.settle(cx);
    assert_eq!(
        h.store().workspace(one).unwrap().sessions.len(),
        before + 1,
        "New Session in the current workspace"
    );
}

/// Upstream's footer add-session fix: `AppKit` moved the menu to another display when it did not fit under its button.
/// This menu is a part of its window, and near the window's bottom edge it opens inside that window, over the button.
#[gpui_kit::test]
fn the_footers_add_session_menu_opens_inside_its_window(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (_h, cx) = harness(cx, library, AppSettings::default());
    cx.activate_a11y();
    let button = bounds(cx, "add-session");
    cx.simulate_click(button.center(), Modifiers::default());
    cx.run_until_parked();
    let tree = cx.a11y_tree_update().expect("the window sent its accessibility tree");
    let (_, menu) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.role() == gpui_kit::Role::Menu)
        .expect("the open menu");
    let menu = menu.bounds().expect("the menu is laid out");
    let (window, scale) = cx.update(|window, _| (window.viewport_size(), f64::from(window.scale_factor())));
    let edge = |length: Pixels| f64::from(length) * scale;
    assert!(menu.x0 >= 0.0 && menu.y0 >= 0.0, "{menu:?}");
    assert!(
        menu.x1 <= edge(window.width) && menu.y1 <= edge(window.height),
        "{menu:?} in {window:?}"
    );
    assert!(menu.y0 < edge(button.top()), "{menu:?} opens over {button:?}");
}

/// The tint palette: `AppKit`'s system colors, the dark variant on a dark chrome.
#[test]
fn a_tint_takes_the_system_color_of_the_chromes_side() {
    use ngterm_core::chrome::Rgb;
    use ngterm_core::model::TintColor;
    assert_eq!(look::tint_rgb(TintColor::Red, false), Rgb::new(0xFF, 0x3B, 0x30));
    assert_eq!(look::tint_rgb(TintColor::Red, true), Rgb::new(0xFF, 0x45, 0x3A));
    assert_eq!(look::tint_rgb(TintColor::Gray, true), Rgb::new(0x98, 0x98, 0x9D));
    // the five v0.41.0 colors, as macOS 27 draws them
    assert_eq!(look::tint_rgb(TintColor::Teal, false), Rgb::new(0x00, 0xC3, 0xD0));
    assert_eq!(look::tint_rgb(TintColor::Indigo, true), Rgb::new(0x6D, 0x7C, 0xFF));
    assert_eq!(look::tint_rgb(TintColor::Mint, false), Rgb::new(0x00, 0xC8, 0xB3));
    // a hex is fixed sRGB on either side; a name follows the side
    let hex = ngterm_core::model::TintValue::Hex([0x3a, 0x7b, 0xd5]);
    for dark in [false, true] {
        assert_eq!(look::tint_value_rgb(hex, dark), Rgb::new(0x3a, 0x7b, 0xd5));
        assert_eq!(
            look::tint_value_rgb(TintColor::Pink.into(), dark),
            look::tint_rgb(TintColor::Pink, dark)
        );
    }
    let mut colors = crate::chrome::default_colors();
    colors.sidebar = Rgb::new(0x10, 0x10, 0x10);
    assert!(
        Look {
            colors,
            ..Look::default()
        }
        .dark()
    );
    colors.sidebar = Rgb::WHITE;
    assert!(
        !Look {
            colors,
            ..Look::default()
        }
        .dark()
    );
}

/// `testTintColorsTheIconOrNameAndSurvivesSelection`: the row's glyph or name takes the tint, selected or not, its
/// glyph names the tint, and a clear gives the theme's colors back.
#[gpui_kit::test]
fn a_tint_colors_the_icon_or_the_name_and_survives_selection(cx: &mut TestAppContext) {
    use ngterm_core::model::{SidebarTint, TintColor, TintParts};
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    let look = h.view.read_with(cx, |sidebar, _| sidebar.look);
    let red = look::tint(TintColor::Red, look.dark());
    let plain = look.row_inks(None, true);

    h.store_mut()
        .set_session_tint(Some(SidebarTint::on_icon(TintColor::Red)), srv);
    h.settle(cx);
    let row = h.view.read_with(cx, |sidebar, _| sidebar.rows()[2].clone());
    assert_eq!(row.tint, Some(SidebarTint::on_icon(TintColor::Red)));
    assert!(
        cx.debug_bounds("session-icon:red tint").is_some(),
        "the glyph names its tint"
    );
    for selected in [true, false] {
        let (name, glyph) = look.row_inks(row.tint, selected);
        assert_eq!(glyph, red, "selected {selected}");
        assert_eq!(name, look.text(selected), "the name keeps the theme's ink");
    }

    let green = SidebarTint::new(TintColor::Green, TintParts::NAME);
    h.store_mut().set_session_tint(Some(green), srv);
    h.settle(cx);
    let row = h.view.read_with(cx, |sidebar, _| sidebar.rows()[2].clone());
    let (name, glyph) = look.row_inks(row.tint, true);
    assert_eq!(name, look::tint(TintColor::Green, look.dark()));
    assert_eq!(glyph, plain.1);

    // a hex colors the glyph its fixed sRGB and names itself by the hex
    let hex = ngterm_core::model::TintValue::Hex([0x3a, 0x7b, 0xd5]);
    h.store_mut().set_session_tint(Some(SidebarTint::on_icon(hex)), srv);
    h.settle(cx);
    let row = h.view.read_with(cx, |sidebar, _| sidebar.rows()[2].clone());
    assert_eq!(look.row_inks(row.tint, false).1, look::tint_value(hex, look.dark()));
    assert!(cx.debug_bounds("session-icon:#3a7bd5 tint").is_some());

    h.store_mut().set_session_tint(None, srv);
    h.settle(cx);
    assert!(cx.debug_bounds("session-icon:#3a7bd5 tint").is_none());
    assert!(cx.debug_bounds("session-icon:red tint").is_none());
    assert!(cx.debug_bounds("session-icon:green tint").is_none());
}

/// The row menu's Tint choices land in the model, and a Show On pick reaches the next sync's menus, whose untinted
/// rows check it, while a color from there starts the row on it (`testLastPlacementPickStartsTheNextUntintedRow`).
#[gpui_kit::test]
fn the_row_menus_tint_choices_land_in_the_model(cx: &mut TestAppContext) {
    use ngterm_core::model::{SidebarTint, TintChoice, TintColor, TintParts};
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    let one = h.store().workspaces()[0].id();
    let perform = |h: &mut Harness, cx: &mut VisualTestContext, action: menu::MenuAction| {
        cx.update(|window, cx| h.view.update(cx, |sidebar, cx| sidebar.perform(action, window, cx)));
        h.settle(cx);
    };
    perform(
        &mut h,
        cx,
        menu::MenuAction::Tint {
            sessions: vec![srv],
            choice: TintChoice::Color(Some(TintColor::Blue.into())),
        },
    );
    assert_eq!(
        h.store().session(srv).unwrap().tint,
        Some(SidebarTint::on_icon(TintColor::Blue))
    );
    perform(
        &mut h,
        cx,
        menu::MenuAction::TintWorkspace {
            workspace: one,
            choice: TintChoice::Color(Some(TintColor::Purple.into())),
        },
    );
    assert_eq!(
        h.store().workspace(one).unwrap().tint,
        Some(SidebarTint::on_icon(TintColor::Purple))
    );
    assert!(cx.debug_bounds("workspace-icon:purple tint").is_some());

    perform(
        &mut h,
        cx,
        menu::MenuAction::Tint {
            sessions: vec![srv],
            choice: TintChoice::Parts(TintParts::NAME),
        },
    );
    let var = h.id_of("var", cx);
    let context = h.view.read_with(cx, |sidebar, _| sidebar.context.menu.clone());
    assert_eq!(context.tint_placement, TintParts::NAME);
    perform(
        &mut h,
        cx,
        menu::MenuAction::Tint {
            sessions: vec![var],
            choice: TintChoice::Color(Some(TintColor::Teal.into())),
        },
    );
    assert_eq!(
        h.store().session(var).unwrap().tint,
        Some(SidebarTint::new(TintColor::Teal, TintParts::NAME))
    );
}

// MARK: - companions (upstream's `WorkspaceSidebarCompanionsTests`, `SidebarRowIndentTests`)

/// [`library`] with companions of "srv" named by `names`, created in the background.
fn library_with_companions(names: &[&str]) -> (WindowLibrary, Uuid, Vec<Uuid>) {
    let (mut library, window) = library();
    let store = library.store_mut(window).unwrap();
    let srv = store.selected_session_id().unwrap();
    let companions = names
        .iter()
        .map(|name| {
            let options = ngterm_core::model::CompanionOptions {
                name: Some((*name).to_owned()),
                select: false,
                ..ngterm_core::model::CompanionOptions::default()
            };
            store.add_companion(srv, options, "/home/u").unwrap()
        })
        .collect();
    (library, srv, companions)
}

/// Upstream's `testACompanionRowIndentsOneLevelPastItsParent`, on the rows.
#[test]
fn a_companion_indents_one_level_past_its_parent() {
    let row = |group| {
        let mut row = session_row(Uuid::new_v4(), false);
        row.kind = RowKind::Session {
            workspace: Uuid::nil(),
            nested: true,
            selected: false,
            group,
        };
        row
    };
    let parent = row(RowGroup::Parent { expanded: true });
    let companion = row(RowGroup::Companion { nested: true });
    assert_eq!(parent.depth(), 1);
    assert_eq!(companion.depth(), parent.depth() + 1);
}

/// Upstream's `testCompanionRowsNestUnderTheirParent`, `testFoldingAParentPersistsAndShowsTheCompanionsThatNeedAttention`
/// and the fold persisting, in the window.
#[gpui_kit::test]
fn a_parents_disclosure_folds_its_companions_and_its_marker_names_the_ones_needing_attention(cx: &mut TestAppContext) {
    let (library, srv, companions) = library_with_companions(&["log"]);
    let log = companions[0];
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    assert_eq!(
        h.names(cx),
        ["w:workspace 1", "s:u", "s:srv*", "s:log", "w:two", "s:var"]
    );
    assert!(
        cx.debug_bounds("companion-row").is_some(),
        "the companion's name is labelled so"
    );
    assert_eq!(
        bounds(cx, "row:srv").size.width,
        bounds(cx, "row:log").size.width,
        "one trailing edge"
    );
    h.store_mut().set_agent_indicator(
        AgentIndicator {
            status: AgentStatus::Blocked,
            ..AgentIndicator::default()
        },
        log,
    );
    h.settle(cx);
    let marker: &'static str = Box::leak(format!("companion-marker:{srv}").into_boxed_str());
    assert!(cx.debug_bounds(marker).is_none(), "an open parent shows its companions");

    let disclosure: &'static str = Box::leak(format!("disclosure:{srv}").into_boxed_str());
    let at = bounds(cx, disclosure).center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u", "s:srv*", "w:two", "s:var"]);
    assert!(
        !h.store().session(srv).unwrap().companion.expanded,
        "a user fold persists"
    );
    assert!(bounds(cx, "row:srv").contains(&bounds(cx, marker).center()));
    let row = h.view.read_with(cx, |sidebar, _| sidebar.rows()[2].clone());
    assert_eq!(
        super::view::companion_marker_label(&row.folded_attention),
        "companions: log blocked"
    );

    let at = bounds(cx, disclosure).center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 6);
    assert!(h.store().session(srv).unwrap().companion.expanded);
    assert!(cx.debug_bounds(marker).is_none());
}

#[test]
fn ending_a_remote_session_says_what_stops_where() {
    let mut context = SidebarContext::default();
    let [parent, logs, local] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    let facts = |name: &str, host: Option<&str>, companions: Vec<Uuid>| menu::SessionFacts {
        name: name.into(),
        workspace: Uuid::nil(),
        flagged: false,
        has_status: false,
        cwd: "/".into(),
        hidden_overlays: false,
        companions,
        tint: None,
        content: ngterm_core::model::SessionContent::Terminal,
        remote_host: host.map(str::to_owned),
        parent: None,
    };
    context
        .menu
        .sessions
        .insert(parent, facts("api", Some("studio"), vec![logs]));
    context
        .menu
        .sessions
        .insert(logs, facts("logs", Some("studio"), Vec::new()));
    context.menu.sessions.insert(local, facts("here", None, Vec::new()));
    assert_eq!(
        end_confirmation(&context, parent).unwrap(),
        (
            "End “api” on studio?".to_owned(),
            "Every program running in it stops on studio, and so do any companions it has there (logs).".to_owned()
        )
    );
    assert_eq!(
        end_confirmation(&context, logs).unwrap().1,
        "Every program running in it stops on studio, and so do any companions it has there."
    );
    assert_eq!(end_confirmation(&context, local), None);
}

/// Upstream's `testRowMenuNewCompanionAddsASiblingUnderTheParent`.
#[gpui_kit::test]
fn the_row_menus_new_companion_adds_a_sibling_under_the_parent(cx: &mut TestAppContext) {
    let (library, srv, _) = library_with_companions(&["log"]);
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    // Mark for Attention, Rename, Copy Name, Duplicate Session, New Companion: the fifth item
    right_click(cx, "row:log");
    cx.simulate_keystrokes("down down down down down enter");
    h.settle(cx);
    let companions: Vec<Uuid> = h.store().companions(srv).iter().map(|session| session.id()).collect();
    assert_eq!(companions.len(), 2);
    assert_eq!(h.store().selected_session_id(), companions.last().copied());
}

/// Upstream's `testCompanionsNestFoldAndReorderAmongSiblings`, its drag: the last companion dragged above its sibling
/// reorders inside the group; and `testACompanionDroppedInATopLevelGapOrOnAWorkspaceRowBecomesTopLevelThere`: one
/// dropped on another workspace's row becomes a top-level session there.
#[gpui_kit::test]
fn a_companion_reorders_among_its_siblings_and_becomes_top_level_on_a_workspace_row(cx: &mut TestAppContext) {
    let (library, srv, companions) = library_with_companions(&["a1", "a2"]);
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let one = h.store().workspaces()[0].id();
    let order = |h: &Harness| -> Vec<Uuid> {
        h.store()
            .workspace(one)
            .unwrap()
            .sessions
            .iter()
            .map(ngterm_core::model::Session::id)
            .collect()
    };
    let u = order(&h)[0];
    let first = bounds(cx, "row:a1");
    let at = bounds(cx, "row:a2").center();
    drag(cx, at, point(first.center().x, first.origin.y + px(2.)));
    h.settle(cx);
    assert_eq!(order(&h), [u, srv, companions[1], companions[0]]);

    let two = bounds(cx, "row:two").center();
    let at = bounds(cx, "row:a1").center();
    drag(cx, at, two);
    h.settle(cx);
    assert_eq!(order(&h), [u, srv, companions[1]]);
    let two = &h.store().workspaces()[1];
    assert_eq!(
        two.sessions.last().map(ngterm_core::model::Session::id),
        Some(companions[0])
    );
    assert_eq!(two.sessions.last().unwrap().parent_id(), None);
}

/// Upstream's `testSessionsDragNestAndUnnestInBatchesAndAMixedSelectionIsRefused`: two selected top-level sessions
/// dragged onto the middle of a third become its companions in order, and dragged onto a workspace row become top-level
/// there in the same order.
#[gpui_kit::test]
fn two_selected_sessions_nest_under_the_row_they_are_dropped_on_and_leave_it_together(cx: &mut TestAppContext) {
    let (mut library, srv, _) = library_with_companions(&["resident"]);
    let store = library.store_mut(library.active_window_id().unwrap()).unwrap();
    let one = store.workspaces()[0].id();
    let moving = ["/m1", "/m2"].map(|cwd| store.add_session(one, NewSession::at_cwd(cwd)).unwrap());
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let pick = |h: &mut Harness, cx: &mut VisualTestContext| {
        let first = row_bounds(h, moving[0], cx).center();
        cx.simulate_click(first, Modifiers::default());
        h.settle(cx);
        let second = row_bounds(h, moving[1], cx).center();
        cx.simulate_click(second, ctrl());
        h.settle(cx);
        second
    };
    let companions = |h: &Harness| -> Vec<Uuid> {
        h.store()
            .companions(srv)
            .into_iter()
            .map(ngterm_core::model::Session::id)
            .collect()
    };
    let resident = companions(&h)[0];

    let at = pick(&mut h, cx);
    let onto = row_bounds(&h, srv, cx).center();
    drag(cx, at, onto);
    h.settle(cx);
    assert_eq!(companions(&h), [moving[0], moving[1], resident]);

    let at = pick(&mut h, cx);
    let onto = bounds(cx, "row:two").center();
    drag(cx, at, onto);
    h.settle(cx);
    assert_eq!(companions(&h), [resident]);
    let two = &h.store().workspaces()[1].sessions;
    let last: Vec<Uuid> = two[two.len() - 2..]
        .iter()
        .map(ngterm_core::model::Session::id)
        .collect();
    assert_eq!(last, moving);
    assert!(
        moving
            .iter()
            .all(|id| h.store().session(*id).unwrap().parent_id().is_none())
    );
}

/// A moved companion keeps its id, so the list scrolls to it again under a parent far below the fold.
#[gpui_kit::test]
fn a_selected_companion_moved_under_a_parent_out_of_sight_is_scrolled_to(cx: &mut TestAppContext) {
    let (mut library, _, companions) = library_with_companions(&["mover"]);
    let store = library.store_mut(library.active_window_id().unwrap()).unwrap();
    let one = store.workspaces()[0].id();
    let far = (0..40)
        .map(|n| store.add_session(one, NewSession::at_cwd(format!("/far{n}"))).unwrap())
        .last()
        .unwrap();
    store.select_session(Some(companions[0]));
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let list = bounds(cx, "sidebar");
    let mover = row_bounds(&h, companions[0], cx);
    assert!(mover.bottom() <= list.bottom(), "{mover:?} in {list:?}");
    assert!(
        row_bounds(&h, far, cx).top() > list.bottom(),
        "the far parent starts out of sight"
    );

    h.store_mut().move_companion(companions[0], far, None).unwrap();
    h.settle(cx);

    assert_eq!(h.store().session(companions[0]).unwrap().parent_id(), Some(far));
    let mover = row_bounds(&h, companions[0], cx);
    assert!(
        mover.top() >= list.top() && mover.bottom() <= list.bottom(),
        "{mover:?} in {list:?}"
    );
}

/// Upstream's `testACompanionAddedLaterKeepsStatusAndBadgeInsideTheSidebar` (#841): a nested row's status glyph and
/// badge stay inside the sidebar, however long its name.
#[gpui_kit::test]
fn a_companions_status_glyph_and_badge_stay_inside_the_sidebar(cx: &mut TestAppContext) {
    let (library, _, companions) = library_with_companions(&["a companion with a name far too long to fit the row"]);
    let log = companions[0];
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    h.store_mut().set_agent_indicator(
        AgentIndicator {
            status: AgentStatus::Blocked,
            ..AgentIndicator::default()
        },
        log,
    );
    h.store_mut().session_mut(log).unwrap().unseen_count = 3;
    h.settle(cx);
    let left = bounds(cx, "sidebar").origin.x;
    let width = h.view.read_with(cx, |sidebar, _| sidebar.width());
    #[expect(clippy::cast_possible_truncation, reason = "a sidebar width is a few hundred points")]
    let edge = left + px(width as f32);
    for selector in ["agent-status", "notify-badge"] {
        let item = bounds(cx, selector);
        assert!(item.size.width > px(0.), "{selector} shows");
        assert!(
            item.origin.x + item.size.width <= edge,
            "{selector} runs past the sidebar edge: {item:?} past {edge:?}"
        );
    }
}

#[test]
fn the_notify_badge_reads_as_text_valued_with_the_count() {
    use gpui_kit::{Element as _, Role, accesskit::Node};
    let badge = super::view::badge(2);
    assert_eq!(badge.a11y_role(), Some(Role::Label));
    let mut node = Node::new(Role::Label);
    badge.write_a11y_info(&mut node);
    assert_eq!(node.value(), Some("2"));
}

fn put_info(h: &mut Harness, id: Uuid, source: Option<&str>) {
    h.store_mut().set_info(
        source.map(|text| ngterm_core::session_info::SessionInfo::make(text, true, 30.).unwrap()),
        id,
    );
}

fn row_bounds(h: &Harness, id: Uuid, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    let label = h
        .view
        .read_with(cx, |sidebar, _| sidebar.row(id).unwrap().label.clone());
    cx.debug_bounds(Box::leak(format!("row:{label}").into_boxed_str()))
        .unwrap()
}

#[gpui_kit::test]
fn info_add_clear_and_display_changes_resize_live_rows_without_discarding_runtime_info(cx: &mut TestAppContext) {
    use ngterm_core::persist::settings::SessionInfoDisplay;
    use ngterm_core::settings_model::{InterfaceChange, SettingsChange};
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    let plain = row_bounds(&h, srv, cx);
    put_info(&mut h, srv, Some("**3** agents"));
    h.settle(cx);
    let grown = row_bounds(&h, srv, cx);
    let line = bounds(cx, "session-info");
    assert!(grown.size.height > plain.size.height);
    assert_eq!(line.origin.y, plain.origin.y + plain.size.height - px(6.));
    assert!(line.bottom() <= grown.bottom());
    h.state
        .core
        .change_settings(SettingsChange::Interface(InterfaceChange::SessionInfoDisplay(
            SessionInfoDisplay::Off,
        )));
    h.settle(cx);
    assert_eq!(row_bounds(&h, srv, cx).size.height, plain.size.height);
    assert!(cx.debug_bounds("session-info").is_none());
    let retained = h.store().session(srv).unwrap().effective_info().unwrap();
    assert_eq!(retained.source, "**3** agents");
    assert!((retained.hide_after - 30.).abs() < f64::EPSILON);
    h.state
        .core
        .change_settings(SettingsChange::Interface(InterfaceChange::SessionInfoDisplay(
            SessionInfoDisplay::Always,
        )));
    h.settle(cx);
    assert_eq!(row_bounds(&h, srv, cx).size.height, grown.size.height);
    put_info(&mut h, srv, None);
    h.settle(cx);
    assert_eq!(row_bounds(&h, srv, cx).size.height, plain.size.height);
}

#[gpui_kit::test]
fn flagged_info_means_the_flagged_view_and_updates_while_a_rename_is_active(cx: &mut TestAppContext) {
    let (library, _) = library();
    let settings = AppSettings {
        session_info_display: Some("flagged".to_owned()),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, library, settings);
    let srv = h.id_of("srv", cx);
    let other = h.id_of("u", cx);
    h.store_mut().session_mut(srv).unwrap().flagged = true;
    put_info(&mut h, srv, Some("running"));
    h.settle(cx);
    assert!(
        cx.debug_bounds("session-info").is_none(),
        "flagging alone keeps tree rows plain"
    );
    h.store_mut().set_sidebar_mode(SidebarMode::Flagged);
    h.settle(cx);
    assert!(cx.debug_bounds("session-info").is_some());
    h.store_mut().set_sidebar_mode(SidebarMode::Tree);
    h.state
        .core
        .change_settings(ngterm_core::settings_model::SettingsChange::Interface(
            ngterm_core::settings_model::InterfaceChange::SessionInfoDisplay(
                ngterm_core::persist::settings::SessionInfoDisplay::Always,
            ),
        ));
    h.settle(cx);
    h.view
        .update_in(cx, |sidebar, window, cx| sidebar.begin_rename(other, window, cx));
    put_info(&mut h, srv, None);
    h.settle(cx);
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), Some(other));
    assert!(cx.debug_bounds("session-info").is_none());
    cx.simulate_keystrokes("escape");
    h.settle(cx);
    assert!(h.view.read_with(cx, |sidebar, _| sidebar.editing()).is_none());
    assert!(cx.debug_bounds("session-info").is_none());
}

#[gpui_kit::test]
fn hiding_each_row_icon_reclaims_its_slot_and_gap_on_live_rows(cx: &mut TestAppContext) {
    use ngterm_core::persist::settings::InterfaceElement;
    use ngterm_core::settings_model::{InterfaceChange, SettingsChange};
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    put_info(&mut h, srv, Some("running"));
    h.settle(cx);
    let shown = bounds(cx, "session-info");
    for (element, hidden) in [
        (InterfaceElement::SessionIcons, true),
        (InterfaceElement::SessionIcons, false),
        (InterfaceElement::WorkspaceIcons, true),
    ] {
        h.state
            .core
            .change_settings(SettingsChange::Interface(InterfaceChange::ElementVisible {
                element,
                visible: !hidden,
            }));
        h.settle(cx);
        let line = bounds(cx, "session-info");
        if element == InterfaceElement::SessionIcons && hidden {
            assert_eq!(shown.origin.x - line.origin.x, px(crate::row_icon::SLOT + look::GAP));
            assert_eq!(
                line.size.width - shown.size.width,
                px(crate::row_icon::SLOT + look::GAP)
            );
        } else {
            assert_eq!(line.origin.x, shown.origin.x);
        }
        h.view.read_with(cx, |sidebar, _| {
            for row in sidebar.rows() {
                assert_eq!(
                    row.icon_visible,
                    !(hidden && (row.is_workspace() == (element == InterfaceElement::WorkspaceIcons)))
                );
            }
        });
    }
}

fn progress(state: ProgressState, percent: Option<u8>) -> PaneProgress {
    PaneProgress { state, percent }
}

/// Reports `progress` for `id`'s left pane, whose terminal it starts, and lands it.
/// Counts the redraws `view` asks for from now on.
fn counted(view: &Entity<Sidebar>, cx: &mut VisualTestContext) -> Rc<Cell<usize>> {
    let count = Rc::new(Cell::new(0));
    let counter = Rc::clone(&count);
    cx.update(|_, cx| {
        cx.observe(view, move |_, _| counter.set(counter.get() + 1)).detach();
    });
    count
}

fn put_progress(h: &mut Harness, id: Uuid, progress: Option<PaneProgress>, cx: &mut VisualTestContext) {
    let session = h.store_mut().session_mut(id).unwrap();
    if !session.surface.is_present() {
        session.surface.replace(Box::new(FakeSurface::new("T")));
    }
    h.state
        .core
        .report_progress(id, "T", progress, std::time::Instant::now());
    h.settle(cx);
}

#[gpui_kit::test]
fn a_progress_report_draws_a_thin_bar_under_the_name_and_keeps_the_rows_height(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    let plain = row_bounds(&h, srv, cx);
    assert!(cx.debug_bounds("session-progress").is_none());
    put_progress(&mut h, srv, Some(progress(ProgressState::Pause, Some(50))), cx);
    let bar = bounds(cx, "session-progress");
    let fill = bounds(cx, "session-progress-fill");
    assert_eq!(row_bounds(&h, srv, cx), plain);
    assert_eq!(bar.size.height, px(progress::HEIGHT));
    assert!(
        bar.origin.y > plain.center().y && bar.bottom() <= plain.bottom(),
        "{bar:?} in {plain:?}"
    );
    assert_eq!(fill.origin.x, bar.origin.x);
    assert!(
        (fill.size.width - bar.size.width / 2.).abs() <= px(1.),
        "{fill:?} of {bar:?}"
    );

    put_info(&mut h, srv, Some("running"));
    h.settle(cx);
    let lower = bounds(cx, "session-progress");
    let line = bounds(cx, "session-info");
    assert!(lower.origin.y > bar.origin.y && lower.bottom() <= row_bounds(&h, srv, cx).bottom());
    assert!(lower.origin.y >= line.center().y, "under the info line");

    put_progress(&mut h, srv, None, cx);
    assert!(cx.debug_bounds("session-progress").is_none());
}

#[gpui_kit::test]
fn an_indeterminate_bar_slides_and_stands_still_while_the_desktop_reduces_motion(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    cx.update(|_, cx| cx.set_global(crate::status_glyph::Motion { animations: true }));
    put_progress(&mut h, srv, Some(progress(ProgressState::Indeterminate, None)), cx);
    assert!(cx.debug_bounds("session-progress-sliding").is_some());
    let redraws = counted(&h.view, cx);
    for _ in 0..20 {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
    }
    assert_eq!(redraws.get(), 0, "the slide draws the sidebar again");
    assert!(cx.update(|window, _| window.scene_animates()), "the segment moves");
    cx.update(|window, cx| {
        cx.set_global(crate::status_glyph::Motion { animations: false });
        window.refresh();
    });
    h.view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(cx.debug_bounds("session-progress-sliding").is_none());
    assert!(!cx.update(|window, _| window.scene_animates()));
    let (bar, still) = (bounds(cx, "session-progress"), bounds(cx, "session-progress-still"));
    assert!(
        (still.center().x - bar.center().x).abs() <= px(1.),
        "{still:?} in {bar:?}"
    );
}

#[gpui_kit::test]
fn hiding_the_session_progress_element_removes_the_bar_alone(cx: &mut TestAppContext) {
    use ngterm_core::persist::settings::InterfaceElement;
    use ngterm_core::settings_model::{InterfaceChange, SettingsChange};
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    put_progress(&mut h, srv, Some(progress(ProgressState::Set, Some(42))), cx);
    for visible in [false, true] {
        h.state
            .core
            .change_settings(SettingsChange::Interface(InterfaceChange::ElementVisible {
                element: InterfaceElement::SessionProgress,
                visible,
            }));
        h.settle(cx);
        assert_eq!(cx.debug_bounds("session-progress").is_some(), visible);
        assert_eq!(h.store().session(srv).unwrap().progress_reports().len(), 1);
    }
}

#[gpui_kit::test]
fn a_report_while_a_rename_is_open_keeps_the_edit(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    begin_rename(&h, cx, srv);
    h.settle(cx);
    cx.simulate_input("build");
    put_progress(&mut h, srv, Some(progress(ProgressState::Set, Some(42))), cx);
    assert_eq!(editing(&h, cx), (Some(srv), Some("build".to_owned())));
}

/// Names the session "srv" `name` in a sidebar as wide as it goes; the lines that the text system then shaped.
fn shaped_for_name(h: &mut Harness, text: &ShapedFonts, name: &str, cx: &mut VisualTestContext) -> Vec<String> {
    let srv = h.id_of("srv", cx);
    h.store_mut().set_sidebar_width(ngterm_core::model::SIDEBAR_WIDTH_MAX);
    h.settle(cx);
    text.lines();
    h.store_mut().rename_session(srv, name);
    h.settle(cx);
    text.lines()
}

/// A name far longer than the row is shaped only as far as the row shows it, also while a search matches its end; the
/// tooltip and assistive technology still get all of it.
#[test]
fn a_very_long_name_is_shaped_in_part_and_stays_whole_for_the_tooltip_and_assistive_technology() {
    let text = Arc::new(ShapedFonts::default());
    let mut cx = TestAppContext::build_with_text_system(gpui_kit::TestDispatcher::new(0), None, text.clone());
    let (mut h, cx) = harness(&mut cx, library().0, AppSettings::default());
    let name = format!("{}needle", "漢".repeat(1000));
    let mut lines = shaped_for_name(&mut h, &text, &name, cx);
    h.search("needle", cx);
    assert_eq!(h.names(cx), ["w:workspace 1".to_owned(), format!("s:{name}*")]);
    lines.extend(text.lines());
    assert!(lines.iter().any(|line| line.starts_with("漢") && line.ends_with('…')));
    let longest = lines.iter().map(|line| line.chars().count()).max();
    assert!(longest < Some(100), "a line of {longest:?} characters was shaped");

    let row: &'static str = Box::leak(format!("name:{name}").into_boxed_str());
    let at = bounds(cx, row).center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert!(text.lines().contains(&name), "the tooltip shows the whole name");

    cx.activate_a11y();
    let tree = cx.a11y_tree_update().expect("the window sent its accessibility tree");
    assert!(
        tree.nodes
            .iter()
            .any(|(_, node)| node.author_id() == Some("session-row") && node.label() == Some(name.as_str())),
        "the row keeps its whole name"
    );
}

#[test]
fn a_long_name_that_fits_only_with_its_letters_joined_is_drawn_whole() {
    let text = Arc::new(ShapedFonts::default());
    let mut cx = TestAppContext::build_with_text_system(gpui_kit::TestDispatcher::new(0), None, text.clone());
    let (mut h, cx) = harness(&mut cx, library().0, AppSettings::default());
    let name = "\u{633}".repeat(130);
    assert!(shaped_for_name(&mut h, &text, &name, cx).contains(&name));
}

#[test]
fn a_shown_report_joins_the_names_tooltip() {
    let mut row = session_row(Uuid::new_v4(), false);
    row.label = "api".to_owned();
    row.progress = Some(ShownProgress {
        pane: ngterm_core::zoom::ZoomSurface::Primary,
        progress: progress(ProgressState::Set, Some(42)),
    });
    assert_eq!(view::name_tooltip(&row, false).as_deref(), Some("left: 42%"));
    assert_eq!(view::name_tooltip(&row, true).as_deref(), Some("api\nleft: 42%"));
}

#[test]
fn hidden_remote_icon_moves_only_its_connection_notice_to_the_name() {
    let mut row = session_row(Uuid::new_v4(), false);
    row.label = "api".to_owned();
    for (icon_visible, truncated, notice, expected) in [
        (true, false, Some("Lost connection"), None),
        (true, true, Some("Lost connection"), Some("api")),
        (false, false, Some("Lost connection"), Some("Lost connection")),
        (false, true, Some("Lost connection"), Some("api\nLost connection")),
        // Reconnecting clears the notice for both visible and hidden icons.
        (true, false, None, None),
        (true, true, None, Some("api")),
        (false, false, None, None),
        (false, true, None, Some("api")),
    ] {
        row.icon_visible = icon_visible;
        row.icon_tooltip = notice.map(str::to_owned);
        assert_eq!(
            view::name_tooltip(&row, truncated).as_deref(),
            expected,
            "icon_visible={icon_visible}, truncated={truncated}, notice={notice:?}"
        );
    }
}

// MARK: - the row menus' items

fn perform(h: &mut Harness, cx: &mut VisualTestContext, action: MenuAction) {
    let view = h.view.clone();
    cx.update(|window, cx| view.update(cx, |sidebar, cx| sidebar.perform(action, window, cx)));
    h.settle(cx);
}

fn session_count(h: &Harness) -> usize {
    h.store().sessions().count()
}

fn assert_workspace_session_ids(h: &Harness, workspace: Uuid, expected: &[Uuid]) {
    let actual = h
        .store()
        .workspace(workspace)
        .unwrap()
        .sessions
        .iter()
        .map(ngterm_core::model::Session::id)
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
}

fn front_alert(cx: &mut VisualTestContext) -> Option<(String, String)> {
    cx.update(|window, cx| {
        crate::modal::front_alert(window.window_handle(), cx).map(|alert| {
            let spec = alert.read(cx).spec();
            (spec.heading.clone(), spec.body.clone())
        })
    })
}

fn choose_workspace_close(h: &mut Harness, cx: &mut VisualTestContext, srv: Uuid, child_index: usize) {
    let entries = h.view.read_with(cx, |sidebar, _| sidebar.menu_entries(srv));
    let position = entries
        .iter()
        .filter(|entry| {
            matches!(entry, MenuEntry::Item(item) if item.enabled) || matches!(entry, MenuEntry::Submenu { .. })
        })
        .position(|entry| matches!(entry, MenuEntry::Submenu { label, .. } if label == "Close Sessions"))
        .expect("the row has a Close Sessions submenu");
    right_click(cx, "row:srv");
    cx.simulate_keystrokes(&format!("{}right", "down ".repeat(position + 1)));
    cx.run_until_parked();
    // Right already selects the first enabled child.
    cx.simulate_keystrokes(&format!("{}enter", "down ".repeat(child_index)));
    h.settle(cx);
}

fn confirm_workspace_close(h: &mut Harness, cx: &mut VisualTestContext, srv: Uuid, child: usize, heading: &str) {
    choose_workspace_close(h, cx, srv, child);
    let (actual_heading, body) = front_alert(cx).expect("the submenu asks before closing");
    assert_eq!(actual_heading, heading);
    if child == 3 {
        assert!(
            body.contains("log"),
            "the parent close also names its companion: {body}"
        );
    }
    assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Close", cx)));
    h.settle(cx);
}

#[gpui_kit::test]
fn the_session_row_menu_closes_by_workspace_scope(cx: &mut TestAppContext) {
    let (mut library, srv, companions) = library_with_companions(&["log"]);
    let log = companions[0];
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let first = store.workspaces()[0].id();
    let u = store.workspaces()[0].sessions[0].id();
    let two = store.workspaces()[1].id();
    let var = store.workspaces()[1].sessions[0].id();
    let tmp = store.add_session(first, NewSession::at_cwd("/tmp")).unwrap();
    store.select_session(Some(var));
    let settings = AppSettings {
        confirm_close_session: Some(true),
        close_grace_undo_enabled: Some(true),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, library, settings);
    let initial = [u, srv, log, tmp];
    assert_workspace_session_ids(&h, first, &initial);
    assert_eq!(h.store().selected_session_id(), Some(var));

    let close_other_heading = "Close 3 Sessions?";
    choose_workspace_close(&mut h, cx, srv, 0);
    assert_eq!(
        front_alert(cx).map(|(heading, _)| heading).as_deref(),
        Some(close_other_heading)
    );
    assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Cancel", cx)));
    h.settle(cx);
    assert_workspace_session_ids(&h, first, &initial);
    assert_workspace_session_ids(&h, two, &[var]);

    h.store_mut().select_session(Some(var));
    h.settle(cx);

    for (child, heading, remaining) in [
        (0, close_other_heading, &[srv][..]),
        (1, "Close “u”?", &[srv, log, tmp]),
        (2, "Close 2 Sessions?", &[u, srv]),
        (3, "Close 3 Sessions?", &[]),
    ] {
        if child == 2 {
            h.search("srv", cx);
            assert!(cx.debug_bounds("row:tmp").is_none(), "search hides tmp");
        }
        confirm_workspace_close(&mut h, cx, srv, child, heading);
        assert_workspace_session_ids(&h, first, remaining);
        assert_workspace_session_ids(&h, two, &[var]);
        if child == 2 {
            h.search("", cx);
        }
        assert!(h.store_mut().undo_pending_close(None));
        h.settle(cx);
        assert_workspace_session_ids(&h, first, &initial);
        assert_eq!(h.store().session(log).unwrap().parent_id(), Some(srv));
    }
}

/// The session menu's items land in the model on the clicked row: status, copies, companions, moves, flags, closes.
#[gpui_kit::test]
fn the_session_menus_items_run_on_their_rows(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let (u, srv, var) = (h.id_of("u", cx), h.id_of("srv", cx), h.id_of("var", cx));
    let one = h.store().workspaces()[0].id();

    h.store_mut().set_agent_indicator(
        AgentIndicator {
            status: AgentStatus::Blocked,
            ..AgentIndicator::default()
        },
        srv,
    );
    h.settle(cx);
    perform(&mut h, cx, MenuAction::ClearStatus(vec![srv]));
    assert_eq!(
        h.store().session(srv).unwrap().agent_indicator.status,
        AgentStatus::Idle
    );

    perform(&mut h, cx, MenuAction::CopyName(Some("srv".to_owned())));
    let copied = |cx: &mut VisualTestContext| cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied(cx).as_deref(), Some("srv"));
    perform(&mut h, cx, MenuAction::CopyName(None));
    assert_eq!(
        copied(cx).as_deref(),
        Some("srv"),
        "a blank name leaves the clipboard alone"
    );

    let before = session_count(&h);
    perform(&mut h, cx, MenuAction::Duplicate(srv));
    assert_eq!(session_count(&h), before + 1);
    perform(&mut h, cx, MenuAction::NewCompanion(u));
    assert_eq!(h.store().companions(u).len(), 1);
    // a copy replays the terminal behind the row, which a model without terminals lacks
    perform(&mut h, cx, MenuAction::DuplicateAsCompanion(u));
    assert_eq!(h.store().companions(u).len(), 1);

    // a local row has no machine to open a session on
    let before = session_count(&h);
    perform(&mut h, cx, MenuAction::NewRemoteSession(u));
    assert_eq!(session_count(&h), before);

    perform(
        &mut h,
        cx,
        MenuAction::MoveTo {
            sessions: vec![var],
            workspace: one,
        },
    );
    assert_eq!(
        h.store()
            .workspace_for_session(var)
            .map(ngterm_core::model::Workspace::id),
        Some(one)
    );
    perform(&mut h, cx, MenuAction::ToggleFlags(vec![var]));
    assert!(h.store().session(var).unwrap().flagged);

    // without the confirmation setting, Close closes at once
    perform(&mut h, cx, MenuAction::Close(vec![var]));
    assert!(h.store().session(var).is_none());
    assert_eq!(front_alert(cx), None);

    perform(&mut h, cx, MenuAction::Rename(srv));
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), Some(srv));

    perform(&mut h, cx, MenuAction::ConvertToCompanion(srv));
    let fresh = h.store().session(srv).unwrap().parent_id().expect("a fresh parent");
    assert_eq!(h.store().session(fresh).unwrap().parent_id(), None);
    assert_eq!(h.store().selected_session_id(), Some(srv));
}

/// Upstream's Move Under item: the companion joins the picked parent's group.
#[gpui_kit::test]
fn move_under_puts_the_companion_under_the_picked_parent(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let (u, srv) = (h.id_of("u", cx), h.id_of("srv", cx));
    perform(&mut h, cx, MenuAction::NewCompanion(u));
    let companion = h.store().companions(u)[0].id();

    perform(
        &mut h,
        cx,
        MenuAction::MoveUnder {
            session: companion,
            parent: srv,
        },
    );
    assert_eq!(h.store().session(companion).unwrap().parent_id(), Some(srv));
    assert!(h.store().companions(u).is_empty());
}

/// Upstream's Move to on a companion row: the companion becomes a top-level session of the picked workspace, last.
#[gpui_kit::test]
fn move_to_on_a_companion_makes_it_top_level_in_the_picked_workspace(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let (u, two) = (h.id_of("u", cx), h.id_of("two", cx));
    perform(&mut h, cx, MenuAction::NewCompanion(u));
    let companion = h.store().companions(u)[0].id();

    perform(
        &mut h,
        cx,
        MenuAction::Promote {
            session: companion,
            workspace: two,
        },
    );
    assert_eq!(h.store().session(companion).unwrap().parent_id(), None);
    let last = h
        .store()
        .workspace(two)
        .unwrap()
        .sessions
        .last()
        .map(ngterm_core::model::Session::id);
    assert_eq!(last, Some(companion));
    assert!(h.store().companions(u).is_empty());
}

/// The workspace menu's items: a session in it, the focus set, flag all, and Delete Workspace confirmed while it holds
/// sessions (upstream's `confirmDelete`), at once when empty.
#[gpui_kit::test]
fn the_workspace_menus_items_run_on_their_workspace(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let one = h.store().workspaces()[0].id();
    let two = h.id_of("two", cx);
    let entries = h.view.read_with(cx, |sidebar, _| sidebar.menu_entries(two));
    assert!(
        entries
            .iter()
            .any(|entry| matches!(entry, MenuEntry::Item(item) if item.label == "Delete Workspace")),
        "a workspace row's menu"
    );
    assert!(
        h.view
            .read_with(cx, |sidebar, _| sidebar.menu_entries(Uuid::new_v4()))
            .is_empty(),
        "no row, no menu"
    );

    perform(&mut h, cx, MenuAction::NewSession(two));
    assert_eq!(h.store().workspace(two).unwrap().sessions.len(), 2);
    perform(&mut h, cx, MenuAction::ToggleFocus(two));
    assert!(h.store().focus().ids().contains(&two));
    perform(
        &mut h,
        cx,
        MenuAction::FocusMembership {
            workspace: one,
            member: true,
        },
    );
    assert!(h.store().focus().ids().contains(&one));
    perform(&mut h, cx, MenuAction::ToggleWorkspaceFlags(two));
    assert!(
        h.store()
            .workspace(two)
            .unwrap()
            .sessions
            .iter()
            .all(|session| session.flagged)
    );

    perform(&mut h, cx, MenuAction::DeleteWorkspace(two));
    assert_eq!(
        front_alert(cx),
        Some((
            "Delete “two”?".to_owned(),
            "This closes 2 sessions after a short undo window.".to_owned()
        ))
    );
    assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Cancel", cx)));
    h.settle(cx);
    assert!(h.store().workspace(two).is_some(), "cancelled");

    let empty = h.store_mut().add_workspace("empty");
    h.settle(cx);
    perform(&mut h, cx, MenuAction::DeleteWorkspace(empty));
    assert_eq!(front_alert(cx), None, "an empty workspace goes unasked");
    assert!(h.store().workspace(empty).is_none());
    let workspaces = h.store().workspaces().len();
    perform(&mut h, cx, MenuAction::DeleteWorkspace(Uuid::new_v4()));
    assert_eq!(
        h.store().workspaces().len(),
        workspaces,
        "an unknown workspace deletes nothing"
    );
}

/// End Session on a remote row is always confirmed, naming the machine; a local row asks nothing.
#[gpui_kit::test]
fn ending_a_remote_session_asks_first_and_a_cancel_keeps_it(cx: &mut TestAppContext) {
    let (mut library, window) = library();
    let store = library.store_mut(window).unwrap();
    let two = store.workspaces()[1].id();
    let api = store
        .add_session(
            two,
            NewSession {
                remote_host: Some("buildbox".to_owned()),
                name: Some("api".to_owned()),
                ..NewSession::at_cwd("/srv")
            },
        )
        .unwrap();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let u = h.id_of("u", cx);
    perform(&mut h, cx, MenuAction::EndRemoteSession(u));
    assert_eq!(front_alert(cx), None, "a local row ends nothing remote");
    perform(&mut h, cx, MenuAction::EndRemoteSession(api));
    assert_eq!(
        front_alert(cx),
        Some((
            "End “api” on buildbox?".to_owned(),
            "Every program running in it stops on buildbox, and so do any companions it has there.".to_owned()
        ))
    );
    assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Cancel", cx)));
    h.settle(cx);
    assert!(h.store().session(api).is_some());
}

// MARK: - the footer

#[gpui_kit::test]
fn the_footers_new_workspace_and_focus_filter_run(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let workspaces = h.store().workspaces().len();
    let at = bounds(cx, "new-workspace").center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.store().workspaces().len(), workspaces + 1);

    let two = h.id_of("two", cx);
    perform(&mut h, cx, MenuAction::ToggleFocus(two));
    assert!(h.store().focus().enabled(), "Focus applies the filter");
    assert_eq!(h.names(cx)[0], "w:two", "only the focused workspace shows");
    let at = bounds(cx, "focus-filter-toggle").center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert!(!h.store().focus().enabled(), "the toggle lifts the filter");
    assert_eq!(h.names(cx)[0], "w:workspace 1", "every workspace shows again");
}

// MARK: - clicks, renames and selection at their edges

#[gpui_kit::test]
fn a_ctrl_click_on_the_only_selected_row_empties_the_selection(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    let at = bounds(cx, "row:srv").center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.store().sidebar_selection_ids(), [srv]);
    let at = bounds(cx, "row:srv").center();
    cx.simulate_click(at, ctrl());
    h.settle(cx);
    assert!(h.store().sidebar_selection_ids().is_empty());
}

#[gpui_kit::test]
fn clicks_on_the_row_being_renamed_or_on_no_row_change_nothing(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let (u, srv) = (h.id_of("u", cx), h.id_of("srv", cx));
    h.view
        .update_in(cx, |sidebar, window, cx| sidebar.begin_rename(u, window, cx));
    h.settle(cx);
    h.view.update_in(cx, |sidebar, window, cx| {
        // a click inside the field selects nothing
        sidebar.row_clicked(u, 1, Modifiers::default(), window, cx);
        sidebar.row_clicked(Uuid::new_v4(), 1, Modifiers::default(), window, cx);
        // a plain session row has nothing to fold
        sidebar.toggle(srv, cx);
    });
    assert!(h.posted.0.lock().unwrap().is_empty(), "nothing asked of the model");
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), Some(u));
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 5);
}

fn begin_rename(h: &Harness, cx: &mut VisualTestContext, id: Uuid) {
    h.view
        .update_in(cx, |sidebar, window, cx| sidebar.begin_rename(id, window, cx));
}

fn editing(h: &Harness, cx: &mut VisualTestContext) -> (Option<Uuid>, Option<String>) {
    h.view
        .read_with(cx, |sidebar, cx| (sidebar.editing(), sidebar.edited_text(cx)))
}

/// Upstream's `testStructuralChangeWaitsForRenameToFinish` (#924): a row added while a rename is open leaves the edit
/// and its typed text in place, and Enter still commits it.
#[gpui_kit::test]
fn a_row_added_while_a_rename_is_open_keeps_the_edit(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let (u, two) = (h.id_of("u", cx), h.id_of("two", cx));
    begin_rename(&h, cx, u);
    h.settle(cx);
    cx.simulate_input("build");
    let added = h.store_mut().add_session(two, NewSession::at_cwd("/opt")).unwrap();
    h.store_mut().rename_session(added, "added");
    h.settle(cx);
    assert_eq!(editing(&h, cx), (Some(u), Some("build".to_owned())));
    let names = h.names(cx);
    assert!(
        names.iter().any(|name| name.starts_with("s:added")),
        "the new row shows: {names:?}"
    );
    cx.simulate_keystrokes("enter");
    h.settle(cx);
    assert_eq!(h.store().session(u).unwrap().display_name(), "build");
}

/// Upstream's `FlaggedSidebarInPlaceEditTests` (#1135): a flag change and a close elsewhere in each flagged list leave
/// the open rename of another row in place, and Enter commits it.
#[gpui_kit::test]
fn a_rename_in_each_flagged_list_survives_a_flag_change_and_a_close(cx: &mut TestAppContext) {
    for layout in [
        FlaggedViewLayout::Flat,
        FlaggedViewLayout::Plain,
        FlaggedViewLayout::Tree,
    ] {
        let (mut library, window) = library();
        let store = library.store_mut(window).unwrap();
        let flagged: Vec<Uuid> = store.sessions().map(ngterm_core::model::Session::id).collect();
        for id in &flagged {
            store.set_flag(true, *id);
        }
        let last = store.add_session(store.workspaces()[0].id(), NewSession::at_cwd("/last"));
        store.set_sidebar_mode(SidebarMode::Flagged);
        let settings = AppSettings {
            flagged_view_layout: Some(layout.raw().to_owned()),
            ..AppSettings::default()
        };
        let mut app = cx.new_app();
        let (mut h, cx) = harness(&mut app, library, settings);
        let [u, srv, var] = flagged[..] else {
            panic!("the library's three sessions: {flagged:?}")
        };
        begin_rename(&h, cx, u);
        h.settle(cx);
        cx.simulate_input("build");
        h.store_mut().set_flag(false, srv);
        h.store_mut().set_flag(true, last.unwrap());
        h.store_mut().close_session(var);
        h.settle(cx);
        assert_eq!(
            editing(&h, cx),
            (Some(u), Some("build".to_owned())),
            "{layout:?}: the edit stays"
        );
        let sessions: Vec<String> = h.names(cx).into_iter().filter(|name| name.starts_with("s:")).collect();
        assert_eq!(
            sessions.len(),
            2,
            "{layout:?}: the renamed row and the new flag: {sessions:?}"
        );
        cx.simulate_keystrokes("enter");
        h.settle(cx);
        assert_eq!(h.store().session(u).unwrap().display_name(), "build", "{layout:?}");
        assert_eq!(editing(&h, cx), (None, None), "{layout:?}");
    }
}

/// Upstream's `testPromotedCompanionReloadsItsFlaggedRow` (#1135): a companion made a top-level session reads by its
/// own name in the flat list, and no more as a companion.
#[gpui_kit::test]
fn a_promoted_companions_flagged_row_no_longer_reads_as_a_companion(cx: &mut TestAppContext) {
    let (library, _, companions) = library_with_companions(&["log"]);
    let settings = AppSettings {
        flagged_view_layout: Some(FlaggedViewLayout::Flat.raw().to_owned()),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, library, settings);
    h.store_mut().set_flag(true, companions[0]);
    h.store_mut().set_sidebar_mode(SidebarMode::Flagged);
    h.settle(cx);
    cx.activate_a11y();
    let row = |cx: &mut VisualTestContext| {
        let tree = cx.a11y_tree_update().expect("the window sent its accessibility tree");
        let (_, node) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some("session-row"))
            .expect("the flagged row");
        (node.label().map(str::to_owned), node.value().map(str::to_owned))
    };
    assert_eq!(row(cx).0.as_deref(), Some("companion"));
    h.store_mut()
        .promote_companion(companions[0], ngterm_core::model::CompanionPromotion::AfterOwnGroup)
        .unwrap();
    h.settle(cx);
    let (label, value) = row(cx);
    assert!(
        label.is_some_and(|label| label.starts_with("log")),
        "named after itself"
    );
    assert_eq!(value, None);
}

/// Upstream's `testCollapsingTheRenamedRowsWorkspaceKeepsTheTypedName`: a fold that takes the renamed row away ends the
/// edit, renaming the row it began on.
#[gpui_kit::test]
fn folding_the_renamed_rows_workspace_ends_the_edit_with_the_typed_name(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let (u, first) = (h.id_of("u", cx), h.id_of("workspace 1", cx));
    begin_rename(&h, cx, u);
    h.settle(cx);
    cx.simulate_input("build");
    h.view.update(cx, |sidebar, cx| sidebar.toggle(first, cx));
    h.settle(cx);
    assert_eq!(editing(&h, cx), (None, None), "the fold ended the edit");
    assert_eq!(h.store().session(u).unwrap().display_name(), "build");
}

/// Upstream's `testDeletedRenamedSessionDoesNotRenameAnotherRow`: closing the renamed session ends the edit and
/// renames no row that takes its place.
#[gpui_kit::test]
fn closing_the_renamed_session_renames_no_other_row(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let (u, srv) = (h.id_of("u", cx), h.id_of("srv", cx));
    begin_rename(&h, cx, u);
    h.settle(cx);
    cx.simulate_input("other");
    h.store_mut().close_session(u);
    h.settle(cx);
    assert_eq!(editing(&h, cx), (None, None));
    assert!(h.store().session(u).is_none());
    assert_eq!(h.store().session(srv).unwrap().display_name(), "srv");
}

/// Upstream's `testRenamingAnotherRowCommitsTheOpenEdit` and `testARepeatRenameRequestKeepsTheOpenEdit`: a rename of
/// another row commits the open edit and opens its own; a repeat for the row being renamed keeps the edit as typed.
#[gpui_kit::test]
fn renaming_another_row_commits_the_open_edit_and_a_repeat_keeps_it(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let (u, two) = (h.id_of("u", cx), h.id_of("two", cx));
    begin_rename(&h, cx, u);
    h.settle(cx);
    cx.simulate_input("unfinished");
    begin_rename(&h, cx, u);
    h.settle(cx);
    assert_eq!(editing(&h, cx), (Some(u), Some("unfinished".to_owned())));
    assert_eq!(
        h.store().session(u).unwrap().display_name(),
        "u",
        "a repeat commits nothing"
    );

    begin_rename(&h, cx, two);
    h.settle(cx);
    assert_eq!(h.store().session(u).unwrap().display_name(), "unfinished");
    assert_eq!(editing(&h, cx), (Some(two), Some("two".to_owned())));
    assert!(
        h.view.update_in(cx, |sidebar, window, cx| {
            sidebar.keyboard_owner(cx).is_some_and(|focus| focus.is_focused(window))
        }),
        "the new field keeps the keyboard"
    );
    cx.simulate_input("ops");
    cx.simulate_keystrokes("enter");
    h.settle(cx);
    assert_eq!(h.store().workspace(two).unwrap().name, "ops");
}

/// Upstream's `SidebarRowIndentTests` for #954: the flat and plain flagged lists start the selection pill at the row's
/// edge, the row icon eight points inside it, while the tree keeps the pill's inset.
#[gpui_kit::test]
fn the_flat_flagged_lists_keep_the_row_icon_inside_a_pill_from_the_row_edge(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let srv = h.id_of("srv", cx);
    let tree_row = row_bounds(&h, srv, cx);
    let tree_pill = bounds(cx, "selection-pill");
    assert!(
        near(tree_pill.left(), tree_row.left() + px(look::PILL_INSET_X)),
        "the tree keeps its inset"
    );
    h.store_mut().set_flag(true, srv);
    h.store_mut().set_sidebar_mode(SidebarMode::Flagged);
    for layout in [FlaggedViewLayout::Flat, FlaggedViewLayout::Plain] {
        h.state
            .core
            .update_settings(|settings| settings.flagged_view_layout = Some(layout.raw().to_owned()));
        h.settle(cx);
        let row = row_bounds(&h, srv, cx);
        let pill = bounds(cx, "selection-pill");
        let icon = bounds(cx, "session-icon");
        assert!(
            near(pill.left(), row.left()),
            "{layout:?}: the pill starts at the edge: {pill:?} in {row:?}"
        );
        assert!(
            near(icon.left(), pill.left() + px(8.)),
            "{layout:?}: the icon {icon:?} in {pill:?}"
        );
        assert!(pill.right() >= icon.right(), "{layout:?}: the icon inside the pill");
    }
}

// MARK: - drags

/// In the flagged list a session dragged above another reorders the flagged order, not the workspaces.
#[gpui_kit::test]
fn a_flagged_row_reorders_the_flagged_list_by_drag(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let ids: Vec<Uuid> = ["u", "srv", "var"].iter().map(|label| h.id_of(label, cx)).collect();
    for id in &ids {
        h.store_mut().set_flag(true, *id);
    }
    h.store_mut().set_sidebar_mode(SidebarMode::Flagged);
    h.settle(cx);
    assert_eq!(
        h.names(cx),
        ["s:u : workspace 1", "s:srv : workspace 1*", "s:var : two"]
    );
    let first = bounds(cx, "row:u : workspace 1");
    let at = bounds(cx, "row:var : two").center();
    drag(cx, at, point(first.center().x, first.origin.y + px(2.)));
    h.settle(cx);
    assert_eq!(h.store().ordered_flagged_session_ids(), [ids[2], ids[0], ids[1]]);
    assert_eq!(h.names(cx)[0], "s:var : two");
}

fn file_drop(cx: &mut VisualTestContext, paths: Vec<std::path::PathBuf>, over: Point<Pixels>) {
    cx.simulate_event(gpui_kit::FileDropEvent::Entered {
        position: over,
        paths: ExternalPaths(paths.into()),
    });
    cx.simulate_event(gpui_kit::FileDropEvent::Pending { position: over });
    cx.simulate_event(gpui_kit::FileDropEvent::Submit { position: over });
}

/// The file manager's folders dropped on a workspace row open a session each there (upstream's directory drop);
/// files alone open nothing; past the import cap "Too Many Folders" says so and nothing opens.
#[gpui_kit::test]
fn dropped_folders_open_a_session_each_in_the_workspace_under_them(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let two = h.id_of("two", cx);
    let root = tempfile::tempdir().unwrap();
    let (a, b, file) = (
        root.path().join("a"),
        root.path().join("b"),
        root.path().join("notes.txt"),
    );
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    std::fs::write(&file, "x").unwrap();

    let over = bounds(cx, "row:two").center();
    file_drop(cx, vec![a.clone(), b.clone()], over);
    h.settle(cx);
    let cwds: Vec<String> = h
        .store()
        .workspace(two)
        .unwrap()
        .sessions
        .iter()
        .map(|session| session.focused_cwd().to_owned())
        .collect();
    assert_eq!(cwds.len(), 3, "{cwds:?}");
    for dir in [&a, &b] {
        assert!(
            cwds.contains(&dir.to_string_lossy().into_owned()),
            "{dir:?} in {cwds:?}"
        );
    }
    assert_eq!(
        h.view.read_with(cx, |sidebar, _| sidebar.drag.highlight),
        None,
        "the highlight goes"
    );

    let before = session_count(&h);
    let over = bounds(cx, "row:two").center();
    file_drop(cx, vec![file], over);
    h.settle(cx);
    assert_eq!(session_count(&h), before, "no folder, no session");

    let many = vec![a; ngterm_core::sidebar_drop::MAXIMUM_DIRECTORY_IMPORT_COUNT + 1];
    let over = bounds(cx, "row:two").center();
    file_drop(cx, many, over);
    h.settle(cx);
    assert_eq!(session_count(&h), before);
    assert_eq!(
        front_alert(cx),
        Some((
            "Too Many Folders".to_owned(),
            format!(
                "You can open up to {} folders at once.",
                ngterm_core::sidebar_drop::MAXIMUM_DIRECTORY_IMPORT_COUNT
            )
        ))
    );
}

/// [`library`] with a third workspace "three" holding "opt", "two" and "three" folded.
fn three_workspaces(cx: &mut TestAppContext) -> (Harness, &mut VisualTestContext) {
    let (mut library, window) = library();
    let store = library.store_mut(window).unwrap();
    let three = store.add_workspace("three");
    let opt = NewSession {
        select: false,
        ..NewSession::at_cwd("/opt")
    };
    store.add_session(three, opt).unwrap();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    for label in ["two", "three"] {
        let id = h.id_of(label, cx);
        h.view.update(cx, |sidebar, cx| sidebar.toggle(id, cx));
        h.settle(cx);
    }
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u", "s:srv*", "w:two", "w:three"]);
    (h, cx)
}

/// The rows follow a fold before the sync, which then finds nothing new: the fold itself asks for the frame.
#[gpui_kit::test]
fn a_fold_of_a_workspace_with_no_sessions_draws_its_chevron(cx: &mut TestAppContext) {
    let (mut library, window) = library();
    let empty = library.store_mut(window).unwrap().add_workspace("empty");
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let row = bounds(cx, "row:empty").center();
    for expanded in [false, true] {
        cx.simulate_click(row, Modifiers::default());
        h.settle(cx);
        let redraws = counted(&h.view, cx);
        cx.executor().advance_clock(DOUBLE_CLICK);
        h.settle(cx);
        assert_eq!(h.store().workspace(empty).unwrap().is_expanded, expanded);
        assert!(redraws.get() > 0, "expanded: {expanded}");
    }
}

/// A session drag hovering a folded workspace opens it; moving on to another one opens that and folds the first back,
/// and a release with no drop on the list folds the last back too.
#[gpui_kit::test]
fn a_second_spring_load_folds_the_first_back_and_an_unlanded_release_the_second(cx: &mut TestAppContext) {
    let (mut h, cx) = three_workspaces(cx);
    let from = bounds(cx, "row:u").center();
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(point(from.x, from.y + px(4.)), MouseButton::Left, Modifiers::default());
    let over = bounds(cx, "row:two").center();
    cx.simulate_mouse_move(over, MouseButton::Left, Modifiers::default());
    cx.executor().advance_clock(SPRING_DELAY);
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 6, "two opened");
    let over = bounds(cx, "row:three").center();
    cx.simulate_mouse_move(over, MouseButton::Left, Modifiers::default());
    cx.executor().advance_clock(SPRING_DELAY);
    h.settle(cx);
    assert_eq!(
        h.names(cx),
        ["w:workspace 1", "s:u", "s:srv*", "w:two", "w:three", "s:opt"],
        "three opened, two folded back"
    );
    // released past the window's sidebar with no move there first: no drop on the list
    cx.simulate_mouse_up(point(px(630.), px(470.)), MouseButton::Left, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 5, "three folded back");
}

/// A hover that leaves the folded workspace before the delay opens nothing.
#[gpui_kit::test]
fn a_hover_that_moves_on_before_the_delay_opens_nothing(cx: &mut TestAppContext) {
    let (mut h, cx) = three_workspaces(cx);
    let from = bounds(cx, "row:u").center();
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(point(from.x, from.y + px(4.)), MouseButton::Left, Modifiers::default());
    let over = bounds(cx, "row:two").center();
    cx.simulate_mouse_move(over, MouseButton::Left, Modifiers::default());
    let back = bounds(cx, "row:srv").center();
    cx.simulate_mouse_move(back, MouseButton::Left, Modifiers::default());
    cx.executor().advance_clock(SPRING_DELAY);
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 5, "nothing opened");
    cx.simulate_mouse_move(point(px(630.), px(470.)), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(point(px(630.), px(470.)), MouseButton::Left, Modifiers::default());
    h.settle(cx);
}

// MARK: - workspace chevrons (#909: upstream's `SidebarRowIndentTests`, `SidebarWorkspaceExpansionMenuTests`)

fn chevrons_hidden(hidden: bool) -> ngterm_core::settings_model::SettingsChange {
    element_hidden(
        ngterm_core::persist::settings::InterfaceElement::WorkspaceChevrons,
        hidden,
    )
}

fn element_hidden(
    element: ngterm_core::persist::settings::InterfaceElement,
    hidden: bool,
) -> ngterm_core::settings_model::SettingsChange {
    use ngterm_core::settings_model::{InterfaceChange, SettingsChange};
    SettingsChange::Interface(InterfaceChange::ElementVisible {
        element,
        visible: !hidden,
    })
}

/// Upstream's `testHiddenChevronsStartWorkspaceRowsAtTheEdgeOnEveryVersion` and
/// `testHiddenChevronsKeepACompanionParentsTriangleWholeAheadOfItsContent`, on the leads: a workspace row starts at the
/// edge, the nested rows shift left by its strip short of a disclosure, so a parent's disclosure fits whole ahead of
/// its glyph and a companion still indents one level past its parent, at both densities.
#[test]
fn hidden_chevrons_start_workspace_rows_at_the_edge_and_keep_a_parents_disclosure_whole() {
    use ngterm_core::persist::settings::SidebarDensity;
    use view::row_lead;
    let session = |group| {
        let mut row = session_row(Uuid::new_v4(), false);
        if let RowKind::Session { group: slot, .. } = &mut row.kind {
            *slot = group;
        }
        row
    };
    let mut workspace = session_row(Uuid::new_v4(), false);
    workspace.kind = RowKind::Workspace { expanded: true };
    let plain = session(RowGroup::Plain);
    let parent = session(RowGroup::Parent { expanded: true });
    let companion = session(RowGroup::Companion { nested: true });
    let mut flat = session(RowGroup::Plain);
    flat.kind = RowKind::Session {
        workspace: Uuid::nil(),
        nested: false,
        selected: false,
        group: RowGroup::Plain,
    };
    for density in [SidebarDensity::Default, SidebarDensity::Compact] {
        let shown = Look {
            density,
            ..Look::default()
        };
        let hidden = Look {
            chevrons: false,
            ..shown
        };
        // compared as points: clippy's float_cmp holds raw f32s to an epsilon, and these are exact sums
        let lead_of = |row: &SidebarRow, look: &Look| px(row_lead(row, look));
        let indent = px(shown.metrics().nested_indent);
        let edge = px(0.0);
        assert_eq!(
            lead_of(&workspace, &shown),
            indent,
            "{density:?}: the disclosure's strip"
        );
        assert_eq!(lead_of(&workspace, &hidden), edge, "{density:?}: at the edge");
        let flat_list = Look { flat: true, ..hidden };
        assert_eq!(
            lead_of(&flat, &flat_list),
            edge,
            "{density:?}: a flat row never had the strip"
        );
        let lead = lead_of(&parent, &hidden);
        assert_eq!(lead, lead_of(&plain, &hidden), "{density:?}: siblings line up");
        assert!(
            lead >= px(look::DISCLOSURE),
            "{density:?}: the parent's disclosure fits whole"
        );
        assert!(lead <= lead_of(&parent, &shown), "{density:?}: never further in");
        assert_eq!(
            lead_of(&companion, &hidden) - lead,
            indent,
            "{density:?}: one level past its parent"
        );
        // the shift is the same for every nested row, so the tree's own indent survives it
        assert_eq!(
            lead_of(&companion, &shown) - lead_of(&companion, &hidden),
            lead_of(&plain, &shown) - lead
        );
    }
    let settings = AppSettings {
        hidden_interface_elements: Some(vec!["workspaceChevrons".to_owned()]),
        ..AppSettings::default()
    };
    assert!(!Look::of(crate::chrome::default_colors(), &settings).chevrons);
    assert!(Look::default().chevrons);
}

/// A top-level row (upstream's root block, #1069) leaves its parent's disclosure room inside the pill: left of a
/// workspace's sessions with the chevrons shown at the default density, level with them while hidden, and its companion
/// one level in.
#[test]
fn a_top_level_row_leaves_its_disclosure_room_and_indents_its_companion_one_level() {
    use ngterm_core::persist::settings::SidebarDensity;
    use view::row_lead;
    let top_level = |group| {
        let mut row = session_row(Uuid::new_v4(), false);
        row.kind = RowKind::Session {
            workspace: Uuid::nil(),
            nested: false,
            selected: false,
            group,
        };
        row
    };
    let named = session_row(Uuid::new_v4(), false);
    let (plain, companion) = (
        top_level(RowGroup::Plain),
        top_level(RowGroup::Companion { nested: true }),
    );
    for density in [SidebarDensity::Default, SidebarDensity::Compact] {
        let shown = Look {
            density,
            ..Look::default()
        };
        let hidden = Look {
            chevrons: false,
            ..shown
        };
        let lead_of = |row: &SidebarRow, look: &Look| px(row_lead(row, look));
        let indent = px(shown.metrics().nested_indent);
        assert_eq!(lead_of(&plain, &shown), px(look::DISCLOSURE), "{density:?}");
        // the compact step is a disclosure wide, so only the default density has room to set the rows apart
        if density == SidebarDensity::Default {
            assert!(lead_of(&plain, &shown) < lead_of(&named, &shown), "unindented");
        }
        assert_eq!(lead_of(&plain, &hidden), lead_of(&named, &hidden), "{density:?}");
        for look in [&shown, &hidden] {
            assert_eq!(lead_of(&companion, look) - lead_of(&plain, look), indent, "{density:?}");
        }
    }
}

/// [`library`] with the top-level session "top" selected and its workspaces folded, so its icon is the only session
/// icon.
fn library_with_a_top_level_session() -> (WindowLibrary, Uuid) {
    let (mut library, window) = library();
    let store = library.store_mut(window).unwrap();
    let root = store.root_workspace_id().unwrap();
    let top = store.add_session(root, NewSession::at_cwd("/top")).unwrap();
    store.rename_session(top, "top");
    let named: Vec<Uuid> = store
        .workspaces()
        .iter()
        .map(ngterm_core::model::Workspace::id)
        .filter(|id| *id != root)
        .collect();
    for id in named {
        store.set_workspace_expanded(id, false);
    }
    store.select_session(Some(top));
    (library, top)
}

/// [`library_with_a_top_level_session`] with the companion "log" under "top".
fn library_with_a_top_level_parent() -> (WindowLibrary, Uuid) {
    let (mut library, top) = library_with_a_top_level_session();
    let window = library.active_window_id().unwrap();
    let options = ngterm_core::model::CompanionOptions {
        name: Some("log".to_owned()),
        select: false,
        ..ngterm_core::model::CompanionOptions::default()
    };
    let store = library.store_mut(window).unwrap();
    store.add_companion(top, options, "/home/u").unwrap();
    (library, top)
}

/// Upstream's `SidebarRowIndentTests` for #1178: while a workspace glyph is hidden, a top-level session's icon sits
/// under the first glyph a workspace row still shows, and its selection pill starts ahead of that icon.
#[gpui_kit::test]
fn a_top_level_session_lines_up_with_the_first_visible_glyph_of_a_workspace_row(cx: &mut TestAppContext) {
    use ngterm_core::persist::settings::{InterfaceElement, SidebarDensity};
    let (library, top) = library_with_a_top_level_session();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let two = h.id_of("two", cx);
    let disclosure: &'static str = Box::leak(format!("disclosure:{two}").into_boxed_str());
    for density in [SidebarDensity::Default, SidebarDensity::Compact] {
        h.state
            .core
            .update_settings(|settings| settings.sidebar_density = Some(density.raw().to_owned()));
        for (chevrons, icons, first) in [
            (true, false, disclosure),
            (false, true, "workspace-icon"),
            (false, false, "name:two"),
        ] {
            let hide = |element, visible: bool| element_hidden(element, !visible);
            h.state
                .core
                .change_settings(hide(InterfaceElement::WorkspaceChevrons, chevrons));
            h.state
                .core
                .change_settings(hide(InterfaceElement::WorkspaceIcons, icons));
            h.settle(cx);
            let case = format!("{density:?}, chevrons {chevrons}, icons {icons}");
            let icon = bounds(cx, "session-icon");
            assert!(near(icon.left(), bounds(cx, first).left()), "{case}: {icon:?}");
            let (row, pill) = (row_bounds(&h, top, cx), bounds(cx, "selection-pill"));
            assert!(near(pill.left(), icon.left() - px(6.)), "{case}: {pill:?} at {icon:?}");
            assert!(pill.left() > row.left() && pill.right() < row.right(), "{case}: whole");
        }
        for element in [InterfaceElement::WorkspaceChevrons, InterfaceElement::WorkspaceIcons] {
            h.state.core.change_settings(element_hidden(element, false));
        }
        h.settle(cx);
        let (icon, pill) = (bounds(cx, "session-icon"), bounds(cx, "selection-pill"));
        assert!(
            near(icon.left() - bounds(cx, disclosure).left(), px(look::DISCLOSURE)),
            "{density:?}: both glyphs shown keep the room of a parent's triangle"
        );
        assert!(near(
            pill.left(),
            row_bounds(&h, top, cx).left() + px(look::PILL_INSET_X)
        ));
    }
}

/// Upstream's `isAlignedTopLevelLeaf`: a top-level parent keeps its triangle whole in its pill, and its siblings stay
/// in its column, so none of them reads as its parent.
#[gpui_kit::test]
fn a_top_level_parent_keeps_the_top_level_column_while_a_glyph_is_hidden(cx: &mut TestAppContext) {
    use ngterm_core::persist::settings::InterfaceElement;
    let (mut library, top) = library_with_a_top_level_parent();
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let root = store.root_workspace_id().unwrap();
    let leaf = store.add_session(root, NewSession::at_cwd("/leaf")).unwrap();
    store.rename_session(leaf, "leaf");
    store.select_session(Some(top));
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let triangle: &'static str = Box::leak(format!("disclosure:{top}").into_boxed_str());
    for element in [InterfaceElement::WorkspaceChevrons, InterfaceElement::WorkspaceIcons] {
        h.state.core.change_settings(element_hidden(element, true));
        h.settle(cx);
        let (triangle, pill) = (bounds(cx, triangle), bounds(cx, "selection-pill"));
        assert!(pill.left() < triangle.left(), "{element:?}: {triangle:?} in {pill:?}");
        assert!(triangle.right() <= bounds(cx, "name:top").left(), "{element:?}");
        assert!(
            near(bounds(cx, "name:leaf").left(), bounds(cx, "name:top").left()),
            "{element:?}: siblings line up"
        );
        let column = bounds(cx, "name:top").left();
        h.search("log", cx);
        assert!(
            near(bounds(cx, "name:top").left(), column),
            "{element:?}: a search leaves the column in place"
        );
        assert!(
            bounds(cx, "companion-row").left() > column,
            "{element:?}: the match stays nested under its parent"
        );
        h.search("leaf", cx);
        assert!(cx.debug_bounds("name:top").is_none(), "{element:?}: the group is out");
        assert!(
            near(bounds(cx, "name:leaf").left(), column),
            "{element:?}: a search that hides the group leaves the column in place"
        );
        h.search("", cx);
        h.state.core.change_settings(element_hidden(element, false));
    }
}

/// The flagged tree nests no companion, so a flagged top-level parent has no triangle there and lines up with the
/// workspace rows.
#[gpui_kit::test]
fn a_flagged_top_level_parent_lines_up_with_the_first_visible_glyph_of_a_workspace_row(cx: &mut TestAppContext) {
    use ngterm_core::persist::settings::InterfaceElement;
    let (mut library, top) = library_with_a_top_level_parent();
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let var = store
        .sessions()
        .find(|session| session.display_name() == "var")
        .unwrap()
        .id();
    store.set_flags(true, &[top, var]);
    store.set_sidebar_mode(SidebarMode::Flagged);
    let settings = AppSettings {
        flagged_view_layout: Some(FlaggedViewLayout::Tree.raw().to_owned()),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, library, settings);
    let two = h.id_of("two", cx);
    let disclosure: &'static str = Box::leak(format!("disclosure:{two}").into_boxed_str());
    assert_eq!(
        h.names(cx),
        ["s:top*", "w:two"],
        "folded, so the only session icon is the top-level one"
    );
    for (element, first) in [
        (InterfaceElement::WorkspaceChevrons, "workspace-icon"),
        (InterfaceElement::WorkspaceIcons, disclosure),
    ] {
        h.state.core.change_settings(element_hidden(element, true));
        h.settle(cx);
        let (icon, glyph) = (bounds(cx, "session-icon"), bounds(cx, first));
        assert!(near(icon.left(), glyph.left()), "{element:?}: {icon:?} under {glyph:?}");
        h.state.core.change_settings(element_hidden(element, false));
    }
}

/// Upstream's `testTogglingChevronsOnAMountedSidebarReappliesTheLayoutBothWays`: hiding the chevrons drops every
/// workspace disclosure and moves the rows left, a parent's disclosure staying ahead of its glyph, and showing them
/// again restores the layout exactly; the row still folds by a click while the chevrons are hidden.
#[gpui_kit::test]
fn toggling_the_chevrons_on_a_mounted_sidebar_relays_the_rows_out_both_ways(cx: &mut TestAppContext) {
    let (library, srv, _) = library_with_companions(&["log"]);
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let two = h.id_of("two", cx);
    let workspace_disclosure: &'static str = Box::leak(format!("disclosure:{two}").into_boxed_str());
    let parent_disclosure: &'static str = Box::leak(format!("disclosure:{srv}").into_boxed_str());
    let layout = |cx: &mut VisualTestContext| {
        ["name:two", "name:var", "name:srv", "companion-row"].map(|selector| bounds(cx, selector).origin.x)
    };
    let pill_inset = |cx: &mut VisualTestContext| bounds(cx, "selection-pill").left() - bounds(cx, "row:srv").left();
    let shown = layout(cx);
    assert!(cx.debug_bounds(workspace_disclosure).is_some());
    assert!(near(pill_inset(cx), px(look::PILL_INSET_X)));

    h.state.core.change_settings(chevrons_hidden(true));
    h.settle(cx);
    assert!(cx.debug_bounds(workspace_disclosure).is_none(), "no workspace chevron");
    let hidden = layout(cx);
    let strip = px(look::Metrics::of(ngterm_core::persist::settings::SidebarDensity::Default).nested_indent);
    assert_eq!(shown[0] - hidden[0], strip, "the workspace row takes the strip");
    assert!(
        hidden[1] < shown[1] && hidden[1] > hidden[0],
        "a session moves left and stays nested"
    );
    let disclosure = bounds(cx, parent_disclosure);
    assert!(disclosure.right() <= bounds(cx, "name:srv").left());
    assert!(
        disclosure.left() >= bounds(cx, "row:srv").left() + px(look::CONTENT_INSET),
        "inside the row"
    );
    assert!(
        near(pill_inset(cx), px(look::EDGE_PILL_INSET_X)),
        "the pill of the nested parent keeps its room ahead of the triangle"
    );
    assert_eq!(
        hidden[3] - hidden[2],
        shown[3] - shown[2],
        "the companion keeps its level"
    );

    // a row click still folds it: the chevron and the row click are separate settings
    let at = bounds(cx, "row:two").center();
    cx.simulate_click(at, Modifiers::default());
    cx.executor().advance_clock(DOUBLE_CLICK);
    h.settle(cx);
    assert!(!h.store().workspace(two).unwrap().is_expanded);
    h.store_mut().set_workspace_expanded(two, true);
    h.settle(cx);

    h.state.core.change_settings(chevrons_hidden(false));
    h.settle(cx);
    assert_eq!(layout(cx), shown, "showing them restores the layout");
    assert!(cx.debug_bounds(workspace_disclosure).is_some());
}

/// Upstream's `SidebarWorkspaceExpansionMenuTests` and `testHiddenChevronsWithRowClickOffFoldThroughTheRowMenu`: the
/// row menu's Collapse Workspace folds the clicked workspace (not the active one) and persists, and Expand Workspace
/// opens it again, with the chevrons hidden and the whole-row click off.
#[gpui_kit::test]
fn the_workspace_row_menu_folds_the_clicked_workspace_with_chevrons_hidden_and_row_click_off(cx: &mut TestAppContext) {
    let (library, _) = library();
    let settings = AppSettings {
        hidden_interface_elements: Some(vec!["workspaceChevrons".to_owned()]),
        workspace_row_click_expands: Some(false),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, library, settings);
    let one = h.store().workspaces()[0].id();
    let two = h.id_of("two", cx);
    assert_eq!(
        h.store().current_workspace_id(),
        Some(one),
        "the active workspace is the other one"
    );
    // Rename, Copy Name, New Session, Open Directory…, then the fold
    let fold = "down down down down down enter";
    right_click(cx, "row:two");
    cx.simulate_keystrokes(fold);
    h.settle(cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u", "s:srv*", "w:two"]);
    assert!(!h.store().workspace(two).unwrap().is_expanded, "the fold persists");
    assert!(h.store().workspace(one).unwrap().is_expanded);
    let menu = h.view.read_with(cx, |sidebar, _| sidebar.menu_entries(two));
    assert!(menu.contains(&menu::MenuEntry::Item(menu::MenuItem {
        label: "Expand Workspace".to_owned(),
        action: menu::MenuAction::ToggleExpansion(two),
        enabled: true,
        checked: false,
        swatch: None,
    })));

    right_click(cx, "row:two");
    cx.simulate_keystrokes(fold);
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 5);
    assert!(h.store().workspace(two).unwrap().is_expanded);
}

/// A scope takes in rows the user may not see, so it asks with the close confirmation off, as Delete Workspace does.
#[gpui_kit::test]
fn a_bulk_close_asks_first_with_the_close_confirmation_off(cx: &mut TestAppContext) {
    let (library, srv, _) = library_with_companions(&["log"]);
    let settings = AppSettings {
        confirm_close_session: Some(false),
        close_grace_undo_enabled: Some(false),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, library, settings);
    let first = h.store().workspaces()[0].id();
    let before = session_count(&h);
    let other = MenuAction::CloseInWorkspace {
        clicked: srv,
        workspace: first,
        scope: menu::CloseScope::Other,
    };
    for (action, heading) in [
        (MenuAction::CloseWorkspaceSessions(first), "Close 2 Sessions?"),
        (other, "Close 2 Sessions?"),
    ] {
        perform(&mut h, cx, action);
        assert_eq!(front_alert(cx).map(|(heading, _)| heading).as_deref(), Some(heading));
        assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Cancel", cx)));
        h.settle(cx);
        assert_eq!(session_count(&h), before);
    }
    perform(&mut h, cx, MenuAction::CloseWorkspaceSessions(first));
    assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Close", cx)));
    h.settle(cx);
    assert_workspace_session_ids(&h, first, &[]);

    perform(&mut h, cx, MenuAction::CloseWorkspaceSessions(first));
    assert_eq!(front_alert(cx), None, "an empty workspace has nothing to ask about");
}

/// The flat flagged lists keep their own order across workspaces, so Above and Below are off there only.
#[gpui_kit::test]
fn the_flat_flagged_lists_offer_no_close_above_or_below(cx: &mut TestAppContext) {
    let (mut library, srv, _) = library_with_companions(&["log"]);
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let first = store.workspaces()[0].id();
    store.add_session(first, NewSession::at_cwd("/tmp")).unwrap();
    store.set_flag(true, srv);
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let enabled = |h: &Harness, cx: &mut VisualTestContext| {
        let entries = h.view.read_with(cx, |sidebar, _| sidebar.menu_entries(srv));
        entries
            .into_iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu { label, items } if label == "Close Sessions" => Some(items),
                _ => None,
            })
            .expect("the row has a Close Sessions submenu")
            .into_iter()
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) if item.enabled => Some(item.label),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let all = [
        "Close Other Sessions",
        "Close Sessions Above",
        "Close Sessions Below",
        "Close All Sessions",
    ];
    h.settle(cx);
    assert_eq!(enabled(&h, cx), all);
    h.store_mut().set_sidebar_mode(SidebarMode::Flagged);
    for (layout, expected) in [
        (FlaggedViewLayout::Flat, &[all[0], all[3]][..]),
        (FlaggedViewLayout::Plain, &[all[0], all[3]]),
        (FlaggedViewLayout::Tree, &all),
    ] {
        h.state
            .core
            .update_settings(|settings| settings.flagged_view_layout = Some(layout.raw().to_owned()));
        h.settle(cx);
        assert_eq!(enabled(&h, cx), expected, "{layout:?}");
    }
}

/// Whether each menu item in the tree the window last sent to assistive technology is disabled, by its label.
fn published_menu_items(cx: &mut VisualTestContext) -> HashMap<String, bool> {
    let tree = cx.a11y_tree_update().expect("the window sent its accessibility tree");
    tree.nodes
        .iter()
        .filter(|(_, node)| node.role() == gpui_kit::Role::MenuItem)
        .filter_map(|(_, node)| Some((node.label()?.to_owned(), node.is_disabled())))
        .collect()
}

/// A row menu's disabled item reads as disabled to assistive technology, as upstream's disabled `NSMenuItem` does,
/// and its enabled items as enabled.
#[gpui_kit::test]
fn a_row_menus_disabled_item_reads_as_disabled_to_assistive_technology(cx: &mut TestAppContext) {
    let (mut library, _) = library();
    let window = library.active_window_id().unwrap();
    library.store_mut(window).unwrap().add_workspace("empty");
    let (h, cx) = harness(cx, library, AppSettings::default());
    cx.activate_a11y();
    right_click(cx, "row:empty");
    assert!(menu_open(&h, cx));
    let items = published_menu_items(cx);
    for (label, disabled) in [
        ("New Session", false),
        ("Flag All Sessions", true),
        ("Close All Sessions", true),
        ("Delete Workspace", false),
    ] {
        assert_eq!(items.get(label), Some(&disabled), "{label}");
    }
}

#[gpui_kit::test]
fn the_workspace_row_menu_closes_only_its_sessions(cx: &mut TestAppContext) {
    let (library, srv, companions) = library_with_companions(&["log"]);
    let log = companions[0];
    let settings = AppSettings {
        confirm_close_session: Some(true),
        close_grace_undo_enabled: Some(true),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, library, settings);
    let first = h.store().workspaces()[0].id();
    let u = h.id_of("u", cx);
    let var = h.id_of("var", cx);
    let two = h.id_of("two", cx);
    h.store_mut().select_session(Some(var));
    h.settle(cx);

    right_click(cx, "row:workspace 1");
    cx.simulate_keystrokes("down down down down down enter");
    h.settle(cx);
    assert!(!h.store().workspace(first).unwrap().is_expanded);
    assert_eq!(h.store().selected_session_id(), Some(var));

    let close_all = "down down down down down down down down down down enter";
    right_click(cx, "row:workspace 1");
    cx.simulate_keystrokes(close_all);
    h.settle(cx);
    assert_eq!(
        front_alert(cx).map(|(heading, _)| heading).as_deref(),
        Some("Close 2 Sessions?")
    );
    assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Cancel", cx)));
    h.settle(cx);
    assert_workspace_session_ids(&h, first, &[u, srv, log]);

    right_click(cx, "row:workspace 1");
    cx.simulate_keystrokes(close_all);
    h.settle(cx);
    assert!(cx.update(|window, cx| crate::modal::answer_front_alert(window, "Close", cx)));
    h.settle(cx);
    assert_workspace_session_ids(&h, first, &[]);
    assert_eq!(h.store().workspace(two).unwrap().sessions[0].id(), var);
    assert_eq!(h.store().selected_session_id(), Some(var));
    let entries = h.view.read_with(cx, |sidebar, _| sidebar.menu_entries(first));
    assert!(entries.iter().any(|entry| {
        matches!(entry, MenuEntry::Item(item) if item.label == "Close All Sessions" && !item.enabled)
    }));

    assert!(h.store_mut().undo_pending_close(None));
    h.settle(cx);
    assert_workspace_session_ids(&h, first, &[u, srv, log]);
    assert_eq!(h.store().session(log).unwrap().parent_id(), Some(srv));
}

#[test]
fn a_profile_is_marked_fresh_only_where_sessions_are_restored_live() {
    use ngterm_core::shell_profiles::ShellProfile;
    let cmd = ShellProfile::new(
        "cmd",
        "Command Prompt",
        "C:/Windows/System32/cmd.exe".into(),
        &["/C", "exit"],
    );
    let bash = ShellProfile::new("git-bash", "Git Bash", "C:/Git/bin/bash.exe".into(), &["-l"]);
    assert_eq!(view::shell_profile_label(&cmd, true), "Command Prompt (fresh shell)");
    assert_eq!(view::shell_profile_label(&cmd, false), "Command Prompt");
    assert_eq!(view::shell_profile_label(&bash, true), "Git Bash");
    let mut settings = AppSettings {
        restore_mode: Some(ngterm_core::persist::RestoreMode::Live),
        ..AppSettings::default()
    };
    let mut library = WindowLibrary::new("/home/user");
    let window = library.new_window(None);
    let store = library.store(window).unwrap();
    assert!(SidebarContext::take(store, &settings, ngterm_core::model::TintParts::ICON).live_restore);
    settings.restore_mode = Some(ngterm_core::persist::RestoreMode::None);
    assert!(!SidebarContext::take(store, &settings, ngterm_core::model::TintParts::ICON).live_restore);
}

// MARK: - the session search (this build's own)

impl Harness {
    fn search(&mut self, query: &str, cx: &mut VisualTestContext) {
        self.store_mut().set_sidebar_search(query);
        self.settle(cx);
    }

    fn row_search(&self, label: &str, cx: &mut VisualTestContext) -> RowSearch {
        self.view.read_with(cx, |sidebar, _| {
            sidebar
                .rows()
                .iter()
                .find(|row| row.label == label)
                .map(|row| row.search.clone())
                .unwrap()
        })
    }
}

#[gpui_kit::test]
fn a_search_keeps_its_matches_under_their_workspaces_and_hides_the_rest(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    h.search("V", cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:srv*", "w:two", "s:var"]);
    assert_eq!(
        h.row_search("srv", cx),
        RowSearch {
            context: false,
            matched: Some(2..3),
            cursor: true,
        },
        "the first match is the cursor's"
    );
    assert_eq!(h.row_search("var", cx).matched, Some(0..1));
    assert!(!h.row_search("var", cx).cursor);

    h.search("var", cx);
    assert_eq!(h.names(cx), ["w:two", "s:var"], "a workspace with no match goes");
    h.search("", cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u", "s:srv*", "w:two", "s:var"]);
    assert_eq!(h.row_search("srv", cx), RowSearch::default());
}

#[gpui_kit::test]
fn a_search_opens_a_folded_workspace_and_its_rows_neither_fold_nor_drag(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    let two = h.id_of("two", cx);
    h.view.update(cx, |sidebar, cx| sidebar.toggle(two, cx));
    h.settle(cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u", "s:srv*", "w:two"]);
    h.search("ar", cx);
    assert_eq!(h.names(cx), ["w:two", "s:var"], "the folded workspace shows its match");
    let disclosure: &'static str = Box::leak(format!("disclosure:{two}").into_boxed_str());
    assert!(cx.debug_bounds(disclosure).is_none(), "nothing to fold");
    let row = bounds(cx, "row:two").center();
    cx.simulate_click(row, Modifiers::default());
    cx.executor().advance_clock(DOUBLE_CLICK * 2);
    h.settle(cx);
    assert_eq!(h.names(cx), ["w:two", "s:var"], "a click folds nothing");
    let searching = h.view.read_with(cx, |sidebar, _| sidebar.searching());
    assert!(searching);
    // a drag among the kept rows starts nothing, a session's or a workspace's
    h.search("r", cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:srv*", "w:two", "s:var"]);
    let (srv, var) = (bounds(cx, "row:srv"), bounds(cx, "row:var").center());
    drag(cx, var, point(srv.center().x, srv.origin.y + px(2.)));
    let (first, two) = (bounds(cx, "row:workspace 1"), bounds(cx, "row:two").center());
    drag(cx, two, point(first.center().x, first.origin.y + px(2.)));
    h.settle(cx);
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.drag.highlight), None);
    assert_eq!(h.store().workspaces()[0].name, "workspace 1");
    h.search("", cx);
    assert_eq!(
        h.names(cx),
        ["w:workspace 1", "s:u", "s:srv*", "w:two"],
        "the fold is back once the search ends, and no row moved"
    );
}

#[gpui_kit::test]
fn a_matching_companion_shows_under_its_dimmed_parent(cx: &mut TestAppContext) {
    let (library, srv, _) = library_with_companions(&["log", "tail"]);
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    assert!(h.store_mut().set_session_expanded(srv, false));
    h.settle(cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:u", "s:srv*", "w:two", "s:var"]);
    h.search("LOG", cx);
    assert_eq!(h.names(cx), ["w:workspace 1", "s:srv*", "s:log"]);
    assert!(h.row_search("srv", cx).context);
    assert_eq!(h.row_search("srv", cx).matched, None);
    let groups = h.view.read_with(cx, |sidebar, _| {
        sidebar.rows().iter().map(SidebarRow::group).collect::<Vec<_>>()
    });
    assert_eq!(
        groups,
        [RowGroup::Plain, RowGroup::Plain, RowGroup::Companion { nested: true }],
        "the parent shows no disclosure, its match nested under it"
    );
}

#[gpui_kit::test]
fn a_search_narrows_the_flat_flagged_list(cx: &mut TestAppContext) {
    let (mut library, window) = library();
    let store = library.store_mut(window).unwrap();
    let ids: Vec<Uuid> = store.sessions().map(ngterm_core::model::Session::id).collect();
    store.set_flags(true, &ids);
    store.set_sidebar_mode(SidebarMode::Flagged);
    let settings = AppSettings {
        flagged_view_layout: Some("flat".to_owned()),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, library, settings);
    h.search("r", cx);
    assert_eq!(h.names(cx), ["s:srv : workspace 1*", "s:var : two"]);
    h.search("two", cx);
    assert_eq!(
        h.names(cx),
        Vec::<String>::new(),
        "a workspace name alone matches nothing"
    );
    assert!(cx.debug_bounds("sidebar-search-empty").is_some());
}

/// A list label puts the parent's name before a companion's: the mark falls on the companion's own name, which the
/// search matched, in both list layouts.
#[gpui_kit::test]
fn a_flagged_lists_mark_falls_on_the_companions_own_name(cx: &mut TestAppContext) {
    for (layout, companion, parent) in [
        ("flat", "srv › srv-tests : workspace 1", "srv : workspace 1*"),
        ("plain", "srv › srv-tests", "srv*"),
    ] {
        let (mut library, _, _) = library_with_companions(&["srv-tests"]);
        let window = library.active_window_id().unwrap();
        let store = library.store_mut(window).unwrap();
        let ids: Vec<Uuid> = store.sessions().map(ngterm_core::model::Session::id).collect();
        store.set_flags(true, &ids);
        store.set_sidebar_mode(SidebarMode::Flagged);
        let settings = AppSettings {
            flagged_view_layout: Some(layout.to_owned()),
            ..AppSettings::default()
        };
        let (mut h, cx) = harness(cx, library, settings);
        h.search("SRV", cx);
        let names = h.names(cx);
        assert!(names.contains(&format!("s:{parent}")), "{layout}: {names:?}");
        assert!(names.contains(&format!("s:{companion}")), "{layout}: {names:?}");
        let at = "srv › ".len();
        assert_eq!(
            h.row_search(companion, cx).matched,
            Some(at..at + 3),
            "{layout}: not the parent's name"
        );
        assert_eq!(
            h.row_search(parent.trim_end_matches('*'), cx).matched,
            Some(0..3),
            "{layout}"
        );
    }
}

// MARK: - the remote close question

fn remote_question(terminate_blocked: bool) -> RemoteCloseQuestion {
    RemoteCloseQuestion {
        heading: "Close “a” on box?".to_owned(),
        body: "why".to_owned(),
        terminate_blocked,
    }
}

#[test]
fn the_remote_close_alert_defaults_to_detach_and_blocks_terminate_while_it_cannot_run() {
    let spec = detach_or_terminate_alert(&remote_question(false));
    assert_eq!(
        (spec.heading.as_str(), spec.body.as_str()),
        ("Close “a” on box?", "why")
    );
    let buttons: Vec<(&str, bool, bool, bool, bool)> = spec
        .buttons
        .iter()
        .map(|button| {
            let destructive = button.appearance == crate::modal::Appearance::Destructive;
            (
                button.label.as_ref(),
                button.default,
                button.cancel,
                destructive,
                button.enabled,
            )
        })
        .collect();
    assert_eq!(
        buttons,
        [
            ("Detach", true, false, false, true),
            ("Terminate", false, false, true, true),
            ("Cancel", false, true, false, true),
        ]
    );
    let blocked = detach_or_terminate_alert(&remote_question(true));
    assert!(!blocked.buttons[1].enabled);
    assert!(blocked.buttons[0].enabled && blocked.buttons[0].default);
}

#[test]
fn detach_runs_the_detach_terminate_the_close_and_cancel_nothing() {
    let id = Uuid::new_v4();
    let actions = || {
        (
            SidebarAction::DetachSessions(vec![id]),
            SidebarAction::CloseSessions(vec![id]),
        )
    };
    assert_eq!(
        remote_close_answer(0, actions()),
        Some(SidebarAction::DetachSessions(vec![id]))
    );
    assert_eq!(
        remote_close_answer(1, actions()),
        Some(SidebarAction::CloseSessions(vec![id]))
    );
    assert_eq!(remote_close_answer(2, actions()), None);
}

// MARK: - assistive technology

/// The node of the row named `name`: the label of a session or a workspace, the value of a companion.
fn is_row(node: &gpui_kit::accesskit::Node, name: &str) -> bool {
    matches!(node.author_id(), Some("session-row" | "workspace-row"))
        && (node.label() == Some(name) || node.value() == Some(name))
}

fn published_row(cx: &mut VisualTestContext, name: &str) -> Option<gpui_kit::accesskit::Node> {
    let tree = cx.a11y_tree_update().expect("the window sent its accessibility tree");
    let (_, node) = tree.nodes.iter().find(|(_, node)| is_row(node, name))?;
    Some(node.clone())
}

/// `action` of assistive technology on the row named `name`, and what the app makes of it.
fn ask_row(h: &mut Harness, cx: &mut VisualTestContext, name: &str, action: gpui_kit::accesskit::Action) {
    let tree = cx.a11y_tree_update().expect("the window sent its accessibility tree");
    let (target_node, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| is_row(node, name))
        .unwrap_or_else(|| panic!("{name} is in the accessibility tree"));
    cx.a11y_action(gpui_kit::accesskit::ActionRequest {
        action,
        target_tree: gpui_kit::accesskit::TreeId::ROOT,
        target_node: *target_node,
        data: None,
    });
    h.settle(cx);
}

fn press_row(h: &mut Harness, cx: &mut VisualTestContext, name: &str) {
    ask_row(h, cx, name, gpui_kit::accesskit::Action::Click);
}

fn set_row_click(h: &mut Harness, cx: &mut VisualTestContext, expands: bool) {
    h.state
        .core
        .update_settings(|settings| settings.workspace_row_click_expands = Some(expands));
    h.settle(cx);
}

#[gpui_kit::test]
fn a_press_of_assistive_technology_selects_only_the_session_or_the_companion(cx: &mut TestAppContext) {
    let (library, srv, companions) = library_with_companions(&["log"]);
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    cx.activate_a11y();
    let at = bounds(cx, "row:u").center();
    cx.simulate_click(at, ctrl());
    h.settle(cx);
    assert_eq!(h.store().sidebar_selection_ids().len(), 2, "two rows are selected");
    press_row(&mut h, cx, "srv");
    assert_eq!(h.store().sidebar_selection_ids(), [srv]);
    assert_eq!(h.store().selected_session_id(), Some(srv));
    press_row(&mut h, cx, "log");
    assert_eq!(h.store().selected_session_id(), Some(companions[0]));
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), None);
}

#[gpui_kit::test]
fn a_press_of_assistive_technology_folds_a_workspace_at_once(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    cx.activate_a11y();
    let two = h.id_of("two", cx);
    let open = |h: &Harness| h.store().workspace(two).unwrap().is_expanded;
    press_row(&mut h, cx, "two");
    assert!(!open(&h), "folded with no wait");
    press_row(&mut h, cx, "two");
    assert!(open(&h), "two presses are no double click");
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), None);
    cx.executor().advance_clock(DOUBLE_CLICK);
    h.settle(cx);
    assert!(open(&h), "nothing waits after the press");

    // the press takes the place of a click that still waits
    let at = bounds(cx, "row:two").center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    press_row(&mut h, cx, "two");
    cx.executor().advance_clock(DOUBLE_CLICK);
    h.settle(cx);
    assert!(!open(&h), "folded one time");
}

/// With the whole-row click off, or under a search, a click on a workspace row does nothing, so it announces no press.
#[gpui_kit::test]
fn a_workspace_row_announces_a_press_only_while_a_click_folds_it(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::Action;

    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    cx.activate_a11y();
    let pressable = |cx: &mut VisualTestContext, name: &str| {
        published_row(cx, name)
            .expect("the row is published")
            .supports_action(Action::Click)
    };
    assert!(pressable(cx, "two"));
    set_row_click(&mut h, cx, false);
    assert!(!pressable(cx, "two"));
    assert!(pressable(cx, "var"), "a session row has no such setting");
    press_row(&mut h, cx, "two");
    assert_eq!(h.names(cx).len(), 5, "nothing folds");

    set_row_click(&mut h, cx, true);
    h.search("var", cx);
    let two = published_row(cx, "two").expect("the search keeps the workspace of its match");
    assert!(!two.supports_action(Action::Click) && !two.supports_action(Action::Collapse));
    assert_eq!(two.is_expanded(), None, "there is nothing to fold");
}

/// The state that `AppKit` gives an outline's rows by itself. UIA takes a session row's press from its selected state,
/// and has no press for a workspace row but the request to open or fold it.
#[gpui_kit::test]
fn the_rows_tell_assistive_technology_what_is_selected_and_open(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::Action;

    let (library, _, _) = library_with_companions(&["log"]);
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    cx.activate_a11y();
    let state = |cx: &mut VisualTestContext, name: &str| {
        let row = published_row(cx, name).expect("the row is published");
        (row.is_selected(), row.is_expanded())
    };
    assert_eq!(state(cx, "srv"), (Some(true), Some(true)), "a selected parent");
    assert_eq!(state(cx, "u"), (Some(false), None));
    assert_eq!(state(cx, "log"), (Some(false), None));
    assert_eq!(state(cx, "two"), (None, Some(true)));

    // as the disclosure, whatever the setting for a click on the row
    set_row_click(&mut h, cx, false);
    ask_row(&mut h, cx, "two", Action::Collapse);
    assert_eq!(state(cx, "two"), (None, Some(false)));
    assert!(published_row(cx, "var").is_none(), "its session is folded away");
    ask_row(&mut h, cx, "two", Action::Collapse);
    assert_eq!(state(cx, "two"), (None, Some(false)), "it is folded already");
    ask_row(&mut h, cx, "two", Action::Expand);
    assert_eq!(state(cx, "two"), (None, Some(true)));
    ask_row(&mut h, cx, "srv", Action::Collapse);
    assert!(published_row(cx, "log").is_none(), "the companion is folded away");
}

/// The name has a listener of its own inside the row's: a second act would undo the first one here.
#[gpui_kit::test]
fn a_click_of_the_pointer_on_a_name_acts_one_time(cx: &mut TestAppContext) {
    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    cx.activate_a11y();
    let u = h.id_of("u", cx);
    let at = bounds(cx, "name:u").center();
    cx.simulate_click(at, ctrl());
    h.settle(cx);
    assert!(h.store().sidebar_selection_ids().contains(&u), "Ctrl added the row");
    let at = bounds(cx, "name:two").center();
    cx.simulate_click(at, Modifiers::default());
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 5, "nothing before the interval ends");
    cx.executor().advance_clock(DOUBLE_CLICK);
    h.settle(cx);
    assert_eq!(h.names(cx).len(), 4, "folded one time");
}

#[gpui_kit::test]
fn a_row_in_rename_takes_no_press_and_a_press_elsewhere_commits_it(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::Action;

    let (library, _) = library();
    let (mut h, cx) = harness(cx, library, AppSettings::default());
    cx.activate_a11y();
    let (u, two) = (h.id_of("u", cx), h.id_of("two", cx));
    begin_rename(&h, cx, u);
    h.settle(cx);
    assert!(published_row(cx, "u").is_none(), "the field stands for the row");
    cx.simulate_input("build");
    press_row(&mut h, cx, "var");
    assert_eq!(h.store().session(u).unwrap().display_name(), "build");
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), None);

    begin_rename(&h, cx, two);
    h.settle(cx);
    cx.simulate_input("ops");
    ask_row(&mut h, cx, "workspace 1", Action::Collapse);
    assert_eq!(h.store().workspace(two).unwrap().name, "ops");
    assert_eq!(h.view.read_with(cx, |sidebar, _| sidebar.editing()), None);
}
