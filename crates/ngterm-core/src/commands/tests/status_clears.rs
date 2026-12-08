//! Status and unseen clears made on the presenter and applied at the origin (upstream's `RemotePresentationStateTests`,
//! `PresentationHubTests` and the server's `ServerStreamsTests` cases of #999): on the viewer, typing on a bridged
//! status, a selection, a manual clear and a seen travel to an origin that lists `status.clear` while this machine
//! presents the row; on the origin, only the presenter's frames apply, under the origin's own reset rules, and the
//! clear reaches every viewer as the next status.

use serde_json::{Value, json};
use uuid::Uuid;

use super::remote::{frame, subscribe_listing};
use super::remote_page::Origin;
use super::viewer::{Viewer, viewer_with};
use super::{args, wire};
use crate::model::{AgentStatus, StatusKeystroke, StatusReset};
use crate::remote::hub::SUPPORTED_KINDS;
use crate::remote::status_clear::STATUS_CLEAR_KIND;
use ngterm_proto::command::SessionCmd;

use StatusKeystroke::{Interrupt, Other, Submit};

// MARK: - viewer

/// A viewer of the origin's split session, the origin's hello listing `kinds`, presenting it when `presents`.
fn viewer(kinds: &[&str], presents: bool) -> Viewer {
    let mut viewer = viewer_with(true);
    viewer.connect_listing(kinds, &json!({}));
    if presents {
        viewer.frame(json!({"kind": "presenter.granted"}));
    }
    viewer
}

fn taking_clears() -> Vec<&'static str> {
    vec!["status", "hud", "notify", STATUS_CLEAR_KIND]
}

/// The origin's status on its pane `pane`, `auto_reset` when selection ends it.
fn bridge(viewer: &mut Viewer, status: &str, pane: Uuid, auto_reset: bool) {
    let mut body = json!({"status": status, "blink": false, "pane": wire(pane)});
    if auto_reset {
        body["autoReset"] = json!(true);
    }
    viewer.frame(json!({"kind": "status", "status": body}));
}

fn local_tokens(viewer: &Viewer) -> (String, String) {
    let session = viewer.session();
    (wire(session.pane_identity), wire(session.split_pane_identity.unwrap()))
}

fn type_status(viewer: &mut Viewer, token: &str, keystroke: StatusKeystroke) -> bool {
    let cleared = viewer
        .fixture
        .core
        .clear_status_on_keystroke(viewer.session, token, keystroke);
    viewer.fixture.core.commit();
    cleared
}

fn type_badge(viewer: &mut Viewer, token: &str, keystroke: StatusKeystroke) {
    viewer
        .fixture
        .core
        .clear_badge_on_keystroke(viewer.session, token, keystroke);
    viewer.fixture.core.commit();
}

fn sent_status(viewer: &Viewer) -> Vec<Value> {
    [STATUS_CLEAR_KIND, "status.seen"]
        .iter()
        .flat_map(|kind| viewer.sent(kind))
        .map(|frame| json!({"kind": frame["kind"], "status": frame["status"]}))
        .collect()
}

fn clears(viewer: &Viewer) -> Vec<Value> {
    viewer
        .sent(STATUS_CLEAR_KIND)
        .into_iter()
        .map(|frame| frame["status"].clone())
        .collect()
}

fn seens(viewer: &Viewer) -> Vec<Value> {
    viewer
        .sent("status.seen")
        .into_iter()
        .map(|frame| frame["status"].clone())
        .collect()
}

fn row_status(viewer: &Viewer) -> AgentStatus {
    viewer.session().agent_indicator.status
}

/// Upstream's `typingOnABridgedStatusGoesToTheOriginAndClearsNothingHere`: plain typing goes once per status, a submit
/// goes again, typing in the pane that does not own the status stays here, and nothing clears on this machine.
#[test]
fn typing_on_a_bridged_status_goes_to_the_origin_and_clears_nothing_here() {
    let mut viewer = viewer(&taking_clears(), true);
    let (left, right) = local_tokens(&viewer);
    let pane = viewer.origin.0;
    bridge(&mut viewer, "blocked", pane, false);
    for keystroke in [Other, Other, Submit] {
        assert!(!type_status(&mut viewer, &left, keystroke));
    }
    assert!(!type_status(&mut viewer, &right, Submit));
    assert_eq!(row_status(&viewer), AgentStatus::Blocked);
    let pane = wire(viewer.origin.0);
    assert_eq!(
        clears(&viewer),
        [
            json!({"reason": "key", "pane": pane}),
            json!({"reason": "submit", "pane": pane})
        ]
    );

    // the origin's next status lets plain typing go again
    let pane = viewer.origin.0;
    bridge(&mut viewer, "completed", pane, false);
    type_status(&mut viewer, &left, Other);
    assert_eq!(clears(&viewer).len(), 3);
}

/// A status the origin set on its split travels from the split here, named by the origin's split identity.
#[test]
fn typing_in_the_split_that_owns_the_status_names_the_origins_split() {
    let mut viewer = viewer(&taking_clears(), true);
    let (left, right) = local_tokens(&viewer);
    let pane = viewer.origin.1;
    bridge(&mut viewer, "blocked", pane, false);
    type_status(&mut viewer, &left, Submit);
    type_status(&mut viewer, &right, Interrupt);
    // upstream's `anInterruptInAPaneTheGlyphDoesNotStandForGoesToTheOrigin`: it ends that pane's work there
    type_status(&mut viewer, &left, Interrupt);
    assert_eq!(
        clears(&viewer),
        [
            json!({"reason": "interrupt", "pane": wire(viewer.origin.1)}),
            json!({"reason": "interrupt", "pane": wire(viewer.origin.0)})
        ]
    );
}

/// Upstream's `typingOnAStatusOfAPaneThisMacDoesNotHaveStaysHere`: nothing goes, and the glyph that names no pane here
/// is not this pane's to clear either.
#[test]
fn typing_on_a_status_of_a_pane_this_machine_does_not_have_stays_here() {
    let mut viewer = viewer(&taking_clears(), true);
    let (left, _) = local_tokens(&viewer);
    bridge(&mut viewer, "blocked", Uuid::new_v4(), false);
    assert!(!type_status(&mut viewer, &left, Submit));
    assert!(clears(&viewer).is_empty());
    assert_eq!(row_status(&viewer), AgentStatus::Blocked);
}

/// Upstream's `typingStaysWithThisMacWhenTheOriginTakesNoClearOrNothingIsBridged` and `aMirrorSendsNothingToTheOrigin`:
/// an origin that does not list the kind, a mirror, and a status set here each leave typing to this machine's rule.
#[test]
fn typing_stays_here_with_an_older_origin_a_mirror_or_a_local_status() {
    for (kinds, presents) in [(vec!["status", "hud"], true), (taking_clears(), false)] {
        let mut viewer = viewer(&kinds, presents);
        let (left, _) = local_tokens(&viewer);
        let pane = viewer.origin.0;
        bridge(&mut viewer, "blocked", pane, false);
        assert!(type_status(&mut viewer, &left, Submit), "{kinds:?} {presents}");
        assert_eq!(row_status(&viewer), AgentStatus::Idle);
        viewer.fixture.store_mut().unwrap().select_session(Some(viewer.session));
        viewer.fixture.core.commit();
        assert!(sent_status(&viewer).is_empty(), "{kinds:?} {presents}");
    }

    let mut viewer = viewer(&taking_clears(), true);
    let (left, _) = local_tokens(&viewer);
    let response = viewer.fixture.session(
        SessionCmd::Status,
        Some(&wire(viewer.session)),
        args(|a| a.status = Some("blocked".into())),
    );
    assert!(response.ok, "{response:?}");
    assert!(type_status(&mut viewer, &left, Submit));
    assert!(clears(&viewer).is_empty());
}

/// Upstream's `selectingAnAutoResetRowClearsItHereAndAtTheOrigin`.
#[test]
fn selecting_an_auto_reset_row_clears_it_here_and_at_the_origin() {
    let mut viewer = viewer(&taking_clears(), true);
    let pane = viewer.origin.0;
    bridge(&mut viewer, "completed", pane, true);
    assert!(viewer.session().agent_indicator.auto_reset);
    viewer.fixture.store_mut().unwrap().select_session(Some(viewer.session));
    viewer.fixture.core.commit();
    assert_eq!(row_status(&viewer), AgentStatus::Idle);
    assert_eq!(clears(&viewer), [json!({"reason": "select"})]);
    assert_eq!(seens(&viewer), [json!({"reason": "viewed"})]);
}

/// Upstream's `aManualClearOfABridgedStatusAsksTheOrigin`, through the row menu's Clear Status.
#[test]
fn a_manual_clear_of_a_bridged_status_asks_the_origin() {
    let mut viewer = viewer(&taking_clears(), true);
    let pane = viewer.origin.0;
    bridge(&mut viewer, "blocked", pane, false);
    let session = viewer.session;
    let window = viewer.fixture.window;
    viewer.fixture.core.sidebar_action(
        window,
        crate::sidebar_actions::SidebarAction::ClearStatus(vec![session]),
    );
    viewer.fixture.core.commit();
    assert_eq!(row_status(&viewer), AgentStatus::Idle);
    assert_eq!(clears(&viewer), [json!({"reason": "manual"})]);
}

/// `session seen` on an attached row asks its origin to lower its badge too.
#[test]
fn session_seen_reports_the_row_viewed() {
    let mut viewer = viewer(&taking_clears(), true);
    let response = viewer
        .fixture
        .session(SessionCmd::Seen, Some(&wire(viewer.session)), args(|_| {}));
    assert!(response.ok, "{response:?}");
    viewer.fixture.core.commit();
    assert_eq!(seens(&viewer), [json!({"reason": "viewed"})]);
}

/// Upstream's `typingReachesTheOriginsBadgeOnceForTheFirstKeyAndTheFirstSubmitAfterANotification`: the origin's
/// notification lets typing reach its badge again; this machine's count is its own.
#[test]
fn typing_reaches_the_origins_badge_for_the_first_key_and_submit_after_a_notification() {
    let mut viewer = viewer(&taking_clears(), true);
    let (left, right) = local_tokens(&viewer);
    for keystroke in [Other, Other, Submit, Submit] {
        type_badge(&mut viewer, &left, keystroke);
    }
    viewer.frame(json!({"kind": "notify", "notify": {"title": "done", "body": "built", "source": "control"}}));
    type_badge(&mut viewer, &right, Submit);
    type_badge(&mut viewer, &right, Other);
    assert_eq!(
        seens(&viewer),
        [
            json!({"reason": "key"}),
            json!({"reason": "submit"}),
            json!({"reason": "submit"})
        ]
    );
}

/// A terminal notification in the focused pane shows nothing here, but the origin counts it, so typing reaches the
/// origin's badge again (upstream's `NotificationManager.notify`, "terminal OSC included").
#[test]
fn a_suppressed_terminal_notification_lets_typing_reach_the_origins_badge_again() {
    let mut viewer = viewer(&taking_clears(), true);
    let (left, _) = local_tokens(&viewer);
    type_badge(&mut viewer, &left, Other);
    type_badge(&mut viewer, &left, Submit);
    let session = viewer.session;
    assert!(
        !viewer
            .fixture
            .core
            .terminal_notification(session, &left, "", "osc", false)
    );
    viewer.fixture.core.commit();
    assert_eq!(viewer.session().unseen_count, 0, "suppressed here");
    type_badge(&mut viewer, &left, Other);
    type_badge(&mut viewer, &left, Submit);
    assert_eq!(
        seens(&viewer),
        [
            json!({"reason": "key"}),
            json!({"reason": "submit"}),
            json!({"reason": "key"}),
            json!({"reason": "submit"})
        ]
    );
}

/// A reconnect lets typing reach the origin's badge again.
#[test]
fn typing_reaches_the_origins_badge_again_after_a_reconnect() {
    let mut viewer = viewer(&taking_clears(), true);
    let (left, _) = local_tokens(&viewer);
    type_badge(&mut viewer, &left, Other);
    type_badge(&mut viewer, &left, Submit);
    assert_eq!(seens(&viewer), [json!({"reason": "key"}), json!({"reason": "submit"})]);
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "exit 255");
    viewer.fixture.core.commit();
    viewer
        .fixture
        .core
        .remote_tick(std::time::Instant::now() + std::time::Duration::from_secs(2));
    viewer.connect_listing(&taking_clears(), &json!({}));
    viewer.frame(json!({"kind": "presenter.granted"}));
    type_badge(&mut viewer, &left, Other);
    type_badge(&mut viewer, &left, Submit);
    assert_eq!(seens(&viewer), [json!({"reason": "key"}), json!({"reason": "submit"})]);
}

/// A mirror and an origin without the kind hear of no typing.
#[test]
fn typing_reaches_no_badge_of_an_origin_without_the_kind_or_from_a_mirror() {
    for (kinds, presents) in [(vec!["status", "hud", "notify"], true), (taking_clears(), false)] {
        let mut viewer = viewer(&kinds, presents);
        let (left, _) = local_tokens(&viewer);
        type_badge(&mut viewer, &left, Submit);
        assert!(seens(&viewer).is_empty(), "{kinds:?} {presents}");
    }
}

// MARK: - origin

/// A presented split session with a `status` on its primary and `unseen` notifications, under the reset `rule` for
/// both the status and the badge.
fn origin(rule: StatusReset, status: &str, unseen: usize) -> Origin {
    let mut origin = Origin::build(true, &SUPPORTED_KINDS, false);
    origin.fixture().core.update_settings(|settings| {
        settings.badge_reset = Some(rule.raw().to_owned());
        settings.status_reset = Some(rule.raw().to_owned());
    });
    let session = wire(origin.session());
    let response = origin.fixture().session(
        SessionCmd::Status,
        Some(&session),
        args(|a| a.status = Some(status.into())),
    );
    assert!(response.ok, "{response:?}");
    let id = origin.session();
    origin
        .fixture()
        .store_mut()
        .unwrap()
        .session_mut(id)
        .unwrap()
        .unseen_count = unseen;
    origin.fixture().core.commit();
    origin
}

fn origin_status(origin: &Origin) -> AgentStatus {
    origin
        .live
        .fixture
        .store()
        .session(origin.session())
        .unwrap()
        .agent_indicator
        .status
}

fn origin_unseen(origin: &Origin) -> usize {
    origin
        .live
        .fixture
        .store()
        .session(origin.session())
        .unwrap()
        .unseen_count
}

fn primary(origin: &Origin) -> String {
    wire(
        origin
            .live
            .fixture
            .store()
            .session(origin.session())
            .unwrap()
            .pane_identity,
    )
}

#[test]
fn the_origin_lists_status_clear_in_its_hello_answer() {
    let origin = origin(StatusReset::FirstKey, "blocked", 0);
    let hello = &origin.presenter.frames("hello")[0];
    assert!(
        hello["hello"]["kinds"]
            .as_array()
            .unwrap()
            .contains(&json!(STATUS_CLEAR_KIND)),
        "{hello}"
    );
}

/// The presenter's key in the owning pane clears under the origin's Status reset, and every viewer gets the idle
/// status next (upstream's `aClearedOriginStatusIsGoneFromTheNextSnapshot`).
#[test]
fn a_presenters_key_clears_under_the_origins_rule_and_the_viewers_hear_it() {
    let mut enter = origin(StatusReset::Enter, "blocked", 0);
    let pane = primary(&enter);
    enter.report(&json!({"kind": STATUS_CLEAR_KIND, "status": {"reason": "key", "pane": pane}}));
    assert_eq!(origin_status(&enter), AgentStatus::Blocked);
    enter.report(&json!({"kind": STATUS_CLEAR_KIND, "status": {"reason": "submit", "pane": pane}}));
    assert_eq!(origin_status(&enter), AgentStatus::Idle);
    let last = enter.presenter.frames("status").last().cloned().unwrap();
    assert!(last.get("status").is_none_or(Value::is_null), "{last}");
}

/// A manual clear always clears; a selection only an auto-reset status; a key in a pane that does not own the status,
/// or in no pane of the session, never.
#[test]
fn a_presenters_manual_and_selection_clears_follow_upstreams_rules() {
    let mut origin = origin(StatusReset::FirstKey, "blocked", 0);
    let split = wire(
        origin
            .live
            .fixture
            .store()
            .session(origin.session())
            .unwrap()
            .split_pane_identity
            .unwrap(),
    );
    for status in [
        json!({"reason": "select"}),
        json!({"reason": "viewed"}),
        json!({"reason": "key", "pane": split}),
        json!({"reason": "key", "pane": wire(Uuid::new_v4())}),
        json!({"reason": "key"}),
        json!({"reason": "wave"}),
    ] {
        origin.report(&json!({"kind": STATUS_CLEAR_KIND, "status": status}));
        assert_eq!(origin_status(&origin), AgentStatus::Blocked, "{status}");
    }
    origin.report(&json!({"kind": STATUS_CLEAR_KIND, "status": {"reason": "manual"}}));
    assert_eq!(origin_status(&origin), AgentStatus::Idle);
}

/// A viewed row lowers the origin's badge whatever its rule; typing under its Badge reset only.
#[test]
fn a_presenters_seen_lowers_the_badge_under_the_origins_badge_reset() {
    let mut never = origin(StatusReset::Never, "idle", 2);
    never.report(&json!({"kind": "status.seen", "status": {"reason": "submit"}}));
    assert_eq!(origin_unseen(&never), 2);
    never.report(&json!({"kind": "status.seen", "status": {"reason": "viewed"}}));
    assert_eq!(origin_unseen(&never), 0);

    let mut first = origin(StatusReset::FirstKey, "idle", 2);
    first.report(&json!({"kind": "status.seen", "status": {"reason": "key"}}));
    assert_eq!(origin_unseen(&first), 0);
}

/// Upstream's `onlyThePresentersStatusClearAndSeenReachTheHost`: a mirror's clear and seen change nothing.
#[test]
fn a_mirrors_clear_and_seen_change_nothing() {
    let mut origin = origin(StatusReset::FirstKey, "blocked", 2);
    let session = origin.session();
    let core = &mut origin.live.fixture.core;
    let (serial, mirror) = subscribe_listing(core, session, "mirror", &SUPPORTED_KINDS);
    for body in [
        json!({"kind": STATUS_CLEAR_KIND, "status": {"reason": "manual"}}),
        json!({"kind": "status.seen", "status": {"reason": "viewed"}}),
    ] {
        core.presentation_line(serial, &frame(&mirror, &body));
        core.commit();
    }
    assert_eq!(origin_status(&origin), AgentStatus::Blocked);
    assert_eq!(origin_unseen(&origin), 2);
}
