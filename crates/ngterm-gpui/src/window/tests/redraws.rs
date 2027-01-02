//! The frames a sync asks for: none while nothing on the screen changed, one for each change that shows.

use ngterm_core::PaneReport;
use ngterm_core::model::{AgentIndicator, AgentStatus};
use serde_json::json;

use super::*;

type Change = Box<dyn FnOnce(&mut Shell<'_>)>;

impl Shell<'_> {
    /// Lands `change` with its settle and syncs the window, and counts the frames drawn for it.
    fn frames_for(&mut self, change: impl FnOnce(&mut Self)) -> usize {
        self.settle();
        let before = self.view.read_with(self.cx, |view, _| view.renders.frames.get());
        change(self);
        self.state.settle();
        self.settle();
        self.view.read_with(self.cx, |view, _| view.renders.frames.get()) - before
    }

    fn store(&mut self) -> &mut ngterm_core::model::AppStore {
        self.state.core.library_mut().store_mut(self.window).unwrap()
    }

    fn report(&mut self, session: Uuid, report: &PaneReport) {
        let token = self.view.read_with(self.cx, |view, cx| {
            let deck = view.deck().read(cx);
            let pane = deck.terminals().find(|pane| pane.spec.session == session);
            pane.expect("the session has a terminal").token().to_owned()
        });
        assert!(self.state.core.report_pane(session, &token, report));
    }
}

#[gpui_kit::test]
fn a_report_that_changes_nothing_on_the_screen_draws_no_frame(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let hidden = s.session("u").unwrap();
    assert_eq!(s.frames_for(|_| {}), 0, "a settle alone");
    for title in ["⠋ a task", "⠙ a task"] {
        let frames = s.frames_for(|s| s.report(hidden, &PaneReport::Title(title.to_owned())));
        assert_eq!(frames, 0, "{title}");
    }
    s.start_search();
    assert_eq!(s.frames_for(|_| {}), 0, "with the search bar open");
}

/// With no terminal on the screen, no grid changes its size, which would draw the window again.
#[gpui_kit::test]
fn a_gui_ask_follows_the_terminal_area(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    s.store().select_session(None);
    open_gui_ask(&mut s);
    let off_center = |s: &mut Shell<'_>| {
        s.settle();
        for _ in 0..4 {
            s.cx.update(gpui_kit::Window::simulate_next_frame);
            s.cx.run_until_parked();
        }
        let area = s.cx.debug_bounds("deck").expect("the deck").center().x;
        let panel = s.cx.debug_bounds("ask-content").expect("the ask").center().x;
        (f32::from(area), f32::from(panel - area).abs())
    };
    let (beside, off) = off_center(&mut s);
    assert!(off < 1., "beside the sidebar: {off}");
    s.store().set_sidebar_visible(false);
    let (alone, off) = off_center(&mut s);
    assert!((alone - beside).abs() > 1., "the area moved");
    assert!(off < 1., "without the sidebar: {off}");
}

#[gpui_kit::test]
fn each_change_that_shows_draws_a_frame(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let (hidden, shown) = (s.session("u").unwrap(), s.session("var").unwrap());
    let status = |status, blink| AgentIndicator {
        status,
        blink,
        ..AgentIndicator::default()
    };
    let changes: Vec<(&str, Change)> = vec![
        (
            "a status",
            Box::new(move |s| {
                s.store()
                    .set_agent_indicator(status(AgentStatus::Blocked, false), hidden);
            }),
        ),
        (
            "its blink",
            Box::new(move |s| {
                s.store()
                    .set_agent_indicator(status(AgentStatus::Blocked, true), hidden);
            }),
        ),
        (
            "a directory in the name",
            Box::new(move |s| s.report(hidden, &PaneReport::Pwd("/home/u/other".to_owned()))),
        ),
        (
            "a split",
            Box::new(move |s| {
                s.session_command(
                    ngterm_proto::command::SessionCmd::Split,
                    ngterm_proto::Args {
                        mode: Some("on".to_owned()),
                        ..ngterm_proto::Args::default()
                    },
                );
            }),
        ),
        (
            "another session",
            Box::new(move |s| {
                s.store().select_session(Some(hidden));
            }),
        ),
        (
            "and back",
            Box::new(move |s| {
                s.store().select_session(Some(shown));
            }),
        ),
    ];
    for (name, change) in changes {
        assert!(s.frames_for(change) > 0, "{name}");
        assert_eq!(s.frames_for(|_| {}), 0, "after {name}");
    }
}

/// What a program or an agent sets on sessions while nobody touches the window.
#[gpui_kit::test]
fn each_command_that_changes_a_row_or_the_title_bar_draws_a_frame(cx: &mut TestAppContext) {
    let mut s = shell(cx);
    let hidden = s.session("u").unwrap().to_string();
    let shown = s.session("var").unwrap().to_string();
    let workspace = s.store().workspaces()[0].id().to_string();
    for (cmd, target, args) in [
        ("session.rename", &hidden, json!({"name": "build"})),
        ("session.info", &hidden, json!({"mode": "set", "text": "3 agents"})),
        ("session.info", &hidden, json!({"mode": "clear"})),
        ("session.tint", &hidden, json!({"mode": "set", "tint": "red"})),
        ("session.flag", &hidden, json!({"mode": "on"})),
        ("notify", &hidden, json!({"body": "done"})),
        ("session.seen", &hidden, json!({})),
        ("session.context", &shown, json!({"mode": "set", "text": "a review"})),
        ("session.rename", &shown, json!({"name": "logs"})),
        ("workspace.rename", &workspace, json!({"name": "servers"})),
        ("session.new", &workspace, json!({"noSelect": true})),
        ("session.close", &hidden, json!({})),
    ] {
        let request = serde_json::from_value(json!({"cmd": cmd, "target": target, "args": args})).unwrap();
        let frames = s.frames_for(|s| {
            let response = s.state.core.dispatch(&request);
            assert!(response.ok, "{cmd}: {response:?}");
        });
        assert!(frames > 0, "{cmd} {args}");
        assert_eq!(s.frames_for(|_| {}), 0, "after {cmd} {args}");
    }
}
