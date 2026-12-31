//! `ServerHost`, the `SessionHost` over the session server, on every OS: upstream's `ZmxClientTests.swift` ported onto
//! it, against a scripted peer for each answer and error path, and against a real server run in the test process for the round trip, the
//! forced batch kill that leaves nothing of the namespace running, and a restart's foreground job.
//!
//! Every session gets the test's environment without the live ngterm's `NGTERM_*` and `AGTERM_*` variables, in
//! a private namespace.

#[expect(
    dead_code,
    reason = "the helpers serve the pane, lead, snapshot, attach, api, client and host tests alike"
)]
mod support;

#[expect(dead_code, reason = "the helpers serve the client and host tests alike")]
mod peer;

#[path = "support/older.rs"]
mod older;

use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ngterm_host::{HostError, KillOutcome, LiveScreen, LiveSessionRecord, ProcessRecord, SessionHost};
use ngterm_session::client::creating::Creating;
use ngterm_session::client::{AttachEvent, Client, KILL_WAIT};
use ngterm_session::host::ServerHost;
use ngterm_session::job::{Activity, ProcessEntry, Signal, Sweeper};
use ngterm_session::protocol::{
    ApiError, ApiErrorKind, ApiRequest, ApiResponse, AttachRequest, KillResult, ReplyMetadata, Screen, SessionRecord,
    SessionSpec,
};
use ngterm_session::server::lifecycle::StopReason;
use peer::{Answer, Server, api_peer, calls};
use support::{PATIENCE, SIZE, TestResult, shell, spec, tagged};

const NAME: &str = "ngterm-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// [`NAME`] as a server from before the build's rename named it.
const LEGACY: &str = "agterm-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// A session of no pane.
const KEEPER: &str = "keeper";

/// A host of `directory`'s namespace, whose executable is this test binary.
fn host(directory: &std::path::Path) -> TestResult<ServerHost> {
    Ok(ServerHost::new(std::env::current_exe()?, directory))
}

fn refusal(kind: ApiErrorKind, message: &str) -> Answer {
    Answer::Reply(Err(ApiError {
        kind,
        message: message.to_owned(),
    }))
}

fn host_error(result: Result<impl std::fmt::Debug, HostError>) -> String {
    match result {
        Err(HostError(message)) => message,
        Ok(answer) => format!("not a failure: {answer:?}"),
    }
}

#[test]
fn the_listing_asks_only_for_the_list_and_keeps_every_field() -> TestResult {
    let (peer, log) = api_peer(|_| {
        Answer::Reply(Ok(ApiResponse::Sessions(vec![
            SessionRecord {
                name: NAME.to_owned(),
                clients: 2,
                leader_pid: Some(41),
                created_at: 1_700_000_000,
            },
            SessionRecord {
                name: "ngterm-ended".to_owned(),
                clients: 0,
                leader_pid: None,
                created_at: 7,
            },
        ])))
    })?;
    let records = host(peer.directory())?.list()?;
    assert_eq!(calls(&log), [ApiRequest::List], "the read must mutate nothing");
    assert_eq!(
        records,
        [
            LiveSessionRecord {
                name: NAME.to_owned(),
                clients: Some(2),
                leader_pid: Some(41),
                created_at: Some(1_700_000_000),
                earlier_host: false,
                outdated_server: false,
            },
            LiveSessionRecord {
                name: "ngterm-ended".to_owned(),
                clients: Some(0),
                leader_pid: None,
                created_at: Some(7),
                earlier_host: false,
                outdated_server: false,
            }
        ]
    );
    let bounded = host(peer.directory())?.list_within(Duration::from_secs(1))?;
    assert_eq!(bounded, records, "a bounded listing reads the same");
    Ok(())
}

#[test]
fn an_empty_namespace_is_an_answer_and_a_failure_is_not() -> TestResult {
    let (empty, _) = api_peer(|_| Answer::Reply(Ok(ApiResponse::Sessions(Vec::new()))))?;
    assert_eq!(host(empty.directory())?.list(), Ok(Vec::new()));
    // no server runs: it holds no session
    let none = tempfile::tempdir()?;
    assert_eq!(host(&none.path().join("live"))?.list(), Ok(Vec::new()));
    let (failing, _) = api_peer(|_| refusal(ApiErrorKind::Failed, "the table broke"))?;
    assert_eq!(
        host_error(host(failing.directory())?.list()),
        "live session list failed: the table broke"
    );
    // a listing cut short never reads as the sessions it left out being gone (upstream's `dd3ff080`)
    let cut_listing = || {
        Answer::Cut(ApiResponse::Sessions(vec![SessionRecord {
            name: "ngterm-00112233445566778899aabbccddeeff".to_owned(),
            clients: 1,
            leader_pid: Some(42),
            created_at: 0,
        }]))
    };
    let broken_answers: [fn() -> Answer; 4] = [
        || Answer::Reply(Ok(ApiResponse::Done)),
        || Answer::WrongId(ApiResponse::Sessions(Vec::new())),
        || Answer::Close,
        cut_listing,
    ];
    for answer in broken_answers {
        let (broken, _) = api_peer(move |_| answer())?;
        let message = host_error(host(broken.directory())?.list());
        assert!(
            message.starts_with("live session list failed: "),
            "a broken answer must not read as an empty namespace: {message}"
        );
    }
    Ok(())
}

fn kill_peer() -> TestResult<(peer::Peer, peer::Calls)> {
    api_peer(|request| {
        let ApiRequest::Kill { names, .. } = request else {
            return Answer::Close;
        };
        let outcome = |name: &str| match name {
            "ngterm-live" => ngterm_session::protocol::KillOutcome::Killed,
            "ngterm-gone" => ngterm_session::protocol::KillOutcome::Gone,
            _ => ngterm_session::protocol::KillOutcome::Failed("signal refused".to_owned()),
        };
        let results = names
            .iter()
            .filter(|name| *name != "ngterm-unanswered")
            .map(|name| KillResult {
                name: name.clone(),
                outcome: outcome(name),
            })
            .collect();
        Answer::Reply(Ok(ApiResponse::Killed(results)))
    })
}

#[test]
fn a_kill_maps_every_outcome_and_forces_only_when_asked() -> TestResult {
    let (peer, log) = kill_peer()?;
    let host = host(peer.directory())?;
    assert_eq!(host.kill("ngterm-live", false), KillOutcome::Killed);
    assert_eq!(host.kill("ngterm-gone", true), KillOutcome::StaleSocket);
    assert_eq!(
        host.kill("ngterm-stuck", true),
        KillOutcome::Failed("signal refused".to_owned())
    );
    assert_eq!(
        host.kill("ngterm-unanswered", true),
        KillOutcome::Failed("the live session server answered no kill result for ngterm-unanswered".to_owned())
    );
    let kill = |name: &str, force| ApiRequest::Kill {
        names: vec![name.to_owned()],
        force,
    };
    assert_eq!(
        calls(&log),
        [
            kill("ngterm-live", false),
            kill("ngterm-gone", true),
            kill("ngterm-stuck", true),
            kill("ngterm-unanswered", true)
        ]
    );
    // no server: nothing was left to kill
    let none = tempfile::tempdir()?;
    assert_eq!(
        self::host(&none.path().join("live"))?.kill(NAME, true),
        KillOutcome::StaleSocket
    );
    let (failing, _) = api_peer(|_| Answer::Close)?;
    assert!(matches!(
        self::host(failing.directory())?.kill(NAME, true),
        KillOutcome::Failed(reason) if reason.contains("connection")
    ));
    Ok(())
}

#[test]
fn a_batch_kill_forces_every_distinct_name_once() -> TestResult {
    let (peer, log) = kill_peer()?;
    let host = host(peer.directory())?;
    let names = ["ngterm-live", "ngterm-gone", "ngterm-live"].map(str::to_owned);
    assert!(host.kill_batch(&names));
    assert_eq!(
        calls(&log),
        [ApiRequest::Kill {
            names: vec!["ngterm-live".to_owned(), "ngterm-gone".to_owned()],
            force: true
        }]
    );
    assert!(host.kill_batch(&[]));
    assert_eq!(calls(&log).len(), 1, "nothing to kill sends nothing");
    assert!(
        !host.kill_batch(&["ngterm-live".to_owned(), "ngterm-stuck".to_owned()]),
        "a failed kill fails the batch"
    );
    let (failing, _) = api_peer(|_| refusal(ApiErrorKind::Failed, "boom"))?;
    assert!(!self::host(failing.directory())?.kill_batch(&[NAME.to_owned()]));
    let none = tempfile::tempdir()?;
    assert!(self::host(&none.path().join("live"))?.kill_batch(&[NAME.to_owned()]));
    Ok(())
}

#[test]
fn the_screen_reads_the_servers_terminal_and_a_failure_is_never_a_blank_screen() -> TestResult {
    let (peer, log) = api_peer(|request| match request {
        ApiRequest::Screen { name, .. } if name == "ngterm-a" => Answer::Reply(Ok(ApiResponse::Screen(Screen {
            revision: 7,
            columns: 101,
            rows: 33,
            cursor_column: 2,
            cursor_row: 9,
            alternate: true,
            text: "> draft".to_owned(),
        }))),
        ApiRequest::Screen { name, .. } => {
            refusal(ApiErrorKind::NoSuchSession, &format!("no live session named {name:?}"))
        }
        _ => Answer::Close,
    })?;
    let host = host(peer.directory())?;
    let active = host.screen("ngterm-a", false)?;
    host.screen("ngterm-a", true)?;
    assert_eq!(
        calls(&log),
        [
            ApiRequest::Screen {
                name: "ngterm-a".to_owned(),
                all: false
            },
            ApiRequest::Screen {
                name: "ngterm-a".to_owned(),
                all: true
            }
        ]
    );
    assert_eq!(
        active,
        LiveScreen {
            revision: 7,
            columns: 101,
            rows: 33,
            cursor_column: 2,
            cursor_row: 9,
            alternate: true,
            text: "> draft".to_owned(),
        }
    );
    assert_eq!(
        host_error(host.screen("ngterm-b", false)),
        "live session screen failed: no live session named \"ngterm-b\""
    );
    let (wrong, _) = api_peer(|_| Answer::Reply(Ok(ApiResponse::Done)))?;
    assert!(self::host(wrong.directory())?.screen("ngterm-a", false).is_err());
    let none = tempfile::tempdir()?;
    assert!(
        host_error(self::host(&none.path().join("live"))?.screen("ngterm-a", false))
            .starts_with("live session screen failed: no live session server runs at ")
    );
    Ok(())
}

#[test]
fn typing_sends_the_exact_bytes_and_reports_a_rejection() -> TestResult {
    let (peer, log) = api_peer(|request| match request {
        ApiRequest::Type { name, .. } if name == "ngterm-full" => {
            refusal(ApiErrorKind::Failed, "the session's input queue is full")
        }
        _ => Answer::Reply(Ok(ApiResponse::Done)),
    })?;
    let host = host(peer.directory())?;
    host.type_input("ngterm-a", b"\r")?;
    assert_eq!(
        calls(&log),
        [ApiRequest::Type {
            name: "ngterm-a".to_owned(),
            data: b"\r".to_vec()
        }],
        "a lone Return must reach the server"
    );
    assert_eq!(
        host_error(host.type_input("ngterm-full", b"a")),
        "live session type failed: the session's input queue is full"
    );
    let none = tempfile::tempdir()?;
    assert!(
        self::host(&none.path().join("live"))?
            .type_input("ngterm-a", b"a")
            .is_err()
    );
    Ok(())
}

#[test]
fn a_silent_server_fails_each_call_within_the_timeout() -> TestResult {
    let (peer, log) = api_peer(|_| Answer::Silent)?;
    let host = host(peer.directory())?.with_timeout(Duration::from_millis(300));
    let started = Instant::now();
    assert!(host.list().is_err());
    assert!(host.screen(NAME, false).is_err());
    assert!(host.type_input(NAME, b"x").is_err());
    assert!(matches!(host.kill(NAME, true), KillOutcome::Failed(_)));
    assert!(!host.kill_batch(&[NAME.to_owned()]));
    // a kill waits KILL_WAIT more, which a server answers within once the programs ended
    let bound = Duration::from_secs(10) + KILL_WAIT * 2;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= KILL_WAIT * 2 && elapsed < bound,
        "{elapsed:?} for five calls"
    );
    assert_eq!(calls(&log).len(), 5, "each call reached the server once, never retried");
    Ok(())
}

#[test]
fn a_bounded_listing_fails_at_its_own_timeout_rather_than_the_hosts() -> TestResult {
    let (peer, log) = api_peer(|_| Answer::Silent)?;
    // the host keeps the client's 3 s; the quit capture's listing asks for less
    let host = host(peer.directory())?;
    let started = Instant::now();
    assert!(host.list_within(Duration::from_millis(300)).is_err());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the listing's own timeout bounds it: {:?}",
        started.elapsed()
    );
    assert_eq!(calls(&log), [ApiRequest::List]);
    Ok(())
}

#[test]
fn a_reply_trickling_in_fails_the_call_at_its_timeout() -> TestResult {
    // a reply of some twenty bytes, one every 150 ms: each read is quick, the whole reply some three seconds
    let (peer, log) = api_peer(|_| Answer::Trickle {
        response: ApiResponse::Sessions(Vec::new()),
        pause: Duration::from_millis(150),
    })?;
    let host = host(peer.directory())?.with_timeout(Duration::from_millis(300));
    let started = Instant::now();
    assert!(host.list().is_err(), "a reply past the timeout is a failed call");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the timeout bounds the whole call: {:?}",
        started.elapsed()
    );
    assert_eq!(calls(&log).len(), 1);
    Ok(())
}

#[test]
fn availability_is_an_executable_session_binary() -> TestResult {
    assert!(!ServerHost::new("/nonexistent/ngterm-session", "/tmp/live").is_available());
    assert!(ServerHost::new(std::env::current_exe()?, "/tmp/live").is_available());
    Ok(())
}

/// A shell (pid 10) whose terminal's foreground is its job (pid 11, a group of its own and its child), which both the
/// Unix and the Windows rule find.
fn job_table() -> Vec<ProcessEntry> {
    let shell = ProcessRecord {
        pid: 10,
        started: 1,
        group: 10,
        foreground: 11,
    };
    let job = ProcessRecord {
        pid: 11,
        started: 2,
        group: 11,
        foreground: 11,
    };
    vec![
        ProcessEntry {
            record: shell,
            parent: 1,
            activity: Activity::Running,
        },
        ProcessEntry {
            record: job,
            parent: 10,
            activity: Activity::Running,
        },
    ]
}

#[test]
fn a_restarts_job_is_read_and_signalled_through_the_hosts_own_process_table() {
    let signalled: Arc<Mutex<Vec<(Signal, i32)>>> = Arc::default();
    let sink = Arc::clone(&signalled);
    let sweeper = Sweeper::new(
        Box::new(|| Some(job_table())),
        Box::new(move |signal, record| {
            sink.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((signal, record.pid));
        }),
    );
    // no server runs: the job calls do not need one
    let host = ServerHost::new("/nonexistent/ngterm-session", "/nonexistent/live").with_sweeper(sweeper);
    let job = host.foreground_job(10).unwrap_or_default();
    assert_eq!(job.iter().map(|record| record.pid).collect::<Vec<_>>(), [11]);
    assert!(host.job_running(&job));
    host.end_job(&job);
    assert_eq!(
        *signalled.lock().unwrap_or_else(PoisonError::into_inner),
        [(Signal::Kill, 11)]
    );
    let unreadable = ServerHost::new("/nonexistent/ngterm-session", "/nonexistent/live")
        .with_sweeper(Sweeper::new(Box::new(|| None), Box::new(|_, _| {})));
    assert_eq!(
        unreadable.foreground_job(10),
        None,
        "an unreadable table is not \"no job\""
    );
    assert!(unreadable.job_running(&job), "an unreadable table counts as running");
}

// ---------------------------------------------------------------------------------------------------------------------
// Against a real server
// ---------------------------------------------------------------------------------------------------------------------

/// Creates the session `name` running `spec` through the client library, then detaches, as zmx's `run -d` did.
fn create_detached(server: &Server, name: &str, spec: SessionSpec) -> TestResult {
    let mut attachment = Client::new(server.directory()).attach(AttachRequest {
        name: name.to_owned(),
        create: Some(spec),
        size: SIZE,
        managed: None,
        metadata: ReplyMetadata::default(),
    })?;
    // the snapshot is in: the session runs
    while !matches!(attachment.reader.recv()?, Some(AttachEvent::SnapshotEnd)) {}
    attachment.writer.detach()?;
    while attachment.reader.recv()?.is_some() {}
    Ok(())
}

/// Wait for `name` in the host's listing; its record.
fn listed(host: &ServerHost, name: &str) -> TestResult<LiveSessionRecord> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(record) = host
            .list()?
            .into_iter()
            .find(|record| record.name == name && record.clients == Some(0))
        {
            return Ok(record);
        }
        assert!(Instant::now() < deadline, "{name} never listed detached");
        thread::sleep(Duration::from_millis(50));
    }
}

/// Wait until the host's listing no longer holds `name`.
fn unlisted(host: &ServerHost, name: &str) -> TestResult {
    let deadline = Instant::now() + PATIENCE;
    while host.list()?.iter().any(|record| record.name == name) {
        assert!(Instant::now() < deadline, "{name} is still listed");
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[test]
fn the_host_lists_reads_types_into_and_kills_a_real_session() -> TestResult {
    let server = Server::start()?;
    let host = host(server.directory())?;
    assert!(host.is_available());
    assert_eq!(host.list()?, Vec::new(), "an empty namespace is an answer");

    create_detached(&server, NAME, shell())?;
    let record = listed(&host, NAME)?;
    assert!(record.leader_pid.is_some_and(|pid| pid > 0));
    assert!(record.created_at.is_some_and(|created| created > 0));

    host.type_input(NAME, format!("{}\r", tagged("typed-42")).as_bytes())?;
    let deadline = Instant::now() + PATIENCE;
    loop {
        let screen = host.screen(NAME, false)?;
        assert!(screen.columns > 0 && screen.rows > 0);
        if screen.text.contains("got:typed-42") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "typed input never reached the screen: {:?}",
            screen.text
        );
        thread::sleep(Duration::from_millis(50));
    }
    assert!(host.screen(NAME, true)?.text.contains("got:typed-42"));

    assert_eq!(host.kill(NAME, true), KillOutcome::Killed);
    unlisted(&host, NAME)?;
    assert!(
        host.screen(NAME, false).is_err(),
        "a gone session is never a blank screen"
    );
    assert!(host.type_input(NAME, b"x").is_err());
    assert_eq!(
        host.kill(NAME, true),
        KillOutcome::StaleSocket,
        "nothing was left to kill"
    );
    drop(host);
    assert_eq!(server.stopped()?, StopReason::Idle);
    Ok(())
}

/// A peer that answers every kill of `NAME` with `outcome`.
fn killing_peer(outcome: ngterm_session::protocol::KillOutcome) -> TestResult<(peer::Peer, peer::Calls)> {
    api_peer(move |_| {
        Answer::Reply(Ok(ApiResponse::Killed(vec![KillResult {
            name: NAME.to_owned(),
            outcome: outcome.clone(),
        }])))
    })
}

/// A pane closed before its attach is over: the kill finds nothing, and the attach must end the session it creates. The
/// caller of a single kill keeps the pane unless the session was killed, so its attach goes on.
#[test]
fn an_attach_ends_its_session_only_if_the_pane_is_gone() -> TestResult {
    use ngterm_session::protocol::KillOutcome as Served;
    let busy = || Served::Failed("busy".to_owned());
    for (outcome, closed, ends) in [
        (Served::Gone, true, true),
        (busy(), true, true),
        (Served::Killed, false, true),
        (Served::Gone, false, false),
        (busy(), false, false),
    ] {
        let case = format!("{outcome:?}, pane closed: {closed}");
        let (peer, log) = killing_peer(outcome)?;
        let creating = Creating::begin(Client::new(peer.directory()), NAME);
        let host = host(peer.directory())?;
        if closed {
            host.kill_batch(&[NAME.to_owned()]);
        } else {
            host.kill(NAME, true);
        }
        let before = calls(&log).len();
        creating.finish();
        assert_eq!(calls(&log).len() - before, usize::from(ends), "{case}");
    }
    Ok(())
}

/// A pane closed while the server does not answer: no kill goes out, and the attach still ends what it creates.
#[test]
fn an_attach_ends_the_session_of_a_disowned_pane() -> TestResult {
    let (peer, log) = killing_peer(ngterm_session::protocol::KillOutcome::Killed)?;
    let creating = Creating::begin(Client::new(peer.directory()), NAME);
    host(peer.directory())?.disown(&[NAME.to_owned()]);
    assert!(calls(&log).is_empty(), "the server was asked");
    creating.finish();
    assert_eq!(calls(&log).len(), 1);
    Ok(())
}

#[test]
fn the_last_opening_or_close_of_a_session_decides_for_all_its_attaches() -> TestResult {
    use ngterm_session::protocol::KillOutcome as Served;
    let (peer, log) = killing_peer(Served::Gone)?;
    let host = host(peer.directory())?;
    let begin = |name| Creating::begin(Client::new(peer.directory()), name);
    let close = || host.kill_batch(&[NAME.to_owned()]);
    let (first, second, other) = (begin(NAME), begin(NAME), begin("ngterm-other"));
    close();
    let reopened = begin(NAME);
    let before = calls(&log).len();
    first.finish();
    assert_eq!(calls(&log).len(), before, "the reopened pane wants the session");
    close();
    let before = calls(&log).len();
    second.finish();
    reopened.finish();
    other.finish();
    assert_eq!(calls(&log).len(), before + 2, "closed again");
    Ok(())
}

#[test]
fn a_reopened_pane_attaches_only_after_the_earlier_attach_ended_the_session() -> TestResult {
    let (arrived, ending) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let released = Mutex::new(released);
    let (peer, _) = api_peer(move |_| {
        let _ = arrived.send(());
        let _ = released
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv_timeout(PATIENCE);
        Answer::Close
    })?;
    let client = Client::new(peer.directory()).with_timeout(PATIENCE);
    let closed = Creating::begin(client.clone(), NAME);
    release.send(())?;
    host(peer.directory())?.kill_batch(&[NAME.to_owned()]);
    ending.recv_timeout(PATIENCE)?;
    let finishing = thread::spawn(move || closed.finish());
    ending.recv_timeout(PATIENCE)?;

    let reopened = Creating::begin(client, NAME);
    let (tell, heard) = mpsc::channel();
    let waiting = thread::spawn(move || {
        reopened.wait_for_earlier();
        let _ = tell.send(());
    });
    assert!(
        heard.recv_timeout(Duration::from_millis(200)).is_err(),
        "it would attach to the session that ends"
    );
    release.send(())?;
    heard.recv_timeout(PATIENCE)?;
    finishing.join().map_err(|_| "the finish panicked")?;
    waiting.join().map_err(|_| "the wait panicked")?;
    Ok(())
}

/// A server that an update left behind refuses the new build's attach and its other calls, and its sessions can still be
/// listed and ended: the launch reap, `live.list` and the reset work on them.
#[test]
fn the_host_lists_and_kills_the_sessions_of_a_server_that_predates_the_protocol() -> TestResult {
    let server = Server::start()?;
    create_detached(&server, NAME, shell())?;
    let (_root, front) = peer::namespace()?;
    let older = older::OlderServer::start(&front, server.directory())?;
    older.grow_old(false)?;
    let host = host(&front)?;

    let refused = Client::new(&front).attach(AttachRequest {
        name: NAME.to_owned(),
        create: None,
        size: SIZE,
        managed: None,
        metadata: ReplyMetadata::default(),
    });
    assert!(refused.is_err_and(|error| error.to_string().contains("predates this build")));
    let typed = host_error(host.type_input(NAME, b"x"));
    assert!(typed.contains("predates this build"), "{typed}");

    let record = listed(&host, NAME)?;
    assert!(record.leader_pid.is_some_and(|pid| pid > 0));
    assert!(
        record.outdated_server,
        "a server that refuses this build's attach runs it"
    );
    assert_eq!(host.kill(NAME, true), KillOutcome::Killed);
    unlisted(&host, NAME)?;
    drop(older);
    assert_eq!(server.stopped()?, StopReason::Idle);
    Ok(())
}

/// Upstream #972 on macOS: the sessions of a server left from an earlier login are marked, and a client of a later
/// login retires that server once it holds no session, disconnecting its other clients and starting its own (the login
/// is set here, since one test process has one).
#[test]
fn a_server_of_an_earlier_login_marks_its_sessions_and_is_retired_once_it_holds_none() -> TestResult {
    use ngterm_session::endpoint::Endpoint;
    use ngterm_session::protocol::{ApiCall, ApiReply, Hello, PROTOCOL_VERSION, Role, read_frame, write_message};
    use ngterm_session::server::spawn::{StartOptions, connect_existing, connect_or_start};

    let (earlier, later) = (Some(100_001), Some(100_002));
    let server = Server::start_in(earlier)?;
    create_detached(&server, NAME, shell())?;
    let marked = |login| -> TestResult<bool> {
        let records = host(server.directory())?.with_login(login).list()?;
        Ok(records.iter().any(|record| record.name == NAME && record.earlier_host))
    };
    assert!(marked(later)?, "a later login sees an earlier host");
    assert!(!marked(earlier)?, "its own login does not");
    assert!(!marked(None)?, "an unknown login never does");

    let endpoint = Endpoint::new(server.directory());
    let hello = Hello {
        role: Role::Api,
        build: "client-test".to_owned(),
        capabilities: Vec::new(),
    };
    let options = StartOptions {
        build: None,
        login: later,
        ..StartOptions::new(support::exe())
    };
    let held = connect_or_start(&endpoint, &hello, &options)?;
    assert_eq!(
        held.welcome.pid,
        std::process::id(),
        "a server that holds a session stays"
    );
    assert!(held.spawned.is_empty());
    drop(held);

    assert_eq!(host(server.directory())?.kill(NAME, true), KillOutcome::Killed);
    let other = connect_existing(&endpoint, &hello, PATIENCE)?.ok_or("no server")?;
    assert_eq!(other.welcome.pid, std::process::id());
    let (read, closed) = std::sync::mpsc::channel();
    let mut stream = other.stream;
    // a served call shows the server registered the connection, so its retire disconnects it
    write_message(
        &mut stream,
        &ApiCall {
            id: 1,
            request: ApiRequest::List,
        },
    )?;
    let reply = read_frame(&mut stream)?.message::<ApiReply>(PROTOCOL_VERSION)?;
    assert!(matches!(reply.result, Ok(ApiResponse::Sessions(_))), "{reply:?}");
    thread::spawn(move || read.send(read_frame(&mut stream).is_err()));
    let fresh = connect_or_start(&endpoint, &hello, &options)?;
    assert_eq!(
        closed.recv_timeout(PATIENCE),
        Ok(true),
        "the retired server disconnects a client it still had"
    );
    assert_ne!(
        fresh.welcome.pid,
        std::process::id(),
        "the empty earlier server was retired"
    );
    assert_eq!(fresh.started_here().map(|started| started.pid), Some(fresh.welcome.pid));
    drop(fresh);
    assert_eq!(server.stopped()?, StopReason::Retired);
    Ok(())
}

/// The names the server itself lists, as it holds them.
fn raw_names(server: &Server) -> TestResult<Vec<String>> {
    let mut api = Client::new(server.directory()).api()?.ok_or("no server")?;
    Ok(api.list()?.into_iter().map(|session| session.name).collect())
}

/// Waits until `name` is typed into and its screen shows it, `tag` naming the line.
fn typed_through(host: &ServerHost, name: &str, tag: &str) -> TestResult {
    host.type_input(name, format!("{}\r", tagged(tag)).as_bytes())?;
    let deadline = Instant::now() + PATIENCE;
    while !host.screen(name, false)?.text.contains(&format!("got:{tag}")) {
        assert!(Instant::now() < deadline, "typed input never reached {name}'s screen");
        thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

#[test]
fn a_session_named_before_the_rename_stands_in_for_its_panes_daemon() -> TestResult {
    let server = Server::start()?;
    let host = host(server.directory())?;
    // keeps the server running while the others come and go
    create_detached(&server, KEEPER, shell())?;
    create_detached(&server, LEGACY, shell())?;
    // listed under the name its pane claims, so the inventory counts it as that pane's
    let record = listed(&host, NAME)?;
    assert!(!host.list()?.iter().any(|record| record.name == LEGACY));
    // the pane's attach, creation spec and all, reaches the running program instead of creating a session
    let mut attachment = Client::new(server.directory()).attach(AttachRequest {
        name: NAME.to_owned(),
        create: Some(shell()),
        size: SIZE,
        managed: None,
        metadata: ReplyMetadata::default(),
    })?;
    while !matches!(attachment.reader.recv()?, Some(AttachEvent::SnapshotEnd)) {}
    raw_until(&server, &[LEGACY, KEEPER])?;
    assert_eq!(listed_attached(&host)?, (record.leader_pid, Some(1)));
    attachment.writer.detach()?;
    while attachment.reader.recv()?.is_some() {}
    // typed into, read and killed under the pane's name
    typed_through(&host, NAME, "legacy-1")?;
    assert!(host.screen(NAME, true)?.text.contains("got:legacy-1"));
    assert_eq!(host.kill(NAME, true), KillOutcome::Killed);
    raw_until(&server, &[KEEPER])?;
    // beside a session of the new name (created first: an attach of the new name would reach the old one) it stands
    // in for nothing: listed as it is, and the pane's name is the new one's
    create_detached(&server, NAME, shell())?;
    create_detached(&server, LEGACY, shell())?;
    let mut names: Vec<String> = host.list()?.into_iter().map(|record| record.name).collect();
    names.sort();
    assert_eq!(names, [LEGACY, KEEPER, NAME]);
    assert_eq!(host.kill(NAME, true), KillOutcome::Killed);
    raw_until(&server, &[LEGACY, KEEPER])?;
    // then it stands in again, for a batch kill too (a closed pane's finalizer)
    listed(&host, NAME)?;
    assert!(host.kill_batch(&[NAME.to_owned()]));
    raw_until(&server, &[KEEPER])?;
    assert_eq!(
        host.kill(NAME, true),
        KillOutcome::StaleSocket,
        "nothing was left to kill"
    );
    assert_eq!(host.kill(KEEPER, true), KillOutcome::Killed);
    drop(host);
    assert_eq!(server.stopped()?, StopReason::Idle);
    Ok(())
}

/// Waits until the server itself lists exactly `names`, sorted.
fn raw_until(server: &Server, names: &[&str]) -> TestResult {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let mut raw = raw_names(server)?;
        raw.sort();
        if raw == names {
            return Ok(());
        }
        assert!(Instant::now() < deadline, "the server lists {raw:?}, not {names:?}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// The leader and client count of [`NAME`] as the host lists it, once its count is 1.
fn listed_attached(host: &ServerHost) -> TestResult<(Option<i32>, Option<u32>)> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let record = host.list()?.into_iter().find(|record| record.name == NAME);
        if let Some(record) = record.filter(|record| record.clients == Some(1)) {
            return Ok((record.leader_pid, record.clients));
        }
        assert!(Instant::now() < deadline, "{NAME} never listed attached");
        thread::sleep(Duration::from_millis(20));
    }
}

/// The pids of every process whose environment holds `NGTERM_LIVE_DIR=<directory>`, which every process of the
/// namespace's sessions inherits, as the conformance harness's leftover check reads them.
#[cfg(target_os = "linux")]
fn processes_in(directory: &std::path::Path) -> Vec<u32> {
    let marker = format!("NGTERM_LIVE_DIR={}", directory.display());
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|environ| {
                environ
                    .split(|byte| *byte == 0)
                    .any(|variable| variable == marker.as_bytes())
            })
        })
        .collect()
}

/// The line that runs a long foreground job in [`shell`].
fn long_job() -> &'static str {
    if cfg!(windows) {
        "ping -n 600 127.0.0.1 >nul\r"
    } else {
        "sleep 600\r"
    }
}

#[test]
fn a_forced_batch_kill_leaves_nothing_of_the_namespace_running() -> TestResult {
    let server = Server::start()?;
    let host = host(server.directory())?;
    let names = ["ngterm-one", "ngterm-two"].map(str::to_owned);
    for name in &names {
        create_detached(&server, name, shell())?;
        listed(&host, name)?;
        // a foreground job in each shell, as a pane's program runs
        host.type_input(name, long_job().as_bytes())?;
    }
    thread::sleep(Duration::from_millis(300));
    #[cfg(target_os = "linux")]
    assert!(!processes_in(server.directory()).is_empty());

    // what the pane finalizer and the harness's reap run: one forced batch over the claimed names
    assert!(host.kill_batch(&names));
    for name in &names {
        unlisted(&host, name)?;
    }
    #[cfg(target_os = "linux")]
    {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = processes_in(server.directory());
            if left.is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "processes left in the namespace: {left:?}");
            thread::sleep(Duration::from_millis(50));
        }
    }
    assert_eq!(host.list()?, Vec::new());
    drop(host);
    assert_eq!(server.stopped()?, StopReason::Idle);
    Ok(())
}

/// A restart's calls on a real session: the shell's foreground job read through the host's own process table, then
/// waited for and ended, as `ngterm-core`'s `restart_live` drives them.
#[test]
fn a_real_shells_foreground_job_is_read_waited_for_and_ended() -> TestResult {
    let server = Server::start()?;
    let host = host(server.directory())?;
    let interactive = if cfg!(windows) {
        spec(&["cmd.exe", "/d", "/q", "/k"])
    } else {
        spec(&["/bin/sh", "-i"])
    };
    create_detached(&server, "ngterm-jobs", interactive)?;
    let shell = listed(&host, "ngterm-jobs")?.leader_pid.ok_or("no shell")?;
    host.type_input("ngterm-jobs", long_job().as_bytes())?;
    let deadline = Instant::now() + PATIENCE;
    let job = loop {
        match host.foreground_job(shell) {
            Some(job) if !job.is_empty() => break job,
            _ => {}
        }
        assert!(Instant::now() < deadline, "the job never started");
        thread::sleep(Duration::from_millis(50));
    };
    assert!(job.iter().all(|process| process.pid != shell), "{job:?}");
    assert!(host.job_running(&job));
    host.end_job(&job);
    let deadline = Instant::now() + PATIENCE;
    while host.job_running(&job) {
        assert!(Instant::now() < deadline, "the job outlived its end");
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(host.kill("ngterm-jobs", true), KillOutcome::Killed);
    drop(host);
    assert_eq!(server.stopped()?, StopReason::Idle);
    Ok(())
}

/// An app that quits right after a close leaves its kill to the server, also when that ends the server's last session.
#[cfg(unix)]
#[test]
fn a_kill_of_the_last_session_is_done_when_its_client_leaves_before_the_answer() -> TestResult {
    use ngterm_session::endpoint::Endpoint;
    use ngterm_session::protocol::{ApiCall, Hello, Role, write_message};
    use ngterm_session::server::spawn::connect_existing;

    let server = Server::start()?;
    let host = host(server.directory())?;
    create_detached(
        &server,
        "ngterm-last",
        support::script("trap '' HUP; echo ready; while :; do sleep 1; done"),
    )?;
    let program = u32::try_from(listed(&host, "ngterm-last")?.leader_pid.ok_or("no program")?)?;
    let deadline = Instant::now() + PATIENCE;
    while !host.screen("ngterm-last", false)?.text.contains("ready") {
        assert!(Instant::now() < deadline, "the program did not start");
        thread::sleep(Duration::from_millis(20));
    }
    let hello = Hello {
        role: Role::Api,
        build: "client-test".to_owned(),
        capabilities: Vec::new(),
    };
    let mut stream = connect_existing(&Endpoint::new(server.directory()), &hello, PATIENCE)?
        .ok_or("no server")?
        .stream;
    write_message(
        &mut stream,
        &ApiCall {
            id: 1,
            request: ApiRequest::Kill {
                names: vec!["ngterm-last".to_owned()],
                force: true,
            },
        },
    )?;
    drop((stream, host));
    support::wait_for_exit(program, "the program of the killed session");
    assert_eq!(server.stopped()?, StopReason::Idle);
    Ok(())
}

/// A foreground program that starts another one on the hangup and exits: the restart waits for that one too, and ends
/// it, though it was not there when the job was read.
#[cfg(unix)]
#[test]
fn a_program_that_the_job_starts_on_the_hangup_is_waited_for_and_ended() -> TestResult {
    let root = tempfile::tempdir()?;
    let (script, ready, late) = (
        root.path().join("job.sh"),
        root.path().join("ready"),
        root.path().join("late"),
    );
    std::fs::write(
        &script,
        format!(
            "trap 'trap \"\" HUP; sleep 300 </dev/null >/dev/null 2>&1 & echo $! >\"{late}.part\"; mv \"{late}.part\" \
             \"{late}\"; exit 0' HUP\n: >\"{ready}\"\nwhile :; do sleep 0.05; done\n",
            late = late.display(),
            ready = ready.display()
        ),
    )?;
    let server = Server::start()?;
    let host = host(server.directory())?;
    create_detached(&server, "ngterm-late", job_control_shell())?;
    let shell = listed(&host, "ngterm-late")?.leader_pid.ok_or("no shell")?;
    host.type_input("ngterm-late", format!("sh '{}'\r", script.display()).as_bytes())?;
    support::wait_for("the program's trap", || ready.exists(), |set| *set);
    let job = running_job(&host, shell);

    assert_eq!(host.kill("ngterm-late", true), KillOutcome::Killed);
    support::wait_for("the late program", || late.exists(), |started| *started);
    let started: i32 = std::fs::read_to_string(&late)?.trim().parse()?;
    let reap = Reap(started);
    assert!(job.iter().all(|process| process.pid != started), "{job:?}");
    support::wait_for(
        "the end of the members that were read",
        || ngterm_session::job::read_table().unwrap_or_default(),
        |table| {
            let ended = |process: &ProcessRecord| table.iter().all(|entry| entry.record.pid != process.pid);
            job.iter().all(ended)
        },
    );
    assert!(host.job_running(&job), "the late program is not of the job");
    host.end_job(&job);
    support::wait_for("the late program's end", || host.job_running(&job), |running| !running);
    // its pid may be another process's by now
    std::mem::forget(reap);
    drop(host);
    assert_eq!(server.stopped()?, StopReason::Idle);
    Ok(())
}

/// The interactive shell whose typed jobs each get a process group of their own, as a pane's programs do.
#[cfg(unix)]
fn job_control_shell() -> SessionSpec {
    spec(&["/bin/sh", "-i"])
}

/// The non-empty foreground job of `shell`, once it started.
#[cfg(unix)]
fn running_job(host: &ServerHost, shell: i32) -> Vec<ProcessRecord> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match host.foreground_job(shell) {
            Some(job) if !job.is_empty() => return job,
            _ => {}
        }
        assert!(Instant::now() < deadline, "the job of {shell} never started");
        thread::sleep(Duration::from_millis(50));
    }
}

/// Sends `signal` to `pid`.
#[cfg(unix)]
fn signal(pid: i32, signal: i32) {
    // SAFETY: the signal targets only a process of this test's private namespace.
    assert_eq!(unsafe { libc::kill(pid, signal) }, 0, "signal {signal} to {pid}");
}

/// Upstream #1043 and #1101: a stopped daemon made `zmx list` time out, and every read of a pane leader with it.
/// Here the server keeps each session's child itself, so a stopped session leaves the reads of the others whole: the
/// quit capture's bounded listing, the foreground job a tree, restart or Duplicate as Companion reads, and the
/// hangup a kill sends to the foreground job.
#[cfg(unix)]
#[test]
fn a_stopped_session_leaves_the_others_leaders_and_jobs_readable() -> TestResult {
    let root = tempfile::tempdir()?;
    let raw = root.path().join("raw");
    let server = Server::start()?;
    let host = host(server.directory())?;
    create_detached(&server, "ngterm-stopped", job_control_shell())?;
    create_detached(&server, "ngterm-running", job_control_shell())?;
    let stopped = listed(&host, "ngterm-stopped")?.leader_pid.ok_or("no stopped shell")?;
    let running = listed(&host, "ngterm-running")?.leader_pid.ok_or("no running shell")?;
    // a canonical terminal on Linux drops what a line cannot hold, a raw one keeps it
    let line = format!("stty raw -echo; : > '{}'\r", raw.display());
    host.type_input("ngterm-stopped", line.as_bytes())?;
    let deadline = Instant::now() + PATIENCE;
    while !raw.exists() {
        assert!(
            Instant::now() < deadline,
            "the stopped shell never set its terminal raw"
        );
        thread::sleep(Duration::from_millis(50));
    }
    host.type_input("ngterm-running", long_job().as_bytes())?;
    let job = running_job(&host, running);
    signal(stopped, libc::SIGSTOP);
    // a raw terminal holds a few KiB; less than the session's input queue (1 MiB), so the rest stays queued
    host.type_input("ngterm-stopped", &vec![b'x'; 256 * 1024])?;

    let started = Instant::now();
    let leaders = leaders_by_name(&host.list_within(ngterm_core::EXIT_LISTING_TIMEOUT)?);
    assert!(
        started.elapsed() < ngterm_core::EXIT_LISTING_TIMEOUT,
        "the quit capture's listing took {:?}",
        started.elapsed()
    );
    assert_eq!(
        leaders,
        [
            ("ngterm-running".to_owned(), running),
            ("ngterm-stopped".to_owned(), stopped)
        ]
        .into(),
    );
    assert_eq!(running_job(&host, running), job, "the running shell's job");
    assert_eq!(
        host.foreground_job(stopped),
        Some(Vec::new()),
        "a stopped shell holding its terminal reads as no job"
    );

    assert_eq!(host.kill("ngterm-running", false), KillOutcome::Killed);
    let deadline = Instant::now() + PATIENCE;
    while host.job_running(&job) {
        assert!(Instant::now() < deadline, "the kill's hangup never ended the job");
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(host.kill("ngterm-stopped", true), KillOutcome::Killed);
    unlisted(&host, "ngterm-stopped")?;
    drop(host);
    assert_eq!(server.stopped()?, StopReason::Idle);
    Ok(())
}

/// Names the job's script to [`orphaned_job_helper_leads_a_terminal`].
#[cfg(unix)]
const ORPHANED_JOB: &str = "T_ORPHANED_JOB";

/// Set when [`orphaned_job_helper_leads_a_terminal`] is to ignore the hangup.
#[cfg(unix)]
const IGNORES_HANGUP: &str = "T_IGNORES_HANGUP";

/// Not a test of its own: the program of [`kill_with_a_stopped_job`]'s session. It gives its terminal's foreground to
/// a job whose parent is gone. The kernel continues a stopped job only as its group becomes orphaned, so a stop of
/// this one lasts past the program's end, as the stop in upstream's #1160 did.
#[cfg(unix)]
#[test]
#[ignore = "the stopped job tests' session leader"]
fn orphaned_job_helper_leads_a_terminal() {
    use std::os::unix::process::CommandExt as _;

    let Some(script) = std::env::var_os(ORPHANED_JOB) else {
        return;
    };
    let mut parent = std::process::Command::new("/bin/sh")
        .args(["-c", "/bin/sh \"$0\" &"])
        .arg(script)
        .process_group(0)
        .spawn()
        .unwrap();
    let group = libc::pid_t::try_from(parent.id()).unwrap();
    parent.wait().unwrap();
    if std::env::var_os(IGNORES_HANGUP).is_some() {
        // only now: the job would inherit it, and its trap would then have no effect
        // SAFETY: `signal` takes no memory, and `SIG_IGN` runs no handler.
        assert_ne!(unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) }, libc::SIG_ERR);
    }
    // SAFETY: `tcsetpgrp` takes no memory; the group is this session's, held by the job.
    assert_eq!(unsafe { libc::tcsetpgrp(0, group) }, 0);
    // longer than the test, which ends this process; without that it ends by itself, also if it ignores the hangup
    thread::sleep(PATIENCE * 4);
}

/// Ends the job when the test does, however it ends.
#[cfg(unix)]
struct Reap(i32);

#[cfg(unix)]
impl Drop for Reap {
    fn drop(&mut self) {
        // SAFETY: the signal targets only this test's own job, which nothing reaps while the test runs it.
        unsafe { libc::kill(self.0, libc::SIGKILL) };
    }
}

/// How [`kill_with_a_stopped_job`] ends its session.
#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum StoppedJobKill {
    Plain,
    /// Forced; the leader ends on the hangup.
    Forced,
    /// Forced; the leader ignores the hangup, so only the kill after the grace ends it.
    ForcedAfterGrace,
}

/// Kills a session whose foreground job is stopped and catches `SIGHUP`: the job gets to run its handler.
#[cfg(unix)]
fn kill_with_a_stopped_job(how: StoppedJobKill) -> TestResult {
    let root = tempfile::tempdir()?;
    let (script, ready) = (root.path().join("job.sh"), root.path().join("ready"));
    let hung_up = root.path().join("hup");
    std::fs::write(
        &script,
        format!(
            "trap ': > \"{}\"; exit 0' HUP\n: > \"{}\"\nwhile :; do :; done\n",
            hung_up.display(),
            ready.display()
        ),
    )?;
    let server = Server::start_with(|config| {
        if how == StoppedJobKill::Forced {
            // the leader's exit is then always seen within the grace, also on a slow machine
            config.kill_grace = PATIENCE;
        }
    })?;
    let host = host(server.directory())?;
    let executable = std::env::current_exe()?;
    let mut leader = spec(&[
        executable.to_str().ok_or("the test's path is not UTF-8")?,
        "--ignored",
        "--exact",
        "orphaned_job_helper_leads_a_terminal",
    ]);
    leader
        .env
        .push((ORPHANED_JOB.to_owned(), script.to_string_lossy().into_owned()));
    if how == StoppedJobKill::ForcedAfterGrace {
        leader.env.push((IGNORES_HANGUP.to_owned(), "1".to_owned()));
    }
    create_detached(&server, "ngterm-stopped-job", leader)?;
    let shell = listed(&host, "ngterm-stopped-job")?.leader_pid.ok_or("no leader")?;
    support::wait_for("the job's trap", || ready.exists(), |set| *set);
    let job = running_job(&host, shell);
    let [process] = job[..] else {
        return Err(format!("not one process: {job:?}").into());
    };
    let reap = Reap(process.pid);
    signal(process.pid, libc::SIGSTOP);
    support::wait_for(
        "the job's stop",
        || ngterm_session::job::read_table().unwrap_or_default(),
        |table| {
            table
                .iter()
                .any(|entry| entry.record.pid == process.pid && entry.activity == Activity::Stopped)
        },
    );

    let force = how != StoppedJobKill::Plain;
    assert_eq!(host.kill("ngterm-stopped-job", force), KillOutcome::Killed);
    support::wait_for("the job's hangup handler", || hung_up.exists(), |ran| *ran);
    support::wait_for("the job's end", || host.job_running(&job), |running| !running);
    // its pid may be another process's by now
    std::mem::forget(reap);
    drop(host);
    assert_eq!(server.stopped()?, StopReason::Idle);
    Ok(())
}

/// Upstream's #1160: a stopped job keeps the hangup pending, so it sat stopped and orphaned.
#[cfg(unix)]
#[test]
fn a_kill_continues_the_stopped_job_its_shell_left() -> TestResult {
    kill_with_a_stopped_job(StoppedJobKill::Plain)
}

/// The same for a forced kill, which hangs the job up with the shell.
#[cfg(unix)]
#[test]
fn a_forced_kill_lets_a_stopped_job_act_on_the_hangup() -> TestResult {
    kill_with_a_stopped_job(StoppedJobKill::Forced)
}

/// The same when the shell outlives the grace: the job is continued after the kill of the shell.
#[cfg(unix)]
#[test]
fn a_forced_kill_continues_the_stopped_job_of_a_shell_that_ignores_the_hangup() -> TestResult {
    kill_with_a_stopped_job(StoppedJobKill::ForcedAfterGrace)
}

#[cfg(unix)]
fn leaders_by_name(records: &[LiveSessionRecord]) -> std::collections::BTreeMap<String, i32> {
    records
        .iter()
        .filter_map(|record| Some((record.name.clone(), record.leader_pid?)))
        .collect()
}

/// The kernel keeps 15 bytes of a program's name in `/proc/<pid>/stat`, even when that cuts a UTF-8 character: a job
/// so named is still read as the shell's foreground job.
#[cfg(target_os = "linux")]
#[test]
fn a_job_whose_name_the_kernel_cut_inside_a_character_is_still_read() -> TestResult {
    let root = tempfile::tempdir()?;
    // fourteen ASCII bytes, then an `é` the kernel cuts after its first byte
    let program = root.path().join("abcdefghijklmn\u{e9}-sh");
    ngterm_host::fakes::copy_executable(std::path::Path::new("/bin/sh"), &program)?;
    let pid_file = root.path().join("job.pid");
    let server = Server::start()?;
    let host = host(server.directory())?;
    create_detached(&server, "ngterm-cut", job_control_shell())?;
    let shell = listed(&host, "ngterm-cut")?.leader_pid.ok_or("no shell")?;
    let line = format!(
        "'{}' -c 'echo $$ > {}; sleep 600; :'\r",
        program.display(),
        pid_file.display()
    );
    host.type_input("ngterm-cut", line.as_bytes())?;
    let deadline = Instant::now() + PATIENCE;
    let pid: i32 = loop {
        if let Some(pid) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "the job never wrote its pid");
        thread::sleep(Duration::from_millis(20));
    };
    // the job writes its pid after its exec, so its name is already cut
    let job = running_job(&host, shell);
    let stat = std::fs::read(format!("/proc/{pid}/stat"))?;
    assert!(
        stat.windows(16).any(|name| name == b"(abcdefghijklmn\xc3"),
        "the kernel did not cut the name: {}",
        String::from_utf8_lossy(&stat)
    );
    assert!(
        job.iter().any(|process| process.pid == pid && process.group == pid),
        "the cut-name job leads the foreground job: {job:?}"
    );
    assert_eq!(host.kill("ngterm-cut", true), KillOutcome::Killed);
    drop(host);
    assert_eq!(server.stopped()?, StopReason::Idle);
    Ok(())
}
