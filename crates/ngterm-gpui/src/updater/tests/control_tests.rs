//! `update.check` and `version`'s `updates` through the app's core, over the updater (upstream's
//! `ControlUpdateUITests` and `UpdateFlowTests`): a source build refuses, a check asks the release server with no alert
//! and brings the update up only once it finds one.

use ngterm_core::Dispatched;
use ngterm_core::persist::settings::InterfaceElement;
use ngterm_proto::command::UpdateCmd;
use ngterm_proto::{Command, Request, Response};

use super::*;
use crate::window::WindowView;

fn update_check() -> Request {
    Request::new(Command::Update(UpdateCmd::Check))
}

/// Runs `update.check` on the app's core, letting the updater work between the core's polls.
fn control_check(state: &Entity<AppState>, cx: &mut VisualTestContext) -> Response {
    let step = cx.update(|_, cx| state.update(cx, |state, _| state.core.begin(&update_check())));
    answered(state, step, cx)
}

/// Lets the updater work until `step` of an `update.check` answers.
fn answered(state: &Entity<AppState>, mut step: Dispatched, cx: &mut VisualTestContext) -> Response {
    for _ in 0..1000 {
        match step {
            Dispatched::Done(response) => return response,
            Dispatched::Pending { resume, .. } => {
                cx.run_until_parked();
                step = cx.update(|_, cx| state.update(cx, |state, _| resume(&mut state.core)));
            }
        }
    }
    panic!("update.check never answered")
}

fn version(state: &Entity<AppState>, cx: &mut VisualTestContext) -> serde_json::Value {
    let response = cx.update(|_, cx| state.update(cx, |state, _| state.core.dispatch(&Request::new(Command::Version))));
    response.result.expect("version answers")
}

#[cfg(target_os = "linux")]
fn machine() -> String {
    ngterm_core::update_host_name(ngterm_term::pwd::local_hostname())
}

#[cfg(target_os = "linux")]
fn text(response: &Response) -> &str {
    assert!(response.ok, "{response:?}");
    response
        .result
        .as_ref()
        .and_then(|result| result["text"].as_str())
        .unwrap()
}

/// Upstream's `testUpdateCheckIsRefusedWithoutAFeedAndVersionOmitsTheSchedule`.
#[gpui_kit::test]
fn a_source_build_refuses_the_check_and_reports_no_schedule(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let cx = host(cx);
    let state = cx.update(|_, cx| {
        let state = app_state(cx);
        start(
            &state,
            crate::state::detached_poster(),
            Err(SOURCE_BUILD.into()),
            offline(),
            dir.path().to_owned(),
            cx,
        );
        state
    });
    let refused = control_check(&state, cx);
    assert_eq!(
        refused,
        Response::failure("update checks are off: this build has no update feed")
    );
    let addressed = cx.update(|_, cx| {
        state.update(cx, |state, _| {
            state.core.dispatch(&Request {
                target: Some("active".to_owned()),
                ..update_check()
            })
        })
    });
    assert_eq!(addressed, Response::failure("update.check takes no target or --window"));
    let reported = version(&state, cx);
    assert!(
        reported.get("app").is_some() && reported.get("updates").is_none(),
        "{reported}"
    );
    assert_eq!(front(cx), None);
}

#[gpui_kit::test]
#[cfg(target_os = "linux")]
fn a_check_while_one_runs_is_refused_and_a_waiting_update_is_brought_up(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let cx = host(cx);
    let state = cx.update(|_, cx| fixture.start(false, cx));
    for status in [
        Status::Checking,
        Status::Downloading("0.2.0".into()),
        Status::Installing("0.2.0".into()),
    ] {
        cx.update(|_, cx| cx.global_mut::<Updater>().status = status.clone());
        let busy = control_check(&state, cx);
        assert_eq!(
            busy,
            Response::failure("an update check is already running"),
            "{status:?}"
        );
        assert_eq!(front(cx), None, "{status:?}");
    }

    cx.update(|_, cx| cx.global_mut::<Updater>().status = Status::Ready("0.2.0".into()));
    let quick = quick_terminal_in_front(cx);
    for _ in 0..2 {
        let focused = control_check(&state, cx);
        assert_eq!(text(&focused), format!("update window opened on {}", machine()));
    }
    assert_eq!(front(cx).expect("the waiting update is up").heading, "Update ready");
    assert!(
        cx.update(|_, cx| front_alert(quick, cx)).is_none(),
        "the quick terminal draws no alerts"
    );
    press(cx, "Later");
    assert_eq!(front(cx), None, "a second check brings up the same alert, not another");

    cx.update(super::check);
    let focused = control_check(&state, cx);
    assert_eq!(text(&focused), format!("update window opened on {}", machine()));
    assert_eq!(
        front(cx).expect("an answered alert comes up again").heading,
        "Update ready"
    );
    press(cx, "Later");
    assert_eq!(front(cx), None, "the Help menu's alert and the control check's are one");
    assert!(fixture.server.requests().is_empty(), "no check reached the server");
}

/// A control check whose download fails after a second `update.check` was sent, but before the updater served it.
#[gpui_kit::test]
#[cfg(target_os = "linux")]
fn a_download_that_fails_before_the_next_check_is_served_brings_up_its_failure(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture
        .server
        .publish_archive(env!("CARGO_PKG_VERSION"), b"the running version");
    let cx = host(cx);
    let state = cx.update(|_, cx| fixture.start(false, cx));
    // outside the window's update, as the updater's tasks run, so the failure can come up in it
    let step = cx.cx.update(|cx| {
        cx.global_mut::<Updater>().status = Status::Downloading(NEWER.into());
        let step = state.update(cx, |state, _| state.core.begin(&update_check()));
        let failure = ngterm_update::Error::Message("the archive does not verify".into());
        finish_check(Err(failure), Origin::Control, None, cx);
        step
    });
    cx.run_until_parked();
    assert_eq!(
        front(cx).expect("the download's failure is brought up").body,
        "the archive does not verify"
    );
    let second = answered(&state, step, cx);
    assert_eq!(
        text(&second),
        format!("no update offered on {}", machine()),
        "the second check answers with its own result"
    );
}

/// Opens a quick terminal's panel and puts it in front of the test's window.
#[cfg(target_os = "linux")]
fn quick_terminal_in_front(cx: &mut VisualTestContext) -> AnyWindowHandle {
    use crate::quick::{Links, QuickView};
    use crate::terminal::{Terminal, TerminalConfig, TerminalSpec};
    let handle = cx.update(|_, cx| {
        let terminal =
            cx.new(|cx| Terminal::gated(TerminalSpec::default(), TerminalConfig::default(), Box::new(|| {}), cx));
        cx.open_window(gpui_kit::WindowOptions::default(), |window, cx| {
            cx.new(|cx| {
                QuickView::new(
                    &terminal,
                    ngterm_core::chrome::Rgb::BLACK,
                    Rc::new(Links::default()),
                    crate::state::detached_poster(),
                    window,
                    cx,
                )
            })
        })
        .unwrap()
    });
    cx.update(|_, cx| {
        handle.update(cx, |_, window, _| window.activate_window()).unwrap();
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| cx.active_window()), Some(handle.into()));
    handle.into()
}

#[gpui_kit::test]
#[cfg(target_os = "linux")]
fn a_check_that_finds_a_newer_release_says_so_and_brings_it_up_once_verified(cx: &mut TestAppContext) {
    let fixture = Fixture::newer();
    let cx = host(cx);
    let state = cx.update(|_, cx| fixture.start(false, cx));
    assert!(fixture.server.requests().is_empty(), "automatic checks are off");
    assert_eq!(
        version(&state, cx)["updates"],
        serde_json::json!({"automaticChecks": false})
    );

    let found = control_check(&state, cx);
    assert_eq!(
        text(&found),
        format!(
            "ngterm {NEWER} is available on {}; opening the update window",
            machine()
        )
    );
    cx.run_until_parked();
    assert_eq!(status(cx), Status::Ready(NEWER.into()));
    let alert = front(cx).expect("the verified update is brought up");
    assert_eq!(alert.heading, "Update ready");
    assert_eq!(fixture.server.requests(), newer_downloads());
    press(cx, "Later");

    let last = version(&state, cx)["updates"]["lastCheck"]
        .as_f64()
        .expect("the check's time");
    let recorded = std::fs::read_to_string(fixture.state_dir().join("update-last-check")).unwrap();
    assert_eq!(recorded, last.to_string(), "the time outlives the app");
    assert_eq!(
        control::shared(true, &fixture.state_dir()).borrow().last_check,
        Some(last)
    );
}

#[gpui_kit::test]
#[cfg(target_os = "linux")]
fn a_check_with_nothing_newer_or_a_failure_answers_with_no_alert(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let cx = host(cx);
    let state = cx.update(|_, cx| fixture.start(false, cx));
    let failed = control_check(&state, cx);
    let error = failed.error.clone().unwrap_or_default();
    assert!(
        !failed.ok && error.starts_with(&format!("update check failed on {}: ", machine())),
        "{failed:?}"
    );
    assert_eq!(status(cx), Status::Idle, "a failed control check leaves no button");
    assert_eq!(front(cx), None);

    fixture
        .server
        .publish_archive(env!("CARGO_PKG_VERSION"), b"the running version");
    let current = control_check(&state, cx);
    assert_eq!(text(&current), format!("no update offered on {}", machine()));
    assert_eq!(status(cx), Status::Current);
    assert_eq!(front(cx), None, "no alert for nothing newer");
}

#[gpui_kit::test]
#[cfg(target_os = "linux")]
fn a_found_release_that_fails_to_verify_brings_up_the_failure(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture.server.publish_archive(NEWER, b"not an archive");
    let cx = host(cx);
    let state = cx.update(|_, cx| fixture.start(false, cx));
    let found = control_check(&state, cx);
    assert_eq!(
        text(&found),
        format!(
            "ngterm {NEWER} is available on {}; opening the update window",
            machine()
        )
    );
    cx.run_until_parked();
    assert!(matches!(status(cx), Status::Failed(_)), "{:?}", status(cx));
    assert_eq!(
        front(cx).expect("the failure is brought up").heading,
        "Update needs attention"
    );
}

/// Upstream's `sparkleShowsScheduledUpdate(iconShown: false, …)`: with the title bar's update element hidden, an
/// automatic check's find comes up on its own.
#[gpui_kit::test]
#[cfg(target_os = "linux")]
fn an_automatic_find_comes_up_on_its_own_while_the_button_is_hidden(cx: &mut TestAppContext) {
    let fixture = Fixture::newer();
    let cx = host(cx);
    let _state = cx.update(|_, cx| {
        // the first automatic check runs once the test lets the app work
        let state = fixture.start(true, cx);
        state.update(cx, |state, _| {
            state.core.update_settings(|settings| {
                settings.set_interface_element_visible(InterfaceElement::Updates, false);
            });
        });
        state
    });
    cx.run_until_parked();
    assert_eq!(status(cx), Status::Ready(NEWER.into()));
    assert_eq!(front(cx).expect("the find is brought up").heading, "Update ready");
}

/// Upstream's `settings-interface-updates` toggle: the title bar carries a waiting update's button as
/// `update-available`, and hiding the element hides it.
#[gpui_kit::test]
fn the_title_bar_hides_the_updaters_button_with_its_element(cx: &mut TestAppContext) {
    use crate::titlebar::{Cover, Titlebar as Bar};
    let dir = tempfile::tempdir().unwrap();
    cx.update(gpui_kit::init);
    let library = ngterm_core::model::WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let mut core = Core::new(
        CoreConfig {
            app: AppIdentity::from_recorded("0.1.0", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            ..CoreState::default()
        },
    );
    let (bar, cx) = cx.add_window_view(move |_, _| Bar::new(window, crate::state::detached_poster()));
    let state = cx.update(|_, cx| app_state(cx));
    cx.update(|_, cx| cx.set_global(source_build(&state, Status::Ready("0.2.0".into()), dir.path())));
    let synced = |core: &Core, cx: &mut VisualTestContext| {
        bar.update(cx, |bar, cx| {
            bar.sync(core, Cover::None, false, crate::chrome::default_colors(), cx);
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("update-available").is_some()
    };
    assert!(synced(&core, cx), "a waiting update shows its button");
    core.update_settings(|settings| settings.set_interface_element_visible(InterfaceElement::Updates, false));
    assert!(!synced(&core, cx), "the element's toggle hides it");
}

/// Opens another window that draws alerts, in front of the test's window.
fn another_window_in_front(cx: &mut VisualTestContext) -> AnyWindowHandle {
    let handle = cx.update(|_, cx| {
        cx.open_window(gpui_kit::WindowOptions::default(), |_, cx| {
            cx.new(|_| crate::modal::tests::Host)
        })
        .unwrap()
    });
    cx.update(|_, cx| {
        handle.update(cx, |_, window, _| window.activate_window()).unwrap();
    });
    cx.run_until_parked();
    handle.into()
}

#[gpui_kit::test]
fn a_status_alert_up_in_one_window_is_not_opened_again_in_another(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let cx = host(cx);
    let _state = cx.update(|_, cx| {
        let state = app_state(cx);
        cx.set_global(source_build(&state, Status::Ready("0.2.0".into()), dir.path()));
        state
    });
    cx.update(show_status);
    cx.run_until_parked();
    let second = another_window_in_front(cx);
    cx.update(|_, cx| control::present(cx));
    cx.run_until_parked();
    assert!(
        cx.update(|_, cx| front_alert(second, cx)).is_none(),
        "the window in front opens no second alert"
    );
    assert_eq!(front(cx).expect("the first alert stays up").heading, "Update ready");
    press(cx, "Later");
    assert_eq!(front(cx), None, "the first window holds one alert");
}

/// With no ngterm window focused, the status comes up in the model's frontmost window, not the first one opened.
#[gpui_kit::test]
fn a_status_with_no_window_focused_comes_up_in_the_frontmost_window(cx: &mut TestAppContext) {
    use crate::deck::{Deck, DeckEnv, Watermarks};
    use crate::terminal::TerminalConfig;
    let dir = tempfile::tempdir().unwrap();
    let cx = host(cx);
    let library = ngterm_core::model::WindowLibrary::seeded("/home/u");
    let id = library.active_window_id().unwrap();
    let state = cx.update(|_, cx| {
        let core = Core::new(
            CoreConfig {
                app: AppIdentity::from_recorded("0.1.0", None),
                capabilities: Vec::new(),
            },
            CoreState {
                library,
                ..CoreState::default()
            },
        );
        let state = cx.new(|_| AppState::new(core));
        cx.set_global(source_build(&state, Status::Ready("0.2.0".into()), dir.path()));
        state
    });
    let launcher: crate::pane::Launcher = Rc::new(|_| Box::new(|_| Err(ngterm_term::PaneError::Closed)));
    let env = Rc::new(DeckEnv::new(
        crate::pane::PaneContext {
            socket: dir.path().join("control.sock").to_string_lossy().into_owned(),
            program_version: "1.2.3".into(),
        },
        launcher,
        TerminalConfig::default(),
        crate::state::detached_poster(),
        Watermarks {
            state_dir: dir.path().to_owned(),
            config_with: Rc::new(|_| TerminalConfig::default()),
        },
    ));
    let frontmost: AnyWindowHandle = cx
        .update(|_, cx| {
            cx.open_window(gpui_kit::WindowOptions::default(), |window, cx| {
                let deck = cx.new(|_| Deck::new(id, Rc::clone(&env)));
                cx.new(|cx| WindowView::new(id, deck, crate::state::detached_poster(), 0, window, cx))
            })
        })
        .unwrap()
        .into();
    cx.update(|window, _| window.activate_window());
    cx.deactivate_window();
    assert_eq!(cx.update(|_, cx| cx.active_window()), None);
    cx.update(|_, cx| control::present(cx));
    cx.run_until_parked();
    assert_eq!(front(cx), None, "the first window opened stays clear");
    let alert = cx.update(|_, cx| front_alert(frontmost, cx).map(|alert| alert.read(cx).spec().clone()));
    assert_eq!(
        alert.expect("the frontmost window shows the status").heading,
        "Update ready"
    );
    drop(state);
}
