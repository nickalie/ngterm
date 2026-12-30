//! What a headless origin (`ngterm-headless`) reports and refuses that an app with windows does not: `version`'s
//! `headless` and `versions`, `live.tree`'s `headless`, and the commands it cannot carry out (upstream's
//! `HeadlessCommandPolicy`, `ServerActions+Sessions.swift`, `ServerActions+Ask.swift`, `ServerActions+Pick.swift`).
//! Also the host-agent reads it serves as an app does (upstream's #999 `ServerActionsSessionsTests`,
//! `ServerActionsTests`): `surface.cursor`, `session.text --lines`, `events.read`, the tree's foreground and
//! `live.list|screen|prune`.

use ngterm_host::ProcessStat;
use ngterm_host::fakes::{FakeProcessTable, FakeSurface, FakeSurfaceProbe};
use ngterm_proto::command::{AskCmd, EventsCmd, LiveCmd, PickCmd, RemoteCmd, SessionCmd, SidebarCmd, SurfaceCmd};
use ngterm_proto::{Args, AskButton, Command, PickItem, Response};
use serde_json::json;
use uuid::Uuid;

use super::live::{live, report, spawn_live};
use super::{Fixture, args, failure, wire};
use crate::commands::headless::{PHYSICAL_WINDOW_COMMANDS, UNSERVED_COMMANDS, UNSERVED_EXTENSIONS};
use crate::live::daemon_name;
use crate::pane_env::uuid_string;

fn headless(extra: usize) -> Fixture {
    let mut fixture = Fixture::new(extra);
    fixture.core.set_presenter_only();
    fixture
}

fn result(response: &Response) -> &serde_json::Value {
    assert!(response.ok, "{response:?}");
    response.result.as_ref().unwrap()
}

#[test]
fn version_reports_headless_and_the_versions_only_from_a_headless_origin() {
    let mut app = Fixture::new(0);
    let version = app.send(Command::Version, None, Args::default());
    let reported = result(&version);
    assert!(
        reported.get("headless").is_none() && reported.get("versions").is_none(),
        "{reported}"
    );
    let mut server = headless(0);
    let version = server.send(Command::Version, None, Args::default());
    let reported = result(&version);
    assert_eq!(reported["headless"], json!(true));
    assert_eq!(
        reported["versions"],
        json!({"server": "0.1.0", "protocol": 1, "catalog": 1, "statusSince": true})
    );
}

#[test]
fn live_tree_reports_a_headless_origin() {
    let mut live = live();
    let tree = live.fixture.send(Command::Live(LiveCmd::Tree), None, Args::default());
    assert!(result(&tree)["remote"].get("headless").is_none());
    live.fixture.core.set_presenter_only();
    let tree = live.fixture.send(Command::Live(LiveCmd::Tree), None, Args::default());
    assert_eq!(result(&tree)["remote"]["headless"], json!(true));
}

#[test]
fn a_command_that_drives_a_window_is_refused_by_name_on_a_headless_origin() {
    let mut server = headless(0);
    for cmd in PHYSICAL_WINDOW_COMMANDS {
        assert_eq!(
            server.send(cmd, None, Args::default()),
            failure(&format!(
                "{cmd} is not available on ngterm-headless: it drives a window on the machine showing it"
            )),
        );
    }
    let mut app = Fixture::new(0);
    let windows = app.send(
        Command::Window(ngterm_proto::command::WindowCmd::New),
        None,
        Args::default(),
    );
    assert!(windows.ok, "{windows:?}");
}

#[test]
fn an_unserved_command_is_refused_by_name_on_a_headless_origin() {
    let mut server = headless(0);
    let sid = wire(server.sessions[0]);
    for cmd in UNSERVED_COMMANDS.into_iter().chain(UNSERVED_EXTENSIONS) {
        assert_eq!(
            server.send(cmd, Some(&sid), Args::default()),
            failure(&format!("{cmd} is not available on ngterm-headless")),
        );
    }
    assert_eq!(
        server.send(Command::Session(SessionCmd::HudText), Some(&sid), Args::default()),
        failure("session.hud.text is not available on ngterm-headless"),
    );
    let mut app = Fixture::new(0);
    let sid = wire(app.sessions[0]);
    let hud_text = app.send(Command::Session(SessionCmd::HudText), Some(&sid), Args::default());
    assert_eq!(hud_text, failure("no hud"));
}

/// By name, not through the lists, so a command that leaves its list fails here.
#[test]
fn the_v047_desktop_commands_are_refused_on_a_headless_origin() {
    let mut server = headless(0);
    for (cmd, refusal) in [
        (
            Command::Sidebar(SidebarCmd::WorkspaceWeight),
            "sidebar.workspace-weight is not available on ngterm-headless: it drives a window on the machine showing it",
        ),
        (
            Command::Session(SessionCmd::CloseChecked),
            "session.close.checked is not available on ngterm-headless",
        ),
        (
            Command::Remote(RemoteCmd::List),
            "remote.list is not available on ngterm-headless",
        ),
    ] {
        assert_eq!(server.send(cmd, None, Args::default()), failure(refusal));
    }
}

#[test]
fn wait_is_refused_on_a_headless_origin_after_the_commands_own_checks() {
    let mut server = headless(0);
    let session = wire(server.sessions[0]);
    let waiting = |a: &mut Args| {
        a.wait = Some(true);
        a.command = Some("true".to_owned());
    };
    assert_eq!(
        server.session(SessionCmd::New, None, args(waiting)),
        failure("session.new --wait is not available on ngterm-headless")
    );
    assert_eq!(
        server.session(SessionCmd::CompanionNew, Some(&session), args(waiting)),
        failure("session.companion.new --wait is not available on ngterm-headless")
    );
    assert_eq!(
        server.session(SessionCmd::New, None, args(|a| a.wait = Some(true))),
        failure("--wait requires --command")
    );
    assert!(
        server
            .session(SessionCmd::New, None, args(|a| a.command = Some("true".to_owned())))
            .ok
    );
    let mut app = Fixture::new(0);
    assert!(app.session(SessionCmd::New, None, args(waiting)).ok);
}

fn ask_args(style: &str) -> Args {
    args(|a| {
        a.title = Some("deploy?".to_owned());
        a.style = Some(style.to_owned());
        a.buttons = Some(vec![AskButton {
            id: "y".to_owned(),
            label: "Yes".to_owned(),
            hotkey: None,
        }]);
    })
}

#[test]
fn a_gui_ask_needs_a_target_on_a_headless_origin() {
    let mut server = headless(0);
    let session = wire(server.sessions[0]);
    assert_eq!(
        server.send(Command::Ask(AskCmd::Open), None, ask_args("gui")),
        failure("ask.open needs --target on ngterm-headless, which has no window to show it in")
    );
    assert_eq!(
        server.send(Command::Ask(AskCmd::Open), None, ask_args("nope")),
        failure("unknown style")
    );
    assert!(
        server
            .send(Command::Ask(AskCmd::Open), Some(&session), ask_args("gui"))
            .ok
    );
    let mut app = Fixture::new(0);
    assert!(app.send(Command::Ask(AskCmd::Open), None, ask_args("gui")).ok);
}

#[test]
fn a_pick_needs_a_session_on_a_headless_origin() {
    let items = || {
        args(|a| {
            a.items = Some(vec![PickItem {
                id: "a".to_owned(),
                label: "Alpha".to_owned(),
                ..PickItem::default()
            }]);
        })
    };
    let mut server = headless(0);
    let session = wire(server.sessions[0]);
    assert_eq!(
        server.send(Command::Pick(PickCmd::Open), None, items()),
        failure("pick.open needs --session on ngterm-headless, which has no window to show it in")
    );
    assert_eq!(
        server.send(Command::Pick(PickCmd::Open), None, Args::default()),
        failure("pick.open requires items")
    );
    assert!(server.send(Command::Pick(PickCmd::Open), Some(&session), items()).ok);
    let mut app = Fixture::new(0);
    assert!(app.send(Command::Pick(PickCmd::Open), None, items()).ok);
}

/// Upstream's `ServerActionsAskTests` and `ServerActionsPickTests` size cases: a request no frame can carry would wait
/// for a presenter forever.
#[test]
fn an_ask_or_a_pick_too_large_for_a_frame_is_refused_on_a_headless_origin() {
    let huge = "x".repeat(crate::remote::frames::MAX_FRAME_BYTES);
    let mut server = headless(0);
    let session = wire(server.sessions[0]);
    let mut ask = ask_args("gui");
    ask.message = Some(huge.clone());
    assert_eq!(
        server.send(Command::Ask(AskCmd::Open), Some(&session), ask),
        failure("ask is too large to send to another machine")
    );
    let pick = args(|a| {
        a.items = Some(vec![PickItem {
            id: "a".to_owned(),
            label: huge,
            ..PickItem::default()
        }]);
    });
    assert_eq!(
        server.send(Command::Pick(PickCmd::Open), Some(&session), pick),
        failure("pick is too large to send to another machine")
    );
}

/// Upstream's server half of #999: `ngterm-headless` serves `session seen`, and `session type` into a pane clears the
/// status that pane owns, as injected input does on a desktop.
#[test]
fn a_headless_origin_serves_seen_and_typed_input_clears_the_owning_panes_status() {
    let mut live = live();
    live.fixture.core.set_presenter_only();
    let token = crate::pane_env::uuid_string(live.left);
    let nonce = super::live::spawn_live(&mut live);
    assert!(super::live::report(&mut live, &token, &nonce, "leader", 1));
    live.host.insert(crate::live::daemon_name(live.left), "");
    let sid = wire(live.session);
    let session = live.session;
    let blocked = live.fixture.session(
        SessionCmd::Status,
        Some(&sid),
        args(|a| a.status = Some("blocked".into())),
    );
    assert!(blocked.ok, "{blocked:?}");
    live.fixture
        .store_mut()
        .unwrap()
        .session_mut(session)
        .unwrap()
        .unseen_count = 2;

    let typed = live
        .fixture
        .session(SessionCmd::Type, Some(&sid), args(|a| a.text = Some("yes\n".into())));
    assert!(typed.ok, "{typed:?}");
    let seen = live.fixture.session(SessionCmd::Seen, Some(&sid), args(|_| {}));
    assert_eq!(result(&seen), &json!({"id": sid}));

    let found = live.fixture.store().session(session).unwrap();
    assert_eq!(found.agent_indicator.status, crate::model::AgentStatus::Idle);
    assert_eq!(found.unseen_count, 0);
}

// MARK: - host-agent reads

const TOKEN: &str = "11111111-2222-4333-8444-555555555555";

/// A headless origin whose first session's left pane is a terminal.
fn headless_terminal() -> (Fixture, Uuid, FakeSurfaceProbe) {
    let mut server = headless(0);
    let id = server.sessions[0];
    let surface = FakeSurface::new(TOKEN);
    let probe = surface.probe();
    server
        .store_mut()
        .and_then(|store| store.session_mut(id))
        .unwrap()
        .surface
        .replace(Box::new(surface));
    (server, id, probe)
}

fn cursor(server: &mut Fixture, target: Option<&str>, pane_id: Option<&str>) -> Response {
    server.send(
        Command::Surface(SurfaceCmd::Cursor),
        target,
        args(|a| a.pane_id = pane_id.map(str::to_owned)),
    )
}

/// Upstream's `cursorReadsTheColumnFromThePaneDaemonsScreen`, `activeCursorReadsTheSelectedSessionsFocusedPane` and
/// `cursorRefusesQuickASurfaceIDBesideAPaneIDAndAnUnknownToken`, which upstream's server took off its window-only list.
#[test]
fn surface_cursor_reads_a_pane_on_a_headless_origin() {
    let (mut server, id, probe) = headless_terminal();
    probe.set_cursor_column(Some(4));
    let left = format!("surface:{}:left", wire(id));
    assert_eq!(
        result(&cursor(&mut server, Some(&left), None)),
        &json!({"id": left, "cursor": {"column": 4}})
    );
    assert_eq!(
        result(&cursor(&mut server, Some(&wire(id)), Some(TOKEN)))["id"],
        json!(left)
    );
    server.session(SessionCmd::Select, Some(&wire(id)), Args::default());
    assert_eq!(result(&cursor(&mut server, None, None))["id"], json!(left));
    let overlay = format!("surface:{}:overlay", wire(id));
    let sid = wire(id);
    let refusals = [
        (Some("quick"), None, "surface not available: quick".to_owned()),
        (
            Some(left.as_str()),
            Some("tok"),
            "surface.cursor: --pane-id takes a session target".to_owned(),
        ),
        (Some(sid.as_str()), Some("tok"), "unknown pane id: tok".to_owned()),
        (Some("nonsense"), None, "invalid surface: nonsense".to_owned()),
        (
            Some(overlay.as_str()),
            None,
            format!("surface not available: {overlay}"),
        ),
    ];
    for (target, pane_id, error) in refusals {
        assert_eq!(cursor(&mut server, target, pane_id), failure(&error), "{target:?}");
    }
}

/// A pane a viewer leads reads its cursor from the session server's screen, not the headless terminal's grid.
#[test]
fn a_viewer_led_pane_s_cursor_is_its_live_session_s_on_a_headless_origin() {
    let mut live = live();
    live.fixture.core.set_presenter_only();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "follower", 1));
    live.probe.set_cursor_column(Some(5));
    live.host.insert(daemon_name(live.left), "$ ls");
    let left = format!("surface:{}:left", wire(live.session));
    let read = live
        .fixture
        .send(Command::Surface(SurfaceCmd::Cursor), Some(&left), Args::default());
    assert_eq!(result(&read), &json!({"id": left, "cursor": {"column": 0}}));
}

/// Upstream's `textLinesReachScrollbackAboveTheScreen`: `--lines` counts from the end of the scrollback.
#[test]
fn text_lines_reach_the_scrollback_on_a_headless_origin() {
    let (mut server, id, probe) = headless_terminal();
    probe.set_lines((0..40).map(|n| format!("line {n}")));
    let screen = server.session(SessionCmd::Text, Some(&wire(id)), Args::default());
    assert!(!result(&screen)["text"].as_str().unwrap().contains("line 0\n"));
    let last = server.session(SessionCmd::Text, Some(&wire(id)), args(|a| a.lines = Some(30)));
    let text = result(&last)["text"].as_str().unwrap().to_owned();
    assert!(text.starts_with("line 10\n") && text.ends_with("line 39"), "{text}");
}

/// Upstream's server event ring: `events.read` answers the origin's own events, which `session wait` polls.
#[test]
fn events_read_answers_the_origin_s_events_on_a_headless_origin() {
    let mut server = headless(0);
    let first = server.send(Command::Events(EventsCmd::Read), None, Args::default());
    let events = result(&first)["events"].clone();
    let created = server.session(SessionCmd::New, None, Args::default());
    let sid = result(&created)["id"].clone();
    let _ = server.core.commit();
    let read = server.send(
        Command::Events(EventsCmd::Read),
        None,
        args(|a| {
            a.run = events["run"].as_str().map(str::to_owned);
            a.after = events["next"].as_u64().map(|next| next.to_string());
        }),
    );
    let items = result(&read)["events"]["items"].as_array().unwrap().clone();
    assert!(
        items
            .iter()
            .any(|event| event["kind"] == "session.created" && event["session"] == sid),
        "{items:?}"
    );
}

/// Upstream's `theTreeReportsEachPanesForegroundProgramOrShell`: the program a pane runs, or the shell at its prompt.
#[test]
fn the_tree_reports_each_pane_s_foreground_on_a_headless_origin() {
    let (mut server, id, probe) = headless_terminal();
    let table = FakeProcessTable::default();
    let stat = |pid, ppid, pgrp| ProcessStat {
        pid,
        ppid,
        pgrp,
        session: 100,
    };
    table.insert(stat(100, 1, 100), Some(&["-zsh"]));
    table.insert(stat(101, 100, 101), Some(&["vim", "notes.md"]));
    server.core.set_process_table(Box::new(table), Some("zsh".to_owned()));
    probe.set_realized(true);
    let node = |server: &mut Fixture| {
        let tree = server.send(Command::Tree, None, Args::default());
        result(&tree)["tree"]["workspaces"][0]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == json!(wire(id)))
            .cloned()
            .unwrap()
    };
    probe.set_foreground_pid(Some(100));
    let at_prompt = node(&mut server);
    assert_eq!(
        (at_prompt.get("foreground"), &at_prompt["foregroundShell"]),
        (None, &json!("zsh"))
    );
    probe.set_foreground_pid(Some(101));
    let running = node(&mut server);
    assert_eq!(
        (&running["foreground"], running.get("foregroundShell")),
        (&json!(["vim", "notes.md"]), None)
    );
}

/// `live.list`, `live.screen` and `live.prune` cover the session server's sessions on a headless origin.
#[test]
fn live_list_screen_and_prune_cover_the_origin_s_sessions_on_a_headless_origin() {
    let mut live = live();
    live.fixture.core.set_presenter_only();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(4242), Some(10));
    let listed = live.fixture.send(Command::Live(LiveCmd::List), None, Args::default());
    let row = result(&listed)["live"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["daemon"] == json!(daemon))
        .cloned()
        .unwrap();
    assert_eq!(
        (&row["state"], &row["observation"], &row["pane"]),
        (&json!("claimed"), &json!("running"), &json!("left"))
    );
    live.host.insert(daemon.clone(), "one\ntwo\n");
    let screen = live.fixture.send(
        Command::Live(LiveCmd::Screen),
        None,
        args(|a| a.name = Some(daemon.clone())),
    );
    assert_eq!(result(&screen), &json!({"text": "one\ntwo\n"}));
    let orphan = daemon_name(Uuid::from_u128(1));
    live.host.set_record(&orphan, Some(0), Some(11), None);
    let pruned = live.fixture.send(Command::Live(LiveCmd::Prune), None, Args::default());
    assert_eq!(
        result(&pruned),
        &json!({"text": format!("killed {orphan}"), "affected": 1})
    );
    assert_eq!(live.host.kills().last(), Some(&(orphan, false)));
}
