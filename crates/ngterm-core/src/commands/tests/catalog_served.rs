//! The catalog a headless origin serves (upstream's `ServerCatalogTests` and the catalog cases of
//! `ServerStreamsTests`): what each session projects to, the stream a `catalog.subscribe` connection becomes, and the
//! changes every commit publishes on it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use ngterm_proto::command::{CatalogCmd, SessionCmd, WorkspaceCmd};
use ngterm_proto::{Args, Command, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::overlay_page::fixture_with_host;
use super::{Fixture, answered_id, args, wire};
use crate::LineChannel;
use crate::catalog::Feed;
use crate::catalog::fixture::CATALOG;
use crate::catalog::frames::{self, CatalogChange, CatalogFrame, CatalogSession, CatalogSnapshot};
use crate::model::{AgentIndicator, AgentStatus};

/// What the core sent a stream and whether it closed it.
#[derive(Default)]
pub(super) struct Wire {
    lines: RefCell<Vec<Vec<u8>>>,
    pub(super) shut: Cell<bool>,
    /// The connection's queue is full: it takes no more lines.
    pub(super) full: Cell<bool>,
}

impl Wire {
    pub(super) fn frames(&self) -> Vec<CatalogFrame> {
        self.lines
            .borrow()
            .iter()
            .map(|line| {
                assert_ne!(line.last(), Some(&b'\n'), "the channel adds the newline");
                frames::decode(line).unwrap()
            })
            .collect()
    }

    fn deltas(&self) -> Vec<(i64, CatalogChange)> {
        self.frames()
            .into_iter()
            .filter_map(|frame| match frame {
                CatalogFrame::Delta { rev, change, .. } => Some((rev, change)),
                _ => None,
            })
            .collect()
    }

    pub(super) fn snapshot(&self) -> CatalogSnapshot {
        self.frames()
            .into_iter()
            .find_map(|frame| match frame {
                CatalogFrame::Snapshot(snapshot) => Some(snapshot),
                _ => None,
            })
            .expect("a snapshot")
    }
}

struct Channel(Rc<Wire>);

impl LineChannel for Channel {
    fn send(&self, line: Vec<u8>) -> bool {
        if self.0.full.get() {
            return false;
        }
        self.0.lines.borrow_mut().push(line);
        true
    }

    fn shutdown(&self) {
        self.0.shut.set(true);
    }
}

/// A fixture whose core serves the catalog, with `extra` sessions beside the seeded one.
pub(super) fn served(extra: usize) -> Fixture {
    let mut fixture = Fixture::new(extra);
    fixture.core.serve_catalog(CATALOG, None);
    fixture
}

/// A stream adopted after `catalog.subscribe`, before its hello.
pub(super) fn adopt(fixture: &mut Fixture) -> (u64, Rc<Wire>) {
    let stream = Rc::new(Wire::default());
    let serial = fixture.core.adopt_catalog_stream(Box::new(Channel(Rc::clone(&stream))));
    (serial, stream)
}

/// A stream whose hello (`pageRows` when `page_rows`) subscribed it.
pub(super) fn subscribed(fixture: &mut Fixture, page_rows: bool) -> Rc<Wire> {
    let (serial, stream) = adopt(fixture);
    let hello = if page_rows {
        r#"{"kind":"hello","hello":{"version":1,"pageRows":true}}"#
    } else {
        r#"{"kind":"hello","hello":{"version":1}}"#
    };
    fixture.core.catalog_line(serial, hello.as_bytes());
    stream
}

pub(super) fn entry(snapshot: &CatalogSnapshot, id: Uuid) -> CatalogSession {
    snapshot.session(id).cloned().expect("the session's entry")
}

fn committed(fixture: &mut Fixture, cmd: Command, target: Option<&str>, args: Args) -> Response {
    let response = fixture.send(cmd, target, args);
    let _ = fixture.core.commit();
    response
}

/// Upstream's `catalogSubscribeIsServed` and `theSnapshotCarriesTheCatalogItsVersionsAndEveryPane`.
#[test]
fn a_subscriber_gets_hello_then_the_snapshot_of_every_session_and_pane() {
    let mut fixture = served(1);
    let subscribe = fixture.send(Command::Catalog(CatalogCmd::Subscribe), None, Args::default());
    assert_eq!(subscribe, Response::success());
    let session = fixture.sessions[1];
    committed(
        &mut fixture,
        Command::Session(SessionCmd::Split),
        Some(&wire(session)),
        args(|a| a.mode = Some("on".into())),
    );
    let stream = subscribed(&mut fixture, false);
    let frames = stream.frames();
    let CatalogFrame::Hello(hello) = &frames[0] else {
        panic!("no hello: {frames:?}")
    };
    assert_eq!(
        serde_json::to_value(hello).unwrap(),
        json!({"version": 1, "epoch": fixture.core.remote.respawns.epoch(),
               "versions": {"server": "0.1.0", "protocol": 1, "catalog": 1, "statusSince": true}})
    );
    let snapshot = stream.snapshot();
    // the split made before the hello is in the snapshot, at the revision it reached
    assert_eq!((snapshot.catalog_id, snapshot.rev), (CATALOG, 2));
    assert!(stream.deltas().is_empty());
    assert_eq!(snapshot.epoch, fixture.core.remote.respawns.epoch());
    assert_eq!(
        snapshot.workspaces.len(),
        2,
        "the window's workspace and its top-level sessions"
    );
    assert_eq!(snapshot.workspaces[0].id, fixture.workspace);
    let ids: Vec<Uuid> = snapshot.workspaces[0].sessions.iter().map(CatalogSession::id).collect();
    assert_eq!(ids, fixture.sessions);
    let model = fixture.store().session(session).unwrap();
    let split = entry(&snapshot, session);
    let panes: Vec<Uuid> = split.panes.iter().map(|pane| pane.identity).collect();
    assert_eq!(panes, [model.pane_identity, model.split_pane_identity.unwrap()]);
    assert_eq!(split.panes[0].daemon, crate::live::daemon_name(model.pane_identity));
    assert_eq!(
        (split.fields.primary, split.fields.axis.as_deref(), split.fields.shown),
        (model.pane_identity, Some("vertical"), true)
    );
    let plain = entry(&snapshot, fixture.sessions[0]);
    assert_eq!(
        (plain.panes.len(), plain.fields.axis.as_deref(), plain.fields.shown),
        (1, None, false)
    );
    assert_eq!(plain.fields.lifecycle, frames::Lifecycle::Live);
}

#[test]
fn the_top_level_sessions_travel_last_and_marked_so_a_viewer_adopts_them() {
    let mut fixture = served(0);
    fixture.send(Command::Catalog(CatalogCmd::Subscribe), None, Args::default());
    let snapshot = subscribed(&mut fixture, false).snapshot();
    let marks: Vec<(Uuid, Option<bool>, &str)> = snapshot
        .workspaces
        .iter()
        .map(|workspace| (workspace.id, workspace.root, workspace.name.as_str()))
        .collect();
    let root = fixture.store().root_workspace_id().unwrap();
    assert_eq!(marks[1..], [(root, Some(true), "")]);
    assert_eq!(marks[0].1, None);
}

/// Upstream's `renamingASessionToItsOwnLabelPublishesTheManualName` and
/// `clearingTheNameOnTheServerReturnsTheMacRowToItsTerminalTitle` (#993): `name` is the resolved label, `customName`
/// the manual name, `""` without one.
#[test]
fn a_rename_publishes_the_manual_name_beside_the_label() {
    let mut fixture = served(0);
    let session = fixture.sessions[0];
    let stream = subscribed(&mut fixture, false);
    let unnamed = entry(&stream.snapshot(), session).fields;
    let label = fixture.store().session(session).unwrap().display_name();
    assert_eq!(
        (unnamed.name.as_str(), unnamed.custom_name.as_deref()),
        (label.as_str(), Some(""))
    );

    let rename = |name: &str| args(|a| a.name = Some(name.to_owned()));
    committed(
        &mut fixture,
        Command::Session(SessionCmd::Rename),
        Some(&wire(session)),
        rename(&label),
    );
    committed(
        &mut fixture,
        Command::Session(SessionCmd::Rename),
        Some(&wire(session)),
        rename(""),
    );
    let names: Vec<(String, Option<String>)> = stream
        .deltas()
        .into_iter()
        .map(|(_, change)| match change {
            CatalogChange::SessionChanged(fields) => (fields.name, fields.custom_name),
            other => panic!("not a session change: {other:?}"),
        })
        .collect();
    assert_eq!(
        names,
        [(label.clone(), Some(label.clone())), (label, Some(String::new()))]
    );
    assert_eq!(stream.deltas().iter().map(|(rev, _)| *rev).collect::<Vec<_>>(), [1, 2]);
}

/// A session change's flag, tint and tint parts.
type Marks = (Option<bool>, Option<String>, Option<Vec<String>>);

/// Upstream's `flagAndTintAreCatalogFieldsWithAnExplicitNone` (#999): the server keeps flag and tint, `false` and `""`
/// for none, and each change publishes its row.
#[test]
fn flag_and_tint_are_catalog_fields_with_an_explicit_none() {
    let mut fixture = served(0);
    let session = fixture.sessions[0];
    let workspace = fixture.workspace;
    let stream = subscribed(&mut fixture, false);
    let snapshot = stream.snapshot();
    let fields = entry(&snapshot, session).fields;
    assert_eq!(
        (fields.flagged, fields.tint.as_deref(), fields.tint_on),
        (Some(false), Some(""), None)
    );
    assert_eq!(
        (
            snapshot.workspaces[0].tint.as_deref(),
            snapshot.workspaces[0].tint_on.clone()
        ),
        (Some(""), None)
    );

    let target = Some(wire(session));
    committed(
        &mut fixture,
        Command::Session(SessionCmd::Flag),
        target.as_deref(),
        args(|a| a.mode = Some("on".into())),
    );
    committed(
        &mut fixture,
        Command::Session(SessionCmd::Tint),
        target.as_deref(),
        args(|a| {
            a.mode = Some("set".into());
            a.tint = Some("#ff8800".into());
            a.tint_on = Some(vec!["icon".into(), "name".into()]);
        }),
    );
    committed(
        &mut fixture,
        Command::Workspace(WorkspaceCmd::Tint),
        Some(&wire(workspace)),
        args(|a| {
            a.mode = Some("set".into());
            a.tint = Some("green".into());
        }),
    );
    committed(
        &mut fixture,
        Command::Session(SessionCmd::Tint),
        target.as_deref(),
        args(|a| a.mode = Some("clear".into())),
    );
    let changes: Vec<CatalogChange> = stream.deltas().into_iter().map(|(_, change)| change).collect();
    let marks: Vec<Marks> = changes
        .iter()
        .filter_map(|change| match change {
            CatalogChange::SessionChanged(fields) => {
                Some((fields.flagged, fields.tint.clone(), fields.tint_on.clone()))
            }
            _ => None,
        })
        .collect();
    let both = Some(vec!["icon".to_owned(), "name".to_owned()]);
    assert_eq!(
        marks,
        [
            (Some(true), Some(String::new()), None),
            (Some(true), Some("#ff8800".to_owned()), both),
            (Some(true), Some(String::new()), None),
        ]
    );
    assert!(
        changes.contains(&CatalogChange::WorkspaceChanged {
            id: workspace,
            name: fixture.store().workspace(workspace).unwrap().name.clone(),
            tint: Some("green".to_owned()),
            tint_on: Some(vec!["icon".to_owned()]),
        }),
        "{changes:?}"
    );
}

/// Upstream's `aCompanionCarriesItsParent`.
#[test]
fn a_companion_carries_its_parent() {
    let mut fixture = served(0);
    let parent = fixture.sessions[0];
    let stream = subscribed(&mut fixture, false);
    let created = committed(
        &mut fixture,
        Command::Session(SessionCmd::CompanionNew),
        Some(&wire(parent)),
        Args::default(),
    );
    let companion = answered_id(&created).expect("a companion");
    let added = stream.deltas().into_iter().find_map(|(_, change)| match change {
        CatalogChange::SessionAdded { session, .. } => Some(session),
        _ => None,
    });
    let added = added.expect("an added session");
    assert_eq!((added.id(), added.fields.parent), (companion, Some(parent)));
}

/// Upstream's `aPageRowCarriesItsPageAndNoPane`: a page row's primary is its own id, and a viewer that does not
/// show page rows never sees it.
#[test]
fn a_page_row_carries_its_page_and_no_pane() {
    let (mut fixture, _) = fixture_with_host(0);
    fixture.core.serve_catalog(CATALOG, None);
    let older = subscribed(&mut fixture, false);
    let newer = subscribed(&mut fixture, true);
    let anchor = wire(fixture.sessions[0]);
    let page = committed(
        &mut fixture,
        Command::Session(SessionCmd::Page),
        Some(&anchor),
        args(|a| a.html = Some(crate::html::os_path("/tmp/p.html"))),
    );
    let row = answered_id(&page).expect("a page row");
    let added = newer.deltas().into_iter().find_map(|(_, change)| match change {
        CatalogChange::SessionAdded { session, .. } => Some(session),
        _ => None,
    });
    let added = added.expect("the page row");
    assert_eq!(added.id(), row);
    assert!(added.panes.is_empty());
    assert_eq!(added.fields.primary, row);
    let page = added.fields.page.expect("its page");
    assert_eq!((page.kind.as_str(), page.identity.as_str()), ("file", "p.html"));
    assert!(older.deltas().is_empty(), "{:?}", older.frames());
    assert!(
        older
            .frames()
            .iter()
            .any(|frame| matches!(frame, CatalogFrame::Unknown { kind, .. } if kind == frames::SKIP_KIND))
    );
}

/// Upstream's `eachServedStructuralCommandPublishesItsChange` and `aRefusedCommandPublishesNothing`.
#[test]
fn each_structural_command_publishes_its_change_and_a_refused_one_nothing() {
    let mut fixture = served(1);
    let stream = subscribed(&mut fixture, false);
    let (first, second) = (wire(fixture.sessions[0]), wire(fixture.sessions[1]));
    let refused = committed(
        &mut fixture,
        Command::Session(SessionCmd::Rename),
        Some(&wire(Uuid::new_v4())),
        args(|a| a.name = Some("x".into())),
    );
    assert!(!refused.ok);
    assert!(stream.deltas().is_empty());
    let workspace = committed(
        &mut fixture,
        Command::Workspace(WorkspaceCmd::New),
        None,
        args(|a| a.name = Some("dev".into())),
    );
    let workspace = workspace
        .result
        .as_ref()
        .and_then(|result| result["id"].as_str())
        .unwrap()
        .to_owned();
    let steps: [(Command, Option<String>, &str, Args); 4] = [
        (
            Command::Session(SessionCmd::New),
            None,
            "session.added",
            Args::default(),
        ),
        (
            Command::Session(SessionCmd::Move),
            Some(first),
            "session.moved",
            args(|a| a.workspace = Some(workspace.clone())),
        ),
        (
            Command::Session(SessionCmd::Split),
            Some(second),
            "pane.added",
            args(|a| a.mode = Some("on".into())),
        ),
        (
            Command::Workspace(WorkspaceCmd::Rename),
            Some(workspace.clone()),
            "workspace.changed",
            args(|a| a.name = Some("ops".into())),
        ),
    ];
    for (cmd, target, kind, step) in steps {
        let before = stream.deltas().len();
        let response = committed(&mut fixture, cmd, target.as_deref(), step);
        assert!(response.ok, "{cmd}: {response:?}");
        let kinds: Vec<&str> = stream.deltas()[before..]
            .iter()
            .map(|(_, change)| change.kind())
            .collect();
        assert!(kinds.contains(&kind), "{cmd}: {kinds:?}");
    }
    let revs: Vec<i64> = stream.deltas().iter().map(|(rev, _)| *rev).collect();
    assert_eq!(revs, (1..=i64::try_from(revs.len()).unwrap()).collect::<Vec<_>>());
}

/// Upstream's `eachServerRunHasItsOwnEpoch`.
#[test]
fn each_server_run_has_its_own_epoch() {
    let mut first = served(0);
    let mut second = served(0);
    let epochs = [
        subscribed(&mut first, false).snapshot().epoch,
        subscribed(&mut second, false).snapshot().epoch,
    ];
    assert_ne!(epochs[0], epochs[1]);
}

#[test]
fn a_stream_that_does_not_open_with_a_usable_hello_is_closed() {
    let mut fixture = served(0);
    for line in [
        &b"not json"[..],
        br#"{"kind":"ping"}"#,
        br#"{"kind":"hello","hello":{"version":0}}"#,
    ] {
        let (serial, stream) = adopt(&mut fixture);
        fixture.core.catalog_line(serial, line);
        assert!(stream.shut.get(), "{line:?}");
        assert!(stream.frames().is_empty());
    }
    let (serial, silent) = adopt(&mut fixture);
    fixture.core.catalog_hello_deadline(serial);
    assert!(silent.shut.get());
    let (serial, stream) = adopt(&mut fixture);
    fixture
        .core
        .catalog_line(serial, br#"{"kind":"hello","hello":{"version":1}}"#);
    fixture.core.catalog_hello_deadline(serial);
    assert!(!stream.shut.get(), "a subscribed stream outlives the deadline");
}

#[test]
fn a_subscribed_stream_is_pinged_answered_and_left_once_closed() {
    let mut fixture = served(0);
    let (serial, stream) = adopt(&mut fixture);
    fixture
        .core
        .catalog_line(serial, br#"{"kind":"hello","hello":{"version":1}}"#);
    assert!(fixture.core.catalog_heartbeat());
    assert_eq!(stream.frames().last(), Some(&CatalogFrame::Ping));
    fixture.core.catalog_line(serial, br#"{"kind":"ping"}"#);
    assert_eq!(stream.frames().last(), Some(&CatalogFrame::Ack));
    fixture.core.catalog_line(serial, b"garbage");
    assert!(stream.shut.get());
    fixture.core.catalog_closed(serial);
    let sent = stream.frames().len();
    committed(&mut fixture, Command::Session(SessionCmd::New), None, Args::default());
    assert_eq!(stream.frames().len(), sent, "a closed stream gets nothing more");
    assert!(!fixture.core.catalog_heartbeat());
    let live = subscribed(&mut fixture, false);
    fixture.core.shutdown_catalog_streams();
    assert!(live.shut.get());
}

#[test]
fn an_app_with_windows_publishes_no_catalog() {
    let mut fixture = Fixture::new(0);
    let (serial, stream) = adopt(&mut fixture);
    fixture
        .core
        .catalog_line(serial, br#"{"kind":"hello","hello":{"version":1}}"#);
    assert!(stream.shut.get());
    assert!(!fixture.core.catalog_heartbeat() || stream.frames().is_empty());
    let snapshot: Value = serde_json::to_value(fixture.core.catalog_source(CATALOG, Feed::Plain)).unwrap();
    assert_eq!(snapshot["catalogID"], json!(wire_id(CATALOG)));
}

fn wire_id(id: Uuid) -> String {
    crate::pane_env::uuid_string(id)
}

/// Upstream's `aStalledSubscriberIsDroppedAndTheOthersKeepTheirDeltas`, over the core: a stream whose queue is full is
/// closed, and the others keep their deltas.
#[test]
fn a_stalled_stream_is_closed_and_the_others_keep_their_deltas() {
    let mut fixture = served(0);
    let stalled = subscribed(&mut fixture, false);
    let healthy = subscribed(&mut fixture, false);
    stalled.full.set(true);
    committed(&mut fixture, Command::Session(SessionCmd::New), None, Args::default());
    assert!(stalled.shut.get());
    assert!(!healthy.shut.get());
    assert_eq!(healthy.deltas().len(), 1);
}

/// Upstream's `catalogWorkspaces`: an ended session stays in the catalog marked ended and lists no pane.
#[test]
fn an_ended_session_is_published_ended_with_no_pane() {
    let mut fixture = served(0);
    let session = fixture.sessions[0];
    let stream = subscribed(&mut fixture, false);
    assert!(fixture.store_mut().unwrap().mark_session_ended(session));
    let _ = fixture.core.commit();
    let changed: Vec<_> = stream
        .deltas()
        .into_iter()
        .filter_map(|(_, change)| match change {
            CatalogChange::SessionChanged(fields) => Some(fields.lifecycle),
            _ => None,
        })
        .collect();
    assert_eq!(changed, [frames::Lifecycle::Ended]);
    let late = subscribed(&mut fixture, false);
    let ended = entry(&late.snapshot(), session);
    assert_eq!(ended.fields.lifecycle, frames::Lifecycle::Ended);
    assert!(ended.panes.is_empty());
}

/// The frontend's preparer runs before every refresh while a viewer subscribes, an operation's included, and before
/// a new subscriber's snapshot: a session that `session.new` adds is in the model when it runs, before any frame lists
/// it, so `ngterm-headless` starts its daemon first. With no subscriber nothing can list it, and it does not run.
#[test]
fn the_preparer_runs_before_the_catalog_lists_a_new_session() {
    let mut fixture = served(0);
    let calls: Rc<RefCell<Vec<(usize, usize)>>> = Rc::default();
    let frames: Rc<RefCell<Option<Rc<Wire>>>> = Rc::default();
    let (seen, wire) = (Rc::clone(&calls), Rc::clone(&frames));
    fixture.core.set_catalog_preparer(Box::new(move |core| {
        let sessions = core.library().all_open_sessions().len();
        let sent = wire.borrow().as_ref().map_or(0, |wire| wire.frames().len());
        seen.borrow_mut().push((sessions, sent));
    }));
    let unseen = committed(&mut fixture, Command::Session(SessionCmd::New), None, Args::default());
    assert!(unseen.ok, "{unseen:?}");
    assert!(calls.borrow().is_empty(), "no subscriber: {:?}", calls.borrow());

    let (serial, stream) = adopt(&mut fixture);
    *frames.borrow_mut() = Some(Rc::clone(&stream));
    let hello = r#"{"kind":"hello","hello":{"version":1}}"#;
    fixture.core.catalog_line(serial, hello.as_bytes());
    assert_eq!(*calls.borrow(), [(2, 0)], "before the hello's answer and its snapshot");
    calls.borrow_mut().clear();
    let response = super::catalog_receipts::serve(
        &mut fixture,
        Command::Session(SessionCmd::New),
        None,
        Args::default(),
        "new",
    );

    let created = answered_id(&response).expect("a session");
    let listed = stream
        .frames()
        .iter()
        .position(|frame| {
            matches!(frame, CatalogFrame::Delta { change: CatalogChange::SessionAdded { session, .. }, .. }
                if session.id() == created)
        })
        .expect("the new session's delta");
    let first = calls.borrow().iter().position(|(sessions, _)| *sessions == 3);
    let first = first.expect("no refresh saw the new session");
    assert_eq!(
        calls.borrow()[first].1,
        listed,
        "the preparer ran right before the frame that lists the session: {:?}",
        calls.borrow()
    );
}

/// A held operation's session carries its hold before the preparer runs: `ngterm-headless` starts the new pane's
/// terminal there, and a mark set after that start would hold nothing. The start takes the mark, and the request's last
/// pass does not set it again, so a later start of that pane is not held.
#[test]
fn a_held_operations_session_is_marked_before_the_preparer_starts_it() {
    let mut fixture = served(0);
    fixture.core.set_presenter_only();
    let _viewer = subscribed(&mut fixture, false);
    let seen: Rc<RefCell<HashMap<(Uuid, bool), bool>>> = Rc::default();
    let record = Rc::clone(&seen);
    fixture.core.set_catalog_preparer(Box::new(move |core| {
        let ids: Vec<Uuid> = core.library().all_open_sessions().iter().map(|s| s.id()).collect();
        for id in ids {
            let session = core
                .library_mut()
                .store_for_session_mut(id)
                .and_then(|store| store.session_mut(id));
            let session = session.expect("the open session");
            let mut seen = record.borrow_mut();
            let starts = [
                (false, crate::model::StatusPane::Left, true),
                (
                    true,
                    crate::model::StatusPane::Scratch,
                    session.scratch_command.is_some(),
                ),
            ];
            // as the headless seed: each pane starts once, and only its start takes the mark
            for (scratch, pane, runs) in starts {
                if runs && !seen.contains_key(&(id, scratch)) {
                    seen.insert((id, scratch), session.take_attach_hold(pane));
                }
            }
        }
    }));
    let held = args(|a| {
        a.command = Some("codex".to_owned());
        a.attach_pending = Some(true);
    });
    let response = super::catalog_receipts::serve(&mut fixture, Command::Session(SessionCmd::New), None, held, "held");
    let created = answered_id(&response).unwrap_or_else(|| panic!("{response:?}"));
    assert_eq!(seen.borrow().get(&(created, false)), Some(&true), "{:?}", seen.borrow());
    assert!(!session_of(&fixture, created).attach_hold);

    let scratch = args(|a| {
        a.mode = Some("on".to_owned());
        a.command = Some("htop".to_owned());
        a.attach_pending = Some(true);
    });
    let target = wire(created);
    let response = super::catalog_receipts::serve(
        &mut fixture,
        Command::Session(SessionCmd::Scratch),
        Some(&target),
        scratch,
        "held-scratch",
    );
    assert!(response.ok, "{response:?}");
    assert_eq!(seen.borrow().get(&(created, true)), Some(&true), "{:?}", seen.borrow());
    assert!(!session_of(&fixture, created).scratch_attach_hold);
}

fn session_of(fixture: &Fixture, id: Uuid) -> &crate::model::Session {
    let store = fixture
        .core
        .library()
        .store_for_session(id)
        .expect("the session's window");
    store.session(id).expect("the session")
}

/// Upstream's `theServerCatalogCarriesPendingCounts` (#996): each pane and the scratch list their unacked mail, omitted
/// at none, and a count change is a delta.
#[test]
fn each_pane_lists_its_unacked_mail_and_a_count_change_is_a_delta() {
    let mut fixture = served(0);
    let session = fixture.sessions[0];
    let store = fixture.store_mut().unwrap();
    let found = store.session_mut(session).unwrap();
    let (left, scratch) = (found.pane_identity, Uuid::new_v4());
    found.scratch_identity = Some(scratch);
    for (role, pane) in [
        (crate::model::StatusPane::Left, left),
        (crate::model::StatusPane::Scratch, scratch),
    ] {
        found
            .pane_slot_mut(role)
            .replace(Box::new(ngterm_host::fakes::FakeSurface::new(wire(pane))));
    }
    let _ = fixture.core.commit();
    let stream = subscribed(&mut fixture, false);
    let quiet = entry(&stream.snapshot(), session);
    assert_eq!(quiet.panes[0].pending_messages, None);
    let encoded = serde_json::to_value(&quiet).unwrap();
    assert!(encoded["panes"][0].get("pendingMessages").is_none(), "{encoded}");

    let to = |pane: Uuid| format!("{}:{}", wire(session), wire(pane));
    for recipients in [vec![to(left), to(scratch)], vec![to(scratch)]] {
        committed(
            &mut fixture,
            Command::Msg(ngterm_proto::command::MsgCmd::Send),
            None,
            args(|a| {
                a.body = Some("hi".into());
                a.recipients = Some(recipients);
            }),
        );
    }
    let changes: Vec<CatalogChange> = stream.deltas().into_iter().map(|(_, change)| change).collect();
    assert!(
        changes.iter().any(|change| matches!(change,
            CatalogChange::PaneChanged { pane, .. } if pane.identity == left && pane.pending_messages == Some(1))),
        "{changes:?}"
    );
    let late = entry(&subscribed(&mut fixture, false).snapshot(), session);
    assert_eq!(late.panes[0].pending_messages, Some(1));
    assert_eq!(late.fields.scratch.unwrap().pane.pending_messages, Some(2));
}

fn opened(fixture: &mut Fixture, hello: &str) -> Rc<Wire> {
    let (serial, stream) = adopt(fixture);
    fixture.core.catalog_line(serial, hello.as_bytes());
    stream
}

pub(super) fn set_status(fixture: &mut Fixture, id: Uuid, status: AgentStatus) {
    let indicator = AgentIndicator {
        status,
        blink: true,
        ..AgentIndicator::default()
    };
    fixture.store_mut().unwrap().set_agent_indicator(indicator, id);
    let _ = fixture.core.commit();
}

/// Upstream's `onlyAnActivityProjectionCarriesContextAndStatus`,
/// `onlyAnActivityProjectionCarriesWhenTheStatusTookItsValueIdleIncluded` and the activity hub's own epoch.
#[test]
fn a_status_change_reaches_only_the_viewers_that_asked_for_activity() {
    let mut fixture = served(0);
    let id = fixture.sessions[0];
    fixture.store_mut().unwrap().session_mut(id).unwrap().context = Some("refactor".to_owned());
    let plain = subscribed(&mut fixture, true);
    let watching = opened(
        &mut fixture,
        r#"{"kind":"hello","hello":{"version":1,"pageRows":true,"activity":true}}"#,
    );
    let (first, activity) = (plain.snapshot(), watching.snapshot());
    assert_eq!(activity.epoch, format!("{}.activity", first.epoch));
    assert_eq!(entry(&first, id).fields.context, None);
    let fields = entry(&activity, id).fields;
    assert_eq!(fields.context.as_deref(), Some("refactor"));
    assert_eq!((fields.status, fields.status_since), (None, None));

    set_status(&mut fixture, id, AgentStatus::Blocked);
    assert!(plain.deltas().is_empty(), "a status moved a plain viewer's catalog");
    let [(_, CatalogChange::SessionChanged(fields))] = &watching.deltas()[..] else {
        panic!("{:?}", watching.deltas())
    };
    assert!(fields.status_since.is_some());
    assert_eq!(
        serde_json::to_value(&fields.status).unwrap(),
        json!({"state": "blocked", "pane": entry(&first, id).panes[0].identity.to_string().to_uppercase(),
               "shape": "circle", "blink": true})
    );

    set_status(&mut fixture, id, AgentStatus::Idle);
    let Some((_, CatalogChange::SessionChanged(idle))) = watching.deltas().pop() else {
        panic!("{:?}", watching.deltas())
    };
    assert_eq!(idle.status, None);
    assert!(idle.status_since >= fields.status_since);
}

/// Upstream's `aWatchedPublisherTracksOnlyWhileItHasASubscriber`: a plain viewer does not count as a watcher.
#[test]
fn activity_is_projected_only_while_a_viewer_watches_it() {
    let mut fixture = served(0);
    let id = fixture.sessions[0];
    let _plain = subscribed(&mut fixture, true);
    let moves = |fixture: &mut Fixture, status| {
        let rev = |fixture: &Fixture| fixture.core.catalog.served.as_ref().unwrap().activity.rev();
        let before = rev(fixture);
        set_status(fixture, id, status);
        rev(fixture) > before
    };
    let (serial, _watching) = adopt(&mut fixture);
    let hello = r#"{"kind":"hello","hello":{"version":1,"activity":true}}"#;
    fixture.core.catalog_line(serial, hello.as_bytes());
    assert!(moves(&mut fixture, AgentStatus::Active));
    fixture.core.catalog_closed(serial);
    assert!(!moves(&mut fixture, AgentStatus::Blocked));
}

/// An ended session keeps its last status without the blink (upstream's #1226).
#[test]
fn an_ended_sessions_status_does_not_blink() {
    let mut fixture = served(0);
    let id = fixture.sessions[0];
    set_status(&mut fixture, id, AgentStatus::Active);
    let look = |fixture: &Fixture| {
        let snapshot = fixture.core.catalog_source(CATALOG, Feed::Activity);
        let status = entry(&snapshot, id).fields.status.unwrap();
        (status.state, status.blink)
    };
    assert_eq!(look(&fixture), (AgentStatus::Active, Some(true)));
    fixture.store_mut().unwrap().session_mut(id).unwrap().ended = true;
    assert_eq!(look(&fixture), (AgentStatus::Active, None));
}

/// Upstream's default `catalogWindows`: a server has one catalog, so an all-windows hello is refused for good.
#[test]
fn an_all_windows_hello_is_refused_for_good() {
    let mut fixture = served(0);
    let stream = opened(&mut fixture, r#"{"kind":"hello","hello":{"version":1,"windows":true}}"#);
    assert_eq!(
        stream.frames(),
        [CatalogFrame::Refused {
            reason: "this host serves one catalog, not windows".to_owned(),
            r#final: true,
        }]
    );
    assert!(stream.shut.get());
}
