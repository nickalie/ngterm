use crate::{ClipboardReadRequest, ReadScope};
use std::ffi::OsString;
use std::path::Path;
use wire::DelegatedRequest;

use ngterm_session::cli::{self, Command, REATTACH_WAIT, default_argv, variable as lookup};
use ngterm_session::server::{EXIT_FAILED, EXIT_USAGE};

use super::*;

impl Live {
    /// The single metadata message actually posted by a pane's setter, with no session connected to drain it.
    pub(crate) fn take_posted_metadata(&self) -> ReplyMetadata {
        self.take_told(false)
    }

    pub(crate) fn take_posted_reload(&self) -> ReplyMetadata {
        self.take_told(true)
    }

    fn take_told(&self, reload: bool) -> ReplyMetadata {
        let told = lock(&self.outbox).facts.take().expect("nothing was told");
        assert_eq!((told.size, told.reload), (None, reload));
        told.metadata.unwrap()
    }
}

#[test]
fn identical_config_reloads_are_posted_with_final_facts_and_remembered_for_reconnect() {
    let live = Live::new(ReadPause::new(), 1024, true);
    let metadata = ReplyMetadata {
        color_scheme: Some(wire::ColorScheme::Dark),
        ..ReplyMetadata::default()
    };
    for _ in 0..2 {
        live.config_reloaded(metadata.clone());
        assert_eq!(live.take_posted_reload(), metadata);
        assert_eq!(*lock(&live.metadata), metadata);
    }
    live.update_metadata(metadata);
    assert_eq!(lock(&live.outbox).facts, None, "ordinary facts still deduplicate");
}

fn attach(argv: &[&str]) -> LiveAttach {
    LiveAttach {
        executable: "/opt/ngterm/bin/ngterm-session".to_owned(),
        session: "ngterm-0123".to_owned(),
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        hold: false,
    }
}

/// The app's environment: an outer session's variables, which the launch overrides.
fn base() -> Vec<(String, String)> {
    [
        ("PATH", "/usr/bin"),
        ("NGTERM_LIVE_SESSION", "outer"),
        ("NGTERM_LIVE_MANAGED", "stale"),
        ("GHOSTTY_LOG", "1"),
    ]
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .to_vec()
}

/// A wrapped pane's prepared command: the wrap configuration's variables, as `Host::prepare` sets them.
fn command() -> PaneCommand {
    let dir = std::env::temp_dir().join("ngterm-live-test");
    PaneCommand::new("/bin/sh")
        .cwd(std::env::temp_dir())
        .env("NGTERM_LIVE_DIR", &dir)
        .env("NGTERM_LIVE_SESSION", "")
        .env("NGTERM_LIVE_SESSION_PREFIX", "")
        .env("NGTERM_LIVE_NO_DETACH_KEY", "1")
        .env("NGTERM_LIVE_MANAGED", "n1")
        .env("NGTERM_LIVE_MANAGED_CLAIM", "1")
        .env("SHELL", "/bin/zsh")
        .env_remove("GHOSTTY_LOG")
}

#[test]
fn the_in_process_attach_is_the_one_its_shell_line_runs() {
    for argv in [&[][..], &["/bin/zsh", "-lic", "top"][..]] {
        let attach = attach(argv);
        let command = command();
        let session = resolve(&attach, &command, base(), None).unwrap();
        // the CLI reads its command line…
        let arguments: Vec<OsString> = attach.arguments()[1..].iter().map(OsString::from).collect();
        let Ok(Command::Attach { name, argv: line_argv }) = cli::parse(&arguments) else {
            panic!("not an attach: {arguments:?}");
        };
        // …and its environment, the child's
        let contract = Contract::from_env(|key| lookup(&session.spec.env, key).map(Into::into));
        assert_eq!(session.name, contract.session_name(&name).unwrap());
        assert_eq!(Some(session.directory.clone()), contract.directory);
        assert_eq!(session.managed, contract.managed);
        assert_eq!(
            session.managed,
            Some(Managed {
                nonce: "n1".to_owned(),
                claim: true,
                reclaim: None,
            })
        );
        let expected = if line_argv.is_empty() {
            default_argv(Some(std::ffi::OsStr::new("/bin/zsh")))
        } else {
            line_argv
        };
        assert_eq!(session.spec.argv, expected);
        assert_eq!(session.executable, PathBuf::from(&attach.executable));
        // the session is created in the directory and environment the CLI would have run in
        assert_eq!(
            session.spec.cwd.as_deref(),
            Some(std::env::temp_dir().to_string_lossy().as_ref())
        );
        assert_eq!(lookup(&session.spec.env, "PATH"), Some("/usr/bin"));
        assert_eq!(lookup(&session.spec.env, "NGTERM_LIVE_SESSION"), Some(""));
        assert_eq!(lookup(&session.spec.env, "GHOSTTY_LOG"), None);
        assert!(session.spec.tracked_env.is_empty());
    }
}

#[test]
fn a_held_attach_holds_its_program() {
    let program = LiveAttach {
        hold: true,
        ..attach(&["/bin/sh", "-c", "codex"])
    };
    let session = resolve(&program, &command(), base(), None).unwrap();
    assert_eq!(session.spec.hold, Some(ngterm_core::live::support::ATTACH_HOLD));
    let plain = attach(&["/bin/sh", "-c", "codex"]);
    assert_eq!(resolve(&plain, &command(), base(), None).unwrap().spec.hold, None);
}

#[test]
fn an_attach_the_cli_would_refuse_is_refused_with_its_status() {
    // inside another session (the launch keeps the inherited name)
    let inside = PaneCommand::new("/bin/sh").env("NGTERM_LIVE_DIR", "/tmp/ns");
    let refusal = resolve(&attach(&[]), &inside, base(), None).unwrap_err();
    assert_eq!(refusal.code, EXIT_FAILED);
    assert!(
        refusal
            .message
            .as_deref()
            .is_some_and(|message| message.contains("inside the live session outer")),
        "{refusal:?}"
    );
    // no namespace
    let nowhere = PaneCommand::new("/bin/sh").env("NGTERM_LIVE_SESSION", "");
    let refusal = resolve(&attach(&[]), &nowhere, base(), None).unwrap_err();
    assert_eq!(refusal.code, EXIT_USAGE);
    // no session name
    let unnamed = LiveAttach {
        session: String::new(),
        ..attach(&[])
    };
    assert_eq!(
        resolve(&unnamed, &command(), base(), None).unwrap_err().code,
        EXIT_USAGE
    );
    // the app's directory serves a launch without one
    let here = PaneCommand { cwd: None, ..command() };
    let session = resolve(&attach(&[]), &here, base(), Some(PathBuf::from("/app"))).unwrap();
    assert_eq!(session.spec.cwd.as_deref(), Some("/app"));
    // a relative one is the app's, as a plain pane's child resolves it (the server runs from the filesystem root)
    let relative = command().cwd("work/tree");
    let session = resolve(&attach(&[]), &relative, base(), Some(PathBuf::from("/app"))).unwrap();
    assert_eq!(
        session.spec.cwd.map(PathBuf::from),
        Some(Path::new("/app").join("work").join("tree"))
    );
}

#[test]
fn the_childs_environment_is_the_apps_under_the_launchs() {
    let command = PaneCommand::new("x").env("B", "launch").env("C", "new").env_remove("A");
    let env = child_environment(
        &command,
        [("A", "1"), ("B", "2"), ("D", "4")].map(|(key, value)| (key.to_owned(), value.to_owned())),
    );
    assert_eq!(lookup(&env, "A"), None);
    assert_eq!(lookup(&env, "B"), Some("launch"));
    assert_eq!(lookup(&env, "C"), Some("new"));
    assert_eq!(lookup(&env, "D"), Some("4"));
    assert_eq!(env.iter().filter(|(key, _)| key == "B").count(), 1);
    // where names ignore case a launch's `PATH` replaces the app's `Path`
    let path = child_environment(
        &PaneCommand::new("x").env("PATH", "launch"),
        [("Path".to_owned(), "app".to_owned())],
    );
    if cfg!(windows) {
        assert_eq!(path, [("PATH".to_owned(), "launch".to_owned())]);
    } else {
        assert_eq!(path.len(), 2);
    }
}

#[test]
fn only_whole_kitty_answers_are_kept_for_a_barrier() {
    let mut answers = Vec::new();
    keep_kitty_answer(&mut answers, b"\x1b_Gi=1;OK\x1b\\");
    keep_kitty_answer(&mut answers, b"\x1b[?62;22c");
    keep_kitty_answer(&mut answers, b"\x1b]11;rgb:0000/0000/0000\x1b\\");
    keep_kitty_answer(&mut answers, b"\x1b_Gi=2;ENOENT:gone\x1b\\");
    assert_eq!(answers, b"\x1b_Gi=1;OK\x1b\\\x1b_Gi=2;ENOENT:gone\x1b\\");
    let mut full = vec![b'x'; KITTY_ANSWERS_LIMIT];
    keep_kitty_answer(&mut full, b"\x1b_Gi=3;OK\x1b\\");
    assert_eq!(full.len(), KITTY_ANSWERS_LIMIT, "past the limit an answer is dropped");
}

#[test]
fn input_waits_within_the_write_limit_and_none_is_taken_after_leaving() {
    let live = Live::new(ReadPause::new(), 8, true);
    live.input(b"0123456789").unwrap();
    assert_eq!(live.queued(), 10, "an empty queue takes a write whole");
    assert_eq!(live.input(b"x"), Err(PaneError::Backpressure));
    // the pane's own input goes past the limit, uncounted
    live.program_input(b"\x0c");
    assert_eq!(live.queued(), 10);
    live.leave();
    assert_eq!(live.input(b"x"), Err(PaneError::Closed));
    assert_eq!(live.queued(), 0);
}

#[test]
fn a_paste_is_queued_whole_for_the_server_to_encode_within_the_write_limit() {
    let contents = [
        crate::ClipboardContent {
            mime: "text/plain".into(),
            data: b"0123456789".to_vec(),
        },
        crate::ClipboardContent {
            mime: "image/png".into(),
            data: vec![0, 255],
        },
    ];
    let live = Live::new(ReadPause::new(), 8, true);
    live.paste(&contents, crate::PasteSource::Text, ClipboardLocation::Standard, true)
        .unwrap();
    assert_eq!(live.queued(), 12, "an empty queue takes a paste whole");
    assert_eq!(
        live.paste(
            &contents,
            crate::PasteSource::Clipboard,
            ClipboardLocation::Primary,
            false
        ),
        Err(PaneError::Backpressure)
    );
    for location in [ClipboardLocation::Selection, ClipboardLocation::Primary] {
        lock(&live.outbox).input = 0;
        live.paste(&contents[..1], crate::PasteSource::Clipboard, location, false)
            .unwrap();
    }
    let pastes: Vec<_> = lock(&live.outbox)
        .queue
        .drain(..)
        .map(|message| {
            let Message::Paste {
                contents,
                text_source,
                selection,
                allow_unsafe,
            } = message
            else {
                panic!("not a paste: {message:?}");
            };
            let contents: Vec<_> = contents
                .into_iter()
                .map(|content| (content.mime, content.data))
                .collect();
            (contents, text_source, selection, allow_unsafe)
        })
        .collect();
    let text = ("text/plain".to_owned(), b"0123456789".to_vec());
    assert_eq!(
        pastes,
        [
            (
                vec![text.clone(), ("image/png".to_owned(), vec![0, 255])],
                true,
                "c".to_owned(),
                true
            ),
            (vec![text.clone()], false, "s".to_owned(), false),
            (vec![text], false, "p".to_owned(), false),
        ]
    );
    live.leave();
    assert_eq!(
        live.paste(&contents, crate::PasteSource::Text, ClipboardLocation::Standard, false),
        Err(PaneError::Closed)
    );
}

#[test]
fn facts_are_sent_only_when_they_change_and_an_unknown_answer_is_dropped() {
    let live = Live::new(ReadPause::new(), 1024, true);
    let facts = ReplyMetadata {
        cell_width_px: 8,
        ..ReplyMetadata::default()
    };
    live.update_metadata(facts.clone());
    assert_eq!(live.take_posted_metadata(), facts);
    live.update_metadata(facts.clone());
    assert_eq!(lock(&live.outbox).facts, None);
    assert_eq!(*lock(&live.metadata), facts);
    live.answer(7, ClipboardAnswer::Denied);
    assert!(lock(&live.outbox).queue.is_empty(), "no read 7 waits");
    let size = GridSize {
        cols: 80,
        rows: 24,
        cell_width: 8,
        cell_height: 16,
    };
    let zoomed = cell(10);
    for (metadata, changed) in [(facts, None), (zoomed.clone(), Some(zoomed))] {
        live.resize(size, &metadata);
        let told = lock(&live.outbox).facts.take().unwrap();
        assert_eq!((told.size, told.metadata), (Some(grid(size)), changed));
    }
}

#[test]
fn a_launch_that_clears_the_environment_keeps_only_its_own_variables() {
    let command = PaneCommand::new("x").env_clear().env("B", "launch");
    let env = child_environment(&command, [("A".to_owned(), "1".to_owned())]);
    assert_eq!(env, [("B".to_owned(), "launch".to_owned())]);
}

#[test]
fn a_live_outlet_keeps_kitty_answers_and_sends_the_panes_own_input() {
    let live = Arc::new(Live::new(ReadPause::new(), 1024, true));
    let outlet = crate::outlet::ReplyOutlet::default();
    outlet.go_live(Arc::clone(&live));
    outlet.push_reply(b"\x1b[0n");
    outlet.push_reply(b"\x1b_Gi=1;OK\x1b\\");
    outlet.push_input(b"\x0c");
    assert_eq!(outlet.take_kitty_answers(), b"\x1b_Gi=1;OK\x1b\\");
    assert!(outlet.take_kitty_answers().is_empty(), "taken");
    let queued: Vec<String> = lock(&live.outbox)
        .queue
        .iter()
        .map(|message| format!("{message:?}"))
        .collect();
    assert_eq!(queued, [format!("{:?}", Message::Input(b"\x0c".to_vec()))]);
    // the program's own input is not the pane's to count against its write limit
    assert_eq!(live.queued(), 0);
}

#[test]
fn nothing_is_queued_once_the_pane_left() {
    let live = Live::new(ReadPause::new(), 1024, true);
    live.leave();
    live.resize(
        GridSize {
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
        },
        &ReplyMetadata::default(),
    );
    live.program_input(b"\x0c");
    live.update_metadata(ReplyMetadata {
        cell_width_px: 9,
        ..ReplyMetadata::default()
    });
    let outbox = lock(&live.outbox);
    assert!(outbox.queue.is_empty() && outbox.facts.is_none(), "{outbox:?}");
    drop(outbox);
    assert!(live.next_message().is_none(), "the sender ends");
}

#[test]
fn a_paused_reader_waits_for_the_resume_or_the_pane_leaving() {
    let pause = ReadPause::new();
    let live = Arc::new(Live::new(pause.clone(), 1024, true));
    assert!(live.wait_resumed(), "not paused: no wait");
    for leaving in [false, true] {
        pause.pause();
        let (started, ready) = std::sync::mpsc::channel();
        let (finished, result) = std::sync::mpsc::channel();
        let waiting = {
            let live = Arc::clone(&live);
            std::thread::spawn(move || {
                started.send(()).unwrap();
                finished.send(live.wait_resumed()).unwrap();
            })
        };
        ready.recv_timeout(std::time::Duration::from_secs(20)).unwrap();
        let before_resume = result.recv_timeout(std::time::Duration::from_millis(100));
        if leaving {
            live.leave();
        } else {
            pause.resume();
            live.wake_reader();
        }
        let after_resume = result.recv_timeout(std::time::Duration::from_secs(20));
        waiting.join().unwrap();
        assert_eq!(before_resume, Err(std::sync::mpsc::RecvTimeoutError::Timeout));
        assert_eq!(after_resume.unwrap(), !leaving);
    }
}

const SIZE: GridSize = GridSize {
    cols: 40,
    rows: 4,
    cell_width: 8,
    cell_height: 16,
};

/// A stream pane: a real terminal and IO worker, with no PTY, session or thread of a channel's.
fn pane() -> crate::Pane {
    crate::Pane::stream(&crate::PaneConfig::new(SIZE)).unwrap().0
}

fn delegated(id: u64, selection: &str, list_only: bool) -> LiveMail {
    LiveMail::Delegated {
        request: Delegated {
            native_alias: None,
            id,
            epoch: 1,
            request: DelegatedRequest::ClipboardRead {
                selection: selection.to_owned(),
                list_only,
            },
        },
        connection: 1,
    }
}

fn clipboard_reads(pane: &crate::Pane) -> Vec<ClipboardReadRequest> {
    pane.take_events()
        .into_iter()
        .filter_map(|event| match event {
            PaneEvent::ClipboardRead(read) => Some(read),
            _ => None,
        })
        .collect()
}

#[test]
fn a_delegated_read_is_asked_of_the_frontend_and_its_answer_sent_on_its_connection() {
    let pane = pane();
    let live = Live::new(ReadPause::new(), 1024, true);
    handle(&live, pane.shared(), delegated(10, "s", false));
    handle(&live, pane.shared(), delegated(11, "p", true));
    handle(&live, pane.shared(), delegated(12, "c", false));
    let reads = clipboard_reads(&pane);
    assert_eq!(
        reads.iter().map(|read| (read.location, read.scope)).collect::<Vec<_>>(),
        [
            (ClipboardLocation::Selection, ReadScope::Data),
            (ClipboardLocation::Primary, ReadScope::ListOnly),
            (ClipboardLocation::Standard, ReadScope::Data),
        ]
    );
    live.answer(reads[0].id, ClipboardAnswer::Text(Some("copied".to_owned())));
    live.answer(reads[0].id, ClipboardAnswer::Denied);
    let queued: Vec<String> = lock(&live.outbox)
        .queue
        .iter()
        .map(|message| format!("{message:?}"))
        .collect();
    assert_eq!(queued.len(), 1, "answered once: {queued:?}");
    assert!(queued[0].contains("Clipboard { text: Some(\"copied\") }"), "{queued:?}");
    assert!(
        queued[0].contains("id: 10") && queued[0].contains("connection: 1"),
        "{queued:?}"
    );
    live.answer(reads[2].id, ClipboardAnswer::Denied);
    let denied = format!("{:?}", lock(&live.outbox).queue[1]);
    assert!(
        denied.contains("id: 12") && denied.contains("reply: Denied"),
        "{denied}"
    );
    // a lost connection's requests are nobody's
    live.lost();
    live.answer(reads[1].id, ClipboardAnswer::Denied);
    assert_eq!(lock(&live.outbox).queue.len(), 2);
}

#[test]
fn the_facts_are_the_terminals_with_the_kitty_graphics_shown_and_the_scheme() {
    let pane = pane();
    let live = Live::new(ReadPause::new(), 1024, true);
    let facts = live.metadata_of(pane.shared(), ColorScheme::Light);
    assert_eq!((facts.cell_width_px, facts.cell_height_px), (8, 16));
    assert!(facts.kitty_graphics);
    assert_eq!(facts.color_scheme, Some(wire::ColorScheme::Light));
    assert_eq!(facts.palette.len(), 256);
    live.set_kitty_graphics(false);
    let facts = live.metadata_of(pane.shared(), ColorScheme::Dark);
    assert!(!facts.kitty_graphics);
    assert_eq!(facts.color_scheme, Some(wire::ColorScheme::Dark));
}

fn wait_exit(pane: &crate::Pane, events: &mut Vec<PaneEvent>) -> crate::ExitStatus {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        events.extend(pane.take_events());
        if let Some(status) = events.iter().find_map(|event| match event {
            PaneEvent::Exited(status) => Some(status.clone()),
            _ => None,
        }) {
            return status;
        }
        assert!(std::time::Instant::now() < deadline, "no exit: {events:?}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn a_refused_attach_writes_why_and_ends_the_pane_with_the_clis_status() {
    let pane = crate::Pane::attach_live(
        Err(Outcome::failed("ngterm-session: no session here")),
        &crate::PaneConfig::new(SIZE),
    )
    .unwrap();
    assert!(
        pane.wait_first_attach(std::time::Duration::from_secs(20)),
        "a refusal answers the first attach"
    );
    let status = wait_exit(&pane, &mut Vec::new());
    assert_eq!(status.code, u32::from(EXIT_FAILED));
    assert_eq!(status.signal, None);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let lines = loop {
        let snapshot = pane.frame();
        if !snapshot.stale {
            break snapshot.frame.lines();
        }
        assert!(std::time::Instant::now() < deadline, "complaint frame stayed stale");
        std::thread::yield_now();
    };
    assert!(
        lines
            .iter()
            .any(|line| line.contains("ngterm-session: no session here")),
        "{lines:?}"
    );
}

#[test]
fn a_pane_that_left_is_not_ended_by_its_attach_failing() {
    let pane = pane();
    let live = Arc::new(Live::new(ReadPause::new(), 1024, true));
    assert!(!live.wait_first_answer(std::time::Duration::ZERO));
    live.leave();
    assert!(
        live.wait_first_answer(std::time::Duration::ZERO),
        "no attach waits on a pane that left"
    );
    assert!(
        pane.wait_first_attach(std::time::Duration::ZERO),
        "a pane with no session has no attach to wait for"
    );
    Reader::new(live, Arc::clone(pane.shared()), Err(Outcome::failed("refused"))).run();
    // the complaint is written, but nothing ends the pane that is going away
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !pane.frame().frame.lines().iter().any(|line| line == "refused") {
        assert!(std::time::Instant::now() < deadline, "no complaint");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        !pane
            .take_events()
            .iter()
            .any(|event| matches!(event, PaneEvent::Exited(_))),
        "no exit reported"
    );
}

#[test]
fn a_role_report_waits_for_the_snapshot_due_and_the_newest_follows_it() {
    let report = |generation: u32| format!("ngterm-live-role;n1:leader:{generation}");
    let mut hold = RoleHold::default();
    // the server's order for a managed client: its role, then its first snapshot
    assert_eq!(hold.report(report(1)), None);
    assert_eq!(hold.report(report(2)), None);
    hold.snapshot_begin();
    assert_eq!(hold.snapshot_end(), Some(LiveMail::Role(report(2))));
    assert_eq!(hold.snapshot_end(), None);
    // between snapshots a report goes at once, in order with the output
    assert_eq!(hold.report(report(3)), Some(LiveMail::Role(report(3))));
    // one that comes during a resync's snapshot waits for its end
    hold.snapshot_begin();
    assert_eq!(hold.report(report(4)), None);
    assert_eq!(hold.snapshot_end(), Some(LiveMail::Role(report(4))));
}

#[test]
fn a_role_report_mail_is_the_panes_title_event() {
    let pane = pane();
    let live = Live::new(ReadPause::new(), 1024, true);
    handle(
        &live,
        pane.shared(),
        LiveMail::Role("ngterm-live-role;n1:leader:1".to_owned()),
    );
    let titles: Vec<_> = pane
        .take_events()
        .into_iter()
        .filter_map(|event| match event {
            PaneEvent::Title(title) => Some(title),
            _ => None,
        })
        .collect();
    assert_eq!(titles, ["ngterm-live-role;n1:leader:1"]);
}

/// What a [`FakeServer`] does with an attach connection.
enum Turn {
    /// Closes it unread, as a server whose handshake timeout ran out does.
    Drop,
    /// Refuses its protocol, as a server of another build does; the turn lasts until [`FakeServer::take_attaches`].
    Refuse,
    /// Takes the request, sends these messages, then closes.
    Answer(Vec<wire::AttachServerMessage>),
    /// Takes the request and all that follows it, until the client detaches.
    Listen,
}

/// A fake session server in a private namespace: one [`Turn`] for each attach connection, the last one repeated; also
/// how many attach connections it took and the requests it read.
struct FakeServer {
    _root: tempfile::TempDir,
    directory: PathBuf,
    script: Arc<FakeScript>,
}

struct FakeScript {
    turns: Mutex<VecDeque<Turn>>,
    refusing: AtomicBool,
    taken: std::sync::atomic::AtomicUsize,
    requests: Mutex<Vec<wire::AttachClientMessage>>,
    /// The names of each kill call read, which the fake leaves without an answer.
    kills: Mutex<Vec<Vec<String>>>,
}

impl FakeServer {
    fn start(turns: impl IntoIterator<Item = Turn>) -> Self {
        #[cfg(unix)]
        let root = tempfile::Builder::new().prefix("agpn-").tempdir_in("/tmp").unwrap();
        #[cfg(windows)]
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("live");
        let listener = ngterm_session::endpoint::Endpoint::new(&directory).bind().unwrap();
        let script = Arc::new(FakeScript {
            turns: Mutex::new(turns.into_iter().collect()),
            refusing: AtomicBool::new(true),
            taken: std::sync::atomic::AtomicUsize::new(0),
            requests: Mutex::default(),
            kills: Mutex::default(),
        });
        let served = Arc::clone(&script);
        std::thread::spawn(move || {
            // One thread per connection, as the real server: a Windows close waits until the client read the stream.
            while let Ok(stream) = listener.accept() {
                let served = Arc::clone(&served);
                std::thread::spawn(move || served.serve(stream));
            }
        });
        Self {
            _root: root,
            directory,
            script,
        }
    }

    /// The server speaks the client's protocol from now on.
    fn take_attaches(&self) {
        self.script.refusing.store(false, Ordering::SeqCst);
    }

    /// The requests read, each as whether it may create the session.
    fn creates(&self) -> Vec<bool> {
        lock(&self.script.requests)
            .iter()
            .map(|message| match message {
                wire::AttachClientMessage::Attach(request) => request.create.is_some(),
                other => panic!("not an attach: {other:?}"),
            })
            .collect()
    }

    fn prepared(&self) -> Prepared {
        Prepared {
            bridge_nonce: None,
            images: None,
            directory: self.directory.clone(),
            name: "dropped".to_owned(),
            spec: SessionSpec {
                argv: vec!["unused".to_owned()],
                env: Vec::new(),
                cwd: None,
                tracked_env: Vec::new(),
                hold: None,
            },
            managed: None,
            detach_key: false,
            executable: PathBuf::from("/nonexistent/ngterm-session"),
        }
    }

    /// A close of the pane kills its session, as the core does before it drops the pane.
    fn close(&self) {
        use ngterm_host::SessionHost as _;
        let host = ngterm_session::host::ServerHost::new("/nonexistent/ngterm-session", &self.directory);
        host.kill_batch(&["dropped".to_owned()]);
    }

    fn kills(&self) -> usize {
        lock(&self.script.kills)
            .iter()
            .filter(|names| *names == &["dropped"])
            .count()
    }

    fn taken(&self) -> usize {
        self.script.taken.load(Ordering::SeqCst)
    }
}

impl FakeScript {
    fn next_turn(&self) -> Turn {
        let mut turns = lock(&self.turns);
        if matches!(turns.front(), Some(Turn::Refuse)) {
            if self.refusing.load(Ordering::SeqCst) {
                return Turn::Refuse;
            }
            turns.pop_front();
        }
        match turns.pop_front() {
            Some(Turn::Drop) if turns.is_empty() => {
                turns.push_back(Turn::Drop);
                Turn::Drop
            }
            turn => turn.unwrap_or(Turn::Drop),
        }
    }

    fn serve(&self, mut stream: ngterm_session::endpoint::Stream) {
        use ngterm_session::protocol::{Control, read_frame, welcome, write_control, write_message};
        let Ok(frame) = read_frame(&mut stream) else { return };
        let Ok(Control::Hello(hello)) = frame.control() else {
            return;
        };
        let attach = hello.role == wire::Role::Attach;
        let turn = if attach { self.next_turn() } else { Turn::Drop };
        let capabilities = [
            wire::CAPABILITY_RESIZE_WITH_METADATA.to_owned(),
            wire::CAPABILITY_CURSOR_BLINK.to_owned(),
        ];
        let mut welcomed = welcome(&hello, frame.protocol, "fake", &capabilities);
        if matches!(turn, Turn::Refuse) {
            welcomed.error = Some(wire::ControlError::new(
                wire::ErrorCode::ProtocolMismatch,
                "the fake predates this build",
            ));
        }
        if write_control(&mut stream, &Control::Welcome(welcomed)).is_err() {
            return;
        }
        if !attach {
            let call = read_frame(&mut stream).and_then(|frame| frame.message::<wire::ApiCall>(wire::PROTOCOL_VERSION));
            if let Ok(wire::ApiCall {
                request: wire::ApiRequest::Kill { names, .. },
                ..
            }) = call
            {
                lock(&self.kills).push(names);
            }
            return;
        }
        self.taken.fetch_add(1, Ordering::SeqCst);
        let answer = match turn {
            Turn::Answer(answer) => answer,
            Turn::Listen => return self.listen(&mut stream),
            Turn::Drop | Turn::Refuse => return,
        };
        if let Ok(frame) = read_frame(&mut stream) {
            lock(&self.requests).push(frame.message(wire::PROTOCOL_VERSION).unwrap());
            for message in answer {
                if write_message(&mut &stream, &message).is_err() {
                    break;
                }
            }
        }
        ngterm_session::endpoint::close(&stream);
    }

    fn listen(&self, stream: &mut ngterm_session::endpoint::Stream) {
        for message in showing("ready") {
            wire::write_message(&mut &*stream, &message).unwrap();
        }
        while let Ok(frame) = wire::read_frame(stream) {
            let message = frame.message(wire::PROTOCOL_VERSION).unwrap();
            if message == wire::AttachClientMessage::Detach {
                break;
            }
            lock(&self.requests).push(message);
        }
        ngterm_session::endpoint::close(stream);
    }
}

/// A stream from its first snapshot: `text` as output.
fn showing(text: &str) -> Vec<wire::AttachServerMessage> {
    vec![
        wire::AttachServerMessage::SnapshotBegin {
            epoch: 1,
            offset: 0,
            size: grid(SIZE),
        },
        wire::AttachServerMessage::SnapshotEnd { epoch: 1 },
        wire::AttachServerMessage::Output {
            offset: 0,
            data: text.as_bytes().to_vec(),
        },
    ]
}

/// [`showing`] `text`, then the program's exit.
fn showing_then_exit(text: &str) -> Vec<wire::AttachServerMessage> {
    let mut messages = showing(text);
    messages.push(wire::AttachServerMessage::Exit {
        status: wire::ExitStatus::Exited { code: 0, signal: None },
    });
    messages
}

/// The pane's screen once it holds `needle`, with no exit before it.
fn wait_screen(pane: &crate::Pane, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let events = pane.take_events();
        assert!(
            !events.iter().any(|event| matches!(event, PaneEvent::Exited(_))),
            "the pane ended before {needle}: {events:?}"
        );
        let text = pane.read_text(crate::TextRegion::All).unwrap();
        if text.contains(needle) {
            return text;
        }
        assert!(Instant::now() < deadline, "no {needle} in:\n{text}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_live_panes_first_attach_whose_connection_the_server_closed_attaches_on_a_new_one() {
    let server = FakeServer::start([Turn::Drop, Turn::Answer(showing_then_exit("attached"))]);
    let pane = crate::Pane::attach_live(Ok(server.prepared()), &crate::PaneConfig::new(SIZE)).unwrap();
    let status = wait_exit(&pane, &mut Vec::new());
    assert_eq!((status.code, status.signal.as_deref()), (0, None), "{status:?}");
    assert!(!pane.session_lost(), "the second attach reached the session");
    assert_eq!(server.taken(), 2);
}

#[test]
fn a_live_pane_that_left_stops_trying_its_first_attach_again() {
    let server = FakeServer::start([Turn::Drop]);
    let pane = pane();
    let live = Arc::new(Live::new(ReadPause::new(), 1024, true));
    let reader = Reader::new(Arc::clone(&live), Arc::clone(pane.shared()), Ok(server.prepared()));
    let started = std::time::Instant::now();
    let running = std::thread::spawn(move || reader.run());
    while server.taken() < 2 {
        assert!(started.elapsed() < REATTACH_WAIT, "no attach was tried again");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    live.leave();
    running.join().unwrap();
    assert!(started.elapsed() < REATTACH_WAIT, "{:?}", started.elapsed());
    assert!(
        !live.session_lost.load(Ordering::Acquire),
        "a pane that left lost no session"
    );
}

#[test]
fn a_pane_closed_before_its_thread_attaches_ends_the_session_it_creates() {
    let server = FakeServer::start([Turn::Answer(showing_then_exit("created"))]);
    let pane = pane();
    let live = Arc::new(Live::new(ReadPause::new(), 1024, true));
    let reader = Reader::new(live, Arc::clone(pane.shared()), Ok(server.prepared()));
    server.close();
    assert_eq!(server.kills(), 1);
    reader.run();
    assert_eq!((server.creates(), server.kills()), (vec![true], 2));
}

/// The try before the wait can have reached a slow server, which then creates the session after the close's kill.
#[test]
fn a_pane_closed_while_its_refused_first_attach_waits_ends_its_session() {
    let server = FakeServer::start([Turn::Refuse]);
    let pane = crate::Pane::attach_live(Ok(server.prepared()), &crate::PaneConfig::new(SIZE)).unwrap();
    wait_screen(&pane, "ngtermctl live reset");
    server.close();
    assert_eq!(server.kills(), 1);
    drop(pane);
    let deadline = Instant::now() + Duration::from_secs(20);
    while server.kills() < 2 {
        assert!(Instant::now() < deadline, "the session may run on with no pane");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// An update whose handoff failed: the old server refuses the new build, and its program runs on.
#[test]
fn a_refused_first_attach_keeps_the_pane_until_the_server_takes_it() {
    let server = FakeServer::start([Turn::Refuse, Turn::Answer(showing_then_exit("attached"))]);
    let pane = crate::Pane::attach_live(Ok(server.prepared()), &crate::PaneConfig::new(SIZE)).unwrap();
    let notice = wait_screen(&pane, "ngtermctl live reset");
    assert!(notice.contains("the fake predates this build"), "{notice}");
    assert!(
        pane.wait_first_attach(Duration::ZERO),
        "a refusal answers the first attach"
    );
    assert_eq!(
        pane.write(b"rm -rf x\r"),
        Err(PaneError::Closed),
        "no input is kept for later"
    );
    pane.resize(GridSize { cols: 70, ..SIZE }).unwrap();
    server.take_attaches();
    let mut events = Vec::new();
    let status = wait_exit(&pane, &mut events);
    assert_eq!(status.code, 0, "{status:?}");
    assert!(!pane.session_lost());
    assert_eq!(
        server.creates(),
        [true],
        "the first attach still may create the session"
    );
    let screen = pane.read_text(crate::TextRegion::All).unwrap();
    assert!(screen.contains("attached") && !screen.contains("predates"), "{screen}");
}

/// A connected pane whose server stops for one of another build.
#[test]
fn a_refused_reattach_keeps_the_pane_until_the_server_takes_it() {
    let server = FakeServer::start([
        Turn::Answer(showing("before")),
        Turn::Refuse,
        Turn::Answer(showing_then_exit("after")),
    ]);
    let pane = crate::Pane::attach_live(Ok(server.prepared()), &crate::PaneConfig::new(SIZE)).unwrap();
    let notice = wait_screen(&pane, "ngtermctl live reset");
    assert!(notice.contains("before"), "the last screen stays: {notice}");
    server.take_attaches();
    let status = wait_exit(&pane, &mut Vec::new());
    assert_eq!(status.code, 0, "{status:?}");
    assert_eq!(server.creates(), [true, false], "a reattach never creates a session");
}

/// The stream breaks, which says nothing about the program: the pane stays and attaches again.
#[test]
fn a_broken_stream_keeps_the_pane_and_attaches_again() {
    let mut broken = showing("before");
    broken.push(wire::AttachServerMessage::Output {
        offset: 999,
        data: b"gap".to_vec(),
    });
    let server = FakeServer::start([Turn::Answer(broken), Turn::Answer(showing_then_exit("after"))]);
    let pane = crate::Pane::attach_live(Ok(server.prepared()), &crate::PaneConfig::new(SIZE)).unwrap();
    wait_screen(&pane, "stays open");
    let status = wait_exit(&pane, &mut Vec::new());
    assert_eq!(status.code, 0, "{status:?}");
    assert_eq!(server.creates(), [true, false]);
}

/// The snapshot of each new connection clears the screen, so a stream that breaks again says so again.
#[test]
fn a_stream_that_breaks_after_a_good_reattach_shows_its_notice_again() {
    let broken = |text: &str| {
        let mut messages = showing(text);
        messages.push(wire::AttachServerMessage::Output {
            offset: 999,
            data: b"gap".to_vec(),
        });
        messages
    };
    let server = FakeServer::start([
        Turn::Answer(broken("before")),
        Turn::Answer(broken("middle")),
        Turn::Answer(showing_then_exit("after")),
    ]);
    let pane = crate::Pane::attach_live(Ok(server.prepared()), &crate::PaneConfig::new(SIZE)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let screen = wait_screen(&pane, "middle");
        if screen.contains("stays open") {
            break;
        }
        assert!(Instant::now() < deadline, "no notice after the second break:\n{screen}");
        std::thread::sleep(Duration::from_millis(5));
    }
    let status = wait_exit(&pane, &mut Vec::new());
    assert_eq!(status.code, 0, "{status:?}");
}

#[test]
fn an_unknown_end_of_a_session_can_be_one_of_a_shutdown() {
    use ngterm_core::model::ProgramEnd;

    for (exit, end) in [
        (wire::ExitStatus::Unknown, ProgramEnd::Stopped),
        (
            wire::ExitStatus::Exited { code: 0, signal: None },
            ProgramEnd::Exited(0),
        ),
    ] {
        let mut messages = showing("ready");
        messages.push(wire::AttachServerMessage::Exit { status: exit });
        let server = FakeServer::start([Turn::Answer(messages)]);
        let pane = crate::Pane::attach_live(Ok(server.prepared()), &crate::PaneConfig::new(SIZE)).unwrap();
        let status = wait_exit(&pane, &mut Vec::new());
        assert_eq!((status.code, status.program_end()), (0, end), "{status:?}");
        assert!(!pane.session_lost());
    }
}

#[test]
fn a_program_that_could_not_start_ends_its_pane() {
    let server = FakeServer::start([Turn::Answer(vec![wire::AttachServerMessage::Refused {
        reason: AttachRefusal::CreateFailed,
        message: "no such program".to_owned(),
    }])]);
    let pane = crate::Pane::attach_live(Ok(server.prepared()), &crate::PaneConfig::new(SIZE)).unwrap();
    let status = wait_exit(&pane, &mut Vec::new());
    assert_eq!(status.code, u32::from(EXIT_FAILED));
    assert!(pane.session_lost());
}

#[test]
fn a_refused_pane_keeps_only_its_facts_for_its_next_connection() {
    let live = Live::new(ReadPause::new(), 1024, true);
    live.input(b"typed before").unwrap();
    live.update_metadata(cell(8));
    live.refused();
    assert_eq!(live.queued(), 0);
    assert_eq!(live.input(b"x"), Err(PaneError::Closed));
    live.program_input(b"\x0c");
    live.resize(SIZE, &cell(8));
    let outbox = lock(&live.outbox);
    assert!(outbox.queue.is_empty(), "{:?}", outbox.queue);
    let kept = Facts {
        size: Some(grid(SIZE)),
        metadata: Some(cell(8)),
        reload: false,
    };
    assert_eq!(outbox.facts, Some(kept));
}

/// An attach gives the session the newest grid and cell size, so none from before may follow it: each would signal the
/// program. A config reload among them still reports its scheme.
#[test]
fn a_new_connection_is_sent_only_the_newest_facts_of_the_time_without_one() {
    for reload in [false, true] {
        let server = FakeServer::start([Turn::Listen]);
        let request = AttachRequest {
            name: "dropped".to_owned(),
            create: None,
            size: grid(SIZE),
            managed: None,
            metadata: ReplyMetadata::default(),
        };
        let attach = wire::AttachClientMessage::Attach(request.clone());
        let attachment = Client::new(&server.directory).attach(request).unwrap();
        let live = Live::new(ReadPause::new(), 1024, true);
        live.update_metadata(cell(8));
        live.input(b"typed").unwrap();
        live.resize(GridSize { cols: 70, ..SIZE }, &cell(8));
        if reload {
            live.config_reloaded(cell(8));
        }
        live.resize(GridSize { cols: 71, ..SIZE }, &cell(10));
        let size = GridSize { cols: 72, ..SIZE };
        live.resize(size, &cell(10));
        live.install(1, attachment.writer);
        for _ in 0..2 {
            let (message, connection, writer) = live.next_message().unwrap();
            send(&writer, connection, message).unwrap();
        }
        let outbox = lock(&live.outbox);
        assert!(outbox.queue.is_empty() && outbox.facts.is_none(), "{outbox:?}");
        drop(outbox);
        let expected = [
            attach,
            wire::AttachClientMessage::ResizeWithMetadata {
                size: grid(size),
                metadata: cell(10),
                reload,
            },
            wire::AttachClientMessage::Input {
                data: b"typed".to_vec(),
            },
        ];
        let deadline = Instant::now() + Duration::from_secs(20);
        while lock(&server.script.requests).len() < expected.len() {
            assert!(Instant::now() < deadline, "{:?}", lock(&server.script.requests));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*lock(&server.script.requests), expected);
        live.leave();
    }
}

/// The pane takes a new font size before it tells the session: an attach between the two must not pair the new grid with
/// the old cell size.
#[test]
fn an_attach_takes_the_cell_size_of_its_grid() {
    let pane = pane();
    let live = Arc::new(Live::new(ReadPause::new(), 1024, true));
    live.update_metadata(cell(20));
    let session = FakeServer::start([Turn::Drop]).prepared();
    let reader = Reader::new(live, Arc::clone(pane.shared()), Ok(session.clone()));
    let AttachRequest { size, metadata, .. } = reader.request(&session, None, Claim::AsAsked);
    let cell = (metadata.cell_width_px, metadata.cell_height_px);
    assert_eq!((size, cell), (grid(SIZE), (SIZE.cell_width, SIZE.cell_height)));
}

fn cell(width: u32) -> ReplyMetadata {
    ReplyMetadata {
        cell_width_px: width,
        cell_height_px: 2 * width,
        ..ReplyMetadata::default()
    }
}

#[test]
fn the_wait_between_tries_grows_to_its_limit_and_ends_when_the_pane_leaves() {
    let mut refusals = Refusals::default();
    let waits: Vec<u64> = (0..6).map(|_| refusals.next_wait().as_secs()).collect();
    assert_eq!(waits, [2, 4, 8, 16, 30, 30]);
    let live = Arc::new(Live::new(ReadPause::new(), 1024, true));
    let waiting = Arc::clone(&live);
    let waiter = std::thread::spawn(move || waiting.wait_retry(Duration::from_secs(600)));
    live.leave();
    assert!(!waiter.join().unwrap());
}

#[test]
fn a_clear_goes_to_a_server_that_takes_it_in_order_and_is_dropped_with_a_refused_attach() {
    let live = Live::new(ReadPause::new(), 1024, true);
    assert!(!live.clear(Clear::Screen), "no server that clears the screen yet");
    lock(&live.outbox).clears_screen = true;
    live.input(b"before").unwrap();
    assert!(live.clear(Clear::Screen));
    assert!(live.clear(Clear::Terminal));
    live.input(b"after").unwrap();
    assert!(matches!(
        lock(&live.outbox).queue.make_contiguous(),
        [
            Message::Input(_),
            Message::Clear(Clear::Screen),
            Message::Clear(Clear::Terminal),
            Message::Input(_)
        ]
    ));
    live.refused();
    assert!(lock(&live.outbox).queue.is_empty());
    assert!(!live.clear(Clear::Terminal), "a refused pane has only its own screen");
}

#[test]
fn a_pane_tells_its_server_the_cursor_blink_at_the_attach_and_after_each_config() {
    let server = FakeServer::start([Turn::Listen]);
    let mut config = crate::PaneConfig::new(SIZE);
    config.cursor.blink = Some(false);
    let pane = crate::Pane::attach_live(Ok(server.prepared()), &config).unwrap();
    wait_screen(&pane, "ready");
    let unset = crate::CursorDefaults::default();
    pane.set_cursor_defaults(unset).unwrap();
    let blinks = || -> Vec<(Option<bool>, bool)> {
        lock(&server.script.requests)
            .iter()
            .filter_map(|message| match message {
                wire::AttachClientMessage::CursorBlink { blink, reload } => Some((*blink, *reload)),
                _ => None,
            })
            .collect()
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while blinks().len() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(blinks(), [(Some(false), false), (None, true)]);
}

#[test]
fn a_pane_of_a_server_that_does_not_clear_the_screen_clears_its_own() {
    let server = FakeServer::start([Turn::Answer(showing("old\r\nlast"))]);
    let pane = crate::Pane::attach_live(Ok(server.prepared()), &crate::PaneConfig::new(SIZE)).unwrap();
    wait_screen(&pane, "last");
    assert!(pane.clear_screen());
    let lines = pane.fresh_frame().lines();
    assert!(!lines.iter().any(|line| line.contains("old")), "{lines:?}");
}

#[test]
fn a_pane_of_a_server_that_does_not_clear_the_screen_resets_its_own() {
    let server = FakeServer::start([Turn::Answer(showing("old\r\nlast"))]);
    let pane = crate::Pane::attach_live(Ok(server.prepared()), &crate::PaneConfig::new(SIZE)).unwrap();
    wait_screen(&pane, "last");
    pane.reset();
    let lines = pane.fresh_frame().lines();
    assert!(lines.iter().all(String::is_empty), "{lines:?}");
}
