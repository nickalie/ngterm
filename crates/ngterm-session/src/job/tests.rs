use std::sync::{Arc, Condvar, Mutex};

use super::*;

fn record(pid: i32, started: u64, group: i32, foreground: i32) -> ProcessRecord {
    ProcessRecord {
        pid,
        started,
        group,
        foreground,
    }
}

/// A Unix table entry: `record` with a parent nobody walks.
fn grouped(pid: i32, started: u64, group: i32, foreground: i32) -> ProcessEntry {
    ProcessEntry {
        record: record(pid, started, group, foreground),
        parent: 1,
        activity: Activity::Running,
    }
}

/// A Windows table entry: its own group, no terminal foreground, and its parent.
fn child(pid: i32, started: u64, parent: i32) -> ProcessEntry {
    ProcessEntry {
        record: record(pid, started, pid, 0),
        parent,
        activity: Activity::Running,
    }
}

#[test]
fn the_group_rule_takes_the_foreground_group_without_the_shell() {
    let table = [
        grouped(10, 1, 10, 20),
        grouped(20, 2, 20, 20),
        grouped(21, 3, 20, 20),
        grouped(30, 4, 30, 30),
    ];
    assert_eq!(group_job(10, &table), [record(20, 2, 20, 20), record(21, 3, 20, 20)]);
    // a shell holding its own foreground, and one the table does not hold
    assert!(group_job(30, &table).is_empty());
    assert!(group_job(99, &table).is_empty());
}

#[test]
fn the_descendant_rule_takes_the_shells_live_tree() {
    let table = [
        child(4, 0, 0),
        child(100, 10, 4),
        child(200, 11, 100),
        child(300, 12, 200),
        child(201, 13, 100),
        child(400, 14, 4),
    ];
    assert_eq!(
        descendant_job(100, &table),
        [
            record(200, 11, 200, 0),
            record(201, 13, 201, 0),
            record(300, 12, 300, 0)
        ]
    );
    assert!(descendant_job(400, &table).is_empty(), "a shell running nothing");
    assert!(
        descendant_job(999, &table).is_empty(),
        "a shell the table does not hold"
    );
}

#[test]
fn a_process_older_than_its_parent_belongs_to_the_parents_recycled_pid() {
    // 500 is the shell; 600 claims it as parent but started first, so its parent was another process with pid 500
    let table = [
        child(500, 50, 1),
        child(600, 40, 500),
        child(601, 41, 600),
        child(700, 51, 500),
    ];
    assert_eq!(descendant_job(500, &table), [record(700, 51, 700, 0)]);
    // a process that names itself as parent (pid 0 on Windows, the idle process) is not its own child
    assert!(descendant_job(0, &[child(0, 0, 0)]).is_empty());
}

#[test]
fn this_oses_rule_is_the_one_foreground_job_takes() {
    let table = [child(100, 10, 1), child(200, 11, 100)];
    let expected = if cfg!(windows) {
        descendant_job(100, &table)
    } else {
        group_job(100, &table)
    };
    assert_eq!(foreground_job(100, &table), expected);
}

#[test]
fn a_sweep_signals_only_the_surviving_job() {
    let table = Arc::new(Mutex::new(vec![
        grouped(10, 1, 10, 20),
        grouped(20, 2, 20, 20),
        grouped(21, 3, 20, 20),
    ]));
    let sent = Arc::new(Mutex::new(Vec::new()));
    let (reader, log) = (Arc::clone(&table), Arc::clone(&sent));
    let sweeper = Sweeper::new(
        Box::new(move || Some(reader.lock().unwrap().clone())),
        Box::new(move |signal, record| log.lock().unwrap().push((signal, record.pid))),
    );
    let job = if cfg!(windows) {
        // the descendant rule, over the same pids
        *table.lock().unwrap() = vec![child(10, 1, 1), child(20, 2, 10), child(21, 3, 20)];
        assert_eq!(sweeper.foreground_job(99), Some(Vec::new()));
        let job = sweeper.foreground_job(10).unwrap();
        *table.lock().unwrap() = vec![child(20, 2, 10)];
        job
    } else {
        assert_eq!(sweeper.foreground_job(99), Some(Vec::new()));
        let job = sweeper.foreground_job(10).unwrap();
        // the shell is gone and 21 exited: only 20 is hung up
        *table.lock().unwrap() = vec![grouped(20, 2, 20, 20)];
        job
    };
    assert_eq!(
        job.iter()
            .map(|record| (record.pid, record.started))
            .collect::<Vec<_>>(),
        [(20, 2), (21, 3)]
    );
    sweeper.send(Signal::HangUp, &job);
    assert_eq!(*sent.lock().unwrap(), [(Signal::HangUp, 20)]);
    assert!(sweeper.is_running(&job));
    table.lock().unwrap().clear();
    assert!(!sweeper.is_running(&job));
}

#[test]
fn a_process_that_joins_the_group_later_is_of_the_job() {
    let job = [record(20, 2, 20, 20)];
    // 20 started 21 and ended; 22 ended too; 30 is a background job of the same shell
    let forked = grouped(21, 3, 20, 20);
    let ended = with(Activity::Ended, grouped(22, 4, 20, 20));
    let background = grouped(30, 5, 30, 20);
    let (sweeper, sent) = scripted(vec![Some(vec![forked, ended, background])]);
    assert!(sweeper.is_running(&job));
    assert!(sweeper.group_outlives(&job[0]));
    sweeper.send(Signal::Kill, &job);
    assert_eq!(*sent.lock().unwrap(), [(Signal::Kill, 21)]);

    let zombie = with(Activity::Ended, grouped(20, 2, 20, 20));
    let (sweeper, _) = scripted(vec![Some(vec![zombie, ended, background])]);
    assert!(!sweeper.group_outlives(&job[0]), "nothing but the leader is left");
}

/// Between the list of the processes and the read of each one, 20 started 21 and ended: the first table has neither.
#[test]
fn a_member_that_one_table_misses_is_found_by_the_second_look() {
    let job = [record(20, 2, 20, 20)];
    let forked = grouped(21, 3, 20, 20);
    let (sweeper, sent) = scripted(vec![Some(Vec::new()), Some(vec![forked])]);
    assert!(sweeper.is_running(&job));
    sweeper.send(Signal::Kill, &job);
    assert_eq!(*sent.lock().unwrap(), [(Signal::Kill, 21)]);

    let (sweeper, _) = scripted(vec![Some(Vec::new()), None]);
    assert!(sweeper.is_running(&job), "an unreadable second table tells nothing");
    let (sweeper, _) = scripted(vec![Some(Vec::new())]);
    assert!(!sweeper.is_running(&job), "two tables without a member");
}

#[test]
fn a_later_group_of_the_same_id_is_not_the_jobs() {
    // another process has the id that the group had, so the group ended
    let later = [grouped(20, 9, 20, 20), grouped(21, 10, 20, 20)];
    assert!(still_running(&[record(20, 2, 20, 20)], &later).is_empty());
    // also when the leader had ended before the job was read
    assert!(still_running(&[record(22, 3, 20, 20)], &later).is_empty());
}

#[test]
fn an_unreadable_table_counts_as_running_and_signals_nothing() {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&sent);
    let sweeper = Sweeper::new(
        Box::new(|| None),
        Box::new(move |signal, record| log.lock().unwrap().push((signal, record.pid))),
    );
    let job = [record(20, 2, 20, 20)];
    assert!(sweeper.is_running(&job));
    assert!(!sweeper.is_running(&[]));
    assert_eq!(sweeper.foreground_job(10), None, "unknown, never \"no job\"");
    assert_eq!(sweeper.hangup(10), None);
    sweeper.send(Signal::Kill, &job);
    assert!(sent.lock().unwrap().is_empty());
}

#[test]
fn the_live_table_holds_this_test_process_with_its_parent() {
    let table = read_table().unwrap();
    let pid = i32::try_from(std::process::id()).unwrap();
    let own = table.iter().find(|entry| entry.record.pid == pid).unwrap();
    assert!(own.parent > 0, "{own:?}");
    assert!(own.record.started > 0, "{own:?}");
    if cfg!(windows) {
        assert_eq!((own.record.group, own.record.foreground), (pid, 0));
    }
    // the parent outlives the test and started before it
    let parent = table.iter().find(|entry| entry.record.pid == own.parent).unwrap();
    assert!(parent.record.started <= own.record.started, "{parent:?} {own:?}");
}

/// The shell 100, whose job 300 and 301 was read before its kill.
fn left() -> Hangup {
    Hangup {
        shell: record(100, 10, 100, 300),
        job: vec![record(300, 11, 300, 300), record(301, 12, 300, 300)],
    }
}

fn with(activity: Activity, entry: ProcessEntry) -> ProcessEntry {
    ProcessEntry { activity, ..entry }
}

fn stopped(pid: i32, started: u64) -> ProcessEntry {
    with(Activity::Stopped, grouped(pid, started, 300, 300))
}

fn running_shell() -> ProcessEntry {
    grouped(100, 10, 100, 300)
}

/// The signals a sweeper sent, each with the pid it went to.
type Sent = Arc<Mutex<Vec<(Signal, i32)>>>;

/// A sweeper whose reads give `tables` in turn, the last one again and again, and the signals it sends.
fn scripted(tables: Vec<Option<Vec<ProcessEntry>>>) -> (Sweeper, Sent) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&sent);
    let tables = Mutex::new(VecDeque::from(tables));
    let sweeper = Sweeper::new(
        Box::new(move || {
            let mut tables = tables.lock().unwrap();
            if tables.len() > 1 {
                tables.pop_front().unwrap()
            } else {
                tables.front().cloned().flatten()
            }
        }),
        Box::new(move |signal, record| log.lock().unwrap().push((signal, record.pid))),
    );
    (sweeper, sent)
}

#[test]
fn a_hangup_carries_the_shell_beside_its_foreground_job() {
    let table = if cfg!(windows) {
        [child(100, 10, 1), child(300, 11, 100), child(400, 13, 1)]
    } else {
        [running_shell(), grouped(300, 11, 300, 300), grouped(400, 13, 400, 400)]
    };
    let left = hangup(100, &table).unwrap();
    assert_eq!(left.shell, table[0].record);
    assert_eq!(left.job, [table[1].record]);
    assert!(hangup(400, &table).unwrap().job.is_empty(), "a shell running nothing");
    assert_eq!(hangup(999, &table), None, "a shell the table does not hold");
}

#[test]
fn nothing_is_resumable_while_the_shell_still_runs() {
    assert_eq!(stopped_survivors(&left(), &[running_shell(), stopped(300, 11)]), None);
    let shell = with(Activity::Stopped, running_shell());
    assert_eq!(stopped_survivors(&left(), &[shell, stopped(300, 11)]), None);
}

#[test]
fn once_the_shell_is_gone_only_stopped_survivors_are_resumable() {
    // 100 is another process by now, 301 runs, 400 was never of the job
    let table = [
        grouped(100, 77, 100, 100),
        stopped(300, 11),
        grouped(301, 12, 300, 300),
        with(Activity::Stopped, grouped(400, 13, 400, 300)),
    ];
    assert_eq!(
        stopped_survivors(&left(), &table),
        Some(vec![record(300, 11, 300, 300)])
    );
    assert_eq!(
        stopped_survivors(&left(), &[stopped(300, 99)]),
        Some(Vec::new()),
        "a stopped process that took the job's pid"
    );
    let unreaped = with(Activity::Ended, running_shell());
    assert_eq!(
        stopped_survivors(&left(), &[unreaped, stopped(300, 11)]),
        Some(vec![record(300, 11, 300, 300)]),
        "a shell that ended and is not reaped"
    );
}

#[test]
fn a_stopped_job_is_continued_once_its_shell_exits() {
    let before = Some(vec![running_shell(), stopped(300, 11)]);
    let (sweeper, sent) = scripted(vec![before.clone(), None, before, Some(vec![stopped(300, 11)])]);
    sweeper.continue_within(&left(), Duration::from_secs(60), Duration::ZERO);
    assert_eq!(*sent.lock().unwrap(), [(Signal::Continue, 300)]);
}

#[test]
fn a_job_is_left_alone_when_its_shells_exit_is_not_seen() {
    for table in [Some(vec![running_shell(), stopped(300, 11)]), None] {
        let (sweeper, sent) = scripted(vec![table]);
        sweeper.continue_within(&left(), Duration::ZERO, Duration::ZERO);
        assert!(sent.lock().unwrap().is_empty());
    }
}

#[test]
fn a_job_whose_shell_is_gone_is_hung_up_then_continued_before_the_call_returns() {
    let (sweeper, sent) = scripted(vec![Some(vec![stopped(300, 11), grouped(301, 12, 300, 300)])]);
    sweeper.hang_up(left());
    assert_eq!(
        *sent.lock().unwrap(),
        [(Signal::HangUp, 300), (Signal::HangUp, 301), (Signal::Continue, 300)]
    );
}

#[test]
fn a_job_whose_shell_still_ends_is_continued_after_the_call() {
    let shell_gone = Arc::new((Mutex::new(false), Condvar::new()));
    let gone = Arc::clone(&shell_gone);
    let caller = std::thread::current().id();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&sent);
    let sweeper = Sweeper::new(
        Box::new(move || {
            let (flag, changed) = &*gone;
            let mut ended = flag.lock().unwrap();
            // the resume thread sees the shell end only once the test says so, however late that is
            while std::thread::current().id() != caller && !*ended {
                ended = changed.wait(ended).unwrap();
            }
            let shell = (!*ended).then(running_shell);
            Some(shell.into_iter().chain([stopped(300, 11)]).collect())
        }),
        Box::new(move |signal, record| log.lock().unwrap().push((signal, record.pid))),
    );
    sweeper.hang_up(left());
    // the shell ends only after the call returned: a call that waited for it would never see that
    assert_eq!(*sent.lock().unwrap(), [(Signal::HangUp, 300)]);
    *shell_gone.0.lock().unwrap() = true;
    shell_gone.1.notify_all();
    let deadline = Instant::now() + Duration::from_secs(60);
    while sent.lock().unwrap().len() < 2 {
        assert!(Instant::now() < deadline, "the stopped job was never continued");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(*sent.lock().unwrap(), [(Signal::HangUp, 300), (Signal::Continue, 300)]);
}
