//! The walk (ported from the GTK build's `session_switcher.rs` tests) and the keys it reads; the walk through a
//! window's keys and its Control release is in `window/tests.rs`.

use gpui_kit::TestAppContext;

use super::*;
use crate::terminal::input::Source;

fn ids(count: usize) -> Vec<Uuid> {
    (0..count).map(|_| Uuid::new_v4()).collect()
}

#[test]
fn a_walk_needs_two_sessions_and_starts_on_the_previous_one() {
    let mut switcher = Switcher::default();
    assert!(!switcher.begin(ids(1)));
    assert!(!switcher.is_active());
    let order = ids(3);
    assert!(switcher.begin(order.clone()));
    assert_eq!(switcher.index(), 1);
    assert_eq!(switcher.commit(), Some(order[1]));
    assert!(!switcher.is_active(), "the commit ends the walk");
    assert_eq!(switcher.commit(), None);
}

#[test]
fn the_highlight_wraps_both_ways_and_a_reset_selects_nothing() {
    let mut switcher = Switcher::default();
    let order = ids(3);
    switcher.begin(order.clone());
    switcher.advance(false);
    assert_eq!(switcher.index(), 2);
    switcher.advance(false);
    assert_eq!(switcher.index(), 0, "wraps forward");
    switcher.advance(true);
    assert_eq!(switcher.index(), 2, "wraps back");
    switcher.advance(true);
    assert_eq!(switcher.commit(), Some(order[1]));
    switcher.begin(order);
    switcher.reset();
    assert_eq!(switcher.commit(), None);
}

fn key(source: &str) -> Option<SwitchKey> {
    let keystroke = crate::parse_keystroke(source);
    switch_key(&KeyStroke::new(&keystroke, &Source::Keystroke, false))
}

#[test]
fn ctrl_tab_walks_ctrl_shift_tab_walks_back_and_plain_tab_is_typing() {
    assert_eq!(key("ctrl-tab"), Some(SwitchKey::Tab { reverse: false }));
    assert_eq!(key("ctrl-shift-tab"), Some(SwitchKey::Tab { reverse: true }));
    assert_eq!(key("tab"), None);
    assert_eq!(key("escape"), Some(SwitchKey::Escape));
    assert_eq!(key("ctrl-a"), None);
}

fn candidate(title: &str) -> Candidate {
    Candidate {
        id: Uuid::new_v4(),
        title: title.to_owned(),
        subtitle: "work · ~".to_owned(),
        remote: false,
        glyph: None,
    }
}

#[gpui_kit::test]
fn a_walk_freezes_its_rows_and_shows_until_it_ends(cx: &mut TestAppContext) {
    let (switcher, cx) =
        cx.add_window_view(|_, _| SessionSwitcher::new(Uuid::new_v4(), crate::state::detached_poster()));
    let shown = |cx: &mut gpui_kit::VisualTestContext| {
        cx.run_until_parked();
        cx.debug_bounds("session-switcher").is_some()
    };
    let walk = Switcher::default();
    assert!(!walk.is_active());
    switcher.update(cx, |switcher, cx| {
        switcher.set_candidates(vec![candidate("a"), candidate("b"), candidate("c")], false);
        assert!(
            switcher.press(SwitchKey::Tab { reverse: false }, cx),
            "consumed while the window takes no UI actions"
        );
        assert!(!switcher.is_active());
        switcher.set_candidates(vec![candidate("a"), candidate("b"), candidate("c")], true);
        assert!(!switcher.press(SwitchKey::Escape, cx), "Escape outside a walk goes on");
        switcher.press(SwitchKey::Tab { reverse: false }, cx);
        // a sync during the walk does not reorder it
        switcher.set_candidates(vec![candidate("z")], true);
        switcher.press(SwitchKey::Tab { reverse: false }, cx);
    });
    assert!(shown(cx), "the panel shows during the walk");
    switcher.read_with(cx, |switcher, _| {
        assert_eq!(switcher.titles(), ["a", "b", "c"], "frozen");
        assert_eq!(switcher.index(), 2);
    });
    switcher.update(cx, |switcher, cx| {
        assert!(switcher.press(SwitchKey::Escape, cx));
    });
    assert!(!shown(cx), "Escape ends it");
}

/// A walk's rows follow their sessions' status while it lasts, in the frozen order, and draw the glyph trailing.
#[gpui_kit::test]
fn a_walks_rows_follow_the_live_status(cx: &mut TestAppContext) {
    use ngterm_core::model::{AgentIndicator, AgentStatus};
    use ngterm_core::persist::AppSettings;

    let (switcher, cx) =
        cx.add_window_view(|_, _| SessionSwitcher::new(Uuid::new_v4(), crate::state::detached_poster()));
    let rows = [candidate("a"), candidate("b")];
    let blocked = status_glyph::resolve(
        &AgentIndicator {
            status: AgentStatus::Blocked,
            ..AgentIndicator::default()
        },
        &AppSettings::default(),
    );
    switcher.update(cx, |switcher, cx| {
        switcher.set_candidates(rows.to_vec(), true);
        switcher.press(SwitchKey::Tab { reverse: false }, cx);
        assert_eq!(switcher.glyphs(), [None, None]);
        let mut fresh = rows.to_vec();
        fresh.reverse();
        fresh[0].glyph.clone_from(&blocked);
        switcher.set_candidates(fresh, true);
        assert_eq!(switcher.titles(), ["a", "b"], "the order stays frozen");
        assert_eq!(
            switcher.glyphs(),
            [None, blocked.clone()],
            "b's status changed mid-walk"
        );
    });
    cx.run_until_parked();
    let glyph = cx
        .debug_bounds("agent-status")
        .expect("the blocked row draws its glyph");
    let panel = cx.debug_bounds("session-switcher").unwrap();
    assert!(
        glyph.origin.x > panel.origin.x + panel.size.width / 2.0,
        "the glyph trails the row: {glyph:?} in {panel:?}"
    );
}

#[test]
fn a_top_level_candidate_shows_its_detail_without_a_workspace() {
    use ngterm_core::model::{NewSession, WindowLibrary};
    use ngterm_core::{CoreConfig, CoreState};
    use ngterm_proto::AppIdentity;

    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let named = store.sessions().next().unwrap().id();
    store.ensure_root();
    let root = store.root_workspace_id().unwrap();
    let top = store.add_session(root, NewSession::at_cwd("/top")).unwrap();
    store.select_session(Some(top));
    store.select_session(Some(named));
    let core = Core::new(
        CoreConfig {
            app: AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            ..CoreState::default()
        },
    );

    let rows = candidates(&core, window);

    let subtitle = |id: Uuid| rows.iter().find(|row| row.id == id).unwrap().subtitle.clone();
    assert!(subtitle(named).starts_with("workspace 1 · "), "{}", subtitle(named));
    let top_subtitle = subtitle(top);
    assert!(!top_subtitle.contains(" · "), "{top_subtitle}");
    assert!(!top_subtitle.is_empty());
}
