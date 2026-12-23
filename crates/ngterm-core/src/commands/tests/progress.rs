//! The terminals' progress reports, ported from upstream's `PaneProgressTests`, `AppStoreProgressTests` and the clears
//! of `agtermApp+ProgressTests`: the timing, which report a row shows, and what ends one.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use ngterm_host::fakes::FakeSurface;
use ngterm_proto::{Args, Command};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Fixture, wire};
use crate::ProgressTimer;
use crate::html::{HtmlOverlay, HtmlPageFlags, HtmlSource};
use crate::hud::{HudPanelSize, HudSpec};
use crate::model::progress::{PaneProgress, ProgressState};
use crate::model::{AppStore, HudOpening, OverlayPane, OverlayProgram, Session, StatusPane};
use crate::zoom::ZoomSurface;

const LEFT: OverlayPane = OverlayPane::Left;
const RIGHT: OverlayPane = OverlayPane::Right;

fn set(percent: u8) -> Option<PaneProgress> {
    report(ProgressState::Set, Some(percent))
}

#[expect(clippy::unnecessary_wraps, reason = "what a frontend hands the core")]
fn report(state: ProgressState, percent: Option<u8>) -> Option<PaneProgress> {
    Some(PaneProgress { state, percent })
}

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

/// A fixture whose first session has terminals `L` and `R` in a shown split (the left focused) and a hidden scratch
/// `S`, on a clock the test moves.
struct Bars {
    fixture: Fixture,
    id: Uuid,
    now: Instant,
    /// The ticks [`Bars::advance`] holds for the core, by when they are due.
    ticks: BTreeMap<Instant, ProgressTimer>,
    /// The ticks [`Bars::advance`] ran.
    wakes: usize,
}

impl Bars {
    fn new() -> Self {
        let mut fixture = Fixture::new(1);
        let id = fixture.sessions[0];
        fixture.store_mut().unwrap().set_split_visibility(id, true, None);
        let mut bars = Self {
            fixture,
            id,
            now: Instant::now(),
            ticks: BTreeMap::new(),
            wakes: 0,
        };
        bars.focus(StatusPane::Left);
        for (pane, token) in [
            (StatusPane::Left, "L"),
            (StatusPane::Right, "R"),
            (StatusPane::Scratch, "S"),
        ] {
            bars.install(pane, token);
        }
        bars
    }

    fn store(&mut self) -> &mut AppStore {
        self.fixture.store_mut().unwrap()
    }

    fn session(&self) -> &Session {
        self.fixture.store().session(self.id).unwrap()
    }

    fn install(&mut self, pane: StatusPane, token: &str) {
        let id = self.id;
        self.store()
            .session_mut(id)
            .unwrap()
            .pane_slot_mut(pane)
            .replace(Box::new(FakeSurface::new(token)));
    }

    fn focus(&mut self, pane: StatusPane) {
        let id = self.id;
        self.store().session_mut(id).unwrap().split.focused = pane == StatusPane::Right;
    }

    fn report(&mut self, token: &str, progress: Option<PaneProgress>) -> bool {
        self.fixture.core.report_progress(self.id, token, progress, self.now)
    }

    /// Opens a program over the session (`None`) or a pane, its terminal up.
    fn open(&mut self, pane: Option<OverlayPane>) {
        let id = self.id;
        let program = OverlayProgram {
            command: "build".to_owned(),
            ..OverlayProgram::default()
        };
        let surface = Box::new(FakeSurface::new(""));
        let store = self.store();
        if let Some(pane) = pane {
            assert_eq!(store.open_pane_overlay(id, pane, program), Ok(()));
            let session = store.session_mut(id).unwrap();
            session.pane_overlays.slot_mut(pane).surface.replace(surface);
        } else {
            assert!(store.open_overlay(id, program));
            store.session_mut(id).unwrap().overlay.surface.replace(surface);
        }
    }

    fn open_page(&mut self, pane: Option<OverlayPane>, size: Option<i64>) {
        let id = self.id;
        let html = HtmlOverlay::new(
            HtmlSource::File {
                path: "/tmp/a.html".to_owned(),
                grant_root: None,
            },
            HtmlPageFlags::default(),
        );
        assert!(self.store().open_html_overlay(id, pane, html, size, None).is_ok());
    }

    fn generation(&self, pane: Option<OverlayPane>) -> u64 {
        match pane {
            None => self.session().overlay.generation,
            Some(pane) => self.session().pane_overlay(pane).unwrap().generation,
        }
    }

    fn report_overlay(&mut self, pane: Option<OverlayPane>, progress: Option<PaneProgress>) -> bool {
        let generation = self.generation(pane);
        self.fixture
            .core
            .report_overlay_progress(self.id, pane, generation, progress, self.now)
    }

    fn label(&self) -> Option<String> {
        self.session().shown_progress().map(|shown| shown.label())
    }

    /// The terminals that report, as the tree lists them.
    fn panes(&self) -> Vec<ZoomSurface> {
        self.session()
            .progress_reports()
            .iter()
            .map(|report| report.pane)
            .collect()
    }

    fn published(&self, pane: StatusPane) -> Option<PaneProgress> {
        self.session().pane_slot(pane).progress().published()
    }

    fn node(&mut self) -> Value {
        let tree = self.fixture.send(Command::Tree, None, Args::default()).result.unwrap();
        tree["tree"]["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|workspace| workspace["sessions"].as_array().unwrap())
            .find(|node| node["id"] == json!(wire(self.id)))
            .unwrap()
            .clone()
    }

    /// Moves the clock by `by`, running each tick the core asks for as it comes due; how many changed what is shown.
    fn advance(&mut self, by: Duration) -> usize {
        let end = self.now + by;
        let mut changes = 0;
        loop {
            if let Some(timer) = self.fixture.core.take_progress_timer(self.now) {
                self.ticks.insert(self.now + timer.delay, timer);
            }
            let Some(due) = self.ticks.first_entry().filter(|due| *due.key() <= end) else {
                break;
            };
            let (at, timer) = due.remove_entry();
            self.now = at;
            self.wakes += 1;
            changes += usize::from(self.fixture.core.fire_progress_tick(timer, at));
        }
        self.now = end;
        changes
    }
}

// MARK: - timing

#[test]
fn a_percent_inside_the_interval_waits_and_the_latest_one_goes_out() {
    let mut bars = Bars::new();
    assert!(bars.report("L", set(1)), "the first report publishes at once");
    bars.now += ms(20);
    assert!(!bars.report("L", set(2)));
    bars.now += ms(20);
    assert!(!bars.report("L", set(3)));
    assert_eq!(bars.published(StatusPane::Left), set(1));
    let timer = bars.fixture.core.take_progress_timer(bars.now).unwrap();
    assert_eq!(timer.delay, ms(60), "100 ms after the last publication");
    bars.now += timer.delay;
    assert!(bars.fixture.core.fire_progress_tick(timer, bars.now));
    assert_eq!(bars.published(StatusPane::Left), set(3), "without another report");
    bars.now += ms(100);
    assert!(bars.report("L", set(4)), "the interval passed");
}

#[test]
fn a_state_change_publishes_at_once_and_drops_the_queued_percent() {
    for next in [
        report(ProgressState::Pause, Some(60)),
        report(ProgressState::Indeterminate, None),
    ] {
        let mut bars = Bars::new();
        bars.report("L", set(1));
        bars.report("L", set(2));
        assert!(bars.report("L", next));
        assert_eq!(bars.published(StatusPane::Left), next);
        assert_eq!(bars.advance(ms(500)), 0, "nothing is queued");
        assert_eq!(bars.published(StatusPane::Left), next);
    }
}

#[test]
fn a_percent_equal_to_the_published_one_drops_the_queued_one() {
    let mut bars = Bars::new();
    bars.report("L", set(1));
    bars.report("L", set(2));
    assert!(!bars.report("L", set(1)));
    assert_eq!(bars.advance(ms(500)), 0);
    assert_eq!(bars.published(StatusPane::Left), set(1));
}

#[test]
fn a_report_ends_fifteen_seconds_after_the_last_one_an_unchanged_one_included() {
    let mut bars = Bars::new();
    bars.report("L", set(5));
    bars.advance(Duration::from_secs(10));
    assert!(!bars.report("L", set(5)), "unchanged, but it renews");
    assert_eq!(bars.advance(ms(14_999)), 0);
    assert_eq!(bars.published(StatusPane::Left), set(5));
    assert_eq!(bars.advance(ms(1)), 1);
    assert_eq!(bars.published(StatusPane::Left), None);
    assert_eq!(
        bars.fixture.core.take_progress_timer(bars.now),
        None,
        "nothing is left to time"
    );
}

#[test]
fn only_a_tick_due_before_the_scheduled_ones_is_added() {
    let mut bars = Bars::new();
    bars.report("L", set(1));
    let expiry = bars.fixture.core.take_progress_timer(bars.now).unwrap();
    assert_eq!(expiry.delay, Duration::from_secs(15));
    assert_eq!(
        bars.fixture.core.take_progress_timer(bars.now),
        None,
        "scheduled already"
    );
    bars.report("L", set(2));
    let flush = bars.fixture.core.take_progress_timer(bars.now).unwrap();
    assert_eq!(flush.delay, ms(100));
    bars.now += flush.delay;
    assert!(bars.fixture.core.fire_progress_tick(flush, bars.now));
    assert_eq!(
        bars.fixture.core.take_progress_timer(bars.now),
        None,
        "the first expiry tick is still to come"
    );
}

#[test]
fn a_fast_percent_wakes_the_loop_once_an_interval_and_leaves_one_tick_behind() {
    let mut bars = Bars::new();
    for step in 0..400_u16 {
        bars.report("L", set(u8::try_from(step % 100).unwrap()));
        bars.advance(ms(50));
    }
    assert!(bars.wakes <= 202, "{} wakes in 20 s", bars.wakes);
    bars.wakes = 0;
    assert!(bars.report("L", None));
    bars.advance(Duration::from_secs(20));
    assert!(bars.wakes <= 1, "{} wakes after the end", bars.wakes);
}

#[test]
fn a_removal_ends_the_report_and_its_queued_percent() {
    let mut bars = Bars::new();
    assert!(!bars.report("L", None), "nothing to remove");
    bars.report("L", set(1));
    bars.report("L", set(2));
    assert!(bars.report("L", None));
    assert_eq!(bars.advance(Duration::from_secs(20)), 0);
    assert_eq!(bars.label(), None);
}

// MARK: - the row and the tree

#[test]
fn the_row_names_the_state_of_the_focused_pane_alone() {
    let mut bars = Bars::new();
    bars.report("L", set(42));
    assert_eq!(bars.label().as_deref(), Some("left: 42%"));
    bars.focus(StatusPane::Right);
    assert_eq!(bars.label(), None, "no other pane's report stands in");
    for (progress, label) in [
        (report(ProgressState::Indeterminate, None), "right: in progress"),
        (report(ProgressState::Error, None), "right: error"),
        (report(ProgressState::Error, Some(7)), "right: error 7%"),
        (report(ProgressState::Pause, None), "right: paused"),
        (report(ProgressState::Pause, Some(60)), "right: paused 60%"),
    ] {
        bars.report("R", progress);
        bars.advance(ms(200));
        assert_eq!(bars.label().as_deref(), Some(label));
    }
}

#[test]
fn the_tree_lists_each_reporting_terminal_in_order_and_omits_an_empty_list() {
    let mut bars = Bars::new();
    assert!(bars.node().get("progress").is_none());
    bars.report("S", report(ProgressState::Indeterminate, None));
    bars.report("R", report(ProgressState::Pause, Some(60)));
    bars.report("L", set(42));
    bars.open(None);
    bars.report_overlay(None, report(ProgressState::Error, None));
    assert_eq!(
        bars.node()["progress"],
        json!([
            {"pane": "left", "state": "set", "percent": 42},
            {"pane": "right", "state": "pause", "percent": 60},
            {"pane": "scratch", "state": "indeterminate"},
            {"pane": "overlay", "state": "error"},
        ])
    );
}

#[test]
fn a_shown_scratch_owns_the_row_and_hiding_it_gives_the_row_back() {
    let mut bars = Bars::new();
    let id = bars.id;
    bars.report("L", set(10));
    bars.report("S", set(20));
    bars.store().toggle_scratch(id, true);
    assert_eq!(bars.label().as_deref(), Some("scratch: 20%"));
    bars.store().toggle_scratch(id, true);
    assert_eq!(bars.label().as_deref(), Some("left: 10%"));
}

#[test]
fn a_shown_overlay_that_reports_nothing_leaves_the_row_without_a_bar() {
    let mut bars = Bars::new();
    let id = bars.id;
    bars.report("L", set(10));
    bars.open(None);
    assert_eq!(bars.label(), None);
    bars.report_overlay(None, set(30));
    assert_eq!(bars.label().as_deref(), Some("overlay: 30%"));
    bars.store().set_overlays_hidden(id, None, true).unwrap();
    assert_eq!(bars.label().as_deref(), Some("left: 10%"));
}

#[test]
fn the_focused_panes_overlay_owns_the_row_until_the_scratch_covers_it() {
    let mut bars = Bars::new();
    let id = bars.id;
    bars.open(Some(LEFT));
    bars.open(Some(RIGHT));
    bars.report_overlay(Some(LEFT), set(1));
    bars.report_overlay(Some(RIGHT), set(2));
    assert_eq!(bars.label().as_deref(), Some("overlay-left: 1%"));
    bars.focus(StatusPane::Right);
    assert_eq!(bars.label().as_deref(), Some("overlay-right: 2%"));
    bars.report("S", set(3));
    bars.store().toggle_scratch(id, true);
    assert_eq!(bars.label().as_deref(), Some("scratch: 3%"));
    bars.open(None);
    bars.report_overlay(None, set(4));
    assert_eq!(bars.label().as_deref(), Some("overlay: 4%"));
}

#[test]
fn a_page_leaves_the_terminal_under_it_on_the_row() {
    for pane in [None, Some(LEFT)] {
        let mut bars = Bars::new();
        bars.report("L", set(10));
        bars.open_page(pane, None);
        assert_eq!(bars.label().as_deref(), Some("left: 10%"), "{pane:?}");
    }
    for (size, label) in [(Some(50), "scratch: 20%"), (None, "left: 10%")] {
        let mut bars = Bars::new();
        let id = bars.id;
        bars.report("L", set(10));
        bars.report("S", set(20));
        bars.store().toggle_scratch(id, true);
        bars.open_page(None, size);
        assert_eq!(bars.label().as_deref(), Some(label), "{size:?}");
    }
}

#[test]
fn a_hud_leaves_the_pane_on_the_row_and_reports_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut bars = Bars::new();
    let id = bars.id;
    bars.report("L", set(10));
    let opening = HudOpening {
        file: dir.path().join("hud"),
        size: HudPanelSize::new(40, 10),
        pane_identity: None,
        font_size: None,
    };
    assert!(bars.store().open_hud(id, HudSpec::new("deploying"), opening));
    assert!(!bars.report_overlay(None, set(90)));
    assert_eq!(bars.label().as_deref(), Some("left: 10%"));
}

// MARK: - the terminals move and go

#[test]
fn a_report_follows_its_terminal_across_a_swap() {
    let mut bars = Bars::new();
    let id = bars.id;
    bars.open(Some(LEFT));
    let generation = bars.generation(Some(LEFT));
    bars.report("L", set(10));
    bars.report_overlay(Some(LEFT), set(20));
    assert_eq!(bars.store().swap_panes(id), Ok(()));
    assert_eq!(bars.panes(), [ZoomSurface::Split, ZoomSurface::OverlayRight]);
    bars.now += ms(100);
    assert!(
        bars.fixture
            .core
            .report_overlay_progress(id, Some(LEFT), generation, set(21), bars.now),
        "found by its generation on the other pane"
    );
    assert_eq!(bars.published(StatusPane::Right), set(10));
}

#[test]
fn a_promoted_survivor_keeps_its_report_and_its_overlays() {
    let mut bars = Bars::new();
    let id = bars.id;
    bars.open(Some(LEFT));
    bars.open(Some(RIGHT));
    bars.report("L", set(1));
    bars.report("R", set(2));
    bars.report_overlay(Some(LEFT), set(3));
    bars.report_overlay(Some(RIGHT), set(4));
    assert!(bars.fixture.core.pane_exited(id, "L"));
    assert_eq!(bars.panes(), [ZoomSurface::Primary, ZoomSurface::OverlayLeft]);
    assert_eq!(bars.published(StatusPane::Left), set(2));
    let overlay = bars.session().pane_overlays.slot(LEFT).surface.progress().published();
    assert_eq!(overlay, set(4));
}

#[test]
fn a_closed_terminal_ends_its_own_report() {
    let mut bars = Bars::new();
    let id = bars.id;
    bars.open(Some(RIGHT));
    bars.open(None);
    for token in ["L", "R", "S"] {
        bars.report(token, set(1));
    }
    bars.report_overlay(Some(RIGHT), set(2));
    bars.report_overlay(None, set(3));
    let generation = bars.generation(None);
    assert!(bars.fixture.core.overlay_exited(id, generation));
    assert!(!bars.panes().contains(&ZoomSurface::Overlay));
    assert!(
        !bars
            .fixture
            .core
            .report_overlay_progress(id, None, generation, set(9), bars.now),
        "a late report of a closed overlay"
    );
    assert!(bars.store().close_scratch(id, true));
    assert_eq!(
        bars.panes(),
        [ZoomSurface::Primary, ZoomSurface::Split, ZoomSurface::OverlayRight]
    );
    bars.store().close_split(id);
    assert_eq!(bars.panes(), [ZoomSurface::Primary], "the pane's overlay goes with it");
}

#[test]
fn a_page_that_takes_a_programs_slot_ends_the_programs_report() {
    let mut bars = Bars::new();
    let id = bars.id;
    bars.open(None);
    bars.report_overlay(None, set(3));
    assert!(bars.store().close_overlay(id));
    bars.open_page(None, None);
    assert_eq!(bars.panes(), []);
}

#[test]
fn a_fresh_terminal_starts_without_the_replaced_ones_report() {
    let mut bars = Bars::new();
    bars.report("L", set(50));
    bars.report("S", set(20));
    bars.install(StatusPane::Left, "L");
    assert_eq!(bars.panes(), [ZoomSurface::Scratch]);
}

#[test]
fn a_program_held_on_its_exit_prompt_reports_nothing_more() {
    let mut bars = Bars::new();
    let id = bars.id;
    bars.report("L", set(50));
    bars.report("R", set(60));
    assert!(bars.fixture.core.pane_held(id, "L"), "the row changed");
    assert_eq!(bars.panes(), [ZoomSurface::Split]);
}

#[test]
fn an_undone_close_comes_back_without_the_old_report() {
    let mut bars = Bars::new();
    let id = bars.id;
    bars.report("L", set(50));
    assert!(bars.store().soft_close_session(id));
    assert!(!bars.report("L", set(60)), "a closed row takes no report");
    assert!(bars.store().undo_pending_close(None));
    assert_eq!(bars.panes(), []);
    assert!(bars.report("L", set(70)));
}

#[test]
fn a_token_no_terminal_carries_changes_nothing() {
    let mut bars = Bars::new();
    assert!(!bars.report("gone", set(1)));
    bars.id = Uuid::new_v4();
    assert!(!bars.report("L", set(1)));
    let now = bars.now;
    assert!(
        !bars
            .fixture
            .core
            .report_overlay_progress(Uuid::new_v4(), Some(LEFT), 1, set(1), now)
    );
    assert_eq!(bars.fixture.core.take_progress_timer(now), None);
}

// MARK: - progress-style

#[test]
fn progress_style_off_ends_every_report_and_drops_later_ones() {
    let mut bars = Bars::new();
    bars.report("L", set(1));
    bars.report("S", set(2));
    assert!(!bars.fixture.core.set_progress_style(true));
    assert!(bars.fixture.core.set_progress_style(false));
    assert_eq!(bars.panes(), []);
    assert!(!bars.report("L", set(3)));
    assert_eq!(bars.panes(), []);
    bars.fixture.core.set_progress_style(true);
    assert!(bars.report("L", set(4)));
}
