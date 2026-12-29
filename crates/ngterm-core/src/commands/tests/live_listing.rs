//! The listing of the live sessions off the main loop ([`crate::commands::live::listing`]): a session server that does
//! not answer holds no other command, and what happens while a listing runs is in the answer that waits for it.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use ngterm_host::fakes::{FakeSessionHost, FakeSurface};
use ngterm_host::{HostError, KillOutcome, LiveScreen, LiveSessionRecord, ProcessRecord, SessionHost};
use ngterm_proto::command::{AgentCmd, LiveCmd, MsgCmd, SessionCmd, WindowCmd};
use ngterm_proto::{Args, Command, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::catalog_origin::{land, posting};
use super::live::{Live, install, live};
use super::{args, failure, wire};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::live::daemon_name;
use crate::model::{NewSession, StatusPane};
use crate::persist::RestoreMode;

type Listed = Result<Vec<LiveSessionRecord>, HostError>;

/// The work of the main loop for one command while a listing waits.
const OWN_WORK: Duration = Duration::from_millis(100);
/// Longer than any step here takes; a test that reaches it hangs.
const HANG: Duration = Duration::from_secs(10);

/// A session host whose listings off the main loop wait until the test gives their answer. One on the main loop fails
/// at once and is counted, as a real one would hold the app.
pub(super) struct HeldListHost {
    inner: Arc<FakeSessionHost>,
    main_loop: ThreadId,
    pub(super) held_the_loop: AtomicUsize,
    entered: mpsc::Sender<()>,
    answers: Mutex<mpsc::Receiver<Listed>>,
    listing: AtomicBool,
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
        assert!(!self.listing.swap(true, Ordering::Relaxed), "two listings at a time");
        self.entered.send(()).unwrap();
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

/// Runs the steps of `dispatched` with their pauses, as the frontends do.
pub(super) fn finish(core: &mut Core, mut dispatched: Dispatched) -> Response {
    let deadline = Instant::now() + HANG;
    loop {
        match dispatched {
            Dispatched::Done(response) => return response,
            Dispatched::Pending { after, resume } => {
                assert!(Instant::now() < deadline, "no answer");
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
            let start = Instant::now();
            let answered = live.core().begin(&other);
            live.core().commit();
            let took = start.elapsed();
            assert!(
                matches!(&answered, Dispatched::Done(response) if response.ok),
                "{answered:?}"
            );
            assert!(took < OWN_WORK, "{} took {took:?} while {cmd} waited", other.cmd);
        }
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

/// The panes of a tree with no live session, a mailbox whose terminal runs here, and a refused kill read no listing.
#[test]
fn a_command_that_needs_no_listing_answers_at_once_while_the_server_stalls() {
    let mut live = live();
    let session = live.session;
    live.probe.set_realized(true);
    let mailbox = format!("{}:{}", wire(session), wire(live.left));
    let stall = stall(&mut live);
    let other = live.core().library_mut().new_window(Some("plain"));
    live.core()
        .set_restore_launch(crate::restore::mode::RestoreLaunchDecision::new(
            RestoreMode::None,
            None,
        ));
    let waits = live.core().begin(&list_request());
    stall.started();
    let at_once = [
        request(Command::Tree, None, |a| a.window = Some(wire(other))),
        request(Command::Msg(MsgCmd::Read), None, |a| a.identity = Some(mailbox)),
        request(Command::Session(SessionCmd::Text), Some(session), |_| {}),
        request(Command::Live(LiveCmd::Kill), Some(session), |a| {
            a.pane = Some("left".to_owned());
        }),
        request(Command::Agent(AgentCmd::Get), Some(session), |_| {}),
    ];
    for other in at_once {
        let answered = live.core().begin(&other);
        assert!(matches!(answered, Dispatched::Done(_)), "{}: {answered:?}", other.cmd);
    }
    stall.answer(Ok(Vec::new()));
    assert!(finish(live.core(), waits).ok);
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

/// The listing started before the close, so it still has the live session that the close ended.
#[test]
fn a_pane_that_closes_for_good_while_a_listing_runs_leaves_no_orphan() {
    for answered_first in [false, true] {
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
        live.fixture.store_mut().unwrap().close_session(session);
        live.core().commit();
        assert_eq!(live.host.kills(), [(daemon_name(pane), true)]);
        if !answered_first {
            stall.answer(listed);
        }
        let response = finish(live.core(), waits);
        assert_eq!(row_of(&response, pane), None, "answered first: {answered_first}");
        assert!(row_of(&response, live.left).is_some());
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
    assert!(finish(live.core(), send).ok);
    assert!(finish(live.core(), tree).ok);
    assert_eq!(live.core().library.messages.pending(split), 1);
}

#[test]
fn many_requests_during_a_stall_share_the_next_listing() {
    let mut live = live();
    let stall = stall(&mut live);
    let first = live.core().begin(&list_request());
    stall.started();
    let start = Instant::now();
    let later: Vec<Dispatched> = (0..50).map(|_| live.core().begin(&list_request())).collect();
    assert!(start.elapsed() < OWN_WORK, "{:?}", start.elapsed());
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
