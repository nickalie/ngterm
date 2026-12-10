//! `update.check` and `version`'s `updates` (upstream's `ControlDispatcherUpdateTests`, `ControlPayloadsTests`,
//! `SocketClientTests.formatsTheUpdateScheduleOnVersion` and `ServerCommandPolicyTests`), over a fake updater.

use std::cell::RefCell;
use std::rc::Rc;

use ngterm_proto::command::UpdateCmd;
use ngterm_proto::{Args, Command, ControlUpdateStatus, Request, Response};
use serde_json::json;

use super::{Fixture, args, failure};
use crate::commands::update::{BUSY, CheckAnswer, NO_FEED, UpdateHost, format_status, host_name};
use crate::dispatch::Dispatched;
use crate::persist::settings::AppSettings;

#[derive(Default)]
struct Updater {
    available: bool,
    last_check: Option<f64>,
    checks: usize,
    answer: Option<CheckAnswer>,
}

#[derive(Clone, Default)]
struct FakeHost(Rc<RefCell<Updater>>);

impl UpdateHost for FakeHost {
    fn available(&self) -> bool {
        self.0.borrow().available
    }

    fn last_check(&self) -> Option<f64> {
        self.0.borrow().last_check
    }

    fn host_name(&self) -> String {
        "box".to_owned()
    }

    fn begin_check(&self) {
        self.0.borrow_mut().checks += 1;
    }

    fn answer(&self) -> Option<CheckAnswer> {
        self.0.borrow_mut().answer.take()
    }
}

fn with_updater(available: bool, settings: AppSettings) -> (Fixture, FakeHost) {
    let mut fixture = Fixture::with_settings(0, settings);
    let host = FakeHost::default();
    host.0.borrow_mut().available = available;
    fixture.core.set_update_host(Box::new(host.clone()));
    (fixture, host)
}

fn check() -> Request {
    Request::new(Command::Update(UpdateCmd::Check))
}

/// Runs a pending check until the fake answers it.
fn answered(fixture: &mut Fixture, host: &FakeHost, answer: CheckAnswer) -> Response {
    let Dispatched::Pending { resume, .. } = fixture.core.begin(&check()) else {
        panic!("the check answered before the updater did")
    };
    let Dispatched::Pending { resume, .. } = resume(&mut fixture.core) else {
        panic!("the check answered before the updater did")
    };
    host.0.borrow_mut().answer = Some(answer);
    resume(&mut fixture.core).finish_now(&mut fixture.core)
}

fn text(response: &Response) -> &str {
    assert!(response.ok, "{response:?}");
    response
        .result
        .as_ref()
        .and_then(|result| result["text"].as_str())
        .unwrap()
}

#[test]
fn a_check_answers_what_the_updater_found_naming_the_machine() {
    let (mut fixture, host) = with_updater(true, AppSettings::default());
    let found = answered(&mut fixture, &host, CheckAnswer::Found("0.46.0".to_owned()));
    assert_eq!(
        text(&found),
        "ngterm 0.46.0 is available on box; opening the update window"
    );
    let none = answered(&mut fixture, &host, CheckAnswer::NoUpdate);
    assert_eq!(text(&none), "no update offered on box");
    let focused = answered(&mut fixture, &host, CheckAnswer::Focused);
    assert_eq!(text(&focused), "update window opened on box");
    let failed = answered(&mut fixture, &host, CheckAnswer::Failed("offline".to_owned()));
    assert_eq!(failed, failure("update check failed on box: offline"));
    let busy = answered(&mut fixture, &host, CheckAnswer::Busy);
    assert_eq!(busy, failure("an update check is already running"));
    assert_eq!(host.0.borrow().checks, 5);
}

/// Upstream's `updateCheckRoutesToActionsAndKeepsTheReply`: a second check while one waits is refused, and the first
/// still gets its answer.
#[test]
fn a_check_while_another_waits_is_refused_as_busy() {
    let (mut fixture, host) = with_updater(true, AppSettings::default());
    let Dispatched::Pending { resume, .. } = fixture.core.begin(&check()) else {
        panic!("the check answered before the updater did")
    };
    assert_eq!(fixture.core.dispatch(&check()), failure(BUSY));
    assert_eq!(host.0.borrow().checks, 1);
    assert!(format!("{:?}", fixture.core).contains("UpdateRuntime { host: true, checking: true }"));
    host.0.borrow_mut().answer = Some(CheckAnswer::NoUpdate);
    let first = resume(&mut fixture.core).finish_now(&mut fixture.core);
    assert_eq!(text(&first), "no update offered on box");
    host.0.borrow_mut().answer = Some(CheckAnswer::NoUpdate);
    assert!(fixture.core.dispatch(&check()).ok);
}

/// Upstream's `updateCheckRefusesATargetOrWindowBeforeAnyAction`.
#[test]
fn a_check_refuses_a_target_or_window_before_the_updater_hears_of_it() {
    let (mut fixture, host) = with_updater(true, AppSettings::default());
    let refusal = failure("update.check takes no target or --window");
    assert_eq!(
        fixture.send(Command::Update(UpdateCmd::Check), Some("active"), Args::default()),
        refusal
    );
    let windowed = args(|args| args.window = Some("w1".to_owned()));
    assert_eq!(fixture.send(Command::Update(UpdateCmd::Check), None, windowed), refusal);
    assert_eq!(host.0.borrow().checks, 0);
}

#[test]
fn a_build_that_cannot_update_refuses_the_check_and_reports_no_schedule() {
    let (mut fixture, host) = with_updater(false, AppSettings::default());
    host.0.borrow_mut().last_check = Some(5.0);
    assert_eq!(fixture.core.dispatch(&check()), failure(NO_FEED));
    assert_eq!(NO_FEED, "update checks are off: this build has no update feed");
    assert_eq!(host.0.borrow().checks, 0);
    let version = fixture.send(Command::Version, None, Args::default());
    assert!(version.result.as_ref().unwrap().get("updates").is_none(), "{version:?}");
}

/// Upstream's `aHostWithoutAnUpdaterRefusesByName`.
#[test]
fn a_core_with_no_updater_refuses_the_check_by_name_and_reports_no_schedule() {
    let mut fixture = Fixture::new(0);
    assert_eq!(
        fixture.core.dispatch(&check()),
        failure("update.check is not supported by this host")
    );
    let version = fixture.send(Command::Version, None, Args::default());
    assert!(version.result.as_ref().unwrap().get("updates").is_none(), "{version:?}");
}

#[test]
fn version_reports_the_check_mode_from_settings_and_the_last_check() {
    let (mut fixture, host) = with_updater(true, AppSettings::default());
    let version = fixture.send(Command::Version, None, Args::default());
    assert_eq!(version.result.unwrap()["updates"], json!({"automaticChecks": true}));

    host.0.borrow_mut().last_check = Some(1_794_870_000.0);
    let manual = AppSettings {
        auto_update: Some(false),
        ..AppSettings::default()
    };
    fixture.core.update_settings(|settings| *settings = manual);
    let version = fixture.send(Command::Version, None, Args::default());
    assert_eq!(
        version.result.unwrap()["updates"],
        json!({"automaticChecks": false, "lastCheck": 1_794_870_000.0})
    );
}

/// Upstream's `ServerCommandPolicyTests` ("the Mac app's own updater"): checked before any updater is asked.
#[test]
fn ngterm_headless_refuses_the_check() {
    let (mut fixture, host) = with_updater(true, AppSettings::default());
    fixture.core.set_presenter_only();
    assert_eq!(
        fixture.core.dispatch(&check()),
        failure("update.check is not available on ngterm-headless")
    );
    assert_eq!(host.0.borrow().checks, 0);
}

#[test]
fn the_machine_goes_by_its_hostname_without_the_mdns_suffix() {
    assert_eq!(host_name(Some("studio.local".to_owned())), "studio");
    assert_eq!(host_name(Some("box.lan".to_owned())), "box.lan");
    assert_eq!(host_name(Some(String::new())), "this machine");
    assert_eq!(host_name(None), "this machine");
}

/// Upstream's `formatsTheUpdateScheduleOnVersion`.
#[test]
fn the_cli_line_names_the_mode_and_the_last_check_in_utc() {
    let at = |automatic_checks, last_check| {
        format_status(&ControlUpdateStatus {
            automatic_checks,
            last_check,
        })
    };
    assert_eq!(
        at(true, Some(0.0)),
        "updates: automatic, last checked 1970-01-01T00:00:00Z"
    );
    assert_eq!(at(false, None), "updates: manual, never checked");
    assert_eq!(
        at(true, Some(1_796_128_154.9)),
        "updates: automatic, last checked 2026-12-01T12:29:14Z"
    );
}
