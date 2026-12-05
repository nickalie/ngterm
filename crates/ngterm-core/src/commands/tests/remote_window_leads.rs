//! A remote window keeps the lead each of its rows' panes held and takes it back after a reopen (upstream's
//! `RemoteCatalogMirrorTests`, `WindowLibraryRemoteTests` and `ControlServerRemoteCatalogTests` cases of #1082): its
//! first snapshot attaches each pane naming the attach it led with, a later one names none, and closing it ends its
//! panes' waits to reconnect.

use super::*;
use crate::remote::reconnect::RemoteLinkNotice;

const RECLAIM: &str = "NGTERM_LIVE_MANAGED_RECLAIM";

/// A window onto `box` whose view state saved `leads` for row `a`, closed and opened again before its first snapshot.
fn reopened_with(dir: &std::path::Path, a: &frames::CatalogSession, leads: &[(Uuid, &str)]) -> Remote {
    let mut remote = Remote::new(&server_version());
    remote.fixture.core.persistence = Some(LibraryPersistence::new(dir));
    remote.window = answered_id(&remote.open("box")).unwrap();
    remote.settle();
    remote.fixture.core.close_window(remote.window);
    let _ = remote.fixture.core.commit();
    let mut view = RemoteWindowViewState::default();
    view.sessions.insert(
        a.id(),
        SessionView {
            leads: leads.iter().map(|(pane, lead)| (*pane, (*lead).to_owned())).collect(),
            ..SessionView::default()
        },
    );
    view.save(&view_path(&remote)).unwrap();
    assert_eq!(answered_id(&remote.open("box")), Some(remote.window));
    remote.settle();
    remote
}

fn view_path(remote: &Remote) -> std::path::PathBuf {
    let persistence = remote.fixture.core.persistence.as_ref().unwrap();
    persistence.remote_view_path(remote.window)
}

fn primary_command(remote: &Remote, row: Uuid) -> String {
    readable(remote.row(row).launch.command.as_deref().expect("an attach"))
}

/// Mounts row `row`'s primary terminal, as the frontend does; its token.
fn mount(remote: &mut Remote, row: Uuid) -> String {
    let store = remote.fixture.core.library_mut().store_mut(remote.window).unwrap();
    let found = store.session_mut(row).unwrap();
    let token = wire(found.pane_identity);
    found
        .pane_slot_mut(StatusPane::Left)
        .replace(Box::new(ngterm_host::fakes::FakeSurface::new(token.clone())));
    token
}

#[test]
fn a_reopened_window_takes_back_a_saved_lead_on_its_first_snapshot_only() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (session("a"), session("b"));
    let pane = a.panes[0].identity;
    let mut remote = reopened_with(dir.path(), &a, &[(pane, "n1")]);
    let w = Uuid::new_v4();
    remote.snapshot(snapshot(vec![workspace(w, "w", vec![b.clone()])]));
    assert!(!primary_command(&remote, b.id()).contains(RECLAIM));

    // a row a later snapshot brings never takes back a lead saved before the open
    remote.snapshot(snapshot(vec![workspace(w, "w", vec![a.clone(), b.clone()])]));
    let command = primary_command(&remote, a.id());
    assert!(!command.contains(RECLAIM), "{command}");
}

#[test]
fn a_row_the_first_snapshot_restores_attaches_naming_its_saved_lead_without_the_claim() {
    let dir = tempfile::tempdir().unwrap();
    let a = session("a");
    let pane = a.panes[0].identity;
    let mut remote = reopened_with(dir.path(), &a, &[(pane, "n1")]);
    remote.snapshot(snapshot(vec![workspace(Uuid::new_v4(), "w", vec![a.clone()])]));
    let command = primary_command(&remote, a.id());
    assert!(command.contains(&format!("{RECLAIM}=n1")), "{command}");
    assert!(!command.contains("NGTERM_LIVE_MANAGED_CLAIM"), "{command}");
}

#[test]
fn a_remote_window_saves_the_lead_its_rows_panes_hold_and_nothing_for_a_follower() {
    let dir = tempfile::tempdir().unwrap();
    let a = session("a");
    let mut remote = reopened_with(dir.path(), &a, &[]);
    remote.snapshot(snapshot(vec![workspace(Uuid::new_v4(), "w", vec![a.clone()])]));
    let token = mount(&mut remote, a.id());
    let pane = a.panes[0].identity;
    let nonce = remote.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
    let saved = |remote: &mut Remote, role: &str| {
        let title = crate::PaneReport::Title(format!("ngterm-live-role;{nonce}:{role}:3"));
        assert!(remote.fixture.core.report_pane(a.id(), &token, &title));
        assert!(remote.fixture.core.save_window_checked(remote.window));
        RemoteWindowViewState::load(&view_path(remote))
            .sessions
            .get(&a.id())
            .map(|view| view.leads.clone())
            .unwrap_or_default()
    };
    assert_eq!(saved(&mut remote, "leader").get(&pane), Some(&nonce));
    assert!(saved(&mut remote, "follower").is_empty());
}

#[test]
fn closing_a_remote_window_ends_its_panes_waits_to_reconnect() {
    let mut remote = Remote::opened(&server_version());
    let a = session("a");
    remote.snapshot(snapshot(vec![workspace(Uuid::new_v4(), "w", vec![a.clone()])]));
    let token = mount(&mut remote, a.id());
    let pane = a.panes[0].identity;
    let nonce = remote.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
    let lost = crate::PaneReport::Title(RemoteLinkNotice::title(&nonce));
    assert!(remote.fixture.core.report_pane(a.id(), &token, &lost));
    remote.fixture.core.commit();
    assert!(remote.fixture.core.remote.viewer.reconnects.waiting(pane));

    remote.fixture.core.close_window(remote.window);
    remote.fixture.core.commit();
    assert!(!remote.fixture.core.library().is_open(remote.window));
    assert!(!remote.fixture.core.remote.viewer.reconnects.waiting(pane));
}
