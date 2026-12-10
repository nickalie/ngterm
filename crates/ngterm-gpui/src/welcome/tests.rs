//! The welcome: its alert (ported from the GTK build's test), its keys in a test window, and the launch marking it
//! shown before it opens. Install is pressed on the bare alert with its answer recorded, or through `present` under
//! an `integrations::Source` with no home, so no real installer can write.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::TestAppContext;

use super::*;
use crate::modal::tests::host;
use crate::modal::{AlertAnswer, alert_open};

#[test]
fn the_welcome_offers_both_installs_checked_and_later_dismisses() {
    let spec = alert();
    assert_eq!(spec.heading, "Welcome to ngterm");
    assert_eq!(spec.checks.len(), 2);
    assert!(
        spec.checks.iter().all(|check| check.checked),
        "both installs start checked"
    );
    assert_eq!(
        spec.checks[0].id.as_ref().map(AsRef::as_ref),
        Some("welcome-skill-checkbox")
    );
    assert_eq!(
        spec.checks[1].id.as_ref().map(AsRef::as_ref),
        Some("welcome-hooks-checkbox")
    );
    assert_eq!(spec.buttons[INSTALL].label.as_ref(), "Install");
    assert_eq!(spec.default_button(), Some(INSTALL), "Return installs");
    assert_eq!(spec.buttons[spec.cancel_button().unwrap()].label.as_ref(), "Later");
}

#[gpui_kit::test]
fn a_check_can_be_dropped_before_installing(cx: &mut TestAppContext) {
    let cx = host(cx);
    let answers: Rc<RefCell<Vec<AlertAnswer>>> = Rc::default();
    let recorded = Rc::clone(&answers);
    cx.update(|window, cx| {
        crate::modal::open_alert(
            window,
            alert(),
            move |answer, _, _| recorded.borrow_mut().push(answer),
            cx,
        );
    });
    cx.run_until_parked();
    // the ring starts on Install; back past Later onto the hooks check, which Space drops
    cx.simulate_keystrokes("shift-tab shift-tab space tab tab enter");
    let answers = answers.borrow();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].button, INSTALL);
    assert_eq!(answers[0].checks, [true, false], "the skill alone");
}

#[gpui_kit::test]
fn later_dismisses_the_welcome(cx: &mut TestAppContext) {
    let cx = host(cx);
    cx.update(present);
    cx.run_until_parked();
    assert!(cx.update(|window, cx| alert_open(window.window_handle(), cx)));
    cx.simulate_keystrokes("escape");
    assert!(
        !cx.update(|window, cx| alert_open(window.window_handle(), cx)),
        "Later closes it and runs nothing"
    );
}

#[test]
fn the_welcome_is_marked_shown_before_it_opens() {
    let mut state = AppState::new(ngterm_core::Core::new(
        ngterm_core::CoreConfig {
            app: ngterm_proto::AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        ngterm_core::CoreState::default(),
    ));
    state.request_welcome();
    assert_eq!(state.core.settings().welcome_shown, Some(true));
    assert!(state.take_frontend_work().welcome);
}

// MARK: - the quit confirmation

fn seeded_core(sessions: usize) -> ngterm_core::Core {
    let mut library = ngterm_core::model::WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let workspace = store.current_workspace_id().unwrap();
    for _ in 1..sessions {
        store
            .add_session(workspace, ngterm_core::model::NewSession::at_cwd("/home/u"))
            .unwrap();
    }
    ngterm_core::Core::new(
        ngterm_core::CoreConfig {
            app: ngterm_proto::AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        ngterm_core::CoreState {
            library,
            ..ngterm_core::CoreState::default()
        },
    )
}

#[test]
fn a_users_quit_names_what_it_closes_unless_a_ui_test_launched() {
    let core = seeded_core(2);
    assert_eq!(
        quit_prompt(&core, false).as_deref(),
        Some(
            "This closes 1 window and 2 sessions, ending all running shells.\n\nYou can turn this confirmation back on \
             in Settings ▸ General."
        )
    );
    assert_eq!(quit_prompt(&core, true), None, "a UI-test launch quits at once");
    let spec = quit_alert("This closes 1 window and 1 session.");
    assert_eq!(spec.heading, "Quit Ngterm?");
    assert_eq!(spec.buttons[QUIT].label.as_ref(), "Quit");
    assert_eq!(spec.default_button(), Some(QUIT), "Return quits");
    assert_eq!(spec.buttons[spec.cancel_button().unwrap()].label.as_ref(), "Cancel");
    assert_eq!(spec.checks.len(), 1);
    assert_eq!(spec.checks[0].label, "Don't ask again");
    assert!(!spec.checks[0].checked, "it starts unchecked");
}

#[test]
fn confirm_quit_off_quits_at_once() {
    let mut core = seeded_core(2);
    core.change_settings(SettingsChange::General(GeneralChange::ConfirmQuit(false)));
    assert_eq!(quit_prompt(&core, false), None);
    let mut state = AppState::new(core);
    state.quit_from_menu();
    let work = state.take_frontend_work();
    assert!(work.quit && work.quit_prompt.is_none());
}

/// Runs what the quit alert posted on a fresh state, returning it.
fn answered(posted: &Posted) -> AppState {
    let mut state = AppState::new(seeded_core(1));
    for task in std::mem::take(&mut *posted.0.lock().unwrap()) {
        task(&mut state);
    }
    state
}

#[gpui_kit::test]
fn dont_ask_again_turns_the_confirmation_off_only_when_quit_is_chosen(cx: &mut TestAppContext) {
    let posted = std::sync::Arc::new(Posted::default());
    let main_loop: std::sync::Arc<dyn ngterm_host::MainLoop<AppState>> = std::sync::Arc::clone(&posted) as _;
    let answers = std::sync::Arc::downgrade(&main_loop);
    let cx = host(cx);
    let asking = answers.clone();
    cx.update(move |window, cx| present_quit("This closes 1 window and 1 session.", asking, window, cx));
    cx.run_until_parked();
    // the ring starts on Quit; back past Cancel onto the check, which Space ticks
    cx.simulate_keystrokes("shift-tab shift-tab space escape");
    let mut cancelled = answered(&posted);
    assert_eq!(cancelled.core.settings().confirm_quit, None, "Cancel ignores the check");
    assert!(!cancelled.take_frontend_work().quit);

    cx.update(move |window, cx| present_quit("This closes 1 window and 1 session.", answers, window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("shift-tab shift-tab space tab tab enter");
    let mut quit = answered(&posted);
    assert_eq!(quit.core.settings().confirm_quit, Some(false));
    assert!(quit.take_frontend_work().quit);
}

#[test]
fn the_menus_quit_asks_first_and_quits_only_once_confirmed() {
    let mut state = AppState::new(seeded_core(1));
    state.quit_from_menu();
    let work = state.take_frontend_work();
    if ngterm_core::is_ui_test_launch(&ProcessEnv) {
        assert!(work.quit, "a UI-test launch quits at once");
        return;
    }
    assert!(!work.quit, "nothing quits before the answer");
    assert_eq!(
        work.quit_prompt.as_deref(),
        Some(
            "This closes 1 window and 1 session, ending all running shells.\n\nYou can turn this confirmation back on \
             in Settings ▸ General."
        )
    );
}

/// A loop that keeps what is posted.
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
        task: ngterm_host::MainTask<AppState>,
    ) -> Result<(), ngterm_host::MainLoopClosed> {
        self.post(task)
    }
}

#[gpui_kit::test]
fn cancel_keeps_the_app_and_quit_posts_the_quit(cx: &mut TestAppContext) {
    let posted = std::sync::Arc::new(Posted::default());
    let main_loop: std::sync::Arc<dyn ngterm_host::MainLoop<AppState>> = std::sync::Arc::clone(&posted) as _;
    let answers = std::sync::Arc::downgrade(&main_loop);
    let cx = host(cx);
    let asking = answers.clone();
    cx.update(move |window, cx| present_quit("This closes 1 window and 1 session.", asking, window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    assert!(posted.0.lock().unwrap().is_empty(), "Cancel quits nothing");
    cx.update(move |window, cx| present_quit("This closes 1 window and 1 session.", answers, window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    let tasks = std::mem::take(&mut *posted.0.lock().unwrap());
    assert_eq!(tasks.len(), 1, "Quit posts the quit");
    let mut state = AppState::new(seeded_core(1));
    for task in tasks {
        task(&mut state);
    }
    assert!(state.take_frontend_work().quit);
}

#[test]
fn quitting_does_not_enqueue_another_prompt_or_a_welcome() {
    let core = ngterm_core::Core::new(
        ngterm_core::CoreConfig {
            app: ngterm_proto::AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        ngterm_core::CoreState::default(),
    );
    let mut state = AppState::new(core);
    state.save_on_quit();
    assert!(state.is_quitting());
    state.quit_from_menu();
    state.request_welcome();
    let work = state.take_frontend_work();
    assert!(!work.quit && !work.welcome && work.quit_prompt.is_none());
    assert_eq!(state.core.settings().welcome_shown, None);
}

#[gpui_kit::test]
fn install_with_both_options_unchecked_runs_no_installer(cx: &mut gpui_kit::TestAppContext) {
    let cx = crate::modal::tests::host(cx);
    cx.update(|window, cx| {
        crate::integrations::Source::new(|| None).install(cx);
        present(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("shift-tab shift-tab space shift-tab space tab tab tab enter");
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| crate::modal::alert_open(window.window_handle(), cx)));
}
