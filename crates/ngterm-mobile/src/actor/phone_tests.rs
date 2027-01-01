//! A desktop's windows, the held questions and the presence marks on the actor. Its loop runs on the test's own
//! `LocalSet` with tokio's paused clock.

use std::time::Duration;

use ngterm_core::catalog::frames::{self, CatalogFrame, CatalogHello, CatalogSession, CatalogWindowEntry};
use ngterm_core::pane_env::uuid_string;
use ngterm_core::remote::origin::OriginShell;
use ngterm_core::remote::ssh::{catalog_tail, control_tail, tree_tail};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::Command;
use super::pane_tests::SIZE;
use super::presentation_tests::{Actor, local, settle};
use crate::api::{MobileError, MobileEvent};
use crate::catalog::CatalogState;
use crate::catalog::tests::{EPOCH, asking, id, page, snapshot, terminal, versions, workspace};
use crate::pane::PaneRef;
use crate::presentation::AskReply;
use crate::questions::tests::PANE;
use crate::questions::{self, QuestionOutcome};
use crate::sessions::RemoteSession;
use crate::transport::fake::{Opened, Script};
use crate::transport::{ChannelEnd, ChannelInput, ChannelPeer};

const ONE: u128 = 0xA1;
const TWO: u128 = 0xA2;

fn session_id(session: u128) -> String {
    uuid_string(id(session))
}

fn listed(session: u128, name: &str, window: u128) -> Value {
    json!({
        "id": session_id(session), "name": name, "windowID": uuid_string(id(window)), "windowName": "listed",
        "workspaceID": "ws1", "workspaceName": "work", "cwd": "/repo",
        "panes": [{"pane": "left", "daemon": ngterm_core::live::daemon_name(PANE)}],
    })
}

fn listing(headless: bool, sessions: &[Value]) -> Script {
    let mut remote = json!({
        "endpoint": {"executable": "/ngterm-session", "socketDirectory": "/tmp/ngterm-live-x"},
        "presentation": 1,
        "sessions": sessions,
    });
    if headless {
        remote["headless"] = true.into();
    }
    Script::ok(&json!({"ok": true, "result": {"remote": remote}}).to_string())
}

/// A `version` answer whose catalog is under `key`: `versions` of a server, `macCatalog` of a desktop.
fn version(key: &str, windows: Option<bool>, status_since: Option<bool>) -> Script {
    let mut result = json!({
        "app": {"version": "0.2.0"},
        "conformance": {"parityLevel": "0.47.2", "capabilities": []},
    });
    result[key] = serde_json::to_value(ngterm_proto::CatalogVersions {
        windows,
        status_since,
        live: Some(true),
        ..versions()
    })
    .unwrap();
    Script::ok(&json!({"ok": true, "result": result}).to_string())
}

/// A connected, listed machine.
async fn machine(listing: Script, version: Script) -> Actor {
    let actor = Actor::start();
    actor.transport.script(&tree_tail(OriginShell::Posix), listing);
    actor
        .transport
        .script(&control_tail(OriginShell::Posix, &["version"]), version);
    actor.connect().await;
    actor.list().await;
    settle().await;
    actor
}

/// A desktop with two windows whose listing has a session in each.
async fn desktop() -> Actor {
    let sessions = [listed(1, "main", ONE), listed(2, "api", TWO)];
    machine(listing(false, &sessions), version("macCatalog", Some(true), Some(true))).await
}

async fn opened(actor: &Actor) -> Vec<Opened> {
    settle().await;
    actor.transport.take_opened()
}

async fn stream(actor: &Actor) -> ChannelPeer {
    let mut opened = opened(actor).await;
    let at = opened
        .iter()
        .position(|opened| opened.command == catalog_tail(OriginShell::Posix))
        .expect("a catalog stream");
    opened.remove(at).peer
}

fn written(peer: &mut ChannelPeer) -> Vec<CatalogFrame> {
    std::iter::from_fn(|| peer.try_input())
        .filter_map(|input| match input {
            ChannelInput::Data(line) => Some(frames::decode(line.strip_suffix(b"\n").unwrap()).unwrap()),
            _ => None,
        })
        .collect()
}

async fn send(peer: &ChannelPeer, frame: &CatalogFrame) {
    assert!(peer.data(frames::encode(frame).unwrap()).await);
    settle().await;
}

async fn windowed(peer: &ChannelPeer, window: u128, frame: CatalogFrame) {
    let frame = Box::new(frame);
    send(
        peer,
        &CatalogFrame::Window {
            window: id(window),
            frame,
        },
    )
    .await;
}

fn hello() -> CatalogFrame {
    CatalogFrame::Hello(CatalogHello {
        version: 1,
        epoch: Some(EPOCH.to_owned()),
        versions: Some(versions()),
        ..CatalogHello::default()
    })
}

/// The desktop's window list, then the catalog of each window in `catalogs`.
async fn serve(peer: &ChannelPeer, catalogs: Vec<(u128, Vec<CatalogSession>)>) {
    send(peer, &hello()).await;
    let entry = |(window, name): (u128, &str)| CatalogWindowEntry {
        id: id(window),
        name: name.to_owned(),
    };
    let windows = [(TWO, "two"), (ONE, "one")].map(entry).to_vec();
    send(peer, &CatalogFrame::Windows(windows)).await;
    for (window, sessions) in catalogs {
        windowed(peer, window, hello()).await;
        let catalog = snapshot(1, vec![workspace(9, "work", sessions)]);
        let catalog = ngterm_core::catalog::frames::CatalogSnapshot {
            epoch: EPOCH.to_owned(),
            ..catalog
        };
        windowed(peer, window, CatalogFrame::Snapshot(catalog)).await;
    }
}

/// The last rows reported, and the catalog states since the last call.
fn reported(actor: &Actor) -> (Vec<RemoteSession>, Vec<CatalogState>) {
    let (mut rows, mut states) = (Vec::new(), Vec::new());
    for event in actor.sink.take() {
        match event {
            MobileEvent::Tree { sessions, .. } => rows = sessions,
            MobileEvent::Catalog { state, .. } => states.push(state),
            _ => {}
        }
    }
    (rows, states)
}

fn places(rows: &[RemoteSession]) -> Vec<(&str, &str, bool)> {
    rows.iter()
        .map(|row| (row.name.as_str(), row.window_name.as_str(), row.stale))
        .collect()
}

#[test]
fn a_desktops_windows_are_followed_only_when_the_app_asks_for_it() {
    local(async {
        let actor = desktop().await;
        assert!(opened(&actor).await.is_empty(), "the listing of today");
        reported(&actor);

        actor.post(Command::FollowWindows(true));
        let mut peer = stream(&actor).await;
        assert!(matches!(&written(&mut peer)[..], [CatalogFrame::Hello(hello)] if hello.windows == Some(true)));
        serve(&peer, vec![(TWO, vec![terminal(2, "api live", None)])]).await;
        let (rows, states) = reported(&actor);
        assert_eq!(
            places(&rows),
            [("api live", "two", false), ("main", "listed", false)],
            "a window still to come keeps its listing"
        );
        assert_eq!(states, [CatalogState::Connected]);
        windowed(&peer, ONE, hello()).await;
        let one = snapshot(1, vec![workspace(9, "work", vec![terminal(1, "main live", None)])]);
        windowed(&peer, ONE, CatalogFrame::Snapshot(one)).await;
        assert_eq!(
            places(&reported(&actor).0),
            [("api live", "two", false), ("main live", "one", false)]
        );

        actor.post(Command::FollowWindows(false));
        settle().await;
        assert_eq!(
            places(&reported(&actor).0),
            [("main", "listed", false), ("api", "listed", false)]
        );
    });
}

#[test]
fn the_rows_say_whether_the_machine_times_its_statuses_also_when_no_session_had_one() {
    for says in [Some(true), None] {
        local(async {
            let sessions = [listed(1, "main", ONE)];
            let actor = machine(listing(false, &sessions), version("macCatalog", Some(true), says)).await;
            let timed = |actor: &Actor| {
                let rows = reported(actor).0;
                rows.iter().map(|row| row.status_timed).collect::<Vec<_>>()
            };
            assert_eq!(timed(&actor), [None], "nobody asked the machine yet");

            actor.post(Command::FollowWindows(true));
            let peer = stream(&actor).await;
            serve(&peer, vec![(TWO, Vec::new())]).await;
            assert_eq!(timed(&actor), [Some(says == Some(true))], "a window still to come too");
            windowed(&peer, ONE, hello()).await;
            let one = snapshot(1, vec![workspace(9, "work", vec![terminal(1, "main", None)])]);
            windowed(&peer, ONE, CatalogFrame::Snapshot(one)).await;
            assert_eq!(timed(&actor), [Some(says == Some(true))]);
        });
        local(async {
            let actor = machine(
                listing(true, &[listed(1, "main", ONE)]),
                version("versions", None, says),
            )
            .await;
            let peer = stream(&actor).await;
            send(&peer, &hello()).await;
            let catalog = snapshot(1, vec![workspace(9, "work", vec![terminal(1, "main", None)])]);
            send(&peer, &CatalogFrame::Snapshot(catalog)).await;
            let rows = reported(&actor).0;
            assert_eq!(
                rows.iter().map(|row| row.status_timed).collect::<Vec<_>>(),
                [Some(says == Some(true))]
            );
        });
    }
}

#[test]
fn a_machine_that_does_not_answer_is_not_said_to_keep_no_times() {
    for headless in [true, false] {
        local(async {
            let silent = Script::failing(1, "not running");
            let actor = machine(listing(headless, &[listed(1, "main", ONE)]), silent).await;
            actor.post(Command::FollowWindows(true));
            tokio::time::sleep(Duration::from_secs(20)).await;
            actor.list().await;
            let rows = reported(&actor).0;
            assert_eq!(rows.iter().map(|row| row.status_timed).collect::<Vec<_>>(), [None]);
        });
    }
}

#[test]
fn a_desktop_that_serves_no_windows_keeps_its_listing_and_the_app_hears_only_that_it_keeps_no_times() {
    for windows in [None, Some(false)] {
        local(async {
            let sessions = [listed(1, "main", ONE)];
            let actor = machine(listing(false, &sessions), version("macCatalog", windows, None)).await;
            reported(&actor);
            actor.post(Command::FollowWindows(true));
            assert!(opened(&actor).await.is_empty());
            tokio::time::sleep(Duration::from_secs(120)).await;
            let (rows, states) = reported(&actor);
            assert_eq!(places(&rows), [("main", "listed", false)]);
            assert_eq!(rows[0].status_timed, Some(false));
            assert!(states.is_empty(), "{states:?}");
            actor.list().await;
            assert_eq!(places(&reported(&actor).0), [("main", "listed", false)]);
        });
    }
}

#[test]
fn a_silent_or_lost_stream_opens_again_and_its_rows_are_stale_until_then() {
    local(async {
        let actor = desktop().await;
        actor.post(Command::FollowWindows(true));
        let peer = stream(&actor).await;
        let both = || {
            vec![
                (TWO, vec![terminal(2, "api", None)]),
                (ONE, vec![terminal(1, "main", None)]),
            ]
        };
        serve(&peer, both()).await;
        reported(&actor);

        tokio::time::sleep(Duration::from_secs(37)).await;
        let (rows, states) = reported(&actor);
        assert_eq!(places(&rows), [("api", "two", true), ("main", "one", true)]);
        assert!(matches!(states[0], CatalogState::Disconnected { .. }), "{states:?}");
        let peer = stream(&actor).await;
        serve(&peer, both()).await;
        assert_eq!(
            places(&reported(&actor).0),
            [("api", "two", false), ("main", "one", false)]
        );

        peer.end(ChannelEnd::Lost("gone".to_owned())).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        let peer = stream(&actor).await;
        assert!(peer.data(b"{ no frame\n".to_vec()).await);
        tokio::time::sleep(Duration::from_secs(6)).await;
        serve(&stream(&actor).await, both()).await;
        assert_eq!(
            places(&reported(&actor).0),
            [("api", "two", false), ("main", "one", false)]
        );
    });
}

#[test]
fn a_desktop_that_refuses_gets_its_listing_and_nothing_retries() {
    local(async {
        let actor = desktop().await;
        actor.post(Command::FollowWindows(true));
        let peer = stream(&actor).await;
        let reason = "Live sessions is off".to_owned();
        let refused = CatalogFrame::Refused {
            reason: reason.clone(),
            r#final: true,
        };
        reported(&actor);
        send(&peer, &refused).await;
        let (rows, states) = reported(&actor);
        assert_eq!(states, [CatalogState::Refused { reason }]);
        assert_eq!(places(&rows), [("main", "listed", false), ("api", "listed", false)]);
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert!(opened(&actor).await.is_empty(), "nothing retries");
    });
}

/// The desktop answers `version` with `answer` from now on.
fn answers(actor: &Actor, answer: Script) {
    let command = control_tail(OriginShell::Posix, &["version"]);
    actor.transport.script(&command, answer);
}

async fn reconnect(actor: &Actor) {
    actor.transport.drop_connections("m1");
    tokio::time::sleep(Duration::from_secs(10)).await;
}

fn marks(calls: &[Opened]) -> bool {
    calls
        .iter()
        .any(|call| call.command.contains("presence") && !call.command.contains("--close"))
}

fn no_windows() -> Script {
    version("macCatalog", None, None)
}

#[test]
fn a_desktop_that_refused_is_asked_again_at_a_refresh_and_on_a_new_connection() {
    for (by_version, refresh) in [(true, true), (true, false), (false, true), (false, false)] {
        local(async {
            let actor = desktop().await;
            if by_version {
                answers(&actor, no_windows());
            }
            actor.post(Command::FollowWindows(true));
            if by_version {
                assert!(opened(&actor).await.is_empty());
            } else {
                let refused = CatalogFrame::Refused {
                    reason: "Live sessions is off".to_owned(),
                    r#final: true,
                };
                send(&stream(&actor).await, &refused).await;
            }

            answers(&actor, version("macCatalog", Some(true), None));
            if refresh {
                actor.list().await;
            } else {
                reconnect(&actor).await;
            }
            let peer = stream(&actor).await;
            serve(&peer, vec![(TWO, vec![terminal(2, "api live", None)])]).await;
            let live = [("api live", "two", false), ("main", "listed", false)];
            assert_eq!(places(&reported(&actor).0), live);
            actor.list().await;
            assert!(opened(&actor).await.is_empty(), "a refresh keeps a live stream");
            assert_eq!(places(&reported(&actor).0), live);
        });
    }
}

#[test]
fn a_refresh_ends_the_wait_of_a_lost_stream_and_its_backoff() {
    for followed_before in [true, false] {
        local(async {
            let actor = desktop().await;
            let down = || Script::failing(1, "not running");
            if followed_before {
                actor.post(Command::FollowWindows(true));
                let peer = stream(&actor).await;
                serve(&peer, vec![(TWO, vec![terminal(2, "api old", None)])]).await;
                answers(&actor, down());
                peer.end(ChannelEnd::Lost("gone".to_owned())).await;
            } else {
                answers(&actor, down());
                actor.post(Command::FollowWindows(true));
            }
            // past the tries after 1, 2, 5 and 10 s, thus inside a wait of 30 s
            tokio::time::sleep(Duration::from_secs(20)).await;
            answers(&actor, version("macCatalog", Some(true), None));
            tokio::time::sleep(Duration::from_secs(5)).await;
            assert!(opened(&actor).await.is_empty(), "it waits");

            let refreshed = tokio::time::Instant::now();
            actor.list().await;
            let peer = stream(&actor).await;
            assert!(refreshed.elapsed() < Duration::from_secs(1));
            peer.end(ChannelEnd::Lost("gone".to_owned())).await;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            let peer = stream(&actor).await;
            reported(&actor);
            serve(&peer, vec![(TWO, vec![terminal(2, "api new", None)])]).await;
            assert_eq!(
                places(&reported(&actor).0),
                [("api new", "two", false), ("main", "listed", false)]
            );
        });
    }
}

#[test]
fn each_new_stream_asks_the_desktop_first_what_it_serves() {
    for new_connection in [true, false] {
        local(async {
            let actor = desktop().await;
            answers(&actor, version("macCatalog", Some(true), None));
            actor.post(Command::FollowWindows(true));
            show(&actor).await;
            let mut calls = opened(&actor).await;
            assert!(!marks(&calls));
            for (answer, marked) in [
                (version("macCatalog", Some(true), Some(true)), true),
                (no_windows(), false),
            ] {
                let at = calls
                    .iter()
                    .position(|call| call.command == catalog_tail(OriginShell::Posix));
                let peer = calls.remove(at.expect("a stream")).peer;
                serve(&peer, vec![(TWO, vec![terminal(2, "api live", None)])]).await;
                reported(&actor);
                answers(&actor, answer);
                if new_connection {
                    reconnect(&actor).await;
                } else {
                    peer.end(ChannelEnd::Lost("gone".to_owned())).await;
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
                calls = opened(&actor).await;
                assert_eq!(marks(&calls), marked);
            }
            let (rows, states) = reported(&actor);
            assert_eq!(places(&rows), [("main", "listed", false), ("api", "listed", false)]);
            assert!(
                matches!(states.last(), Some(CatalogState::Refused { reason }) if reason.contains("does not serve")),
                "{states:?}"
            );
            assert!(actor.transport.closed().is_empty(), "the app closed no connection");
            tokio::time::sleep(Duration::from_secs(60)).await;
            assert!(opened(&actor).await.is_empty(), "nothing retries or marks");
        });
    }
}

#[test]
fn a_stream_lost_after_its_window_list_waits_longer_each_time() {
    local(async {
        let actor = desktop().await;
        actor.post(Command::FollowWindows(true));
        for wait in [1, 2, 5] {
            let peer = stream(&actor).await;
            serve(&peer, Vec::new()).await;
            peer.end(ChannelEnd::Lost("gone".to_owned())).await;
            settle().await;
            tokio::time::sleep(Duration::from_millis(wait * 1000 - 200)).await;
            assert!(opened(&actor).await.is_empty(), "a retry before {wait} s");
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        let peer = stream(&actor).await;
        serve(&peer, vec![(TWO, vec![terminal(2, "api", None)])]).await;
        peer.end(ChannelEnd::Lost("gone".to_owned())).await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        stream(&actor).await;
    });
}

#[test]
fn a_window_refused_as_closed_is_asked_for_again_on_the_same_stream() {
    local(async {
        let actor = desktop().await;
        actor.post(Command::FollowWindows(true));
        let mut peer = stream(&actor).await;
        serve(&peer, Vec::new()).await;
        written(&mut peer);
        let refused = CatalogFrame::Refused {
            reason: "closed".to_owned(),
            r#final: false,
        };
        windowed(&peer, TWO, refused).await;
        written(&mut peer);
        tokio::time::sleep(Duration::from_secs(2)).await;
        serve(&peer, vec![(ONE, vec![terminal(1, "main", None)])]).await;
        let asks = written(&mut peer);
        assert!(
            asks.iter()
                .any(|frame| matches!(frame, CatalogFrame::Window { window, .. } if *window == id(TWO))),
            "{asks:?}"
        );
    });
}

#[test]
fn a_page_of_a_window_is_not_attached_and_a_session_only_its_catalog_has_is() {
    local(async {
        let actor = desktop().await;
        actor.post(Command::FollowWindows(true));
        let peer = stream(&actor).await;
        let sessions = vec![page(4, "docs", "url", None), terminal(5, "new", None)];
        serve(&peer, vec![(TWO, sessions)]).await;
        let attach = |session: u128| {
            let (reply, answer) = oneshot::channel();
            actor.post(Command::AttachSession {
                machine_id: "m1".to_owned(),
                session_id: session_id(session),
                reply,
            });
            answer
        };
        let refused = attach(4).await.unwrap();
        assert!(matches!(&refused, Err(MobileError::Remote { reason }) if reason.contains("docs is a page")));
        assert_eq!(attach(5).await.unwrap(), Ok(()));
        assert!(matches!(attach(6).await.unwrap(), Err(MobileError::NotListed { .. })));
    });
}

// MARK: - questions

fn answer_question(actor: &Actor, question: &str) -> oneshot::Receiver<Result<QuestionOutcome, MobileError>> {
    let (reply, outcome) = oneshot::channel();
    actor.post(Command::AnswerQuestion {
        machine_id: "m1".to_owned(),
        pane_id: uuid_string(PANE),
        question_id: question.to_owned(),
        answer: AskReply {
            button: Some("yes".to_owned()),
            text: None,
            selected: None,
        },
        reply,
    });
    outcome
}

async fn end(peer: ChannelPeer, stdout: &str) {
    assert!(peer.data(stdout.as_bytes().to_vec()).await);
    peer.end(ChannelEnd::Exit {
        code: Some(0),
        signal: None,
    })
    .await;
    settle().await;
}

#[test]
fn a_held_question_is_answered_on_the_commands_input_and_another_has_ended() {
    local(async {
        let actor = desktop().await;
        actor.post(Command::FollowWindows(true));
        let peer = stream(&actor).await;
        serve(&peer, vec![(TWO, vec![asking(terminal(2, "api", None), "q1")])]).await;

        let outcome = answer_question(&actor, "q1");
        let mut channel = opened(&actor).await.remove(0);
        assert_eq!(
            channel.command,
            questions::answer_line(OriginShell::Posix.into(), &uuid_string(PANE))
        );
        let Some(ChannelInput::Data(body)) = channel.peer.try_input() else {
            panic!("no answer")
        };
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body, json!({"id": "q1", "owner": 7, "button": "yes", "offer": 3}));
        assert_eq!(channel.peer.try_input(), Some(ChannelInput::Eof));
        end(channel.peer, r#"{"ok":true}"#).await;
        assert_eq!(outcome.await.unwrap(), Ok(QuestionOutcome::Accepted));

        assert_eq!(answer_question(&actor, "q2").await.unwrap(), Ok(QuestionOutcome::Ended));
        assert!(opened(&actor).await.is_empty());

        actor.post(Command::Disconnect {
            machine_id: "m1".to_owned(),
        });
        let gone = answer_question(&actor, "q1").await.unwrap();
        assert!(matches!(gone, Err(MobileError::NotConnected { .. })), "{gone:?}");
    });
}

fn shown_pane() -> PaneRef {
    PaneRef {
        machine_id: "m1".to_owned(),
        session_id: session_id(1),
        pane_id: uuid_string(PANE),
    }
}

async fn show(actor: &Actor) {
    let (reply, answer) = oneshot::channel();
    let pane = shown_pane();
    actor.post(Command::ShowPane {
        machine_id: pane.machine_id,
        session_id: pane.session_id,
        pane_id: pane.pane_id,
        size: SIZE,
        reply,
    });
    assert!(answer.await.unwrap().is_ok());
}

/// The presence calls opened since the last call.
async fn presence(actor: &Actor) -> Vec<Opened> {
    let mut opened = opened(actor).await;
    opened.retain(|opened| opened.command.contains("presence"));
    opened
}

fn kept(actor: &Actor) -> Vec<bool> {
    actor
        .sink
        .take()
        .into_iter()
        .filter_map(|event| match event {
            MobileEvent::QuestionPresence { pane, kept } => {
                assert_eq!(pane, shown_pane());
                Some(kept)
            }
            _ => None,
        })
        .collect()
}

/// A headless machine that holds questions, with its session's pane shown.
async fn showing(status_since: Option<bool>) -> Actor {
    let actor = machine(
        listing(true, &[listed(1, "main", ONE)]),
        version("versions", None, status_since),
    )
    .await;
    show(&actor).await;
    actor
}

/// Upstream's `QuestionPresenceTests`.
#[test]
fn a_shown_pane_is_marked_renewed_and_cleared_when_it_goes() {
    local(async {
        let actor = showing(Some(true)).await;
        let mut calls = presence(&actor).await;
        assert_eq!(calls.len(), 1);
        let first = calls.remove(0);
        assert!(!first.command.contains("--close"));
        end(first.peer, r#"{"ok":true}"#).await;
        assert_eq!(kept(&actor), [true]);

        tokio::time::sleep(Duration::from_secs(9)).await;
        assert!(presence(&actor).await.is_empty());
        tokio::time::sleep(Duration::from_secs(2)).await;
        let renewed = presence(&actor).await.remove(0);
        assert_eq!(renewed.command, first.command, "the same viewer");
        end(renewed.peer, r#"{"ok":false,"error":"viewer closed"}"#).await;
        assert_eq!(kept(&actor), [false]);
        tokio::time::sleep(Duration::from_secs(3)).await;
        let retried = presence(&actor).await.remove(0);
        end(retried.peer, r#"{"ok":true}"#).await;
        assert_eq!(kept(&actor), [true]);

        actor.post(Command::HidePane(shown_pane()));
        let cleared = presence(&actor).await.remove(0);
        assert!(cleared.command.contains("--close"));
        tokio::time::sleep(Duration::from_secs(30)).await;
        assert!(presence(&actor).await.is_empty(), "nothing renews it");

        show(&actor).await;
        let again = presence(&actor).await.remove(0);
        assert_ne!(again.command, first.command, "each show is a new viewer");
    });
}

#[test]
fn a_machine_that_holds_no_questions_gets_no_marks() {
    local(async {
        let actor = showing(None).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
        assert!(presence(&actor).await.is_empty());
    });
}

#[test]
fn a_suspend_waits_a_short_time_for_the_clears_and_the_resume_marks_again() {
    local(async {
        let actor = showing(Some(true)).await;
        let first = presence(&actor).await.remove(0);
        end(first.peer, r#"{"ok":true}"#).await;

        let start = tokio::time::Instant::now();
        actor.post(Command::Suspend);
        let cleared = presence(&actor).await.remove(0);
        assert!(cleared.command.contains("--close"));
        assert!(
            actor.transport.closed().is_empty(),
            "the connection waits for the clear"
        );
        end(cleared.peer, r#"{"ok":true}"#).await;
        assert_eq!(actor.transport.closed(), ["m1"]);
        assert!(start.elapsed() < Duration::from_secs(1));

        actor.post(Command::Resume);
        tokio::time::sleep(Duration::from_secs(3)).await;
        let again = presence(&actor).await;
        assert_eq!(again.len(), 1);

        // a machine that does not answer holds the suspend for a short time only
        actor.post(Command::Suspend);
        tokio::time::sleep(questions::CLEAR_LIMIT + Duration::from_secs(1)).await;
        assert_eq!(actor.transport.closed().len(), 2);
        let calls = presence(&actor).await;
        assert!(
            calls.iter().all(|call| call.command.contains("--close")),
            "no pane is marked again on the way out"
        );
        assert_eq!(calls.len(), 1);
    });
}
