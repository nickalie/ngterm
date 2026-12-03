//! Open work follows the pane lead (upstream's `AppStoreOpenWorkTests` and the offer cases of
//! `AppStoreRemoteAskTests`, `SessionPickTests` and `PresentationHubTests`, #1023 and #1027): an open ask or pick moves
//! to the viewer that takes its pane's lead, comes back here when this machine leads, and a reply to an earlier
//! hand-over is refused.

use ngterm_proto::command::{AskCmd, PickCmd};
use ngterm_proto::{Args, Command, PickItem, Request};
use serde_json::{Value, json};

use super::held_interactions::{ask, batch, headless, opened_id, present};
use super::remote::{Viewer, ask_result, frame, set_lead, subscribe_listing};
use super::remote_leads::{claimant, report, send};
use super::remote_page::Origin;
use super::{args, wire};
use crate::remote::frames::Body;
use crate::remote::hub::{OFFER_ID_KIND, SUPPORTED_KINDS};

/// The hello kinds of a viewer that predates `offer.id`.
fn offerless() -> Vec<&'static str> {
    SUPPORTED_KINDS
        .iter()
        .copied()
        .filter(|kind| *kind != OFFER_ID_KIND)
        .collect()
}

fn open_ask(origin: &mut Origin, style: &str) -> String {
    opened_id(&ask(&mut origin.live, style, |_| {}))
}

fn open_pick(origin: &mut Origin) -> String {
    let session = origin.session();
    let response = origin.live.fixture.send(
        Command::Pick(PickCmd::Open),
        Some(&wire(session)),
        args(|a: &mut Args| {
            a.items = Some(vec![PickItem {
                id: "a".to_owned(),
                label: "Alpha".to_owned(),
                ..PickItem::default()
            }]);
        }),
    );
    origin.live.fixture.core.commit();
    opened_id(&response)
}

fn pick_result(origin: &mut Origin, id: &str) -> Value {
    let response = origin.live.fixture.core.dispatch(&Request {
        cmd: Command::Pick(PickCmd::Result),
        target: Some(id.to_owned()),
        args: None,
    });
    response.result.unwrap()["pick"].clone()
}

fn ask_requests(viewer: &Viewer) -> Vec<Value> {
    viewer
        .frames("ask.request")
        .into_iter()
        .map(|frame| frame["ask"].clone())
        .collect()
}

fn answer(id: &str, request: &Value) -> Value {
    json!({"kind": "ask.resolve", "ask": {"id": id, "owner": request["owner"], "offer": request["offer"],
        "button": "y"}})
}

fn remote(origin: &mut Origin) -> Value {
    origin.node()["ask"]["remote"].clone()
}

/// Upstream's `aSecondViewerTakingTheLeadGetsTheAskAndThePick` (the reporter's first step): the open ask and pick move
/// to the viewer that takes the lead, the first one takes its copies down, and only the new copy is answered.
#[test]
fn an_open_ask_and_pick_move_to_the_viewer_that_takes_the_lead() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (first_serial, first) = claimant(&mut origin, &[left]);
    let ask_id = open_ask(&mut origin, "terminal");
    let pick_id = open_pick(&mut origin);
    let first_ask = first.last("ask.request").expect("the leader gets the ask")["ask"].clone();
    let first_pick = first.last("pick.request").expect("the leader gets the pick")["pick"].clone();

    let (second_serial, second) = claimant(&mut origin, &[left]);

    let moved_ask = second.last("ask.request").expect("the ask moves")["ask"].clone();
    let moved_pick = second.last("pick.request").expect("the pick moves")["pick"].clone();
    assert_eq!(moved_ask["id"], json!(ask_id));
    assert_eq!(moved_pick["id"], json!(pick_id));
    assert_ne!(moved_ask["offer"], first_ask["offer"], "a fresh offer");
    let ask_dismiss = first.last("ask.dismiss").expect("the old ask comes down")["ask"].clone();
    assert_eq!(ask_dismiss, json!({"id": ask_id, "owner": first_ask["owner"]}));
    let pick_dismiss = first.last("pick.dismiss").expect("the old pick comes down")["pick"].clone();
    assert_eq!(pick_dismiss, json!({"id": pick_id, "owner": first_pick["owner"]}));
    assert!(
        origin.presenter.last("ask.request").is_none(),
        "the presenter role moves nothing"
    );

    send(&mut origin, first_serial, &first, &answer(&ask_id, &first_ask));
    let stale_pick = json!({"kind": "pick.resolve", "pick": {"id": pick_id, "owner": first_pick["owner"],
        "offer": first_pick["offer"], "item": "a"}});
    send(&mut origin, first_serial, &first, &stale_pick);
    assert_eq!(ask_result(&mut origin.live.fixture.core, &ask_id)["result"], "pending");
    assert_eq!(pick_result(&mut origin, &pick_id)["result"], "pending");

    send(&mut origin, second_serial, &second, &answer(&ask_id, &moved_ask));
    let pick_answer = json!({"kind": "pick.resolve", "pick": {"id": pick_id, "owner": moved_pick["owner"],
        "offer": moved_pick["offer"], "item": "a"}});
    send(&mut origin, second_serial, &second, &pick_answer);
    assert_eq!(ask_result(&mut origin.live.fixture.core, &ask_id)["result"], "answered");
    assert_eq!(pick_result(&mut origin, &pick_id)["result"], "picked");
}

/// Upstream's `aReplyToAnEarlierOfferOfTheAskToTheSameViewerIsRefused`: a viewer handed the same ask twice is held to
/// its latest offer, and an answer with none from a viewer that echoes offers is refused too.
#[test]
fn a_reply_to_an_earlier_offer_of_the_same_ask_is_refused() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (first_serial, first) = claimant(&mut origin, &[left]);
    let id = open_ask(&mut origin, "terminal");
    let (second_serial, second) = claimant(&mut origin, &[left]);
    report(&mut origin, second_serial, &second, &[]);
    report(&mut origin, first_serial, &first, &[left]);

    let requests = ask_requests(&first);
    let [earlier, latest] = requests.as_slice() else {
        panic!("{requests:?}")
    };
    assert_ne!(earlier["offer"], latest["offer"]);
    send(&mut origin, first_serial, &first, &answer(&id, earlier));
    let bare = json!({"kind": "ask.resolve", "ask": {"id": id, "owner": latest["owner"], "button": "y"}});
    send(&mut origin, first_serial, &first, &bare);
    assert_eq!(ask_result(&mut origin.live.fixture.core, &id)["result"], "pending");
    send(&mut origin, first_serial, &first, &answer(&id, latest));
    assert_eq!(ask_result(&mut origin.live.fixture.core, &id)["result"], "answered");
}

/// Upstream's `theOriginTakingTheLeadBringsTheWorkBack` and `aViewerTakingItFromTheOriginTakesItAway`.
#[test]
fn the_origin_taking_the_lead_brings_the_ask_home_and_a_viewer_takes_it_away_again() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (_, viewer) = claimant(&mut origin, &[left]);
    let id = open_ask(&mut origin, "terminal");
    assert_eq!(remote(&mut origin), json!(true));

    set_lead(&mut origin.live.fixture.core, left, "leader");
    origin.live.fixture.core.commit();

    assert!(viewer.last("ask.dismiss").is_some(), "the viewer takes its copy down");
    assert_eq!(remote(&mut origin), Value::Null, "drawn here");
    assert_eq!(ask_requests(&viewer).len(), 1);

    set_lead(&mut origin.live.fixture.core, left, "follower");
    origin.live.fixture.core.commit();

    let requests = ask_requests(&viewer);
    assert_eq!(requests.len(), 2, "handed out again");
    assert_eq!(requests[1]["id"], json!(id));
    assert_eq!(remote(&mut origin), json!(true));
}

/// Upstream's `aViewerThatStopsClaimingLeavesTheWorkWhereItIs`: with the origin still a follower, the presenter role
/// is no place for a move.
#[test]
fn a_viewer_that_stops_leading_keeps_the_work_it_holds() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (serial, viewer) = claimant(&mut origin, &[left]);
    open_ask(&mut origin, "terminal");
    report(&mut origin, serial, &viewer, &[]);
    assert!(viewer.last("ask.dismiss").is_none());
    assert!(origin.presenter.last("ask.request").is_none());
    assert_eq!(remote(&mut origin), json!(true));
}

/// Upstream's `aLostLeaderHandsItsWorkToTheNextViewer` (the reporter's last step): the ask a lost viewer held goes to
/// the viewer new work goes to, here the presenter, rather than back to the origin.
#[test]
fn a_lost_viewer_hands_its_ask_and_pick_to_the_viewer_new_work_goes_to() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (serial, viewer) = claimant(&mut origin, &[left]);
    let ask_id = open_ask(&mut origin, "gui");
    let pick_id = open_pick(&mut origin);
    assert!(viewer.last("ask.request").is_some());

    origin.live.fixture.core.presentation_closed(serial);
    origin.live.fixture.core.commit();

    let request = origin
        .presenter
        .last("ask.request")
        .expect("the presenter takes the ask")["ask"]
        .clone();
    assert_eq!(request["id"], json!(ask_id));
    let pick = origin
        .presenter
        .last("pick.request")
        .expect("the presenter takes the pick")["pick"]
        .clone();
    assert_eq!(pick["id"], json!(pick_id));
    let (presenter_serial, presenter) = (origin.serial, origin.presenter.clone());
    send(&mut origin, presenter_serial, &presenter, &answer(&ask_id, &request));
    assert_eq!(ask_result(&mut origin.live.fixture.core, &ask_id)["result"], "answered");
}

/// Upstream's `aViewerWithoutOffersGivesWorkUpButIsNeverHandedItAgain`: a viewer that echoes no offers could not tell
/// its old copy from a new one, so a piece it gave up never goes back to it.
#[test]
fn a_viewer_without_offers_is_never_handed_back_an_ask_it_gave_up() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let session = origin.session();
    let (old_serial, old) = subscribe_listing(&mut origin.live.fixture.core, session, "presenter", &offerless());
    report(&mut origin, old_serial, &old, &[left]);
    open_ask(&mut origin, "terminal");
    assert!(
        old.last("ask.request").unwrap()["ask"].get("offer").is_none(),
        "no offer to one that echoes none"
    );

    let (new_serial, new) = claimant(&mut origin, &[left]);
    assert!(new.last("ask.request").is_some());
    report(&mut origin, new_serial, &new, &[]);
    report(&mut origin, old_serial, &old, &[left]);

    assert_eq!(ask_requests(&old).len(), 1, "not handed back");
    assert_eq!(
        new.frames("ask.dismiss").len(),
        0,
        "it stays with the viewer that holds it"
    );
}

/// Upstream's `aShownGuiAskMovesOnlyToAViewerWithOffers` (#1027): an older viewer would refuse a GUI ask off screen,
/// so it leaves a shown one where it is; a terminal ask still moves to it.
#[test]
fn a_shown_gui_ask_moves_only_to_a_viewer_with_offers_and_a_terminal_ask_to_any() {
    for (style, moves) in [("gui", false), ("terminal", true)] {
        let mut origin = Origin::new(false, &SUPPORTED_KINDS);
        let left = origin.live.left;
        let session = origin.session();
        let (_, holder) = claimant(&mut origin, &[left]);
        open_ask(&mut origin, style);
        let (old_serial, old) = subscribe_listing(&mut origin.live.fixture.core, session, "presenter", &offerless());
        report(&mut origin, old_serial, &old, &[left]);
        assert_eq!(old.last("ask.request").is_some(), moves, "{style}");
        assert_eq!(holder.last("ask.dismiss").is_some(), moves, "{style}");
    }
}

/// Upstream's `aGuiAskShownHereFollowsTheLeadOnceTheSlotIsFree`: a GUI ask this machine shows for a session whose
/// pane a viewer then leads moves to that viewer, out of the window's slot.
#[test]
fn a_gui_ask_shown_here_moves_to_the_viewer_that_takes_the_lead() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    set_lead(&mut origin.live.fixture.core, left, "leader");
    origin.live.fixture.core.commit();
    let id = open_ask(&mut origin, "gui");
    let window = origin.live.fixture.window;
    assert_eq!(
        origin
            .live
            .fixture
            .core
            .modals
            .window_ask(window)
            .map(|ask| ask.id.clone()),
        Some(id.clone()),
        "shown here"
    );

    set_lead(&mut origin.live.fixture.core, left, "follower");
    let (serial, viewer) = claimant(&mut origin, &[left]);

    assert!(
        origin.live.fixture.core.modals.window_ask(window).is_none(),
        "the slot frees"
    );
    let request = viewer.last("ask.request").expect("handed to the leader")["ask"].clone();
    assert_eq!(request["id"], json!(id));
    send(&mut origin, serial, &viewer, &answer(&id, &request));
    assert_eq!(ask_result(&mut origin.live.fixture.core, &id)["result"], "answered");
}

/// Upstream's `headlessHeldWorkMovesBetweenViewers`: on a headless origin an ask a viewer holds follows the lead to
/// another viewer; the refusal of the old copy changes nothing.
#[test]
fn a_headless_origins_held_ask_moves_between_viewers() {
    let mut live = headless();
    let id = opened_id(&ask(&mut live, "gui", |_| {}));
    let (first_serial, first) = present(&mut live, &SUPPORTED_KINDS);
    let handed = batch(&first);
    let [Body::AskRequest(earlier)] = handed.as_slice() else {
        panic!("{handed:?}")
    };
    let session = live.session;
    let left = live.left;
    let (second_serial, second) = subscribe_listing(&mut live.fixture.core, session, "presenter", &SUPPORTED_KINDS);
    let leaders = json!({"kind": "lead.report", "lead": {"leaders": [wire(left)]}});
    live.fixture
        .core
        .presentation_line(second_serial, &frame(&second, &leaders));
    live.fixture.core.commit();

    let moved = second.last("ask.request").expect("the leader takes the ask")["ask"].clone();
    assert_eq!(moved["id"], json!(id));
    assert!(first.last("ask.dismiss").is_some());
    let refused = json!({"kind": "ask.rejected", "ask": {"id": id, "owner": earlier.owner, "offer": earlier.offer}});
    live.fixture
        .core
        .presentation_line(first_serial, &frame(&first, &refused));
    live.fixture.core.commit();
    let answer = json!({"kind": "ask.resolve", "ask": {"id": id, "owner": moved["owner"], "offer": moved["offer"],
        "button": "y"}});
    live.fixture
        .core
        .presentation_line(second_serial, &frame(&second, &answer));
    live.fixture.core.commit();
    assert_eq!(ask_result(&mut live.fixture.core, &id)["result"], "answered");
}

/// A dismissal names the ask and its owner but no offer, as upstream's does, so an agterm viewer and this one both
/// match it.
#[test]
fn an_ask_dismissal_names_no_offer() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (_, viewer) = claimant(&mut origin, &[left]);
    let id = open_ask(&mut origin, "terminal");
    let request = viewer.last("ask.request").unwrap()["ask"].clone();
    let response = origin.live.fixture.core.dispatch(&Request {
        cmd: Command::Ask(AskCmd::Cancel),
        target: Some(id.clone()),
        args: None,
    });
    origin.live.fixture.core.commit();
    assert!(response.ok, "{response:?}");
    let dismiss = viewer.last("ask.dismiss").unwrap()["ask"].clone();
    assert_eq!(dismiss, json!({"id": id, "owner": request["owner"]}));
}

fn slot_pick(origin: &Origin) -> Option<String> {
    let window = origin.live.fixture.window;
    let slot = origin.live.fixture.core.modal_slot(window)?;
    slot.pending().map(|pick| pick.id.clone())
}

/// Upstream's `theOriginTakingTheLeadBringsTheWorkBack` for a GUI ask: it moves into the window's slot here, and a
/// late answer from the viewer that held it is refused.
#[test]
fn the_origin_taking_the_lead_brings_a_gui_ask_into_its_window() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (serial, viewer) = claimant(&mut origin, &[left]);
    let id = open_ask(&mut origin, "gui");
    let handed = viewer.last("ask.request").expect("the leader gets the ask")["ask"].clone();

    set_lead(&mut origin.live.fixture.core, left, "leader");
    origin.live.fixture.core.commit();

    let window = origin.live.fixture.window;
    let shown = origin
        .live
        .fixture
        .core
        .modals
        .window_ask(window)
        .map(|ask| ask.id.clone());
    assert_eq!(shown, Some(id.clone()), "shown here");
    let dismiss = viewer.last("ask.dismiss").expect("the viewer takes its copy down")["ask"].clone();
    assert_eq!(dismiss, json!({"id": id, "owner": handed["owner"]}));
    send(&mut origin, serial, &viewer, &answer(&id, &handed));
    assert_eq!(ask_result(&mut origin.live.fixture.core, &id)["result"], "pending");
}

/// Upstream's `theOriginTakingTheLeadBringsTheWorkBack` for a pick: it moves into the window's slot here, the viewer
/// takes its copy down, and a viewer taking the lead again takes it away under a fresh offer.
#[test]
fn the_origin_taking_the_lead_brings_a_pick_home_and_a_viewer_takes_it_away_again() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (serial, viewer) = claimant(&mut origin, &[left]);
    let id = open_pick(&mut origin);
    let handed = viewer.last("pick.request").expect("the leader gets the pick")["pick"].clone();

    set_lead(&mut origin.live.fixture.core, left, "leader");
    origin.live.fixture.core.commit();

    assert_eq!(slot_pick(&origin), Some(id.clone()), "shown here");
    let dismiss = viewer.last("pick.dismiss").expect("the viewer takes its copy down")["pick"].clone();
    assert_eq!(dismiss, json!({"id": id, "owner": handed["owner"]}));
    assert_eq!(pick_result(&mut origin, &id)["result"], "pending");

    set_lead(&mut origin.live.fixture.core, left, "follower");
    origin.live.fixture.core.commit();

    assert_eq!(slot_pick(&origin), None, "the slot frees");
    let picks = viewer.frames("pick.request");
    assert_eq!(picks.len(), 2, "handed out again");
    let moved = picks[1]["pick"].clone();
    assert_ne!(moved["offer"], handed["offer"]);
    let reply = json!({"kind": "pick.resolve", "pick": {"id": id, "owner": moved["owner"],
        "offer": moved["offer"], "item": "a"}});
    send(&mut origin, serial, &viewer, &reply);
    assert_eq!(pick_result(&mut origin, &id)["result"], "picked");
}

/// Upstream's `aPickShownHereFollowsTheLead`: a pick this machine shows moves out of the window's slot to the viewer
/// that takes the lead, which answers it.
#[test]
fn a_pick_shown_here_moves_to_the_viewer_that_takes_the_lead() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    set_lead(&mut origin.live.fixture.core, left, "leader");
    origin.live.fixture.core.commit();
    let id = open_pick(&mut origin);
    assert_eq!(slot_pick(&origin), Some(id.clone()), "shown here");

    set_lead(&mut origin.live.fixture.core, left, "follower");
    let (serial, viewer) = claimant(&mut origin, &[left]);

    assert_eq!(slot_pick(&origin), None, "the slot frees");
    let request = viewer.last("pick.request").expect("handed to the leader")["pick"].clone();
    assert_eq!(request["id"], json!(id));
    let reply = json!({"kind": "pick.resolve", "pick": {"id": id, "owner": request["owner"],
        "offer": request["offer"], "item": "a"}});
    send(&mut origin, serial, &viewer, &reply);
    assert_eq!(pick_result(&mut origin, &id)["result"], "picked");
}

/// Upstream's `aReplyToAnEarlierOfferOfThePickToTheSameViewerIsRefused`: a viewer handed the same pick twice is held to
/// its latest offer, so its answer and its refusal of the earlier one change nothing.
#[test]
fn a_reply_to_an_earlier_offer_of_the_same_pick_is_refused() {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    let left = origin.live.left;
    let (serial, viewer) = claimant(&mut origin, &[left]);
    let id = open_pick(&mut origin);
    let earlier = viewer.last("pick.request").expect("the leader gets the pick")["pick"].clone();
    set_lead(&mut origin.live.fixture.core, left, "leader");
    origin.live.fixture.core.commit();
    set_lead(&mut origin.live.fixture.core, left, "follower");
    origin.live.fixture.core.commit();
    let latest = viewer.last("pick.request").unwrap()["pick"].clone();
    assert_ne!(earlier["offer"], latest["offer"]);

    let stale = |kind: &str| {
        json!({"kind": kind, "pick": {"id": id, "owner": earlier["owner"],
        "offer": earlier["offer"], "item": "a"}})
    };
    send(&mut origin, serial, &viewer, &stale("pick.rejected"));
    send(&mut origin, serial, &viewer, &stale("pick.resolve"));
    assert_eq!(pick_result(&mut origin, &id)["result"], "pending");
    assert_eq!(slot_pick(&origin), None, "still with the viewer");
    let reply = json!({"kind": "pick.resolve", "pick": {"id": id, "owner": latest["owner"],
        "offer": latest["offer"], "item": "a"}});
    send(&mut origin, serial, &viewer, &reply);
    assert_eq!(pick_result(&mut origin, &id)["result"], "picked");
}

/// Upstream's `aViewerWithoutOffersRefusingTheAskOrPickItIsHandedIsNotHandedItAgain` on a headless origin: a viewer
/// that echoes no offers and refused an ask and a pick is not handed them again when it leads or presents again; a
/// viewer with offers is.
#[test]
fn a_viewer_without_offers_that_refused_work_is_never_handed_it_again() {
    let mut live = headless();
    let ask_id = opened_id(&ask(&mut live, "terminal", |_| {}));
    let pick_id = super::held_interactions::pick(&mut live);
    let (serial, old) = present(&mut live, &offerless());
    let handed = batch(&old);
    let [Body::AskRequest(asked), Body::PickRequest(picked)] = handed.as_slice() else {
        panic!("{handed:?}")
    };
    for refusal in [
        json!({"kind": "ask.rejected", "ask": {"id": ask_id, "owner": asked.owner}}),
        json!({"kind": "pick.rejected", "pick": {"id": pick_id, "owner": picked.owner}}),
    ] {
        live.fixture.core.presentation_line(serial, &frame(&old, &refusal));
        live.fixture.core.commit();
    }
    let seen = old.kinds().len();
    let leaders = json!({"kind": "lead.report", "lead": {"leaders": [wire(live.left)]}});
    live.fixture.core.presentation_line(serial, &frame(&old, &leaders));
    live.fixture.core.commit();
    let acquire = json!({"kind": "presenter.acquire"});
    live.fixture.core.presentation_line(serial, &frame(&old, &acquire));
    live.fixture.core.commit();
    let later = &old.kinds()[seen..];
    assert!(
        !later
            .iter()
            .any(|kind| ["ask.request", "pick.request", "pending.commit"].contains(&kind.as_str())),
        "{later:?}"
    );

    live.fixture.core.presentation_closed(serial);
    live.fixture.core.commit();
    let (_, next) = present(&mut live, &SUPPORTED_KINDS);
    let handed = batch(&next);
    assert!(
        matches!(handed.as_slice(), [Body::AskRequest(_), Body::PickRequest(_)]),
        "{handed:?}"
    );
}

/// Upstream's `aViewerWithoutOffersGivesWorkUpButIsNeverHandedItAgain` for a pick on a headless origin: a viewer that
/// echoes no offers gives the pick up to the viewer that takes the lead, and never gets it back.
#[test]
fn a_viewer_without_offers_is_never_handed_back_a_pick_it_gave_up() {
    let mut live = headless();
    super::held_interactions::pick(&mut live);
    let (old_serial, old) = present(&mut live, &offerless());
    assert!(matches!(batch(&old).as_slice(), [Body::PickRequest(_)]));
    let lead = |leaders: Vec<String>| json!({"kind": "lead.report", "lead": {"leaders": leaders}});
    let (new_serial, new) = subscribe_listing(&mut live.fixture.core, live.session, "presenter", &SUPPORTED_KINDS);
    live.fixture
        .core
        .presentation_line(new_serial, &frame(&new, &lead(vec![wire(live.left)])));
    live.fixture.core.commit();
    assert!(new.last("pick.request").is_some(), "the leader takes the pick");
    assert!(old.last("pick.dismiss").is_some());

    let seen = old.kinds().len();
    live.fixture
        .core
        .presentation_line(new_serial, &frame(&new, &lead(Vec::new())));
    live.fixture
        .core
        .presentation_line(old_serial, &frame(&old, &lead(vec![wire(live.left)])));
    live.fixture.core.commit();
    let later = &old.kinds()[seen..];
    assert!(
        !later
            .iter()
            .any(|kind| ["pick.request", "pending.commit"].contains(&kind.as_str())),
        "not handed back: {later:?}"
    );
}
