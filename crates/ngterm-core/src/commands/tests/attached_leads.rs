//! An attached row keeps the lead each pane held across a relaunch (upstream's `AppStoreAttachedRestoreTests`,
//! `SnapshotRoundTripTests` and `RemoteReconnectTests` cases of #1082, onto ngterm's saved remote rows): the save
//! writes each pane's lead by its origin's live session, a pane waiting to reconnect writes the lead it will take back,
//! and the relaunch attaches without the claim, naming the saved attach. Finalizing a row ends its waits.

use std::collections::BTreeMap;

use ngterm_proto::Command;
use ngterm_proto::command::SessionCmd;

use super::viewer::{ORIGIN_SESSION, Viewer, viewer_reattached_from, viewer_with};
use super::{args, wire};
use crate::live::daemon_name;
use crate::persist::RemoteSessionSnapshot;
use crate::remote::reconnect::RemoteLinkNotice;

/// Reports `role` for the row's primary pane's current attachment; its nonce.
fn report(viewer: &mut Viewer, role: &str) -> String {
    let (session, pane) = (viewer.session, viewer.session().pane_identity);
    let nonce = viewer.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
    let title = crate::PaneReport::Title(format!("ngterm-live-role;{nonce}:{role}:4"));
    assert!(viewer.fixture.core.report_pane(session, &wire(pane), &title));
    nonce
}

/// The leads the window's next save writes for the attached row.
fn saved_leads(viewer: &mut Viewer) -> Option<BTreeMap<String, String>> {
    viewer.fixture.core.refresh_saved_leads();
    let leads = viewer.fixture.core.library().saved_leads().clone();
    let rows = viewer
        .fixture
        .store()
        .remote_sessions_snapshot(&leads)
        .expect("the attached row");
    rows.into_iter()
        .find(|row| row.session_id == ORIGIN_SESSION)
        .unwrap()
        .leads
}

#[test]
fn an_attached_row_saves_the_lead_its_pane_holds_by_the_origins_live_session() {
    let mut viewer = viewer_with(false);
    let daemon = daemon_name(viewer.origin.0);
    let nonce = report(&mut viewer, "leader");
    assert_eq!(saved_leads(&mut viewer), Some(BTreeMap::from([(daemon, nonce)])));
    report(&mut viewer, "follower");
    assert_eq!(saved_leads(&mut viewer), None);
}

#[test]
fn a_pane_waiting_to_reconnect_saves_the_lead_its_reconnect_takes_back() {
    let mut viewer = viewer_with(false);
    let (session, pane) = (viewer.session, viewer.session().pane_identity);
    let nonce = report(&mut viewer, "leader");
    let lost = crate::PaneReport::Title(RemoteLinkNotice::title(&nonce));
    assert!(viewer.fixture.core.report_pane(session, &wire(pane), &lost));
    // the attach stops after its link: its lead state goes, the wait keeps what it takes back
    viewer.fixture.core.pane_held(session, &wire(pane));
    assert_eq!(viewer.fixture.core.live.leads.nonce(pane), None);
    assert!(viewer.fixture.core.remote.viewer.reconnects.waiting(pane));
    assert_eq!(
        saved_leads(&mut viewer),
        Some(BTreeMap::from([(daemon_name(viewer.origin.0), nonce)]))
    );
}

#[test]
fn a_relaunch_attaches_a_saved_row_without_the_claim_naming_its_saved_lead() {
    let viewer = viewer_reattached_from(|workspace, origin| RemoteSessionSnapshot {
        leads: Some(BTreeMap::from([(daemon_name(origin.0), "n1".to_owned())])),
        host: "origin".to_owned(),
        session_id: ORIGIN_SESSION.to_owned(),
        name: "build".to_owned(),
        local_name: None,
        workspace_id: workspace,
        after_session_id: None,
        order: 0,
        parent_session_id: None,
        waiting_since: None,
        peer: None,
        followed_companions: None,
        companions_baselined: None,
        endpoint: None,
        ..crate::persist::RemoteSessionSnapshot::default()
    });
    let command = viewer.session().launch.command.clone().expect("an attach");
    let command = crate::remote::viewer_run::readable(&command);
    assert!(command.contains("NGTERM_LIVE_MANAGED_RECLAIM=n1"), "{command}");
    assert!(!command.contains("NGTERM_LIVE_MANAGED_CLAIM"), "{command}");
}

#[test]
fn closing_a_row_ends_its_waits_to_reconnect_once_the_close_is_final() {
    let mut viewer = viewer_with(false);
    let (session, pane) = (viewer.session, viewer.session().pane_identity);
    let nonce = report(&mut viewer, "leader");
    let lost = crate::PaneReport::Title(RemoteLinkNotice::title(&nonce));
    assert!(viewer.fixture.core.report_pane(session, &wire(pane), &lost));
    let undoable = args(|a| a.undoable = Some(true));
    let closed = viewer
        .fixture
        .send(Command::Session(SessionCmd::Close), Some(&wire(session)), undoable);
    assert!(closed.ok, "{closed:?}");
    viewer.fixture.core.commit();
    assert!(
        viewer.fixture.core.remote.viewer.reconnects.waiting(pane),
        "an undoable close keeps the wait"
    );

    viewer.fixture.core.library_mut().finalize_all_pending_closes();
    viewer.fixture.core.commit();
    assert!(!viewer.fixture.core.remote.viewer.reconnects.waiting(pane));
}
