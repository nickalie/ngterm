//! Work routed to the viewer leading each pane (upstream's `AppStoreRemoteOverlayTests`, `AppStoreRemotePageTests`,
//! `AppStoreRemoteAskTests` and `AppStoreTreeProjectionTests` cases of #1012): a viewer's `lead.report` claims the
//! panes it leads, so new work on a pane goes to that viewer, else to the presenter; follow-ups go to the viewer that
//! got the work, only that viewer answers it, and losing a viewer takes back only its own work.

use ngterm_proto::command::{AskCmd, SessionCmd};
use ngterm_proto::{Args, AskButton, Command, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::remote::{Viewer, ask_result, frame, node, set_lead, subscribe_listing};
use super::remote_page::Origin;
use super::{args, failure, wire};
use crate::remote::hub::{LEAD_REPORT_KIND, SUPPORTED_KINDS};
use crate::remote::status_clear::STATUS_CLEAR_KIND;

const FILE: &str = "/tmp/docs/index.html";

/// A viewer of `origin`'s session that does not take the presenter role and reports that it leads `leads`.
pub(super) fn claimant(origin: &mut Origin, leads: &[Uuid]) -> (u64, Viewer) {
    let session = origin.session();
    let core = &mut origin.live.fixture.core;
    let (serial, viewer) = subscribe_listing(core, session, "presenter", &SUPPORTED_KINDS);
    report(origin, serial, &viewer, leads);
    (serial, viewer)
}

pub(super) fn report(origin: &mut Origin, serial: u64, viewer: &Viewer, leads: &[Uuid]) {
    let leaders: Vec<String> = leads.iter().map(|pane| wire(*pane)).collect();
    let body = json!({"kind": "lead.report", "lead": {"leaders": leaders}});
    let core = &mut origin.live.fixture.core;
    core.presentation_line(serial, &frame(viewer, &body));
    core.commit();
}

pub(super) fn right(origin: &Origin) -> Uuid {
    let session = origin.session();
    origin
        .live
        .fixture
        .store()
        .session(session)
        .unwrap()
        .split_pane_identity
        .unwrap()
}

fn program(origin: &mut Origin, pane: &str) {
    let opened = origin.overlay(SessionCmd::OverlayOpen, |a| {
        a.command = Some("sleep 9".to_owned());
        a.pane = Some(pane.to_owned());
    });
    assert!(opened.ok, "{opened:?}");
    origin.live.fixture.core.commit();
}

fn jobs(viewer: &Viewer) -> Vec<Value> {
    viewer
        .frames("overlay.request")
        .into_iter()
        .map(|frame| frame["overlay"]["job"].clone())
        .collect()
}

fn pages(viewer: &Viewer) -> Vec<Value> {
    viewer
        .frames("page.request")
        .into_iter()
        .map(|frame| frame["page"]["page"].clone())
        .collect()
}

pub(super) fn send(origin: &mut Origin, serial: u64, viewer: &Viewer, body: &Value) {
    let core = &mut origin.live.fixture.core;
    core.presentation_line(serial, &frame(viewer, body));
    core.commit();
}

fn remote_panes(origin: &mut Origin) -> Value {
    origin.node().get("remoteOverlays").cloned().unwrap_or(Value::Null)
}

fn page_id(response: &Response) -> Value {
    assert!(response.ok, "{response:?}");
    response.result.as_ref().unwrap()["pageID"].clone()
}

fn open_ask(origin: &mut Origin) -> String {
    let session = origin.session();
    let response = origin.live.fixture.core.dispatch(&Request {
        cmd: Command::Ask(AskCmd::Open),
        target: Some(wire(session)),
        args: Some(args(|a: &mut Args| {
            a.title = Some("deploy?".to_owned());
            a.buttons = Some(vec![AskButton {
                id: "yes".to_owned(),
                label: "Yes".to_owned(),
                hotkey: None,
            }]);
        })),
    });
    origin.live.fixture.core.commit();
    assert!(response.ok, "{response:?}");
    response.result.unwrap()["id"].as_str().unwrap().to_owned()
}

/// Upstream's `twoViewersEachGetTheirPanesOverlayAndOnlyItsOwnerAnswersIt`.
#[test]
fn two_viewers_each_get_their_panes_overlay_and_only_its_owner_answers_it() {
    let mut origin = Origin::new(true, &SUPPORTED_KINDS);
    let (left, right) = (origin.live.left, right(&origin));
    let (left_serial, left_viewer) = claimant(&mut origin, &[left]);
    let (right_serial, right_viewer) = claimant(&mut origin, &[right]);

    program(&mut origin, "left");
    program(&mut origin, "right");

    assert_eq!(jobs(&left_viewer).len(), 1);
    let right_jobs = jobs(&right_viewer);
    assert_eq!(right_jobs.len(), 1);
    assert_ne!(right_jobs, jobs(&left_viewer));
    assert!(jobs(&origin.presenter).is_empty());
    let right_job = right_jobs[0].clone();
    let rejected = json!({"kind": "overlay.rejected", "overlay": {"job": right_job}});
    send(&mut origin, left_serial, &left_viewer, &rejected);
    let closed = json!({"kind": "overlay.closed", "overlay": {"job": right_job}});
    send(&mut origin, left_serial, &left_viewer, &closed);
    assert_eq!(remote_panes(&mut origin), json!([{"pane": "left"}, {"pane": "right"}]));
    send(&mut origin, right_serial, &right_viewer, &rejected);
    assert_eq!(remote_panes(&mut origin), json!([{"pane": "left"}]));
}

/// Upstream's `anUnclaimedPaneGoesToTheHolder`.
#[test]
fn an_unclaimed_pane_goes_to_the_holder() {
    let mut origin = Origin::new(true, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (_, left_viewer) = claimant(&mut origin, &[left]);

    program(&mut origin, "right");

    assert_eq!(jobs(&origin.presenter).len(), 1);
    assert!(jobs(&left_viewer).is_empty());
}

/// Upstream's `aResizeAndCloseReachTheOriginalOwnerAfterTheLeadMoves`.
#[test]
fn a_resize_and_close_reach_the_original_owner_after_the_lead_moves() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (_, first) = claimant(&mut origin, &[left]);
    let opened = origin.overlay(SessionCmd::OverlayOpen, |a| a.command = Some("sleep 9".to_owned()));
    assert!(opened.ok, "{opened:?}");
    assert_eq!(jobs(&first).len(), 1);
    let (_, second) = claimant(&mut origin, &[left]);

    let resized = origin.overlay(SessionCmd::OverlayResize, |a| a.size_percent = Some(70));
    assert!(resized.ok, "{resized:?}");
    assert!(origin.overlay(SessionCmd::OverlayClose, |_| {}).ok);

    for kind in ["overlay.resize", "overlay.close"] {
        assert!(first.last(kind).is_some(), "{kind}");
        assert!(second.last(kind).is_none(), "{kind}");
    }
}

/// Upstream's `losingOneViewerTakesBackOnlyTheOverlayItHeld`.
#[test]
fn losing_one_viewer_takes_back_only_the_overlay_it_held() {
    let mut origin = Origin::new(true, &SUPPORTED_KINDS);
    let (left, right) = (origin.live.left, right(&origin));
    let (left_serial, _) = claimant(&mut origin, &[left]);
    claimant(&mut origin, &[right]);
    program(&mut origin, "left");
    program(&mut origin, "right");

    origin.live.fixture.core.presentation_closed(left_serial);
    origin.live.fixture.core.commit();

    assert_eq!(remote_panes(&mut origin), json!([{"pane": "right"}]));
    assert_eq!(
        origin.overlay(SessionCmd::OverlayResult, |a| a.pane = Some("left".to_owned())),
        failure("overlay ended: canceled")
    );
}

/// Upstream's `anAskGoesToThePrimaryPanesClaimantElseTheHolder`, and its owner check: only the viewer that got the
/// ask answers it.
#[test]
fn an_ask_goes_to_the_primary_panes_claimant_else_the_holder() {
    for claimed in [true, false] {
        let mut origin = Origin::new(true, &SUPPORTED_KINDS);
        let pane = if claimed { origin.live.left } else { right(&origin) };
        let (serial, claimant) = claimant(&mut origin, &[pane]);

        let id = open_ask(&mut origin);

        assert_eq!(claimant.last("ask.request").is_some(), claimed);
        assert_eq!(origin.presenter.last("ask.request").is_some(), !claimed);
        if !claimed {
            continue;
        }
        let owner = claimant.generation();
        assert_eq!(claimant.last("ask.request").unwrap()["ask"]["owner"], json!(owner));
        let offer = claimant.last("ask.request").unwrap()["ask"]["offer"].clone();
        let answer = json!({"kind": "ask.resolve", "ask": {"id": id, "owner": owner, "offer": offer, "button": "yes"}});
        let (presenter_serial, presenter) = (origin.serial, origin.presenter.clone());
        send(&mut origin, presenter_serial, &presenter, &answer);
        assert_eq!(ask_result(&mut origin.live.fixture.core, &id)["result"], "pending");
        send(&mut origin, serial, &claimant, &answer);
        assert_eq!(ask_result(&mut origin.live.fixture.core, &id)["result"], "answered");
    }
}

/// Upstream's `aSessionAskFollowsThePrimaryPaneOnly`: a follower on the primary pane sends the session-wide ask to
/// a viewer, whatever the other pane does.
#[test]
fn a_session_ask_follows_the_primary_pane_only() {
    for (left_role, right_role) in [("follower", "leader"), ("leader", "follower")] {
        let mut origin = Origin::new(true, &SUPPORTED_KINDS);
        let (left, right) = (origin.live.left, right(&origin));
        set_lead(&mut origin.live.fixture.core, left, left_role);
        set_lead(&mut origin.live.fixture.core, right, right_role);
        open_ask(&mut origin);
        assert_eq!(
            origin.presenter.last("ask.request").is_some(),
            left_role == "follower",
            "{left_role} {right_role}"
        );
    }
}

/// Upstream's `twoViewersEachGetTheirPanesPageAndOnlyItsOwnerReportsOnIt`.
#[test]
fn two_viewers_each_get_their_panes_page_and_only_its_owner_reports_on_it() {
    let mut origin = Origin::new(true, &SUPPORTED_KINDS);
    let (left, right) = (origin.live.left, right(&origin));
    let (left_serial, left_viewer) = claimant(&mut origin, &[left]);
    let (right_serial, right_viewer) = claimant(&mut origin, &[right]);

    let left_page = page_id(&origin.open(FILE, |a| a.pane = Some("left".to_owned())));
    let right_page = page_id(&origin.open(FILE, |a| a.pane = Some("right".to_owned())));

    assert_eq!(pages(&left_viewer), std::slice::from_ref(&left_page));
    assert_eq!(pages(&right_viewer), std::slice::from_ref(&right_page));
    assert!(pages(&origin.presenter).is_empty());
    let closed = json!({"kind": "page.closed", "page": {"page": right_page}});
    send(&mut origin, left_serial, &left_viewer, &closed);
    assert_eq!(origin.node()["htmlOverlays"].as_array().map(Vec::len), Some(2));
    send(&mut origin, right_serial, &right_viewer, &closed);
    let read = origin.node();
    assert_eq!(read["htmlOverlays"].as_array().map(Vec::len), Some(1), "{read}");
    assert_eq!(read["htmlOverlays"][0]["id"], left_page);
}

/// Upstream's `aPageCommandAndCloseReachTheOriginalOwnerAfterTheLeadMoves`.
#[test]
fn a_page_command_and_close_reach_the_original_owner_after_the_lead_moves() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (_, first) = claimant(&mut origin, &[left]);
    let page = page_id(&origin.open(FILE, |_| {}));
    let (_, second) = claimant(&mut origin, &[left]);

    assert!(origin.overlay(SessionCmd::OverlayReload, |_| {}).ok);
    assert!(origin.overlay(SessionCmd::OverlayClose, |_| {}).ok);

    assert!(first.last("page.command").is_some());
    assert_eq!(first.last("page.close").unwrap()["page"]["page"], page);
    assert!(second.last("page.command").is_none());
    assert!(second.last("page.close").is_none());
}

/// Upstream's `losingOneViewerEndsOnlyThePageItHeld`; here the page waits parked for the next viewer, as every page
/// whose viewer leaves does in this build.
#[test]
fn losing_one_viewer_parks_only_the_page_it_held() {
    let mut origin = Origin::new(true, &SUPPORTED_KINDS);
    let (left, right) = (origin.live.left, right(&origin));
    let (left_serial, _) = claimant(&mut origin, &[left]);
    claimant(&mut origin, &[right]);
    let left_page = page_id(&origin.open(FILE, |a| a.pane = Some("left".to_owned())));
    let right_page = page_id(&origin.open(FILE, |a| a.pane = Some("right".to_owned())));

    origin.live.fixture.core.presentation_closed(left_serial);
    origin.live.fixture.core.commit();

    let read = origin.node();
    let parked: Vec<(Value, bool)> = read["htmlOverlays"]
        .as_array()
        .unwrap()
        .iter()
        .map(|page| (page["id"].clone(), page["parked"] == json!(true)))
        .collect();
    assert_eq!(parked, [(left_page, true), (right_page, false)], "{read}");
}

/// Upstream's `anOriginSurfaceIsRemoteExactlyWhenItsNextWorkGoesToAViewer`, with the `viewers` count beside it.
#[test]
fn an_origin_surface_is_remote_exactly_when_its_next_work_goes_to_a_viewer() {
    let mut origin = Origin::new(true, &SUPPORTED_KINDS);
    let (left, right) = (origin.live.left, right(&origin));
    set_lead(&mut origin.live.fixture.core, right, "leader");
    let session = origin.session();
    let remote = |origin: &mut Origin| -> Vec<(String, Option<bool>)> {
        node(origin.fixture(), session)["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|surface| {
                (
                    surface["kind"].as_str().unwrap().to_owned(),
                    surface.get("remote").and_then(Value::as_bool),
                )
            })
            .collect()
    };
    assert_eq!(
        remote(&mut origin),
        [("left".to_owned(), Some(true)), ("right".to_owned(), None)]
    );
    claimant(&mut origin, &[left]);
    assert_eq!(node(origin.fixture(), session)["presenters"]["viewers"], json!(2));

    origin.live.fixture.core.presentation_closed(origin.serial);
    origin.live.fixture.core.commit();
    set_lead(&mut origin.live.fixture.core, right, "follower");
    assert_eq!(
        remote(&mut origin),
        [("left".to_owned(), Some(true)), ("right".to_owned(), None)],
        "the claimant takes the left pane; the right pane has no viewer to go to"
    );
}

// MARK: - viewer

/// A mirror of the origin's split session, the origin's hello listing `kinds`.
fn mirror(kinds: &[&str]) -> super::viewer::Viewer {
    let mut viewer = super::viewer::viewer_with(true);
    viewer.connect_listing(kinds, &json!({}));
    viewer
}

fn reported(viewer: &super::viewer::Viewer) -> Vec<Value> {
    viewer
        .sent("lead.report")
        .into_iter()
        .map(|frame| frame["lead"]["leaders"].clone())
        .collect()
}

/// Upstream's `theLeadSetNamesOnlyOriginPanesThisMacLeads` and `refreshLeads`: the hello answer, then each change of
/// the panes this machine leads, reports the origin's twins of those panes, once per change.
#[test]
fn a_viewer_reports_the_origin_panes_it_leads_once_per_change() {
    let mut viewer = mirror(&["status", "layout", LEAD_REPORT_KIND]);
    let session = viewer.session();
    let (left, right) = (session.pane_identity, session.split_pane_identity.unwrap());
    let (origin_left, origin_right) = viewer.origin;
    let mut both = [wire(origin_left), wire(origin_right)];
    both.sort();
    assert_eq!(reported(&viewer), [json!([])]);

    set_lead(&mut viewer.fixture.core, left, "leader");
    viewer.fixture.core.commit();
    set_lead(&mut viewer.fixture.core, right, "leader");
    viewer.fixture.core.commit();
    viewer.fixture.core.commit();
    set_lead(&mut viewer.fixture.core, left, "follower");
    viewer.fixture.core.commit();

    assert_eq!(
        reported(&viewer),
        [
            json!([]),
            json!([wire(origin_left)]),
            json!(both),
            json!([wire(origin_right)])
        ]
    );
}

#[test]
fn an_origin_without_lead_reports_hears_none() {
    let mut viewer = mirror(&["status", "layout"]);
    let left = viewer.session().pane_identity;
    set_lead(&mut viewer.fixture.core, left, "leader");
    viewer.fixture.core.commit();
    assert!(reported(&viewer).is_empty());
}

/// Upstream's `aMirrorSendsSeenToItsOriginOnlyWhileItLeadsAPane`.
#[test]
fn a_mirror_sends_seen_to_its_origin_only_while_it_leads_a_pane() {
    let mut viewer = mirror(&["status", "layout", STATUS_CLEAR_KIND, LEAD_REPORT_KIND]);
    let seen = |viewer: &mut super::viewer::Viewer| {
        let target = wire(viewer.session);
        assert!(viewer.fixture.session(SessionCmd::Seen, Some(&target), args(|_| {})).ok);
        viewer.fixture.core.commit();
        viewer.sent("status.seen").len()
    };
    assert_eq!(seen(&mut viewer), 0);

    let right = viewer.session().split_pane_identity.unwrap();
    set_lead(&mut viewer.fixture.core, right, "leader");
    viewer.fixture.core.commit();

    assert_eq!(seen(&mut viewer), 1);
}

/// A desktop that leads a pane keeps the overlay and the page it got for that pane when the phone presenter leaves and
/// the session's surfaces move off the desktop: only work it held as the surfaces' holder is taken back.
#[test]
fn a_leader_keeps_its_panes_work_when_the_surfaces_leave_it() {
    let mut kinds = crate::remote::client::viewer_kinds(false);
    kinds.push(crate::remote::hub::NO_OVERLAYS_KIND.to_owned());
    let kinds: Vec<&str> = kinds.iter().map(String::as_str).collect();
    let mut origin = Origin::new(true, &kinds);
    let (left, right) = (origin.live.left, right(&origin));
    let (_, desktop) = claimant(&mut origin, &[left, right]);
    program(&mut origin, "left");
    let page = page_id(&origin.open(FILE, |a| a.pane = Some("right".to_owned())));
    assert_eq!(jobs(&desktop).len(), 1);
    assert_eq!(pages(&desktop), std::slice::from_ref(&page));

    let phone = origin.serial;
    origin.live.fixture.core.presentation_closed(phone);
    origin.live.fixture.core.commit();

    assert!(desktop.last("overlay.close").is_none());
    assert!(desktop.last("page.close").is_none());
    let read = origin.node();
    assert_eq!(
        read["remoteOverlays"],
        json!([{"pane": "left"}, {"pane": "right", "pageID": page}]),
        "{read}"
    );
    assert_eq!(read["htmlOverlays"][0]["id"], page, "{read}");
    assert_ne!(read["htmlOverlays"][0]["parked"], json!(true), "{read}");
}
