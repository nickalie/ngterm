//! Page sessions on a real deck (upstream's `HtmlOverlayViewTests` and `HtmlOverlayRegistryTests` page-row cases): a
//! failed page's own Reload, a saved page that could not be read shown as its failed page, and the page's own
//! `window.close()` taking the session close.

use ngterm_core::app_actions::FrontendAction;
use ngterm_core::html::{HtmlLoadState, HtmlOverlay, HtmlPageFlags, HtmlSource};
use ngterm_core::model::PageCompanionOptions;
use ngterm_core::sidebar_actions::SidebarAction;
use ngterm_proto::Request;
use ngterm_proto::command::{AskCmd, PickCmd, SessionCmd};

use super::overlay::overlay_harness;
use super::*;

/// The recording engine and the page host on `h`'s core.
pub(super) fn page_host(h: &mut Harness<'_>) {
    let _web = crate::html_overlay::testing::install();
    let poster = h.state.poster().clone();
    crate::html_overlay::install(&mut h.state.core, h.state_dir.path().to_path_buf(), poster);
}

/// A selected page session after `anchor` showing a chromeless loopback page, which has no strip: its row and page.
pub(super) fn chromeless_page_session(h: &mut Harness<'_>, anchor: Uuid) -> (Uuid, Uuid) {
    let args = Args {
        url: Some("http://127.0.0.1:2/".to_owned()),
        chromeless: Some(true),
        follow: Some(true),
        ..Args::default()
    };
    let response = h.state.core.dispatch(&Request {
        cmd: Command::Session(SessionCmd::Page),
        target: Some(uuid_string(anchor)),
        args: Some(args),
    });
    assert!(response.ok, "{response:?}");
    let result = response.result.unwrap();
    let id = Uuid::parse_str(result["id"].as_str().unwrap()).unwrap();
    let page = Uuid::parse_str(result["pageID"].as_str().unwrap()).unwrap();
    h.state.settle();
    h.turn();
    (id, page)
}

/// Upstream's failed-page Reload: a chromeless page has no strip, so the failure's own Reload is its retry.
#[gpui_kit::test]
fn a_failed_page_without_a_strip_reloads_from_its_failure(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (mut h, session, _) = overlay_harness(cx);
    page_host(&mut h);
    let (id, page) = chromeless_page_session(&mut h, session);
    h.state
        .core
        .set_html_load_state(page, HtmlLoadState::Failed, Some("Connection refused".to_owned()));
    h.state.settle();
    h.turn();
    assert!(h.cx.debug_bounds("htmlOverlay.error").is_some(), "the failure is drawn");
    assert!(
        h.cx.debug_bounds("htmlOverlay.reload").is_none(),
        "a chromeless page has no strip"
    );
    let reload =
        h.cx.debug_bounds("htmlOverlay.failureReload")
            .expect("the failure offers its Reload");

    h.cx.simulate_click(reload.center(), gpui_kit::Modifiers::default());
    h.turn();

    let shown = h.session(id).overlay.page().unwrap().clone();
    assert_eq!(shown.reload_revision, 1);
    assert_eq!(shown.load_state, HtmlLoadState::Loading);
    assert!(
        h.cx.debug_bounds("htmlOverlay.error").is_none(),
        "the reload replaces the failure"
    );
}

/// A page session whose saved page could not be read shows its failed page with the reason, and a reload fails again
/// with the same reason, as nothing can load (upstream's registry fails an `.unreadable` source).
#[gpui_kit::test]
fn an_unreadable_page_session_shows_why_and_a_reload_fails_again(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (mut h, session, _) = overlay_harness(cx);
    page_host(&mut h);
    let reason = "the saved page names nothing";
    let failed = HtmlOverlay {
        load_state: HtmlLoadState::Failed,
        load_error: Some(reason.to_owned()),
        ..HtmlOverlay::new(
            HtmlSource::Unreadable {
                reason: reason.to_owned(),
            },
            HtmlPageFlags::default(),
        )
    };
    let options = PageCompanionOptions {
        select: true,
        ..PageCompanionOptions::default()
    };
    let id = h.store().add_page_session(session, failed, options, "/tmp").unwrap();
    h.state.settle();
    h.turn();
    assert!(h.cx.debug_bounds("htmlOverlay.error").is_some(), "the failure is drawn");

    let reload =
        h.cx.debug_bounds("htmlOverlay.failureReload")
            .expect("the failure offers its Reload");
    h.cx.simulate_click(reload.center(), gpui_kit::Modifiers::default());
    h.turn();
    h.state.settle();
    h.turn();

    let shown = h.session(id).overlay.page().unwrap().clone();
    assert_eq!(shown.reload_revision, 1);
    assert_eq!(
        (shown.load_state, shown.load_error.as_deref()),
        (HtmlLoadState::Failed, Some(reason))
    );
    assert!(
        h.cx.debug_bounds("htmlOverlay.error").is_some(),
        "the failure is drawn again"
    );
}

/// The page's own `window.close()` closes its page session as Close Session does, confirmed first when asked.
#[gpui_kit::test]
fn a_page_sessions_own_close_takes_the_session_close(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (mut h, session, _) = overlay_harness(cx);
    page_host(&mut h);
    let (id, page) = chromeless_page_session(&mut h, session);
    h.state.page_closed_itself(page, true);
    h.turn();
    assert!(h.store().session(id).is_none(), "the row closed with its page");

    let (id, page) = chromeless_page_session(&mut h, session);
    h.state.core.update_settings(|s| s.confirm_close_session = Some(true));
    let _ = h.state.take_frontend_work();
    h.state.page_closed_itself(page, true);
    let window = h.window;
    let asked = h.state.take_frontend_work().actions;
    assert!(
        asked
            .iter()
            .any(|(action, _)| *action == FrontendAction::ConfirmCloseSession { window, session: id }),
        "{asked:?}"
    );
    assert!(h.store().session(id).is_some(), "nothing closes before the answer");
    h.state.page_closed_itself(page, false);
    assert!(
        h.state.take_frontend_work().actions.is_empty(),
        "an apply's repeat after a cancel does not ask again"
    );
    h.state.page_closed_itself(page, true);
    assert!(
        h.state
            .take_frontend_work()
            .actions
            .iter()
            .any(|(action, _)| *action == FrontendAction::ConfirmCloseSession { window, session: id }),
        "a new window.close() asks again"
    );
}

/// Far more tasks than one close posts.
const TASKS: usize = 500;

/// Runs the posted tasks as the app's loop does, each with its own landing, until none waits; fails past [`TASKS`].
/// The delayed ones are held, so a close stays undoable.
fn run_until_idle(h: &mut Harness<'_>) {
    h.posted.1.lock().unwrap().get_or_insert_default();
    let mut waiting = std::collections::VecDeque::new();
    let _ = h.state.take_unchanged();
    for _ in 0..TASKS {
        waiting.extend(std::mem::take(&mut *h.posted.0.lock().unwrap()));
        let Some(task) = waiting.pop_front() else { return };
        task(&mut h.state);
        if h.state.take_unchanged() {
            continue;
        }
        let (deck, state) = (h.deck.clone(), &mut h.state);
        h.cx.update(|window, cx| deck.update(cx, |deck, cx| deck.reconcile(&mut state.core, false, window, cx)));
    }
    panic!("the loop is still busy after {TASKS} tasks");
}

fn window_close(h: &mut Harness<'_>, page: Uuid) {
    let asked =
        h.cx.update(|_, cx| crate::html_overlay::testing::request_close(page, cx));
    assert!(asked, "the page has an engine page");
}

/// Posts a control request, as its connection does.
fn ask(h: &Harness<'_>, cmd: Command, target: Option<String>) {
    crate::state::post(h.state.poster(), move |state: &mut AppState| {
        let _ = state.handle_request(&Request {
            cmd,
            target,
            args: None,
        });
    });
}

/// Two rows that closed themselves wait out their undo without keeping the main loop busy.
#[gpui_kit::test]
fn page_sessions_that_closed_themselves_leave_the_loop_idle(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (mut h, session, _) = overlay_harness(cx);
    page_host(&mut h);
    let rows = [(); 2].map(|()| chromeless_page_session(&mut h, session));
    for (row, page) in rows {
        window_close(&mut h, page);
        run_until_idle(&mut h);
        assert!(h.store().session(row).is_none(), "the row closed with its page");
        assert!(
            h.store().pending_close_session(row).is_some(),
            "its close can be undone"
        );
    }
}

/// A close that `open`'s modal holds back leaves the loop idle, and runs once `cancel` ended the modal.
fn close_waits_for_a_modal(cx: &mut TestAppContext, open: Command, args: serde_json::Value, cancel: Command) {
    cx.update(gpui_kit::init);
    let (mut h, session, _) = overlay_harness(cx);
    page_host(&mut h);
    let (row, page) = chromeless_page_session(&mut h, session);
    let opened = h.state.core.dispatch(&Request {
        cmd: open,
        target: None,
        args: Some(serde_json::from_value(args).unwrap()),
    });
    assert!(opened.ok, "{opened:?}");
    let modal = opened.result.unwrap()["id"].as_str().unwrap().to_owned();

    window_close(&mut h, page);
    run_until_idle(&mut h);
    assert!(h.store().session(row).is_some(), "the modal holds the close back");

    ask(&h, cancel, Some(modal));
    run_until_idle(&mut h);
    assert!(
        h.store().session(row).is_none(),
        "the close ran once the modal was gone"
    );
}

#[gpui_kit::test]
fn a_page_sessions_close_waits_for_a_picker_with_the_loop_idle(cx: &mut TestAppContext) {
    let args = serde_json::json!({"items": [{"id": "a", "label": "Alpha"}]});
    close_waits_for_a_modal(cx, Command::Pick(PickCmd::Open), args, Command::Pick(PickCmd::Cancel));
}

#[gpui_kit::test]
fn a_page_sessions_close_waits_for_a_gui_ask_with_the_loop_idle(cx: &mut TestAppContext) {
    let args = serde_json::json!({"style": "gui", "title": "Continue?", "buttons": [{"id": "ok", "label": "OK"}]});
    close_waits_for_a_modal(cx, Command::Ask(AskCmd::Open), args, Command::Ask(AskCmd::Cancel));
}

/// A page that closes itself after its row was closed waits with the loop idle, and closes once an undo brings it back.
#[gpui_kit::test]
fn a_closed_page_session_that_closes_itself_leaves_the_loop_idle_until_its_undo(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (mut h, session, _) = overlay_harness(cx);
    page_host(&mut h);
    let (row, page) = chromeless_page_session(&mut h, session);
    let window = h.window;
    crate::state::post(h.state.poster(), move |state: &mut AppState| {
        state.sidebar_action(window, SidebarAction::CloseSessions(vec![row]));
    });
    run_until_idle(&mut h);
    assert!(h.store().session(row).is_none(), "the user closed the row");

    window_close(&mut h, page);
    run_until_idle(&mut h);

    ask(&h, Command::Session(SessionCmd::Undo), None);
    run_until_idle(&mut h);
    assert!(h.store().session(row).is_none(), "the page's own close ran at the undo");
    assert!(
        h.store().pending_close_session(row).is_some(),
        "and can be undone itself"
    );
}
