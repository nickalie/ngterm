//! Attached rows a launch puts back in the tree before their machine answers (upstream's `AppStoreAttachedRestoreTests`
//! and `ControlServerAttachedRestoreTests`), over a fake ssh runner and a fake bridge.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ngterm_host::fakes::FakeSurface;
use ngterm_proto::command::{LiveCmd, RecentCmd, SessionCmd};
use ngterm_proto::{Args, Command, ControlLiveEndpoint, Request};
use serde_json::{Value, json};
use uuid::Uuid;

use super::remote_follow_companions::{Launcher, PageHost};
use super::ssh_calls::SshCalls;
use super::viewer::{Transport, attach, inventory};
use super::{Fixture, answered_id, args, wire};
use crate::dispatch::Dispatched;
use crate::live::daemon_name;
use crate::live::lead::LeadNotice;
use crate::model::{AppStore, RemoteConnection, Session, SessionContent, SplitAxis, StatusPane};
use crate::persist::{
    AppSettings, RecentClosedState, RemotePaneSnapshot, RemoteSessionSnapshot, SessionSnapshot, Snapshot,
};
use crate::polls::{self, Ticks};
use crate::remote::tree::{RemoteCommandResult, RemoteCommandRunner};

const UNREACHABLE: &str = "ssh: connect to host studio port 22: Network is unreachable";

/// The session the machine makes when asked for one.
const CREATED: u128 = 5;

// MARK: - fakes

fn answered(value: &Value) -> RemoteCommandResult {
    RemoteCommandResult {
        status: 0,
        stdout: value.to_string(),
        stderr: String::new(),
    }
}

fn unreachable() -> RemoteCommandResult {
    RemoteCommandResult {
        status: 255,
        stdout: String::new(),
        stderr: UNREACHABLE.to_owned(),
    }
}

/// The machine's answer to each command; unreachable until a test sets one, and nothing returns before the test first
/// drives the ticks.
struct Studio {
    held: AtomicBool,
    /// A page asked for meanwhile returns only when a test clears this.
    page_held: AtomicBool,
    tree: Mutex<RemoteCommandResult>,
    list: Mutex<RemoteCommandResult>,
    page: Mutex<RemoteCommandResult>,
    /// The command lines, as the machine reads them.
    lines: Mutex<Vec<String>>,
}

impl RemoteCommandRunner for Studio {
    fn run(&self, argv: &[String], _deadline: Duration) -> RemoteCommandResult {
        let line = argv.last().cloned().unwrap_or_default();
        let line = crate::remote::viewer_run::readable(&line);
        let fixed = |value: Value| Mutex::new(answered(&value));
        let restore = fixed(
            json!({"ok": true, "result": {"restore": {"configured": "live", "requestedAtLaunch": "live",
            "active": "live", "restartRequired": false}}}),
        );
        let created = fixed(json!({"ok": true, "result": {"id": origin(CREATED)}}));
        let answer = match kind(&line) {
            "page-attach" => &self.page,
            "live list" => &self.list,
            "restore mode" => &restore,
            "session new" => &created,
            _ => &self.tree,
        };
        // what the machine answers is settled when it is asked
        let answer = answer.lock().unwrap().clone();
        let held = if kind(&line) == "page-attach" {
            &self.page_held
        } else {
            &self.held
        };
        self.lines.lock().unwrap().push(line);
        for _ in 0..polls::LIMIT {
            if !held.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(polls::EACH);
        }
        answer
    }
}

fn kind(line: &str) -> &'static str {
    if line.contains("page-attach") {
        "page-attach"
    } else if line.contains("--no-select") {
        "session new"
    } else if line.contains("restore") {
        "restore mode"
    } else if super::viewer::is_listing(line) {
        "live list"
    } else {
        "live tree"
    }
}

fn origin(number: u128) -> String {
    wire(Uuid::from_u128(number))
}

fn endpoint() -> ControlLiveEndpoint {
    serde_json::from_value(json!({"executable": "/ngterm-session", "socketDirectory": "/tmp/ngterm-live-x"})).unwrap()
}

/// A `live tree` answer listing each session as a number and a name.
fn tree(sessions: &[(u128, &str)]) -> Value {
    let sessions: Vec<Value> = sessions
        .iter()
        .map(|(number, name)| {
            json!({"id": origin(*number), "name": name, "windowID": "w", "windowName": "main", "workspaceID": "ws",
                "workspaceName": "work", "cwd": "/repo", "panes": [{"pane": "left", "daemon": daemon(*number)}]})
        })
        .collect();
    json!({"ok": true, "result": {"remote": {"endpoint": endpoint(), "presentation": 1, "sessions": sessions}}})
}

/// `tree`, from a machine whose ngterm moved since the rows were saved.
fn moved_tree(sessions: &[(u128, &str)]) -> Value {
    let mut moved = tree(sessions);
    moved["result"]["remote"]["endpoint"]["executable"] = json!("/v2/ngterm-session");
    moved
}

fn handover() -> Value {
    let page = json!({"page": Uuid::new_v4(), "token": "tok-1", "identity": "report.html",
        "source": {"file": {"path": "/srv/report.html", "grantRoot": "/srv"}}, "chromeless": false,
        "javascript": true, "navigation": false, "browse": false, "persistent": false, "follow": false});
    json!({"ok": true, "result": {"id": origin(9), "companionPage": page}})
}

// MARK: - saved rows

fn row_id(number: u128) -> Uuid {
    Uuid::from_u128(0x100 + number)
}

fn pane_id(number: u128) -> Uuid {
    Uuid::from_u128(0x200 + number)
}

fn daemon(number: u128) -> String {
    daemon_name(Uuid::from_u128(0x300 + number))
}

/// Studio's session `number`, shown as a terminal row named `name` after local row `after`.
fn terminal(number: u128, name: &str, workspace: Uuid, after: Uuid, order: usize) -> RemoteSessionSnapshot {
    RemoteSessionSnapshot {
        host: "studio".to_owned(),
        session_id: origin(number),
        name: name.to_owned(),
        workspace_id: workspace,
        after_session_id: Some(after),
        order,
        endpoint: Some(endpoint()),
        presentation_version: Some(1),
        row: Some(SessionSnapshot {
            pane_identity: Some(pane_id(number)),
            custom_name: Some(name.to_owned()),
            ..SessionSnapshot::new(row_id(number), "/home/u")
        }),
        panes: Some(vec![RemotePaneSnapshot {
            pane: pane_id(number),
            daemon: daemon(number),
        }]),
        ..RemoteSessionSnapshot::default()
    }
}

fn page(number: u128, name: &str, workspace: Uuid, after: Uuid, order: usize) -> RemoteSessionSnapshot {
    let mut saved = terminal(number, name, workspace, after, order);
    saved.page = Some(true);
    saved.panes = None;
    saved.presentation_version = None;
    row(&mut saved).pane_identity = None;
    saved
}

fn row(saved: &mut RemoteSessionSnapshot) -> &mut SessionSnapshot {
    saved.row.as_mut().unwrap()
}

fn under(mut saved: RemoteSessionSnapshot, parent: u128) -> RemoteSessionSnapshot {
    saved.parent_session_id = Some(origin(parent));
    row(&mut saved).parent_id = Some(row_id(parent));
    saved
}

/// A window restored with two local rows, the launch's reattach done once.
struct Launch {
    fixture: Fixture,
    studio: Arc<Studio>,
    ssh: SshCalls,
    transport: Rc<Transport>,
    /// The time the ticks run at.
    now: Instant,
    _config: tempfile::TempDir,
}

impl Launch {
    fn new(rows: impl FnOnce(Uuid, &[Uuid]) -> Vec<RemoteSessionSnapshot>) -> Self {
        Self::edited(rows, |_| {})
    }

    fn edited(
        rows: impl FnOnce(Uuid, &[Uuid]) -> Vec<RemoteSessionSnapshot>,
        edit: impl FnOnce(&mut Snapshot),
    ) -> Self {
        let before = Fixture::new(1);
        let mut snapshot = before.store().snapshot();
        snapshot.remote_sessions = Some(rows(before.workspace, &before.sessions));
        edit(&mut snapshot);
        // through the file, as a launch reads it
        Self::of(&serde_json::from_value(serde_json::to_value(&snapshot).unwrap()).unwrap())
    }

    fn of(snapshot: &Snapshot) -> Self {
        let config = tempfile::tempdir().unwrap();
        std::fs::write(config.path().join("remotes.conf"), "studio\n").unwrap();
        let mut fixture = Fixture::with_settings(
            0,
            AppSettings {
                config_directory: Some(config.path().to_string_lossy().into_owned()),
                ..AppSettings::default()
            },
        );
        let studio = Arc::new(Studio {
            held: AtomicBool::new(true),
            page_held: AtomicBool::new(false),
            tree: Mutex::new(unreachable()),
            list: Mutex::new(unreachable()),
            page: Mutex::new(unreachable()),
            lines: Mutex::default(),
        });
        let ssh = SshCalls::of(&mut fixture.core, studio.clone());
        fixture.store_mut().unwrap().restore(snapshot, true);
        fixture.core.arm_restored_leads();
        fixture.core.reattach_saved_remotes();
        // the order of a real launch: the frontend runs the streams and the pages only once its loop is up
        let transport = Rc::new(Transport::default());
        fixture.core.set_presentation_transport(transport.clone());
        fixture.core.set_html_host(Box::new(PageHost::default()));
        fixture.core.set_page_helper_launcher(Rc::new(Launcher::default()));
        fixture.core.remote_tick(Instant::now());
        fixture.core.commit();
        Self {
            fixture,
            studio,
            ssh,
            transport,
            now: Instant::now(),
            _config: config,
        }
    }

    /// Ends this run as a quit does and launches again.
    fn relaunch(&mut self) -> Self {
        self.fixture.core.refresh_saved_leads();
        let leads = self.fixture.core.library().saved_leads().clone();
        Self::of(&self.fixture.store().snapshot_with_leads(&leads))
    }

    fn store(&self) -> &AppStore {
        self.fixture.store()
    }

    fn session(&self, number: u128) -> &Session {
        self.store().session(row_id(number)).expect("the restored row")
    }

    fn rows(&self) -> Vec<Uuid> {
        self.store().sessions().map(Session::id).collect()
    }

    fn command(&self, number: u128) -> String {
        crate::remote::viewer_run::readable(self.session(number).launch.command.as_deref().unwrap())
    }

    fn runs(&self, kind: &str) -> usize {
        self.studio
            .lines
            .lock()
            .unwrap()
            .iter()
            .filter(|line| self::kind(line) == kind)
            .count()
    }

    fn drive(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        self.studio.held.store(false, Ordering::Relaxed);
        for _ in 0..400 {
            self.fixture.core.remote_tick(self.now);
            self.fixture.core.commit();
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("{what}: {:?}", self.studio.lines.lock().unwrap());
    }

    /// Ticks until the running check and the listing for the rows of an older build ended, one way or the other: a
    /// failure read after a test moved `now` sets a retry that `now` never reaches.
    fn settle(&mut self) {
        self.drive("the check ends", |launch| {
            let core = &launch.fixture.core;
            core.origin_checks_pending() != Some(true)
                && core.relaunch_pending() != Some(true)
                && launch.runs("live tree") > 0
        });
    }

    /// The machine answers from now on, and its next check is due.
    fn answers(&mut self, sessions: &[(u128, &str)], claimed: &[u128]) {
        self.settle();
        *self.studio.tree.lock().unwrap() = answered(&tree(sessions));
        let claimed: Vec<String> = claimed.iter().map(|number| origin(*number)).collect();
        let claimed: Vec<&str> = claimed.iter().map(String::as_str).collect();
        *self.studio.list.lock().unwrap() = inventory(&claimed);
        self.now += Duration::from_secs(120);
    }

    fn node(&mut self, number: u128) -> Value {
        let response = self.fixture.send(Command::Tree, None, Args::default());
        let tree = response.result.expect("a tree")["tree"].clone();
        tree["workspaces"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|workspace| workspace["sessions"].as_array().cloned().unwrap_or_default())
            .find(|node| node["id"] == json!(wire(row_id(number))))
            .expect("the restored row")
    }

    /// One frame on the stream of the first terminal row.
    fn frame(&mut self, mut frame: Value, rev: i64) {
        frame["gen"] = json!(5);
        frame["rev"] = json!(rev);
        let key = self.transport.0.borrow()[0].0.borrow().key.unwrap();
        self.fixture.core.viewer_line(key, &serde_json::to_vec(&frame).unwrap());
        self.fixture.core.commit();
    }

    /// The stream of the first terminal row connects to an origin that lists `kinds`.
    fn connect(&mut self, kinds: &[&str], snapshot: &Value) {
        let hello = json!({"version": 1, "kinds": kinds, "mode": "presenter"});
        self.frame(json!({"kind": "hello", "hello": hello}), 0);
        self.frame(json!({"kind": "snapshot", "snapshot": snapshot}), 1);
        // a clock that runs ahead ends the stream as a quiet one
        self.now = Instant::now();
    }

    /// The terminal of terminal row `number` runs its attach.
    fn start_pane(&mut self, number: u128) {
        let store = self.fixture.store_mut().unwrap();
        store
            .session_mut(row_id(number))
            .unwrap()
            .pane_slot_mut(StatusPane::Left)
            .replace(Box::new(FakeSurface::new(wire(pane_id(number)))));
    }

    /// The ssh of terminal row `number` ended for good and its terminal holds.
    fn end_pane(&mut self, number: u128) {
        self.start_pane(number);
        self.fixture.core.pane_held(row_id(number), &wire(pane_id(number)));
        self.fixture.core.commit();
    }

    /// The machine answers from now on from its new endpoint, and its next check is due.
    fn answers_moved(&mut self, sessions: &[(u128, &str)]) {
        let claimed: Vec<u128> = sessions.iter().map(|(number, _)| *number).collect();
        self.answers(sessions, &claimed);
        *self.studio.tree.lock().unwrap() = answered(&moved_tree(sessions));
    }

    /// The machine answers each listing from its new endpoint, but its next check is not due: only another reader of a
    /// listing can move the rows.
    fn lists_moved_to_others(&mut self, listed: &Value) {
        self.settle();
        *self.studio.tree.lock().unwrap() = answered(listed);
    }

    /// Picks `id` in the picker that opens next, once it is there.
    fn pick(&mut self, id: &str) {
        let window = self.fixture.window;
        self.drive("the picker opens", |launch| {
            let slot = launch.fixture.core.modal_slot(window);
            slot.is_some_and(|slot| slot.pending().is_some())
        });
        let slot = self.fixture.core.modal_slot(window).unwrap();
        let pick = slot.pending().unwrap().clone();
        let at = pick.items.iter().position(|item| item.id == id).unwrap();
        self.fixture
            .core
            .resolve_pick(window, &pick.id, pick.picked(at).unwrap());
        self.drive("the attach ends", |launch| {
            launch.fixture.core.remote.viewer.attach_flows.is_empty()
        });
    }

    fn rows_showing(&self, number: u128) -> Vec<Uuid> {
        let shown = |row: &&Session| row.remote_session_id() == Some(origin(number).as_str());
        self.store().sessions().filter(shown).map(Session::id).collect()
    }

    fn settled(&mut self) {
        self.drive("the machine answers", |launch| {
            launch.fixture.core.origin_checks_pending().is_none()
        });
    }

    /// Ticks until the machine was asked what each pane that ended means.
    #[track_caller]
    fn ends_settled(&mut self) {
        let mut ticks = Ticks::new(
            self.now,
            Duration::from_secs(60),
            "the machine's live sessions were never read to the end",
        );
        while !self.fixture.core.remote.viewer.ended_rows.is_empty() {
            self.ssh.end();
            self.now = ticks.next();
            self.fixture.core.remote_tick(self.now);
            self.fixture.core.commit();
        }
    }

    /// The attach of each pane asked to attach again since the last call.
    fn attached_again(&mut self) -> Vec<String> {
        let replacements = self.fixture.core.take_pane_replacements();
        replacements
            .iter()
            .map(|replacement| crate::remote::viewer_run::readable(&replacement.command))
            .collect()
    }

    fn notice(&self, number: u128) -> Option<String> {
        self.fixture
            .core
            .pane_notice(&wire(pane_id(number)), self.now)
            .map(|notice| notice.title())
    }

    fn failure(&self, number: u128) -> Option<&str> {
        match &self.session(number).remote_presentation().unwrap().connection {
            RemoteConnection::Failed(reason) => Some(reason),
            _ => None,
        }
    }

    fn shows_page(&self, number: u128) -> bool {
        self.session(number).overlay.page().is_some()
    }
}

// MARK: - the tree, before any answer

#[test]
fn every_attached_row_is_back_in_its_place_under_its_id_before_the_machine_answers() {
    let mut locals = Vec::new();
    let mut launch = Launch::edited(
        |workspace, rows| {
            locals = rows.to_vec();
            vec![
                terminal(1, "one", workspace, rows[0], 0),
                under(terminal(3, "logs", workspace, rows[0], 1), 1),
                under(page(4, "report", workspace, rows[0], 2), 1),
                terminal(2, "two", workspace, rows[1], 0),
            ]
        },
        |snapshot| {
            snapshot.selected_session_id = Some(row_id(2));
            snapshot.session_recency = Some(vec![row_id(2), row_id(1)]);
        },
    );
    assert_eq!(
        launch.rows(),
        [locals[0], row_id(1), row_id(3), row_id(4), locals[1], row_id(2)]
    );
    assert_eq!(
        launch.fixture.selected(),
        Some(row_id(2)),
        "an attached row stays selected"
    );
    assert_eq!(launch.session(3).parent_id(), Some(row_id(1)));
    assert_eq!(launch.session(4).parent_id(), Some(row_id(1)));
    for number in [1, 2, 3, 4] {
        let node = launch.node(number);
        assert_eq!(node["remoteHost"], "studio");
        assert_eq!(node["presentation"]["state"], "connecting", "{node}");
    }
    assert_eq!(launch.node(1)["name"], "one");
    assert!(launch.command(1).contains(&daemon(1)));
    let streams = launch.transport.0.borrow().len();
    assert_eq!(
        streams, 3,
        "a stream for each terminal row, none for a page without its page"
    );
}

#[test]
fn a_restored_row_keeps_its_view() {
    let mut saved = Vec::new();
    let launch = Launch::edited(
        |workspace, rows| {
            let mut one = terminal(1, "one", workspace, rows[0], 0);
            one.local_name = Some("mine".to_owned());
            let view = row(&mut one);
            view.custom_name = Some("mine".to_owned());
            view.split_pane_identity = Some(pane_id(50));
            view.has_split = Some(true);
            view.is_split = Some(true);
            view.split_focused = Some(true);
            view.split_axis = Some(SplitAxis::TopBottom);
            view.split_ratio = Some(0.3);
            view.font_size = Some(17.0);
            view.flagged = Some(true);
            view.context = Some("release".to_owned());
            view.collapsed = Some(true);
            one.panes.as_mut().unwrap().push(RemotePaneSnapshot {
                pane: pane_id(50),
                daemon: daemon(50),
            });
            saved = vec![one.clone()];
            vec![one]
        },
        |snapshot| snapshot.flagged_order = Some(vec![row_id(1)]),
    );
    let session = launch.session(1);
    assert_eq!(session.display_name(), "mine");
    assert!(session.split.exists && session.split.shown && session.split.focused);
    assert_eq!(session.split.axis, SplitAxis::TopBottom);
    assert_eq!(session.split.ratio, Some(0.3));
    assert_eq!(session.font_size, Some(17.0));
    assert!(session.flagged && !session.companion.expanded);
    assert_eq!(session.context.as_deref(), Some("release"));
    let split = crate::remote::viewer_run::readable(session.split_launch.command.as_deref().unwrap());
    assert!(split.contains(&daemon(50)), "{split}");
    let snapshot = launch.store().snapshot();
    assert_eq!(
        snapshot.remote_sessions,
        Some(saved),
        "a quit now writes the row as it was"
    );
    assert_eq!(snapshot.flagged_order, Some(vec![row_id(1)]));
}

/// Studio's unnamed session 1, saved in `cwd`.
fn unnamed_in(cwd: &str, workspace: Uuid, after: Uuid) -> RemoteSessionSnapshot {
    let mut saved = terminal(1, "", workspace, after, 0);
    row(&mut saved).custom_name = None;
    row(&mut saved).cwd = cwd.to_owned();
    saved
}

#[test]
fn a_restored_row_keeps_the_origins_directory_on_each_launch() {
    let mut launch = Launch::new(|workspace, rows| vec![unnamed_in("/far/agterm", workspace, rows[0])]);
    assert_eq!(launch.session(1).effective_cwd(), "/far/agterm");
    assert_eq!(launch.session(1).display_name(), "agterm");
    let store = launch.fixture.store_mut().unwrap();
    store.session_mut(row_id(1)).unwrap().set_current_cwd("/far/moved");
    assert_eq!(launch.relaunch().session(1).effective_cwd(), "/far/moved");
}

/// Upstream's `anOriginCheckRepairsARowSavedWithThisMacsHome`.
#[test]
fn an_origin_check_repairs_a_row_saved_with_this_machines_home() {
    let mut launch = Launch::new(|workspace, rows| vec![unnamed_in("/home/u", workspace, rows[0])]);
    assert_eq!(launch.session(1).display_name(), "u");
    launch.answers(&[(1, "")], &[]);
    launch.drive("the machine answers", |launch| {
        launch.fixture.core.origin_checks_pending().is_none()
    });
    assert_eq!(launch.session(1).effective_cwd(), "/repo");
    assert_eq!(launch.session(1).display_name(), "repo");
    assert_eq!(launch.relaunch().session(1).effective_cwd(), "/repo");
}

/// The line that asks studio for a copy of row `number`.
fn duplicate_line(launch: &mut Launch, number: u128) -> String {
    let request = Request {
        target: Some(wire(row_id(number))),
        ..Request::new(Command::Session(SessionCmd::Duplicate))
    };
    let _pending = launch.fixture.core.begin(&request);
    launch.drive("the machine is asked for the copy", |launch| {
        launch.runs("session new") == 1
    });
    let lines = launch.studio.lines.lock().unwrap();
    lines.iter().find(|line| kind(line) == "session new").unwrap().clone()
}

#[test]
fn a_duplicate_never_sends_this_machines_home_that_an_older_build_saved() {
    let saved_with_home = |workspace, rows: &[Uuid]| vec![unnamed_in("/home/u", workspace, rows[0])];
    let mut unanswered = Launch::new(saved_with_home);
    let line = duplicate_line(&mut unanswered, 1);
    assert!(!line.contains("--cwd"), "{line}");

    let mut answered = Launch::new(saved_with_home);
    answered.answers(&[(1, "")], &[]);
    answered.settled();
    let line = duplicate_line(&mut answered, 1);
    assert!(line.contains("--cwd=/repo"), "{line}");
}

#[test]
fn a_duplicate_of_a_page_row_never_sends_this_machines_home() {
    let mut launch = page_launch();
    *launch.studio.page.lock().unwrap() = answered(&handover());
    launch.answers(&[(9, "report")], &[]);
    launch.drive("the page shows", |launch| launch.shows_page(9));
    let line = duplicate_line(&mut launch, 9);
    assert!(!line.contains("--cwd"), "{line}");
}

#[test]
fn a_duplicate_before_the_origin_answers_starts_in_the_saved_origin_directory() {
    let mut launch = Launch::new(|workspace, rows| vec![unnamed_in("/far/agterm", workspace, rows[0])]);
    let line = duplicate_line(&mut launch, 1);
    assert!(line.contains("--cwd=/far/agterm"), "{line}");
}

#[test]
fn an_origin_check_leaves_the_directory_a_pane_reported() {
    let mut launch = Launch::new(|workspace, rows| vec![unnamed_in("/home/u", workspace, rows[0])]);
    let store = launch.fixture.store_mut().unwrap();
    store.session_mut(row_id(1)).unwrap().set_current_cwd("/reported");
    launch.answers(&[(1, "")], &[]);
    launch.drive("the machine answers", |launch| {
        launch.fixture.core.origin_checks_pending().is_none()
    });
    assert_eq!(launch.session(1).effective_cwd(), "/reported");
}

#[test]
fn a_split_the_binding_does_not_name_is_dropped() {
    let launch = Launch::new(|workspace, rows| {
        let mut one = terminal(1, "one", workspace, rows[0], 0);
        let view = row(&mut one);
        view.split_pane_identity = Some(pane_id(50));
        view.has_split = Some(true);
        view.is_split = Some(true);
        vec![one]
    });
    let session = launch.session(1);
    assert!(!session.split.exists && !session.split.shown);
    assert!(session.split_launch.command.is_none());
}

#[test]
fn a_row_saved_ended_does_not_come_back_and_its_companion_goes_to_the_top_level() {
    let launch = Launch::new(|workspace, rows| {
        let mut one = terminal(1, "one", workspace, rows[0], 0);
        row(&mut one).ended = Some(true);
        vec![one, under(terminal(3, "logs", workspace, rows[0], 1), 1)]
    });
    assert!(launch.store().session(row_id(1)).is_none());
    assert_eq!(launch.session(3).parent_id(), None);
}

#[test]
fn a_restored_row_attaches_without_a_claim_and_takes_its_saved_lead_back_on_each_launch() {
    let mut launch = Launch::new(|workspace, rows| {
        let mut one = terminal(1, "one", workspace, rows[0], 0);
        one.leads = Some(BTreeMap::from([(daemon(1), "lead-1".to_owned())]));
        vec![one, terminal(2, "two", workspace, rows[0], 1)]
    });
    for _ in 0..2 {
        let command = launch.command(1);
        assert!(command.contains("NGTERM_LIVE_MANAGED_RECLAIM=lead-1"), "{command}");
        assert!(!command.contains("NGTERM_LIVE_MANAGED_CLAIM"), "{command}");
        assert!(!launch.command(2).contains("NGTERM_LIVE_MANAGED_RECLAIM"));
        // the next quit comes before the machine answered
        launch = launch.relaunch();
    }
}

#[test]
fn a_second_relaunch_before_an_answer_shows_the_same_rows() {
    let mut launch = Launch::edited(
        |workspace, rows| {
            vec![
                terminal(1, "one", workspace, rows[0], 0),
                page(9, "report", workspace, rows[0], 1),
            ]
        },
        |snapshot| snapshot.selected_session_id = Some(row_id(9)),
    );
    launch.settle();
    let before = launch.rows();
    let next = launch.relaunch();
    assert_eq!(next.rows(), before);
    assert_eq!(next.fixture.selected(), Some(row_id(9)));
    assert_eq!(next.session(9).content(), SessionContent::Page);
}

#[test]
fn closing_a_row_that_still_connects_forgets_it() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.settle();
    launch.fixture.store_mut().unwrap().close_session(row_id(1));
    launch.fixture.core.commit();
    launch.fixture.core.remote_tick(launch.now);
    assert_eq!(launch.store().snapshot().remote_sessions, None);
    assert_eq!(
        launch.fixture.core.origin_checks_pending(),
        None,
        "nothing is left to check"
    );
}

#[test]
fn a_restored_row_closed_and_brought_back_by_undo_is_still_checked() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.settle();
    assert!(launch.fixture.store_mut().unwrap().soft_close_session(row_id(1)));
    launch.fixture.core.commit();
    launch.fixture.core.remote_tick(launch.now);
    assert_eq!(launch.fixture.core.origin_checks_pending(), None);
    assert!(launch.fixture.store_mut().unwrap().undo_pending_close(None));
    launch.fixture.core.commit();
    launch.answers(&[], &[]);
    launch.drive("the gone row closes", |launch| {
        launch.store().session(row_id(1)).is_none()
    });
}

#[test]
fn a_host_ssh_cannot_be_given_keeps_its_row_and_starts_no_local_shell() {
    let mut launch = Launch::new(|workspace, rows| {
        let mut one = terminal(1, "one", workspace, rows[0], 0);
        one.host = "-bad".to_owned();
        vec![one]
    });
    assert_eq!(
        launch.session(1).launch.command.as_deref(),
        Some(crate::remote::ssh::ended_command("-bad").as_str())
    );
    assert_eq!(launch.node(1)["presentation"]["error"], "an invalid host");
    assert_eq!(launch.fixture.core.origin_checks_pending(), None);
    assert_eq!(launch.runs("live tree"), 0);
}

#[test]
fn a_saved_row_with_a_bad_pane_or_endpoint_starts_no_local_shell_and_the_next_row_attaches() {
    let launch = Launch::new(|workspace, rows| {
        let mut pane = terminal(1, "one", workspace, rows[0], 0);
        pane.panes.as_mut().unwrap()[0].daemon = "x; sh".to_owned();
        let mut path = terminal(2, "two", workspace, rows[0], 1);
        path.endpoint.as_mut().unwrap().executable = "/ngterm\u{1b}-session".to_owned();
        vec![pane, path, terminal(3, "three", workspace, rows[0], 2)]
    });
    for bad in [1, 2] {
        assert_eq!(
            launch.session(bad).launch.command.as_deref(),
            Some(crate::remote::ssh::ended_command("studio").as_str())
        );
    }
    assert!(launch.command(3).contains(&daemon(3)));
}

// MARK: - the machine's answer

#[test]
fn a_machine_is_asked_once_for_all_its_rows_and_a_listed_row_is_left_to_attach() {
    let mut launch = Launch::new(|workspace, rows| {
        vec![
            terminal(1, "one", workspace, rows[0], 0),
            terminal(2, "two", workspace, rows[0], 1),
        ]
    });
    launch.settle();
    let (rows, command) = (launch.rows(), launch.command(1));
    launch.answers(&[(1, "release"), (2, "two")], &[]);
    launch.drive("the machine answers", |launch| {
        launch.fixture.core.origin_checks_pending().is_none()
    });
    assert_eq!(launch.rows(), rows);
    assert_eq!(launch.command(1), command, "its attach is not started again");
    assert_eq!(launch.runs("live tree"), 2, "one listing, and its retry");
    assert_eq!(launch.runs("live list"), 0);
    assert_eq!(launch.session(1).display_name(), "release", "the name it has there now");
}

#[test]
fn a_session_the_tree_leaves_out_is_kept_while_the_machine_still_claims_it() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.answers(&[], &[1]);
    launch.drive("the machine answers", |launch| {
        launch.fixture.core.origin_checks_pending().is_none()
    });
    assert_eq!(launch.session(1).display_name(), "one");
    assert_eq!(launch.runs("live list"), 1);
}

#[test]
fn a_claimed_session_the_tree_leaves_out_attaches_again_on_the_machines_new_endpoint() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.end_pane(1);
    launch.answers_moved(&[]);
    *launch.studio.list.lock().unwrap() = inventory(&[&origin(1)]);
    launch.settled();
    let attaches = launch.attached_again();
    assert_eq!(attaches.len(), 1);
    assert!(attaches[0].contains("/v2/ngterm-session"), "{attaches:?}");
    assert_eq!(launch.notice(1), None);
    let saved = launch.store().snapshot().remote_sessions.unwrap();
    assert_eq!(saved[0].endpoint.as_ref().unwrap().executable, "/v2/ngterm-session");
}

#[test]
fn an_incomplete_or_missing_inventory_ends_nothing() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.answers(&[], &[]);
    *launch.studio.list.lock().unwrap() = unreachable();
    launch.settle();
    assert_eq!(
        launch.fixture.core.origin_checks_pending(),
        Some(false),
        "it is asked again"
    );
    assert!(launch.store().session(row_id(1)).is_some());

    let mut partial: Value = serde_json::from_str(&inventory(&[]).stdout).unwrap();
    partial["result"]["live"]["inventoryComplete"] = json!(false);
    launch.answers(&[], &[]);
    *launch.studio.list.lock().unwrap() = answered(&partial);
    launch.drive("the machine answers", |launch| {
        launch.fixture.core.origin_checks_pending().is_none()
    });
    assert!(launch.store().session(row_id(1)).is_some());
}

#[test]
fn a_session_gone_from_its_machine_closes_its_row_and_leaves_its_companion_and_no_recent_entry() {
    let mut launch = Launch::new(|workspace, rows| {
        vec![
            terminal(1, "one", workspace, rows[0], 0),
            under(terminal(3, "logs", workspace, rows[0], 1), 1),
        ]
    });
    launch.answers(&[(3, "logs")], &[3]);
    launch.drive("the gone row closes", |launch| {
        launch.store().session(row_id(1)).is_none()
    });
    assert_eq!(launch.session(3).parent_id(), None);
    let recent = launch
        .fixture
        .send(Command::Recent(RecentCmd::List), None, Args::default());
    assert!(recent.ok, "{recent:?}");
    assert!(
        !serde_json::to_string(&recent).unwrap().contains("\"one\""),
        "{recent:?}"
    );
    assert!(
        launch.transport.0.borrow()[0].0.borrow().stopped,
        "its stream ends with it"
    );
}

#[test]
fn a_pane_that_ended_shows_its_notice_only_once_the_machine_still_has_the_session() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.end_pane(1);
    assert_eq!(launch.notice(1), None, "the machine is asked");
    launch.settle();
    assert_eq!(launch.notice(1).as_deref(), Some("Connection to studio lost"));
    let token = wire(pane_id(1));
    assert!(!launch.fixture.core.held_exit_closes(&token), "the pane may still run");
    let asked = launch.runs("live tree");
    assert_eq!(launch.node(1)["surfaces"][0]["reconnect"], json!({"failures": 1}));
    assert!(launch.fixture.core.retry_pane_reconnect(&token));
    assert_eq!(launch.node(1)["surfaces"][0]["reconnect"], json!({"failures": 0}));
    launch.now = Instant::now();
    launch.drive("a key asks the machine again", |launch| {
        launch.runs("live tree") > asked
    });
    launch.answers(&[(1, "one")], &[1]);
    launch.settled();
    launch.ends_settled();
    assert!(launch.fixture.core.held_exit_closes(&token));
    assert_eq!(launch.notice(1).as_deref(), Some("one on studio ended"));
}

#[test]
fn a_waiting_panes_count_grows_once_per_failed_check_and_a_wake_starts_it_over() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.end_pane(1);
    launch.settle();
    for _ in 0..5 {
        launch.fixture.core.remote_tick(launch.now);
    }
    assert_eq!(
        launch.node(1)["surfaces"][0]["reconnect"],
        json!({"failures": 1}),
        "ticks in the backoff ask nothing"
    );
    let asked = launch.runs("live tree");
    launch.now += Duration::from_secs(600);
    launch.drive("the machine is asked again", |launch| launch.runs("live tree") > asked);
    launch.settle();
    assert_eq!(launch.node(1)["surfaces"][0]["reconnect"], json!({"failures": 2}));

    launch.fixture.core.retry_remote_links_now(Instant::now());
    assert_eq!(launch.node(1)["surfaces"][0]["reconnect"], json!({"failures": 0}));
}

#[test]
fn a_pane_that_ends_while_the_machine_check_backs_off_waits_from_a_count_of_one() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.settle();
    let asked = launch.runs("live tree");
    launch.now += Duration::from_secs(600);
    launch.drive("the machine is asked again", |launch| launch.runs("live tree") > asked);
    launch.settle();

    launch.end_pane(1);
    for _ in 0..5 {
        launch.fixture.core.remote_tick(launch.now);
    }
    assert_eq!(
        launch.node(1)["surfaces"][0].get("reconnect"),
        None,
        "the pane settles until a check fails"
    );
    let asked = launch.runs("live tree");
    launch.now += Duration::from_secs(600);
    launch.drive("the machine is asked again", |launch| launch.runs("live tree") > asked);
    launch.settle();
    assert_eq!(launch.node(1)["surfaces"][0]["reconnect"], json!({"failures": 1}));
}

#[test]
fn a_waiting_pane_whose_rows_stream_is_back_asks_the_machine_again() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.end_pane(1);
    launch.settle();
    assert_eq!(launch.node(1)["surfaces"][0]["reconnect"], json!({"failures": 1}));
    let asked = launch.runs("live tree");

    launch.connect(&["status"], &json!({}));

    assert_eq!(launch.node(1)["surfaces"][0]["reconnect"], json!({"failures": 0}));
    launch.drive("the stream's return asks the machine again", |launch| {
        launch.runs("live tree") > asked
    });
}

/// The origin is an agterm, which sends no automatic name.
#[test]
fn a_name_cleared_on_the_origin_goes_from_a_restored_row_that_was_also_listed_under_it() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.answers(&[(1, "api")], &[1]);
    launch.connect(&["name"], &json!({"name": "api"}));
    launch.settled();
    assert_eq!(launch.session(1).display_name(), "api");

    launch.frame(json!({"kind": "name", "name": ""}), 2);
    assert_eq!(launch.session(1).custom_name, None, "automatic naming");
}

#[test]
fn a_listing_read_before_the_name_changed_does_not_bring_the_old_name_back() {
    let old = &[(1, "old")];
    let launch = |kinds: &[&str]| {
        let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
        launch.answers(old, &[1]);
        launch.connect(kinds, &json!({"name": "old"}));
        launch
    };

    for (accepted, shown) in [
        (json!({"id": 1, "name": "api"}), "api"),
        (json!({"id": 1, "name": "", "automaticName": "repo"}), "repo"),
    ] {
        let mut renamed = launch(&["name"]);
        renamed.frame(json!({"kind": "presenter.granted"}), 2);
        let request = Request {
            cmd: Command::Session(SessionCmd::Rename),
            target: Some(wire(row_id(1))),
            args: Some(args(|a| a.name = accepted["name"].as_str().map(str::to_owned))),
        };
        assert!(matches!(
            renamed.fixture.core.begin(&request),
            Dispatched::Pending { .. }
        ));
        renamed.frame(json!({"kind": "rename.result", "rename": accepted}), 3);
        renamed.settled();
        assert_eq!(renamed.session(1).display_name(), shown);
    }

    let mut older_origin = launch(&["status"]);
    older_origin.frame(json!({"kind": "name", "name": "api"}), 2);
    older_origin.settled();
    assert_eq!(older_origin.session(1).display_name(), "api");
}

/// An agterm gives no automatic name on the stream, so only its listing has it.
#[test]
fn a_listing_names_a_restored_row_whose_stream_gives_no_name() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.answers(&[(1, "repo")], &[1]);
    launch.connect(&["name"], &json!({"name": ""}));
    assert_eq!(launch.session(1).display_name(), "one", "the saved name until then");
    launch.settled();
    assert_eq!(launch.session(1).display_name(), "repo");
}

#[test]
fn a_pane_that_ended_on_the_machines_old_endpoint_attaches_again_on_the_one_it_lists() {
    let mut launch = Launch::new(|workspace, rows| {
        let mut one = terminal(1, "one", workspace, rows[0], 0);
        one.leads = Some(BTreeMap::from([(daemon(1), "lead-1".to_owned())]));
        vec![one]
    });
    launch.end_pane(1);
    assert!(
        launch
            .relaunch()
            .command(1)
            .contains("NGTERM_LIVE_MANAGED_RECLAIM=lead-1"),
        "a quit before the answer keeps the lead"
    );
    launch.answers_moved(&[(1, "one")]);
    launch.settled();
    let attaches = launch.attached_again();
    assert_eq!(attaches.len(), 1);
    assert!(attaches[0].contains("/v2/ngterm-session"), "{attaches:?}");
    assert!(
        attaches[0].contains("NGTERM_LIVE_MANAGED_RECLAIM=lead-1"),
        "{attaches:?}"
    );
    assert_eq!(launch.notice(1), None);
    let saved = launch.store().snapshot().remote_sessions.unwrap();
    assert_eq!(saved[0].endpoint.as_ref().unwrap().executable, "/v2/ngterm-session");
}

#[test]
fn a_pane_still_attaching_on_the_old_endpoint_attaches_again_once_on_the_new_one() {
    let mut launch = Launch::new(|workspace, rows| {
        let mut one = terminal(1, "one", workspace, rows[0], 0);
        one.leads = Some(BTreeMap::from([(daemon(1), "lead-1".to_owned())]));
        vec![one]
    });
    launch.start_pane(1);
    launch.answers_moved(&[]);
    *launch.studio.list.lock().unwrap() = unreachable();
    launch.drive("the live sessions get no answer", |launch| {
        launch.runs("live list") == 1 && launch.fixture.core.origin_checks_pending() == Some(false)
    });
    let attaches = launch.attached_again();
    assert_eq!(attaches.len(), 1, "the row moved, though it still waits");
    assert!(attaches[0].contains("/v2/ngterm-session"), "{attaches:?}");
    assert!(
        attaches[0].contains("NGTERM_LIVE_MANAGED_RECLAIM=lead-1"),
        "{attaches:?}"
    );

    launch.end_pane(1);
    assert_eq!(launch.notice(1), None, "the machine has not said");
    assert!(
        launch
            .relaunch()
            .command(1)
            .contains("NGTERM_LIVE_MANAGED_RECLAIM=lead-1"),
        "a quit now keeps the lead"
    );
    launch.answers_moved(&[(1, "one")]);
    launch.settled();
    launch.ends_settled();
    assert_eq!(launch.attached_again(), Vec::<String>::new());
    assert_eq!(launch.notice(1).as_deref(), Some("one on studio ended"));
}

#[test]
fn a_pane_that_got_through_on_the_old_endpoint_is_left_alone() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.start_pane(1);
    let nonce = launch.fixture.core.live.leads.nonce(pane_id(1)).unwrap().to_owned();
    let leader = LeadNotice::parse(&format!("{}{nonce}:leader:1", LeadNotice::PREFIX)).unwrap();
    launch.fixture.core.lead_reported(row_id(1), &wire(pane_id(1)), &leader);
    launch.answers_moved(&[(1, "one")]);
    launch.settled();
    launch.end_pane(1);
    launch.ends_settled();
    assert_eq!(launch.attached_again(), Vec::<String>::new());
    assert_eq!(launch.notice(1).as_deref(), Some("one on studio ended"));
}

#[test]
fn a_pane_not_started_when_the_machine_lists_a_new_endpoint_starts_on_that_one() {
    let mut launch = Launch::new(|workspace, rows| {
        let mut one = terminal(1, "one", workspace, rows[0], 0);
        let view = row(&mut one);
        view.split_pane_identity = Some(pane_id(50));
        view.has_split = Some(true);
        view.is_split = Some(false);
        one.panes.as_mut().unwrap().push(RemotePaneSnapshot {
            pane: pane_id(50),
            daemon: daemon(50),
        });
        one.leads = Some(BTreeMap::from([(daemon(50), "lead-50".to_owned())]));
        vec![one]
    });
    launch.start_pane(1);
    launch.answers_moved(&[(1, "one")]);
    launch.settled();
    let split = launch.session(1).split_launch.command.as_deref().unwrap();
    let split = crate::remote::viewer_run::readable(split);
    assert!(split.contains("/v2/ngterm-session"), "{split}");
    assert!(split.contains(&daemon(50)), "{split}");
    assert!(split.contains("NGTERM_LIVE_MANAGED_RECLAIM=lead-50"), "{split}");
}

#[test]
fn every_attach_uses_the_row_that_still_connects_when_the_endpoint_changed() {
    type Attach = fn(&mut Launch);
    let paths: [(&str, Attach); 5] = [
        ("live attach", |launch| {
            let reply = attach(&mut launch.fixture.core, Some("studio"), Some(&origin(1)));
            assert_eq!(answered_id(&reply), Some(row_id(1)), "{reply:?}");
        }),
        ("live attach --group", |launch| {
            let host = args(|args| args.host = Some("studio".to_owned()));
            let reply = launch
                .fixture
                .send(Command::Live(LiveCmd::AttachGroup), Some(&origin(1)), host);
            assert_eq!(answered_id(&reply), Some(row_id(1)), "{reply:?}");
        }),
        ("the picker", |launch| {
            launch.fixture.core.attach_remote(launch.fixture.window);
            launch.pick(&origin(1));
        }),
        ("Attach All", |launch| {
            launch.fixture.core.attach_remote(launch.fixture.window);
            launch.pick("attach-all");
        }),
        ("Open Recent", |launch| {
            let entry = wire(Uuid::from_u128(0x400));
            let item = json!({"id": entry, "closedAt": 1.0, "host": "studio", "originSessionID": origin(1),
                "name": "one", "placement": {"workspaceID": wire(launch.fixture.workspace), "workspaceName": "work",
                "workspaceIndex": 0, "sessionIndex": 0}});
            let items = vec![serde_json::from_value(item).unwrap()];
            let library = launch.fixture.core.library_mut();
            library.set_recent_closed_state(RecentClosedState::with_remote(Vec::new(), items));
            let reply = launch
                .fixture
                .send(Command::Recent(RecentCmd::Open), Some(&entry), Args::default());
            assert!(reply.ok, "{reply:?}");
        }),
    ];
    for (path, attach_by) in paths {
        let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
        launch.end_pane(1);
        launch.lists_moved_to_others(&moved_tree(&[(1, "one")]));
        let before = launch.rows();
        attach_by(&mut launch);
        launch.fixture.core.commit();
        assert_eq!(launch.rows(), before, "{path}");
        assert_eq!(launch.attached_again().len(), 1, "{path}: its ended pane is back");
        assert_eq!(launch.store().snapshot().remote_sessions.unwrap().len(), 1, "{path}");
    }
}

#[test]
fn a_row_an_older_build_saved_of_a_session_shown_already_adds_no_second_row_when_the_endpoint_changed() {
    let mut launch = Launch::new(|workspace, rows| {
        let mut older = terminal(1, "one", workspace, rows[0], 1);
        older.row = None;
        vec![terminal(1, "one", workspace, rows[0], 0), older]
    });
    launch.answers_moved(&[(1, "one")]);
    launch.drive("both saved entries are settled", |launch| {
        launch.fixture.core.origin_checks_pending().is_none() && launch.store().saved_remote_rows().is_empty()
    });
    assert_eq!(launch.rows_showing(1), [row_id(1)]);
}

#[test]
fn a_followed_companion_attaches_after_its_parents_row_moved_to_the_new_endpoint() {
    let mut launch = Launch::new(|workspace, rows| {
        let mut one = terminal(1, "one", workspace, rows[0], 0);
        one.companions_baselined = Some(true);
        vec![one]
    });
    let mut listed = moved_tree(&[(1, "one"), (2, "logs")]);
    listed["result"]["remote"]["sessions"][1]["parent"] = json!(origin(1));
    launch.lists_moved_to_others(&listed);
    let key = launch.transport.0.borrow()[0].0.borrow().key.unwrap();
    for frame in [
        json!({"kind": "hello", "gen": 5, "rev": 0,
            "hello": {"version": 1, "kinds": ["status", "companions"], "mode": "presenter"}}),
        json!({"kind": "snapshot", "gen": 5, "rev": 1,
            "snapshot": {"companions": {"members": [{"id": origin(2), "kind": "terminal"}]}}}),
    ] {
        let line = serde_json::to_vec(&frame).unwrap();
        launch.fixture.core.viewer_line(key, &line);
        launch.fixture.core.commit();
    }
    launch.drive("the follower ends", |launch| {
        launch.fixture.core.remote.viewer.follows.is_idle()
    });
    let added = launch.rows_showing(2);
    assert_eq!(added.len(), 1);
    assert_eq!(launch.store().session(added[0]).unwrap().parent_id(), Some(row_id(1)));
}

#[test]
fn a_companion_attached_by_hand_finds_its_parents_row_that_still_waits_when_the_endpoint_changed() {
    for page_parent in [false, true] {
        let mut launch = Launch::new(|workspace, rows| {
            let parent = if page_parent { page } else { terminal };
            vec![parent(1, "one", workspace, rows[0], 0)]
        });
        launch.answers(&[(1, "one")], &[]);
        let mut listed = moved_tree(&[(1, "one"), (2, "logs")]);
        listed["result"]["remote"]["sessions"][1]["parent"] = json!(origin(1));
        *launch.studio.tree.lock().unwrap() = answered(&listed);
        let reply = attach(&mut launch.fixture.core, Some("studio"), Some(&origin(2)));
        launch.fixture.core.commit();
        let added = answered_id(&reply).expect("a row");
        assert_eq!(
            launch.store().session(added).unwrap().parent_id(),
            Some(row_id(1)),
            "{reply:?}"
        );
    }
}

#[test]
fn the_listing_of_a_session_just_created_moves_the_rows_that_wait_to_the_new_endpoint() {
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.end_pane(1);
    launch.lists_moved_to_others(&moved_tree(&[(1, "one"), (CREATED, "fresh")]));
    let window = launch.fixture.window;
    assert!(launch.fixture.core.begin_new_remote_session(window, row_id(1)));
    launch.drive("the new session attaches", |launch| {
        launch.rows_showing(CREATED).len() == 1
    });
    let again = launch.attached_again();
    assert_eq!(again.len(), 1, "the ended pane of the waiting row is back: {again:?}");
    assert!(again[0].contains("/v2/ngterm-session"), "{again:?}");
}

#[test]
fn a_row_id_saved_in_two_windows_does_not_keep_the_check_running() {
    for saved in [terminal, page] {
        let mut launch = Launch::new(|workspace, rows| vec![saved(9, "nine", workspace, rows[0], 0)]);
        let copy = launch.store().snapshot();
        let library = launch.fixture.core.library_mut();
        let second = library.new_window(None);
        library.store_mut(second).unwrap().restore(&copy, true);
        launch.fixture.core.reattach_saved_remotes();
        *launch.studio.page.lock().unwrap() = answered(&handover());
        launch.answers(&[(9, "nine")], &[]);
        launch.settled();
    }
}

#[test]
fn the_second_copy_of_a_row_id_starts_no_local_shell_in_either_pane() {
    let (main, split) = (pane_id(60), pane_id(61));
    let mut launch = Launch::new(|workspace, rows| vec![terminal(1, "one", workspace, rows[0], 0)]);
    launch.start_pane(1);
    let mut copy = launch.store().snapshot();
    let saved = &mut copy.remote_sessions.as_mut().unwrap()[0];
    let view = row(saved);
    view.pane_identity = Some(main);
    view.split_pane_identity = Some(split);
    view.has_split = Some(true);
    view.is_split = Some(true);
    saved.panes = Some(vec![
        RemotePaneSnapshot {
            pane: main,
            daemon: daemon(60),
        },
        RemotePaneSnapshot {
            pane: split,
            daemon: daemon(61),
        },
    ]);
    let core = &mut launch.fixture.core;
    let second = core.library_mut().new_window(None);
    let store = core.library_mut().store_mut(second).unwrap();
    store.restore(&copy, true);
    let damaged = store.session_mut(row_id(1)).expect("the second copy");
    for (pane, role) in [(main, StatusPane::Left), (split, StatusPane::Right)] {
        damaged
            .pane_slot_mut(role)
            .replace(Box::new(FakeSurface::new(wire(pane))));
    }
    core.reattach_saved_remotes();

    for pane in [main, split] {
        let seed = core.request_pane_spawn(row_id(1), &wire(pane)).expect("a seed");
        assert_eq!(
            seed.command,
            Some(crate::remote::ssh::ended_command("studio")),
            "{pane}"
        );
        assert!(seed.wait_after_command);
    }
    let first = core
        .request_pane_spawn(row_id(1), &wire(pane_id(1)))
        .expect("the first copy attaches");
    let command = crate::remote::viewer_run::readable(first.command.as_deref().unwrap());
    assert!(command.contains(&daemon(1)), "{command}");
}

// MARK: - pages

fn page_launch() -> Launch {
    Launch::new(|workspace, rows| vec![page(9, "report", workspace, rows[0], 0)])
}

#[test]
fn a_page_row_waits_for_an_unreachable_machine_and_then_shows_its_page_in_place() {
    let mut launch = page_launch();
    launch.fixture.store_mut().unwrap().rename_session(row_id(9), "mine");
    launch.settle();
    assert_eq!(launch.failure(9), Some(UNREACHABLE));
    assert!(!launch.shows_page(9));
    assert!(launch.fixture.core.remote_wake().is_some(), "the retry is ticked");

    let before = launch.rows();
    launch.answers(&[(9, "report")], &[]);
    launch.drive("the page gets no answer", |launch| {
        launch.runs("page-attach") == 1 && launch.fixture.core.origin_checks_pending() == Some(false)
    });
    assert_eq!(launch.failure(9), Some(UNREACHABLE));

    *launch.studio.page.lock().unwrap() = answered(&handover());
    launch.now += Duration::from_secs(120);
    launch.drive("the page shows", |launch| launch.shows_page(9));
    assert_eq!(launch.rows(), before);
    assert_eq!(launch.session(9).display_name(), "mine");
    assert_eq!(launch.failure(9), None);
    assert_eq!(launch.fixture.core.origin_checks_pending(), None);
    assert_eq!(
        launch.transport.0.borrow().len(),
        1,
        "a page root follows its companions"
    );
    let saved = launch.store().snapshot().remote_sessions.unwrap();
    assert_eq!(
        (saved[0].page, saved[0].local_name.as_deref()),
        (Some(true), Some("mine"))
    );
}

#[test]
fn a_page_companion_shows_its_page_under_its_parent() {
    let mut launch = Launch::new(|workspace, rows| {
        vec![
            terminal(1, "one", workspace, rows[0], 0),
            under(page(9, "report", workspace, rows[0], 1), 1),
        ]
    });
    *launch.studio.page.lock().unwrap() = answered(&handover());
    launch.answers(&[(1, "one"), (9, "report")], &[]);
    launch.drive("the page shows", |launch| launch.shows_page(9));
    assert_eq!(launch.session(9).parent_id(), Some(row_id(1)));
    assert_eq!(launch.transport.0.borrow().len(), 1, "only its parent has a stream");
}

#[test]
fn a_page_the_machine_refuses_says_why_and_is_not_asked_for_again() {
    let mut launch = page_launch();
    *launch.studio.page.lock().unwrap() = answered(&json!({"ok": false, "error": "no page session"}));
    // a page is asked for even when the tree leaves it out
    launch.answers(&[], &[]);
    launch.drive("the machine answers", |launch| {
        launch.fixture.core.origin_checks_pending().is_none()
    });
    assert_eq!(launch.failure(9), Some("no page session"));
    launch
        .fixture
        .core
        .retry_remote_links_now(launch.now + Duration::from_hours(1));
    assert_eq!(launch.runs("page-attach"), 1);
    assert_eq!(
        launch.store().snapshot().remote_sessions.unwrap().len(),
        1,
        "the row stays"
    );
}

#[test]
fn a_page_that_cannot_be_shown_here_says_why_and_keeps_its_row() {
    let mut launch = page_launch();
    let mut loopback = handover();
    loopback["result"]["companionPage"]["source"] = json!({"url": {"_0": "http://localhost:3000/"}});
    *launch.studio.page.lock().unwrap() = answered(&loopback);
    launch.answers(&[(9, "report")], &[]);
    launch.drive("the machine answers", |launch| {
        launch.fixture.core.origin_checks_pending().is_none()
    });
    let failure = launch.failure(9).expect("a reason");
    assert!(failure.contains("loopback"), "{failure}");
}

#[test]
fn a_page_attached_by_hand_fills_the_row_that_waits_for_it() {
    for companion in [false, true] {
        let mut launch = Launch::new(|workspace, rows| {
            let report = page(9, "report", workspace, rows[0], 1);
            if companion {
                vec![terminal(1, "one", workspace, rows[0], 0), under(report, 1)]
            } else {
                vec![report]
            }
        });
        let mut listed = moved_tree(&[(1, "one"), (9, "report")]);
        listed["result"]["remote"]["sessions"][1]["content"] = json!("page");
        if companion {
            listed["result"]["remote"]["sessions"][1]["parent"] = json!(origin(1));
        }
        launch.lists_moved_to_others(&listed);
        *launch.studio.page.lock().unwrap() = answered(&handover());
        let before = launch.rows();
        let reply = attach(&mut launch.fixture.core, Some("studio"), Some(&origin(9)));
        launch.fixture.core.commit();
        assert_eq!(answered_id(&reply), Some(row_id(9)), "{reply:?}");
        assert!(launch.shows_page(9));
        assert_eq!(launch.fixture.selected(), Some(row_id(9)), "an attach selects its row");
        assert_eq!(launch.rows(), before);
        assert_eq!(launch.session(9).parent_id(), companion.then(|| row_id(1)));
    }
}

#[test]
fn a_group_attach_fills_the_page_rows_that_wait() {
    let mut launch = Launch::new(|workspace, rows| {
        vec![
            page(9, "report", workspace, rows[0], 0),
            under(page(8, "notes", workspace, rows[0], 1), 9),
        ]
    });
    let mut listed = moved_tree(&[(9, "report"), (8, "notes")]);
    let sessions = &mut listed["result"]["remote"]["sessions"];
    sessions[0]["content"] = json!("page");
    sessions[1]["content"] = json!("page");
    sessions[1]["parent"] = json!(origin(9));
    launch.lists_moved_to_others(&listed);
    *launch.studio.page.lock().unwrap() = answered(&handover());
    let before = launch.rows();
    let host = args(|args| args.host = Some("studio".to_owned()));
    let reply = launch
        .fixture
        .send(Command::Live(LiveCmd::AttachGroup), Some(&origin(9)), host);
    launch.fixture.core.commit();
    assert_eq!(answered_id(&reply), Some(row_id(9)), "{reply:?}");
    assert!(launch.shows_page(9) && launch.shows_page(8));
    assert_eq!(launch.rows(), before);
}

#[test]
fn a_page_row_filled_by_hand_keeps_its_page_when_the_checks_request_is_refused() {
    let mut launch = page_launch();
    launch.answers(&[(9, "report")], &[]);
    let mut listed = tree(&[(9, "report")]);
    listed["result"]["remote"]["sessions"][0]["content"] = json!("page");
    *launch.studio.tree.lock().unwrap() = answered(&listed);
    *launch.studio.page.lock().unwrap() = answered(&json!({"ok": false, "error": "no page session"}));
    launch.studio.page_held.store(true, Ordering::Relaxed);
    launch.drive("the check asks for the page", |launch| launch.runs("page-attach") == 1);
    launch.studio.page_held.store(false, Ordering::Relaxed);
    *launch.studio.page.lock().unwrap() = answered(&handover());
    let reply = attach(&mut launch.fixture.core, Some("studio"), Some(&origin(9)));
    assert_eq!(answered_id(&reply), Some(row_id(9)), "{reply:?}");
    launch.settled();
    assert!(launch.shows_page(9));
    assert_eq!(launch.failure(9), None);
}

#[test]
fn a_page_the_check_shows_while_an_attach_by_hand_runs_adds_no_second_row() {
    type Begin = fn(&mut crate::Core, &Request) -> Dispatched;
    let attaches: [(LiveCmd, Begin); 2] = [
        (LiveCmd::Attach, crate::remote::attach::begin_attach),
        (LiveCmd::AttachGroup, crate::remote::group_attach::begin),
    ];
    for (command, begin) in attaches {
        let mut launch = Launch::new(|workspace, rows| {
            vec![
                page(9, "report", workspace, rows[0], 0),
                under(page(8, "notes", workspace, rows[0], 1), 9),
            ]
        });
        let mut listed = tree(&[(9, "report"), (8, "notes")]);
        let sessions = &mut listed["result"]["remote"]["sessions"];
        sessions[0]["content"] = json!("page");
        sessions[1]["content"] = json!("page");
        sessions[1]["parent"] = json!(origin(9));
        launch.answers(&[], &[]);
        *launch.studio.tree.lock().unwrap() = answered(&listed);
        *launch.studio.page.lock().unwrap() = answered(&handover());
        let before = launch.rows();
        let request = Request {
            cmd: Command::Live(command),
            target: Some(origin(9)),
            args: Some(args(|args| args.host = Some("studio".to_owned()))),
        };
        let pending = begin(&mut launch.fixture.core, &request);
        launch.settled();
        assert!(launch.shows_page(9) && launch.shows_page(8));
        let shown = launch.session(9).overlay.page().unwrap().id;

        let reply = pending.finish_now(&mut launch.fixture.core);
        launch.fixture.core.commit();
        assert_eq!(answered_id(&reply), Some(row_id(9)), "{reply:?}");
        if command == LiveCmd::Attach {
            assert_eq!(
                reply.result.as_ref().unwrap()["pageID"],
                json!(wire(shown)),
                "{reply:?}"
            );
        }
        assert_eq!(launch.rows(), before);
        assert_eq!(launch.fixture.selected(), Some(row_id(9)), "an attach selects its row");
        assert_eq!(launch.session(9).overlay.page().unwrap().id, shown);
    }
}

#[test]
fn a_page_attached_by_hand_after_its_row_closed_gets_its_own_row() {
    let mut launch = page_launch();
    let mut listed = tree(&[(9, "report")]);
    listed["result"]["remote"]["sessions"][0]["content"] = json!("page");
    launch.lists_moved_to_others(&listed);
    *launch.studio.page.lock().unwrap() = answered(&handover());
    let request = Request {
        cmd: Command::Live(LiveCmd::Attach),
        target: Some(origin(9)),
        args: Some(args(|args| args.host = Some("studio".to_owned()))),
    };
    let pending = crate::remote::attach::begin_attach(&mut launch.fixture.core, &request);
    launch.fixture.store_mut().unwrap().close_session(row_id(9));
    let reply = pending.finish_now(&mut launch.fixture.core);
    let added = answered_id(&reply).expect("a row");
    assert_ne!(added, row_id(9));
    assert_eq!(launch.rows_showing(9), [added]);
}

#[test]
fn a_page_row_keeps_the_companions_it_handled_so_a_new_one_still_attaches() {
    for by_hand in [false, true] {
        let mut launch = Launch::new(|workspace, rows| {
            let mut report = page(9, "report", workspace, rows[0], 0);
            report.companions_baselined = Some(true);
            report.followed_companions = Some(vec![origin(7)]);
            vec![report]
        });
        let mut listed = tree(&[(9, "report")]);
        let session = &mut listed["result"]["remote"]["sessions"][0];
        session["content"] = json!("page");
        session["companions"] = json!([{"id": origin(7), "name": "old"}, {"id": origin(8), "name": "new"}]);
        *launch.studio.page.lock().unwrap() = answered(&handover());
        if by_hand {
            launch.lists_moved_to_others(&listed);
            let reply = attach(&mut launch.fixture.core, Some("studio"), Some(&origin(9)));
            assert_eq!(answered_id(&reply), Some(row_id(9)), "{reply:?}");
        } else {
            launch.answers(&[], &[]);
            *launch.studio.tree.lock().unwrap() = answered(&listed);
            launch.settled();
        }
        assert!(launch.shows_page(9), "by hand: {by_hand}");
        let saved = launch.store().snapshot().remote_sessions.unwrap();
        assert_eq!(
            saved[0].followed_companions,
            Some(vec![origin(7)]),
            "by hand: {by_hand}"
        );
        assert_eq!(saved[0].companions_baselined, Some(true), "by hand: {by_hand}");
    }
}
