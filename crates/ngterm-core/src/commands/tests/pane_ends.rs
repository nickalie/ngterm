//! The ends of removed panes' daemons off the main loop (`commands::live::endings`), over a host whose kill waits for
//! the test to release it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ngterm_host::KillOutcome;
use ngterm_host::fakes::FakeSessionHost;
use ngterm_proto::command::{LiveCmd, RecentCmd, SessionCmd};
use ngterm_proto::{Args, Command, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::catalog_origin::{land, posting};
use super::live::{Live, block_kills, live, live_with, live_with_unreadable_table};
use super::{args, logged, wire};
use crate::Core;
use crate::commands::restart_live::HANGUP_GRACE;
use crate::live::{daemon_name, scratch_daemon_name};
use crate::persist::RestoreMode;
use crate::polls::{self, Polls};

const NO_KILL: &str = "the kill never started";
const NO_ANSWER: &str = "the close did not answer";

/// A live pane that is closed for good, its kill under way, with what releases the kill.
fn closing() -> (Live, mpsc::SyncSender<()>) {
    let mut live = live();
    live.host.set_record(&daemon_name(live.left), Some(1), Some(100), None);
    let (entered, release) = block_kills(&mut live);
    close(&mut live);
    polls::recv(&entered, NO_KILL);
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
    polls::recv(&entered, NO_KILL);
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
            polls::recv(&entered, NO_KILL);
            assert!(waits(&answer), "{cmd:?} answered before the end");
            let ends = live.core().pane_ends_started();
            let tree = live.fixture.send(Command::Tree, None, Args::default());
            assert!(tree.ok, "{tree:?}");
            assert!(answer_after(&mut live, ends).try_recv().is_ok(), "{cmd:?}");
            release.send(()).unwrap();
        }
        polls::recv(&answer, NO_ANSWER);
    }
}

/// Stops the clock of the hangup grace; the time it shows. Much later it goes on past the grace: a test whose main loop
/// waits for that fails and does not hang.
fn hold_clock(live: &mut Live) -> Instant {
    let clock = live.core().live.clock.clone();
    clock.hold();
    let held = clock.now();
    thread::spawn(move || {
        (0..300).for_each(|_| thread::sleep(Duration::from_millis(100)));
        clock.advance(HANGUP_GRACE);
    });
    held
}

fn await_kill(live: &Live) {
    let mut polls = Polls::new(NO_KILL);
    while live.host.kills().is_empty() {
        polls.again();
    }
}

/// The kill only hangs up a foreground program, which can need longer than the kill to end and to free its port.
#[test]
fn a_close_answers_after_the_end_of_a_slow_foreground_program() {
    let mut live = live();
    let held = hold_clock(&mut live);
    set_job(&live);
    let answer = answered(&mut live, SessionCmd::Close, |_| {});
    await_kill(&live);
    assert!(waits(&answer), "the close answered while the program ran");
    live.host.finish_job_process(JOB);
    polls::recv(&answer, NO_ANSWER);
    assert_eq!(live.core().live.clock.now(), held, "the close waited for all the grace");
    assert!(live.host.ended().is_empty(), "a close kills no foreground program");
}

#[test]
fn a_close_answers_although_its_foreground_program_ignores_the_hangup() {
    let mut live = live();
    set_job(&live);
    let answer = answered(&mut live, SessionCmd::Close, |_| {});
    polls::recv(&answer, NO_ANSWER);
    assert!(live.host.ended().is_empty());
}

/// A foreground program that the host cannot read can still run.
fn assert_close_does_not_answer_at_once(mut live: Live) {
    hold_clock(&mut live);
    set_job(&live);
    let answer = answered(&mut live, SessionCmd::Close, |_| {});
    await_kill(&live);
    assert!(waits(&answer), "the close answered with its program not read");
    let mut polls = Polls::new(NO_ANSWER);
    while answer.try_recv().is_err() {
        live.core().live.clock.advance(HANGUP_GRACE);
        polls.again();
    }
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
    hold_clock(&mut live);
    set_job(&live);
    let ends = live.core().pane_ends_started();
    close(&mut live);
    live.core().finish_pane_ends();
    let left = live.left;
    assert!(live.core().wrap_configuration(left, None).is_some());
    assert!(live.core().pane_ends_run(ends), "the main loop waited for the program");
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

/// The longest that the main loop may stand still for an end that the session server does not answer.
const AT_ONCE: Duration = Duration::from_secs(1);

/// Runs `step` while a listing of the stopped `host` waits, and fails with `late` if the listing waited for `limit`
/// meanwhile.
fn within<T>(host: &FakeSessionHost, limit: Duration, late: &str, step: impl FnOnce() -> T) -> T {
    let end = host.lists_waited() + limit;
    let done = step();
    assert!(host.lists_waited() < end, "{late}");
    done
}

type InTheStall = dyn Fn(&mut Live);

/// Waits until `host` was asked for `count` listings with a limit.
fn await_listings(host: &FakeSessionHost, count: usize) {
    let mut polls = Polls::new("the session server was not asked again");
    while host.bounded_listings().len() < count {
        polls.again();
    }
}

/// While the session server is stopped, `end` ends `daemon`, which has no client left. When that end is owed and its
/// thread waits for the server, the test acts in the stall. Then the server goes on, and the next commit carries the
/// end out.
fn stall(live: &mut Live, daemon: &str, end: impl FnOnce(&mut Live), in_the_stall: impl FnOnce(&mut Live)) {
    let posted = posting(live);
    live.host.set_record(daemon, Some(0), Some(100), None);
    let host = Arc::clone(&live.host);
    let stalled = host.hold_lists();
    end(live);
    live.core().finish_pane_ends();
    // the one that ran out, and the one that stays open
    await_listings(&host, 2);
    within(&host, AT_ONCE, "the main loop waited for the stopped server", || {
        in_the_stall(live);
    });
    assert!(host.kills().is_empty(), "a kill went to a stopped server");
    drop(stalled);
    land(live, &posted);
}

/// [`stall`] in which the pane of `live` closes.
fn go_on_after_a_stall(live: &mut Live, in_the_stall: impl FnOnce(&mut Live)) {
    let close = |live: &mut Live| {
        let host = Arc::clone(&live.host);
        let answer = within(&host, AT_ONCE, "the close held the main loop", || {
            answered(live, SessionCmd::Close, |_| {})
        });
        polls::recv(&answer, NO_ANSWER);
    };
    let daemon = daemon_name(live.left);
    stall(live, &daemon, close, in_the_stall);
}

/// [`go_on_after_a_stall`] with the commit after it.
fn close_in_a_stall(in_the_stall: impl FnOnce(&mut Live)) -> Live {
    let mut live = live();
    go_on_after_a_stall(&mut live, in_the_stall);
    live.core().commit();
    live.core().finish_pane_ends();
    live
}

#[test]
fn a_session_closed_in_a_stall_ends_when_the_server_goes_on() {
    let mut live = close_in_a_stall(|_| {});
    let daemon = daemon_name(live.left);
    assert_eq!(
        live.host.disowned(),
        [daemon.as_str()],
        "its first attach can be on its way"
    );
    assert_eq!(live.host.kills(), [(daemon.clone(), true)]);
    assert!(live.host.session(&daemon).is_none());
    live.core().commit();
    live.core().finish_pane_ends();
    assert_eq!(live.host.kills().len(), 1, "one end, one kill");
}

/// Opens the closed pane again from Recent Closed. Its terminal does not start yet.
fn reopen(live: &mut Live) {
    let reopened = live
        .fixture
        .send(Command::Recent(RecentCmd::Open), None, Args::default());
    assert!(reopened.ok, "{reopened:?}");
}

/// [`reopen`], and its terminal starts.
fn reopen_and_start(live: &mut Live) {
    reopen(live);
    let left = live.left;
    assert!(live.core().wrap_configuration(left, None).is_some());
}

#[test]
fn an_owed_end_leaves_a_session_that_is_in_use_again() {
    let newer = |live: &mut Live| {
        let later = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() + Duration::from_mins(1);
        let daemon = daemon_name(live.left);
        live.host.set_record(&daemon, Some(0), Some(200), Some(later.as_secs()));
    };
    let attached = |live: &mut Live| {
        let daemon = daemon_name(live.left);
        live.host.set_record(&daemon, Some(1), Some(100), None);
    };
    let uses: [(&str, &InTheStall); 4] = [
        ("a pane that was opened again and did not start yet", &reopen),
        ("a pane that was opened again and started", &reopen_and_start),
        ("a new session of the same name", &newer),
        ("a client of another app", &attached),
    ];
    for (what, take) in uses {
        let live = close_in_a_stall(take);
        assert!(live.host.kills().is_empty(), "{what}");
        assert!(live.host.session(&daemon_name(live.left)).is_some(), "{what}");
    }
}

/// This instance keeps no window files, so a closed window can hold the pane.
#[test]
fn an_owed_end_leaves_the_session_while_the_pane_inventory_is_incomplete() {
    let mut live = live();
    go_on_after_a_stall(&mut live, |live| {
        let library = live.core().library_mut();
        let window = library.new_window(Some("closed"));
        library.close_window(window);
    });
    let log = logged(|| {
        live.core().commit();
    });
    let daemon = daemon_name(live.left);
    assert!(live.kills().is_empty());
    assert!(live.host.session(&daemon).is_some());
    assert!(
        log.contains("the pane inventory is incomplete") && log.contains(&daemon),
        "{log}"
    );
}

/// The request that runs when the server goes on closed nothing, so its answer waits for nothing.
#[test]
fn no_answer_waits_for_an_owed_end() {
    let mut live = live();
    go_on_after_a_stall(&mut live, |_| {});
    live.host.hold_kills(true);
    let ends = live.core().pane_ends_started();
    live.core().commit();
    assert!(live.core().pane_ends_started() > ends, "the commit started no kill");
    assert!(!live.core().pane_ends_run(ends));
    assert!(answer_after(&mut live, ends).try_recv().is_ok());
    live.host.hold_kills(false);
    assert_eq!(live.kills(), [(daemon_name(live.left), true)], "a quit waits for it");
}

/// The server lists the session before it reads that the closed pane's own client left.
#[test]
fn an_owed_end_waits_for_the_client_of_the_closed_pane_to_leave() {
    let live = close_in_a_stall(|live| {
        hold_clock(live);
        let (host, daemon) = (Arc::clone(&live.host), daemon_name(live.left));
        host.set_record(&daemon, Some(1), Some(100), None);
        thread::spawn(move || {
            // the listing after the one that showed the client
            await_listings(&host, 3);
            host.set_record(&daemon, Some(0), Some(100), None);
        });
    });
    assert_eq!(live.host.kills(), [(daemon_name(live.left), true)]);
}

/// The first listing of the end still waits, so the end is not owed yet.
#[test]
fn a_pane_opened_again_at_once_in_a_stall_takes_its_end_back() {
    let mut live = live();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(0), Some(100), None);
    let host = Arc::clone(&live.host);
    let stalled = host.hold_lists();
    let answer = answered(&mut live, SessionCmd::Close, |_| {});
    within(&host, AT_ONCE, "the pane waited for the stopped server", || {
        reopen_and_start(&mut live);
    });
    drop(stalled);
    polls::recv(&answer, NO_ANSWER);
    live.core().commit();
    live.core().finish_pane_ends();
    assert!(live.host.kills().is_empty());
}

#[test]
fn a_scratch_dropped_in_a_stall_ends_when_the_server_goes_on() {
    let (mut live, scratch) = (live(), Uuid::new_v4());
    let daemon = scratch_daemon_name(scratch);
    stall(&mut live, &daemon, |live| live.core().end_scratch(scratch), |_| {});
    live.core().commit();
    assert_eq!(live.kills(), [(daemon, true)]);
}

/// No window claims this scratch, so only its start can take the end back, also after the server listed it.
#[test]
fn a_scratch_started_again_takes_its_owed_end_back() {
    let start = |live: &mut Live, scratch| assert!(live.core().scratch_seed(scratch, None, false).is_some());
    for in_the_stall in [true, false] {
        let (mut live, scratch) = (live(), Uuid::new_v4());
        let daemon = scratch_daemon_name(scratch);
        let end = |live: &mut Live| live.core().end_scratch(scratch);
        stall(&mut live, &daemon, end, |live| {
            if in_the_stall {
                start(live, scratch);
            }
        });
        if !in_the_stall {
            start(&mut live, scratch);
        }
        live.core().commit();
        assert!(live.kills().is_empty(), "started in the stall: {in_the_stall}");
    }
}

#[test]
fn an_owed_end_leaves_the_scratch_that_a_session_has() {
    let (mut live, scratch) = (live(), Uuid::new_v4());
    let daemon = scratch_daemon_name(scratch);
    let end = |live: &mut Live| live.core().end_scratch(scratch);
    stall(&mut live, &daemon, end, |live| {
        let session = live.session;
        let store = live.fixture.store_mut().unwrap();
        store.session_mut(session).unwrap().scratch_identity = Some(scratch);
    });
    live.core().commit();
    assert!(live.kills().is_empty());
}

#[test]
fn a_scratch_that_waited_for_a_kill_that_fails_gets_no_second_one() {
    let mut live = live();
    let scratch = Uuid::new_v4();
    let daemon = scratch_daemon_name(scratch);
    live.host.set_record(&daemon, Some(0), Some(100), None);
    live.host
        .set_kill_outcome(&daemon, Some(KillOutcome::Failed("busy".to_owned())));
    let users = Arc::strong_count(&live.host);
    live.host.hold_kills(true);
    live.core().end_scratch(scratch);
    let host = Arc::clone(&live.host);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        host.hold_kills(false);
    });
    assert!(live.core().scratch_seed(scratch, None, false).is_some());
    live.host.set_kill_outcome(&daemon, None);
    await_idle(&live, users);
    live.core().commit();
    live.core().finish_pane_ends();
    assert!(live.host.session(&daemon).is_some());
}

/// The longest that a quit may wait for the one listing of an end, which has 3 s.
const LONGEST_QUIT: Duration = Duration::from_secs(5);

/// The next launch has the orphan then.
#[test]
fn a_quit_waits_for_no_stopped_server() {
    let mut live = live();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(0), Some(100), None);
    let host = Arc::clone(&live.host);
    let _stalled = host.hold_lists();
    let answer = answered(&mut live, SessionCmd::Close, |_| {});
    within(&host, LONGEST_QUIT, "the quit waited for the stopped server", || {
        live.core().finish_pane_ends();
    });
    assert!(answer.try_recv().is_ok(), "the quit went on with no answer sent");
    assert!(live.host.kills().is_empty());
}

/// Commits until `daemon` is gone.
fn await_end(live: &mut Live, daemon: &str) {
    let mut polls = Polls::new("the daemon runs on");
    while live.host.session(daemon).is_some() {
        live.core().commit();
        polls.again();
    }
}

#[test]
fn a_kill_that_fails_once_is_tried_again() {
    let mut live = live();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(0), Some(100), None);
    live.host
        .set_kill_outcome(&daemon, Some(KillOutcome::Failed("busy".to_owned())));
    // the commit of the close itself can make the second try
    live.host.hold_kills(true);
    close(&mut live);
    live.host.hold_kills(false);
    live.core().finish_pane_ends();
    assert_eq!(live.host.kills().len(), 1);
    live.host.set_kill_outcome(&daemon, None);
    await_end(&mut live, &daemon);
    assert_eq!(live.host.kills().len(), 2);
}

/// Waits until no thread but the test's uses the host, which had `users` before.
fn await_idle(live: &Live, users: usize) {
    let mut polls = Polls::new("a thread asks the host without end");
    while Arc::strong_count(&live.host) > users {
        polls.again();
    }
}

#[test]
fn a_kill_that_always_fails_is_tried_two_times() {
    let mut live = live();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(0), Some(100), None);
    live.host
        .set_kill_outcome(&daemon, Some(KillOutcome::Failed("busy".to_owned())));
    let users = Arc::strong_count(&live.host);
    close(&mut live);
    for _ in 0..4 {
        await_idle(&live, users);
        live.core().commit();
    }
    await_idle(&live, users);
    assert_eq!(live.host.kills().len(), 2);
}

#[test]
fn a_server_that_breaks_its_listings_is_not_asked_without_end() {
    let mut live = live();
    let daemon = daemon_name(live.left);
    live.host
        .set_kill_outcome(&daemon, Some(KillOutcome::Failed("broken".to_owned())));
    live.host.fail_list("broken");
    let users = Arc::strong_count(&live.host);
    close(&mut live);
    await_idle(&live, users);
    assert_eq!(
        live.host.bounded_listings().len(),
        3,
        "one for the kill, two for the owed end"
    );
}

#[test]
fn a_start_ends_the_orphans_whose_first_kill_failed() {
    type Name = fn(&Live) -> String;
    type Start = fn(&mut Core);
    let reap: Start = Core::run_live_launch;
    let scratches: Start = |core| assert!(core.end_previous_scratches().is_empty());
    let orphan: Name = |_| daemon_name(Uuid::new_v4());
    let scratch: Name = |_| scratch_daemon_name(Uuid::new_v4());
    // without live sessions a restored pane does not use the session of its name
    let restored: Name = |live| daemon_name(live.left);
    let cases: [(RestoreMode, Name, Start); 3] = [
        (RestoreMode::Live, orphan, reap),
        (RestoreMode::Live, scratch, scratches),
        (RestoreMode::None, restored, reap),
    ];
    for (mode, name, at_start) in cases {
        let mut live = live_with(0, mode);
        let orphan = name(&live);
        live.host.set_record(&orphan, Some(0), Some(100), None);
        live.host
            .set_kill_outcome(&orphan, Some(KillOutcome::Failed("no answer".to_owned())));
        at_start(live.core());
        assert_eq!(live.host.kills(), [(orphan.clone(), true)]);
        live.host.set_kill_outcome(&orphan, None);
        await_end(&mut live, &orphan);
    }
}
