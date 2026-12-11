//! What the phone tells the origin about the work it takes: the `offer` each answer echoes, the panes it leads, and
//! the ping that settles whether the origin ended a session a pane's attach saw go.

use std::collections::BTreeSet;

use ngterm_core::remote::frames::{PresentationLeadReport, PresentationPickAnswer};
use ngterm_core::remote::hub::{ENDED_KIND, LEAD_REPORT_KIND};

use super::picks::pick;
use super::*;

fn offered_ask(id: &str, owner: i64, offer: i64) -> PresentationAsk {
    PresentationAsk {
        offer: Some(offer),
        ..ask(id, owner)
    }
}

fn yes() -> AskReply {
    AskReply {
        button: Some("yes".to_owned()),
        ..AskReply::default()
    }
}

fn check(key: u64) -> GoneCheck {
    GoneCheck {
        key,
        machine_id: MACHINE.to_owned(),
        session_id: SESSION.to_owned(),
    }
}

fn ask_ended(harness: &Harness, key: u64) -> bool {
    harness.presentations.borrow_mut().ask_ended(check(key))
}

fn unended(harness: &Harness) -> Vec<GoneCheck> {
    harness.presentations.borrow_mut().take_unended()
}

/// Answers the hello as an origin that sends `ended`, and connects the stream.
async fn speaks_ended(harness: &mut Harness) {
    harness.deliver(hello(&[ENDED_KIND])).await;
    harness.deliver(Body::Snapshot(PresentationSnapshot::default())).await;
}

fn report(harness: &Harness, leads: &BTreeSet<Uuid>) {
    harness
        .presentations
        .borrow_mut()
        .report_leads(|machine_id, session_id| {
            assert_eq!((machine_id, session_id), (MACHINE, SESSION));
            leads.clone()
        });
}

#[test]
fn each_answer_echoes_the_offer_of_the_hand_over_it_answers() {
    local(async {
        let mut harness = Harness::attached(Some(1)).await;
        harness.deliver(hello(&[OFFER_ID_KIND])).await;
        harness.received().await;

        harness.deliver(Body::AskRequest(offered_ask("a1", 42, 5))).await;
        // moved away and offered again: the answer names the latest offer
        harness.deliver(Body::AskRequest(offered_ask("a1", 42, 6))).await;
        let mut handed = pick("p1", 43);
        handed.offer = Some(9);
        harness.deliver(Body::PickRequest(handed)).await;
        assert!(harness.received().await.bodies.is_empty(), "nothing is refused");

        let presentations = &harness.presentations;
        assert!(presentations.borrow_mut().answer_ask(MACHINE, SESSION, "a1", yes()));
        let picked = PickReply::Picked { item: "api".to_owned() };
        assert!(presentations.borrow_mut().answer_pick(MACHINE, SESSION, "p1", picked));
        assert_eq!(
            harness.received().await.bodies,
            [
                Body::AskResolve(frames::PresentationAskAnswer {
                    id: "a1".to_owned(),
                    owner: 42,
                    button: Some("yes".to_owned()),
                    text: None,
                    selected: None,
                    offer: Some(6),
                }),
                Body::PickResolve(PresentationPickAnswer {
                    id: "p1".to_owned(),
                    owner: 43,
                    item: Some("api".to_owned()),
                    query: None,
                    offer: Some(9),
                }),
            ]
        );
    });
}

#[test]
fn the_panes_the_phone_leads_reach_an_origin_that_takes_them_once_per_change() {
    local(async {
        let mut harness = Harness::attached(Some(1)).await;
        let pane = Uuid::parse_str(PANE).unwrap();
        let led = BTreeSet::from([pane]);
        harness.received().await;

        report(&harness, &led);
        assert!(
            harness.received().await.bodies.is_empty(),
            "nothing before the hello's answer"
        );
        harness.deliver(hello(&["status"])).await;
        report(&harness, &led);
        assert!(
            harness.received().await.bodies.is_empty(),
            "an origin that takes no lead report"
        );

        harness.deliver(hello(&[LEAD_REPORT_KIND])).await;
        report(&harness, &led);
        report(&harness, &led);
        report(&harness, &BTreeSet::new());
        assert_eq!(
            harness.received().await.bodies,
            [
                Body::LeadReport(PresentationLeadReport { leaders: vec![pane] }),
                Body::LeadReport(PresentationLeadReport { leaders: Vec::new() }),
            ]
        );

        // a new link hears the set again
        harness.end(ChannelEnd::Lost("reset".to_owned())).await;
        harness.tick_after(Duration::from_secs(60)).await;
        harness.open().await;
        harness.deliver(hello(&[LEAD_REPORT_KIND])).await;
        harness.received().await;
        report(&harness, &BTreeSet::new());
        assert_eq!(
            harness.received().await.bodies,
            [Body::LeadReport(PresentationLeadReport { leaders: Vec::new() })]
        );
    });
}

#[test]
fn a_gone_check_asks_an_origin_that_sends_ended_and_its_answer_or_a_lost_link_leaves_it_to_the_listing() {
    local(async {
        let mut harness = Harness::attached(Some(1)).await;
        harness.received().await;
        assert!(!ask_ended(&harness, 1), "no answer to the hello yet");
        harness.deliver(hello(&["status"])).await;
        assert!(!ask_ended(&harness, 1), "an origin that never sends ended");

        speaks_ended(&mut harness).await;
        harness.received().await;
        assert!(ask_ended(&harness, 1));
        assert_eq!(harness.received().await.bodies, [Body::Ping]);
        assert!(unended(&harness).is_empty(), "the answer has not come");
        harness.deliver(Body::Ack).await;
        assert_eq!(unended(&harness), [check(1)]);
        assert!(unended(&harness).is_empty());

        assert!(ask_ended(&harness, 2));
        harness.end(ChannelEnd::Lost("reset".to_owned())).await;
        assert_eq!(unended(&harness), [check(2)]);
        assert!(!ask_ended(&harness, 3), "no link");
        assert!(!harness.presentations.borrow().ended(MACHINE, SESSION));
    });
}

#[test]
fn an_ended_queued_ahead_of_the_answer_ends_the_session_and_leaves_nothing_to_the_listing() {
    local(async {
        let mut harness = Harness::attached(Some(1)).await;
        speaks_ended(&mut harness).await;
        assert!(ask_ended(&harness, 1));
        harness.take_events();

        harness.deliver(Body::Ended).await;
        harness.deliver(Body::Ack).await;

        let events = harness.take_events();
        assert_eq!(
            events.last(),
            Some(&MobileEvent::SessionEnded {
                machine_id: MACHINE.to_owned(),
                session_id: SESSION.to_owned(),
            })
        );
        assert!(unended(&harness).is_empty());
        assert!(harness.presentations.borrow().ended(MACHINE, SESSION));
        assert!(!ask_ended(&harness, 2), "the stream is gone for good");
    });
}

#[test]
fn a_stream_stopped_for_a_suspend_leaves_its_gone_checks_to_the_listing() {
    local(async {
        let mut harness = Harness::attached(Some(1)).await;
        speaks_ended(&mut harness).await;
        assert!(ask_ended(&harness, 1));
        assert_eq!(harness.received().await.bodies.last(), Some(&Body::Ping));

        drop(harness.presentations.borrow_mut().stop_machine(MACHINE));
        assert_eq!(unended(&harness), [check(1)]);

        harness
            .presentations
            .borrow_mut()
            .machine_up(MACHINE, &harness.connection, harness.now.get());
        harness.open().await;
        assert!(!ask_ended(&harness, 2), "the new link has not answered the hello");
        speaks_ended(&mut harness).await;
        assert!(ask_ended(&harness, 2));
        harness.presentations.borrow_mut().suspend_machine(MACHINE);
        assert_eq!(unended(&harness), [check(2)]);
    });
}
