//! A remote window onto a desktop ngterm's window (upstream's `RemoteOriginWindowTests`, `RemoteCatalogMirrorTests`
//! lead claims, `RemoteCatalogActionsTests` and `WindowCommandsTests` `--origin-window` cases): `window remote open
//! HOST --origin-window W` and File ▸ Open Remote Window… pick one of its windows, the rows the user opens or this
//! machine brings take the lead, and its Recent Closed and Clear Menu stay that window's own.

use super::*;
use crate::commands::notify::NotificationEffect;
use crate::menu_lists::MenuListAction;
use crate::modal::PendingPick;

const BUILD: &str = "6F1C0D2E-0000-4000-8000-000000000001";
const NOTES: &str = "9A2B3C4D-0000-4000-8000-000000000002";

fn desktop_version(live: bool) -> Value {
    json!({"ok": true, "result": {
        "app": {"version": "0.9.0"},
        "macCatalog": {"server": "0.9.0", "protocol": 1, "catalog": 1, "live": live},
        "conformance": {"parityLevel": "0.45.0", "capabilities": []}
    }})
}

fn listing(windows: &[(&str, &str)]) -> Value {
    let windows: Vec<Value> = windows
        .iter()
        .map(|(id, name)| json!({"id": id, "name": name, "open": true, "active": false}))
        .collect();
    json!({"ok": true, "result": {"windows": windows}})
}

fn claims(command: Option<&str>) -> bool {
    readable(command.expect("an attach command")).contains("NGTERM_LIVE_MANAGED_CLAIM=1")
}

impl Remote {
    /// A viewer of `box`, a desktop in Live sessions mode with `windows` open.
    fn desktop(windows: &[(&str, &str)]) -> Self {
        let remote = Self::new(&desktop_version(true));
        *remote.runner.windows.lock().unwrap() = listing(windows);
        remote
    }

    fn open_origin(&mut self, host: &str, origin: Option<&str>) -> Response {
        self.fixture.send(
            Command::Window(WindowCmd::RemoteOpen),
            None,
            args(|a| {
                a.host = Some(host.to_owned());
                a.origin_window = origin.map(str::to_owned);
            }),
        )
    }

    /// A connected window onto `box`'s window `build`, whose first snapshot lists `rows` in workspace `w`.
    fn showing_build(w: Uuid, rows: Vec<frames::CatalogSession>) -> Self {
        let mut remote = Self::desktop(&[(BUILD, "build")]);
        let response = remote.open("box");
        remote.window = answered_id(&response).unwrap_or_else(|| panic!("{response:?}"));
        remote.settle();
        remote.snapshot(snapshot(vec![workspace(w, "w", rows)]));
        remote
    }

    fn primary_claims(&self, row: Uuid) -> bool {
        claims(self.row(row).launch.command.as_deref())
    }

    fn reconnect(&mut self) {
        let link = self.link();
        self.close(&link, "gone");
        self.fixture.core.remote_tick(Instant::now() + Duration::from_secs(2));
        self.settle();
    }

    fn failure_banners(&mut self) -> Vec<String> {
        self.fixture
            .core
            .take_notifications()
            .into_iter()
            .filter_map(|effect| match effect {
                NotificationEffect::App { title, body, .. } => Some(format!("{title}|{body}")),
                _ => None,
            })
            .collect()
    }

    fn pick_on(&self, window: Uuid) -> Option<PendingPick> {
        self.fixture
            .core
            .modal_slot(window)
            .and_then(|slot| slot.pending().cloned())
    }

    /// Ticks until Open Remote Window's ask of its host answered.
    fn origin_answered(&mut self) {
        for _ in 0..1000 {
            self.fixture.core.remote_tick(Instant::now());
            self.fixture.core.commit();
            if self.fixture.core.remote.viewer.origin_opens.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the host never answered");
    }

    fn window_names(&self) -> Vec<String> {
        let library = self.fixture.core.library();
        library.windows().iter().map(|info| info.name.clone()).collect()
    }
}

// MARK: - window remote open --origin-window

#[test]
fn a_desktop_with_one_open_window_opens_it_without_a_name() {
    let mut remote = Remote::desktop(&[(BUILD, "build")]);
    let response = remote.open("box");
    remote.window = answered_id(&response).unwrap_or_else(|| panic!("{response:?}"));
    remote.settle();
    assert_eq!(remote.window_names().last().map(String::as_str), Some("box · build"));
    let hello = remote.link().0.borrow().sent[0].clone();
    assert_eq!(
        hello,
        json!({"kind": "hello", "hello": {"version": 1, "window": BUILD}})
    );
    let node = remote.tree()["remote"].clone();
    assert_eq!(node["origin"], json!("mac"));
    assert_eq!(node["originWindow"], json!(BUILD));
    assert_eq!(remote.window_node()["remote"]["originWindow"], json!(BUILD));
}

#[test]
fn a_desktop_with_several_windows_needs_one_named_and_opens_the_one_named() {
    let mut remote = Remote::desktop(&[(BUILD, "build"), (NOTES, "notes")]);
    let windows = remote.fixture.core.library().windows().len();
    let ambiguous = remote.open("box");
    assert_eq!(
        ambiguous.error.as_deref(),
        Some("box has 2 open windows; name one with --origin-window: 6f1c0d2e build, 9a2b3c4d notes")
    );
    let unknown = remote.open_origin("box", Some("ffff"));
    assert_eq!(unknown.error.as_deref(), Some("box has no window ffff"));
    assert_eq!(remote.fixture.core.library().windows().len(), windows);

    let named = remote.open_origin("box", Some("9a2b"));
    remote.window = answered_id(&named).unwrap_or_else(|| panic!("{named:?}"));
    assert_eq!(remote.window_names().last().map(String::as_str), Some("box · notes"));
    let again = remote.open_origin("box", Some(NOTES));
    assert_eq!(
        answered_id(&again),
        Some(remote.window),
        "the window showing it is raised"
    );
    let other = remote.open_origin("box", Some("6f1c"));
    assert_ne!(
        answered_id(&other),
        Some(remote.window),
        "another window of the host gets its own"
    );
}

#[test]
fn a_desktop_not_running_live_sessions_is_refused_before_any_window() {
    let mut remote = Remote::new(&desktop_version(false));
    let windows = remote.fixture.core.library().windows().len();
    let refused = remote.open("box");
    assert_eq!(
        refused.error.as_deref(),
        Some("box does not run Live sessions, which a remote window needs")
    );
    assert_eq!(remote.fixture.core.library().windows().len(), windows);
    assert!(!remote.runner.lines().iter().any(|line| line.contains("window list")));
}

#[test]
fn naming_a_window_of_a_server_or_of_a_host_that_does_not_answer_is_refused() {
    let mut server = Remote::new(&server_version());
    let windows = server.fixture.core.library().windows().len();
    let refused = server.open_origin("box", Some("6f1c"));
    assert_eq!(
        refused.error.as_deref(),
        Some("box runs ngterm-headless, which has no windows to name")
    );
    *server.runner.version.lock().unwrap() = RemoteCommandResult {
        status: 255,
        stdout: String::new(),
        stderr: "ssh: connect to host box port 22: Connection refused".to_owned(),
    };
    let unanswered = server.open_origin("box", Some("6f1c"));
    assert_eq!(unanswered.error.as_deref(), Some("box did not answer"));
    assert_eq!(server.fixture.core.library().windows().len(), windows);
}

#[test]
fn every_operation_names_the_origin_window() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing_build(w, vec![a.clone()]);
    let rename = remote.fixture.send(
        Command::Session(SessionCmd::Rename),
        Some(&wire(a.id())),
        args(|args| args.name = Some("renamed".to_owned())),
    );
    assert!(rename.ok, "{rename:?}");
    remote.settle_actions();
    let operations = remote.runner.operations();
    assert_eq!(operations.len(), 1, "{operations:?}");
    assert!(operations[0].contains(&format!("--window {BUILD}")), "{operations:?}");
}

#[test]
fn a_refusal_that_is_not_final_drops_the_stream_and_retries_after_the_backoff() {
    let mut remote = Remote::showing_build(Uuid::new_v4(), vec![session("a")]);
    remote.frame(&CatalogFrame::Refused {
        reason: "window build is closed on box".to_owned(),
        r#final: false,
    });
    assert_eq!(
        remote.state(),
        CatalogState::Disconnected("window build is closed on box".to_owned())
    );
    let streams = remote.streams().len();
    remote.fixture.core.remote_tick(Instant::now() + Duration::from_secs(2));
    remote.settle();
    assert_eq!(remote.streams().len(), streams + 1);
}

// MARK: - lead claims

#[test]
fn the_rows_of_a_window_the_user_opened_take_the_lead_and_never_on_a_reconnect() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing_build(w, vec![a.clone()]);
    assert!(remote.primary_claims(a.id()));

    remote.reconnect();
    let b = session("b");
    remote.snapshot(snapshot(vec![workspace(w, "w", vec![a.clone(), b.clone()])]));
    assert!(!remote.primary_claims(b.id()), "a reconnect takes no lead");
}

#[test]
fn a_reopened_window_takes_the_lead_again_and_a_server_window_never_does() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing_build(w, vec![a.clone()]);
    let window = remote.window;
    remote.fixture.core.close_window(window);
    remote.fixture.core.commit();
    let raised = remote.open("box");
    assert_eq!(answered_id(&raised), Some(window));
    remote.settle();
    let b = session("b");
    remote.snapshot(snapshot(vec![workspace(w, "w", vec![b.clone()])]));
    assert!(remote.primary_claims(b.id()));

    let mut server = Remote::opened(&server_version());
    let c = session("c");
    server.snapshot(snapshot(vec![workspace(w, "w", vec![c.clone()])]));
    assert!(!server.primary_claims(c.id()), "a headless origin's rows never claim");
}

/// Upstream's #1082 rule "A remote window's claim wins": a window the user opens again claims its rows' lead even
/// over a lead its view saved, so a person who used the pane at the origin meanwhile loses it.
#[test]
fn a_reopened_desktop_window_claims_over_a_saved_lead_through_open_or_select() {
    for select in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (a, w) = (session("a"), Uuid::new_v4());
        let mut remote = Remote::desktop(&[(BUILD, "build")]);
        remote.fixture.core.persistence = Some(LibraryPersistence::new(dir.path()));
        remote.window = answered_id(&remote.open("box")).unwrap();
        remote.settle();
        remote.snapshot(snapshot(vec![workspace(w, "w", vec![a.clone()])]));
        let window = remote.window;
        remote.fixture.core.close_window(window);
        remote.fixture.core.commit();
        let view_path = remote
            .fixture
            .core
            .persistence
            .as_ref()
            .unwrap()
            .remote_view_path(window);
        let mut view = RemoteWindowViewState::load(&view_path);
        view.sessions.entry(a.id()).or_default().leads = [(a.panes[0].identity, "n1".to_owned())].into();
        view.save(&view_path).unwrap();

        if select {
            let response =
                remote
                    .fixture
                    .send(Command::Window(WindowCmd::Select), Some(&wire(window)), Args::default());
            assert!(response.ok, "{response:?}");
        } else {
            assert_eq!(answered_id(&remote.open("box")), Some(window));
        }
        remote.settle();
        remote.snapshot(snapshot(vec![workspace(w, "w", vec![a.clone()])]));
        let command = readable(remote.row(a.id()).launch.command.as_deref().expect("an attach"));
        assert!(
            command.contains("NGTERM_LIVE_MANAGED_CLAIM=1"),
            "select {select}: {command}"
        );
        assert!(
            !command.contains("NGTERM_LIVE_MANAGED_RECLAIM"),
            "select {select}: {command}"
        );
    }
}

#[test]
fn a_row_this_machine_created_takes_the_lead_once_the_catalog_brings_it() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing_build(w, vec![a.clone()]);
    remote.reconnect();
    remote.snapshot(snapshot(vec![workspace(w, "w", vec![a.clone()])]));
    let created = session("new");
    *remote.runner.created.lock().unwrap() = Some(created.id());
    let window = remote.window;
    assert!(
        remote
            .fixture
            .core
            .sidebar_action(window, SidebarAction::NewSessionInCurrent)
    );
    remote.settle_actions();
    let other = session("other");
    remote.delta(
        1,
        CatalogChange::SessionAdded {
            session: other.clone(),
            workspace: w,
            index: 1,
        },
    );
    remote.delta(
        2,
        CatalogChange::SessionAdded {
            session: created.clone(),
            workspace: w,
            index: 2,
        },
    );
    assert!(remote.primary_claims(created.id()));
    assert!(
        !remote.primary_claims(other.id()),
        "a row another machine made keeps its lead"
    );
}

#[test]
fn rows_brought_back_by_undo_or_reopen_take_the_lead() {
    let (a, b, w) = (session("a"), session("b"), Uuid::new_v4());
    let mut remote = Remote::showing_build(w, vec![a.clone(), b.clone()]);
    remote.reconnect();
    let mut catalog = snapshot(vec![workspace(w, "w", vec![a.clone(), b.clone()])]);
    catalog.recent = Some(Vec::new());
    remote.snapshot(catalog);
    let window = remote.window;

    *remote.runner.extra.lock().unwrap() = json!({"closed": [wire(a.id())]});
    remote
        .fixture
        .core
        .sidebar_action(window, SidebarAction::CloseSessions(vec![a.id()]));
    remote.settle_actions();
    remote.delta(1, CatalogChange::SessionRemoved(a.id()));
    *remote.runner.extra.lock().unwrap() = json!({});
    let origin = ActionOrigin { window, quick: false };
    remote.fixture.core.perform_builtin(origin, BuiltinAction::UndoClose);
    remote.settle_actions();
    remote.delta(
        2,
        CatalogChange::SessionAdded {
            session: a.clone(),
            workspace: w,
            index: 0,
        },
    );
    assert!(remote.primary_claims(a.id()), "undo brings the row back leading");

    let reopened = session("reopened");
    *remote.runner.extra.lock().unwrap() = json!({"recentOpen": {
        "item": {"id": "R1", "kind": "session", "title": "reopened", "closedAt": 1.0, "workspaceID": wire(w), "sessionIDs": []},
        "window": BUILD, "complete": true, "restored": [wire(reopened.id())]
    }});
    remote.fixture.core.open_server_recent(window, Some("R1".to_owned()));
    remote.settle_actions();
    remote.delta(
        3,
        CatalogChange::SessionAdded {
            session: reopened.clone(),
            workspace: w,
            index: 2,
        },
    );
    assert!(remote.primary_claims(reopened.id()));
}

// MARK: - Recent Closed

#[test]
fn a_desktop_windows_list_is_its_catalogs_and_clear_menu_is_its_operation() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::desktop(&[(BUILD, "build")]);
    remote.window = answered_id(&remote.open("box")).unwrap();
    remote.settle();
    let on_window = wire(remote.window);
    let refused = remote.fixture.send(
        Command::Recent(RecentCmd::List),
        None,
        args(|args| args.window = Some(on_window.clone())),
    );
    assert_eq!(refused.error.as_deref(), Some("box is not connected"));

    let mut catalog = snapshot(vec![workspace(w, "w", vec![a])]);
    let mut entry = ngterm_proto::ControlRecentItem {
        id: "R1".to_owned(),
        kind: "session".to_owned(),
        title: "build".to_owned(),
        subtitle: None,
        closed_at: 1.0,
        workspace_id: wire(w),
        session_ids: Vec::new(),
        host: None,
    };
    entry.subtitle = Some("w".to_owned());
    catalog.recent = Some(vec![entry]);
    remote.snapshot(catalog);
    let listed = remote.fixture.send(
        Command::Recent(RecentCmd::List),
        None,
        args(|args| args.window = Some(on_window.clone())),
    );
    assert_eq!(listed.result.unwrap()["recent"][0]["id"], json!("R1"));
    assert!(!remote.runner.lines().iter().any(|line| line.contains("recent list")));

    let window = remote.window;
    remote
        .fixture
        .core
        .perform_menu_list(window, MenuListAction::ClearRecent);
    remote.settle_actions();
    remote.delta(1, CatalogChange::RecentChanged(Vec::new()));
    let cleared = remote.fixture.send(
        Command::Recent(RecentCmd::Clear),
        None,
        args(|args| args.window = Some(on_window.clone())),
    );
    assert!(cleared.ok, "{cleared:?}");
    let clears: Vec<String> = remote
        .runner
        .operations()
        .into_iter()
        .filter(|line| line.contains("recent clear"))
        .collect();
    assert_eq!(clears.len(), 2, "{clears:?}");
    assert!(
        clears.iter().all(|line| line.contains(&format!("--window {BUILD}"))),
        "{clears:?}"
    );
}

#[test]
fn a_disconnected_desktop_window_lists_its_last_catalogs_entries() {
    let w = Uuid::new_v4();
    let mut remote = Remote::desktop(&[(BUILD, "build")]);
    remote.window = answered_id(&remote.open("box")).unwrap();
    remote.settle();
    let mut catalog = snapshot(vec![workspace(w, "w", vec![session("a")])]);
    catalog.recent = Some(vec![ngterm_proto::ControlRecentItem {
        id: "R1".to_owned(),
        kind: "session".to_owned(),
        title: "build".to_owned(),
        subtitle: None,
        closed_at: 1.0,
        workspace_id: wire(w),
        session_ids: Vec::new(),
        host: None,
    }]);
    remote.snapshot(catalog);
    let link = remote.link();
    remote.close(&link, "gone");
    let listed = remote.fixture.send(
        Command::Recent(RecentCmd::List),
        None,
        args(|args| args.window = Some(wire(remote.window))),
    );
    assert_eq!(listed.result.unwrap()["recent"][0]["id"], json!("R1"));
}

// MARK: - File ▸ Open Remote Window…

#[test]
fn the_menu_opens_a_desktops_one_window_and_asks_among_several() {
    let mut remote = Remote::desktop(&[(BUILD, "build")]);
    let local = remote.fixture.window;
    remote.fixture.core.open_remote_window_on(local, "box");
    remote.origin_answered();
    assert!(remote.pick_on(local).is_none());
    assert_eq!(remote.window_names().last().map(String::as_str), Some("box · build"));

    *remote.runner.windows.lock().unwrap() = listing(&[(BUILD, "build"), (NOTES, "notes")]);
    remote.fixture.core.open_remote_window_on(local, "studio");
    remote.origin_answered();
    let pick = remote.pick_on(local).expect("the window picker");
    assert_eq!(pick.prompt.as_deref(), Some("Open which window of studio?"));
    let labels: Vec<&str> = pick.items.iter().map(|item| item.label.as_str()).collect();
    assert_eq!(labels, ["build", "notes"]);
    remote
        .fixture
        .core
        .resolve_pick(local, &pick.id, pick.picked(1).unwrap());
    remote.fixture.core.remote_tick(Instant::now());
    remote.fixture.core.commit();
    assert_eq!(remote.window_names().last().map(String::as_str), Some("studio · notes"));
}

/// Upstream's `testAWindowPickRefusedByABusyPickerPostsNoPanelAndOpensNothing`.
#[test]
fn the_menus_window_picker_refused_by_a_busy_one_is_a_banner_and_opens_nothing() {
    let mut remote = Remote::desktop(&[(BUILD, "build"), (NOTES, "notes")]);
    let local = remote.fixture.window;
    let windows = remote.window_names();
    remote.fixture.core.open_remote_window_on(local, "studio");
    let other = remote.fixture.core.open_internal_pick(local, Vec::new(), "Other");
    remote.origin_answered();
    assert_eq!(remote.pick_on(local).map(|pick| pick.id), other);
    assert_eq!(remote.window_names(), windows);
    assert_eq!(
        remote.failure_banners(),
        ["Command failed|Open Remote Window (another picker or dialog is open in this window)"]
    );
}

#[test]
fn the_menu_says_why_a_desktop_offers_no_window() {
    let mut remote = Remote::desktop(&[]);
    let local = remote.fixture.window;
    let windows = remote.fixture.core.library().windows().len();
    remote.fixture.core.open_remote_window_on(local, "box");
    remote.origin_answered();
    assert_eq!(
        remote.failure_banners(),
        ["Command failed|Open Remote Window (box has no open window)"]
    );
    assert_eq!(remote.fixture.core.library().windows().len(), windows);
}

#[test]
fn a_split_this_machine_added_takes_the_lead_once_the_catalog_lists_it() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing_build(w, vec![a.clone()]);
    remote.reconnect();
    remote.snapshot(snapshot(vec![workspace(w, "w", vec![a.clone()])]));
    let split = remote.fixture.send(
        Command::Session(SessionCmd::Split),
        Some(&wire(a.id())),
        args(|args| args.mode = Some("on".to_owned())),
    );
    assert!(split.ok, "{split:?}");
    remote.settle_actions();
    let (added, other) = (pane(), session("other"));
    remote.delta(
        1,
        CatalogChange::PaneAdded {
            pane: added.clone(),
            session: a.id(),
        },
    );
    let row = remote.row(a.id());
    assert_eq!(row.split_pane_identity, Some(added.identity));
    assert!(claims(row.split_launch.command.as_deref()));
    remote.delta(
        2,
        CatalogChange::SessionAdded {
            session: other.clone(),
            workspace: w,
            index: 1,
        },
    );
    assert!(!remote.primary_claims(other.id()));
}

#[test]
fn a_running_row_reopened_here_takes_the_lead_on_its_next_report() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing_build(w, vec![a.clone()]);
    remote.reconnect();
    remote.snapshot(snapshot(vec![workspace(w, "w", vec![a.clone()])]));
    let identity = a.panes[0].identity;
    let token = crate::pane_env::uuid_string(identity);
    let window = remote.window;
    remote
        .fixture
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .session_mut(a.id())
        .unwrap()
        .surface
        .replace(Box::new(ngterm_host::fakes::FakeSurface::new(token.clone())));
    *remote.runner.extra.lock().unwrap() = json!({"recentOpen": {
        "item": {"id": "R1", "kind": "session", "title": "a", "closedAt": 1.0, "workspaceID": wire(w), "sessionIDs": []},
        "window": BUILD, "complete": true, "restored": [wire(a.id())]
    }});
    remote.fixture.core.open_server_recent(window, Some("R1".to_owned()));
    remote.settle_actions();
    assert!(
        remote.fixture.core.take_pane_replacements().is_empty(),
        "no role reported yet"
    );

    let core = &mut remote.fixture.core;
    let nonce = core.live.leads.nonce(identity).expect("a lead").to_owned();
    let follower = crate::live::lead::LeadNotice {
        nonce,
        role: crate::live::lead::LeadRole::Follower,
        generation: 1,
    };
    assert!(core.lead_reported(a.id(), &token, &follower));
    let replacements = core.take_pane_replacements();
    let [replacement] = replacements.as_slice() else {
        panic!("{replacements:?}");
    };
    assert_eq!(replacement.session, a.id());
    assert!(readable(&replacement.command).contains(crate::live::lead::CLAIM_VARIABLE));
}
