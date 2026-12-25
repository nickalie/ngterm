//! Phones that lead a pane (upstream's `PresentationDeviceTests` and the phone cases of `AppStoreOpenWorkTests`, #1179,
//! #1186, #1250 and #1251): the cover and the tree name the device, a phone takes asks but no overlay and no pick, the
//! terminal look goes to it by the switch, and a desktop viewer reports what it shows and whether it is in use.

use std::rc::Rc;
use std::time::{Duration, Instant};

use ngterm_host::HostActivity;
use ngterm_host::fakes::FakeActivity;
use ngterm_proto::Args;
use ngterm_proto::command::SessionCmd;
use serde_json::{Value, json};
use uuid::Uuid;

use super::held_interactions::{ask, batch, headless, opened_id, pick};
use super::remote::{self, Viewer, ask_result, set_lead, subscribe_with};
use super::remote_leads::{claimant, report};
use super::remote_page::Origin;
use super::{Fixture, args, viewer, wire};
use crate::persist::settings::AppSettings;
use crate::remote::frames::{Body, PresentationAppearance};
use crate::remote::hub::{HELD_KINDS, JOB_TOKEN_KIND, PICK_KINDS, SUPPORTED_KINDS, VIEW_REPORT_KIND};
use crate::settings_model::SettingsChange;
use crate::windows::WindowState;
use crate::zoom::{SurfaceId, ZoomSurface};

/// Upstream's `phoneKinds` without the page kinds.
const PHONE_KINDS: [&str; 12] = [
    "status",
    "status.clear",
    "context",
    "layout",
    "ask.form",
    "ask.other",
    "pending.snapshot",
    "lead.report",
    "offer.id",
    "ended",
    "asks.only",
    "appearance",
];

fn phone_listing(core: &mut crate::Core, session: Uuid, device: &str, kinds: &[&str]) -> (u64, Viewer) {
    let hello = json!({"kind": "hello", "gen": 0, "rev": 0,
        "hello": {"version": 1, "kinds": kinds, "mode": "mirror", "device": device}});
    subscribe_with(core, session, &serde_json::to_vec(&hello).unwrap())
}

/// A phone of `origin`'s session that leads `leads`, with the kinds of a real one: no `job.token` and no pick kinds.
fn phone(origin: &mut Origin, leads: &[Uuid]) -> (u64, Viewer) {
    leading_phone(origin, leads, &PHONE_KINDS)
}

/// A [`phone`] that also lists every kind that a pick and held work need, so only its `asks.only` keeps them from it.
fn phone_listing_picks(origin: &mut Origin, leads: &[Uuid]) -> (u64, Viewer) {
    let kinds = [&PHONE_KINDS[..], &PICK_KINDS, &[JOB_TOKEN_KIND]].concat();
    leading_phone(origin, leads, &kinds)
}

fn leading_phone(origin: &mut Origin, leads: &[Uuid], kinds: &[&str]) -> (u64, Viewer) {
    let session = origin.session();
    let (serial, viewer) = phone_listing(&mut origin.live.fixture.core, session, "iphone", kinds);
    report(origin, serial, &viewer, leads);
    (serial, viewer)
}

fn title(origin: &mut Origin, pane: Uuid) -> &'static str {
    origin.live.fixture.core.pane_lead_cover(&wire(pane)).unwrap().title
}

fn left_surface(node: &Value) -> Value {
    node["surfaces"][0].clone()
}

fn program(origin: &mut Origin) {
    let opened = origin.overlay(SessionCmd::OverlayOpen, |a| a.command = Some("sleep 9".to_owned()));
    assert!(opened.ok, "{opened:?}");
    origin.live.fixture.core.commit();
}

#[test]
fn the_cover_and_the_tree_name_the_device_that_leads_the_pane() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let (session, left) = (origin.session(), origin.live.left);
    for (device, expected, wired) in [
        ("iphone", "In use from iPhone", json!("iphone")),
        ("android", "In use from Android", json!("android")),
        ("toaster", "In use from another machine", Value::Null),
    ] {
        let (serial, viewer) = phone_listing(&mut origin.live.fixture.core, session, device, &PHONE_KINDS);
        report(&mut origin, serial, &viewer, &[left]);
        assert_eq!(title(&mut origin, left), expected);
        assert_eq!(left_surface(&origin.node())["device"], wired);
        origin.live.fixture.core.presentation_closed(serial);
        assert_eq!(
            title(&mut origin, left),
            "In use from another machine",
            "the phone left"
        );
    }
    let (_, _phone) = phone(&mut origin, &[left]);
    claimant(&mut origin, &[left]);
    assert_eq!(
        title(&mut origin, left),
        "In use from another machine",
        "a newer desktop claim"
    );
}

#[test]
fn a_pane_this_machine_leads_names_no_device() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    phone(&mut origin, &[left]);
    assert_eq!(left_surface(&origin.node())["device"], "iphone");
    set_lead(&mut origin.live.fixture.core, left, "leader");
    assert_eq!(left_surface(&origin.node()).get("device"), None);
}

#[test]
fn an_attached_row_names_the_device_by_its_own_pane_until_its_stream_drops() {
    let mut row = viewer::viewer_with(false);
    let pane = row.session().pane_identity;
    row.connect(&json!({"leadDevices": {"panes": {wire(row.origin.0): "iphone"}}}));
    set_lead(&mut row.fixture.core, pane, "follower");
    let title = |row: &viewer::Viewer| row.fixture.core.pane_lead_cover(&wire(pane)).unwrap().title;
    assert_eq!(title(&row), "In use from iPhone");
    assert_eq!(left_surface(&row.node())["device"], "iphone");
    let android = json!({"kind": "lead.device", "devices": {"panes": {wire(row.origin.0): "android"}}});
    row.frame(android);
    assert_eq!(title(&row), "In use from Android");
    let key = row.link().0.borrow().key.unwrap();
    row.fixture.core.viewer_closed(key, "gone");
    row.fixture.core.commit();
    assert_eq!(title(&row), "In use on the machine it runs on");
}

/// Upstream's `whileAPhoneLeadsAMacKeepsOverlaysAndPicksAndHandsItsAskAndPageToThePhone`, without the page.
#[test]
fn a_desktop_keeps_overlays_and_picks_and_hands_the_ask_to_the_phone_that_leads() {
    for desktop_led_first in [true, false] {
        let mut origin = Origin::new(false, &SUPPORTED_KINDS);
        let left = origin.live.left;
        let desktop = desktop_led_first.then(|| claimant(&mut origin, &[left]).1);
        let (_, phone) = phone_listing_picks(&mut origin, &[left]);
        assert_eq!(left_surface(&origin.node()).get("remote"), None, "no overlay goes out");

        program(&mut origin);
        assert_eq!(origin.node()["overlay"], true, "the overlay is drawn here");
        pick(&mut origin.live);
        origin.live.fixture.core.commit();
        let id = opened_id(&ask(&mut origin.live, "terminal", |_| {}));

        assert_eq!(phone.last("ask.request").unwrap()["ask"]["id"], json!(id));
        for viewer in [Some(&phone), Some(&origin.presenter), desktop.as_ref()]
            .into_iter()
            .flatten()
        {
            assert!(viewer.last("overlay.request").is_none());
            assert!(viewer.last("pick.request").is_none());
        }
    }
}

#[test]
fn an_ask_that_a_desktop_viewer_shows_moves_to_a_phone_without_a_job_token() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (_, desktop) = claimant(&mut origin, &[left]);
    let id = opened_id(&ask(&mut origin.live, "terminal", |_| {}));
    assert!(desktop.last("ask.request").is_some());

    let (_, phone) = phone(&mut origin, &[left]);

    assert_eq!(phone.last("ask.request").unwrap()["ask"]["id"], json!(id));
    assert!(desktop.last("ask.dismiss").is_some());
}

#[test]
fn a_pick_that_a_desktop_viewer_shows_stays_there_when_a_phone_takes_the_lead() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (_, desktop) = claimant(&mut origin, &[left]);
    pick(&mut origin.live);
    origin.live.fixture.core.commit();

    let (_, phone) = phone_listing_picks(&mut origin, &[left]);

    assert!(desktop.last("pick.request").is_some());
    assert!(desktop.last("pick.dismiss").is_none());
    assert!(phone.last("pick.request").is_none());
}

#[test]
fn an_open_pick_of_a_headless_origin_moves_past_the_phone_to_the_older_desktop_that_leads() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    origin.live.fixture.core.set_presenter_only();
    let left = origin.live.left;
    let (_, older) = claimant(&mut origin, &[left]);
    let (serial, holder) = claimant(&mut origin, &[left]);
    let id = pick(&mut origin.live);
    let (_, phone) = phone_listing_picks(&mut origin, &[left]);
    assert!(holder.last("pick.request").is_some() && holder.last("pick.dismiss").is_none());
    assert!(older.last("pick.request").is_none());

    report(&mut origin, serial, &holder, &[]);

    assert_eq!(older.last("pick.request").unwrap()["pick"]["id"], json!(id));
    assert!(holder.last("pick.dismiss").is_some());
    assert!(phone.last("pick.request").is_none());
}

/// A headless origin draws nothing, so what a phone cannot take goes to an older claimant, then to the presenter, and
/// waits when there is none.
#[test]
fn a_headless_origin_passes_the_phone_by_for_overlays_and_picks() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    origin.live.fixture.core.set_presenter_only();
    let left = origin.live.left;
    let (_, older) = claimant(&mut origin, &[left]);
    let (_, phone) = phone_listing_picks(&mut origin, &[left]);
    program(&mut origin);
    pick(&mut origin.live);
    assert!(older.last("overlay.request").is_some());
    assert!(older.last("pick.request").is_some());
    assert!(origin.presenter.last("overlay.request").is_none());
    assert!(phone.last("overlay.request").is_none() && phone.last("pick.request").is_none());

    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    origin.live.fixture.core.set_presenter_only();
    let left = origin.live.left;
    phone_listing_picks(&mut origin, &[left]);
    program(&mut origin);
    pick(&mut origin.live);
    assert!(origin.presenter.last("overlay.request").is_some());
    assert!(origin.presenter.last("pick.request").is_some());
}

#[test]
fn held_work_waits_past_a_phone_which_gets_the_held_ask_without_a_job_token() {
    let mut live = headless();
    let (session, left) = (live.session, live.left);
    let id = opened_id(&ask(&mut live, "gui", |_| {}));
    let picked = pick(&mut live);
    let opened = live.fixture.session(
        SessionCmd::OverlayOpen,
        Some(&wire(session)),
        args(|a: &mut Args| a.command = Some("sleep 9".to_owned())),
    );
    assert!(opened.ok, "{opened:?}");
    live.fixture.core.commit();

    let core = &mut live.fixture.core;
    let (serial, phone) = phone_listing(core, session, "iphone", &PHONE_KINDS);
    let lead = json!({"kind": "lead.report", "lead": {"leaders": [wire(left)]}});
    core.presentation_line(serial, &remote::frame(&phone, &lead));
    core.commit();

    match batch(&phone).as_slice() {
        [Body::AskRequest(request)] => assert_eq!(request.id, id),
        other => panic!("only the ask goes to the phone: {other:?}"),
    }
    let (_, desktop) = super::held_interactions::present(&mut live, &SUPPORTED_KINDS);
    let handed = batch(&desktop);
    assert!(
        handed
            .iter()
            .any(|body| matches!(body, Body::PickRequest(request) if request.id == picked)),
        "{handed:?}"
    );
    assert!(
        handed.iter().any(|body| matches!(body, Body::OverlayRequest(_))),
        "{handed:?}"
    );
    assert!(HELD_KINDS.iter().any(|kind| !PHONE_KINDS.contains(kind)));
}

#[test]
fn an_ask_of_a_lost_phone_comes_home() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let presenter = origin.serial;
    origin.live.fixture.core.presentation_closed(presenter);
    let (serial, phone) = phone(&mut origin, &[left]);
    let id = opened_id(&ask(&mut origin.live, "terminal", |_| {}));
    assert!(phone.last("ask.request").is_some());
    origin.live.fixture.core.presentation_closed(serial);
    origin.live.fixture.core.commit();
    assert_eq!(origin.node()["ask"].get("remote"), None);
    assert_eq!(ask_result(&mut origin.live.fixture.core, &id)["result"], "pending");
}

fn look(background: &str) -> PresentationAppearance {
    PresentationAppearance {
        background: Some(background.to_owned()),
        palette: vec!["#000000".to_owned(); 16],
        ..PresentationAppearance::default()
    }
}

fn share_look(origin: &mut Origin, on: bool) {
    let core = &mut origin.live.fixture.core;
    assert!(core.change_settings(SettingsChange::PhonesUseTheme(on)));
    core.commit();
}

#[test]
fn the_look_goes_only_to_a_phone_only_with_the_switch_on_and_only_when_it_changed() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    origin.live.fixture.core.set_terminal_look(&look("#101010"));
    origin.live.fixture.core.commit();
    let (_, phone) = phone(&mut origin, &[]);
    let none = json!({"palette": []});
    assert_eq!(phone.last("snapshot").unwrap()["snapshot"]["appearance"], none);
    assert!(phone.last("appearance").is_none());

    share_look(&mut origin, true);
    origin.live.fixture.core.commit();
    origin.live.fixture.core.set_terminal_look(&look("#101010"));
    origin.live.fixture.core.commit();
    origin.live.fixture.core.set_terminal_look(&look("#f0f0f0"));
    origin.live.fixture.core.commit();
    share_look(&mut origin, false);

    let sent: Vec<Value> = phone
        .frames("appearance")
        .iter()
        .map(|frame| frame["appearance"]["background"].clone())
        .collect();
    assert_eq!(sent, [json!("#101010"), json!("#f0f0f0"), Value::Null]);
    assert!(origin.presenter.last("appearance").is_none());
    assert_eq!(
        origin.presenter.last("snapshot").unwrap()["snapshot"].get("appearance"),
        None
    );
}

#[test]
fn an_origin_that_draws_nothing_sends_no_look() {
    let mut live = headless();
    let session = live.session;
    let (_, phone) = phone_listing(&mut live.fixture.core, session, "iphone", &PHONE_KINDS);
    assert_eq!(phone.last("snapshot").unwrap()["snapshot"].get("appearance"), None);
}

fn view_reports(row: &viewer::Viewer) -> Vec<Value> {
    row.sent(VIEW_REPORT_KIND)
        .iter()
        .map(|frame| frame["view"].clone())
        .collect()
}

#[test]
fn a_row_reports_its_shown_pane_and_the_use_of_this_machine_to_its_origin() {
    let mut row = viewer::viewer_with(false);
    let activity = Rc::new(FakeActivity::default());
    row.fixture.core.set_activity_source(activity.clone());
    let window = row.fixture.window;
    let pane = wire(row.origin.0);
    row.connect_listing(&["layout", VIEW_REPORT_KIND], &json!({}));
    let idle = json!({"panes": [], "inUse": true});
    assert_eq!(
        view_reports(&row),
        std::slice::from_ref(&idle),
        "no window shows it yet"
    );

    row.fixture.core.set_window_state(window, Some(WindowState::default()));
    row.fixture.core.commit();
    let shown = json!({"panes": [pane], "inUse": true});
    assert_eq!(view_reports(&row).last(), Some(&shown));

    let minimized = WindowState {
        minimized: Some(true),
        ..WindowState::default()
    };
    row.fixture.core.set_window_state(window, Some(minimized));
    row.fixture.core.commit();
    assert_eq!(view_reports(&row).last(), Some(&idle));

    row.fixture.core.set_window_state(window, Some(WindowState::default()));
    let local = row.session().pane_identity;
    set_lead(&mut row.fixture.core, local, "follower");
    row.fixture.core.commit();
    assert_eq!(view_reports(&row).last(), Some(&idle), "a cover hides the pane");
    set_lead(&mut row.fixture.core, local, "leader");
    row.fixture.core.commit();
    assert_eq!(view_reports(&row).last(), Some(&shown));

    activity.set(HostActivity {
        locked: true,
        ..HostActivity::default()
    });
    row.fixture.core.commit();
    let away = json!({"panes": [], "inUse": false});
    assert_eq!(view_reports(&row).last(), Some(&away));
    let count = view_reports(&row).len();
    row.fixture.core.remote_tick(Instant::now() + Duration::from_secs(20));
    assert_eq!(
        view_reports(&row).len(),
        count,
        "nothing repeats on a machine not in use"
    );
}

#[test]
fn the_inactivity_time_of_the_settings_decides_the_use() {
    let mut row = viewer::viewer_with(false);
    let activity = Rc::new(FakeActivity::default());
    activity.set(HostActivity {
        idle: Some(Duration::from_secs(180)),
        ..HostActivity::default()
    });
    let core = &mut row.fixture.core;
    assert_eq!(core.machine_in_use(), None, "no source");
    core.set_activity_source(activity);
    assert_eq!(core.machine_in_use(), Some(true));
    for (minutes, expected) in [(Some(2), false), (Some(5), true), (Some(2), false), (None, true)] {
        assert!(core.change_settings(SettingsChange::IdleMinutes(minutes)));
        assert_eq!(core.machine_in_use(), Some(expected), "{minutes:?}");
    }
    core.change_settings(SettingsChange::IdleMinutes(Some(3)));
    assert_eq!(core.settings().idle_minutes, None, "no choice of the list");
}

#[test]
fn the_inactivity_time_has_upstreams_key_in_the_settings_file() {
    let settings: AppSettings = serde_json::from_value(json!({"macIdleMinutes": 5})).unwrap();
    assert_eq!(settings.effective_idle_minutes(), Some(5));
    assert_eq!(serde_json::to_value(&settings).unwrap()["macIdleMinutes"], 5);
}

#[test]
fn a_zoom_and_the_dashboard_decide_which_panes_the_window_shows() {
    let mut fixture = Fixture::new(1);
    let (window, first, second) = (fixture.window, fixture.sessions[0], fixture.sessions[1]);
    let right = fixture
        .store_mut()
        .unwrap()
        .session_mut(first)
        .unwrap()
        .split_pane_identity
        .get_or_insert_with(Uuid::new_v4)
        .to_owned();
    fixture.store_mut().unwrap().select_session(Some(first));
    fixture.core.set_window_state(window, Some(WindowState::default()));
    let left = |fixture: &Fixture, id| fixture.store().session(id).unwrap().pane_identity;
    let shown = |fixture: &Fixture, id, pane| fixture.core.pane_shown(fixture.store().session(id).unwrap(), pane);
    let (first_left, second_left) = (left(&fixture, first), left(&fixture, second));
    assert!(shown(&fixture, first, first_left) && !shown(&fixture, second, second_left));
    assert!(!shown(&fixture, first, Uuid::new_v4()), "no pane of the session");

    let target = SurfaceId {
        session: first,
        surface: ZoomSurface::Split,
    };
    fixture.core.set_zoom_target(window, Some(target));
    assert!(shown(&fixture, first, right) && !shown(&fixture, first, first_left));

    fixture.core.set_zoom_target(window, None);
    fixture.store_mut().unwrap().select_session(Some(second));
    fixture.store_mut().unwrap().select_session(Some(first));
    fixture.core.toggle_dashboard(window);
    assert!(fixture.core.dashboard(window).is_some());
    assert!(shown(&fixture, second, second_left), "a cell of the grid");
}
