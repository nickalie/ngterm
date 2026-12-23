//! A rename of an attached session on its origin (upstream's `RemotePresentationClientTests`, `PresentationHubTests`,
//! `RemotePresentationStateTests` and `AppStoreNameSanitizeTests` at #1196), over the fake bridge and a fake stream.

use std::time::{Duration, Instant};

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Command, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::attached_forward_rows::hud_message;
use super::live::{Live, live};
use super::remote::{self, frame, subscribe_listing};
use super::viewer::{Viewer, viewer_with};
use super::{args, failure, wire};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::remote::frames::PresentationName;
use crate::remote::origin_rename::{CLOSING, NOT_CONNECTED, NOT_PRESENTER, RENAME_TIMEOUT, TOO_LONG, UNCONFIRMED};
use crate::sidebar_actions::SidebarAction;

const NAMES: [&str; 3] = ["status", "name", "lead.report"];

// MARK: - the viewer

fn begin(viewer: &mut Viewer, name: &str) -> Dispatched {
    let request = Request {
        cmd: Command::Session(SessionCmd::Rename),
        target: Some(wire(viewer.session)),
        args: Some(args(|a| a.name = Some(name.to_owned()))),
    };
    viewer.fixture.core.begin(&request)
}

/// The answer of a rename that waits for nothing.
fn renamed(viewer: &mut Viewer, name: &str) -> Response {
    match begin(viewer, name) {
        Dispatched::Done(response) => response,
        Dispatched::Pending { .. } => panic!("the rename waits for the origin"),
    }
}

fn resume(core: &mut Core, dispatched: Dispatched) -> Dispatched {
    match dispatched {
        Dispatched::Pending { resume, .. } => resume(core),
        done @ Dispatched::Done(_) => done,
    }
}

fn answered(viewer: &mut Viewer, dispatched: Dispatched) -> Response {
    match resume(&mut viewer.fixture.core, dispatched) {
        Dispatched::Done(response) => response,
        Dispatched::Pending { .. } => panic!("the rename still waits"),
    }
}

/// A row that presents its session, whose origin takes renames and gives it `snapshot`'s name.
fn presenter(snapshot: &Value) -> Viewer {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&NAMES, snapshot);
    viewer.frame(json!({"kind": "presenter.granted"}));
    viewer
}

fn shown(viewer: &Viewer) -> String {
    viewer.session().display_name()
}

fn sent(viewer: &Viewer) -> Vec<Value> {
    viewer
        .sent("rename")
        .iter()
        .map(|frame| frame["rename"].clone())
        .collect()
}

fn answer(viewer: &mut Viewer, result: &Value) {
    viewer.frame(json!({"kind": "rename.result", "rename": result}));
}

#[test]
fn a_rename_waits_for_the_origin_and_shows_the_name_that_it_confirms() {
    let mut viewer = presenter(&json!({"name": "build"}));
    let waits = begin(&mut viewer, "  api\u{7}  ");
    assert_eq!(sent(&viewer), [json!({"id": 1, "name": "api"})]);
    let waits = resume(&mut viewer.fixture.core, waits);
    assert!(matches!(waits, Dispatched::Pending { .. }), "no answer yet");
    assert_eq!(
        shown(&viewer),
        "build",
        "the row keeps its name until the origin confirms"
    );

    answer(&mut viewer, &json!({"id": 1, "name": "api"}));
    assert_eq!(shown(&viewer), "api");
    let row = wire(viewer.session);
    let response = answered(&mut viewer, waits);
    assert_eq!(response.result, Some(json!({"id": row})), "{response:?}");

    viewer.frame(json!({"kind": "name", "name": "web"}));
    assert_eq!(shown(&viewer), "web", "a later rename on the origin shows here");
}

#[test]
fn an_accepted_rename_replaces_a_name_given_here_before() {
    let mut viewer = presenter(&json!({"name": "build"}));
    let session = viewer.session;
    viewer.fixture.store_mut().unwrap().rename_session(session, "mine");
    viewer.frame(json!({"kind": "name", "name": "origin"}));
    assert_eq!(shown(&viewer), "mine", "an alias hides the origin's name");

    let waits = begin(&mut viewer, "");
    answer(&mut viewer, &json!({"id": 1, "name": "", "automaticName": "repo"}));
    assert!(answered(&mut viewer, waits).ok);
    assert_eq!(shown(&viewer), "repo", "a clear shows the origin's automatic name");
    let saved = viewer.fixture.store().snapshot().remote_sessions.unwrap();
    assert_eq!(saved[0].local_name, None);
    viewer.frame(json!({"kind": "name", "name": "", "automaticName": "docs"}));
    assert_eq!(shown(&viewer), "docs", "and follows it");
}

#[test]
fn a_refused_rename_changes_nothing() {
    let mut viewer = presenter(&json!({"name": "build"}));
    let waits = begin(&mut viewer, "api");
    answer(&mut viewer, &json!({"id": 1, "error": CLOSING}));
    assert_eq!(answered(&mut viewer, waits), failure(CLOSING));
    assert_eq!(shown(&viewer), "build");
    // 1024 code points travel once the blanks around them are gone, one more does not
    let widest = "é".repeat(1024);
    assert_eq!(renamed(&mut viewer, &format!("{widest}a")), failure(TOO_LONG));
    let waits = begin(&mut viewer, &format!("   {widest}   "));
    assert!(matches!(waits, Dispatched::Pending { .. }));
    assert_eq!(sent(&viewer).last().unwrap()["name"], json!(widest));
}

#[test]
fn a_rename_the_origin_does_not_answer_is_unconfirmed_and_its_late_answer_is_dropped() {
    let mut viewer = presenter(&json!({"name": "build"}));
    let waits = begin(&mut viewer, "api");
    let core = &mut viewer.fixture.core;
    core.remote_tick(Instant::now() + RENAME_TIMEOUT.checked_sub(Duration::from_secs(2)).unwrap());
    let waits = resume(core, waits);
    assert!(matches!(waits, Dispatched::Pending { .. }), "the origin still has time");
    core.remote_tick(Instant::now() + RENAME_TIMEOUT);
    assert_eq!(answered(&mut viewer, waits), failure(UNCONFIRMED));
    answer(&mut viewer, &json!({"id": 1, "name": "api"}));
    assert_eq!(shown(&viewer), "build");
}

#[test]
fn a_rename_is_unconfirmed_when_its_link_drops_and_refused_while_the_stream_is_not_up() {
    let mut viewer = viewer_with(false);
    assert_eq!(renamed(&mut viewer, "api"), failure(NOT_CONNECTED), "still connecting");
    viewer.connect_listing(&NAMES, &json!({"name": "build"}));
    viewer.frame(json!({"kind": "presenter.granted"}));
    let waits = begin(&mut viewer, "api");
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "ssh exited");
    assert_eq!(answered(&mut viewer, waits), failure(UNCONFIRMED));
    assert_eq!(renamed(&mut viewer, "api"), failure(NOT_CONNECTED));
    assert_eq!(shown(&viewer), "build");
}

#[test]
fn a_mirror_that_leads_no_pane_is_refused() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&NAMES, &json!({"name": "build"}));
    assert_eq!(renamed(&mut viewer, "api"), failure(NOT_PRESENTER));
    assert!(sent(&viewer).is_empty());
}

#[test]
fn a_mirror_that_leads_a_pane_renames_the_session_on_the_origin() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&NAMES, &json!({"name": "build"}));
    let pane = viewer.session().pane_identity;
    remote::set_lead(&mut viewer.fixture.core, pane, "leader");
    viewer.fixture.core.commit();
    let waits = begin(&mut viewer, "api");
    assert_eq!(sent(&viewer), [json!({"id": 1, "name": "api"})]);
    answer(&mut viewer, &json!({"id": 1, "name": "api"}));
    assert!(answered(&mut viewer, waits).ok);
    assert_eq!(shown(&viewer), "api");
}

#[test]
fn an_origin_without_the_kind_keeps_the_rename_here() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({"name": "build"}));
    viewer.frame(json!({"kind": "name", "name": "origin"}));
    assert_eq!(shown(&viewer), "origin");
    assert!(renamed(&mut viewer, "mine").ok);
    assert!(sent(&viewer).is_empty());
    viewer.frame(json!({"kind": "name", "name": "again"}));
    assert_eq!(shown(&viewer), "mine");
    // it takes none after a reconnect either, so a drop changes nothing
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "ssh exited");
    assert!(renamed(&mut viewer, "still mine").ok);
    assert_eq!(shown(&viewer), "still mine");
}

#[test]
fn an_origin_that_sends_no_automatic_name_keeps_the_listed_one_until_a_manual_name_is_cleared() {
    let mut viewer = presenter(&json!({"name": ""}));
    assert_eq!(shown(&viewer), "build", "the name the listing gave");
    viewer.frame(json!({"kind": "name", "name": "api"}));
    assert_eq!(shown(&viewer), "api");
    for _ in 0..2 {
        viewer.frame(json!({"kind": "name", "name": ""}));
        let row = viewer.session();
        assert_eq!(row.custom_name, None, "automatic naming, not the cleared name");
    }
}

#[test]
fn a_sidebar_rename_shows_its_refusal_over_the_selected_row_only() {
    let mut viewer = viewer_with(false);
    let bodies = tempfile::tempdir().unwrap();
    viewer.fixture.core.set_hud_body_dir(bodies.path().to_path_buf());
    let (session, window) = (viewer.session, viewer.fixture.window);
    let rename = |viewer: &mut Viewer| {
        let action = SidebarAction::RenameSession {
            session,
            name: "api".to_owned(),
        };
        assert!(viewer.fixture.core.sidebar_action(window, action));
        viewer.fixture.core.commit();
    };
    let other = viewer
        .fixture
        .store()
        .sessions()
        .find(|row| row.id() != session)
        .unwrap()
        .id();
    viewer.fixture.store_mut().unwrap().select_session(Some(other));
    rename(&mut viewer);
    assert_eq!(hud_message(&viewer), None);
    let notified = format!("{:?}", viewer.fixture.core.take_notifications());
    assert!(
        notified.contains(&format!("Rename Session ({NOT_CONNECTED})")),
        "{notified}"
    );

    viewer.fixture.store_mut().unwrap().select_session(Some(session));
    rename(&mut viewer);
    assert!(hud_message(&viewer).unwrap().contains(NOT_CONNECTED));
    assert_eq!(shown(&viewer), "build");
}

#[test]
fn a_sidebar_rename_goes_to_the_origin() {
    let mut viewer = presenter(&json!({"name": "build"}));
    let (session, window) = (viewer.session, viewer.fixture.window);
    let action = SidebarAction::RenameSession {
        session,
        name: "api".to_owned(),
    };
    assert!(viewer.fixture.core.sidebar_action(window, action));
    assert_eq!(sent(&viewer), [json!({"id": 1, "name": "api"})]);
    assert_eq!(shown(&viewer), "build");
    answer(&mut viewer, &json!({"id": 1, "name": "api"}));
    viewer.fixture.core.remote_tick(Instant::now() + Duration::from_secs(1));
    assert_eq!(shown(&viewer), "api");
    assert_eq!(hud_message(&viewer), None);
}

#[test]
fn a_remote_window_row_and_a_row_from_before_the_stream_keep_their_own_naming() {
    for catalog_owned in [true, false] {
        let mut viewer = viewer_with(false);
        let session = viewer.session;
        let store = viewer.fixture.store_mut().unwrap();
        let mut binding = store
            .session(session)
            .unwrap()
            .remote_presentation()
            .unwrap()
            .binding
            .clone();
        binding.catalog_owned = catalog_owned;
        if !catalog_owned {
            binding.presentation_version = None;
        }
        store.bind_remote(binding, session);
        if catalog_owned {
            store.apply_origin_name(&PresentationName::shown("api"), session);
            assert_eq!(shown(&viewer), "build");
        }
        assert!(renamed(&mut viewer, "mine").ok);
        assert!(sent(&viewer).is_empty());
        assert_eq!(shown(&viewer), "mine");
    }
}

// MARK: - the origin

fn origin_rename(live: &mut Live, name: &str) {
    let sid = wire(live.session);
    let response = live
        .fixture
        .session(SessionCmd::Rename, Some(&sid), args(|a| a.name = Some(name.to_owned())));
    assert!(response.ok, "{response:?}");
    live.fixture.core.commit();
}

fn ask(live: &mut Live, (serial, viewer): &(u64, remote::Viewer), id: i64, name: &str) {
    let rename = frame(viewer, &json!({"kind": "rename", "rename": {"id": id, "name": name}}));
    live.fixture.core.presentation_line(*serial, &rename);
    live.fixture.core.commit();
}

fn results(viewer: &remote::Viewer) -> Vec<Value> {
    viewer
        .frames("rename.result")
        .iter()
        .map(|frame| frame["rename"].clone())
        .collect()
}

#[test]
fn each_viewer_gets_the_name_that_its_hello_asks_for() {
    let mut live = live();
    let session = live.session;
    let folder = live.fixture.store().session(session).unwrap().display_name();
    let (_, named) = subscribe_listing(&mut live.fixture.core, session, "mirror", &NAMES);
    let (_, older) = subscribe_listing(&mut live.fixture.core, session, "mirror", &["status"]);
    let snapshot = |viewer: &remote::Viewer| viewer.last("snapshot").unwrap()["snapshot"].clone();
    assert_eq!(snapshot(&named)["name"], json!(""));
    assert_eq!(snapshot(&named)["automaticName"], json!(folder));
    assert_eq!(snapshot(&older)["name"], json!(folder));
    assert_eq!(snapshot(&older).get("automaticName"), None);

    origin_rename(&mut live, "api");
    origin_rename(&mut live, " api ");
    origin_rename(&mut live, "");
    let received = |viewer: &remote::Viewer| -> Vec<(Value, Value)> {
        let frames = viewer.frames("name");
        frames
            .iter()
            .map(|frame| (frame["name"].clone(), frame["automaticName"].clone()))
            .collect()
    };
    assert_eq!(
        received(&named),
        [(json!("api"), Value::Null), (json!(""), json!(folder))]
    );
    assert_eq!(
        received(&older),
        [(json!("api"), Value::Null), (json!(folder), Value::Null)]
    );
}

/// Upstream's `aNameTooLargeForAFrameStillTravels`.
#[test]
fn a_name_too_large_for_a_frame_still_travels() {
    let mut live = live();
    let session = live.session;
    let (_, viewer) = subscribe_listing(&mut live.fixture.core, session, "mirror", &NAMES);
    origin_rename(&mut live, &"é".repeat(300_000));
    let cut = json!("é".repeat(1024));
    assert_eq!(viewer.last("name").unwrap()["name"], cut);
    assert!(!viewer.closed());
    let (_, late) = subscribe_listing(&mut live.fixture.core, session, "mirror", &NAMES);
    assert_eq!(late.last("snapshot").unwrap()["snapshot"]["name"], cut);
    let stored = live.fixture.store().session(session).unwrap().custom_name.clone();
    assert_eq!(stored.unwrap().chars().count(), 300_000);
}

#[test]
fn the_presenters_rename_is_applied_and_answered_to_it_alone() {
    let mut live = live();
    let session = live.session;
    let presenter = subscribe_listing(&mut live.fixture.core, session, "presenter", &NAMES);
    let acquire = frame(&presenter.1, &json!({"kind": "presenter.acquire"}));
    live.fixture.core.presentation_line(presenter.0, &acquire);
    let mirror = subscribe_listing(&mut live.fixture.core, session, "mirror", &NAMES);
    let older = subscribe_listing(&mut live.fixture.core, session, "mirror", &["status"]);

    ask(&mut live, &mirror, 7, "mirror");
    ask(&mut live, &older, 7, "older");
    assert_eq!(results(&mirror.1), [json!({"id": 7, "error": NOT_PRESENTER})]);
    assert!(results(&older.1).is_empty());
    assert_eq!(live.fixture.store().session(session).unwrap().custom_name, None);

    let folder = live.fixture.store().session(session).unwrap().display_name();
    ask(&mut live, &presenter, 1, "  web\u{7} ");
    ask(&mut live, &presenter, 2, "web");
    ask(&mut live, &presenter, 3, " ");
    assert_eq!(
        results(&presenter.1),
        [
            json!({"id": 1, "name": "web"}),
            json!({"id": 2, "name": "web"}),
            json!({"id": 3, "name": "", "automaticName": folder}),
        ]
    );
    assert_eq!(results(&mirror.1).len(), 1);
    assert_eq!(mirror.1.frames("name").len(), 2, "every viewer follows the name");
}

#[test]
fn a_viewer_that_leads_a_pane_renames_the_session_beside_the_presenter() {
    let mut live = live();
    let session = live.session;
    let lead = subscribe_listing(&mut live.fixture.core, session, "mirror", &NAMES);
    let report = json!({"kind": "lead.report", "lead": {"leaders": [wire(Uuid::new_v4())]}});
    live.fixture.core.presentation_line(lead.0, &frame(&lead.1, &report));
    ask(&mut live, &lead, 3, "api");
    assert_eq!(results(&lead.1), [json!({"id": 3, "name": "api"})]);
}

#[test]
fn a_rename_of_a_session_in_its_close_grace_is_refused() {
    let mut live = live();
    let session = live.session;
    let presenter = subscribe_listing(&mut live.fixture.core, session, "presenter", &NAMES);
    let acquire = frame(&presenter.1, &json!({"kind": "presenter.acquire"}));
    live.fixture.core.presentation_line(presenter.0, &acquire);
    let soft = args(|a| a.undoable = Some(true));
    assert!(live.fixture.session(SessionCmd::Close, Some(&wire(session)), soft).ok);
    live.fixture.core.commit();
    ask(&mut live, &presenter, 8, "api");
    assert_eq!(results(&presenter.1), [json!({"id": 8, "error": CLOSING})]);
}
