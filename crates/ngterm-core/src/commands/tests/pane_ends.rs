//! The ends of removed panes' daemons off the main loop (`commands::live::endings`), over a host whose kill waits for
//! the test to release it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use ngterm_host::KillOutcome;
use ngterm_proto::command::{LiveCmd, RecentCmd, SessionCmd};
use ngterm_proto::{Args, Command, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::live::{Live, block_kills, live, live_with_unreadable_table};
use super::{args, logged, wire};
use crate::live::{daemon_name, scratch_daemon_name};

const PATIENCE: Duration = Duration::from_secs(5);

/// A live pane that is closed for good, its kill under way, with what releases the kill.
fn closing() -> (Live, mpsc::SyncSender<()>) {
    let mut live = live();
    live.host.set_record(&daemon_name(live.left), Some(1), Some(100), None);
    let (entered, release) = block_kills(&mut live);
    close(&mut live);
    entered.recv_timeout(PATIENCE).unwrap();
    (live, release)
}

fn close(live: &mut Live) {
    let session = wire(live.session);
    let closed = live.fixture.session(SessionCmd::Close, Some(&session), Args::default());
    assert!(closed.ok, "{closed:?}");
    live.core().commit();
}

fn send(live: &mut Live, cmd: LiveCmd) -> Value {
    let response = live.fixture.send(Command::Live(cmd), None, Args::default());
    assert!(response.ok, "{response:?}");
    response.result.unwrap_or(Value::Null)
}

/// Releases the kill from another thread after a moment, and tells when it did.
fn release_later(release: mpsc::SyncSender<()>) -> Arc<AtomicBool> {
    let released = Arc::new(AtomicBool::new(false));
    let tell = Arc::clone(&released);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        tell.store(true, Ordering::SeqCst);
        release.send(()).unwrap();
    });
    released
}

#[test]
fn the_core_answers_while_a_close_waits_and_shows_no_removed_pane() {
    let (mut live, release) = closing();
    let daemon = daemon_name(live.left);

    let listed = send(&mut live, LiveCmd::List);
    let entries = listed["live"]["entries"].as_array().unwrap();
    assert!(entries.iter().all(|row| row["daemon"] != json!(daemon)), "{entries:?}");
    assert_eq!(
        send(&mut live, LiveCmd::Prune),
        json!({"text": "no orphan daemons", "affected": 0})
    );
    assert!(live.host.session(&daemon).is_some(), "the kill still waits");

    release.send(()).unwrap();
    assert_eq!(live.kills(), [(daemon, true)]);
}

#[test]
fn a_quit_waits_for_the_kill_of_a_closed_pane() {
    let (mut live, release) = closing();
    let released = release_later(release);
    live.core().save_all();
    assert!(released.load(Ordering::SeqCst));
    // read from the host itself: the quit alone made sure of the kill
    assert_eq!(live.host.kills(), [(daemon_name(live.left), true)]);
}

/// Recent Closed opens a closed pane again under its own identity, thus under the name that the older kill ends.
#[test]
fn a_reopened_pane_starts_only_after_the_older_kill_of_its_name() {
    let (mut live, release) = closing();
    let released = release_later(release);
    let left = live.left;
    let daemon = daemon_name(left);
    let reopened: Response = live
        .fixture
        .send(Command::Recent(RecentCmd::Open), None, Args::default());
    assert!(reopened.ok, "{reopened:?}");
    assert!(live.core().wrap_configuration(left, None).is_some());
    assert!(
        released.load(Ordering::SeqCst),
        "the pane started while the kill of its name ran"
    );
    assert_eq!(live.host.kills(), [(daemon.clone(), true)]);

    live.host.set_record(&daemon, Some(1), Some(200), None);
    live.core().commit();
    assert_eq!(live.kills().len(), 1, "no later kill reaches the new session");
    let listed = send(&mut live, LiveCmd::List);
    let entries = listed["live"]["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|row| row["daemon"] == json!(daemon) && row["leaderPID"] == json!(200)),
        "{entries:?}"
    );
}

#[test]
fn a_scratch_starts_only_after_the_older_kill_of_its_name() {
    let mut live = live();
    let scratch = Uuid::new_v4();
    let (entered, release) = block_kills(&mut live);
    live.core().end_scratch(scratch);
    entered.recv_timeout(PATIENCE).unwrap();
    let released = release_later(release);
    assert!(live.core().scratch_seed(scratch, None, false).is_some());
    assert!(
        released.load(Ordering::SeqCst),
        "the scratch started while the kill of its name ran"
    );
    assert_eq!(live.host.kills(), [(scratch_daemon_name(scratch), true)]);
}

#[test]
fn a_kill_of_a_live_pane_answers_after_its_end() {
    for cmd in [LiveCmd::Kill, LiveCmd::KillPane] {
        let mut live = live();
        let daemon = daemon_name(live.left);
        live.host.set_record(&daemon, Some(1), Some(100), None);
        let (_entered, release) = block_kills(&mut live);
        let released = release_later(release);
        let (session, pane) = (wire(live.session), wire(live.left));
        let killed = live.fixture.send(
            Command::Live(cmd),
            Some(&session),
            args(|a| {
                a.pane = Some("left".to_owned());
                a.force = Some(true);
                a.pane_id = (cmd == LiveCmd::KillPane).then_some(pane);
            }),
        );
        assert!(released.load(Ordering::SeqCst), "{cmd:?} answered before the end");
        assert_eq!(
            killed.result.unwrap(),
            json!({"id": session, "text": format!("killed {daemon}"), "pane": "left"})
        );
        live.core().commit();
        assert_eq!(live.kills(), [(daemon, true)], "{cmd:?}");
    }
}

#[test]
fn a_failed_kill_of_a_closed_pane_is_logged_and_its_daemon_is_listed_again() {
    let mut live = live();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(0), Some(100), None);
    live.host
        .set_kill_outcome(&daemon, Some(KillOutcome::Failed("busy".to_owned())));
    let log = logged(|| {
        close(&mut live);
        live.core().finish_pane_ends();
    });
    assert!(
        log.contains("the removed panes' daemons could not all be ended") && log.contains(&daemon),
        "{log}"
    );
    let listed = send(&mut live, LiveCmd::List);
    let entries = listed["live"]["entries"].as_array().unwrap();
    assert!(entries.iter().any(|row| row["daemon"] == json!(daemon)), "{entries:?}");
}

/// Runs `cmd` on the session and commits it as a frontend does; what comes when its answer is sent.
fn answered(live: &mut Live, cmd: SessionCmd, edit: impl FnOnce(&mut Args)) -> mpsc::Receiver<()> {
    let ends = live.core().pane_ends_started();
    let session = wire(live.session);
    let response = live.fixture.session(cmd, Some(&session), args(edit));
    assert!(response.ok, "{response:?}");
    live.core().commit();
    answer_after(live, ends)
}

fn answer_after(live: &mut Live, ends: u64) -> mpsc::Receiver<()> {
    let (sender, answer) = mpsc::channel();
    live.core().after_pane_ends(ends, move || {
        let _ = sender.send(());
    });
    answer
}

fn waits(answer: &mpsc::Receiver<()>) -> bool {
    answer.recv_timeout(Duration::from_millis(100)).is_err()
}

#[test]
fn a_close_answers_after_the_end_and_other_requests_answer_at_once() {
    for (cmd, kills) in [(SessionCmd::Close, 2), (SessionCmd::SplitClose, 1)] {
        let mut live = live();
        live.split();
        let (entered, release) = block_kills(&mut live);
        let answer = answered(&mut live, cmd, |_| {});
        for _ in 0..kills {
            entered.recv_timeout(PATIENCE).unwrap();
            assert!(waits(&answer), "{cmd:?} answered before the end");
            let ends = live.core().pane_ends_started();
            let tree = live.fixture.send(Command::Tree, None, Args::default());
            assert!(tree.ok, "{tree:?}");
            assert!(answer_after(&mut live, ends).try_recv().is_ok(), "{cmd:?}");
            release.send(()).unwrap();
        }
        answer.recv_timeout(PATIENCE).unwrap();
    }
}

fn await_kill(live: &Live) {
    let asked = std::time::Instant::now();
    while live.host.kills().is_empty() {
        assert!(asked.elapsed() < PATIENCE, "no kill");
        thread::yield_now();
    }
}

/// The kill only hangs up a foreground program, which can need longer than the kill to end and to free its port.
#[test]
fn a_close_answers_after_the_end_of_a_slow_foreground_program() {
    let mut live = live();
    set_job(&live);
    let answer = answered(&mut live, SessionCmd::Close, |_| {});
    await_kill(&live);
    assert!(waits(&answer), "the close answered while the program ran");
    live.host.finish_job_process(JOB);
    answer.recv_timeout(Duration::from_millis(500)).unwrap();
    assert!(live.host.ended().is_empty(), "a close kills no foreground program");
}

#[test]
fn a_close_answers_although_its_foreground_program_ignores_the_hangup() {
    let mut live = live();
    set_job(&live);
    let answer = answered(&mut live, SessionCmd::Close, |_| {});
    answer.recv_timeout(PATIENCE).unwrap();
    assert!(live.host.ended().is_empty());
}

/// A foreground program that the host cannot read can still run.
fn assert_close_does_not_answer_at_once(mut live: Live) {
    set_job(&live);
    let answer = answered(&mut live, SessionCmd::Close, |_| {});
    await_kill(&live);
    assert!(waits(&answer), "the close answered with its program not read");
    answer.recv_timeout(PATIENCE).unwrap();
}

#[test]
fn a_close_that_cannot_list_the_daemons_does_not_answer_at_once() {
    let live = live();
    live.host.fail_list("busy");
    assert_close_does_not_answer_at_once(live);
}

#[test]
fn a_close_that_cannot_read_the_process_table_does_not_answer_at_once() {
    assert_close_does_not_answer_at_once(live_with_unreadable_table());
}

/// Neither a quit nor a pane of the same name waits for a program that no answer waits for.
#[test]
fn only_an_answer_waits_for_a_foreground_program() {
    let mut live = live();
    set_job(&live);
    close(&mut live);
    let started = std::time::Instant::now();
    live.core().finish_pane_ends();
    let left = live.left;
    assert!(live.core().wrap_configuration(left, None).is_some());
    assert!(
        started.elapsed() < Duration::from_millis(700),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(live.host.kills().len(), 1);
}

#[test]
fn a_quit_sends_each_answer_that_waits() {
    for slow_program in [false, true] {
        let mut live = live();
        if slow_program {
            set_job(&live);
        }
        live.host.hold_kills(true);
        let answer = answered(&mut live, SessionCmd::Close, |_| {});
        assert!(answer.try_recv().is_err());
        live.host.hold_kills(false);
        live.core().save_all();
        assert!(answer.try_recv().is_ok(), "the quit went on with no answer sent");
    }
}

const SHELL: i32 = 100;
const JOB: i32 = 101;

/// The closed pane's shell runs a program in the foreground.
fn set_job(live: &Live) {
    live.host
        .set_record(&daemon_name(live.left), Some(1), Some(SHELL), None);
    live.host.set_job(
        SHELL,
        vec![ngterm_host::ProcessRecord {
            pid: JOB,
            started: 1,
            group: JOB,
            foreground: JOB,
        }],
    );
}

#[test]
fn a_close_that_can_be_undone_answers_at_once() {
    let mut live = live();
    let answer = answered(&mut live, SessionCmd::Close, |a| a.undoable = Some(true));
    assert!(answer.try_recv().is_ok());
    assert!(live.kills().is_empty());
}
