use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;

use ngterm_core::model::WindowLibrary;
use ngterm_core::phones::push::{Alert, AlertSender, Answer, Delivery};
use ngterm_core::phones::{AuthorizedPhones, PhoneKey, PhonePush, PushBook};
use ngterm_core::{CoreConfig, CoreState};
use ngterm_host::{MainLoopClosed, MainTask};
use ngterm_proto::{Args, command::SessionCmd};
use serde_json::{Value, json};

use super::*;
use crate::panes::PaneEnvironment;

/// A main-loop seam whose clock the test advances by taking the next task.
#[derive(Default)]
struct Loop {
    tasks: Mutex<VecDeque<MainTask<HeadlessState>>>,
    closed: std::sync::atomic::AtomicBool,
}

impl MainLoop<HeadlessState> for Loop {
    fn post(&self, task: MainTask<HeadlessState>) -> Result<(), MainLoopClosed> {
        self.post_after(Duration::ZERO, task)
    }

    fn post_after(&self, _: Duration, task: MainTask<HeadlessState>) -> Result<(), MainLoopClosed> {
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(MainLoopClosed);
        }
        self.tasks.lock().unwrap().push_back(task);
        Ok(())
    }
}

impl Loop {
    fn drain(&self, state: &mut HeadlessState) {
        // Take a batch: a heartbeat may rearm itself for the next tick.
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        for task in tasks {
            task(state);
        }
    }
}

/// What `wait` returns on its own thread while the main loop runs its steps, as a connection's thread waits for an
/// answer.
fn driven<T: Send + 'static>(
    main_loop: &Loop,
    state: &mut HeadlessState,
    wait: impl FnOnce() -> T + Send + 'static,
) -> T {
    let waiting = std::thread::spawn(wait);
    while !waiting.is_finished() {
        main_loop.drain(state);
        std::thread::sleep(Duration::from_millis(1));
    }
    waiting.join().unwrap()
}

fn fixture() -> (HeadlessState, Arc<Loop>, Uuid) {
    let library = WindowLibrary::seeded("/");
    let window = library.active_window_id().unwrap();
    let session = library.store(window).unwrap().sessions().next().unwrap().id();
    let core = Core::new(
        CoreConfig {
            app: crate::identity(),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            ..CoreState::default()
        },
    );
    let config = ngterm_core::ghostty_config::GhosttyConfig::default();
    let panes = Panes::new(
        PaneEnvironment {
            socket: "private-test.sock".into(),
            program_version: "test".into(),
            host: ngterm_term::Host::new(&config, None, None, None),
            config,
            grid: (80, 24),
            hostname: || Some("box".into()),
        },
        Arc::new(|_, _| {}),
    );
    let main_loop = Arc::new(Loop::default());
    let posting: Arc<dyn MainLoop<HeadlessState>> = main_loop.clone();
    (
        HeadlessState::new(core, Arc::downgrade(&posting), panes),
        main_loop,
        session,
    )
}

fn request(cmd: Command, target: Option<Uuid>, args: Value) -> Request {
    Request {
        cmd,
        target: target.map(|id| id.to_string()),
        args: Some(serde_json::from_value::<Args>(args).unwrap()),
    }
}

fn session_request(cmd: SessionCmd, session: Uuid, args: Value) -> Request {
    request(Command::Session(cmd), Some(session), args)
}

/// The tree a fresh start over `env`'s state directory would serve.
fn saved_tree(env: &ngterm_core::paths::MapEnv) -> String {
    let mut core = Core::new(
        CoreConfig {
            app: crate::identity(),
            capabilities: Vec::new(),
        },
        crate::load_state(env),
    );
    serde_json::to_string(&core.dispatch(&Request::new(Command::Tree))).unwrap()
}

#[test]
fn requests_change_the_model_and_quit_saves_only_once() {
    let (mut state, main_loop, _) = fixture();
    let dir = tempfile::tempdir().unwrap();
    let env = ngterm_core::paths::MapEnv::new()
        .with("HOME", dir.path())
        .with("NGTERM_STATE_DIR", dir.path());
    state.core = Core::new(
        CoreConfig {
            app: crate::identity(),
            capabilities: Vec::new(),
        },
        crate::load_state(&env),
    );
    let window = state.core.library().active_window_id().unwrap();
    let session = state
        .core
        .library()
        .store(window)
        .unwrap()
        .active_session()
        .unwrap()
        .id();
    let reply = state.handle_request(&session_request(SessionCmd::Rename, session, json!({"name":"worker"})));
    assert!(reply.response.ok, "{reply:?}");
    assert!(
        serde_json::to_string(&state.handle_request(&Request::new(Command::Tree)).response)
            .unwrap()
            .contains("worker")
    );
    state.drain_pane(session, "missing");
    assert_eq!(state.terminals(), 0);
    state.request_quit();
    state.request_quit();
    assert!(state.quit_requested());
    // the rename's debounced save is still queued: only the quit save can have written it
    state.save_on_quit();
    assert!(!state.quit_requested());
    assert!(saved_tree(&env).contains("worker"));
    let reply = state.handle_request(&session_request(
        SessionCmd::Rename,
        session,
        json!({"name":"renamed-after-quit"}),
    ));
    assert!(reply.response.ok, "{reply:?}");
    state.request_quit();
    assert!(!state.quit_requested(), "a quit after the quit save asks for another");
    state.save_on_quit();
    state.settle();
    state.land();
    state.drain_pane(session, "missing");
    main_loop.drain(&mut state);
    let saved = saved_tree(&env);
    assert!(
        saved.contains("worker") && !saved.contains("renamed-after-quit"),
        "{saved}"
    );
    state.teardown();
    assert_eq!(state.terminals(), 0);
}

#[test]
fn a_deferred_reply_can_wait_again_and_a_panicking_step_answers_the_wire() {
    let (mut state, main_loop, _) = fixture();
    let request = Request::new(Command::Tree);
    let reply = state.reply(
        &request,
        0,
        Dispatched::Pending {
            after: Duration::ZERO,
            resume: Box::new(|_| Dispatched::Pending {
                after: Duration::ZERO,
                resume: Box::new(|_| Dispatched::Done(Response::with_result(json!({"done":true})))),
            }),
        },
    );
    main_loop.drain(&mut state);
    main_loop.drain(&mut state);
    assert_eq!(reply.settled().response.result, Some(json!({"done":true})));
    let (reply, sender) = Reply::deferred();
    state.resume(
        Command::Tree,
        Box::new(|_| panic!("test handler")),
        Waiter::Socket(sender),
        None,
    );
    let response = reply.settled().response;
    assert!(!response.ok);
    assert_eq!(response.error.as_deref(), Some("internal error handling tree"));
}

#[test]
fn posts_and_deferred_replies_are_dropped_when_the_loop_is_gone_or_closed() {
    let (mut state, main_loop, _) = fixture();
    main_loop.closed.store(true, std::sync::atomic::Ordering::Release);
    post(&state.poster, HeadlessState::request_quit);
    assert!(!state.after(Duration::ZERO, "test", HeadlessState::request_quit));
    let reply = state.reply(
        &Request::new(Command::Tree),
        0,
        Dispatched::Pending {
            after: Duration::ZERO,
            resume: Box::new(|_| panic!("must never run")),
        },
    );
    assert_eq!(
        reply.settled().response.error.as_deref(),
        Some("the app is shutting down")
    );
    drop(main_loop);
    post(&state.poster, HeadlessState::request_quit);
    assert!(!state.after(Duration::ZERO, "test", HeadlessState::request_quit));
    state.settle();
    state.schedule_live_quit(false);
    assert!(!state.quit_requested());
}

#[test]
fn scheduled_quit_waits_for_the_reply_task() {
    let (mut state, main_loop, _) = fixture();
    state.schedule_live_quit(true);
    assert!(!state.quit_requested());
    main_loop.drain(&mut state);
    assert!(state.quit_requested());
}

#[test]
fn info_and_hud_expiries_clear_the_user_visible_content() {
    let (mut state, main_loop, session) = fixture();
    let dir = tempfile::tempdir().unwrap();
    state.core.set_hud_body_dir(dir.path().to_path_buf());
    for (cmd, args) in [
        (
            SessionCmd::Info,
            json!({"mode":"set","text":"working","hideAfter":0.01}),
        ),
        (SessionCmd::HudOpen, json!({"message":"waiting","hideAfter":0.01})),
    ] {
        let reply = state.handle_request(&session_request(cmd, session, args));
        assert!(reply.response.ok, "{reply:?}");
    }
    main_loop.drain(&mut state);
    let window = state.core.library().active_window_id().unwrap();
    let found = state.core.library().store(window).unwrap().session(session).unwrap();
    assert!(found.effective_info().is_none());
    assert!(found.overlay.hud.is_none());
}

#[test]
fn malformed_stream_results_remain_plain_replies() {
    let (mut state, _, _) = fixture();
    for result in [json!({}), json!({"id":42}), Value::Null] {
        let response = Response::with_result(result);
        assert!(state.job_stream(response.clone()).stream.is_none());
        assert!(state.presentation_stream(response.clone()).stream.is_none());
        assert!(state.page_serve_stream(response).stream.is_none());
    }
}

#[test]
fn page_helper_reports_for_an_unknown_page_leave_the_tree_unchanged() {
    let (mut state, _, _) = fixture();
    let helper = ngterm_core::remote::replica_page::HelperKey {
        page: Uuid::new_v4(),
        launch: 99,
    };
    let before = state.handle_request(&Request::new(Command::Tree)).response;
    for quitting in [false, true] {
        if quitting {
            state.save_on_quit();
        }
        state.page_helper_line(helper, b"{}");
        state.page_helper_closed(helper, "closed");
    }
    assert_eq!(state.handle_request(&Request::new(Command::Tree)).response, before);
}

/// A presentation stream's channel: the frames sent on it, and how often it was shut down.
#[cfg(unix)]
#[derive(Clone, Default)]
struct Lines {
    sent: std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
    shutdowns: std::rc::Rc<std::cell::Cell<usize>>,
}
#[cfg(unix)]
impl ngterm_core::LineChannel for Lines {
    fn send(&self, line: Vec<u8>) -> bool {
        self.sent.borrow_mut().push(serde_json::from_slice(&line).unwrap());
        true
    }
    fn shutdown(&self) {
        self.shutdowns.set(self.shutdowns.get() + 1);
    }
}
#[cfg(unix)]
impl Lines {
    fn last(&self, kind: &str) -> Value {
        self.sent
            .borrow()
            .iter()
            .rev()
            .find(|frame| frame["kind"] == kind)
            .unwrap()
            .clone()
    }
}

/// The fixture's session presented live to one viewer holding the presenter role: the state, its loop, the session,
/// the viewer's channel and stream serial, and the directory the live install lives in.
#[cfg(unix)]
fn presented() -> (HeadlessState, Arc<Loop>, Uuid, Lines, u64, tempfile::TempDir) {
    presented_on(ngterm_host::fakes::FakeSessionHost::new().into())
}

#[cfg(unix)]
fn presented_on(
    host: Arc<ngterm_host::fakes::FakeSessionHost>,
) -> (HeadlessState, Arc<Loop>, Uuid, Lines, u64, tempfile::TempDir) {
    use ngterm_host::fakes::FakeSurface;
    let (mut state, main_loop, session) = fixture();
    let dir = tempfile::tempdir().unwrap();
    let integration = dir.path().join("shell-integration/zsh");
    std::fs::create_dir_all(&integration).unwrap();
    std::fs::write(integration.join(".zshenv"), "").unwrap();
    state.core.force_restore_mode(ngterm_core::persist::RestoreMode::Live);
    state
        .core
        .set_restore_launch(ngterm_core::restore::mode::RestoreLaunchDecision::new(
            ngterm_core::persist::RestoreMode::Live,
            None,
        ));
    state.core.install_live_sessions(ngterm_core::LiveInstall {
        host,
        endpoint: ngterm_proto::ControlLiveEndpoint {
            peer: None,
            attach_bridge: None,
            executable: "/bin/sh".into(),
            socket_directory: dir.path().join("live").to_string_lossy().into_owned(),
        },
        wrap: ngterm_core::live::support::Inputs {
            executable: "/bin/sh".into(),
            login_shell: Some("/bin/zsh".into()),
            resources_dir: Some(dir.path().to_path_buf()),
            state_dir: dir.path().to_path_buf(),
            ..Default::default()
        },
        state_dir: dir.path().to_path_buf(),
        outdated_before: None,
    });
    let window = state.core.library().active_window_id().unwrap();
    let token = {
        let found = state
            .core
            .library_mut()
            .store_mut(window)
            .unwrap()
            .session_mut(session)
            .unwrap();
        let token = ngterm_core::pane_env::uuid_string(found.pane_identity);
        found
            .pane_slot_mut(ngterm_core::model::StatusPane::Left)
            .replace(Box::new(FakeSurface::new(&token).with_live_session(true)));
        token
    };
    state.core.wake_session(session);
    let seed = state.core.request_pane_spawn(session, &token).unwrap();
    let nonce = seed
        .env
        .iter()
        .find(|(name, _)| name == ngterm_core::live::lead::NONCE_VARIABLE)
        .unwrap()
        .1
        .clone();
    let title = format!("{}{nonce}:follower:1", ngterm_core::live::lead::LeadNotice::PREFIX);
    state
        .core
        .report_pane(session, &token, &ngterm_core::PaneReport::Title(title));
    let response = state
        .core
        .dispatch(&request(Command::Live(LiveCmd::Present), Some(session), json!({})));
    assert!(response.ok, "{response:?}");
    let lines = Lines::default();
    let serial = state
        .core
        .adopt_presentation_stream(&session.to_string(), Box::new(lines.clone()));
    state.core.presentation_line(serial, &serde_json::to_vec(&json!({"kind":"hello","gen":0,"rev":0,"hello":{"version":1,"mode":"presenter","kinds":&ngterm_core::remote::hub::SUPPORTED_KINDS[..]}})).unwrap());
    let gen_id = lines.last("hello")["gen"].clone();
    state.core.presentation_line(
        serial,
        &serde_json::to_vec(&json!({"kind":"presenter.acquire","gen":gen_id,"rev":1})).unwrap(),
    );
    state.settle();
    assert_eq!(lines.last("presenter.granted")["kind"], "presenter.granted");
    (state, main_loop, session, lines, serial, dir)
}

#[cfg(unix)]
fn pump(main_loop: &Loop, state: &mut HeadlessState) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while main_loop.tasks.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "no stream callback");
        std::thread::yield_now();
    }
    main_loop.drain(state);
}

#[cfg(unix)]
#[test]
fn a_job_stream_delivers_context_and_reports_the_helpers_exit() {
    use std::io::{BufRead as _, BufReader, Write as _};
    let (mut state, main_loop, session, lines, _, _dir) = presented();
    let opened = state.handle_request(&session_request(
        SessionCmd::OverlayOpen,
        session,
        json!({"command":"exit 7"}),
    ));
    assert!(opened.response.ok, "{opened:?}");
    let request = lines.last("overlay.request")["overlay"].clone();
    let token = request["token"].as_str().map(str::to_owned);
    assert!(
        token.is_some(),
        "a presenter listing job.token gets the job's offer token: {request}"
    );
    let reply = state.handle_request(&Request {
        cmd: Command::Session(SessionCmd::OverlayJobRun),
        target: request["job"].as_str().map(str::to_owned),
        args: Some(ngterm_proto::Args {
            token,
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(reply.response.ok, "{reply:?}");
    let (server, mut client) = ngterm_server::endpoint::pair().unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let owner = reply.stream.unwrap();
    let worker = std::thread::spawn(move || owner.adopt(server, Vec::new()));
    let mut text = String::new();
    BufReader::new(client.try_clone().unwrap())
        .read_line(&mut text)
        .unwrap();
    let context: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(context["context"]["command"], "exit 7");
    main_loop.drain(&mut state);
    client
        .write_all(b"{\"kind\":\"started\"}\n{\"kind\":\"exited\",\"code\":7}\n")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        main_loop.drain(&mut state);
        let reply = state.handle_request(&session_request(SessionCmd::OverlayResult, session, json!({})));
        if reply.response.ok {
            assert_eq!(reply.response.result.unwrap()["exitCode"], 7);
            break;
        }
        assert!(Instant::now() < deadline, "{reply:?}");
        std::thread::yield_now();
    }
    client.shutdown(std::net::Shutdown::Both).unwrap();
    worker.join().unwrap();
    pump(&main_loop, &mut state);
}

/// Opens a page on `session` and its channel: the end that the presenter's helper holds, and the thread of the other end.
#[cfg(unix)]
fn open_page_channel(
    state: &mut HeadlessState,
    main_loop: &Loop,
    session: Uuid,
    lines: &Lines,
    dir: &Path,
) -> (ngterm_server::Connection, std::thread::JoinHandle<()>) {
    let file = dir.join("index.html");
    std::fs::write(&file, "<p>hello</p>").unwrap();
    let opened = state.handle_request(&session_request(
        SessionCmd::OverlayOpen,
        session,
        json!({"html":file,"javascript":true,"cwd":dir}),
    ));
    assert!(opened.response.ok, "{opened:?}");
    let token = lines.last("page.request")["page"]["token"].as_str().unwrap().to_owned();
    let reply = state.handle_request(&Request {
        cmd: Command::Session(SessionCmd::OverlayPageServe),
        target: Some(token),
        args: None,
    });
    assert!(reply.response.ok, "{reply:?}");
    let (server, client) = ngterm_server::endpoint::pair().unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let worker = std::thread::spawn(move || reply.stream.unwrap().adopt(server, Vec::new()));
    main_loop.drain(state);
    (client, worker)
}

#[cfg(unix)]
#[test]
fn page_channels_answer_bridge_calls_and_park_on_disconnect() {
    use std::io::{BufRead as _, BufReader, Write as _};
    let (mut state, main_loop, session, lines, _, dir) = presented();
    let (mut client, worker) = open_page_channel(&mut state, &main_loop, session, &lines, dir.path());
    let file = dir.path().join("index.html");
    let frame = ngterm_core::remote::page_serve::PageServeFrame::Bridge {
        id: 1,
        request: "{\"cmd\":\"tree\"}".into(),
    };
    client
        .write_all(&ngterm_core::remote::page_serve::encode(&frame).unwrap())
        .unwrap();
    let mut answers = BufReader::new(client.try_clone().unwrap());
    let text = driven(&main_loop, &mut state, move || {
        let mut text = String::new();
        answers.read_line(&mut text).map(|_| text)
    })
    .unwrap();
    let frame = ngterm_core::remote::page_serve::decode(text.as_bytes()).unwrap();
    let ngterm_core::remote::page_serve::PageServeFrame::Reply { id, response } = frame else {
        panic!("{frame:?}");
    };
    assert_eq!(id, 1);
    let response: Value = serde_json::from_str(&response).unwrap();
    assert_eq!(response["ok"], true, "{response}");
    let resource = ngterm_core::remote::page_serve::PageServeFrame::Resource {
        id: 2,
        path: file.to_string_lossy().into_owned(),
    };
    client
        .write_all(&ngterm_core::remote::page_serve::encode(&resource).unwrap())
        .unwrap();
    let mut reader = BufReader::new(client.try_clone().unwrap());
    let mut body = Vec::new();
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        match ngterm_core::remote::page_serve::decode(line.as_bytes()).unwrap() {
            ngterm_core::remote::page_serve::PageServeFrame::Head { id, .. } => assert_eq!(id, 2),
            ngterm_core::remote::page_serve::PageServeFrame::Chunk { id, data } => {
                assert_eq!(id, 2);
                body.extend(data);
            }
            ngterm_core::remote::page_serve::PageServeFrame::End { id } => {
                assert_eq!(id, 2);
                break;
            }
            frame => panic!("unexpected resource frame: {frame:?}"),
        }
    }
    assert_eq!(body, b"<p>hello</p>");
    client.shutdown(std::net::Shutdown::Both).unwrap();
    worker.join().unwrap();
    pump(&main_loop, &mut state);
    assert!(
        state
            .handle_request(&session_request(SessionCmd::OverlayClose, session, json!({})))
            .response
            .ok
    );
}

#[cfg(unix)]
#[test]
fn presentation_adoption_arms_hello_deadline_and_abandon_releases_the_stream() {
    use std::io::{BufRead as _, BufReader};
    let (mut state, main_loop, session, _, serial, _dir) = presented();
    state.core.presentation_closed(serial);
    assert!(!state.core.has_presentation_streams());
    let present = request(Command::Live(LiveCmd::Present), Some(session), json!({}));
    let reply = state.handle_request(&present);
    assert!(reply.response.ok, "{reply:?}");
    assert!(state.core.has_presentation_streams());
    reply.stream.unwrap().abandon();
    main_loop.drain(&mut state);
    assert!(!state.core.has_presentation_streams());
    // a viewer that sends no hello is closed at the deadline, which this loop runs at once
    let reply = state.handle_request(&present);
    assert!(reply.response.ok, "{reply:?}");
    main_loop.drain(&mut state);
    let (server, client) = ngterm_server::endpoint::pair().unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let owner = reply.stream.unwrap();
    let worker = std::thread::spawn(move || owner.adopt(server, Vec::new()));
    let mut line = String::new();
    let read = BufReader::new(client).read_line(&mut line).unwrap();
    assert_eq!(read, 0, "the stream outlived its hello deadline: {line:?}");
    worker.join().unwrap();
    pump(&main_loop, &mut state);
    assert!(!state.core.has_presentation_streams());
}

#[cfg(unix)]
#[test]
fn presentation_callbacks_obey_shutdown_and_release_failed_posts() {
    let (mut state, main_loop, _, lines, serial, _dir) = presented();
    let mut reader = gated_reader(state.poster.clone(), serial, Core::presentation_line);
    // a bad frame shuts the viewer's channel: the reader's task reaches the core
    reader(b"not a frame".to_vec());
    main_loop.drain(&mut state);
    assert_eq!(lines.shutdowns.get(), 1);
    state.save_on_quit();
    let shutdowns = lines.shutdowns.get();
    assert_eq!(shutdowns, 2, "the quit save left the presentation stream open");
    reader(b"not a frame".to_vec());
    presentation_closer(state.poster.clone(), serial)();
    main_loop.drain(&mut state);
    assert_eq!(
        lines.shutdowns.get(),
        shutdowns,
        "a line after the quit save reached the core"
    );
    assert!(
        state.core.has_presentation_streams(),
        "a close after the quit save reached the core"
    );
    // each failed post gives its inbound slot back, or the reader would block past the limit
    main_loop.closed.store(true, std::sync::atomic::Ordering::Release);
    for _ in 0..=ngterm_core::remote::INBOUND_LIMIT {
        reader(b"{}".to_vec());
    }
    drop(main_loop);
    reader(b"{}".to_vec());
}

#[test]
fn closing_a_session_arms_and_finalizes_its_pending_close() {
    let (mut state, main_loop, session) = fixture();
    let reply = state.handle_request(&session_request(SessionCmd::Close, session, json!({"undoable":true})));
    assert!(reply.response.ok, "{reply:?}");
    let window = state.core.library().active_window_id().unwrap();
    assert!(
        state
            .core
            .library()
            .store(window)
            .unwrap()
            .pending_close_summary()
            .is_some()
    );
    main_loop.drain(&mut state);
    assert!(
        state
            .core
            .library()
            .store(window)
            .unwrap()
            .pending_close_summary()
            .is_none()
    );
}

#[test]
fn a_pending_close_timer_does_nothing_once_quitting() {
    let (mut state, main_loop, session) = fixture();
    let reply = state.handle_request(&session_request(SessionCmd::Close, session, json!({"undoable":true})));
    assert!(reply.response.ok, "{reply:?}");
    // the quit save itself makes every pending close final, so only the phase stands in for it here
    state.phase = Phase::Quitting;
    main_loop.drain(&mut state);
    let window = state.core.library().active_window_id().unwrap();
    assert!(
        state
            .core
            .library()
            .store(window)
            .unwrap()
            .pending_close_summary()
            .is_some()
    );
}

fn active_session(state: &HeadlessState) -> Option<Uuid> {
    let window = state.core.library().active_window_id()?;
    state
        .core
        .library()
        .store(window)?
        .active_session()
        .map(ngterm_core::model::Session::id)
}

#[test]
fn an_auto_follow_timer_selects_a_blocked_session_only_until_the_quit() {
    use ngterm_core::model::{AgentIndicator, AgentStatus};
    let (mut state, _, first) = fixture();
    let created = state.handle_request(&request(
        Command::Session(SessionCmd::New),
        None,
        json!({"name":"waiting"}),
    ));
    assert!(created.response.ok, "{created:?}");
    let blocked: Uuid = created.response.result.unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let window = state.core.library().active_window_id().unwrap();
    let store = state.core.library_mut().store_mut(window).unwrap();
    store.select_session(Some(first));
    let indicator = AgentIndicator {
        status: AgentStatus::Blocked,
        ..AgentIndicator::default()
    };
    store.set_agent_indicator(indicator, blocked);
    // the first take applies the (off) settings, so the explicit config stands from then on
    drop(state.core.take_auto_follow_timers());
    state.core.set_auto_follow(Some(ngterm_core::auto_follow::FollowConfig {
        timeout: Duration::ZERO,
        stay_on_active: false,
    }));
    let timers = state.core.take_auto_follow_timers();
    assert!(!timers.is_empty());
    state.phase = Phase::Quitting;
    for timer in timers.iter().copied() {
        state.fire_auto_follow(timer);
    }
    assert_eq!(active_session(&state), Some(first));
    state.phase = Phase::Running;
    for timer in timers {
        state.fire_auto_follow(timer);
    }
    assert_eq!(active_session(&state), Some(blocked));
}

/// A remote runner answering every command with one output.
struct Runner(String);

impl ngterm_core::remote::tree::RemoteCommandRunner for Runner {
    fn run(&self, _: &[String], _: Duration) -> ngterm_core::remote::tree::RemoteCommandResult {
        ngterm_core::remote::tree::RemoteCommandResult {
            status: 0,
            stdout: self.0.clone(),
            stderr: String::new(),
        }
    }
}

/// A presentation transport whose links note the key the last one opened with, and whether one was stopped.
#[derive(Clone, Default)]
struct Transport {
    key: std::rc::Rc<std::cell::Cell<Option<ngterm_core::remote::LinkKey>>>,
    stopped: std::rc::Rc<std::cell::Cell<bool>>,
}

impl ngterm_core::remote::PresentationTransport for Transport {
    fn open(&self, _: &[String], key: ngterm_core::remote::LinkKey) -> Box<dyn ngterm_core::remote::PresentationLink> {
        self.key.set(Some(key));
        Box::new(self.clone())
    }
}

impl ngterm_core::remote::PresentationLink for Transport {
    fn send(&self, _: &[u8]) {}
    fn stop(&self) {
        self.stopped.set(true);
    }
}

/// The fixture with another machine's session attached as a row, its presentation bridged over `transport`.
fn attached(transport: &Transport) -> (HeadlessState, Arc<Loop>) {
    let (mut state, main_loop, _) = fixture();
    let origin = Uuid::new_v4();
    let pane = Uuid::new_v4();
    let tree = json!({"ok":true,"result":{"remote":{
        "endpoint":{"executable":"/ngterm-session","socketDirectory":"/private"},"presentation":1,
        "sessions":[{"id":origin,"name":"remote build","windowID":"W","windowName":"main","workspaceID":"WS","workspaceName":"dev","cwd":"/","panes":[{"pane":"left","daemon":ngterm_core::live::daemon_name(pane)}]}]
    }}});
    state.core.set_remote_runner(Arc::new(Runner(tree.to_string())));
    state
        .core
        .set_presentation_transport(std::rc::Rc::new(transport.clone()));
    let response = state.core.dispatch(&request(
        Command::Live(LiveCmd::Attach),
        Some(origin),
        json!({"host":"origin"}),
    ));
    assert!(response.ok, "{response:?}");
    state.settle();
    main_loop.drain(&mut state);
    (state, main_loop)
}

#[test]
fn remote_ticks_keep_an_attached_viewer_alive_and_quit_stops_its_transport() {
    let transport = Transport::default();
    let (mut state, main_loop) = attached(&transport);
    assert!(!transport.stopped.get());
    assert!(state.core.remote_wake().is_some());
    state.save_on_quit();
    main_loop.drain(&mut state);
    assert!(transport.stopped.get());
}

#[test]
fn a_held_question_is_checked_again_until_a_terminal_attaches() {
    let (mut state, main_loop, session) = fixture();
    let host = Arc::new(ngterm_host::fakes::FakeSessionHost::new());
    let core = &mut state.core;
    core.set_presenter_only();
    core.install_live_sessions(ngterm_core::LiveInstall {
        host: host.clone(),
        endpoint: ngterm_proto::ControlLiveEndpoint {
            peer: None,
            attach_bridge: None,
            executable: "/bin/false".into(),
            socket_directory: "unused".into(),
        },
        wrap: ngterm_core::live::support::Inputs::default(),
        state_dir: "unused".into(),
        outdated_before: None,
    });
    core.hold_questions(ngterm_core::held_questions::HeldQuestions::default(), Box::new(|| true));
    let store = core.library().store_for_session(session).unwrap();
    let pane = store.session(session).unwrap().pane_identity;
    let name = ngterm_core::live::daemon_name(pane);
    host.set_record(&name, Some(0), None, None);
    let asked = state.handle_request(&request(
        Command::Ask(ngterm_proto::command::AskCmd::Agent),
        Some(session),
        json!({"title": "Which one?", "pane": "left", "buttons": [{"id": "send", "label": "Send"}]}),
    ));
    let asked = driven(&main_loop, &mut state, move || asked.settled());
    assert!(asked.response.ok, "{asked:?}");
    let id = asked.response.result.unwrap()["id"].as_str().unwrap().to_owned();
    let outcome = |state: &mut HeadlessState| {
        let result = Request {
            cmd: Command::Ask(ngterm_proto::command::AskCmd::Result),
            target: Some(id.clone()),
            args: None,
        };
        state.handle_request(&result).response.result.unwrap()["ask"]["result"].clone()
    };
    main_loop.drain(&mut state);
    assert_eq!(outcome(&mut state), "pending");
    host.set_record(&name, Some(1), None, None);
    main_loop.drain(&mut state);
    assert_eq!(outcome(&mut state), "cancelled");
    assert!(!state.armed.held_sweep, "no hold, no check");
}

/// A relay that tells the test of each alert and refuses it, so that the next episode is loud again.
struct Refusing(std::sync::mpsc::Sender<Alert>);

impl AlertSender for Refusing {
    fn send(&self, alert: &Alert) -> Answer {
        let _ = self.0.send(alert.clone());
        Answer::Failed
    }
}

/// Alerts one paired phone of `core` through a [`Refusing`] relay. `state_dir` gets the files of both.
fn alert_a_phone(core: &mut Core, state_dir: &Path) -> std::sync::mpsc::Receiver<Alert> {
    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El";
    let keys = state_dir.join("authorized_keys");
    let line = format!("restrict,pty {KEY} ngterm-phone:0f2c7a4e-9b1d-4c3a-8e5f-1a2b3c4d5e6f:2026-12-01:Pocket\n");
    std::fs::write(&keys, line).unwrap();
    let phones = AuthorizedPhones::new(keys);
    let book = PushBook::new(state_dir);
    book.set("reg_1", &PhoneKey::parse(KEY).unwrap(), &phones).unwrap();
    let (sender, alerts) = std::sync::mpsc::channel();
    let sender = Arc::new(Refusing(sender));
    let delivery = Delivery { book, phones, sender };
    core.alert_phones(PhonePush::new(delivery, "box", Box::new(std::time::SystemTime::now)));
    alerts
}

#[test]
fn an_alert_waits_for_the_user_to_leave_and_its_outcome_reaches_the_core() {
    let (mut state, main_loop, session) = fixture();
    let dir = tempfile::tempdir().unwrap();
    state
        .core
        .hold_questions(ngterm_core::held_questions::HeldQuestions::default(), Box::new(|| true));
    let alerts = alert_a_phone(&mut state.core, dir.path());
    let status = |state: &mut HeadlessState, status: &str| {
        let set = session_request(SessionCmd::Status, session, json!({"status": status}));
        assert!(state.handle_request(&set).response.ok);
    };
    // a core that is not headless and cannot read the use of its machine counts it as in use
    status(&mut state, "blocked");
    main_loop.drain(&mut state);
    assert!(state.armed.alert_retry);
    assert!(alerts.try_recv().is_err());
    state.core.set_presenter_only();
    main_loop.drain(&mut state);
    let alert = alerts.recv_timeout(Duration::from_secs(20)).unwrap();
    assert_eq!((alert.session, alert.registration.as_str()), (session, "reg_1"));
    assert!(!state.armed.alert_retry, "no alert waits, no check");

    // an alert on its way mutes the next episode, until its outcome comes back through the loop
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        main_loop.drain(&mut state);
        status(&mut state, "active");
        status(&mut state, "blocked");
        if alerts.recv_timeout(Duration::from_millis(20)).is_ok() {
            break;
        }
        assert!(Instant::now() < deadline, "the refused alert still mutes its session");
    }
}

#[test]
fn a_viewers_reports_reach_the_core_only_until_the_quit() {
    let reports: [fn(&mut HeadlessState, ngterm_core::remote::LinkKey); 2] = [
        |state, key| state.viewer_line(key, b"not a frame"),
        |state, key| state.viewer_closed(key, "closed"),
    ];
    for report in reports {
        let transport = Transport::default();
        let (mut state, _main_loop) = attached(&transport);
        let key = transport.key.get().expect("the attach opened a link");
        // the quit save stops every link itself, so only the phase stands in for it here
        state.phase = Phase::Quitting;
        report(&mut state, key);
        assert!(!transport.stopped.get(), "a report after the quit reached the core");
        // a bad frame or a close fails the link, which stops it
        state.phase = Phase::Running;
        report(&mut state, key);
        assert!(transport.stopped.get());
    }
}

#[test]
fn focus_timers_and_notification_effects_are_drained_without_a_display() {
    let (mut state, main_loop, session) = fixture();
    let response = state.handle_request(&session_request(SessionCmd::Split, session, json!({})));
    assert!(response.response.ok, "{response:?}");
    let response = state.handle_request(&session_request(SessionCmd::Focus, session, json!({"pane":"right"})));
    assert!(response.response.ok, "{response:?}");
    let response = state.handle_request(&request(
        Command::Notify,
        Some(session),
        json!({"title":"done","body":"build complete"}),
    ));
    assert!(response.response.ok, "{response:?}");
    main_loop.drain(&mut state);
    assert!(state.core.take_notifications().is_empty());
    state.save_on_quit();
    main_loop.drain(&mut state);
}

/// Upstream's `PaneObserver.settle`: a replacement that cannot start leaves the session ended.
#[cfg(unix)]
#[test]
fn a_terminal_that_cannot_start_leaves_its_session_ended() {
    let (mut state, _, session) = fixture();
    let window = state.core.library().active_window_id().unwrap();
    let config = ngterm_core::ghostty_config::GhosttyConfig::default();
    *state.panes.borrow_mut() = Panes::new(
        PaneEnvironment {
            socket: "private.sock".into(),
            program_version: "test".into(),
            host: ngterm_term::Host::new(&config, Some("/bin/sh".into()), None, None),
            config,
            // a terminal of no cells cannot be made
            grid: (0, 0),
            hostname: || Some("box".into()),
        },
        Arc::new(|_, _| {}),
    );
    state.land();
    let found = state.core.library().store(window).unwrap().session(session).unwrap();
    assert!(found.ended, "the session stays, ended");
    assert_eq!(state.terminals(), 0, "an ended session mounts no terminal");
    let tree = state.handle_request(&request(Command::Tree, None, json!({})));
    let node = &tree.response.result.unwrap()["tree"]["workspaces"][0]["sessions"][0];
    assert_eq!(node["ended"], json!(true));
    state.teardown();
}

#[cfg(unix)]
#[test]
fn land_and_drain_deliver_real_terminal_reports_then_remove_closed_panes() {
    let (mut state, _, session) = fixture();
    let window = state.core.library().active_window_id().unwrap();
    {
        let found = state
            .core
            .library_mut()
            .store_mut(window)
            .unwrap()
            .session_mut(session)
            .unwrap();
        found.launch.command = Some("printf '\\033]2;worker-title\\007\\033]7;file://box/var/tmp\\007\\033]777;notify;task;complete\\007'; exit 0".into());
        found.launch.wait = true;
    }
    let config = ngterm_core::ghostty_config::GhosttyConfig::default();
    let (sender, wake) = std::sync::mpsc::channel();
    *state.panes.borrow_mut() = Panes::new(
        PaneEnvironment {
            socket: "private.sock".into(),
            program_version: "test".into(),
            host: ngterm_term::Host::new(&config, Some("/bin/sh".into()), None, None),
            config,
            grid: (80, 24),
            hostname: || Some("box".into()),
        },
        Arc::new(move |session, token| {
            let _ = sender.send((session, token));
        }),
    );
    state.land();
    assert_eq!(state.terminals(), 1);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (session, token) = wake
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        state.drain_pane(session, &token);
        let found = state.core.library().store(window).unwrap().session(session).unwrap();
        if found.osc_title.as_deref() == Some("worker-title") && found.current_cwd.as_deref() == Some("/var/tmp") {
            break;
        }
    }
    assert!(state.core.take_notifications().is_empty());
    state.land();
    assert_eq!(state.terminals(), 1);
    let reply = state.handle_request(&session_request(SessionCmd::Close, session, json!({})));
    assert!(reply.response.ok, "{reply:?}");
    state.land();
    assert_eq!(state.terminals(), 0);
    state.teardown();
}

#[cfg(unix)]
#[test]
fn a_real_panes_progress_reaches_the_tree_and_goes_with_the_program() {
    let (mut state, main_loop, session) = fixture();
    let window = state.core.library().active_window_id().unwrap();
    let found = state
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .session_mut(session)
        .unwrap();
    found.launch.command =
        Some("printf '\\033]9;4;1;41\\007\\033]9;4;1;42\\007'; read -r _; printf '\\033]9;4;0\\007'; read -r _".into());
    let config = ngterm_core::ghostty_config::GhosttyConfig::default();
    let (sender, wake) = std::sync::mpsc::channel();
    *state.panes.borrow_mut() = Panes::new(
        PaneEnvironment {
            socket: "private.sock".into(),
            program_version: "test".into(),
            host: ngterm_term::Host::new(&config, Some("/bin/sh".into()), None, None),
            config,
            grid: (80, 24),
            hostname: || Some("box".into()),
        },
        Arc::new(move |session, token| {
            let _ = sender.send((session, token));
        }),
    );
    state.land();
    let progress = |state: &mut HeadlessState| {
        let tree = state.handle_request(&Request {
            cmd: Command::Tree,
            target: None,
            args: None,
        });
        let tree = serde_json::to_value(tree.response).unwrap();
        tree["result"]["tree"]["workspaces"][0]["sessions"][0]["progress"].clone()
    };
    let until = |state: &mut HeadlessState, wanted: serde_json::Value| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while progress(state) != wanted {
            assert!(Instant::now() < deadline, "the tree never shows {wanted}");
            if let Ok((session, token)) = wake.recv_timeout(Duration::from_millis(20)) {
                state.drain_pane(session, &token);
            }
            main_loop.drain(state);
        }
    };
    // 42 comes inside the interval after 41, so only the tick can publish it
    until(&mut state, json!([{"pane": "left", "state": "set", "percent": 42}]));
    let write = |state: &mut HeadlessState, percent: i64| {
        let args = json!({"mode": "set", "percent": percent});
        let reply = state.handle_request(&session_request(SessionCmd::Progress, session, args));
        assert!(reply.response.ok, "{reply:?}");
    };
    write(&mut state, 60);
    // inside the interval too: the command arms the tick that publishes it
    write(&mut state, 61);
    until(&mut state, json!([{"pane": "left", "state": "set", "percent": 61}]));
    let typed = state.handle_request(&session_request(SessionCmd::Type, session, json!({"text": "\n"})));
    assert!(typed.response.ok, "{typed:?}");
    until(&mut state, serde_json::Value::Null);
    state.teardown();
}

#[cfg(unix)]
#[test]
fn a_followers_poll_leaves_the_terminals_to_the_next_task() {
    let polls = [
        Request::new(Command::Events(ngterm_proto::command::EventsCmd::Read)),
        Request::new(Command::Msg(ngterm_proto::command::MsgCmd::Read)),
        Request::new(Command::Tree),
    ];
    for poll in polls {
        let (mut state, _, _) = fixture();
        let config = ngterm_core::ghostty_config::GhosttyConfig::default();
        *state.panes.borrow_mut() = Panes::new(
            PaneEnvironment {
                socket: "private.sock".into(),
                program_version: "test".into(),
                host: ngterm_term::Host::new(&config, Some("/bin/sh".into()), None, None),
                config,
                grid: (80, 24),
                hostname: || Some("box".into()),
            },
            Arc::new(|_, _| {}),
        );
        drop(state.handle_request(&poll));
        state.land();
        assert_eq!(state.terminals(), 0, "{:?}", poll.cmd);
        let list = Command::Window(ngterm_proto::command::WindowCmd::List);
        drop(state.handle_request(&Request::new(list)));
        state.land();
        assert_eq!(state.terminals(), 1, "{:?}", poll.cmd);
        state.teardown();
    }
}

#[cfg(unix)]
#[test]
fn a_followers_poll_that_waits_for_a_listing_leaves_the_terminals_to_the_next_task() {
    let (mut state, main_loop, session, _lines, _serial, _dir) = presented();
    state.land();
    main_loop.drain(&mut state);
    let store = state.core.library_mut().store_for_session_mut(session).unwrap();
    let found = store.session_mut(session).unwrap();
    let mailbox = format!("{session}:{}", found.pane_identity).to_uppercase();
    found.surface.take();
    main_loop.tasks.lock().unwrap().clear();

    let poll = request(
        Command::Msg(ngterm_proto::command::MsgCmd::Read),
        None,
        json!({"identity": mailbox}),
    );
    let reply = state.handle_request(&poll);
    assert!(state.unchanged, "the poll that waits");
    state.land();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut steps = 0;
    while !main_loop.tasks.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the poll gets no answer");
        std::thread::sleep(Duration::from_millis(2));
        main_loop.drain(&mut state);
        assert!(state.unchanged, "a step of the poll");
        state.land();
        steps += 1;
    }
    assert!(steps > 0, "the poll waits for a listing");
    assert!(!reply.settled().response.ok, "no live session runs for the pane");
    state.teardown();
}

#[cfg(unix)]
fn mail_request(cmd: ngterm_proto::command::MsgCmd, args: Value) -> Request {
    request(Command::Msg(cmd), None, args)
}

/// A main pane with one message. With no terminal, each read of it waits for a listing.
#[cfg(unix)]
struct Mailbox {
    state: HeadlessState,
    main_loop: Arc<Loop>,
    host: Arc<ngterm_host::fakes::FakeSessionHost>,
    send: Request,
    take: Request,
    look: Request,
    session: Uuid,
    lines: Lines,
    dir: tempfile::TempDir,
}

#[cfg(unix)]
impl Mailbox {
    fn new(terminal: bool) -> Self {
        use ngterm_proto::command::MsgCmd;
        let host = Arc::new(ngterm_host::fakes::FakeSessionHost::new());
        let (mut state, main_loop, session, lines, _serial, dir) = presented_on(Arc::clone(&host));
        let store = state.core.library_mut().store_for_session_mut(session).unwrap();
        let pane = store.session(session).unwrap().pane_identity;
        let address = format!("{session}:{pane}").to_uppercase();
        let send = mail_request(MsgCmd::Send, json!({"body": "mail", "recipients": [address]}));
        let reply = state.handle_request(&send);
        assert!(reply.response.ok, "{reply:?}");
        if !terminal {
            let store = state.core.library_mut().store_for_session_mut(session).unwrap();
            store.session_mut(session).unwrap().surface.take();
            host.set_record(&ngterm_core::live::daemon_name(pane), Some(0), Some(100), None);
        }
        Self {
            state,
            main_loop,
            host,
            send,
            take: mail_request(MsgCmd::Read, json!({"identity": address, "ack": true})),
            look: mail_request(MsgCmd::Read, json!({"identity": address})),
            session,
            lines,
            dir,
        }
    }

    /// The channel of a page whose script asked to take the mail, as the presenter's helper holds it.
    fn take_from_page(&mut self) -> (ngterm_server::Connection, std::thread::JoinHandle<()>) {
        use std::io::Write as _;
        let (state, dir) = (&mut self.state, self.dir.path());
        let (mut client, worker) = open_page_channel(state, &self.main_loop, self.session, &self.lines, dir);
        self.main_loop.tasks.lock().unwrap().clear();
        let frame = ngterm_core::remote::page_serve::PageServeFrame::Bridge {
            id: 1,
            request: serde_json::to_string(&self.take).unwrap(),
        };
        let line = ngterm_core::remote::page_serve::encode(&frame).unwrap();
        client.write_all(&line).unwrap();
        pump(&self.main_loop, &mut self.state);
        (client, worker)
    }

    fn answer(&mut self, request: &Request) -> Reply {
        let reply = self.state.handle_request(request);
        driven(&self.main_loop, &mut self.state, || reply.settled())
    }

    /// The mail that the next reader gets, after the read of a client that is gone ended.
    fn next_mail(&mut self) -> Vec<Value> {
        while !self.main_loop.tasks.lock().unwrap().is_empty() {
            self.main_loop.drain(&mut self.state);
            std::thread::sleep(Duration::from_millis(1));
        }
        let (look, deadline) = (self.look.clone(), Instant::now() + Duration::from_secs(10));
        loop {
            let mail = Self::bodies(&self.answer(&look));
            if !mail.is_empty() || Instant::now() >= deadline {
                return mail;
            }
        }
    }

    /// A control server for this mailbox, and a client that asked it to take the mail.
    fn serve(
        &self,
    ) -> (
        ngterm_server::ControlServer,
        ngterm_server::Connection,
        tempfile::TempDir,
    ) {
        use std::io::Write as _;
        let dir = tempfile::Builder::new().prefix("ngt").tempdir_in("/tmp").unwrap();
        let mut server = ngterm_server::ControlServer::new(dir.path().join("c.sock"));
        let main_loop: Arc<dyn MainLoop<HeadlessState>> = Arc::clone(&self.main_loop) as _;
        server
            .start(main_loop, |state: &mut HeadlessState, request| {
                state.handle_request(&request)
            })
            .unwrap();
        self.main_loop.tasks.lock().unwrap().clear();
        let mut client = ngterm_server::connect(server.socket_path()).unwrap();
        let mut line = serde_json::to_vec(&self.take).unwrap();
        line.push(b'\n');
        client.write_all(&line).unwrap();
        (server, client, dir)
    }

    fn bodies(reply: &Reply) -> Vec<Value> {
        let result = reply.response.result.as_ref().expect("a batch");
        let messages = result["messages"].as_array().unwrap();
        messages.iter().map(|message| message["body"].clone()).collect()
    }
}

/// Closes `client`, also for a copy that a new child process of another test has for a moment.
#[cfg(unix)]
fn hang_up(client: ngterm_server::Connection) {
    client.shutdown(std::net::Shutdown::Both).unwrap();
    drop(client);
}

#[cfg(unix)]
#[test]
fn mail_goes_back_when_the_answer_of_its_read_is_not_written() {
    for terminal in [true, false] {
        let mut mailbox = Mailbox::new(terminal);
        let take = mailbox.take.clone();
        let reply = mailbox.answer(&take);
        assert_eq!(Mailbox::bodies(&reply), ["mail"]);
        let look = mailbox.look.clone();
        assert!(Mailbox::bodies(&mailbox.answer(&look)).is_empty());
        drop(reply);
        mailbox.main_loop.drain(&mut mailbox.state);
        assert_eq!(
            Mailbox::bodies(&mailbox.answer(&look)),
            ["mail"],
            "terminal: {terminal}"
        );
        mailbox.state.teardown();
    }
}

#[cfg(unix)]
#[test]
fn mail_goes_back_when_its_client_leaves_in_the_middle_of_the_answer() {
    use std::io::Read as _;
    let mut mailbox = Mailbox::new(true);
    // more than the socket buffers hold, so the end of the answer is not written
    let body = "x".repeat(64 * 1024);
    mailbox.send.args.as_mut().unwrap().body = Some(body.clone());
    let send = mailbox.send.clone();
    for _ in 0..15 {
        assert!(mailbox.answer(&send).response.ok);
    }
    let (_server, mut client, _socket) = mailbox.serve();
    pump(&mailbox.main_loop, &mut mailbox.state);
    client.read_exact(&mut [0]).unwrap();
    let look = mailbox.look.clone();
    assert!(Mailbox::bodies(&mailbox.answer(&look)).is_empty());
    hang_up(client);
    let bodies = mailbox.next_mail();
    assert_eq!(bodies.len(), 16);
    assert_eq!((&bodies[0], &bodies[15]), (&json!("mail"), &json!(body)));
    mailbox.state.teardown();
}

#[cfg(unix)]
#[test]
fn a_read_whose_client_left_while_it_waited_leaves_the_mail_to_the_next_one() {
    let mut mailbox = Mailbox::new(false);
    let host = Arc::clone(&mailbox.host);
    let stalled = host.hold_lists();
    let (_server, client, _socket) = mailbox.serve();
    pump(&mailbox.main_loop, &mut mailbox.state);
    assert!(
        !mailbox.main_loop.tasks.lock().unwrap().is_empty(),
        "the read waits for a listing"
    );
    hang_up(client);
    drop(stalled);
    let take = mailbox.take.clone();
    assert_eq!(Mailbox::bodies(&mailbox.answer(&take)), ["mail"]);
    mailbox.state.teardown();
}

#[cfg(unix)]
#[test]
fn a_page_whose_channel_closed_while_its_read_waited_leaves_the_mail_to_the_next_one() {
    let mut mailbox = Mailbox::new(false);
    let host = Arc::clone(&mailbox.host);
    let stalled = host.hold_lists();
    let (client, worker) = mailbox.take_from_page();
    assert!(
        !mailbox.main_loop.tasks.lock().unwrap().is_empty(),
        "the read waits for a listing"
    );
    hang_up(client);
    worker.join().unwrap();
    drop(stalled);
    assert_eq!(mailbox.next_mail().len(), 1);
    mailbox.state.teardown();
}

#[cfg(unix)]
#[test]
fn mail_goes_back_when_its_answer_is_too_large_for_the_channel_of_the_page() {
    use std::io::{BufRead as _, BufReader};
    let mut mailbox = Mailbox::new(true);
    mailbox.send.args.as_mut().unwrap().body = Some("x".repeat(64 * 1024));
    let send = mailbox.send.clone();
    for _ in 0..4 {
        assert!(mailbox.answer(&send).response.ok);
    }
    let (client, worker) = mailbox.take_from_page();
    let mut line = String::new();
    BufReader::new(client.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.contains("answer too large for the channel"), "{line}");
    let look = mailbox.look.clone();
    mailbox.main_loop.drain(&mut mailbox.state);
    assert_eq!(Mailbox::bodies(&mailbox.answer(&look)).len(), 5);
    hang_up(client);
    worker.join().unwrap();
    mailbox.state.teardown();
}

#[cfg(unix)]
#[test]
fn a_step_that_only_waits_for_a_listing_leaves_the_terminals_alone() {
    let host = Arc::new(ngterm_host::fakes::FakeSessionHost::new());
    let (mut state, main_loop, _session, _lines, _serial, _dir) = presented_on(Arc::clone(&host));
    state.land();
    main_loop.tasks.lock().unwrap().clear();
    let stalled = host.hold_lists();
    let reply = state.handle_request(&Request::new(Command::Live(LiveCmd::List)));
    let step = |state: &mut HeadlessState| {
        state.unchanged = false;
        let task = main_loop.tasks.lock().unwrap().pop_back().expect("the command waits");
        task(state);
        state.unchanged
    };
    assert!(step(&mut state), "a step that waits on settled");
    drop(stalled);
    let deadline = Instant::now() + Duration::from_secs(10);
    while step(&mut state) {
        assert!(Instant::now() < deadline, "no answer");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(reply.settled().response.ok);
    state.teardown();
}

#[test]
fn a_debounced_font_change_also_saves_the_latest_terminal_directory() {
    let (mut state, main_loop, _) = fixture();
    let dir = tempfile::tempdir().unwrap();
    let env = ngterm_core::paths::MapEnv::new()
        .with("HOME", dir.path())
        .with("NGTERM_STATE_DIR", dir.path());
    state.core = Core::new(
        CoreConfig {
            app: crate::identity(),
            capabilities: Vec::new(),
        },
        crate::load_state(&env),
    );
    let window = state.core.library().active_window_id().unwrap();
    let session = state
        .core
        .library()
        .store(window)
        .unwrap()
        .sessions()
        .next()
        .unwrap()
        .id();
    let token = {
        let found = state
            .core
            .library_mut()
            .store_mut(window)
            .unwrap()
            .session_mut(session)
            .unwrap();
        let token = ngterm_core::pane_env::uuid_string(found.pane_identity);
        found
            .pane_slot_mut(ngterm_core::model::StatusPane::Left)
            .replace(Box::new(ngterm_host::fakes::FakeSurface::new(&token)));
        token
    };
    assert!(
        state
            .core
            .report_pane(session, &token, &ngterm_core::PaneReport::Pwd("/var/tmp".into()))
    );
    state
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .set_font_size(session, 16.0);
    state.settle();
    main_loop.drain(&mut state);
    let restored = crate::load_state(&env);
    assert_eq!(
        restored
            .library
            .store(window)
            .unwrap()
            .session(session)
            .unwrap()
            .effective_cwd(),
        "/var/tmp"
    );
    state.save_on_quit();
    main_loop.drain(&mut state);
}

/// A pane that runs `sleep 600` in its directory, and the windows of its app on disk.
#[cfg(unix)]
struct Sleeping {
    state: HeadlessState,
    main_loop: Arc<Loop>,
    program: std::process::Child,
    terminal: ngterm_host::fakes::FakeSurfaceProbe,
    file: std::path::PathBuf,
    dir: tempfile::TempDir,
}

#[cfg(unix)]
impl Drop for Sleeping {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

#[cfg(unix)]
impl Sleeping {
    fn new() -> Self {
        use std::os::unix::process::CommandExt as _;

        let (mut state, main_loop, _) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let env = ngterm_core::paths::MapEnv::new()
            .with("HOME", dir.path())
            .with("NGTERM_STATE_DIR", dir.path());
        state.core = Core::new(
            CoreConfig {
                app: crate::identity(),
                capabilities: Vec::new(),
            },
            crate::load_state(&env),
        );
        state.core.force_restore_mode(ngterm_core::persist::RestoreMode::Live);
        let program = std::process::Command::new("sleep")
            .arg("600")
            .current_dir(dir.path())
            .process_group(0)
            .spawn()
            .unwrap();
        let window = state.core.library().active_window_id().unwrap();
        let name = format!("{}.json", ngterm_core::pane_env::uuid_string(window));
        let surface = ngterm_host::fakes::FakeSurface::new("pane");
        let sleeping = Self {
            terminal: surface.probe(),
            file: dir.path().join("windows").join(name),
            state,
            main_loop,
            program,
            dir,
        };
        sleeping.shown(window, surface)
    }

    fn shown(mut self, window: Uuid, surface: ngterm_host::fakes::FakeSurface) -> Self {
        let pid = i32::try_from(self.program.id()).unwrap();
        let table = ngterm_app::process_table::ProcTable::new();
        let deadline = Instant::now() + Duration::from_secs(30);
        // a spawn returns before the kernel shows the argv of the new program
        while ngterm_host::ProcessTable::argv(&table, pid).is_none_or(|argv| argv != ["sleep", "600"]) {
            assert!(Instant::now() < deadline, "`sleep` never ran");
            std::thread::sleep(Duration::from_millis(1));
        }
        let store = self.state.core.library_mut().store_mut(window).unwrap();
        let id = store.sessions().next().unwrap().id();
        let session = store.session_mut(id).unwrap();
        self.terminal.set_realized(true);
        self.terminal.set_foreground_pid(Some(self.program.id()));
        session.set_current_cwd(self.dir.path().to_str().unwrap());
        let _ = session.surface.replace(Box::new(surface));
        self
    }

    fn saved(&self) -> Option<Value> {
        let window: Value = serde_json::from_slice(&std::fs::read(&self.file).ok()?).ok()?;
        let command = &window["workspaces"][0]["sessions"][0]["foregroundCommand"];
        (!command.is_null()).then(|| command.clone())
    }

    /// Runs what the pass that started posts, until the file has the program.
    fn records(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut tasks = 0;
        while self.saved().is_none() && Instant::now() < deadline {
            let batch = std::mem::take(&mut *self.main_loop.tasks.lock().unwrap());
            // the first one is the next pass, and the second one has what this pass read
            for task in batch {
                tasks += 1;
                if tasks > 1 {
                    task(&mut self.state);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(self.saved(), Some(json!(["sleep", "600"])));
    }
}

/// What a power loss leaves: each pass arms the next, and the file has the program that a pane runs.
#[cfg(unix)]
#[test]
fn the_running_commands_autosave_writes_a_panes_program_and_arms_the_next_pass() {
    let mut pane = Sleeping::new();
    pane.state.arm_foreground_autosave(Duration::from_mins(5));
    pane.main_loop.drain(&mut pane.state);
    pane.records();

    pane.state.phase = Phase::Quitting;
    pane.state.save_running_commands(Duration::from_mins(5));
    assert!(
        pane.main_loop.tasks.lock().unwrap().is_empty(),
        "a quit ends the passes"
    );
}

/// The app reads the end of the line before the program 100 ms after the pass found the program, and the quit gets no
/// answer from the pane.
#[cfg(unix)]
#[test]
fn an_end_that_comes_soon_after_the_autosave_does_not_drop_a_program_that_runs() {
    use ngterm_host::{CommandEnd, CommandLine};

    let mut before = CommandLine::default();
    before.start(Instant::now(), false);
    let mut pane = Sleeping::new();
    let copied = before.clone();
    pane.terminal.set_command_line(move || copied.clone());
    pane.state.save_running_commands(Duration::from_mins(5));
    std::thread::sleep(Duration::from_millis(100));
    before.finish(CommandEnd {
        at: Instant::now(),
        code: Some(0),
    });
    pane.records();

    let table = ngterm_app::process_table::ProcTable::new();
    pane.state.core.set_process_table(Box::new(table), None);
    std::thread::sleep(ngterm_core::model::SHUTDOWN_LIMIT);
    pane.terminal.set_foreground_pid(None);
    pane.state.save_on_quit();
    assert_eq!(pane.saved(), Some(json!(["sleep", "600"])));
}

/// An ask opened with `--timeout` ends cancelled once the loop runs its expiry past the deadline.
#[test]
fn a_timed_ask_is_cancelled_by_its_expiry_on_the_loop() {
    use ngterm_proto::command::AskCmd;
    let (mut state, main_loop, session) = fixture();
    let opened = state.handle_request(&request(
        Command::Ask(AskCmd::Open),
        Some(session),
        json!({"title": "t", "buttons": [{"id": "ok", "label": "OK"}], "timeout": 0.01}),
    ));
    assert!(opened.response.ok, "{opened:?}");
    let id = opened.response.result.unwrap()["id"].as_str().unwrap().to_owned();
    std::thread::sleep(Duration::from_millis(20));
    main_loop.drain(&mut state);
    let read = state.handle_request(&Request {
        cmd: Command::Ask(AskCmd::Result),
        target: Some(id),
        args: None,
    });
    assert_eq!(read.response.result.unwrap()["ask"], json!({"result": "cancelled"}));
}

/// Reads the next catalog frame a stream's far end received.
#[cfg(unix)]
fn next_frame(reader: &mut impl std::io::BufRead) -> Value {
    let mut line = String::new();
    assert!(reader.read_line(&mut line).unwrap() > 0, "the catalog stream closed");
    serde_json::from_str(&line).unwrap()
}

/// A remote window's `catalog.subscribe` becomes a stream: its hello is answered with the snapshot, a structural
/// request publishes its change on it, a stream silent past its hello deadline is closed, and a closed one leaves
/// the core.
#[cfg(unix)]
#[test]
fn a_catalog_subscription_streams_the_snapshot_then_each_change() {
    use std::io::{BufReader, Write as _};
    let (mut state, main_loop, session) = fixture();
    state.core.serve_catalog(uuid::Uuid::new_v4(), None);
    let subscribe = request(Command::Catalog(CatalogCmd::Subscribe), None, json!({}));
    let reply = state.handle_request(&subscribe);
    assert!(reply.response.ok, "{reply:?}");
    // the hello deadline and the heartbeat this loop would run at once
    main_loop.tasks.lock().unwrap().clear();
    let (server, mut client) = ngterm_server::endpoint::pair().unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let owner = reply.stream.unwrap();
    let worker = std::thread::spawn(move || owner.adopt(server, Vec::new()));
    client
        .write_all(b"{\"kind\":\"hello\",\"hello\":{\"version\":1}}\n")
        .unwrap();
    pump(&main_loop, &mut state);
    let mut reader = BufReader::new(client.try_clone().unwrap());
    assert_eq!(next_frame(&mut reader)["kind"], "hello");
    let snapshot = next_frame(&mut reader);
    assert_eq!(snapshot["kind"], "snapshot");
    let listed = snapshot["snapshot"]["workspaces"][0]["sessions"][0]["id"].clone();
    assert_eq!(listed, json!(ngterm_core::pane_env::uuid_string(session)));
    let created = state.handle_request(&request(Command::Session(SessionCmd::New), None, json!({})));
    assert!(created.response.ok, "{created:?}");
    let delta = next_frame(&mut reader);
    assert_eq!(
        (delta["kind"].clone(), delta["rev"].clone()),
        (json!("session.added"), json!(1))
    );
    drop(reader);
    drop(client);
    worker.join().unwrap();
    pump(&main_loop, &mut state);
    assert!(!state.core.catalog_heartbeat(), "a closed stream stayed in the core");

    let reply = state.handle_request(&subscribe);
    main_loop.drain(&mut state);
    let (server, client) = ngterm_server::endpoint::pair().unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let owner = reply.stream.unwrap();
    let worker = std::thread::spawn(move || owner.adopt(server, Vec::new()));
    let mut line = String::new();
    let read = std::io::BufRead::read_line(&mut BufReader::new(client), &mut line).unwrap();
    assert_eq!(read, 0, "the stream outlived its hello deadline: {line:?}");
    worker.join().unwrap();
}

#[cfg(unix)]
#[test]
fn the_quit_closes_the_catalog_streams_and_a_late_close_reaches_nothing() {
    use std::io::{BufRead as _, BufReader};
    let (mut state, main_loop, _) = fixture();
    state.core.serve_catalog(uuid::Uuid::new_v4(), None);
    let reply = state.handle_request(&request(Command::Catalog(CatalogCmd::Subscribe), None, json!({})));
    assert!(reply.response.ok, "{reply:?}");
    let (server, client) = ngterm_server::endpoint::pair().unwrap();
    // well inside the hello deadline, which this test never runs: only the quit can close the stream in time
    client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let owner = reply.stream.unwrap();
    let worker = std::thread::spawn(move || owner.adopt(server, Vec::new()));
    state.save_on_quit();
    let mut line = String::new();
    let read = BufReader::new(client).read_line(&mut line).unwrap();
    assert_eq!(read, 0, "the stream outlived the quit save: {line:?}");
    worker.join().unwrap();
    // the deadline, the heartbeat and the stream's close all run after the quit save
    main_loop.drain(&mut state);
    assert!(
        state.core.catalog_heartbeat(),
        "a task after the quit save reached the catalog"
    );
}

/// Runs the read the watch posts once it has armed, so later values can only come from a file event.
fn run_the_first_read(main_loop: &Loop, state: &mut HeadlessState) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while main_loop.tasks.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the watch never read the file");
        std::thread::sleep(Duration::from_millis(10));
    }
    main_loop.drain(state);
}

fn wait_for_timeout(main_loop: &Loop, state: &mut HeadlessState, host: &str, seconds: u64) {
    use ngterm_core::remote::connect_timeout;
    let deadline = Instant::now() + Duration::from_secs(30);
    while u64::from(connect_timeout::seconds(host)) != seconds {
        assert!(
            Instant::now() < deadline,
            "the edit to {seconds} s never reached the ssh lines"
        );
        std::thread::sleep(Duration::from_millis(10));
        main_loop.drain(state);
    }
}

#[test]
fn a_remotes_conf_edit_reaches_the_next_ssh_without_a_restart() {
    use ngterm_core::remote::connect_timeout;
    let (mut state, main_loop, _) = fixture();
    let locate = |dir: &Path| {
        ngterm_core::paths::ConfigLocator::capture(&ngterm_core::paths::MapEnv::new().with("NGTERM_STATE_DIR", dir))
    };
    let write = |dir: &Path, seconds: u64| {
        let path = dir.join("config/remotes.conf");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!("connect-timeout headless-watched = {seconds}\nheadless-watched\n"),
        )
        .unwrap();
    };
    let dir = tempfile::tempdir().unwrap();
    state.core.set_config_locator(locate(dir.path()));
    write(dir.path(), 20);
    state.core.load_remotes_at_launch();
    assert_eq!(connect_timeout::seconds("headless-watched"), 20);
    state.watch_remotes();
    run_the_first_read(&main_loop, &mut state);
    assert_eq!(connect_timeout::seconds("headless-watched"), 20);
    write(dir.path(), 35);
    wait_for_timeout(&main_loop, &mut state, "headless-watched", 35);

    let moved = tempfile::tempdir().unwrap();
    write(moved.path(), 35);
    state.core.set_config_locator(locate(moved.path()));
    state.settle();
    run_the_first_read(&main_loop, &mut state);
    write(moved.path(), 50);
    wait_for_timeout(&main_loop, &mut state, "headless-watched", 50);

    state.teardown();
    std::fs::write(moved.path().join("config/remotes.conf"), "headless-watched\n").unwrap();
    std::thread::sleep(ngterm_app::remotes_watcher::DEBOUNCE * 6);
    main_loop.drain(&mut state);
    assert_eq!(
        connect_timeout::seconds("headless-watched"),
        50,
        "a torn-down instance stops reading"
    );
    connect_timeout::install(connect_timeout::ConnectTimeouts::default());
}

/// A catalog line channel that keeps nothing.
struct Discard;

impl ngterm_core::LineChannel for Discard {
    fn send(&self, _: Vec<u8>) -> bool {
        true
    }

    fn shutdown(&self) {}
}

/// While a viewer subscribes to the catalog, the terminals follow the model before each refresh: its snapshot comes
/// after the seeded session's pane started, and `session.new`'s own reply after the new one's, with no land in
/// between, so the viewer is never shown a pane whose daemon does not run yet.
#[test]
fn a_subscribed_catalog_starts_each_terminal_before_it_lists_it() {
    let (mut state, _main_loop, _) = fixture();
    state.core.serve_catalog(Uuid::new_v4(), None);
    let serial = state.core.adopt_catalog_stream(Box::new(Discard));

    state
        .core
        .catalog_line(serial, br#"{"kind":"hello","hello":{"version":1}}"#);
    assert_eq!(state.terminals(), 1, "the seeded session's terminal");
    let reply = state.handle_request(&request(Command::Session(SessionCmd::New), None, json!({})));

    assert!(reply.response.ok, "{reply:?}");
    assert_eq!(state.terminals(), 2, "and the new one's");
    state.teardown();
    assert_eq!(state.terminals(), 0);
}

/// A state whose session is a live one over a fake host, with its loop, its session and the host.
fn live_fixture() -> (HeadlessState, Arc<Loop>, Uuid, Arc<ngterm_host::fakes::FakeSessionHost>) {
    let (mut state, main_loop, session) = fixture();
    let host = Arc::new(ngterm_host::fakes::FakeSessionHost::new());
    state.core.install_live_sessions(ngterm_core::LiveInstall {
        host: Arc::clone(&host) as Arc<dyn ngterm_host::SessionHost>,
        endpoint: ngterm_proto::ControlLiveEndpoint {
            peer: None,
            attach_bridge: None,
            executable: String::new(),
            socket_directory: String::new(),
        },
        wrap: ngterm_core::live::support::Inputs::default(),
        state_dir: std::path::PathBuf::new(),
        outdated_before: None,
    });
    (state, main_loop, session, host)
}

#[test]
fn a_close_answers_its_client_only_after_the_program_ended() {
    let (mut state, main_loop, session, host) = live_fixture();
    host.hold_kills(true);
    let reply = state.handle_request(&session_request(SessionCmd::Close, session, json!({})));
    let (sender, answered) = std::sync::mpsc::channel();
    let client = std::thread::spawn(move || sender.send(reply.settled().response).unwrap());
    for _ in 0..3 {
        main_loop.drain(&mut state);
        assert!(state.handle_request(&Request::new(Command::Tree)).response.ok);
    }
    assert!(
        answered.recv_timeout(Duration::from_millis(100)).is_err(),
        "the close answered while its program ran"
    );
    host.hold_kills(false);
    assert!(answered.recv_timeout(Duration::from_secs(5)).unwrap().ok);
    client.join().unwrap();
    assert_eq!(host.kills().len(), 1);
}

/// The process takes its threads with it: the answer, which waits a second for the program here, is sent when the quit
/// goes on.
#[test]
fn a_quit_answers_a_close_that_waits() {
    let (mut state, main_loop, session, host) = live_fixture();
    let store = state.core.library().active_store().unwrap();
    let pane = store.session(session).unwrap().pane_identity;
    host.set_record(&ngterm_core::live::daemon_name(pane), Some(1), Some(100), None);
    host.set_job(
        100,
        vec![ngterm_host::ProcessRecord {
            pid: 101,
            started: 1,
            group: 101,
            foreground: 101,
        }],
    );
    host.hold_kills(true);
    let reply = state.handle_request(&session_request(SessionCmd::Close, session, json!({})));
    let (sender, answered) = std::sync::mpsc::channel();
    let client = std::thread::spawn(move || sender.send(reply.settled().response));
    host.hold_kills(false);
    state.save_on_quit();
    drop(main_loop);
    let response = answered.recv_timeout(Duration::from_millis(300));
    assert!(response.as_ref().is_ok_and(|response| response.ok), "{response:?}");
    client.join().unwrap().unwrap();
}

#[test]
fn a_client_that_leaves_during_the_wait_of_a_close_harms_nothing() {
    let (mut state, _main_loop, session, host) = live_fixture();
    host.hold_kills(true);
    drop(state.handle_request(&session_request(SessionCmd::Close, session, json!({}))));
    host.hold_kills(false);
    state.core.finish_pane_ends();
    assert_eq!(host.kills().len(), 1);
    assert!(state.handle_request(&Request::new(Command::Tree)).response.ok);
}
