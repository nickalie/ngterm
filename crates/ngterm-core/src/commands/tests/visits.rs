//! Which selections Back and Forward go through ([`crate::visits`]): the gestures of the person at the window, each one
//! step, and none that a control command or the app makes (upstream's `AppStoreNavigationHistoryTests` and the call
//! sites of `recordsHistory`).

use ngterm_proto::command::{Command, RecentCmd, SessionCmd};
use ngterm_proto::{Args, Response};
use uuid::Uuid;

use super::{Fixture, args, failure, wire};
use crate::PaneRole;
use crate::app_actions::ActionOrigin;
use crate::keymap::BuiltinAction;
use crate::link_policy::ClickOrigin;
use crate::menu_lists::MenuListAction;
use crate::palette_catalog::PaletteFacts;
use crate::persist::AppSettings;
use crate::sidebar_actions::SidebarAction;
use crate::titlebar::TitlebarAction;

fn go(fixture: &mut Fixture, to: &str) -> Response {
    fixture.session(SessionCmd::Go, None, args(|args| args.to = Some(to.to_owned())))
}

fn perform(fixture: &mut Fixture, action: BuiltinAction) {
    let window = fixture.window;
    fixture
        .core
        .perform_builtin(ActionOrigin { window, quick: false }, action);
}

fn click(fixture: &mut Fixture, session: Uuid) {
    let window = fixture.window;
    let selection = vec![session];
    assert!(fixture.core.sidebar_action(
        window,
        SidebarAction::SelectSessions {
            active: session,
            selection
        }
    ));
}

/// Four sessions, the first one selected and nothing visited.
fn four() -> Fixture {
    let mut fixture = Fixture::new(3);
    let first = fixture.sessions[0];
    fixture.store_mut().unwrap().select_session(Some(first));
    fixture
}

#[test]
fn each_gesture_that_moves_the_selection_is_one_step_back() {
    type Gesture = fn(&mut Fixture);
    let gestures: [(&str, Gesture); 14] = [
        ("a sidebar click", |f| click(f, f.sessions[2])),
        ("next session", |f| perform(f, BuiltinAction::NextSession)),
        ("last session", |f| perform(f, BuiltinAction::LastSession)),
        ("next workspace", |f| {
            f.add_workspace("other", 1);
            let first = f.sessions[0];
            f.store_mut().unwrap().select_session(Some(first));
            perform(f, BuiltinAction::NextWorkspace);
        }),
        ("next attention session", |f| {
            let blocked = wire(f.sessions[2]);
            let status = args(|args| args.status = Some("blocked".to_owned()));
            assert!(f.session(SessionCmd::Status, Some(&blocked), status).ok);
            perform(f, BuiltinAction::NextAttentionSession);
        }),
        ("a recent row", |f| {
            f.core
                .titlebar_action(f.window, TitlebarAction::SelectRecent(f.sessions[2]));
        }),
        ("an attention row", |f| {
            assert!(f.core.select_attention(f.window, f.sessions[2]));
        }),
        ("the switcher", |f| f.core.switch_to_session(f.window, f.sessions[2])),
        ("a session link", |f| {
            let origin = ClickOrigin::Pane(f.sessions[0]);
            assert!(f.core.follow_session_link(f.sessions[2], origin, None));
        }),
        ("a notification", |f| {
            assert!(f.core.reveal_notification(f.window, f.sessions[2], PaneRole::Main));
        }),
        ("new session", |f| perform(f, BuiltinAction::NewSession)),
        ("duplicate session", |f| perform(f, BuiltinAction::DuplicateSession)),
        ("new companion", |f| perform(f, BuiltinAction::NewCompanion)),
        ("a batch of folders", |f| {
            let directories = ["/tmp", "/opt", "/srv"].map(str::to_owned).to_vec();
            let workspace = f.workspace;
            f.core
                .sidebar_action(f.window, SidebarAction::OpenDirectories { workspace, directories });
        }),
    ];
    for (name, gesture) in gestures {
        let mut fixture = four();
        let first = fixture.selected();
        gesture(&mut fixture);
        let reached = fixture.selected();
        assert_ne!(reached, first, "{name} moves the selection");
        perform(&mut fixture, BuiltinAction::SessionBack);
        assert_eq!(fixture.selected(), first, "{name}");
        assert!(!fixture.store().can_navigate_history(false), "{name} is one step");
        perform(&mut fixture, BuiltinAction::SessionForward);
        assert_eq!(fixture.selected(), reached, "{name}");
    }
}

#[test]
fn a_control_command_leaves_the_history_alone() {
    let mut fixture = four();
    let second = wire(fixture.sessions[1]);
    assert!(fixture.session(SessionCmd::Select, Some(&second), Args::default()).ok);
    assert!(go(&mut fixture, "next").ok);
    assert!(fixture.session(SessionCmd::New, None, Args::default()).ok);
    let undoable = args(|args| args.undoable = Some(true));
    let closed = fixture.session(SessionCmd::Close, Some(&second), undoable);
    let undo = closed.result.unwrap()["undoID"].as_str().unwrap().to_owned();
    assert!(fixture.session(SessionCmd::Undo, Some(&undo), Args::default()).ok);
    assert!(fixture.session(SessionCmd::Close, Some(&second), Args::default()).ok);
    assert!(fixture.send(Command::Recent(RecentCmd::Open), None, Args::default()).ok);

    assert_eq!(go(&mut fixture, "back"), failure("no session to go back to"));
    assert_eq!(go(&mut fixture, "forward"), failure("no session to go forward to"));
}

#[test]
fn a_control_step_goes_through_the_persons_history() {
    let mut fixture = four();
    let [first, second, ..] = fixture.sessions[..] else {
        panic!("four sessions")
    };
    click(&mut fixture, second);
    assert!(go(&mut fixture, "back").ok);
    assert_eq!(fixture.selected(), Some(first));
    assert!(go(&mut fixture, "forward").ok);
    assert_eq!(fixture.selected(), Some(second));
}

#[test]
fn the_persons_undo_and_reopen_are_one_step_each() {
    let mut fixture = four();
    let (window, closed) = (fixture.window, fixture.sessions[2]);
    assert!(fixture.store_mut().unwrap().soft_close_session(closed));
    perform(&mut fixture, BuiltinAction::UndoClose);
    assert_eq!(fixture.selected(), Some(closed));
    perform(&mut fixture, BuiltinAction::SessionBack);
    assert_eq!(fixture.selected(), Some(fixture.sessions[0]));

    fixture.store_mut().unwrap().close_session(closed);
    assert!(!fixture.store().can_navigate_history(true), "the close took it out");
    perform(&mut fixture, BuiltinAction::ReopenRecent);
    assert_eq!(fixture.selected(), Some(closed));
    perform(&mut fixture, BuiltinAction::SessionBack);
    assert_eq!(fixture.selected(), Some(fixture.sessions[0]));

    fixture.store_mut().unwrap().close_session(closed);
    let recent = fixture.core.library().recent_closed_items()[0].id;
    fixture
        .core
        .perform_menu_list(window, MenuListAction::OpenRecent(recent));
    assert_eq!(fixture.selected(), Some(closed));
    perform(&mut fixture, BuiltinAction::SessionBack);
    assert_eq!(fixture.selected(), Some(fixture.sessions[0]));
}

#[test]
fn a_close_and_the_view_it_leaves_record_nothing() {
    let mut fixture = four();
    let first = fixture.sessions[0];
    let window = fixture.window;
    fixture
        .core
        .sidebar_action(window, SidebarAction::CloseSessions(vec![first]));
    assert_ne!(fixture.selected(), Some(first));
    let other = fixture.sessions[3];
    fixture.store_mut().unwrap().set_flag(true, other);
    perform(&mut fixture, BuiltinAction::ToggleFlaggedView);
    assert!(!fixture.store().can_navigate_history(false));
}

#[test]
fn a_gesture_that_goes_on_is_one_visit_unless_the_person_moves_on() {
    let mut fixture = four();
    let [a, b, c, d] = fixture.sessions[..] else {
        panic!("four sessions")
    };
    let window = fixture.window;
    let select = |id: Uuid| {
        move |core: &mut crate::Core| {
            core.library_mut().store_mut(window).unwrap().select_session(Some(id));
        }
    };
    let mut trace = crate::visits::VisitTrace::default();
    fixture.core.tracing_visits(&mut trace, select(b));
    fixture.core.tracing_visits(&mut trace, select(c));
    fixture.core.record_visits(&trace);
    assert!(go(&mut fixture, "back").ok);
    assert_eq!(fixture.selected(), Some(a), "one step over both rows");

    let mut trace = crate::visits::VisitTrace::default();
    fixture.core.tracing_visits(&mut trace, select(b));
    click(&mut fixture, d);
    fixture.core.tracing_visits(&mut trace, select(c));
    fixture.core.record_visits(&trace);
    assert!(go(&mut fixture, "back").ok);
    assert_eq!(fixture.selected(), Some(d), "back to where the person went meanwhile");

    let mut trace = crate::visits::VisitTrace::default();
    fixture.core.tracing_visits(&mut trace, select(b));
    fixture.store_mut().unwrap().select_session(Some(a));
    let before = fixture.store().can_navigate_history(true);
    fixture.core.record_visits(&trace);
    assert_eq!(
        fixture.store().can_navigate_history(true),
        before,
        "left before it ended"
    );
}

#[test]
fn the_tree_and_the_palette_say_where_the_history_goes() {
    let mut fixture = four();
    let reach = |fixture: &Fixture| {
        let tree = fixture.core.tree(None).unwrap();
        let context = fixture.core.palette_context(fixture.window);
        assert_eq!(tree.can_go_back, Some(context.has(PaletteFacts::CAN_GO_BACK)));
        assert_eq!(tree.can_go_forward, Some(context.has(PaletteFacts::CAN_GO_FORWARD)));
        (tree.can_go_back, tree.can_go_forward)
    };
    assert_eq!(reach(&fixture), (Some(false), Some(false)));
    let second = fixture.sessions[1];
    click(&mut fixture, second);
    assert_eq!(reach(&fixture), (Some(true), Some(false)));
    perform(&mut fixture, BuiltinAction::SessionBack);
    assert_eq!(reach(&fixture), (Some(false), Some(true)));

    fixture.core.set_presenter_only();
    let tree = fixture.core.tree(None).unwrap();
    assert_eq!(
        (tree.can_go_back, tree.can_go_forward),
        (None, None),
        "a headless origin"
    );
}

#[test]
fn the_title_bars_pair_is_opt_in_and_steps_through_the_history() {
    let fixture = four();
    assert_eq!(fixture.core.titlebar(fixture.window).history, None, "hidden by default");

    let mut fixture = Fixture::with_settings(
        1,
        AppSettings {
            shown_interface_elements: Some(vec!["backForward".to_owned()]),
            ..AppSettings::default()
        },
    );
    let [first, second] = fixture.sessions[..] else {
        panic!("two sessions")
    };
    let window = fixture.window;
    let enabled = |fixture: &Fixture| {
        let pair = fixture.core.titlebar(window).history.unwrap();
        (pair.back.enabled, pair.forward.enabled)
    };
    assert_eq!(enabled(&fixture), (false, false));
    click(&mut fixture, first);
    assert_eq!(enabled(&fixture), (true, false));
    fixture.core.titlebar_action(window, TitlebarAction::Back);
    assert_eq!(fixture.selected(), Some(second));
    assert_eq!(enabled(&fixture), (false, true));
    fixture.core.titlebar_action(window, TitlebarAction::Forward);
    assert_eq!(fixture.selected(), Some(first));
}
