//! `session.remote.new` and File ▸ New Remote Session… (upstream's `ControlServerRemoteSessionNewTests.swift`, the New
//! Remote Session cases of `RemoteAttachTests.swift` and `ControlServerRemoteActionsTests.swift`), over a scripted ssh
//! runner: the host says what it is, the origin creates once, and the row attaches into the workspace taken at entry.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Command, ControlPickOutcome, ControlPickResult, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::ssh_calls::SshCalls;
use super::{Fixture, args, wire};
use crate::app_actions::ActionOrigin;
use crate::dispatch::Dispatched;
use crate::hud::HudSpec;
use crate::keymap::BuiltinAction;
use crate::live::daemon_name;
use crate::modal::PendingPick;
use crate::persist::AppSettings;
use crate::remote::tree::{RemoteCommandResult, RemoteCommandRunner};

const CREATED: &str = "0E2B7C1A-5D4F-4E3B-9A61-7C2D8F0B1A23";
const BUILD: &str = "6F1C0D2E-0000-4000-8000-000000000001";
const NOTES: &str = "9A2B3C4D-0000-4000-8000-000000000002";

// MARK: - fakes

/// Answers each ssh call with the next scripted result (upstream's `ScriptedRunner`).
#[derive(Default)]
struct Scripted {
    results: Mutex<VecDeque<RemoteCommandResult>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl Scripted {
    fn new(results: Vec<RemoteCommandResult>) -> Arc<Self> {
        Arc::new(Self {
            results: Mutex::new(results.into()),
            calls: Mutex::default(),
        })
    }

    /// The remote line of every call, in order.
    fn lines(&self) -> Vec<String> {
        let calls = self.calls.lock().unwrap();
        calls
            .iter()
            .map(|argv| argv.last().cloned().unwrap_or_default())
            .collect()
    }

    /// Whether any call went to ssh destination `host`.
    fn reached(&self, host: &str) -> bool {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .any(|argv| argv.iter().any(|word| word == host))
    }

    fn creates(&self) -> Vec<String> {
        self.lines()
            .into_iter()
            .filter(|line| line.contains("--create-workspace"))
            .collect()
    }
}

impl RemoteCommandRunner for Scripted {
    fn run(&self, argv: &[String], _deadline: Duration) -> RemoteCommandResult {
        self.calls.lock().unwrap().push(argv.to_vec());
        self.results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| result(255, "", "unscripted call"))
    }
}

// MARK: - the host's answers

fn result(status: i32, stdout: &str, stderr: &str) -> RemoteCommandResult {
    RemoteCommandResult {
        status,
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    }
}

fn ok(result_body: &Value) -> RemoteCommandResult {
    result(0, &json!({"ok": true, "result": result_body}).to_string(), "")
}

fn desktop(live: &Value) -> RemoteCommandResult {
    ok(&json!({"app": {"version": "1.0.0", "commit": "abc"},
        "macCatalog": {"server": "1.0.0", "protocol": 1, "catalog": 1, "live": live}}))
}

fn server() -> RemoteCommandResult {
    ok(&json!({"app": {"version": "1.0.0", "commit": "abc"}, "headless": true}))
}

/// A desktop whose `version` names no catalog: one older than desktop origins.
fn uncataloged() -> RemoteCommandResult {
    ok(&json!({"app": {"version": "1.0.0", "commit": "abc"}}))
}

fn windows(listed: &[(&str, &str)]) -> RemoteCommandResult {
    let windows: Vec<Value> = listed
        .iter()
        .map(|(id, name)| json!({"id": id, "name": name, "open": true, "active": false}))
        .collect();
    ok(&json!({ "windows": windows }))
}

fn reply(id: &str) -> RemoteCommandResult {
    ok(&json!({ "id": id }))
}

fn session(id: &str) -> Value {
    json!({"id": id, "name": "c", "windowID": "w1", "windowName": "main", "workspaceID": "ws1",
        "workspaceName": "work", "cwd": "/repo", "panes": [{"pane": "left", "daemon": daemon_name(Uuid::new_v4())}]})
}

fn tree(sessions: &[Value]) -> RemoteCommandResult {
    ok(
        &json!({"remote": {"endpoint": {"executable": "/opt/ngterm/bin/ngterm-session",
        "socketDirectory": "/tmp/ngterm-live-abc"}, "sessions": sessions}}),
    )
}

// MARK: - the viewer

struct Viewer {
    fixture: Fixture,
    runner: Arc<Scripted>,
    ssh: SshCalls,
    _config: tempfile::TempDir,
}

impl Viewer {
    fn new(results: Vec<RemoteCommandResult>) -> Self {
        Self::with_remotes(None, results)
    }

    fn with_remotes(remotes: Option<&str>, results: Vec<RemoteCommandResult>) -> Self {
        let config = tempfile::tempdir().unwrap();
        if let Some(text) = remotes {
            std::fs::write(config.path().join("remotes.conf"), text).unwrap();
        }
        let settings = AppSettings {
            config_directory: Some(config.path().to_string_lossy().into_owned()),
            ..AppSettings::default()
        };
        let mut fixture = Fixture::with_settings(0, settings);
        fixture.core.set_hud_body_dir(config.path().join("bodies"));
        let runner = Scripted::new(results);
        let ssh = SshCalls::of(&mut fixture.core, runner.clone());
        Self {
            fixture,
            runner,
            ssh,
            _config: config,
        }
    }

    /// From now on the core finds a second gone at every look at the clock, but none while an ssh call runs.
    fn step_clock(&mut self) {
        let (start, seconds, ssh) = (Instant::now(), AtomicU32::new(0), self.ssh.clone());
        self.fixture.core.remote.clock = Box::new(move || {
            let step = u32::from(!ssh.running());
            start + Duration::from_secs(1) * seconds.fetch_add(step, Ordering::Relaxed)
        });
    }

    fn send(&mut self, edit: impl FnOnce(&mut Args)) -> Response {
        self.fixture
            .send(Command::Session(SessionCmd::RemoteNew), None, args(edit))
    }

    fn rename_workspace(&mut self, name: &str) {
        let workspace = self.fixture.workspace;
        self.fixture.store_mut().unwrap().rename_workspace(workspace, name);
        self.fixture.core.commit();
    }

    /// The rows attached from `host`.
    fn rows_from(&self, host: &str) -> Vec<Uuid> {
        self.fixture
            .store()
            .workspaces()
            .iter()
            .flat_map(|workspace| workspace.sessions.iter())
            .filter(|session| session.remote_host() == Some(host))
            .map(crate::model::Session::id)
            .collect()
    }

    /// File ▸ New Remote Session… in `window`.
    fn perform(&mut self, window: Uuid) {
        let origin = ActionOrigin { window, quick: false };
        self.fixture
            .core
            .perform_builtin(origin, BuiltinAction::NewRemoteSession);
        self.fixture.core.commit();
    }

    fn pending(&self) -> Option<PendingPick> {
        self.fixture
            .core
            .modal_slot(self.fixture.window)
            .and_then(|slot| slot.pending().cloned())
    }

    fn hud(&self, session: Uuid) -> Option<HudSpec> {
        self.fixture
            .store()
            .session(session)
            .and_then(|session| session.overlay.effective_hud_spec())
    }

    fn resolve(&mut self, pick: &PendingPick, id: &str) {
        let window = self.fixture.window;
        let outcome = ControlPickResult {
            id: Some(id.to_owned()),
            label: Some(id.to_owned()),
            ..ControlPickResult::outcome(ControlPickOutcome::Picked)
        };
        self.fixture.core.resolve_pick(window, &pick.id, outcome);
    }

    /// Ticks the GUI's flows until `done` holds.
    fn drive(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..400 {
            self.fixture.core.remote_tick(Instant::now());
            self.fixture.core.commit();
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("{what}: lines {:?}", self.runner.lines());
    }
}

fn error(response: &Response) -> &str {
    response.error.as_deref().unwrap_or_default()
}

fn new_remote(host: &str) -> impl FnOnce(&mut Args) {
    let host = host.to_owned();
    move |a| a.host = Some(host)
}

// MARK: - session.remote.new

#[test]
fn a_desktop_with_one_window_creates_in_the_same_named_workspace_there_and_the_row_lands_here_selected() {
    let mut viewer = Viewer::new(vec![
        desktop(&json!(true)),
        windows(&[(BUILD, "build")]),
        reply(CREATED),
        tree(&[]),
        tree(&[session(CREATED)]),
    ]);
    viewer.rename_workspace("dev");
    viewer.step_clock();

    let response = viewer.send(new_remote("mac"));

    assert!(response.ok, "{response:?}");
    let row = super::answered_id(&response).unwrap();
    let found = viewer.fixture.store().session(row).unwrap();
    assert_eq!(found.remote_host(), Some("mac"));
    assert_eq!(found.remote_session_id(), Some(CREATED));
    let workspace = viewer.fixture.store().workspace_for_session(row).unwrap().id();
    assert_eq!(workspace, viewer.fixture.workspace);
    assert_eq!(viewer.fixture.selected(), Some(row));
    let creates = viewer.runner.creates();
    assert_eq!(creates.len(), 1, "one create, then polls until the origin lists it");
    for word in [
        format!("--window={BUILD}"),
        "--workspace-name=dev".to_owned(),
        "--create-workspace".to_owned(),
        "--no-select".to_owned(),
    ] {
        assert!(creates[0].contains(&word), "{word}: {}", creates[0]);
    }
}

#[test]
fn a_root_destination_creates_in_the_origins_root_and_the_row_lands_in_the_root() {
    let mut viewer = Viewer::new(vec![
        desktop(&json!(true)),
        windows(&[(BUILD, "build")]),
        reply(CREATED),
        tree(&[session(CREATED)]),
    ]);
    let store = viewer.fixture.store_mut().unwrap();
    store.ensure_root();
    let root = store.root_workspace_id().unwrap();
    let top_level = store
        .add_session(root, crate::model::NewSession::at_cwd("/tmp"))
        .unwrap();
    store.select_session(Some(top_level));
    viewer.fixture.core.commit();

    let response = viewer.send(new_remote("mac"));

    assert!(response.ok, "{response:?}");
    let row = super::answered_id(&response).unwrap();
    assert_eq!(viewer.fixture.store().workspace_for_session(row).unwrap().id(), root);
    let lines = viewer.runner.lines();
    let create = lines.iter().find(|line| line.contains("--no-select")).unwrap();
    assert!(create.contains("--workspace=root"), "{create}");
    assert!(!create.contains("--workspace-name"), "{create}");
    assert!(!create.contains("--create-workspace"), "{create}");
}

#[test]
fn a_desktop_with_several_windows_and_none_named_creates_nothing() {
    let mut viewer = Viewer::new(vec![
        desktop(&json!(true)),
        windows(&[(BUILD, "build"), (NOTES, "notes")]),
    ]);

    let response = viewer.send(new_remote("mac"));

    assert_eq!(
        error(&response),
        "mac has 2 open windows; name one with --origin-window: 6f1c0d2e build, 9a2b3c4d notes"
    );
    assert_eq!(viewer.runner.lines().len(), 2);
}

#[test]
fn a_named_origin_window_and_workspace_are_the_ones_sent() {
    let mut viewer = Viewer::new(vec![
        desktop(&json!(true)),
        windows(&[(BUILD, "build"), (NOTES, "notes")]),
        reply(CREATED),
        tree(&[session(CREATED)]),
    ]);

    let response = viewer.send(|a| {
        a.host = Some("mac".to_owned());
        a.origin_window = Some("9a2b".to_owned());
        a.workspace_name = Some("-ops".to_owned());
        a.cwd = Some("/srv".to_owned());
        a.command = Some("make run".to_owned());
    });

    assert!(response.ok, "{response:?}");
    let create = viewer.runner.creates().remove(0);
    for word in [
        format!("--window={NOTES}"),
        "--workspace-name=-ops".to_owned(),
        "--cwd=/srv".to_owned(),
        "--command=make run".to_owned(),
    ] {
        assert!(create.contains(&word), "{word}: {create}");
    }
}

#[test]
fn an_origin_workspace_by_id_is_sent_and_an_unselected_row_leaves_the_selection() {
    let mut viewer = Viewer::new(vec![server(), reply(CREATED), tree(&[session(CREATED)])]);
    viewer.rename_workspace("dev");
    let selected = viewer.fixture.selected();

    let response = viewer.send(|a| {
        a.host = Some("srv".to_owned());
        a.workspace = Some(NOTES.to_owned());
        a.no_select = Some(true);
    });

    assert!(response.ok, "{response:?}");
    let row = super::answered_id(&response).unwrap();
    assert_eq!(viewer.rows_from("srv"), [row]);
    assert_eq!(viewer.fixture.selected(), selected);
    let line = &viewer.runner.lines()[1];
    assert!(line.contains(&format!("--workspace={NOTES}")), "{line}");
    assert!(
        !line.contains("--workspace-name") && !line.contains("--create-workspace"),
        "{line}"
    );
}

#[test]
fn a_server_gets_no_window_and_refuses_a_named_one() {
    let mut viewer = Viewer::new(vec![server(), reply(CREATED), tree(&[session(CREATED)])]);

    let response = viewer.send(new_remote("srv"));

    assert!(response.ok, "{response:?}");
    assert_eq!(viewer.runner.lines().len(), 3, "no window list for a server");
    assert!(!viewer.runner.creates()[0].contains("--window"));

    let mut named = Viewer::new(vec![server()]);
    let refused = named.send(|a| {
        a.host = Some("srv".to_owned());
        a.origin_window = Some("w1".to_owned());
    });
    assert_eq!(
        error(&refused),
        "srv runs ngterm-headless, which has no windows to name"
    );
    assert_eq!(named.runner.lines().len(), 1);
}

/// A command starts in the pane this machine attaches, so the origin holds it for that attach (`--attach-pending`); a
/// far CLI too old for the option refuses it before it sends anything, and the create runs once more without it.
#[test]
fn the_create_asks_the_origin_to_hold_its_command_and_an_older_cli_creates_without_it() {
    let refused = result(64, "", "Error: Unknown option '--attach-pending'");
    let mut viewer = Viewer::new(vec![server(), refused, reply(CREATED), tree(&[session(CREATED)])]);

    let response = viewer.send(|a| {
        a.host = Some("srv".to_owned());
        a.command = Some("codex".to_owned());
    });

    assert!(response.ok, "{response:?}");
    let sent = viewer.runner.creates();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent[0].contains("--attach-pending"), "{}", sent[0]);
    assert!(!sent[1].contains("--attach-pending"), "{}", sent[1]);
    assert!(sent[1].contains("--command=codex"), "{}", sent[1]);
}

#[test]
fn a_create_without_a_command_asks_the_origin_no_hold() {
    let mut viewer = Viewer::new(vec![server(), reply(CREATED), tree(&[session(CREATED)])]);

    let response = viewer.send(new_remote("srv"));

    assert!(response.ok, "{response:?}");
    let sent = viewer.runner.creates();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(!sent[0].contains("--attach-pending"), "{}", sent[0]);
}

#[test]
fn a_host_that_is_neither_a_live_desktop_nor_a_server_gets_nothing_created() {
    let cases = [
        (
            ok(&json!({})),
            "the ngterm on mac is too old to create sessions for another machine",
        ),
        (
            uncataloged(),
            "the ngterm on mac is too old to create sessions for another machine",
        ),
        (
            desktop(&json!(false)),
            "mac does not run Live sessions, which a remote session needs",
        ),
        (
            desktop(&Value::Null),
            "mac does not run Live sessions, which a remote session needs",
        ),
        (
            result(255, "", "ssh: connect to host mac: Connection refused"),
            "mac did not answer; nothing was created",
        ),
    ];
    for (version, expected) in cases {
        let mut viewer = Viewer::new(vec![version]);

        let response = viewer.send(new_remote("mac"));

        assert_eq!(error(&response), expected);
        assert_eq!(viewer.runner.lines().len(), 1, "{expected}");
        assert!(viewer.rows_from("mac").is_empty());
    }
}

#[test]
fn an_unknown_outcome_is_reported_and_never_resent() {
    let mut viewer = Viewer::new(vec![server(), result(-1, "", "the remote did not answer in time")]);

    let response = viewer.send(new_remote("srv"));

    assert_eq!(
        error(&response),
        "srv gave no answer (the remote did not answer in time); whether the session was created there is unknown"
    );
    assert_eq!(viewer.runner.lines().len(), 2);
}

#[test]
fn a_full_receipt_over_a_failed_transport_names_the_session_and_resends_nothing() {
    let receipt = result(255, &reply(CREATED).stdout, "Connection reset");
    let mut viewer = Viewer::new(vec![server(), receipt]);

    let response = viewer.send(new_remote("srv"));

    assert_eq!(
        error(&response),
        format!(
            "created session {CREATED} on srv but the connection failed before attaching it; `ngtermctl live attach \
             srv {CREATED}` attaches it"
        )
    );
    assert_eq!(viewer.runner.lines().len(), 2);
}

#[test]
fn an_origin_refusal_passes_through_and_a_cli_refusing_the_line_reads_as_too_old() {
    let refused = result(1, r#"{"ok":false,"error":"workspace name must not be blank"}"#, "");
    let mut viewer = Viewer::new(vec![server(), refused]);
    assert_eq!(
        error(&viewer.send(new_remote("srv"))),
        "workspace name must not be blank"
    );

    let unknown = result(64, "", "Error: Unknown option '--workspace-name=dev'");
    let mut old = Viewer::new(vec![server(), unknown]);
    assert_eq!(
        error(&old.send(new_remote("srv"))),
        "the ngterm on srv is too old to create sessions for another machine"
    );
}

#[test]
fn an_agterm_host_too_old_for_a_remote_session_is_named_as_agterm() {
    let usage = result(64, "", "Error: Unknown option '--workspace-name=dev'");
    for answers in [vec![ok(&json!({}))], vec![server(), usage]] {
        let asked = answers.len();
        let mut viewer = Viewer::new(answers);
        assert_eq!(
            error(&viewer.send(new_remote("agterm:mac"))),
            "the agterm on agterm:mac is too old to create sessions for another machine"
        );
        assert_eq!(viewer.runner.lines().len(), asked);
    }
}

#[test]
fn a_session_that_never_becomes_attachable_is_named_with_its_recovery() {
    let mut replies = vec![server(), reply(CREATED)];
    replies.extend((0..50).map(|_| tree(&[])));
    let mut viewer = Viewer::new(replies);
    viewer.step_clock();

    let response = viewer.send(new_remote("srv"));

    assert_eq!(
        error(&response),
        format!(
            "created session {CREATED} on srv but could not attach it: it did not become attachable; `ngtermctl live \
             attach srv {CREATED}` attaches it"
        )
    );
    assert_eq!(viewer.runner.creates().len(), 1);
}

#[test]
fn a_workspace_deleted_during_the_wait_is_never_retargeted() {
    let mut viewer = Viewer::new(vec![server(), reply(CREATED), tree(&[]), tree(&[session(CREATED)])]);
    viewer.step_clock();
    let captured = viewer.fixture.workspace;
    let (other, _) = viewer.fixture.add_workspace("other", 1);
    viewer.fixture.store_mut().unwrap().select_workspace(captured);
    let request = Request {
        cmd: Command::Session(SessionCmd::RemoteNew),
        target: None,
        args: Some(args(new_remote("srv"))),
    };

    let mut dispatched = viewer.fixture.core.begin(&request);
    let response = loop {
        match dispatched {
            Dispatched::Done(response) => break response,
            Dispatched::Pending { resume, .. } => {
                if viewer.runner.lines().len() == 3 && viewer.fixture.store().workspace(captured).is_some() {
                    viewer.fixture.store_mut().unwrap().remove_workspace(captured);
                    viewer.fixture.core.commit();
                }
                std::thread::sleep(Duration::from_millis(5));
                dispatched = resume(&mut viewer.fixture.core);
            }
        }
    };

    assert_eq!(
        error(&response),
        format!(
            "created session {CREATED} on srv but could not attach it: the window or workspace to attach into was \
             closed; `ngtermctl live attach srv {CREATED}` attaches it"
        )
    );
    assert!(viewer.rows_from("srv").is_empty());
    assert!(viewer.fixture.store().workspace(other).is_some());
}

#[test]
fn a_desktop_that_does_not_list_its_windows_gets_nothing_created() {
    let mut viewer = Viewer::new(vec![
        desktop(&json!(true)),
        result(1, r#"{"ok":false,"error":"nope"}"#, ""),
    ]);

    let response = viewer.send(new_remote("mac"));

    assert_eq!(error(&response), "mac did not list its windows");
    assert!(viewer.runner.creates().is_empty());
}

#[test]
fn an_unknown_local_window_is_refused_before_anything_is_sent() {
    let mut viewer = Viewer::new(vec![server()]);

    let response = viewer.send(|a| {
        a.host = Some("srv".to_owned());
        a.window = Some("zzz".to_owned());
    });

    assert!(!response.ok);
    assert!(viewer.runner.lines().is_empty());
}

#[test]
fn a_new_remote_session_is_refused_in_a_remote_window_before_anything_is_sent() {
    let mut viewer = Viewer::new(vec![server()]);
    let remote = viewer.fixture.core.show_remote_window("box");

    let response = viewer.send(|a| {
        a.host = Some("buildbox".to_owned());
        a.window = Some(wire(remote));
    });

    assert_eq!(
        error(&response),
        "session.remote.new is not available in a remote window"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !viewer.runner.reached("buildbox"),
        "{:?}",
        viewer.runner.calls.lock().unwrap()
    );
}

/// Upstream's `ControlActionsDefaults`: a host with no window of its own refuses by name, after the parse.
#[test]
fn a_headless_host_refuses_by_name_and_sends_nothing() {
    let mut viewer = Viewer::new(vec![server()]);
    viewer.fixture.core.set_presenter_only();

    let response = viewer.send(new_remote("srv"));
    assert_eq!(error(&response), "session.remote.new is not supported on this platform");
    let refused = viewer.send(|a| a.host = Some("-oProxyCommand=x".to_owned()));
    assert_eq!(error(&refused), "session.remote.new: not a host ssh can be given");
    assert!(viewer.runner.lines().is_empty());
}

// MARK: - File ▸ New Remote Session…

#[test]
fn a_new_remote_session_on_the_only_host_asks_nothing_and_lands_in_the_current_workspace() {
    let mut viewer = Viewer::with_remotes(Some("srv\n"), vec![server(), reply(CREATED), tree(&[session(CREATED)])]);
    let window = viewer.fixture.window;
    let started = viewer.fixture.selected().unwrap();

    viewer.perform(window);
    assert!(viewer.pending().is_none(), "one host needs no picker");
    viewer.drive("the row attaches", |viewer| !viewer.rows_from("srv").is_empty());

    let row = viewer.rows_from("srv")[0];
    assert_eq!(
        viewer
            .fixture
            .store()
            .workspace_for_session(row)
            .map(crate::model::Workspace::id),
        Some(viewer.fixture.workspace)
    );
    assert_eq!(viewer.fixture.selected(), Some(row));
    assert_eq!(viewer.hud(started), None, "the progress panel closes");
    assert!(viewer.runner.lines()[0].contains("version"));
}

#[test]
fn a_new_remote_session_asks_for_the_host_and_the_desktop_window_and_keeps_the_workspace_it_started_in() {
    let mut viewer = Viewer::with_remotes(
        Some("studio\nmini\n"),
        vec![
            desktop(&json!(true)),
            windows(&[(BUILD, "build"), (NOTES, "notes")]),
            reply(CREATED),
            tree(&[session(CREATED)]),
        ],
    );
    let window = viewer.fixture.window;
    let started = viewer.fixture.workspace;
    viewer.rename_workspace("dev");

    viewer.perform(window);
    let hosts = viewer.pending().expect("the host picker opens");
    assert_eq!(hosts.prompt.as_deref(), Some("New session on which host?"));
    let (other, _) = viewer.fixture.add_workspace("other", 1);
    viewer.fixture.store_mut().unwrap().select_workspace(other);
    viewer.resolve(&hosts, "mini");
    viewer.drive("the window picker opens", |viewer| {
        viewer.pending().is_some_and(|pick| pick.id != hosts.id)
    });
    let picker = viewer.pending().unwrap();
    assert_eq!(picker.prompt.as_deref(), Some("New session in which window of mini?"));
    for _ in 0..3 {
        viewer.fixture.core.remote_tick(Instant::now());
    }
    assert_eq!(
        viewer.runner.lines().len(),
        2,
        "nothing is created while the picker waits"
    );
    let items: Vec<(&str, &str)> = picker
        .items
        .iter()
        .map(|item| (item.id.as_str(), item.label.as_str()))
        .collect();
    assert_eq!(items, [(BUILD, "build"), (NOTES, "notes")]);
    viewer.fixture.store_mut().unwrap().rename_workspace(started, "renamed");
    viewer.resolve(&picker, NOTES);
    viewer.drive("the row attaches", |viewer| !viewer.rows_from("mini").is_empty());

    let create = viewer.runner.creates().remove(0);
    assert!(create.contains(&format!("--window={NOTES}")), "{create}");
    assert!(
        create.contains("--workspace-name=dev"),
        "the name taken at the start: {create}"
    );
    let row = viewer.rows_from("mini")[0];
    assert_eq!(
        viewer
            .fixture
            .store()
            .workspace_for_session(row)
            .map(crate::model::Workspace::id),
        Some(started)
    );
}

#[test]
fn a_new_remote_session_whose_window_picker_finds_another_open_says_so_and_creates_nothing() {
    let several = windows(&[(BUILD, "build"), (NOTES, "notes")]);
    let mut viewer = Viewer::with_remotes(Some("studio\n"), vec![desktop(&json!(true)), several]);
    let window = viewer.fixture.window;
    let session = viewer.fixture.selected().unwrap();
    viewer.perform(window);
    let other = viewer.fixture.core.open_internal_pick(window, Vec::new(), "Other");
    viewer.drive("the flow ends", |viewer| viewer.fixture.core.remote_wake().is_none());
    assert_eq!(viewer.pending().map(|pick| pick.id), other);
    assert_eq!(viewer.hud(session), None, "no panel under the other picker");
    let banners: Vec<String> = viewer
        .fixture
        .core
        .take_notifications()
        .into_iter()
        .filter_map(|effect| match effect {
            crate::commands::notify::NotificationEffect::App { body, .. } => Some(body),
            _ => None,
        })
        .collect();
    assert_eq!(
        banners,
        ["New Remote Session (another picker or dialog is open in this window)"]
    );
    assert!(viewer.runner.creates().is_empty());
}

#[test]
fn a_new_remote_session_on_a_host_that_cannot_take_one_says_why_in_a_timed_panel() {
    let mut viewer = Viewer::with_remotes(Some("studio\n"), vec![ok(&json!({}))]);
    let window = viewer.fixture.window;
    let session = viewer.fixture.selected().unwrap();

    viewer.perform(window);
    let failed = HudSpec {
        hide_after: Some(5.0),
        ..HudSpec::new(
            "New Remote Session: the ngterm on studio is too old to create sessions for another machine".to_owned(),
        )
    };
    viewer.drive("the error panel shows", |viewer| {
        viewer.hud(session) == Some(failed.clone())
    });
    assert!(viewer.runner.creates().is_empty());
}

#[test]
fn a_second_press_while_the_host_picker_shows_opens_nothing_more() {
    let mut viewer = Viewer::with_remotes(Some("studio\nmini\n"), vec![server()]);
    let window = viewer.fixture.window;

    viewer.perform(window);
    let hosts = viewer.pending().expect("the host picker opens");
    viewer.perform(window);

    assert_eq!(viewer.pending().map(|pick| pick.id), Some(hosts.id));
    assert!(viewer.runner.lines().is_empty());
}

#[test]
fn dismissing_the_window_picker_creates_nothing() {
    let mut viewer = Viewer::with_remotes(
        Some("studio\n"),
        vec![desktop(&json!(true)), windows(&[(BUILD, "build"), (NOTES, "notes")])],
    );
    let window = viewer.fixture.window;

    viewer.perform(window);
    viewer.drive("the window picker opens", |viewer| viewer.pending().is_some());
    let picker = viewer.pending().unwrap();
    viewer.fixture.core.resolve_pick(
        window,
        &picker.id,
        ControlPickResult::outcome(ControlPickOutcome::Cancelled),
    );
    viewer.drive("the flow ends", |viewer| viewer.fixture.core.remote_wake().is_none());

    assert!(viewer.runner.creates().is_empty());
    assert_eq!(viewer.runner.lines().len(), 2);
}

#[test]
fn a_new_remote_session_in_a_remote_window_or_with_no_remotes_does_nothing() {
    let mut none = Viewer::with_remotes(None, vec![server()]);
    let window = none.fixture.window;
    none.perform(window);
    assert!(none.pending().is_none());
    assert_eq!(none.fixture.core.remote_wake(), None);

    // the mirrored window's own catalog may ask "box" its version; New Remote Session must reach no configured remote
    for remotes in ["studio\n", "studio\nmini\n"] {
        let mut remote = Viewer::with_remotes(Some(remotes), vec![server()]);
        let mirrored = remote.fixture.core.show_remote_window("box");
        let store = remote.fixture.core.library_mut().store_mut(mirrored).unwrap();
        store.add_workspace("work");
        remote.fixture.core.commit();
        remote.perform(mirrored);
        assert!(remote.fixture.core.remote.viewer.attach_flows.is_empty());
        assert!(
            remote
                .fixture
                .core
                .modal_slot(mirrored)
                .and_then(|slot| slot.pending())
                .is_none()
        );
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            !remote.runner.reached("studio") && !remote.runner.reached("mini"),
            "{:?}",
            remote.runner.calls.lock().unwrap()
        );
    }
}

/// The hosts are checked for this machine off the main thread; the row still lands where the action started.
#[test]
fn an_action_during_the_check_waits_for_it_and_lands_in_the_workspace_it_started_in() {
    let answers = vec![server(), reply(CREATED), tree(&[session(CREATED)])];
    let mut viewer = Viewer::with_remotes(Some("umbp\nsrv\n"), answers);
    let started = viewer.fixture.workspace;
    let (finish, finished) = std::sync::mpsc::channel::<()>();
    let finished = Mutex::new(finished);
    viewer.fixture.core.set_self_check(Arc::new(move |_| {
        crate::polls::recv(&finished.lock().unwrap(), "the test never ended the check");
        std::collections::HashSet::from(["umbp".to_owned()])
    }));
    viewer.perform(viewer.fixture.window);
    let (other, _) = viewer.fixture.add_workspace("other", 1);
    viewer.fixture.store_mut().unwrap().select_workspace(other);
    viewer.fixture.core.remote_tick(Instant::now());
    assert!(viewer.runner.lines().is_empty(), "no host is asked unchecked");

    finish.send(()).unwrap();
    viewer.drive("the row attaches", |viewer| !viewer.rows_from("srv").is_empty());

    assert!(viewer.pending().is_none(), "one other machine needs no question");
    let row = viewer.rows_from("srv")[0];
    let landed = viewer.fixture.store().workspace_for_session(row).unwrap().id();
    assert_eq!(landed, started);
}
