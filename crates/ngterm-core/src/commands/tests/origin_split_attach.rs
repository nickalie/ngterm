//! A split the origin adds reaches its viewers once the origin's own attach of that pane answered: a viewer attaches
//! a pane it learns of at once, and an attach that finds no live session creates one there that only says it is gone,
//! which the origin's own attach of the pane then joins and ends with.

use ngterm_host::fakes::FakeSurface;
use serde_json::{Value, json};
use uuid::Uuid;

use super::live::{Live, live};
use super::remote::{Viewer, set_lead, subscribe_listing};
use super::wire;
use crate::commands::panes::PaneReport;
use crate::live::lead::{LeadAttachment, LeadNotice};
use crate::model::{SplitLayout, StatusPane};
use crate::pane_env::uuid_string;
use crate::remote::frames::PresentationLayout;
use crate::remote::hub::SUPPORTED_KINDS;

/// A live session with a presenter, its primary pane attached.
fn presented() -> (Live, Viewer) {
    let mut live = live();
    let left = live.left;
    set_lead(&mut live.fixture.core, left, "leader");
    let session = live.session;
    let (_, viewer) = subscribe_listing(&mut live.fixture.core, session, "presenter", &SUPPORTED_KINDS);
    (live, viewer)
}

/// Shows a new split whose terminal is `surface`, and returns its identity.
fn split_with(live: &mut Live, surface: impl FnOnce(Uuid) -> FakeSurface) -> Uuid {
    let session = live.session;
    let store = live.fixture.store_mut().unwrap();
    store.set_split_visibility(session, true, None);
    let found = store.session_mut(session).unwrap();
    let identity = found.split_pane_identity.unwrap();
    found
        .pane_slot_mut(StatusPane::Right)
        .replace(Box::new(surface(identity)));
    identity
}

fn live_terminal(identity: Uuid) -> FakeSurface {
    FakeSurface::new(uuid_string(identity)).with_live_session(true)
}

/// The panes of the layout `viewer` holds now, the last layout frame else the snapshot's, which it must accept.
fn panes(viewer: &Viewer) -> Value {
    let layout = viewer
        .frames("layout")
        .last()
        .map(|frame| frame["layout"].clone())
        .or_else(|| {
            viewer
                .frames("snapshot")
                .last()
                .map(|frame| frame["snapshot"]["layout"].clone())
        })
        .unwrap();
    let decoded: PresentationLayout = serde_json::from_value(layout.clone()).unwrap();
    assert!(decoded.is_valid(), "a viewer drops an invalid layout: {layout}");
    layout["panes"].clone()
}

/// What the pane's attach reports once the session server answered it.
fn answered(live: &mut Live, pane: Uuid, attachment: &LeadAttachment) {
    let session = live.session;
    let title = format!("{}{}:follower:1", LeadNotice::PREFIX, attachment.nonce);
    assert!(
        live.fixture
            .core
            .report_pane(session, &uuid_string(pane), &PaneReport::Title(title))
    );
    live.fixture.core.commit();
}

#[test]
fn a_split_reaches_the_viewers_once_its_attach_here_answered() {
    let (mut live, viewer) = presented();
    let left = live.left;
    let right = split_with(&mut live, live_terminal);
    let attachment = LeadAttachment::new(false);
    live.fixture.core.live.leads.begin(right, attachment.clone(), false);
    live.fixture.core.commit();
    assert_eq!(panes(&viewer), json!([wire(left)]), "its live session may not run yet");

    answered(&mut live, right, &attachment);

    assert_eq!(panes(&viewer), json!([wire(left), wire(right)]));
}

#[test]
fn a_split_whose_terminal_waits_to_start_is_left_out_of_a_new_viewers_snapshot() {
    let mut live = live();
    let left = live.left;
    set_lead(&mut live.fixture.core, left, "leader");
    split_with(&mut live, |identity| live_terminal(identity).with_realized(false));
    live.fixture.core.commit();
    let session = live.session;

    let (_, viewer) = subscribe_listing(&mut live.fixture.core, session, "presenter", &SUPPORTED_KINDS);

    assert_eq!(panes(&viewer), json!([wire(left)]));
    let snapshot = &viewer.frames("snapshot")[0]["snapshot"]["layout"];
    assert_eq!(snapshot.get("axis"), None, "a viewer sees no split yet");
}

#[test]
fn a_split_listed_once_stays_with_the_viewers_while_it_attaches_again() {
    let (mut live, viewer) = presented();
    let left = live.left;
    let right = split_with(&mut live, live_terminal);
    set_lead(&mut live.fixture.core, right, "follower");
    live.fixture.core.commit();
    assert_eq!(panes(&viewer), json!([wire(left), wire(right)]));
    let layouts = viewer.frames("layout").len();

    live.fixture
        .core
        .live
        .leads
        .begin(right, LeadAttachment::new(true), true);
    live.fixture.core.commit();
    live.fixture
        .core
        .live
        .leads
        .begin(right, LeadAttachment::new(false), false);
    live.fixture.core.commit();

    assert_eq!(
        viewer.frames("layout").len(),
        layouts,
        "its session runs on, so no viewer drops the replica"
    );
}

#[test]
fn a_split_whose_terminal_runs_without_a_live_session_is_listed_at_once() {
    let (mut live, viewer) = presented();
    let left = live.left;
    let right = split_with(&mut live, |identity| FakeSurface::new(uuid_string(identity)));
    live.fixture.core.commit();

    assert_eq!(panes(&viewer), json!([wire(left), wire(right)]));
}

#[test]
fn a_split_with_no_terminal_mounted_yet_waits_for_its_attach() {
    let (mut live, viewer) = presented();
    let left = live.left;
    let session = live.session;
    let store = live.fixture.store_mut().unwrap();
    store.set_split_visibility(session, true, None);
    let right = store.session(session).unwrap().split_pane_identity.unwrap();
    live.fixture.core.commit();
    assert_eq!(
        panes(&viewer),
        json!([wire(left)]),
        "the window mounts its terminal after this commit"
    );

    set_lead(&mut live.fixture.core, right, "leader");
    live.fixture.core.commit();

    assert_eq!(panes(&viewer), json!([wire(left), wire(right)]));
}

#[test]
fn a_restored_split_is_listed_as_its_session_runs_on_from_before_the_launch() {
    let mut live = live();
    let session = live.session;
    let left = live.left;
    let right = Uuid::new_v4();
    let found = live.fixture.store_mut().unwrap().session_mut(session).unwrap();
    found.split = SplitLayout {
        exists: true,
        shown: true,
        ..SplitLayout::default()
    };
    found.split_pane_identity = Some(right);

    let (_, viewer) = subscribe_listing(&mut live.fixture.core, session, "presenter", &SUPPORTED_KINDS);

    assert_eq!(panes(&viewer), json!([wire(left), wire(right)]));
}

#[test]
fn a_split_whose_attach_stopped_before_it_answered_reaches_the_viewers() {
    let (mut live, viewer) = presented();
    let left = live.left;
    let session = live.session;
    let right = split_with(&mut live, live_terminal);
    live.fixture
        .core
        .live
        .leads
        .begin(right, LeadAttachment::new(false), false);
    live.fixture.core.commit();
    assert_eq!(panes(&viewer), json!([wire(left)]));

    live.fixture.core.pane_held(session, &uuid_string(right));
    live.fixture.core.commit();

    assert_eq!(
        panes(&viewer),
        json!([wire(left), wire(right)]),
        "the origin shows the pane, so its viewers do too"
    );
}

#[test]
fn a_new_split_swapped_in_as_primary_still_waits_for_its_attach() {
    let (mut live, viewer) = presented();
    let left = live.left;
    let session = live.session;
    let right = split_with(&mut live, live_terminal);
    let attachment = LeadAttachment::new(false);
    live.fixture.core.live.leads.begin(right, attachment.clone(), false);
    live.fixture.core.commit();

    live.fixture.store_mut().unwrap().swap_panes(session).unwrap();
    live.fixture.core.commit();
    assert_eq!(panes(&viewer), json!([wire(left)]), "its live session may not run yet");

    answered(&mut live, right, &attachment);

    assert_eq!(panes(&viewer), json!([wire(right), wire(left)]));
}

#[test]
fn a_new_split_promoted_to_the_only_pane_is_listed_as_the_session_lists_one_pane() {
    let (mut live, viewer) = presented();
    let session = live.session;
    let right = split_with(&mut live, live_terminal);
    live.fixture
        .core
        .live
        .leads
        .begin(right, LeadAttachment::new(false), false);
    live.fixture.core.commit();

    live.fixture.store_mut().unwrap().close_primary_pane(session);
    live.fixture.core.commit();

    assert_eq!(panes(&viewer), json!([wire(right)]));
}

#[test]
fn a_new_split_left_alone_by_a_swap_and_a_close_is_listed_as_the_session_lists_one_pane() {
    let (mut live, viewer) = presented();
    let session = live.session;
    let right = split_with(&mut live, live_terminal);
    live.fixture
        .core
        .live
        .leads
        .begin(right, LeadAttachment::new(false), false);
    live.fixture.core.commit();

    let store = live.fixture.store_mut().unwrap();
    store.swap_panes(session).unwrap();
    store.close_split(session);
    live.fixture.core.commit();

    assert_eq!(panes(&viewer), json!([wire(right)]));
}
