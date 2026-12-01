//! The pane mailbox across machines (upstream's #996 and #1001: `AppStoreMessagesTests`, `PresentationHubTests`,
//! `RemotePresentationClientTests`, `ControlServerMessagesTests` and `ControlServerRemotePresentationTests`): an origin
//! hands each queued message to every viewer of the recipient's session and publishes its sessions' unacked counts,
//! and a viewer emits the event on its row and reads the counts back on the row's panes.

use ngterm_proto::command::MsgCmd;
use ngterm_proto::{Args, Command, ControlEvent, ControlResult, EventKind, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::live::live;
use super::remote::{OLDER_KINDS, subscribe_listing};
use super::viewer::viewer_with;
use super::{Fixture, args, wire};

fn msg(fixture: &mut Fixture, command: MsgCmd, edit: impl FnOnce(&mut Args)) -> ControlResult {
    let response = fixture.send(Command::Msg(command), None, args(edit));
    result(response)
}

fn result(response: Response) -> ControlResult {
    assert!(response.ok, "{response:?}");
    serde_json::from_value(response.result.unwrap()).unwrap()
}

fn send_to(fixture: &mut Fixture, address: &str) -> String {
    let address = address.to_owned();
    msg(fixture, MsgCmd::Send, |a| {
        a.body = Some("secret body".to_owned());
        a.recipients = Some(vec![address]);
    })
    .message_id
    .unwrap()
}

fn mail(viewer: &super::remote::Viewer) -> Vec<Value> {
    viewer
        .frames("mail")
        .into_iter()
        .map(|frame| frame["mail"]["panes"].clone())
        .collect()
}

fn message_events(fixture: &mut Fixture) -> Vec<ControlEvent> {
    fixture.core.commit();
    let run = wire(fixture.core.events().ring().run());
    result(fixture.core.dispatch(&Request {
        cmd: "events.read".parse().unwrap(),
        target: None,
        args: Some(Args {
            after: Some("0".into()),
            run: Some(run),
            ..Args::default()
        }),
    }))
    .events
    .unwrap()
    .items
    .into_iter()
    .filter(|event| event.kind == EventKind::Message)
    .collect()
}

// MARK: - origin

#[test]
fn a_queued_message_reaches_every_viewer_of_the_recipients_session_without_its_body() {
    let mut live = live();
    let (session, left) = (live.session, live.left);
    let (_, mirror) = subscribe_listing(&mut live.fixture.core, session, "mirror", &OLDER_KINDS);
    let (_, presenter) = subscribe_listing(&mut live.fixture.core, session, "presenter", &OLDER_KINDS);
    let address = format!("{}:{}", wire(session), wire(left));

    let id = send_to(&mut live.fixture, &address);

    for viewer in [&mirror, &presenter] {
        let frames = viewer.frames("message");
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0]["message"], json!({"pane": wire(left), "messageID": id}));
    }
    let events = message_events(&mut live.fixture);
    assert_eq!(events.len(), 1, "the origin still emits its own event once");
}

#[test]
fn a_viewer_starts_from_the_snapshots_counts_and_gets_only_a_changed_map() {
    let mut live = live();
    let (session, left) = (live.session, live.left);
    let address = format!("{}:{}", wire(session), wire(left));
    let first = send_to(&mut live.fixture, &address);
    send_to(&mut live.fixture, &address);
    live.fixture.core.commit();

    let (_, viewer) = subscribe_listing(&mut live.fixture.core, session, "mirror", &OLDER_KINDS);
    let snapshot = viewer.last("snapshot").unwrap()["snapshot"].clone();
    assert_eq!(snapshot["mail"], json!({"panes": {wire(left): 2}}));
    live.fixture.core.commit();
    assert!(mail(&viewer).is_empty(), "counts it already has are not sent again");

    let acked = msg(&mut live.fixture, MsgCmd::Ack, |a| {
        a.identity = Some(address.clone());
        a.ids = Some(vec![first]);
    });
    assert_eq!(acked.acked.unwrap().len(), 1);
    live.fixture.core.commit();
    assert_eq!(mail(&viewer), [json!({wire(left): 1})]);

    msg(&mut live.fixture, MsgCmd::Read, |a| {
        a.identity = Some(address.clone());
        a.ack = Some(true);
    });
    live.fixture.core.commit();
    live.fixture.core.commit();
    assert_eq!(
        mail(&viewer),
        [json!({wire(left): 1}), json!({})],
        "an empty map clears every count"
    );
}

#[test]
fn a_viewer_subscribing_after_the_counts_cleared_converges_with_the_others() {
    let mut live = live();
    let (session, left) = (live.session, live.left);
    let address = format!("{}:{}", wire(session), wire(left));
    let (_, early) = subscribe_listing(&mut live.fixture.core, session, "mirror", &OLDER_KINDS);
    send_to(&mut live.fixture, &address);
    live.fixture.core.commit();
    msg(&mut live.fixture, MsgCmd::Read, |a| {
        a.identity = Some(address.clone());
        a.ack = Some(true);
    });
    let (_, late) = subscribe_listing(&mut live.fixture.core, session, "mirror", &OLDER_KINDS);
    assert_eq!(late.last("snapshot").unwrap()["snapshot"]["mail"], json!({"panes": {}}));

    send_to(&mut live.fixture, &address);
    live.fixture.core.commit();

    assert_eq!(mail(&early).last(), Some(&json!({wire(left): 1})));
    assert_eq!(mail(&late), [json!({wire(left): 1})]);
}

// MARK: - viewer

#[test]
fn an_origins_message_frame_emits_the_message_event_on_the_row() {
    let mut viewer = viewer_with(false);
    viewer.connect(
        &json!({"layout": {"panes": [wire(viewer.origin.0)], "primary": wire(viewer.origin.0),
        "shown": false}}),
    );
    let id = Uuid::new_v4();
    viewer.frame(
        json!({"kind": "message", "message": {"pane": wire(viewer.origin.0), "from": "A:B",
        "messageID": wire(id)}}),
    );

    let events = message_events(&mut viewer.fixture);
    assert_eq!(events.len(), 1, "{events:?}");
    let event = &events[0];
    assert_eq!(event.session.as_deref(), Some(wire(viewer.session).as_str()));
    let payload = &event.payload;
    assert_eq!(payload.pane_id.as_deref(), Some(wire(viewer.origin.0).as_str()));
    assert_eq!(payload.from.as_deref(), Some("A:B"));
    assert_eq!(payload.message_id.as_deref(), Some(wire(id).as_str()));
}

fn pending(viewer: &mut super::viewer::Viewer, kind: &str) -> Value {
    viewer.node()["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|surface| surface["kind"] == kind)
        .map(|surface| surface.get("pendingMessages").cloned().unwrap_or(Value::Null))
        .unwrap()
}

#[test]
fn an_attached_rows_tree_reads_the_origins_counts_through_its_panes() {
    let mut viewer = viewer_with(true);
    let (left, right) = viewer.origin;
    let layout = json!({"panes": [wire(left), wire(right)], "primary": wire(left), "axis": "horizontal",
        "shown": true});
    viewer.connect(&json!({"layout": layout, "mail": {"panes": {wire(right): 3}}}));
    assert_eq!(pending(&mut viewer, "left"), Value::Null);
    assert_eq!(pending(&mut viewer, "right"), json!(3));

    let changed = viewer.frame_committed(json!({"kind": "mail", "mail": {"panes": {wire(left): 1}}}));
    assert!(changed > 0, "a count change changes the tree");
    assert_eq!(pending(&mut viewer, "left"), json!(1));
    assert_eq!(
        pending(&mut viewer, "right"),
        Value::Null,
        "a mail frame replaces the whole map"
    );

    viewer.frame(json!({"kind": "snapshot", "snapshot": {"layout": layout}}));
    assert_eq!(
        pending(&mut viewer, "left"),
        Value::Null,
        "an origin that sends no counts clears them"
    );
}

#[test]
fn a_stream_that_leaves_connected_clears_the_origins_counts() {
    let mut viewer = viewer_with(false);
    let left = viewer.origin.0;
    viewer.connect(
        &json!({"layout": {"panes": [wire(left)], "primary": wire(left), "shown": false},
        "mail": {"panes": {wire(left): 2}}}),
    );
    assert_eq!(pending(&mut viewer, "left"), json!(2));

    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "gone");
    viewer.fixture.core.commit();
    assert_eq!(pending(&mut viewer, "left"), Value::Null);
}

/// Upstream's `scratchPendingMessages` on an attached row: an origin that shows its scratch names it in the layout,
/// and the row's tree reports that scratch's address and unacked count; an older origin names none.
#[test]
fn an_attached_rows_tree_reads_the_origin_scratchs_count() {
    let mut viewer = viewer_with(false);
    let left = viewer.origin.0;
    let scratch = Uuid::new_v4();
    let layout = |scratch_shown: Option<bool>| {
        let mut layout = json!({"panes": [wire(left)], "primary": wire(left), "shown": false,
            "scratch": wire(scratch)});
        if let Some(shown) = scratch_shown {
            layout["scratchShown"] = json!(shown);
        }
        layout
    };
    viewer.connect(&json!({"layout": layout(None), "mail": {"panes": {wire(scratch): 2}}}));
    assert!(
        viewer.node().get("scratchPaneID").is_none(),
        "an older origin offers no scratch"
    );

    let changed = viewer.frame_committed(json!({"kind": "layout", "layout": layout(Some(false))}));
    assert!(changed > 0, "the origin's scratch changes the tree");
    let node = viewer.node();
    assert_eq!(node["scratchPaneID"], json!(wire(scratch)));
    assert_eq!(node["scratchPendingMessages"], json!(2));

    viewer.frame(json!({"kind": "mail", "mail": {"panes": {wire(left): 1}}}));
    let node = viewer.node();
    assert_eq!(node["scratchPaneID"], json!(wire(scratch)));
    assert!(node.get("scratchPendingMessages").is_none());
}
