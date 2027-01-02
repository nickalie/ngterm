//! The listing of the live sessions off the main loop ([`crate::commands::live::listing`]): a session server that does
//! not answer holds no other command, and what happens while a listing runs is in the answer that waits for it.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use ngterm_host::fakes::{FakeSessionHost, FakeSurface, FakeSurfaceProbe};
use ngterm_host::{HostError, KillOutcome, LiveScreen, LiveSessionRecord, ProcessRecord, SessionHost};
use ngterm_proto::command::{AgentCmd, LiveCmd, MsgCmd, SessionCmd, SurfaceCmd, WindowCmd};
use ngterm_proto::{Args, Command, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::catalog_origin::{land, posting};
use super::live::{Live, install, live};
use super::{args, failure, wire};
use crate::Core;
use crate::commands::live::listing::{ListingWait, Panes, after_listing};
use crate::dispatch::Dispatched;
use crate::live::daemon_name;
use crate::model::{NewSession, StatusPane};
use crate::persist::RestoreMode;

type Listed = Result<Vec<LiveSessionRecord>, HostError>;

/// Longer than any step here takes; a test that reaches it hangs.
const HANG: Duration = Duration::from_secs(10);
/// The limit of a command whose listing never lands.
const SHORT_WAIT: Duration = Duration::from_millis(300);

/// A session host whose listings off the main loop wait until the test gives their answer. One on the main loop fails
/// at once and is counted, as a real one would hold the app. The thread that ends a closed pane lists for itself and gets
/// its answer at once.
pub(super) struct HeldListHost {
    inner: Arc<FakeSessionHost>,
    main_loop: ThreadId,
    pub(super) held_the_loop: AtomicUsize,
    entered: mpsc::Sender<()>,
    answers: Mutex<mpsc::Receiver<Listed>>,
    listing: AtomicBool,
    /// The next listing off the main loop panics.
    panics: AtomicBool,
}

impl SessionHost for HeldListHost {
    fn is_available(&self) -> bool {
        true
    }

    fn list(&self) -> Listed {
        if thread::current().id() == self.main_loop {
            self.held_the_loop.fetch_add(1, Ordering::Relaxed);
            return Err(HostError("listed on the main loop".to_owned()));
        }
        if thread::current().name() == Some("ngterm.pane-end") {
            return self.inner.list();
        }
        assert!(!self.listing.swap(true, Ordering::Relaxed), "two listings at a time");
        self.entered.send(()).unwrap();
        if self.panics.swap(false, Ordering::Relaxed) {
            self.listing.store(false, Ordering::Relaxed);
            panic!("the test asked for this panic");
        }
        let answer = self.answers.lock().unwrap().recv_timeout(HANG).unwrap();
        self.listing.store(false, Ordering::Relaxed);
        answer
    }

    fn list_within(&self, _timeout: Duration) -> Listed {
        self.list()
    }

    fn kill(&self, name: &str, force: bool) -> KillOutcome {
        self.inner.kill(name, force)
    }

    fn kill_batch(&self, names: &[String]) -> bool {
        self.inner.kill_batch(names);
        true
    }

    fn screen(&self, name: &str, all: bool) -> Result<LiveScreen, HostError> {
        self.inner.screen(name, all)
    }

    fn type_input(&self, name: &str, bytes: &[u8]) -> Result<(), HostError> {
        self.inner.type_input(name, bytes)
    }

    fn foreground_job(&self, shell: i32) -> Option<Vec<ProcessRecord>> {
        self.inner.foreground_job(shell)
    }

    fn job_running(&self, job: &[ProcessRecord]) -> bool {
        self.inner.job_running(job)
    }

    fn end_job(&self, job: &[ProcessRecord]) {
        self.inner.end_job(job);
    }
}

/// The test's side of a [`HeldListHost`].
pub(super) struct Stall {
    pub(super) host: Arc<HeldListHost>,
    entered: mpsc::Receiver<()>,
    answers: mpsc::Sender<Listed>,
}

impl Stall {
    /// Waits until a listing runs.
    pub(super) fn started(&self) {
        self.entered.recv_timeout(HANG).expect("no listing started");
    }

    /// Answers the listing that runs, or the next one.
    pub(super) fn answer(&self, listed: Listed) {
        self.answers.send(listed).unwrap();
    }

    fn held_the_loop(&self) -> usize {
        self.host.held_the_loop.load(Ordering::Relaxed)
    }
}

/// Puts a session host under `live` whose listings wait for the test.
pub(super) fn stall(live: &mut Live) -> Stall {
    let (entered, starts) = mpsc::channel();
    let (answers, answered) = mpsc::channel();
    let host = Arc::new(HeldListHost {
        inner: Arc::clone(&live.host),
        main_loop: thread::current().id(),
        held_the_loop: AtomicUsize::new(0),
        entered,
        answers: Mutex::new(answered),
        listing: AtomicBool::new(false),
        panics: AtomicBool::new(false),
    });
    let resources = live.resources.path().to_owned();
    install(live.core(), &host, &resources, RestoreMode::Live);
    Stall {
        host,
        entered: starts,
        answers,
    }
}

pub(super) fn record(pane: Uuid, clients: u32, leader: i32) -> LiveSessionRecord {
    LiveSessionRecord {
        name: daemon_name(pane),
        clients: Some(clients),
        leader_pid: Some(leader),
        created_at: None,
        earlier_host: false,
        outdated_server: false,
    }
}

fn request(cmd: Command, target: Option<Uuid>, edit: impl FnOnce(&mut Args)) -> Request {
    Request {
        cmd,
        target: target.map(wire),
        args: Some(args(edit)),
    }
}

fn list_request() -> Request {
    request(Command::Live(LiveCmd::List), None, |_| {})
}

/// Runs the steps of `dispatched` with their pauses, as the frontends do. It counts the pauses that the steps ask for, not
/// the time of the machine.
pub(super) fn finish(core: &mut Core, dispatched: Dispatched) -> Response {
    finish_with_pauses(core, dispatched).0
}

/// [`finish`], and the sum of the pauses.
fn finish_with_pauses(core: &mut Core, mut dispatched: Dispatched) -> (Response, Duration) {
    let mut waited = Duration::ZERO;
    loop {
        match dispatched {
            Dispatched::Done(response) => return (response, waited),
            Dispatched::Pending { after, resume } => {
                waited += after;
                assert!(waited < HANG, "no answer");
                thread::sleep(after);
                dispatched = resume(core);
            }
        }
    }
}

fn entries(response: &Response) -> Vec<Value> {
    assert!(response.ok, "{response:?}");
    let live = &response.result.as_ref().unwrap()["live"];
    live["entries"].as_array().unwrap().clone()
}

fn row_of(response: &Response, pane: Uuid) -> Option<Value> {
    entries(response)
        .into_iter()
        .find(|row| row["daemon"] == json!(daemon_name(pane)))
}

/// Adds a session whose left pane has a live terminal, and returns the session and the pane.
fn open_live_session(live: &mut Live) -> (Uuid, Uuid) {
    let workspace = live.fixture.workspace;
    let store = live.fixture.store_mut().unwrap();
    let session = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
    let found = store.session_mut(session).unwrap();
    let pane = found.pane_identity;
    found
        .pane_slot_mut(StatusPane::Left)
        .replace(Box::new(FakeSurface::new(wire(pane)).with_live_session(true)));
    (session, pane)
}

/// Shows a split whose terminal does not run yet while its live session does, as after a relaunch.
fn unshown_split(live: &mut Live) -> Uuid {
    let session = live.session;
    let split = live.split();
    let found = live.fixture.store_mut().unwrap().session_mut(session).unwrap();
    found
        .pane_slot_mut(StatusPane::Right)
        .replace(Box::new(FakeSurface::new(wire(split)).with_realized(false)));
    split
}

#[test]
fn a_command_that_waits_for_a_listing_holds_no_other_command() {
    let mut live = live();
    let (session, left) = (live.session, live.left);
    let split = unshown_split(&mut live);
    let stall = stall(&mut live);
    let mailbox = format!("{}:{}", wire(session), wire(split));
    let waiting = vec![
        list_request(),
        request(Command::Live(LiveCmd::Tree), None, |_| {}),
        request(Command::Live(LiveCmd::Prune), None, |_| {}),
        request(Command::Tree, None, |_| {}),
        request(Command::Msg(MsgCmd::Read), None, |a| a.identity = Some(mailbox)),
        request(Command::Session(SessionCmd::Type), Some(session), |a| {
            (a.text, a.pane_id) = (Some("x".to_owned()), Some(wire(split)));
        }),
        request(Command::Session(SessionCmd::Progress), Some(session), |a| {
            (a.mode, a.pane) = (Some("indeterminate".to_owned()), Some("right".to_owned()));
        }),
        // the last one, as it closes the split
        request(Command::Live(LiveCmd::Kill), Some(session), |a| {
            (a.pane, a.force) = (Some("right".to_owned()), Some(true));
        }),
    ];
    for waiter in waiting {
        let cmd = waiter.cmd;
        let waits = live.core().begin(&waiter);
        assert!(matches!(waits, Dispatched::Pending { .. }), "{cmd}: {waits:?}");
        stall.started();
        for other in [
            request_status(session),
            request(Command::Window(WindowCmd::List), None, |_| {}),
        ] {
            let answered = live.core().begin(&other);
            live.core().commit();
            assert!(
                matches!(&answered, Dispatched::Done(response) if response.ok),
                "{answered:?}"
            );
        }
        assert_eq!(stall.held_the_loop(), 0, "{cmd} listed on the main loop");
        let records = vec![record(left, 1, 100), record(split, 1, 200)];
        for record in &records {
            live.host
                .set_record(&record.name, record.clients, record.leader_pid, None);
        }
        stall.answer(Ok(records));
        let response = finish(live.core(), waits);
        assert!(response.ok, "{cmd}: {response:?}");
        assert_eq!(stall.held_the_loop(), 0, "{cmd} listed on the main loop");
    }
    assert_eq!(live.host.kills(), [(daemon_name(split), true)]);
}

fn request_status(session: Uuid) -> Request {
    request(Command::Session(SessionCmd::Status), Some(session), |a| {
        a.status = Some("active".to_owned());
    })
}

/// A mailbox whose terminal runs here, reads of that terminal, an agent whose leader is known, a refused kill, and a tree
/// with no live pane read no listing.
#[test]
fn a_command_that_needs_no_listing_answers_at_once_while_the_server_stalls() {
    let mut live = super::remote_agent::live_agent();
    let _phone = super::remote_agent::watched_agent(&mut live);
    let session = live.session;
    let mailbox = format!("{}:{}", wire(session), wire(live.left));
    let stall = stall(&mut live);
    let bare = live.core().library_mut().new_window(Some("bare"));
    let store = live.core().library_mut().store_mut(bare).unwrap();
    let seeded: Vec<Uuid> = store.sessions().map(crate::model::Session::id).collect();
    for id in seeded {
        store.close_session(id);
    }
    let waits = live.core().begin(&list_request());
    stall.started();
    let leader = (daemon_name(live.left), super::remote_agent::SHELL);
    live.core().live.leaders.borrow_mut().accept(Some([leader].into()));
    let at_once = [
        request(Command::Agent(AgentCmd::Get), Some(session), |_| {}),
        request(Command::Tree, None, |a| a.window = Some(wire(bare))),
        request(Command::Msg(MsgCmd::Read), None, |a| a.identity = Some(mailbox)),
        request(Command::Session(SessionCmd::Text), Some(session), |_| {}),
        request(Command::Live(LiveCmd::Kill), Some(session), |a| {
            a.pane = Some("left".to_owned());
        }),
    ];
    for other in at_once {
        let answered = live.core().begin(&other);
        assert!(matches!(answered, Dispatched::Done(_)), "{}: {answered:?}", other.cmd);
    }
    stall.answer(Ok(Vec::new()));
    assert!(finish(live.core(), waits).ok);
    assert_eq!(stall.held_the_loop(), 0);
}

/// The swap of the panes, the new focus and the new selection come while the command waits. It named the right pane of the
/// session that was selected then, or took it by default, and that pane is the left one now.
#[test]
fn a_command_that_waits_acts_on_the_pane_it_named_before_the_wait() {
    type Case = (Command, fn(&mut Args), &'static str, fn(&Live, Uuid) -> Value);
    let cases: [Case; 5] = [
        (
            Command::Session(SessionCmd::Type),
            |a| (a.text, a.pane) = (Some("x".to_owned()), Some("right".to_owned())),
            "",
            |live, _| json!({"id": wire(live.session), "pane": "left"}),
        ),
        (
            Command::Session(SessionCmd::Text),
            |a| a.pane = Some("right".to_owned()),
            "",
            |_, _| json!({"text": "of the split", "pane": "left"}),
        ),
        (
            Command::Session(SessionCmd::Text),
            |_| {},
            "",
            |_, _| json!({"text": "of the split", "pane": "left"}),
        ),
        (
            Command::Session(SessionCmd::Progress),
            |a| (a.mode, a.pane) = (Some("indeterminate".to_owned()), Some("right".to_owned())),
            "",
            |live, _| json!({"id": wire(live.session), "pane": "left"}),
        ),
        (
            Command::Surface(SurfaceCmd::Cursor),
            |_| {},
            ":right",
            |live, _| json!({"id": format!("surface:{}:left", wire(live.session)), "cursor": {"column": 0}}),
        ),
    ];
    for (cmd, edit, surface, expected) in cases {
        let mut live = live();
        let session = live.session;
        let split = unshown_split(&mut live);
        live.host.insert(daemon_name(split), "of the split");
        focus(&mut live, "right");
        let mut waiter = request(cmd, None, edit);
        if !surface.is_empty() {
            waiter.target = Some(format!("surface:{}{surface}", wire(session)));
        }
        let stall = stall(&mut live);
        let waits = live.core().begin(&waiter);
        stall.started();
        swap(&mut live);
        focus(&mut live, "right");
        select_another_session(&mut live);
        stall.answer(Ok(vec![record(live.left, 1, 100), record(split, 0, 200)]));
        let response = finish(live.core(), waits);
        assert!(response.ok, "{cmd}: {response:?}");
        assert_eq!(response.result.unwrap(), expected(&live, split), "{cmd}");
        let typed = live.host.session(&daemon_name(split)).unwrap().typed;
        let expected: &[u8] = if cmd == Command::Session(SessionCmd::Type) {
            b"x"
        } else {
            b""
        };
        assert_eq!(typed, expected, "{cmd}");
        assert_eq!(stall.held_the_loop(), 0);
    }
}

pub(super) fn swap(live: &mut Live) {
    at_once(live, SessionCmd::Swap, |_| {});
}

fn focus(live: &mut Live, pane: &str) {
    at_once(live, SessionCmd::Focus, |a| a.pane = Some(pane.to_owned()));
}

fn at_once(live: &mut Live, cmd: SessionCmd, edit: impl FnOnce(&mut Args)) {
    let request = request(Command::Session(cmd), Some(live.session), edit);
    let answered = live.core().begin(&request);
    assert!(
        matches!(&answered, Dispatched::Done(response) if response.ok),
        "{answered:?}"
    );
}

fn select_another_session(live: &mut Live) {
    let (other, _) = open_live_session(live);
    live.fixture.store_mut().unwrap().select_session(Some(other));
}

#[test]
fn a_read_of_the_active_agent_that_waits_answers_for_the_session_that_was_active() {
    let mut live = super::remote_agent::live_agent();
    let _phone = super::remote_agent::watched_agent(&mut live);
    let stall = stall(&mut live);
    live.core().live.leaders = std::cell::RefCell::default();
    let waits = live.core().begin(&request(Command::Agent(AgentCmd::Get), None, |_| {}));
    stall.started();
    select_another_session(&mut live);
    stall.answer(Ok(vec![record(live.left, 1, super::remote_agent::SHELL)]));
    let response = finish(live.core(), waits);
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result.unwrap()["agent"]["agent"], json!("claude"));
}

/// The rule of `agent.get` for a pane: an identity in any case, and the role beside an id that no record can have.
#[test]
fn a_read_of_an_agent_that_waits_finds_its_pane_as_one_that_does_not_wait() {
    let mut live = super::remote_agent::live_agent();
    let (session, split) = (live.session, live.split());
    super::remote_agent::report(
        &mut live,
        split,
        "right",
        "SessionStart",
        "codex",
        (super::remote_agent::CODEX_C, "cccc"),
    );
    let scratch = Uuid::from_u128(7);
    let found = live.fixture.store_mut().unwrap().session_mut(session).unwrap();
    found.live_scratch_identity = Some(scratch);
    let stall = stall(&mut live);
    for (pane_id, pane) in [(wire(scratch), "right"), (wire(split).to_lowercase(), "left")] {
        live.core().live.leaders = std::cell::RefCell::default();
        let get = request(Command::Agent(AgentCmd::Get), Some(session), |a| {
            (a.pane_id, a.pane) = (Some(pane_id.clone()), Some(pane.to_owned()));
        });
        let waits = live.core().begin(&get);
        stall.started();
        stall.answer(Ok(vec![record(split, 1, 200)]));
        let response = finish(live.core(), waits);
        assert!(response.ok, "{pane_id}: {response:?}");
        assert_eq!(response.result.unwrap()["agent"]["agent"], json!("codex"), "{pane_id}");
    }
    assert_eq!(stall.held_the_loop(), 0);
}

#[test]
fn a_tree_that_waits_shows_the_window_that_was_in_front() {
    for closes in [false, true] {
        let mut live = live();
        let window = live.fixture.window;
        let stall = stall(&mut live);
        let leader = daemon_name(live.left);
        live.core()
            .live
            .leaders
            .borrow_mut()
            .accept(Some([(leader.clone(), 7)].into()));
        let waits = live.core().begin(&request(Command::Tree, None, |_| {}));
        let kept = live.core().live.leaders.borrow().leader(&leader);
        assert_eq!(kept, Some(7), "the wait dropped the known leaders");
        stall.started();
        live.core().library_mut().new_window(Some("in front now"));
        if closes {
            live.core().library_mut().close_window(window);
        }
        stall.answer(Ok(vec![record(live.left, 1, 100)]));
        let response = finish(live.core(), waits);
        if closes {
            assert_eq!(response, failure("window not open — window.select it first"));
        } else {
            let tree = &response.result.unwrap()["tree"];
            assert_eq!(tree["workspaces"][0]["sessions"][0]["id"], json!(wire(live.session)));
        }
    }
}

/// `active` names the workspace of the selected session, for the recipients, and that session, for the reader.
#[test]
fn mail_that_waits_keeps_the_active_workspace_and_the_active_session() {
    let mut live = live();
    let split = unshown_split(&mut live);
    let mailbox = format!("active:{}", wire(split));
    let records = vec![record(live.left, 1, 100), record(split, 0, 200)];
    let elsewhere = live.fixture.store_mut().unwrap().add_workspace("elsewhere");
    let home = std::mem::replace(&mut live.fixture.workspace, elsewhere);
    let (other, other_pane) = open_live_session(&mut live);
    live.fixture.workspace = home;
    let session = live.session;
    let select = |live: &mut Live, id| live.fixture.store_mut().unwrap().select_session(Some(id));
    let stall = stall(&mut live);

    select(&mut live, session);
    let send = live.core().begin(&request(Command::Msg(MsgCmd::Send), None, |a| {
        (a.body, a.all, a.workspace) = (Some("hello".to_owned()), Some(true), Some("active".to_owned()));
    }));
    stall.started();
    select(&mut live, other);
    stall.answer(Ok(records.clone()));
    assert!(finish(live.core(), send).ok);
    assert_eq!(live.core().library.messages.pending(split), 1);
    assert_eq!(live.core().library.messages.pending(other_pane), 0);

    select(&mut live, session);
    let read = live.core().begin(&request(Command::Msg(MsgCmd::Read), None, |a| {
        a.identity = Some(mailbox);
    }));
    stall.started();
    select(&mut live, other);
    stall.answer(Ok(records));
    let response = finish(live.core(), read);
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result.unwrap()["messages"][0]["body"], json!("hello"));
    assert_eq!(stall.held_the_loop(), 0);
}

#[test]
fn mail_that_waits_goes_to_the_pane_it_named_and_a_rejection_keeps_the_address() {
    for runs in [true, false] {
        let mut live = live();
        let split = unshown_split(&mut live);
        let named = format!("{}:right", wire(live.session).to_lowercase());
        let stall = stall(&mut live);
        let send = live.core().begin(&request(Command::Msg(MsgCmd::Send), None, |a| {
            (a.body, a.recipients) = (Some("hello".to_owned()), Some(vec![named.clone()]));
        }));
        stall.started();
        swap(&mut live);
        let mut listed = vec![record(live.left, 1, 100)];
        listed.extend(runs.then(|| record(split, 0, 200)));
        stall.answer(Ok(listed));
        let result = finish(live.core(), send).result.unwrap();
        let address = format!("{}:{}", wire(live.session), wire(split));
        if runs {
            assert_eq!(result["delivered"], json!([address]));
        } else {
            assert_eq!(result["rejected"][0]["address"], json!(named));
        }
        assert_eq!(live.core().library.messages.pending(split), usize::from(runs));
        let left = live.left;
        assert_eq!(live.core().library.messages.pending(left), 0);
    }
}

/// `active:right` names no pane when it comes: the selected session has no split, or no session is selected. The session
/// that is selected in the wait has a right pane.
#[test]
fn mail_that_waits_does_not_go_to_a_session_that_was_selected_later() {
    for selected in [true, false] {
        let mut live = live();
        let (session, left) = (live.session, live.left);
        live.probe.set_realized(false);
        let (other, _) = open_live_session(&mut live);
        live.session = other;
        let elsewhere = live.split();
        let store = live.fixture.store_mut().unwrap();
        store.select_session(selected.then_some(session));
        assert_eq!(store.selected_session_id(), selected.then_some(session));
        let stall = stall(&mut live);
        let send = live.core().begin(&request(Command::Msg(MsgCmd::Send), None, |a| {
            a.body = Some("hello".to_owned());
            a.recipients = Some(vec!["active:right".to_owned(), format!("{}:left", wire(session))]);
        }));
        stall.started();
        live.fixture.store_mut().unwrap().select_session(Some(other));
        stall.answer(Ok(vec![record(left, 0, 100), record(elsewhere, 1, 200)]));
        let result = finish(live.core(), send).result.unwrap();
        assert_eq!(result["rejected"][0]["address"], json!("active:right"), "{result}");
        let pending = |live: &mut Live, pane| live.core().library.messages.pending(pane);
        assert_eq!((pending(&mut live, left), pending(&mut live, elsewhere)), (1, 0));
    }
}

#[test]
fn mail_that_waits_does_not_go_to_a_pane_that_opened_later() {
    let mut live = live();
    let (session, left) = (live.session, live.left);
    live.probe.set_realized(false);
    let stall = stall(&mut live);
    let [right, shown] = ["right", "left"].map(|role| format!("{}:{role}", wire(session)));
    let send = live.core().begin(&send_to(&[&right, &shown], "hello"));
    stall.started();
    let split = live.split();
    stall.answer(Ok(vec![record(left, 0, 100), record(split, 1, 200)]));
    let result = finish(live.core(), send).result.unwrap();
    assert_eq!(result["rejected"][0]["address"], json!(right), "{result}");
    assert_eq!(
        result["delivered"],
        json!([format!("{}:{}", wire(session), wire(left))])
    );
    assert_eq!(live.core().library.messages.pending(split), 0);
}

#[test]
fn a_kill_that_waits_spares_a_pane_that_took_the_place_of_the_named_one() {
    let kill = |live: &Live| {
        request(Command::Live(LiveCmd::Kill), Some(live.session), |a| {
            (a.pane, a.force) = (Some("right".to_owned()), Some(true));
        })
    };
    let mut live = live();
    let split = live.split();
    let stalled = stall(&mut live);
    let request = kill(&live);
    let waits = live.core().begin(&request);
    stalled.started();
    swap(&mut live);
    stalled.answer(Ok(vec![record(live.left, 1, 100), record(split, 1, 200)]));
    let gone = format!("pane {} is no longer the right pane; nothing was killed", wire(split));
    assert_eq!(finish(live.core(), waits), failure(&gone));
    assert!(live.host.kills().is_empty());

    let mut live = super::live::live();
    let _stalled = stall(&mut live);
    let request = kill(&live);
    let waits = live.core().begin(&request);
    assert!(
        matches!(waits, Dispatched::Done(_)),
        "it waits for a pane that can open in the wait: {waits:?}"
    );
    let none = format!("no right pane daemon for session {}", wire(live.session));
    assert_eq!(finish(live.core(), waits), failure(&none));
}

/// The first listing finds no live session. The poll that follows lists again, off the main loop too.
#[test]
fn typing_that_polls_for_a_live_session_holds_no_other_command() {
    let mut live = live();
    live.probe.set_realized(false);
    live.host.insert(daemon_name(live.left), "");
    let stall = stall(&mut live);
    let typing = request(Command::Session(SessionCmd::Type), Some(live.session), |a| {
        a.text = Some("x".to_owned());
    });
    let waits = live.core().begin(&typing);
    assert!(matches!(waits, Dispatched::Pending { .. }), "{waits:?}");
    stall.answer(Ok(Vec::new()));
    stall.answer(Ok(vec![record(live.left, 0, 100)]));
    let response = finish(live.core(), waits);
    assert!(response.ok, "{response:?}");
    assert_eq!(live.host.session(&daemon_name(live.left)).unwrap().typed, b"x");
    assert_eq!(stall.held_the_loop(), 0);
}

/// No listing after the first one lands. The polls share one limit, so the text of a caller that went away reaches no pane
/// long after its request. A limit for each poll makes the pauses more than ten times as long.
#[test]
fn typing_that_polls_waits_no_longer_than_a_command_that_lists_once() {
    let mut live = live();
    live.probe.set_realized(false);
    live.host.insert(daemon_name(live.left), "");
    live.core().live.listing_wait = ListingWait(SHORT_WAIT);
    let stall = stall(&mut live);
    let typing = request(Command::Session(SessionCmd::Type), Some(live.session), |a| {
        a.text = Some("x".to_owned());
    });
    let waits = live.core().begin(&typing);
    stall.answer(Ok(Vec::new()));
    let (response, paused) = finish_with_pauses(live.core(), waits);
    assert_eq!(response, failure("session not realized"));
    let polls = crate::commands::surface::POLL_INTERVAL * crate::commands::typing::ATTEMPTS;
    assert!(paused < SHORT_WAIT * 2 + polls, "{paused:?}");
    assert_eq!(live.host.session(&daemon_name(live.left)).unwrap().typed, b"");
    assert_eq!(stall.held_the_loop(), 0);
    // ends the listing that runs, if one does
    stall.answer(Ok(Vec::new()));
}

#[test]
fn a_command_past_its_limit_starts_no_listing() {
    let mut live = live();
    live.core().live.listing_wait = ListingWait(Duration::ZERO);
    let stall = stall(&mut live);
    let waits = live.core().begin(&list_request());
    let refused = failure("could not read the live session list");
    assert_eq!(finish(live.core(), waits), refused);
    let core = live.core();
    assert_eq!(core.live.listings.request(core.live.host().unwrap()), 1);
    stall.answer(Ok(Vec::new()));
}

/// The answer to a refused read holds no mail, so the mail of an earlier read is not put back for it.
#[test]
fn a_step_that_refuses_a_read_has_no_mail_to_put_back() {
    let mut live = live();
    let split = unshown_split(&mut live);
    let (session, pane) = open_live_session(&mut live);
    let shown = format!("{}:{}", wire(session), wire(pane));
    let take = |core: &mut Core| {
        let send = request(Command::Msg(MsgCmd::Send), None, |a| {
            (a.body, a.recipients) = (Some("hello".to_owned()), Some(vec![shown.clone()]));
        });
        assert!(core.dispatch(&send).ok);
        let read = core.dispatch(&read_of(&shown));
        assert_eq!(bodies(&read), ["hello"]);
    };

    take(live.core());
    let mut refused = read_of(&shown);
    refused.args.as_mut().unwrap().op_id = Some("op".to_owned());
    assert!(!live.core().dispatch(&refused).ok);
    assert!(live.core().take_taken_mail().is_none(), "a refusal at once");

    let stall = stall(&mut live);
    let mailbox = format!("{}:{}", wire(live.session), wire(split));
    let waits = live.core().begin(&read_of(&mailbox));
    stall.answer(Ok(Vec::new()));
    landed(live.core(), 1);
    take(live.core());
    let Dispatched::Pending { resume, .. } = waits else {
        panic!("{waits:?}");
    };
    let (refusal, _) = live.core().resume(Command::Msg(MsgCmd::Read), resume);
    assert!(
        matches!(refusal, Dispatched::Done(Response { ok: false, .. })),
        "{refusal:?}"
    );
    assert!(live.core().take_taken_mail().is_none(), "a refusal after a wait");
}

/// A hook that reads mail stops after 5 s, so a later answer finds no client.
#[test]
fn a_read_of_mail_that_waits_too_long_fails_and_leaves_the_mail() {
    let mut live = live();
    let split = unshown_split(&mut live);
    live.host.set_record(&daemon_name(split), Some(0), Some(200), None);
    let mailbox = format!("{}:{}", wire(live.session), wire(split));
    let sent = live.core().dispatch(&request(Command::Msg(MsgCmd::Send), None, |a| {
        (a.body, a.recipients) = (Some("hello".to_owned()), Some(vec![mailbox.clone()]));
    }));
    assert!(sent.ok, "{sent:?}");
    live.core().live.listing_wait = ListingWait(SHORT_WAIT);
    let stall = stall(&mut live);
    let waits = live.core().begin(&request(Command::Msg(MsgCmd::Read), None, |a| {
        (a.identity, a.ack) = (Some(mailbox), Some(true));
    }));
    stall.started();
    let refused = format!(
        "pane {} is not a live pane of session {}",
        wire(split),
        wire(live.session)
    );
    assert_eq!(finish(live.core(), waits), failure(&refused));
    // the send took the first listing
    assert_eq!(live.core().live.listings.landed(2), None, "it waited for the listing");
    assert_eq!(live.core().library.messages.pending(split), 1);
    assert_eq!(stall.held_the_loop(), 0);
}

#[test]
fn a_pane_that_opens_while_a_listing_runs_claims_its_live_session() {
    let mut live = live();
    let stall = stall(&mut live);
    let waits = live.core().begin(&list_request());
    stall.started();
    let (session, pane) = open_live_session(&mut live);
    stall.answer(Ok(vec![record(live.left, 1, 100), record(pane, 1, 200)]));
    let response = finish(live.core(), waits);
    let row = row_of(&response, pane).unwrap();
    assert_eq!(
        (&row["state"], &row["sessionID"]),
        (&json!("claimed"), &json!(wire(session)))
    );
}

/// The listing started before the close, so it still has the live session that the close ended or still ends.
#[test]
fn a_pane_that_closes_for_good_while_a_listing_runs_leaves_no_orphan() {
    for (answered_first, kill_runs) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut live = live();
        let (session, pane) = open_live_session(&mut live);
        live.host.set_record(&daemon_name(pane), Some(1), Some(200), None);
        let stall = stall(&mut live);
        let waits = live.core().begin(&list_request());
        stall.started();
        let listed = Ok(vec![record(live.left, 1, 100), record(pane, 1, 200)]);
        if answered_first {
            stall.answer(listed.clone());
            while live.core().live.listings.landed(1).is_none() {
                thread::yield_now();
            }
        }
        live.host.hold_kills(kill_runs);
        live.fixture.store_mut().unwrap().close_session(session);
        live.core().commit();
        if !kill_runs {
            assert_eq!(live.kills(), [(daemon_name(pane), true)]);
        }
        if !answered_first {
            stall.answer(listed);
        }
        let response = finish(live.core(), waits);
        let case = format!("answered first: {answered_first}, the kill runs: {kill_runs}");
        assert_eq!(row_of(&response, pane), None, "{case}");
        assert!(row_of(&response, live.left).is_some(), "{case}");
        assert_eq!(live.host.kills().is_empty(), kill_runs, "{case}");
        live.host.hold_kills(false);
        assert_eq!(live.kills(), [(daemon_name(pane), true)], "{case}");
    }
}

/// The mail of a pane that opened after the start of a listing is not dropped by that listing, which has no live session
/// for it yet.
#[test]
fn mail_for_a_pane_that_opened_during_a_listing_stays() {
    let mut live = live();
    let stall = stall(&mut live);
    let tree = live.core().begin(&request(Command::Tree, None, |_| {}));
    stall.started();
    let split = unshown_split(&mut live);
    let mailbox = format!("{}:{}", wire(live.session), wire(split));
    let send = live.core().begin(&request(Command::Msg(MsgCmd::Send), None, |a| {
        (a.body, a.recipients) = (Some("hello".to_owned()), Some(vec![mailbox]));
    }));
    stall.answer(Ok(vec![record(live.left, 1, 100)]));
    stall.started();
    stall.answer(Ok(vec![record(live.left, 1, 100), record(split, 0, 200)]));
    assert!(finish(live.core(), tree).ok);
    assert!(finish(live.core(), send).ok);
    assert_eq!(live.core().library.messages.pending(split), 1);
}

#[test]
fn many_requests_during_a_stall_share_the_next_listing() {
    let mut live = live();
    let stall = stall(&mut live);
    let first = live.core().begin(&list_request());
    stall.started();
    let later: Vec<Dispatched> = (0..50).map(|_| live.core().begin(&list_request())).collect();
    assert_eq!(stall.held_the_loop(), 0);
    stall.answer(Err(HostError("the peer did not answer within 3s".to_owned())));
    let refused = failure("could not read the live session list");
    assert_eq!(finish(live.core(), first), refused);

    stall.started();
    let leader = 100;
    stall.answer(Ok(vec![record(live.left, 1, leader)]));
    for waits in later {
        let response = finish(live.core(), waits);
        let row = row_of(&response, live.left).unwrap();
        assert_eq!(row["leaderPID"], json!(leader), "an answer older than its request");
    }
    assert!(stall.entered.try_recv().is_err(), "more listings than the two needed");
    assert_eq!(stall.held_the_loop(), 0);
}

/// The errors after the client's timeout are those of a listing on the main loop.
#[test]
fn a_listing_that_times_out_gives_each_command_its_own_error() {
    let mut live = live();
    let session = live.session;
    let stall = stall(&mut live);
    let list_failed = "could not read the live session list";
    let refused = [
        (list_request(), list_failed),
        (request(Command::Live(LiveCmd::Tree), None, |_| {}), list_failed),
        (request(Command::Live(LiveCmd::Prune), None, |_| {}), list_failed),
        (
            request(Command::Live(LiveCmd::Kill), Some(session), |a| {
                (a.pane, a.force) = (Some("left".to_owned()), Some(true));
            }),
            list_failed,
        ),
    ];
    for (waiter, error) in refused {
        let waits = live.core().begin(&waiter);
        stall.answer(Err(HostError("the peer did not answer within 3s".to_owned())));
        assert_eq!(finish(live.core(), waits), failure(error), "{}", waiter.cmd);
    }
    let waits = live.core().begin(&request(Command::Tree, None, |_| {}));
    stall.answer(Err(HostError("the peer did not answer within 3s".to_owned())));
    let tree = finish(live.core(), waits);
    let node = &tree.result.as_ref().unwrap()["tree"]["workspaces"][0]["sessions"][0];
    assert_eq!(node["id"], json!(wire(session)));
    assert!(node.get("liveAttribution").is_none(), "{node}");
    assert_eq!(stall.held_the_loop(), 0);
}

/// A listing that panics ends as one that failed, and the next request starts a new one.
#[test]
fn a_listing_that_panics_does_not_stop_the_next_one() {
    let mut live = live();
    let stall = stall(&mut live);
    stall.host.panics.store(true, Ordering::Relaxed);
    let waits = live.core().begin(&list_request());
    stall.started();
    let refused = failure("could not read the live session list");
    assert_eq!(finish(live.core(), waits), refused);
    let waits = live.core().begin(&list_request());
    stall.started();
    stall.answer(Ok(vec![record(live.left, 1, 100)]));
    assert!(row_of(&finish(live.core(), waits), live.left).is_some());
}

/// The listing off the main loop only finds the candidates: the prune lists again directly before it kills.
#[test]
fn a_prune_lists_again_on_the_main_loop_before_it_kills() {
    let mut live = live();
    let orphan = Uuid::from_u128(1);
    let stall = stall(&mut live);
    let waits = live.core().begin(&request(Command::Live(LiveCmd::Prune), None, |_| {}));
    stall.started();
    live.host.set_record(&daemon_name(orphan), Some(0), Some(300), None);
    stall.answer(Ok(vec![record(live.left, 1, 100), record(orphan, 0, 300)]));
    let response = finish(live.core(), waits);
    assert_eq!(
        response,
        failure("could not re-read the live session list before pruning")
    );
    assert_eq!(stall.held_the_loop(), 1);
    assert!(live.host.kills().is_empty());
}

/// A commit reads what an agent pane runs for its viewers. The leaders it needs come back through the main loop.
#[test]
fn a_commit_that_reads_an_agents_foreground_does_not_wait_for_the_leaders() {
    let mut live = super::remote_agent::live_agent();
    let phone = super::remote_agent::watched_agent(&mut live);
    let stall = stall(&mut live);
    let posted = posting(&mut live);
    super::remote_agent::foreground(&mut live, super::remote_agent::SHELL);
    live.core().live.leaders = std::cell::RefCell::default();
    let sent = phone.sent();
    live.core().commit();
    live.core().commit();
    stall.started();
    assert_eq!(phone.sent(), sent, "nothing tells yet that the agent ended");
    stall.answer(Ok(vec![record(live.left, 1, super::remote_agent::SHELL)]));
    land(&mut live, &posted);
    live.core().commit();
    let last = phone.frames("agent").pop().unwrap();
    assert_eq!(last["agent"]["agent"], Value::Null, "the shell holds the pane again");
    assert_eq!(stall.held_the_loop(), 0);
    assert!(stall.entered.try_recv().is_err(), "the refresh asked again");
}

/// Runs the steps of commands that wait at the same time. The step of the newest command always comes first, as its timer
/// can. The answers are in the order in which the commands ended, each with its place in `waits`.
fn finish_all(core: &mut Core, waits: Vec<Dispatched>) -> Vec<(usize, Response)> {
    let mut waits: Vec<(usize, Dispatched)> = waits.into_iter().enumerate().collect();
    let mut answers = Vec::new();
    let begun = Instant::now();
    while !waits.is_empty() {
        assert!(begun.elapsed() < HANG, "no answer for {waits:?}");
        thread::sleep(Duration::from_millis(1));
        for (place, dispatched) in std::mem::take(&mut waits).into_iter().rev() {
            match dispatched {
                Dispatched::Done(response) => answers.push((place, response)),
                Dispatched::Pending { resume, .. } => waits.insert(0, (place, resume(core))),
            }
        }
    }
    answers
}

fn landed(core: &Core, wanted: u64) {
    let begun = Instant::now();
    while core.live.listings.landed(wanted).is_none() {
        assert!(begun.elapsed() < HANG, "listing {wanted} did not land");
        thread::yield_now();
    }
}

fn send_to(mailboxes: &[&str], body: &str) -> Request {
    request(Command::Msg(MsgCmd::Send), None, |a| {
        (a.body, a.recipients) = (
            Some(body.to_owned()),
            Some(mailboxes.iter().map(|&mailbox| mailbox.to_owned()).collect()),
        );
    })
}

fn read_of(mailbox: &str) -> Request {
    request(Command::Msg(MsgCmd::Read), None, |a| {
        (a.identity, a.ack) = (Some(mailbox.to_owned()), Some(true));
    })
}

fn type_into(session: Uuid, pane: Uuid, text: &str) -> Request {
    request(Command::Session(SessionCmd::Type), Some(session), |a| {
        (a.text, a.pane_id) = (Some(text.to_owned()), Some(wire(pane)));
    })
}

fn bodies(response: &Response) -> Vec<String> {
    assert!(response.ok, "{response:?}");
    let messages = response.result.as_ref().unwrap()["messages"].as_array().unwrap();
    messages
        .iter()
        .map(|message| message["body"].as_str().unwrap().to_owned())
        .collect()
}

/// A session with a split that needs a listing, the split, its mailbox, and what the server lists.
fn waiting_split(live: &mut Live) -> (Uuid, String, Vec<LiveSessionRecord>) {
    let split = unshown_split(live);
    live.host.insert(daemon_name(split), "");
    let records = vec![record(live.left, 1, 100), record(split, 0, 200)];
    (split, format!("{}:{}", wire(live.session), wire(split)), records)
}

/// Shows the terminal of a pane that [`unshown_split`] left without one.
fn show_split(live: &mut Live, split: Uuid) -> FakeSurfaceProbe {
    let session = live.session;
    let surface = FakeSurface::new(wire(split));
    let probe = surface.probe();
    let found = live.fixture.store_mut().unwrap().session_mut(session).unwrap();
    found.pane_slot_mut(StatusPane::Right).replace(Box::new(surface));
    probe
}

#[test]
fn commands_of_five_clients_go_on_in_the_order_of_their_requests() {
    let mut live = live();
    let session = live.session;
    let (split, mailbox, records) = waiting_split(&mut live);
    let stall = stall(&mut live);
    let mut waits = vec![live.core().begin(&list_request())];
    stall.started();
    for n in 0..5 {
        waits.push(live.core().begin(&send_to(&[&mailbox], &n.to_string())));
        waits.push(live.core().begin(&type_into(session, split, &n.to_string())));
    }
    stall.answer(Ok(records.clone()));
    stall.answer(Ok(records.clone()));
    landed(live.core(), 2);
    let ended: Vec<usize> = finish_all(live.core(), waits)
        .into_iter()
        .map(|(place, _)| place)
        .collect();
    assert_eq!(ended, (0..11).collect::<Vec<_>>());
    assert_eq!(live.host.session(&daemon_name(split)).unwrap().typed, b"01234");
    let read = live.core().begin(&read_of(&mailbox));
    stall.answer(Ok(records));
    assert_eq!(bodies(&finish(live.core(), read)), ["0", "1", "2", "3", "4"]);
}

#[test]
fn a_read_that_came_first_takes_no_mail_of_a_later_send() {
    let mut live = live();
    let (split, mailbox, records) = waiting_split(&mut live);
    let stall = stall(&mut live);
    let read = live.core().begin(&read_of(&mailbox));
    stall.started();
    let send = live.core().begin(&send_to(&[&mailbox], "later"));
    stall.answer(Ok(records.clone()));
    stall.answer(Ok(records));
    landed(live.core(), 2);
    let answers = finish_all(live.core(), vec![read, send]);
    assert_eq!(bodies(&answers[0].1), Vec::<String>::new());
    assert_eq!(live.core().library.messages.pending(split), 1);
}

#[test]
fn a_command_that_goes_away_while_it_waits_holds_nobody() {
    for landed_first in [false, true] {
        let mut live = live();
        let stall = stall(&mut live);
        let gone = live.core().begin(&list_request());
        stall.started();
        let mut next = live.core().begin(&list_request());
        if landed_first {
            stall.answer(Ok(Vec::new()));
            stall.answer(Ok(Vec::new()));
            landed(live.core(), 2);
            let Dispatched::Pending { resume, .. } = next else {
                panic!("{next:?}");
            };
            next = resume(live.core());
            assert!(
                matches!(next, Dispatched::Pending { .. }),
                "it went before the older one"
            );
            drop(gone);
        } else {
            drop(gone);
            stall.answer(Ok(Vec::new()));
            stall.answer(Ok(Vec::new()));
        }
        assert!(finish(live.core(), next).ok);
    }
}

#[test]
fn a_command_whose_step_panics_holds_nobody() {
    let mut live = live();
    let stall = stall(&mut live);
    let core = live.core();
    let place = core.live.place(Command::Tree, Panes::All);
    let panics = after_listing(core, place, |_, _| panic!("the test asked for this panic"));
    let next = core.begin(&list_request());
    stall.answer(Ok(Vec::new()));
    stall.answer(Ok(Vec::new()));
    landed(core, 2);
    let Dispatched::Pending { resume, .. } = panics else {
        panic!("it does not wait");
    };
    assert!(catch_unwind(AssertUnwindSafe(|| resume(core))).is_err());
    assert!(finish(core, next).ok);
}

/// No listing lands. The older command goes first at the end of its time, and the younger one does not wait for more.
#[test]
fn commands_whose_time_ended_keep_their_order() {
    let mut live = live();
    live.core().live.listing_wait = ListingWait(SHORT_WAIT);
    let session = live.session;
    let (split, _, records) = waiting_split(&mut live);
    let stall = stall(&mut live);
    let waits = vec![
        live.core().begin(&list_request()),
        live.core().begin(&type_into(session, split, "x")),
        live.core().begin(&list_request()),
    ];
    let answers = finish_all(live.core(), waits);
    let ended: Vec<usize> = answers.iter().map(|(place, _)| *place).collect();
    assert_eq!(ended, [0, 1, 2]);
    assert!(answers.iter().all(|(_, response)| !response.ok), "{answers:?}");
    stall.answer(Ok(records.clone()));
    stall.answer(Ok(records));
}

/// The first listing has no live session for the text, so its command waits for one more. The younger commands do not wait
/// for that one, and the text goes before what came after it when both can go.
#[test]
fn a_command_that_waits_again_keeps_its_place_and_holds_nobody() {
    let mut live = live();
    let session = live.session;
    live.probe.set_realized(false);
    let left = live.left;
    live.host.insert(daemon_name(left), "");
    let stall = stall(&mut live);
    let core = live.core();
    let mut typing = core.begin(&type_into(session, left, "a"));
    stall.started();
    let list = core.begin(&list_request());
    stall.answer(Ok(Vec::new()));
    stall.started();
    landed(core, 1);
    // the end of the first wait, then the poll that waits again
    for _ in 0..2 {
        let Dispatched::Pending { resume, .. } = typing else {
            panic!("{typing:?}");
        };
        typing = resume(core);
    }
    stall.answer(Ok(Vec::new()));
    assert!(finish(core, list).ok, "the second wait of the text holds it");
    stall.started();
    let later = core.begin(&type_into(session, left, "b"));
    stall.answer(Ok(vec![record(left, 0, 100)]));
    stall.answer(Ok(vec![record(left, 0, 100)]));
    let ended: Vec<usize> = finish_all(core, vec![typing, later])
        .into_iter()
        .map(|(place, _)| place)
        .collect();
    assert_eq!(ended, [0, 1]);
    assert_eq!(live.host.session(&daemon_name(left)).unwrap().typed, b"ab");
}

/// The older send waits for the split. The younger one names only a pane with a terminal here, which needs no listing. A read
/// of that mailbox does not wait.
#[test]
fn a_send_that_needs_no_listing_stays_behind_an_older_one_for_its_mailbox() {
    let mut live = live();
    let (_, waiting, records) = waiting_split(&mut live);
    let [shown, elsewhere] = [(); 2].map(|()| {
        let (session, pane) = open_live_session(&mut live);
        format!("{}:{}", wire(session), wire(pane))
    });
    let stall = stall(&mut live);
    let first = live.core().begin(&send_to(&[&shown, &waiting], "first"));
    stall.started();
    let second = live.core().begin(&send_to(&[&shown], "second"));
    assert!(matches!(second, Dispatched::Pending { .. }), "{second:?}");
    for at_once in [send_to(&[&elsewhere], "other"), read_of(&shown)] {
        let answered = live.core().begin(&at_once);
        assert!(matches!(answered, Dispatched::Done(_)), "{answered:?}");
    }
    stall.answer(Ok(records.clone()));
    stall.answer(Ok(records));
    landed(live.core(), 2);
    finish_all(live.core(), vec![first, second]);
    let read = live.core().begin(&read_of(&shown));
    assert_eq!(bodies(&finish(live.core(), read)), ["first", "second"]);
}

/// The pane gets its terminal while the older command waits, so the younger one needs no listing.
#[test]
fn a_command_for_a_pane_that_shows_now_stays_behind_an_older_one() {
    let mut live = live();
    let session = live.session;
    let (split, _, records) = waiting_split(&mut live);
    let stall = stall(&mut live);
    let progress = |mode: &str| {
        request(Command::Session(SessionCmd::Progress), Some(session), |a| {
            (a.mode, a.pane_id) = (Some(mode.to_owned()), Some(wire(split)));
        })
    };
    let mut waits = vec![
        live.core().begin(&type_into(session, split, "a")),
        live.core().begin(&progress("indeterminate")),
    ];
    stall.started();
    let shown = show_split(&mut live, split);
    waits.push(live.core().begin(&type_into(session, split, "b")));
    waits.push(live.core().begin(&progress("clear")));
    stall.answer(Ok(records.clone()));
    stall.answer(Ok(records));
    landed(live.core(), 2);
    let answers = finish_all(live.core(), waits);
    let ended: Vec<usize> = answers.iter().map(|(place, _)| *place).collect();
    assert_eq!(ended, [0, 1, 2, 3], "{answers:?}");
    assert!(answers.iter().all(|(_, response)| response.ok), "{answers:?}");
    assert_eq!(shown.typed(), ["a", "b"]);
}

/// The role beside the id has a pane, for which an older command waits.
#[test]
fn a_progress_behind_an_older_command_refuses_a_pane_that_is_gone() {
    let mut live = live();
    let session = live.session;
    let (split, _, records) = waiting_split(&mut live);
    let stall = stall(&mut live);
    let gone = wire(Uuid::from_u128(1));
    let progress = request(Command::Session(SessionCmd::Progress), Some(session), |a| {
        (a.mode, a.pane) = (Some("error".to_owned()), Some("right".to_owned()));
        a.pane_id = Some(gone.clone());
    });
    let waits = vec![
        live.core().begin(&type_into(session, split, "a")),
        live.core().begin(&progress),
    ];
    stall.answer(Ok(records.clone()));
    stall.answer(Ok(records));
    let answers = finish_all(live.core(), waits);
    let refused = answers.into_iter().find(|(place, _)| *place == 1).unwrap().1;
    assert_eq!(refused, failure(&format!("unknown pane id: {gone}")));
}

/// The older command goes on only when the main loop is free, and the loop runs the younger one to its end.
#[test]
fn a_command_that_holds_the_main_loop_does_not_wait_for_an_older_one() {
    let mut live = live();
    let stall = stall(&mut live);
    let older = live.core().begin(&list_request());
    stall.answer(Ok(Vec::new()));
    stall.answer(Ok(Vec::new()));
    let younger = live.core().begin(&list_request());
    let (done, finished) = mpsc::channel();
    // the end of the older one frees a main loop that waits for it
    let watch = thread::spawn(move || finished.recv_timeout(HANG).ok().map(|()| older));
    assert!(younger.finish_now(live.core()).ok);
    let _ = done.send(());
    let older = watch
        .join()
        .unwrap()
        .expect("the main loop waited for the older command");
    assert!(finish(live.core(), older).ok);
}

#[test]
fn a_step_that_only_waits_on_needs_no_settle() {
    let mut live = live();
    let stall = stall(&mut live);
    let Dispatched::Pending { resume, .. } = live.core().begin(&list_request()) else {
        panic!("it does not wait");
    };
    let (waits, settles) = live.core().resume(Command::Live(LiveCmd::List), resume);
    assert!(!settles);
    stall.answer(Ok(Vec::new()));
    landed(live.core(), 1);
    let Dispatched::Pending { resume, .. } = waits else {
        panic!("it does not wait");
    };
    let (answered, settles) = live.core().resume(Command::Live(LiveCmd::List), resume);
    assert!(matches!(answered, Dispatched::Done(_)));
    assert!(settles);
}
