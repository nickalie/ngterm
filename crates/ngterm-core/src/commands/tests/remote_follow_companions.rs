//! Following an origin's companions on attached rows (upstream's #1044: `AppStoreCompanionMembershipTests`,
//! `PresentationHubTests` and `ControlServerFollowCompanionsTests`): an origin publishes each session's companion
//! membership to the viewers listing the kind, and a top-level attached row attaches each new member under itself.

use ngterm_proto::command::SessionCmd;
use serde_json::{Value, json};
use uuid::Uuid;

use super::live::live;
use super::remote::{OLDER_KINDS, subscribe_listing};
use super::viewer::{ORIGIN_SESSION, Viewer, viewer_with};
use super::{answered_id, args, wire};
use crate::model::{CompanionPromotion, NewSession, SessionContent};

const FOLLOWING_KINDS: [&str; 2] = ["status", "companions"];

fn members(viewer: &super::remote::Viewer) -> Vec<Value> {
    viewer
        .frames("companions")
        .into_iter()
        .map(|frame| frame["companions"]["members"].clone())
        .collect()
}

// MARK: - origin

#[test]
fn a_viewer_listing_the_kind_starts_from_the_snapshots_members_and_gets_each_changed_list_once() {
    let mut live = live();
    let session = live.session;
    let (_, following) = subscribe_listing(&mut live.fixture.core, session, "mirror", &FOLLOWING_KINDS);
    let (_, older) = subscribe_listing(&mut live.fixture.core, session, "mirror", &OLDER_KINDS);
    assert_eq!(
        following.last("snapshot").unwrap()["snapshot"]["companions"],
        json!({"members": []})
    );

    let created = live
        .fixture
        .session(SessionCmd::CompanionNew, Some(&wire(session)), args(|_| {}));
    let child = wire(answered_id(&created).unwrap());
    live.fixture.core.commit();
    live.fixture.core.commit();

    assert_eq!(members(&following), [json!([{"id": child, "kind": "terminal"}])]);
    assert!(older.frames("companions").is_empty(), "an older viewer gets none");

    let closed = live.fixture.session(SessionCmd::Close, Some(&child), args(|_| {}));
    assert!(closed.ok, "{closed:?}");
    live.fixture.core.commit();
    assert_eq!(
        members(&following),
        [json!([{"id": child, "kind": "terminal"}]), json!([])],
        "a soft close leaves the membership"
    );
}

#[test]
fn a_companion_made_before_the_subscribe_is_in_the_snapshot_and_not_sent_again() {
    let mut live = live();
    let session = live.session;
    let created = live
        .fixture
        .session(SessionCmd::CompanionNew, Some(&wire(session)), args(|_| {}));
    let child = wire(answered_id(&created).unwrap());
    live.fixture.core.commit();

    let (_, following) = subscribe_listing(&mut live.fixture.core, session, "mirror", &FOLLOWING_KINDS);
    live.fixture.core.commit();

    assert_eq!(
        following.last("snapshot").unwrap()["snapshot"]["companions"],
        json!({"members": [{"id": child, "kind": "terminal"}]})
    );
    assert!(members(&following).is_empty());
}

// MARK: - viewer

const CHILD: &str = "0A0B0C0D-0000-0000-0000-0000000000C1";
const OTHER: &str = "0A0B0C0D-0000-0000-0000-0000000000C2";
const FOLLOWING: [&str; 3] = ["status", "layout", "companions"];

fn membership(ids: &[&str]) -> Value {
    json!({"members": ids.iter().map(|id| json!({"id": id, "kind": "terminal"})).collect::<Vec<_>>()})
}

/// A viewer whose origin speaks the membership, connected with `members` as its first list.
fn following(members: &[&str]) -> Viewer {
    let mut viewer = viewer_with(false);
    let left = viewer.origin.0;
    viewer.connect_listing(
        &FOLLOWING,
        &json!({"layout": {"panes": [wire(left)], "primary": wire(left), "shown": false},
                "companions": membership(members)}),
    );
    viewer
}

/// The origin lists `children` as companions of its session, each attachable.
fn list_children(viewer: &Viewer, children: &[&str]) {
    viewer.edit_tree(|remote| {
        let sessions = remote["sessions"].as_array_mut().unwrap();
        sessions.truncate(1);
        sessions[0]["companions"] = json!(
            children
                .iter()
                .map(|id| json!({"id": id, "name": "child"}))
                .collect::<Vec<_>>()
        );
        for child in children {
            let daemon = crate::remote::peer::daemon_name(crate::remote::peer::RemotePeer::Ngterm, Uuid::new_v4());
            sessions.push(
                json!({"id": child, "name": "child", "windowID": "W", "windowName": "main",
                "workspaceID": "WS", "workspaceName": "dev", "cwd": "/repo", "parent": ORIGIN_SESSION,
                "panes": [{"pane": "left", "daemon": daemon}]}),
            );
        }
    });
}

/// The rows here showing origin session `id`.
fn rows_showing(viewer: &Viewer, id: &str) -> Vec<Uuid> {
    viewer
        .fixture
        .store()
        .sessions()
        .filter(|row| row.remote_session_id() == Some(id))
        .map(crate::model::Session::id)
        .collect()
}

/// Runs the remote tick until no follow pass runs, the off-thread listings answered.
fn settle(viewer: &mut Viewer) {
    settle_after(viewer, std::time::Duration::ZERO);
}

/// [`settle`], the tick's clock `ahead` of now.
fn settle_after(viewer: &mut Viewer, ahead: std::time::Duration) {
    for _ in 0..400 {
        viewer.fixture.core.remote_tick(std::time::Instant::now() + ahead);
        viewer.fixture.core.commit();
        if viewer.fixture.core.remote.viewer.follows.is_idle() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the follow pass never finished");
}

fn tree_reads(viewer: &Viewer) -> usize {
    viewer
        .runs()
        .iter()
        .filter(|argv| argv.last().is_some_and(|line| line.contains("tree")))
        .count()
}

#[test]
fn the_first_list_is_the_baseline_and_a_new_member_attaches_under_the_row_without_the_selection_or_a_lead() {
    let mut viewer = following(&[OTHER]);
    assert_eq!(viewer.node()["followsCompanions"], json!(true));
    let reads = tree_reads(&viewer);
    settle(&mut viewer);
    assert_eq!(tree_reads(&viewer), reads, "a baselined member is not attached");
    assert!(rows_showing(&viewer, OTHER).is_empty());

    list_children(&viewer, &[OTHER, CHILD]);
    viewer.frame(json!({"kind": "companions", "companions": membership(&[OTHER, CHILD])}));
    settle(&mut viewer);

    let rows = rows_showing(&viewer, CHILD);
    assert_eq!(rows.len(), 1, "one row for the new member");
    let store = viewer.fixture.store();
    let child = store.session(rows[0]).unwrap();
    assert_eq!(child.parent_id(), Some(viewer.session));
    assert_eq!(store.selected_session_id(), Some(viewer.session), "the selection stays");
    assert_ne!(
        viewer.fixture.core.live.leads.role(child.pane_identity),
        Some(crate::live::lead::LeadRole::Leader),
        "the follower claims no lead"
    );
    assert!(rows_showing(&viewer, OTHER).is_empty(), "the baseline stays handled");
}

/// Delivers list `ids` on the row's own stream `link`, as revision `rev`.
fn deliver(viewer: &mut Viewer, link: crate::remote::LinkKey, rev: i64, ids: &[&str]) {
    let list = json!({"kind": "companions", "gen": 5, "rev": rev, "companions": membership(ids)});
    viewer
        .fixture
        .core
        .viewer_line(link, &serde_json::to_vec(&list).unwrap());
    viewer.fixture.core.commit();
}

#[test]
fn a_member_closed_here_stays_closed_and_the_handled_set_is_saved_with_the_row() {
    let mut viewer = following(&[]);
    let parent_link = viewer.link().0.borrow().key.unwrap();
    list_children(&viewer, &[CHILD]);
    viewer.frame(json!({"kind": "companions", "companions": membership(&[CHILD])}));
    settle(&mut viewer);
    let child = rows_showing(&viewer, CHILD)[0];

    let closed = viewer
        .fixture
        .session(SessionCmd::Close, Some(&wire(child)), args(|_| {}));
    assert!(closed.ok, "{closed:?}");
    viewer.fixture.core.commit();
    list_children(&viewer, &[CHILD, OTHER]);
    deliver(&mut viewer, parent_link, 99, &[CHILD, OTHER]);
    settle(&mut viewer);

    assert_eq!(rows_showing(&viewer, OTHER).len(), 1, "a pass ran after the close");
    assert!(
        rows_showing(&viewer, CHILD).is_empty(),
        "a closed member is not attached again"
    );
    let saved = viewer
        .fixture
        .store()
        .remote_sessions_snapshot(&std::collections::HashMap::new())
        .unwrap();
    let row = saved.iter().find(|row| row.session_id == ORIGIN_SESSION).unwrap();
    assert_eq!(row.companions_baselined, Some(true));
    assert!(
        row.followed_companions.as_ref().unwrap().iter().any(|id| id == CHILD),
        "{row:?}"
    );
}

#[test]
fn a_member_the_origin_lists_under_another_session_waits_for_the_next_list() {
    let mut viewer = following(&[]);
    list_children(&viewer, &[CHILD]);
    viewer.edit_tree(|remote| remote["sessions"][1]["parent"] = json!(OTHER));
    viewer.frame(json!({"kind": "companions", "companions": membership(&[CHILD])}));
    settle(&mut viewer);
    assert!(rows_showing(&viewer, CHILD).is_empty());

    list_children(&viewer, &[CHILD]);
    viewer.frame(json!({"kind": "companions", "companions": membership(&[CHILD])}));
    settle(&mut viewer);
    assert_eq!(rows_showing(&viewer, CHILD).len(), 1, "the next list tries it again");
}

#[test]
fn an_origin_without_the_kind_or_a_lost_stream_follows_nothing() {
    let mut viewer = viewer_with(false);
    let left = viewer.origin.0;
    viewer.connect(
        &json!({"layout": {"panes": [wire(left)], "primary": wire(left), "shown": false},
                            "companions": membership(&[])}),
    );
    assert!(viewer.node().get("followsCompanions").is_none());

    let mut viewer = following(&[]);
    viewer.answer_page_attach(255, "");
    viewer.frame(json!({"kind": "companions", "companions": {"members": [{"id": CHILD, "kind": "page"}]}}));
    settle(&mut viewer);
    assert_eq!(page_attaches(&viewer), 1);
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "gone");
    viewer.fixture.core.commit();
    assert!(
        viewer.node().get("followsCompanions").is_none(),
        "a stream that is down follows nothing"
    );
    settle_after(&mut viewer, std::time::Duration::from_secs(10));
    assert_eq!(page_attaches(&viewer), 1, "a due retry waits for the next snapshot");
}

#[test]
fn this_machines_own_create_holds_the_followers_until_it_is_released() {
    let mut viewer = following(&[]);
    list_children(&viewer, &[CHILD]);
    let endpoint: ngterm_proto::ControlLiveEndpoint = serde_json::from_value(
        json!({"executable": "/opt/ngterm/bin/ngterm-session", "socketDirectory": "/tmp/ngterm-live-o"}),
    )
    .unwrap();
    let key = crate::remote::follow::OriginKey::new("origin", &endpoint, &ORIGIN_SESSION.to_lowercase());
    let held = viewer.fixture.core.hold_companion_follow(key.clone());
    viewer.fixture.core.hold_companion_follow(key.clone());

    viewer.frame(json!({"kind": "companions", "companions": membership(&[CHILD])}));
    settle(&mut viewer);
    assert!(
        rows_showing(&viewer, CHILD).is_empty(),
        "a held origin session's followers wait"
    );

    viewer.fixture.core.release_companion_follow(&held);
    settle(&mut viewer);
    assert!(rows_showing(&viewer, CHILD).is_empty(), "until the last hold goes");
    viewer.fixture.core.release_companion_follow(&key);
    settle(&mut viewer);
    assert_eq!(rows_showing(&viewer, CHILD).len(), 1);
}

#[test]
fn a_page_member_with_no_answer_is_retried_on_the_backoff_and_a_final_refusal_marks_it() {
    let mut viewer = following(&[]);
    viewer.answer_page_attach(255, "");
    viewer.frame(json!({"kind": "companions", "companions": {"members": [{"id": CHILD, "kind": "page"}]}}));
    settle(&mut viewer);
    let attaches = |viewer: &Viewer| {
        viewer
            .runs()
            .iter()
            .filter(|argv| argv.last().is_some_and(|line| line.contains("page-attach")))
            .count()
    };
    assert_eq!(attaches(&viewer), 1);
    settle(&mut viewer);
    assert_eq!(attaches(&viewer), 1, "a retry waits for its backoff");

    let refusal = json!({"ok": false, "error": "a page on this machine's loopback cannot be shown on another machine"});
    viewer.answer_page_attach(0, &refusal.to_string());
    settle_after(&mut viewer, std::time::Duration::from_secs(10));
    assert_eq!(attaches(&viewer), 2, "the due retry asks again");
    let followed = viewer
        .session()
        .remote_presentation()
        .unwrap()
        .followed_companions
        .clone();
    assert!(followed.contains(CHILD), "a final refusal is handled: {followed:?}");
    assert!(rows_showing(&viewer, CHILD).is_empty());
}

/// The refusal of a loopback, text or document page is final in this build's words, in upstream's and in an older
/// ngterm's.
#[test]
fn a_page_member_refused_for_good_is_handled_in_each_wording() {
    for error in [
        "a page on this machine's loopback cannot be shown on another machine",
        "a page on this Mac's loopback cannot be shown on another Mac",
        "a text or document page cannot be shown on another machine",
        "a text or document page cannot be shown on another Mac",
        "a markdown, text or document page cannot be shown on another Mac",
    ] {
        let mut viewer = following(&[]);
        viewer.answer_page_attach(0, &json!({"ok": false, "error": error}).to_string());
        viewer.frame(json!({"kind": "companions", "companions": {"members": [{"id": CHILD, "kind": "page"}]}}));
        settle(&mut viewer);
        assert!(followed(&viewer).contains(CHILD), "{error}");
    }
}

/// Upstream's `followPage`: only a loopback or content page is refused for good; an unreadable one waits for the
/// next list.
#[test]
fn a_page_member_refused_as_unreadable_waits_for_the_next_list() {
    let list = json!({"kind": "companions", "companions": {"members": [{"id": CHILD, "kind": "page"}]}});
    let mut viewer = following(&[]);
    let refusal = json!({"ok": false, "error": "an unreadable saved page cannot be shown on another machine"});
    viewer.answer_page_attach(0, &refusal.to_string());
    viewer.frame(list.clone());
    settle(&mut viewer);
    assert_eq!(page_attaches(&viewer), 1);
    assert!(!followed(&viewer).contains(CHILD), "an unreadable page is not handled");

    settle_after(&mut viewer, std::time::Duration::from_secs(10));
    assert_eq!(page_attaches(&viewer), 1, "it waits for a list, not a backoff");
    viewer.frame(list);
    settle(&mut viewer);
    assert_eq!(page_attaches(&viewer), 2, "the next list asks again");
}

#[test]
fn a_handed_page_that_gets_no_answer_says_what_ssh_said_on_one_line() {
    let mut viewer = following(&[]);
    viewer.refuse_page_attach("Connection reset by peer\r\n\u{1b}[31mConnection lost\u{1b}[0m\r\n");
    viewer.fixture.core.take_notifications();
    let companion = crate::remote::frames::PresentationCompanion {
        session: CHILD.to_owned(),
    };
    viewer.fixture.core.attach_handed_companion(viewer.session, &companion);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !viewer.fixture.core.remote.viewer.handed_companions.is_empty() {
        assert!(std::time::Instant::now() < deadline, "the handover never finished");
        std::thread::sleep(std::time::Duration::from_millis(5));
        viewer.fixture.core.remote_tick(std::time::Instant::now());
    }
    let bodies: Vec<String> = viewer
        .fixture
        .core
        .take_notifications()
        .into_iter()
        .filter_map(|effect| match effect {
            crate::NotificationEffect::App { body, .. } => Some(body),
            _ => None,
        })
        .collect();
    assert_eq!(
        bodies,
        ["Could not show a page companion from origin: Connection reset by peer Connection lost"]
    );
}

#[test]
fn a_page_member_handed_over_under_another_session_waits_and_under_this_row_is_shown_beneath_it() {
    let handover = |parent: &str| handover(parent, false);
    let list = json!({"kind": "companions", "companions": {"members": [{"id": CHILD, "kind": "page"}]}});
    let mut viewer = following(&[]);
    viewer.fixture.core.set_html_host(Box::new(PageHost::default()));
    viewer
        .fixture
        .core
        .set_page_helper_launcher(std::rc::Rc::new(Launcher::default()));
    viewer.answer_page_attach(0, &handover(OTHER));
    viewer.frame(list.clone());
    settle(&mut viewer);
    assert!(
        rows_showing(&viewer, CHILD).is_empty(),
        "a page under another session waits"
    );
    assert!(
        !viewer
            .session()
            .remote_presentation()
            .unwrap()
            .followed_companions
            .contains(CHILD)
    );

    viewer.answer_page_attach(0, &handover(ORIGIN_SESSION));
    viewer.frame(list);
    settle(&mut viewer);
    let rows = rows_showing(&viewer, CHILD);
    assert_eq!(rows.len(), 1, "the next list shows the page");
    let store = viewer.fixture.store();
    let page = store.session(rows[0]).unwrap();
    assert_eq!(page.parent_id(), Some(viewer.session));
    assert!(page.overlay.page().is_some());
    assert_eq!(store.selected_session_id(), Some(viewer.session), "the selection stays");
}

#[test]
fn a_member_shown_here_already_is_marked_handled_and_not_attached_twice() {
    let mut viewer = following(&[]);
    list_children(&viewer, &[CHILD]);
    viewer.edit_tree(|remote| remote["sessions"][1]["parent"] = Value::Null);
    let parent_link = viewer.link().0.borrow().key.unwrap();
    let attached = super::viewer::attach(&mut viewer.fixture.core, Some("origin"), Some(CHILD));
    assert!(attached.ok, "{attached:?}");
    viewer.fixture.core.commit();
    assert_eq!(rows_showing(&viewer, CHILD).len(), 1);

    list_children(&viewer, &[CHILD]);
    let list = json!({"kind": "companions", "gen": 5, "rev": 99, "companions": membership(&[CHILD])});
    viewer
        .fixture
        .core
        .viewer_line(parent_link, &serde_json::to_vec(&list).unwrap());
    viewer.fixture.core.commit();
    settle(&mut viewer);
    assert_eq!(rows_showing(&viewer, CHILD).len(), 1, "no second row");
    let followed = viewer
        .session()
        .remote_presentation()
        .unwrap()
        .followed_companions
        .clone();
    assert!(followed.contains(CHILD), "{followed:?}");
}

/// Upstream's `WindowLibraryFollowCompanionsTests` through the core: a member the follow attaches is marked on the
/// saved rows of a closed window's file that show the origin session at the same endpoint, and on no other.
#[test]
fn a_followed_member_is_marked_in_a_closed_windows_file_for_the_same_origin_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut viewer = following(&[]);
    let persistence = crate::persist::LibraryPersistence::new(dir.path());
    let closed = viewer.fixture.core.library_mut().new_window(Some("old"));
    viewer.fixture.core.library_mut().close_window(closed);
    let live = viewer
        .session()
        .remote_presentation()
        .unwrap()
        .binding
        .origin
        .clone()
        .unwrap()
        .endpoint;
    let mut elsewhere = live.clone();
    elsewhere.socket_directory = "/tmp/ngterm-live-other".to_owned();
    let row = |endpoint| crate::persist::RemoteSessionSnapshot {
        leads: None,
        host: "origin".to_owned(),
        session_id: ORIGIN_SESSION.to_lowercase(),
        name: "build".to_owned(),
        local_name: None,
        workspace_id: Uuid::new_v4(),
        after_session_id: None,
        order: 0,
        parent_session_id: None,
        waiting_since: None,
        peer: None,
        followed_companions: None,
        companions_baselined: Some(true),
        endpoint: Some(endpoint),
        ..crate::persist::RemoteSessionSnapshot::default()
    };
    let file = crate::persist::PersistenceStore::new(persistence.window_path(closed));
    file.save(&crate::persist::Snapshot {
        remote_sessions: Some(vec![row(live), row(elsewhere)]),
        ..crate::persist::Snapshot::default()
    })
    .unwrap();
    viewer.fixture.core.persistence = Some(persistence);

    list_children(&viewer, &[CHILD]);
    viewer.frame(json!({"kind": "companions", "companions": membership(&[CHILD])}));
    settle(&mut viewer);
    assert_eq!(rows_showing(&viewer, CHILD).len(), 1);

    let rows = file.load().remote_sessions.unwrap();
    assert_eq!(rows[0].followed_companions.as_deref(), Some(&[CHILD.to_owned()][..]));
    assert_eq!(rows[1].followed_companions, None, "another live instance's row");
}

/// The origin's handover of page companion [`CHILD`] under `parent`.
fn handover(parent: &str, persistent: bool) -> String {
    let page = json!({"page": Uuid::new_v4(), "token": "tok-1", "identity": "report.html",
        "source": {"file": {"path": "/srv/report.html", "grantRoot": "/srv"}}, "chromeless": false,
        "javascript": true, "navigation": false, "browse": false, "persistent": persistent, "follow": false});
    json!({"ok": true, "result": {"id": CHILD, "parent": parent, "companionPage": page}}).to_string()
}

fn page_attaches(viewer: &Viewer) -> usize {
    viewer
        .runs()
        .iter()
        .filter(|argv| argv.last().is_some_and(|line| line.contains("page-attach")))
        .count()
}

fn followed(viewer: &Viewer) -> std::collections::BTreeSet<String> {
    viewer
        .session()
        .remote_presentation()
        .unwrap()
        .followed_companions
        .clone()
}

/// Upstream's `followPage`: a helper that did not start closed the page's channel, so the row goes and the member is
/// asked for again on the backoff.
#[test]
fn a_page_member_whose_channel_closed_at_once_is_retried_and_leaves_no_row() {
    let mut viewer = following(&[]);
    let launcher = std::rc::Rc::new(Launcher::default());
    launcher.0.set(true);
    viewer.fixture.core.set_html_host(Box::new(PageHost::default()));
    viewer.fixture.core.set_page_helper_launcher(launcher.clone());
    viewer.answer_page_attach(0, &handover(ORIGIN_SESSION, false));
    viewer.frame(json!({"kind": "companions", "companions": {"members": [{"id": CHILD, "kind": "page"}]}}));
    settle(&mut viewer);
    assert_eq!(page_attaches(&viewer), 1);
    assert!(rows_showing(&viewer, CHILD).is_empty(), "the closed page leaves no row");
    assert!(!followed(&viewer).contains(CHILD), "a closed channel is not handled");

    launcher.0.set(false);
    settle(&mut viewer);
    assert_eq!(page_attaches(&viewer), 1, "a retry waits for its backoff");
    settle_after(&mut viewer, std::time::Duration::from_secs(10));
    assert_eq!(page_attaches(&viewer), 2);
    assert_eq!(rows_showing(&viewer, CHILD).len(), 1);
    assert!(followed(&viewer).contains(CHILD));
}

/// Upstream's `pageRefusal`: a browser store being cleared refuses a persistent page for now, another failure for good.
#[test]
fn a_persistent_page_member_waits_out_a_store_clear_and_another_store_failure_is_final() {
    let mut viewer = following(&[]);
    let host = PageHost::default();
    *host.0.borrow_mut() = Some(crate::html::errors::CLEARING.to_owned());
    viewer.fixture.core.set_html_host(Box::new(host.clone()));
    viewer
        .fixture
        .core
        .set_page_helper_launcher(std::rc::Rc::new(Launcher::default()));
    viewer.answer_page_attach(0, &handover(ORIGIN_SESSION, true));
    viewer.frame(json!({"kind": "companions", "companions": {"members": [{"id": CHILD, "kind": "page"}]}}));
    settle(&mut viewer);
    assert!(!followed(&viewer).contains(CHILD), "a clear in progress is retried");

    *host.0.borrow_mut() = Some("the browser store is damaged".to_owned());
    settle_after(&mut viewer, std::time::Duration::from_secs(10));
    assert_eq!(page_attaches(&viewer), 2);
    assert!(followed(&viewer).contains(CHILD), "another store failure is final");
    assert!(rows_showing(&viewer, CHILD).is_empty());
}

#[derive(Clone, Default)]
pub(super) struct PageHost(std::rc::Rc<std::cell::RefCell<Option<String>>>);

impl crate::html::HtmlHost for PageHost {
    fn persistent_store_failure(&self) -> Option<String> {
        self.0.borrow().clone()
    }

    fn navigate(&self, _page: Uuid, _navigation: crate::html::HtmlNavigation) -> Result<(), String> {
        Ok(())
    }
}

struct Helper;

impl crate::remote::page_channel::ChannelLink for Helper {
    fn send(&self, _line: Vec<u8>) -> bool {
        true
    }

    fn stop(&self) {}
}

#[derive(Default)]
pub(super) struct Launcher(std::cell::Cell<bool>);

impl crate::remote::replica_page::PageHelperLauncher for Launcher {
    fn launch(
        &self,
        _argv: &[String],
        _key: crate::remote::replica_page::HelperKey,
        _permits: std::sync::Arc<crate::remote::page_channel::Permits>,
    ) -> Result<Box<dyn crate::remote::page_channel::ChannelLink>, String> {
        if self.0.get() {
            return Err("the helper did not start".to_owned());
        }
        Ok(Box::new(Helper))
    }
}

/// Upstream's `testARowBaselinedDuringAHoldStillFollowsWhatArrivesBeforeTheRelease`.
#[test]
fn a_first_list_during_a_hold_is_the_baseline_and_a_member_after_it_attaches_at_the_release() {
    let mut viewer = viewer_with(false);
    let key = crate::remote::follow::OriginKey::new("origin", &origin_endpoint(), ORIGIN_SESSION);
    viewer.fixture.core.hold_companion_follow(key.clone());
    let left = viewer.origin.0;
    viewer.connect_listing(
        &FOLLOWING,
        &json!({"layout": {"panes": [wire(left)], "primary": wire(left), "shown": false},
                "companions": membership(&[OTHER])}),
    );
    list_children(&viewer, &[OTHER, CHILD]);
    viewer.frame(json!({"kind": "companions", "companions": membership(&[OTHER, CHILD])}));
    settle(&mut viewer);
    assert!(rows_showing(&viewer, CHILD).is_empty(), "the hold keeps it waiting");

    viewer.fixture.core.release_companion_follow(&key);
    settle(&mut viewer);
    assert_eq!(rows_showing(&viewer, CHILD).len(), 1);
    assert!(rows_showing(&viewer, OTHER).is_empty(), "the baseline stays handled");
}

fn origin_endpoint() -> ngterm_proto::ControlLiveEndpoint {
    serde_json::from_value(
        json!({"executable": "/opt/ngterm/bin/ngterm-session", "socketDirectory": "/tmp/ngterm-live-o"}),
    )
    .unwrap()
}

/// Upstream's `ControlServerAttachedRestoreTests`: a saved row comes back with its handled set and baseline, so the
/// first list after the relaunch follows what is new.
#[test]
fn a_reattached_row_keeps_its_handled_set_and_follows_a_member_new_since() {
    let mut viewer = super::viewer::viewer_reattached(|workspace| crate::persist::RemoteSessionSnapshot {
        leads: None,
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
        followed_companions: Some(vec![OTHER.to_owned()]),
        companions_baselined: Some(true),
        endpoint: Some(origin_endpoint()),
        ..crate::persist::RemoteSessionSnapshot::default()
    });
    list_children(&viewer, &[OTHER, CHILD]);
    let left = viewer.origin.0;
    viewer.connect_listing(
        &FOLLOWING,
        &json!({"layout": {"panes": [wire(left)], "primary": wire(left), "shown": false},
                "companions": membership(&[OTHER, CHILD])}),
    );
    settle(&mut viewer);

    assert_eq!(
        rows_showing(&viewer, CHILD).len(),
        1,
        "a member new since the save attaches"
    );
    assert!(
        rows_showing(&viewer, OTHER).is_empty(),
        "a handled member stays handled"
    );
}

/// Upstream's `markOriginCompanionsHandled`: a copy an undoable close holds and a saved row waiting in an open window
/// take the mark as well.
#[test]
fn a_mark_reaches_a_copy_held_by_an_undoable_close_and_a_saved_row_of_an_open_window() {
    let mut viewer = following(&[]);
    let workspace = viewer.fixture.workspace;
    let saved = |session: &str| crate::persist::RemoteSessionSnapshot {
        leads: None,
        host: "origin".to_owned(),
        session_id: session.to_owned(),
        name: "build".to_owned(),
        local_name: None,
        workspace_id: workspace,
        after_session_id: None,
        order: 0,
        parent_session_id: None,
        waiting_since: None,
        peer: None,
        followed_companions: None,
        companions_baselined: Some(true),
        endpoint: Some(origin_endpoint()),
        ..crate::persist::RemoteSessionSnapshot::default()
    };
    let row = viewer.session;
    let store = viewer.fixture.store_mut().unwrap();
    store.restore_saved_remote_rows(Some(&[saved(ORIGIN_SESSION), saved(OTHER)]));
    assert!(store.soft_close_session(row));
    viewer.fixture.core.commit();

    viewer.fixture.core.mark_origin_companions_handled(
        &[CHILD.to_owned()],
        ORIGIN_SESSION,
        "origin",
        &origin_endpoint(),
    );

    let store = viewer.fixture.store_mut().unwrap();
    let rows = store.saved_remote_rows();
    let marks = |session: &str| {
        rows.iter()
            .find(|row| row.session_id == session)
            .and_then(|row| row.followed_companions.clone())
    };
    assert_eq!(marks(ORIGIN_SESSION), Some(vec![CHILD.to_owned()]));
    assert_eq!(marks(OTHER), None, "a row of another origin session");
    assert!(store.undo_pending_close(None));
    assert!(followed(&viewer).contains(CHILD), "the restored copy keeps the mark");
}

/// Upstream's `createRemoteCompanion`: this machine's own create holds the followers of its origin session, and a
/// created child it could not attach is marked under the parent the origin's reply names.
fn failed_create(reply_parent: &str) -> (Viewer, crate::remote::LinkKey) {
    let receipt = json!({"ok": true, "result": {"id": CHILD, "parent": reply_parent}});
    let (viewer, parent_link, response) = own_create(
        following(&[]),
        SessionCmd::CompanionNew,
        None,
        (255, &receipt),
        &[OTHER, CHILD],
    );
    assert!(!response.ok, "{response:?}");
    assert!(
        response.error.unwrap_or_default().contains(CHILD),
        "the error names the child"
    );
    (viewer, parent_link)
}

/// Runs `cmd` on the viewer's row to its end, the origin answering the create with `receipt` and its status once the
/// followers were seen waiting on it and listing `listed` under the row from then on.
fn own_create(
    mut viewer: Viewer,
    cmd: SessionCmd,
    args: Option<ngterm_proto::Args>,
    (status, receipt): (i32, &Value),
    listed: &[&str],
) -> (Viewer, crate::remote::LinkKey, ngterm_proto::Response) {
    let parent_link = viewer.link().0.borrow().key.unwrap();
    let create = viewer.gate_create();
    let mut dispatched = viewer.fixture.core.begin(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Session(cmd),
        target: Some(wire(viewer.session)),
        args,
    });
    let creating = |viewer: &Viewer| {
        viewer.runs().iter().any(|argv| {
            argv.last()
                .is_some_and(|line| line.contains("--parent") || line.contains("--companion"))
        })
    };
    let mut create = Some(create);
    let response = loop {
        match dispatched {
            crate::dispatch::Dispatched::Done(response) => break response,
            crate::dispatch::Dispatched::Pending { resume, .. } => {
                if let Some(sender) = create.take_if(|_| creating(&viewer)) {
                    list_children(&viewer, &[OTHER]);
                    deliver(&mut viewer, parent_link, 50, &[OTHER]);
                    settle(&mut viewer);
                    assert!(
                        rows_showing(&viewer, OTHER).is_empty(),
                        "the followers wait while the create runs"
                    );
                    list_children(&viewer, listed);
                    sender
                        .send(crate::remote::tree::RemoteCommandResult {
                            status,
                            stdout: receipt.to_string(),
                            stderr: String::new(),
                        })
                        .unwrap();
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
                dispatched = resume(&mut viewer.fixture.core);
            }
        }
    };
    (viewer, parent_link, response)
}

#[test]
fn a_failed_own_create_leaves_its_child_to_the_user_and_the_followers_go_on() {
    let (mut viewer, parent_link) = failed_create(ORIGIN_SESSION);
    assert!(followed(&viewer).contains(CHILD), "{:?}", followed(&viewer));

    deliver(&mut viewer, parent_link, 51, &[OTHER, CHILD]);
    settle(&mut viewer);
    assert_eq!(
        rows_showing(&viewer, OTHER).len(),
        1,
        "the followers go on after the create"
    );
    assert!(
        rows_showing(&viewer, CHILD).is_empty(),
        "the child is the user's to attach"
    );
}

/// Upstream's `markFollowersHandled` (#1073): a child left to the user is marked on every follower of the origin host
/// too, whichever parent the origin names, since the held row can have joined another group meanwhile.
#[test]
fn a_failed_own_create_marks_its_child_on_every_follower_whichever_parent_the_origin_names() {
    let (viewer, _) = failed_create(OTHER);
    assert!(followed(&viewer).contains(CHILD), "{:?}", followed(&viewer));
}

/// The child of a create that never becomes attachable is left to the user on every follower of the origin host,
/// whichever parent the reply names; the clock moves past the budget before the first listing.
#[test]
fn a_created_child_that_never_becomes_attachable_is_marked_whichever_parent_the_reply_names() {
    for parent in [OTHER, ORIGIN_SESSION] {
        let mut viewer = following(&[]);
        let start = std::time::Instant::now();
        let reads = std::cell::Cell::new(0_u32);
        viewer.fixture.core.remote.clock = Box::new(move || {
            reads.set(reads.get() + 1);
            start + std::time::Duration::from_secs(u64::from(reads.get()) * 30)
        });
        let receipt = json!({"ok": true, "result": {"id": CHILD, "parent": parent}});
        let (mut viewer, _, response) = own_create(viewer, SessionCmd::CompanionNew, None, (0, &receipt), &[OTHER]);
        assert!(!response.ok, "{response:?}");
        assert!(
            response.error.unwrap_or_default().contains("did not become attachable"),
            "the create times out"
        );
        viewer.fixture.core.commit();
        assert!(followed(&viewer).contains(CHILD), "parent {parent}");
    }
}

/// A page New Companion is marked on the origin session its handover names as its parent.
#[test]
fn a_page_companion_this_machine_creates_is_marked_under_the_parent_the_handover_names() {
    for (parent, marked) in [(OTHER, false), (ORIGIN_SESSION, true)] {
        let mut viewer = following(&[]);
        viewer.fixture.core.set_html_host(Box::new(PageHost::default()));
        viewer
            .fixture
            .core
            .set_page_helper_launcher(std::rc::Rc::new(Launcher::default()));
        viewer.answer_page_attach(0, &handover(parent, false));
        let receipt = json!({"ok": true, "result": {"id": CHILD, "parent": parent}});
        let page = args(|a| {
            a.html = Some("/srv/report.html".to_owned());
            a.cwd = Some("/srv".to_owned());
        });
        let (viewer, _, response) = own_create(
            viewer,
            SessionCmd::CompanionPage,
            Some(page),
            (0, &receipt),
            &[OTHER, CHILD],
        );
        assert!(response.ok, "{response:?}");
        assert_eq!(rows_showing(&viewer, CHILD).len(), 1, "the page is shown");
        assert_eq!(followed(&viewer).contains(CHILD), marked, "parent {parent}");
    }
}

/// A page New Companion whose attach cannot start is left to the user on every follower of the origin host, whichever
/// parent the reply names.
#[test]
fn a_page_companion_whose_attach_cannot_start_is_marked_whichever_parent_the_reply_names() {
    crate::remote::refuse_threads(Some(|argv| argv.iter().any(|arg| arg.contains("page-attach"))));
    for parent in [OTHER, ORIGIN_SESSION] {
        let receipt = json!({"ok": true, "result": {"id": CHILD, "parent": parent}});
        let page = args(|a| {
            a.html = Some("/srv/report.html".to_owned());
            a.cwd = Some("/srv".to_owned());
        });
        let mut viewer = following(&[]);
        viewer.fixture.core.set_html_host(Box::new(PageHost::default()));
        viewer
            .fixture
            .core
            .set_page_helper_launcher(std::rc::Rc::new(Launcher::default()));
        let (mut viewer, _, response) = own_create(
            viewer,
            SessionCmd::CompanionPage,
            Some(page),
            (0, &receipt),
            &[OTHER, CHILD],
        );
        assert!(!response.ok, "{response:?}");
        assert!(
            response.error.unwrap_or_default().contains("the remote command failed"),
            "the attach cannot start"
        );
        assert!(rows_showing(&viewer, CHILD).is_empty(), "the page is not shown");
        viewer.fixture.core.commit();
        assert!(followed(&viewer).contains(CHILD), "parent {parent}");
    }
}

// MARK: - a row made top-level here (upstream's `remoteRowPromoted`, #1073)

const JOINED: &str = "0A0B0C0D-0000-0000-0000-0000000000D1";
const PAGE: &str = "0A0B0C0D-0000-0000-0000-0000000000E1";

/// A row of the viewer's origin, session `origin_session`, added under `parent` (or top-level) with `content`.
fn origin_row(viewer: &mut Viewer, origin_session: &str, parent: Option<Uuid>, content: SessionContent) -> Uuid {
    let workspace = viewer.fixture.workspace;
    let mut binding = viewer.session().remote_presentation().unwrap().binding.clone();
    binding.remote_session_id = origin_session.to_owned();
    let store = viewer.fixture.store_mut().unwrap();
    let row = store
        .add_session(
            workspace,
            NewSession {
                remote_host: Some("origin".to_owned()),
                parent,
                content,
                ..NewSession::at_cwd("/tmp")
            },
        )
        .unwrap();
    store.bind_remote(binding, row);
    viewer.fixture.core.commit();
    row
}

fn promote(viewer: &mut Viewer, row: Uuid) {
    let response = viewer.fixture.send(
        ngterm_proto::Command::Session(SessionCmd::CompanionPromote),
        Some(&wire(row)),
        args(|_| {}),
    );
    assert!(response.ok, "{response:?}");
    viewer.fixture.core.commit();
}

/// Upstream's `testACompanionMadeTopLevelHereFollowsTheFirstCompanionItsOriginAddsAfterwards`: the list its stream
/// sent while nested is the baseline, so the first companion after the promotion attaches.
#[test]
fn a_companion_made_top_level_here_follows_the_first_companion_its_origin_adds_afterwards() {
    let mut viewer = viewer_with(false);
    let workspace = viewer.fixture.workspace;
    let local = viewer
        .fixture
        .store_mut()
        .unwrap()
        .add_session(workspace, NewSession::at_cwd("/local"))
        .unwrap();
    viewer.fixture.store_mut().unwrap().nest(viewer.session, local);
    let left = viewer.origin.0;
    viewer.connect_listing(
        &FOLLOWING,
        &json!({"layout": {"panes": [wire(left)], "primary": wire(left), "shown": false},
                "companions": membership(&[])}),
    );
    settle(&mut viewer);
    let baselined = |viewer: &Viewer| viewer.session().remote_presentation().unwrap().companions_baselined;
    assert!(!baselined(&viewer), "a nested row follows nothing");
    assert!(viewer.node().get("followsCompanions").is_none());

    let row = viewer.session;
    promote(&mut viewer, row);
    assert!(baselined(&viewer), "the list it already had is the baseline");
    assert_eq!(viewer.node()["followsCompanions"], json!(true));

    list_children(&viewer, &[CHILD]);
    viewer.frame(json!({"kind": "companions", "companions": membership(&[CHILD])}));
    settle(&mut viewer);
    let rows = rows_showing(&viewer, CHILD);
    assert_eq!(rows.len(), 1, "the first companion after the promotion attaches");
    assert_eq!(
        viewer.fixture.store().session(rows[0]).unwrap().parent_id(),
        Some(viewer.session)
    );
}

/// Upstream's `testAPageCompanionMadeTopLevelSwitchesToTheMembershipObserverAndFollowsItsCompanions`: a desktop
/// origin's page row runs its full stream while nested and the membership observer once top-level.
#[test]
fn a_page_companion_made_top_level_switches_to_the_membership_observer() {
    let mut viewer = viewer_with(false);
    let parent = viewer.session;
    let page = origin_row(&mut viewer, PAGE, Some(parent), SessionContent::Page);
    let nested = viewer.link();
    let hello_kinds = |link: &super::viewer::Link| -> Vec<Value> {
        let state = link.0.borrow();
        let hello = state.sent.iter().find(|frame| frame["kind"] == "hello").unwrap();
        hello["hello"]["kinds"].as_array().unwrap().clone()
    };
    assert!(
        nested.0.borrow().argv.iter().any(|word| word.contains(PAGE)),
        "{:?}",
        nested.0.borrow().argv
    );
    let observer: Vec<Value> = crate::remote::client::OBSERVER_KINDS
        .iter()
        .map(|kind| json!(kind))
        .collect();
    assert_ne!(hello_kinds(&nested), observer, "a nested page row runs its full stream");

    viewer
        .fixture
        .store_mut()
        .unwrap()
        .promote_companion(page, CompanionPromotion::AfterOwnGroup)
        .unwrap();
    viewer.fixture.core.commit();

    assert!(nested.0.borrow().stopped, "the full stream stops");
    let observing = viewer.link();
    assert!(!std::rc::Rc::ptr_eq(&observing.0, &nested.0), "a new stream opens");
    assert_eq!(hello_kinds(&observing), observer);
}

#[test]
fn a_promoted_row_closed_before_the_commit_starts_no_stream() {
    let mut viewer = viewer_with(false);
    let parent = viewer.session;
    let page = origin_row(&mut viewer, PAGE, Some(parent), SessionContent::Page);
    let nested = viewer.link();
    let store = viewer.fixture.store_mut().unwrap();
    store
        .promote_companion(page, CompanionPromotion::AfterOwnGroup)
        .unwrap();
    store.close_session(page);
    viewer.fixture.core.commit();

    assert!(viewer.fixture.store().session(page).is_none());
    assert!(
        std::rc::Rc::ptr_eq(&viewer.link().0, &nested.0),
        "no stream opens for a closed row"
    );
}

/// Upstream's `releaseCompanionFollow` by `OriginHost`: this machine's own create holds every follower of its origin
/// host and endpoint, since the parent can join another group during it.
#[test]
fn this_machines_own_create_holds_every_follower_of_the_origin_host() {
    let mut viewer = following(&[]);
    list_children(&viewer, &[CHILD]);
    let key = crate::remote::follow::OriginKey::new("origin", &origin_endpoint(), JOINED);
    viewer.fixture.core.hold_companion_follow(key.clone());

    viewer.frame(json!({"kind": "companions", "companions": membership(&[CHILD])}));
    settle(&mut viewer);
    assert!(
        rows_showing(&viewer, CHILD).is_empty(),
        "a hold on another session of the host keeps it waiting"
    );

    viewer.fixture.core.release_companion_follow(&key);
    settle(&mut viewer);
    assert_eq!(rows_showing(&viewer, CHILD).len(), 1);
}

/// The origin lists `children` under its session `parent`, beside its own and `JOINED`, each attachable.
fn list_under(viewer: &Viewer, parent: &str, children: &[&str]) {
    viewer.edit_tree(|remote| {
        let sessions = remote["sessions"].as_array_mut().unwrap();
        sessions.truncate(1);
        let mut joined = sessions[0].clone();
        joined["id"] = json!(JOINED);
        sessions.push(joined);
        let at = sessions.iter().position(|session| session["id"] == parent).unwrap();
        sessions[at]["companions"] = json!(
            children
                .iter()
                .map(|id| json!({"id": id, "name": "child"}))
                .collect::<Vec<_>>()
        );
        for child in children {
            let daemon = crate::remote::peer::daemon_name(crate::remote::peer::RemotePeer::Ngterm, Uuid::new_v4());
            sessions.push(
                json!({"id": child, "name": "child", "windowID": "W", "windowName": "main",
                "workspaceID": "WS", "workspaceName": "dev", "cwd": "/repo", "parent": parent,
                "panes": [{"pane": "left", "daemon": daemon}]}),
            );
        }
    });
}

/// Upstream's `testAFailedNewCompanionWhoseParentJoinedAnotherGroupIsNotAttachedByThatGroup`: the parent moves under
/// another row of the origin during the create, whose follower the host hold keeps waiting, and a child the error
/// leaves to the user is marked under that group too.
#[test]
fn a_failed_own_create_whose_parent_joined_another_group_is_not_attached_by_that_group() {
    let mut viewer = following(&[]);
    let row = viewer.session;
    let joined = origin_row(&mut viewer, JOINED, None, SessionContent::Terminal);
    let left = viewer.origin.0;
    viewer.connect_listing(
        &FOLLOWING,
        &json!({"layout": {"panes": [wire(left)], "primary": wire(left), "shown": false},
                "companions": membership(&[])}),
    );
    let joined_link = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.store_mut().unwrap().select_session(Some(row));
    let create = viewer.gate_create();
    let mut dispatched = viewer.fixture.core.begin(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Session(SessionCmd::CompanionNew),
        target: Some(wire(row)),
        args: None,
    });
    let mut create = Some(create);
    let response = loop {
        match dispatched {
            crate::dispatch::Dispatched::Done(response) => break response,
            crate::dispatch::Dispatched::Pending { resume, .. } => {
                let creating = viewer
                    .runs()
                    .iter()
                    .any(|argv| argv.last().is_some_and(|line| line.contains("--parent")));
                if let Some(sender) = create.take_if(|_| creating) {
                    viewer.fixture.store_mut().unwrap().nest(row, joined);
                    viewer.fixture.core.commit();
                    list_under(&viewer, JOINED, &[CHILD]);
                    deliver(&mut viewer, joined_link, 50, &[CHILD]);
                    settle(&mut viewer);
                    assert!(
                        rows_showing(&viewer, CHILD).is_empty(),
                        "the joined group's follower waits"
                    );
                    let receipt = json!({"ok": true, "result": {"id": CHILD, "parent": ORIGIN_SESSION}});
                    sender
                        .send(crate::remote::tree::RemoteCommandResult {
                            status: 255,
                            stdout: receipt.to_string(),
                            stderr: "connection closed".to_owned(),
                        })
                        .unwrap();
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
                dispatched = resume(&mut viewer.fixture.core);
            }
        }
    };
    viewer.fixture.core.commit();
    assert!(!response.ok, "{response:?}");
    assert!(response.error.unwrap_or_default().contains(CHILD));

    deliver(&mut viewer, joined_link, 51, &[CHILD]);
    settle(&mut viewer);
    assert!(
        rows_showing(&viewer, CHILD).is_empty(),
        "the child is the user's to attach"
    );
    let marks = &viewer
        .fixture
        .store()
        .session(joined)
        .unwrap()
        .remote_presentation()
        .unwrap()
        .followed_companions;
    assert!(
        marks.contains(&CHILD.to_lowercase()) || marks.contains(CHILD),
        "{marks:?}"
    );
}
