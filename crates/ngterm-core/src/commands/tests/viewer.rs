//! Remote sessions, viewer side: `live.attach`, the attached row's presentation stream and what its frames put on the
//! row, the replicas of asks and overlays the origin hands over, the origin's layout, and a pane whose ssh lost the
//! connection (upstream's `ControlServer+RemotePresentation`, `ControlServer+RemoteReconnect`,
//! `RemotePresentationStateTests` and `RemoteLayoutCloseTests`), over a fake ssh runner and a fake bridge.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ngterm_host::fakes::FakeSurface;
use ngterm_proto::command::LiveCmd;
use ngterm_proto::{Args, Command, ControlAskOutcome, ControlAskResult, EventKind, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::remote_follow_companions::origin_row;
use super::ssh_calls::SshCalls;
use super::{Fixture, args, failure, wire};
use crate::Core;
use crate::live::daemon_name;
use crate::model::progress::{PaneProgress, ProgressState};
use crate::model::{SessionContent, StatusPane};
use crate::polls::{self, Polls, Ticks};
use crate::remote::reconnect::RemoteLinkNotice;
use crate::remote::tree::{RemoteCommandResult, RemoteCommandRunner};
use crate::remote::{LinkKey, PresentationLink, PresentationTransport};

pub(super) const ORIGIN_SESSION: &str = "0A0B0C0D-0000-0000-0000-00000000000A";

// MARK: - fakes

/// Answers `live tree` with `tree`, `live list` with `list` and a probe with `probe_status`.
struct Runner {
    tree: Mutex<RemoteCommandResult>,
    list: Mutex<RemoteCommandResult>,
    probe_status: Mutex<i32>,
    runs: Mutex<Vec<Vec<String>>>,
    /// The answer to `session overlay page-attach`, the listing's when unset.
    page_attach: Mutex<Option<RemoteCommandResult>>,
    /// Where a companion create waits for its answer, the listing's when unset.
    create: Mutex<Option<std::sync::mpsc::Receiver<RemoteCommandResult>>>,
}

impl RemoteCommandRunner for Runner {
    fn run(&self, argv: &[String], _deadline: Duration) -> RemoteCommandResult {
        self.runs.lock().unwrap().push(argv.to_vec());
        if argv.last().is_some_and(|last| last == "true") {
            return RemoteCommandResult {
                status: *self.probe_status.lock().unwrap(),
                stdout: String::new(),
                stderr: "ssh: connect to host origin port 22: Connection refused\n".to_owned(),
            };
        }
        if argv.last().is_some_and(|last| is_listing(last)) {
            return self.list.lock().unwrap().clone();
        }
        if argv.last().is_some_and(|last| last.contains("page-attach"))
            && let Some(answer) = self.page_attach.lock().unwrap().clone()
        {
            return answer;
        }
        if argv
            .last()
            .is_some_and(|last| last.contains("--parent") || last.contains("--companion"))
            && let Some(answer) = self.create.lock().unwrap().take()
        {
            return polls::recv(&answer, "the create was never answered");
        }
        self.tree.lock().unwrap().clone()
    }
}

#[derive(Default)]
pub(super) struct LinkState {
    pub(super) argv: Vec<String>,
    pub(super) key: Option<LinkKey>,
    pub(super) sent: Vec<Value>,
    pub(super) stopped: bool,
    pub(super) finished: Option<Instant>,
    /// The quit calls of every link of the transport, in order: (index of the link, call).
    quit_calls: Rc<RefCell<Vec<(usize, &'static str)>>>,
    index: usize,
}

#[derive(Clone, Default)]
pub(super) struct Link(pub(super) Rc<RefCell<LinkState>>);

impl PresentationLink for Link {
    fn send(&self, line: &[u8]) {
        self.0.borrow_mut().sent.push(serde_json::from_slice(line).unwrap());
    }

    fn stop(&self) {
        self.0.borrow_mut().stopped = true;
    }

    fn close_input(&self) {
        let state = self.0.borrow();
        state.quit_calls.borrow_mut().push((state.index, "close"));
    }

    fn finish(&self, until: Instant) {
        let mut state = self.0.borrow_mut();
        state.quit_calls.borrow_mut().push((state.index, "finish"));
        state.finished = Some(until);
    }
}

#[derive(Default)]
pub(super) struct Transport(
    pub(super) RefCell<Vec<Link>>,
    Cell<bool>,
    Rc<RefCell<Vec<(usize, &'static str)>>>,
);

impl PresentationTransport for Transport {
    fn open(&self, argv: &[String], key: LinkKey) -> Box<dyn PresentationLink> {
        let link = Link::default();
        link.0.borrow_mut().argv = argv.to_vec();
        link.0.borrow_mut().key = Some(key);
        link.0.borrow_mut().quit_calls = self.2.clone();
        link.0.borrow_mut().index = self.0.borrow().len();
        self.0.borrow_mut().push(link.clone());
        Box::new(link)
    }

    fn shutdown(&self) {
        self.1.set(true);
    }
}

/// A viewer with one attached row of the origin's split session.
pub(super) struct Viewer {
    pub(super) fixture: Fixture,
    runner: Arc<Runner>,
    ssh: SshCalls,
    transport: Rc<Transport>,
    pub(super) session: Uuid,
    /// The origin's pane identities, left and right.
    pub(super) origin: (Uuid, Uuid),
    /// The generation the origin's frames carry.
    revision: i64,
}

fn tree_answer(origin: (Uuid, Uuid), split: bool) -> String {
    let mut panes = vec![json!({"pane": "left", "daemon": daemon_name(origin.0), "foreground": ["/usr/bin/vim"]})];
    if split {
        panes.push(json!({"pane": "right", "daemon": daemon_name(origin.1)}));
    }
    json!({"ok": true, "result": {"remote": {
        "endpoint": {"executable": "/opt/ngterm/bin/ngterm-session", "socketDirectory": "/tmp/ngterm-live-o"},
        "presentation": 1,
        "sessions": [{
            "id": ORIGIN_SESSION, "name": "build", "windowID": "W", "windowName": "main", "workspaceID": "WS",
            "workspaceName": "dev", "cwd": "/repo", "splitAxis": split.then_some("horizontal"), "panes": panes
        }]
    }}})
    .to_string()
}

pub(super) fn attach(core: &mut Core, host: Option<&str>, session: Option<&str>) -> Response {
    core.dispatch(&ngterm_proto::Request {
        cmd: Command::Live(LiveCmd::Attach),
        target: session.map(str::to_owned),
        args: Some(args(|a| a.host = host.map(str::to_owned))),
    })
}

pub(super) fn viewer_with(split: bool) -> Viewer {
    viewer_built(split, |_| {})
}

/// [`viewer_with`], with `setup` run on the fixture before the attach (a host of web views, a page helper).
pub(super) fn viewer_built(split: bool, setup: impl FnOnce(&mut Fixture)) -> Viewer {
    viewer_answered("origin", split, setup, tree_answer)
}

/// An agterm Mac's listing of the same session, under the listing's marker line: its own endpoint, zmx daemon names.
fn agterm_tree_answer(origin: (Uuid, Uuid), split: bool) -> String {
    let agterm = |identity: Uuid| crate::remote::peer::daemon_name(crate::remote::peer::RemotePeer::Agterm, identity);
    let mut value: Value = serde_json::from_str(&tree_answer(origin, split)).unwrap();
    let remote = &mut value["result"]["remote"];
    remote["endpoint"] = json!({"executable": "/Applications/agterm.app/Contents/MacOS/zmx",
        "socketDirectory": "/tmp/agterm-zmx-abc"});
    remote["sessions"][0]["panes"][0]["daemon"] = json!(agterm(origin.0));
    if split {
        remote["sessions"][0]["panes"][1]["daemon"] = json!(agterm(origin.1));
    }
    format!("{}\n{value}", crate::remote::peer::AGTERM_ANSWER)
}

/// [`viewer_built`] attached from an agterm Mac.
pub(super) fn agterm_viewer_built(split: bool, setup: impl FnOnce(&mut Fixture)) -> Viewer {
    viewer_answered("agterm-origin.example", split, setup, agterm_tree_answer)
}

/// [`viewer_built`] attached from a headless origin, whose listing reports `headless`.
pub(super) fn headless_viewer_built(split: bool) -> Viewer {
    viewer_answered("origin", split, |_| {}, headless_tree_answer)
}

fn headless_tree_answer(origin: (Uuid, Uuid), split: bool) -> String {
    let mut value: Value = serde_json::from_str(&tree_answer(origin, split)).unwrap();
    value["result"]["remote"]["headless"] = json!(true);
    value.to_string()
}

/// [`viewer_built`] attached from `host`, whose listing is `answer`.
fn viewer_answered(host: &str, split: bool, setup: impl FnOnce(&mut Fixture), answer: TreeAnswer) -> Viewer {
    viewer_placed(split, setup, answer, |fixture, _| {
        let response = attach(&mut fixture.core, Some(host), Some(ORIGIN_SESSION));
        super::answered_id(&response).unwrap_or_else(|| panic!("{response:?}"))
    })
}

/// A viewer whose row is saved row `saved` of the fixture's workspace, attached again by the relaunch.
pub(super) fn viewer_reattached(saved: impl FnOnce(Uuid) -> crate::persist::RemoteSessionSnapshot) -> Viewer {
    viewer_reattached_from(|workspace, _| saved(workspace))
}

/// [`viewer_reattached`], `saved` also given the origin's pane identities, left and right.
pub(super) fn viewer_reattached_from(
    saved: impl FnOnce(Uuid, (Uuid, Uuid)) -> crate::persist::RemoteSessionSnapshot,
) -> Viewer {
    viewer_placed(
        false,
        |_| {},
        tree_answer,
        |fixture, origin| {
            let row = saved(fixture.workspace, origin);
            let store = fixture.store_mut().unwrap();
            store.restore_saved_remote_rows(Some(std::slice::from_ref(&row)));
            fixture.core.reattach_saved_remotes();
            for _ in 0..400 {
                fixture.core.remote_tick(Instant::now());
                fixture.core.commit();
                let shown = fixture
                    .store()
                    .sessions()
                    .find(|row| row.remote_session_id() == Some(ORIGIN_SESSION))
                    .map(crate::model::Session::id);
                if let Some(shown) = shown {
                    return shown;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("the saved row was never attached again");
        },
    )
}

/// A viewer whose row `place` attaches over a runner answering the listing with `answer`.
fn viewer_placed(
    split: bool,
    setup: impl FnOnce(&mut Fixture),
    answer: TreeAnswer,
    place: impl FnOnce(&mut Fixture, (Uuid, Uuid)) -> Uuid,
) -> Viewer {
    let mut fixture = Fixture::new(0);
    setup(&mut fixture);
    let origin = (Uuid::new_v4(), Uuid::new_v4());
    let runner = Arc::new(Runner {
        tree: Mutex::new(RemoteCommandResult {
            status: 0,
            stdout: answer(origin, split),
            stderr: String::new(),
        }),
        list: Mutex::new(inventory(&[ORIGIN_SESSION])),
        probe_status: Mutex::new(255),
        runs: Mutex::new(Vec::new()),
        page_attach: Mutex::new(None),
        create: Mutex::new(None),
    });
    let ssh = SshCalls::of(&mut fixture.core, runner.clone());
    let transport = Rc::new(Transport::default());
    fixture.core.set_presentation_transport(transport.clone());
    let session = place(&mut fixture, origin);
    // the frontend mounts the replicas' terminals, each carrying its pane identity as its token
    let store = fixture.store_mut().unwrap();
    let found = store.session_mut(session).unwrap();
    let (primary, split_pane) = (found.pane_identity, found.split_pane_identity);
    found
        .pane_slot_mut(StatusPane::Left)
        .replace(Box::new(FakeSurface::new(wire(primary))));
    if let Some(split_pane) = split_pane {
        found
            .pane_slot_mut(StatusPane::Right)
            .replace(Box::new(FakeSurface::new(wire(split_pane))));
    }
    fixture.core.commit();
    Viewer {
        fixture,
        runner,
        ssh,
        transport,
        session,
        origin,
        revision: 0,
    }
}

impl Viewer {
    pub(super) fn link(&self) -> Link {
        self.transport.0.borrow().last().cloned().unwrap()
    }

    pub(super) fn sent(&self, kind: &str) -> Vec<Value> {
        self.link()
            .0
            .borrow()
            .sent
            .iter()
            .filter(|frame| frame["kind"] == kind)
            .cloned()
            .collect()
    }

    /// Delivers one origin frame of `body`, in order.
    pub(super) fn frame(&mut self, body: Value) {
        self.frame_committed(body);
    }

    /// [`Viewer::frame`], reporting the windows whose `tree.changed` its commit armed.
    pub(super) fn frame_committed(&mut self, mut body: Value) -> usize {
        self.revision += 1;
        body["gen"] = json!(5);
        body["rev"] = json!(self.revision);
        let key = self.link().0.borrow().key.unwrap();
        let line = serde_json::to_vec(&body).unwrap();
        self.fixture.core.viewer_line(key, &line);
        self.fixture.core.commit().tree_changed.len()
    }

    /// The origin's hello and snapshot.
    pub(super) fn connect(&mut self, snapshot: &Value) {
        self.connect_listing(&["status", "hud", "notify", "context", "layout"], snapshot);
    }

    /// [`Viewer::connect`], the origin's hello answer listing `kinds`.
    pub(super) fn connect_listing(&mut self, kinds: &[&str], snapshot: &Value) {
        let key = self.link().0.borrow().key.unwrap();
        let hello = json!({"kind": "hello", "gen": 5, "rev": 0,
            "hello": {"version": 1, "kinds": kinds, "mode": "presenter"}});
        self.fixture.core.viewer_line(key, &serde_json::to_vec(&hello).unwrap());
        self.frame(json!({"kind": "snapshot", "snapshot": snapshot}));
    }

    pub(super) fn node(&mut self) -> Value {
        let response = self.fixture.send(Command::Tree, None, Args::default());
        let tree = response.result.expect("a tree")["tree"].clone();
        tree["workspaces"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|workspace| workspace["sessions"].as_array().cloned().unwrap_or_default())
            .find(|node| node["id"] == json!(wire(self.session)))
            .expect("the attached row")
    }

    /// The origin's `live tree` answer, which `edit` changes for every later read.
    pub(super) fn edit_tree(&self, edit: impl FnOnce(&mut Value)) {
        let mut tree = self.runner.tree.lock().unwrap();
        let mut value: Value = serde_json::from_str(&tree.stdout).unwrap();
        edit(&mut value["result"]["remote"]);
        tree.stdout = value.to_string();
    }

    /// What the origin answers `session overlay page-attach` with from now on.
    pub(super) fn answer_page_attach(&self, status: i32, stdout: &str) {
        *self.runner.page_attach.lock().unwrap() = Some(RemoteCommandResult {
            status,
            stdout: stdout.to_owned(),
            stderr: String::new(),
        });
    }

    /// Holds the origin's next companion create until the answer the returned sender gives.
    pub(super) fn gate_create(&self) -> std::sync::mpsc::Sender<RemoteCommandResult> {
        let (send, receive) = std::sync::mpsc::channel();
        *self.runner.create.lock().unwrap() = Some(receive);
        send
    }

    /// The command lines run on the origin so far.
    pub(super) fn runs(&self) -> Vec<Vec<String>> {
        self.runner.runs.lock().unwrap().clone()
    }

    pub(super) fn session(&self) -> &crate::model::Session {
        self.fixture.store().session(self.session).unwrap()
    }
}

// MARK: - live.attach

#[test]
fn attach_refuses_before_creating_anything() {
    let mut fixture = Fixture::new(0);
    let before = fixture.store().sessions().count();
    let cases = [
        (None, Some(ORIGIN_SESSION), "live.attach requires a host"),
        (Some("origin"), None, "live.attach requires a remote session"),
        (Some("origin"), Some("a\u{1b}b"), "invalid remote session"),
        (Some("bad host"), Some(ORIGIN_SESSION), "invalid host"),
    ];
    for (host, session, error) in cases {
        assert_eq!(attach(&mut fixture.core, host, session), failure(error));
    }
    let origin = (Uuid::new_v4(), Uuid::new_v4());
    let runner = Arc::new(Runner {
        tree: Mutex::new(RemoteCommandResult {
            status: 0,
            stdout: tree_answer(origin, false),
            stderr: String::new(),
        }),
        list: Mutex::new(inventory(&[ORIGIN_SESSION])),
        probe_status: Mutex::new(0),
        runs: Mutex::new(Vec::new()),
        page_attach: Mutex::new(None),
        create: Mutex::new(None),
    });
    fixture.core.set_remote_runner(runner.clone());
    let unknown = super::UNKNOWN;
    assert_eq!(
        attach(&mut fixture.core, Some("origin"), Some(unknown)),
        failure(&format!("no attachable session {unknown} on origin"))
    );
    // two lefts are refused rather than becoming one pane, or the wrong one
    let mut value: Value = serde_json::from_str(&tree_answer(origin, false)).unwrap();
    let pane = value["result"]["remote"]["sessions"][0]["panes"][0].clone();
    value["result"]["remote"]["sessions"][0]["panes"]
        .as_array_mut()
        .unwrap()
        .push(pane);
    runner.tree.lock().unwrap().stdout = value.to_string();
    assert_eq!(
        attach(&mut fixture.core, Some("origin"), Some(ORIGIN_SESSION)),
        failure("origin reported panes ngterm cannot address")
    );
    *runner.tree.lock().unwrap() = RemoteCommandResult {
        status: 255,
        stdout: String::new(),
        stderr: "ssh: Could not resolve hostname origin\n".to_owned(),
    };
    assert_eq!(
        attach(&mut fixture.core, Some("origin"), Some(ORIGIN_SESSION)),
        failure("ssh: Could not resolve hostname origin")
    );
    assert_eq!(
        fixture.store().sessions().count(),
        before,
        "a refusal leaves no half-built row"
    );
}

#[test]
fn attach_creates_a_remote_row_with_both_panes_and_opens_its_stream() {
    let mut viewer = viewer_with(true);
    let node = viewer.node();
    assert_eq!(node["remoteHost"], "origin");
    assert_eq!(node["name"], "build");
    assert_eq!(node["splitAxis"], "horizontal");
    assert_eq!(node["commandWait"], true);
    assert_eq!(node["splitCommandWait"], true);
    assert_eq!(node["presentation"], json!({"state": "connecting", "mode": "mirror"}));
    let session = viewer.session();
    let primary = crate::remote::viewer_run::readable(&session.launch.command.clone().unwrap());
    assert!(primary.contains(&daemon_name(viewer.origin.0)), "{primary}");
    assert!(
        primary.contains("NGTERM_LIVE_MANAGED_CLAIM=1"),
        "the attach claims the lead"
    );
    let split = crate::remote::viewer_run::readable(&session.split_launch.command.clone().unwrap());
    assert!(split.contains(&daemon_name(viewer.origin.1)));
    assert!(!session.is_persistable());
    // the remote is resolved again by the attach itself, and the stream runs `live present` for the origin's session
    assert!(
        viewer.runner.runs.lock().unwrap()[0]
            .last()
            .unwrap()
            .contains("ngtermctl live tree --json")
    );
    let link = viewer.link();
    assert!(
        link.0
            .borrow()
            .argv
            .last()
            .unwrap()
            .contains("exec ngtermctl live present")
    );
    assert!(link.0.borrow().argv.last().unwrap().contains(ORIGIN_SESSION));
    assert_eq!(viewer.sent("hello").len(), 1);
}

fn attach_without_selecting(core: &mut Core) -> Response {
    core.dispatch(&ngterm_proto::Request {
        cmd: Command::Live(LiveCmd::Attach),
        target: Some(ORIGIN_SESSION.to_owned()),
        args: Some(args(|a| {
            a.host = Some("origin".to_owned());
            a.no_select = Some(true);
        })),
    })
}

/// `live attach --no-select` (a viewer hook attaching an origin's new companion) leaves the window's selection, and
/// the keyboard, where they were; a plain attach selects its row.
#[test]
fn attach_with_no_select_keeps_the_selection_and_a_plain_attach_takes_it() {
    let mut fixture = Fixture::new(0);
    let local = fixture.sessions[0];
    let runner = Arc::new(Runner {
        tree: Mutex::new(RemoteCommandResult {
            status: 0,
            stdout: tree_answer((Uuid::new_v4(), Uuid::new_v4()), false),
            stderr: String::new(),
        }),
        list: Mutex::new(inventory(&[ORIGIN_SESSION])),
        probe_status: Mutex::new(255),
        runs: Mutex::new(Vec::new()),
        page_attach: Mutex::new(None),
        create: Mutex::new(None),
    });
    fixture.core.set_remote_runner(runner);
    fixture.core.set_presentation_transport(Rc::new(Transport::default()));
    fixture.store_mut().unwrap().take_outbox();

    let response = attach_without_selecting(&mut fixture.core);

    let row = super::answered_id(&response).unwrap_or_else(|| panic!("{response:?}"));
    assert_eq!(fixture.selected(), Some(local));
    assert!(!fixture.core.pane_focus_requested(row));
    let events = fixture.store_mut().unwrap().take_outbox().events;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == ngterm_proto::EventKind::SessionSelected),
        "not even for a moment"
    );
    let plain = attach(&mut fixture.core, Some("origin"), Some(ORIGIN_SESSION));
    assert_eq!(super::answered_id(&plain), Some(row));
    assert_eq!(fixture.selected(), Some(row), "a plain attach selects its row");
    assert!(fixture.core.pane_focus_requested(row));
}

/// One origin session shows in one row here: a second `live attach` of it (the viewer hook racing New Companion, a
/// script run twice) answers with that row rather than opening a second presentation stream beside it.
#[test]
fn attaching_a_shown_session_again_answers_with_its_row() {
    let mut viewer = viewer_with(true);
    let row = viewer.session;
    let local = viewer.fixture.sessions[0];
    viewer.fixture.store_mut().unwrap().select_session(Some(local));
    viewer.fixture.core.clear_pane_focus_requests();
    let rows = viewer.fixture.store().sessions().count();
    let links = viewer.transport.0.borrow().len();

    let quiet = attach_without_selecting(&mut viewer.fixture.core);
    assert_eq!(
        viewer.fixture.selected(),
        Some(local),
        "--no-select keeps the selection"
    );
    assert!(
        !viewer.fixture.core.pane_focus_requested(row),
        "--no-select keeps the focus"
    );
    let plain = attach(&mut viewer.fixture.core, Some("origin"), Some(ORIGIN_SESSION));

    assert_eq!(super::answered_id(&quiet), Some(row));
    assert_eq!(super::answered_id(&plain), Some(row));
    assert_eq!(viewer.fixture.store().sessions().count(), rows, "no second row");
    let remote_rows = viewer
        .fixture
        .store()
        .sessions()
        .filter(|session| session.remote_host() == Some("origin"))
        .count();
    assert_eq!(remote_rows, 1);
    assert_eq!(
        viewer.transport.0.borrow().len(),
        links,
        "no second presentation stream"
    );
    assert_eq!(viewer.fixture.selected(), Some(row), "the plain attach selects the row");
    assert!(viewer.fixture.core.pane_focus_requested(row));
}

/// The row that shows the session can be in another window: a quiet attach leaves the front window alone, and a plain
/// one brings that window forward.
#[test]
fn attaching_a_session_shown_in_another_window_raises_that_window_only_to_select() {
    let mut viewer = viewer_with(false);
    let row = viewer.session;
    let held = viewer.fixture.window;
    let front = viewer.fixture.core.library_mut().new_window(Some("front"));
    viewer.fixture.core.report_frontmost(front);
    let _ = viewer.fixture.core.take_window_requests();

    let quiet = attach_without_selecting(&mut viewer.fixture.core);
    assert_eq!(super::answered_id(&quiet), Some(row));
    assert!(viewer.fixture.core.take_window_requests().is_empty());
    assert_eq!(viewer.fixture.core.library().active_window_id(), Some(front));

    let plain = attach(&mut viewer.fixture.core, Some("origin"), Some(ORIGIN_SESSION));
    assert_eq!(super::answered_id(&plain), Some(row));
    assert!(
        viewer
            .fixture
            .core
            .take_window_requests()
            .contains(&crate::WindowRequest::Raise(held))
    );
    assert_eq!(viewer.fixture.core.library().active_window_id(), Some(held));
    assert_eq!(viewer.fixture.selected(), Some(row));
}

/// The same session id on another machine, or from another app on the same machine, is another session: it gets a
/// row of its own.
#[test]
fn the_same_session_id_from_another_host_or_endpoint_attaches_its_own_row() {
    let mut viewer = viewer_with(false);
    let other_host = attach(&mut viewer.fixture.core, Some("studio"), Some(ORIGIN_SESSION));
    let mut value: Value = serde_json::from_str(&tree_answer(viewer.origin, false)).unwrap();
    value["result"]["remote"]["endpoint"]["socketDirectory"] = json!("/tmp/ngterm-live-other");
    viewer.runner.tree.lock().unwrap().stdout = value.to_string();
    let other_endpoint = attach(&mut viewer.fixture.core, Some("origin"), Some(ORIGIN_SESSION));

    let rows = [&other_host, &other_endpoint].map(super::answered_id);
    assert!(rows.iter().all(Option::is_some), "{other_host:?} {other_endpoint:?}");
    assert_ne!(rows[0], Some(viewer.session));
    assert_ne!(rows[1], Some(viewer.session));
    assert_ne!(rows[0], rows[1]);
}

/// A blocked row whose session ended on its origin holds its exit until its close here: auto-follow leaves it alone,
/// so the end of a row that is not selected never moves the selection, not even to it and back. A row that runs,
/// before the hold and after it attaches again, is followed.
#[test]
fn auto_follow_never_jumps_to_a_row_whose_session_ended() {
    let mut viewer = viewer_with(false);
    let (row, local) = (viewer.session, viewer.fixture.sessions[0]);
    let blocked = crate::model::AgentIndicator {
        status: crate::model::AgentStatus::Blocked,
        ..crate::model::AgentIndicator::default()
    };
    let _ = viewer.fixture.core.take_auto_follow_timers();
    viewer
        .fixture
        .core
        .set_auto_follow(Some(crate::auto_follow::FollowConfig {
            timeout: Duration::from_secs(1),
            stay_on_active: false,
        }));
    let store = viewer.fixture.store_mut().unwrap();
    store.set_agent_indicator(blocked, row);
    store.select_session(Some(local));
    let primary = viewer.session().pane_identity;
    assert_eq!(
        fire_armed(&mut viewer.fixture.core),
        [Some(row)],
        "a running blocked row is followed"
    );
    let store = viewer.fixture.store_mut().unwrap();
    store.select_session(Some(local));
    store.session_mut(row).unwrap().set_auto_follow_consumed(false);

    viewer.fixture.core.pane_held(row, &wire(primary));
    assert!(viewer.fixture.store().remote_pane_is_held(primary, row));
    viewer.fixture.store_mut().unwrap().take_outbox();
    assert_eq!(fire_armed(&mut viewer.fixture.core), [None]);

    assert_eq!(viewer.fixture.selected(), Some(local));
    let events = viewer.fixture.store_mut().unwrap().take_outbox().events;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == ngterm_proto::EventKind::SessionSelected)
    );

    viewer.fixture.store_mut().unwrap().remote_pane_resumed(primary, row);
    assert_eq!(
        fire_armed(&mut viewer.fixture.core),
        [Some(row)],
        "a row that runs again re-arms the fire"
    );
}

/// Fires every auto-follow timer armed since the last take once its delay passed, as the main loop does.
fn fire_armed(core: &mut crate::Core) -> Vec<Option<Uuid>> {
    core.take_auto_follow_timers()
        .into_iter()
        .map(|timer| {
            core.fire_auto_follow_at(timer, Instant::now() + timer.delay)
                .map(|followed| followed.session)
        })
        .collect()
}

/// An origin's listing of its session, from the origin's pane identities and whether it is split.
type TreeAnswer = fn((Uuid, Uuid), bool) -> String;

/// The same listing from a Windows origin, whose endpoint's paths name the machine's kind.
fn windows_tree_answer(origin: (Uuid, Uuid), split: bool) -> String {
    let mut value: Value = serde_json::from_str(&tree_answer(origin, split)).unwrap();
    value["result"]["remote"]["endpoint"] = json!({
        "executable": r"C:\Program Files\ngterm\ngterm-session.exe",
        "socketDirectory": r"C:\Users\u\AppData\Local\ngterm\live"});
    value.to_string()
}

/// A Windows origin's sshd runs each pane's attach in a pseudoconsole, which drops `CSI u` keys: the panes' first
/// attach and a reattach take the legacy key encodings there, and on no other origin.
#[test]
fn a_windows_origins_panes_take_legacy_keys_on_their_attach_and_a_reattach() {
    let answers: [(TreeAnswer, bool); 2] = [(windows_tree_answer, true), (tree_answer, false)];
    for (answer, windows) in answers {
        let mut viewer = viewer_answered("origin", true, |_| {}, answer);
        let session = viewer.session;
        let panes = [
            viewer.session().pane_identity,
            viewer.session().split_pane_identity.unwrap(),
        ];
        for pane in panes {
            let seed = viewer.fixture.core.request_pane_spawn(session, &wire(pane)).unwrap();
            assert!(seed.remote, "{seed:?}");
            assert_eq!(seed.legacy_keys, windows, "{seed:?}");
        }
        assert!(viewer.fixture.core.reattach_remote_pane(
            session,
            panes[0],
            crate::live::lead::LeadAttachment::new(true),
            true
        ));
        let replacements = viewer.fixture.core.take_pane_replacements();
        assert_eq!(replacements.len(), 1);
        assert!(replacements[0].remote);
        assert_eq!(replacements[0].legacy_keys, windows);
    }
}

/// An agterm Mac's session attaches as an ngterm one does: each pane runs that Mac's own zmx under zmx's names, the
/// stream runs its `agtermctl zmx present`, its frames land on the row, and its zmx client's role reports set the lead.
#[test]
fn an_agterm_session_attaches_through_its_own_zmx_and_mirrors_its_stream() {
    let host = "agterm-viewer.example";
    let mut viewer = viewer_answered(host, true, |_| {}, agterm_tree_answer);
    let node = viewer.node();
    assert_eq!(node["remoteHost"], host);
    assert_eq!(node["splitAxis"], "horizontal");
    assert_agterm_launches(&viewer);
    // upstream's hello offers none of this build's own kinds, and its snapshot lands as an ngterm one does
    let kinds = [
        "status",
        "hud",
        "notify",
        "sound",
        "context",
        "info",
        "layout",
        "presenter",
        "ask",
        "overlay",
    ];
    viewer.connect_listing(&kinds, &json!({"status": {"status": "blocked", "blink": true}}));
    let node = viewer.node();
    assert_eq!(node["status"], "blocked");
    assert_eq!(node["presentation"]["state"], "connected");
    let pane = viewer.session().pane_identity;
    let nonce = viewer.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
    let title = crate::commands::panes::PaneReport::Title(format!("zmx-role;{nonce}:follower:2"));
    assert!(viewer.fixture.core.report_pane(viewer.session, &wire(pane), &title));
    assert_eq!(
        viewer.fixture.core.live.leads.role(pane),
        Some(crate::live::lead::LeadRole::Follower)
    );
}

/// An agterm group's title bar names the page companions and the renames it misses only once its stream answered
/// without their kinds (agterm v0.42.3 lacks both, v0.45.0 `name`, v0.47.0 none), on the row and on a page companion
/// under it.
#[test]
fn an_agterm_groups_note_names_later_page_companions_only_once_its_stream_lacks_the_companions_kind() {
    for (kinds, lacks) in [
        (&["status"][..], [true, true]),
        (&["status", "companions"][..], [false, true]),
        (&["status", "companions", "name"][..], [false, false]),
    ] {
        let mut viewer = viewer_answered("agterm-note.example", false, |_| {}, agterm_tree_answer);
        assert_eq!(noted_as_missing(&viewer), [false; 2], "no hello read yet");
        viewer.connect_listing(kinds, &json!({}));
        assert_eq!(noted_as_missing(&viewer), lacks, "{kinds:?}");
        select_page_companion_of(&mut viewer);
        assert_eq!(noted_as_missing(&viewer), lacks, "{kinds:?}, page companion");
    }
}

/// Whether the title bar's note names the later page companions, and the renames.
fn noted_as_missing(viewer: &Viewer) -> [bool; 2] {
    let parts = viewer.fixture.core.titlebar_parts(viewer.fixture.window);
    let note = crate::titlebar::compose(&parts, crate::persist::settings::ToolbarMode::Normal)
        .peer_note
        .unwrap();
    ["page companions opened there later", "renames made there"].map(|phrase| note.contains(phrase))
}

/// The stream of a page root asks for no names, so a terminal companion's own stream tells that its renames are missing.
#[test]
fn a_terminal_companion_of_an_agterm_page_names_the_renames_its_own_stream_lacks() {
    for (kinds, lacks) in [
        (&["status", "companions"][..], [false, true]),
        (&["status", "companions", "name"][..], [false, false]),
    ] {
        let mut viewer = viewer_answered("agterm-page.example", false, |_| {}, agterm_tree_answer);
        let page = origin_row(&mut viewer, "page", None, SessionContent::Page);
        viewer.connect_listing(&["companions"], &json!({}));
        let row = origin_row(&mut viewer, "terminal", Some(page), SessionContent::Terminal);
        viewer.connect_listing(kinds, &json!({}));
        viewer.fixture.store_mut().unwrap().select_session(Some(row));
        assert_eq!(noted_as_missing(&viewer), lacks, "{kinds:?}");
    }
}

/// Selects a page companion of `viewer`'s row, bound to the row's origin as a handed-over one is.
fn select_page_companion_of(viewer: &mut Viewer) {
    let parent = viewer.session;
    let store = viewer.fixture.store_mut().unwrap();
    let binding = store
        .session(parent)
        .unwrap()
        .remote_presentation()
        .unwrap()
        .binding
        .clone();
    let source = crate::html::HtmlSource::Replica {
        path: "/srv/report.html".to_owned(),
        content: crate::html::ReplicaContent::Html,
    };
    let mut overlay = crate::html::HtmlOverlay::new(source, crate::html::HtmlPageFlags::default());
    overlay.replica_of = Some(Uuid::new_v4());
    let page = crate::model::ReplicaPageSeed {
        overlay,
        background_color: None,
        remote_session_id: Some("page".to_owned()),
    };
    let row = store.add_replica_page_companion(parent, page, true, "/home/u").unwrap();
    store.bind_remote(binding, row);
    assert_eq!(store.selected_session_id(), Some(row));
}

/// Each pane of `viewer`'s agterm row runs that Mac's zmx under zmx's names, its listing was the detecting one, and its
/// stream runs that Mac's `agtermctl`.
fn assert_agterm_launches(viewer: &Viewer) {
    let session = viewer.session();
    let binding = &session.remote_presentation().unwrap().binding;
    let endpoint = &binding.origin.as_ref().unwrap().endpoint;
    assert_eq!(endpoint.peer, Some(crate::remote::peer::RemotePeer::Agterm));
    assert_eq!(binding.remote_pane(session.pane_identity), Some(viewer.origin.0));
    let agterm = |identity| crate::remote::peer::daemon_name(crate::remote::peer::RemotePeer::Agterm, identity);
    for (launch, daemon) in [
        (&session.launch, agterm(viewer.origin.0)),
        (&session.split_launch, agterm(viewer.origin.1)),
    ] {
        let line = crate::remote::viewer_run::readable(launch.command.as_ref().unwrap());
        for part in [
            daemon.as_str(),
            "ZMX_MANAGED_CLAIM=1",
            "ZMX_DIR=/tmp/agterm-zmx-abc",
            "/Applications/agterm.app/Contents/MacOS/zmx",
        ] {
            assert!(line.contains(part), "{part}: {line}");
        }
        assert!(!line.contains("NGTERM_LIVE"), "{line}");
        assert_eq!(launch.attach_bridge, None, "agterm has no clipboard bridge");
    }
    let runs = viewer.runner.runs.lock().unwrap().clone();
    assert_eq!(
        runs[0].last().unwrap(),
        &crate::remote::ssh::tree_tail(crate::remote::origin::OriginShell::Posix)
    );
    let stream = viewer.link().0.borrow().argv.last().unwrap().clone();
    assert!(
        stream.contains("exec agtermctl") && stream.contains("present"),
        "{stream}"
    );
    assert!(
        stream.contains(ORIGIN_SESSION) && !stream.contains("ngtermctl"),
        "{stream}"
    );
}

#[test]
fn the_rows_visibility_raises_remote_events_and_follows_the_stream() {
    let mut store = crate::model::AppStore::new();
    let workspace = store.add_workspace("work");
    let id = store
        .add_session(
            workspace,
            crate::model::NewSession {
                remote_host: Some("origin".to_owned()),
                ..crate::model::NewSession::at_cwd("/tmp")
            },
        )
        .unwrap();
    store.close_session(id);
    let events: Vec<(EventKind, Option<String>)> = store
        .take_outbox()
        .events
        .into_iter()
        .filter(|event| matches!(event.kind, EventKind::RemoteOpened | EventKind::RemoteClosed))
        .map(|event| (event.kind, event.payload.host))
        .collect();
    assert_eq!(
        events,
        [
            (EventKind::RemoteOpened, Some("origin".to_owned())),
            (EventKind::RemoteClosed, Some("origin".to_owned()))
        ]
    );
    // the viewer's stream stops with its row
    let mut viewer = viewer_with(false);
    let link = viewer.link();
    let session = viewer.session;
    viewer.fixture.store_mut().unwrap().close_session(session);
    viewer.fixture.core.commit();
    assert!(link.0.borrow().stopped);
    assert_eq!(
        viewer.fixture.core.remote_wake(),
        None,
        "nothing remote is left to tick"
    );
}

// MARK: - the stream's state on the row

#[test]
fn the_snapshot_and_deltas_land_on_the_row_and_losing_the_stream_withdraws_them() {
    let mut viewer = viewer_with(false);
    let pane = wire(viewer.origin.0);
    viewer.connect(&json!({
        "status": {"status": "blocked", "blink": true, "pane": pane, "changedAt": 1000.0},
        "context": "release prep",
    }));
    assert_eq!(viewer.sent("presenter.acquire").len(), 1, "the origin offered the role");
    viewer.frame(json!({"kind": "presenter.granted"}));
    let node = viewer.node();
    assert_eq!(node["presentation"], json!({"state": "connected", "mode": "presenter"}));
    assert_eq!(node["status"], "blocked");
    assert_eq!(node["statusPane"], "left");
    assert_eq!(node["context"], "release prep");
    viewer.frame(json!({"kind": "context", "context": "shipping"}));
    assert_eq!(viewer.node()["context"], "shipping");
    viewer.frame(json!({"kind": "ping"}));
    assert_eq!(viewer.sent("ack").len(), 1);
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "exit 255");
    viewer.fixture.core.commit();
    let node = viewer.node();
    assert_eq!(
        node["presentation"],
        json!({"state": "failed", "mode": "mirror", "error": "exit 255"})
    );
    assert!(node.get("context").is_none());
    assert!(node.get("status").is_none(), "the mirrored status went idle");
    // the backoff relaunches the bridge
    viewer.fixture.core.remote_tick(Instant::now() + Duration::from_secs(2));
    assert_eq!(viewer.transport.0.borrow().len(), 2);
}

#[test]
fn the_quit_finishes_each_stream_within_a_bound_and_then_shuts_the_transport_down() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    assert!(!viewer.transport.1.get());
    let before = Instant::now();
    viewer.fixture.core.shutdown_remote_presentations();
    let until = viewer.link().0.borrow().finished.expect("the quit finishes the stream");
    assert!(
        until > before && until <= Instant::now() + Duration::from_secs(1),
        "{until:?}"
    );
    assert!(viewer.transport.1.get());
}

/// With several rows, the quit closes the input of every stream before it waits on any, and all of them share one
/// deadline: one slow origin does not take the drain time of the others, and the quit is bounded once, not per row.
#[test]
fn the_quit_closes_every_stream_first_and_gives_all_of_them_one_deadline() {
    let mut viewer = viewer_with(false);
    let other = attach(&mut viewer.fixture.core, Some("studio"), Some(ORIGIN_SESSION));
    assert!(super::answered_id(&other).is_some(), "{other:?}");
    assert_eq!(viewer.transport.0.borrow().len(), 2);
    let before = Instant::now();
    viewer.fixture.core.shutdown_remote_presentations();
    let calls: Vec<&str> = viewer.transport.2.borrow().iter().map(|(_, call)| *call).collect();
    assert_eq!(calls, ["close", "close", "finish", "finish"]);
    let mut links: Vec<usize> = viewer.transport.2.borrow().iter().map(|(link, _)| *link).collect();
    links[..2].sort_unstable();
    links[2..].sort_unstable();
    assert_eq!(links, [0, 1, 0, 1], "each stream is closed and finished once");
    let finished: Vec<Instant> = viewer
        .transport
        .0
        .borrow()
        .iter()
        .map(|link| link.0.borrow().finished.expect("the quit finishes every stream"))
        .collect();
    assert_eq!(finished[0], finished[1], "one deadline for all streams");
    // the quit's drain is 500 ms
    assert!(
        finished[0] > before && finished[0] <= before + Duration::from_millis(600),
        "{:?}",
        finished[0] - before
    );
}

#[test]
fn info_snapshot_and_deltas_project_without_viewer_timers_and_clear_on_disconnect() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({"info":{"source":"**3** agents","markdown":true,"hideAfter":30}}));
    assert_eq!(viewer.node()["info"], "**3** agents");
    assert_eq!(viewer.node()["infoMarkdown"], true);
    assert_eq!(viewer.node()["infoHideAfter"], 30.0);
    assert!(viewer.fixture.core.take_info_timers().is_empty());
    viewer.frame(json!({"kind":"info","info":{"source":"next","markdown":false,"hideAfter":0}}));
    assert_eq!(viewer.node()["info"], "next");
    viewer.frame(json!({"kind":"info","info":{"source":"^[a](color: \"maroon\")","markdown":true,"hideAfter":0}}));
    for field in ["info", "infoMarkdown", "infoHideAfter"] {
        assert!(viewer.node().get(field).is_none());
    }
    viewer.frame(json!({"kind":"info","info":{"source":"last","markdown":false,"hideAfter":0}}));
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "gone");
    viewer.fixture.core.commit();
    assert!(viewer.node().get("info").is_none());
}

// MARK: - status sounds

/// Upstream's `testAHandedOverSoundPlaysHere`, `testTheBlockedMarkerPlaysThisMacsOwnBlockedSound`,
/// `testASoundThisMacLacksPlaysTheSystemAlert` and `testTheBlockedMarkerWithNoBlockedSoundHereStaysSilent`: a handed
/// over sound plays here under its name, the marker as this machine's own blocked sound, one unknown here as the alert,
/// and none or an empty one plays nothing; nothing goes back to the origin.
#[test]
fn a_handed_over_sound_plays_here_and_nothing_goes_back() {
    let cases: [(Value, Option<&str>, &[&str]); 7] = [
        (json!({"name": "Glass"}), Some("Frog"), &["Glass"]),
        (json!({}), Some("Frog"), &["Frog"]),
        (json!({"name": "MyChime"}), None, &["default"]),
        (json!({}), Some("Gone"), &["default"]),
        (json!({}), None, &[]),
        (json!({}), Some(""), &[]),
        (json!({"name": ""}), Some("Frog"), &[]),
    ];
    for (sound, blocked, played) in cases {
        let mut viewer = viewer_with(false);
        viewer.connect(&json!({}));
        viewer.frame(json!({"kind": "presenter.granted"}));
        let blocked = blocked.map(str::to_owned);
        viewer
            .fixture
            .core
            .update_settings(|settings| settings.blocked_status_sound_name = blocked);
        let sent = viewer.link().0.borrow().sent.len();
        viewer.frame(json!({"kind": "sound", "sound": sound}));
        assert_eq!(viewer.fixture.core.take_status_sounds(), played, "{sound}");
        assert_eq!(viewer.link().0.borrow().sent.len(), sent, "nothing is sent back");
    }
}

// MARK: - notifications

/// A `notify` the origin sends is this machine's own control note (upstream's `send(toSession:)`): its banner takes the
/// row's control slot, never a pane's.
#[test]
fn a_handed_over_notify_takes_the_rows_control_slot() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let _ = viewer.fixture.core.take_notifications();
    viewer.frame(json!({"kind": "notify", "notify": {"title": "build", "body": "done", "source": "control"}}));
    let effects = viewer.fixture.core.take_notifications();
    let [crate::NotificationEffect::Post(post)] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    assert_eq!(post.slot, crate::BannerSlot::Control);
    assert_eq!(post.body, "done");
    assert_eq!(
        post.identity(),
        crate::control_notification_identity(viewer.fixture.window, viewer.session)
    );
}

// MARK: - replica asks

fn ask_request(id: &str, pane: Option<Uuid>) -> Value {
    let mut ask = json!({"id": id, "title": "Deploy?", "buttons": [{"id": "yes", "label": "Yes"}, {"id": "no", "label": "No"}],
        "style": "terminal", "align": "right", "owner": 3});
    if let Some(pane) = pane {
        ask["pane"] = json!(wire(pane));
    }
    json!({"kind": "ask.request", "ask": ask})
}

#[test]
fn a_handed_over_ask_is_shown_as_a_replica_and_its_answer_goes_to_the_origin() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let origin_pane = viewer.origin.0;
    viewer.frame(ask_request("A1", Some(origin_pane)));
    assert_eq!(
        viewer.node()["ask"],
        json!({"id": "A1", "pane": "left", "replica": true})
    );
    let answer = viewer.session().ask().unwrap().ask.answer(0, None).unwrap();
    let session = viewer.session;
    viewer.fixture.core.answer_session_ask(session, "A1", answer);
    viewer.fixture.core.commit();
    assert_eq!(
        viewer.sent("ask.resolve").last().unwrap()["ask"],
        json!({"id": "A1", "owner": 3, "button": "yes"})
    );
    // Escape sends no button
    viewer.frame(ask_request("A2", None));
    viewer
        .fixture
        .core
        .answer_session_ask(session, "A2", ControlAskResult::outcome(ControlAskOutcome::Escaped));
    viewer.fixture.core.commit();
    assert_eq!(
        viewer.sent("ask.resolve").last().unwrap()["ask"],
        json!({"id": "A2", "owner": 3})
    );
    // a cancel here refuses it, so the origin takes it back
    viewer.frame(ask_request("A3", None));
    viewer.fixture.store_mut().unwrap().cancel_pending_ask(session);
    viewer.fixture.core.commit();
    assert_eq!(
        viewer.sent("ask.rejected").last().unwrap()["ask"],
        json!({"id": "A3", "owner": 3})
    );
}

#[test]
fn a_replica_ask_the_row_cannot_show_is_refused_and_the_origins_dismissal_takes_it_down() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    viewer.frame(ask_request("A1", Some(Uuid::new_v4())));
    assert_eq!(
        viewer.sent("ask.rejected").last().unwrap()["ask"],
        json!({"id": "A1", "owner": 3}),
        "a pane with no counterpart here"
    );
    viewer.frame(ask_request("A2", None));
    viewer.frame(ask_request("A3", None));
    assert_eq!(viewer.sent("ask.rejected").len(), 2, "the slot is taken");
    viewer.frame(json!({"kind": "ask.dismiss", "ask": {"id": "OTHER", "owner": 3}}));
    assert!(
        viewer.session().ask().is_some(),
        "a dismissal naming another ask leaves it"
    );
    viewer.frame(json!({"kind": "ask.dismiss", "ask": {"id": "A2", "owner": 3}}));
    assert!(viewer.session().ask().is_none());
    assert_eq!(viewer.sent("ask.resolve").len(), 0, "a dismissal is never answered");
    // losing the stream takes a replica down without answering it
    viewer.frame(ask_request("A4", None));
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "exit 255");
    viewer.fixture.core.commit();
    assert!(viewer.session().ask().is_none());
    assert_eq!(viewer.sent("ask.resolve").len(), 0);
}

/// A form ask the origin hands over under owner 3, with buttons ok and cancel, `cancel` the cancel role, and `form`'s
/// keys (`input` or `choices`).
fn form_request(id: &str, form: &Value) -> Value {
    let mut ask = json!({"id": id, "title": "name?", "buttons": [{"id": "ok", "label": "OK"}, {"id": "cancel", "label": "Cancel"}],
        "style": "terminal", "align": "right", "owner": 3, "cancelID": "cancel"});
    for (key, value) in form.as_object().unwrap() {
        ask[key] = value.clone();
    }
    json!({"kind": "ask.request", "ask": ask})
}

/// Upstream's `aFormReplicaSendsItsDraftWithTheAnswerAndTheFrameSurvivesTheCodec`.
#[test]
fn a_form_replica_sends_its_draft_with_the_answer() {
    use crate::model::{AskForm, AskInputForm, AskInputMode};
    use crate::remote::frames::{self, Body, PresentationAskAnswer, PresentationFrame};

    let mut viewer = viewer_with(false);
    let hello = viewer.sent("hello");
    let kinds = hello.last().unwrap()["hello"]["kinds"].clone();
    assert!(
        kinds.as_array().unwrap().contains(&json!("ask.form"))
            && kinds.as_array().unwrap().contains(&json!("ask.other")),
        "the viewer draws forms, so it lists both: {kinds}"
    );
    viewer.connect(&json!({}));
    viewer.frame(form_request(
        "F1",
        &json!({"input": {"mode": "multiline", "value": "draft"}}),
    ));
    let pending = viewer.session().ask().unwrap();
    assert_eq!(
        pending.ask.form,
        Some(AskForm::Input(AskInputForm {
            mode: AskInputMode::Multiline,
            value: "draft".to_owned(),
            placeholder: None,
        }))
    );
    assert_eq!(pending.ask.cancel_id.as_deref(), Some("cancel"));
    let session = viewer.session;
    let text = "é \"quoted\"\nsecond";
    viewer
        .fixture
        .core
        .update_session_ask_draft(session, "F1", |draft| draft.set_text(text));
    viewer.fixture.core.answer_session_ask_button(session, "F1", 0);
    viewer.fixture.core.commit();
    let sent = viewer.sent("ask.resolve");
    assert_eq!(
        sent.last().unwrap()["ask"],
        json!({"id": "F1", "owner": 3, "button": "ok", "text": text})
    );
    let expected = Body::AskResolve(PresentationAskAnswer {
        id: "F1".to_owned(),
        owner: 3,
        button: Some("ok".to_owned()),
        text: Some(text.to_owned()),
        selected: None,
        offer: None,
    });
    let line = frames::encode(&PresentationFrame {
        generation: 1,
        rev: 1,
        body: expected.clone(),
    })
    .unwrap();
    assert_eq!(frames::decode(&line[..line.len() - 1]).unwrap().body, expected);
}

/// Upstream's `aChoiceReplicaSendsTheSelectionAndItsCancelButtonSendsNoButton`.
#[test]
fn a_choice_replica_sends_the_selection_and_its_cancel_button_sends_no_button() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let session = viewer.session;
    let list = json!({"choices": {"choices": [{"id": "a", "label": "A"}, {"id": "b", "label": "B"}],
        "multiple": true, "checked": []}});
    for (index, id, expected) in [
        (
            0,
            "C1",
            json!({"id": "C1", "owner": 3, "button": "ok", "selected": ["b"]}),
        ),
        (1, "C2", json!({"id": "C2", "owner": 3})),
    ] {
        viewer.frame(form_request(id, &list));
        viewer
            .fixture
            .core
            .update_session_ask_draft(session, id, |draft| draft.toggle(1));
        viewer.fixture.core.answer_session_ask_button(session, id, index);
        viewer.fixture.core.commit();
        assert_eq!(viewer.sent("ask.resolve").last().unwrap()["ask"], expected);
    }
}

/// Upstream's `anOtherRowReplicaSendsItsTextAndTheOriginAppliesIt`.
#[test]
fn an_other_row_replica_sends_its_text_and_the_origin_applies_it() {
    use ngterm_proto::AskChoice;

    use crate::model::{AskChoiceForm, AskForm};

    for multiple in [false, true] {
        let mut viewer = viewer_with(false);
        viewer.connect(&json!({}));
        let session = viewer.session;
        viewer.frame(form_request(
            "O1",
            &json!({"choices": {"choices": [{"id": "a", "label": "A"}, {"id": "b", "label": "B"}],
                "multiple": multiple, "checked": ["a"], "other": "Other"}}),
        ));
        let list = AskChoiceForm {
            multiple,
            checked: vec!["a".to_owned()],
            other: Some("Other".to_owned()),
            ..AskChoiceForm::new(
                ["a", "b"]
                    .into_iter()
                    .map(|id| AskChoice {
                        id: id.to_owned(),
                        label: id.to_uppercase(),
                        subtitle: None,
                    })
                    .collect(),
            )
        };
        let pending = viewer.session().ask().unwrap().ask.clone();
        assert_eq!(pending.form, Some(AskForm::Choices(list)));
        viewer
            .fixture
            .core
            .update_session_ask_draft(session, "O1", |draft| draft.set_text(" mine "));
        viewer.fixture.core.answer_session_ask_button(session, "O1", 0);
        viewer.fixture.core.commit();
        let selected: Vec<String> = if multiple { vec!["a".to_owned()] } else { Vec::new() };
        assert_eq!(
            viewer.sent("ask.resolve").last().unwrap()["ask"],
            json!({"id": "O1", "owner": 3, "button": "ok", "text": " mine ", "selected": selected})
        );
        // the origin, holding the same ask, accepts exactly that answer
        assert_eq!(
            pending.validated_answer("ok", Some(" mine "), Some(&selected)),
            Some(ControlAskResult {
                id: Some("ok".to_owned()),
                label: Some("OK".to_owned()),
                index: Some(0),
                text: Some(" mine ".to_owned()),
                selected: Some(selected.clone()),
                ..ControlAskResult::outcome(ControlAskOutcome::Answered)
            })
        );
    }
}

// MARK: - replica overlays

fn overlay_request(job: &str, pane: Option<Uuid>, wait: bool) -> Value {
    let mut overlay = json!({"job": job, "follow": false, "wait": wait, "sizePercent": 60});
    if let Some(pane) = pane {
        overlay["pane"] = json!(wire(pane));
    }
    json!({"kind": "overlay.request", "overlay": overlay})
}

/// A headless origin's pending set as the presenter gets it: `pending.chunk` frames slicing the batch.
fn pending_chunks(frames: &[Value]) -> Vec<Value> {
    use base64::Engine as _;
    let data = serde_json::to_vec(&frames).unwrap();
    let half = data.len() / 2;
    [&data[..half], &data[half..]]
        .iter()
        .zip(0..)
        .map(|(slice, index)| {
            json!({"kind": "pending.chunk", "pending": {"index": index,
                "data": base64::engine::general_purpose::STANDARD.encode(slice)}})
        })
        .collect()
}

/// Upstream's `pendingChunk`/`pendingCommit` on a viewer: what a headless origin held arrives as chunks and is applied
/// only at the commit, all of it together; a stream that drops before the commit applies none of it, and a job's offer
/// token reaches its helper's `run-job`.
#[test]
fn a_pending_batch_applies_at_its_commit_and_a_dropped_stream_applies_nothing() {
    let mut viewer = headless_viewer_built(false);
    viewer.connect(&json!({}));
    let mut overlay = overlay_request("J1", None, false);
    overlay["overlay"]["token"] = json!("T1");
    let batch = [ask_request("A1", None), overlay];
    let framed: Vec<Value> = batch
        .iter()
        .map(|frame| {
            let mut frame = frame.clone();
            frame["gen"] = json!(0);
            frame["rev"] = json!(0);
            frame
        })
        .collect();
    let chunks = pending_chunks(&framed);

    viewer.frame(chunks[0].clone());
    viewer.frame(chunks[1].clone());
    assert!(viewer.session().ask().is_none(), "nothing applies before the commit");
    assert!(!viewer.session().overlay.program_active());
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "exit 255");
    viewer.fixture.core.commit();
    viewer.fixture.core.remote_tick(Instant::now() + Duration::from_secs(2));
    viewer.connect(&json!({}));
    viewer.frame(json!({"kind": "pending.commit"}));
    assert!(viewer.session().ask().is_none(), "the dropped stream's chunks are gone");
    assert!(!viewer.session().overlay.program_active());

    for chunk in chunks {
        viewer.frame(chunk);
    }
    viewer.frame(json!({"kind": "pending.commit"}));
    assert_eq!(viewer.node()["ask"], json!({"id": "A1", "replica": true}));
    let slot = &viewer.session().overlay;
    assert!(slot.program_active());
    let command = crate::remote::viewer_run::readable(&slot.command.clone().unwrap());
    let words: String = command.chars().filter(|c| !matches!(c, '\'' | '\\')).collect();
    assert!(words.contains("run-job J1 --token T1"), "{command}");
}

/// An overlay the origin hands over with `follow` selects its row and logs the selection with the row and the job;
/// one without `follow` leaves the selection and logs none.
#[test]
fn a_followed_replica_overlay_selects_its_row_and_logs_why() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let (row, local) = (viewer.session, viewer.fixture.sessions[0]);
    viewer.fixture.store_mut().unwrap().select_session(Some(local));

    let log = super::logged(|| viewer.frame(overlay_request("J1", None, false)));
    assert_eq!(viewer.fixture.selected(), Some(local));
    assert!(!log.contains("origin follow"), "{log}");
    viewer.frame(json!({"kind": "overlay.close", "overlay": {"job": "J1"}}));

    let mut followed = overlay_request("J2", None, false);
    followed["overlay"]["follow"] = json!(true);
    let log = super::logged(|| viewer.frame(followed));
    assert_eq!(viewer.fixture.selected(), Some(row));
    assert_eq!(
        log.lines()
            .filter(|line| line.contains("origin follow"))
            .collect::<Vec<_>>(),
        [format!(
            " INFO origin follow: selected the row of a replica overlay session={row} job=J2"
        )]
    );
}

#[test]
fn a_handed_over_overlay_runs_the_jobs_helper_and_its_close_here_tells_the_origin() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    viewer.frame(overlay_request("J1", None, false));
    let slot = &viewer.session().overlay;
    assert!(slot.program_active());
    assert_eq!(slot.size_percent, Some(60));
    let command = crate::remote::viewer_run::readable(&slot.command.clone().unwrap());
    assert!(
        command.contains("'-tt'") && command.contains("overlay run-job"),
        "{command}"
    );
    viewer.frame(json!({"kind": "overlay.resize", "overlay": {"job": "J1", "sizePercent": 80}}));
    assert_eq!(viewer.session().overlay.size_percent, Some(80));
    // an occupied slot refuses the next one
    viewer.frame(overlay_request("J2", None, false));
    assert_eq!(viewer.sent("overlay.rejected").last().unwrap()["overlay"]["job"], "J2");
    let session = viewer.session;
    viewer.fixture.store_mut().unwrap().close_overlay(session);
    viewer.fixture.core.commit();
    assert_eq!(viewer.sent("overlay.closed").last().unwrap()["overlay"]["job"], "J1");
    // the origin's close takes it down, and that too is reported closed
    let origin_pane = viewer.origin.0;
    viewer.frame(overlay_request("J3", Some(origin_pane), false));
    assert!(viewer.session().pane_overlay(crate::model::OverlayPane::Left).is_some());
    viewer.frame(json!({"kind": "overlay.close", "overlay": {"job": "J3"}}));
    assert!(viewer.session().pane_overlay(crate::model::OverlayPane::Left).is_none());
    assert_eq!(viewer.sent("overlay.closed").last().unwrap()["overlay"]["job"], "J3");
}

/// Point changes on a replica must be issued at its origin.
#[test]
fn a_handed_over_overlay_takes_no_point_sizes() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    viewer.frame(overlay_request("J1", None, false));
    let session = wire(viewer.session);
    let resized = viewer.fixture.session(
        ngterm_proto::command::SessionCmd::OverlayResize,
        Some(&session),
        args(|a| a.height = Some(240)),
    );
    assert_eq!(
        resized,
        failure(
            "--width/--height are not supported for an overlay this computer shows for another computer; resize it on that computer"
        )
    );
    assert!(viewer.session().overlay.points.is_empty());
    assert_eq!(viewer.session().overlay.size_percent, Some(60));
}

#[test]
fn a_handed_over_program_installs_and_replaces_points_using_local_bounds() {
    use crate::hud::{HudPaneFrame, HudPaneFrames};
    use crate::model::OverlayPointSize;

    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let mut request = overlay_request("J1", None, false);
    request["overlay"]["width"] = json!(5_000);
    request["overlay"]["height"] = json!(5_000);
    viewer.frame(request);
    let session = viewer.session;
    viewer.fixture.core.report_hud_frames(
        session,
        &HudPaneFrames {
            detail: Some(HudPaneFrame {
                x: 0.0,
                y: 0.0,
                width: 500.0,
                height: 300.0,
            }),
            ..HudPaneFrames::default()
        },
    );
    let node = crate::projection::session_node(viewer.session(), true);
    assert_eq!(node.overlay_width, Some(400.0));
    assert_eq!(node.overlay_height, Some(240.0));
    assert_eq!(
        viewer.session().overlay.points,
        OverlayPointSize {
            width: Some(5_000),
            height: Some(5_000)
        }
    );

    for (mut change, percent, width, height) in [
        (json!({"sizePercent": 50, "height": 120}), Some(50), None, Some(120)),
        (json!({"sizePercent": 40}), Some(40), None, None),
        (json!({}), None, None, None),
    ] {
        change["job"] = json!("J1");
        viewer.frame(json!({"kind": "overlay.resize", "overlay": change}));
        assert_eq!(viewer.session().overlay.size_percent, percent);
        assert_eq!(viewer.session().overlay.points, OverlayPointSize { width, height });
    }
}

#[test]
fn a_replica_the_origin_takes_down_invalidates_the_tree() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    assert_eq!(viewer.frame_committed(overlay_request("J1", None, false)), 1);
    let close = json!({"kind": "overlay.close", "overlay": {"job": "J1"}});
    assert_eq!(viewer.frame_committed(close.clone()), 1);
    assert!(!viewer.session().overlay.active);
    assert_eq!(viewer.frame_committed(close), 0, "nothing left to close");
}

#[test]
fn a_held_replica_closes_when_its_stream_goes_and_a_running_one_when_its_ssh_ends() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    viewer.frame(overlay_request("J1", None, true));
    let session = viewer.session;
    let generation = viewer.session().overlay.generation;
    assert!(viewer.fixture.core.replica_overlay_held(session, None, generation));
    assert!(
        viewer.session().overlay.program_active(),
        "it stays for the user while its stream is up"
    );
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "exit 255");
    viewer.fixture.core.commit();
    assert!(
        !viewer.session().overlay.active,
        "cut off, a held surface closes at once"
    );
    // a running one keeps its program, and closes once its ssh ends
    viewer.fixture.core.remote_tick(Instant::now() + Duration::from_secs(2));
    viewer.connect(&json!({}));
    viewer.frame(overlay_request("J2", None, true));
    let generation = viewer.session().overlay.generation;
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "exit 255");
    viewer.fixture.core.commit();
    assert!(viewer.session().overlay.program_active());
    assert!(viewer.fixture.core.replica_overlay_held(session, None, generation));
    assert!(!viewer.session().overlay.active);
}

/// Upstream's `aReplicaUpdateKeepsItsSlotHidden`: a replica's bookkeeping sits beside its slot here, so its program
/// ending under a held surface leaves the slot hidden, session-wide and over a pane alike.
#[test]
fn a_replica_update_keeps_its_slot_hidden() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let session = viewer.session;
    let origin_pane = viewer.origin.0;
    viewer.frame(overlay_request("WIDE", None, true));
    viewer.frame(overlay_request("PANE", Some(origin_pane), true));
    let left = crate::model::OverlayPane::Left;
    let store = viewer.fixture.store_mut().unwrap();
    store.set_overlays_hidden(session, None, true).unwrap();
    let wide = viewer.session().overlay.generation;
    let pane = viewer.session().pane_overlay(left).unwrap().generation;
    assert!(viewer.fixture.core.replica_overlay_held(session, None, wide));
    assert!(viewer.fixture.core.replica_overlay_held(session, Some(left), pane));
    viewer.fixture.core.commit();
    let found = viewer.session();
    assert_eq!(found.hidden_overlay_names(), ["session", "left"]);
    assert!(found.overlay.program_active() && found.pane_overlay(left).is_some());
}

/// Upstream's `overlayRunsOnOrigin` (#999): an overlay running the origin's job, session-wide or over a pane, names
/// the origin's host for a loopback link printed in it; this machine's own overlay names none.
#[test]
fn only_an_overlay_running_an_origin_job_runs_on_the_origin() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let session = viewer.session;
    let left = crate::model::OverlayPane::Left;
    viewer.frame(overlay_request("WIDE", None, false));
    viewer.frame(overlay_request("PANE", Some(viewer.origin.0), false));
    let wide = viewer.session().overlay.generation;
    let pane = viewer.session().pane_overlay(left).unwrap().generation;
    let core = &viewer.fixture.core;
    assert!(core.overlay_runs_on_origin(session, None, wide));
    assert!(core.overlay_runs_on_origin(session, Some(left), pane));
    let close = json!({"kind": "overlay.close", "overlay": {"job": "WIDE"}});
    viewer.frame(close);
    let response = viewer.fixture.send(
        Command::Session(ngterm_proto::command::SessionCmd::OverlayOpen),
        Some(&wire(session)),
        args(|a| a.command = Some("htop".to_owned())),
    );
    assert!(response.ok, "{response:?}");
    let own = viewer.session().overlay.generation;
    assert!(!viewer.fixture.core.overlay_runs_on_origin(session, None, own));
}

// MARK: - layout

#[test]
fn the_origins_removal_of_a_pane_closes_its_replica_here() {
    let mut viewer = viewer_with(true);
    viewer.connect(&json!({}));
    let (left, right) = viewer.origin;
    viewer.frame(
        json!({"kind": "layout", "layout": {"panes": [wire(right), wire(left)], "primary": wire(right),
        "axis": "vertical", "shown": true}}),
    );
    let session = viewer.session();
    assert_eq!(
        session
            .remote_presentation()
            .unwrap()
            .binding
            .remote_pane(session.pane_identity),
        Some(right),
        "the replicas follow the origin's order"
    );
    viewer.frame(json!({"kind": "layout", "layout": {"panes": [wire(right)], "primary": wire(right), "shown": false}}));
    let session = viewer.session();
    assert!(!session.split.exists, "the removed pane's replica closed");
    assert_eq!(
        session
            .remote_presentation()
            .unwrap()
            .binding
            .remote_pane(session.pane_identity),
        Some(right)
    );
}

// MARK: - ended

/// The kinds an origin that sends `ended` lists in its hello.
const ENDING_KINDS: [&str; 6] = ["status", "hud", "notify", "context", "layout", "ended"];

impl Viewer {
    /// The pane carrying `pane` ended its attach with a plain exit, its terminal holding.
    fn pane_ends(&mut self, pane: Uuid) {
        let role = self.session().pane_role_for_identity(pane).unwrap();
        let surface = FakeSurface::new(wire(pane));
        surface.probe().set_lines([String::new(), String::new()]);
        let session = self.session;
        let store = self.fixture.store_mut().unwrap();
        let found = store.session_mut(session).unwrap();
        let slot = match role {
            crate::model::OverlayPane::Left => found.pane_slot_mut(StatusPane::Left),
            crate::model::OverlayPane::Right => found.pane_slot_mut(StatusPane::Right),
        };
        slot.replace(Box::new(surface));
        self.fixture.core.pane_held(session, &wire(pane));
        self.fixture.core.commit();
    }

    fn has_row(&self) -> bool {
        self.fixture.store().session(self.session).is_some()
    }
}

#[test]
fn the_origins_ended_stops_the_stream_for_good_and_the_row_closes_with_no_notice() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&ENDING_KINDS, &json!({}));
    let pane = viewer.session().pane_identity;
    viewer.frame(json!({"kind": "ended"}));
    assert!(viewer.link().0.borrow().stopped, "the stream stops for good");
    let links = viewer.transport.0.borrow().len();
    viewer
        .fixture
        .core
        .remote_tick(Instant::now() + Duration::from_secs(120));
    assert_eq!(
        viewer.transport.0.borrow().len(),
        links,
        "nothing opens the stream again"
    );
    assert!(viewer.has_row(), "the row waits for its pane's ssh to exit");
    viewer.pane_ends(pane);
    assert!(!viewer.has_row(), "the last pane's exit closes the row");
    assert!(viewer.fixture.core.pane_notice(&wire(pane), Instant::now()).is_none());
    let response = viewer.fixture.send(Command::Tree, None, Args::default());
    assert!(
        !response.result.unwrap().to_string().contains("ended on origin"),
        "no ended notice anywhere"
    );
}

#[test]
fn a_local_split_keeps_the_row_its_origin_ended() {
    let mut viewer = viewer_with(false);
    let pane = wire(viewer.session().pane_identity);
    viewer.connect_listing(
        &ENDING_KINDS,
        &json!({
            "status": {"status": "blocked", "blink": true, "pane": pane, "changedAt": 1000.0},
            "context": "release prep",
        }),
    );
    assert_eq!(viewer.node()["context"], "release prep");
    let session = viewer.session;
    let store = viewer.fixture.store_mut().unwrap();
    store.toggle_split(session, None);
    let split = store.session(session).unwrap().split_pane_identity.unwrap();
    let found = store.session_mut(session).unwrap();
    found
        .pane_slot_mut(StatusPane::Right)
        .replace(Box::new(FakeSurface::new(wire(split))));
    viewer.fixture.core.commit();
    let pane = viewer.session().pane_identity;
    viewer.frame(json!({"kind": "ended"}));
    assert!(viewer.has_row(), "the local split keeps the row");
    let found = viewer.session();
    assert!(
        found.pane_role_for_identity(pane).is_none(),
        "the remote pane, never spawned, closed"
    );
    assert_eq!(found.pane_identity, split, "the local split is the row's pane now");
    assert!(viewer.fixture.core.pane_notice(&wire(pane), Instant::now()).is_none());
    let node = viewer.node();
    assert!(node.get("context").is_none(), "the mirrored context came down: {node}");
    assert!(node.get("status").is_none(), "the mirrored status came down: {node}");
}

#[test]
fn a_held_exit_shows_the_notice_once_the_origin_lists_its_pane_stopped() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&ENDING_KINDS, &json!({}));
    *viewer.runner.list.lock().unwrap() = inventory(&[ORIGIN_SESSION]);
    let pane = viewer.session().pane_identity;
    let token = wire(pane);
    viewer.pane_ends(pane);
    assert!(
        viewer.fixture.core.pane_notice(&token, Instant::now()).is_none(),
        "nothing paints while it settles"
    );
    assert!(
        !viewer.fixture.core.held_exit_closes(&token),
        "a key closes nothing while it settles"
    );
    viewer.settle_checks(Instant::now());
    assert!(viewer.fixture.core.held_exit_closes(&token));
    let notice = viewer
        .fixture
        .core
        .pane_notice(&token, Instant::now())
        .expect("the last read shows the notice");
    assert_eq!(
        notice.title(),
        format!("{} on origin ended", viewer.session().display_name())
    );
    assert_eq!(notice.hint(true), Some("Any key closes"));
    assert_eq!(viewer.node()["surfaces"][0]["attachEnded"], json!(true));
    // a later `ended` still closes the row
    viewer.frame(json!({"kind": "ended"}));
    assert!(!viewer.has_row());
}

#[test]
fn an_ended_before_the_origins_listing_closes_the_row_unseen() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&ENDING_KINDS, &json!({}));
    let pane = viewer.session().pane_identity;
    viewer.pane_ends(pane);
    viewer.frame(json!({"kind": "ended"}));
    assert!(!viewer.has_row(), "the held pane closes with its row");
    assert!(viewer.fixture.core.pane_notice(&wire(pane), Instant::now()).is_none());
}

// MARK: - a pane its origin still runs

impl Viewer {
    /// The origin lists `panes` of its session running, as it does once a restart started their new shell.
    fn origin_runs(&self, panes: &[Uuid]) {
        let entries: Vec<Value> = panes
            .iter()
            .map(|pane| {
                json!({"daemon": daemon_name(*pane), "state": "claimed", "observation": "running", "leaderPID": 21,
                    "sessionID": ORIGIN_SESSION})
            })
            .collect();
        *self.runner.list.lock().unwrap() = listed(&entries);
    }

    /// The tokens of the remote panes attached again since the last call.
    fn attached_again(&mut self) -> Vec<String> {
        let replacements = self.fixture.core.take_pane_replacements();
        replacements
            .into_iter()
            .filter(|replacement| replacement.remote)
            .map(|replacement| replacement.token)
            .collect()
    }
}

/// `session.restart` on the origin ends the attach of the pane. An origin before v0.2.10 says nothing of it: its
/// listing shows the pane running, and the pane attaches again.
#[test]
fn a_pane_restarted_by_an_origin_that_does_not_announce_it_attaches_again() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    *viewer.runner.list.lock().unwrap() = inventory(&[ORIGIN_SESSION]);
    let pane = viewer.session().pane_identity;
    let token = wire(pane);
    viewer.pane_ends(pane);
    viewer.read_once();
    assert!(viewer.attached_again().is_empty(), "the new shell is not there yet");
    assert!(!viewer.fixture.core.held_exit_closes(&token));

    viewer.origin_runs(&[viewer.origin.0]);
    viewer.settle_checks(Instant::now() + Duration::from_secs(2));

    assert_eq!(viewer.attached_again(), std::slice::from_ref(&token));
    assert!(viewer.fixture.core.pane_notice(&token, Instant::now()).is_none());
    assert!(viewer.has_row());
}

#[test]
fn a_restarted_pane_attaches_again_while_the_rows_other_pane_runs() {
    let mut viewer = viewer_with(true);
    viewer.connect(&json!({}));
    viewer.origin_runs(&[viewer.origin.0, viewer.origin.1]);
    let split = viewer.session().split_pane_identity.unwrap();

    viewer.pane_ends(split);
    viewer.settle_checks(Instant::now());

    assert_eq!(viewer.attached_again(), [wire(split)]);
}

/// The app of an origin that updates itself refuses the listing until it serves again, a machine that restarts does not
/// answer, and a session server that hangs lets the listing miss its deadline. A key, the stream's return and the
/// network's return each ask before the next read is due.
#[test]
fn a_pane_whose_origin_gives_no_answer_waits_until_something_asks_again() {
    let key: fn(&mut Viewer) = |viewer| {
        let token = wire(viewer.session().pane_identity);
        assert!(viewer.fixture.core.retry_pane_reconnect(&token));
    };
    let stream: fn(&mut Viewer) = |viewer| viewer.connect(&json!({}));
    let network: fn(&mut Viewer) = |viewer| viewer.fixture.core.retry_remote_links_now(Instant::now());
    for (status, ask) in [(1, key), (255, stream), (-1, network)] {
        let mut viewer = viewer_with(false);
        viewer.connect(&json!({}));
        *viewer.runner.list.lock().unwrap() = no_answer(status);
        let pane = viewer.session().pane_identity;
        let token = wire(pane);
        viewer.pane_ends(pane);
        let start = Instant::now();
        for step in 0..240 {
            viewer
                .fixture
                .core
                .remote_tick(start + Duration::from_millis(250) * step);
            // the stream launched after these ends is the one that comes back
            if step < 120 {
                viewer.bridge_ends("exit 1");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let reads = viewer.lists();
        assert!((2..=6).contains(&reads), "asked {reads} times in a minute");
        let notice = viewer.fixture.core.pane_notice(&token, start).unwrap();
        assert_eq!(notice.title(), "Connection to origin lost");
        assert!(!viewer.fixture.core.held_exit_closes(&token));
        let surface = viewer.node()["surfaces"][0].clone();
        assert!(surface["reconnect"]["failures"].as_i64() >= Some(1), "{surface}");
        assert_eq!(surface.get("attachEnded"), None);

        viewer.origin_runs(&[viewer.origin.0]);
        ask(&mut viewer);
        assert_eq!(viewer.node()["surfaces"][0]["reconnect"], json!({"failures": 0}));
        viewer.fixture.core.remote_tick(Instant::now());
        viewer.settle_checks(Instant::now());
        assert_eq!(viewer.attached_again(), [token]);
        assert!(viewer.has_row());
    }
}

impl Viewer {
    /// The primary pane's attach ends while the origin answers `list`, read until the pane waits for the origin's word.
    fn waits_for_word(&mut self, list: RemoteCommandResult) -> String {
        self.connect(&json!({}));
        *self.runner.list.lock().unwrap() = list;
        let pane = self.session().pane_identity;
        self.pane_ends(pane);
        self.settle_checks(Instant::now());
        self.assert_waits(&wire(pane));
        wire(pane)
    }

    fn assert_waits(&self, token: &str) {
        let notice = self.fixture.core.pane_notice(token, Instant::now());
        let title = notice.map(|notice| notice.title());
        assert_eq!(title.as_deref(), Some("Connection to origin lost"));
        assert!(!self.fixture.core.held_exit_closes(token), "the pane may still run");
        assert!(self.fixture.core.reconnect_waiting(token), "each key retries");
    }
}

#[test]
fn a_retry_starts_the_backoff_of_a_waiting_pane_over() {
    let mut viewer = viewer_with(false);
    let token = viewer.waits_for_word(no_answer(1));
    let mut at = Instant::now();
    while viewer.node()["surfaces"][0]["reconnect"]["failures"].as_i64() < Some(6) {
        at += Duration::from_secs(60);
        viewer.fixture.core.remote_tick(at);
        viewer.settle_checks(at);
    }

    assert!(viewer.fixture.core.retry_pane_reconnect(&token));
    assert_eq!(viewer.node()["surfaces"][0]["reconnect"], json!({"failures": 0}));
    let at = viewer.settle_checks(at);
    let reads = viewer.lists();
    viewer.fixture.core.remote_tick(at + Duration::from_secs(4));
    viewer.settle_checks(at + Duration::from_secs(4));
    assert_eq!(viewer.lists(), reads + 1, "the next read follows soon again");
}

#[test]
fn a_wake_starts_the_count_of_a_waiting_pane_over() {
    let mut viewer = viewer_with(false);
    viewer.waits_for_word(no_answer(1));
    let mut at = Instant::now();
    while viewer.node()["surfaces"][0]["reconnect"]["failures"].as_i64() < Some(3) {
        at += Duration::from_secs(60);
        viewer.fixture.core.remote_tick(at);
        viewer.settle_checks(at);
    }

    viewer.fixture.core.retry_remote_links_now(Instant::now());
    assert_eq!(viewer.node()["surfaces"][0]["reconnect"], json!({"failures": 0}));
}

#[test]
fn keys_do_not_hurry_the_reads_of_an_origin_that_answers_again() {
    let mut viewer = viewer_with(false);
    let token = viewer.waits_for_word(no_answer(1));
    *viewer.runner.list.lock().unwrap() = inventory(&[ORIGIN_SESSION]);
    assert!(viewer.fixture.core.retry_pane_reconnect(&token));
    let start = Instant::now();
    let reads = viewer.lists();
    let mut now = start;
    while now - start < crate::remote::origin_replies::PAUSE / 2 {
        viewer.fixture.core.remote_tick(now);
        viewer.fixture.core.retry_pane_reconnect(&token);
        std::thread::sleep(Duration::from_millis(5));
        // a key stamps its retry with the wall clock: a tick on an earlier clock never sees it due
        now = Instant::now();
    }
    viewer.ssh.end();
    assert_eq!(viewer.lists(), reads + 1, "the pause between two answers stays");
    assert!(!viewer.fixture.core.held_exit_closes(&token), "the pane still settles");
}

/// An agterm origin whose zmx daemon hangs lists it as `unreadable`: its program may run.
#[test]
fn a_pane_its_origin_cannot_read_waits_until_the_origin_can_tell() {
    let unreadable = |viewer: &Viewer| {
        listed(&[
            json!({"daemon": daemon_name(viewer.origin.0), "state": "claimed", "observation": "unreadable",
            "sessionID": ORIGIN_SESSION}),
        ])
    };
    let mut viewer = viewer_with(false);
    let token = viewer.waits_for_word(unreadable(&viewer));
    let mut at = Instant::now();
    for _ in 0..=crate::remote::ended_rows::READS {
        at += Duration::from_secs(301);
        viewer.fixture.core.remote_tick(at);
        viewer.settle_checks(at);
    }
    viewer.assert_waits(&token);

    viewer.origin_runs(&[viewer.origin.0]);
    viewer.fixture.core.remote_tick(at + Duration::from_secs(301));
    viewer.settle_checks(at + Duration::from_secs(301));
    assert_eq!(viewer.attached_again(), [token]);
}

#[test]
fn reads_that_cannot_tell_leave_a_pane_all_of_its_settling_reads() {
    let unreadable = |viewer: &Viewer| {
        listed(&[
            json!({"daemon": daemon_name(viewer.origin.0), "state": "claimed", "observation": "unreadable",
            "sessionID": ORIGIN_SESSION}),
        ])
    };
    let mut viewer = viewer_with(false);
    let token = viewer.waits_for_word(unreadable(&viewer));
    let mut at = Instant::now();
    for _ in 0..=crate::remote::ended_rows::READS {
        at += Duration::from_secs(301);
        viewer.fixture.core.remote_tick(at);
        viewer.settle_checks(at);
    }

    *viewer.runner.list.lock().unwrap() = inventory(&[ORIGIN_SESSION]);
    assert!(viewer.fixture.core.retry_pane_reconnect(&token));
    viewer.read_once();
    assert!(
        viewer.fixture.core.pane_notice(&token, Instant::now()).is_none(),
        "the restart gap of the origin ends nothing"
    );
    assert!(!viewer.fixture.core.held_exit_closes(&token));

    viewer.origin_runs(&[viewer.origin.0]);
    viewer.settle_checks(Instant::now() + Duration::from_secs(2));
    assert_eq!(viewer.attached_again(), [token]);
}

#[test]
fn a_pane_listed_stopped_ends_while_the_origin_cannot_read_the_rows_other_pane() {
    let mut viewer = viewer_with(true);
    viewer.connect(&json!({}));
    *viewer.runner.list.lock().unwrap() = listed(&[
        json!({"daemon": daemon_name(viewer.origin.1), "state": "claimed", "observation": "unreadable",
        "sessionID": ORIGIN_SESSION}),
    ]);
    let (pane, split) = (
        viewer.session().pane_identity,
        viewer.session().split_pane_identity.unwrap(),
    );
    viewer.pane_ends(pane);
    viewer.pane_ends(split);
    // the stopped pane settles on the pause of an origin that answers, not on the longer one of the other pane
    let reach = crate::remote::origin_replies::PAUSE * (crate::remote::ended_rows::READS + 2);
    let at = viewer.settle_checks_within(reach, Instant::now());

    let notice = viewer.fixture.core.pane_notice(&wire(pane), at).unwrap();
    assert_eq!(
        notice.title(),
        format!("{} on origin ended", viewer.session().display_name())
    );
    assert!(viewer.fixture.core.held_exit_closes(&wire(pane)));
    viewer.assert_waits(&wire(split));
    let node = viewer.node();
    let surfaces = node["surfaces"].as_array().unwrap();
    let waiting = surfaces.iter().find(|surface| surface["paneID"] == json!(wire(split)));
    assert_eq!(
        waiting.unwrap()["reconnect"]["failures"].as_i64(),
        Some(i64::try_from(viewer.lists()).unwrap()),
        "the reads of the other pane leave the count of this one as it is"
    );
}

#[test]
fn a_waiting_pane_settles_again_once_its_origin_lists_it_stopped() {
    let mut viewer = viewer_with(false);
    let token = viewer.waits_for_word(no_answer(1));
    *viewer.runner.list.lock().unwrap() = inventory(&[ORIGIN_SESSION]);
    assert!(viewer.fixture.core.retry_pane_reconnect(&token));
    viewer.read_once();

    assert!(
        viewer.fixture.core.pane_notice(&token, Instant::now()).is_none(),
        "nothing paints while it settles"
    );
    assert_eq!(viewer.node()["surfaces"][0].get("reconnect"), None);
    viewer.settle_checks(Instant::now());
    assert_eq!(viewer.node()["surfaces"][0]["attachEnded"], json!(true));
}

#[test]
fn a_pane_whose_origins_cli_has_no_listing_ends() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    *viewer.runner.list.lock().unwrap() = no_answer(64);
    let pane = viewer.session().pane_identity;
    viewer.pane_ends(pane);
    viewer.settle_checks(Instant::now());
    assert_eq!(viewer.node()["surfaces"][0]["attachEnded"], json!(true));
    assert!(viewer.fixture.core.held_exit_closes(&wire(pane)));
}

#[test]
fn a_pane_shown_ended_attaches_again_once_its_origins_stream_is_back() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let pane = viewer.session().pane_identity;
    viewer.pane_ends(pane);
    viewer.bridge_ends("exit 0");
    let now = viewer.settle_checks(Instant::now());
    assert!(viewer.fixture.core.pane_notice(&wire(pane), now).is_some());

    viewer.origin_runs(&[viewer.origin.0]);
    viewer.connect(&json!({}));
    viewer.settle_checks(now);

    assert_eq!(viewer.attached_again(), [wire(pane)]);
    assert!(viewer.fixture.core.pane_notice(&wire(pane), now).is_none());
    assert!(viewer.has_row());
}

/// The origin lists the pane running, but each attach to it ends at once, also one that reported its role first: the
/// attaches back off, and no key closes the pane.
#[test]
fn a_running_pane_whose_attaches_keep_ending_backs_off() {
    for reports in [false, true] {
        let mut viewer = viewer_with(false);
        viewer.connect(&json!({}));
        viewer.origin_runs(&[viewer.origin.0]);
        *viewer.runner.probe_status.lock().unwrap() = 0;
        let (session, pane) = (viewer.session, viewer.session().pane_identity);
        let token = wire(pane);
        viewer.pane_ends(pane);
        let mut attached = 0;
        let start = Instant::now();
        for step in 0..240 {
            viewer
                .fixture
                .core
                .remote_tick(start + Duration::from_millis(250) * step);
            if !viewer.attached_again().is_empty() {
                attached += 1;
                if reports {
                    let nonce = viewer.fixture.core.live.leads.nonce(pane).unwrap();
                    let role = crate::PaneReport::Title(format!("ngterm-live-role;{nonce}:leader:1"));
                    assert!(viewer.fixture.core.report_pane(session, &token, &role));
                }
                viewer.pane_ends(pane);
            }
            assert!(!viewer.fixture.core.held_exit_closes(&token));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!((3..=6).contains(&attached), "attached {attached} times in a minute");
    }
}

impl Viewer {
    /// The origin lists the primary pane running, but its attach ends two times: the second attach waits. The stream of
    /// the row launched again and is not connected yet.
    #[track_caller]
    fn backs_off(&mut self) -> String {
        self.connect(&json!({}));
        self.origin_runs(&[self.origin.0]);
        let pane = self.session().pane_identity;
        // ahead of each time the core stamps with the real clock, also after a stop of the process
        let mut at = Instant::now() + Duration::from_secs(3600);
        self.bridge_ends("exit 1");
        self.fixture.core.remote_tick(at);
        assert_eq!(self.launches(), 2, "the stream launches on the clock of the waits");
        for _ in 0..2 {
            self.pane_ends(pane);
            at = self.settle_checks(at);
        }
        let token = wire(pane);
        assert_eq!(self.attached_again(), std::slice::from_ref(&token));
        assert!(self.fixture.core.reconnect_waiting(&token), "the second attach waits");
        token
    }
}

#[test]
fn a_pane_that_backs_off_reads_as_lost_only_once_its_host_does_not_answer() {
    let mut viewer = viewer_with(false);
    let token = viewer.backs_off();
    assert!(viewer.fixture.core.pane_notice(&token, Instant::now()).is_none());
    let surface = viewer.node()["surfaces"][0].clone();
    assert!(surface.get("reconnect").is_none() && surface.get("attachEnded").is_none());
    assert!(!viewer.fixture.core.held_exit_closes(&token));

    *viewer.runner.probe_status.lock().unwrap() = 255;
    assert!(viewer.fixture.core.retry_pane_reconnect(&token), "a key asks again");
    for _ in 0..200 {
        viewer.fixture.core.remote_tick(Instant::now());
        if viewer.fixture.core.pane_notice(&token, Instant::now()).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    viewer.assert_waits(&token);
    assert_eq!(viewer.node()["surfaces"][0]["reconnect"]["failures"].as_i64(), Some(1));
}

#[test]
fn a_new_shell_ends_the_wait_of_a_pane_that_backs_off() {
    let mut viewer = viewer_with(false);
    let token = viewer.backs_off();
    viewer.connect(&json!({}));
    assert!(viewer.attached_again().is_empty());
    assert!(
        viewer.fixture.core.reconnect_waiting(&token),
        "the stream alone does not end the wait"
    );

    let generations = json!({daemon_name(viewer.origin.0): 1});
    let respawn = json!({"epoch": "e1", "generations": generations});
    viewer.frame(json!({"kind": "pane.respawn", "respawn": respawn}));

    assert_eq!(viewer.attached_again(), std::slice::from_ref(&token));
    assert!(
        !viewer.fixture.core.reconnect_waiting(&token),
        "no second attach follows"
    );
}

// MARK: - reconnecting

#[test]
fn a_lost_link_ends_the_panes_progress_report() {
    let mut viewer = viewer_with(false);
    let session = viewer.session;
    let pane = viewer.session().pane_identity;
    let token = wire(pane);
    let progress = PaneProgress {
        state: ProgressState::Indeterminate,
        percent: None,
    };
    let core = &mut viewer.fixture.core;
    assert!(core.report_progress(session, &token, Some(progress), Instant::now()));
    let nonce = core.live.leads.nonce(pane).unwrap().to_owned();
    let lost = crate::PaneReport::Title(RemoteLinkNotice::title(&nonce));
    assert!(core.report_pane(session, &token, &lost));
    assert!(viewer.session().progress_reports().is_empty());
}

#[test]
fn a_lost_link_waits_probes_with_backoff_and_attaches_the_pane_again() {
    let mut viewer = viewer_with(false);
    let session = viewer.session;
    let pane = viewer.session().pane_identity;
    let token = wire(pane);
    let nonce = viewer.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
    // a notice from an attachment the pane replaced is not believed
    let stale = crate::PaneReport::Title(RemoteLinkNotice::title("old"));
    assert!(!viewer.fixture.core.report_pane(session, &token, &stale));
    let lost = crate::PaneReport::Title(RemoteLinkNotice::title(&nonce));
    assert!(viewer.fixture.core.report_pane(session, &token, &lost));
    assert!(viewer.fixture.core.reconnect_waiting(&token));
    viewer.assert_waits(&token);
    let probe = |viewer: &mut Viewer, _: Duration| {
        for _ in 0..200 {
            viewer.fixture.core.remote_tick(Instant::now());
            if viewer.fixture.core.remote.viewer.probes_idle() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the probe never finished");
    };
    probe(&mut viewer, Duration::ZERO);
    let surface = viewer
        .node()
        .get("surfaces")
        .and_then(|surfaces| surfaces[0].get("reconnect").cloned());
    assert_eq!(
        surface,
        Some(json!({"failures": 1, "reason": "ssh: connect to host origin port 22: Connection refused"}))
    );
    let note = viewer.fixture.core.pane_reconnect_note(&token, Instant::now());
    assert!(
        note.as_deref()
            .is_some_and(|note| note.starts_with("1 failed attempt · ")
                && note.ends_with(" · ssh: connect to host origin port 22: Connection refused")),
        "{note:?}"
    );
    assert!(viewer.fixture.core.take_pane_replacements().is_empty());
    *viewer.runner.probe_status.lock().unwrap() = 0;
    cover_the_waiting_pane(&mut viewer.fixture.core, &token);
    // a click on the reconnect panel retries too
    assert!(viewer.fixture.core.retry_pane_reconnect(&token));
    // a key press on the waiting pane retries now rather than after the backoff
    assert!(viewer.fixture.core.take_pane_lead(session, &token));
    probe(&mut viewer, Duration::ZERO);
    let replacements = viewer.fixture.core.take_pane_replacements();
    assert_eq!(replacements.len(), 1);
    let replacement = &replacements[0];
    assert!(replacement.remote && replacement.token == token);
    let replaced = crate::remote::viewer_run::readable(&replacement.command);
    assert!(replaced.contains(&daemon_name(viewer.origin.0)));
    assert!(
        !replaced.contains("NGTERM_LIVE_MANAGED_CLAIM"),
        "a reconnect never claims the lead"
    );
    assert!(!viewer.fixture.core.reconnect_waiting(&token));
    assert!(!viewer.fixture.core.retry_pane_reconnect(&token), "nothing to retry");
}

/// A lead cover still up over a pane waiting to reconnect offers no takeover: its key or click retries (upstream's
/// #1100).
fn cover_the_waiting_pane(core: &mut crate::Core, token: &str) {
    let pane = Uuid::parse_str(token).unwrap();
    let attachment = crate::live::lead::LeadAttachment::new(false);
    let follower = crate::live::lead::LeadNotice {
        nonce: attachment.nonce.clone(),
        role: crate::live::lead::LeadRole::Follower,
        generation: 1,
    };
    core.live.leads.begin(pane, attachment, false);
    core.live.leads.apply(pane, &follower);
    let cover = core.pane_lead_cover(token).expect("covered");
    assert!(!cover.offers_takeover && cover.attaching, "{cover:?}");
}

/// Runs the due probes until none is left running.
pub(super) fn probe_until_idle(viewer: &mut Viewer) {
    for _ in 0..200 {
        viewer.fixture.core.remote_tick(Instant::now());
        if viewer.fixture.core.remote.viewer.probes_idle() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the probe never finished");
}

/// The pane's link drops under its current attachment, the host answers at once, and the pane attaches again: the
/// fresh attach's command, readable.
fn reconnect_at_once(viewer: &mut Viewer, pane: Uuid) -> String {
    let (session, token) = (viewer.session, wire(pane));
    *viewer.runner.probe_status.lock().unwrap() = 0;
    let nonce = viewer.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
    let lost = crate::PaneReport::Title(RemoteLinkNotice::title(&nonce));
    assert!(viewer.fixture.core.report_pane(session, &token, &lost));
    // a link lost again this soon keeps its backoff
    viewer.fixture.core.retry_reconnect(pane, Instant::now());
    probe_until_idle(viewer);
    let replacements = viewer.fixture.core.take_pane_replacements();
    assert_eq!(replacements.len(), 1);
    crate::remote::viewer_run::readable(&replacements[0].command)
}

#[test]
fn a_reconnect_takes_back_the_lead_the_dropped_attach_held_and_nothing_a_follower_held() {
    let mut viewer = viewer_with(false);
    let (session, pane) = (viewer.session, viewer.session().pane_identity);
    let token = wire(pane);
    let report = |viewer: &mut Viewer, role: &str| {
        let nonce = viewer.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
        let title = crate::PaneReport::Title(format!("ngterm-live-role;{nonce}:{role}:7"));
        assert!(viewer.fixture.core.report_pane(session, &token, &title));
        nonce
    };
    let led = report(&mut viewer, "leader");
    let first = reconnect_at_once(&mut viewer, pane);
    assert!(
        first.contains(&format!("NGTERM_LIVE_MANAGED_RECLAIM={led}")) && !first.contains("NGTERM_LIVE_MANAGED_CLAIM"),
        "{first}"
    );
    // dropped again before its first report: it takes back the same lead, not its own
    let second = reconnect_at_once(&mut viewer, pane);
    assert!(
        second.contains(&format!("NGTERM_LIVE_MANAGED_RECLAIM={led}")),
        "{second}"
    );
    // a pane that followed when its link dropped takes nothing back
    report(&mut viewer, "follower");
    let third = reconnect_at_once(&mut viewer, pane);
    assert!(!third.contains("NGTERM_LIVE_MANAGED_RECLAIM"), "{third}");
}

#[test]
fn a_row_hidden_for_undo_keeps_waiting_with_the_lead_it_takes_back() {
    let mut viewer = viewer_with(false);
    let (session, pane) = (viewer.session, viewer.session().pane_identity);
    let token = wire(pane);
    let nonce = viewer.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
    let led = crate::PaneReport::Title(format!("ngterm-live-role;{nonce}:leader:3"));
    assert!(viewer.fixture.core.report_pane(session, &token, &led));
    *viewer.runner.probe_status.lock().unwrap() = 0;
    let lost = crate::PaneReport::Title(RemoteLinkNotice::title(&nonce));
    assert!(viewer.fixture.core.report_pane(session, &token, &lost));
    assert!(viewer.fixture.store_mut().unwrap().soft_close_session(session));
    probe_until_idle(&mut viewer);
    assert!(
        viewer.fixture.core.take_pane_replacements().is_empty(),
        "a hidden row attaches nothing"
    );
    let waiting = viewer.fixture.core.remote.viewer.reconnects.entry(pane).cloned();
    assert_eq!(waiting.and_then(|entry| entry.reclaim), Some(nonce.clone()));

    assert!(viewer.fixture.store_mut().unwrap().undo_pending_close(None));
    viewer.fixture.core.retry_reconnect(pane, Instant::now());
    probe_until_idle(&mut viewer);
    let replacements = viewer.fixture.core.take_pane_replacements();
    assert_eq!(replacements.len(), 1);
    let command = crate::remote::viewer_run::readable(&replacements[0].command);
    assert!(
        command.contains(&format!("NGTERM_LIVE_MANAGED_RECLAIM={nonce}")),
        "{command}"
    );
}

#[test]
fn a_pane_that_ends_while_its_row_is_hidden_for_undo_is_asked_about_once_it_is_back() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let (session, pane) = (viewer.session, viewer.session().pane_identity);
    assert!(viewer.fixture.store_mut().unwrap().soft_close_session(session));
    viewer.fixture.core.commit();
    viewer.fixture.core.pane_held(session, &wire(pane));
    viewer.fixture.core.remote_tick(Instant::now());
    // a read runs off thread: give one started by mistake the time to be recorded
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(viewer.lists(), 0, "a hidden row asks nothing");

    assert!(viewer.fixture.store_mut().unwrap().undo_pending_close(None));
    viewer.fixture.core.commit();
    assert!(!viewer.fixture.core.held_exit_closes(&wire(pane)));
    viewer.settle_checks(Instant::now());
    assert!(viewer.fixture.core.pane_notice(&wire(pane), Instant::now()).is_some());
    assert!(viewer.fixture.core.held_exit_closes(&wire(pane)));
}

#[test]
fn a_pane_respawned_while_its_row_is_hidden_for_undo_waits_for_its_origin_once_it_is_back() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    *viewer.runner.list.lock().unwrap() = no_answer(1);
    let (session, pane) = (viewer.session, viewer.session().pane_identity);
    let token = wire(pane);
    let generations = json!({daemon_name(viewer.origin.0): 1});
    viewer.frame(json!({"kind": "pane.respawn", "respawn": {"epoch": "e1", "generations": generations}}));
    assert!(viewer.fixture.store_mut().unwrap().soft_close_session(session));
    viewer.fixture.core.commit();
    viewer.fixture.core.pane_held(session, &token);

    assert!(viewer.fixture.store_mut().unwrap().undo_pending_close(None));
    viewer.fixture.core.commit();
    assert!(
        !viewer.fixture.core.held_exit_closes(&token),
        "a key closes nothing before the origin is asked"
    );
    viewer.settle_checks(Instant::now());
    viewer.assert_waits(&token);

    viewer.origin_runs(&[viewer.origin.0]);
    assert!(viewer.fixture.core.retry_pane_reconnect(&token));
    viewer.settle_checks(Instant::now());
    assert!(viewer.attached_again().contains(&token));
}

#[test]
fn a_waiting_pane_still_waits_after_a_close_and_its_undo() {
    let mut viewer = viewer_with(false);
    // the pause before the next read is not over at this time
    let start = Instant::now();
    let token = viewer.waits_for_word(no_answer(255));
    let session = viewer.session;
    assert!(viewer.fixture.store_mut().unwrap().soft_close_session(session));
    viewer.fixture.core.commit();
    viewer.fixture.core.remote_tick(start);

    assert!(viewer.fixture.store_mut().unwrap().undo_pending_close(None));
    viewer.fixture.core.commit();
    viewer.fixture.core.remote_tick(start);
    viewer.assert_waits(&token);

    viewer.origin_runs(&[viewer.origin.0]);
    assert!(viewer.fixture.core.retry_pane_reconnect(&token));
    viewer.settle_checks(Instant::now());
    assert_eq!(viewer.attached_again(), [token]);
}

// MARK: - File ▸ Attach Remote

#[test]
fn attach_remote_lists_the_machines_sessions_in_the_picker_and_attaches_the_chosen_one() {
    let config = tempfile::tempdir().unwrap();
    std::fs::write(config.path().join("remotes.conf"), "origin Build box\nother\n").unwrap();
    let settings = crate::persist::AppSettings {
        config_directory: Some(config.path().to_string_lossy().into_owned()),
        ..crate::persist::AppSettings::default()
    };
    let mut fixture = Fixture::with_settings(0, settings);
    let origin = (Uuid::new_v4(), Uuid::new_v4());
    fixture.core.set_remote_runner(Arc::new(Runner {
        tree: Mutex::new(RemoteCommandResult {
            status: 0,
            stdout: tree_answer(origin, false),
            stderr: String::new(),
        }),
        list: Mutex::new(inventory(&[ORIGIN_SESSION])),
        probe_status: Mutex::new(0),
        runs: Mutex::new(Vec::new()),
        page_attach: Mutex::new(None),
        create: Mutex::new(None),
    }));
    fixture.core.set_presentation_transport(Rc::new(Transport::default()));
    let window = fixture.window;
    assert!(
        fixture
            .core
            .palette_context(window)
            .has(crate::palette_catalog::PaletteFacts::HAS_REMOTES)
    );
    let pending = |core: &Core| core.modal_slot(window).and_then(|slot| slot.pending().cloned());
    let settle = |core: &mut Core| {
        let mut polls = Polls::new("the attach flow never settled");
        loop {
            core.remote_tick(Instant::now());
            if core.remote_wake() != Some(Duration::from_millis(100)) || pending(core).is_some() {
                return;
            }
            polls.again();
        }
    };
    fixture.core.attach_remote(window);
    let hosts = pending(&fixture.core).expect("which machine?");
    assert_eq!(hosts.prompt.as_deref(), Some("Attach from which host?"));
    assert_eq!(hosts.items[0].label, "Build box");
    assert_eq!(hosts.items[0].subtitle.as_deref(), Some("origin"));
    fixture.core.resolve_pick(window, &hosts.id, hosts.picked(0).unwrap());
    settle(&mut fixture.core);
    let sessions = pending(&fixture.core).expect("which session?");
    assert_eq!(sessions.prompt.as_deref(), Some("Attach from origin"));
    // Attach All and New Session go before the sessions
    assert_eq!(sessions.items[2].label, "build");
    assert_eq!(
        sessions.items[2].subtitle.as_deref(),
        Some("main/dev  ·  /repo  ·  vim")
    );
    let before = fixture.store().sessions().count();
    fixture
        .core
        .resolve_pick(window, &sessions.id, sessions.picked(2).unwrap());
    settle(&mut fixture.core);
    assert_eq!(fixture.store().sessions().count(), before + 1);
    let attached = fixture.store().sessions().last().unwrap();
    assert_eq!(attached.remote_host(), Some("origin"));
    assert_eq!(
        fixture.core.remote_wake(),
        Some(Duration::from_secs(1)),
        "only the stream is left to tick"
    );
}

// MARK: - review round 1

#[test]
fn a_gui_replica_ask_is_refused_under_a_terminal_zoom_or_the_dashboard() {
    let gui = |id: &str| {
        let mut request = ask_request(id, None);
        request["ask"]["style"] = json!("gui");
        request
    };
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let (window, session) = (viewer.fixture.window, viewer.session);
    viewer.fixture.core.set_zoom_target(
        window,
        Some(crate::zoom::SurfaceId {
            session,
            surface: crate::zoom::ZoomSurface::Primary,
        }),
    );
    viewer.fixture.core.commit();
    assert!(viewer.fixture.core.zoom_target(window).is_some());
    viewer.frame(gui("G1"));
    assert_eq!(
        viewer.sent("ask.rejected").last().unwrap()["ask"]["id"],
        "G1",
        "hidden under the zoom"
    );
    viewer.fixture.core.set_zoom_target(window, None);
    viewer.fixture.core.toggle_dashboard(window);
    viewer.fixture.core.commit();
    assert!(viewer.fixture.core.dashboard(window).is_some());
    viewer.frame(gui("G2"));
    assert_eq!(
        viewer.sent("ask.rejected").last().unwrap()["ask"]["id"],
        "G2",
        "hidden under the dashboard"
    );
    viewer.fixture.core.toggle_dashboard(window);
    viewer.fixture.core.commit();
    viewer.frame(gui("G3"));
    assert_eq!(viewer.sent("ask.rejected").len(), 2);
    assert_eq!(
        viewer.node()["ask"]["replica"],
        true,
        "shown once nothing covers the row"
    );
}

/// Upstream's `showReplicaAsk`: a headless origin has no screen to take a GUI ask back to, so its row keeps it hidden
/// under the dashboard and shows it once the row is shown; an origin with a screen gets it back.
#[test]
fn a_headless_origins_gui_ask_waits_hidden_for_its_row() {
    let mut viewer = headless_viewer_built(false);
    viewer.connect(&json!({}));
    let window = viewer.fixture.window;
    let binding = |viewer: &Viewer| viewer.session().remote_presentation().unwrap().binding.origin_headless;
    assert!(binding(&viewer), "the listing's headless reaches the row");
    viewer.fixture.core.toggle_dashboard(window);
    viewer.fixture.core.commit();
    let mut request = ask_request("G1", None);
    request["ask"]["style"] = json!("gui");
    viewer.frame(request.clone());
    assert!(viewer.sent("ask.rejected").is_empty());
    assert_eq!(viewer.node()["ask"], json!({"id": "G1", "replica": true}));

    let mut desktop = viewer_with(false);
    desktop.connect(&json!({}));
    assert!(!binding(&desktop));
    let window = desktop.fixture.window;
    desktop.fixture.core.toggle_dashboard(window);
    desktop.fixture.core.commit();
    desktop.frame(request);
    assert_eq!(desktop.sent("ask.rejected").last().unwrap()["ask"]["id"], "G1");
}

/// Upstream's pane rule in `showReplicaAsk`: only an origin that lists `offer.id` gets an ask over a pane not laid out
/// held; a headless one without it gets it refused.
#[test]
fn a_headless_origin_without_offer_ids_gets_an_ask_over_a_hidden_pane_refused() {
    let mut split = headless_viewer_built(true);
    split.connect(&json!({}));
    let hidden = split.origin.1;
    let session = split.session;
    let store = split.fixture.store_mut().unwrap();
    store.session_mut(session).unwrap().split.focused = false;
    store.set_split_visibility(session, false, None);
    split.fixture.core.commit();
    split.frame(ask_request("P1", Some(hidden)));
    assert_eq!(split.sent("ask.rejected").last().unwrap()["ask"]["id"], "P1");
    assert_eq!(split.node().get("ask"), None);
}

/// Upstream's hold for an origin listing `offer.id` (#1023): a GUI ask whose row is off screen and an ask over a hidden
/// pane wait here instead of being refused, every reply echoes the offer, a dismissal under another owner leaves the
/// copy up, and one without an offer, as upstream's, takes it down.
#[test]
fn an_origin_listing_offer_ids_gets_its_dialogs_held_and_their_replies_echo_the_offer() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&["status", "layout", crate::remote::hub::OFFER_ID_KIND], &json!({}));
    let window = viewer.fixture.window;
    viewer.fixture.core.toggle_dashboard(window);
    viewer.fixture.core.commit();
    let mut request = ask_request("G1", None);
    request["ask"]["style"] = json!("gui");
    request["ask"]["offer"] = json!(7);
    viewer.frame(request);
    assert!(viewer.sent("ask.rejected").is_empty(), "held while the row is covered");
    assert_eq!(viewer.node()["ask"], json!({"id": "G1", "replica": true}));

    viewer.frame(json!({"kind": "ask.dismiss", "ask": {"id": "G1", "owner": 9}}));
    assert_eq!(viewer.node()["ask"]["id"], "G1", "another owner's dismissal");
    let answer = viewer.session().ask().unwrap().ask.answer(0, None).unwrap();
    let session = viewer.session;
    viewer.fixture.core.answer_session_ask(session, "G1", answer);
    viewer.fixture.core.commit();
    assert_eq!(
        viewer.sent("ask.resolve").last().unwrap()["ask"],
        json!({"id": "G1", "owner": 3, "offer": 7, "button": "yes"})
    );

    let mut split = viewer_with(true);
    split.connect_listing(&["status", "layout", crate::remote::hub::OFFER_ID_KIND], &json!({}));
    let hidden = split.origin.1;
    let session = split.session;
    let store = split.fixture.store_mut().unwrap();
    store.session_mut(session).unwrap().split.focused = false;
    store.set_split_visibility(session, false, None);
    split.fixture.core.commit();
    let mut request = ask_request("P1", Some(hidden));
    request["ask"]["offer"] = json!(8);
    split.frame(request);
    assert!(
        split.sent("ask.rejected").is_empty(),
        "held while its pane is not laid out"
    );
    split.frame(json!({"kind": "ask.dismiss", "ask": {"id": "P1", "owner": 3}}));
    assert_eq!(split.node().get("ask"), None, "a dismissal without an offer");
}

#[test]
fn a_held_pane_replica_is_told_apart_from_a_session_wide_one_of_the_same_generation() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let origin_pane = viewer.origin.0;
    viewer.frame(overlay_request("WIDE", None, true));
    viewer.frame(overlay_request("PANE", Some(origin_pane), true));
    let session = viewer.session;
    let wide = viewer.session().overlay.generation;
    let pane = viewer
        .session()
        .pane_overlay(crate::model::OverlayPane::Left)
        .unwrap()
        .generation;
    assert_eq!(wide, pane, "the two slots count apart and meet here");
    // the pane one holds: only it is marked, so losing the stream closes it and leaves the running one
    assert!(
        viewer
            .fixture
            .core
            .replica_overlay_held(session, Some(crate::model::OverlayPane::Left), pane)
    );
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "exit 255");
    viewer.fixture.core.commit();
    assert!(viewer.session().pane_overlay(crate::model::OverlayPane::Left).is_none());
    assert!(
        viewer.session().overlay.program_active(),
        "the session-wide job still runs"
    );
    // and the running one closes once its own ssh ends
    assert!(viewer.fixture.core.replica_overlay_held(session, None, wide));
    assert!(!viewer.session().overlay.active);
}

#[test]
fn a_late_close_from_a_rows_previous_client_leaves_the_new_one_alone() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let old = viewer.link().0.borrow().key.unwrap();
    let session = viewer.session;
    // the row hides for undo and comes back: a new client, a new bridge
    assert!(viewer.fixture.store_mut().unwrap().soft_close_session(session));
    viewer.fixture.core.commit();
    assert!(viewer.fixture.store_mut().unwrap().undo_pending_close(None));
    viewer.fixture.core.commit();
    assert_eq!(viewer.transport.0.borrow().len(), 2);
    let new = viewer.link().0.borrow().key.unwrap();
    assert_eq!((new.launch, new.session), (old.launch, old.session));
    assert_ne!(new.client, old.client);
    viewer.connect(&json!({}));
    viewer.fixture.core.viewer_closed(old, "signal 15");
    viewer.fixture.core.commit();
    assert!(!viewer.link().0.borrow().stopped);
    assert_eq!(viewer.node()["presentation"]["state"], "connected");
}

#[test]
fn retrying_the_remote_links_now_skips_every_backoff() {
    let mut viewer = viewer_with(false);
    let session = viewer.session;
    let pane = viewer.session().pane_identity;
    let token = wire(pane);
    let nonce = viewer.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
    let lost = crate::PaneReport::Title(RemoteLinkNotice::title(&nonce));
    assert!(viewer.fixture.core.report_pane(session, &token, &lost));
    // the stream drops too and backs off
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "exit 255");
    // one logical clock: a probe that finishes inside the tick that started it schedules its retry from that tick's
    // `now`, so every tick of an iteration shares it and the next iteration is past any backoff
    let mut now = Instant::now();
    let drain = |viewer: &mut Viewer, now: Instant| {
        let mut polls = Polls::new("the probe never finished");
        while !viewer.fixture.core.remote.viewer.probes_idle() {
            viewer.fixture.core.remote_tick(now);
            polls.again();
        }
    };
    let failures = |viewer: &Viewer| {
        viewer
            .fixture
            .core
            .remote
            .viewer
            .reconnects
            .readback(pane)
            .unwrap()
            .failures
    };
    for i in 0..6 {
        now += Duration::from_secs(3600);
        viewer.fixture.core.remote_tick(now);
        drain(&mut viewer, now);
        assert_eq!(failures(&viewer), i + 1, "every backed-off probe ran and failed");
        let key = viewer.link().0.borrow().key.unwrap();
        viewer.fixture.core.viewer_closed(key, "exit 255");
    }
    let launched = viewer.transport.0.borrow().len();
    *viewer.runner.probe_status.lock().unwrap() = 0;
    // the stream backs off on the wall clock, the pane on the logical one: a fresh wall instant is inside both
    let retry = Instant::now();
    viewer.fixture.core.remote_tick(retry);
    assert_eq!(
        viewer.transport.0.borrow().len(),
        launched,
        "the stream still backs off"
    );
    assert!(
        viewer.fixture.core.remote.viewer.probes_idle(),
        "the pane still backs off"
    );
    viewer.fixture.core.retry_remote_links_now(retry);
    drain(&mut viewer, retry);
    assert_eq!(
        viewer.transport.0.borrow().len(),
        launched + 1,
        "the stream relaunched at once"
    );
    assert_eq!(
        viewer.fixture.core.take_pane_replacements().len(),
        1,
        "the pane attached again at once"
    );
}

// MARK: - review round 2

#[test]
fn a_held_pane_replica_is_found_after_its_pane_was_swapped() {
    let mut viewer = viewer_with(true);
    viewer.connect(&json!({}));
    let origin_pane = viewer.origin.0;
    viewer.frame(overlay_request("PANE", Some(origin_pane), true));
    let session = viewer.session;
    let generation = viewer
        .session()
        .pane_overlay(crate::model::OverlayPane::Left)
        .unwrap()
        .generation;
    // the frontend captured `left` at mount; the swap moves the overlay with its pane to the right
    assert!(viewer.fixture.store_mut().unwrap().swap_panes(session).is_ok());
    assert!(
        viewer
            .session()
            .pane_overlay(crate::model::OverlayPane::Right)
            .is_some()
    );
    assert!(
        viewer
            .fixture
            .core
            .replica_overlay_held(session, Some(crate::model::OverlayPane::Left), generation)
    );
    // marked ended, so losing the stream closes it
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "exit 255");
    viewer.fixture.core.commit();
    assert!(
        viewer
            .session()
            .pane_overlay(crate::model::OverlayPane::Right)
            .is_none()
    );
}

#[test]
fn a_soft_closed_row_closes_its_replica_overlays_and_an_undo_brings_none_back() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    viewer.frame(overlay_request("J1", None, true));
    assert!(viewer.session().overlay.program_active());
    let session = viewer.session;
    let link = viewer.link();
    assert!(viewer.fixture.store_mut().unwrap().soft_close_session(session));
    viewer.fixture.core.commit();
    let closed: Vec<Value> = link
        .0
        .borrow()
        .sent
        .iter()
        .filter(|frame| frame["kind"] == "overlay.closed")
        .cloned()
        .collect();
    assert_eq!(closed.len(), 1, "the origin hears it while the stream is up");
    assert_eq!(closed[0]["overlay"]["job"], "J1");
    assert!(link.0.borrow().stopped);
    assert!(viewer.fixture.store_mut().unwrap().undo_pending_close(None));
    viewer.fixture.core.commit();
    assert!(!viewer.session().overlay.active, "an undo brings no stale replica back");
    // the slot is free for the origin's next handoff
    viewer.connect(&json!({}));
    viewer.frame(overlay_request("J2", None, false));
    assert!(viewer.session().overlay.program_active());
    assert!(viewer.sent("overlay.rejected").is_empty());
}

#[test]
fn a_remote_pane_is_not_attached_again_while_its_row_is_a_pending_close() {
    let mut viewer = viewer_with(false);
    let session = viewer.session;
    let pane = viewer.session().pane_identity;
    let nonce = viewer.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
    assert!(viewer.fixture.store_mut().unwrap().soft_close_session(session));
    viewer.fixture.core.commit();
    assert!(!viewer.fixture.core.reattach_remote_pane(
        session,
        pane,
        crate::live::lead::LeadAttachment::new(false),
        true
    ));
    assert!(viewer.fixture.core.take_pane_replacements().is_empty());
    assert_eq!(
        viewer.fixture.core.live.leads.nonce(pane),
        Some(nonce.as_str()),
        "the nonce never rotated"
    );
    assert!(viewer.fixture.store_mut().unwrap().undo_pending_close(None));
    viewer.fixture.core.commit();
    assert!(viewer.fixture.core.reattach_remote_pane(
        session,
        pane,
        crate::live::lead::LeadAttachment::new(false),
        true
    ));
}

#[test]
fn a_dropped_remote_replacement_puts_the_panes_lead_back() {
    let mut viewer = viewer_with(false);
    let session = viewer.session;
    let pane = viewer.session().pane_identity;
    let nonce = viewer.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
    assert!(viewer.fixture.core.reattach_remote_pane(
        session,
        pane,
        crate::live::lead::LeadAttachment::new(false),
        true
    ));
    let replacements = viewer.fixture.core.take_pane_replacements();
    assert_eq!(replacements.len(), 1);
    assert!(replacements[0].remote);
    assert!(viewer.fixture.core.live.leads.reattaching(pane));
    // no page took the replacement: the pane is not left covered under a nonce no terminal reports
    assert!(!viewer.fixture.core.replacement_dropped(&replacements[0]));
    assert_eq!(viewer.fixture.core.live.leads.nonce(pane), Some(nonce.as_str()));
    assert!(!viewer.fixture.core.live.leads.reattaching(pane));
    // an installed one keeps its new attachment
    assert!(viewer.fixture.core.reattach_remote_pane(
        session,
        pane,
        crate::live::lead::LeadAttachment::new(false),
        true
    ));
    let replacements = viewer.fixture.core.take_pane_replacements();
    let rotated = viewer.fixture.core.live.leads.nonce(pane).unwrap().to_owned();
    assert_ne!(rotated, nonce);
    viewer.fixture.core.pane_replaced(&replacements[0]);
    assert!(!viewer.fixture.core.replacement_dropped(&replacements[0]));
    assert_eq!(viewer.fixture.core.live.leads.nonce(pane), Some(rotated.as_str()));
}

// MARK: - a row whose session ended on its origin

/// Whether a remote command line runs the origin's `live list`, each word quoted.
pub(super) fn is_listing(line: &str) -> bool {
    line.contains("live") && line.contains("list") && !line.contains("tree")
}

/// The origin's complete `live list`, one running pane for each session of `sessions`.
pub(super) fn inventory(sessions: &[&str]) -> RemoteCommandResult {
    let entries: Vec<Value> = sessions
        .iter()
        .map(|id| {
            json!({"daemon": daemon_name(Uuid::new_v4()), "state": "claimed", "observation": "running",
            "sessionID": id})
        })
        .collect();
    listed(&entries)
}

/// A `live list` that ended with `status` and no inventory.
fn no_answer(status: i32) -> RemoteCommandResult {
    RemoteCommandResult {
        status,
        stdout: String::new(),
        stderr: "Error: ngterm may be stopped or unable to accept connections\n".to_owned(),
    }
}

/// The origin's complete `live list` with `entries`.
fn listed(entries: &[Value]) -> RemoteCommandResult {
    let restore =
        json!({"configured": "live", "requestedAtLaunch": "live", "active": "live", "restartRequired": false});
    let live = json!({"restore": restore, "inventoryComplete": true, "entries": entries});
    RemoteCommandResult {
        status: 0,
        stdout: json!({"ok": true, "result": {"live": live}}).to_string(),
        stderr: String::new(),
    }
}

impl Viewer {
    fn launches(&self) -> usize {
        self.transport.0.borrow().len()
    }

    fn lists(&self) -> usize {
        self.runner
            .runs
            .lock()
            .unwrap()
            .iter()
            .filter(|argv| argv.last().is_some_and(|last| is_listing(last)))
            .count()
    }

    /// The current bridge ends with `reason`.
    fn bridge_ends(&mut self, reason: &str) {
        let key = self.link().0.borrow().key.unwrap();
        self.fixture.core.viewer_closed(key, reason);
        self.fixture.core.commit();
    }

    /// The row's primary pane holds its exit on the gone guard's line, as its attach printed it. The origin's listing,
    /// not this line, decides whether the session is gone.
    fn primary_ends_gone(&mut self) {
        let pane = self.session().pane_identity;
        let store = self.fixture.store_mut().unwrap();
        let surface = FakeSurface::new(wire(pane));
        surface
            .probe()
            .set_lines([crate::remote::ssh::SESSION_GONE.to_owned(), String::new()]);
        store
            .session_mut(self.session)
            .unwrap()
            .pane_slot_mut(StatusPane::Left)
            .replace(Box::new(surface));
        self.fixture.core.pane_held(self.session, &wire(pane));
        self.fixture.core.commit();
    }

    /// The row closed as on the origin's `ended`, with no notice over any pane.
    fn assert_ended(&mut self) {
        assert!(self.fixture.store().session(self.session).is_none(), "the row closed");
        assert!(
            self.fixture.core.remote.viewer.pane_ends.is_empty(),
            "no ended notice is left"
        );
    }

    /// Runs the remote tick until one `live list` read more is applied. The read must be due now: the reach covers the
    /// pause before the one after it, and no backoff of minutes.
    #[track_caller]
    fn read_once(&mut self) {
        let reads = self.lists();
        let mut ticks = Ticks::new(
            Instant::now(),
            Duration::from_secs(5),
            "the origin's listing was never read",
        );
        loop {
            self.ssh.end();
            // the second read starts only once the first one is applied
            if self.lists() >= reads + 2 {
                return;
            }
            self.fixture.core.remote_tick(ticks.next());
            self.fixture.core.commit();
        }
    }

    /// Runs the remote tick from `now` until no ended-row check is left but one whose origin gave no answer, letting each
    /// `live list` read finish and the pause after a read pass; the clock the last tick ran at.
    #[track_caller]
    fn settle_checks(&mut self, now: Instant) -> Instant {
        self.settle_checks_within(Duration::from_secs(60), now)
    }

    /// [`Viewer::settle_checks`] that fails when the checks take more than `reach` of the test clock.
    #[track_caller]
    fn settle_checks_within(&mut self, reach: Duration, now: Instant) -> Instant {
        let mut ticks = Ticks::new(now, reach, "the origin's listing was never read to the end");
        let active = crate::remote::ended_rows::EndedCheck::active;
        while self.fixture.core.remote.viewer.ended_rows.iter().any(active) {
            self.ssh.end();
            self.fixture.core.remote_tick(ticks.next());
            self.fixture.core.commit();
        }
        ticks.at()
    }
}

/// The session ended on its origin: the stream ended clean, its next launch found no such session, and the row's
/// pane held on the gone guard's line. The origin no longer lists the session, so the row closes and stops calling it.
#[test]
fn a_row_whose_session_is_gone_from_its_origin_closes_and_stops_calling_it() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    viewer.bridge_ends("exit 0");
    let now = Instant::now() + Duration::from_secs(2);
    viewer.fixture.core.remote_tick(now);
    assert_eq!(viewer.launches(), 2, "the backoff relaunches the bridge");
    *viewer.runner.list.lock().unwrap() = inventory(&[]);
    viewer.bridge_ends("exit 1");

    viewer.primary_ends_gone();
    let now = viewer.settle_checks(now);
    let launched = viewer.launches();
    viewer.fixture.core.remote_tick(now + Duration::from_secs(600));
    viewer
        .fixture
        .core
        .retry_remote_links_now(now + Duration::from_secs(600));

    assert_eq!(
        viewer.launches(),
        launched,
        "no bridge launches for a session the origin no longer has"
    );
    viewer.assert_ended();
}

/// Every pane held first and the stream ending later: the stream's end reads the origin again.
#[test]
fn a_stream_that_ends_after_every_pane_held_reads_the_origin_again() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    viewer.primary_ends_gone();
    let now = viewer.settle_checks(Instant::now());
    let reads = viewer.lists();
    assert!(reads >= 1, "a held row reads its origin");
    *viewer.runner.list.lock().unwrap() = inventory(&[]);

    viewer.bridge_ends("exit 0");
    let now = viewer.settle_checks(now);
    let launched = viewer.launches();
    viewer.fixture.core.remote_tick(now + Duration::from_secs(600));

    assert_eq!(viewer.lists(), reads + 1);
    assert_eq!(viewer.launches(), launched, "the stream stopped");
    viewer.assert_ended();
}

/// A row still connected when its origin's listing drops the session closes, as on the origin's `ended`.
#[test]
fn a_connected_row_whose_session_is_gone_closes() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({"context": "release prep"}));
    viewer.frame(json!({"kind": "presenter.granted"}));
    assert_eq!(viewer.node()["context"], "release prep");
    assert_eq!(viewer.node()["presentation"]["mode"], "presenter");
    *viewer.runner.list.lock().unwrap() = inventory(&[]);

    viewer.primary_ends_gone();
    viewer.settle_checks(Instant::now());

    viewer.assert_ended();
}

/// A local scratch shell does not keep a streaming row whose session is gone: the row ends as on `ended`, its scratch
/// with it.
#[test]
fn a_streaming_row_with_a_local_scratch_shell_closes_when_its_session_is_gone() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let scratch = Box::new(FakeSurface::new("scratch"));
    let store = viewer.fixture.store_mut().unwrap();
    store
        .session_mut(viewer.session)
        .unwrap()
        .scratch_surface
        .replace(scratch);
    *viewer.runner.list.lock().unwrap() = inventory(&[]);

    viewer.primary_ends_gone();
    viewer.settle_checks(Instant::now());

    viewer.assert_ended();
}

/// A stream end reads the origin once, as each later end reads it again.
#[test]
fn a_stream_end_reads_the_origin_once() {
    let mut viewer = viewer_with(false);
    viewer.primary_ends_gone();
    let now = viewer.settle_checks(Instant::now());
    let reads = viewer.lists();

    viewer.bridge_ends("exit 1");
    viewer.settle_checks(now);

    assert_eq!(viewer.lists(), reads + 1);
    assert!(viewer.fixture.core.remote.viewer.streams(viewer.session));
}

/// A pane attached again runs: a later stream end does not read the origin, whichever path attached it.
#[test]
fn a_reattached_pane_no_longer_counts_as_held() {
    let mut viewer = viewer_with(false);
    viewer.primary_ends_gone();
    viewer.settle_checks(Instant::now());
    let reads = viewer.lists();
    let pane = viewer.session().pane_identity;
    assert!(viewer.fixture.core.reattach_remote_pane(
        viewer.session,
        pane,
        crate::live::lead::LeadAttachment::new(false),
        true
    ));

    viewer.bridge_ends("exit 1");

    assert!(viewer.fixture.core.remote.viewer.ended_rows.is_empty());
    assert_eq!(viewer.lists(), reads);
}

/// "no such session" alone proves nothing: an origin whose app restarts lists the same sessions again, so a row
/// whose origin still lists the session, or does not answer, keeps retrying.
#[test]
fn a_row_whose_origin_still_lists_the_session_or_does_not_answer_keeps_retrying() {
    for list in [inventory(&[ORIGIN_SESSION]), no_answer(255)] {
        let mut viewer = viewer_with(false);
        *viewer.runner.list.lock().unwrap() = list;
        viewer.bridge_ends("exit 1");
        viewer.primary_ends_gone();
        let now = viewer.settle_checks(Instant::now());
        assert!(viewer.lists() >= 1);

        viewer.fixture.core.remote_tick(now + Duration::from_secs(600));

        assert_eq!(viewer.launches(), 2, "the stream still backs off and retries");
        assert!(viewer.fixture.core.remote.viewer.streams(viewer.session));
    }
}

/// A row whose other pane still runs stays, whatever its origin lists, and its stream keeps retrying.
#[test]
fn a_row_with_a_pane_still_running_stays() {
    let mut viewer = viewer_with(true);
    *viewer.runner.list.lock().unwrap() = inventory(&[]);
    viewer.primary_ends_gone();
    viewer.bridge_ends("exit 1");
    let now = viewer.settle_checks(Instant::now());

    assert!(viewer.has_row());
    viewer.fixture.core.remote_tick(now + Duration::from_secs(600));
    assert!(viewer.launches() >= 2, "the stream still retries");
}
