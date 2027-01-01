//! Companions of a remote row (upstream's `ControlServerRemoteCompanionsTests.swift`): the origin creates them over a
//! scripted ssh runner, and they attach here under the row, never created here or twice.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ngterm_proto::command::{LiveCmd, SessionCmd};
use ngterm_proto::{Args, Command, ControlHtmlPageOutcomeState, RemotePeer, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::ssh_calls::SshCalls;
use super::{Fixture, args, wire};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::html::{HtmlHost, HtmlNavigation};
use crate::live::daemon_name;
use crate::model::{NewSession, RemoteBinding, RemoteOrigin, SessionContent, SidebarTint, TintColor};
use crate::polls::Ticks;
use crate::remote::page_channel::{ChannelLink, Permits};
use crate::remote::replica_page::{HelperKey, PageHelperLauncher};
use crate::remote::tree::{RemoteCommandResult, RemoteCommandRunner};
use crate::sidebar_actions::SidebarAction;

const CREATED: &str = "0E2B7C1A-5D4F-4E3B-9A61-7C2D8F0B1A23";
const PAGE_ID: &str = "5A1E7C2B-3D4F-4E5A-8B6C-7D8E9F0A1B2C";
const ORIGIN: &str = "origin-1";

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
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }

    /// The remote line of call `index`.
    fn line(&self, index: usize) -> String {
        self.calls()[index].last().cloned().unwrap_or_default()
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

#[derive(Default)]
struct HostState {
    persistent_failure: Option<String>,
}

#[derive(Clone, Default)]
struct Host(Rc<RefCell<HostState>>);

impl HtmlHost for Host {
    fn persistent_store_failure(&self) -> Option<String> {
        self.0.borrow().persistent_failure.clone()
    }

    fn navigate(&self, _page: Uuid, _navigation: HtmlNavigation) -> Result<(), String> {
        Ok(())
    }
}

struct Helper;

impl ChannelLink for Helper {
    fn send(&self, _line: Vec<u8>) -> bool {
        true
    }

    fn stop(&self) {}
}

#[derive(Default)]
struct Launcher(RefCell<Vec<(Vec<String>, HelperKey)>>);

impl PageHelperLauncher for Launcher {
    fn launch(&self, argv: &[String], key: HelperKey, _permits: Arc<Permits>) -> Result<Box<dyn ChannelLink>, String> {
        self.0.borrow_mut().push((argv.to_vec(), key));
        Ok(Box::new(Helper))
    }
}

// MARK: - the origin's answers

fn result(status: i32, stdout: &str, stderr: &str) -> RemoteCommandResult {
    RemoteCommandResult {
        status,
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    }
}

fn endpoint() -> Value {
    json!({"executable": "/opt/ngterm/bin/ngterm-session", "socketDirectory": "/tmp/ngterm-live-abc"})
}

fn session(id: &str) -> Value {
    json!({"id": id, "name": "c", "windowID": "w1", "windowName": "main", "workspaceID": "ws1",
        "workspaceName": "work", "cwd": "/repo", "panes": [{"pane": "left", "daemon": daemon_name(Uuid::new_v4())}]})
}

fn tree(sessions: &[Value]) -> RemoteCommandResult {
    let stdout = json!({"ok": true, "result": {"remote": {"endpoint": endpoint(), "sessions": sessions}}});
    result(0, &stdout.to_string(), "")
}

fn origin() -> RemoteCommandResult {
    tree(&[session(ORIGIN)])
}

fn reply(id: &str) -> RemoteCommandResult {
    result(
        0,
        &json!({"ok": true, "result": {"id": id, "parent": ORIGIN}}).to_string(),
        "",
    )
}

fn page_attach(id: &str) -> RemoteCommandResult {
    page_attach_from(id, &json!({"file": {"path": "/srv/report.html", "grantRoot": "/srv"}}))
}

fn page_attach_from(id: &str, source: &Value) -> RemoteCommandResult {
    let page = json!({"page": PAGE_ID, "token": "tok-1", "source": source, "identity": "report.html",
        "chromeless": false, "javascript": true, "navigation": false, "browse": false, "persistent": false,
        "follow": false});
    let stdout = json!({"ok": true, "result": {"id": id, "parent": ORIGIN, "companionPage": page}});
    result(0, &stdout.to_string(), "")
}

fn submitted() -> RemoteCommandResult {
    let stdout = json!({"ok": true, "result": {"pageOutcome": {"pageID": PAGE_ID, "outcome": "submitted",
        "value": "yes"}}});
    result(0, &stdout.to_string(), "")
}

// MARK: - the viewer

/// A viewer with one row attached from `buildbox`, bound to the origin's session `origin-1`.
struct Remote {
    fixture: Fixture,
    runner: Arc<Scripted>,
    ssh: SshCalls,
    row: Uuid,
    host: Host,
    launcher: Rc<Launcher>,
}

impl Remote {
    fn new(results: Vec<RemoteCommandResult>) -> Self {
        Self::onto("buildbox", results)
    }

    /// [`Remote::new`] with a row attached from `host`.
    fn onto(host: &str, results: Vec<RemoteCommandResult>) -> Self {
        let remote_host = Some(host.to_owned());
        let mut fixture = Fixture::new(0);
        let runner = Scripted::new(results);
        let ssh = SshCalls::of(&mut fixture.core, runner.clone());
        let host = Host::default();
        fixture.core.set_html_host(Box::new(host.clone()));
        let launcher = Rc::new(Launcher::default());
        fixture.core.set_page_helper_launcher(launcher.clone());
        let workspace = fixture.workspace;
        let store = fixture.store_mut().unwrap();
        let spec = NewSession {
            remote_host,
            ..NewSession::at_cwd("/home/u")
        };
        let row = store.add_session(workspace, spec).unwrap();
        store.bind_remote(RemoteBinding::new(ORIGIN, HashMap::new(), None, None), row);
        fixture.core.commit();
        Self {
            fixture,
            runner,
            ssh,
            row,
            host,
            launcher,
        }
    }

    /// Scripts the next calls.
    fn script(&self, results: Vec<RemoteCommandResult>) {
        self.runner.results.lock().unwrap().extend(results);
    }

    fn core(&mut self) -> &mut Core {
        &mut self.fixture.core
    }

    fn send(&mut self, cmd: SessionCmd, edit: impl FnOnce(&mut Args)) -> Response {
        let target = wire(self.row);
        self.fixture.session(cmd, Some(&target), args(edit))
    }

    fn new_companion(&mut self, edit: impl FnOnce(&mut Args)) -> Response {
        self.send(SessionCmd::CompanionNew, edit)
    }

    fn page_companion(&mut self, edit: impl FnOnce(&mut Args)) -> Response {
        self.send(SessionCmd::CompanionPage, edit)
    }

    fn companions(&self) -> Vec<Uuid> {
        self.fixture
            .store()
            .companions(self.row)
            .into_iter()
            .map(crate::model::Session::id)
            .collect()
    }

    #[track_caller]
    fn tick(&mut self, now: Instant) {
        self.ssh.end();
        self.fixture.core.remote_tick(now);
        self.fixture.core.commit();
    }

    /// Runs the remote tick `count` more times, each after the ssh calls before it ended.
    #[track_caller]
    fn ticks(&mut self, count: usize) {
        for _ in 0..count {
            self.tick(Instant::now() + Duration::from_secs(60));
        }
    }

    /// Runs the remote tick on a clock of its own until `done`, for a minute of that clock at most.
    #[track_caller]
    fn tick_until(&mut self, done: impl Fn(&Self) -> bool) {
        let minute = Duration::from_secs(60);
        let mut ticks = Ticks::new(Instant::now() + minute, minute, "the remote tick never got there");
        loop {
            self.ssh.end();
            if done(self) {
                return;
            }
            self.tick(ticks.next());
        }
    }
}

fn error(response: &Response) -> &str {
    response.error.as_deref().unwrap_or_default()
}

fn id_of(response: &Response) -> Uuid {
    super::answered_id(response).unwrap_or_else(|| panic!("{response:?}"))
}

fn page_file(a: &mut Args) {
    a.html = Some("/srv/report.html".to_owned());
    a.cwd = Some("/srv".to_owned());
}

// MARK: - terminal companions

#[test]
fn the_origin_creates_the_companion_which_attaches_under_the_row_once_its_panes_run() {
    let mut remote = Remote::new(vec![origin(), reply(CREATED), tree(&[]), tree(&[session(CREATED)])]);

    let response = remote.new_companion(|a| {
        a.command = Some("tail -f 'build log'".to_owned());
        a.name = Some("logs".to_owned());
        a.no_select = Some(true);
        a.tint = Some("red".to_owned());
    });

    assert!(response.ok, "{response:?}");
    assert_eq!(response.result.as_ref().unwrap()["parent"], json!(wire(remote.row)));
    let companion = id_of(&response);
    let found = remote.fixture.store().session(companion).unwrap();
    assert_eq!(found.parent_id(), Some(remote.row));
    assert_eq!(found.remote_host(), Some("buildbox"));
    assert_eq!(found.remote_session_id(), Some(CREATED));
    assert_eq!(found.tint.map(SidebarTint::color), Some(TintColor::Red.into()));
    assert_ne!(remote.fixture.selected(), Some(companion));
    assert_eq!(
        remote.runner.calls().len(),
        4,
        "a check, one create, then polls until the origin lists it, never a second create"
    );
    let create = remote.runner.line(1);
    for word in [
        "session",
        "new",
        "--parent",
        ORIGIN,
        "--no-select",
        "--command",
        "--name",
        "logs",
        "--json",
    ] {
        assert!(create.contains(word), "{word}: {create}");
    }
}

/// The viewer hook can attach the new companion while New Companion still waits for the origin to list it: New
/// Companion then answers with that row, tinted as asked, and adds no second one.
#[test]
fn a_companion_the_hook_attached_first_is_answered_with_its_row() {
    let mut remote = Remote::new(vec![origin(), reply(CREATED), tree(&[session(CREATED)])]);
    let parent = remote.row;
    let workspace = remote.fixture.workspace;
    let store = remote.fixture.store_mut().unwrap();
    let spec = NewSession {
        remote_host: Some("buildbox".to_owned()),
        parent: Some(parent),
        ..NewSession::at_cwd("/home/u")
    };
    let hooked = store.add_session(workspace, spec).unwrap();
    let origin = RemoteOrigin {
        host: "buildbox".to_owned(),
        endpoint: serde_json::from_value(endpoint()).unwrap(),
        session_name: "c".to_owned(),
    };
    store.bind_remote(RemoteBinding::new(CREATED, HashMap::new(), None, Some(origin)), hooked);
    remote.fixture.core.commit();

    let response = remote.new_companion(|a| {
        a.no_select = Some(true);
        a.tint = Some("red".to_owned());
    });

    assert_eq!(id_of(&response), hooked);
    assert_eq!(remote.companions(), [hooked]);
    let row = remote.fixture.store().session(hooked).unwrap();
    assert_eq!(row.tint.map(SidebarTint::color), Some(TintColor::Red.into()));
}

/// A companion the hook attached outside the parent's group stays as it is: New Companion refuses and tints nothing.
#[test]
fn a_companion_the_hook_attached_outside_the_group_is_refused() {
    let mut remote = Remote::new(vec![origin(), reply(CREATED), tree(&[session(CREATED)])]);
    let workspace = remote.fixture.workspace;
    let store = remote.fixture.store_mut().unwrap();
    let spec = NewSession {
        remote_host: Some("buildbox".to_owned()),
        ..NewSession::at_cwd("/home/u")
    };
    let hooked = store.add_session(workspace, spec).unwrap();
    let origin = RemoteOrigin {
        host: "buildbox".to_owned(),
        endpoint: serde_json::from_value(endpoint()).unwrap(),
        session_name: "c".to_owned(),
    };
    store.bind_remote(RemoteBinding::new(CREATED, HashMap::new(), None, Some(origin)), hooked);
    remote.fixture.core.commit();

    let response = remote.new_companion(|a| a.tint = Some("red".to_owned()));

    assert_eq!(
        error(&response),
        format!("created companion {CREATED} on buildbox; a row outside this group already shows it")
    );
    assert!(remote.companions().is_empty());
    assert_eq!(remote.fixture.store().session(hooked).unwrap().tint, None);
}

/// A companion with a command starts its program in a pane this machine attaches, so the origin holds the program for
/// that attach (`--attach-pending`); a plain shell needs no hold.
#[test]
fn a_companion_create_with_a_command_asks_the_origin_to_hold_it_and_a_shell_asks_no_hold() {
    let mut remote = Remote::new(vec![origin(), reply(CREATED), tree(&[session(CREATED)])]);
    let held = remote.new_companion(|a| a.command = Some("codex".to_owned()));
    assert!(held.ok, "{held:?}");
    assert!(
        remote.runner.line(1).contains("--attach-pending"),
        "{}",
        remote.runner.line(1)
    );

    remote.script(vec![origin(), reply(PAGE_ID), tree(&[session(PAGE_ID)])]);
    let plain = remote.new_companion(|_| {});
    assert!(plain.ok, "{plain:?}");
    assert!(
        !remote.runner.line(4).contains("--attach-pending"),
        "{}",
        remote.runner.line(4)
    );
}

/// A far CLI too old for `--attach-pending` refuses it before it sends anything: the create runs once more without it,
/// and a refusal of that plain line too is still an origin too old for companions.
#[test]
fn an_origin_cli_too_old_for_the_intent_creates_the_companion_once_without_it() {
    let refused = result(64, "", "Error: Unknown option '--attach-pending'");
    let mut remote = Remote::new(vec![
        origin(),
        refused.clone(),
        reply(CREATED),
        tree(&[session(CREATED)]),
    ]);

    let response = remote.new_companion(|a| a.command = Some("codex".to_owned()));

    assert!(response.ok, "{response:?}");
    let (held, plain) = (remote.runner.line(1), remote.runner.line(2));
    assert!(held.contains("--attach-pending"), "{held}");
    assert!(
        !plain.contains("--attach-pending") && plain.contains("--command"),
        "{plain}"
    );
    assert_eq!(remote.companions().len(), 1);

    remote.script(vec![origin(), refused.clone(), refused]);
    let old = remote.new_companion(|a| a.command = Some("codex".to_owned()));
    assert_eq!(error(&old), "the ngterm on buildbox is too old for companions");
    assert_eq!(
        remote.runner.calls().len(),
        7,
        "asked once with the hold and once without"
    );
    assert_eq!(remote.companions().len(), 1);
}

#[test]
fn duplicate_as_companion_on_a_remote_row_asks_the_origin_to_duplicate() {
    let mut remote = Remote::new(vec![origin(), reply(CREATED), tree(&[session(CREATED)])]);

    let response = remote.send(SessionCmd::CompanionDuplicate, |_| {});

    assert!(response.ok, "{response:?}");
    let create = remote.runner.line(1);
    for word in [
        "duplicate",
        "--companion",
        "--target",
        ORIGIN,
        "--no-select",
        "--attach-pending",
    ] {
        assert!(create.contains(word), "{word}: {create}");
    }
    assert_eq!(remote.companions().len(), 1);
}

#[test]
fn an_origin_refusal_or_an_older_origin_creates_nothing_here() {
    let refusal = json!({"ok": false, "error": "no session matching origin-1"}).to_string();
    let mut remote = Remote::new(vec![origin(), result(1, &refusal, "")]);
    let response = remote.new_companion(|_| {});
    assert_eq!(error(&response), "no session matching origin-1");
    assert_eq!(remote.runner.calls().len(), 2);

    let older = json!({"ok": false,
        "error": "invalid request: unknown variant `session.companion.new`, expected one of …"})
    .to_string();
    remote.script(vec![origin(), result(1, &older, "")]);
    let old = remote.new_companion(|_| {});
    assert_eq!(error(&old), "the ngterm on buildbox is too old for companions");
    assert!(remote.companions().is_empty());
}

/// Runs one page attachment to its end.
fn attach_page(core: &mut Core, parent: Uuid) -> Result<ngterm_proto::ControlResult, String> {
    let spot = crate::remote::companions::PageSpot::Companion(parent);
    attach_page_of(core, "buildbox", spot)
}

fn attach_page_of(
    core: &mut Core,
    host: &str,
    spot: crate::remote::companions::PageSpot,
) -> Result<ngterm_proto::ControlResult, String> {
    let mut attach = core.start_page_attach(CREATED, host, spot, None, false)?;
    loop {
        match core.step_page_attach(attach) {
            crate::remote::companions::Step::Pending(next, _) => attach = next,
            crate::remote::companions::Step::Done(done) => return *done,
        }
    }
}

#[test]
fn an_older_origin_cli_refusing_the_arguments_is_too_old_not_unknown() {
    let usage = result(64, "", "Error: Unknown option '--parent'\nUsage: ngtermctl session new");
    let mut remote = Remote::new(vec![origin(), usage]);

    let response = remote.new_companion(|_| {});

    assert_eq!(error(&response), "the ngterm on buildbox is too old for companions");
    assert!(remote.companions().is_empty());

    let usage = || result(64, "", "Error: Unexpected argument 'page-attach'");
    remote.script(vec![usage(), usage()]);
    let row = remote.row;
    assert_eq!(
        attach_page(remote.core(), row),
        Err("the ngterm on buildbox is too old for page companions".to_owned())
    );
}

/// Each way an origin can be too old for a companion names the app that runs there.
#[test]
fn an_agterm_origin_too_old_for_a_companion_is_named_as_agterm() {
    const HOST: &str = "agterm:buildbox";
    let usage = || result(64, "", "Error: Unknown option");
    let named = |what: &str| format!("the agterm on {HOST} is too old for {what}");
    let older =
        json!({"ok": false, "error": "invalid request: unknown variant `session.companion.new`, expected one of …"});

    for refused in [usage(), result(1, &older.to_string(), "")] {
        let mut remote = Remote::onto(HOST, vec![origin(), refused]);
        assert_eq!(error(&remote.new_companion(|_| {})), named("companions"));
    }

    let mut remote = Remote::onto(HOST, vec![origin(), usage()]);
    let response = remote.page_companion(|a| {
        page_file(a);
        a.javascript = Some(true);
        a.accept_files = Some(true);
    });
    assert_eq!(error(&response), named("--accept-files"));

    let mut remote = Remote::onto(HOST, vec![origin(), usage()]);
    let response = remote.page_companion(|a| a.markdown_file = Some("/srv/notes.md".to_owned()));
    assert_eq!(error(&response), named("--markdown with --companion"));

    let mut remote = Remote::onto(HOST, vec![usage(), usage()]);
    let spot = crate::remote::companions::PageSpot::Companion(remote.row);
    assert_eq!(attach_page_of(remote.core(), HOST, spot), Err(named("page companions")));
}

#[test]
fn a_companion_that_never_becomes_attachable_within_the_budget_is_named_and_not_created_again() {
    let mut results = vec![origin(), reply(CREATED)];
    results.extend((0..50).map(|_| tree(&[])));
    let mut remote = Remote::new(results);
    let now = Rc::new(Cell::new(Instant::now()));
    let clock = Rc::clone(&now);
    remote.core().remote.clock = Box::new(move || {
        clock.set(clock.get() + Duration::from_secs(3));
        clock.get()
    });

    let response = remote.new_companion(|_| {});

    assert_eq!(
        error(&response),
        format!(
            "created companion {CREATED} on buildbox but could not attach it: it did not become attachable; \
             `ngtermctl live attach buildbox {CREATED}` attaches it"
        )
    );
    let creates = remote
        .runner
        .calls()
        .iter()
        .filter(|call| call.last().is_some_and(|line| line.contains("--parent")))
        .count();
    assert_eq!(creates, 1);
    assert!(
        remote.runner.calls().len() < 12,
        "the wall-clock budget ends the polling"
    );
    assert!(remote.companions().is_empty());
}

#[test]
fn a_create_with_no_answer_is_an_unknown_outcome_and_a_stale_binding_creates_nothing() {
    let mut remote = Remote::new(vec![origin(), result(-1, "", "the remote did not answer in time")]);
    let unknown = remote.new_companion(|_| {});
    assert_eq!(
        error(&unknown),
        "buildbox gave no answer (the remote did not answer in time); whether the companion was created there is \
         unknown"
    );

    remote.script(vec![tree(&[])]);
    let before = remote.runner.calls().len();
    let refused = remote.new_companion(|_| {});
    assert_eq!(
        error(&refused),
        "the session on buildbox is not attachable now; nothing was created"
    );
    assert_eq!(
        remote.runner.calls().len(),
        before + 1,
        "nothing is created on an origin that cannot attach it"
    );
    assert!(remote.companions().is_empty());
}

#[test]
fn a_full_receipt_over_a_failed_transport_names_the_companion_and_attaches_nothing() {
    let receipt = result(255, &reply(CREATED).stdout, "Connection reset");
    let mut remote = Remote::new(vec![origin(), receipt]);

    let response = remote.new_companion(|_| {});

    assert_eq!(
        error(&response),
        format!(
            "created companion {CREATED} on buildbox but the connection failed before attaching it; `ngtermctl live \
             attach buildbox {CREATED}` attaches it"
        )
    );
    assert_eq!(remote.runner.calls().len(), 2, "nothing is created again or attached");
    assert!(remote.companions().is_empty());
}

#[test]
fn a_parent_closed_during_the_wait_leaves_the_companion_named_and_no_orphan_row() {
    let mut remote = Remote::new(vec![origin(), reply(CREATED), tree(&[session(CREATED)])]);
    let request = Request {
        cmd: Command::Session(SessionCmd::CompanionNew),
        target: Some(wire(remote.row)),
        args: None,
    };
    let mut dispatched = remote.core().begin(&request);
    let mut closed = false;
    let response = loop {
        match dispatched {
            Dispatched::Done(response) => break response,
            Dispatched::Pending { resume, .. } => {
                if !closed && remote.runner.calls().len() >= 2 {
                    let row = remote.row;
                    remote.fixture.store_mut().unwrap().close_session(row);
                    closed = true;
                }
                dispatched = resume(remote.core());
            }
        }
    };

    assert_eq!(
        error(&response),
        format!(
            "created companion {CREATED} on buildbox but could not attach it: its parent row here was closed; \
             `ngtermctl live attach buildbox {CREATED}` attaches it"
        )
    );
    let row = remote.row;
    assert!(
        remote
            .fixture
            .store()
            .sessions()
            .all(|session| session.parent_id() != Some(row))
    );
}

impl Remote {
    /// Adds a top-level row of `buildbox` and moves the attached row under it, as a drop during a wait does.
    fn nest_row_under_a_new_parent(&mut self) -> Uuid {
        let workspace = self.fixture.workspace;
        let row = self.row;
        let store = self.fixture.store_mut().unwrap();
        let spec = NewSession {
            remote_host: Some("buildbox".to_owned()),
            ..NewSession::at_cwd("/home/u")
        };
        let parent = store.add_session(workspace, spec).unwrap();
        let origin = |name: &str| RemoteOrigin {
            host: "buildbox".to_owned(),
            endpoint: serde_json::from_value(endpoint()).unwrap(),
            session_name: name.to_owned(),
        };
        let mut binding = RemoteBinding::new("origin-2", HashMap::new(), None, None);
        binding.origin = Some(origin("other"));
        store.bind_remote(binding, parent);
        let mut binding = store
            .session(row)
            .unwrap()
            .remote_presentation()
            .unwrap()
            .binding
            .clone();
        binding.origin = Some(origin("row"));
        store.bind_remote(binding, row);
        store.move_companion(row, parent, None).unwrap();
        parent
    }
}

/// A parent moved under another session while New Companion waits takes the companion into its new group: a
/// companion is never nested under a companion.
#[test]
fn a_parent_nested_during_the_wait_takes_the_companion_into_its_new_group() {
    let mut remote = Remote::new(vec![origin(), reply(CREATED), tree(&[session(CREATED)])]);
    let request = Request {
        cmd: Command::Session(SessionCmd::CompanionNew),
        target: Some(wire(remote.row)),
        args: None,
    };
    let mut dispatched = remote.core().begin(&request);
    let mut nested = None;
    let response = loop {
        match dispatched {
            Dispatched::Done(response) => break response,
            Dispatched::Pending { resume, .. } => {
                if nested.is_none() && remote.runner.calls().len() >= 2 {
                    nested = Some(remote.nest_row_under_a_new_parent());
                }
                dispatched = resume(remote.core());
            }
        }
    };

    assert!(response.ok, "{response:?}");
    let parent = nested.expect("the row was nested during the wait");
    let companion = id_of(&response);
    assert_eq!(
        remote.fixture.store().session(companion).unwrap().parent_id(),
        Some(parent)
    );
    assert_eq!(
        remote.fixture.store().session(remote.row).unwrap().parent_id(),
        Some(parent)
    );
}

/// A page companion whose parent row joined another group before it attached lands in that group.
#[test]
fn a_page_companion_of_a_parent_nested_meanwhile_lands_in_its_new_group() {
    let mut remote = Remote::new(vec![page_attach(CREATED)]);
    let row = remote.row;
    let spot = crate::remote::companions::PageSpot::Companion(row);
    let mut attach = remote
        .core()
        .start_page_attach(CREATED, "buildbox", spot, None, false)
        .unwrap();
    let parent = remote.nest_row_under_a_new_parent();
    let result = loop {
        match remote.core().step_page_attach(attach) {
            crate::remote::companions::Step::Pending(next, _) => attach = next,
            crate::remote::companions::Step::Done(done) => break *done,
        }
    };

    assert!(result.is_ok(), "{result:?}");
    let pages: Vec<Uuid> = remote
        .fixture
        .store()
        .companions(parent)
        .into_iter()
        .filter(|session| session.content() == SessionContent::Page)
        .map(crate::model::Session::id)
        .collect();
    assert_eq!(pages.len(), 1, "the page joins the new group");
}

#[test]
fn an_attach_failure_after_creation_names_the_created_companion() {
    let mut unaddressable = session(CREATED);
    unaddressable["panes"] = json!([{"pane": "middle", "daemon": daemon_name(Uuid::new_v4())}]);
    let mut remote = Remote::new(vec![origin(), reply(CREATED), tree(&[unaddressable])]);

    let response = remote.new_companion(|_| {});

    assert_eq!(
        error(&response),
        format!(
            "created companion {CREATED} on buildbox but could not attach it: buildbox reported panes ngterm cannot \
             address; `ngtermctl live attach buildbox {CREATED}` attaches it"
        )
    );
    assert!(remote.companions().is_empty());
}

#[test]
fn closing_a_remote_companion_here_only_detaches_it() {
    let mut remote = Remote::new(vec![origin(), reply(CREATED), tree(&[session(CREATED)])]);
    let companion = id_of(&remote.new_companion(|_| {}));

    let closed = remote
        .fixture
        .session(SessionCmd::Close, Some(&wire(companion)), Args::default());

    assert!(closed.ok, "{closed:?}");
    assert!(remote.companions().is_empty());
    assert!(remote.fixture.store().session(remote.row).is_some());
    assert_eq!(
        remote.runner.calls().len(),
        3,
        "the origin is never asked to end anything"
    );
}

// MARK: - page companions

/// Upstream's `testAnOriginRefusingAcceptFilesIsTooOldForIt`: the option is what the far CLI refused.
#[test]
fn an_origin_cli_without_accept_files_is_named_as_too_old_for_it() {
    let usage = result(64, "", "Error: Unknown option '--accept-files'");
    let mut remote = Remote::new(vec![origin(), usage]);

    let response = remote.page_companion(|a| {
        page_file(a);
        a.javascript = Some(true);
        a.accept_files = Some(true);
    });

    assert_eq!(error(&response), "the ngterm on buildbox is too old for --accept-files");
    assert!(remote.runner.line(1).contains("--accept-files"));
    assert!(remote.companions().is_empty());
}

/// Upstream's `tooOld(on:)`: an origin whose CLI predates Markdown page rows is named as too old for them, once.
#[test]
fn an_origin_cli_without_markdown_rows_is_named_as_too_old_for_them() {
    let usage = result(64, "", "Error: --companion requires --html or --url");
    let mut remote = Remote::new(vec![origin(), usage]);

    let response = remote.page_companion(|a| a.markdown_file = Some("/srv/notes.md".to_owned()));

    assert_eq!(
        error(&response),
        "the ngterm on buildbox is too old for --markdown with --companion"
    );
    assert_eq!(remote.runner.calls().len(), 2, "no second try");
    assert!(remote.companions().is_empty());
}

#[test]
fn a_markdown_companion_of_a_remote_row_is_created_there_and_follows_its_links_here() {
    let grant = json!({"path": "/srv/notes.md", "root": "/srv"});
    let page = json!({"page": PAGE_ID, "token": "tok-1", "source": {"markdown": {"path": "/srv/notes.md"}},
        "identity": "notes.md", "chromeless": false, "javascript": false, "navigation": true, "browse": false,
        "persistent": false, "follow": false, "markdownLinks": grant});
    let handed = json!({"ok": true, "result": {"id": CREATED, "parent": ORIGIN, "companionPage": page}});
    let mut remote = Remote::new(vec![origin(), reply(CREATED), result(0, &handed.to_string(), "")]);

    let response = remote.page_companion(|a| {
        a.markdown_file = Some("/srv/notes.md".to_owned());
        a.navigation = Some(true);
    });

    assert!(response.ok, "{response:?}");
    let create = remote.runner.line(1);
    for word in ["--companion", "--markdown", "/srv/notes.md", "--navigation"] {
        assert!(create.contains(word), "{word}: {create}");
    }
    let row = remote.companions()[0];
    let shown = remote.fixture.store().session(row).unwrap().overlay.page().unwrap();
    assert!(shown.flags.navigation);
    assert_eq!(serde_json::to_value(&shown.markdown_links).unwrap(), grant);
}

/// The origin can run another OS, so its paths are not this machine's.
#[test]
fn a_markdown_path_of_the_origin_goes_as_it_came() {
    for path in ["/srv/a/../notes.md", r"C:\notes\today.md"] {
        let mut remote = Remote::new(vec![origin(), result(1, "", "")]);
        let _ = remote.page_companion(|a| a.markdown_file = Some(path.to_owned()));
        let line = remote.runner.line(1).replace('\'', "").replace(r"\\", r"\");
        assert!(line.contains(path), "{line}");
    }
    let mut remote = Remote::new(vec![]);
    let response = remote.page_companion(|a| a.markdown_file = Some("notes.md".to_owned()));
    assert_eq!(
        error(&response),
        "session.overlay.open: --markdown must be an absolute path"
    );
    assert!(remote.runner.calls().is_empty());
}

/// Upstream's `runPageAttach`: every attach says this machine shows accepting pages; an origin CLI that predates the
/// option is asked once more without it, and a real refusal is final.
#[test]
fn a_page_attach_declares_accepting_pages_and_asks_an_older_origin_once_more() {
    let usage = result(64, "", "Error: Unknown option '--accept-files'");
    let mut remote = Remote::new(vec![usage, page_attach(CREATED)]);
    let row = remote.row;
    assert!(attach_page(remote.core(), row).is_ok());
    assert!(remote.runner.line(0).contains("--accept-files"));
    assert!(!remote.runner.line(1).contains("--accept-files"));

    let refused = result(1, &json!({"ok": false, "error": "not a page session"}).to_string(), "");
    let mut remote = Remote::new(vec![refused]);
    let row = remote.row;
    assert_eq!(attach_page(remote.core(), row), Err("not a page session".to_owned()));
    assert_eq!(remote.runner.calls().len(), 1);
}

#[test]
fn a_page_companion_of_a_remote_row_is_created_there_and_shown_here_through_its_own_channel() {
    let mut remote = Remote::new(vec![origin(), reply(CREATED), page_attach(CREATED)]);

    let response = remote.page_companion(|a| {
        page_file(a);
        a.javascript = Some(true);
    });

    assert!(response.ok, "{response:?}");
    let page = remote.companions()[0];
    let found = remote.fixture.store().session(page).unwrap();
    assert_eq!(found.content(), SessionContent::Page);
    assert_eq!(found.remote_host(), Some("buildbox"));
    assert_eq!(found.remote_session_id(), Some(CREATED));
    let overlay = found.overlay.page().unwrap();
    assert_eq!(overlay.replica_of, Uuid::parse_str(PAGE_ID).ok());
    assert_eq!(
        found.remote_presentation().unwrap().binding.remote_session_id,
        CREATED,
        "New Companion on the row makes a sibling there"
    );
    let create = remote.runner.line(1);
    for word in [
        "overlay",
        "open",
        "--companion",
        "--html",
        "/srv/report.html",
        "--cwd",
        "/srv",
        "--js",
    ] {
        assert!(create.contains(word), "{word}: {create}");
    }
    assert!(
        !create.contains("--attach-pending"),
        "a page creates no pane to hold: {create}"
    );
    assert!(remote.runner.line(2).contains("page-attach"));
    let serve = remote.launcher.0.borrow().last().unwrap().0.last().cloned().unwrap();
    assert!(
        serve.contains("page-serve") && serve.contains("tok-1"),
        "the channel claims the attachment's own token: {serve}"
    );
    let local = response.result.as_ref().unwrap()["pageID"].as_str().unwrap().to_owned();
    assert_eq!(local, wire(overlay.id), "a --block caller polls the view's own page");
    let outcome = remote.fixture.core.page_outcome(overlay.id).unwrap();
    assert_eq!(outcome.outcome, ControlHtmlPageOutcomeState::Pending);
}

#[test]
fn a_page_companion_has_the_names_of_the_app_its_origin_runs() {
    for (host, app) in [
        ("buildbox", RemotePeer::Ngterm),
        ("agterm:buildbox", RemotePeer::Agterm),
    ] {
        let mut remote = Remote::onto(host, vec![origin(), reply(CREATED), page_attach(CREATED)]);
        let response = remote.page_companion(page_file);
        assert!(response.ok, "{response:?}");
        let shown = remote.fixture.store().session(remote.companions()[0]).unwrap();
        assert_eq!(shown.overlay.page().unwrap().app, app, "{host}");
    }
}

/// The origin's handover of its page companion `CREATED` (a headless origin's `companion.page`).
fn hand_over(remote: &mut Remote) {
    let row = remote.row;
    let companion = crate::remote::frames::PresentationCompanion {
        session: CREATED.to_owned(),
    };
    remote.core().attach_handed_companion(row, &companion);
}

#[test]
fn a_page_companion_its_origin_hands_over_attaches_under_the_row_once() {
    let mut remote = Remote::new(vec![page_attach(CREATED)]);
    let selected = remote.fixture.store().selected_session_id();

    hand_over(&mut remote);
    hand_over(&mut remote);
    remote.tick_until(|remote| !remote.companions().is_empty());
    hand_over(&mut remote);
    remote.ticks(5);

    let companions = remote.companions();
    assert_eq!(companions.len(), 1, "one row, however often it is handed over");
    let found = remote.fixture.store().session(companions[0]).unwrap();
    assert_eq!(found.content(), SessionContent::Page);
    assert_eq!(found.overlay.page().unwrap().replica_of, Uuid::parse_str(PAGE_ID).ok());
    assert_eq!(found.remote_presentation().unwrap().binding.remote_session_id, CREATED);
    assert_eq!(remote.runner.calls().len(), 1, "one attachment asked for");
    assert!(remote.runner.line(0).contains("page-attach"));
    assert_eq!(
        remote.fixture.store().selected_session_id(),
        selected,
        "a handover never takes the selection"
    );
}

#[test]
fn a_remote_window_row_leaves_a_handed_over_companion_to_its_catalog() {
    let mut remote = Remote::new(vec![page_attach(CREATED)]);
    let row = remote.row;
    remote
        .fixture
        .store_mut()
        .unwrap()
        .session_mut(row)
        .unwrap()
        .remote_presentation
        .as_mut()
        .unwrap()
        .binding
        .catalog_owned = true;

    hand_over(&mut remote);
    remote.ticks(5);

    assert!(remote.companions().is_empty(), "the catalog's page row shows it");
    assert!(remote.runner.calls().is_empty(), "no attachment asked for");
}

#[test]
fn a_handover_racing_this_machines_own_create_shows_one_row() {
    let mut remote = Remote::new(vec![page_attach(CREATED)]);
    hand_over(&mut remote);
    // the handover's call takes its answer before this machine's create is scripted behind it
    remote.tick_until(|remote| remote.runner.calls().len() == 1);
    remote.script(vec![origin(), reply(CREATED), page_attach(CREATED)]);

    let response = remote.page_companion(|a| {
        page_file(a);
        a.follow = Some(true);
    });
    let row = id_of(&response);
    remote.ticks(10);

    assert_eq!(remote.companions(), [row], "the later attach reuses the row");
    assert_eq!(
        remote.fixture.store().selected_session_id(),
        Some(row),
        "--follow still selects it"
    );
}

#[test]
fn a_handover_that_fails_is_reported_and_creates_nothing() {
    let mut remote = Remote::new(vec![result(1, "", "no such session")]);
    hand_over(&mut remote);
    remote.tick_until(|remote| remote.runner.calls().len() == 1);
    remote.ticks(10);
    assert!(remote.companions().is_empty());
    hand_over(&mut remote);
    remote.tick_until(|remote| remote.runner.calls().len() == 2);
    assert_eq!(
        remote.runner.calls().len(),
        2,
        "a failed handover is not pending, so the next one asks again"
    );
}

/// Creates a page companion of the row and returns its row and local page id.
fn page_companion(remote: &mut Remote) -> (Uuid, Uuid) {
    let response = remote.page_companion(page_file);
    let row = id_of(&response);
    let local = Uuid::parse_str(response.result.as_ref().unwrap()["pageID"].as_str().unwrap()).unwrap();
    remote.core().commit();
    (row, local)
}

/// The page's helper ends: the page ended on its origin.
fn end_helper(remote: &mut Remote) {
    let key = remote.launcher.0.borrow().last().unwrap().1;
    remote.core().page_helper_closed(key, "exit 0");
    remote.core().commit();
}

#[test]
fn the_pages_outcome_there_becomes_the_views_outcome_when_that_mac_ends_it() {
    let mut remote = Remote::new(vec![origin(), reply(CREATED), page_attach(CREATED), submitted()]);
    let (_, local) = page_companion(&mut remote);

    end_helper(&mut remote);
    remote.tick_until(|remote| remote.companions().is_empty());

    assert!(remote.companions().is_empty(), "the page ending there closes the view");
    let outcome = remote.fixture.core.page_outcome(local).unwrap();
    assert_eq!(outcome.outcome, ControlHtmlPageOutcomeState::Submitted);
    assert_eq!(outcome.value.as_deref(), Some("yes"));
    assert!(remote.runner.calls().last().unwrap().last().unwrap().contains("result"));
}

#[test]
fn a_page_ending_there_while_parked_never_comes_back_on_undo() {
    for closes_parent in [false, true] {
        let mut remote = Remote::new(vec![origin(), reply(CREATED), page_attach(CREATED), submitted()]);
        let (page, _) = page_companion(&mut remote);
        let parked = if closes_parent { remote.row } else { page };
        assert!(remote.fixture.store_mut().unwrap().soft_close_session(parked));
        remote.core().commit();

        end_helper(&mut remote);
        remote.tick_until(|remote| remote.fixture.store().pending_close_session(page).is_none());

        let store = remote.fixture.store_mut().unwrap();
        assert!(
            store.pending_close_session(page).is_none(),
            "closes parent {closes_parent}"
        );
        assert_eq!(
            store.undo_pending_close(None),
            closes_parent,
            "the parent alone is still undoable"
        );
        assert!(store.session(page).is_none());
        assert!(store.session(remote.row).is_some());
    }
}

#[test]
fn a_persistent_page_needs_this_machines_browser_store_before_anything_is_created() {
    let mut remote = Remote::new(vec![]);
    remote.host.0.borrow_mut().persistent_failure = Some("the browser store cannot be read".to_owned());

    let response = remote.page_companion(|a| {
        a.url = Some("https://example.com/".to_owned());
        a.persistent = Some(true);
    });

    assert!(error(&response).starts_with("session.companion.page:"), "{response:?}");
    assert!(remote.runner.calls().is_empty());
    assert!(remote.companions().is_empty());
}

#[test]
fn a_file_pages_paths_are_the_origins_to_check() {
    // this machine's home is /home/u, a grant it refuses for its own pages; the origin's home is its own
    let mut remote = Remote::new(vec![origin(), reply(CREATED), page_attach(CREATED)]);

    let response = remote.page_companion(|a| {
        a.html = Some("/home/u/report.html".to_owned());
        a.cwd = Some("/home/u".to_owned());
    });

    assert!(response.ok, "{response:?}");
    let create = remote.runner.line(1);
    assert!(
        create.contains("/home/u/report.html") && create.contains("--cwd"),
        "sent as they came: {create}"
    );
}

#[test]
fn a_loopback_page_is_refused_before_the_origin_is_asked() {
    let mut remote = Remote::new(vec![]);

    for url in ["http://localhost:3000/", "http://app.localhost:3000/"] {
        let response = remote.page_companion(|a| a.url = Some(url.to_owned()));

        assert_eq!(
            error(&response),
            "a loopback page cannot be a companion of a remote session",
            "{url}"
        );
    }
    assert!(remote.runner.calls().is_empty());
    assert!(remote.companions().is_empty());
}

#[test]
fn a_page_on_the_origins_loopback_is_not_shown_here_however_it_comes() {
    for source in [
        json!({"url": {"_0": "http://127.0.0.1:3000/"}}),
        json!({"forwarded": {"_0": "http://127.0.0.1:3000/"}}),
        json!({"url": {"_0": "http://app.localhost:3000/"}}),
    ] {
        let mut remote = Remote::new(vec![origin(), reply(CREATED), page_attach_from(CREATED, &source)]);

        let response = remote.page_companion(page_file);

        assert!(
            error(&response).contains("a page on buildbox's loopback cannot be shown on this machine"),
            "{source}: {response:?}"
        );
        assert!(remote.companions().is_empty(), "{source}");
        assert!(remote.launcher.0.borrow().is_empty(), "{source}: no channel opened");
    }
}

#[test]
fn a_forwarded_page_off_the_origins_loopback_is_not_shown_here() {
    let source = json!({"forwarded": {"_0": "https://example.com/"}});
    let mut remote = Remote::new(vec![origin(), reply(CREATED), page_attach_from(CREATED, &source)]);

    let response = remote.page_companion(page_file);

    assert!(
        error(&response).contains("could not attach it: the page cannot be shown here"),
        "{response:?}"
    );
    assert!(remote.companions().is_empty());
    assert!(remote.launcher.0.borrow().is_empty(), "no channel opened");
}

#[test]
fn a_listed_page_row_attaches_only_under_the_one_row_showing_its_parent() {
    let page_row = json!({"id": CREATED, "name": "report", "windowID": "w1", "windowName": "main",
        "workspaceID": "ws1", "workspaceName": "work", "cwd": "/srv", "panes": [], "parent": ORIGIN,
        "content": "page"});
    let listing = || tree(&[session(ORIGIN), page_row.clone()]);
    let mut remote = Remote::new(vec![listing(), page_attach(CREATED), listing()]);
    let endpoint: ngterm_proto::ControlLiveEndpoint = serde_json::from_value(endpoint()).unwrap();
    let bind = |remote: &mut Remote, row: Uuid| {
        let origin = RemoteOrigin {
            host: "buildbox".to_owned(),
            endpoint: endpoint.clone(),
            session_name: "c".to_owned(),
        };
        let binding = RemoteBinding::new(ORIGIN, HashMap::new(), None, Some(origin));
        remote.fixture.store_mut().unwrap().bind_remote(binding, row);
    };
    let row = remote.row;
    bind(&mut remote, row);
    let attach = |remote: &mut Remote| {
        let host = args(|a| a.host = Some("buildbox".to_owned()));
        remote.fixture.send(Command::Live(LiveCmd::Attach), Some(CREATED), host)
    };

    let attached = attach(&mut remote);

    assert!(attached.ok, "{attached:?}");
    let page = remote.companions()[0];
    assert_eq!(
        remote.fixture.store().session(page).unwrap().content(),
        SessionContent::Page
    );

    let workspace = remote.fixture.workspace;
    let spec = NewSession {
        remote_host: Some("buildbox".to_owned()),
        ..NewSession::at_cwd("/home/u")
    };
    let other = remote
        .fixture
        .store_mut()
        .unwrap()
        .add_session(workspace, spec)
        .unwrap();
    bind(&mut remote, other);
    let ambiguous = attach(&mut remote);
    assert_eq!(error(&ambiguous), "more than one row here shows the page's parent");
}

/// Upstream's `attachRemotePage` adds a view on every `live attach` of a page row; only the handover and this
/// machine's own create reuse a row already showing the companion.
#[test]
fn live_attach_of_a_page_shown_here_shows_it_again() {
    let page_row = json!({"id": CREATED, "name": "report", "windowID": "w1", "windowName": "main",
        "workspaceID": "ws1", "workspaceName": "work", "cwd": "/srv", "panes": [], "parent": ORIGIN,
        "content": "page"});
    let listing = || tree(&[session(ORIGIN), page_row.clone()]);
    let mut remote = Remote::new(vec![page_attach(CREATED)]);
    let endpoint: ngterm_proto::ControlLiveEndpoint = serde_json::from_value(endpoint()).unwrap();
    let origin = RemoteOrigin {
        host: "buildbox".to_owned(),
        endpoint,
        session_name: "c".to_owned(),
    };
    let row = remote.row;
    let binding = RemoteBinding::new(ORIGIN, HashMap::new(), None, Some(origin));
    remote.fixture.store_mut().unwrap().bind_remote(binding, row);
    hand_over(&mut remote);
    remote.tick_until(|remote| !remote.companions().is_empty());
    remote.script(vec![listing(), page_attach(CREATED)]);

    let host = args(|a| a.host = Some("buildbox".to_owned()));
    let attached = remote.fixture.send(Command::Live(LiveCmd::Attach), Some(CREATED), host);

    assert!(attached.ok, "{attached:?}");
    assert_eq!(remote.companions().len(), 2, "a second view, each with its own channel");
}

#[test]
fn a_gui_new_companion_on_a_remote_row_creates_it_through_the_origin() {
    let mut remote = Remote::new(vec![origin(), reply(CREATED), tree(&[session(CREATED)])]);
    let (window, row) = (remote.fixture.window, remote.row);
    // the time to become attachable is no subject here
    let now = Instant::now();
    remote.core().remote.clock = Box::new(move || now);

    assert!(remote.core().sidebar_action(window, SidebarAction::NewCompanion(row)));
    remote.core().commit();
    remote.tick_until(|remote| !remote.companions().is_empty());

    let companion = remote.companions()[0];
    assert_eq!(
        remote.fixture.store().session(companion).unwrap().remote_host(),
        Some("buildbox")
    );
    assert_eq!(
        remote.fixture.selected(),
        Some(companion),
        "the GUI selects the new companion"
    );
}

#[test]
fn a_gui_duplicate_whose_origin_refuses_shows_the_reason_over_the_row() {
    let refusal = json!({"ok": false, "error": "left pane is not realized; nothing was created"}).to_string();
    let mut remote = Remote::new(vec![origin(), result(1, &refusal, "")]);
    let (window, row) = (remote.fixture.window, remote.row);
    // the panels are HUDs, which need the painter
    let bodies = tempfile::tempdir().unwrap();
    remote.core().set_hud_body_dir(bodies.path().to_path_buf());

    assert!(
        remote
            .core()
            .sidebar_action(window, SidebarAction::DuplicateAsCompanion(row))
    );
    remote.core().commit();
    let hud = |remote: &Remote| {
        let found = remote.fixture.store().session(remote.row).unwrap();
        found
            .overlay
            .effective_hud_spec()
            .filter(|_| found.overlay.hud_active())
            .map(|spec| spec.message)
    };
    assert!(
        hud(&remote).is_some_and(|message| message.contains("creating a companion on buildbox")),
        "{:?}",
        hud(&remote)
    );
    remote.tick_until(|remote| hud(remote).is_some_and(|message| message.contains("not realized")));

    let message = hud(&remote).unwrap();
    assert!(message.starts_with("Duplicate as Companion"), "{message}");
    assert!(remote.companions().is_empty());
}

// MARK: - a companion that ended on its origin

/// The origin's `live list`: one claimed pane per session id, `observation` as a daemon being rebuilt reads too.
fn inventory_of(sessions: &[&str], complete: bool, observation: &str) -> RemoteCommandResult {
    let entries: Vec<Value> = sessions
        .iter()
        .map(|id| {
            json!({"daemon": daemon_name(Uuid::new_v4()), "state": "claimed", "observation": observation,
            "sessionID": id})
        })
        .collect();
    let restore =
        json!({"configured": "live", "requestedAtLaunch": "live", "active": "live", "restartRequired": false});
    let live = json!({"restore": restore, "inventoryComplete": complete, "entries": entries});
    result(0, &json!({"ok": true, "result": {"live": live}}).to_string(), "")
}

fn inventory(sessions: &[&str]) -> RemoteCommandResult {
    inventory_of(sessions, true, "running")
}

impl Remote {
    /// A terminal companion attached under the row, its origin session `CREATED`.
    fn attached_companion() -> (Self, Uuid) {
        let mut remote = Self::new(vec![origin(), reply(CREATED), tree(&[session(CREATED)])]);
        let response = remote.new_companion(|_| {});
        let companion = id_of(&response);
        (remote, companion)
    }

    fn hold_pane(&mut self, row: Uuid, pane: Uuid) {
        self.core().pane_held(row, &wire(pane));
        self.fixture.core.commit();
    }

    /// Ticks until the first `live list` answer is applied: the next one is asked for only after that.
    #[track_caller]
    fn listing_applied(&mut self) {
        let calls = self.runner.calls().len();
        self.tick_until(|remote| remote.runner.calls().len() > calls + 1);
    }

    fn hold_primary(&mut self, row: Uuid) {
        let pane = self.fixture.store().session(row).unwrap().pane_identity;
        self.hold_pane(row, pane);
    }
}

#[test]
fn a_held_companion_the_origin_no_longer_has_closes_here() {
    let (mut remote, companion) = Remote::attached_companion();
    remote.script(vec![inventory(&[ORIGIN])]);

    remote.hold_primary(companion);
    remote.tick_until(|remote| remote.companions().is_empty());

    assert!(remote.companions().is_empty());
    assert!(remote.fixture.store().session(remote.row).is_some(), "its parent stays");
    assert_eq!(remote.runner.calls().len(), 4, "one read decides it");
    assert!(remote.runner.line(3).contains("list"), "{}", remote.runner.line(3));
}

#[test]
fn a_held_companion_a_terminate_closes_waits_for_its_reply_and_is_counted() {
    let (mut remote, companion) = Remote::attached_companion();
    let store = remote.fixture.store_mut().unwrap();
    let mut binding = store
        .session(companion)
        .unwrap()
        .remote_presentation()
        .unwrap()
        .binding
        .clone();
    binding.origin = Some(RemoteOrigin {
        host: "buildbox".to_owned(),
        endpoint: serde_json::from_value(endpoint()).unwrap(),
        session_name: "c".to_owned(),
    });
    store.bind_remote(binding, companion);
    let closed = json!({"ok": true, "result": {"closed": [CREATED]}}).to_string();
    let runner = remote.runner.clone();
    let mut gate = runner.results.lock().unwrap();
    gate.extend([result(0, &closed, ""), inventory(&[ORIGIN])]);
    let mut step = remote.core().begin(&Request {
        target: Some(wire(companion)),
        args: Some(args(|_| {})),
        ..Request::new(Command::Session(SessionCmd::Terminate))
    });
    drop(gate);
    remote.ssh.end();

    remote.hold_primary(companion);
    remote.ticks(5);

    assert_eq!(remote.companions(), [companion], "the terminate's reply closes it");
    let response = loop {
        match step {
            Dispatched::Done(response) => break response,
            Dispatched::Pending { resume, .. } => {
                std::thread::sleep(Duration::from_millis(5));
                step = resume(remote.core());
            }
        }
    };
    assert_eq!(response.result.unwrap()["closed"], json!([wire(companion)]));
    assert!(remote.companions().is_empty());
}

#[test]
fn a_held_companion_still_there_keeps_its_row_after_a_few_reads() {
    let (mut remote, companion) = Remote::attached_companion();
    let reads = crate::remote::ended_rows::READS as usize;
    remote.script(vec![inventory(&[ORIGIN, CREATED]); reads]);

    remote.hold_primary(companion);
    remote.tick_until(|remote| remote.fixture.core.remote.viewer.ended_rows.is_empty());
    remote.ticks(3);

    assert_eq!(remote.companions(), [companion]);
    assert_eq!(remote.runner.calls().len(), 3 + reads, "then it stops asking");
}

#[test]
fn a_held_companion_there_once_then_gone_closes_here() {
    let (mut remote, companion) = Remote::attached_companion();
    remote.script(vec![inventory(&[ORIGIN, CREATED]), inventory(&[ORIGIN])]);

    remote.hold_primary(companion);
    remote.tick_until(|remote| remote.companions().is_empty());

    assert!(remote.companions().is_empty());
}

#[test]
fn a_held_companion_whose_origin_does_not_answer_keeps_its_row() {
    let (mut remote, companion) = Remote::attached_companion();
    remote.script(vec![result(255, "", "ssh: connect to host buildbox: timed out")]);

    remote.hold_primary(companion);
    remote.listing_applied();

    assert_eq!(remote.companions(), [companion]);
}

#[test]
fn a_held_parent_with_no_stream_keeps_its_row_once_its_session_is_gone() {
    let (mut remote, _) = Remote::attached_companion();
    let row = remote.row;
    let pane = remote.fixture.store().session(row).unwrap().pane_identity;
    remote.fixture.store_mut().unwrap().bind_remote(
        RemoteBinding::new(ORIGIN, HashMap::from([(pane, daemon_name(Uuid::new_v4()))]), None, None),
        row,
    );
    remote.script(vec![inventory(&[]); crate::remote::ended_rows::READS as usize]);

    remote.hold_pane(row, pane);
    remote.tick_until(|remote| remote.fixture.core.remote.viewer.ended_rows.is_empty());

    assert!(remote.fixture.core.held_exit_closes(&wire(pane)), "a key closes it");
    assert!(remote.fixture.store().session(row).is_some());
}

#[test]
fn a_companion_attached_again_before_its_read_keeps_its_row() {
    let (mut remote, companion) = Remote::attached_companion();
    remote.script(vec![inventory(&[ORIGIN])]);

    remote.hold_primary(companion);
    let pane = remote.fixture.store().session(companion).unwrap().pane_identity;
    remote.fixture.store_mut().unwrap().remote_pane_resumed(pane, companion);
    remote.ticks(2);

    assert_eq!(remote.companions(), [companion]);
    assert_eq!(remote.runner.calls().len(), 3, "nothing is left to ask about");
}

#[test]
fn a_companion_with_a_pane_still_running_keeps_its_row() {
    let (mut remote, companion) = Remote::attached_companion();
    let store = remote.fixture.store_mut().unwrap();
    let primary = store.session(companion).unwrap().pane_identity;
    let split = Uuid::new_v4();
    let found = store.session_mut(companion).unwrap();
    found.split_pane_identity = Some(split);
    found.split.exists = true;
    remote.script(vec![inventory(&[ORIGIN])]);

    remote.hold_pane(companion, primary);
    remote.listing_applied();

    assert_eq!(remote.companions(), [companion]);
}

#[test]
fn a_companion_being_restarted_on_its_origin_keeps_its_row() {
    let (mut remote, companion) = Remote::attached_companion();
    // its daemon is being rebuilt: `live tree` would leave the session out, the inventory still has its claim
    let restarting = inventory_of(&[ORIGIN, CREATED], true, "absent");
    remote.script(vec![restarting; crate::remote::ended_rows::READS as usize]);

    remote.hold_primary(companion);
    remote.tick_until(|remote| remote.fixture.core.remote.viewer.ended_rows.is_empty());

    assert_eq!(remote.companions(), [companion]);
}

#[test]
fn an_incomplete_inventory_without_the_session_proves_nothing() {
    let (mut remote, companion) = Remote::attached_companion();
    remote.script(vec![inventory_of(&[ORIGIN], false, "running")]);

    remote.hold_primary(companion);
    remote.listing_applied();

    assert_eq!(remote.companions(), [companion]);
}

#[test]
fn a_refused_inventory_proves_nothing() {
    let (mut remote, companion) = Remote::attached_companion();
    let refused = json!({"ok": false, "error": "live sessions are not running"}).to_string();
    remote.script(vec![result(1, &refused, "")]);

    remote.hold_primary(companion);
    remote.listing_applied();

    assert_eq!(remote.companions(), [companion]);
}

#[test]
fn a_companion_with_a_local_scratch_shell_keeps_its_row() {
    let (mut remote, companion) = Remote::attached_companion();
    let store = remote.fixture.store_mut().unwrap();
    let scratch = Box::new(ngterm_host::fakes::FakeSurface::new("scratch"));
    store.session_mut(companion).unwrap().scratch_surface.replace(scratch);
    remote.script(vec![inventory(&[ORIGIN])]);

    remote.hold_primary(companion);
    remote.listing_applied();

    assert_eq!(
        remote.companions(),
        [companion],
        "closing it would kill the scratch shell"
    );
}

#[test]
fn a_companion_with_a_local_overlay_program_keeps_its_row() {
    let (mut remote, companion) = Remote::attached_companion();
    let program = crate::model::OverlayProgram {
        command: "top".to_owned(),
        ..crate::model::OverlayProgram::default()
    };
    assert!(remote.fixture.store_mut().unwrap().open_overlay(companion, program));
    remote.script(vec![inventory(&[ORIGIN])]);

    remote.hold_primary(companion);
    remote.listing_applied();

    assert_eq!(remote.companions(), [companion], "closing it would end the program");
}
